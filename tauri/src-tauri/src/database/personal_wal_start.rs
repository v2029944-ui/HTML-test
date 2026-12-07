//! Pre-Runtime startup for an explicitly reviewed personal database.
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

/// An opaque review of both sealed snapshots, bound to the profile in the
/// request filenames. There is no IPC or serialized review interface.
pub(crate) struct PersonalSwitchReview(Request);

#[cfg(any(test, feature = "ci-webview2"))]
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersonalSwitchStatus {
    pub schema: i64,
    pub pending_version: Option<i64>,
    pub target_schema: Option<i64>,
    pub can_cancel: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_choice_required: Option<bool>,
}

#[cfg(any(test, feature = "ci-webview2"))]
pub(crate) struct DiagnosticV4Archive {
    name: String,
    witness: Witness,
    sha256: [u8; 32],
}

#[cfg(any(test, feature = "ci-webview2"))]
fn read_diagnostic_archive(path: &Path) -> Result<(fs::File, [u8; 32]), String> {
    ensure_regular(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Open the leaf itself and permit only readers while hashing and inspecting.
        options.custom_flags(0x00200000).share_mode(1);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0o4000); // Do not block on a substituted FIFO.
    }
    let mut file = options.open(path).map_err(err)?;
    let metadata = file.metadata().map_err(err)?;
    #[cfg(windows)]
    let single_local_link = has_single_local_link(&file).map_err(err)?;
    #[cfg(unix)]
    let single_local_link = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1
    };
    #[cfg(not(any(unix, windows)))]
    let single_local_link = false;
    if !single_local_link || !metadata.is_file() || opened_file_path(&file)? != path {
        return Err("Копия v4 должна быть обычным локальным файлом этого профиля.".into());
    }
    let mut bytes = [0; 65536];
    let mut hash = Sha256::new();
    loop {
        let count = file.read(&mut bytes).map_err(err)?;
        if count == 0 { return Ok((file, hash.finalize().into())); }
        hash.update(&bytes[..count]);
    }
}

pub(in crate::storage::activation) struct PersonalConfirmation {
    request: Request,
    writer_reservation: Connection,
}

impl AppRestoreLock {
    #[cfg(any(test, feature = "ci-webview2"))]
    pub(in crate::storage) fn with_personal_excel_transaction<T>(
        &self, store: &Storage, commit: bool, job: &crate::storage::ImportJob,
        run: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_personal_write_transaction(store, "Для записи Excel нужна подтверждённая личная v6.", |tx| {
            let value = run(&tx)?;
            if commit {
                job.commit(tx)?;
            } else {
                tx.rollback().map_err(err)?;
            }
            Ok(value)
        })
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(in crate::storage) fn rename_personal_source(
        &self, store: &Storage, revision: i64, source_id: &str, name: &str,
    ) -> Result<shared_runtime::PersonalSourceRenameReceipt, String> {
        self.with_personal_write_transaction(store, "Для переименования источника нужна подтверждённая личная v6.", |tx| {
            report_parts::rename_source_in(&tx, revision, source_id, name)?;
            let receipt = shared_runtime::PersonalSourceRenameReceipt {
                revision: read_model::revision(&tx)?,
                sources: shared_runtime::PartsSource::list(&tx).map_err(err)?,
            };
            tx.commit().map_err(err)?;
            Ok(receipt)
        })
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    fn with_personal_write_transaction<T>(
        &self, store: &Storage, unavailable: &str,
        run: impl FnOnce(rusqlite::Transaction<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        if store.parts_checkout || !store.personal_parts_read_only
            || fs::canonicalize(store.root()).map_err(err)? != self.root
        {
            return Err(unavailable.into());
        }
        let _operation = self.lock_install_or_restore()?;
        let intent = self.personal_confirmation.lock().map_err(err)?;
        if intent.is_some() {
            return Err("Завершите или отмените подтверждённое переключение личной базы.".into());
        }
        require_no_pending(&self.root)?;
        let live = self.root.join(LIVE);
        ensure_regular(&live)?;
        check_wal_sidecars(&live)?;
        let mut conn = Connection::open_with_flags(&live,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW).map_err(err)?;
        conn.busy_timeout(Duration::ZERO).map_err(err)?;
        conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA temp_store=FILE;")
            .map_err(err)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(err)?;
        store.check_schema_version(&tx)?;
        run(tx)
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(crate) fn review_smoke_personal_switch(
        &self, store: &Storage, confirmation: &str, rollback: bool,
    ) -> Result<PersonalSwitchReview, String> {
        self.review_diagnostic_switch(store, confirmation, rollback, None)?
            .ok_or_else(|| "В диагностическом профиле больше одной исходной v4.".into())
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(crate) fn verify_diagnostic_v4_archive(&self, name: &str) -> Result<DiagnosticV4Archive, String> {
        self.inspect_diagnostic_v4_archive(name).map(|(archive, _)| archive)
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    fn inspect_diagnostic_v4_archive(&self, name: &str) -> Result<(DiagnosticV4Archive, fs::File), String> {
        let path = leaf(&self.root, name, &format!("{RETAINED_PREFIX}{}", profile_prefix(&self.root)))?;
        let (handle, sha256) = read_diagnostic_archive(&path)?;
        let witness = inspect(&path)?;
        if witness.schema != 4 {
            return Err("Выберите сохранённую копию личной базы v4.".into());
        }
        Ok((DiagnosticV4Archive { name: name.into(), witness, sha256 }, handle))
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(crate) fn review_diagnostic_switch(
        &self, store: &Storage, confirmation: &str, rollback: bool, selected: Option<&DiagnosticV4Archive>,
    ) -> Result<Option<PersonalSwitchReview>, String> {
        let root = &self.root;
        if store.parts_checkout || fs::canonicalize(store.root()).map_err(err)? != *root {
            return Err("Диагностическая база не совпадает с заблокированным личным профилем.".into());
        }
        let previous_v4 = if let Some(archive) = selected {
            if !rollback {
                return Err("Архив v4 можно выбрать только для возврата из v6.".into());
            }
            Some((archive.name.clone(), archive.witness.digest.clone()))
        } else if rollback {
            let prefix = format!("{RETAINED_PREFIX}{}", profile_prefix(root));
            let mut previous = None;
            for entry in fs::read_dir(root).map_err(err)? {
                let entry = entry.map_err(err)?;
                let file = entry.file_name();
                let Some(name) = file.to_str().filter(|name| name.starts_with(&prefix) && name.ends_with(".sqlite3")) else {
                    continue;
                };
                let reviewed = inspect(&entry.path())?;
                if reviewed.schema == 4 && previous.replace((name.to_owned(), reviewed.digest)).is_some() {
                    return Ok(None);
                }
            }
            Some(previous.ok_or("В диагностическом профиле нет сохранённой v4.")?)
        } else {
            None
        };
        let scratch = tempfile::tempdir_in(root).map_err(err)?;
        let snapshot = scratch.path().join("online.sqlite3");
        store.backup_sqlite_verified(&snapshot)?;
        let verification = store.restore_preview(&snapshot)?.verification;
        let reserve = root.join(format!("{RESERVE_PREFIX}{}{confirmation}.sqlite3", profile_prefix(root)));
        store.restore_verified_copy(&snapshot, &verification, &reserve)?;
        if let Some((file, digest)) = previous_v4 {
            self.review_personal_rollback(confirmation, &verification, &file, &digest).map(Some)
        } else {
            self.review_personal_activation(confirmation, &verification).map(Some)
        }
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(crate) fn confirm_diagnostic_archive_switch(
        &self, review: &PersonalSwitchReview, selected: &DiagnosticV4Archive,
    ) -> Result<(), String> {
        self.confirm_personal_switch_with(review, |root, request| {
            let (current, _handle) = self.inspect_diagnostic_v4_archive(&selected.name)?;
            if current.sha256 != selected.sha256 || current.witness != selected.witness
                || request.incoming != selected.witness
            {
                return Err("Выбранная копия v4 изменилась. Проверьте её заново.".into());
            }
            publish_request(root, request)
        })
    }

    pub(crate) fn review_personal_activation(
        &self, confirmation: &str, reviewed_digest: &str,
    ) -> Result<PersonalSwitchReview, String> {
        self.review_personal_switch(confirmation, &[4, 5], reviewed_digest, |root, reserve, incoming| {
            let storage = Storage::new(root.to_path_buf())?;
            let prepared = storage.prepare_personal_parts_candidate(reserve, reviewed_digest, incoming)?;
            let snapshot = inspect(incoming)?;
            if snapshot.schema != report_parts::PARTS_SCHEMA_VERSION || snapshot.digest != prepared.verification {
                return Err("Кандидат личной v6 изменился до записи запроса.".into());
            }
            Ok(snapshot)
        })
    }

    /// Review the earlier v4 and a separate reserve of the current v6. Startup
    /// will also retain the current live v6 before replacing it.
    pub(crate) fn review_personal_rollback(
        &self, confirmation: &str, reviewed_v6: &str, retained_v4: &str, reviewed_v4: &str,
    ) -> Result<PersonalSwitchReview, String> {
        self.review_personal_switch(confirmation, &[report_parts::PARTS_SCHEMA_VERSION], reviewed_v6, |root, _, incoming| {
            let prefix = format!("{RETAINED_PREFIX}{}", profile_prefix(root));
            let previous = leaf(root, retained_v4, &prefix)?;
            let snapshot = inspect(&previous)?;
            if snapshot.schema != 4 || snapshot.digest != reviewed_v4 {
                return Err("Проверенная копия для возврата к v4 изменилась.".into());
            }
            publish(staged_copy(root, &previous, &snapshot)?, incoming, false)?;
            Ok(snapshot)
        })
    }

    fn review_personal_switch(
        &self, confirmation: &str, outgoing_schemas: &[i64], reviewed_digest: &str,
        prepare: impl FnOnce(&Path, &Path, &Path) -> Result<Witness, String>,
    ) -> Result<PersonalSwitchReview, String> {
        let root = &self.root;
        shared_runtime::check_local_cache(root)?;
        let _intent = self.personal_confirmation.lock().map_err(err)?;
        if confirmation.is_empty() || confirmation.len() > 20
            || !confirmation.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("Некорректный идентификатор подтверждения переключения.".into());
        }
        require_no_pending(root)?;
        ensure_regular(&root.join(LIVE))?;
        let suffix = format!("{}{confirmation}.sqlite3", profile_prefix(root));
        let reserve = root.join(format!("{RESERVE_PREFIX}{suffix}"));
        let outgoing = inspect(&reserve)?;
        if !outgoing_schemas.contains(&outgoing.schema) || outgoing.digest != reviewed_digest {
            return Err("Проверенный резерв личной базы изменился. Повторите подтверждение.".into());
        }
        let incoming_file = format!("{CANDIDATE_PREFIX}{suffix}");
        let retained_file = format!("{RETAINED_PREFIX}{suffix}");
        let incoming = root.join(&incoming_file);
        let retained = root.join(&retained_file);
        if present(&retained)? || present(&incoming)? {
            return Err("Имя подготовленной или защитной копии уже занято.".into());
        }
        personal_parts::require_no_journal(&retained)?;
        personal_parts::require_no_journal(&incoming)?;
        let incoming = prepare(root, &reserve, &incoming)?;
        Ok(PersonalSwitchReview(Request { version: VERSION, incoming_file, retained_file, outgoing, incoming }))
    }

    pub(crate) fn confirm_personal_switch(&self, review: &PersonalSwitchReview) -> Result<(), String> {
        self.confirm_personal_switch_with(review, publish_request)
    }

    fn confirm_personal_switch_with(
        &self, review: &PersonalSwitchReview, publish_marker: impl FnOnce(&Path, &Request) -> Result<(), String>,
    ) -> Result<(), String> {
        let _operation = self.lock_install_or_restore()?;
        let root = &self.root;
        shared_runtime::check_local_cache(root)?;
        let mut intent = self.personal_confirmation.lock().map_err(err)?;
        if intent.is_some() {
            return Err("Переключение уже подтверждено. Перезапустите приложение или отмените запрос.".into());
        }
        require_no_pending(root)?;
        let request = &review.0;
        verify_unstarted_switch(root, request)?;
        let writer = reserve_sqlite_writer(&root.join(LIVE))?;
        require_match(&witness(&writer)?, &request.outgoing)?;
        let published = publish_marker(root, request);
        // Atomic publication can fail after the rename, for example while
        // syncing the directory. Keep the writer reserved on an uncertain
        // outcome until cancellation is durable or this process exits.
        if published.is_ok() || !matches!(present(&request_file(root)), Ok(false)) {
            *intent = Some(PersonalConfirmation { request: request.clone(), writer_reservation: writer });
        }
        published
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(crate) fn diagnostic_personal_switch_status(
        &self, store: &Storage, revision: i64, owned: Option<&PersonalSwitchReview>,
    ) -> Result<PersonalSwitchStatus, String> {
        if store.parts_checkout || fs::canonicalize(store.root()).map_err(err)? != self.root {
            return Err("База не совпадает с заблокированным личным профилем.".into());
        }
        let live = self.root.join(LIVE);
        ensure_regular(&live)?;
        check_wal_sidecars(&live)?;
        let conn = Connection::open_with_flags(live, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map_err(err)?;
        if read_model::revision(&conn)? != revision {
            return Err("Личная база изменилась. Повторите проверку.".into());
        }
        let schema = read_schema_version(&conn)?;
        let request = read_request(&self.root)?;
        let legacy = request.is_none() && load_request(&self.root)?.is_some();
        let intent = self.personal_confirmation.lock().map_err(err)?;
        Ok(PersonalSwitchStatus {
            schema,
            pending_version: if request.is_some() { Some(i64::from(VERSION)) } else { legacy.then_some(1) },
            target_schema: request.as_ref().map(|request| request.incoming.schema),
            archive_choice_required: None,
            can_cancel: owned.is_some_and(|review|
                request.as_ref() == Some(&review.0)
                    && intent.as_ref().is_some_and(|held| held.request == review.0)),
        })
    }

    #[cfg(any(test, feature = "ci-webview2"))]
    pub(crate) fn cancel_owned_personal_switch(&self, owned: &PersonalSwitchReview) -> Result<bool, String> {
        self.cancel_personal_switch_matching(Some(owned))
    }

    /// Remove only the marker of a verified, unstarted switch. A valid newer
    /// live snapshot of the outgoing schema is safe to keep after a failed
    /// restart, even though it cannot be used to complete the old intent.
    #[cfg(test)]
    pub(crate) fn cancel_personal_switch(&self) -> Result<bool, String> {
        self.cancel_personal_switch_matching(None)
    }

    fn cancel_personal_switch_matching(&self, owned: Option<&PersonalSwitchReview>) -> Result<bool, String> {
        let _operation = self.lock_install_or_restore()?;
        let root = &self.root;
        shared_runtime::check_local_cache(root)?;
        let mut intent = self.personal_confirmation.lock().map_err(err)?;
        let request = read_request(root)?;
        if let Some(review) = owned {
            if request.as_ref() != Some(&review.0)
                || !intent.as_ref().is_some_and(|held| held.request == review.0)
            {
                return Err("Нет подтверждённого переключения этого окна. Файлы сохранены.".into());
            }
        }
        let Some(request) = request else {
            if intent.is_some() {
                if present(&request_file(root))? {
                    return Err("Запрос переключения изменился после подтверждения.".into());
                }
                sync_directory(root)?;
                *intent = None;
            }
            return Ok(false);
        };
        if intent.as_ref().is_some_and(|held| held.request != request) {
            return Err("Запрос переключения изменился после подтверждения.".into());
        }
        verify_unstarted_switch(root, &request)?;
        let _temporary_writer = if let Some(held) = intent.as_ref() {
            if held.writer_reservation.is_autocommit() {
                return Err("Резервирование записи прервано. Закройте приложение и проверьте копии.".into());
            }
            // The confirmed snapshot has remained pinned. Do not run more
            // SQLite statements on the held reservation during cancellation.
            None
        } else {
            let writer = reserve_sqlite_writer(&root.join(LIVE))?;
            let current = witness(&writer)?;
            if current.schema != request.outgoing.schema || current.revision < request.outgoing.revision {
                return Err("Текущая база не соответствует исходной версии переключения. Копии сохранены.".into());
            }
            Some(writer)
        };
        fs::remove_file(request_file(root)).map_err(err)?;
        sync_directory(root)?;
        *intent = None;
        Ok(true)
    }
}

fn require_no_pending(root: &Path) -> Result<(), String> {
    if present(&request_file(root))? {
        return Err("Уже существует запрос восстановления или переключения.".into());
    }
    Ok(())
}

fn verify_unstarted_switch(root: &Path, request: &Request) -> Result<(), String> {
    let reserve = reserve_for(root, request)?;
    let (incoming, retained) = request.paths(root)?;
    if present(&retained)? {
        return Err("Переключение уже началось. Сохраните копии и завершите восстановление.".into());
    }
    personal_parts::require_no_journal(&retained)?;
    require_match(&inspect(&reserve)?, &request.outgoing)?;
    require_match(&inspect(&incoming)?, &request.incoming)
}

fn reserve_sqlite_writer(live: &Path) -> Result<Connection, String> {
    ensure_regular(live)?;
    check_wal_sidecars(live)?;
    let writer = Connection::open_with_flags(live, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(err)?;
    writer.busy_timeout(Duration::ZERO).map_err(err)?;
    writer.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).map_err(err)?;
    // Reserve SQLite's only writer without issuing DML or changing journal
    // mode. This also covers index writers that bypass the workspace adapter.
    writer.execute_batch("BEGIN IMMEDIATE").map_err(err)?;
    Ok(writer)
}

// These offline fixtures can arrange a marker without a resident writer so
// earlier process-death tests can still model external changes and lost WAL.
#[cfg(test)]
fn arm_activation(root: &Path, confirmation: &str, reviewed_digest: &str) -> Result<(), String> {
    let lease = AppRestoreLock::acquire(root)?;
    let review = lease.review_personal_activation(confirmation, reviewed_digest)?;
    publish_request(&lease.root, &review.0)
}

#[cfg(test)]
fn arm_rollback(root: &Path, confirmation: &str, reviewed_v6: &str, retained_v4: &str, reviewed_v4: &str) -> Result<(), String> {
    let lease = AppRestoreLock::acquire(root)?;
    let review = lease.review_personal_rollback(confirmation, reviewed_v6, retained_v4, reviewed_v4)?;
    publish_request(&lease.root, &review.0)
}

#[cfg(test)]
fn cancel_reviewed_switch(root: &Path) -> Result<bool, String> {
    AppRestoreLock::acquire(root)?.cancel_personal_switch()
}

#[cfg(test)]
#[derive(Debug)]
enum Startup {
    Legacy(Option<RestoreLaunchResult>),
    PersonalReady(i64),
}

#[cfg(test)]
fn startup(root: &Path) -> Result<(AppRestoreLock, Startup), String> {
    startup_with_boundary(root, |_| {})
}

#[cfg(test)]
fn startup_with_boundary(root: &Path, boundary: impl Fn(Boundary)) -> Result<(AppRestoreLock, Startup), String> {
    let lease = AppRestoreLock::acquire(root)?;
    let result = match apply_pending(root, boundary)? {
        Some(schema) => Startup::PersonalReady(schema),
        None => Startup::Legacy(apply_pending_restore_or_open_original(root)?),
    };
    Ok((lease, result))
}

pub(in crate::storage::activation) fn apply_reviewed_switch(
    root: &Path, lease: &AppRestoreLock,
) -> Result<Option<i64>, String> {
    if fs::canonicalize(root).map_err(err)? != lease.root {
        return Err("Блокировка относится к другому личному профилю.".into());
    }
    apply_pending(&lease.root, |_| {})
}

fn apply_pending(root: &Path, boundary: impl Fn(Boundary)) -> Result<Option<i64>, String> {
    let root = fs::canonicalize(root).map_err(err)?;
    let Some(request) = read_request(&root)? else {
        return Ok(None);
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
    Ok(Some(request.incoming.schema))
}

fn check_wal_sidecars(path: &Path) -> Result<(), String> {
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
    Ok(())
}

fn seal_reviewed_wal(path: &Path, expected: &Witness, boundary: &impl Fn(Boundary)) -> Result<(), String> {
    check_wal_sidecars(path)?;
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
