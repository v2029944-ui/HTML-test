use super::*;

pub(super) fn startup_child_action(root: &Path, action: &str) {
    use shared_runtime::Access;

    if matches!(action, "ordinary-v6" | "ordinary-v6-clean" | "ordinary-v4") {
        assert_ordinary_start(root, action);
        process::exit(75);
    }
    if action == "interrupt-preparation" {
        let (_lease, _, runtime) = ordinary_runtime(root);
        let status = runtime.status().unwrap();
        let token = Some(status.workspace_token.as_str());
        let bootstrap = runtime.execute(token, Access::Read, Storage::prepare_management_bootstrap).unwrap();
        let headers = runtime.execute(token, Access::CachedIndex, |store| {
            store.index_unified_startup_page(bootstrap.revision, "day".into(), None, 20, &ManagementJob::new())
        }).unwrap();
        assert_eq!(headers.len(), 20);
        process::exit(76);
    }
}

fn v6_with_compound_day(root: &Path) {
    save(root, payload(100, "Исходное имя"));
    // Ordinary v4 can prepare its indexes before the reviewed snapshot.
    let legacy = Storage::new(root.into()).unwrap();
    let revision = legacy.revision().unwrap();
    legacy.index_unified_startup_page(revision, "day".into(), None, 20, &ManagementJob::new()).unwrap();
    legacy.analysis_index_settings(revision).unwrap();
    drop(legacy);
    arm_from_live(root);
    let (lease, outcome) = startup(root).unwrap();
    assert!(matches!(outcome, Startup::PersonalReady(6)));
    assert!(!request_file(root).exists());
    let mut conn = Connection::open(root.join(LIVE)).unwrap();
    let source = |slot| conn.query_row(
        "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get::<_, String>(0),
    ).unwrap();
    let (a, b) = (source(1), source(2));
    for (id, amount, file) in [(&a, 130., 1), (&b, 60., 2)] {
        let revision = read_model::revision(&conn).unwrap();
        let part = report_parts::DayPart {
            day: "2024-01-02",
            source_id: id,
            file_sha256: [file; 32],
            organizations: &["СМУ16"],
            rows: &[report_parts::PartRow {organization: "СМУ16", work: "Ремонт", count: Some(1.), amount: Some(amount)}],
        };
        assert_eq!(report_parts::apply_day_part(&mut conn, revision, &part, false).unwrap(),
            report_parts::PartChange::Published);
    }
    let (total, count): (f64, i64) = conn.query_row(
        "SELECT sum(amount),count(DISTINCT report_id) FROM report_rows WHERE report_id=(
            SELECT report_id FROM composed_report_days WHERE day='2024-01-02')",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!((total, count), (190., 1));
    drop(conn);
    drop(lease);
}


fn ordinary_runtime(root: &Path) -> (AppRestoreLock, Option<RestoreLaunchResult>, shared_runtime::Runtime) {
    let (lease, restored) = AppRestoreLock::acquire_for_startup(root).unwrap();
    let runtime = shared_runtime::Runtime::with_cache(root.to_owned(), root.join("shared-runtime")).unwrap();
    (lease, restored, runtime)
}

fn assert_ordinary_start(root: &Path, action: &str) {
    use shared_runtime::Access;

    let v6 = action != "ordinary-v4";
    let (_lease, restored, runtime) = ordinary_runtime(root);
    assert!(restored.is_none());
    assert!(AppRestoreLock::acquire(root).is_err());
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    assert_eq!(status.mode, "personal");
    assert!(!status.report_parts && !status.daily_source_filters);
    assert!(!request_file(root).exists());
    let expected = payload(100, "Исходное имя");
    runtime.execute(token, Access::Read, |store| {
        let data = store.load()?;
        assert_eq!(data["reports"][0], expected["reports"][0]);
        assert_eq!(data["settings"], expected["settings"]);
        let conn = store.connect()?;
        assert_eq!(read_schema_version(&conn)?, if v6 { 6 } else { 4 });
        assert_eq!(conn.is_readonly("main").map_err(err)?, v6);
        Ok(())
    }).unwrap();
    let (_, indexed) = prepare_like_frontend(&runtime);
    if !v6 {
        return;
    }
    assert_eq!(indexed, usize::from(action == "ordinary-v6"));
    assert_eq!(personal_projection::writer_opens(), if action == "ordinary-v6" { [1, 0, 1] } else { [0; 3] });

    runtime.execute(token, Access::CachedRead, |store| {
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get::<_, String>(0),
        ).map_err(err);
        for (id, amount) in [(Some(source(1)?), 130.), (Some(source(2)?), 60.), (None, 190.)] {
            let request: analytics::DailySummaryRequest = serde_json::from_value(json!({
                "revision":revision, "data":{"source_id":id}, "organizations":["СМУ16"],
                "base":{"from":"2024-01-02","to":"2024-01-02"},
                "current":{"from":"2024-01-01","to":"2024-01-01"}
            })).map_err(err)?;
            let summary = store.analysis_daily_summary(&request, &[], &[], None).map_err(err)?;
            assert_eq!(summary.base.total.amount, Some(amount));
            assert_eq!(summary.base.available_reports, 1);
            let legacy_amount = if request.data.source_id.is_none() { Some(100.) } else { None };
            assert_eq!(summary.current.total.amount, legacy_amount);
        }
        Ok(())
    }).unwrap();

    for operation in [Access::Write, Access::Local, Access::ManualPeriodWrite] {
        assert!(runtime.execute::<()>(token, operation, |_| panic!("personal v6 must not dispatch writes"))
            .unwrap_err().contains("только для чтения"));
    }
    assert!(runtime.execute(token, Access::CachedIndex, |store| {
        store.set_folder(root.to_str().unwrap().into())
    }).is_err());
    assert!(runtime.execute(token, Access::Read, Storage::invalidate_import_previews_after_restore)
        .unwrap_err().contains("только для чтения"));
}

const ARCHIVED_PERIODS: [(&str, &str, &str, &str, f64); 2] = [
    ("week", "old-week", "2024-01-08", "2024-01-14", 700.),
    ("month", "old-month", "2024-02-01", "2024-02-29", 2900.),
];

fn save_period_archives(root: &Path) {
    let mut data = payload(100, "Исходное имя");
    for (kind, id, start, end, amount) in ARCHIVED_PERIODS {
        data["reports"].as_array_mut().unwrap().push(json!({
            "id": id, "type": kind, "start": start, "end": end,
            "rows": [{"work": "Ремонт", "organization": "СМУ16", "count": 1, "amount": amount}],
        }));
    }
    save(root, data);
}

#[test]
fn personal_v6_keeps_period_archives_out_of_daily_summary() {
    use crate::storage::ManagementReportFilter;
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    save_period_archives(root);
    arm_from_live(root);
    let (lease, outcome) = startup(root).unwrap();
    assert!(matches!(outcome, Startup::PersonalReady(6)));
    drop(lease);

    let live = root.join(LIVE);
    let protected = protected_rows(&live);
    for _ in 0..2 {
        let (_lease, _, runtime) = ordinary_runtime(root);
        let (revision, _) = prepare_like_frontend(&runtime);
        let bytes = fs::read(&live).unwrap();
        let status = runtime.status().unwrap();
        let token = Some(status.workspace_token.as_str());
        runtime.execute(token, Access::Read, |store| {
            for (kind, id, start, end, amount) in ARCHIVED_PERIODS {
                let filter = ManagementReportFilter {
                    report_type: Some(kind.into()),
                    ..ManagementReportFilter::default()
                };
                let archive = store.management_report_page(revision, &filter, None, 20)?;
                assert_eq!(archive.len(), 1);
                let header = &archive[0];
                assert_eq!((header.id.as_str(), header.report_type.as_str()), (id, kind));
                assert_eq!((header.start.as_str(), header.end.as_str()), (start, end));
                assert_eq!(header.amount, Some(amount));
                let details = store.management_report_rows_window(revision, id, 0, 20)?;
                assert_eq!(details.total_rows, 1);
                assert_eq!(details.rows[0].amount, Some(amount));

                let request: analytics::DailySummaryRequest = serde_json::from_value(json!({
                    "revision": revision, "data": {}, "organizations": ["СМУ16"],
                    "base": {"from": "2024-01-01", "to": "2024-01-01"},
                    "current": {"from": start, "to": end},
                })).map_err(err)?;
                let summary = store.analysis_daily_summary(&request, &[], &[], None).map_err(err)?;
                assert_eq!((summary.base.available_reports, summary.base.total.amount), (1, Some(100.)));
                assert_eq!((summary.current.available_reports, summary.current.total.amount), (0, None));
            }
            Ok(())
        }).unwrap();
        assert!(fs::read(&live).unwrap() == bytes, "archive reads changed reports.sqlite3");
        assert_eq!(protected_rows(&live), protected);
    }
}

#[test]
fn personal_v6_period_workbook_preview_is_read_only_and_pinned_to_workspace() {
    use crate::storage::{import_apply_tests, import_wide_apply_tests};
    use analiz_import_core::{ImportMode, Limits, StageArea, WideOptions};
    use shared_runtime::Access;
    use std::sync::{atomic::AtomicBool, Arc};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    save_period_archives(root);
    let scratch = tempfile::tempdir_in(root).unwrap();
    let area = StageArea::open(scratch.path().to_owned()).unwrap();
    let triple = root.join("triple.xlsx");
    import_apply_tests::fixture(&triple, 1);

    let legacy = Storage::new(root.into()).unwrap();
    let archived_revision = legacy.revision().unwrap();
    let triple_week = import_apply_tests::prepared(&area, &triple, "week", "2024-01-08");
    assert_eq!(legacy.preview_import(&triple_week).unwrap().counts().replacements, 1);
    assert!(legacy.preview_personal_period_import(&triple_week).is_err());
    drop(legacy);

    arm_from_live(root);
    let (lease, outcome) = startup(root).unwrap();
    assert!(matches!(outcome, Startup::PersonalReady(6)));
    drop(lease);
    let (_lease, _, runtime) = ordinary_runtime(root);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    let live = root.join(LIVE);
    let bytes = fs::read(&live).unwrap();
    let protected = protected_rows(&live);
    runtime.execute(token, Access::PersonalOnly, |store| {
        assert!(store.connect()?.is_readonly("main").map_err(err)?);
        assert!(store.preview_import(&triple_week).err().unwrap().contains("только для чтения"));

        let cancel = Arc::new(AtomicBool::new(false));
        let pair = root.join("pairs.xlsx");
        for (kind, _, start, end, _) in ARCHIVED_PERIODS {
            let classic = import_apply_tests::prepared(&area, &triple, kind, start);
            import_wide_apply_tests::fixture_at(&pair, 1, false, false, false, start, "Работа");
            let mut stage = area.ingest(&pair, Limits::default(), &cancel, |_| {}).map_err(err)?;
            stage.convert_wide(&WideOptions { kind: kind.into(), ..WideOptions::default() },
                cancel.clone(), |_| {}).map_err(err)?;
            let wide = stage.prepare(&cancel, |_| {}).map_err(err)?;
            for book in [&classic, &wide] {
                let head = book.next_report(0).map_err(err)?.unwrap();
                assert_eq!((head.kind.as_str(), head.start.as_str(), head.end.as_str()), (kind, start, end));
                assert!(head.rows > 0);
                let review = store.preview_personal_period_import(book)?;
                assert_eq!(review.revision(), archived_revision);
                assert_eq!(review.counts().replacements, 1);
                assert_eq!(review.counts().new_reports, 0);
            }
        }
        let day = import_apply_tests::prepared(&area, &triple, "day", "2024-01-01");
        assert!(store.preview_personal_period_import(&day).err().unwrap().contains("только недельных"));
        let mut stage = area.ingest(&triple, Limits::default(), &cancel, |_| {}).map_err(err)?;
        stage.convert_legacy(&analiz_import_core::LegacyOptions {
            kind: "week".into(), start: "2024-01-08".into(), sheet: "xl/worksheets/sheet1.xml".into(),
            organizations: WideOptions::default().organizations, period_dates: None,
            mappings: Some(vec![analiz_import_core::TripleMapping {
                header_row: 1, work_col: 1, count_col: 2, amount_col: 3,
            }]),
        }, &cancel, |_| {}).map_err(err)?;
        let folder = stage.prepare_with_mode(ImportMode::Folder, &cancel, |_| {}).map_err(err)?;
        assert!(store.preview_personal_period_import(&folder).is_err());
        Ok(())
    }).unwrap();

    for access in [Access::Write, Access::ManualPeriodWrite, Access::Local] {
        let error = runtime.execute::<()>(token, access, |_| panic!("personal write was dispatched")).unwrap_err();
        assert!(error.contains("только для чтения"));
    }
    let updated = runtime.disconnect(token).unwrap();
    assert_ne!(updated.workspace_token, status.workspace_token);
    let error = runtime.execute::<()>(token, Access::PersonalOnly, |_| panic!("stale preview was dispatched")).unwrap_err();
    assert!(error.contains("Выбранная база изменилась"));
    assert!(fs::read(&live).unwrap() == bytes, "preview changed reports.sqlite3");
    assert_eq!(protected_rows(&live), protected);
}

#[test]
fn prepared_personal_v6_reads_twice_through_runtime_after_v2() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    v6_with_compound_day(root);
    let live = root.join(LIVE);
    let confirmed = protected_rows(&live);
    run_child(root, "ordinary-v6", 75);
    assert_eq!(protected_rows(&live), confirmed);
    let file = fs::read(&live).unwrap();
    run_child(root, "ordinary-v6-clean", 75);
    assert_eq!(fs::read(&live).unwrap(), file);
    assert_eq!(protected_rows(&live), confirmed);

    // Simulate a later update through the existing part writer on the fixture.
    let mut writer = Connection::open(&live).unwrap();
    let source: String = writer.query_row("SELECT id FROM report_data_sources WHERE slot=1", [], |row| row.get(0)).unwrap();
    let revision = read_model::revision(&writer).unwrap();
    let part = report_parts::DayPart {
        day: "2024-01-02", source_id: &source, file_sha256: [3; 32], organizations: &["СМУ16"],
        rows: &[report_parts::PartRow {organization: "СМУ16", work: "Ремонт", count: Some(1.), amount: Some(140.)}],
    };
    assert_eq!(report_parts::apply_day_part(&mut writer, revision, &part, false).unwrap(), report_parts::PartChange::Published);
    drop(writer);
    let after_import = protected_rows(&live);
    let (_lease, _, runtime) = ordinary_runtime(root);
    assert_eq!(prepare_like_frontend(&runtime).1, 1);
    assert_eq!(protected_rows(&live), after_import);
}

#[test]
fn ordinary_personal_v4_reopens_after_rollback_and_b_remains_in_archived_v6() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    v6_with_compound_day(root);
    let suffix = format!("{}confirmation.sqlite3", profile_prefix(&fs::canonicalize(root).unwrap()));
    let reserve = root.join(format!("{RESERVE_PREFIX}{suffix}"));
    let incoming_file = format!("{CANDIDATE_PREFIX}rollback-test.sqlite3");
    let retained_file = format!("{RETAINED_PREFIX}rollback-test.sqlite3");
    let incoming_path = root.join(&incoming_file);
    fs::copy(&reserve, &incoming_path).unwrap();
    let outgoing = inspect(&root.join(LIVE)).unwrap();
    let incoming = inspect(&incoming_path).unwrap();
    begin(root, &Request { version: VERSION, incoming_file, retained_file: retained_file.clone(), outgoing, incoming }).unwrap();
    for _ in 0..2 {
        run_child(root, "ordinary-v4", 75);
    }
    let archived = root.join(retained_file);
    let conn = personal_parts::open_sealed_snapshot(&archived).unwrap();
    assert_eq!(read_schema_version(&conn).unwrap(), 6);
    let part_b: f64 = conn.query_row(
        "SELECT sum(x.amount) FROM daily_report_part_rows x
         JOIN report_data_sources s ON s.id=x.source_id WHERE s.slot=2", [], |r| r.get(0),
    ).unwrap();
    assert_eq!(part_b, 60.);
}

#[test]
fn ordinary_entry_preserves_v1_empty_profiles_and_fail_closed_v2() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty-profile");
    let (lease, restored, runtime) = ordinary_runtime(&empty);
    assert!(restored.is_none());
    assert!(!empty.join(LIVE).exists());
    let status = runtime.status().unwrap();
    runtime.execute(Some(&status.workspace_token), Access::Write, |store| store.save(payload(100, "Авто"))).unwrap();
    drop(runtime);
    drop(lease);

    let store = Storage::new(empty.clone()).unwrap();
    let v1 = fs::canonicalize(directory.path()).unwrap().join("v1-test.sqlite3");
    store.backup_sqlite_verified(&v1).unwrap();
    let review = store.restore_preview(&v1).unwrap();
    store.save(payload(170, "Авто")).unwrap();
    store.schedule_restore(&v1, &review.verification).unwrap();
    drop(store);

    let (lease, restored, runtime) = ordinary_runtime(&empty);
    assert!(restored.is_some_and(|result| result.restored));
    let status = runtime.status().unwrap();
    assert_eq!(runtime.execute(Some(&status.workspace_token), Access::Read, Storage::load).unwrap(),
        payload(100, "Авто"));
    drop(runtime);
    drop(lease);

    arm_from_live(&empty);
    fs::rename(empty.join(LIVE), empty.join("displaced-for-test.sqlite3")).unwrap();
    assert!(AppRestoreLock::acquire_for_startup(&empty).is_err());
    assert!(request_file(&empty).exists());
    assert!(!empty.join(LIVE).exists());
}

#[test]
fn personal_v6_does_not_change_the_shared_checkout() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    v6_with_compound_day(root);
    let (_lease, _, runtime) = ordinary_runtime(root);
    let team = tempfile::tempdir().unwrap();
    runtime.grant(team.path().to_owned()).unwrap();
    let shared = runtime.connect(team.path()).unwrap();
    assert_eq!(shared.mode, "shared");
    assert!(!shared.report_parts && !shared.daily_source_filters);
    let token = Some(shared.workspace_token.as_str());
    let team_data = payload(80, "Общая настройка");
    runtime.execute(token, Access::Write, |store| store.save(team_data.clone())).unwrap();
    assert_eq!(runtime.execute(token, Access::Read, Storage::load).unwrap(), team_data);

    let personal = runtime.disconnect(token).unwrap();
    let token = Some(personal.workspace_token.as_str());
    runtime.execute(token, Access::Read, |store| {
        assert_eq!(read_schema_version(&store.connect()?)?, 6);
        Ok(())
    }).unwrap();
}

fn prepare_like_frontend(runtime: &shared_runtime::Runtime) -> (i64, usize) {
    use shared_runtime::Access;
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    let bootstrap = runtime.execute(token, Access::Read, Storage::prepare_management_bootstrap).unwrap();
    let mut processed = 0;
    for kind in ["day", "week", "month"] {
        let mut after: Option<(String, String)> = None;
        loop {
            let page = runtime.execute(token, Access::CachedIndex, |store| {
                store.index_unified_startup_page(
                    bootstrap.revision, kind.into(),
                    after.as_ref().map(|(start, id)| (start.as_str(), id.as_str())),
                    20, &ManagementJob::new(),
                )
            }).unwrap();
            processed += page.len();
            if page.len() < 20 {
                break;
            }
            let last = page.last().unwrap();
            after = Some((last.period_start.clone(), last.id.clone()));
        }
    }
    runtime.execute(token, Access::CachedIndex, |store| store.analysis_index_settings(bootstrap.revision)).unwrap();
    (bootstrap.revision, processed)
}

fn protected_rows(path: &Path) -> impl PartialEq + std::fmt::Debug {
    use rusqlite::types::Value as SqlValue;
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let tables = [
        "SELECT * FROM reports ORDER BY id",
        "SELECT * FROM kv ORDER BY name",
        "SELECT * FROM storage_revision",
        "SELECT * FROM report_data_sources ORDER BY id",
        "SELECT * FROM composed_report_days ORDER BY day",
        "SELECT * FROM daily_report_parts ORDER BY day,source_id",
        "SELECT * FROM daily_report_part_organizations ORDER BY day,source_id,organization",
        "SELECT * FROM daily_report_part_rows ORDER BY day,source_id,row_no",
        "SELECT * FROM sqlite_schema ORDER BY name",
    ].map(|sql| {
        let mut query = conn.prepare(sql).unwrap();
        let columns = query.column_count();
        query.query_map([], |row| (0..columns).map(|i| row.get::<_, SqlValue>(i)).collect::<rusqlite::Result<Vec<_>>>())
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    });
    (read_schema_version(&conn).unwrap(), tables)
}

fn seed_reports(root: &Path, days: usize) {
    let start = chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let mut data = payload(100, "Авто");
    let report = data["reports"][0].clone();
    data["reports"] = Value::Array((0..days).map(|offset| {
        let mut report = report.clone();
        let date = (start + chrono::Duration::days(offset as i64)).to_string();
        report["id"] = format!("day-{offset:04}").into();
        report["start"] = date.clone().into();
        report["end"] = date.into();
        report
    }).collect());
    save(root, data);
    arm_from_live(root);
    assert!(matches!(startup(root).unwrap().1, Startup::PersonalReady(6)));
}

#[test]
fn personal_preparation_resumes_between_batches_and_handles_restored_projections() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    seed_reports(root, 45);
    let live = root.join(LIVE);
    let original = protected_rows(&live);
    run_child(root, "interrupt-preparation", 76);

    let (_lease, _, runtime) = ordinary_runtime(root);
    assert_eq!(prepare_like_frontend(&runtime).1, 25);
    assert_eq!(protected_rows(&live), original);
    drop(runtime);
    drop(_lease);

    let writer = Connection::open(&live).unwrap();
    writer.execute("DELETE FROM management_report_meta WHERE report_id='day-0021'", []).unwrap();
    drop(writer);
    let copied = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(copied.path()).unwrap().join(LIVE);
    let target = Storage::new_personal(root.into()).unwrap();
    let backup = fs::canonicalize(root).unwrap().join("reviewed-for-test.sqlite3");
    target.backup_sqlite_verified(&backup).unwrap();
    let review = target.restore_preview(&backup).unwrap();
    target.restore_verified_copy(&backup, &review.verification, &path).unwrap();
    let (_lease, _, runtime) = ordinary_runtime(copied.path());
    assert_eq!(prepare_like_frontend(&runtime).1, 1);
    assert_eq!(protected_rows(&path), original);
}

#[test]
fn personal_projection_scopes_refuse_original_writes_and_rollback_a_batch() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    seed_reports(root, 2);
    let (_lease, _, runtime) = ordinary_runtime(root);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    runtime.execute(token, Access::Read, |store| personal_projection::assert_denied_sql(store, &[
        "UPDATE reports SET json='{}'", "DELETE FROM kv", "UPDATE storage_revision SET revision=0",
        "DELETE FROM report_data_sources", "DELETE FROM composed_report_days",
        "UPDATE daily_report_parts SET file_sha256=zeroblob(32)",
        "DELETE FROM daily_report_part_organizations", "DELETE FROM daily_report_part_rows",
        "CREATE TABLE anything(id)", "PRAGMA writable_schema=1", "ATTACH ':memory:' AS other",
    ])).unwrap();

    let live = root.join(LIVE);
    let synthetic = Connection::open(&live).unwrap();
    synthetic.execute_batch(
        "CREATE TRIGGER synthetic_forbidden BEFORE INSERT ON management_report_meta
        WHEN NEW.report_id='day-0001' BEGIN UPDATE kv SET json='{}' WHERE name='settings'; END;",
    ).unwrap();
    let original = protected_rows(&live);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    let revision = runtime.execute(token, Access::Read, Storage::revision).unwrap();
    let error = runtime.execute(token, Access::CachedIndex, |store| {
        store.index_unified_startup_page(revision, "day".into(), None, 20, &ManagementJob::new())
    }).unwrap_err();
    assert!(error.contains("not authorized"), "{error}");
    let metadata: i64 = synthetic.query_row("SELECT count(*) FROM management_report_meta", [], |row| row.get(0)).unwrap();
    assert_eq!(metadata, 0);
    assert_eq!(protected_rows(&live), original);
}

#[test]
fn personal_startup_measurement_indexes_only_what_changed() {
    use std::{io::Write, time::Instant};
    use shared_runtime::Access;

    const DAYS: usize = 1096;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    seed_reports(root, DAYS);
    let live = root.join(LIVE);
    let original = protected_rows(&live);
    let measure = || {
        let start = Instant::now();
        let (_lease, _, runtime) = ordinary_runtime(root);
        let (revision, processed) = prepare_like_frontend(&runtime);
        let startup = start.elapsed();
        let token = runtime.status().unwrap().workspace_token;
        let filter = Instant::now();
        let amount = runtime.execute(Some(&token), Access::CachedRead, |store| {
            let request: analytics::DailySummaryRequest = serde_json::from_value(json!({
                "revision":revision, "data":{"source_id":null}, "organizations":["СМУ16"],
                "base":{"from":"2020-01-01","to":"2020-01-31"},
                "current":{"from":"2020-02-01","to":"2020-02-29"}
            })).map_err(err)?;
            Ok(store.analysis_daily_summary(&request, &[], &[], None).map_err(err)?.base.total.amount)
        }).unwrap();
        assert_eq!(amount, Some(3100.));
        (processed, startup, filter.elapsed())
    };

    let first = measure();
    assert_eq!(first.0, DAYS);
    assert_eq!(personal_projection::writer_opens(), [DAYS.div_ceil(20), 1, 1]);
    assert_eq!(protected_rows(&live), original);
    let sealed = fs::read(&live).unwrap();
    let repeat = measure();
    assert_eq!(repeat.0, 0);
    assert_eq!(personal_projection::writer_opens(), [DAYS.div_ceil(20), 1, 1]);
    assert_eq!(fs::read(&live).unwrap(), sealed);

    let writer = Connection::open(&live).unwrap();
    writer.execute("UPDATE reports SET json=json_set(CAST(json AS TEXT),'$.rows[0].amount',125)
        WHERE id='day-0100'", []).unwrap();
    drop(writer);
    let changed_report = protected_rows(&live);
    let changed = measure();
    assert_eq!(changed.0, 1);
    assert_eq!(personal_projection::writer_opens(), [DAYS.div_ceil(20) + 1, 1, 1]);
    assert_eq!(protected_rows(&live), changed_report);

    let writer = Connection::open(&live).unwrap();
    writer.execute("UPDATE kv SET json=json_set(CAST(json AS TEXT),'$.orgNames[1]','Переименовано')
        WHERE name='settings'", []).unwrap();
    drop(writer);
    let changed_settings = protected_rows(&live);
    let settings = measure();
    assert_eq!(settings.0, 0);
    assert_eq!(personal_projection::writer_opens(), [DAYS.div_ceil(20) + 1, 2, 2]);
    assert_eq!(protected_rows(&live), changed_settings);
    writeln!(std::io::stderr(),
        "F32_PERSONAL_STARTUP {} reports={DAYS} first={first:?} repeat={repeat:?} one_day={changed:?} settings={settings:?}",
        std::env::consts::OS).unwrap();
}

#[test]
fn personal_v6_adds_single_periods_under_the_existing_install_and_restore_lock() {
    use crate::storage::{import_apply_tests, import_wide_apply_tests, ImportConfirmation, ImportJob, ManagementReportFilter};
    use analiz_import_core::{Limits, StageArea, WideOptions};
    use std::sync::{atomic::AtomicBool, Arc};
    use shared_runtime::Access;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    save_period_archives(root);
    arm_from_live(root);
    let (lease, outcome) = startup(root).unwrap();
    assert!(matches!(outcome, Startup::PersonalReady(6)));
    let live = root.join(LIVE);
    {
        let mut conn = Connection::open(&live).unwrap();
        for (slot, amount, issues) in [(1, 130., None), (2, 60., Some(r#"[{"reason":"Замечание B"}]"#))] {
            let id: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1",
                [slot], |row| row.get(0)).unwrap();
            let row = report_parts::PartRow { organization: "СМУ16", work: "Ремонт", count: Some(1.), amount: Some(amount) };
            let part = report_parts::DayPart { day: "2024-01-02", source_id: &id, file_sha256: [slot;32],
                organizations: &["СМУ16"], rows: &[row] };
            let revision = read_model::revision(&conn).unwrap();
            report_parts::apply_day_part_with_rows(&mut conn, revision, &part, false, issues, None,
                |visit| visit(row)).unwrap();
        }
    }
    let protected = || {
        let conn = Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        [
            "SELECT json_group_array(hex(json)) FROM (SELECT json FROM reports WHERE period_start<'2024-03-01' ORDER BY id)",
            "SELECT json_group_array(json_array(day,source_id,work,count,amount)) FROM (
                SELECT * FROM daily_report_part_rows ORDER BY day,source_id,row_no)",
            "SELECT json_group_array(json_array(day,source_id,json(issues))) FROM (
                SELECT * FROM daily_report_part_quality ORDER BY day,source_id)",
        ].map(|sql| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap())
    };
    let original = protected();
    assert!(original[2].contains("Замечание B"));

    let runtime = shared_runtime::Runtime::with_cache(root.to_owned(), root.join("shared-runtime")).unwrap();
    prepare_like_frontend(&runtime);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    let workbook = root.join("periods.xlsx");
    import_apply_tests::fixture(&workbook, 1);
    let area = StageArea::open(root.join("period-stage")).unwrap();

    assert!(runtime.execute::<()>(Some("stale-profile-token"), Access::PersonalOnly,
        |_| panic!("stale workspace entered Apply")).unwrap_err().contains("Выбранная база изменилась"));
    runtime.execute(token, Access::PersonalOnly, |store| {
        let week = import_apply_tests::prepared(&area, &workbook, "week", "2024-03-04");
        let preview = store.preview_personal_period_import(&week)?;
        let older_month = import_apply_tests::prepared(&area, &workbook, "month", "2024-04-01");
        let older_month_preview = store.preview_personal_period_import(&older_month)?;
        let refused = ImportJob::new();
        let key = "1".repeat(64);
        let base = store.revision()?;
        let flags = ImportConfirmation::default();
        let apply = |job: &ImportJob| store.apply_personal_period_import(&lease, &week, &preview, true, &key,
            flags, job, |_| {}, || Ok(()));
        lease.install_update(|| {
            assert!(apply(&refused).unwrap_err().contains("установки обновления"));
            Ok(())
        })?;
        // A candidate or activation marker prevents a period write too.
        let pending = request_file(root);
        fs::write(&pending, "invalid pending fixture").map_err(err)?;
        let result = apply(&ImportJob::new());
        fs::remove_file(&pending).map_err(err)?;
        assert!(result.unwrap_err().contains("запрос восстановления"));
        let cancelled = ImportJob::new();
        assert!(store.apply_personal_period_import(&lease, &week, &preview, true, &key, flags, &cancelled, |_| {}, || {
            assert!(cancelled.cancel());
            Ok(())
        }).unwrap_err().contains("cancelled"));
        assert_eq!(store.revision()?, base);
        let original_xlsx = fs::read(&workbook).map_err(err)?;
        fs::write(&workbook, "changed fixture workbook").map_err(err)?;
        let changed = apply(&ImportJob::new());
        fs::write(&workbook, original_xlsx).map_err(err)?;
        assert!(changed.unwrap_err().contains("source changed"));
        assert_eq!(store.revision()?, base);

        assert!(store.apply_personal_period_import(&lease, &week, &preview, false, &key, flags, &ImportJob::new(), |_| {},
            || Ok(())).unwrap_err().contains("ревизия"));
        let job = ImportJob::new();
        let receipt = store.apply_personal_period_import(&lease, &week, &preview, true, &key, flags, &job, |_| {}, || {
            assert!(lease.install_update::<()>(|| panic!("installer acquired the active period transaction"))
                .unwrap_err().contains("установки обновления"));
            Ok(())
        })?;
        assert!(!job.cancel());
        assert_eq!((receipt.reports, receipt.rows, receipt.replaced), (1, 1, 0));
        let latest = store.revision()?;
        assert!(store.apply_personal_period_import(&lease, &older_month, &older_month_preview, true, &"5".repeat(64),
            flags, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().to_lowercase().contains("revision"));
        assert_eq!(store.revision()?, latest);
        let restaged = import_apply_tests::prepared(&area, &workbook, "week", "2024-03-04");
        assert_ne!(restaged.operation_id(), week.operation_id());
        let repeated = store.preview_personal_period_import(&restaged)?;
        assert_eq!(repeated.counts().replacements, 1);
        assert_eq!(store.apply_personal_period_import(&lease, &restaged, &repeated, false, &key, flags,
            &ImportJob::new(), |_| {}, || Ok(()))?, receipt);
        assert_eq!(store.revision()?, latest);
        assert!(store.apply_personal_period_import(&lease, &restaged, &repeated, true, &"2".repeat(64),
            flags, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("только для чтения"));

        let pair = root.join("month.xlsx");
        import_wide_apply_tests::fixture_at(&pair, 1, false, false, true, "2024-04-01", "Работа");
        let cancel = Arc::new(AtomicBool::new(false));
        let mut stage = area.ingest(&pair, Limits::default(), &cancel, |_| {}).map_err(err)?;
        stage.convert_wide(&WideOptions {kind:"month".into(), ..Default::default()}, cancel.clone(), |_| {}).map_err(err)?;
        let month = stage.prepare(&cancel, |_| {}).map_err(err)?;
        let month_preview = store.preview_personal_period_import(&month)?;
        assert!(month_preview.quality().requires_acknowledgment());
        let before_month = store.revision()?;
        assert!(store.apply_personal_period_import(&lease, &month, &month_preview, true, &"3".repeat(64),
            flags, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("acknowledgment"));
        assert_eq!(store.revision()?, before_month);
        assert_eq!(store.apply_personal_period_import(&lease, &month, &month_preview, true, &"3".repeat(64),
            ImportConfirmation { accept_quality: true, ..flags }, &ImportJob::new(), |_| {}, || Ok(()))?.reports, 1);
        let day = import_apply_tests::prepared(&area, &workbook, "day", "2024-03-04");
        assert!(store.apply_personal_period_import(&lease, &day, &month_preview, true, &"4".repeat(64),
            flags, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("только недельные и месячные"));
        Ok(())
    }).unwrap();
    assert_eq!(protected(), original);
    drop(runtime);
    drop(lease);

    let (_lease, _, runtime) = ordinary_runtime(root);
    let (revision, _) = prepare_like_frontend(&runtime);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    runtime.execute_cached_read(token, None, |store| {
        for (kind, start, end) in [("week", "2024-03-04", "2024-03-10"), ("month", "2024-04-01", "2024-04-30")] {
            let archive = store.management_report_page(revision, &ManagementReportFilter {
                report_type: Some(kind.into()), from: Some(start.into()), to: Some(end.into()),
                ..Default::default()
            }, None, 20)?;
            assert_eq!(archive.len(), 1);
            assert_eq!(archive[0].amount, Some(2.));
            if kind == "month" {
                assert!(archive[0].warnings > 0);
            }
            let query: analytics::DailySummaryRequest = serde_json::from_value(json!({
                "revision":revision, "data":{}, "organizations":["СМУ16"],
                "base":{"from":"2024-01-02","to":"2024-01-02"}, "current":{"from":start,"to":end}
            })).unwrap();
            let result = store.analysis_daily_summary(&query, &[], &[], None)?;
            assert_eq!(result.base.available_total.amount, Some(190.));
            assert_eq!((result.current.available_reports, result.current.available_total.amount), (0,None));
        }
        Ok(())
    }).unwrap();
    assert_eq!(protected(), original);
}

const BATCH_ORGS: [&str; 4] = ["Сектор Альфа", "Сектор Бета", "Сектор Гамма", "Сектор Дельта"];

fn legacy_period_batch_book(path: &Path) {
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    // Same small layout and values as the synthetic three-week acceptance book.
    let blocks: [[&[f64]; 4]; 3] = [
        [&[1.25, 0.75], &[2.5], &[1.5, 0.5], &[1.]],
        [&[0.5], &[1.25, 2.], &[3.5], &[0.75, 1., 2.]],
        [&[0.25, 0.5, 0.75], &[2.], &[1.25, 0.75], &[3., 1.5]],
    ];
    let mut rows = vec![String::new(); 16];
    fn text(col: char, row: usize, value: &str) -> String {
        format!(r#"<c r="{col}{row}" t="inlineStr"><is><t>{value}</t></is></c>"#)
    }
    for (cols, block) in [['A','B','C'], ['E','F','G'], ['I','J','K']].into_iter().zip(blocks) {
        let [work, count, amount] = cols;
        if work == 'A' {
            rows[2] += &text(work, 2, "Работа, № по каталогу");
        }
        rows[2] += &text(count, 2, "Количество");
        rows[2] += &text(amount, 2, "На сумму");
        let mut row = 3;
        let mut add = |name: &str, qty: f64| {
            rows[row] += &text(work, row, name);
            rows[row] += &format!(r#"<c r="{count}{row}"><v>{qty}</v></c><c r="{amount}{row}"><v>{}</v></c>"#, qty*10.);
            row += 1;
        };
        for (org, details) in BATCH_ORGS.into_iter().zip(block) {
            add(org, details.iter().sum());
            for (i, qty) in details.iter().enumerate() {
                add(&format!("Контрольная работа {}", i+1), *qty);
            }
        }
        add("Итого", block.into_iter().flatten().sum());
    }
    let mut book = ZipWriter::new(fs::File::create(path).unwrap());
    book.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
    write!(book, "<worksheet><sheetData>").unwrap();
    for (row, cells) in rows.iter().enumerate().skip(2).filter(|(_, cells)| !cells.is_empty()) {
        write!(book, r#"<row r="{row}">{cells}</row>"#).unwrap();
    }
    write!(book, "</sheetData></worksheet>").unwrap();
    book.start_file("xl/worksheets/sheet2.xml", SimpleFileOptions::default()).unwrap();
    write!(book, "<worksheet><sheetData>").unwrap();
    let catalog = [BATCH_ORGS[0], "Услуга только из справочника 1",
                   BATCH_ORGS[2], "Услуга только из справочника 3",
                   BATCH_ORGS[1], "Услуга только из справочника 2",
                   BATCH_ORGS[3], "Услуга только из справочника 4", "Итого"];
    for (i, value) in catalog.into_iter().enumerate() {
        let row = i+1;
        write!(book, r#"<row r="{row}">{}</row>"#, text('A', row, value)).unwrap();
    }
    write!(book, "</sheetData></worksheet>").unwrap();
    for (name, xml) in [
        ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Лист1" r:id="r1"/><sheet name="работы" r:id="r2"/></sheets></workbook>"#),
        ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml" Type="worksheet"/><Relationship Id="r2" Target="worksheets/sheet2.xml" Type="worksheet"/></Relationships>"#),
    ] {
        book.start_file(name, SimpleFileOptions::default()).unwrap();
        book.write_all(xml.as_bytes()).unwrap();
    }
    book.finish().unwrap();
}

#[test]
fn personal_v6_new_period_batch_commits_or_rolls_back_as_one_workbook() {
    use crate::storage::{ImportConfirmation, ImportJob, ManagementReportFilter};
    use analiz_import_core::{LegacyOptions, Limits, StageArea};
    use shared_runtime::Access;
    use std::{cell::Cell, sync::atomic::AtomicBool};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    save(root, json!({
        "reports":[{"id":"archive","type":"week","start":"2023-12-25","end":"2023-12-31",
            "rows":[{"work":"Архивная работа","organization":BATCH_ORGS[0],"count":1,"amount":700}]}],
        "settings":{"orgNames":BATCH_ORGS,"groups":[],"custom":"keep",
            "catalog":[{"organization":BATCH_ORGS[0],"work":"Ранее добавленная услуга"}]}
    }));
    arm_from_live(root);
    let (lease, outcome) = startup(root).unwrap();
    assert!(matches!(outcome, Startup::PersonalReady(6)));
    let live = root.join(LIVE);
    {
        let mut conn = Connection::open(&live).unwrap();
        for (slot, count, amount, issues) in [(1, Some(15.), 130., None),
                (2, None, 60., Some(r#"[{"reason":"Замечание B"}]"#))] {
            let id: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get(0)).unwrap();
            let row = report_parts::PartRow {
                organization: BATCH_ORGS[0], work: "Ремонт", count, amount: Some(amount)
            };
            let part = report_parts::DayPart {
                day: "2024-01-02", source_id: &id, file_sha256: [slot; 32],
                organizations: &BATCH_ORGS[..1], rows: &[row]
            };
            let revision = read_model::revision(&conn).unwrap();
            report_parts::apply_day_part_with_rows(&mut conn, revision, &part, false, issues, None,
                |visit| visit(row)).unwrap();
        }
    }
    let db_text = |sql| {
        Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
            .query_row(sql, [], |row| row.get::<_, String>(0)).unwrap()
    };
    let parts = || db_text("SELECT json_array(
        (SELECT json_group_array(json_array(source_id, work,count,amount)) FROM
            (SELECT * FROM daily_report_part_rows ORDER BY day,source_id,row_no)),
        (SELECT json_group_array(json_array(source_id,issues)) FROM
            (SELECT * FROM daily_report_part_quality ORDER BY day,source_id)))");
    let protected = parts();
    assert!(protected.contains("Замечание B"));
    let persisted = || db_text("SELECT json_array(
        (SELECT revision FROM storage_revision),
        (SELECT json_group_array(json_array(id,hex(json))) FROM (SELECT * FROM reports ORDER BY id)),
        (SELECT json_group_array(json_array(operation_id,reports,rows)) FROM (SELECT * FROM import_receipts ORDER BY operation_id)),
        (SELECT CAST(json AS TEXT) FROM kv WHERE name='settings'))");
    let workbook = root.join("three-weeks.xlsx");
    legacy_period_batch_book(&workbook);
    let area = StageArea::open(root.join("batch-stage")).unwrap();
    let cancel = AtomicBool::new(false);
    let stage = |kind: &str, start: &str| {
        let mut stage = area.ingest(&workbook, Limits::default(), &cancel, |_| {}).unwrap();
        stage.convert_legacy(&LegacyOptions {
            sheet: "xl/worksheets/sheet1.xml".into(), kind: kind.into(), start: start.into(),
            organizations: BATCH_ORGS.map(str::to_owned), mappings: None, period_dates: None,
        }, &cancel, |_| {}).unwrap();
        stage.prepare(&cancel, |_| {}).unwrap()
    };
    let runtime = shared_runtime::Runtime::with_cache(root.to_owned(), root.join("shared-runtime")).unwrap();
    prepare_like_frontend(&runtime);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    runtime.execute(token, Access::PersonalOnly, |store| {
        let week = stage("week", "2024-01-08");
        let preview = store.preview_personal_period_import(&week)?;
        assert_eq!((preview.counts().new_reports, preview.counts().replacements), (3, 0));
        assert_eq!((week.report_count(), week.row_count()), (3, 21));
        let before = persisted();
        let flags = ImportConfirmation::default();
        let key = "9".repeat(64);
        let job = ImportJob::new();
        let progress = Cell::new(None);
        let stopped = store.apply_personal_period_import(&lease, &week, &preview, true, &key, flags, &job,
            |update| {
                if update.phase == "copy" && update.reports == 1 && progress.get().is_none() {
                    progress.set(Some(update.reports));
                    assert!(job.cancel());
                }
            }, || Ok(()));
        assert!(stopped.unwrap_err().to_lowercase().contains("cancel"));
        assert_eq!(progress.get(), Some(1), "cancel happened after the first staged report");
        assert_eq!(persisted(), before);
        assert_eq!(parts(), protected);

        let reached_commit_boundary = Cell::new(false);
        let failed = store.apply_personal_period_import(&lease, &week, &preview, true, &key, flags,
            &ImportJob::new(), |update| {
                if update.phase == "before_commit" {
                    reached_commit_boundary.set(true);
                    assert_eq!(update.reports, 3);
                }
            }, || Err("Профиль изменился непосредственно перед commit.".into()));
        assert!(failed.unwrap_err().contains("Профиль изменился"));
        assert!(reached_commit_boundary.get(), "failure happened after reports, catalog and receipt were staged");
        assert_eq!(persisted(), before);
        assert_eq!(parts(), protected);

        let committed = store.apply_personal_period_import(&lease, &week, &preview, true, &key, flags,
            &ImportJob::new(), |_| {}, || Ok(()))?;
        assert_eq!((committed.reports,committed.rows,committed.replaced), (3,21,0));
        assert_eq!(db_text("SELECT CAST(COUNT(*) AS TEXT) FROM import_receipts"), "1");
        let saved = persisted();
        let repeat = store.preview_personal_period_import(&week)?;
        assert_eq!(repeat.counts().replacements, 3);
        assert_eq!(store.apply_personal_period_import(&lease, &week, &repeat, false, &key, flags,
            &ImportJob::new(), |_| {}, || Ok(()))?, committed);
        assert!(store.apply_personal_period_import(&lease, &week, &repeat, true, &"8".repeat(64), flags,
            &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("только для чтения"));

        let mixed = stage("week", "2024-01-22");
        let preview = store.preview_personal_period_import(&mixed)?;
        assert_eq!((preview.counts().new_reports, preview.counts().replacements), (2,1));
        assert!(store.apply_personal_period_import(&lease, &mixed, &preview, true, &"7".repeat(64), flags,
            &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("только для чтения"));
        let overlap = stage("month", "2024-01-01");
        let preview = store.preview_personal_period_import(&overlap)?;
        assert_eq!(preview.counts().cross_type_overlaps, 4);
        assert!(store.apply_personal_period_import(&lease, &overlap, &preview, true, &"6".repeat(64),
            ImportConfirmation {accept_cross_type:true, ..flags}, &ImportJob::new(),
            |_| {}, || Ok(())).unwrap_err().contains("пересекающиеся"));
        assert_eq!(persisted(), saved);
        assert_eq!(parts(), protected);

        let month = stage("month", "2024-04-01");
        let preview = store.preview_personal_period_import(&month)?;
        assert_eq!(store.apply_personal_period_import(&lease, &month, &preview, true, &"5".repeat(64),
            flags, &ImportJob::new(), |_| {}, || Ok(()))?.reports, 3);
        assert_eq!(db_text("SELECT CAST(COUNT(*) AS TEXT) FROM import_receipts"), "2");
        Ok(())
    }).unwrap();
    drop(runtime);
    drop(lease);
    assert_eq!(parts(), protected);

    let (_lease, _, runtime) = ordinary_runtime(root);
    let (revision, _) = prepare_like_frontend(&runtime);
    let status = runtime.status().unwrap();
    runtime.execute_cached_read(Some(status.workspace_token.as_str()), None, |store| {
        let week = ManagementReportFilter {report_type: Some("week".into()), ..Default::default()};
        let mut actual = store.management_report_page(revision, &week, None, 20)?;
        actual.sort_by(|a,b| a.start.cmp(&b.start));
        assert_eq!(actual.iter().map(|r| (r.start.as_str(), r.end.as_str(), r.rows, r.amount)).collect::<Vec<_>>(), [
            ("2023-12-25","2023-12-31",1,Some(700.)), ("2024-01-08","2024-01-14",6,Some(75.)),
            ("2024-01-15","2024-01-21",7,Some(110.)), ("2024-01-22","2024-01-28",8,Some(100.)),
        ]);
        for report in &actual[1..] {
            let details = store.management_report_rows_window(revision, &report.id, 0, 50)?;
            assert!(details.rows.iter().all(|r| r.work.starts_with("Контрольная работа")));
        }
        let query: analytics::DailySummaryRequest = serde_json::from_value(json!({
            "revision":revision, "data":{}, "organizations":BATCH_ORGS,
            "base":{"from":"2024-01-02","to":"2024-01-02"}, "current":{"from":"2024-01-08","to":"2024-01-28"}
        })).unwrap();
        let totals = store.analysis_daily_summary(&query, &[], &[], None)?;
        assert_eq!((totals.base.available_total.amount, totals.base.available_total.count), (Some(190.),Some(15.)));
        assert_eq!((totals.current.available_reports, totals.current.available_total.amount), (0,None));
        Ok(())
    }).unwrap();
    assert_eq!(parts(), protected);
    assert_eq!(db_text("SELECT CAST(json_array_length(json_extract(CAST(json AS TEXT),'$.catalog')) AS TEXT)
        FROM kv WHERE name='settings'"), "5");
    assert_eq!(db_text("SELECT json_extract(CAST(json AS TEXT),'$.catalog[0].work')
        FROM kv WHERE name='settings'"), "Ранее добавленная услуга");
    assert_eq!(db_text("SELECT json_extract(CAST(json AS TEXT),'$.custom') FROM kv WHERE name='settings'"), "keep");
}
