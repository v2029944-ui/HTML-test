//! F-32 schema and projection for verified private checkouts.
//! Shared updates enter through the dedicated runtime command.
use super::{analytics, default_settings, err, management_tree, read_model, valid_date};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(super) const PARTS_SCHEMA_VERSION: i64 = 6;
pub(super) const MAX_PART_QUALITY_BYTES: usize = 16 * 1024 * 1024;

const PART_ROWS_SCHEMA: &str = "CREATE TABLE daily_report_part_rows (
            day TEXT NOT NULL,
            source_id TEXT NOT NULL,
            row_no INTEGER NOT NULL CHECK(row_no>=0),
            organization TEXT NOT NULL,
            work TEXT NOT NULL,
            count REAL,
            amount REAL,
            PRIMARY KEY(day,source_id,row_no),
            FOREIGN KEY(day,source_id,organization)
                REFERENCES daily_report_part_organizations(day,source_id,organization) ON DELETE CASCADE
        ) WITHOUT ROWID;";

pub(super) fn migrate_v4(conn: &mut Connection) -> Result<(), String> {
    conn.pragma_update(None, "foreign_keys", true).map_err(err)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    if tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).map_err(err)? != 4 {
        return Err("Expected the v4 database for the report-parts migration".into());
    }
    read_model::revision(&tx)?;
    tx.execute_batch(
        "CREATE TABLE report_data_sources (
            id TEXT PRIMARY KEY NOT NULL,
            slot INTEGER NOT NULL UNIQUE CHECK(slot IN (1,2)),
            name TEXT NOT NULL,
            name_key TEXT NOT NULL UNIQUE
        ) WITHOUT ROWID;
        CREATE TABLE composed_report_days (
            day TEXT PRIMARY KEY NOT NULL,
            report_id TEXT NOT NULL UNIQUE REFERENCES reports(id) DEFERRABLE INITIALLY DEFERRED
        ) WITHOUT ROWID;
        CREATE TABLE daily_report_parts (
            day TEXT NOT NULL REFERENCES composed_report_days(day),
            source_id TEXT NOT NULL REFERENCES report_data_sources(id),
            file_sha256 BLOB NOT NULL CHECK(length(file_sha256)=32),
            content_sha256 BLOB NOT NULL CHECK(length(content_sha256)=32),
            PRIMARY KEY(day,source_id)
        ) WITHOUT ROWID;
        CREATE TABLE daily_report_part_organizations (
            day TEXT NOT NULL,
            source_id TEXT NOT NULL,
            organization TEXT NOT NULL,
            PRIMARY KEY(day,source_id,organization),
            FOREIGN KEY(day,source_id) REFERENCES daily_report_parts(day,source_id) ON DELETE CASCADE
        ) WITHOUT ROWID;",
    ).map_err(err)?;
    tx.execute_batch(PART_ROWS_SCHEMA).map_err(err)?;
    read_model::allow_missing_quantity(&tx)?;
    for (slot, name) in [(1, "Источник А"), (2, "Источник Б")] {
        tx.execute(
            "INSERT INTO report_data_sources VALUES(lower(hex(randomblob(16))),?1,?2,?3)",
            params![slot, name, management_tree::unified_normalized(name)],
        ).map_err(err)?;
    }
    create_quality_table(&tx)?;
    tx.commit().map_err(err)
}

pub(super) fn migrate_v5_copy(tx: &Transaction<'_>) -> Result<(), String> {
    tx.execute_batch("ALTER TABLE daily_report_part_rows RENAME TO daily_report_part_rows_v5;").map_err(err)?;
    tx.execute_batch(PART_ROWS_SCHEMA).map_err(err)?;
    tx.execute_batch("INSERT INTO daily_report_part_rows SELECT * FROM daily_report_part_rows_v5;
        DROP TABLE daily_report_part_rows_v5;").map_err(err)?;
    read_model::allow_missing_quantity(tx)?;
    create_quality_table(tx)
}

fn create_quality_table(tx: &Transaction<'_>) -> Result<(), String> {
    tx.execute_batch(
        "CREATE TABLE daily_report_part_quality (
            day TEXT NOT NULL,
            source_id TEXT NOT NULL,
            issues TEXT NOT NULL CHECK(json_valid(issues) AND json_type(issues)='array'),
            PRIMARY KEY(day,source_id),
            FOREIGN KEY(day,source_id) REFERENCES daily_report_parts(day,source_id) ON DELETE CASCADE
        ) WITHOUT ROWID;",
    ).map_err(err)?;
    tx.pragma_update(None, "user_version", PARTS_SCHEMA_VERSION).map_err(err)
}

fn begin_write(conn: &mut Connection, revision: i64) -> Result<Transaction<'_>, String> {
    // Foreign-key enforcement is connection-local, including after restart.
    conn.pragma_update(None, "foreign_keys", true).map_err(err)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    if tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).map_err(err)?
        != PARTS_SCHEMA_VERSION
    {
        return Err("Report parts require the migrated database".into());
    }
    read_model::check_revision(&tx, revision)?;
    Ok(tx)
}

pub(super) fn rename_source(conn: &mut Connection, revision: i64, source_id: &str, name: &str) -> Result<(), String> {
    let (name, key) = source_name(name)?;
    let tx = begin_write(conn, revision)?;
    update_source_name(&tx, source_id, name, &key)?;
    tx.commit().map_err(err)
}

#[cfg(any(test, feature = "ci-webview2"))]
pub(super) fn rename_source_in(tx: &Transaction<'_>, revision: i64, source_id: &str, name: &str) -> Result<(), String> {
    read_model::check_revision(tx, revision)?;
    let (name, key) = source_name(name)?;
    update_source_name(tx, source_id, name, &key)
}

fn source_name(name: &str) -> Result<(&str, String), String> {
    let name = name.trim();
    let key = management_tree::unified_normalized(name);
    if key.is_empty() || name.chars().any(char::is_control) {
        return Err("Введите непустое название источника отчётов.".into());
    }
    management_tree::label(name)?;
    Ok((name, key))
}

fn update_source_name(tx: &Transaction<'_>, source_id: &str, name: &str, key: &str) -> Result<(), String> {
    let current: String = tx.query_row(
        "SELECT name FROM report_data_sources WHERE id=?1", [source_id], |row| row.get(0),
    ).optional().map_err(err)?.ok_or("Источник отчётов не найден.")?;
    if current != name {
        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM report_data_sources WHERE name_key=?1 AND id<>?2)",
            params![key, source_id], |row| row.get(0),
        ).map_err(err)?;
        if duplicate {
            return Err("Источник отчётов с таким названием уже существует.".into());
        }
        tx.execute("UPDATE report_data_sources SET name=?1,name_key=?2 WHERE id=?3",
                   params![name, key, source_id]).map_err(err)?;
        tx.execute("UPDATE storage_revision SET revision=revision+1 WHERE singleton=1", [])
            .map_err(err)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Serialize)]
pub struct PartRow<'a> {
    pub organization: &'a str,
    pub work: &'a str,
    pub count: Option<f64>,
    pub amount: Option<f64>,
}

pub struct DayPart<'a> {
    pub day: &'a str,
    pub source_id: &'a str,
    pub file_sha256: [u8; 32],
    // Only explicitly covered organizations, even when a covered organization has zero rows.
    pub organizations: &'a [&'a str],
    pub rows: &'a [PartRow<'a>],
}

#[derive(Debug, PartialEq, Eq)]
pub enum PartChange {
    Unchanged,
    Published,
}

pub(super) fn apply_day_part(
    conn: &mut Connection, revision: i64, part: &DayPart<'_>, confirm_other_source: bool,
) -> Result<PartChange, String> {
    apply_day_part_with_rows(conn, revision, part, confirm_other_source, None, None, |visit| {
        part.rows.iter().copied().try_for_each(visit)
    })
}

pub(super) fn apply_day_part_with_rows(
    conn: &mut Connection, revision: i64, part: &DayPart<'_>, confirm_other_source: bool,
    issues: Option<&str>, replace_legacy: Option<&str>,
    visit_rows: impl Fn(&mut dyn FnMut(PartRow<'_>) -> Result<(), String>) -> Result<(), String>,
) -> Result<PartChange, String> {
    let tx = begin_write(conn, revision)?;
    let change = apply_day_part_in_transaction(&tx, part, confirm_other_source, issues, replace_legacy, visit_rows)?;
    if change == PartChange::Published {
        tx.commit().map_err(err)?;
    }
    Ok(change)
}

/// Apply one day inside the workbook owner's write transaction.
pub(super) fn apply_day_part_in_transaction(
    tx: &Transaction<'_>, part: &DayPart<'_>, confirm_other_source: bool,
    issues: Option<&str>, replace_legacy: Option<&str>,
    visit_rows: impl Fn(&mut dyn FnMut(PartRow<'_>) -> Result<(), String>) -> Result<(), String>,
) -> Result<PartChange, String> {
    if !valid_date(part.day) || part.day.starts_with("0000-") {
        return Err("Укажите точную дату дневного отчёта.".into());
    }
    let organizations: BTreeSet<_> = part.organizations.iter().copied().collect();
    if organizations.is_empty() || organizations.len() != part.organizations.len() {
        return Err("Некорректное покрытие подразделений в части отчёта.".into());
    }
    // Match the existing fingerprint of (organizations, rows) while streaming
    // the rows of a prepared Excel report from disk.
    let mut digest = Sha256::new();
    digest.update(b"[");
    serde_json::to_writer(&mut digest, &organizations).map_err(err)?;
    digest.update(b",[");
    let mut first = true;
    visit_rows(&mut |row| {
        management_tree::label(row.work)?;
        if row.work.trim().is_empty() || !organizations.contains(row.organization)
            || row.count.is_some_and(|count| !count.is_finite())
            || (row.count.is_none() && row.amount.is_none()) || row.amount.is_some_and(|amount| !amount.is_finite())
        {
            return Err("Некорректная исходная строка части отчёта.".into());
        }
        if !first { digest.update(b","); }
        first = false;
        serde_json::to_writer(&mut digest, &row).map_err(err)
    })?;
    digest.update(b"]]");
    let content_sha256: [u8; 32] = digest.finalize().into();

    let source: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM report_data_sources WHERE id=?1)",
                                   [part.source_id], |row| row.get(0)).map_err(err)?;
    if !source {
        return Err("Источник отчётов не найден.".into());
    }
    let defaults = default_settings()["orgNames"].to_string();
    for org in &organizations {
        management_tree::label(org)?;
        let known: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM json_each(COALESCE(
                (SELECT json_extract(CAST(json AS TEXT),'$.orgNames') FROM kv WHERE name='settings'),
                ?1)) WHERE value=?2)",
            params![defaults, org], |row| row.get(0),
        ).map_err(err)?;
        if !known {
            return Err("Подразделение части отсутствует в настройках базы.".into());
        }
    }

    let report_id: Option<String> = tx.query_row(
        "SELECT report_id FROM composed_report_days WHERE day=?1", [part.day], |row| row.get(0),
    ).optional().map_err(err)?;
    if let Some(id) = replace_legacy {
        if report_id.is_some() || tx.execute(
            "DELETE FROM reports WHERE id=?1 AND report_type='day' AND period_start=?2 AND period_end=?2",
            params![id, part.day],
        ).map_err(err)? != 1 {
            return Err("Прежний отчёт изменился. Повторите проверку Excel.".into());
        }
    }
    let legacy_conflict: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM reports WHERE report_type='day' AND period_start=?1 AND id IS NOT ?2)",
        params![part.day, report_id], |row| row.get(0),
    ).map_err(err)?;
    if legacy_conflict {
        return Err("За эту дату уже есть дневной отчёт без источника.".into());
    }

    let unchanged: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM daily_report_parts
            WHERE day=?1 AND source_id=?2 AND file_sha256=?3 AND content_sha256=?4)
            AND (SELECT issues FROM daily_report_part_quality WHERE day=?1 AND source_id=?2) IS ?5",
        params![part.day, part.source_id, &part.file_sha256, &content_sha256, issues], |row| row.get(0),
    ).map_err(err)?;
    if unchanged {
        return Ok(PartChange::Unchanged);
    }
    let other_source: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM daily_report_parts
            WHERE day=?1 AND source_id<>?2 AND file_sha256=?3)",
        params![part.day, part.source_id, &part.file_sha256], |row| row.get(0),
    ).map_err(err)?;
    if other_source && !confirm_other_source {
        return Err("Этот файл уже загружен для другого источника за эту дату.".into());
    }

    let report_id = match report_id {
        Some(id) => id,
        None => tx.query_row(
            "INSERT INTO composed_report_days VALUES(?1,'composed-'||lower(hex(randomblob(16))))
             RETURNING report_id", [part.day], |row| row.get(0),
        ).map_err(err)?,
    };
    tx.execute("DELETE FROM daily_report_parts WHERE day=?1 AND source_id=?2",
               params![part.day, part.source_id]).map_err(err)?;
    tx.execute("INSERT INTO daily_report_parts VALUES(?1,?2,?3,?4)",
               params![part.day, part.source_id, &part.file_sha256, &content_sha256]).map_err(err)?;
    if let Some(issues) = issues {
        tx.execute("INSERT INTO daily_report_part_quality VALUES(?1,?2,?3)",
                   params![part.day, part.source_id, issues]).map_err(err)?;
    }
    for org in &organizations {
        tx.execute("INSERT INTO daily_report_part_organizations VALUES(?1,?2,?3)",
                   params![part.day, part.source_id, org]).map_err(err)?;
    }
    {
        let mut insert = tx.prepare("INSERT INTO daily_report_part_rows VALUES(?1,?2,?3,?4,?5,?6,?7)")
            .map_err(err)?;
        let mut row_no = 0;
        visit_rows(&mut |row| {
            insert.execute(params![part.day, part.source_id, row_no, row.organization, row.work,
                                   row.count, row.amount]).map_err(err)?;
            row_no += 1;
            Ok(())
        })?;
    }
    rebuild_daily_report(tx, part.day, &report_id)?;
    Ok(PartChange::Published)
}

fn rebuild_daily_report(tx: &Transaction<'_>, day: &str, report_id: &str) -> Result<(), String> {
    // Check both the full total and each covered organization's total for overflow.
    let mut totals = tx.prepare(
        "SELECT sum(count),count(count),sum(amount),count(amount)
         FROM daily_report_part_rows WHERE day=?1
         UNION ALL
         SELECT sum(count),count(count),sum(amount),count(amount)
         FROM daily_report_part_rows WHERE day=?1 GROUP BY organization",
    ).map_err(err)?;
    let mut totals = totals.query([day]).map_err(err)?;
    while let Some(row) = totals.next().map_err(err)? {
        let count: Option<f64> = row.get(0).map_err(err)?;
        let quantified: i64 = row.get(1).map_err(err)?;
        let amount: Option<f64> = row.get(2).map_err(err)?;
        let priced: i64 = row.get(3).map_err(err)?;
        if (quantified > 0 && !count.is_some_and(f64::is_finite))
            || (priced > 0 && !amount.is_some_and(f64::is_finite))
        {
            return Err("Итоги частей отчёта выходят за допустимый диапазон.".into());
        }
    }
    // Preserve row multiplicity and each amount/count pair. The ordinary
    // analytical index then applies the same grouping and partial-amount rules.
    let json = daily_report_json(tx, day, report_id)?;
    tx.execute(
        "INSERT INTO reports(id,report_type,period_start,period_end,json)
         VALUES(?1,'day',?2,?2,?3) ON CONFLICT(id) DO UPDATE SET json=excluded.json",
        params![report_id,day,json.as_bytes()],
    ).map_err(err)?;
    if !analytics::index_analysis_report_in(tx, report_id, || Ok(()))? {
        return Err("Не удалось построить индекс составного отчёта.".into());
    }
    Ok(())
}

pub(super) fn daily_report_json(conn: &Connection, day: &str, report_id: &str) -> Result<String, String> {
    conn.query_row(
        "WITH coverage AS (
            SELECT DISTINCT organization FROM daily_report_part_organizations WHERE day=?1
        ), facts AS (
            SELECT r.organization,r.work,r.count,r.amount,s.slot,r.row_no
            FROM daily_report_part_rows r JOIN report_data_sources s ON s.id=r.source_id
            WHERE r.day=?1
        ), org_totals AS (
            SELECT c.organization,
                CASE WHEN count(f.row_no)=0 THEN 0.0 ELSE sum(f.count) END AS count,
                CASE WHEN count(f.row_no)=0 THEN 0.0
                     WHEN count(f.row_no)=count(f.amount) THEN sum(f.amount) END AS amount
            FROM coverage c LEFT JOIN facts f USING(organization) GROUP BY c.organization
        ), part_issues AS (
            SELECT s.slot, j.key AS seq, json_set(j.value,'$.source_id',q.source_id) AS issue
            FROM daily_report_part_quality q
            JOIN report_data_sources s ON s.id=q.source_id
            JOIN json_each(q.issues) j
            WHERE q.day=?1
        ), document AS (
        SELECT json_object(
            'id',?2,'type','day','start',?1,'end',?1,
            'count',CASE WHEN count(*)=0 THEN 0.0 ELSE sum(count) END,
            'amount',CASE WHEN count(*)=0 THEN 0.0 WHEN count(*)=count(amount) THEN sum(amount) END,
            'organizations',json((SELECT json_group_array(organization ORDER BY organization) FROM coverage)),
            'organizationTotals',json((SELECT json_group_array(json_object(
                'organization',organization,'count',count,'amount',amount) ORDER BY organization) FROM org_totals)),
            'rows',json_group_array(json_object('organization',organization,'work',work,
                'count',count,'amount',amount) ORDER BY slot,row_no)
        ) AS payload FROM facts
        )
        SELECT CASE WHEN EXISTS(SELECT 1 FROM part_issues) THEN json_set(payload,
            '$.issues',json((SELECT json_group_array(json(issue) ORDER BY slot,seq) FROM part_issues)),
            '$.warnings',json((SELECT json_group_array(json_extract(issue,'$.reason') ORDER BY slot,seq) FROM part_issues))
        ) ELSE payload END FROM document",
        params![day, report_id], |row| row.get(0),
    ).map_err(err)
}

#[cfg(test)]
#[path = "report_parts_tests.rs"]
mod tests;
