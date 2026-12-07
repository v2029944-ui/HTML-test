//! One checked-out data workspace per desktop process. Network files are transport only.
use super::shared_folder::{self, Checkout, Publication};
use super::report_parts;
pub use super::report_parts::{DayPart, PartChange, PartRow};
use super::{err, AnalysisReadControl, AnalysisReadError, Config, GroupTreeEdit, ManagementJob,
    ManagementReceipt, Storage, TransferDirection, TransferPeriod, TransferPreview, TransferReceipt,
    UnifiedCatalogReceipt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[path = "shared_parts_import.rs"]
mod parts_import;
pub use parts_import::{LegacyReplacementChoice, LegacyReplacementReview, PartsDayReview, PartsImportConfirmation, PartsImportReview, PartsSource, PartsWorkbook};

const READ_CHECK_INTERVAL: Duration = Duration::from_secs(2);
const PARTS_RETENTION: &str = "Для F-32 очистка приостановлена. Маркер, снимок активации и цепочка поколений сохраняются.";
const PARTS_TRANSFER: &str = "Выборочный перенос F-32 пока недоступен. Сохраните полный резерв SQLite и проверьте его в отдельном файле.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// Read-only queries against the same checked-out generation.
    CachedRead,
    /// Preparation of derived indexes in the local working copy.
    CachedIndex,
    Write,
    ManualPeriodWrite,
    Local,
    PersonalOnly,
}
/// Only settings edits whose storage implementations leave report documents and
/// source tables alone. There is no delete or bulk work-assignment variant.
pub enum ReportIndependentEdit {
    CreateEmptyGroup { id: String, name: String },
    CreateGroupUnder { id: String, name: String, parent: Option<i64> },
    MoveGroup { group: i64, parent: Option<i64> },
    RenameGroup { handle: i64, name: String },
    SaveGroupMembers { handle: i64, id: String, name: String, works: Vec<String> },
    AddCatalogEntry { work: String, organization: Option<String> },
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceStatus {
    pub personal_database_path: String,
    pub mode: String,
    pub folder: Option<String>,
    pub generation: Option<u64>,
    pub available: bool,
    pub error: Option<String>,
    pub pending: bool,
    pub report_parts: bool,
    /// Source filters require a verified shared checkout or a diagnostic personal v6.
    /// In either legacy mode, keep using the existing daily reads.
    pub daily_source_filters: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic_personal_excel: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic_personal_switch: Option<bool>,
    pub workspace_token: String,
    pub retention_enabled: bool,
    pub retention_limit: Option<usize>,
    pub retention_warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<SharedStartupTimings>,
}
#[cfg(any(test, feature = "ci-webview2"))]
#[derive(Debug, Serialize)]
pub struct PersonalSourceRenameReceipt {
    pub revision: i64,
    pub sources: Vec<PartsSource>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SharedStartupTimings {
    /// Two explicit trust checks around checkout activation.
    pub verification_ms: f64,
    /// Opening a verified cache or downloading, verifying and opening a snapshot.
    pub checkout_ms: f64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceResetPreview {
    pub folder: String,
    pub confirmed_generation: u64,
    pub found_generation: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartsActivationPreview {
    pub folder: String,
    pub generation: u64,
    pub revision: i64,
    pub digest: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartsActivationReceipt {
    pub status: WorkspaceStatus,
    pub backup_path: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    folder: Option<PathBuf>,
    config: Option<Config>,
    #[serde(default)]
    highest_generation: u64,
    #[serde(default)]
    highest_digest: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    parts_checkout: bool,
}
struct Pending {
    candidate: Option<Checkout>,
    publication: Option<Publication>,
    reserve: Option<PendingReserve>,
}
enum PendingReserve {
    Activation(PathBuf),
    Reset { path: PathBuf, verification: String },
    Replacement(shared_folder::ReplacementBackup),
}
struct State {
    personal: Storage,
    #[cfg(feature = "ci-webview2")]
    diagnostic_personal_excel: bool,
    selection: Selection,
    checkout: Option<Checkout>,
    pending: Option<Pending>,
    available: bool,
    error: Option<String>,
    retention_warning: Option<String>,
    token: String,
    grants: Vec<PathBuf>,
    last_read_check: Option<Instant>,
    startup: Option<SharedStartupTimings>,
}
pub struct Runtime {
    root: PathBuf,
    sessions: Mutex<super::FolderImportCancellation>,
    state: RwLock<State>,
}
// Database actions run while a workspace generation is pinned. Re-entering
// execute from an action can deadlock even on a second read if a writer waits.
thread_local! {
    static WORKSPACE_ACTIONS: std::cell::RefCell<Vec<*const Runtime>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

struct WorkspaceAction;

impl WorkspaceAction {
    fn enter(runtime: &Runtime) -> Result<Self, String> {
        WORKSPACE_ACTIONS.with(|actions| {
            let mut active = actions.borrow_mut();
            let current = std::ptr::from_ref(runtime);
            if active.contains(&current) {
                return Err("Вложенный вызов рабочей базы недопустим.".into());
            }
            active.push(current);
            Ok(Self)
        })
    }
}

impl Drop for WorkspaceAction {
    fn drop(&mut self) {
        WORKSPACE_ACTIONS.with(|actions| actions.borrow_mut().pop());
    }
}

fn token() -> String {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let entropy = format!(
        "{}:{:?}:{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH),
        SERIAL.fetch_add(1, Ordering::SeqCst)
    );
    format!("{:x}", Sha256::digest(entropy.as_bytes()))
}
pub(crate) fn check_local_cache(root: &Path) -> Result<(), String> {
    let _canonical = fs::canonicalize(root).map_err(err)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetVolumePathNameW(file: *const u16, volume: *mut u16, len: u32) -> i32;
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let path: Vec<u16> = _canonical
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut volume = vec![0u16; 32768];
        if unsafe { GetVolumePathNameW(path.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) }
            == 0
        {
            return Err("Не удалось проверить локальный диск кэша общей базы.".into());
        }
        if !matches!(unsafe { GetDriveTypeW(volume.as_ptr()) }, 2 | 3 | 6) {
            return Err("Кэш общей базы должен находиться на локальном диске компьютера, вне сетевых папок.".into());
        }
    }
    Ok(())
}
impl Runtime {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        Self::with_cache(root.clone(), root.join("private-workspace"))
    }
    pub fn with_cache(personal_root: PathBuf, root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(err)?;
        check_local_cache(&root)?;
        fs::create_dir_all(root.join("shared-cache")).map_err(err)?;
        let personal = Storage::new_personal(personal_root)?;
        let selection = match fs::read(root.join("shared-workspace.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(err)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Selection::default(),
            Err(e) => return Err(err(e)),
        };
        let sessions = Mutex::new(personal.folder_import_cancellation());
        let runtime = Self {
            root,
            sessions,
            state: RwLock::new(State {
                personal,
                #[cfg(feature = "ci-webview2")]
                diagnostic_personal_excel: false,
                selection,
                checkout: None,
                pending: None,
                available: true,
                error: None,
                retention_warning: None,
                token: token(),
                grants: Vec::new(),
                last_read_check: None,
                startup: None,
            }),
        };
        {
            let mut state = runtime.state.write().map_err(err)?;
            if state.selection.folder.is_some() {
                let pending = runtime.pending_dir(&state)?;
                if pending.exists() {
                    match Publication::resume(state.selection.folder.as_deref().unwrap(), &pending)
                    {
                        Ok(publication) => {
                            state.pending = Some(Pending {
                                candidate: None,
                                publication: Some(publication),
                                reserve: None,
                            })
                        }
                        Err(error) => {
                            state.pending = Some(Pending {
                                candidate: None,
                                publication: None,
                                reserve: None,
                            });
                            state.available = false;
                            state.error = Some(error);
                        }
                    }
                }
                if state.pending.is_some() {
                    state.available = false;
                    if state.error.is_none() {
                        state.error = Some(
                            "Есть неподтверждённая публикация общей базы. Нажмите «Повторить»."
                                .into(),
                        );
                    }
                } else if state.error.is_none() {
                    match runtime.pull(&mut state) {
                        Ok(timings) => state.startup = Some(timings),
                        Err(error) => {
                            state.available = false;
                            state.error = Some(error);
                        }
                    }
                }
            }
        }
        Ok(runtime)
    }
    fn cache_dir(&self, state: &State) -> Result<PathBuf, String> {
        let folder = state
            .selection
            .folder
            .as_ref()
            .ok_or("Общая папка не выбрана.")?;
        let key = format!("{:x}", Sha256::digest(folder.to_string_lossy().as_bytes()));
        let dir = self.root.join("shared-cache").join(key);
        fs::create_dir_all(&dir).map_err(err)?;
        Ok(dir)
    }
    fn pending_dir(&self, state: &State) -> Result<PathBuf, String> {
        Ok(self.cache_dir(state)?.join("pending"))
    }
    fn save_selection(&self, selection: &Selection) -> Result<(), String> {
        let write = |destination: PathBuf| -> Result<(), String> {
            let parent = destination
                .parent()
                .ok_or("Нет папки локальных настроек.")?;
            fs::create_dir_all(parent).map_err(err)?;
            let mut file = tempfile::NamedTempFile::new_in(parent).map_err(err)?;
            serde_json::to_writer(&mut file, selection).map_err(err)?;
            file.flush().map_err(err)?;
            file.as_file().sync_all().map_err(err)?;
            file.persist(destination)
                .map_err(|failure| err(failure.error))?;
            Ok(())
        };
        if let Some(folder) = &selection.folder {
            let key = format!("{:x}", Sha256::digest(folder.to_string_lossy().as_bytes()));
            write(
                self.root
                    .join("shared-cache")
                    .join(key)
                    .join("workspace.json"),
            )?;
        }
        write(self.root.join("shared-workspace.json"))
    }
    fn check_generation(selection: &Selection, generation: u64) -> Result<(), String> {
        if generation < selection.highest_generation {
            Err(format!("Общая папка потеряла подтверждённое поколение {} (найдено {}). Восстановите общую папку; пустая база не создана.",selection.highest_generation,generation))
        } else {
            Ok(())
        }
    }
    fn check_trust(selection: &Selection) -> Result<u64, String> {
        let folder = selection.folder.as_ref().ok_or("Общая папка не выбрана.")?;
        let (head, marked) = shared_folder::head_with_format(folder)?;
        Self::check_generation(selection, head)?;
        if selection.parts_checkout && !marked {
            return Err("В общей папке отсутствует маркер активации F-32.".into());
        }
        if selection.highest_generation > 0 {
            let expected = selection.highest_digest.as_deref().ok_or("Не найдена контрольная сумма подтверждённого поколения общей базы.")?;
            match shared_folder::generation_digest(folder, selection.highest_generation) {
                Ok(digest) if digest.as_deref() == Some(expected) => {}
                Ok(_) => return Err("Подтверждённое поколение общей базы изменилось. Проверьте выбранную общую папку.".into()),
                Err(error) => {
                    if !shared_folder::reset_follows(folder, selection.highest_generation, expected)? {
                        return Err(error);
                    }
                }
            }
        }
        Ok(head)
    }

    fn confirm_checkout(selection: &mut Selection, checkout: &Checkout) -> Result<(), String> {
        Self::check_generation(selection, checkout.snapshot.generation())?;
        if selection.parts_checkout && !checkout.storage.parts_checkout {
            return Err("Общая папка вернулась к прежнему формату. Восстановите снимок F-32.".into());
        }
        selection.highest_generation = checkout.snapshot.generation();
        selection.highest_digest = checkout.snapshot.verified_digest();
        selection.parts_checkout = checkout.storage.parts_checkout;
        Ok(())
    }

    fn pull(&self, state: &mut State) -> Result<SharedStartupTimings, String> {
        let folder = state
            .selection
            .folder
            .as_ref()
            .ok_or("Общая папка не выбрана.")?;
        let before_checkout = Instant::now();
        Self::check_trust(&state.selection)?;
        let first_verification = before_checkout.elapsed();
        let checkout_started = Instant::now();
        let mut checkout = Checkout::open(folder, &self.cache_dir(state)?)?;
        let checkout_elapsed = checkout_started.elapsed();
        let after_checkout = Instant::now();
        Self::check_trust(&state.selection)?;
        Self::confirm_checkout(&mut state.selection, &checkout)?;
        let verification_elapsed = first_verification + after_checkout.elapsed();
        self.save_selection(&state.selection)?;
        if let Some(config) = &state.selection.config {
            checkout.storage.install_local_config(config)?;
        }
        self.update_import_workspace(&checkout.storage)?;
        drop(state.checkout.take());
        checkout.retain(None);
        state.checkout = Some(checkout);
        state.available = true;
        state.error = None;
        state.last_read_check = Some(Instant::now());
        Ok(SharedStartupTimings {
            verification_ms: verification_elapsed.as_secs_f64() * 1000.0,
            checkout_ms: checkout_elapsed.as_secs_f64() * 1000.0,
        })
    }
    #[cfg(feature = "ci-webview2")]
    pub(crate) fn enable_diagnostic_personal_excel(&self) -> Result<(), String> {
        self.state.write().map_err(err)?.diagnostic_personal_excel = true;
        Ok(())
    }

    fn snapshot(state: &State) -> WorkspaceStatus {
        let parts = state.selection.parts_checkout;
        let retention = state.selection.folder.as_deref().filter(|_| state.available && !parts)
            .map(shared_folder::retention::enabled).transpose();
        #[cfg(feature = "ci-webview2")]
        let diagnostic_switch = state.diagnostic_personal_excel && state.selection.folder.is_none();
        #[cfg(not(feature = "ci-webview2"))]
        let diagnostic_switch = false;
        let diagnostic_personal = diagnostic_switch && state.personal.personal_parts_read_only;
        WorkspaceStatus {
            personal_database_path: state.personal.db_path().to_string_lossy().into_owned(),
            mode: if state.selection.folder.is_some() {
                "shared"
            } else {
                "personal"
            }
            .into(),
            folder: state
                .selection
                .folder
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            generation: state.checkout.as_ref().map(|checkout| checkout.snapshot.generation()),
            available: state.available,
            error: state.error.clone(),
            pending: state.pending.is_some(),
            report_parts: parts,
            daily_source_filters: state.available && state.pending.is_none()
                && (diagnostic_personal || (state.selection.folder.is_some()
                    && state.checkout.as_ref().is_some_and(|checkout| checkout.storage.parts_checkout))),
            diagnostic_personal_excel: diagnostic_personal.then_some(true),
            diagnostic_personal_switch: diagnostic_switch.then_some(true),
            workspace_token: state.token.clone(),
            retention_enabled: retention.as_ref().is_ok_and(|value| *value == Some(true)),
            retention_limit: (!parts).then_some(shared_folder::retention::SNAPSHOTS),
            retention_warning: if parts { Some(PARTS_RETENTION.into()) }
                else { state.retention_warning.clone().or_else(|| retention.err()) },
            startup: state.startup.clone(),
        }
    }
    pub fn status(&self) -> Result<WorkspaceStatus, String> {
        let state = self.state.read().map_err(err)?;
        Ok(Self::snapshot(&state))
    }
    pub fn database_folder(&self, shared: bool, workspace_token: Option<&str>) -> Result<PathBuf, String> {
        let folder = {
            let state = self.state.read().map_err(err)?;
            if shared {
                Self::checked_workspace(&state, workspace_token)?;
                state.selection.folder.clone().ok_or("Общая папка не подключена.")?
            } else {
                state.personal.root().to_path_buf()
            }
        };
        if !folder.is_dir() {
            return Err("Папка базы недоступна. Проверьте подключение и права доступа.".into());
        }
        Ok(folder)
    }
    /// Only the native OS folder picker grants paths; peers and JS paths cannot.
    pub fn grant(&self, folder: PathBuf) -> Result<(), String> {
        let folder = fs::canonicalize(folder).map_err(err)?;
        if !folder.is_dir() {
            return Err("Выберите существующую общую папку.".into());
        }
        self.state.write().map_err(err)?.grants.push(folder);
        Ok(())
    }
    pub fn connect(&self, folder: &Path) -> Result<WorkspaceStatus, String> {
        let folder = fs::canonicalize(folder).map_err(err)?;
        let mut state = self.state.write().map_err(err)?;
        if state.pending.is_some() {
            return Err("Сначала подтвердите подготовленную публикацию общей базы.".into());
        }
        let grant = state
            .grants
            .iter()
            .position(|path| path == &folder)
            .ok_or("Сначала выберите общую папку в системном диалоге.")?;
        let key = format!("{:x}", Sha256::digest(folder.to_string_lossy().as_bytes()));
        let mut selection: Selection = match fs::read(
            self.root
                .join("shared-cache")
                .join(key)
                .join("workspace.json"),
        ) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(err)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Selection {
                folder: Some(folder.clone()),
                ..Selection::default()
            },
            Err(e) => return Err(err(e)),
        };
        if selection.folder.as_ref() != Some(&folder) {
            return Err("Локальные настройки относятся к другой общей папке.".into());
        }
        // No personal records or local Excel paths are copied into a new team.
        let key = format!("{:x}", Sha256::digest(folder.to_string_lossy().as_bytes()));
        let cache = self.root.join("shared-cache").join(key);
        fs::create_dir_all(&cache).map_err(err)?;
        if cache.join("pending").exists() {
            return Err("В этой папке осталась неподтверждённая публикация. Перезапустите приложение с прежним подключением.".into());
        }
        Self::check_trust(&selection)?;
        let mut checkout = Checkout::open(&folder, &cache)?;
        Self::check_trust(&selection)?;
        Self::confirm_checkout(&mut selection, &checkout)?;
        if let Some(config) = &selection.config {
            checkout.storage.install_local_config(config)?;
        }
        self.save_selection(&selection)?;
        state.grants.remove(grant);
        state.selection = selection;
        state.retention_warning = None;
        self.update_import_workspace(&checkout.storage)?;
        drop(state.checkout.take());
        checkout.retain(None);
        state.checkout = Some(checkout);
        state.available = true;
        state.error = None;
        state.last_read_check = Some(Instant::now());
        state.token = token();
        Ok(Self::snapshot(&state))
    }
    pub fn disconnect(&self, expected: Option<&str>) -> Result<WorkspaceStatus, String> {
        let mut state = self.state.write().map_err(err)?;
        if Some(state.token.as_str()) != expected {
            return Err("Выбранная база изменилась. Повторите переключение.".into());
        }
        if state.pending.is_some() {
            return Err("Сначала подтвердите подготовленную публикацию общей базы.".into());
        }
        self.save_selection(&Selection::default())?;
        state.selection = Selection::default();
        state.retention_warning = None;
        *self.sessions.lock().map_err(err)? = state.personal.folder_import_cancellation();
        state.checkout = None;
        state.last_read_check = None;
        state.available = true;
        state.error = None;
        state.token = token();
        Ok(Self::snapshot(&state))
    }
    fn unavailable(state: &mut State, error: String) {
        state.last_read_check = None;
        if state.available {
            state.token = token();
        }
        state.available = false;
        state.error = Some(error);
    }
    fn latest(&self, state: &mut State) -> Result<(), String> {
        state.last_read_check = None;
        if state.selection.folder.is_none() {
            return Ok(());
        }
        if state.pending.is_some() {
            return Err("Публикация не подтверждена. Повторите синхронизацию; новые изменения заблокированы.".into());
        }
        let head = match Self::check_trust(&state.selection) {
            Ok(head) => head,
            Err(error) => {
                Self::unavailable(state, error.clone());
                return Err(error);
            }
        };
        if let Err(error) = Self::check_generation(&state.selection, head) {
            Self::unavailable(state, error.clone());
            return Err(error);
        }
        if !state.available || state.checkout.as_ref().map(|checkout| checkout.snapshot.generation()) != Some(head) {
            if let Err(error) = self.pull(state) {
                Self::unavailable(state, error.clone());
                return Err(error);
            }
            state.token = token();
            return Err(
                "Общая база обновилась. Обновите данные и повторите выбор или предпросмотр.".into(),
            );
        }
        state.last_read_check = Some(Instant::now());
        Ok(())
    }
    pub fn sync(&self) -> Result<WorkspaceStatus, String> {
        let mut state = self.state.write().map_err(err)?;
        if state.selection.folder.is_none() {
            return Ok(Self::snapshot(&state));
        }
        if state.pending.is_some() {
            if let Err(error) = self.finish_pending(&mut state) {
                Self::unavailable(&mut state, error);
                return Ok(Self::snapshot(&state));
            }
        }
        if let Err(error) = self.latest(&mut state) {
            if !state.available {
                state.error = Some(error);
            }
        }
        Ok(Self::snapshot(&state))
    }
    pub fn discard_pending(
        &self,
        workspace_token: Option<&str>,
    ) -> Result<WorkspaceStatus, String> {
        let mut state = self.state.write().map_err(err)?;
        if workspace_token != Some(state.token.as_str()) {
            return Err("Выбранная база изменилась. Повторите проверку состояния.".into());
        }
        let prepared = state.pending.as_ref().ok_or("Нет неподтверждённой публикации.")?;
        if let Some(publication) = &prepared.publication {
            publication.check_discard()?;
        }
        let pending = self.pending_dir(&state)?;
        if pending.exists() {
            fs::rename(
                &pending,
                self.cache_dir(&state)?
                    .join(format!("abandoned-{}", token())),
            )
            .map_err(err)?;
        }
        state.pending = None;
        state.token = token();
        if let Err(error) = self.pull(&mut state) {
            Self::unavailable(&mut state, error);
        }
        Ok(Self::snapshot(&state))
    }
    fn describe_reset(state: &State, expected_token: &str) -> Result<WorkspaceResetPreview, String> {
        if state.token != expected_token {
            return Err("Выбранная база изменилась. Повторите проверку состояния.".into());
        }
        if state.pending.is_some() {
            return Err("Сначала завершите неподтверждённую публикацию общей базы.".into());
        }
        let folder = state.selection.folder.as_ref().ok_or("Общая папка не выбрана.")?;
        let found = shared_folder::head(folder)?;
        let confirmed = state.selection.highest_generation;
        if found > confirmed {
            return Err("Общая база обновилась. Синхронизируйте её перед сбросом.".into());
        }
        // An unreadable directory, partial loss, a changed digest, or a
        // different generation are not permission to start an empty share.
        if state.selection.parts_checkout {
            Self::check_trust(&state.selection)?;
            if !state.available || state.checkout.as_ref().map(|copy| copy.snapshot.generation()) != Some(found) {
                return Err("Синхронизируйте проверенную рабочую копию F-32 перед сбросом.".into());
            }
        } else if found != 0 || confirmed == 0 {
            Self::check_trust(&state.selection)?;
        } else if state.selection.highest_digest.is_none() {
            return Err("Не удалось подтвердить исходное состояние общей базы.".into());
        }
        Ok(WorkspaceResetPreview {
            folder: folder.to_string_lossy().into_owned(),
            confirmed_generation: confirmed,
            found_generation: found,
        })
    }
    pub fn preview_reset(&self, expected_token: &str) -> Result<WorkspaceResetPreview, String> {
        let state = self.state.read().map_err(err)?;
        Self::describe_reset(&state, expected_token)
    }

    fn describe_parts_activation(state: &State, expected_token: &str) -> Result<PartsActivationPreview, String> {
        Self::checked_workspace(state, Some(expected_token))?;
        if !state.available || state.pending.is_some() || state.selection.parts_checkout {
            return Err("Общая база недоступна для активации F-32.".into());
        }
        let generation = Self::check_trust(&state.selection)?;
        let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        if checkout.snapshot.generation() != generation {
            return Err("Общая база обновилась. Синхронизируйте её и повторите подтверждение.".into());
        }
        Ok(PartsActivationPreview {
            folder: state.selection.folder.as_ref().ok_or("Общая папка не выбрана.")?.to_string_lossy().into_owned(),
            generation,
            revision: checkout.storage.revision()?,
            digest: checkout.snapshot.verified_digest().ok_or("Для активации нужно исходное поколение общей базы.")?,
        })
    }

    pub fn preview_parts_activation(&self, expected_token: &str) -> Result<PartsActivationPreview, String> {
        let state = self.state.read().map_err(err)?;
        Self::describe_parts_activation(&state, expected_token)
    }

    /// Explicit activation for the reviewed folder and legacy snapshot.
    pub fn activate_parts(
        &self, expected_token: &str, expected: &PartsActivationPreview, clients_confirmed: bool,
    ) -> Result<PartsActivationReceipt, String> {
        if !clients_confirmed {
            return Err("Подтвердите обновление всех компьютеров, которые используют эту папку.".into());
        }
        let _action = WorkspaceAction::enter(self)?;
        let mut state = self.state.write().map_err(err)?;
        if Self::describe_parts_activation(&state, expected_token)? != *expected {
            return Err("Общая база изменилась. Повторите подтверждение активации F-32.".into());
        }
        let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        let backup = self.retain_reserve(&checkout.storage, "f32-activation-backups", "legacy.sqlite3")?;
        let mut candidate = checkout.snapshot.fork(&checkout.storage, &self.cache_dir(&state)?)?;
        report_parts::migrate_v4(&mut candidate.storage.connect()?)?;
        candidate.storage.parts_checkout = true;
        checkout.storage.folder_import_cancellation().stop()?;
        state.pending = Some(Pending {
            candidate: Some(candidate),
            publication: None,
            reserve: Some(PendingReserve::Activation(backup.clone())),
        });
        if let Err(error) = self.finish_pending(&mut state) {
            Self::unavailable(&mut state, error.clone());
            return Err(format!("Активация F-32 не подтверждена: {error} Проверьте состояние публикации."));
        }
        state.token = token();
        Ok(PartsActivationReceipt { status: Self::snapshot(&state), backup_path: backup.to_string_lossy().into_owned() })
    }
    pub fn set_snapshot_retention(&self, expected_token: &str, enabled: bool) -> Result<WorkspaceStatus, String> {
        let mut state = self.state.write().map_err(err)?;
        if state.token != expected_token {
            return Err("Выбранная база изменилась. Откройте настройки повторно.".into());
        }
        self.latest(&mut state)?;
        if state.selection.parts_checkout {
            return Err(PARTS_RETENTION.into());
        }
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        let result = shared_folder::retention::configure(folder, enabled, state.selection.highest_generation,
            state.selection.highest_digest.as_deref());
        state.retention_warning = result.as_ref().err().cloned();
        result?;
        Ok(Self::snapshot(&state))
    }
    pub fn reset_shared(&self, expected_token: &str, expected: &WorkspaceResetPreview) -> Result<WorkspaceStatus, String> {
        let mut state = self.state.write().map_err(err)?;
        if Self::describe_reset(&state, expected_token)? != *expected {
            return Err("Состояние общей папки изменилось. Повторите подтверждение сброса.".into());
        }
        let folder = state.selection.folder.as_ref().ok_or("Общая папка не выбрана.")?;
        let cache = self.cache_dir(&state)?;
        let (candidate, reserve) = if state.selection.parts_checkout {
            let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
            let path = self.retain_reserve(&checkout.storage, "f32-reset-backups", "before-reset.sqlite3")?;
            let verification = state.personal.restore_preview(&path)?.verification;
            let directory = path.parent().ok_or("Не найдена папка резерва F-32.")?;
            let receipt = serde_json::json!({
                "folder": expected.folder,
                "generation": expected.confirmed_generation,
                "snapshotSha256": checkout.snapshot.verified_digest().ok_or("Не подтверждён снимок резерва F-32.")?,
                "sqliteVerification": verification,
            });
            super::file_publish::write_new_file_before(&directory.join("generation.json"),
                |output| serde_json::to_writer(output, &receipt).map_err(err), || {})?;
            #[cfg(unix)]
            fs::File::open(directory).and_then(|dir| dir.sync_all()).map_err(err)?;
            let candidate = checkout.empty_parts_successor(&cache)?;
            (candidate, Some(PendingReserve::Reset { path, verification }))
        } else {
            let candidate = Checkout::empty_successor(folder, &cache, expected.confirmed_generation,
                state.selection.highest_digest.as_deref(), expected.found_generation != expected.confirmed_generation)?;
            (candidate, None)
        };
        if let Some(config) = &state.selection.config {
            candidate.storage.install_local_config(config)?;
        }
        state.pending = Some(Pending { candidate: Some(candidate), publication: None, reserve });
        if let Err(error) = self.finish_pending(&mut state) {
            Self::unavailable(&mut state, error.clone());
            return Err(format!("Сброс не подтверждён общей папкой: {error} Проверьте состояние публикации."));
        }
        state.token = token();
        Ok(Self::snapshot(&state))
    }

    fn retain_reserve(&self, storage: &Storage, name: &str, filename: &str) -> Result<PathBuf, String> {
        let root = self.root.join(name);
        fs::create_dir_all(&root).map_err(err)?;
        let reserve = tempfile::tempdir_in(&root).map_err(err)?;
        storage.backup_sqlite_verified(&reserve.path().join(filename))?;
        let path = reserve.keep();
        #[cfg(unix)]
        for directory in [&path, &root, &self.root] {
            fs::File::open(directory).and_then(|dir| dir.sync_all()).map_err(err)?;
        }
        Ok(path.join(filename))
    }

    fn finish_pending(&self, state: &mut State) -> Result<(), String> {
        let directory = self.pending_dir(state)?;
        let pending = state
            .pending
            .as_mut()
            .ok_or("Нет подготовленной публикации.")?;
        if pending.publication.is_none() {
            let candidate = pending
                .candidate
                .as_ref()
                .ok_or("Рабочая копия публикации недоступна.")?;
            let mut publication = match &pending.reserve {
                Some(PendingReserve::Activation(_)) => candidate.snapshot.prepare_parts_activation(&candidate.storage)?,
                Some(PendingReserve::Reset { verification, .. }) => {
                    candidate.snapshot.prepare_parts_reset(&candidate.storage, verification.clone())?
                }
                None | Some(PendingReserve::Replacement(_)) => candidate.snapshot.prepare_publication(&candidate.storage)?,
            };
            if let Some(PendingReserve::Replacement(backup)) = &pending.reserve {
                publication.replacement_backup = Some(backup.clone());
            }
            if publication.is_parts() {
                let parent = directory.parent().ok_or("Не найдена папка ожидающей публикации.")?;
                let staging = tempfile::tempdir_in(parent).map_err(err)?;
                candidate.storage.backup_sqlite_verified(&staging.path().join("working.sqlite3"))?;
                match &pending.reserve {
                    Some(PendingReserve::Activation(path)) => fs::hard_link(path, staging.path().join("legacy.sqlite3")).map_err(err)?,
                    Some(PendingReserve::Reset { path, .. }) => fs::hard_link(path, staging.path().join("before-reset.sqlite3")).map_err(err)?,
                    None | Some(PendingReserve::Replacement(_)) => {}
                }
                publication.persist(staging.path())?;
                #[cfg(not(windows))]
                fs::rename(staging.path(), &directory).map_err(err)?;
                #[cfg(windows)]
                shared_folder::move_write_through(staging.path(), &directory).map_err(err)?;
            } else {
                fs::create_dir_all(&directory).map_err(err)?;
                publication.persist(&directory)?;
            }
            pending.publication = Some(publication);
        }
        let publication = pending.publication.as_ref().unwrap();
        if !publication.is_parts_activation() && publication.is_parts() != state.selection.parts_checkout {
            return Err("Формат ожидающей публикации не соответствует подтверждённой общей базе.".into());
        }
        let reserve = if publication.is_parts_activation() {
            Some(("legacy.sqlite3", super::STORAGE_SCHEMA_VERSION, None))
        } else {
            publication.parts_reset_backup().map(|expected|
                ("before-reset.sqlite3", report_parts::PARTS_SCHEMA_VERSION, Some(expected)))
        };
        if let Some((filename, expected_version, expected_verification)) = reserve {
            let backup = directory.join(filename);
            let checked = state.personal.restore_preview(&backup)?;
            if expected_verification.is_some_and(|expected| checked.verification != expected) {
                return Err("Резервная копия перед сбросом F-32 изменилась. Сброс остановлен.".into());
            }
            let conn = rusqlite::Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(err)?;
            let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(err)?;
            if version != expected_version {
                return Err("Версия резервной копии не соответствует подтверждённой операции F-32.".into());
            }
        }
        #[cfg(unix)]
        if publication.is_parts() {
            let parent = directory.parent().ok_or("Не найдена папка ожидающей публикации.")?;
            fs::File::open(parent).and_then(|directory| directory.sync_all()).map_err(err)?;
        }
        let generation = publication.publish()?;
        if generation >= state.selection.highest_generation {
            state.selection.highest_generation = generation;
            state.selection.highest_digest = Some(pending.publication.as_ref().unwrap().digest());
            state.selection.parts_checkout = publication.is_parts();
        }
        if let Some(mut candidate) = pending.candidate.take() {
            let publication = pending.publication.as_ref().unwrap();
            candidate.snapshot.confirm_publication(generation, publication)?;
            self.update_import_workspace(&candidate.storage)?;
            drop(state.checkout.take());
            candidate.retain(Some(publication));
            state.checkout = Some(candidate);
        } else {
            self.pull(state)?;
        }
        self.save_selection(&state.selection)?;
        // Remove only this runtime's private publication journal after confirmation.
        fs::remove_dir_all(&directory).map_err(err)?;
        state.pending = None;
        state.last_read_check = None;
        state.available = true;
        state.error = None;
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        if !state.selection.parts_checkout {
            state.retention_warning = shared_folder::retention::maintain(folder, state.selection.highest_generation,
                state.selection.highest_digest.as_deref()).err();
        }
        Ok(())
    }
    fn checked_workspace(state: &State, expected: Option<&str>) -> Result<(), String> {
        if expected != Some(state.token.as_str()) {
            return Err("Выбранная база изменилась. Обновите данные и повторите действие.".into());
        }
        Ok(())
    }

    pub fn poll_excel_folder(&self, workspace_token: Option<&str>) -> Result<serde_json::Value, String> {
        let _action = WorkspaceAction::enter(self)?;
        let (config, revision) = {
            let state = self.state.read().map_err(err)?;
            Self::checked_workspace(&state, workspace_token)?;
            if !state.available || state.pending.is_some() {
                return Err("Общая база недоступна.".into());
            }
            let store = if state.selection.folder.is_none() {
                &state.personal
            } else {
                &state.checkout.as_ref().ok_or("Общая база недоступна.")?.storage
            };
            store.excel_listing_source()?
        };
        // A watcher only needs a change hint. The explicit listing and
        // import still verify the selected database and relevant revisions.
        let listing = Storage::scan_excel_listing(config, revision)?;
        let state = self.state.read().map_err(err)?;
        Self::checked_workspace(&state, workspace_token)?;
        Ok(listing)
    }

    fn can_read_cached(state: &State) -> bool {
        state.available && state.pending.is_none()
            && state.last_read_check.is_some_and(|checked| checked.elapsed() < READ_CHECK_INTERVAL)
    }

    pub(crate) fn execute_cached_read<T>(
        &self,
        expected: Option<&str>,
        control: Option<&AnalysisReadControl>,
        action: impl FnOnce(&Storage) -> Result<T, AnalysisReadError>,
    ) -> Result<T, AnalysisReadError> {
        let _action = WorkspaceAction::enter(self)?;
        loop {
            let state = match control {
                Some(control) => control.wait_for_lock(|| self.state.try_read())?,
                None => self.state.read().map_err(err)?,
            };
            Self::checked_workspace(&state, expected).map_err(|_| AnalysisReadError::WorkspaceChanged)?;
            if state.selection.folder.is_none() {
                return action(&state.personal);
            }
            if Self::can_read_cached(&state) {
                let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
                // Concurrent queries share this generation. The read guard
                // pins its working directory until their SQLite handles close.
                return action(&checkout.storage);
            }
            drop(state);
            let mut state = match control {
                Some(control) => control.wait_for_lock(|| self.state.try_write())?,
                None => self.state.write().map_err(err)?,
            };
            Self::checked_workspace(&state, expected).map_err(|_| AnalysisReadError::WorkspaceChanged)?;
            if !Self::can_read_cached(&state) {
                if let Err(error) = self.latest(&mut state) {
                    if state.available && expected != Some(state.token.as_str()) {
                        return Err(AnalysisReadError::WorkspaceChanged);
                    }
                    return Err(error.into());
                }
            }
        }
    }

    pub fn execute<T>(
        &self,
        workspace_token: Option<&str>,
        access: Access,
        action: impl FnOnce(&Storage) -> Result<T, String>,
    ) -> Result<T, String> {
        self.execute_inner(workspace_token, access, false, action)
    }

    pub fn edit_report_independent_settings(
        &self,
        workspace_token: Option<&str>,
        revision: i64,
        edit: ReportIndependentEdit,
    ) -> Result<ManagementReceipt, String> {
        self.execute_inner(workspace_token, Access::Write, true, |store| {
            use ReportIndependentEdit::*;
            match edit {
                CreateEmptyGroup { id, name } => store.unified_save_group(revision, None, &id, &name, &[]),
                CreateGroupUnder { id, name, parent } => {
                    store.unified_group_tree_edit(revision, GroupTreeEdit::Create { id, name, parent })
                }
                MoveGroup { group, parent } => {
                    store.unified_group_tree_edit(revision, GroupTreeEdit::Move { group, parent })
                }
                RenameGroup { handle, name } => {
                    if name.trim().is_empty() || name.len() > 1024 {
                        return Err("Group name must contain 1..1024 UTF-8 bytes".into());
                    }
                    let mut editor = store.management_begin_settings(
                        revision, 256 * 1024 * 1024, Arc::new(ManagementJob::new()),
                    )?;
                    editor.rename_group(handle, &name)?;
                    store.management_commit_settings(editor)
                }
                SaveGroupMembers { handle, id, name, works } => {
                    if store.parts_checkout {
                        store.unified_save_existing_group_preserving_groups(revision, handle, &id, &name, &works)
                    } else {
                        store.unified_save_group(revision, Some(handle), &id, &name, &works)
                    }
                }
                AddCatalogEntry { work, organization } => {
                    if work.trim().is_empty() {
                        return Err("Введите название.".into());
                    }
                    let mut editor = store.management_begin_settings(
                        revision, 256 * 1024 * 1024, Arc::new(ManagementJob::new()),
                    )?;
                    editor.create_catalog(&work, organization.as_deref())?;
                    store.management_commit_settings(editor)
                }
            }
        })
    }

    pub fn add_catalog_from_workbook(
        &self,
        workspace_token: Option<&str>,
        revision: i64,
        source: &Path,
        hash: &str,
        confirmed: bool,
    ) -> Result<UnifiedCatalogReceipt, String> {
        self.execute_inner(workspace_token, Access::Write, true, |store| {
            store.unified_catalog_apply(revision, source, hash, confirmed)
        })
    }

    // The exception is private to the fixed operations above. Callers of
    // execute cannot opt in, even if they already have a valid workspace token.
    fn execute_inner<T>(
        &self,
        workspace_token: Option<&str>,
        access: Access,
        report_independent_edit: bool,
        action: impl FnOnce(&Storage) -> Result<T, String>,
    ) -> Result<T, String> {
        if access == Access::CachedRead {
            return self.execute_cached_read(workspace_token, None, |store| Ok(action(store)?))
                .map_err(Into::into);
        }
        let _action = WorkspaceAction::enter(self)?;
        let mut state = self.state.write().map_err(err)?;
        Self::checked_workspace(&state, workspace_token)?;
        if access != Access::CachedIndex || !Self::can_read_cached(&state) {
            self.latest(&mut state)?;
        }
        if !state.available {
            return Err(state
                .error
                .clone()
                .unwrap_or_else(|| "База недоступна.".into()));
        }
        if state.selection.folder.is_none() {
            if matches!(access, Access::Write | Access::ManualPeriodWrite | Access::Local) {
                state.personal.ensure_personal_writable()?;
            }
            return action(&state.personal);
        }
        if access == Access::PersonalOnly {
            return Err("Восстановление при перезапуске доступно только для личной базы.".into());
        }
        let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        if !matches!(access, Access::Write | Access::ManualPeriodWrite) {
            let result = action(&checkout.storage);
            if access == Access::Local {
                state.selection.config = Some(checkout.storage.local_config()?);
                self.save_selection(&state.selection)?;
            }
            return result;
        }
        if checkout.storage.parts_checkout && access != Access::ManualPeriodWrite && !report_independent_edit {
            return Err(shared_folder::PARTS_READ_ONLY.into());
        }
        let mut candidate = checkout.snapshot.fork(&checkout.storage, &self.cache_dir(&state)?)?;
        candidate.storage.inherit_folder_import(&checkout.storage);
        let value = action(&candidate.storage)?;
        state.selection.config = Some(candidate.storage.local_config()?);
        self.save_selection(&state.selection)?;
        self.publish_candidate(&mut state, candidate)?;
        Ok(value)
    }

    /// Apply a reviewed day part only to an already active shared F-32 checkout.
    pub fn apply_shared_day_part(
        &self,
        workspace_token: Option<&str>,
        revision: i64,
        part: &DayPart<'_>,
        confirm_other_source: bool,
    ) -> Result<PartChange, String> {
        let _action = WorkspaceAction::enter(self)?;
        let mut state = self.state.write().map_err(err)?;
        Self::checked_workspace(&state, workspace_token)?;
        self.latest(&mut state)?;
        let checkout = state.checkout.as_ref()
            .filter(|checkout| state.available && checkout.storage.parts_checkout)
            .ok_or("Для записи частей требуется уже активированная общая база F-32.")?;
        let candidate = checkout.snapshot.fork(&checkout.storage, &self.cache_dir(&state)?)?;
        let change = report_parts::apply_day_part(&mut candidate.storage.connect()?,
            revision, part, confirm_other_source)?;
        if change == PartChange::Published {
            self.publish_candidate(&mut state, candidate)?;
        }
        Ok(change)
    }

    fn publish_candidate(&self, state: &mut State, candidate: Checkout) -> Result<(), String> {
        self.publish_candidate_with_reserve(state, candidate, None)
    }

    fn publish_candidate_with_reserve(&self, state: &mut State, candidate: Checkout, reserve: Option<PendingReserve>) -> Result<(), String> {
        state.pending = Some(Pending {
            candidate: Some(candidate),
            publication: None,
            reserve,
        });
        if let Err(error) = self.finish_pending(state) {
            Self::unavailable(state, error.clone());
            return Err(format!("Изменения пока не подтверждены общей папкой: {error} Повторите синхронизацию; не повторяйте импорт."));
        }
        Ok(())
    }
    /// Keep the schedule and its verified snapshots local to this installation.
    pub fn scheduled_backup(
        &self, workspace_token: Option<&str>, enabled: Option<bool>,
    ) -> Result<super::ScheduledBackupStatus, String> {
        let key = {
            let state = self.state.read().map_err(err)?;
            if workspace_token != Some(state.token.as_str()) {
                return Err("Выбранная база изменилась. Обновите данные и повторите действие.".into());
            }
            match state.selection.folder.as_ref() {
                Some(folder) => format!("shared-{:x}", Sha256::digest(folder.to_string_lossy().as_bytes())),
                None => "personal".into(),
            }
        };
        self.execute(workspace_token, Access::Read, |store| {
            store.scheduled_backup(&self.root, &key, enabled)
        })
    }

    fn with_transfer_stores<T>(
        &self, workspace_token: Option<&str>,
        action: impl FnOnce(&Storage, &Storage) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self.state.write().map_err(err)?;
        if workspace_token != Some(state.token.as_str()) {
            return Err("Выбранная база изменилась. Повторите предпросмотр.".into());
        }
        if state.selection.folder.is_none() {
            return Err("Подключите общую базу для переноса отчётов.".into());
        }
        self.latest(&mut state)?;
        let shared = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        if shared.storage.parts_checkout || state.personal.personal_parts_read_only {
            return Err(PARTS_TRANSFER.into());
        }
        action(&state.personal, &shared.storage)
    }

    pub fn preview_report_transfer(
        &self, workspace_token: Option<&str>, page: usize,
        direction: TransferDirection, period: Option<&TransferPeriod>,
    ) -> Result<TransferPreview, String> {
        self.with_transfer_stores(workspace_token, |personal, shared| match direction {
            TransferDirection::ToShared => shared.report_transfer_preview(personal, page, direction, period),
            TransferDirection::ToPersonal => personal.report_transfer_preview(shared, page, direction, period),
        })
    }

    #[cfg(test)]
    pub fn preview_personal_transfer(
        &self, workspace_token: Option<&str>, page: usize,
    ) -> Result<TransferPreview, String> {
        self.preview_report_transfer(workspace_token, page, TransferDirection::ToShared, None)
    }

    #[cfg(test)]
    pub fn apply_personal_transfer(
        &self, workspace_token: Option<&str>,
        source_revision: i64, target_revision: i64, selected_ids: Vec<String>,
    ) -> Result<TransferReceipt, String> {
        self.apply_report_transfer(workspace_token, source_revision, target_revision, selected_ids, TransferDirection::ToShared)
    }

    pub fn apply_report_transfer(
        &self, workspace_token: Option<&str>, source_revision: i64, target_revision: i64,
        selected_ids: Vec<String>, direction: TransferDirection,
    ) -> Result<TransferReceipt, String> {
        let backup_dir = self.root.join("transfer-backups");
        if direction == TransferDirection::ToPersonal {
            // A copy into personal SQLite does not publish a new team generation.
            return self.with_transfer_stores(workspace_token, |personal, shared| {
                personal.import_selected_reports(shared, source_revision, target_revision,
                    &selected_ids, &backup_dir, direction)
            });
        }
        let personal_root = {
            let state = self.state.read().map_err(err)?;
            if state.selection.folder.is_none() {
                return Err("Перенос доступен только при подключённой общей базе.".into());
            }
            if state.selection.parts_checkout || state.personal.personal_parts_read_only {
                return Err(PARTS_TRANSFER.into());
            }
            state.personal.root.clone()
        };
        self.execute(workspace_token, Access::Write, move |shared| {
            let personal = Storage::new(personal_root)?;
            shared.import_selected_reports(
                &personal, source_revision, target_revision, &selected_ids, &backup_dir, direction
            )
        })
    }

    fn update_import_workspace(&self, storage: &Storage) -> Result<(), String> {
        let mut sessions = self.sessions.lock().map_err(err)?;
        if storage.parts_checkout {
            sessions.stop()?;
        }
        *sessions = storage.folder_import_cancellation();
        Ok(())
    }

    pub fn close_window(&self, owner: &str) {
        // Cancellation is independent of the data lock: an import may hold that
        // lock while waiting for SQLite or parsing a large workbook.
        if let Ok(sessions) = self.sessions.lock() {
            sessions.close_window(owner);
        }
    }
}
impl Storage {
    fn local_config(&self) -> Result<Config, String> {
        self.config(&self.connect()?)
    }
    fn install_local_config(&self, config: &Config) -> Result<(), String> {
        let mut connection = self.connect()?;
        let tx = connection.transaction().map_err(err)?;
        let config = serde_json::to_string(config).map_err(err)?;
        if super::read_key(&tx, "config")?.as_deref() != Some(&config) {
            super::insert_key(&tx, "config", &config)?;
        }
        tx.commit().map_err(err)
    }
}

#[cfg(test)]
#[path = "shared_runtime_tests.rs"]
pub(in crate::storage) mod tests;
