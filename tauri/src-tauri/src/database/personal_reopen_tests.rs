use super::*;

pub(super) fn startup_child_action(root: &Path, action: &str) {
    use shared_runtime::Access;

    if matches!(action, "ordinary-v6" | "ordinary-v6-clean" | "ordinary-v4") {
        assert_ordinary_start(root, action);
        process::exit(75);
    }
    if let Some(records) = action.strip_prefix("interrupt-ab-organization-rename:") {
        let (lease, _, runtime) = ordinary_runtime(root);
        let token = runtime.status().unwrap().workspace_token;
        let revision = runtime.execute(Some(&token), Access::Read, Storage::revision).unwrap();
        let job = ManagementJob::new();
        job.on_record(records.parse().unwrap(), || process::exit(77));
        runtime.rename_organizations(
            &lease, Some(&token), revision,
            &["Дороги".into(), "АВТО".into(), "ТРАК".into(), "ЦЕНТР".into()],
            &root.join("before-interrupted-rename.sqlite3"), &job,
        ).unwrap();
        panic!("interrupted organization rename did not reach the pre-commit record");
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
    v6_with_compound_day_from(root, payload(100, "Исходное имя"));
}

fn v6_with_compound_day_from(root: &Path, legacy_data: Value) {
    save(root, legacy_data);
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
    for (id, amount, count, file) in [(&a, 130., Some(15.), 1), (&b, 60., None, 2)] {
        let revision = read_model::revision(&conn).unwrap();
        let part = report_parts::DayPart {
            day: "2024-01-02",
            source_id: id,
            file_sha256: [file; 32],
            organizations: &["СМУ16"],
            rows: &[report_parts::PartRow {organization: "СМУ16", work: "Ремонт", count, amount: Some(amount)}],
        };
        let issues = (file == 2).then_some(r#"[{"reason":"Количество в B не указано"}]"#);
        assert_eq!(report_parts::apply_day_part_with_rows(&mut conn, revision, &part, false, issues, None,
            |visit| visit(part.rows[0])).unwrap(),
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
    runtime.bind_personal_excel(&lease).unwrap();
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
    assert!(!status.report_parts);
    assert_eq!(status.auto_import_blocked, v6);
    assert_eq!(status.daily_source_filters, v6);
    assert_eq!(status.personal_excel, v6);
    assert!(status.diagnostic_personal_excel.is_none() && status.diagnostic_personal_switch.is_none());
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
    begin(root, &Request { version: VERSION, incoming_file, retained_file: retained_file.clone(), outgoing: outgoing.clone(), incoming }).unwrap();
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

    // The current product can verify and duplicate the fresh v6, but the
    // ordinary v1 restore command cannot make either copy the working database.
    drop(conn);
    let current_bytes = fs::read(root.join(LIVE)).unwrap();
    let archive_bytes = fs::read(&archived).unwrap();
    let (lease, resumed, runtime) = ordinary_runtime(root);
    assert!(resumed.is_none());
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    let independent = fs::canonicalize(root).unwrap().join("checked-fresh-v6.sqlite3");
    runtime.execute(token, shared_runtime::Access::PersonalOnly, |store| {
        let review = store.restore_preview(&archived)?;
        let verified = store.restore_verified_copy(&archived, &review.verification, &independent)?;
        assert_eq!(verified.verification, review.verification);
        assert_eq!(inspect(&independent)?, outgoing);
        let rejected = lease.schedule_legacy_restore(store, &independent, &verified.verification).unwrap_err();
        assert!(rejected.contains("Формат резервной копии пока не поддерживается"), "{rejected}");
        Ok(())
    }).unwrap();
    assert!(!request_file(root).exists());
    assert_eq!(fs::read(root.join(LIVE)).unwrap(), current_bytes);
    assert_eq!(fs::read(&archived).unwrap(), archive_bytes);
}

#[test]
fn personal_ab_group_and_catalog_edits_keep_reports_parts_and_the_legacy_archive() {
    use shared_runtime::{Access, ReportIndependentEdit::*};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut old_data = payload(100, "Исходное имя");
    old_data["settings"]["groups"] = json!([{"id":"group","name":"Исходная группа","works":["Ремонт"]}]);
    old_data["settings"]["catalog"] = json!([{"work":"Исходная услуга","organization":"СМУ16"}]);
    v6_with_compound_day_from(root, old_data.clone());
    let archive = fs::read_dir(root).unwrap().map(|entry| entry.unwrap().path()).find(|path|
        path.file_name().unwrap().to_str().unwrap().starts_with(RETAINED_PREFIX)
    ).unwrap();
    let archive_bytes = fs::read(&archive).unwrap();
    assert_eq!(inspect(&archive).unwrap().schema, 4);
    let live = root.join(LIVE);
    let (lease, _, runtime) = ordinary_runtime(root);
    prepare_like_frontend(&runtime);
    let token = runtime.status().unwrap().workspace_token;
    let read = |runtime: &shared_runtime::Runtime, token: &str| runtime.execute(Some(token), Access::PersonalOnly, |store| {
        let doc = store.load()?;
        let c = store.connect()?;
        let parts: Vec<(String, Vec<u8>, Vec<u8>, Option<f64>, Option<f64>, Option<String>)> = c.prepare(
            "SELECT p.source_id,p.file_sha256,p.content_sha256,r.count,r.amount,q.issues
             FROM daily_report_parts p JOIN daily_report_part_rows r USING(day,source_id)
             LEFT JOIN daily_report_part_quality q USING(day,source_id)
             ORDER BY p.source_id,r.row_no"
        ).map_err(err)?.query_map([], |row|
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
        ).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
        Ok((doc["settings"].clone(), doc["reports"].clone(), parts))
    }).unwrap();
    let (mut expected, reports, parts) = read(&runtime, &token);
    assert_eq!(expected["orgNames"], old_data["settings"]["orgNames"]);
    assert_eq!(reports.as_array().unwrap().len(), 2);
    assert!(reports.as_array().unwrap().iter().any(|r|
        r["id"] == "day" && r["rows"][0]["amount"].as_f64() == Some(100.)));
    assert!(reports.as_array().unwrap().iter().any(|r| r["amount"].as_f64() == Some(190.)));
    assert_eq!(parts.len(), 2);
    assert!(parts.iter().any(|part| part.3 == Some(15.) && part.4 == Some(130.)));
    assert!(parts.iter().any(|part| part.3.is_none() && part.4 == Some(60.)
        && part.5.as_deref().is_some_and(|issues| issues.contains("Количество в B не указано"))));

    let (revision, group, catalog): (i64, i64, i64) = runtime.execute(Some(&token), Access::Read, |store| {
        let c = store.connect()?;
        Ok((
            store.revision()?,
            c.query_row("SELECT handle FROM management_groups WHERE id='group'", [], |r| r.get(0)).map_err(err)?,
            c.query_row("SELECT handle FROM management_catalog WHERE work='Исходная услуга'", [], |r| r.get(0)).map_err(err)?,
        ))
    }).unwrap();
    let rename = || RenameGroup { handle: group, name: "Новая группа".into() };
    let edit = |workspace: &str, revision, action| runtime.edit_personal_ab_settings(
        &lease, workspace, revision, action, |store| {
            if store.root().canonicalize().map_err(err)? != root.canonicalize().map_err(err)? {
                return Err("wrong fixture profile".into());
            }
            Ok(())
        },
    );
    assert!(edit("obsolete", revision, rename()).is_err());
    assert!(edit(&token, revision - 1, rename()).is_err());
    assert!(runtime.edit_personal_ab_settings(&lease, &token, revision, rename(),
        |_| Err("wrong fixture profile".into())).unwrap_err().contains("wrong fixture profile"));
    let other_profile = tempfile::tempdir().unwrap();
    let other_lease = AppRestoreLock::acquire(other_profile.path()).unwrap();
    assert!(runtime.edit_personal_ab_settings(&other_lease, &token, revision, rename(),
        |_| panic!("another profile's lease was accepted")).is_err());
    for access in [Access::Write, Access::ManualPeriodWrite, Access::Local] {
        assert!(runtime.execute::<()>(Some(&token), access, |_| panic!("general write opened")).is_err());
    }
    let pending = runtime.execute(Some(&token), Access::PersonalOnly, |store|
        lease.review_smoke_personal_switch(store, "settings-back", true),
    ).unwrap();
    lease.confirm_personal_switch(&pending).unwrap();
    assert!(edit(&token, revision, rename()).unwrap_err().contains("подтверждённое переключение"));
    assert!(lease.cancel_owned_personal_switch(&pending).unwrap());
    lease.install_update(|| {
        assert!(edit(&token, revision, rename()).unwrap_err().contains("установки обновления"));
        Ok(())
    }).unwrap();
    let writer = Connection::open(&live).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(edit(&token, revision, rename()).is_err());
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    assert_eq!(read(&runtime, &token), (expected.clone(), reports.clone(), parts.clone()));
    assert_eq!(runtime.execute(Some(&token), Access::Read, Storage::revision).unwrap(), revision);

    let renamed = edit(&token, revision, rename()).unwrap();
    let updated = edit(&token, renamed.revision, UpdateCatalogEntry {
        handle: catalog, work: "Уточнённая услуга".into(), organization: Some("ТРАК".into()),
    }).unwrap();
    let added = edit(&token, updated.revision, AddCatalogEntry {
        work: "Новая услуга".into(), organization: None,
    }).unwrap();
    assert!(renamed.revision > revision && updated.revision > renamed.revision && added.revision > updated.revision);
    expected["groups"][0]["name"] = json!("Новая группа");
    expected["catalog"][0] = json!({"work":"Уточнённая услуга","organization":"ТРАК"});
    expected["catalog"].as_array_mut().unwrap().push(json!({"work":"Новая услуга"}));

    let create = || CreateGroupWithMembers {
        id: "new-group".into(), name: "Вторая группа".into(), works: vec!["Нагрузка".into()],
    };
    let created = edit(&token, added.revision, create()).unwrap();
    assert!(edit(&token, added.revision, create()).unwrap_err().contains("Stale storage revision"));
    let handle = |id| runtime.execute(Some(&token), Access::Read, |store| {
        store.connect()?.query_row("SELECT handle FROM management_groups WHERE id=?1",
            [id], |r| r.get::<_, i64>(0)).map_err(err)
    }).unwrap();
    let other_group = handle("new-group");
    let assign = || AssignWorks { works: vec!["Ремонт".into()], group: Some(other_group) };
    let before = read(&runtime, &token);
    assert!(edit(&token, created.revision, assign()).unwrap_err().contains("удалению другой группы"));
    assert!(edit(&token, created.revision, AssignWorks { works: vec!["Нагрузка".into()], group: None })
        .unwrap_err().contains("удалению другой группы"));
    assert_eq!(read(&runtime, &token), before);

    let saved = edit(&token, created.revision, SaveGroupMembers {
        handle: group, id: "group".into(), name: "Новая группа".into(), works: vec![],
    }).unwrap();
    let assigned = edit(&token, saved.revision, assign()).unwrap();
    assert!(edit(&token, saved.revision, assign()).is_err());
    let after_assignment = read(&runtime, &token);
    let repeated = edit(&token, assigned.revision, assign()).unwrap();
    assert_eq!(read(&runtime, &token), after_assignment);

    let child = edit(&token, repeated.revision, CreateGroupUnder {
        id: "child".into(), name: "Подгруппа".into(), parent: Some(other_group),
    }).unwrap();
    let child_group = handle("child");
    let before_cycle = read(&runtime, &token);
    assert!(edit(&token, child.revision, MoveGroup { group: other_group, parent: Some(child_group) }).is_err());
    assert_eq!(read(&runtime, &token), before_cycle);
    let moved = edit(&token, child.revision, MoveGroup { group: child_group, parent: Some(group) }).unwrap();
    expected["groups"][0]["works"] = json!([]);
    expected["groups"].as_array_mut().unwrap().extend([
        json!({"id":"new-group","name":"Вторая группа","works":["Нагрузка","Ремонт"]}),
        json!({"id":"child","name":"Подгруппа","works":[]}),
    ]);
    expected["workGroupTreeParents"] = json!([{"child":"child","parent":"group"}]);
    assert_eq!(prepare_like_frontend(&runtime).0, moved.revision);
    runtime.execute(Some(&token), Access::Read, |store| {
        let query = serde_json::from_value(json!({
            "revision":moved.revision,"data":{},"organizations":["СМУ16"],
            "base":{"from":"2024-01-02","to":"2024-01-02"},"current":{"from":"2024-01-02","to":"2024-01-02"}
        })).unwrap();
        let total = store.analysis_daily_summary(&query, &[], &[], None).map_err(String::from)?.current.available_total;
        assert_eq!((total.amount, total.count), (Some(190.), Some(15.)));
        Ok(())
    }).unwrap();

    drop(runtime);
    drop(lease);
    let (_lease, restored, reopened) = ordinary_runtime(root);
    assert!(restored.is_none());
    let reopened_token = reopened.status().unwrap().workspace_token;
    assert_eq!(read(&reopened, &reopened_token), (expected, reports, parts));
    assert_eq!(fs::read(&archive).unwrap(), archive_bytes);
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
        "SELECT * FROM daily_report_part_quality ORDER BY day,source_id",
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
            flags, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("Exact-period replacement"));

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

fn legacy_period_batch_book(path: &Path, replacement: bool) {
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    // Same small layout and values as the synthetic three-week acceptance book.
    let batch: [[&[f64]; 4]; 3] = [
        [&[1.25, 0.75], &[2.5], &[1.5, 0.5], &[1.]],
        [&[0.5], &[1.25, 2.], &[3.5], &[0.75, 1., 2.]],
        [&[0.25, 0.5, 0.75], &[2.], &[1.25, 0.75], &[3., 1.5]],
    ];
    let replace: [[&[f64]; 4]; 1] = [[&[1.5], &[1.25, 2.], &[3.5], &[0.75, 1., 2.]]];
    let blocks = if replacement { &replace[..] } else { &batch[..] };
    let mut rows = vec![String::new(); 16];
    fn text(col: char, row: usize, value: &str) -> String {
        format!(r#"<c r="{col}{row}" t="inlineStr"><is><t>{value}</t></is></c>"#)
    }
    for (cols, &block) in [['A','B','C'], ['E','F','G'], ['I','J','K']].into_iter().zip(blocks) {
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
        (SELECT hex(r.json) FROM composed_report_days d JOIN reports r ON r.id=d.report_id WHERE d.day='2024-01-02'),
        (SELECT json_group_array(json_array(source_id,hex(file_sha256),hex(content_sha256))) FROM
            (SELECT * FROM daily_report_parts ORDER BY day,source_id)),
        (SELECT json_group_array(json_array(source_id, work,count,amount)) FROM
            (SELECT * FROM daily_report_part_rows ORDER BY day,source_id,row_no)),
        (SELECT json_group_array(json_array(source_id,issues)) FROM
            (SELECT * FROM daily_report_part_quality ORDER BY day,source_id)),
        (SELECT json_group_array(json_array(source_id,organization)) FROM
            (SELECT * FROM daily_report_part_organizations ORDER BY day,source_id,organization)))");
    let protected = parts();
    assert!(protected.contains("Замечание B"));
    let persisted = || db_text("SELECT json_array(
        (SELECT revision FROM storage_revision),
        (SELECT json_group_array(json_array(id,hex(json))) FROM (SELECT * FROM reports ORDER BY id)),
        (SELECT json_group_array(json_array(operation_id,reports,rows)) FROM (SELECT * FROM import_receipts ORDER BY operation_id)),
        (SELECT CAST(json AS TEXT) FROM kv WHERE name='settings'))");
    let workbook = root.join("three-weeks.xlsx");
    legacy_period_batch_book(&workbook, false);
    let replacement = root.join("replace-week.xlsx");
    legacy_period_batch_book(&replacement, true);
    let area = StageArea::open(root.join("batch-stage")).unwrap();
    let cancel = AtomicBool::new(false);
    let stage = |book: &Path, kind: &str, start: &str| {
        let mut stage = area.ingest(book, Limits::default(), &cancel, |_| {}).unwrap();
        stage.convert_legacy(&LegacyOptions {
            sheet: "xl/worksheets/sheet1.xml".into(), kind: kind.into(), start: start.into(),
            organizations: BATCH_ORGS.map(str::to_owned), mappings: None, period_dates: None,
        }, &cancel, |_| {}).unwrap();
        stage.prepare(&cancel, |_| {}).unwrap()
    };
    let runtime = shared_runtime::Runtime::with_cache(root.to_owned(), root.join("shared-runtime")).unwrap();
    runtime.bind_personal_excel(&lease).unwrap();
    assert!(runtime.status().unwrap().personal_excel);
    prepare_like_frontend(&runtime);
    let status = runtime.status().unwrap();
    let token = Some(status.workspace_token.as_str());
    runtime.execute(token, Access::PersonalOnly, |store| {
        let week = stage(&workbook, "week", "2024-01-08");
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
            &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("Exact-period replacement"));

        let mixed = stage(&workbook, "week", "2024-01-22");
        let preview = store.preview_personal_period_import(&mixed)?;
        assert_eq!((preview.counts().new_reports, preview.counts().replacements), (2,1));
        assert!(store.apply_personal_period_import(&lease, &mixed, &preview, true, &"7".repeat(64), flags,
            &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("Exact-period replacement"));
        let unknown = stage(&workbook, "week", "2023-12-25");
        let preview = store.preview_personal_period_import(&unknown)?;
        let replace = ImportConfirmation { replace_exact:true, accept_cross_type:true, ..flags };
        assert!(preview.period_replacement_blocked());
        assert!(store.apply_personal_period_import(&lease, &unknown, &preview, true, &"4".repeat(64),
            replace, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("только для чтения"));
        assert_eq!(persisted(), saved);

        let amended = stage(&replacement, "week", "2024-01-15");
        let preview = store.preview_personal_period_import(&amended)?;
        assert!(!preview.period_replacement_blocked());
        assert_eq!((preview.counts().new_reports, preview.counts().replacements), (0,1));
        let replacement_key = "3".repeat(64);
        let replace_week = || store.apply_personal_period_import(&lease, &amended, &preview, true, &replacement_key,
            replace, &ImportJob::new(), |_| {}, || Ok(()));
        let neighbor_bytes = || db_text("SELECT json_group_array(json_array(id,hex(json))) FROM
            (SELECT id,json FROM reports WHERE report_type='week' AND period_start IN ('2024-01-08','2024-01-22')
            ORDER BY period_start)");
        let neighbors = neighbor_bytes();
        let original = fs::read(&replacement).map_err(err)?;
        fs::write(&replacement, "changed source").map_err(err)?;
        let changed = replace_week();
        fs::write(&replacement, original).map_err(err)?;
        assert!(changed.unwrap_err().contains("source changed"));
        assert_eq!(persisted(), saved);

        // Changing only the indexed origin leaves the report and revision
        // unchanged. The exact target witness still invalidates the review.
        let rw = Connection::open(&live).map_err(err)?;
        let owner: (String,String) = rw.query_row("SELECT o.report_id,o.folder FROM report_source_ownership o
            JOIN reports r ON r.id=o.report_id WHERE r.report_type='week' AND r.period_start='2024-01-15'",
            [], |r| Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
        rw.execute("UPDATE report_source_ownership SET folder=?1 WHERE report_id=?2",
            params![root.join("other-source").to_string_lossy(), owner.0]).map_err(err)?;
        assert!(replace_week().unwrap_err().contains("Цели замены изменились"));
        assert_eq!(persisted(), saved);
        rw.execute("UPDATE report_source_ownership SET folder=?1 WHERE report_id=?2",
            params![owner.1, owner.0]).map_err(err)?;
        drop(rw);
        let done = replace_week()?;
        assert_eq!((done.reports, done.rows, done.replaced), (1,7,1));
        assert_eq!(neighbor_bytes(), neighbors);
        let saved = persisted();
        let repeat = store.preview_personal_period_import(&amended)?;
        assert_eq!(store.apply_personal_period_import(&lease, &amended, &repeat, false, &replacement_key,
            replace, &ImportJob::new(), |_| {}, || Ok(()))?, done);
        assert_eq!(persisted(), saved);

        let overlap = stage(&workbook, "month", "2024-01-01");
        let preview = store.preview_personal_period_import(&overlap)?;
        assert_eq!(preview.counts().cross_type_overlaps, 4);
        assert!(store.apply_personal_period_import(&lease, &overlap, &preview, true, &"6".repeat(64),
            flags, &ImportJob::new(), |_| {}, || Ok(())).unwrap_err().contains("Cross-type overlap"));
        let accept = ImportConfirmation {accept_cross_type:true, ..flags};
        let cancel = ImportJob::new();
        assert!(store.apply_personal_period_import(&lease, &overlap, &preview, true, &"6".repeat(64), accept, &cancel,
            |progress| { if progress.phase == "before_commit" { assert!(cancel.cancel()); } },
            || Ok(())).unwrap_err().to_lowercase().contains("cancel"));
        assert_eq!(persisted(), saved);
        assert_eq!(parts(), protected);

        let done = store.apply_personal_period_import(&lease, &overlap, &preview, true, &"6".repeat(64), accept,
            &ImportJob::new(), |_| {}, || Ok(()))?;
        assert_eq!((done.reports,done.rows,done.replaced), (3,21,0));
        assert_eq!(db_text("SELECT CAST(COUNT(*) AS TEXT) FROM import_receipts"), "3");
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
            ("2024-01-15","2024-01-21",7,Some(120.)), ("2024-01-22","2024-01-28",8,Some(100.)),
        ]);
        let month = ManagementReportFilter {report_type: Some("month".into()), ..Default::default()};
        let months = store.management_report_page(revision, &month, None, 20)?;
        assert_eq!(months.len(), 3);
        assert!(months.iter().any(|r| r.start == "2024-01-01" && r.amount == Some(75.)));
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
    assert_eq!(db_text("SELECT CAST(count(*) AS TEXT) FROM kv,json_each(CAST(kv.json AS TEXT),'$.catalog') c
        WHERE kv.name='settings' AND json_extract(c.value,'$.work') LIKE 'Услуга только из справочника %'"), "4");
}

#[test]
fn personal_ab_organization_rename_rolls_back_both_parts_and_keeps_the_verified_backup() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let mut original = payload(100, "АВТО");
    original["settings"]["catalog"] = json!([{"work":"Ремонт","organization":"СМУ16","extra":"keep"}]);
    v6_with_compound_day_from(&root, original.clone());
    let live = root.join(LIVE);
    let (lease, _, runtime) = ordinary_runtime(&root);
    let token = runtime.status().unwrap().workspace_token;
    let query = |conn: &Connection| conn.query_row(
        "SELECT json_array(
          (SELECT CAST(json AS TEXT) FROM kv WHERE name='settings'),
          (SELECT json_group_array(json_array(id,CAST(json AS TEXT))) FROM (SELECT * FROM reports ORDER BY id)),
          (SELECT json_group_array(json_array(day,source_id,hex(file_sha256),hex(content_sha256)))
            FROM (SELECT * FROM daily_report_parts ORDER BY day,source_id)),
          (SELECT json_group_array(json_array(source_id,organization,work,count,amount))
            FROM (SELECT * FROM daily_report_part_rows ORDER BY day,source_id,row_no)),
          (SELECT json_group_array(json_array(source_id,issues))
            FROM (SELECT * FROM daily_report_part_quality ORDER BY day,source_id)))",
        [], |r| r.get::<_, String>(0)).map_err(err);
    let (revision, baseline) = runtime.execute(Some(&token), Access::Read, |store| {
        Ok((store.revision()?, query(&store.connect()?)?))
    }).unwrap();
    let names = ["Дороги".into(), "АВТО".into(), "ТРАК".into(), "ЦЕНТР".into()];
    let reserve = root.join("before-organization-rename.sqlite3");
    let attempt = |token: &str, expected, backup: &Path|
        runtime.rename_organizations(&lease, Some(token), expected, &names, backup, &ManagementJob::new());
    assert!(attempt(&token, revision-1, &reserve).is_err());
    assert!(attempt("obsolete", revision, &reserve).is_err());
    fs::write(request_file(&root), "test incomplete request").unwrap();
    assert!(attempt(&token, revision, &reserve).unwrap_err().contains("запрос восстановления"));
    fs::remove_file(request_file(&root)).unwrap();
    let pending = runtime.execute(Some(&token), Access::PersonalOnly, |store|
        lease.review_smoke_personal_switch(store, "organization-pending", true),
    ).unwrap();
    lease.confirm_personal_switch(&pending).unwrap();
    assert!(attempt(&token, revision, &reserve).unwrap_err().contains("подтверждённое переключение"));
    assert!(lease.cancel_owned_personal_switch(&pending).unwrap());
    assert!(!reserve.exists());

    let fault = Connection::open(&live).unwrap();
    fault.execute_batch(
        "CREATE TRIGGER fail_second_part_hash BEFORE UPDATE OF content_sha256 ON daily_report_parts
         WHEN OLD.source_id=(SELECT max(id) FROM report_data_sources)
         BEGIN SELECT RAISE(ABORT,'synthetic fault after staging the renamed parts'); END;",
    ).unwrap();
    let failed_reserve = root.join("verified-before-fault.sqlite3");
    let error = attempt(&token, revision, &failed_reserve).unwrap_err();
    assert!(error.contains("synthetic fault after staging the renamed parts"), "{error}");
    assert_eq!(query(&fault).unwrap(), baseline);
    assert_eq!(read_model::revision(&fault).unwrap(), revision);
    let rejected_bytes = fs::read(&failed_reserve).unwrap();
    fault.execute_batch("DROP TRIGGER fail_second_part_hash;").unwrap();
    drop(fault);

    assert!(attempt(&token, revision, &failed_reserve).unwrap_err().contains("already exists"));
    assert_eq!(fs::read(&failed_reserve).unwrap(), rejected_bytes);
    let job = ManagementJob::new();
    let receipt = runtime.rename_organizations(&lease, Some(&token), revision, &names, &reserve, &job).unwrap();
    let final_record = job.records_processed();
    assert!(final_record > 1);
    let reserve_bytes = fs::read(&reserve).unwrap();
    let reserve_conn = Connection::open_with_flags(&reserve, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(reserve_conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    assert_eq!(query(&reserve_conn).unwrap(), baseline);
    assert_eq!(read_model::revision(&reserve_conn).unwrap(), revision);
    assert_eq!(fs::read(&failed_reserve).unwrap(), rejected_bytes);
    assert!(attempt(&token, revision, &failed_reserve).is_err());
    let after = runtime.execute(Some(&token), Access::Read, |store| {
        assert_eq!(store.revision()?, receipt.revision);
        query(&store.connect()?)
    }).unwrap();
    assert_ne!(after, baseline);
    drop(runtime);
    drop(lease);

    let (_lease, restored, runtime) = ordinary_runtime(&root);
    assert!(restored.is_none());
    let fresh = runtime.status().unwrap().workspace_token;
    runtime.execute(Some(&fresh), Access::Read, |store| {
        let c = store.connect()?;
        assert_eq!(store.revision()?, receipt.revision);
        assert_eq!(query(&c)?, after);
        let doc = store.load()?;
        assert_eq!(doc["settings"]["orgNames"][0], "Дороги");
        assert_eq!(doc["settings"]["catalog"][0], json!({"work":"Ремонт","organization":"Дороги","extra":"keep"}));
        let raw: (f64, f64, i64) = c.query_row(
            "SELECT sum(amount),sum(count),count(*)-count(count) FROM daily_report_part_rows WHERE organization='Дороги'",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(err)?;
        assert_eq!(raw, (190., 15., 1));
        let before: i64 = c.query_row("SELECT COUNT(*) FROM report_rows WHERE organization='СМУ16'", [], |r| r.get(0)).map_err(err)?;
        assert_eq!(before, 0);
        let request = serde_json::from_value(json!({
            "revision":receipt.revision,"data":{},"organizations":["Дороги"],
            "base":{"from":"2024-01-01","to":"2024-01-01"},
            "current":{"from":"2024-01-02","to":"2024-01-02"}
        })).unwrap();
        let summary = store.analysis_daily_summary(&request, &[], &[], None).map_err(err)?;
        assert_eq!(summary.base.available_total.amount, Some(100.));
        assert_eq!((summary.current.available_total.amount,summary.current.available_total.count), (Some(190.),Some(15.)));
        Ok(())
    }).unwrap();
    assert_eq!(fs::read(&reserve).unwrap(), reserve_bytes);
    assert_eq!(fs::read(&failed_reserve).unwrap(), rejected_bytes);

    let interrupted = root.join("interrupted");
    v6_with_compound_day_from(&interrupted, original);
    let interrupted_live = interrupted.join(LIVE);
    let original_conn = Connection::open_with_flags(&interrupted_live, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let interrupted_baseline = query(&original_conn).unwrap();
    let interrupted_revision = read_model::revision(&original_conn).unwrap();
    drop(original_conn);
    run_child(&interrupted, &format!("interrupt-ab-organization-rename:{final_record}"), 77);
    let backup = interrupted.join("before-interrupted-rename.sqlite3");
    let backup_bytes = fs::read(&backup).unwrap();
    let (_lease, restored, reopened) = ordinary_runtime(&interrupted);
    assert!(restored.is_none());
    let state = reopened.status().unwrap();
    assert!(state.personal_excel);
    reopened.execute(Some(&state.workspace_token), Access::Read, |store| {
        assert_eq!(store.revision()?, interrupted_revision);
        assert_eq!(query(&store.connect()?)?, interrupted_baseline);
        Ok(())
    }).unwrap();
    let backup_conn = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(backup_conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    assert_eq!(query(&backup_conn).unwrap(), interrupted_baseline);
    assert_eq!(read_model::revision(&backup_conn).unwrap(), interrupted_revision);
    assert_eq!(fs::read(&backup).unwrap(), backup_bytes);
}

#[test]
fn ordinary_personal_metrics_preserve_parts_and_require_the_reviewed_context() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    v6_with_compound_day(root);
    let (lease, _, runtime) = ordinary_runtime(root);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let before = protected_rows(&root.join(LIVE));
    let json_path = root.join("metric.json");
    let document = |hours| json!({
        "kind":"labor", "id":"ordinary-personal", "start":"2024-01-08", "end":"2024-01-08",
        "sourceName":"fixture.xlsx",
        "rows":[{"organization":"СМУ16","dimension":"Ремонт","values":{"hours":hours,"units":3}}]
    });
    fs::write(&json_path, document(2).to_string()).unwrap();
    let json = MetricImport::Json { source: json_path.to_str().unwrap() };
    let workbook = root.join("metric.xlsx");
    crate::storage::metric_xlsx::tests::book(&workbook, "Часы", "8", false);
    let xlsx = MetricImport::Xlsx {
        source: workbook.to_str().unwrap(), profile: "labor_simple", start: "2024-01-09", end: "2024-01-09",
    };
    let reviewed = runtime.preview_metric_import(token, json).unwrap();
    assert_eq!(reviewed.values["hours"], Some(2.));
    assert!(runtime.apply_workspace_metric_import(&lease, Some("another-profile"), json, &reviewed.review_token).is_err());
    fs::write(&json_path, document(5).to_string()).unwrap();
    assert!(runtime.apply_workspace_metric_import(&lease, token, json, &reviewed.review_token).is_err());
    fs::write(&json_path, document(2).to_string()).unwrap();
    let old_xlsx = runtime.preview_metric_import(token, xlsx).unwrap();
    assert_eq!(runtime.apply_workspace_metric_import(&lease, token, json, &reviewed.review_token).unwrap().row_count, 1);
    assert!(runtime.apply_workspace_metric_import(&lease, token, xlsx, &old_xlsx.review_token).is_err());
    let fresh = runtime.preview_metric_import(token, xlsx).unwrap();
    assert_eq!(runtime.apply_workspace_metric_import(&lease, token, xlsx, &fresh.review_token).unwrap().row_count, 2);
    assert!(runtime.preview_metric_import(token, json).is_err());
    assert!(runtime.apply_workspace_metric_import(&lease, token, json, &reviewed.review_token).is_err());
    runtime.execute(token, Access::Read, |store| {
        let summary = store.metric_summary("labor", "2024-01-08", "2024-01-09")?;
        assert_eq!(summary.report_count, 2);
        assert_eq!(summary.values["hours"], Some(14.));
        Ok(())
    }).unwrap();
    assert_eq!(protected_rows(&root.join(LIVE)), before);
    drop(runtime);
    drop(lease);
    let (_lease, _, runtime) = ordinary_runtime(root);
    let workspace = runtime.status().unwrap().workspace_token;
    assert_eq!(runtime.execute(Some(&workspace), Access::Read, |store| {
        store.metric_summary("labor", "2024-01-08", "2024-01-09")
    }).unwrap().report_count, 2);
    runtime.execute(Some(&workspace), Access::Read, |store| {
        let conn = store.connect()?;
        let parts = conn.query_row(
            "SELECT sum(amount),sum(count),count(*),count(count) FROM daily_report_part_rows",
            [], |row| Ok((row.get::<_,f64>(0)?,row.get::<_,f64>(1)?,row.get::<_,i64>(2)?,row.get::<_,i64>(3)?)),
        ).map_err(err)?;
        assert_eq!(parts, (190., 15., 2, 1));
        Ok(())
    }).unwrap();
}

#[test]
fn ordinary_personal_delete_is_atomic_and_rejects_an_ambiguous_composed_selection() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    v6_with_compound_day(root);
    let live = root.join(LIVE);
    let mut conn = Connection::open(&live).unwrap();
    let b: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=2", [], |row| row.get(0)).unwrap();
    let revision = read_model::revision(&conn).unwrap();
    report_parts::apply_day_part(&mut conn, revision, &report_parts::DayPart {
        day: "2024-01-03", source_id: &b, file_sha256: [3; 32], organizations: &["СМУ16"],
        rows: &[report_parts::PartRow { organization: "СМУ16", work: "Ремонт", count: None, amount: Some(40.) }],
    }, false).unwrap();
    drop(conn);
    let (lease, _, runtime) = ordinary_runtime(root);
    let (revision, _) = prepare_like_frontend(&runtime);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let day = runtime.execute(token, Access::Read, |store| {
        store.connect()?.query_row("SELECT report_id FROM composed_report_days WHERE day='2024-01-02'", [], |row| row.get::<_, String>(0)).map_err(err)
    }).unwrap();
    let scope = UnifiedReportDeletion::Selected { ids: vec![day.clone()] };
    let period = UnifiedReportDeletion::Period { from: "2024-01-01".into(), to: "2024-01-02".into() };
    let count = |scope| runtime.execute(token, Access::Read, |store| store.unified_report_deletion_count(revision, scope));
    assert_eq!(count(&scope).unwrap(), 1);
    assert!(count(&period).unwrap_err().contains("Составной день"));
    let before = protected_rows(&live);
    assert!(runtime.delete_workspace_report(&lease, Some("another-profile"), revision, day.clone(), &ManagementJob::new()).is_err());
    assert!(runtime.delete_workspace_report(&lease, token, revision - 1, day.clone(), &ManagementJob::new()).is_err());
    assert!(runtime.delete_workspace_reports(&lease, token, revision, &period, 2, &ManagementJob::new()).is_err());
    let conn = Connection::open(&live).unwrap();
    conn.execute_batch("CREATE TRIGGER fixture_fail_delete BEFORE DELETE ON reports BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    assert!(runtime.delete_workspace_report(&lease, token, revision, day.clone(), &ManagementJob::new()).is_err());
    conn.execute_batch("DROP TRIGGER fixture_fail_delete;").unwrap();
    drop(conn);
    assert_eq!(protected_rows(&live), before);

    let cancelled = ManagementJob::new();
    cancelled.cancel();
    assert!(runtime.delete_workspace_report(&lease, token, revision, day.clone(), &cancelled).is_err());
    assert_eq!(protected_rows(&live), before);

    let receipt = runtime.delete_workspace_report(&lease, token, revision, day.clone(), &ManagementJob::new()).unwrap();
    assert_eq!(receipt.deleted, 1);
    assert!(receipt.revision > revision);
    drop(runtime);
    drop(lease);
    let (_lease, _, runtime) = ordinary_runtime(root);
    let workspace = runtime.status().unwrap().workspace_token;
    runtime.execute(Some(&workspace), Access::Read, |store| {
        let conn = store.connect()?;
        for table in ["composed_report_days", "daily_report_parts", "daily_report_part_rows",
            "daily_report_part_organizations", "daily_report_part_quality"] {
            let count: i64 = conn.query_row(&format!("SELECT count(*) FROM {table} WHERE day='2024-01-02'"), [], |row| row.get(0)).map_err(err)?;
            assert_eq!(count, 0, "{table}");
        }
        for table in ["report_rows", "management_report_meta", "report_source_ownership"] {
            let count: i64 = conn.query_row(&format!("SELECT count(*) FROM {table} WHERE report_id=?1"), [&day], |row| row.get(0)).map_err(err)?;
            assert_eq!(count, 0, "{table}");
        }
        let unaffected_part = conn.query_row(
            "SELECT amount,count FROM daily_report_part_rows WHERE day='2024-01-03' AND source_id=?1",
            [&b], |row| Ok((row.get::<_, f64>(0)?, row.get::<_, Option<f64>>(1)?)),
        ).map_err(err)?;
        assert_eq!(unaffected_part, (40., None));
        let data = store.load()?;
        assert_eq!(data["reports"].as_array().unwrap().len(), 2);
        assert!(data["reports"].as_array().unwrap().contains(&payload(100, "Исходное имя")["reports"][0]));
        let sources: i64 = conn.query_row("SELECT count(*) FROM report_data_sources", [], |row| row.get(0)).map_err(err)?;
        assert_eq!(sources, 2);
        Ok(())
    }).unwrap();
}

#[test]
fn ordinary_personal_review_requires_confirmation_and_keeps_v6_on_return() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let original = payload(100, "Исходное имя");
    save(root, original.clone());
    let restore_source = tempfile::tempdir().unwrap();
    let recovery_doc = payload(225, "Настройки из проверенной копии v4");
    save(restore_source.path(), recovery_doc.clone());
    let recovery_file = root.join("separate-v4-recovery.sqlite3");
    Storage::new(restore_source.path().into()).unwrap().backup_sqlite_verified(&recovery_file).unwrap();
    let recovery_bytes = fs::read(&recovery_file).unwrap();
    let (lease, _, runtime) = ordinary_runtime(root);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let revision = runtime.execute(token, Access::Read, Storage::revision).unwrap();
    let preview = |id| runtime.execute(token, Access::PersonalOnly, |store| {
        assert_eq!(lease.personal_switch_status(store, revision, None)?.schema, 4);
        lease.prepare_personal_transition(store, id, false, None)
    }).unwrap().unwrap();
    drop(preview("ordinary-dismiss"));
    assert!(!request_file(root).exists());

    let cancelled = preview("ordinary-cancel");
    lease.confirm_personal_switch(&cancelled).unwrap();
    assert!(lease.install_update(|| -> Result<(), String> { panic!("must not install while switching") }).is_err());
    assert!(lease.cancel_owned_personal_switch(&cancelled).unwrap());
    assert!(lease.install_update(|| Ok(())).is_ok());
    let reviewed = preview("ordinary-confirm");
    lease.confirm_personal_switch(&reviewed).unwrap();
    let activation = read_request(root).unwrap().unwrap();
    drop(runtime);
    drop(lease);

    let (lease, result, runtime) = ordinary_runtime(root);
    assert!(result.is_some());
    assert!(runtime.status().unwrap().personal_excel);
    assert!(!request_file(root).exists());
    drop(runtime);
    drop(lease);

    let (lease, result, runtime) = ordinary_runtime(root);
    assert!(result.is_none());
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let revision = runtime.execute(token, Access::Read, Storage::revision).unwrap();
    let source = runtime.execute(token, Access::Read, |store| Ok(shared_runtime::PartsSource::list(&store.connect()?).map_err(err)?[1].id.clone())).unwrap();
    let renamed = runtime.rename_personal_parts_source(&lease, &workspace, revision, &source, "Проверенный источник Б", |_| Ok(())).unwrap();
    let v4 = root.join(&activation.retained_file);
    let copied_v4 = fs::read(&v4).unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let foreign_v4 = foreign.path().join(v4.file_name().unwrap());
    fs::copy(&v4, &foreign_v4).unwrap();
    assert!(lease.verify_personal_v4_archive_path(&foreign_v4).is_err());
    let selected = lease.verify_personal_v4_archive_path(&v4).unwrap();
    #[cfg(windows)]
    {
        let canonical = v4.canonicalize().unwrap();
        let dos = canonical.to_str().unwrap().strip_prefix(r"\\?\").unwrap();
        let display = dos.replace('\\', "/");
        selected.require_same(&lease.verify_personal_v4_archive_path(&canonical).unwrap()).unwrap();
        selected.require_same(&lease.verify_personal_v4_archive_path(Path::new(&display)).unwrap()).unwrap();
        for share in [r"\\foreign.invalid\other-profile", r"\\?\UNC\foreign.invalid\other-profile"] {
            assert!(lease.verify_personal_v4_archive_path(&Path::new(share).join(v4.file_name().unwrap())).is_err());
        }
        let (parent, file) = dos.rsplit_once('\\').unwrap();
        let profile_name = parent.rsplit('\\').next().unwrap();
        let traversal = format!(r"{parent}\..\{profile_name}\{file}");
        assert!(lease.verify_personal_v4_archive_path(Path::new(&traversal)).is_err());
    }
    let rollback = runtime.execute(token, Access::PersonalOnly, |store| {
        assert_eq!(lease.personal_switch_status(store, renamed.revision, None)?.schema, 6);
        lease.prepare_personal_transition(store, "ordinary-return", true, Some(&selected))
    }).unwrap().unwrap();
    lease.confirm_personal_archive_switch(&rollback, &selected).unwrap();
    let retained = read_request(root).unwrap().unwrap().retained_file;
    assert!(runtime.rename_personal_parts_source(&lease, &workspace, renamed.revision,
        &source, "Блокируется во время возврата", |_| Ok(())).is_err());
    drop(runtime);
    drop(lease);

    let (lease, result, runtime) = ordinary_runtime(root);
    assert!(result.is_some());
    let workspace = runtime.status().unwrap().workspace_token;
    assert!(!runtime.status().unwrap().personal_excel);
    assert_eq!(runtime.execute(Some(&workspace), Access::Read, Storage::load).unwrap(), original);
    assert_eq!(fs::read(v4).unwrap(), copied_v4);
    let retained = root.join(retained);
    let archive = personal_parts::open_sealed_snapshot(&retained).unwrap();
    assert_eq!(read_schema_version(&archive).unwrap(), 6);
    let name: String = archive.query_row("SELECT name FROM report_data_sources WHERE id=?1", [&source], |row| row.get(0)).unwrap();
    assert_eq!(name, "Проверенный источник Б");
    drop(archive);
    let retained_bytes = fs::read(&retained).unwrap();
    runtime.execute(Some(&workspace), Access::PersonalOnly, |store| {
        let review = store.restore_preview(&recovery_file)?;
        assert!(lease.schedule_legacy_restore(store, &recovery_file, &review.verification)?.restart_required);
        Ok(())
    }).unwrap();
    drop(runtime);
    drop(lease);
    let (_lease, restored, runtime) = ordinary_runtime(root);
    assert!(restored.is_some_and(|result| result.restored));
    let workspace = runtime.status().unwrap().workspace_token;
    assert!(!runtime.status().unwrap().personal_excel);
    assert_eq!(runtime.execute(Some(&workspace), Access::Read, Storage::load).unwrap(), recovery_doc);
    assert_eq!(fs::read(retained).unwrap(), retained_bytes);
    assert_eq!(fs::read(recovery_file).unwrap(), recovery_bytes);
}

#[test]
fn ordinary_personal_group_removal_and_file_replacement_preserve_report_data() {
    use shared_runtime::{Access, ReportIndependentEdit};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut original = payload(100, "Исходное имя");
    original["settings"]["groups"] = json!([
        {"id":"flat","name":"Плоская","works":["Исходная работа"]},
        {"id":"root","name":"Корневая","works":["Ремонт"]},
        {"id":"sibling","name":"Соседняя","works":["Соседняя работа"]},
    ]);
    original["settings"]["catalog"] = json!([{"work":"Справочная работа","organization":"СМУ16"}]);
    v6_with_compound_day_from(root, original.clone());
    let (lease, _, runtime) = ordinary_runtime(root);
    prepare_like_frontend(&runtime);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let read = |sql: &str| runtime.execute(token, Access::Read, |store| {
        store.connect()?.query_row(sql, [], |row| row.get::<_, String>(0)).map_err(err)
    }).unwrap();
    let source_facts = || (
        read("SELECT json_group_array(json_array(id,CAST(json AS TEXT))) FROM (SELECT id,json FROM reports ORDER BY id)"),
        read("SELECT json_group_array(json_array(p.source_id,hex(p.file_sha256),hex(p.content_sha256),r.count,r.amount,q.issues))
              FROM daily_report_parts p JOIN daily_report_part_rows r USING(day,source_id)
              LEFT JOIN daily_report_part_quality q USING(day,source_id)"),
    );
    let facts = source_facts();
    let payload = || runtime.execute(token, Access::Read, Storage::load).unwrap();
    let revision = || runtime.execute(token, Access::Read, Storage::revision).unwrap();
    let handle = |id| runtime.execute(token, Access::Read, |store| {
        store.connect()?.query_row("SELECT handle FROM management_groups WHERE id=?1", [id], |row| row.get::<_, i64>(0)).map_err(err)
    }).unwrap();

    let flat = handle("flat");
    assert!(runtime.delete_personal_workspace_flat_group(&lease, Some("other"), revision(), flat).is_err());
    assert!(runtime.delete_personal_workspace_flat_group(&lease, token, revision() - 1, flat).is_err());
    runtime.delete_personal_workspace_flat_group(&lease, token, revision(), flat).unwrap();
    let branch = handle("root");
    runtime.edit_personal_ab_settings(&lease, &workspace, revision(), ReportIndependentEdit::CreateGroupUnder {
        id: "child".into(), name: "Подгруппа".into(), parent: Some(branch),
    }, |_| Ok(())).unwrap();
    let edit = |confirmed| GroupTreeEdit::Delete { group: branch, delete_descendants: false, confirmed };
    assert!(runtime.delete_workspace_group_tree(&lease, token, revision(), edit(false), None).is_err());
    runtime.delete_workspace_group_tree(&lease, token, revision(), edit(true), None).unwrap();
    let sorted_ids = || read("SELECT group_concat(id,',') FROM (SELECT id FROM management_groups ORDER BY id)");
    assert_eq!(sorted_ids(), "child,sibling");
    assert_eq!(payload()["settings"]["workGroupTreeParents"], json!([]));
    let child = handle("child");
    let initial = revision();
    assert!(runtime.delete_workspace_groups(&lease, token, initial, Some(&[child]), 2, None, true).is_err());
    assert!(runtime.delete_workspace_groups(&lease, token, initial, Some(&[i64::MAX]), 1, None, true).is_err());
    assert_eq!(revision(), initial);
    runtime.delete_workspace_groups(&lease, token, initial, Some(&[child]), 1, None, true).unwrap();
    assert_eq!(sorted_ids(), "sibling");

    let source = root.join("new-groups.json");
    let export = |id: &str| json!({
        "format":"work-groups","version":1,"groups":[{"id":id,"name":"Новая группа","works":["Ремонт"]}]
    }).to_string();
    fs::write(&source, export("replacement")).unwrap();
    let preview = |path: &Path| {
        let expected = revision();
        runtime.execute(token, Access::Read, |store| store.unified_groups_preview(expected, path)).unwrap()
    };
    let review = preview(&source);
    assert!(review.requires_backup);
    let recovery = root.join("group-import-backups");
    let before_import = payload();
    let pending = runtime.execute(token, Access::PersonalOnly, |store| lease.review_smoke_personal_switch(store, "group-recovery", true)).unwrap();
    lease.confirm_personal_switch(&pending).unwrap();
    assert!(runtime.import_workspace_groups(&lease, token, revision(), &source, &review.hash, true, Some(&recovery)).is_err());
    assert!(runtime.delete_workspace_groups(&lease, token, revision(), None, 1, None, true).is_err());
    assert!(!recovery.exists());
    assert!(lease.cancel_owned_personal_switch(&pending).unwrap());

    fs::write(&source, export("changed")).unwrap();
    assert!(runtime.import_workspace_groups(&lease, token, revision(), &source, &review.hash, true, Some(&recovery)).is_err());
    fs::write(&source, export("replacement")).unwrap();
    assert!(runtime.import_workspace_groups(&lease, token, revision(), &source, &review.hash, false, Some(&recovery)).is_err());
    fs::write(&recovery, b"blocked destination").unwrap();
    assert!(runtime.import_workspace_groups(&lease, token, revision(), &source, &review.hash, true, Some(&recovery)).is_err());
    assert_eq!(payload(), before_import);
    assert_eq!(source_facts(), facts);
    fs::remove_file(&recovery).unwrap();

    let conn = Connection::open(root.join(LIVE)).unwrap();
    conn.execute_batch("CREATE TRIGGER fixture_failed_group_import BEFORE INSERT ON kv
        WHEN NEW.name='settings' BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    assert!(runtime.import_workspace_groups(&lease, token, revision(), &source, &review.hash, true, Some(&recovery)).is_err());
    conn.execute_batch("DROP TRIGGER fixture_failed_group_import").unwrap();
    drop(conn);
    assert_eq!(payload(), before_import);
    assert_eq!(fs::read_dir(&recovery).unwrap().count(), 0);

    let (receipt, path) = runtime.import_workspace_groups(
        &lease, token, revision(), &source, &review.hash, true, Some(&recovery),
    ).unwrap();
    let backup = path.unwrap();
    assert_eq!(sorted_ids(), "replacement");
    assert_eq!(source_facts(), facts);
    let restore = preview(&backup);
    assert_eq!(restore.groups, 1);
    assert!(runtime.import_workspace_groups(&lease, token, receipt.revision - 1, &backup, &restore.hash, true, None).is_err());
    runtime.import_workspace_groups(&lease, token, receipt.revision, &backup, &restore.hash, true, None).unwrap();
    assert_eq!(payload()["settings"]["groups"], before_import["settings"]["groups"]);
    assert_eq!(payload()["settings"]["catalog"], original["settings"]["catalog"]);
    assert_eq!(source_facts(), facts);
    assert!(backup.is_file());
}

#[test]
fn ordinary_personal_clear_reports_removes_only_selected_profiles_reports_atomically() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut original = payload(100, "Исходное имя");
    original["settings"]["groups"] = json!([{"id":"group","name":"Группа","works":["Ремонт"]}]);
    original["settings"]["catalog"] = json!([{"work":"Справочная работа","organization":"СМУ16"}]);
    v6_with_compound_day_from(root, original.clone());
    let other = tempfile::tempdir().unwrap();
    save(other.path(), original.clone());
    let other_bytes = fs::read(other.path().join(LIVE)).unwrap();
    let archived_v4 = fs::read_dir(root).unwrap().map(|entry| entry.unwrap().path()).find(|path|
        path.file_name().unwrap().to_str().unwrap().starts_with(RETAINED_PREFIX)
    ).unwrap();
    let archive_bytes = fs::read(&archived_v4).unwrap();
    let (lease, _, runtime) = ordinary_runtime(root);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let source = root.join("metric.json");
    let bytes = json!({
        "kind":"labor","id":"kept","start":"2024-01-01","end":"2024-01-01","sourceName":"fixture.xlsx",
        "rows":[{"organization":"СМУ16","dimension":"Ремонт","values":{"hours":8,"units":3}}]
    });
    fs::write(&source, bytes.to_string()).unwrap();
    let metric = MetricImport::Json { source: source.to_str().unwrap() };
    let reviewed = runtime.preview_metric_import(token, metric).unwrap();
    runtime.apply_workspace_metric_import(&lease, token, metric, &reviewed.review_token).unwrap();

    let rev = runtime.execute(token, Access::Read, Storage::revision).unwrap();
    let live = root.join(LIVE);
    let before = protected_rows(&live);
    assert!(runtime.clear_workspace_reports(&lease, Some("foreign"), rev, &ManagementJob::new()).is_err());
    assert!(runtime.clear_workspace_reports(&lease, token, rev - 1, &ManagementJob::new()).is_err());
    let other_lease = AppRestoreLock::acquire(other.path()).unwrap();
    assert!(runtime.clear_workspace_reports(&other_lease, token, rev, &ManagementJob::new()).is_err());
    let pending = runtime.execute(token, Access::PersonalOnly, |store| lease.review_smoke_personal_switch(store, "before-clear", true)).unwrap();
    lease.confirm_personal_switch(&pending).unwrap();
    assert!(runtime.clear_workspace_reports(&lease, token, rev, &ManagementJob::new()).is_err());
    assert!(lease.cancel_owned_personal_switch(&pending).unwrap());

    let conn = Connection::open(&live).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(runtime.clear_workspace_reports(&lease, token, rev, &ManagementJob::new()).is_err());
    conn.execute_batch("ROLLBACK;
        CREATE TRIGGER fixture_failed_clear BEFORE DELETE ON reports
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    assert!(runtime.clear_workspace_reports(&lease, token, rev, &ManagementJob::new()).is_err());
    conn.execute_batch("DROP TRIGGER fixture_failed_clear").unwrap();
    drop(conn);
    let cancelled = ManagementJob::new();
    cancelled.cancel();
    assert!(runtime.clear_workspace_reports(&lease, token, rev, &cancelled).is_err());
    assert_eq!(protected_rows(&live), before);
    let receipt = runtime.clear_workspace_reports(&lease, token, rev, &ManagementJob::new()).unwrap();
    assert_eq!(receipt.deleted, 2);
    assert!(receipt.revision > rev);
    drop(runtime);
    drop(lease);

    let (_lease, _, runtime) = ordinary_runtime(root);
    let workspace = runtime.status().unwrap().workspace_token;
    runtime.execute(Some(&workspace), Access::Read, |store| {
        let doc = store.load()?;
        assert_eq!(doc["reports"], json!([]));
        assert_eq!(doc["settings"], original["settings"]);
        let conn = store.connect()?;
        for table in ["composed_report_days", "daily_report_parts", "daily_report_part_rows",
            "daily_report_part_organizations", "daily_report_part_quality", "report_rows",
            "management_report_meta", "report_source_diagnostic_links", "report_source_ownership"] {
            let count: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).map_err(err)?;
            assert_eq!(count, 0, "{table}");
        }
        let sources: i64 = conn.query_row("SELECT count(*) FROM report_data_sources", [], |row| row.get(0)).map_err(err)?;
        assert_eq!(sources, 2);
        assert_eq!(store.metric_summary("labor", "2024-01-01", "2024-01-01")?.values["hours"], Some(8.));
        Ok(())
    }).unwrap();
    assert_eq!(fs::read(archived_v4).unwrap(), archive_bytes);
    assert_eq!(fs::read(other.path().join(LIVE)).unwrap(), other_bytes);
    assert_eq!(fs::read_to_string(source).unwrap(), bytes.to_string());
}

#[test]
fn ordinary_personal_group_import_refuses_a_recovery_copy_that_cannot_restore_exact_groups() {
    use shared_runtime::Access;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut original = payload(100, "Исходное имя");
    original["settings"]["groups"] = json!([{
        "id":"legacy","name":" Старое имя ","works":["Ремонт"]
    }]);
    v6_with_compound_day_from(root, original);
    let (lease, _, runtime) = ordinary_runtime(root);
    let (revision, _) = prepare_like_frontend(&runtime);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let source = root.join("replacement.json");
    fs::write(&source, r#"{"format":"work-groups","version":1,"groups":[{"id":"new","name":"Новая","works":["Ремонт"]}]}"#).unwrap();
    let reviewed = runtime.execute(token, Access::Read, |store| store.unified_groups_preview(revision, &source)).unwrap();
    assert!(reviewed.requires_backup);
    let before = protected_rows(&root.join(LIVE));
    let recovery = root.join("recovery");
    let denied = runtime.import_workspace_groups(&lease, token, revision, &source, &reviewed.hash, true, Some(&recovery)).unwrap_err();
    assert!(denied.contains("нельзя точно восстановить из JSON"), "{denied}");
    assert_eq!(protected_rows(&root.join(LIVE)), before);
    assert_eq!(fs::read_dir(&recovery).unwrap().count(), 0);
}

#[test]
fn ordinary_personal_reopens_its_retained_v6_without_losing_the_current_v4() {
    use shared_runtime::{Access, ReportIndependentEdit};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    v6_with_compound_day(&root);
    let (lease, _, runtime) = ordinary_runtime(&root);
    let (revision, _) = prepare_like_frontend(&runtime);
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let reviewed = runtime.edit_personal_ab_settings(&lease, &workspace, revision,
        ReportIndependentEdit::AddCatalogEntry { work: "Настройка только в свежей v6".into(), organization: None },
        |_| Ok(())).unwrap();
    let expected = runtime.execute(token, Access::Read, Storage::load).unwrap();
    let rollback = runtime.execute(token, Access::PersonalOnly, |store| {
        lease.personal_switch_status(store, reviewed.revision, None)?;
        Ok(lease.prepare_personal_transition(store, "return-before-reopen", true, None)?.unwrap())
    }).unwrap();
    lease.confirm_personal_switch(&rollback).unwrap();
    let returned = read_request(&root).unwrap().unwrap();
    drop(runtime);
    drop(lease);

    let (lease, restored, runtime) = ordinary_runtime(&root);
    assert!(restored.is_some());
    let workspace = runtime.status().unwrap().workspace_token;
    let token = Some(workspace.as_str());
    let revision = || runtime.execute(token, Access::Read, Storage::revision).unwrap();
    let archive = root.join(&returned.retained_file);
    let archive_bytes = fs::read(&archive).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let foreign_path = outside.path().join(archive.file_name().unwrap());
    fs::copy(&archive, &foreign_path).unwrap();
    assert!(lease.verify_personal_v6_archive_path(&foreign_path).is_err());
    let untracked = root.join("exported.sqlite3");
    fs::copy(&archive, &untracked).unwrap();
    assert!(lease.verify_personal_v6_archive_path(&untracked).is_err());
    let selected = lease.verify_personal_v6_archive_path(&archive).unwrap();
    let reopen = |workspace, expected, id| runtime.execute(workspace, Access::PersonalOnly, |store| {
        lease.personal_switch_status(store, expected, None)?;
        lease.prepare_personal_v6_reopen(store, id, &selected)
    });
    assert!(reopen(Some("other-profile"), revision(), "wrong-token").is_err());
    assert!(reopen(token, revision() - 1, "wrong-revision").is_err());
    drop(reopen(token, revision(), "before-dialog-cancel").unwrap());
    assert!(!request_file(&root).exists());

    let reviewed = reopen(token, revision(), "changed-archive").unwrap();
    let conn = Connection::open(&archive).unwrap();
    conn.execute("UPDATE report_data_sources SET name='Подменённое имя' WHERE slot=1", []).unwrap();
    drop(conn);
    for _ in 0..2 {
        let denied = lease.confirm_personal_archive_switch(&reviewed, &selected).unwrap_err();
        assert!(denied.contains("Выбранная копия v6 изменилась"), "{denied}");
        assert!(!request_file(&root).exists());
    }
    fs::write(&archive, &archive_bytes).unwrap();

    let reviewed = reopen(token, revision(), "stale-live-v4").unwrap();
    let newer_v4 = payload(345, "Изменения в действующей v4");
    runtime.execute(token, Access::Write, |store| store.save(newer_v4.clone())).unwrap();
    assert!(lease.confirm_personal_archive_switch(&reviewed, &selected).is_err());
    assert!(!request_file(&root).exists());
    assert_eq!(runtime.execute(token, Access::Read, Storage::load).unwrap(), newer_v4);

    let cancelled = reopen(token, revision(), "confirmed-cancel").unwrap();
    lease.confirm_personal_archive_switch(&cancelled, &selected).unwrap();
    assert!(reopen(token, revision(), "while-pending").is_err());
    assert!(lease.install_update(|| -> Result<(), String> { panic!("installer cannot run") }).is_err());
    assert!(lease.cancel_owned_personal_switch(&cancelled).unwrap());
    assert!(!request_file(&root).exists());
    assert_eq!(runtime.execute(token, Access::Read, Storage::load).unwrap(), newer_v4);

    let verified = reopen(token, revision(), "confirmed-reopen").unwrap();
    lease.confirm_personal_archive_switch(&verified, &selected).unwrap();
    let request = read_request(&root).unwrap().unwrap();
    let marker = fs::read(request_file(&root)).unwrap();
    drop(runtime);
    drop(lease);

    run_child(&root, "OutgoingSaved", 74);
    let incoming = root.join(&request.incoming_file);
    let incoming_bytes = fs::read(&incoming).unwrap();
    fs::write(&incoming, b"failed candidate verification").unwrap();
    for _ in 0..2 {
        assert!(AppRestoreLock::acquire_for_startup(&root).is_err());
        assert_eq!(fs::read(request_file(&root)).unwrap(), marker);
        assert_eq!(inspect(&root.join(LIVE)).unwrap(), request.outgoing);
        assert_eq!(inspect(&root.join(&request.retained_file)).unwrap(), request.outgoing);
        assert_eq!(fs::read(&archive).unwrap(), archive_bytes);
    }
    fs::write(incoming, incoming_bytes).unwrap();
    for expected_restore in [true, false] {
        let (_lease, restored, runtime) = ordinary_runtime(&root);
        assert_eq!(restored.is_some(), expected_restore);
        assert!(runtime.status().unwrap().personal_excel);
        assert!(!request_file(&root).exists());
        let workspace = runtime.status().unwrap().workspace_token;
        runtime.execute(Some(&workspace), Access::Read, |store| {
            assert_eq!(store.load()?, expected);
            let conn = store.connect()?;
            let sums = conn.prepare(
                "SELECT s.slot,r.amount,r.count,q.issues FROM report_data_sources s
                 JOIN daily_report_part_rows r ON s.id=r.source_id
                 LEFT JOIN daily_report_part_quality q USING(day,source_id) ORDER BY s.slot",
            ).map_err(err)?.query_map([], |row| Ok((
                row.get::<_, i64>(0)?, row.get::<_, f64>(1)?, row.get::<_, Option<f64>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))).map_err(err)?.collect::<Result<Vec<_>,_>>().map_err(err)?;
            assert_eq!(sums[0], (1, 130., Some(15.), None));
            assert_eq!(sums[1].0, 2);
            assert_eq!((sums[1].1, sums[1].2), (60., None));
            assert!(sums[1].3.as_deref().unwrap().contains("Количество в B не указано"));
            Ok(())
        }).unwrap();
    }
    assert_eq!(fs::read(archive).unwrap(), archive_bytes);
    let protected_v4 = personal_parts::open_sealed_snapshot(&root.join(&request.retained_file)).unwrap();
    assert_eq!(read_schema_version(&protected_v4).unwrap(), 4);
    assert_eq!(witness(&protected_v4).unwrap(), request.outgoing);
}
