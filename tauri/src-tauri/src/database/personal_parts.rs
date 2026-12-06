//! Prepare an independent database from a reviewed personal v4 reserve.
use super::*;
use rusqlite::{backup::{Backup, StepResult}, OpenFlags};
use std::{io::Read, time::Duration};

pub(super) fn require_no_journal(path: &Path) -> Result<(), String> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Ok(_) => return Err("Копия занята или рядом остался журнал SQLite. Выберите завершённую копию.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(err(error)),
        }
    }
    Ok(())
}

pub(super) fn open_sealed_snapshot(path: &Path) -> Result<Connection, String> {
    require_no_journal(path)?;
    // Reject a WAL-mode file before SQLite can open or create its sidecars.
    // The recovery rehearsal can seal an Online Backup output in DELETE mode.
    let mut header = [0; 20];
    fs::File::open(path).and_then(|mut file| file.read_exact(&mut header)).map_err(err)?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err("Исходный файл не является копией SQLite.".into());
    }
    if header[18..20] != [1, 1] {
        return Err("Нужна завершённая копия SQLite без WAL. Проверьте и восстановите резерв в отдельный файл.".into());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(err)?;
    conn.busy_timeout(Duration::ZERO).map_err(err)?;
    conn.execute_batch("BEGIN").map_err(err)?;
    Ok(conn)
}

impl Storage {
    /// Copy the reviewed, sealed reserve into private staging. Publish the new
    /// v5 file only after migration and verification. This creates no restore
    /// request and never opens the live personal database.
    pub fn prepare_personal_parts_candidate(
        &self, source: &Path, expected: &str, destination: &Path,
    ) -> Result<RestorePreview, String> {
        if self.parts_checkout {
            return Err("Подготовка личной копии не применяется к общей базе.".into());
        }
        if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Повторите проверку выбранного резерва v4.".into());
        }
        if !destination.is_absolute() || !destination.extension().and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("sqlite3")) {
            return Err("Укажите новый файл с расширением .sqlite3.".into());
        }
        let source = recovery::validate_backup(&self.db_path(), source)?;
        let parent = fs::canonicalize(destination.parent().ok_or("Не найдена папка назначения.")?).map_err(err)?;
        let output = parent.join(destination.file_name().ok_or("Недопустимое имя файла.")?);
        let live = fs::canonicalize(&self.root).map_err(err)?.join("reports.sqlite3");
        if output == live || fs::symlink_metadata(&output).is_ok() {
            return Err("Выберите новый файл. Рабочая база и существующие копии сохраняются.".into());
        }
        require_no_journal(&output)?;

        let source_conn = open_sealed_snapshot(&source)?;
        let version: i64 = source_conn.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(err)?;
        if version != 4 {
            return Err("Для подготовки личной базы F-32 нужна проверенная копия v4.".into());
        }
        let reviewed = recovery::check_snapshot_in_transaction(&source_conn, true)?;
        if reviewed.verification != expected {
            return Err("Резервная копия изменилась после проверки. Проверьте её заново.".into());
        }
        if fs2::available_space(&parent).map_err(err)? < reviewed.bytes.saturating_add(16 * 1024 * 1024) {
            return Err("Недостаточно свободного места для подготовки кандидата F-32.".into());
        }
        let staging = tempfile::Builder::new().prefix(".analiz-personal-parts-")
            .tempdir_in(&parent).map_err(err)?;
        let candidate = staging.path().join("candidate.sqlite3");
        {
            let mut target = Connection::open(&candidate).map_err(err)?;
            // Pin the same SQLite snapshot for the digest and the Online Backup.
            let copy = Backup::new(&source_conn, &mut target).map_err(err)?;
            loop {
                match copy.step(64).map_err(err)? {
                    StepResult::Done => break,
                    StepResult::More => {},
                    _ => return Err("Копирование SQLite остановлено: база занята.".into()),
                }
            }
        }
        let copied = recovery::check_snapshot(&candidate)?;
        if copied.verification != reviewed.verification {
            return Err("Подготовленная копия расходится с проверенным резервом v4.".into());
        }
        {
            let mut target = Connection::open_with_flags(&candidate, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(err)?;
            report_parts::migrate_v4(&mut target)?;
        }
        let verified = recovery::check_snapshot(&candidate)?;
        require_no_journal(&candidate)?;
        fs::OpenOptions::new().write(true).open(&candidate).map_err(err)?.sync_all().map_err(err)?;
        require_no_journal(&output)?;
        fs::hard_link(&candidate, &output).map_err(err)?;
        Ok(verified)
    }
}

#[cfg(test)]
#[path = "personal_parts_tests.rs"]
mod tests;
