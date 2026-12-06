//! Isolated pre-Runtime startup for an explicitly reviewed personal database.
//! No Tauri setup, IPC or ordinary profile calls this path yet.
use super::*;
use rusqlite::{config::DbConfig, OpenFlags};
use std::{io::Read, time::Duration};

const RESERVE_PREFIX: &str = ".analiz-personal-reviewed-";

fn profile_prefix(root: &Path) -> String {
    format!("{:x}-", Sha256::digest(root.as_os_str().as_encoded_bytes()))
}

fn reserve_for(root: &Path, request: &Request) -> Result<PathBuf, String> {
    request.paths(root)?;
    let profile = profile_prefix(root);
    let suffix = request.incoming_file.strip_prefix(CANDIDATE_PREFIX)
        .filter(|suffix| suffix.starts_with(&profile))
        .ok_or("Запрос переключения относится к другому профилю.")?;
    if request.retained_file.strip_prefix(RETAINED_PREFIX) != Some(suffix) {
        return Err("Защитная копия не относится к этому запросу переключения.".into());
    }
    leaf(root, &format!("{RESERVE_PREFIX}{suffix}"), RESERVE_PREFIX)
}

/// Arm an activation from a reviewed v4 reserve that already belongs to this
/// local profile. Prepare v5 from that reserve before publishing the intent;
/// neither step opens or edits the live SQLite database.
fn arm_activation(root: &Path, confirmation: &str, reviewed_digest: &str) -> Result<(), String> {
    let root = fs::canonicalize(root).map_err(err)?;
    shared_runtime::check_local_cache(&root)?;
    let _lease = AppRestoreLock::acquire(&root)?;
    if confirmation.is_empty() || confirmation.len() > 20
        || !confirmation.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Некорректный идентификатор подтверждения переключения.".into());
    }
    if present(&request_file(&root))? {
        return Err("Уже существует запрос восстановления или переключения.".into());
    }
    ensure_regular(&root.join(LIVE))?;
    let suffix = format!("{}{confirmation}.sqlite3", profile_prefix(&root));
    let reserve = root.join(format!("{RESERVE_PREFIX}{suffix}"));
    let outgoing = inspect(&reserve)?;
    if outgoing.schema != 4 || outgoing.digest != reviewed_digest {
        return Err("Проверенный резерв личной v4 изменился. Повторите подтверждение.".into());
    }
    let incoming_file = format!("{CANDIDATE_PREFIX}{suffix}");
    let retained_file = format!("{RETAINED_PREFIX}{suffix}");
    let incoming = root.join(&incoming_file);
    let retained = root.join(&retained_file);
    if present(&retained)? {
        return Err("Имя защитной копии уже занято.".into());
    }
    personal_parts::require_no_journal(&retained)?;
    let storage = Storage::new(root.clone())?;
    let prepared = storage.prepare_personal_parts_candidate(&reserve, reviewed_digest, &incoming)?;
    let incoming = inspect(&incoming)?;
    if incoming.schema != 5 || incoming.digest != prepared.verification {
        return Err("Кандидат личной v5 изменился до записи запроса.".into());
    }
    publish_request(&root, &Request { version: VERSION, incoming_file, retained_file, outgoing, incoming })
}

#[derive(Debug)]
enum Startup {
    Legacy(Option<RestoreLaunchResult>),
    PersonalReady(i64),
}

fn startup(root: &Path) -> Result<(AppRestoreLock, Startup), String> {
    startup_with_boundary(root, |_| {})
}

fn startup_with_boundary(root: &Path, boundary: impl Fn(Boundary)) -> Result<(AppRestoreLock, Startup), String> {
    let lease = AppRestoreLock::acquire(root)?;
    let root = fs::canonicalize(root).map_err(err)?;
    let Some(request) = read_request(&root)? else {
        return Ok((lease, Startup::Legacy(apply_pending_restore_or_open_original(&root)?)));
    };
    shared_runtime::check_local_cache(&root)?;
    let reserve = reserve_for(&root, &request)?;
    require_match(&inspect(&reserve)?, &request.outgoing)?;
    let (incoming, retained) = request.paths(&root)?;
    require_match(&inspect(&incoming)?, &request.incoming)?;
    if present(&retained)? {
        require_match(&inspect(&retained)?, &request.outgoing)?;
    }

    let live = root.join(LIVE);
    ensure_regular(&live)?;
    let mut header = [0; 20];
    fs::File::open(&live).and_then(|mut file| file.read_exact(&mut header)).map_err(err)?;
    if &header[..16] == b"SQLite format 3\0" && header[18..20] == [2, 2] {
        seal_reviewed_wal(&live, &request.outgoing, &boundary)?;
    }
    // A pending v2 error never enters the legacy fallback or ordinary open.
    finish(&root, &request, boundary)?;
    Ok((lease, Startup::PersonalReady(request.incoming.schema)))
}

fn seal_reviewed_wal(path: &Path, expected: &Witness, boundary: &impl Fn(Boundary)) -> Result<(), String> {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push("-journal");
    if present(Path::new(&sidecar))? {
        return Err("Обнаружен незавершённый журнал SQLite. Переключение остановлено.".into());
    }
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar = Path::new(&sidecar);
        if present(sidecar)? {
            ensure_regular(sidecar)?;
        }
    }

    {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map_err(err)?;
        conn.busy_timeout(Duration::ZERO).map_err(err)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).map_err(err)?;
        conn.pragma_update(None, "synchronous", "FULL").map_err(err)?;
        // Join SQLite's existing WAL bookkeeping before taking the exclusive
        // lock. Otherwise SQLite can leave the old -shm after changing mode.
        read_model::revision(&conn)?;
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE").map_err(err)?;
        conn.execute_batch("BEGIN EXCLUSIVE").map_err(err)?;
        require_match(&witness(&conn)?, expected)?;
        conn.execute_batch("COMMIT").map_err(err)?;

        let (busy, _, _): (i64, i64, i64) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        }).map_err(err)?;
        if busy != 0 {
            return Err("SQLite ещё используется другим процессом. Переключение остановлено.".into());
        }
        boundary(Boundary::WalCheckpointed);
        let mode: String = conn.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0)).map_err(err)?;
        if mode != "delete" {
            return Err("SQLite не завершила журнал WAL. Переключение остановлено.".into());
        }
    }
    require_match(&inspect(path)?, expected)?;
    fs::OpenOptions::new().write(true).open(path).and_then(|file| file.sync_all()).map_err(err)?;
    boundary(Boundary::WalSealed);
    Ok(())
}

#[cfg(test)]
#[path = "personal_wal_start_tests.rs"]
mod tests;
