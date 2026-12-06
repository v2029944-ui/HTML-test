use super::*;
use crate::storage::{DailyChangesRequest, DailySummaryRequest};
use analiz_import_core::{LegacyOptions, TripleMapping};
use serde_json::json;
use zip::{write::SimpleFileOptions, ZipWriter};

const DAY: &str = "2024-01-06";
const NEXT: &str = "2024-01-07";
const ORG: &str = "Север";

type Row<'a> = [&'a str; 3];

fn workbook(path: &Path, days: &[&[Row<'_>]]) {
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, xml) in [
        ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Отчёт" r:id="r1"/></sheets></workbook>"#),
        ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
    write!(zip, "<worksheet><sheetData>").unwrap();
    let heading = ["Работа", "Количество", "Сумма"];
    for offset in 0..=days.iter().map(|rows| rows.len()).max().unwrap() {
        let number = offset + 1;
        write!(zip, "<row r=\"{number}\">").unwrap();
        for (day, rows) in days.iter().enumerate() {
            let row = if offset == 0 { &heading } else if let Some(row) = rows.get(offset - 1) { row } else { continue };
            for (col, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.is_empty()) {
                let letter = char::from(b'A' + (day * 3 + col) as u8);
                write!(zip, "<c r=\"{letter}{number}\" t=\"inlineStr\"><is><t>{cell}</t></is></c>").unwrap();
            }
        }
        write!(zip, "</row>").unwrap();
    }
    write!(zip, "</sheetData></worksheet>").unwrap();
    zip.finish().unwrap();
}

fn options(days: &[&str]) -> PartsWorkbook {
    PartsWorkbook::Legacy { options: LegacyOptions {
        sheet: "xl/worksheets/sheet1.xml".into(), kind: "day".into(), start: days[0].into(),
        organizations: [ORG.into(), "Юг".into(), "Запад".into(), "Восток".into()],
        period_dates: Some(days.iter().map(|day| (*day).into()).collect()),
        mappings: Some((0..days.len() as u32).map(|i| TripleMapping {
            header_row: 1, work_col: i * 3 + 1, count_col: i * 3 + 2, amount_col: i * 3 + 3,
        }).collect()),
    }}
}

fn fixture() -> (tempfile::TempDir, PathBuf, AppRestoreLock, Runtime, Vec<PartsSource>) {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("personal-v2");
    let legacy = Storage::new(root.path().join("legacy")).unwrap();
    legacy.save(json!({"reports":[],"settings":{"orgNames":[ORG,"Юг","Запад","Восток"],"groups":[],"catalog":[]}})).unwrap();
    fs::create_dir(&profile).unwrap();
    let reserve = root.path().join("v4-reserve.sqlite3");
    legacy.backup_sqlite_verified(&reserve).unwrap();
    Storage::prepare_report_parts_v6_copy(&reserve, &profile.join("reports.sqlite3")).unwrap();
    let (lease, restored) = AppRestoreLock::acquire_for_startup(&profile).unwrap();
    assert!(restored.is_none());
    let runtime = Runtime::new(profile.clone()).unwrap();
    let token = runtime.status().unwrap().workspace_token;
    let sources = runtime.execute(Some(&token), Access::PersonalOnly, |store| {
        assert!(store.personal_parts_read_only && !store.parts_checkout);
        PartsSource::list(&store.connect()?).map_err(err)
    }).unwrap();
    (root, profile, lease, runtime, sources)
}

fn invoke(runtime: &Runtime, lease: &AppRestoreLock, token: &str, file: &Path, days: &[&str], source_id: &str,
    expected: Option<(&str, &PartsImportConfirmation)>,
) -> Result<PartsImportReview, String> {
    runtime.smoke_personal_excel(lease, token, file.to_str().unwrap(), &options(days), source_id, expected, &ImportJob::new(), |root| {
        let profile = root.canonicalize().map_err(err)?;
        if file.canonicalize().map_err(err)?.parent() != Some(profile.as_path()) {
            return Err("Fixture outside personal profile".into());
        }
        Ok(())
    })
}

const CONFIRM: PartsImportConfirmation = PartsImportConfirmation {
    replace_part: true, accept_other_source: false, accept_quality: true,
};

fn revision(runtime: &Runtime, token: &str) -> i64 {
    runtime.execute(Some(token), Access::PersonalOnly, Storage::revision).unwrap()
}

#[test]
fn personal_excel_applies_a_and_b_independently_and_preserves_the_pair_rules_after_restart() {
    let (root, profile, lease, runtime, sources) = fixture();
    let token = runtime.status().unwrap().workspace_token;
    let a = profile.join("a.xlsx");
    let b = profile.join("b.xlsx");
    let zero = profile.join("zero.xlsx");
    let replacement = profile.join("a-replacement.xlsx");
    workbook(&a, &[&[[ORG,"15",""],["Монтаж","10","100"],["Монтаж","5",""]]]);
    workbook(&b, &[&[[ORG,"0","60"],["Монтаж","","60"]]]);
    workbook(&zero, &[&[[ORG,"0","0"],["Монтаж","0","0"]]]);
    workbook(&replacement, &[&[[ORG,"15","100"],["Монтаж","10","100"],["Монтаж","5",""]]]);

    let save = |file: &Path, day: &str, index: usize| {
        let previous = revision(&runtime, &token);
        let id = &sources[index].id;
        let preview = invoke(&runtime, &lease, &token, file, &[day], id, None).unwrap();
        assert_eq!(revision(&runtime, &token), previous, "review must roll back");
        let applied = invoke(&runtime, &lease, &token, file, &[day], id, Some((&preview.review_token, &CONFIRM))).unwrap();
        assert_eq!(preview.changed_count, applied.changed_count);
        applied
    };
    let first = save(&a, DAY, 0);
    assert_eq!(first.changed_count, 1);
    let day = &first.sample_days[0];
    assert_eq!((day.source_amount, day.combined_amount), (None, None));
    assert_eq!(day.source_incomplete_amount.as_ref().unwrap().known_amount, Some(100.));
    assert_eq!(day.combined_incomplete_amount.as_ref().unwrap().known_amount, Some(100.));
    let rejected = invoke(&runtime, &lease, &token, &b, &[DAY], &sources[1].id, None).unwrap();
    assert_eq!(rejected.quality.issues, 1);
    let day = &rejected.sample_days[0];
    assert_eq!((day.source_amount, day.combined_amount), (Some(60.), None));
    assert!(day.source_incomplete_amount.is_none());
    assert_eq!(day.combined_incomplete_amount.as_ref().unwrap().known_amount, Some(160.));
    let unchanged = revision(&runtime, &token);
    let no_ack = PartsImportConfirmation { accept_quality: false, ..CONFIRM };
    assert!(invoke(&runtime, &lease, &token, &b, &[DAY], &sources[1].id,
        Some((&rejected.review_token, &no_ack))).err().expect("rejected without acknowledgment").contains("Подтвердите замечания"));
    assert_eq!(revision(&runtime, &token), unchanged);
    assert_eq!(save(&b, DAY, 1).changed_count, 1);

    let b_row = |runtime: &Runtime, token: &str| runtime.execute(Some(token), Access::PersonalOnly, |store| {
        store.connect()?.query_row(
            "SELECT count,amount,issues,hex(content_sha256) FROM daily_report_part_rows
             JOIN daily_report_part_quality USING(day,source_id) JOIN daily_report_parts USING(day,source_id)
             WHERE day=?1 AND source_id=?2", [DAY, &sources[1].id], |row| Ok((row.get::<_,Option<f64>>(0)?,
                 row.get::<_,f64>(1)?, row.get::<_,String>(2)?, row.get::<_,String>(3)?)),
        ).map_err(err)
    }).unwrap();
    let saved_b = b_row(&runtime, &token);
    assert_eq!((saved_b.0, saved_b.1), (None, 60.));
    assert!(saved_b.2.contains("Количество не указано: сумма учтена"));
    assert_eq!(save(&replacement, DAY, 0).replacement_count, 1);
    let increased = profile.join("a-increased.xlsx");
    workbook(&increased, &[&[[ORG,"15","130"],["Монтаж","10","130"],["Монтаж","5",""]]]);
    let unchanged = revision(&runtime, &token);
    let preview = invoke(&runtime, &lease, &token, &increased, &[DAY], &sources[0].id, None).unwrap();
    let day = &preview.sample_days[0];
    assert_eq!((day.previous_amount, day.source_amount, day.combined_amount), (None, None, None));
    assert_eq!(day.previous_incomplete_amount.as_ref().unwrap().known_amount, Some(100.));
    assert_eq!(day.source_incomplete_amount.as_ref().unwrap().known_amount, Some(130.));
    assert_eq!(day.combined_incomplete_amount.as_ref().unwrap().known_amount, Some(190.));
    let unknown = profile.join("unknown.xlsx");
    workbook(&unknown, &[&[[ORG,"1",""],["Монтаж","1",""]]]);
    let preview = invoke(&runtime, &lease, &token, &unknown, &[NEXT], &sources[0].id, None).unwrap();
    let day = &preview.sample_days[0];
    assert_eq!((day.source_amount, day.combined_amount), (None, None));
    assert!(day.source_incomplete_amount.as_ref().unwrap().known_amount.is_none());
    assert!(day.combined_incomplete_amount.as_ref().unwrap().known_amount.is_none());
    assert_eq!(revision(&runtime, &token), unchanged);

    let zero = save(&zero, NEXT, 0);
    assert_eq!(zero.changed_count, 1);
    let day = &zero.sample_days[0];
    assert_eq!((day.source_amount, day.combined_amount), (Some(0.), Some(0.)));
    assert!(day.source_incomplete_amount.is_none() && day.combined_incomplete_amount.is_none());
    let latest = revision(&runtime, &token);
    assert_eq!(save(&replacement, DAY, 0).changed_count, 0);
    assert_eq!(revision(&runtime, &token), latest);
    assert_eq!(b_row(&runtime, &token), saved_b);
    drop(runtime);
    drop(lease);

    let (_lease, _) = AppRestoreLock::acquire_for_startup(&profile).unwrap();
    let runtime = Runtime::new(profile).unwrap();
    let reopened = runtime.status().unwrap();
    assert!(!reopened.report_parts && reopened.generation.is_none());
    let token = &reopened.workspace_token;
    assert_eq!(b_row(&runtime, token), saved_b);
    runtime.execute(Some(token), Access::CachedIndex, |store| store.analysis_index_settings(latest)).unwrap();
    runtime.execute_cached_read(Some(token), None, |store| {
        for (day, expected) in [(DAY, (Some(15.), Some(160.))), (NEXT, (Some(0.), Some(0.)))] {
            let query: DailySummaryRequest = serde_json::from_value(json!({"revision":latest,"data":{},
                "organizations":[ORG],"base":{"from":day,"to":day},"current":{"from":day,"to":day}})).unwrap();
            let summary = store.analysis_daily_summary(&query, &[], &[], None)?.current;
            assert_eq!((summary.available_total.count, summary.available_total.amount), expected);
        }
        let query: DailyChangesRequest = serde_json::from_value(json!({"scope":{
            "revision":latest,"data":{},"organizations":[ORG],"base":{"from":DAY,"to":DAY},
            "current":{"from":DAY,"to":DAY}},"metric":"amount","percent":0,"min_count":0,
            "min_amount":0,"kind":"all","search":"","sort":"delta","page":0})).unwrap();
        let csv = root.path().join("personal.csv");
        store.analysis_daily_summary_csv(&query, &csv, None)?;
        let csv = fs::read_to_string(csv).unwrap();
        assert!(csv.contains(r#""Итого";"160";"15";"100";"10,666666666666666""#));
        assert!(csv.contains(r#""Север";"160";"15";"100";"10""#));
        Ok(())
    }).unwrap();
}

#[test]
fn personal_excel_rechecks_profile_token_revision_file_and_rolls_back_multiple_days() {
    let (_root, profile, lease, runtime, sources) = fixture();
    let token = runtime.status().unwrap().workspace_token;
    let file = profile.join("two-days.xlsx");
    let first = [[ORG,"1","20"],["Монтаж","1","20"]];
    let second = [[ORG,"1","30"],["Монтаж","1","30"]];
    workbook(&file, &[&first, &second]);
    let days = [DAY, NEXT];
    let source = &sources[0].id;
    let initial = revision(&runtime, &token);
    let preview = invoke(&runtime, &lease, &token, &file, &days, source, None).unwrap();
    assert_eq!((preview.report_count, preview.changed_count), (2,2));
    let apply = |token: &str, id: &str| invoke(&runtime, &lease, token, &file, &days, id,
        Some((&preview.review_token, &CONFIRM)));
    assert!(apply("stale-profile-token", source).is_err());
    assert!(apply(&token, &sources[1].id).is_err());
    let other = profile.parent().unwrap().join("foreign.xlsx");
    fs::copy(&file, &other).unwrap();
    assert!(invoke(&runtime, &lease, &token, &other, &days, source,
        Some((&preview.review_token, &CONFIRM))).is_err());
    let original = fs::read(&file).unwrap();
    workbook(&file, &[&second, &first]);
    assert!(apply(&token, source).err().expect("rejected changed workbook").contains("изменились"));
    fs::write(&file, original).unwrap();

    let conn = Connection::open(profile.join("reports.sqlite3")).unwrap();
    conn.execute_batch("CREATE TRIGGER reject_second_day BEFORE INSERT ON daily_report_parts
        WHEN NEW.day='2024-01-07' BEGIN SELECT RAISE(ABORT,'second day refused'); END;").unwrap();
    assert!(apply(&token, source).err().expect("rejected second day").contains("second day refused"));
    assert_eq!(revision(&runtime, &token), initial);
    conn.execute_batch("DROP TRIGGER reject_second_day;").unwrap();
    conn.execute("UPDATE storage_revision SET revision=revision+1 WHERE singleton=1", []).unwrap();
    assert!(apply(&token, source).err().expect("rejected stale revision").contains("изменились"));
    let saved: i64 = conn.query_row("SELECT count(*) FROM reports", [], |row| row.get(0)).unwrap();
    assert_eq!(saved, 0);
    assert_eq!(revision(&runtime, &token), initial + 1);
    let current = invoke(&runtime, &lease, &token, &file, &days, source, None).unwrap();
    let pending = profile.join(".analiz-restore-pending.json");
    fs::write(&pending, "unreadable fixture request").unwrap();
    assert!(invoke(&runtime, &lease, &token, &file, &days, source,
        Some((&current.review_token, &CONFIRM))).err().expect("rejected pending switch").contains("запрос восстановления"));
    assert_eq!(revision(&runtime, &token), initial + 1);
    fs::remove_file(pending).unwrap();
    assert_eq!(invoke(&runtime, &lease, &token, &file, &days, source,
        Some((&current.review_token, &CONFIRM))).unwrap().changed_count, 2);
    let saved: i64 = conn.query_row("SELECT count(*) FROM reports", [], |row| row.get(0)).unwrap();
    assert_eq!(saved, 2);
}

#[test]
fn personal_excel_status_is_available_and_cancellation_stops_preparation() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (_root, profile, lease, runtime, sources) = fixture();
    let workspace = runtime.status().unwrap().workspace_token;
    let file = profile.join("cancel-preparation.xlsx");
    workbook(&file, &[&[[ORG, "1", "20"], ["Монтаж", "1", "20"]]]);
    let revision_before = revision(&runtime, &workspace);
    let job = ImportJob::new();

    std::thread::scope(|threads| {
        let (entered, preparation) = mpsc::channel();
        let (resume, proceed) = mpsc::channel();
        let (runtime, lease, workspace, job) = (&runtime, &lease, &workspace, &job);
        let source = file.to_str().unwrap();
        let id = &sources[0].id;
        let worker = threads.spawn(move || {
            let calls = std::cell::Cell::new(0);
            runtime.smoke_personal_excel(lease, workspace, source, &options(&[DAY]), id,
                None, job, |_| {
                    let count = calls.get() + 1;
                    calls.set(count);
                    if count == 2 {
                        entered.send(()).map_err(err)?;
                        proceed.recv().map_err(err)?;
                    }
                    Ok(())
                })
        });
        preparation.recv_timeout(Duration::from_secs(10)).unwrap();
        // This is the actual guard Runtime::status needs. Check it before a
        // blocking status call so a regression cannot deadlock the fixture.
        assert!(runtime.state.try_read().is_ok());
        assert_eq!(runtime.status().unwrap().workspace_token, *workspace);
        assert!(job.cancel());
        resume.send(()).unwrap();
        assert!(worker.join().unwrap().err().unwrap().contains("cancelled"));
    });
    assert_eq!(revision(&runtime, &workspace), revision_before);
}

#[test]
fn personal_excel_cancellation_rolls_back_both_days_and_late_cancel_keeps_commit() {
    let (_root, profile, lease, runtime, sources) = fixture();
    let workspace = runtime.status().unwrap().workspace_token;
    let file = profile.join("cancel-commit.xlsx");
    let first = [[ORG, "1", "20"], ["Монтаж", "1", "20"]];
    let second = [[ORG, "1", "30"], ["Монтаж", "1", "30"]];
    workbook(&file, &[&first, &second]);
    let days = [DAY, NEXT];
    let source = &sources[0].id;
    let revision_before = revision(&runtime, &workspace);
    let preview = invoke(&runtime, &lease, &workspace, &file, &days, source, None).unwrap();
    assert_eq!(preview.changed_count, 2);

    let cancelled = ImportJob::new();
    let checks = std::cell::Cell::new(0);
    let expected = Some((preview.review_token.as_str(), &CONFIRM));
    let result = runtime.smoke_personal_excel(&lease, &workspace, file.to_str().unwrap(), &options(&days), source,
        expected, &cancelled, |_| {
            checks.set(checks.get() + 1);
            if checks.get() == 4 {
                // Both writes have executed inside the transaction, before commit.
                assert!(cancelled.cancel());
            }
            Ok(())
        });
    assert_eq!(checks.get(), 4);
    assert!(result.err().unwrap().contains("cancelled"));
    assert_eq!(revision(&runtime, &workspace), revision_before);
    let conn = Connection::open(profile.join("reports.sqlite3")).unwrap();
    let amount = || conn.query_row("SELECT sum(amount) FROM daily_report_part_rows WHERE day=?1",
        [DAY], |row| row.get::<_, Option<f64>>(0)).unwrap();
    assert_eq!(amount(), None);
    assert_eq!(conn.query_row("SELECT count(*) FROM daily_report_parts", [], |r| r.get::<_,i64>(0)).unwrap(), 0);

    let committed = ImportJob::new();
    let result = runtime.smoke_personal_excel(&lease, &workspace, file.to_str().unwrap(), &options(&days),
        source, expected, &committed, |_| Ok(())).unwrap();
    assert_eq!(result.changed_count, 2);
    assert!(!committed.cancel());
    let committed_revision = revision(&runtime, &workspace);
    let repeat = invoke(&runtime, &lease, &workspace, &file, &days, source, None).unwrap();
    assert_eq!(invoke(&runtime, &lease, &workspace, &file, &days, source,
        Some((&repeat.review_token, &CONFIRM))).unwrap().changed_count, 0);
    assert_eq!(revision(&runtime, &workspace), committed_revision);
    assert_eq!(amount(), Some(20.));
    assert_eq!(conn.query_row("SELECT count(*) FROM daily_report_parts", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
}

#[test]
fn personal_excel_transaction_and_updater_install_exclude_each_other() {
    let (_root, profile, lease, runtime, sources) = fixture();
    let workspace = runtime.status().unwrap().workspace_token;
    let file = profile.join("update-race.xlsx");
    workbook(&file, &[&[[ORG, "1", "20"], ["Монтаж", "1", "20"]]]);
    let source = &sources[0].id;
    let revision_before = revision(&runtime, &workspace);
    let preview = invoke(&runtime, &lease, &workspace, &file, &[DAY], source, None).unwrap();
    let expected = Some((preview.review_token.as_str(), &CONFIRM));

    // A worker may reach the transaction after installation acquired the
    // gate. It must return while the fake installer still holds the gate.
    lease.install_update(|| {
        std::thread::scope(|threads| {
            let apply = threads.spawn(|| invoke(&runtime, &lease, &workspace, &file, &[DAY], source, expected));
            let refusal = apply.join().unwrap().err().unwrap();
            assert!(refusal.contains("установки обновления"), "{refusal}");
        });
        Ok(())
    }).unwrap();
    assert_eq!(revision(&runtime, &workspace), revision_before);

    // In the opposite order, try the updater while Excel has provisionally
    // written the report and is performing the final check before commit.
    let job = ImportJob::new();
    let checks = std::cell::Cell::new(0);
    let receipt = runtime.smoke_personal_excel(&lease, &workspace, file.to_str().unwrap(), &options(&[DAY]),
        source, expected, &job, |_| {
            checks.set(checks.get() + 1);
            if checks.get() == 4 {
                let refusal = lease.install_update::<()>(|| panic!("installer reached with an active Excel transaction"))
                    .unwrap_err();
                assert!(refusal.contains("установки обновления"), "{refusal}");
            }
            Ok(())
        }).unwrap();
    assert_eq!(checks.get(), 4);
    assert_eq!(receipt.changed_count, 1);
    assert!(!job.cancel());
    let committed = revision(&runtime, &workspace);
    assert!(committed > revision_before);
    lease.install_update(|| Ok(())).unwrap();
    assert_eq!(revision(&runtime, &workspace), committed);
}

#[test]
fn personal_source_rename_preserves_parts_and_rejects_old_context() {
    let (root, profile, lease, runtime, sources) = fixture();
    let token = runtime.status().unwrap().workspace_token;
    let a = &sources[0].id;
    let b = &sources[1].id;
    for (index, (id, count, amount)) in [(a, "1", "130"), (b, "", "60")].into_iter().enumerate() {
        let file = profile.join(format!("rename-{index}.xlsx"));
        workbook(&file, &[&[[ORG, "1", amount], ["Монтаж", count, amount]]]);
        let preview = invoke(&runtime, &lease, &token, &file, &[DAY], id, None).unwrap();
        invoke(&runtime, &lease, &token, &file, &[DAY], id, Some((&preview.review_token, &CONFIRM))).unwrap();
    }
    let read_parts = |runtime: &Runtime, token: &str| runtime.execute(Some(token), Access::PersonalOnly, |store| {
        store.connect()?.query_row(
            "SELECT
                (SELECT sum(amount) FROM daily_report_part_rows WHERE source_id=?1),
                (SELECT sum(amount) FROM daily_report_part_rows WHERE source_id=?2),
                (SELECT sum(amount) FROM report_rows),
                (SELECT json_group_array(json_array(day,source_id,hex(file_sha256),hex(content_sha256)))
                 FROM (SELECT * FROM daily_report_parts ORDER BY day,source_id)),
                (SELECT json_group_array(json_array(day,source_id,organization))
                 FROM (SELECT * FROM daily_report_part_organizations ORDER BY day,source_id,organization)),
                (SELECT json_group_array(json_array(day,source_id,issues))
                 FROM (SELECT * FROM daily_report_part_quality ORDER BY day,source_id))",
            [a, b],
            |r| Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?,
                r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?)),
        ).map_err(err)
    }).unwrap();
    let before = read_parts(&runtime, &token);
    assert_eq!((before.0, before.1, before.2), (130., 60., 190.));
    let old_revision = revision(&runtime, &token);
    let rename = |workspace: &str, rev: i64, id: &str, name: &str| {
        runtime.diagnostic_personal_rename_source(&lease, workspace, rev, id, name, |_| Ok(()))
    };
    for (workspace, rev, id, name) in [
        ("stale", old_revision, a.as_str(), "Тест"),
        (token.as_str(), old_revision - 1, a.as_str(), "Тест"),
        (token.as_str(), old_revision, "unknown", "Тест"),
        (token.as_str(), old_revision, a.as_str(), "  "),
        (token.as_str(), old_revision, a.as_str(), sources[1].name.as_str()),
    ] {
        assert!(rename(workspace, rev, id, name).is_err());
        assert_eq!(revision(&runtime, &token), old_revision);
    }
    lease.install_update(|| {
        assert!(rename(&token, old_revision, a, "Тест").unwrap_err().contains("установки обновления"));
        Ok(())
    }).unwrap();
    let marker = profile.join(".analiz-restore-pending.json");
    fs::write(&marker, b"invalid synthetic marker").unwrap();
    assert!(rename(&token, old_revision, a, "Тест").unwrap_err().contains("запрос восстановления"));
    fs::remove_file(marker).unwrap();

    let receipt = rename(&token, old_revision, a, "  Подрядчик  ").unwrap();
    assert_eq!(receipt.revision, old_revision + 1);
    assert_eq!((receipt.sources[0].id.as_str(), receipt.sources[0].name.as_str()), (a.as_str(), "Подрядчик"));
    assert_eq!((receipt.sources[1].id.as_str(), receipt.sources[1].name.as_str()),
        (b.as_str(), sources[1].name.as_str()));
    assert_eq!(rename(&token, receipt.revision, a, "Подрядчик").unwrap().revision, receipt.revision);
    assert_eq!(read_parts(&runtime, &token), before);

    let shared = root.path().join("share");
    fs::create_dir(&shared).unwrap();
    runtime.grant(shared.clone()).unwrap();
    let connected = runtime.connect(&shared).unwrap();
    assert_ne!(connected.workspace_token, token);
    assert!(rename(&connected.workspace_token, receipt.revision, a, "Тест").is_err());
    assert!(rename(&token, receipt.revision, a, "Тест").is_err());
    let returned = runtime.disconnect(Some(&connected.workspace_token)).unwrap();
    assert_ne!(returned.workspace_token, token);
    assert_eq!(read_parts(&runtime, &returned.workspace_token), before);
    drop(runtime);
    drop(lease);

    let (_lease, _) = AppRestoreLock::acquire_for_startup(&profile).unwrap();
    let reopened = Runtime::new(profile).unwrap();
    let token = reopened.status().unwrap().workspace_token;
    assert_eq!(read_parts(&reopened, &token), before);
    reopened.execute(Some(&token), Access::PersonalOnly, |store| {
        let sources = PartsSource::list(&store.connect()?).map_err(err)?;
        assert_eq!((sources[0].id.as_str(), sources[0].name.as_str()), (a.as_str(), "Подрядчик"));
        Ok(())
    }).unwrap();
}
