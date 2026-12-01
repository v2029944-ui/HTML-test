use super::*;
use rusqlite::OpenFlags;

const ORGANIZATIONS: &str = "temporary-organizations";
const NAMES: &str = "temporary-names";

struct TemporarySelection<'a> {
    store: &'a Storage,
    revision: i64,
    organizations: &'a [String],
    names: &'a [String],
}

impl AnalysisDatabase for TemporarySelection<'_> {
    fn connect(&self) -> Result<Connection, String> {
        // A routed, indexed database already exists. The read-only handle can
        // write TEMP tables, but cannot open a writing transaction on main.
        let mut connection =
            Connection::open_with_flags(self.store.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(err)?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(err)?;
        if version > STORAGE_SCHEMA_VERSION {
            return Err("Версия схемы SQLite новее поддерживаемой программой.".into());
        }
        connection
            .execute_batch(
                "PRAGMA temp_store=FILE; PRAGMA cache_size=-2048; PRAGMA temp.cache_size=-2048;",
            )
            .map_err(err)?;
        let tx = connection.transaction().map_err(err)?;
        tx.execute_batch(
            "CREATE TEMP TABLE analysis_filters(
                 id TEXT PRIMARY KEY, revision INTEGER NOT NULL, kind TEXT NOT NULL, sealed INTEGER NOT NULL
             );
             CREATE TEMP TABLE analysis_filter_items(
                 id TEXT NOT NULL, item TEXT NOT NULL, ordinal INTEGER NOT NULL,
                 PRIMARY KEY(id,item)
             ) WITHOUT ROWID;",
        )
        .map_err(err)?;
        insert_filter(
            &tx,
            ORGANIZATIONS,
            self.revision,
            "organizations",
            self.organizations,
        )?;
        if !self.names.is_empty() {
            insert_filter(&tx, NAMES, self.revision, "names", self.names)?;
        }
        tx.commit().map_err(err)?;
        Ok(connection)
    }
}

fn insert_filter(
    c: &Connection,
    id: &str,
    revision: i64,
    kind: &str,
    items: &[String],
) -> Result<(), String> {
    c.execute(
        "INSERT INTO temp.analysis_filters VALUES(?1,?2,?3,1)",
        params![id, revision, kind],
    )
    .map_err(err)?;
    let mut insert = c
        .prepare("INSERT OR IGNORE INTO temp.analysis_filter_items VALUES(?1,?2,?3)")
        .map_err(err)?;
    for (ordinal, item) in items.iter().enumerate() {
        insert.execute(params![id, item, ordinal]).map_err(err)?;
    }
    Ok(())
}

impl Storage {
    pub(crate) fn with_temporary_analysis_scope<T>(
        &self,
        revision: i64,
        report_type: &str,
        organizations: &[String],
        names: &[String],
        action: impl FnOnce(&Analytics<'_>, &AnalysisScope) -> Result<T, String>,
    ) -> Result<T, String> {
        cap(organizations.len())?;
        if !names.is_empty() {
            cap(names.len())?;
        }
        for item in organizations.iter().chain(names) {
            bounded(item)?;
        }
        let selection = TemporarySelection {
            store: self,
            revision,
            organizations,
            names,
        };
        let analysis = Analytics {
            database: &selection,
        };
        let scope = AnalysisScope {
            report_type: report_type.into(),
            organizations: ORGANIZATIONS.into(),
            names: (!names.is_empty()).then(|| NAMES.into()),
        };
        action(&analysis, &scope)
    }
}

#[cfg(test)]
#[path = "tests/temporary_filters.rs"]
mod tests;
