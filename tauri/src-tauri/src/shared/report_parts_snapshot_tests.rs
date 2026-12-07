use super::*;
use crate::storage::{read_model, report_parts::{apply_day_part, rename_source, DayPart, PartRow}};
use crate::storage::shared_folder::{retention, Publication};
use crate::storage::shared_runtime::{Access, PartChange, Runtime, WorkspaceStatus};
use crate::storage::TransferDirection;
use serde_json::json;
use std::cell::Cell;

const DAY: &str = "2024-01-06";

fn write_legacy(checkout: &Checkout, amount: i32) {
    checkout.storage.save(json!({
        "settings":{"orgNames":["Север","Юг","Запад","Восток"],"groups":[],"catalog":[]},
        "reports":[{
            "id":"legacy-day","type":"day","start":"2024-01-05","end":"2024-01-05",
            "rows":[{"organization":"Север","work":"Работа","count":1,"amount":amount}]
        }]
    })).unwrap();
}

fn directory_at(root: &Path, name: &str) -> PathBuf {
    let directory = root.join(name);
    fs::create_dir(&directory).unwrap();
    directory.canonicalize().unwrap()
}

fn fixture() -> (tempfile::TempDir, PathBuf, Generation) {
    let root = tempfile::tempdir().unwrap();
    let folder = directory_at(root.path(), "share");
    let head = seed_legacy_share(root.path(), &folder);
    (root, folder, head)
}

fn seed_legacy_share(root: &Path, folder: &Path) -> Generation {
    let cache = directory_at(root, "first");
    let checkout = Checkout::open(folder, &cache).unwrap();
    write_legacy(&checkout, 50);
    assert_eq!(checkout.snapshot.prepare_publication(&checkout.storage).unwrap().publish().unwrap(), 1);
    let head = read_head(folder).unwrap().unwrap();
    assert_eq!(head.format, Format::Legacy);
    head
}

fn legacy_amount(conn: &Connection) -> i64 {
    conn.query_row("SELECT json_extract(CAST(json AS TEXT),'$.rows[0].amount')
                    FROM reports WHERE id='legacy-day'", [], |row| row.get(0)).unwrap()
}

fn part(conn: &mut Connection, slot: i64, amount: Option<f64>) -> Result<(), String> {
    let id: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get(0))
        .map_err(err)?;
    let revision = read_model::revision(conn)?;
    if slot == 1 {
        rename_source(conn, revision, &id, "Подрядчик")?;
    }
    let revision = read_model::revision(conn)?;
    apply_day_part(conn, revision, &DayPart {
        day: DAY, source_id: &id, file_sha256: [slot as u8; 32], organizations: &["Север"],
        rows: &[PartRow { organization:"Север", work:"Работа", count: Some(2.), amount }],
    }, false)?;
    Ok(())
}

#[test]
fn report_parts_v6_copy_keeps_v4_and_reads_committed_v5_wal_without_promoting_quality() {
    let (root, folder, _) = fixture();
    let checkout = Checkout::open(&folder, &directory_at(root.path(), "source-copy")).unwrap();
    let root_path = root.path().canonicalize().unwrap();
    let v4 = root_path.join("original-v4.sqlite3");
    checkout.storage.backup_sqlite_verified(&v4).unwrap();
    let original_v4 = fs::read(&v4).unwrap();
    let fresh = root_path.join("from-v4.sqlite3");
    Storage::prepare_report_parts_v6_copy(&v4, &fresh).unwrap();
    assert_eq!(fs::read(&v4).unwrap(), original_v4);

    // An experimental v5 checkpoint has the original five parts tables.
    // Keep the connection open so B's committed changes still live in WAL.
    let mut source = Connection::open(&fresh).unwrap();
    part(&mut source, 1, Some(0.)).unwrap();
    source.pragma_update(None, "journal_mode", "WAL").unwrap();
    part(&mut source, 2, None).unwrap();
    let part_schema:String = source.query_row("SELECT sql FROM sqlite_schema WHERE name='daily_report_part_rows'",
        [], |row| row.get(0)).unwrap();
    source.execute_batch(&format!("BEGIN;
        DROP TABLE daily_report_part_quality;
        ALTER TABLE daily_report_part_rows RENAME TO test_rows_with_null;
        {};
        INSERT INTO daily_report_part_rows SELECT * FROM test_rows_with_null;
        DROP TABLE test_rows_with_null;
        PRAGMA user_version=5; COMMIT;",
        part_schema.replace("count REAL,", "count REAL NOT NULL,"))).unwrap();
    read_model::allow_missing_amount(&source).unwrap();
    read_model::initialize(&source).unwrap();
    let original_v5 = fs::read(&fresh).unwrap();
    let wal = fresh.with_extension("sqlite3-wal");
    let original_wal = fs::read(&wal).unwrap();
    assert!(!original_wal.is_empty());
    let revision = read_model::revision(&source).unwrap();
    let contents = |conn: &Connection| -> String {
        conn.query_row("SELECT json_array(
            (SELECT group_concat(id||':'||slot||':'||name) FROM (SELECT * FROM report_data_sources ORDER BY slot)),
            (SELECT group_concat(quote(json)) FROM (SELECT * FROM reports ORDER BY id)),
            (SELECT group_concat(name||':'||quote(json)) FROM (SELECT * FROM kv ORDER BY name)),
            (SELECT group_concat(source_id||':'||quote(count)||':'||quote(amount))
                FROM (SELECT * FROM daily_report_part_rows ORDER BY source_id))
        )", [], |r| r.get(0)).unwrap()
    };
    let dest = root_path.join("from-v5.sqlite3");
    assert_eq!(Storage::prepare_report_parts_v6_copy(&fresh, &dest).unwrap(), revision);
    assert_eq!(fs::read(&fresh).unwrap(), original_v5);
    assert_eq!(fs::read(&wal).unwrap(), original_wal);
    assert!(!dest.with_extension("sqlite3-wal").exists());
    let reopened = Connection::open(&dest).unwrap();
    assert_eq!(reopened.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 6);
    assert_eq!(read_model::revision(&reopened).unwrap(), revision);
    assert_eq!(contents(&source), contents(&reopened));
    for table in ["daily_report_part_rows", "report_rows"] {
        let not_null = |conn:&Connection| conn.query_row(
            "SELECT [notnull] FROM pragma_table_info(?1) WHERE name='count'", [table],
            |row| row.get::<_,bool>(0)).unwrap();
        assert!(not_null(&source));
        assert!(!not_null(&reopened));
    }
    assert_eq!(reopened.query_row("SELECT COUNT(*) FROM daily_report_part_quality", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(legacy_amount(&reopened), 50);

    assert!(Storage::prepare_report_parts_v6_copy(&fresh, &dest).is_err());
    assert!(Storage::prepare_report_parts_v6_copy(&fresh, &fresh).is_err());
    source.execute("UPDATE daily_report_part_rows SET amount=99 WHERE amount IS NULL", []).unwrap();
    let rejected = root_path.join("rejected.sqlite3");
    assert!(Storage::prepare_report_parts_v6_copy(&fresh, &rejected).is_err());
    assert!(!rejected.exists());
    assert_eq!(legacy_amount(&Connection::open(&v4).unwrap()), 50);
    assert_eq!(fs::read(&v4).unwrap(), original_v4);
    assert_eq!(legacy_amount(&reopened), 50);
}

#[test]
fn legacy_remains_default_and_activation_stops_cached_fresh_and_pending_legacy_writers() {
    let (root, folder, first) = fixture();
    let old_cache = directory_at(root.path(), "old-cache");
    let old_journal = directory_at(root.path(), "old-pending");
    let new_journal = directory_at(root.path(), "new-pending");
    let mut old = Checkout::open(&folder, &old_cache).unwrap();
    old.retain(None);
    // This mutation is in a private fork, not the retained checkout.
    let old_candidate = old.snapshot.fork(&old.storage, &old_cache).unwrap();
    write_legacy(&old_candidate, 70);
    let old_write = old_candidate.snapshot.prepare_publication(&old_candidate.storage).unwrap();
    old_write.persist(&old_journal).unwrap();

    let mutated = Cell::new(false);
    assert!(PendingParts::prepare_update(&folder, &new_journal, first, |_| {
        mutated.set(true);
        Ok(())
    }).err().unwrap().contains("активируйте"));
    assert!(!mutated.get());
    assert_eq!(read_head(&folder).unwrap(), Some(first));
    assert_eq!(fs::read_dir(&new_journal).unwrap().count(), 0);

    let backup = root.path().join("before-v5.sqlite3");
    let activation = PendingParts::prepare_activation(&folder, &new_journal, first, &backup).unwrap();
    let blocked = lock_publication(&folder).unwrap();
    assert!(activation.publish().is_err());
    assert_eq!(read_head(&folder).unwrap(), Some(first));
    drop(blocked);
    let head = activation.publish().unwrap();
    assert_eq!((head.number, head.format), (2, Format::Parts));
    assert_eq!(super::head(&folder).unwrap(), 2); // the legacy scanner sees the same filename.
    // The legacy reader enters through the strict header parser before it checks the cache.
    let mut legacy_input = open_regular(&path(&folder, head.number)).unwrap();
    assert!(snapshot_header(&mut legacy_input, head.number).err().unwrap().contains("только для чтения"));
    assert_eq!(legacy_amount(&old.storage.connect().unwrap()), 50);
    assert!(old_write.publish().is_err());
    drop(old_write);
    assert!(Publication::resume(&folder, &old_journal).unwrap().publish().is_err());
    assert!(retention::configure(&folder, true, head.number, Some(&super::super::hex_digest(head.digest))).is_err());
    let old_reset_cache = directory_at(root.path(), "old-reset");
    let reset = Checkout::empty_successor(
        &folder, &old_reset_cache, head.number, Some(&super::super::hex_digest(head.digest)), false,
    ).unwrap();
    assert!(reset.snapshot.prepare_publication(&reset.storage).unwrap().publish().is_err());
    assert_eq!(read_head(&folder).unwrap(), Some(head));
    assert!(!path(&folder, 3).exists());
}

#[test]
fn old_writer_wins_then_activation_requires_a_fresh_confirmation() {
    let (root, folder, first) = fixture();
    let new_journal = directory_at(root.path(), "first-confirmation");
    let old_cache = directory_at(root.path(), "old-cache");
    let activation = PendingParts::prepare_activation(
        &folder, &new_journal, first, &root.path().join("first-backup.sqlite3"),
    ).unwrap();
    let old = Checkout::open(&folder, &old_cache).unwrap();
    write_legacy(&old, 70);
    let old_write = old.snapshot.prepare_publication(&old.storage).unwrap();
    assert_eq!(old_write.publish().unwrap(), 2);
    assert_eq!(activation.publish().unwrap_err(), RETRY);
    drop(activation);
    assert_eq!(PendingParts::resume(&folder, &new_journal).unwrap().publish().unwrap_err(), RETRY);
    let head = read_head(&folder).unwrap().unwrap();
    assert_eq!((head.number, head.format), (2, Format::Legacy));
    let inspected = Checkout::open(&folder, &old_cache).unwrap();
    assert_eq!(legacy_amount(&inspected.storage.connect().unwrap()), 70);

    let confirmed = directory_at(root.path(), "new-confirmation");
    let backup = root.path().join("confirmed-backup.sqlite3");
    let ready = PendingParts::prepare_activation(&folder, &confirmed, head, &backup).unwrap();
    assert_eq!(legacy_amount(&Connection::open(&backup).unwrap()), 70);
    let parts = ready.publish().unwrap();
    let conn = restore_parts(&path(&folder, 3), parts, &directory_at(root.path(), "pulled")).unwrap();
    assert_eq!(legacy_amount(&conn), 70);
    // Acknowledging an actually published old generation is read-only.
    assert_eq!(old_write.publish().unwrap(), 2);
    assert_eq!(read_head(&folder).unwrap(), Some(parts));
}

#[test]
fn parts_roundtrip_and_restarted_pending_do_not_replace_later_generation() {
    let (root, folder, first) = fixture();
    let activation_dir = directory_at(root.path(), "activation");
    let active = PendingParts::prepare_activation(
        &folder, &activation_dir, first, &root.path().join("backup.sqlite3"),
    ).unwrap().publish().unwrap();
    let journal_a = directory_at(root.path(), "journal-a");
    let stale = PendingParts::prepare_update(&folder, &journal_a, active, |conn| part(conn, 1, Some(130.))).unwrap();
    let written = stale.publish().unwrap();
    drop(stale); // simulate losing the result and restarting with only on-disk pending data.
    let journal_b = directory_at(root.path(), "journal-b");
    let latest = PendingParts::prepare_update(&folder, &journal_b, written, |conn| part(conn, 2, Some(60.)))
        .unwrap().publish().unwrap();
    assert_eq!(PendingParts::resume(&folder, &journal_a).unwrap().publish().unwrap(), written);
    assert_eq!(read_head(&folder).unwrap(), Some(latest));

    let scratch = directory_at(root.path(), "restored");
    let conn = restore_parts(&path(&folder, latest.number), latest, &scratch).unwrap();
    let amounts: (i64, f64, f64, i64) = conn.query_row(
        "SELECT count(*),sum(count),sum(amount),count(DISTINCT report_id) FROM report_rows",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).unwrap();
    assert_eq!(amounts, (2,4.,190.,1));
    let registry: Vec<(String, String)> = conn.prepare("SELECT id,name FROM report_data_sources ORDER BY slot")
        .unwrap().query_map([], |r| Ok((r.get(0)?,r.get(1)?))).unwrap().collect::<Result<_,_>>().unwrap();
    assert_eq!(registry[0].1, "Подрядчик");
    let stored_a: String = conn.query_row(
        "SELECT source_id FROM daily_report_parts WHERE file_sha256=?1", [&[1u8;32]], |r| r.get(0),
    ).unwrap();
    assert_eq!(stored_a, registry[0].0);

    // Missing input or a mismatched derived report fails before creating a pending publication.
    let rejected = directory_at(root.path(), "reject");
    assert!(PendingParts::prepare_update(&folder, &rejected, latest, |conn| {
        conn.execute("UPDATE reports SET json=json_set(CAST(json AS TEXT),'$.amount',5)
                      WHERE id IN (SELECT report_id FROM composed_report_days)", []).map_err(err)?;
        Ok(())
    }).err().unwrap().contains("не соответствует"));
    assert_eq!(fs::read_dir(rejected).unwrap().count(), 0);
    assert_eq!(read_head(&folder).unwrap(), Some(latest));
}

#[test]
fn rollback_uses_a_separate_v4_copy_and_preserves_new_snapshot_and_backup() {
    let (root, folder, first) = fixture();
    let legacy_share = directory_at(root.path(), "rollback-share");
    fs::copy(path(&folder, first.number), path(&legacy_share, first.number)).unwrap();
    let backup = root.path().join("before-v5.sqlite3");
    let activation_dir = directory_at(root.path(), "activation");
    let active = PendingParts::prepare_activation(&folder, &activation_dir, first, &backup)
        .unwrap().publish().unwrap();
    let pending = directory_at(root.path(), "pending");
    let latest = PendingParts::prepare_update(&folder, &pending, active, |conn| {
        part(conn, 1, None)?;
        part(conn, 2, Some(0.))
    }).unwrap().publish().unwrap();
    let rolled_back = Checkout::open(&legacy_share, &directory_at(root.path(), "old-rollback")).unwrap();
    assert_eq!(legacy_amount(&rolled_back.storage.connect().unwrap()), 50);
    let v4 = Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(v4.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 4);
    assert_eq!(legacy_amount(&v4), 50);
    drop(v4);
    let restore_tool = Storage::new(root.path().join("restore-tool")).unwrap();
    let v4_copy = restore_tool.restore_preview(&backup).unwrap();
    let restored_v4 = directory_at(root.path(), "restored-v4");
    restore_tool.restore_verified_copy(&backup, &v4_copy.verification, &restored_v4.join("reports.sqlite3"))
        .unwrap();
    assert_eq!(legacy_amount(&Storage::new(restored_v4).unwrap().connect().unwrap()), 50);
    let mut legacy_input = open_regular(&path(&folder, latest.number)).unwrap();
    assert!(snapshot_header(&mut legacy_input, latest.number).is_err());

    let fresh = directory_at(root.path(), "fresh-v5");
    let conn = restore_parts(&path(&folder, latest.number), latest, &fresh).unwrap();
    let legacy_export = root.path().join("legacy-export.sqlite3");
    let v5_as_legacy = Storage::new(fresh.join("data")).unwrap();
    assert!(wire::export_wire(&v5_as_legacy, &legacy_export).unwrap_err().contains("новее"));
    assert!(!legacy_export.exists());
    let data = root.path().join("after-v5.sqlite3");
    let mut v5 = Connection::open(&data).unwrap();
    rusqlite::backup::Backup::new(&conn, &mut v5).unwrap().step(-1).unwrap();
    let recorded: (i64,i64,i64) = v5.query_row(
        "SELECT count(*),count(*) FILTER(WHERE amount IS NULL),count(*) FILTER(WHERE amount=0)
         FROM daily_report_part_rows WHERE day=?1", [DAY], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).unwrap();
    assert_eq!(recorded, (2,1,1));
    drop(v5);
    assert_eq!(crate::storage::recovery::check_snapshot(&data).unwrap().report_count, 2);
    assert_eq!(read_head(&folder).unwrap(), Some(latest));

    // Verifying a damaged copy must fail before touching an independent target.
    let corrupt = root.path().canonicalize().unwrap().join("damaged.snapshot");
    fs::copy(path(&folder, latest.number), &corrupt).unwrap();
    File::options().append(true).open(&corrupt).unwrap().write_all(b"changed").unwrap();
    let untouched = directory_at(root.path(), "untouched");
    assert!(restore_parts(&corrupt, latest, &untouched).err().unwrap().contains("Контрольная сумма"));
    assert_eq!(fs::read_dir(&untouched).unwrap().count(), 0);
}

#[test]
fn newer_header_alone_is_not_a_valid_parts_payload() {
    let (root, folder, first) = fixture();
    let mut old = open_regular(&path(&folder, first.number)).unwrap();
    snapshot_header(&mut old, first.number).unwrap();
    let mut payload = NamedTempFile::new_in(root.path()).unwrap();
    io::copy(&mut old, payload.as_file_mut()).unwrap();
    payload.as_file_mut().rewind().unwrap();
    let mut header = PartsHeader { digest:[0;32], base:first.number, base_digest:first.digest };
    let mut framed = NamedTempFile::new_in(root.path().canonicalize().unwrap()).unwrap();
    header.write(framed.as_file_mut()).unwrap();
    header.digest = header.copy_payload(payload.as_file_mut(), framed.as_file_mut()).unwrap();
    framed.as_file_mut().rewind().unwrap();
    header.write(framed.as_file_mut()).unwrap();
    framed.as_file_mut().sync_all().unwrap();
    let framed = framed.into_temp_path();
    let copied = directory_at(root.path(), "copied");
    assert!(restore_parts(&framed, header.generation().unwrap(), &copied).err().unwrap().contains("структура"));
    let conn = Connection::open(copied.join("data/reports.sqlite3")).unwrap();
    let inserted: i64 = conn.query_row("SELECT count(*) FROM reports", [], |r| r.get(0)).unwrap();
    assert_eq!(inserted, 0);
}

fn connect_runtime(runtime: &Runtime, folder: &Path) -> WorkspaceStatus {
    runtime.grant(folder.to_owned()).unwrap();
    runtime.connect(folder).unwrap()
}

fn activate_fixture(root: &Path, folder: &Path, base: Generation) -> Generation {
    PendingParts::prepare_activation(
        folder, &directory_at(root, "runtime-activation"), base, &root.join("pre-f32.sqlite3"),
    ).unwrap().publish().unwrap()
}

fn publish_test_parts(root: &Path, folder: &Path, base: Generation) -> Generation {
    PendingParts::prepare_update(folder, &directory_at(root, "runtime-parts"), base, |conn| {
        part(conn, 1, Some(0.))?;
        part(conn, 2, None)
    }).unwrap().publish().unwrap()
}

#[test]
fn runtime_reads_parts_on_pull_connect_and_restart_and_guards_incompatible_actions() {
    let (root, folder, first) = fixture();
    let profile = root.path().join("runtime-reader");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let prior = connect_runtime(&runtime, &folder);
    assert_eq!(prior.generation, Some(1));
    let active = activate_fixture(root.path(), &folder, first);
    let latest = publish_test_parts(root.path(), &folder, active);
    let current = runtime.sync().unwrap();
    assert!(current.available);
    assert_eq!(current.generation, Some(latest.number));
    let token = Some(current.workspace_token.as_str());
    assert!(runtime.execute::<()>(token, Access::Write, |_| {
        panic!("write action ran on a parts checkout");
    }).is_err());
    assert_eq!(runtime.preview_reset(&current.workspace_token).unwrap().confirmed_generation, latest.number);
    assert!(runtime.set_snapshot_retention(&current.workspace_token, true).is_err());
    assert!(runtime.set_snapshot_retention(&current.workspace_token, false).is_err());
    let preview = runtime.preview_report_transfer(token, 0, TransferDirection::ToPersonal, None).unwrap();
    assert!(preview.rows.iter().any(|row| row.start == DAY && row.status == "composed_source"));
    assert!(preview.rows.iter().any(|row| row.id == "legacy-day" && row.status == "ready"));

    let saved = root.path().join("runtime-backup.sqlite3");
    let composed_id = runtime.execute(token, Access::Read, |store| {
        let report = store.load()?["reports"].as_array().unwrap().iter()
            .find(|report| report["start"] == DAY).unwrap().clone();
        assert_eq!(report["rows"][0]["amount"], 0.);
        assert!(report["rows"][1]["amount"].is_null());
        let revision = store.revision()?;
        assert_eq!(store.report_page(revision, &Default::default(), None, 10)?.len(), 2);
        store.startup_report_page(revision, "day".into(), None, 10)?;
        assert_eq!(store.backup_sqlite_verified(&saved)?, revision);
        assert!(store.connect_analysis_snapshot(None).is_ok());
        assert!(wire::export_wire(store, &root.path().join("incomplete-v1.sqlite3")).is_err());
        Ok(report["id"].as_str().unwrap().to_owned())
    }).unwrap();
    runtime.execute(token, Access::CachedIndex, |store| {
        let revision = store.revision()?;
        store.analysis_index_settings(revision)?;
        store.analysis_index_report_for_startup(&composed_id, revision)?;
        Ok(())
    }).unwrap();
    let backup = Connection::open(&saved).unwrap();
    let marks: (i64, i64) = backup.query_row(
        "SELECT sum(amount IS NULL),sum(amount=0) FROM daily_report_part_rows",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(marks, (1, 1));
    drop(backup);
    let fresh = Runtime::new(root.path().join("runtime-fresh")).unwrap();
    assert_eq!(connect_runtime(&fresh, &folder).generation, Some(latest.number));
    let personal = Storage::new(root.path().join("personal")).unwrap();
    let check = personal.restore_preview(&saved).unwrap();
    let copy = root.path().join("runtime-recovery-copy.sqlite3");
    assert_eq!(personal.restore_verified_copy(&saved, &check.verification, &copy).unwrap().verification,
        check.verification);
    assert!(personal.schedule_restore(&saved, &check.verification).unwrap_err().contains("не поддерживается"));
    assert!(!personal.restore_is_pending().unwrap());

    drop(runtime);
    let restarted = Runtime::new(profile.clone()).unwrap();
    assert_eq!(restarted.status().unwrap().generation, Some(latest.number));
    assert_eq!(read_head(&folder).unwrap(), Some(latest));
    // A higher number alone cannot make an old-format snapshot the new head.
    let incompatible = path(&folder, latest.number + 1);
    fs::copy(path(&folder, first.number), &incompatible).unwrap();
    let blocked = restarted.sync().unwrap();
    assert!(!blocked.available);
    assert!(blocked.error.unwrap().contains("вернулась к прежнему формату"));
    fs::remove_file(incompatible).unwrap();
    assert_eq!(restarted.sync().unwrap().generation, Some(latest.number));
    drop(restarted);

    // A locally remembered parts checkout must never become an empty v4 reset,
    // even after restart with all remote snapshots absent.
    fs::rename(&folder, root.path().join("preserved-share")).unwrap();
    fs::create_dir(&folder).unwrap();
    let missing = Runtime::new(profile).unwrap();
    let status = missing.status().unwrap();
    assert!(!status.available);
    assert!(missing.preview_reset(&status.workspace_token).is_err());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}

fn interrupted_legacy_write(runtime: &Runtime, folder: &Path, profile: &Path) -> PathBuf {
    let before = connect_runtime(runtime, folder);
    assert!(runtime.set_snapshot_retention(&before.workspace_token, true).unwrap().retention_enabled);
    let lock = lock_publication(&directory(folder).unwrap()).unwrap();
    let error = runtime.execute(Some(&before.workspace_token), Access::Write, |store| {
        store.save(json!({"settings":{"orgNames":["Север","Юг","Запад","Восток"],"groups":[],"catalog":[]},
            "reports":[{"id":"old-draft","type":"day","start":"2024-01-07","end":"2024-01-07","rows":[]}]}))
    }).unwrap_err();
    assert!(error.contains("пока не подтверждены"), "{error}");
    drop(lock);
    assert!(runtime.status().unwrap().pending);
    runtime_pending(profile)
}

fn runtime_pending(profile: &Path) -> PathBuf {
    let caches = profile.join("private-workspace/shared-cache");
    fs::read_dir(caches).unwrap().next().unwrap().unwrap().path().join("pending")
}

#[test]
fn runtime_restart_keeps_a_conflicting_legacy_pending_until_explicit_discard() {
    let (root, folder, first) = fixture();
    let profile = root.path().join("runtime-conflict");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let journal = interrupted_legacy_write(&runtime, &folder, &profile);
    drop(runtime);
    let latest = activate_fixture(root.path(), &folder, first);
    let runtime = Runtime::new(profile).unwrap();
    let conflict = runtime.sync().unwrap();
    assert!(conflict.pending && !conflict.available);
    assert!(journal.exists());
    assert_eq!(read_head(&folder).unwrap(), Some(latest));
    let settled = runtime.discard_pending(Some(&conflict.workspace_token)).unwrap();
    assert!(!settled.pending && settled.available);
    assert_eq!(settled.generation, Some(latest.number));
    runtime.execute(Some(&settled.workspace_token), Access::Read, |store| {
        assert_eq!(legacy_amount(&store.connect()?), 50);
        Ok(())
    }).unwrap();
}

#[test]
fn runtime_restart_confirms_an_old_ack_then_pulls_the_later_parts_generation() {
    let (root, folder, _) = fixture();
    let profile = root.path().join("runtime-ack");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let journal = interrupted_legacy_write(&runtime, &folder, &profile);
    drop(runtime);
    // The share committed the write, but the originating runtime did not see its result.
    assert_eq!(Publication::resume(&folder, &journal).unwrap().publish().unwrap(), 2);
    let latest = activate_fixture(root.path(), &folder, read_head(&folder).unwrap().unwrap());
    let latest = publish_test_parts(root.path(), &folder, latest);
    let runtime = Runtime::new(profile).unwrap();
    assert!(runtime.status().unwrap().pending);
    let status = runtime.sync().unwrap();
    assert!(status.available && !status.pending);
    assert_eq!(status.generation, Some(latest.number));
    assert!(!journal.exists());
    assert!(!status.retention_enabled);
    assert!(retention::enabled(&folder).unwrap());
    assert!(path(&folder, 1).exists(), "the legacy policy did not prune a mixed-format share");
    runtime.execute(Some(&status.workspace_token), Access::Read, |store| {
        let reports = store.load()?;
        assert!(reports["reports"].as_array().unwrap().iter().any(|report| report["id"] == "old-draft"));
        assert!(reports["reports"].as_array().unwrap().iter().any(|report| report["start"] == DAY));
        Ok(())
    }).unwrap();
    assert_eq!(read_head(&folder).unwrap(), Some(latest));
}

fn runtime_part(runtime: &Runtime, status: &WorkspaceStatus, slot: i64) -> Result<PartChange, String> {
    let token = Some(status.workspace_token.as_str());
    let (source_id, revision) = runtime.execute(token, Access::Read, |store| {
        let source_id: String = store.connect()?.query_row(
            "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |row| row.get(0),
        ).map_err(err)?;
        Ok((source_id, store.revision()?))
    })?;
    let amount = if slot == 1 { 130. } else { 60. };
    runtime.apply_shared_day_part(token, revision, &DayPart {
        day: DAY, source_id: &source_id, file_sha256: [slot as u8; 32],
        organizations: &["Север"],
        rows: &[PartRow { organization: "Север", work: "Работа", count: Some(2.), amount: Some(amount) }],
    }, false)
}

fn assert_composed(runtime: &Runtime, status: &WorkspaceStatus, count: i64, amount: f64) {
    runtime.execute(Some(&status.workspace_token), Access::Read, |store| {
        let conn = store.connect()?;
        let (parts, total, projections): (i64, f64, i64) = conn.query_row(
            "SELECT (SELECT count(*) FROM daily_report_parts WHERE day=?1),
                    json_extract(CAST(r.json AS TEXT),'$.amount'),
                    (SELECT count(*) FROM reports d WHERE d.period_start=?1)
             FROM composed_report_days c JOIN reports r ON r.id=c.report_id WHERE c.day=?1",
            [DAY], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).map_err(err)?;
        assert_eq!((parts, total, projections), (count, amount, 1));
        Ok(())
    }).unwrap();
}

#[test]
fn runtime_parts_writer_preserves_both_conflicts_until_a_new_review() {
    for winner in [1, 2] {
        let (root, folder, first) = fixture();
        let active = activate_fixture(root.path(), &folder, first);
        let winner_profile = root.path().join("parts-winner");
        let loser_profile = root.path().join("parts-loser");
        let first_client = Runtime::new(winner_profile.clone()).unwrap();
        let second_client = Runtime::new(loser_profile.clone()).unwrap();
        let left = connect_runtime(&first_client, &folder);
        let right = connect_runtime(&second_client, &folder);
        let lock = lock_publication(&folder).unwrap();
        for (client, status, slot) in [(&first_client, &left, winner), (&second_client, &right, 3 - winner)] {
            let error = runtime_part(client, status, slot).unwrap_err();
            assert!(error.contains("пока не подтверждены"), "{error}");
        }
        let loser_directory = runtime_pending(&loser_profile);
        assert!(loser_directory.join("pending.snapshot").exists(), "{:?}", second_client.status().unwrap().error);
        assert_eq!(read_head(&folder).unwrap(), Some(active));
        drop(lock);
        let confirmed = first_client.sync().unwrap();
        assert!(confirmed.available && !confirmed.pending);
        assert_eq!(confirmed.generation, Some(3));
        assert_composed(&first_client, &confirmed, 1, if winner == 1 { 130. } else { 60. });
        assert!(!runtime_pending(&winner_profile).exists());

        drop(second_client);
        let second_client = Runtime::new(loser_profile).unwrap();
        let conflict = second_client.sync().unwrap();
        assert!(!conflict.available && conflict.pending);
        assert!(loser_directory.join("pending.snapshot").exists());
        let working = Connection::open(loser_directory.join("working.sqlite3")).unwrap();
        let amount: f64 = working.query_row(
            "SELECT amount FROM daily_report_part_rows WHERE day=?1", [DAY], |row| row.get(0),
        ).unwrap();
        assert_eq!(amount, if winner == 1 { 60. } else { 130. });
        drop(working);
        assert_eq!(head(&folder).unwrap(), 3);
        let reconciled = second_client.discard_pending(Some(&conflict.workspace_token)).unwrap();
        assert_eq!(runtime_part(&second_client, &reconciled, 3 - winner).unwrap(), PartChange::Published);
        let current = second_client.status().unwrap();
        assert_eq!(current.generation, Some(4));
        assert_composed(&second_client, &current, 2, 190.);
        assert_eq!(runtime_part(&second_client, &current, 3 - winner).unwrap(), PartChange::Unchanged);
        assert_eq!(head(&folder).unwrap(), 4);
    }
}

#[test]
fn runtime_parts_writer_recovers_a_lost_ack_without_replacing_a_later_generation() {
    let (root, folder, first) = fixture();
    activate_fixture(root.path(), &folder, first);
    let profile = root.path().join("parts-ack");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let status = connect_runtime(&runtime, &folder);
    let lock = lock_publication(&folder).unwrap();
    assert!(runtime_part(&runtime, &status, 1).unwrap_err().contains("пока не подтверждены"));
    let journal = runtime_pending(&profile);
    assert!(journal.exists(), "{:?}", runtime.status().unwrap().error);
    drop(runtime);
    drop(lock);
    // Deliver the published snapshot without delivering the result to the initiating runtime.
    assert_eq!(Publication::resume(&folder, &journal).unwrap().publish().unwrap(), 3);
    let other = Runtime::new(root.path().join("parts-other")).unwrap();
    let current = connect_runtime(&other, &folder);
    assert_eq!(runtime_part(&other, &current, 2).unwrap(), PartChange::Published);
    let latest = read_head(&folder).unwrap().unwrap();
    assert_eq!(latest.number, 4);

    let restarted = Runtime::new(profile).unwrap();
    let recovered = restarted.sync().unwrap();
    assert!(recovered.available && !recovered.pending);
    assert_eq!(recovered.generation, Some(latest.number));
    assert!(!journal.exists());
    assert_eq!(read_head(&folder).unwrap(), Some(latest));
    assert_composed(&restarted, &recovered, 2, 190.);
}

#[test]
fn runtime_parts_writer_blocks_legacy_and_detects_a_corrupt_pending_before_publication() {
    let (root, folder, first) = fixture();
    let profile = root.path().join("parts-corruption");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let legacy = connect_runtime(&runtime, &folder);
    assert!(runtime.apply_shared_day_part(Some(&legacy.workspace_token), 0, &DayPart {
        day: DAY, source_id: "unavailable", file_sha256: [1; 32], organizations: &[], rows: &[],
    }, false).unwrap_err().contains("уже активированная"));
    assert!(!runtime_pending(&profile).exists());
    assert_eq!(read_head(&folder).unwrap(), Some(first));
    let active = activate_fixture(root.path(), &folder, first);
    let status = runtime.sync().unwrap();
    let lock = lock_publication(&folder).unwrap();
    assert!(runtime_part(&runtime, &status, 1).unwrap_err().contains("пока не подтверждены"));
    let journal = runtime_pending(&profile);
    assert!(journal.exists(), "{:?}", runtime.status().unwrap().error);
    drop(runtime);
    drop(lock);
    let pending = journal.join("pending.snapshot");
    let original = fs::read(&pending).unwrap();
    let header_size = u32::from_le_bytes(original[..4].try_into().unwrap()) as usize;
    let journal_header: serde_json::Value = serde_json::from_slice(&original[4..4 + header_size]).unwrap();
    assert_eq!(journal_header["format"], "ANALIZ04");
    assert_eq!(journal_header["generation"], 3);
    let mut damaged = original.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&pending, damaged).unwrap();
    let runtime = Runtime::new(profile.clone()).unwrap();
    let blocked = runtime.sync().unwrap();
    assert!(!blocked.available && blocked.pending);
    assert_eq!(read_head(&folder).unwrap(), Some(active));
    assert!(journal.join("working.sqlite3").exists());
    drop(runtime);
    fs::write(pending, original).unwrap();
    let runtime = Runtime::new(profile).unwrap();
    let base_path = path(&folder, active.number);
    let base = fs::read(&base_path).unwrap();
    let mut damaged = base.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&base_path, damaged).unwrap();
    let blocked = runtime.sync().unwrap();
    assert!(blocked.pending && !blocked.available);
    assert!(blocked.error.unwrap().contains("Контрольная сумма"));
    assert_eq!(head(&folder).unwrap(), active.number);
    fs::write(base_path, base).unwrap();
    let recovered = runtime.sync().unwrap();
    assert!(recovered.available && !recovered.pending);
    assert_eq!(recovered.generation, Some(3));
    assert_composed(&runtime, &recovered, 1, 130.);
}

#[test]
fn runtime_activation_resumes_on_both_sides_of_the_first_snapshot_publication() {
    let (root, folder, first) = fixture();
    let profile = root.path().join("activation-runtime");
    let activator = Runtime::new(profile.clone()).unwrap();
    let before = connect_runtime(&activator, &folder);
    let preview = activator.preview_parts_activation(&before.workspace_token).unwrap();
    assert_eq!(preview.generation, first.number);
    assert_eq!(preview.digest, super::super::hex_digest(first.digest));
    assert!(!folder.join(super::super::FORMAT_FLOOR).exists());

    let peer = Runtime::new(root.path().join("activation-peer")).unwrap();
    let old = connect_runtime(&peer, &folder);
    assert_eq!(old.generation, Some(1));
    assert!(peer.set_snapshot_retention(&old.workspace_token, true).unwrap().retention_enabled);
    let lock = lock_publication(&folder).unwrap();
    assert!(activator.activate_parts(&before.workspace_token, &preview, true).unwrap_err().contains("не подтверждена"));
    let journal = runtime_pending(&profile);
    assert!(!journal.exists(), "no local pending without shared admission");
    assert_eq!(head(&folder).unwrap(), 1);
    assert!(super::super::scan_generations(&folder, false, |_| {}).is_ok());
    drop(lock);
    drop(activator);

    // Use the exact payload prepared by the failed activation instead of
    // creating a second candidate for the same generation.
    let staged = journal.with_file_name("pending-admission").canonicalize().unwrap();
    let plan = Publication::resume(&folder, &staged).unwrap();
    let staged_digest = plan.digest();
    let backup = staged.join("legacy.sqlite3");
    let exact_backup = root.path().join("exact-activation-reserve.sqlite3");
    fs::rename(&backup, &exact_backup).unwrap();
    let foreign = Storage::new(root.path().join("foreign-activation-reserve")).unwrap();
    foreign.backup_sqlite_verified(&backup).unwrap();
    assert!(plan.admit_parts(Some(&staged)).unwrap_err().contains("изменилась"));
    assert_eq!(head(&folder).unwrap(), 1);
    assert!(!retention::managed_parts(&folder).unwrap());
    fs::remove_file(&backup).unwrap();
    fs::rename(&exact_backup, &backup).unwrap();
    plan.admit_parts(Some(&staged)).unwrap();
    fs::rename(&staged, &journal).unwrap();
    assert_eq!(Publication::resume(&folder, &journal).unwrap().digest(), staged_digest);
    let v4_copy = Connection::open(journal.join("legacy.sqlite3")).unwrap();
    assert_eq!(legacy_amount(&v4_copy), 50);
    assert_eq!(v4_copy.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), 4);
    drop(v4_copy);
    assert!(journal.join("working.sqlite3").exists());
    assert_eq!(head(&folder).unwrap(), 1);
    assert!(super::super::scan_generations(&folder, false, |_| {}).is_ok());
    let publication = Publication::resume(&folder, &journal).unwrap();
    assert_eq!(publication.publish_with(|| Err("interrupted after marker".into())).unwrap_err(),
        "interrupted after marker");
    let floor = super::super::read_format_floor(&folder).unwrap().unwrap();
    assert_eq!(floor.number().unwrap(), 2);
    assert!(!path(&folder, 2).exists());
    assert!(super::super::scan_generations(&folder, false, |_| {}).is_err());
    assert!(retention::maintain(&folder, 1, Some(&preview.digest)).is_err());
    assert!(!peer.sync().unwrap().available);
    let cold = Runtime::new(root.path().join("activation-cold")).unwrap();
    cold.grant(folder.clone()).unwrap();
    assert!(cold.connect(&folder).unwrap_err().contains("не завершена"));
    let activator = Runtime::new(profile.clone()).unwrap();
    let pending = activator.status().unwrap();
    assert!(pending.pending);
    assert!(activator.discard_pending(Some(&pending.workspace_token)).is_err());
    drop(activator);

    // The second file reaches the share but its acknowledgement is lost.
    assert_eq!(publication.publish().unwrap(), 2);
    assert_eq!(publication.publish().unwrap(), 2);
    assert_eq!(read_head(&folder).unwrap().unwrap().digest, floor.digest);
    let activator = Runtime::new(profile.clone()).unwrap();
    let active = activator.sync().unwrap();
    assert!(active.available && !active.pending);
    assert_eq!(active.generation, Some(2));
    assert!(!journal.exists());
    assert!(profile.join("private-workspace/f32-activation-backups").read_dir().unwrap()
        .any(|entry| entry.unwrap().path().join("legacy.sqlite3").is_file()));
    assert_eq!(peer.sync().unwrap().generation, Some(2));
    assert_eq!(connect_runtime(&cold, &folder).generation, Some(2));
    assert_eq!(runtime_part(&activator, &active, 1).unwrap(), PartChange::Published);
    let after = activator.status().unwrap();
    assert_composed(&activator, &after, 1, 130.);
    assert_eq!(activator.preview_reset(&after.workspace_token).unwrap().confirmed_generation, 3);
    assert!(activator.set_snapshot_retention(&after.workspace_token, true).unwrap().retention_enabled);

    // An incomplete restoration of the share cannot enable legacy access.
    let saved_genesis = root.path().join("preserved-activation.snapshot");
    fs::rename(path(&folder, 2), &saved_genesis).unwrap();
    let clean = Runtime::new(root.path().join("activation-restore-client")).unwrap();
    clean.grant(folder.clone()).unwrap();
    assert!(clean.connect(&folder).is_err());
    assert!(super::super::scan_generations(&folder, false, |_| {}).is_err());
    assert!(!activator.sync().unwrap().available);
    fs::rename(saved_genesis, path(&folder, 2)).unwrap();
    let restored = activator.sync().unwrap();
    assert_composed(&activator, &restored, 1, 130.);

    let marker = folder.join(super::super::FORMAT_FLOOR);
    let saved_marker = root.path().join("preserved-format.snapshot");
    fs::rename(&marker, &saved_marker).unwrap();
    assert!(!activator.sync().unwrap().available);
    assert!(clean.connect(&folder).unwrap_err().contains("маркер"));
    let mut old_head = open_regular(&path(&folder, 3)).unwrap();
    assert!(snapshot_header(&mut old_head, 3).is_err());
    drop(old_head);
    fs::rename(saved_marker, marker).unwrap();
    assert_eq!(activator.sync().unwrap().generation, Some(3));
}

#[test]
fn runtime_activation_requires_review_and_a_v4_reserve_before_changing_the_share() {
    let (root, folder, first) = fixture();
    let profile = root.path().join("activation-reserve-error");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let status = connect_runtime(&runtime, &folder);
    let preview = runtime.preview_parts_activation(&status.workspace_token).unwrap();
    assert!(runtime.activate_parts(&status.workspace_token, &preview, false).is_err());
    assert!(!profile.join("private-workspace/f32-activation-backups").exists());
    let mut stale_preview = preview.clone();
    stale_preview.revision += 1;
    assert!(runtime.activate_parts(&status.workspace_token, &stale_preview, true).is_err());
    let reserve = profile.join("private-workspace/f32-activation-backups");
    fs::write(&reserve, b"reserved location unavailable").unwrap();
    assert!(runtime.activate_parts(&status.workspace_token, &preview, true).is_err());
    assert!(!runtime.status().unwrap().pending);
    assert_eq!(fs::read(&reserve).unwrap(), b"reserved location unavailable");
    assert!(!folder.join(super::super::FORMAT_FLOOR).exists());
    assert_eq!(read_head(&folder).unwrap(), Some(first));
    assert!(super::super::scan_generations(&folder, false, |_| {}).is_ok());
}

#[test]
fn runtime_legacy_publication_can_win_before_the_marker_and_requires_reconfirmation() {
    let (root, folder, _) = fixture();
    let profile = root.path().join("activation-race");
    let activator = Runtime::new(profile.clone()).unwrap();
    let before = connect_runtime(&activator, &folder);
    let preview = activator.preview_parts_activation(&before.workspace_token).unwrap();
    let peer = Runtime::new(root.path().join("activation-legacy-writer")).unwrap();
    let legacy = connect_runtime(&peer, &folder);
    let lock = lock_publication(&folder).unwrap();
    assert!(activator.activate_parts(&before.workspace_token, &preview, true).is_err());
    let pend = runtime_pending(&profile);
    assert!(!pend.exists());
    drop(lock);
    peer.execute(Some(&legacy.workspace_token), Access::Write, |store| {
        store.save(json!({"settings":{"orgNames":["Север","Юг","Запад","Восток"],"groups":[],"catalog":[]},
            "reports":[{"id":"legacy-won","type":"day","start":"2024-01-07","end":"2024-01-07","rows":[]}]}))
    }).unwrap();
    let conflict = activator.sync().unwrap();
    assert!(conflict.pending && !conflict.available);
    assert!(!pend.exists());
    assert!(profile.join("private-workspace/f32-activation-backups").read_dir().unwrap()
        .any(|entry| entry.unwrap().path().join("legacy.sqlite3").is_file()));
    assert!(!folder.join(super::super::FORMAT_FLOOR).exists());
    assert_eq!(read_head(&folder).unwrap().unwrap().format, Format::Legacy);
    let available = activator.discard_pending(Some(&conflict.workspace_token)).unwrap();
    assert!(activator.activate_parts(&available.workspace_token, &preview, true).is_err());
    let reviewed = activator.preview_parts_activation(&available.workspace_token).unwrap();
    assert_eq!(reviewed.generation, 2);
    let active = activator.activate_parts(&available.workspace_token, &reviewed, true).unwrap().status;
    assert_eq!(active.generation, Some(3));
    let data = activator.execute(Some(&active.workspace_token), Access::Read, |store| store.load()).unwrap();
    assert_eq!(data["reports"][0]["id"], "legacy-won");
}

fn source_registry(conn: &Connection) -> Vec<(String, String)> {
    conn.prepare("SELECT id,name FROM report_data_sources ORDER BY slot").unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
        .collect::<Result<Vec<_>, _>>().unwrap()
}

pub(in crate::storage::shared_folder) fn check_parts_reset_on_share(root: &Path, folder: &Path) {
    seed_legacy_share(root, folder);
    let profile = root.join("reset-runtime");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let legacy = connect_runtime(&runtime, folder);
    assert!(runtime.set_snapshot_retention(&legacy.workspace_token, true).unwrap().retention_enabled);
    let review = runtime.preview_parts_activation(&legacy.workspace_token).unwrap();
    let active = runtime.activate_parts(&legacy.workspace_token, &review, true).unwrap().status;
    assert_eq!(active.generation, Some(2));
    assert!(active.retention_enabled);
    assert_eq!(active.retention_limit, Some(3));
    assert!(active.retention_warning.is_none());
    let marker = folder.join(super::super::FORMAT_FLOOR);
    let original_marker = fs::read(&marker).unwrap();
    let original_anchor = fs::read(path(folder, 2)).unwrap();

    let active = runtime.status().unwrap();
    assert_eq!(runtime_part(&runtime, &active, 1).unwrap(), PartChange::Published);
    assert_eq!(runtime_part(&runtime, &active, 2).unwrap(), PartChange::Published);
    let parts = runtime.status().unwrap();
    assert_composed(&runtime, &parts, 2, 190.);
    let token = Some(parts.workspace_token.as_str());
    let registry = runtime.execute(token, Access::Read, |store| Ok(source_registry(&store.connect()?))).unwrap();
    let schedule = serde_json::to_value(runtime.scheduled_backup(token, Some(true)).unwrap()).unwrap();
    let scheduled = PathBuf::from(schedule["lastPath"].as_str().unwrap());
    let transfer = runtime.preview_report_transfer(token, 0, TransferDirection::ToPersonal, None).unwrap();
    let composed = transfer.rows.iter().find(|row| row.status == "composed_source").unwrap();
    assert!(runtime.apply_report_transfer(token, transfer.source_revision, transfer.target_revision,
        vec!["legacy-day".into(), composed.id.clone()], TransferDirection::ToPersonal)
        .unwrap_err().contains("составной день"));
    assert!(!profile.join("private-workspace/transfer-backups").exists());

    let review = runtime.preview_reset(&parts.workspace_token).unwrap();
    assert_eq!(review.confirmed_generation, 4);
    let previous_digest = super::super::generation_digest(folder, 4).unwrap().unwrap();
    let intermediate = folder.join("temporarily-missing-generation.snapshot");
    fs::rename(path(folder, 3), &intermediate).unwrap();
    assert!(runtime.reset_shared(&parts.workspace_token, &review).unwrap_err().contains("Сброс не подтверждён"));
    assert_eq!(head(folder).unwrap(), 4);
    assert!(!path(folder, 5).exists());
    assert!(!runtime_pending(&profile).exists());
    fs::rename(intermediate, path(folder, 3)).unwrap();
    let reset = runtime.sync().unwrap();
    assert_eq!(reset.generation, Some(5));
    assert_eq!(read_head(folder).unwrap().unwrap().format, Format::Parts);
    assert_eq!(fs::read(&marker).unwrap(), original_marker);
    assert_eq!(fs::read(path(folder, 2)).unwrap(), original_anchor);
    assert!(path(folder, 4).exists());
    assert!(retention::enabled(folder).unwrap());
    assert!(retention::maintain(folder, 5, None).is_err());
    drop(runtime);

    let runtime = Runtime::new(profile.clone()).unwrap();
    let reopened = runtime.status().unwrap();
    assert_eq!(reopened.generation, Some(5));
    runtime.execute(Some(&reopened.workspace_token), Access::Read, |store| {
        let conn = store.connect()?;
        assert_eq!(source_registry(&conn), registry);
        for table in ["reports", "composed_report_days", "daily_report_parts",
            "daily_report_part_rows", "report_rows", "analysis_reports"] {
            let count: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).map_err(err)?;
            assert_eq!(count, 0, "{table}");
        }
        Ok(())
    }).unwrap();

    let backups = profile.join("private-workspace/f32-reset-backups");
    let before_reset = fs::read_dir(backups).unwrap().next().unwrap().unwrap().path().join("before-reset.sqlite3");
    let personal = Storage::new(profile).unwrap();
    for backup in [&before_reset, &scheduled] {
        let conn = Connection::open(backup).unwrap();
        assert_eq!(source_registry(&conn), registry);
        let amount: f64 = conn.query_row("SELECT sum(amount) FROM daily_report_part_rows", [], |row| row.get(0)).unwrap();
        assert_eq!(amount, 190.);
    }
    let verified = personal.restore_preview(&before_reset).unwrap();
    let receipt: serde_json::Value = serde_json::from_slice(
        &fs::read(before_reset.parent().unwrap().join("generation.json")).unwrap(),
    ).unwrap();
    assert_eq!(receipt["generation"], 4);
    assert_eq!(receipt["snapshotSha256"], previous_digest);
    assert_eq!(receipt["sqliteVerification"], verified.verification);
    let recovered = root.join("recover-f32-separately.sqlite3");
    assert_eq!(personal.restore_verified_copy(&before_reset, &verified.verification, &recovered).unwrap().verification,
        verified.verification);
    assert!(personal.schedule_restore(&before_reset, &verified.verification).unwrap_err().contains("отдельный файл"));
    assert!(!personal.restore_is_pending().unwrap());
    assert_eq!(head(folder).unwrap(), 5);
}

#[test]
fn runtime_parts_reset_keeps_the_share_on_reserve_error_or_stale_confirmation() {
    let (root, folder, first) = fixture();
    activate_fixture(root.path(), &folder, first);
    let profile = root.path().join("reset-race");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let active = connect_runtime(&runtime, &folder);
    assert_eq!(runtime_part(&runtime, &active, 1).unwrap(), PartChange::Published);
    let current = runtime.status().unwrap();
    let reviewed = runtime.preview_reset(&current.workspace_token).unwrap();
    let reserve_root = profile.join("private-workspace/f32-reset-backups");
    fs::write(&reserve_root, b"unavailable backup directory").unwrap();
    assert!(runtime.reset_shared(&current.workspace_token, &reviewed).is_err());
    assert!(!runtime.status().unwrap().pending);
    assert_eq!(head(&folder).unwrap(), 3);
    fs::remove_file(reserve_root).unwrap();

    let lock = lock_publication(&folder).unwrap();
    assert!(runtime.reset_shared(&current.workspace_token, &reviewed).unwrap_err().contains("Сброс не подтверждён"));
    let pending = runtime_pending(&profile);
    assert!(pending.join("working.sqlite3").exists());
    let backup = pending.join("before-reset.sqlite3");
    let original = root.path().join("preserved-before-reset.sqlite3");
    fs::rename(&backup, &original).unwrap();
    fs::copy(&original, &backup).unwrap();
    {
        let changed = Connection::open(&backup).unwrap();
        changed.execute("UPDATE report_data_sources SET name='Changed' WHERE slot=1", []).unwrap();
    }
    drop(runtime);
    drop(lock);
    let runtime = Runtime::new(profile).unwrap();
    let changed = runtime.sync().unwrap();
    assert!(changed.pending && !changed.available);
    assert!(changed.error.unwrap().contains("копия перед сбросом F-32 изменилась"));
    assert_eq!(head(&folder).unwrap(), 3);
    fs::remove_file(&backup).unwrap();
    fs::rename(original, &backup).unwrap();

    let peer = Runtime::new(root.path().join("reset-peer")).unwrap();
    let preview = connect_runtime(&peer, &folder);
    assert_eq!(runtime_part(&peer, &preview, 2).unwrap(), PartChange::Published);
    let conflict = runtime.sync().unwrap();
    assert!(conflict.pending && !conflict.available);
    assert!(backup.exists() && pending.join("working.sqlite3").exists());
    let current = peer.status().unwrap();
    assert_eq!(current.generation, Some(4));
    assert_composed(&peer, &current, 2, 190.);
    assert!(runtime.discard_pending(Some(&conflict.workspace_token)).unwrap().available);
    let current = runtime.status().unwrap();
    assert!(runtime.reset_shared(&current.workspace_token, &reviewed).is_err());
    assert_eq!(head(&folder).unwrap(), 4);
}

fn manual_workbook(path: &Path, organization: &str, days: &[(&str, Option<i32>)]) {
    use zip::{write::SimpleFileOptions, ZipWriter};
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    zip.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
    write!(zip, "<worksheet><sheetData><row r=\"1\">").unwrap();
    for index in 0..days.len() {
        for (offset, heading) in ["Работа", "Количество", "Сумма"].into_iter().enumerate() {
            let column = (b'A' + (index * 3 + offset) as u8) as char;
            write!(zip, "<c r=\"{column}1\" t=\"inlineStr\"><is><t>{heading}</t></is></c>").unwrap();
        }
    }
    write!(zip, "</row><row r=\"2\">").unwrap();
    for (index, (_, amount)) in days.iter().enumerate() {
        let [work_col, count_col, amount_col] = [0, 1, 2].map(|offset| (b'A' + (index * 3 + offset) as u8) as char);
        write!(zip, "<c r=\"{work_col}2\" t=\"inlineStr\"><is><t>{organization}</t></is></c><c r=\"{count_col}2\"><v>1</v></c>").unwrap();
        if let Some(amount) = amount { write!(zip, "<c r=\"{amount_col}2\"><v>{amount}</v></c>").unwrap(); }
    }
    write!(zip, "</row><row r=\"3\">").unwrap();
    for (index, (work, amount)) in days.iter().enumerate() {
        let [work_col, count_col, amount_col] = [0, 1, 2].map(|offset| (b'A' + (index * 3 + offset) as u8) as char);
        write!(zip, "<c r=\"{work_col}3\" t=\"inlineStr\"><is><t>{work}</t></is></c><c r=\"{count_col}3\"><v>1</v></c>").unwrap();
        if let Some(amount) = amount { write!(zip, "<c r=\"{amount_col}3\"><v>{amount}</v></c>").unwrap(); }
    }
    write!(zip, "</row></sheetData></worksheet>").unwrap();
    for (name, xml) in [
        ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Отчёт" r:id="r1"/></sheets></workbook>"#),
        ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn manual_options(dates: &[&str]) -> crate::storage::shared_runtime::PartsWorkbook {
    use analiz_import_core::{LegacyOptions, TripleMapping};
    crate::storage::shared_runtime::PartsWorkbook::Legacy { options: LegacyOptions {
        sheet: "xl/worksheets/sheet1.xml".into(), kind: "day".into(), start: dates[0].into(),
        organizations: ["Север".into(), "Юг".into(), "Запад".into(), "Восток".into()],
        period_dates: Some(dates.iter().map(|day| (*day).to_owned()).collect()),
        mappings: Some((0..dates.len() as u32).map(|index| TripleMapping {
            header_row: 1, work_col: index * 3 + 1, count_col: index * 3 + 2, amount_col: index * 3 + 3,
        }).collect()),
    }}
}

#[test]
fn active_parts_disallow_auto_import_even_for_a_clean_new_workbook() {
    use crate::storage::{FolderImportRequest, Rule};
    use analiz_import_core::{ImportMode, LegacyOptions, Limits, StageArea};

    let (root, folder, _) = fixture();
    let profile = root.path().join("auto-client");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let personal = runtime.status().unwrap();
    assert!(runtime.execute(Some(&personal.workspace_token), Access::Local, |store|
        store.set_folder_import_session("main", true)).unwrap().is_some());
    let legacy = connect_runtime(&runtime, &folder);
    let token = legacy.workspace_token.as_str();
    let excel = directory_at(root.path(), "excel");
    let book = excel.join("new.xlsx");
    manual_workbook(&book, "Север", &[("Новая работа", Some(17))]);
    let listing = runtime.execute(Some(token), Access::Local, |store| {
        store.set_folder(excel.to_string_lossy().into_owned())?;
        store.set_rule("new.xlsx".into(), Rule {
            kind: "day".into(), start: DAY.into(), format: Some("legacy".into()), ..Rule::default()
        })?;
        store.list_excel()
    }).unwrap();
    let request = FolderImportRequest {
        session: runtime.execute(Some(token), Access::Local, |store|
            store.set_folder_import_session("main", true)).unwrap().unwrap(),
        folder: listing["folder"].as_str().unwrap().into(),
        revision: listing["revision"].as_i64().unwrap(),
        name: "new.xlsx".into(),
        signature: listing["files"][0]["nativeSignature"].as_str().unwrap().into(),
    };
    let lease = runtime.execute(Some(token), Access::Read, |store| Ok(store.folder_import_cancellation())).unwrap();
    runtime.execute(Some(token), Access::Read, |store| {
        store.with_folder_import("main", &request, |job| {
            let (rule, source, file) = store.checked_folder_import(&request)?;
            let organizations = store.folder_import_organizations(request.revision)?;
            let area = StageArea::open(root.path().join("auto-review-stage")).unwrap();
            let mut stage = area.ingest_opened(source, file, Limits::default(), job.cancellation(), |_| {}).unwrap();
            let sheet = rule.native_legacy_sheet(&stage.sheet_names().unwrap())?;
            stage.convert_legacy(&LegacyOptions {
                sheet, kind: rule.kind, start: rule.start, organizations, period_dates: None, mappings: None,
            }, job.cancellation(), |_| {}).unwrap();
            let prepared = stage.prepare_with_mode(ImportMode::Folder, job.cancellation(), |_| {}).unwrap();
            let preview = store.preview_import_with_cancel(&prepared, job.cancellation())?;
            let (counts, q) = (preview.counts(), preview.quality());
            assert_eq!((counts.new_reports, counts.replacements, counts.cross_type_overlaps), (1, 0, 0));
            assert!([q.issues, q.invalid, q.skipped, q.mismatches, q.other_notices, q.mismatch_reports,
                q.source_issues, q.relevant_source_issues, q.deferred_source_issues].into_iter().all(|count| count == 0),
                "workbook did not pass unattended import checks: {q:?}");
            Ok(())
        })
    }).unwrap();
    let peer = Runtime::new(root.path().join("auto-peer")).unwrap();
    let peer_legacy = connect_runtime(&peer, &folder);
    let peer_lease = peer.execute(Some(&peer_legacy.workspace_token), Access::Local, |store| {
        assert!(store.set_folder_import_session("main", true)?.is_some());
        Ok(store.folder_import_cancellation())
    }).unwrap();
    let preview = runtime.preview_parts_activation(token).unwrap();
    let receipt = runtime.activate_parts(token, &preview, true).unwrap();
    assert_eq!(legacy_amount(&Connection::open(&receipt.backup_path).unwrap()), 50);
    let active = receipt.status;
    let token = active.workspace_token.as_str();
    assert!(lease.0.lock().unwrap().is_none());
    assert_eq!(peer.sync().unwrap().generation, active.generation);
    assert!(peer_lease.0.lock().unwrap().is_none());
    assert!(runtime.execute::<()>(Some(token), Access::Write, |_| {
        panic!("auto-import reached the write callback")
    }).is_err());
    assert!(runtime.execute(Some(token), Access::Local, |store|
        store.set_folder_import_session("main", true)).is_err(),
        "the client receives a lease and displays auto-import as enabled despite a blocked write");
    drop(runtime);
    let runtime = Runtime::new(profile).unwrap();
    let restored = runtime.status().unwrap();
    assert!(!restored.pending && restored.available && restored.report_parts);
    assert_eq!(restored.generation, Some(preview.generation + 1));
    runtime.execute(Some(&restored.workspace_token), Access::Read, |store| {
        let preserved = store.list_excel()?;
        assert_eq!(preserved["folder"], listing["folder"]);
        assert_eq!(preserved["rules"], listing["rules"]);
        assert_eq!(legacy_amount(&store.connect()?), 50);
        assert!(store.set_folder_import_session("main", true).is_err());
        Ok(())
    }).unwrap();
}

#[test]
fn manual_excel_parts_replace_only_the_confirmed_source_and_survive_restart() {
    use crate::storage::shared_runtime::PartsImportConfirmation;
    let (root, folder, first) = fixture();
    let profile = root.path().join("excel-client");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let legacy = connect_runtime(&runtime, &folder);
    let a_file = root.path().join("a.xlsx");
    let b_file = root.path().join("b.xlsx");
    manual_workbook(&a_file, "Север", &[("Монтаж, м", Some(100))]);
    manual_workbook(&b_file, "Юг", &[("Монтаж, м", Some(60))]);
    let a = a_file.to_str().unwrap();
    let b = b_file.to_str().unwrap();
    let options = manual_options(&[DAY]);
    assert!(runtime.preview_parts_import(&legacy.workspace_token, a, &options, "x").err().unwrap().contains("активированная"));
    assert_eq!(head(&folder).unwrap(), 1);
    activate_fixture(root.path(), &folder, first);
    let active = runtime.sync().unwrap();
    let ws = &active.workspace_token;
    let sources = runtime.parts_import_sources(ws).unwrap();
    let id_a = &sources[0].id;
    let id_b = &sources[1].id;
    let accept = PartsImportConfirmation { replace_part: true, accept_other_source: false, accept_quality: true };
    let review = runtime.preview_parts_import(ws, a, &options, id_a).unwrap();
    assert_eq!(review.sample_days[0].combined_amount, Some(100.));
    assert_eq!(head(&folder).unwrap(), 2);
    assert!(runtime.apply_parts_import(ws, a, &options, id_b, &review.review_token, &accept).is_err());
    assert_eq!(head(&folder).unwrap(), 2);
    runtime.apply_parts_import(ws, a, &options, id_a, &review.review_token, &accept).unwrap();
    let first_id = runtime.execute(Some(ws), Access::Read, |store| {
        store.connect()?.query_row("SELECT report_id FROM composed_report_days WHERE day=?1", [DAY], |r| r.get::<_, String>(0)).map_err(err)
    }).unwrap();
    let other = runtime.preview_parts_import(ws, a, &options, id_b).unwrap();
    assert_eq!(other.other_source_count, 1);
    assert!(runtime.apply_parts_import(ws, a, &options, id_b, &other.review_token, &accept).is_err());
    let before_b = runtime.preview_parts_import(ws, b, &options, id_b).unwrap();
    assert_eq!(before_b.sample_days[0].combined_amount, Some(160.));
    runtime.apply_parts_import(ws, b, &options, id_b, &before_b.review_token, &accept).unwrap();
    assert!(runtime.apply_parts_import(ws, a, &options, id_a, &review.review_token, &accept).is_err());
    let before_change = runtime.preview_parts_import(ws, a, &options, id_a).unwrap();
    manual_workbook(&a_file, "Север", &[("Монтаж, м", Some(130))]);
    assert!(runtime.apply_parts_import(ws, a, &options, id_a, &before_change.review_token, &accept).is_err());
    let update = runtime.preview_parts_import(ws, a, &options, id_a).unwrap();
    assert_eq!(update.sample_days[0].previous_amount, Some(100.));
    assert_eq!(update.sample_days[0].combined_amount, Some(190.));
    let no_replace = PartsImportConfirmation { replace_part: false, ..accept };
    assert!(runtime.apply_parts_import(ws, a, &options, id_a, &update.review_token, &no_replace).is_err());
    assert_eq!(head(&folder).unwrap(), 4);
    runtime.apply_parts_import(ws, a, &options, id_a, &update.review_token, &accept).unwrap();
    let repeated = runtime.preview_parts_import(ws, a, &options, id_a).unwrap();
    assert_eq!(runtime.apply_parts_import(ws, a, &options, id_a, &repeated.review_token, &no_replace).unwrap().changed_count, 0);
    assert_eq!(head(&folder).unwrap(), 5);
    drop(runtime);
    let runtime = Runtime::new(profile).unwrap();
    let status = runtime.status().unwrap();
    assert_composed(&runtime, &status, 2, 190.);
    runtime.execute(Some(&status.workspace_token), Access::Read, |store| {
        let db = store.connect()?;
        assert_eq!(db.query_row("SELECT report_id FROM composed_report_days WHERE day=?1", [DAY], |r| r.get::<_, String>(0)).map_err(err)?, first_id);
        assert_eq!(legacy_amount(&db), 50);
        let organizations: i64 = db.query_row("SELECT count(DISTINCT organization) FROM daily_report_part_rows", [], |r| r.get(0)).map_err(err)?;
        assert_eq!(organizations, 2);
        Ok(())
    }).unwrap();
}

#[test]
fn manual_excel_parts_distinguish_null_zero_and_fail_atomically_on_a_legacy_day() {
    use crate::storage::shared_runtime::PartsImportConfirmation;
    let (root, folder, first) = fixture();
    activate_fixture(root.path(), &folder, first);
    let runtime = Runtime::new(root.path().join("excel-atomic")).unwrap();
    let active = connect_runtime(&runtime, &folder);
    let ws = &active.workspace_token;
    let sources = runtime.parts_import_sources(ws).unwrap();
    let confirmation = PartsImportConfirmation { replace_part: true, accept_other_source: false, accept_quality: true };
    let a_file = root.path().join("nullable.xlsx");
    manual_workbook(&a_file, "Север", &[("Монтаж, м", None), ("Монтаж, шт.", Some(0))]);
    let a = a_file.to_str().unwrap();
    let conflict = manual_options(&["2024-01-04", "2024-01-05"]);
    let shared_before = read_head(&folder).unwrap();
    let read_legacy = || runtime.execute(Some(ws), Access::Read, |store| {
        let db = store.connect()?;
        let json: Vec<u8> = db.query_row("SELECT CAST(json AS BLOB) FROM reports WHERE id='legacy-day'", [], |r| r.get(0)).map_err(err)?;
        let parts: i64 = db.query_row("SELECT count(*) FROM daily_report_parts", [], |r| r.get(0)).map_err(err)?;
        Ok((read_model::revision(&db)?, json, parts))
    }).unwrap();
    let legacy_before = read_legacy();
    for source in &sources {
        assert_eq!(runtime.preview_parts_import(ws, a, &conflict, &source.id).err().unwrap(),
            "2024-01-05: За эту дату уже есть дневной отчёт без источника.");
        assert_eq!(read_head(&folder).unwrap(), shared_before);
        assert_eq!(read_legacy(), legacy_before);
    }
    let options = manual_options(&["2024-01-04", "2024-01-06"]);
    let review = runtime.preview_parts_import(ws, a, &options, &sources[0].id).unwrap();
    assert_eq!(review.sample_days[0].source_amount, None);
    assert_eq!(review.sample_days[1].source_amount, Some(0.));
    assert!(runtime.apply_parts_import(ws, a, &conflict, &sources[0].id, &review.review_token, &confirmation).is_err());
    assert_eq!(read_head(&folder).unwrap(), shared_before);
    assert_eq!(read_legacy(), legacy_before);
    // The review succeeded. Inject an I/O-equivalent SQL failure on day two
    // in the private checkout, which the runtime will fork for this apply.
    runtime.execute(Some(ws), Access::Read, |store| {
        store.connect()?.execute_batch("CREATE TRIGGER stop_second_excel_day BEFORE INSERT ON daily_report_parts
            WHEN NEW.day='2024-01-06' BEGIN SELECT RAISE(ABORT,'second day failed'); END;").map_err(err)
    }).unwrap();
    assert!(runtime.apply_parts_import(ws, a, &options, &sources[0].id, &review.review_token, &confirmation)
        .err().unwrap().contains("second day failed"));
    assert_eq!(head(&folder).unwrap(), 2);
    runtime.execute(Some(ws), Access::Read, |store| {
        let db = store.connect()?;
        assert_eq!(db.query_row("SELECT count(*) FROM daily_report_parts", [], |r| r.get::<_, i64>(0)).map_err(err)?, 0);
        db.execute_batch("DROP TRIGGER stop_second_excel_day").map_err(err)
    }).unwrap();
    runtime.apply_parts_import(ws, a, &options, &sources[0].id, &review.review_token, &confirmation).unwrap();
    assert_eq!(head(&folder).unwrap(), 3);
    runtime.execute(Some(ws), Access::Read, |store| {
        let db = store.connect()?;
        let counts: (i64, i64, i64) = db.query_row(
            "SELECT count(DISTINCT work),sum(amount IS NULL),count(*) FILTER (WHERE amount=0) FROM daily_report_part_rows", [],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).map_err(err)?;
        assert_eq!(counts, (2, 1, 1));
        assert_eq!(legacy_amount(&db), 50);
        Ok(())
    }).unwrap();
}

#[test]
fn manual_excel_parts_accept_the_wide_daily_converter_and_keep_exact_work_labels() {
    use crate::storage::shared_runtime::{PartsImportConfirmation, PartsWorkbook};
    let root = tempfile::tempdir().unwrap();
    let folder = directory_at(root.path(), "wide-share");
    let seed = Checkout::open(&folder, &directory_at(root.path(), "wide-seed")).unwrap();
    seed.storage.save(json!({
        "settings":{"orgNames":analiz_import_core::WideOptions::default().organizations,"groups":[],"catalog":[]},
        "reports":[{"id":"legacy-day","type":"day","start":"2024-01-05","end":"2024-01-05",
            "rows":[{"organization":"СМУ16","work":"Работа","count":1,"amount":50}]}]
    })).unwrap();
    seed.commit().unwrap();
    let first = read_head(&folder).unwrap().unwrap();
    activate_fixture(root.path(), &folder, first);
    let runtime = Runtime::new(root.path().join("wide-client")).unwrap();
    let active = connect_runtime(&runtime, &folder);
    let ws = &active.workspace_token;
    let sources = runtime.parts_import_sources(ws).unwrap();
    let options = PartsWorkbook::Wide { options: Default::default() };
    let conflict_file = root.path().join("wide-conflict.xlsx");
    crate::storage::import_wide_apply_tests::fixture_at(&conflict_file, 2, false, false, false, "2024-01-04", "Работа");
    let shared_before = read_head(&folder).unwrap();
    let revision_before = runtime.execute(Some(ws), Access::Read, |store| store.revision()).unwrap();
    for source in &sources {
        assert_eq!(runtime.preview_parts_import(ws, conflict_file.to_str().unwrap(), &options, &source.id).err().unwrap(),
            "2024-01-05: За эту дату уже есть дневной отчёт без источника.");
        assert_eq!(read_head(&folder).unwrap(), shared_before);
        assert_eq!(runtime.execute(Some(ws), Access::Read, |store| store.revision()).unwrap(), revision_before);
    }
    let file = root.path().join("wide.xlsx");
    crate::storage::import_wide_apply_tests::fixture_at(&file, 1, false, false, false, DAY, "Работа");
    let file = file.to_str().unwrap();
    let review = runtime.preview_parts_import(ws, file, &options, &sources[0].id).unwrap();
    assert_eq!(review.sample_days[0].source_amount, Some(2.));
    let confirm = PartsImportConfirmation { replace_part: false, accept_other_source: false, accept_quality: true };
    runtime.apply_parts_import(ws, file, &options, &sources[0].id, &review.review_token, &confirm).unwrap();

    let file = root.path().join("ordinary.xlsx");
    manual_workbook(&file, "СМУ16", &[("Work, м²", Some(3))]);
    let mut options = manual_options(&[DAY]);
    if let PartsWorkbook::Legacy { options } = &mut options {
        options.organizations = analiz_import_core::WideOptions::default().organizations;
    }
    let file = file.to_str().unwrap();
    let review = runtime.preview_parts_import(ws, file, &options, &sources[1].id).unwrap();
    runtime.apply_parts_import(ws, file, &options, &sources[1].id, &review.review_token, &confirm).unwrap();
    let current = runtime.status().unwrap();
    assert_composed(&runtime, &current, 2, 5.);
    runtime.execute(Some(ws), Access::Read, |store| {
        let conn = store.connect()?;
        let distinct: i64 = conn.query_row("SELECT count(DISTINCT work) FROM daily_report_part_rows", [], |r| r.get(0)).map_err(err)?;
        assert_eq!(distinct, 2);
        assert_eq!(legacy_amount(&conn), 50);
        Ok(())
    }).unwrap();
}

#[test]
fn shared_parts_source_rename_preserves_identity_data_and_invalidates_stale_reviews() {
    let (root, folder, first) = fixture();
    activate_fixture(root.path(), &folder, first);
    let profile = root.path().join("rename-client");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let current = connect_runtime(&runtime, &folder);
    runtime_part(&runtime, &current, 1).unwrap();
    let current = runtime.status().unwrap();
    let token = &current.workspace_token;
    let generation = current.generation.unwrap();
    let original = runtime.parts_import_sources(token).unwrap();
    let a = &original[0].id;
    assert!(runtime.rename_parts_source(token, generation, a, "   ").is_err());
    assert!(runtime.rename_parts_source(token, generation, a, &original[1].name).is_err());
    assert!(runtime.rename_parts_source(token, generation - 1, a, "База A").is_err());
    assert_eq!(head(&folder).unwrap(), generation);
    let renamed = runtime.rename_parts_source(token, generation, a, "База A").unwrap();
    assert_eq!(renamed.generation, Some(generation + 1));
    assert_composed(&runtime, &renamed, 1, 130.);
    drop(runtime);
    let runtime = Runtime::new(profile).unwrap();
    let reopened = runtime.status().unwrap();
    let sources = runtime.parts_import_sources(&reopened.workspace_token).unwrap();
    assert_eq!((&sources[0].id, sources[0].name.as_str()), (a, "База A"));
    assert_eq!((&sources[1].id, &sources[1].name), (&original[1].id, &original[1].name));
    assert_composed(&runtime, &reopened, 1, 130.);
}

#[test]
fn active_parts_retains_manual_week_and_month_without_allowing_legacy_day_overwrite() {
    use crate::storage::{ImportConfirmation, ImportJob};
    use analiz_import_core::StageArea;
    let root = tempfile::tempdir().unwrap();
    let folder = directory_at(root.path(), "period-share");
    Checkout::open(&folder, &directory_at(root.path(), "period-seed")).unwrap().commit().unwrap();
    let first = read_head(&folder).unwrap().unwrap();
    activate_fixture(root.path(), &folder, first);
    let runtime = Runtime::new(root.path().join("period-client")).unwrap();
    let active = connect_runtime(&runtime, &folder);
    let sources = runtime.parts_import_sources(&active.workspace_token).unwrap();
    let day_file = root.path().join("day.xlsx");
    manual_workbook(&day_file, "СМУ16", &[("Работа", Some(190))]);
    let mut options = manual_options(&[DAY]);
    if let crate::storage::shared_runtime::PartsWorkbook::Legacy { options } = &mut options {
        options.organizations = analiz_import_core::WideOptions::default().organizations;
    }
    let token = &active.workspace_token;
    let source = &sources[0].id;
    let preview = runtime.preview_parts_import(token, day_file.to_str().unwrap(), &options, source).unwrap();
    runtime.apply_parts_import(token, day_file.to_str().unwrap(), &options, source, &preview.review_token,
        &crate::storage::shared_runtime::PartsImportConfirmation {
            replace_part: false, accept_other_source: false, accept_quality: true,
        }).unwrap();
    let area = StageArea::open(root.path().join("period-stage")).unwrap();
    let workbook = root.path().join("ordinary.xlsx");
    crate::storage::import_apply_tests::fixture(&workbook, 1);
    for kind in ["week", "month", "day"] {
        let staged = crate::storage::import_apply_tests::prepared(&area, &workbook, kind, "2024-01-01");
        let result = runtime.execute(Some(token), Access::ManualPeriodWrite, |store| {
            let review = store.preview_import(&staged)?;
            store.apply_import(&staged, &review, ImportConfirmation { accept_cross_type: true, accept_quality: true,
                ..ImportConfirmation::default() }, &ImportJob::new(), |_| {})
        });
        assert_eq!(result.is_ok(), kind != "day", "{kind}: {:?}", result.err());
    }
    let after = runtime.status().unwrap();
    assert_composed(&runtime, &after, 1, 190.);
    runtime.execute(Some(token), Access::Read, |store| {
        let conn = store.connect()?;
        let count: i64 = conn.query_row("SELECT count(*) FROM reports WHERE report_type IN ('week','month')", [], |row| row.get(0)).map_err(err)?;
        assert_eq!(count, 2);
        Ok(())
    }).unwrap();
}

#[test]
fn first_ordinary_weekly_import_publishes_before_returning_to_the_writer() {
    use crate::storage::{ImportConfirmation, ImportJob};
    use analiz_import_core::StageArea;

    let root = tempfile::tempdir().unwrap();
    let folder = directory_at(root.path(), "weekly-share");
    let writer = Runtime::new(root.path().join("writer")).unwrap();
    let workspace = connect_runtime(&writer, &folder);
    assert_eq!(workspace.generation, Some(0));
    assert!(read_head(&folder).unwrap().is_none());
    let area = StageArea::open(root.path().join("weekly-stage")).unwrap();
    let workbook = root.path().join("weekly.xlsx");
    crate::storage::import_apply_tests::fixture(&workbook, 1);
    let prepared = crate::storage::import_apply_tests::prepared(&area, &workbook, "week", "2024-01-01");
    let token = Some(workspace.workspace_token.as_str());
    writer.execute(token, Access::Read, |store| store.preview_import(&prepared)).unwrap();
    assert!(read_head(&folder).unwrap().is_none());
    let receipt = writer.execute(token, Access::ManualPeriodWrite, |store| {
        let review = store.preview_import(&prepared)?;
        store.apply_import(&prepared, &review, ImportConfirmation::default(), &ImportJob::new(), |_| {})
    }).unwrap();
    assert_eq!(receipt.reports, 1);

    let published = writer.status().unwrap();
    assert_eq!(published.generation, Some(1));
    assert!(published.available && !published.pending);
    let head = read_head(&folder).unwrap().unwrap();
    assert_eq!((head.number, head.format), (1, Format::Legacy));
    let reader = Runtime::new(root.path().join("fresh-reader")).unwrap();
    let reopened = connect_runtime(&reader, &folder);
    assert_eq!(reopened.generation, published.generation);
    assert!(reopened.available && !reopened.pending);
    reader.execute(Some(&reopened.workspace_token), Access::Read, |store| {
        let saved = store.load()?;
        assert_eq!(saved["reports"].as_array().unwrap().len(), 1);
        assert_eq!(saved["reports"][0]["type"], "week");
        assert_eq!(saved["reports"][0]["start"], "2024-01-01");
        assert_eq!(saved["reports"][0]["end"], "2024-01-07");
        assert_eq!(saved["reports"][0]["rows"][0]["amount"], 2.);
        Ok(())
    }).unwrap();
    assert_eq!(read_head(&folder).unwrap(), Some(head));
}

fn daily_analysis_fixture() -> (tempfile::TempDir, PathBuf, Runtime, WorkspaceStatus) {
    daily_analysis_fixture_with_parts(|_| Ok(()))
}

#[test]
fn ordinary_transfer_with_parts_in_both_bases_preserves_backups_and_rejects_whole_conflicting_batches() {
    use crate::storage::{AppRestoreLock, TransferSelection};

    let (root, folder, observer, observer_status) = daily_analysis_fixture();
    let legacy = Storage::new(root.path().join("transfer-legacy")).unwrap();
    legacy.save(json!({
        "settings":{"orgNames":["Север","Юг","Запад","Восток"],"catalog":[],"groups":[]},
        "reports":[
            {"id":"p-anchor","type":"day","start":"2024-03-01","end":"2024-03-01","rows":[],
             "desktopFolder":"unavailable-synthetic-folder","desktopSource":"source.xlsx"},
            {"id":"p-child","type":"day","start":"2024-03-02","end":"2024-03-02","rows":[]},
            {"id":"p-composed-dependent","type":"day","start":"2024-03-03","end":"2024-03-03","rows":[]},
            {"id":"p-overlap","type":"week","start":"2024-01-01","end":"2024-01-07","rows":[]}
        ]
    })).unwrap();
    legacy.connect().unwrap().execute("INSERT INTO report_source_diagnostic_links VALUES('p-child','p-anchor')", []).unwrap();
    let legacy_backup = root.path().canonicalize().unwrap().join("transfer-v4.sqlite3");
    legacy.backup_sqlite_verified(&legacy_backup).unwrap();
    let original_v4 = fs::read(&legacy_backup).unwrap();
    let profile = directory_at(root.path(), "transfer-v6");
    let live = profile.join("reports.sqlite3");
    Storage::prepare_report_parts_v6_copy(&legacy_backup, &live).unwrap();
    let mut seeded = Connection::open(&live).unwrap();
    let source_id = source_registry(&seeded)[0].0.clone();
    let revision = read_model::revision(&seeded).unwrap();
    apply_day_part(&mut seeded, revision, &DayPart {
        day: "2024-01-02", source_id: &source_id, file_sha256: [8; 32], organizations: &["Север"],
        rows: &[PartRow { organization:"Север", work:"Работа", count:None, amount:Some(60.) }],
    }, false).unwrap();
    seeded.execute(
        "INSERT INTO report_source_diagnostic_links
         SELECT 'p-composed-dependent',report_id FROM composed_report_days WHERE day='2024-01-02'", [],
    ).unwrap();
    drop(seeded);
    let (lease, _) = AppRestoreLock::acquire_for_startup(&profile).unwrap();
    let runtime = Runtime::new(profile.clone()).unwrap();
    let status = connect_runtime(&runtime, &folder);
    let token = Some(status.workspace_token.as_str());
    let head = read_head(&folder).unwrap().unwrap();
    let apply = |selection: &TransferSelection, direction| runtime.apply_reviewed_report_transfer(Some(&lease), token, selection, direction);
    let preview = |direction, selection: Option<&TransferSelection>| runtime.review_report_transfer(token, 0, direction, None, selection);
    let parts_and_legacy = |db: &Connection| stored_parts_and_reports(db).unwrap();
    let prior_personal = parts_and_legacy(&Connection::open(&live).unwrap());
    let prior_shared = observer.execute(Some(&observer_status.workspace_token), Access::Read, |store| {
        Ok(parts_and_legacy(&store.connect()?))
    }).unwrap();
    let backup_root = profile.join("private-workspace/transfer-backups");
    let selection = |review: &crate::storage::TransferPreview, ids: &[&str]| TransferSelection {
        source_revision: review.source_revision, target_revision: review.target_revision,
        selected_ids: ids.iter().map(|id| (*id).into()).collect(),
    };

    let outgoing = preview(TransferDirection::ToShared, None).unwrap();
    let check = |list: &crate::storage::TransferPreview, id| {
        list.rows.iter().find(|row| row.id == id).unwrap().status.clone()
    };
    let personal_part = outgoing.rows.iter().find(|r| r.status == "composed_source").unwrap();
    assert_eq!(check(&outgoing, "p-overlap"), "composed_target");
    assert_eq!(check(&outgoing, "p-child"), "ready");
    assert_eq!(check(&outgoing, "p-composed-dependent"), "composed_dependency");
    let incoming = preview(TransferDirection::ToPersonal, None).unwrap();
    let shared_part = incoming.rows.iter().find(|r| r.status == "composed_source" && r.start == DAY).unwrap();
    assert_eq!(check(&incoming, "legacy-week"), "composed_target");
    assert_eq!(check(&incoming, "legacy-day"), "ready");

    for (direction, review, ids, reason) in [
        (TransferDirection::ToShared, &outgoing, vec!["p-anchor", personal_part.id.as_str()], "2024-01-02"),
        (TransferDirection::ToShared, &outgoing, vec!["p-anchor", "p-overlap"], "p-overlap"),
        (TransferDirection::ToShared, &outgoing, vec!["p-child"], "p-anchor"),
        (TransferDirection::ToShared, &outgoing, vec!["p-anchor", "p-composed-dependent"], "2024-01-02"),
        (TransferDirection::ToPersonal, &incoming, vec!["legacy-day", shared_part.id.as_str()], DAY),
        (TransferDirection::ToPersonal, &incoming, vec!["legacy-day", "legacy-week"], "2024-01-02"),
    ] {
        let picked = selection(review, &ids);
        assert!(preview(direction, Some(&picked)).err().unwrap().contains(reason));
        assert!(apply(&picked, direction).unwrap_err().contains(reason));
    }
    let mut outdated = selection(&outgoing, &["p-anchor"]);
    outdated.source_revision -= 1;
    assert!(preview(TransferDirection::ToShared, Some(&outdated)).is_err());
    assert!(apply(&outdated, TransferDirection::ToShared).is_err());
    let mut outdated = selection(&incoming, &["legacy-day"]);
    outdated.target_revision -= 1;
    assert!(apply(&outdated, TransferDirection::ToPersonal).is_err());
    lease.install_update(|| {
        assert!(apply(&selection(&incoming, &["legacy-day"]), TransferDirection::ToPersonal).is_err());
        Ok(())
    }).unwrap();
    let pending = profile.join(".analiz-restore-pending.json");
    fs::write(&pending, b"synthetic unresolved request").unwrap();
    assert!(apply(&selection(&incoming, &["legacy-day"]), TransferDirection::ToPersonal)
        .unwrap_err().contains("запрос восстановления"));
    assert_eq!(fs::read(&pending).unwrap(), b"synthetic unresolved request");
    fs::remove_file(pending).unwrap();
    assert!(!backup_root.exists());
    assert_eq!(parts_and_legacy(&Connection::open(&live).unwrap()), prior_personal);
    assert_eq!(read_head(&folder).unwrap(), Some(head));

    let verified_backup = |receipt: &crate::storage::TransferReceipt, revision| {
        let backup = open_regular(Path::new(&receipt.backup_path)).unwrap();
        assert!(backup.metadata().unwrap().len() > 0);
        let conn = Connection::open_with_flags(&receipt.backup_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(conn.pragma_query_value(None, "quick_check", |r| r.get::<_, String>(0)).unwrap(), "ok");
        assert_eq!(read_model::revision(&conn).unwrap(), revision);
        parts_and_legacy(&conn)
    };
    let picked = selection(&outgoing, &["p-child", "p-anchor"]);
    preview(TransferDirection::ToShared, Some(&picked)).unwrap();
    let receipt = apply(&picked, TransferDirection::ToShared).unwrap();
    assert_eq!(receipt.imported, 2);
    assert_eq!(verified_backup(&receipt, outgoing.target_revision), prior_shared);
    assert_eq!(parts_and_legacy(&Connection::open(&live).unwrap()), prior_personal);
    let published = read_head(&folder).unwrap().unwrap();
    assert_eq!(published.number, head.number + 1);
    let observed = observer.sync().unwrap();
    assert_composed(&observer, &observed, 2, 190.);
    observer.execute(Some(&observed.workspace_token), Access::Read, |store| {
        let c = store.connect()?;
        let anchor: String = c.query_row(
            "SELECT anchor_id FROM report_source_diagnostic_links WHERE report_id='p-child'", [], |r| r.get(0),
        ).map_err(err)?;
        let (name, folder): (String, Option<String>) = c.query_row(
            "SELECT source_name,json_extract(CAST(json AS TEXT),'$.desktopFolder') FROM reports WHERE id='p-anchor'", [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).map_err(err)?;
        assert_eq!((anchor.as_str(), name.as_str(), folder), ("p-anchor", "source.xlsx", None));
        Ok(())
    }).unwrap();

    let incoming = preview(TransferDirection::ToPersonal, None).unwrap();
    let picked = selection(&incoming, &["legacy-day"]);
    preview(TransferDirection::ToPersonal, Some(&picked)).unwrap();
    let receipt = apply(&picked, TransferDirection::ToPersonal).unwrap();
    assert_eq!(receipt.imported, 1);
    assert_eq!(verified_backup(&receipt, incoming.target_revision), prior_personal);
    assert_eq!(read_head(&folder).unwrap(), Some(published));
    let personal = Connection::open(&live).unwrap();
    assert_eq!(legacy_amount(&personal), 50);
    assert_eq!(personal.query_row("SELECT count(*) FROM daily_report_parts", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(personal.query_row(
        "SELECT json_extract(CAST(json AS TEXT),'$.desktopFolder') FROM reports WHERE id='p-anchor'", [],
        |r| r.get::<_, String>(0),
    ).unwrap(), "unavailable-synthetic-folder");
    assert_eq!(fs::read(&legacy_backup).unwrap(), original_v4);
}

fn daily_analysis_fixture_with_parts(
    more_parts: impl FnOnce(&mut Connection) -> Result<(), String>,
) -> (tempfile::TempDir, PathBuf, Runtime, WorkspaceStatus) {
    let root = tempfile::tempdir().unwrap();
    let folder = directory_at(root.path(), "share");
    {
        let initial = Checkout::open(&folder, &directory_at(root.path(), "seed")).unwrap();
        initial.storage.save(json!({
            "settings":{"orgNames":["Север","Юг","Запад","Восток"],"catalog":[],
                        "groups":[{"id":"g","name":"Группа","works":["Работа","Объём"]}]},
            "reports":[
                {"id":"legacy-day","type":"day","start":"2023-12-31","end":"2023-12-31",
                 "rows":[{"organization":"Север","work":"Работа","count":1,"amount":50}]},
                {"id":"legacy-week","type":"week","start":"2024-01-01","end":"2024-01-07",
                 "rows":[{"organization":"Север","work":"Работа","count":1,"amount":9000},
                         {"organization":"Север","work":"Только недельная","count":0,"amount":0}]},
                {"id":"week-without-days","type":"week","start":"2024-01-08","end":"2024-01-14",
                 "rows":[{"organization":"Север","work":"Работа","count":1,"amount":9000}]}
            ]
        })).unwrap();
        let revision = initial.storage.revision().unwrap();
        let request = serde_json::from_value(json!({
            "revision":revision,"data":{},"organizations":["Север"],
            "base":{"from":DAY,"to":DAY},"current":{"from":DAY,"to":DAY}
        })).unwrap();
        assert!(initial.storage.analysis_daily_summary(&request, &[], &[], None)
            .unwrap_err().to_string().contains("после активации"));
        initial.snapshot.prepare_publication(&initial.storage).unwrap().publish().unwrap();
    }

    let base = read_head(&folder).unwrap().unwrap();
    let active = activate_fixture(root.path(), &folder, base);
    PendingParts::prepare_update(&folder, &directory_at(root.path(), "daily-summary-parts"), active, |conn| {
        part(conn, 1, Some(130.))?;
        part(conn, 2, Some(60.))?;
        let id: String = conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=1", [], |row| row.get(0),
        ).map_err(err)?;
        let revision = read_model::revision(conn)?;
        apply_day_part(conn, revision, &DayPart {
            day: "2024-01-22", source_id: &id, file_sha256: [3; 32],
            organizations: &["Север", "Юг"],
            rows: &[
                PartRow { organization:"Север", work:"Работа", count: Some(2.), amount:Some(20.) },
                PartRow { organization:"Север", work:"Работа", count: Some(3.), amount:None },
                PartRow { organization:"Юг", work:"Работа", count: Some(1.), amount:Some(0.) },
            ],
        }, false)?;
        let revision = read_model::revision(conn)?;
        apply_day_part(conn, revision, &DayPart {
            day: "2024-01-23", source_id: &id, file_sha256: [4; 32],
            organizations: &["Север"],
            rows: &[
                PartRow { organization:"Север", work:"Объём", count: Some(10.), amount:Some(80.) },
                PartRow { organization:"Север", work:"Распил", count: Some(1.), amount:None },
                PartRow { organization:"Север", work:"Работа", count: Some(3.), amount:None },
            ],
        }, false)?;
        let second: String = conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=2", [], |row| row.get(0),
        ).map_err(err)?;
        rename_source(conn, read_model::revision(conn)?, &second, "Бригада")?;
        let labels: Vec<_> = (1..=53).map(|number| match number {
            52 => "Монтаж, м".into(),
            53 => "Монтаж, шт".into(),
            _ => format!("Монтаж {number:02}"),
        }).collect();
        for (day, marker) in [("2024-01-24", 5), ("2024-01-25", 6)] {
            let rows: Vec<_> = labels.iter().enumerate().map(|(index, work)| PartRow {
                organization: "Север", work, count: Some(1.),
                amount: Some(if marker == 5 { 1. } else { index as f64 + 2. }),
            }).collect();
            apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                day, source_id: &id, file_sha256: [marker; 32],
                organizations: &["Север"], rows: &rows,
            }, false)?;
        }
        more_parts(conn)
    }).unwrap().publish().unwrap();
    let runtime = Runtime::new(root.path().join("reader")).unwrap();
    let workspace = connect_runtime(&runtime, &folder);
    let token = Some(workspace.workspace_token.as_str());
    runtime.execute(token, Access::CachedIndex, |store| {
        let revision = store.revision()?;
        for report_type in ["day", "week"] {
            store.index_unified_startup_page(
                revision, report_type.into(), None, 20, &crate::storage::ManagementJob::new(),
            )?;
        }
        store.analysis_index_settings(revision)
    }).unwrap();

    (root, folder, runtime, workspace)
}

#[test]
fn saved_report_details_show_current_sources_and_preserve_missing_and_zero() {
    let (root, folder, runtime, workspace) = daily_analysis_fixture_with_parts(|conn| {
        for (slot, amount) in [(1, None), (2, Some(0.))] {
            let source_id: String = conn.query_row(
                "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |row| row.get(0),
            ).map_err(err)?;
            apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                day: "2024-01-26", source_id: &source_id, file_sha256: [slot as u8 + 6; 32],
                organizations: &["Север"],
                rows: &[PartRow { organization: "Север", work: "Работа", count: Some(1.), amount }],
            }, false)?;
        }
        Ok(())
    });
    let token = Some(workspace.workspace_token.as_str());
    let sources = runtime.parts_import_sources(&workspace.workspace_token).unwrap();
    let head = read_head(&folder).unwrap().unwrap();
    let (id, revision) = runtime.execute_cached_read(token, None, |store| {
        let conn = store.connect()?;
        let revision = store.revision()?;
        let id = |day: &str| -> Result<String, String> {
            conn.query_row("SELECT report_id FROM composed_report_days WHERE day=?1", [day],
                |row| row.get(0)).map_err(err)
        };
        let combined_id = id(DAY)?;
        let details = store.management_report_rows_details(revision, &combined_id, 0, 50, None)?;
        assert_eq!(details.page.rows.iter().filter_map(|row| row.amount).sum::<f64>(), 190.);
        assert_eq!(details.source_breakdown.len(), 2);
        for (entry, (source, total)) in details.source_breakdown.iter()
            .zip(sources.iter().zip([130., 60.])) {
            assert_eq!((&entry.source_id, &entry.name), (&source.id, &source.name));
            assert_eq!((entry.present, entry.organizations, entry.rows, entry.rows_without_amount,
                entry.known_amount), (true, 1, 1, 0, Some(total)));
        }
        let partial_id = id("2024-01-22")?;
        let partial = store.management_report_rows_details(revision, &partial_id, 0, 1, None)?;
        let first = &partial.source_breakdown[0];
        assert_eq!((first.present, first.organizations, first.rows, first.rows_without_amount,
            first.known_amount), (true, 2, 3, 1, Some(20.)));
        let missing = &partial.source_breakdown[1];
        assert_eq!(missing.name, "Бригада");
        assert_eq!((missing.present, missing.organizations, missing.rows, missing.rows_without_amount,
            missing.known_amount), (false, 0, 0, 0, None));
        assert!(store.management_report_rows_details(revision, &partial_id, 1, 1, None)?
            .source_breakdown.is_empty());
        let zero_or_unknown = store.management_report_rows_details(revision, &id("2024-01-26")?, 0, 50, None)?;
        let unknown = &zero_or_unknown.source_breakdown[0];
        assert_eq!((unknown.present, unknown.rows_without_amount, unknown.known_amount), (true, 1, None));
        let zero = &zero_or_unknown.source_breakdown[1];
        assert_eq!((zero.present, zero.rows_without_amount, zero.known_amount), (true, 0, Some(0.)));
        let legacy = store.management_report_rows_details(revision, "legacy-day", 0, 50, None)?;
        let json = serde_json::to_value(legacy).unwrap();
        assert_eq!(json["total_rows"], 1);
        assert_eq!(json["rows"][0]["amount"], 50.);
        assert!(json.get("source_breakdown").is_none());
        assert!(store.management_report_rows_details(revision - 1, &combined_id, 0, 50, None).is_err());
        assert!(store.management_report_rows_details(revision, "unknown", 0, 50, None).is_err());
        assert_eq!(read_head(&folder)?, Some(head));
        Ok((combined_id, revision))
    }).unwrap();

    let renamed = runtime.rename_parts_source(
        &workspace.workspace_token, workspace.generation.unwrap(), &sources[1].id, "Вечерняя смена",
    ).unwrap();
    assert_eq!(renamed.generation, Some(head.number + 1));
    drop(runtime);
    let restarted = Runtime::new(root.path().join("reader")).unwrap();
    let workspace = connect_runtime(&restarted, &folder);
    let token = Some(workspace.workspace_token.as_str());
    restarted.execute_cached_read(token, None, |store| {
        let current_revision = store.revision()?;
        assert!(current_revision > revision);
        let details = store.management_report_rows_details(current_revision, &id, 0, 50, None)?;
        assert_eq!(details.page.rows.iter().filter_map(|row| row.amount).sum::<f64>(), 190.);
        assert_eq!(details.source_breakdown[0].name, sources[0].name);
        assert_eq!(details.source_breakdown[0].known_amount, Some(130.));
        assert_eq!(details.source_breakdown[1].source_id, sources[1].id);
        assert_eq!(details.source_breakdown[1].name, "Вечерняя смена");
        assert_eq!(details.source_breakdown[1].known_amount, Some(60.));
        assert_eq!(read_head(&folder)?.unwrap().number, head.number + 1);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_source_summary_uses_one_revision_and_keeps_part_coverage_separate() {
    use crate::storage::{AnalysisReadControl, AnalysisReadError, DailySummaryRequest};

    let (_root, folder, runtime, workspace) = daily_analysis_fixture();
    let token = Some(workspace.workspace_token.as_str());
    runtime.execute_cached_read(token, None, |store| {
        let before = read_head(&folder)?.unwrap();
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=?1", [slot],
            |row| row.get::<_, String>(0),
        ).unwrap();
        let first = source(1);
        let second = source(2);
        let mut request: DailySummaryRequest = serde_json::from_value(json!({
            "revision":revision,"data":{"source_id":null},"organizations":["Север"],
            "base":{"from":DAY,"to":DAY},"current":{"from":"2024-01-22","to":"2024-01-22"}
        })).unwrap();

        // Alternate source IDs and return to the aggregate on the same snapshot connection.
        for (source_id, baseline, rows, present) in [
            (None, 190., 2, true),
            (Some(first.clone()), 130., 1, true),
            (Some(second.clone()), 60., 1, false),
            (None, 190., 2, true),
        ] {
            request.data.source_id = source_id;
            let summary = store.analysis_daily_summary(&request, &[], &[], None)?;
            assert_eq!(summary.revision, revision);
            assert_eq!(summary.data, request.data);
            assert_eq!(summary.base.total.amount, Some(baseline));
            assert_eq!(summary.base.available_reports, 1);
            assert_eq!(summary.base.report_rows, rows);
            assert_eq!(summary.current.available_reports, i64::from(present));
            if present {
                assert_eq!(summary.current.total.count, Some(5.));
                assert!(summary.current.amount_missing_rows);
                assert_eq!(summary.current.total.amount, None);
                assert_eq!(summary.current.available_total.amount, Some(20.));
                assert_eq!(summary.current.available_total.average, Some(10.));
                assert_eq!(summary.current.available_total.partial_average_quantity, Some(2.));
            } else {
                assert_eq!(summary.current.single_missing.unwrap().start, "2024-01-22");
                assert_eq!(summary.current.available_total.count, None);
                assert_eq!(summary.current.available_total.amount, None);
            }
            let mut week_span = request.clone();
            week_span.base = crate::storage::RangeQuery {
                from: "2024-01-01".into(),
                to: "2024-01-07".into(),
            };
            let week_summary = store.analysis_daily_summary(&week_span, &[], &[], None)?;
            assert_eq!(week_summary.base.periods, 7);
            assert_eq!(week_summary.base.missing, 6);
            assert_eq!(week_summary.base.available_total.amount, Some(baseline));
        }

        // Identical requests can reuse preparation. Work/group predicates still
        // apply to the selected source rows, not to coverage.
        request.data.source_id = Some(first.clone());
        let group = ["Группа".into()];
        assert_eq!(store.analysis_daily_summary(&request, &group, &[], None)?.base.total.amount, Some(130.));
        let hits = json!(store.analysis_cache_diagnostics())["snapshot"]["hits"].as_u64().unwrap();
        assert_eq!(store.analysis_daily_summary(&request, &group, &[], None)?.base.total.amount, Some(130.));
        assert_eq!(json!(store.analysis_cache_diagnostics())["snapshot"]["hits"].as_u64().unwrap(), hits + 1);
        let excluded = store.analysis_daily_summary(&request, &[], &["group:g".into()], None)?;
        assert_eq!(excluded.base.available_reports, 1);
        assert_eq!(excluded.base.report_rows, 0);

        request.organizations = vec!["Юг".into()];
        let zero = store.analysis_daily_summary(&request, &[], &[], None)?;
        assert_eq!(zero.current.total.amount, Some(0.));
        assert_eq!(zero.current.available_total.average, Some(0.));
        assert!(!zero.current.amount_missing_rows);
        assert_eq!(zero.base.available_total.amount, None);

        request.organizations = vec!["Север".into()];
        request.base = serde_json::from_value(json!({"from":"2023-12-31","to":"2023-12-31"})).unwrap();
        request.current = serde_json::from_value(json!({"from":"2024-01-08","to":"2024-01-14"})).unwrap();
        let source_only = store.analysis_daily_summary(&request, &[], &[], None)?;
        assert_eq!(source_only.base.available_reports, 0);
        request.data.source_id = None;
        let combined = store.analysis_daily_summary(&request, &[], &[], None)?;
        assert_eq!(combined.base.total.amount, Some(50.));
        assert_eq!(combined.current.periods, 7);
        assert_eq!(combined.current.missing, 7);
        assert_eq!(combined.current.available_total.amount, None);

        // Legacy IPC/range SQL can still read the actual week after source queries.
        let week = crate::storage::RangeQuery { from:"2024-01-01".into(),to:"2024-01-01".into() };
        let legacy = store.with_temporary_analysis_scope(revision, "week", &request.organizations, &[],
            |analysis, scope| analysis.analysis_range_summary(revision, scope, &week))?;
        assert_eq!(legacy.total.amount, Some(9000.));
        let reader = store.connect_analysis_snapshot(None)?;
        assert!(reader.is_readonly("main").unwrap());
        assert!(!reader.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema WHERE name IN
              ('reports', 'analysis_orgs', 'report_rows', 'an_daily_rows', 'an_daily_source'))",
            [], |row| row.get::<_, bool>(0),
        ).unwrap());
        drop(reader);

        request.data.source_id = Some("Подрядчик".into());
        assert!(store.analysis_daily_summary(&request, &[], &[], None)
            .unwrap_err().to_string().contains("не найден"));
        request.data.source_id = Some(first);
        request.revision -= 1;
        assert_eq!(store.analysis_daily_summary(&request, &[], &[], None).unwrap_err(), AnalysisReadError::StaleRevision);
        let control = AnalysisReadControl::default();
        control.cancel();
        assert_eq!(store.analysis_daily_summary(&request, &[], &[], Some(&control)).unwrap_err(), AnalysisReadError::Cancelled);
        assert_eq!(read_head(&folder)?, Some(before));
        assert_eq!(store.revision()?, revision);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_structure_uses_only_the_selected_source_in_both_ranges() {
    use crate::storage::{DailySummaryRequest, RangeQuery};

    let (_root, folder, runtime, workspace) = daily_analysis_fixture_with_parts(|conn| {
        let id: String = conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=1", [], |row| row.get(0),
        ).map_err(err)?;
        for (day, marker, member, namesake) in [
            ("2024-01-26", 71, 5., None), ("2024-01-27", 72, 7., Some(3.)),
        ] {
            let rows = [
                PartRow { organization: "Север", work: "Работа", count: Some(1.), amount: Some(member) },
                PartRow { organization: "Север", work: "Группа", count: Some(1.), amount: namesake },
            ];
            apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                day, source_id: &id, file_sha256: [marker; 32], organizations: &["Север"], rows: &rows,
            }, false)?;
        }
        Ok(())
    });
    runtime.execute_cached_read(Some(&workspace.workspace_token), None, |store| {
        let head = read_head(&folder)?;
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row(
            "SELECT id, name FROM report_data_sources WHERE slot=?1", [slot],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        );
        let (a, _) = source(1)?;
        let (b, name) = source(2)?;
        assert_eq!(name, "Бригада");
        let dates = |from: &str, to: &str| RangeQuery { from: from.into(), to: to.into() };
        let mut request: DailySummaryRequest = serde_json::from_value(json!({
            "revision":revision,"data":{},"organizations":["Север"],
            "base":{"from":"2024-01-01","to":"2024-01-07"},"current":{"from":DAY,"to":DAY}
        })).unwrap();
        let group = ["Группа".into()];
        for (source, amount) in [(None, 190.), (Some(a.clone()), 130.), (Some(b.clone()), 60.)] {
            request.data.source_id = source;
            let page = store.analysis_daily_structure(&request, (&group, &[]), "amount", 10, None)?;
            assert_eq!(page["total"], amount, "{page}");
            assert_eq!(page["rows"][0]["key"], "group:g");
            assert_eq!(page["rows"][0]["base"], amount, "{page}");
            assert_eq!(page["rows"][0]["share"], 100.);
        }
        request.current = dates("2024-01-22", "2024-01-22");
        let missing = store.analysis_daily_structure(&request, (&group, &[]), "amount", 10, None)?;
        assert_eq!(missing["rows"], json!([]), "{missing}");
        assert!(missing["total"].is_null());
        request.current = dates("2024-01-08", "2024-01-14");
        request.data.source_id = None;
        let weekly_only = store.analysis_daily_structure(&request, (&group, &[]), "amount", 10, None)?;
        assert_eq!(weekly_only["rows"], json!([]), "{weekly_only}");
        assert!(weekly_only["total"].is_null());

        request.data.source_id = Some(a);
        request.base = dates("2024-01-26", "2024-01-26");
        request.current = dates("2024-01-27", "2024-01-27");
        let namesake = store.analysis_daily_structure(&request, (&[], &[]), "amount", 10, None)?;
        assert_eq!(namesake["total"], 10.);
        let rows = namesake["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{namesake}");
        assert_eq!(rows[0]["key"], "group:g");
        assert_eq!(rows[0]["base"], 5.);
        assert_eq!(rows[1]["key"], "work:Группа");
        assert!(rows[1]["base"].is_null(), "{namesake}");

        request.base = dates("2024-01-24", "2024-01-24");
        request.current = dates("2024-01-25", "2024-01-25");
        for limit in [10, 20] {
            let page = store.analysis_daily_structure(&request, (&[], &[]), "count", limit, None)?;
            let rows = page["rows"].as_array().unwrap();
            assert_eq!(rows.len(), limit + 1, "{page}");
            assert_eq!(rows[limit]["other"], true);
            assert_eq!(rows[limit]["current"], (53 - limit) as f64);
            assert_eq!(page["total"], 53.);
            assert!(page["next"].is_null());
        }
        request.revision -= 1;
        assert!(store.analysis_daily_structure(&request, (&[], &[]), "count", 10, None).is_err());
        assert_eq!(read_head(&folder)?, head);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_deviations_share_source_history_current_and_coverage() {
    use crate::storage::{DailyDataScope, RangeQuery, UnifiedPatternOptions};

    let (_root, folder, runtime, workspace) = daily_analysis_fixture_with_parts(|conn| {
        for (slot, amount) in [(1, 50.), (2, 100.)] {
            let id: String = conn.query_row(
                "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |row| row.get(0),
            ).map_err(err)?;
            for (day, marker) in [("2024-01-02", 80), ("2024-01-04", 82)] {
                apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                    day, source_id: &id, file_sha256: [marker + slot; 32], organizations: &["Север"],
                    rows: &[PartRow { organization: "Север", work: "Работа", count: Some(1.), amount: Some(amount) }],
                }, false)?;
            }
            if slot == 1 {
                apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                    day: "2024-01-07", source_id: &id, file_sha256: [85; 32], organizations: &["Север"],
                    rows: &[
                        PartRow { organization: "Север", work: "Выемка, м", count: Some(1.), amount: Some(0.) },
                        PartRow { organization: "Север", work: "Выемка, шт", count: Some(1.), amount: None },
                    ],
                }, false)?;
            }
        }
        Ok(())
    });

    let sources = runtime.parts_import_sources(&workspace.workspace_token).unwrap();
    runtime.execute_cached_read(Some(&workspace.workspace_token), None, |store| {
        let head = read_head(&folder)?;
        let revision = store.revision()?;
        let options = UnifiedPatternOptions { range_window: true, baseline: None, search: String::new(), status: "all".into() };
        let orgs = ["Север".into()];
        let read = |source: Option<usize>, from: &str, to: &str, grouping: &str, percent| {
            let range = RangeQuery { from: from.into(), to: to.into() };
            let query = serde_json::from_value(json!({"method":"range","from":from,"to":to,
                "percent":percent,"min_count":0,"min_amount":0})).unwrap();
            let data = DailyDataScope { source_id: source.map(|index| sources[index].id.clone()) };
            store.with_daily_analysis_scope(revision, &data, &orgs, &[&range], (&[], &[]), None,
                |analysis, scope| Ok(analysis.unified_pattern_page_at_page(
                    revision, scope, &query, Some(grouping), "usual", 4, &options, 0,
                )?),
            )
        };
        let a = read(Some(0), DAY, "2024-01-07", "day", 30.)?;
        let b = read(Some(1), DAY, "2024-01-07", "day", 30.)?;
        let combined = read(None, DAY, "2024-01-07", "day", 30.)?;
        for page in [&a, &b, &combined] {
            assert_eq!((page.baseline_from.as_str(),page.baseline_to.as_str()),("2023-12-29","2024-01-05"));
            assert_eq!((page.current_from.as_str(),page.current_to.as_str()),(DAY,"2024-01-07"));
            assert_eq!(page.rows[0]["kind"], "total");
            assert!(page.rows.iter().all(|r| r["name"] != "Только недельная"));
        }
        assert_eq!((a.used,b.used,combined.used), (2,2,3));
        assert!(a.current_complete && a.current_amount_incomplete);
        assert!(!b.current_complete && !b.current_amount_incomplete);
        assert_eq!(combined.rows[0]["amount"]["current"], 190.);
        assert_eq!(a.rows[0]["amount"]["current"], 130.);
        let partial_average = a.rows[0]["average"]["current"].as_f64().unwrap();
        assert!((partial_average - 130. / 3.).abs() < 1e-10);
        assert_eq!(a.rows[0]["amount"]["base"], 50.);
        assert_eq!(a.rows[0]["amount"]["status"], "high");
        assert_eq!(b.rows[0]["amount"]["current"], 60.);
        assert_eq!(b.rows[0]["amount"]["base"], 100.);
        assert_eq!(b.rows[0]["average"]["current"], 30.);
        assert_eq!(b.rows[0]["amount"]["status"], "low");
        let under_threshold = read(Some(1), DAY, "2024-01-07", "day", 50.)?;
        assert_eq!(under_threshold.rows[0]["amount"]["status"], "normal");
        assert_eq!(under_threshold.rows[0]["amount"]["delta"], -40.);

        let zero = a.rows.iter().find(|r| r["name"] == "Выемка, м").unwrap();
        let unknown = a.rows.iter().find(|r| r["name"] == "Выемка, шт").unwrap();
        assert_eq!(zero["amount"]["current"], 0.);
        assert!(unknown["amount"]["current"].is_null());
        assert_eq!(unknown["count"]["current"], 1.);
        let absent = read(Some(1), "2024-01-07", "2024-01-07", "day", 30.)?;
        assert!(absent.rows[0]["amount"]["current"].is_null());
        assert!(absent.rows[0]["count"]["current"].is_null());
        let weekly_only = read(Some(1), "2024-01-08", "2024-01-14", "week", 30.)?;
        assert!(weekly_only.rows[0]["amount"]["current"].is_null());
        assert_eq!(read_head(&folder)?, head);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_frequency_uses_source_coverage_and_clips_both_calendar_boundaries() {
    use crate::storage::{DailyDataScope, RangeQuery, UnifiedPatternOptions};

    let (_root, folder, runtime, workspace) = daily_analysis_fixture_with_parts(|conn| {
        for (slot, days) in [
            (1, vec![("2024-01-04", 91, 1.), ("2024-01-05", 92, 0.), ("2024-01-07", 93, 0.),
                     ("2024-03-02", 94, 1.)]),
            (2, vec![("2024-01-04", 95, 0.), ("2024-01-08", 96, 0.), ("2024-02-28", 97, 0.),
                     ("2024-02-29", 98, 1.), ("2024-03-01", 99, 0.)]),
        ] {
            let id: String = conn.query_row(
                "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |row| row.get(0),
            ).map_err(err)?;
            for (day, marker, count) in days {
                let mut rows = vec![PartRow { organization: "Север", work: "Работа", count: Some(count), amount: Some(0.) }];
                if day == "2024-01-07" {
                    rows.extend([
                        PartRow { organization: "Север", work: "Выемка, м", count: Some(0.), amount: Some(0.) },
                        PartRow { organization: "Север", work: "Выемка, шт", count: Some(0.), amount: None },
                    ]);
                }
                apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                    day, source_id: &id, file_sha256: [marker; 32], organizations: &["Север"], rows: &rows,
                }, false)?;
            }
        }
        Ok(())
    });

    let sources = runtime.parts_import_sources(&workspace.workspace_token).unwrap();
    runtime.execute_cached_read(Some(&workspace.workspace_token), None, |store| {
        let head = read_head(&folder)?;
        let revision = store.revision()?;
        let orgs = ["Север".into()];
        let group = ["Группа".into()];
        let range = |(from, to): (&str, &str)| RangeQuery { from: from.into(), to: to.into() };
        let read = |source: Option<usize>, current, base, grouping, names: &[String]| {
            let (current, base) = (range(current), range(base));
            let query = serde_json::from_value(json!({"method":"range","from":current.from,
                "to":current.to,"percent":0,"min_count":0,"min_amount":0})).unwrap();
            let options = UnifiedPatternOptions { range_window: false, baseline: Some(base.clone()),
                search: String::new(), status: "all".into() };
            let data = DailyDataScope { source_id: source.map(|index| sources[index].id.clone()) };
            store.with_daily_analysis_scope(revision, &data, &orgs, &[&current, &base], (names, &[]), None,
                |analysis, scope| Ok(analysis.unified_pattern_page_at_page(
                    revision, scope, &query, Some(grouping), "regularity", 4, &options, 0,
                )?),
            )
        };
        let (current, base) = ((DAY, "2024-01-08"), ("2024-01-04", "2024-01-05"));
        for (source, current_days, base_days, base_frequency) in [(Some(0), 2, 2, 50.), (Some(1), 2, 1, 0.), (None, 3, 2, 50.)] {
            let page = read(source, current, base, "day", &group)?;
            assert_eq!((page.used, page.expected, page.previous_used), (current_days, 3, base_days));
            assert_eq!(page.current_complete, source.is_none());
            assert_eq!(page.rows.len(), 1);
            let row = &page.rows[0];
            assert_eq!(row["key"], "group:g");
            assert_eq!(row["hits"], 1);
            assert!((row["frequency"].as_f64().unwrap() - 100. / current_days as f64).abs() < 1e-10);
            assert_eq!(row["previousFrequency"], base_frequency);
        }
        let seventh = ("2024-01-07", "2024-01-07");
        let zero = read(Some(0), seventh, base, "day", &[])?;
        assert!(zero.current_complete);
        assert_eq!(zero.rows.iter().find(|row| row["name"] == "Выемка, м").unwrap()["frequency"], 0.);
        assert_eq!(zero.rows.iter().find(|row| row["name"] == "Выемка, шт").unwrap()["frequency"], 100.);
        let missing = read(Some(1), seventh, base, "day", &group)?;
        assert_eq!(missing.used, 0);
        assert!(missing.rows[0]["frequency"].is_null());

        let week = read(Some(1), ("2024-01-08", "2024-01-14"), ("2024-01-07", "2024-01-08"), "week", &group)?;
        assert_eq!((week.used, week.previous_used, week.current_complete), (1, 1, false));
        assert_eq!((week.baseline_from.as_str(), week.baseline_to.as_str()), ("2024-01-07", "2024-01-08"));
        assert_eq!(week.rows[0]["previousFrequency"], 0.);
        assert_eq!(week.rows[0]["frequency"], 0.);

        let march = ("2024-03-01", "2024-03-31");
        for (last, frequency) in [("2024-02-28", 0.), ("2024-02-29", 100.)] {
            let month = read(Some(1), march, ("2024-02-28", last), "month", &group)?;
            assert_eq!((month.used, month.previous_used, month.current_complete), (1, 1, false));
            assert_eq!(month.baseline_to, last);
            assert_eq!(month.rows[0]["previousFrequency"], frequency);
            assert_eq!(month.rows[0]["frequency"], 0.);
        }
        assert_eq!(read_head(&folder)?, head);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_source_comparison_and_trends_share_scope_and_legacy_reads_still_use_week_reports() {
    use crate::storage::{
        AnalysisReadControl, AnalysisReadError, DailySummaryRequest, DailyTrendRequest,
        DailyTrendResult, DailyTrendTarget, RangeQuery,
    };

    let (_root, folder, runtime, workspace) = daily_analysis_fixture();
    let token = Some(workspace.workspace_token.as_str());
    let date_range = |from: &str, to: &str| RangeQuery { from: from.into(), to: to.into() };
    runtime.execute_cached_read(token, None, |store| {
        let head = read_head(&folder)?.unwrap();
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=?1", [slot],
            |row| row.get::<_, String>(0),
        ).unwrap();
        let (first, second) = (source(1), source(2));
        let group = ["Группа".into()];
        let selection = (group.as_slice(), [].as_slice());
        let mut compare: DailySummaryRequest = serde_json::from_value(json!({
            "revision": revision, "data":{"source_id":null},"organizations":["Север"],
            "base":{"from":DAY,"to":DAY},"current":{"from":"2024-01-22","to":"2024-01-22"}
        })).unwrap();

        for (id, amount, after_amount) in [
            (None, 190., Some(20.)),
            (Some(first.clone()), 130., Some(20.)),
            (Some(second.clone()), 60., None),
            (None, 190., Some(20.)),
        ] {
            compare.data.source_id = id;
            let dashboard = store.analysis_daily_comparison(&compare, selection, false, None)?;
            assert_eq!(dashboard.summary.before.available_total.amount, Some(amount));
            assert_eq!(dashboard.summary.after.available_total.amount, after_amount);
            assert_eq!(dashboard.summary.after.available_reports, i64::from(after_amount.is_some()));
            let page = store.analysis_daily_comparison_window(&compare, selection, None, 0, 50, None)?;
            assert_eq!(page.total_rows, 1);
            let row = &page.rows[0];
            assert_eq!(row.key, "group:g");
            assert_eq!(row.observed_before.as_ref().unwrap().amount, Some(amount));
            assert_eq!(row.observed_after.as_ref().unwrap().amount, after_amount);
            assert_eq!(row.observed_after.as_ref().unwrap().average, after_amount.map(|sum| sum / 2.));

            // The selection and revision are preserved for each chunk. Buckets
            // contain only daily rows even when a saved 9,000 week overlaps.
            for grouping in ["week", "month"] {
                let mut request = DailyTrendRequest {
                    revision, data: compare.data.clone(), organizations: compare.organizations.clone(),
                    range: date_range("2024-01-01", "2024-01-14"), grouping: grouping.into(),
                    target: DailyTrendTarget::Total {},
                };
                let DailyTrendResult::Total { timeline } = store.analysis_daily_trends(&request, selection, None)? else {
                    panic!("expected the total timeline");
                };
                assert_eq!(timeline.granularity, grouping);
                assert_eq!(timeline.points[0].available_total.amount, Some(amount));
                assert_eq!(timeline.points[0].periods, if grouping == "week" { 7 } else { 14 });
                if grouping == "week" {
                    assert_eq!(timeline.points.len(), 2);
                    assert_eq!(timeline.points[1].available_total.amount, None);
                    assert_eq!(timeline.buckets_with_reports, ["2024-01-01"]);
                }
                request.target = DailyTrendTarget::Works { keys: vec!["group:g".into()], organization: None };
                let DailyTrendResult::Works { timelines } = store.analysis_daily_trends(&request, selection, None)? else {
                    panic!("expected the group timeline");
                };
                assert_eq!(timelines[0].key, "group:g");
                assert_eq!(timelines[0].points[0].available_total.amount, Some(amount));

                request.target = DailyTrendTarget::Organizations {};
                let DailyTrendResult::Organizations { timelines } = store.analysis_daily_trends(&request, selection, None)? else {
                    panic!("expected organization timelines");
                };
                assert_eq!(timelines.series[0].points[0].available_total.amount, Some(amount));
                assert_eq!(timelines.buckets_with_reports, timeline.buckets_with_reports);
            }
        }

        compare.data.source_id = Some(first);
        compare.current = date_range("2024-01-23", "2024-01-23");
        let mixed = store.analysis_daily_comparison_window(&compare, selection, None, 0, 50, None)?;
        let average = &mixed.rows[0].average;
        assert_eq!((average.base, average.current), (Some(65.), Some(8.)));
        assert_eq!(average.delta, None); // The priced portions refer to different works.

        let mut trends = DailyTrendRequest {
            revision, data: compare.data.clone(), organizations: vec!["Север".into(), "Юг".into()],
            range: date_range("2024-01-22", "2024-01-22"), grouping: "day".into(),
            target: DailyTrendTarget::Organizations {},
        };
        let DailyTrendResult::Organizations { timelines } = store.analysis_daily_trends(&trends, selection, None)? else {
            panic!("expected organization timelines");
        };
        assert_eq!(timelines.series[0].points[0].total.amount, None);
        assert_eq!(timelines.series[0].points[0].available_total.average, Some(10.));
        assert_eq!(timelines.series[1].points[0].total.amount, Some(0.));
        trends.data.source_id = Some(second);
        let DailyTrendResult::Organizations { timelines } = store.analysis_daily_trends(&trends, selection, None)? else {
            panic!("expected organization timelines");
        };
        assert!(timelines.series.iter().all(|org| org.points[0].missing == 1
            && org.points[0].available_total.amount.is_none()));
        assert!(timelines.buckets_with_reports.is_empty());

        // A known ungrouped work remains selectable after switching to B.
        // The day with no B report stays missing and the covered day is zero.
        trends.organizations = vec!["Север".into()];
        trends.range = date_range(DAY, "2024-01-22");
        trends.target = DailyTrendTarget::Works { keys: vec!["work:Распил".into()], organization: None };
        let DailyTrendResult::Works { timelines } = store.analysis_daily_trends(&trends, (&[], &[]), None)? else {
            panic!("expected the known daily work");
        };
        assert_eq!(timelines[0].points.first().unwrap().total.amount, Some(0.));
        assert_eq!(timelines[0].points.last().unwrap().available_total.amount, None);
        trends.target = DailyTrendTarget::Works { keys: vec!["work:Только недельная".into()], organization: None };
        assert!(store.analysis_daily_trends(&trends, (&[], &[]), None).unwrap_err().to_string()
            .contains("work/group not found"));

        let control = AnalysisReadControl::default();
        control.cancel();
        assert_eq!(store.analysis_daily_trends(&trends, selection, Some(&control)).unwrap_err(), AnalysisReadError::Cancelled);
        assert_eq!(store.analysis_daily_comparison(&compare, selection, false, Some(&control)).unwrap_err(), AnalysisReadError::Cancelled);
        trends.revision -= 1;
        for target in [
            DailyTrendTarget::Total {}, DailyTrendTarget::Organizations {},
            DailyTrendTarget::Works { keys: vec!["group:g".into()], organization: None },
        ] {
            trends.target = target;
            assert_eq!(store.analysis_daily_trends(&trends, selection, None).unwrap_err(), AnalysisReadError::StaleRevision);
        }
        compare.revision -= 1;
        assert_eq!(store.analysis_daily_comparison(&compare, selection, false, None).unwrap_err(), AnalysisReadError::StaleRevision);
        assert_eq!(store.analysis_daily_comparison_window(&compare, selection, None, 0, 50, None).unwrap_err(), AnalysisReadError::StaleRevision);

        let legacy_week = date_range("2024-01-01", "2024-01-01");
        let legacy = store.with_temporary_analysis_scope(revision, "week", &compare.organizations, &[],
            |analysis, scope| analysis.analysis_timeline_grouped(revision, scope, &legacy_week, None))?;
        assert_eq!(legacy.points[0].available_total.amount, Some(9000.));
        assert_eq!(read_head(&folder)?, Some(head));
        assert_eq!(store.revision()?, revision);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_changes_use_source_for_both_ranges_and_all_ranked_candidates() {
    use crate::storage::{AnalysisReadControl, AnalysisReadError, DailyChangesRequest, RangeQuery};

    let (_root, _folder, runtime, workspace) = daily_analysis_fixture();
    let token = Some(workspace.workspace_token.as_str());
    let range = |from: &str, to: &str| RangeQuery { from: from.into(), to: to.into() };
    runtime.execute_cached_read(token, None, |store| {
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1",
            [slot], |r| r.get::<_, String>(0)).unwrap();
        let (first, second) = (source(1), source(2));
        let mut request: DailyChangesRequest = serde_json::from_value(json!({
            "scope":{"revision":revision,"data":{},"organizations":["Север"],
                "base":{"from":"2024-01-01","to":"2024-01-07"},
                "current":{"from":"2024-01-22","to":"2024-01-22"}},
            "metric":"amount","percent":0,"min_count":0,"min_amount":0,
            "kind":"significant","search":"Работа","sort":"delta","page":0
        })).unwrap();
        for (id, before, after) in [
            (None, 190., Some(20.)),
            (Some(first.clone()), 130., Some(20.)),
            (Some(second.clone()), 60., None),
            (None, 190., Some(20.)),
        ] {
            request.scope.data.source_id = id;
            let page = store.analysis_daily_changes(&request, None)?;
            assert_eq!(page.total, 1);
            assert_eq!(page.significant, i64::from(after.is_some()));
            assert_eq!(page.partial_fallback, after.is_none());
            assert_eq!(page.counts.down, i64::from(after.is_some()));
            assert_eq!(page.counts.gone, 0);
            let work = &page.rows[0];
            assert_eq!((work.before, work.after, work.delta), (Some(before), after, after.map(|v| v - before)));
            assert_eq!(page.leader.as_ref().and_then(|row| row.before), after.map(|_| before));
        }

        request.scope.base = range(DAY, DAY);
        request.scope.current = range("2024-01-23", "2024-01-23");
        request.scope.data.source_id = Some(first.clone());
        request.kind = "all".into();
        let unknown = store.analysis_daily_changes(&request, None)?;
        assert_eq!((unknown.rows[0].before, unknown.rows[0].after), (Some(130.), None));
        assert_eq!(unknown.counts.gone, 0);

        request.scope.organizations = vec!["Юг".into()];
        request.scope.current = range("2024-01-22", "2024-01-22");
        let zero = store.analysis_daily_changes(&request, None)?;
        assert_eq!((zero.rows[0].before, zero.rows[0].after, zero.rows[0].delta), (None, Some(0.), None));

        request.scope.organizations = vec!["Север".into()];
        request.scope.base = range("2024-01-24", "2024-01-24");
        request.scope.current = range("2024-01-25", "2024-01-25");
        request.kind = "up".into();
        request.search = "Монтаж".into();
        let page = store.analysis_daily_changes(&request, None)?;
        assert_eq!((page.total, page.counts.up, page.rows.len()), (53, 53, 50));
        assert_eq!((page.rows[0].name.as_str(), page.rows[1].name.as_str()), ("Монтаж, шт", "Монтаж, м"));
        assert_eq!(page.leader.unwrap().delta, Some(53.));
        assert_eq!(page.rows[0].delta, Some(53.));
        assert_eq!(page.rows[1].delta, Some(52.));
        request.page = 1;
        let rest = store.analysis_daily_changes(&request, None)?;
        assert_eq!(rest.rows.len(), 3);
        assert_eq!(rest.rows.last().unwrap().delta, Some(1.));
        request.sort = "name".into();
        request.page = 0;
        let by_name = store.analysis_daily_changes(&request, None)?;
        assert_ne!(by_name.rows[0].name, page.rows[0].name);
        request.scope.data.source_id = Some(second);
        let other_source = store.analysis_daily_changes(&request, None)?;
        assert_eq!((other_source.total, other_source.counts.up), (0, 0));
        assert!(other_source.leader.is_none());

        let control = AnalysisReadControl::default();
        control.cancel();
        assert_eq!(store.analysis_daily_changes(&request, Some(&control)).unwrap_err(), AnalysisReadError::Cancelled);
        request.scope.revision -= 1;
        assert_eq!(store.analysis_daily_changes(&request, None).unwrap_err(), AnalysisReadError::StaleRevision);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_summary_csv_uses_display_order_and_distinguishes_missing_from_zero() {
    use crate::storage::{AnalysisReadControl, AnalysisReadError, DailyChangesRequest};

    let (root, folder, runtime, workspace) = daily_analysis_fixture();
    let exports = directory_at(root.path(), "summary-exports");
    runtime.execute_cached_read(Some(&workspace.workspace_token), None, |store| {
        let head = read_head(&folder)?;
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1",
            [slot], |row| row.get::<_, String>(0)).unwrap();
        let mut request: DailyChangesRequest = serde_json::from_value(json!({
            "scope":{"revision":revision,"data":{},"organizations":["Юг","Север"],
                "base":{"from":"2023-12-31","to":"2023-12-31"},
                "current":{"from":DAY,"to":DAY}},
            "metric":"amount","percent":0,"min_count":0,"min_amount":0,
            "kind":"all","search":"","sort":"delta","page":0
        })).unwrap();

        for (name, id, amount) in [
            ("Общий итог", None, 190),
            ("Подрядчик", Some(source(1)), 130),
            ("Бригада", Some(source(2)), 60),
        ] {
            request.scope.data.source_id = id;
            let path = exports.join(format!("{amount}.csv"));
            store.analysis_daily_summary_csv(&request, &path, None)?;
            let csv = fs::read_to_string(&path).unwrap();
            assert!(csv.contains(&format!(r#""Данные";"{name}""#)));
            assert!(csv.contains(&format!(r#""Ревизия";"{revision}""#)));
            assert!(csv.contains(&format!(r#""Сводка доступных данных";"{DAY}";"{DAY}""#)));
            assert!(csv.contains(r#""База сравнения";"2023-12-31";"2023-12-31""#));
            assert!(csv.contains(&format!(r#""Итого";"{amount}";"#)));
            let south = csv.lines().position(|line| line.starts_with(r#""Юг";"#)).unwrap();
            let north = csv.lines().position(|line| line.starts_with(r#""Север";"#)).unwrap();
            assert!(south < north);
            assert!(!csv.contains("9000"));
        }

        request.scope.current = serde_json::from_value(json!({
            "from":"2024-01-22","to":"2024-01-22"
        })).unwrap();
        request.scope.data.source_id = Some(source(1));
        let target = exports.join("zero.csv");
        store.analysis_daily_summary_csv(&request, &target, None)?;
        let csv = fs::read_to_string(&target).unwrap();
        assert!(csv.contains(r#""Юг";"0";"1";"0";"0";"полные периоды""#));
        assert!(csv.contains(r#""Север";"20";"5";"100";"10";"частичные данные, есть строки без суммы""#));

        request.scope.data.source_id = Some(source(2));
        let missing = exports.join("missing.csv");
        store.analysis_daily_summary_csv(&request, &missing, None)?;
        let csv = fs::read_to_string(&missing).unwrap();
        assert!(csv.contains(r#""Юг";"";"";"";"";"нет данных""#));

        let original = fs::read(&target).unwrap();
        let control = AnalysisReadControl::default();
        control.cancel();
        let stopped = exports.join("cancelled.csv");
        assert_eq!(store.analysis_daily_summary_csv(&request, &stopped, Some(&control)).unwrap_err(),
            AnalysisReadError::Cancelled);
        assert_eq!(store.analysis_daily_summary_csv(&request, &target, Some(&control)).unwrap_err(),
            AnalysisReadError::Cancelled);
        assert_eq!(fs::read(&target).unwrap(), original);
        assert!(!stopped.exists());
        request.scope.revision -= 1;
        let stale = exports.join("stale.csv");
        assert_eq!(store.analysis_daily_summary_csv(&request, &stale, None).unwrap_err(),
            AnalysisReadError::StaleRevision);
        assert!(!stale.exists());
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 5);
        assert_eq!(read_head(&folder)?, head);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_changes_csv_matches_the_source_sort_and_filters_and_checks_publication() {
    use crate::storage::{
        csv_export::{csv_record, Cell},
        AnalysisReadControl, AnalysisReadError, DailyChangesRequest, RangeQuery,
    };

    let (root, folder, runtime, workspace) = daily_analysis_fixture();
    let exports = directory_at(root.path(), "exports");
    let token = Some(workspace.workspace_token.as_str());
    let range = |from: &str, to: &str| RangeQuery { from: from.into(), to: to.into() };
    runtime.execute_cached_read(token, None, |store| {
        let head = read_head(&folder)?.unwrap();
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1",
            [slot], |r| r.get::<_, String>(0)).unwrap();
        let (first, second) = (source(1), source(2));
        let mut request: DailyChangesRequest = serde_json::from_value(json!({
            "scope":{"revision":revision,"data":{},"organizations":["Север"],
                "base":{"from":"2024-01-01","to":"2024-01-07"},
                "current":{"from":"2024-01-22","to":"2024-01-22"}},
            "metric":"amount","percent":0,"min_count":0,"min_amount":0,
            "kind":"significant","search":"Работа","sort":"delta","page":0
        })).unwrap();
        for (name, id, before, after) in [
            ("Общий итог", None, "190", "20"),
            ("Подрядчик", Some(first.clone()), "130", "20"),
            ("Бригада", Some(second), "60", ""),
        ] {
            request.scope.data.source_id = id;
            let destination = exports.join(format!("{before}.csv"));
            store.analysis_daily_changes_csv(&request, &destination, None)?;
            let csv = fs::read_to_string(&destination).unwrap();
            assert!(csv.contains(&format!("\"Данные\";\"{name}\"")));
            assert!(csv.contains(&format!("\"Работа\";\"Север\";\"{before}\";\"{after}\"")));
            assert!(csv.contains(r#""База сравнения";"2024-01-01";"2024-01-07""#));
            assert!(csv.contains(r#""Анализируемый период";"2024-01-22";"2024-01-22""#));
            assert!(!csv.contains("9000"));
            if name == "Бригада" {
                assert!(csv.contains(r#""Работа";"Север";"60";"";"";"""#));
            }
            if name == "Подрядчик" {
                assert!(csv.contains(r#""Сумма / количество";"65";"10";"-55";"#));
            }
        }

        request.scope.data.source_id = Some(first);
        request.scope.base = range(DAY, DAY);
        request.scope.current = range("2024-01-23", "2024-01-23");
        request.kind = "all".into();
        let partial = exports.join("partial.csv");
        store.analysis_daily_changes_csv(&request, &partial, None)?;
        let csv = fs::read_to_string(partial).unwrap();
        assert!(csv.contains(r#""Сумма / количество";"65";"8";"";"""#));
        assert!(csv.contains(r#""Работа";"Север";"130";"";"";"""#));
        assert!(!csv.contains("Распил"));

        request.scope.organizations = vec!["Юг".into()];
        request.scope.current = range("2024-01-22", "2024-01-22");
        let zero = exports.join("zero.csv");
        store.analysis_daily_changes_csv(&request, &zero, None)?;
        let csv = fs::read_to_string(zero).unwrap();
        assert!(csv.contains(r#""Работа";"Юг";"";"0";"";"""#));
        assert!(!csv.contains(r#""Работа";"Север""#));

        request.scope.organizations.push("Север".into());
        let changed_sample = exports.join("changed-sample.csv");
        store.analysis_daily_changes_csv(&request, &changed_sample, None)?;
        let csv = fs::read_to_string(changed_sample).unwrap();
        let average = csv.lines().find(|line| line.starts_with(r#""Сумма / количество";"65";"#)).unwrap();
        assert!(average.ends_with(r#";"";"""#));

        request.scope.organizations = vec!["Север".into()];
        request.scope.base = range("2024-01-24", "2024-01-24");
        request.scope.current = range("2024-01-25", "2024-01-25");
        request.kind = "up".into();
        request.search = "Монтаж".into();
        request.sort = "percent".into();
        let mut expected = Vec::new();
        for page in [0, 1] {
            request.page = page;
            for row in store.analysis_daily_changes(&request, None)?.rows {
                csv_record(&mut expected, &[
                    Cell::Text(&row.name), Cell::Text(&row.org), Cell::Number(row.before),
                    Cell::Number(row.after), Cell::Number(row.delta), Cell::Number(row.percent),
                ])?;
            }
        }
        let sorted = exports.join("sorted.csv");
        store.analysis_daily_changes_csv(&request, &sorted, None)?;
        let csv = fs::read_to_string(&sorted).unwrap();
        let (_, table) = csv.split_once("\"Работа\";\"Подразделение\";\"Было\";\"Стало\";\"Изменение\";\"%\"\r\n").unwrap();
        assert_eq!(table.as_bytes(), expected);
        assert_eq!(table.lines().count(), 53);
        assert!(table.starts_with(r#""Монтаж, шт""#));
        assert!(table.contains(r#""Монтаж, м""#));
        let print_control = AnalysisReadControl::default();
        let mut printed = Vec::new();
        let comparable = store.analysis_daily_changes_print(&request, &print_control, |batch| {
            for row in batch {
                csv_record(&mut printed, &[
                    Cell::Text(&row.name), Cell::Text(&row.org), Cell::Number(row.before),
                    Cell::Number(row.after), Cell::Number(row.delta), Cell::Number(row.percent),
                ])?;
            }
            Ok(())
        })?;
        assert_eq!(comparable, ["Север"]);
        assert_eq!(printed, expected);
        print_control.cancel();
        assert_eq!(store.analysis_daily_changes_print(&request, &print_control,
            |_| panic!("cancelled print sent rows")).unwrap_err(), AnalysisReadError::Cancelled);

        let bytes = fs::read(&sorted).unwrap();
        assert_eq!(&bytes[..3], b"\xef\xbb\xbf");
        assert!(store.analysis_daily_changes_csv(&request, &sorted, None).unwrap_err().to_string()
            .contains("already exists"));
        assert_eq!(fs::read(&sorted).unwrap(), bytes);

        let control = AnalysisReadControl::default();
        control.cancel();
        let stopped = exports.join("cancelled.csv");
        assert_eq!(store.analysis_daily_changes_csv(&request, &stopped, Some(&control)).unwrap_err(),
            AnalysisReadError::Cancelled);
        assert!(!stopped.exists());
        request.scope.revision -= 1;
        let stale = exports.join("stale.csv");
        assert_eq!(store.analysis_daily_changes_csv(&request, &stale, None).unwrap_err(),
            AnalysisReadError::StaleRevision);
        assert_eq!(store.analysis_daily_changes_print(&request, &AnalysisReadControl::default(),
            |_| panic!("stale print sent rows")).unwrap_err(), AnalysisReadError::StaleRevision);
        assert!(!stale.exists());
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 7);
        assert_eq!(store.revision()?, revision);
        assert_eq!(read_head(&folder)?, Some(head));
        Ok(())
    }).unwrap();
}

#[test]
fn daily_source_filter_context_keeps_bounds_calendar_and_selection_on_the_same_checkout() {
    use crate::storage::{AnalysisReadControl, AnalysisReadError, DailyFilterContextRequest,
        DailySourceRollupRequest, RangeQuery};

    let (_root, folder, runtime, previous) = daily_analysis_fixture();
    assert!(previous.daily_source_filters);
    let previous_sources = runtime.parts_import_sources(&previous.workspace_token).unwrap();
    let (first, second) = (previous_sources[0].id.clone(), previous_sources[1].id.clone());
    let label = format!("Северное подразделение — {}", "Длинное имя ".repeat(55).trim());
    let shared = runtime.rename_parts_source(
        &previous.workspace_token, previous.generation.unwrap(), &first, &label,
    ).unwrap();
    assert!(shared.daily_source_filters);
    assert_ne!(shared.workspace_token, previous.workspace_token);
    assert_eq!(runtime.execute_cached_read(Some(&previous.workspace_token), None, |_| Ok(()))
        .unwrap_err(), AnalysisReadError::WorkspaceChanged);
    let token = Some(shared.workspace_token.as_str());
    let range = |from: &str, to: &str| RangeQuery { from: from.into(), to: to.into() };

    runtime.execute(token, Access::CachedIndex, |store| {
        let revision = store.revision()?;
        for report_type in ["day", "week"] {
            store.index_unified_startup_page(
                revision, report_type.into(), None, 20, &crate::storage::ManagementJob::new(),
            )?;
        }
        store.analysis_index_settings(revision)
    }).unwrap();

    runtime.execute_cached_read(token, None, |store| {
        let before = read_head(&folder)?.unwrap();
        let revision = store.revision()?;
        let conn = store.connect()?;
        let persisted = || conn.query_row(
            "SELECT (SELECT count(*) FROM reports), (SELECT count(*) FROM daily_report_parts),
                    (SELECT sum(amount) FROM daily_report_part_rows)", [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?)),
        );
        let facts = persisted()?;
        let mut request: DailyFilterContextRequest = serde_json::from_value(json!({
            "scope":{"revision":revision,"data":{},"organizations":["Север","Юг"],
                "range":{"from":"2024-01-22","to":"2024-01-23"}},
            "search":"","page_index":0,"limit":1,
            "selected_keys":["work:Распил","group:g","work:Только недельная"]
        })).unwrap();

        let combined = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!(combined.revision, revision);
        assert_eq!(combined.data, request.scope.data);
        assert_eq!(combined.sources[0].id, first);
        assert_eq!(combined.sources[0].name, label);
        assert_eq!((combined.first_day.as_deref(), combined.last_day.as_deref()),
            (Some("2023-12-31"), Some("2024-01-25")));
        assert_eq!((combined.days[0].covered_organizations, combined.days[0].missing_organizations), (2, 0));
        assert_eq!((combined.days[1].covered_organizations, combined.days[1].missing_organizations), (1, 1));
        assert_eq!(combined.organizations[1].name, "Юг");
        assert_eq!(combined.organizations[1].covered_days, 1);

        request.scope.data.source_id = Some(first.clone());
        let only_first = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!(only_first.first_day.as_deref(), Some(DAY));
        assert!(only_first.selected.iter().any(|row| row.key == "work:Распил" && row.available));
        assert!(only_first.selected.iter().any(|row| row.key == "group:g" && row.available));
        assert_eq!(only_first.selected.len(), 2);
        assert!(only_first.candidate_count > 1);
        request.page_index = 1;
        let next = store.analysis_daily_filter_context(&request, None)?;
        assert_ne!(only_first.candidates[0].key, next.candidates[0].key);
        request.page_index = 0;
        request.search = "Распил".into();
        let search = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!(search.candidates[0].key, "work:Распил");

        request.scope.data.source_id = Some(second.clone());
        let only_second = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!((only_second.first_day.as_deref(), only_second.last_day.as_deref()), (Some(DAY), Some(DAY)));
        assert!(only_second.days.iter().all(|day| day.covered_organizations == 0 && day.missing_organizations == 2));
        assert!(only_second.organizations.iter().all(|org| org.covered_days == 0));
        assert!(only_second.candidates.is_empty());
        assert_eq!(only_second.selected.len(), 2);
        assert_eq!(only_second.selected[0].key, "work:Распил");
        assert!(only_second.selected.iter().all(|selection| !selection.available));
        assert_eq!(only_second.data.source_id, Some(second.clone()));

        request.search.clear();
        request.scope.range = range("2023-12-31", "2023-12-31");
        let unassigned_second = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!(unassigned_second.days[0].covered_organizations, 0);
        request.scope.data.source_id = Some(first.clone());
        let unassigned_first = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!(unassigned_first.days[0].covered_organizations, 0);
        request.scope.data.source_id = None;
        let unassigned_total = store.analysis_daily_filter_context(&request, None)?;
        assert_eq!(unassigned_total.days[0].covered_organizations, 1);
        request.scope.range = range("2024-01-08", "2024-01-14");
        request.scope.data.source_id = None;
        let week_only = store.analysis_daily_filter_context(&request, None)?;
        assert!(week_only.days.iter().all(|day| day.covered_organizations == 0));
        assert_eq!(week_only.candidate_count, 0);
        assert!(store.unified_calendar(revision, 2024)?.days.iter().any(|day|
            day["date"] == "2024-01-08" && day["week_reports"] == 1));
        let stored_week: i64 = conn.query_row(
            "SELECT json_extract(CAST(json AS TEXT),'$.rows[0].amount') FROM reports WHERE id='week-without-days'",
            [], |row| row.get(0),
        )?;
        assert_eq!(stored_week, 9000);

        for (id, amount) in [(None, 190.), (Some(first.clone()), 130.), (Some(second), 60.)] {
            request.scope.data.source_id = id;
            request.scope.range = range("2024-01-01", "2024-01-14");
            let rollup = DailySourceRollupRequest {
                scope: crate::storage::DailyFilterScope {
                    revision, data: request.scope.data.clone(), organizations: vec!["Север".into()],
                    range: range("2024-01-01", "2024-01-14"),
                },
                grouping: "week".into(), after: None, limit: 60,
            };
            let points = store.analysis_daily_source_rollup(&rollup, (&[], &[]), None)?.points;
            assert_eq!(points[0].available_total.amount, Some(amount));
            assert_eq!((points[1].available_reports, points[1].available_total.amount), (0, None));
        }

        // A covered report can have no rows of the preserved selected work.
        request.scope.data.source_id = only_second.data.source_id;
        let rollup = DailySourceRollupRequest {
            scope: crate::storage::DailyFilterScope {
                revision, data: request.scope.data.clone(), organizations: vec!["Север".into()],
                range: range(DAY, DAY),
            },
            grouping: "day".into(), after: None, limit: 60,
        };
        let points = store.analysis_daily_source_rollup(&rollup, (&["Распил".into()], &[]), None)?.points;
        assert_eq!(points[0].total.amount, Some(0.));
        assert_eq!(points[0].available_reports, 1);

        let control = AnalysisReadControl::default();
        control.cancel();
        assert_eq!(store.analysis_daily_filter_context(&request, Some(&control)).unwrap_err(),
            AnalysisReadError::Cancelled);
        request.scope.revision -= 1;
        assert_eq!(store.analysis_daily_filter_context(&request, None).unwrap_err(), AnalysisReadError::StaleRevision);
        assert_eq!(read_head(&folder)?, Some(before));
        assert_eq!(store.revision()?, revision);
        assert_eq!(persisted()?, facts);
        Ok(())
    }).unwrap();
}

#[test]
fn daily_source_capability_keeps_personal_and_shared_v4_on_the_legacy_daily_reader() {
    use crate::storage::{DailyFilterContextRequest, RangeQuery};

    let (root, folder, before) = fixture();
    let runtime = Runtime::new(root.path().join("legacy-reader")).unwrap();
    let personal = runtime.status().unwrap();
    runtime.execute(Some(&personal.workspace_token), Access::Write, |store| {
        store.save(json!({
            "settings":{"orgNames":["Север","Юг","Запад","Восток"],"groups":[],"catalog":[]},
            "reports":[{"id":"legacy-day","type":"day","start":"2024-01-05","end":"2024-01-05",
                "rows":[{"organization":"Север","work":"Работа","count":1,"amount":80}]}]
        }))
    }).unwrap();

    for (expected_mode, expected_amount) in [("personal", 80.), ("shared", 50.)] {
        let workspace = if expected_mode == "personal" {
            runtime.status().unwrap()
        } else {
            connect_runtime(&runtime, &folder)
        };
        assert_eq!(workspace.mode, expected_mode);
        assert!(workspace.available);
        assert!(!workspace.report_parts);
        assert!(!workspace.daily_source_filters);
        assert_eq!(serde_json::to_value(&workspace).unwrap()["daily_source_filters"], false);
        let token = Some(workspace.workspace_token.as_str());
        runtime.execute(token, Access::CachedIndex, |store| {
            let revision = store.revision()?;
            store.analysis_index_report_for_startup("legacy-day", revision)?;
            store.analysis_index_settings(revision)
        }).unwrap();
        runtime.execute_cached_read(token, None, |store| {
            let revision = store.revision()?;
            let conn = store.connect()?;
            assert_eq!(conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?, 4);
            let bounds = store.unified_period_options(revision, "day", None, None, 1, None)?;
            assert_eq!(bounds.max.as_deref(), Some("2024-01-05"));
            let range = RangeQuery { from: "2024-01-05".into(), to: "2024-01-05".into() };
            let rollup = store.with_temporary_analysis_scope(revision, "day", &["Север".into()], &[],
                |analysis, scope| analysis.analysis_daily_rollup(revision, scope, &range, "day", None, 1))?;
            assert_eq!(rollup.points[0].total.amount, Some(expected_amount));
            let request: DailyFilterContextRequest = serde_json::from_value(json!({
                "scope":{"revision":revision,"data":{},"organizations":["Север"],"range":range},
                "search":"","page_index":0,"limit":1,"selected_keys":[]
            })).unwrap();
            assert!(store.analysis_daily_filter_context(&request, None).unwrap_err().to_string()
                .contains("после активации"));
            Ok(())
        }).unwrap();
    }
    assert_eq!(read_head(&folder).unwrap(), Some(before));
}

#[test]
fn daily_source_adjacent_changes_share_scope_with_csv_and_keep_missing_pairs() {
    use crate::storage::{
        AnalysisReadControl, AnalysisReadError, ChangeQuery, DailyDataScope, RangeQuery,
        UnifiedChangeOptions,
    };
    let (root, folder, runtime, workspace) = daily_analysis_fixture_with_parts(|conn| {
        for (day, slot, amount, marker) in [
            ("2024-01-07", 1, 140., 15),
            ("2024-01-07", 2, 70., 16),
            ("2024-01-08", 1, 150., 17),
        ] {
            let id: String = conn.query_row(
                "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |row| row.get(0),
            ).map_err(err)?;
            let work = [PartRow { organization:"Север", work:"Работа", count: Some(2.), amount:Some(amount) }];
            let mut rows = work.to_vec();
            if marker == 17 {
                rows.push(PartRow { organization:"Север", work:"Новая в неполной неделе", count: Some(1.), amount:Some(1.) });
            }
            apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                day, source_id: &id, file_sha256: [marker; 32], organizations: &["Север"], rows: &rows,
            }, false)?;
        }
        let id: String = conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=1", [], |row| row.get(0),
        ).map_err(err)?;
        for (day, other_amount, marker) in [("2024-01-26", 40., 18), ("2024-01-27", 0., 19)] {
            apply_day_part(conn, read_model::revision(conn)?, &DayPart {
                day, source_id: &id, file_sha256: [marker; 32], organizations: &["Север"],
                rows: &[
                    PartRow { organization:"Север", work:"Работа", count: Some(2.), amount:Some(20.) },
                    PartRow { organization:"Север", work:"Работа", count: Some(3.), amount:None },
                    PartRow { organization:"Север", work:"Объём", count: Some(5.), amount:Some(other_amount) },
                ],
            }, false)?;
        }
        Ok(())
    });
    let token = Some(workspace.workspace_token.as_str());
    let directory = directory_at(root.path(), "adjacent-csv");
    runtime.execute_cached_read(token, None, |store| {
        let original_head = read_head(&folder)?.unwrap();
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get::<_, String>(0),
        ).unwrap();
        let (first, second) = (source(1), source(2));
        let selected_orgs = ["Север".into()];
        let group = ["Группа".into()];
        let opts = UnifiedChangeOptions {
            metrics: vec!["amount".into(), "average".into()], mode: "all".into(),
            search: "Группа".into(), direction: "all".into(), sort: "absolute-amount".into(),
        };
        let query = |method: &str, from: &str, to: &str| ChangeQuery {
            method: method.into(), from: from.into(), to: to.into(), percent:0., min_count:0., min_amount:0.,
        };
        let read = |data: &DailyDataScope, q: &ChangeQuery, grouping: &str, opts: &UnifiedChangeOptions,
                    names: &[String], after: Option<&str>, expected, control: Option<&AnalysisReadControl>| {
            let range = RangeQuery { from: q.from.clone(), to: q.to.clone() };
            store.with_daily_analysis_scope(expected, data, &selected_orgs, &[&range], (names, &[]), control,
                |analysis, scope| analysis.unified_changes_page(expected, scope, q, Some(grouping), opts, after))
        };

        for (id, name, base, current) in [
            (None, "Общий итог", 190., 210.),
            (Some(first.clone()), "Подрядчик", 130., 140.),
            (Some(second.clone()), "Бригада", 60., 70.),
        ] {
            let data = DailyDataScope { source_id: id };
            let q = query("previous", "2024-01-07", "2024-01-07");
            let page = read(&data, &q, "day", &opts, &group, None, revision, None)?;
            assert_eq!((page.first_base.as_deref(), page.last_current.as_deref()), (Some(DAY), Some("2024-01-07")));
            assert_eq!(page.total_rows, 1);
            let row = &page.rows[0];
            assert_eq!((&*row.key, &*row.org), ("group:g", "Север"));
            let amount = row.amount.as_ref().unwrap();
            assert_eq!((amount.base, amount.current, amount.delta), (base, current, current - base));
            let destination = directory.join(format!("{base}.csv"));
            let range = RangeQuery { from: q.from.clone(), to: q.to.clone() };
            store.with_daily_analysis_scope(
                revision, &data, &selected_orgs, &[&range], (&group, &[]), None,
                |analysis, scope| analysis.unified_changes_csv(revision, scope, &q, Some("day"), &opts, &destination),
            )?;
            let csv = fs::read_to_string(destination).unwrap();
            assert!(csv.contains(&format!("\"Данные\";\"{name}\"")));
            assert!(csv.contains(&format!("\"group:g\";\"Группа\";\"group\";\"Север\";\"{DAY}\";\"2024-01-07\";\"existing\";\"{base}\";\"{current}\";")));
            assert!(!csv.contains("9000"));
        }

        let second = DailyDataScope { source_id: Some(second) };
        let consecutive = query("range", "2024-01-07", "2024-01-08");
        let missing = read(&second, &consecutive, "day", &opts, &group, None, revision, None)?;
        assert_eq!(missing.total_rows, 0);
        assert_eq!(missing.summary.totals.missing_pairs, 1);
        assert!(missing.summary.totals.count.is_none() && missing.summary.totals.amount.is_none());
        assert!(missing.missing_examples[0].missing_current && !missing.missing_examples[0].missing_base);

        let absent_csv = directory.join("absent.csv");
        let range = RangeQuery { from: consecutive.from.clone(), to: consecutive.to.clone() };
        store.with_daily_analysis_scope(revision, &second, &selected_orgs, &[&range], (&group, &[]), None,
            |analysis, scope| analysis.unified_changes_csv(
                revision, scope, &consecutive, Some("day"), &opts, &absent_csv,
            ))?;
        let csv = fs::read_to_string(absent_csv).unwrap();
        assert!(csv.contains("Пар без отчётов за один или оба периода: 1."));
        assert!(!csv.contains(r#""group:g";"Группа";"group";"Север""#));

        let first = DailyDataScope { source_id: Some(first) };
        let weekly = query("range", "2024-01-01", "2024-01-14");
        let all = UnifiedChangeOptions { search: String::new(), ..opts.clone() };
        let partial = read(&first, &weekly, "week", &all, &[], None, revision, None)?;
        assert_eq!(partial.summary.totals.partial_pairs, 1);
        assert!(partial.rows.iter().all(|row| row.name != "Новая в неполной неделе"));
        let amount = partial.rows[0].amount.as_ref().unwrap();
        assert_eq!((amount.base, amount.current), (270., 150.));

        let mixed = query("previous", "2024-01-27", "2024-01-27");
        let sequential = read(&first, &mixed, "day", &opts, &group, None, revision, None)?;
        let average = &sequential.rows[0].average;
        assert_eq!((average.base, average.current, average.delta), (Some(60. / 7.), Some(20. / 7.), None));
        let captured = serde_json::from_value(json!({
            "revision":revision,"data":first,"organizations":["Север"],
            "base":{"from":"2024-01-26","to":"2024-01-26"},
            "current":{"from":"2024-01-27","to":"2024-01-27"}
        })).unwrap();
        let comparison = store.analysis_daily_comparison_window(&captured, (&group, &[]), None, 0, 50, None)?;
        assert_eq!(json!(comparison.rows[0].average), json!(average));

        let many = query("previous", "2024-01-25", "2024-01-25");
        let page = read(&first, &many, "day", &all, &[], None, revision, None)?;
        assert_eq!((page.total_rows, page.rows.len()), (53, 50));
        let cursor = page.next.as_deref().unwrap();
        assert_eq!(read(&first, &many, "day", &all, &[], Some(cursor), revision, None)?.rows.len(), 3);
        assert!(matches!(
            read(&second, &many, "day", &all, &[], Some(cursor), revision, None),
            Err(error) if error.to_string().contains("another query")
        ));
        let control = AnalysisReadControl::default();
        control.cancel();
        assert!(matches!(read(&first, &many, "day", &all, &[], None, revision, Some(&control)),
            Err(AnalysisReadError::Cancelled)));
        assert!(matches!(read(&first, &many, "day", &all, &[], None, revision - 1, None),
            Err(AnalysisReadError::StaleRevision)));
        assert_eq!(read_head(&folder)?, Some(original_head));
        Ok(())
    }).unwrap();
}

#[test]
fn daily_source_comparison_organization_ranges_match_both_scoped_windows() {
    use crate::storage::{AnalysisReadError, DailySummaryRequest, RangeQuery};

    let (_root, _folder, runtime, workspace) = daily_analysis_fixture();
    runtime.execute_cached_read(Some(&workspace.workspace_token), None, |store| {
        let revision = store.revision()?;
        let conn = store.connect()?;
        let source = |slot| conn.query_row(
            "SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get::<_, String>(0),
        ).unwrap();
        let (first, second) = (source(1), source(2));
        let mut request: DailySummaryRequest = serde_json::from_value(json!({
            "revision":revision,"data":{},"organizations":["Юг","Север"],
            "base":{"from":"2024-01-01","to":"2024-01-07"},
            "current":{"from":"2024-01-22","to":"2024-01-22"}
        })).unwrap();
        let group = ["Группа".into()];
        for (id, amount, after_amount) in [
            (None, 190., Some(20.)),
            (Some(first.clone()), 130., Some(20.)),
            (Some(second), 60., None),
        ] {
            request.data.source_id = id;
            let comparison = store.analysis_daily_comparison(&request, (&group, &[]), false, None)?;
            assert_eq!(comparison.summary.before.available_total.amount, Some(amount));
            let ranges = comparison.organization_ranges.as_ref().unwrap();
            assert_eq!(ranges.before.len(), 2);
            let north = &ranges.before[0];
            assert_eq!(north.org, "Север");
            assert_eq!(north.available_total.amount, Some(amount));
            assert_eq!(north.missing, 6);
            assert_eq!(north.total.amount, None);
            let current = &ranges.after[0];
            assert_eq!(current.available_total.amount, after_amount);
            assert_eq!(current.available_total.partial_average_quantity, after_amount.map(|_| 2.));
            assert_eq!(current.average_source_work.as_deref(), after_amount.map(|_| "Работа"));
            assert_eq!(ranges.after[1].available_total.amount, after_amount.map(|_| 0.));
            assert_eq!(ranges.after[1].missing, i64::from(after_amount.is_none()));
            assert!(comparison.summary.average.delta.is_none(), "observed organization samples differ or one side is missing");
        }
        request.data.source_id = Some(first);
        request.current = RangeQuery { from:"2024-01-23".into(),to:"2024-01-23".into() };
        request.organizations = vec!["Север".into()];
        let unmatched = store.analysis_daily_comparison(&request, (&group, &[]), false, None)?;
        assert_eq!((unmatched.summary.average.base, unmatched.summary.average.current, unmatched.summary.average.delta),
            (Some(65.), Some(8.), None));
        request.revision -= 1;
        assert_eq!(store.analysis_daily_comparison(&request, (&group, &[]), false, None).unwrap_err(),
            AnalysisReadError::StaleRevision);
        Ok(())
    }).unwrap();
}

fn prepare_management_settings(runtime: &Runtime, workspace: &WorkspaceStatus) {
    runtime.execute(Some(&workspace.workspace_token), Access::Read, |store| {
        store.management_index_settings(store.revision()?, &crate::storage::ManagementJob::new())
    }).unwrap();
}

fn stored_parts_and_reports(conn: &Connection) -> Result<Vec<Vec<rusqlite::types::Value>>, String> {
    let mut stored = Vec::new();
    for sql in [
        "SELECT * FROM reports ORDER BY id",
        "SELECT * FROM report_data_sources ORDER BY slot",
        "SELECT * FROM composed_report_days ORDER BY day",
        "SELECT * FROM daily_report_parts ORDER BY day,source_id",
        "SELECT * FROM daily_report_part_organizations ORDER BY day,source_id,organization",
        "SELECT * FROM daily_report_part_rows ORDER BY day,source_id,row_no",
        "SELECT * FROM daily_report_part_quality ORDER BY day,source_id",
    ] {
        let mut stmt = conn.prepare(sql).map_err(err)?;
        let fields = stmt.column_count();
        let rows = stmt.query_map([], |row| (0..fields).map(|i| row.get(i)).collect()).map_err(err)?;
        stored.extend(rows.collect::<Result<Vec<Vec<_>>, _>>().map_err(err)?);
    }
    Ok(stored)
}

#[test]
fn move_group_in_active_parts_changes_only_parent_and_derived_groups() {
    use crate::storage::{DailySummaryRequest, shared_runtime::ReportIndependentEdit::*};

    let (root, folder, writer, workspace) = daily_analysis_fixture();
    let token = Some(workspace.workspace_token.as_str());
    prepare_management_settings(&writer, &workspace);
    let revision = || writer.execute(token, Access::Read, |store| store.revision()).unwrap();
    let handle = |id: &str| writer.execute(token, Access::Read, |store| store.connect()?.query_row(
        "SELECT handle FROM management_groups WHERE id=?1", [id], |row| row.get::<_, i64>(0),
    ).map_err(err)).unwrap();
    writer.edit_report_independent_settings(token, revision(), CreateEmptyGroup {
        id: "parent".into(), name: "Новый родитель".into(),
    }).unwrap();
    let group = handle("g");
    let previous_revision = revision();
    writer.edit_report_independent_settings(token, previous_revision, CreateGroupUnder {
        id: "child".into(), name: "Вложенная группа".into(), parent: Some(group),
    }).unwrap();
    let (parent, child) = (handle("parent"), handle("child"));
    let current_revision = revision();
    let initial = read_head(&folder).unwrap().unwrap();
    let reader = Runtime::new(root.path().join("group-move-reader")).unwrap();
    let reader_before = connect_runtime(&reader, &folder);
    assert_eq!(reader_before.generation, Some(initial.number));

    let snapshot = |runtime: &Runtime, status: &WorkspaceStatus, moved: bool| {
        let token = Some(status.workspace_token.as_str());
        runtime.execute(token, Access::CachedIndex, |store| {
            let revision = store.revision()?;
            let job = crate::storage::ManagementJob::new();
            store.index_unified_startup_page(revision, "day".into(), None, 20, &job)?;
            store.analysis_index_settings(revision)
        }).unwrap();
        runtime.execute(token, Access::Read, |store| {
            let revision = store.revision()?;
            let conn = store.connect()?;
            let source = |slot| conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1",
                [slot], |row| row.get::<_, String>(0)).map_err(err);
            for (source_id, amount) in [(None, 190.), (Some(source(1)?), 130.), (Some(source(2)?), 60.)] {
                let request: DailySummaryRequest = serde_json::from_value(json!({
                    "revision":revision,"data":{"source_id":source_id},"organizations":["Север"],
                    "base":{"from":DAY,"to":DAY},"current":{"from":DAY,"to":DAY}
                })).unwrap();
                let summary = store.analysis_daily_summary(&request, &[], &[], None)?;
                assert_eq!(summary.base.total.amount, Some(amount));
                let grouped = store.analysis_daily_summary(&request, &["Новый родитель".into()], &[], None)?;
                assert_eq!(grouped.base.available_total.amount, Some(if moved { amount } else { 0. }));
            }
            Ok((store.load()?["settings"].clone(), stored_parts_and_reports(&conn)?))
        }).unwrap()
    };
    let (mut expected_settings, parts) = snapshot(&reader, &reader_before, false);
    let move_to = |rev, parent| writer.edit_report_independent_settings(
        token, rev, MoveGroup { group, parent: Some(parent) },
    );
    assert!(move_to(previous_revision, parent).is_err());
    assert_eq!(revision(), current_revision);
    assert_eq!(read_head(&folder).unwrap(), Some(initial));
    assert!(!writer.status().unwrap().pending);

    let moved = move_to(current_revision, parent).unwrap();
    let latest = read_head(&folder).unwrap().unwrap();
    assert_eq!((latest.format, latest.number), (Format::Parts, initial.number + 1));
    assert_eq!(move_to(current_revision, parent).unwrap_err(), "Stale storage revision; refresh the selection.");
    assert!(move_to(moved.revision, child).unwrap_err().contains("цикл"));
    assert_eq!(revision(), moved.revision);
    assert!(!writer.status().unwrap().pending);
    let received = reader.sync().unwrap();
    assert_eq!(received.generation, Some(latest.number));
    expected_settings["workGroupTreeParents"].as_array_mut().unwrap()
        .push(json!({"child":"g","parent":"parent"}));
    assert_eq!(snapshot(&reader, &received, true), (expected_settings, parts));

    let blocked = writer.execute::<()>(token, Access::Write, |_| panic!("generic writer admitted"));
    assert!(blocked.unwrap_err().contains("только для чтения"));
    assert_eq!(read_head(&folder).unwrap(), Some(latest));
}

#[test]
fn report_independent_edits_publish_without_touching_parts_or_reports() {
    use crate::storage::{DailySummaryRequest, shared_runtime::ReportIndependentEdit::*};

    fn read_data(runtime: &Runtime, token: &str) -> (Vec<Vec<rusqlite::types::Value>>, Vec<String>) {
        runtime.execute(Some(token), Access::Read, |store| {
            let conn = store.connect()?;
            let stored = stored_parts_and_reports(&conn)?;
            let revision = store.revision()?;
            let source_ids = runtime_source_ids(&conn)?;
            let group_name: String = conn.query_row(
                "SELECT name FROM management_groups WHERE id='g'", [], |r| r.get(0),
            ).map_err(err)?;
            let mut measures = Vec::new();
            for (source_id, amount, present) in [
                (None, 190., true), (Some(source_ids[0].clone()), 130., true),
                (Some(source_ids[1].clone()), 60., false),
            ] {
                let request: DailySummaryRequest = serde_json::from_value(json!({
                    "revision":revision,"data":{"source_id":source_id},"organizations":["Север"],
                    "base":{"from":DAY,"to":DAY},"current":{"from":"2024-01-22","to":"2024-01-22"}
                })).unwrap();
                let result = store.analysis_daily_summary(&request, &[], &[], None)?;
                assert_eq!(result.base.total.amount, Some(amount));
                let group = store.analysis_daily_summary(&request, &[group_name.clone()], &[], None)?;
                assert_eq!(group.base.total.amount, Some(amount));
                assert_eq!(result.current.available_reports, i64::from(present));
                assert_eq!(result.current.total.amount, None);
                if present {
                    assert_eq!(result.current.available_total.amount, Some(20.));
                    assert_eq!(result.current.available_total.partial_average_quantity, Some(2.));
                } else {
                    assert_eq!(result.current.available_total.amount, None);
                }
                measures.push(serde_json::to_string(&(result.base, result.current)).unwrap());
            }
            Ok((stored, measures))
        }).unwrap()
    }

    fn runtime_source_ids(conn: &Connection) -> Result<Vec<String>, String> {
        let mut stmt = conn.prepare("SELECT id FROM report_data_sources ORDER BY slot").map_err(err)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    let (root, folder, runtime, workspace) = daily_analysis_fixture();
    prepare_management_settings(&runtime, &workspace);
    let token = workspace.workspace_token.as_str();
    let before = read_data(&runtime, token);
    let initial = read_head(&folder).unwrap().unwrap();
    let blocker = runtime.execute::<()>(Some(token), Access::Write, |_| panic!("generic writer admitted"));
    assert!(blocker.unwrap_err().contains("только для чтения"));
    let revision = || runtime.execute(Some(token), Access::Read, |s| s.revision()).unwrap();
    assert!(runtime.edit_report_independent_settings(Some(token), revision() - 1, CreateEmptyGroup {
        id: "stale".into(), name: "Устаревшая группа".into(),
    }).is_err());
    assert!(runtime.edit_report_independent_settings(Some(token), revision(), CreateEmptyGroup {
        id: "invalid".into(), name: " ".into(),
    }).is_err());
    assert_eq!(read_head(&folder).unwrap(), Some(initial));

    runtime.edit_report_independent_settings(Some(token), revision(), CreateEmptyGroup {
        id: "new-group".into(), name: "Новая группа".into(),
    }).unwrap();
    let group = runtime.execute(Some(token), Access::Read, |store| {
        store.connect()?.query_row(
            "SELECT handle FROM management_groups WHERE id='new-group'", [], |r| r.get(0)
        ).map_err(err)
    }).unwrap();
    runtime.edit_report_independent_settings(Some(token), revision(), CreateGroupUnder {
        id: "child".into(), name: "Подгруппа".into(), parent: Some(group),
    }).unwrap();
    let existing_group = runtime.execute(Some(token), Access::Read, |store| {
        store.connect()?.query_row(
            "SELECT handle FROM management_groups WHERE id='g'", [], |r| r.get(0)
        ).map_err(err)
    }).unwrap();
    runtime.edit_report_independent_settings(Some(token), revision(), RenameGroup {
        handle: existing_group, name: "Новое имя".into(),
    }).unwrap();
    runtime.edit_report_independent_settings(Some(token), revision(), AddCatalogEntry {
        work: "Ручная услуга".into(), organization: Some("Север".into()),
    }).unwrap();

    let workbook = root.path().join("add-catalog.xlsx");
    {
        use std::io::Write;
        use zip::{write::SimpleFileOptions, ZipWriter};
        let mut zip = ZipWriter::new(File::create(&workbook).unwrap());
        for (path, xml) in [
            ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Каталог" r:id="r1"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#),
            ("xl/worksheets/sheet1.xml", r#"<worksheet><sheetData>
              <row r="1"><c r="A1" t="inlineStr"><is><t>Подразделение</t></is></c><c r="B1" t="inlineStr"><is><t>Услуга</t></is></c></row>
              <row r="2"><c r="A2" t="inlineStr"><is><t>Север</t></is></c><c r="B2" t="inlineStr"><is><t>Услуга из Excel</t></is></c></row>
              </sheetData></worksheet>"#),
        ] {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    let hash = runtime.execute(Some(token), Access::Read, |store| {
        store.unified_catalog_preview(store.revision()?, &workbook).map(|preview| preview.hash)
    }).unwrap();
    let saved = read_head(&folder).unwrap().unwrap();
    assert!(runtime.add_catalog_from_workbook(Some(token), revision(), &workbook, &hash, false).is_err());
    assert!(runtime.add_catalog_from_workbook(Some(token), revision(), &workbook, "changed", true).is_err());
    assert_eq!(read_head(&folder).unwrap(), Some(saved));
    assert_eq!(runtime.add_catalog_from_workbook(Some(token), revision(), &workbook, &hash, true).unwrap().added, 1);

    let latest = read_head(&folder).unwrap().unwrap();
    assert_eq!((latest.format, latest.number), (Format::Parts, initial.number + 5));
    assert!(snapshot_header(&mut open_regular(&path(&folder, latest.number)).unwrap(), latest.number).is_err());
    runtime.execute(Some(token), Access::CachedIndex, |store| {
        store.analysis_index_settings(store.revision()?)
    }).unwrap();
    assert_eq!(read_data(&runtime, token), before);

    let peer = Runtime::new(root.path().join("settings-peer")).unwrap();
    let peer_state = connect_runtime(&peer, &folder);
    peer.execute(Some(&peer_state.workspace_token), Access::Read, |store| {
        let settings = &store.load()?["settings"];
        let groups = settings["groups"].as_array().unwrap();
        assert!(groups.iter().any(|g| g["id"] == "new-group"));
        assert!(groups.iter().any(|g| g["id"] == "child"));
        let renamed = groups.iter().find(|g| g["id"] == "g").unwrap();
        assert_eq!(renamed["name"], "Новое имя");
        assert_eq!(renamed["works"], json!(["Работа", "Объём"]));
        let catalog = settings["catalog"].as_array().unwrap();
        for work in ["Ручная услуга", "Услуга из Excel"] {
            assert!(catalog.iter().any(|entry| entry["work"] == work));
        }
        Ok(())
    }).unwrap();
}

#[test]
fn report_independent_pending_preserves_the_winning_generation() {
    use crate::storage::shared_runtime::ReportIndependentEdit::AddCatalogEntry;
    let (root, folder, writer, workspace) = daily_analysis_fixture();
    let profile = root.path().join("settings-loser");
    let loser = Runtime::new(profile.clone()).unwrap();
    let other = connect_runtime(&loser, &folder);
    prepare_management_settings(&writer, &workspace);
    prepare_management_settings(&loser, &other);
    let before = read_head(&folder).unwrap().unwrap();
    let lock = lock_publication(&folder).unwrap();
    for (client, status, work) in [
        (&writer, &workspace, "Выигравшая услуга"),
        (&loser, &other, "Конфликтующая услуга"),
    ] {
        let token = Some(status.workspace_token.as_str());
        let revision = client.execute_cached_read(token, None, |store| Ok(store.revision()?)).unwrap();
        let error = client.edit_report_independent_settings(token, revision, AddCatalogEntry {
            work: work.into(), organization: None,
        }).unwrap_err();
        assert!(error.contains("пока не подтверждены"), "{error}");
        assert!(client.status().unwrap().pending);
    }
    assert_eq!(read_head(&folder).unwrap(), Some(before));
    drop(lock);
    assert!(writer.sync().unwrap().available);
    let winner = read_head(&folder).unwrap().unwrap();
    assert_eq!(winner.number, before.number + 1);
    drop(loser);
    let loser = Runtime::new(profile.clone()).unwrap();
    let conflict = loser.sync().unwrap();
    assert!(!conflict.available && conflict.pending);
    assert!(runtime_pending(&profile).join("working.sqlite3").exists());
    assert_eq!(read_head(&folder).unwrap(), Some(winner));
}

fn metric_json(root: &Path, id: &str, hours: f64) -> PathBuf {
    let file = root.join(format!("{id}.json"));
    fs::write(&file, json!({
        "kind":"labor", "id":id, "start":"2026-11-18", "end":"2026-11-18",
        "sourceName":format!("{id}.xlsx"), "rows":[
            {"organization":"Север","dimension":"Монтаж","values":{"hours":hours,"units":3}}
        ]
    }).to_string()).unwrap();
    file
}

#[test]
fn shared_metric_and_catalog_edits_publish_only_reviewed_metadata() {
    use crate::storage::{MetricImport, shared_runtime::ReportIndependentEdit::*};

    let (root, folder, writer, workspace) = daily_analysis_fixture();
    let token = Some(workspace.workspace_token.as_str());
    let revision = || writer.execute(token, Access::Read, |store| store.revision()).unwrap();
    prepare_management_settings(&writer, &workspace);
    for work in ["Контрольная услуга", "Другая услуга"] {
        writer.edit_report_independent_settings(token, revision(), AddCatalogEntry {
            work: work.into(), organization: Some("Север".into()),
        }).unwrap();
    }

    let (before, mut settings, handle) = writer.execute(token, Access::Read, |store| {
        let conn = store.connect()?;
        let handle: i64 = conn.query_row(
            "SELECT handle FROM management_catalog WHERE work='Контрольная услуга'",
            [], |row| row.get(0),
        ).map_err(err)?;
        Ok((stored_parts_and_reports(&conn)?, store.load()?["settings"].clone(), handle))
    }).unwrap();
    let entry = settings["catalog"].as_array_mut().unwrap().iter_mut()
        .find(|entry| entry["work"] == "Контрольная услуга").unwrap();
    entry["work"] = json!("Уточнённая услуга");
    entry["organization"] = json!("Запад");

    let initial = read_head(&folder).unwrap().unwrap();
    let edit = |handle| UpdateCatalogEntry {
        handle, work: "Уточнённая услуга".into(), organization: Some("Запад".into()),
    };
    assert!(writer.edit_report_independent_settings(token, revision() - 1, edit(handle)).is_err());
    assert!(writer.edit_report_independent_settings(token, revision(), edit(i64::MAX)).is_err());
    assert!(writer.execute::<()>(token, Access::Write, |_| panic!("generic write admitted"))
        .unwrap_err().contains("только для чтения"));

    let source = metric_json(root.path(), "reviewed", 2.);
    let json = MetricImport::Json { source: source.to_str().unwrap() };
    let workbook = root.path().join("work-hours.xlsx");
    crate::storage::metric_xlsx::tests::book(&workbook, "Часы", "8", false);
    let xlsx = |day| MetricImport::Xlsx {
        source: workbook.to_str().unwrap(), profile: "labor_simple", start: day, end: day,
    };
    let json_review = writer.preview_metric_import(token, json).unwrap();
    assert_eq!(json_review.values["hours"], Some(2.));
    assert_eq!(read_head(&folder).unwrap(), Some(initial));
    writer.edit_report_independent_settings(token, revision(), edit(handle)).unwrap();
    let edited = read_head(&folder).unwrap().unwrap();
    assert_eq!((edited.format, edited.number), (Format::Parts, initial.number + 1));
    assert!(writer.apply_metric_import(token, json, &json_review.review_token)
        .unwrap_err().contains("preview again"));

    let observer_profile = root.path().join("metric-observer");
    let observer = Runtime::new(observer_profile.clone()).unwrap();
    let observer_workspace = connect_runtime(&observer, &folder);
    let observer_token = Some(observer_workspace.workspace_token.as_str());
    let json_review = writer.preview_metric_import(token, json).unwrap();
    assert!(observer.apply_metric_import(observer_token, json, &json_review.review_token)
        .unwrap_err().contains("preview again"));
    metric_json(root.path(), "reviewed", 5.);
    assert!(writer.apply_metric_import(token, json, &json_review.review_token)
        .unwrap_err().contains("preview again"));
    metric_json(root.path(), "reviewed", 2.);
    assert_eq!(read_head(&folder).unwrap(), Some(edited));

    let xlsx_review = writer.preview_metric_import(token, xlsx("2026-11-19")).unwrap();
    assert_eq!(xlsx_review.values["hours"], Some(12.));
    assert_eq!(writer.apply_metric_import(token, json, &json_review.review_token).unwrap().row_count, 1);
    let added_json = read_head(&folder).unwrap().unwrap();
    assert_eq!(added_json.number, edited.number + 1);
    assert!(writer.apply_metric_import(token, xlsx("2026-11-19"), &xlsx_review.review_token)
        .unwrap_err().contains("preview again"));
    let xlsx_review = writer.preview_metric_import(token, xlsx("2026-11-19")).unwrap();
    assert!(writer.apply_metric_import(token, xlsx("2026-11-20"), &xlsx_review.review_token)
        .unwrap_err().contains("preview again"));
    assert_eq!(read_head(&folder).unwrap(), Some(added_json));
    assert_eq!(writer.apply_metric_import(token, xlsx("2026-11-19"), &xlsx_review.review_token).unwrap().row_count, 2);
    let final_head = read_head(&folder).unwrap().unwrap();
    assert_eq!((final_head.format, final_head.number), (Format::Parts, added_json.number + 1));
    assert!(writer.preview_metric_import(token, json).unwrap_err().contains("Report ID already exists"));
    let mut duplicate: serde_json::Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
    duplicate["id"] = json!("different-id");
    fs::write(&source, duplicate.to_string()).unwrap();
    assert!(writer.preview_metric_import(token, json).unwrap_err().contains("Overlapping period"));
    assert!(writer.apply_metric_import(token, xlsx("2026-11-19"), &xlsx_review.review_token).is_err());
    assert_eq!(read_head(&folder).unwrap(), Some(final_head));

    // Reopen the observer's profile and compare both real checkouts.
    drop(observer);
    let observer = Runtime::new(observer_profile).unwrap();
    let observer_workspace = observer.sync().unwrap();
    assert_eq!(observer_workspace.generation, Some(final_head.number));
    for (client, state) in [(&writer, &workspace), (&observer, &observer_workspace)] {
        assert_composed(client, state, 2, 190.);
        client.execute(Some(&state.workspace_token), Access::Read, |store| {
            assert_eq!(stored_parts_and_reports(&store.connect()?)?, before);
            assert_eq!(store.load()?["settings"], settings);
            let metrics = store.metric_summary("labor", "2026-11-18", "2026-11-19")?;
            assert_eq!((metrics.report_count, metrics.row_count), (2, 3));
            assert_eq!(metrics.values["hours"], Some(14.));
            assert_eq!(metrics.values["units"], Some(22.));
            Ok(())
        }).unwrap();
    }
}

#[test]
fn shared_metric_pending_cannot_replace_a_winning_generation() {
    use crate::storage::MetricImport;

    let (root, folder, writer, workspace) = daily_analysis_fixture();
    let other_profile = root.path().join("metric-loser");
    let loser = Runtime::new(other_profile.clone()).unwrap();
    let other = connect_runtime(&loser, &folder);
    let before = read_head(&folder).unwrap().unwrap();
    let lock = lock_publication(&folder).unwrap();
    for (client, state, id) in [(&writer, &workspace, "winning"), (&loser, &other, "losing")] {
        let token = Some(state.workspace_token.as_str());
        let file = metric_json(root.path(), id, 2.);
        let input = MetricImport::Json { source: file.to_str().unwrap() };
        let review = client.preview_metric_import(token, input).unwrap();
        assert!(client.apply_metric_import(token, input, &review.review_token)
            .unwrap_err().contains("пока не подтверждены"));
        assert!(client.status().unwrap().pending);
    }
    assert_eq!(read_head(&folder).unwrap(), Some(before));
    drop(lock);
    assert!(writer.sync().unwrap().available);
    let winner = read_head(&folder).unwrap().unwrap();
    assert_eq!(winner.number, before.number + 1);

    drop(loser);
    let loser = Runtime::new(other_profile.clone()).unwrap();
    let conflict = loser.sync().unwrap();
    assert!(!conflict.available && conflict.pending);
    assert!(runtime_pending(&other_profile).join("working.sqlite3").exists());
    let refreshed = loser.discard_pending(Some(&conflict.workspace_token)).unwrap();
    assert!(refreshed.available && !refreshed.pending);
    loser.execute(Some(&refreshed.workspace_token), Access::Read, |store| {
        let conn = store.connect()?;
        let id: String = conn.query_row("SELECT id FROM metric_report_docs", [], |row| row.get(0)).map_err(err)?;
        assert_eq!(id, "winning");
        let metrics = store.metric_summary("labor", "2026-11-18", "2026-11-18")?;
        assert_eq!((metrics.report_count, metrics.row_count), (1, 1));
        Ok(())
    }).unwrap();
    assert_composed(&loser, &refreshed, 2, 190.);
    assert_eq!(read_head(&folder).unwrap(), Some(winner));
}

#[test]
fn shared_metric_route_keeps_legacy_preview_and_apply() {
    use crate::storage::MetricImport;

    let (root, folder, head) = fixture();
    let writer = Runtime::new(root.path().join("legacy-metrics")).unwrap();
    let personal = writer.status().unwrap();
    let file = metric_json(root.path(), "legacy", 2.);
    let input = MetricImport::Json { source: file.to_str().unwrap() };
    let personal_token = Some(personal.workspace_token.as_str());
    let review = writer.preview_metric_import(personal_token, input).unwrap();
    writer.apply_metric_import(personal_token, input, &review.review_token).unwrap();
    assert_eq!(read_head(&folder).unwrap(), Some(head));

    let shared = connect_runtime(&writer, &folder);
    let shared_token = Some(shared.workspace_token.as_str());
    let review = writer.preview_metric_import(shared_token, input).unwrap();
    writer.apply_metric_import(shared_token, input, &review.review_token).unwrap();
    let visible = read_head(&folder).unwrap().unwrap();
    assert_eq!((visible.format, visible.number), (Format::Legacy, head.number + 1));
}

#[test]
fn report_independent_edit_also_works_in_both_legacy_modes() {
    use crate::storage::shared_runtime::ReportIndependentEdit::CreateEmptyGroup;
    let (root, folder, head) = fixture();
    let runtime = Runtime::new(root.path().join("legacy-settings")).unwrap();
    let edit = || CreateEmptyGroup { id: "new".into(), name: "Новая группа".into() };
    let personal = runtime.status().unwrap();
    prepare_management_settings(&runtime, &personal);
    let token = Some(personal.workspace_token.as_str());
    let revision = runtime.execute(token, Access::Read, |store| store.revision()).unwrap();
    runtime.edit_report_independent_settings(token, revision, edit()).unwrap();
    assert_eq!(read_head(&folder).unwrap(), Some(head));

    let shared = connect_runtime(&runtime, &folder);
    prepare_management_settings(&runtime, &shared);
    let token = Some(shared.workspace_token.as_str());
    let revision = runtime.execute(token, Access::Read, |store| store.revision()).unwrap();
    runtime.edit_report_independent_settings(token, revision, edit()).unwrap();
    let latest = read_head(&folder).unwrap().unwrap();
    assert_eq!((latest.format, latest.number), (Format::Legacy, head.number + 1));
}

#[test]
fn parts_quality_contract_survives_replacement_restart_and_rejected_copy() {
    use crate::storage::analytics::DailySourceRollupRequest;
    use crate::storage::{DailySummaryRequest, UnifiedQualityFilter, shared_runtime::PartsImportConfirmation};
    use zip::{write::SimpleFileOptions, ZipWriter};
    fn workbook(path: &Path, totals: [&str; 3], rows: &[[&str; 3]]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        zip.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
        write!(zip, "<worksheet><sheetData>").unwrap();
        let headers = ["Работа", "Количество", "Сумма"];
        for (index, row) in [&headers, &totals].into_iter().chain(rows).enumerate() {
            let rownum = index + 1;
            write!(zip, "<row r=\"{rownum}\">").unwrap();
            for (column, text) in ['A', 'B', 'C'].into_iter().zip(row) {
                if text.is_empty() { continue; }
                write!(zip, "<c r=\"{column}{rownum}\" t=\"inlineStr\"><is><t>{text}</t></is></c>").unwrap();
            }
            write!(zip, "</row>").unwrap();
        }
        write!(zip, "</sheetData></worksheet>").unwrap();
        for (name, xml) in [
            ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Отчёт" r:id="r1"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    let (root, folder, first) = fixture();
    activate_fixture(root.path(), &folder, first);
    let profile = root.path().join("quality-client");
    let mut runtime = Runtime::new(profile.clone()).unwrap();
    let active = connect_runtime(&runtime, &folder);
    let ws = active.workspace_token;
    let sources = runtime.parts_import_sources(&ws).unwrap();
    let options = manual_options(&[DAY]);
    let read = |runtime: &Runtime, ws: &str, label: &str, expected_amounts: [Option<f64>;3]| {
        let token = Some(ws);
        runtime.execute(token, Access::CachedIndex, |store| {
            let revision = store.revision()?;
            store.index_unified_startup_page(revision,"day".into(),None,20,&crate::storage::ManagementJob::new())?;
            store.analysis_index_settings(revision)
        }).unwrap();
        runtime.execute_cached_read(token, None, |store| {
            let revision=store.revision()?;
            let mut req:DailySummaryRequest=serde_json::from_value(json!({"revision":revision,"data":{},
              "organizations":["Север","Юг"],"base":{"from":DAY,"to":DAY},"current":{"from":DAY,"to":DAY}})).unwrap();
            let mut per_source=vec![];
            let mut warned_reports=vec![];
            let mut checked_source_ids=vec![];
            for (source, expected_amount) in [Some(&sources[0].id),Some(&sources[1].id),None].into_iter().zip(expected_amounts) {
                req.data.source_id=source.cloned();
                let item=store.analysis_daily_summary(&req,&[],&[],None)?.current;
                assert_eq!(item.available_total.amount,expected_amount);
                warned_reports.push(item.import_warning_reports);
                if let Some(source) = source {
                    let query: DailySourceRollupRequest = serde_json::from_value(json!({
                        "scope":{"revision":revision,"data":{"source_id":source},
                            "organizations":["Север","Юг"],"range":{"from":DAY,"to":DAY}},
                        "grouping":"day","limit":10
                    })).unwrap();
                    let day = store.analysis_daily_source_rollup(&query, (&[], &[]), None)?.points.remove(0);
                    let expected_quality = expected_amount.map(|_| if item.import_warning_reports == 0 { "reviewed" } else { "warned" });
                    assert_eq!(day.source_quality.as_deref(), expected_quality);
                    if expected_quality == Some("warned") { checked_source_ids.push(source.clone()); }
                }
                per_source.push(json!({"amount":item.available_total.amount,"available":item.available_reports,
                    "import_warning_reports":item.import_warning_reports,"invalid_reports":item.invalid_reports}));
            }
            let filter=UnifiedQualityFilter{from:Some(DAY.into()),to:Some(DAY.into()),..Default::default()};
            let all_quality=store.unified_quality_page(revision,&filter,0,50)?;
            assert_eq!(all_quality.issues.iter().map(|issue| issue["source_id"].as_str().unwrap()).collect::<Vec<_>>(),
                checked_source_ids.iter().map(String::as_str).collect::<Vec<_>>());
            let days=store.unified_calendar(revision,2024)?.days;
            let day=days.iter().find(|day|day["date"]==DAY).unwrap();
            println!("SAVED {label} calendar={day} quality={:?} sources={}",all_quality.counts,json!(per_source));
            Ok((day["day_warned"].as_bool().unwrap(),all_quality.total,warned_reports))
        }).unwrap()
    };
    let mut warnings = vec![];
    let mut previous_amounts = None;
    let mut previous_quality = None;
    for (label, index, org, total, detail, expected_mismatch, expected_amounts) in [
        ("A accepted warning", 0, "Север", "25", "20", true, [Some(20.),None,Some(20.)]),
        ("B added clean", 1, "Юг", "40", "40", false, [Some(20.),Some(40.),Some(60.)]),
        ("B replaced with warning", 1, "Юг", "55", "50", true, [Some(20.),Some(50.),Some(70.)]),
        ("A replaced clean", 0, "Север", "30", "30", false, [Some(30.),Some(50.),Some(80.)]),
    ] {
        let path=root.path().join(format!("{label}.xlsx"));
        workbook(&path,[org,"1",total],&[["Монтаж","1",detail]]);
        let id=&sources[index].id;
        let file=path.to_str().unwrap();
        let review=runtime.preview_parts_import(&ws,file,&options,id).unwrap();
        println!("PREVIEW {label} {}",serde_json::to_value(&review.quality).unwrap());
        assert_eq!(review.quality.mismatches > 0, expected_mismatch);
        assert_eq!(review.quality.rows,1);
        let expected_generation=read_head(&folder).unwrap().unwrap();
        let mut confirm=PartsImportConfirmation{replace_part:true,accept_other_source:false,accept_quality:false};
        if expected_mismatch {
            let failure=runtime.apply_parts_import(&ws,file,&options,id,&review.review_token,&confirm).err().unwrap();
            assert!(failure.contains("Подтвердите замечания к данным Excel"),"{failure}");
            assert_eq!(read_head(&folder).unwrap(),Some(expected_generation));
            if let Some(amounts) = previous_amounts {
                assert_eq!(read(&runtime,&ws,"after rejected candidate",amounts),previous_quality.clone().unwrap());
            }
            confirm.accept_quality=true;
        }
        let applied=runtime.apply_parts_import(&ws,file,&options,id,&review.review_token,&confirm).unwrap();
        assert_eq!(applied.changed_count,1);
        let state = read(&runtime,&ws,label,expected_amounts);
        let new_head = read_head(&folder).unwrap();
        let repeat = runtime.preview_parts_import(&ws,file,&options,id).unwrap();
        assert_eq!(repeat.changed_count,0);
        let repeated = runtime.apply_parts_import(&ws,file,&options,id,&repeat.review_token,&confirm).unwrap();
        assert_eq!(repeated.changed_count,0);
        assert_eq!(read_head(&folder).unwrap(),new_head);
        previous_amounts=Some(expected_amounts);
        previous_quality=Some(state.clone());
        warnings.push(state);
    }
    drop(runtime);
    runtime=Runtime::new(profile).unwrap();
    let current=runtime.status().unwrap();
    warnings.push(read(&runtime,&current.workspace_token,"restart",[Some(30.),Some(50.),Some(80.)]));
    assert_eq!(warnings,[
        (true,1,vec![1,0,1]),
        (true,1,vec![1,0,1]),
        (true,2,vec![1,1,1]),
        (true,1,vec![0,1,1]),
        (true,1,vec![0,1,1]),
    ],"saved diagnostics must follow the replaced source and survive restart");
}

#[test]
fn f32_nullable_quantity_preserves_amount_and_quality_from_actual_excel() {
    use crate::storage::{
        DailyChangesRequest, DailySummaryRequest, ImportConfirmation, ImportJob,
        shared_runtime::{PartsImportConfirmation, PartsWorkbook},
    };
    use analiz_import_core::{Limits, StageArea};
    use std::sync::atomic::AtomicBool;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn xlsx(path: &Path, rows: &[[&str; 3]]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        zip.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
        write!(zip, "<worksheet><sheetData>").unwrap();
        let heading = ["Работа", "Количество", "Сумма"];
        for (index, row) in std::iter::once(&heading).chain(rows).enumerate() {
            let n = index + 1;
            write!(zip, "<row r=\"{n}\">").unwrap();
            for (col, value) in ['A', 'B', 'C'].into_iter().zip(row) {
                if !value.is_empty() {
                    write!(zip, "<c r=\"{col}{n}\" t=\"inlineStr\"><is><t>{value}</t></is></c>").unwrap();
                }
            }
            write!(zip, "</row>").unwrap();
        }
        write!(zip, "</sheetData></worksheet>").unwrap();
        for (name, xml) in [
            ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Отчёт" r:id="r1"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    let (root, folder, first) = fixture();
    activate_fixture(root.path(), &folder, first);
    let profile = root.path().join("nullable-client");
    let runtime = Runtime::new(profile.clone()).unwrap();
    let active = connect_runtime(&runtime, &folder);
    let ws = active.workspace_token;
    let sources = runtime.parts_import_sources(&ws).unwrap();
    let first_day = "2024-01-06";
    let amount_only_day = "2024-01-07";
    let zero_day = "2024-01-08";
    let confirmation = PartsImportConfirmation { accept_quality:true, replace_part:true, accept_other_source:false };
    let replace_a = root.path().join("a-replacement.xlsx");
    xlsx(&replace_a, &[["Север","15","100"],["Монтаж","10","100"],["Монтаж","5",""]]);
    let save = |path: &Path, source: usize, date: &str| {
        let options = manual_options(&[date]);
        let source = &sources[source].id;
        let file = path.to_str().unwrap();
        let review = runtime.preview_parts_import(&ws, file, &options, source).unwrap();
        runtime.apply_parts_import(&ws, file, &options, source, &review.review_token, &confirmation).unwrap();
        review
    };
    for (file, source, date, rows) in [
        ("a.xlsx", 0, first_day, &[["Север","15",""],["Монтаж","10","100"],["Монтаж","5",""]][..]),
        ("b-first.xlsx", 1, first_day, &[["Север","0","60"],["Монтаж","","60"]][..]),
        ("b-next.xlsx", 1, amount_only_day, &[["Север","0","60"],["Монтаж","","60"]][..]),
        ("a-zero.xlsx", 0, zero_day, &[["Север","0","0"],["Монтаж","0","0"]][..]),
    ] {
        let path = root.path().join(file);
        xlsx(&path, rows);
        let review = save(&path, source, date);
        assert_eq!(review.changed_count, 1);
        if source == 1 {
            assert_eq!((review.quality.rows, review.quality.invalid, review.quality.issues), (1, 0, 1));
        }
    }
    let b_contents = |runtime: &Runtime, token: &str| runtime.execute_cached_read(Some(token), None, |store| {
        let conn = store.connect()?;
        Ok(conn.query_row("SELECT count,amount,issues,hex(content_sha256)
            FROM daily_report_part_rows JOIN daily_report_part_quality USING(day,source_id)
            JOIN daily_report_parts USING(day,source_id) WHERE day=?1 AND source_id=?2",
            [first_day, &sources[1].id], |r| Ok((r.get::<_,Option<f64>>(0)?,r.get::<_,f64>(1)?,
                r.get::<_,String>(2)?,r.get::<_,String>(3)?)))?)
    }).unwrap();
    let replace_b = root.path().join("b-replacement.xlsx");
    xlsx(&replace_b, &[["Север","00","60"],["Монтаж","","60"]]);
    let previous_b = b_contents(&runtime, &ws);
    let review = save(&replace_b, 1, first_day);
    assert_eq!((review.replacement_count,review.changed_count), (1,1));
    let b_before = b_contents(&runtime, &ws);
    assert_eq!(b_before,previous_b);
    assert_eq!((b_before.0,b_before.1), (None,60.));
    assert!(b_before.2.contains("Количество не указано: сумма учтена"));
    let review = save(&replace_a, 0, first_day);
    assert_eq!((review.replacement_count,review.changed_count), (1,1));
    assert_eq!(b_contents(&runtime, &ws), b_before);
    assert_eq!(save(&replace_a, 0, first_day).changed_count, 0);
    drop(runtime);
    let runtime = Runtime::new(profile).unwrap();
    let current = runtime.status().unwrap();
    let token = Some(current.workspace_token.as_str());
    assert_eq!(b_contents(&runtime, &current.workspace_token), b_before);
    runtime.execute(token, Access::CachedIndex, |store| {
        let revision = store.revision()?;
        store.index_unified_startup_page(revision,"day".into(),None,20,&crate::storage::ManagementJob::new())?;
        store.analysis_index_settings(revision)
    }).unwrap();
    let captured = runtime.execute_cached_read(token,None,|store| {
        let revision = store.revision()?;
        let mut result = Vec::new();
        for date in [first_day, amount_only_day, zero_day, "2024-01-09"] {
            let query: DailySummaryRequest = serde_json::from_value(json!({"revision":revision,"data":{},
                "organizations":["Север"],"base":{"from":date,"to":date},"current":{"from":date,"to":date}})).unwrap();
            let summary = store.analysis_daily_summary(&query,&[],&[],None)?.current;
            assert_eq!(summary.quantity_missing_rows, date==first_day || date==amount_only_day);
            let request: DailyChangesRequest = serde_json::from_value(json!({
                "scope":{"revision":revision,"data":{},"organizations":["Север"],
                "base":{"from":date,"to":date},"current":{"from":date,"to":date}},
                "metric":"amount","percent":0,"min_count":0,"min_amount":0,
                "kind":"all","search":"","sort":"delta","page":0
            })).unwrap();
            let csv = root.path().join(format!("{date}.csv"));
            store.analysis_daily_summary_csv(&request, &csv, None)?;
            let csv = fs::read_to_string(csv).unwrap();
            for expected in match date {
                d if d==first_day => vec![r#""Итого";"160";"15";"100";"10,666666666666666";"По доступным данным""#,
                    r#""Север";"160";"15";"100";"10";"частичные данные, есть строки без количества и без суммы""#],
                d if d==amount_only_day => vec![r#""Итого";"60";"";"100";""#],
                d if d==zero_day => vec![r#""Итого";"0";"0";"";""#],
                _ => vec![r#""Итого";"";"";"";""#],
            } {
                assert!(csv.contains(expected), "{date}: {expected}\n{csv}");
            }

            let output = (summary.report_rows,summary.priced_rows,summary.available_total.count,
                summary.available_total.amount,summary.available_total.average);
            println!("saved {date} = {output:?}");
            result.push(output);
        }
        Ok(result)
    }).unwrap();
    assert_eq!(captured, [(3,2,Some(15.),Some(160.),Some(10.)), (1,1,None,Some(60.),None),
                         (1,1,Some(0.),Some(0.),None), (0,0,None,None,None)]);

    // The personal switch owns selecting a verified candidate. Exercise the
    // ordinary importer independently against a copy with that same schema.
    let old = Storage::new(root.path().join("personal-v4")).unwrap();
    let old_revision = old.revision().unwrap();
    let mut private_v6 = Storage::new(root.path().join("personal-v6")).unwrap();
    Storage::prepare_report_parts_v6_copy(&old.db_path(), &private_v6.db_path()).unwrap();
    private_v6.parts_checkout = true;
    assert!(!old.supports_nullable_daily_quantity().unwrap());
    assert!(private_v6.supports_nullable_daily_quantity().unwrap());
    let legacy_opener = Storage::new(root.path().join("personal-v6")).unwrap();
    assert!(legacy_opener.revision().unwrap_err().contains("новее поддерживаемой"));
    let area = StageArea::open(root.path().join("personal-stages")).unwrap();
    let cancel = AtomicBool::new(false);
    let source = root.path().join("b-next.xlsx");
    let PartsWorkbook::Legacy { options } = manual_options(&[amount_only_day]) else { unreachable!() };
    let mut stage = area.ingest(&source, Limits::default(), &cancel, |_|{}).unwrap();
    stage.retain_amount_without_quantity();
    stage.convert_legacy(&options, &cancel, |_|{}).unwrap();
    let prepared = stage.prepare(&cancel, |_|{}).unwrap();
    let preview = private_v6.preview_import(&prepared).unwrap();
    let report = prepared.next_report(0).unwrap().unwrap();
    let rows = prepared.rows(&report, 0).unwrap();
    assert_eq!((rows.len(),rows[0].count,rows[0].amount),(1,None,Some(60.)));

    // This handle still represents a shared parts checkout. The personal
    // startup stack must grant a separate writable v6 handle before Apply.
    let rejected = private_v6.apply_import(&prepared, &preview,
        ImportConfirmation { accept_quality:true,..Default::default() }, &ImportJob::new(), |_|{}).unwrap_err();
    assert!(rejected.contains("с указанием источника"));
    assert_eq!(private_v6.revision().unwrap(),old_revision);
    assert_eq!(old.revision().unwrap(),old_revision);
}

fn legacy_replacement_fixture(linked: bool, incomplete: bool) -> (tempfile::TempDir, PathBuf, Runtime, WorkspaceStatus) {
    let root = tempfile::tempdir().unwrap();
    let folder = directory_at(root.path(), "replacement-share");
    let seed = Checkout::open(&folder, &directory_at(root.path(), "replacement-seed")).unwrap();
    let day = |id: &str, day: &str| json!({"id":id,"type":"day","start":day,"end":day,
        "rows":[{"organization":"СМУ16","work":"Работа","count":1,"amount":160}]});
    let mut reports = vec![day("legacy-day", DAY)];
    if incomplete {
        reports[0]["rows"].as_array_mut().unwrap()
            .push(json!({"organization":"СМУ16","work":"Без суммы","count":1,"amount":null}));
    }
    if linked {
        reports[0]["sourceIssues"] = json!([{"kind":"mismatch","reason":"Замечание соседнего дня"}]);
        let mut next = day("adjacent", "2024-01-07");
        next["sourceDiagnosticsReport"] = json!("legacy-day");
        reports.push(next);
    }
    seed.storage.save(json!({
        "settings":{"orgNames":analiz_import_core::WideOptions::default().organizations,"groups":[],"catalog":[]},
        "reports":reports
    })).unwrap();
    if linked {
        seed.storage.connect().unwrap().execute(
            "INSERT INTO report_source_diagnostic_links VALUES('adjacent','legacy-day')", [],
        ).unwrap();
    }
    seed.commit().unwrap();
    let first = read_head(&folder).unwrap().unwrap();
    activate_fixture(root.path(), &folder, first);
    let runtime = Runtime::new(root.path().join("replacement-client")).unwrap();
    let active = connect_runtime(&runtime, &folder);
    (root, folder, runtime, active)
}

fn legacy_replacement_confirmation() -> crate::storage::shared_runtime::PartsImportConfirmation {
    crate::storage::shared_runtime::PartsImportConfirmation {
        replace_part: false, accept_other_source: false, accept_quality: true,
    }
}

#[test]
fn legacy_replacement_without_backup_requires_review_and_keeps_one_active_day() {
    use crate::storage::shared_runtime::LegacyReplacementChoice::WithoutBackup;
    let (root, folder, runtime, active) = legacy_replacement_fixture(false, true);
    let ws = &active.workspace_token;
    let sources = runtime.parts_import_sources(ws).unwrap();
    let a = root.path().join("replacement-a.xlsx");
    manual_workbook(&a, "СМУ16", &[("Работа", Some(100))]);
    let mut options = manual_options(&[DAY]);
    if let crate::storage::shared_runtime::PartsWorkbook::Legacy { options } = &mut options {
        options.organizations = analiz_import_core::WideOptions::default().organizations;
    }
    let file = a.to_str().unwrap();
    let before = read_head(&folder).unwrap();
    let revision = runtime.execute(Some(ws), Access::Read, |store| store.revision()).unwrap();
    assert!(runtime.preview_parts_import(ws, file, &options, &sources[0].id).err().unwrap().contains("без источника"));
    let review = runtime.preview_legacy_replacement(ws, file, &options, &sources[0].id).unwrap();
    let legacy = review.legacy_replacement.unwrap();
    assert_eq!((legacy.report_id.as_str(), legacy.day.as_str(), legacy.previous_amount, legacy.active_amount),
        ("legacy-day", DAY, None, Some(100.)));
    assert_eq!(review.legacy_previous_incomplete_amount.as_ref().unwrap().known_amount, Some(160.));
    assert!(review.sample_days[0].combined_incomplete_amount.is_none());
    assert_eq!(legacy.missing_source, sources[1].name);

    let unknown = root.path().join("replacement-unknown.xlsx");
    manual_workbook(&unknown, "СМУ16", &[("Работа", None)]);
    let incomplete = runtime.preview_legacy_replacement(ws, unknown.to_str().unwrap(), &options, &sources[0].id).unwrap();
    assert_eq!(incomplete.legacy_replacement.as_ref().unwrap().active_amount, None);
    assert!(incomplete.sample_days[0].combined_incomplete_amount.as_ref().unwrap().known_amount.is_none());
    assert_eq!(read_head(&folder).unwrap(), before);
    assert_eq!(runtime.execute(Some(ws), Access::Read, |store| store.revision()).unwrap(), revision);
    let confirmation = legacy_replacement_confirmation();
    assert!(runtime.apply_parts_import(ws, file, &options, &sources[0].id, &review.review_token, &confirmation).is_err());
    assert_eq!(read_head(&folder).unwrap(), before);

    runtime.execute(Some(ws), Access::Read, |store| {
        store.connect()?.execute_batch("CREATE TRIGGER fail_replacement BEFORE INSERT ON daily_report_parts
            BEGIN SELECT RAISE(ABORT,'replacement fault'); END;").map_err(err)
    }).unwrap();
    let apply = || runtime.apply_legacy_replacement(ws, file, &options, &sources[0].id,
        &review.review_token, &confirmation, &WithoutBackup);
    let original_workbook = fs::read(file).unwrap();
    manual_workbook(Path::new(file), "СМУ16", &[("Работа", Some(101))]);
    assert!(apply().err().unwrap().contains("Повторите предпросмотр"));
    assert_eq!(read_head(&folder).unwrap(), before);
    fs::write(file, original_workbook).unwrap();
    assert!(apply().err().unwrap().contains("replacement fault"));
    assert_eq!(read_head(&folder).unwrap(), before);
    runtime.execute(Some(ws), Access::Read, |store| {
        let db = store.connect()?;
        assert_eq!(legacy_amount(&db), 160);
        db.execute_batch("DROP TRIGGER fail_replacement").map_err(err)
    }).unwrap();
    let private_root = root.path().join("replacement-client");
    let paths_before: std::collections::BTreeSet<_> = fs::read_dir(&private_root).unwrap()
        .map(|entry| entry.unwrap().file_name()).collect();
    apply().unwrap();
    let new = read_head(&folder).unwrap();
    assert_eq!(new.unwrap().number, before.unwrap().number+1);
    assert!(apply().is_err());
    assert_eq!(read_head(&folder).unwrap(), new);
    assert_eq!(fs::read_dir(&private_root).unwrap().map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>(), paths_before);
    assert_composed(&runtime, &runtime.status().unwrap(), 1, 100.);

    let b = root.path().join("replacement-b.xlsx");
    manual_workbook(&b, "СМУ16", &[("Работа", Some(60))]);
    let b = b.to_str().unwrap();
    let next = runtime.preview_parts_import(ws, b, &options, &sources[1].id).unwrap();
    runtime.apply_parts_import(ws, b, &options, &sources[1].id, &next.review_token, &confirmation).unwrap();
    assert_composed(&runtime, &runtime.status().unwrap(), 2, 160.);
}

#[test]
fn legacy_replacement_wide_backup_must_survive_until_publication() {
    use crate::storage::shared_runtime::{LegacyReplacementChoice::WithBackup, PartsWorkbook};
    let (root, folder, runtime, active) = legacy_replacement_fixture(false, false);
    let ws = &active.workspace_token;
    let a = runtime.parts_import_sources(ws).unwrap().remove(0).id;
    let file = root.path().join("replacement-wide.xlsx");
    crate::storage::import_wide_apply_tests::fixture_at(&file, 1, false, false, false, DAY, "Работа");
    let file = file.to_str().unwrap();
    let options = PartsWorkbook::Wide { options: Default::default() };
    let review = runtime.preview_legacy_replacement(ws, file, &options, &a).unwrap();
    let backup = root.path().join("before-replacement.sqlite3");
    let choice = WithBackup { destination: backup.to_str().unwrap().into() };
    let apply = |runtime: &Runtime, ws: &str, review_token: &str| runtime.apply_legacy_replacement(
        ws, file, &options, &a, review_token, &legacy_replacement_confirmation(), &choice);
    let before = read_head(&folder).unwrap();
    fs::write(&backup, b"not a backup").unwrap();
    assert!(apply(&runtime, ws, &review.review_token).is_err());
    assert_eq!(fs::read(&backup).unwrap(), b"not a backup");
    assert_eq!(read_head(&folder).unwrap(), before);
    fs::remove_file(&backup).unwrap();

    let peer = Runtime::new(root.path().join("replacement-peer")).unwrap();
    let peer_state = connect_runtime(&peer, &folder);
    peer.rename_parts_source(&peer_state.workspace_token, peer_state.generation.unwrap(), &a, "Подрядчик").unwrap();
    let winner = read_head(&folder).unwrap();
    assert!(apply(&runtime, ws, &review.review_token).is_err());
    assert!(!backup.exists());
    assert_eq!(read_head(&folder).unwrap(), winner);
    let active = runtime.status().unwrap();
    let ws = &active.workspace_token;
    let review = runtime.preview_legacy_replacement(ws, file, &options, &a).unwrap();

    let lock = lock_publication(&folder).unwrap();
    assert!(apply(&runtime, ws, &review.review_token).is_err());
    assert!(runtime.status().unwrap().pending);
    assert_eq!(read_head(&folder).unwrap(), winner);
    let reserved = Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(legacy_amount(&reserved), 160);
    drop(reserved);
    drop(lock);
    let moved = root.path().join("moved-replacement.sqlite3");
    fs::rename(&backup, &moved).unwrap();
    drop(runtime);
    let restarted = Runtime::new(root.path().join("replacement-client")).unwrap();
    assert!(restarted.sync().unwrap().pending);
    assert_eq!(read_head(&folder).unwrap(), winner);
    fs::write(&backup, b"changed since review").unwrap();
    assert!(restarted.sync().unwrap().pending);
    assert_eq!(read_head(&folder).unwrap(), winner);
    fs::remove_file(&backup).unwrap();
    fs::rename(&moved, &backup).unwrap();
    let after = restarted.sync().unwrap();
    assert!(!after.pending);
    assert_composed(&restarted, &after, 1, 2.);
    assert_eq!(legacy_amount(&Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()), 160);
}

#[test]
fn legacy_replacement_cannot_remove_a_surviving_diagnostics_anchor() {
    let (root, folder, runtime, active) = legacy_replacement_fixture(true, false);
    let ws = &active.workspace_token;
    let a = runtime.parts_import_sources(ws).unwrap().remove(0).id;
    let file = root.path().join("anchored-wide.xlsx");
    crate::storage::import_wide_apply_tests::fixture_at(&file, 1, false, false, false, DAY, "Работа");
    let options = crate::storage::shared_runtime::PartsWorkbook::Wide { options: Default::default() };
    let before = read_head(&folder).unwrap();
    assert!(runtime.preview_legacy_replacement(ws, file.to_str().unwrap(), &options, &a)
        .err().unwrap().contains("связан с общими замечаниями"));
    assert_eq!(read_head(&folder).unwrap(), before);
    runtime.execute(Some(ws), Access::Read, |store| {
        let db = store.connect()?;
        assert_eq!(legacy_amount(&db), 160);
        assert_eq!(db.query_row("SELECT anchor_id FROM report_source_diagnostic_links WHERE report_id='adjacent'",
            [], |r| r.get::<_, String>(0)).map_err(err)?, "legacy-day");
        assert_eq!(db.query_row("SELECT json_extract(CAST(json AS TEXT),'$.sourceIssues[0].reason') FROM reports WHERE id='legacy-day'",
            [], |r| r.get::<_, String>(0)).map_err(err)?, "Замечание соседнего дня");
        Ok(())
    }).unwrap();
}

#[test]
fn shared_group_members_baseline_blocks_the_user_save() {
    let (_root, folder, runtime, workspace) = daily_analysis_fixture();
    prepare_management_settings(&runtime, &workspace);
    let token = Some(workspace.workspace_token.as_str());
    let (revision, handle) = runtime.execute(token, Access::Read, |store| {
        let handle = store.connect()?.query_row("SELECT handle FROM management_groups WHERE id='g'", [], |row| row.get(0)).map_err(err)?;
        Ok((store.revision()?, handle))
    }).unwrap();
    let before = read_head(&folder).unwrap();
    let error = runtime.execute(token, Access::Write, |store| {
        store.unified_save_group(revision, Some(handle), "g", "Группа", &["Объём".into()])
    }).unwrap_err();
    println!("legacy group save on ANALIZ04: {error}");
    assert!(error.contains("только для чтения"));
    assert_eq!(read_head(&folder).unwrap(), before);
}

#[test]
fn shared_group_members_publish_narrowly_and_refuse_pruning() {
    use crate::storage::shared_runtime::ReportIndependentEdit::*;
    let (root, folder, runtime, workspace) = daily_analysis_fixture_with_parts(|conn| {
        for (slot, count, amount, work, issues) in [
            (1, Some(15.), 130., "Работа", None),
            (2, None, 60., "Объём", Some(r#"[{"kind":"mismatch","reason":"Тестовое замечание источника B"}]"#)),
        ] {
            let id: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=?1", [slot], |r| r.get(0)).map_err(err)?;
            let part = DayPart { day: DAY, source_id: &id, file_sha256: [slot; 32], organizations: &["Север"], rows: &[] };
            report_parts::apply_day_part_with_rows(conn, read_model::revision(conn)?, &part, true,
                issues, None, |visit| visit(PartRow { organization: "Север", work, count, amount: Some(amount) }))?;
        }
        Ok(())
    });
    let token = Some(workspace.workspace_token.as_str());
    prepare_management_settings(&runtime, &workspace);
    let revision = || runtime.execute(token, Access::Read, |store| store.revision()).unwrap();
    let handle = |id: &str| runtime.execute(token, Access::Read, |store| store.connect()?.query_row(
        "SELECT handle FROM management_groups WHERE id=?1", [id], |r| r.get::<_, i64>(0),
    ).map_err(err)).unwrap();
    let read = |client: &Runtime, token: Option<&str>| client.execute(token, Access::Read, |store| {
        let conn = store.connect()?;
        let quality: String = conn.query_row(
            "SELECT issues FROM daily_report_part_quality WHERE day=?1", [DAY], |r| r.get(0),
        ).map_err(err)?;
        Ok((store.load()?["settings"].clone(), stored_parts_and_reports(&conn)?, quality))
    }).unwrap();
    let save = |client: &Runtime, token: Option<&str>, rev, group, id: &str, name: &str, works: &[&str]|
        client.edit_report_independent_settings(token, rev, SaveGroupMembers {
            handle: group, id: id.into(), name: name.into(), works: works.iter().map(|work| (*work).into()).collect(),
        });

    runtime.edit_report_independent_settings(token, revision(), CreateEmptyGroup {
        id: "donor".into(), name: "Группа-источник".into(),
    }).unwrap();
    save(&runtime, token, revision(), handle("donor"), "donor", "Группа-источник", &["Распил"]).unwrap();
    runtime.edit_report_independent_settings(token, revision(), AddCatalogEntry {
        work: "Услуга из справочника".into(), organization: Some("Север".into()),
    }).unwrap();
    let group = handle("g");
    let before = read(&runtime, token);
    let published = read_head(&folder).unwrap();
    let rev = revision();
    assert!(save(&runtime, Some("stale"), rev, group, "g", "Группа", &["Работа"]).unwrap_err().contains("Выбранная база изменилась"));
    assert!(save(&runtime, token, rev-1, group, "g", "Группа", &["Работа"]).unwrap_err().contains("Stale storage revision"));
    assert!(save(&runtime, token, rev, group, "g", "Группа", &["Работа", "Распил"]).unwrap_err().contains("удалению другой группы"));
    assert_eq!(revision(), rev);
    assert_eq!(read_head(&folder).unwrap(), published);
    assert_eq!(read(&runtime, token), before);
    assert!(!runtime.status().unwrap().pending);

    save(&runtime, token, rev, group, "g", "Группа", &["Работа", "Услуга из справочника"]).unwrap();
    assert_eq!(read_head(&folder).unwrap().unwrap().number, published.unwrap().number + 1);
    let (mut settings, reports, quality) = before;
    let groups = settings["groups"].as_array_mut().unwrap();
    groups.iter_mut().find(|item| item["id"] == "g").unwrap()["works"] = json!(["Работа", "Услуга из справочника"]);
    assert_eq!(read(&runtime, token), (settings, reports, quality));

    runtime.edit_report_independent_settings(token, revision(), CreateGroupUnder {
        id: "child".into(), name: "Подгруппа".into(), parent: Some(group),
    }).unwrap();
    let child = handle("child");
    let before = read(&runtime, token);
    let published = read_head(&folder).unwrap();
    save(&runtime, token, revision(), child, "child", "Подгруппа", &["Объём"]).unwrap();
    let after = read_head(&folder).unwrap();
    assert_eq!(after.as_ref().unwrap().number, published.unwrap().number + 1);
    let (mut settings, reports, quality) = before;
    settings["groups"].as_array_mut().unwrap().iter_mut().find(|item| item["id"] == "child").unwrap()["works"] = json!(["Объём"]);
    assert_eq!(read(&runtime, token), (settings.clone(), reports.clone(), quality.clone()));
    assert!(quality.contains("Тестовое замечание источника B"));
    let current = revision();
    let assign = || AssignWorks { works: vec!["Объём".into()], group: Some(group) };
    let unassign = || AssignWorks { works: vec!["Объём".into()], group: None };
    // A group with a parent link can exist without members. This keeps it
    // present when moving the last work, and preserves every unrelated group.
    let edited = runtime.edit_report_independent_settings(token, current, assign()).unwrap();
    assert!(runtime.edit_report_independent_settings(token, current, unassign()).is_err());
    assert_eq!(read_head(&folder).unwrap().unwrap().number, after.as_ref().unwrap().number + 1);
    let mut expected = (settings, reports, quality);
    let groups = expected.0["groups"].as_array_mut().unwrap();
    groups.iter_mut().find(|item| item["id"] == "child").unwrap()["works"] = json!([]);
    groups.iter_mut().find(|item| item["id"] == "g").unwrap()["works"] = json!(["Работа", "Услуга из справочника", "Объём"]);
    assert_eq!(read(&runtime, token), expected);
    let after = read_head(&folder).unwrap();

    let peer = Runtime::new(root.path().join("group-members-peer")).unwrap();
    let observer = connect_runtime(&peer, &folder);
    assert_eq!(read(&peer, Some(&observer.workspace_token)), expected);
    peer.execute(Some(&observer.workspace_token), Access::CachedIndex, |store| {
        let revision = store.revision()?;
        store.index_unified_startup_page(revision, "day".into(), None, 20, &crate::storage::ManagementJob::new())?;
        store.analysis_index_settings(revision)
    }).unwrap();
    peer.execute(Some(&observer.workspace_token), Access::Read, |store| {
        let query = serde_json::from_value(json!({
            "revision":store.revision()?,"data":{},"organizations":["Север"],
            "base":{"from":DAY,"to":DAY},"current":{"from":DAY,"to":DAY}
        })).unwrap();
        let total = store.analysis_daily_summary(&query, &[], &[], None).map_err(String::from)?.current.available_total;
        assert_eq!((total.amount, total.count), (Some(190.), Some(15.)));
        Ok(())
    }).unwrap();

    let lock = lock_publication(&folder).unwrap();
    assert!(save(&runtime, token, edited.revision, child, "child", "Подгруппа", &[])
        .unwrap_err().contains("пока не подтверждены"));
    assert!(runtime.status().unwrap().pending);
    assert_eq!(read_head(&folder).unwrap(), after);
    assert_eq!(read(&peer, Some(&observer.workspace_token)), expected);
    drop(lock);
    let pending = runtime.status().unwrap();
    let restored = runtime.discard_pending(Some(&pending.workspace_token)).unwrap();
    assert!(restored.available && !restored.pending);
    assert_eq!(read_head(&folder).unwrap(), after);
    assert_eq!(read(&runtime, Some(&restored.workspace_token)), expected);

    let peer_token = Some(observer.workspace_token.as_str());
    prepare_management_settings(&peer, &observer);
    let (peer_revision, peer_child) = peer.execute(peer_token, Access::Read, |store| {
        let handle = store.connect()?.query_row("SELECT handle FROM management_groups WHERE id='child'",
            [], |r| r.get(0)).map_err(err)?;
        Ok((store.revision()?, handle))
    }).unwrap();
    peer.edit_report_independent_settings(peer_token, peer_revision, RenameGroup {
        handle: peer_child, name: "Обновлена вторым клиентом".into(),
    }).unwrap();
    let winner = read_head(&folder).unwrap();
    assert!(save(&runtime, Some(&restored.workspace_token), edited.revision, child, "child", "Подгруппа", &[])
        .unwrap_err().contains("Общая база обновилась"));
    assert_eq!(read_head(&folder).unwrap(), winner);
}

#[test]
fn shared_ab_organization_rename_publishes_one_verified_generation() {
    let (root, folder, runtime, status) = daily_analysis_fixture_with_parts(|conn| {
        let b: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=2", [], |r| r.get(0)).map_err(err)?;
        let part = DayPart { day: DAY, source_id: &b, file_sha256: [2; 32], organizations: &["Север", "Юг"], rows: &[] };
        report_parts::apply_day_part_with_rows(conn, read_model::revision(conn)?, &part, true,
            Some(r#"[{"kind":"missing","reason":"В B нет количества","organization":"Север","source_row":18}]"#), None,
            |visit| visit(PartRow { organization:"Север", work:"Работа", count:None, amount:Some(60.) }))?;
        let a: String = conn.query_row("SELECT id FROM report_data_sources WHERE slot=1", [], |r| r.get(0)).map_err(err)?;
        apply_day_part(conn, read_model::revision(conn)?, &DayPart {
            day: DAY, source_id: &a, file_sha256: [1; 32], organizations: &["Север", "Юг"],
            rows: &[PartRow { organization:"Север", work:"Работа", count:Some(15.), amount:Some(130.) }],
        }, true)?;
        Ok(())
    });
    let lease = crate::storage::AppRestoreLock::acquire(&directory_at(root.path(), "local-profile")).unwrap();
    let peer = Runtime::new(root.path().join("peer-rename")).unwrap();
    let peer_before = connect_runtime(&peer, &folder);
    let token = Some(status.workspace_token.as_str());
    let identity = |c: &Connection| c.query_row(
        "SELECT json_array((SELECT report_id FROM composed_report_days WHERE day=?1),
          (SELECT json_group_array(id) FROM (SELECT id FROM report_data_sources ORDER BY slot)),
          (SELECT json_group_array(hex(file_sha256)) FROM (SELECT file_sha256 FROM daily_report_parts ORDER BY day,source_id)))",
        [DAY], |r| r.get::<_, String>(0)).map_err(err);
    let (revision, original, original_identity) = runtime.execute(token, Access::Read, |store| {
        let c = store.connect()?;
        Ok((store.revision()?, stored_parts_and_reports(&c)?, identity(&c)?))
    }).unwrap();
    let head = read_head(&folder).unwrap().unwrap();
    let names = ["Юг".into(), "Север".into(), "Запад".into(), "Восток".into()];
    let reserved = root.path().canonicalize().unwrap().join("before-rename.sqlite3");
    let run = |expected, names: &[String], backup: &Path| {
        runtime.rename_organizations(&lease, token, expected, names, backup, &crate::storage::ManagementJob::new())
    };
    assert!(run(revision - 1, &names, &reserved).is_err());
    assert!(run(revision, &["Юг".into(), "юг".into(), "Запад".into(), "Восток".into()], &reserved).is_err());
    assert!(!reserved.exists());
    assert_eq!(read_head(&folder).unwrap(), Some(head));

    let receipt = run(revision, &names, &reserved).unwrap();
    let published = read_head(&folder).unwrap().unwrap();
    assert_eq!(published.number, head.number + 1);
    assert_eq!(published.format, head.format);
    let backup_bytes = fs::read(&reserved).unwrap();
    let backup = Connection::open_with_flags(&reserved, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(read_model::revision(&backup).unwrap(), revision);
    assert_eq!(stored_parts_and_reports(&backup).unwrap(), original);
    drop(backup);
    let peer_after = peer.sync().unwrap();
    assert_ne!(peer_before.workspace_token, peer_after.workspace_token);
    assert_eq!(peer_after.generation, Some(published.number));
    peer.execute(Some(&peer_after.workspace_token), Access::Read, |store| {
        let c = store.connect()?;
        validate_parts(&c)?;
        assert_eq!(store.revision()?, receipt.revision);
        assert_eq!(identity(&c)?, original_identity);
        let report: String = c.query_row(
            "SELECT CAST(json AS TEXT) FROM reports WHERE id='legacy-week'", [], |r| r.get(0)).map_err(err)?;
        assert_eq!(serde_json::from_str::<serde_json::Value>(&report).map_err(err)?["rows"][0]["organization"], "Юг");
        let metrics: (f64, f64, i64) = c.query_row(
            "SELECT SUM(amount),SUM(count),COUNT(*)-COUNT(count) FROM daily_report_part_rows WHERE day=?1 AND organization='Юг'",
            [DAY], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(err)?;
        assert_eq!(metrics, (190., 15., 1));
        for (slot, count, amount) in [(1, Some(15.), 130.), (2, None, 60.)] {
            let hash: Vec<u8> = c.query_row(
                "SELECT p.content_sha256 FROM daily_report_parts p JOIN report_data_sources s ON s.id=p.source_id
                 WHERE p.day=?1 AND s.slot=?2",
                rusqlite::params![DAY,slot], |r| r.get(0)).map_err(err)?;
            let payload = serde_json::to_vec(&(["Север","Юг"], [
                PartRow { organization: "Юг", work: "Работа", count, amount: Some(amount) }
            ])).map_err(err)?;
            assert_eq!(hash.as_slice(), Sha256::digest(payload).as_slice());
        }
        let issues: String = c.query_row(
            "SELECT issues FROM daily_report_part_quality WHERE day=?1", [DAY], |r| r.get(0)).map_err(err)?;
        let issue = &serde_json::from_str::<serde_json::Value>(&issues).map_err(err)?[0];
        assert_eq!(issue["reason"], "В B нет количества");
        assert_eq!(issue["organization"], "Юг");
        assert_eq!(issue["source_row"], 18);
        Ok(())
    }).unwrap();

    let next_backup = reserved.with_file_name("before-second-rename.sqlite3");
    let active = runtime.status().unwrap();
    let lock = lock_publication(&folder).unwrap();
    let other_names = ["Север".into(), "Юг".into(), "Запад".into(), "Восток".into()];
    let job = crate::storage::ManagementJob::new();
    assert!(runtime.rename_organizations(&lease, Some(&active.workspace_token), receipt.revision, &other_names, &next_backup, &job).is_err());
    assert!(runtime.status().unwrap().pending);
    let refused_backup = reserved.with_file_name("refused-pending.sqlite3");
    let pending = runtime.status().unwrap();
    assert!(runtime.rename_organizations(&lease, Some(&pending.workspace_token), receipt.revision, &other_names, &refused_backup, &job)
        .unwrap_err().contains("Публикация не подтверждена"));
    assert!(!refused_backup.exists());
    assert_eq!(read_head(&folder).unwrap(), Some(published));
    assert_eq!(fs::read(&reserved).unwrap(), backup_bytes);
    drop(lock);
    runtime.discard_pending(Some(&pending.workspace_token)).unwrap();
}
