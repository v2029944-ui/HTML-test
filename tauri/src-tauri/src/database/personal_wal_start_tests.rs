use super::*;
use std::{env, process::{self, Command}};

const CHILD_ROOT: &str = "ANALIZ_TEST_PERSONAL_WAL_ROOT";
const CHILD_ACTION: &str = "ANALIZ_TEST_PERSONAL_WAL_ACTION";

fn payload(amount: i64, organization_name: &str) -> Value {
    json!({
        "reports":[{"id":"day","type":"day","start":"2024-01-01","end":"2024-01-01","rows":[
            {"work":"Ремонт","organization":"СМУ16","count":1,"amount":amount}]}],
        "settings":{"orgNames":["СМУ16",organization_name,"ТРАК","ЦЕНТР"],"groups":[],"catalog":[]}
    })
}

fn arm_from_live(root: &Path) -> Witness {
    let tag = "confirmation";
    let profile = fs::canonicalize(root).unwrap();
    let reserve = profile.join(format!("{RESERVE_PREFIX}{}{tag}.sqlite3", profile_prefix(&profile)));
    let online = profile.join("online.sqlite3");
    let store = Storage::new(profile.clone()).unwrap();
    store.backup_sqlite_verified(&online).unwrap();
    let digest = store.restore_preview(&online).unwrap().verification;
    store.restore_verified_copy(&online, &digest, &reserve).unwrap();
    arm_activation(&profile, tag, &digest).unwrap();
    inspect(&reserve).unwrap()
}

fn save(root: &Path, data: Value) {
    Storage::new(root.into()).unwrap().save(data).unwrap();
}

fn assert_data(path: &Path, expected: &Witness, value: f64, setting: &str) {
    assert_eq!(&inspect(path).unwrap(), expected);
    let conn = personal_parts::open_sealed_snapshot(path).unwrap();
    let amount = conn.query_row("SELECT amount FROM report_rows", [], |r| r.get::<_, f64>(0)).unwrap();
    let settings = conn.query_row("SELECT json FROM kv WHERE name='settings'", [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(amount, value);
    assert_eq!(serde_json::from_str::<Value>(&settings).unwrap()["orgNames"][1], setting);
}

fn assert_old_refuses(root: &Path) {
    let problem = if let Some(path) = env::var_os("ANALIZ_TEST_LEGACY_11316_PROBE") {
        let result = Command::new(path).arg(root).arg("open").output().unwrap();
        assert!(!result.status.success(), "{result:?}");
        String::from_utf8(result.stderr).unwrap()
    } else {
        let _lease = AppRestoreLock::acquire(root).unwrap();
        apply_pending_restore_or_open_original(root).unwrap_err()
    };
    assert!(problem.contains("запрос восстановления"), "{problem}");
}

fn run_child(root: &Path, action: &str, code: i32) {
    let module = module_path!().split_once("::").unwrap().1;
    let result = Command::new(env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::child_action"), "--nocapture"])
        .env(CHILD_ROOT, root).env(CHILD_ACTION, action)
        .output().unwrap();
    assert_eq!(result.status.code(), Some(code), "{action}: {result:?}");
}

#[test]
fn child_action() {
    let Some(root) = env::var_os(CHILD_ROOT).map(PathBuf::from) else { return };
    let action = env::var(CHILD_ACTION).unwrap();
    reopen_tests::startup_child_action(&root, &action);
    if action == "leave-ordinary-wal" {
        save(&root, payload(100, "Авто"));
        let live = root.join(LIVE);
        let keeper = Connection::open(&live).unwrap();
        keeper.execute_batch("PRAGMA wal_autocheckpoint=0; BEGIN;").unwrap();
        assert_eq!(keeper.query_row("SELECT amount FROM report_rows", [], |r| r.get::<_, f64>(0)).unwrap(), 100.);
        save(&root, payload(124, "Авто из WAL"));
        arm_from_live(&root);
        assert!(fs::metadata(root.join("reports.sqlite3-wal")).unwrap().len() > 0);
        keeper.execute_batch("ROLLBACK").unwrap();
        let writer = Connection::open(&live).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE; UPDATE report_rows SET amount=999;").unwrap();
        process::exit(73);
    }
    startup_with_boundary(&root, |boundary| {
        if format!("{boundary:?}") == action {
            process::exit(74);
        }
    }).unwrap();
    panic!("requested boundary was not reached");
}

#[test]
fn sealed_switch_can_start_with_a_closed_ordinary_wal_database() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    save(root, payload(100, "Авто"));
    let live = root.join(LIVE);
    let outgoing = arm_from_live(root);
    let request = read_request(root).unwrap().unwrap();
    assert_eq!(&fs::read(&live).unwrap()[18..20], [2, 2]);
    assert_old_refuses(root);

    let (lease, result) = startup(root).unwrap();
    assert!(matches!(result, Startup::PersonalReady(5)));
    assert_eq!(inspect(&live).unwrap(), request.incoming);
    assert_data(&root.join(request.retained_file), &outgoing, 100., "Авто");
    assert!(!request_file(root).exists());
    assert!(!root.join("reports.sqlite3-wal").exists());
    assert!(!root.join("reports.sqlite3-shm").exists());
    assert!(AppRestoreLock::acquire(root).is_err());
    drop(lease);
}

#[test]
fn committed_wal_survives_process_exit_and_repeated_startup() {
    for boundary in ["WalCheckpointed", "WalSealed", "LiveReplaced"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_child(root, "leave-ordinary-wal", 73);
        let request = read_request(root).unwrap().unwrap();
        assert!(fs::metadata(root.join("reports.sqlite3-wal")).unwrap().len() > 0);
        assert_old_refuses(root);

        run_child(root, boundary, 74);
        assert!(request_file(root).is_file());
        assert_old_refuses(root);
        let (_lease, result) = startup(root).unwrap();
        assert!(matches!(result, Startup::PersonalReady(5)));
        assert_data(&root.join(LIVE), &request.incoming, 124., "Авто из WAL");
        assert_data(&root.join(request.retained_file), &request.outgoing, 124., "Авто из WAL");
        assert!(!request_file(root).exists());
        assert!(!root.join("reports.sqlite3-wal").exists());
        assert!(!root.join("reports.sqlite3-shm").exists());
    }
}

#[test]
fn rejects_changed_report_or_setting_and_never_falls_back() {
    for (amount, setting) in [(115, "Авто"), (100, "Переименовано")] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        save(root, payload(100, "Авто"));
        arm_from_live(root);
        save(root, payload(amount, setting));
        let live = root.join(LIVE);
        let before = fs::read(&live).unwrap();
        let marker = fs::read(request_file(root)).unwrap();
        let error = startup(root).err().unwrap();
        assert!(error.contains("отпечаток"), "{error}");
        assert_eq!(fs::read(&live).unwrap(), before);
        assert_eq!(fs::read(request_file(root)).unwrap(), marker);
        assert_old_refuses(root);
    }
}

#[test]
fn rejects_an_active_lease_and_an_independent_sqlite_reader() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    save(root, payload(100, "Авто"));
    arm_from_live(root);
    let lease = AppRestoreLock::acquire(root).unwrap();
    let error = startup(root).err().unwrap();
    assert!(error.contains("Другой экземпляр"), "{error}");
    drop(lease);

    let reader = Connection::open(root.join(LIVE)).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(read_schema_version(&reader).unwrap(), 4);
    let error = startup(root).err().unwrap();
    assert!(error.to_lowercase().contains("locked"), "{error}");
    assert!(request_file(root).exists());
    drop(reader);

    assert!(matches!(startup(root).unwrap().1, Startup::PersonalReady(5)));
}

#[test]
fn copied_intent_for_another_profile_and_missing_wal_do_not_switch() {
    let original = tempfile::tempdir().unwrap();
    let root = original.path();
    run_child(root, "leave-ordinary-wal", 73);
    let request = read_request(root).unwrap().unwrap();
    let copy = tempfile::tempdir().unwrap();
    // Deliberately omit WAL from this broken test input. It is never a reserve.
    fs::copy(root.join(LIVE), copy.path().join(LIVE)).unwrap();
    fs::copy(request_file(root), request_file(copy.path())).unwrap();
    let error = startup(copy.path()).err().unwrap();
    assert!(error.contains("другому профилю"), "{error}");

    let wrong_dir = tempfile::tempdir().unwrap();
    let wrong = wrong_dir.path();
    // Model loss of the WAL in the intended profile as well. Use a disposable
    // copy so none of the interrupted fixture's sidecars have to be removed.
    fs::copy(root.join(LIVE), wrong.join(LIVE)).unwrap();
    let incomplete = fs::read(wrong.join(LIVE)).unwrap();
    assert_eq!(&incomplete[18..20], [2, 2]);
    let suffix = format!("{}confirmation.sqlite3", profile_prefix(&fs::canonicalize(wrong).unwrap()));
    let reserve = reserve_for(&fs::canonicalize(root).unwrap(), &request).unwrap();
    let incoming_file = format!("{CANDIDATE_PREFIX}{suffix}");
    let retained_file = format!("{RETAINED_PREFIX}{suffix}");
    fs::copy(reserve, wrong.join(format!("{RESERVE_PREFIX}{suffix}"))).unwrap();
    fs::copy(root.join(&request.incoming_file), wrong.join(&incoming_file)).unwrap();
    let posted = Request { incoming_file, retained_file, ..request };
    publish_request(wrong, &posted).unwrap();
    let error = startup(wrong).err().unwrap();
    assert!(error.contains("отпечаток"), "{error}");
    assert!(request_file(wrong).exists());
    assert_eq!(fs::read(wrong.join(LIVE)).unwrap(), incomplete);
    assert!(!wrong.join(&posted.retained_file).exists());
    assert_old_refuses(wrong);
}

#[test]
fn no_request_and_legacy_v1_keep_the_existing_launch_route() {
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().join("first-launch");
    let (lease, state) = startup(root).unwrap();
    assert!(matches!(state, Startup::Legacy(None)));
    assert!(!root.join(LIVE).exists());
    drop(lease);

    save(root, payload(100, "Авто"));
    let store = Storage::new(root.into()).unwrap();
    let online = fs::canonicalize(root).unwrap().join("legacy.sqlite3");
    store.backup_sqlite_verified(&online).unwrap();
    let digest = store.restore_preview(&online).unwrap().verification;
    save(root, payload(140, "Авто"));
    store.schedule_restore(&online, &digest).unwrap();
    let (_lease, state) = startup(root).unwrap();
    assert!(matches!(state, Startup::Legacy(Some(result)) if result.restored));
    assert_eq!(store.load().unwrap(), payload(100, "Авто"));
}

#[test]
fn missing_reviewed_reserve_or_live_file_leaves_v2_pending() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    save(root, payload(100, "Авто"));
    arm_from_live(root);
    let request = read_request(root).unwrap().unwrap();
    let reserve = reserve_for(&fs::canonicalize(root).unwrap(), &request).unwrap();
    let moved_reserve = root.join("displaced-reserve.sqlite3");
    fs::rename(&reserve, &moved_reserve).unwrap();
    let live = root.join(LIVE);
    let before = fs::read(&live).unwrap();
    assert!(startup(root).is_err());
    assert_eq!(fs::read(&live).unwrap(), before);
    assert!(request_file(root).exists());
    fs::rename(moved_reserve, reserve).unwrap();

    fs::rename(&live, root.join("displaced-live.sqlite3")).unwrap();
    assert_old_refuses(root);
    assert!(startup(root).is_err());
    assert!(!live.exists());
    assert!(request_file(root).exists());
    assert_eq!(fs::read(root.join("displaced-live.sqlite3")).unwrap(), before);
}

#[path = "personal_reopen_tests.rs"]
mod reopen_tests;
