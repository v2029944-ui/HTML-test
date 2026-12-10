//! One checked-out data workspace per desktop process. Network files are transport only.
use super::shared_folder::{self, shared_return::{self, SharedReturnReceipt, SharedReturnReview}, Checkout, Publication, ReplacementBackup};
use super::report_parts;
pub use super::report_parts::{DayPart, PartChange, PartRow};
use super::{err, AnalysisReadControl, AnalysisReadError, Config, GroupTreeEdit, ManagementJob,
    ManagementReceipt, MetricImport, MetricReceipt, MetricReview, Storage, TransferDirection, TransferPeriod, TransferPreview, TransferReceipt, TransferSelection,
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
pub(crate) use parts_import::PersonalLegacyReplacement;
pub use parts_import::{LegacyReplacementChoice, LegacyReplacementReview, PartsDayReview, PartsImportConfirmation, PartsImportReview, PartsSource, PartsWorkbook};

const PENDING_DIRECTORY: &str = "pending";
const ADMISSION_DIRECTORY: &str = "pending-admission";
const PENDING_STATUS: &str = "Есть неподтверждённая публикация общей базы. Нажмите «Повторить».";
const READ_CHECK_INTERVAL: Duration = Duration::from_secs(2);
const PARTS_RETENTION: &str = "Для F-32 очистка приостановлена. Маркер, снимок активации и цепочка поколений сохраняются.";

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
/// source tables alone. F-32 applies membership changes without pruning groups.
pub enum ReportIndependentEdit {
    CreateEmptyGroup { id: String, name: String },
    CreateGroupWithMembers { id: String, name: String, works: Vec<String> },
    AssignWorks { works: Vec<String>, group: Option<i64> },
    CreateGroupUnder { id: String, name: String, parent: Option<i64> },
    MoveGroup { group: i64, parent: Option<i64> },
    RenameGroup { handle: i64, name: String },
    SaveGroupMembers { handle: i64, id: String, name: String, works: Vec<String> },
    AddCatalogEntry { work: String, organization: Option<String> },
    UpdateCatalogEntry { handle: i64, work: String, organization: Option<String> },
}

impl ReportIndependentEdit {
    // Use the same staging editor in personal v6 and shared F-32 candidates.
    // Membership edits must never implicitly delete another group.
    pub(in crate::storage) fn stage_settings(
        self, store: &Storage, revision: i64,
    ) -> Result<super::management::SettingsEditor, String> {
        use ReportIndependentEdit::*;
        let edit = match self {
            CreateEmptyGroup { id, name } =>
                return store.stage_group_preserving_groups(revision, None, &id, &name, &[]),
            CreateGroupWithMembers { id, name, works } =>
                return store.stage_group_preserving_groups(revision, None, &id, &name, &works),
            SaveGroupMembers { handle, id, name, works } =>
                return store.stage_group_preserving_groups(revision, Some(handle), &id, &name, &works),
            AssignWorks { works, group } =>
                return store.stage_assignment_preserving_groups(revision, &works, group),
            CreateGroupUnder { id, name, parent } => return store
                .stage_group_tree(revision, GroupTreeEdit::Create { id, name, parent })
                .map(|(editor, _)| editor),
            MoveGroup { group, parent } => return store
                .stage_group_tree(revision, GroupTreeEdit::Move { group, parent })
                .map(|(editor, _)| editor),
            RenameGroup { handle, name } => {
                if name.trim().is_empty() || name.len() > 1024 {
                    return Err("Group name must contain 1..1024 UTF-8 bytes".into());
                }
                super::SettingsEdit::RenameGroup { handle, name }
            }
            AddCatalogEntry { work, organization } => {
                if work.trim().is_empty() {
                    return Err("Введите название.".into());
                }
                super::SettingsEdit::CreateCatalog { work, organization }
            }
            UpdateCatalogEntry { handle, work, organization } =>
                super::SettingsEdit::UpdateCatalog { handle, work, organization },
        };
        let mut editor = store.management_begin_settings(
            revision, 256 * 1024 * 1024, Arc::new(ManagementJob::new()),
        )?;
        editor.apply(edit)?;
        Ok(editor)
    }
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
    pub auto_import_blocked: bool,
    /// Source filters require a verified shared checkout or a validated personal v6.
    /// In either legacy mode, keep using the existing daily reads.
    pub daily_source_filters: bool,
    pub personal_excel: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic_personal_excel: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic_personal_switch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub personal_switch_available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_parts_activation_smoke: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_parts_activation_available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_parts_return_available: Option<bool>,
    pub workspace_token: String,
    pub retention_enabled: bool,
    pub retention_limit: Option<usize>,
    pub retention_warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<SharedStartupTimings>,
}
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
enum PartsWrite {
    Deny,
    Allowed,
    Reviewed(Option<u64>),
}
enum PendingReserve {
    Activation { path: PathBuf, verification: String },
    Reset { path: PathBuf, verification: String },
    Replacement(shared_folder::ReplacementBackup),
}
struct State {
    personal: Storage,
    personal_excel: bool,
    #[cfg(feature = "ci-webview2")]
    diagnostic_personal_excel: bool,
    #[cfg(feature = "ci-webview2")]
    shared_parts_activation_smoke: bool,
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
        // Keep the trusted root in the same form returned by Windows file
        // handles. Do not resolve the admission directory at the point of use.
        #[cfg(windows)]
        let root = fs::canonicalize(root).map_err(err)?;
        check_local_cache(&root)?;
        fs::create_dir_all(root.join("shared-cache")).map_err(err)?;
        let personal = Storage::new_personal(personal_root)?;
        let (selection, selection_error) = match fs::read(root.join("shared-workspace.json")) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(selection) => (selection, None),
                Err(_) => (Selection::default(), Some(
                    "Настройки подключения к общей базе повреждены. Открыта личная база. Настройки и ожидающие публикации общей базы сохранены.".into(),
                )),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Selection::default(), None),
            Err(e) => (Selection::default(), Some(format!(
                "Не удалось прочитать настройки подключения к общей базе: {e}. Открыта личная база. Настройки и ожидающие публикации общей базы сохранены."
            ))),
        };
        let sessions = Mutex::new(personal.folder_import_cancellation());
        let runtime = Self {
            root,
            sessions,
            state: RwLock::new(State {
                personal,
                personal_excel: false,
                #[cfg(feature = "ci-webview2")]
                diagnostic_personal_excel: false,
                #[cfg(feature = "ci-webview2")]
                shared_parts_activation_smoke: false,
                selection,
                checkout: None,
                pending: None,
                available: true,
                error: selection_error,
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
                let cache = runtime.cache_dir(&state)?;
                let folder = state.selection.folder.as_deref().unwrap();
                match Self::recover_pending(folder, &cache) {
                    Ok(pending) => state.pending = pending,
                    Err(error) => {
                        state.pending = Some(Pending {
                            candidate: None, publication: None, reserve: None,
                        });
                        state.available = false;
                        state.error = Some(error);
                    }
                }
                if state.pending.is_some() {
                    state.available = false;
                    if state.error.is_none() {
                        state.error = Some(PENDING_STATUS.into());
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
    fn pending_location(cache: &Path) -> Result<Option<PathBuf>, String> {
        let pending = cache.join(PENDING_DIRECTORY);
        let admission = cache.join(ADMISSION_DIRECTORY);
        match (pending.try_exists().map_err(err)?, admission.try_exists().map_err(err)?) {
            (true, true) => Err("Обнаружены две локальные записи ожидающей публикации. Сохраните обе для проверки.".into()),
            (true, false) => Ok(Some(pending)),
            (false, true) => Ok(Some(admission)),
            (false, false) => Ok(None),
        }
    }
    fn recover_pending(folder: &Path, cache: &Path) -> Result<Option<Pending>, String> {
        let Some(location) = Self::pending_location(cache)? else { return Ok(None) };
        let publication = Publication::resume(folder, &location)?;
        let admitted = location != cache.join(ADMISSION_DIRECTORY);
        if !admitted && !publication.is_parts() {
            return Err("Подготовленный допуск относится не к F-32.".into());
        }
        Ok(Some(Pending {
            candidate: None,
            publication: admitted.then_some(publication),
            reserve: None,
        }))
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

    #[cfg(feature = "ci-webview2")]
    pub(crate) fn allow_shared_parts_activation_smoke(&self) -> Result<(), String> {
        self.state.write().map_err(err)?.shared_parts_activation_smoke = true;
        Ok(())
    }

    pub(crate) fn bind_personal_excel(&self, lease: &super::AppRestoreLock) -> Result<(), String> {
        let mut state = self.state.write().map_err(err)?;
        if state.personal.personal_parts_read_only {
            lease.bind_personal_excel(&state.personal)?;
            state.personal_excel = true;
        }
        Ok(())
    }

    pub(crate) fn ordinary_parts_activation_available(&self) -> Result<bool, String> {
        let state = self.state.read().map_err(err)?;
        Ok(Self::can_activate_parts(&state))
    }

    fn can_activate_parts(state: &State) -> bool {
        cfg!(all(windows, not(feature = "ci-webview2"))) && state.selection.folder.is_some()
            && state.available && state.pending.is_none() && !state.selection.parts_checkout
            && state.checkout.as_ref().is_some_and(|checkout| checkout.snapshot.generation() > 0)
    }

    fn snapshot(state: &State) -> WorkspaceStatus {
        let parts = state.selection.parts_checkout;
        let managed = state.selection.folder.as_deref().filter(|_| parts)
            .map(shared_folder::retention::managed_parts).transpose();
        let retention_supported = !parts || matches!(managed, Ok(Some(true)));
        let retention = state.selection.folder.as_deref().filter(|_| state.available && retention_supported)
            .map(shared_folder::retention::enabled).transpose();
        #[cfg(feature = "ci-webview2")]
        let diagnostic_switch = state.diagnostic_personal_excel && state.selection.folder.is_none();
        #[cfg(not(feature = "ci-webview2"))]
        let diagnostic_switch = false;
        #[cfg(feature = "ci-webview2")]
        let shared_smoke = state.shared_parts_activation_smoke;
        #[cfg(not(feature = "ci-webview2"))]
        let shared_smoke = false;
        let personal_excel = state.selection.folder.is_none() && state.personal_excel;
        let diagnostic_personal = diagnostic_switch && personal_excel;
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
            auto_import_blocked: if state.selection.folder.is_some() { parts } else { state.personal.personal_parts_read_only },
            daily_source_filters: state.available && state.pending.is_none()
                && (personal_excel || (state.selection.folder.is_some()
                    && state.checkout.as_ref().is_some_and(|checkout| checkout.storage.parts_checkout))),
            personal_excel,
            diagnostic_personal_excel: diagnostic_personal.then_some(true),
            diagnostic_personal_switch: diagnostic_switch.then_some(true),
            personal_switch_available: (cfg!(all(windows, not(feature = "ci-webview2")))
                && state.selection.folder.is_none()).then_some(true),
            shared_parts_activation_smoke: shared_smoke.then_some(true),
            shared_parts_activation_available: Self::can_activate_parts(state).then_some(true),
            shared_parts_return_available: (cfg!(all(windows, not(feature = "ci-webview2")))
                && parts && retention_supported).then_some(true),
            workspace_token: state.token.clone(),
            retention_enabled: retention.as_ref().is_ok_and(|value| *value == Some(true)),
            retention_limit: retention_supported.then_some(shared_folder::retention::SNAPSHOTS),
            retention_warning: if retention_supported {
                state.retention_warning.clone().or_else(|| retention.err())
            } else {
                managed.err().or_else(|| Some(PARTS_RETENTION.into()))
            },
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
        let cache = self.root.join("shared-cache").join(key);
        let saved: Option<Selection> = match fs::read(cache.join("workspace.json")) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(err)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(err(e)),
        };
        let pending = Self::recover_pending(&folder, &cache)?;
        if pending.is_some() && saved.is_none() {
            return Err("Не найдены подтверждённые настройки общей папки. Ожидающая публикация сохранена.".into());
        }
        let mut selection = saved.unwrap_or_else(|| Selection {
            folder: Some(folder.clone()), ..Selection::default()
        });
        if selection.folder.as_ref() != Some(&folder) {
            return Err("Локальные настройки относятся к другой общей папке.".into());
        }
        // No personal records or local Excel paths are copied into a new team.
        fs::create_dir_all(&cache).map_err(err)?;
        Self::check_trust(&selection)?;
        if let Some(pending) = pending {
            // Persist the trusted selection before the existing sync path can
            // verify and publish the original journal.
            self.sessions.lock().map_err(err)?.stop()?;
            self.save_selection(&selection)?;
            state.grants.remove(grant);
            state.selection = selection;
            state.checkout = None;
            state.pending = Some(pending);
            state.retention_warning = None;
            state.last_read_check = None;
            state.startup = None;
            state.available = false;
            state.error = Some(PENDING_STATUS.into());
            state.token = token();
            return Ok(Self::snapshot(&state));
        }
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
        if state.selection.folder.is_none() && state.error.is_some() {
            return Ok(Self::snapshot(&state));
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
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        let cache = self.cache_dir(&state)?;
        let location = Self::pending_location(&cache)?;
        let staged = location.as_deref().is_some_and(|path| path == cache.join(ADMISSION_DIRECTORY));
        let guard = shared_folder::lock_pending_discard(
            folder, prepared.publication.as_ref(), staged || state.selection.parts_checkout,
        )?;
        if let Some(location) = location {
            Self::move_pending_directory(&location, &cache.join(format!("abandoned-{}", token())))?;
        }
        drop(guard);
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
        let verification = state.personal.restore_preview(&backup)?.verification;
        let mut candidate = checkout.snapshot.fork(&checkout.storage, &self.cache_dir(&state)?)?;
        report_parts::migrate_v4(&mut candidate.storage.connect()?)?;
        candidate.storage.parts_checkout = true;
        checkout.storage.folder_import_cancellation().stop()?;
        state.pending = Some(Pending {
            candidate: Some(candidate),
            publication: None,
            reserve: Some(PendingReserve::Activation { path: backup.clone(), verification }),
        });
        if let Err(error) = self.finish_pending(&mut state) {
            Self::unavailable(&mut state, error.clone());
            return Err(format!("Активация F-32 не подтверждена: {error} Проверьте состояние публикации."));
        }
        state.token = token();
        Ok(PartsActivationReceipt { status: Self::snapshot(&state), backup_path: backup.to_string_lossy().into_owned() })
    }
    fn describe_shared_return(state: &State, expected_token: &str, revision: i64) -> Result<PartsActivationPreview, String> {
        Self::checked_workspace(state, Some(expected_token))?;
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        if !state.available || state.pending.is_some() || !state.selection.parts_checkout
            || !shared_folder::retention::managed_parts(folder)?
        {
            return Err("Для возврата нужна доступная общая A/B с проверенной контрольной записью.".into());
        }
        let generation = Self::check_trust(&state.selection)?;
        let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        if checkout.snapshot.generation() != generation || checkout.storage.revision()? != revision {
            return Err("Общая база изменилась. Синхронизируйте её и повторите проверку.".into());
        }
        Ok(PartsActivationPreview {
            folder: folder.to_string_lossy().into_owned(), generation, revision,
            digest: checkout.snapshot.verified_digest().ok_or("Не удалось проверить общий снимок.")?,
        })
    }

    pub(crate) fn preview_shared_return(&self, token: &str, revision: i64) -> Result<PartsActivationPreview, String> {
        let state = self.state.read().map_err(err)?;
        Self::describe_shared_return(&state, token, revision)
    }

    pub(crate) fn review_shared_return(
        &self, token: &str, expected: &PartsActivationPreview, destination: &Path, backup: &Path,
    ) -> Result<SharedReturnReview, String> {
        let state = self.state.read().map_err(err)?;
        if Self::describe_shared_return(&state, token, expected.revision)? != *expected {
            return Err("Общая база изменилась. Повторите проверку возврата.".into());
        }
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        shared_return::SharedReturnReview::from_managed(
            folder, destination, backup, expected.generation, expected.revision, expected.digest.clone(), &state.personal,
        )
    }

    pub(crate) fn publish_reviewed_shared_return(
        &self, token: &str, review: &SharedReturnReview,
    ) -> Result<SharedReturnReceipt, String> {
        let _action = WorkspaceAction::enter(self)?;
        // Pin the local selection while the return primitive serializes both shares.
        let state = self.state.write().map_err(err)?;
        let current = Self::describe_shared_return(&state, token, review.local_revision)?;
        if state.selection.folder.as_deref() != Some(review.source.as_path())
            || current.generation != review.generation || current.digest != review.digest
        {
            return Err("Общая база изменилась. Повторите подтверждение возврата.".into());
        }
        let key = format!("{:x}", Sha256::digest(serde_json::to_vec(review).map_err(err)?));
        // Check separation before creating the private directory. A chosen
        // destination may not be a parent of or inside the application cache.
        let private_root = self.root.canonicalize().map_err(err)?;
        if [&review.source, &review.destination].into_iter().any(|folder|
            folder.starts_with(&private_root) || private_root.starts_with(folder))
        {
            return Err("Выберите отдельную общую папку за пределами локального хранилища.".into());
        }
        let return_root = private_root.join("f32-shared-returns");
        let operation = return_root.join(key);
        for directory in [&return_root, &operation] {
            match fs::create_dir(directory) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(err(error)),
            }
            if directory.canonicalize().map_err(err)? != *directory || !directory.is_dir() {
                return Err("Расположение локальной папки возврата изменилось.".into());
            }
        }
        shared_return::publish_shared_return(review, &operation, current.revision)
    }

    pub fn set_snapshot_retention(&self, expected_token: &str, enabled: bool) -> Result<WorkspaceStatus, String> {
        let mut state = self.state.write().map_err(err)?;
        if state.token != expected_token {
            return Err("Выбранная база изменилась. Откройте настройки повторно.".into());
        }
        self.latest(&mut state)?;
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        if state.selection.parts_checkout && !shared_folder::retention::managed_parts(folder)? {
            return Err(PARTS_RETENTION.into());
        }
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

    fn save_parts_admission(
        candidate: &Checkout, publication: &Publication, reserve: Option<&PendingReserve>, destination: &Path,
    ) -> Result<(), String> {
        let parent = destination.parent().ok_or("Не найдена папка ожидающей публикации.")?;
        let staging = tempfile::tempdir_in(parent).map_err(err)?;
        candidate.storage.backup_sqlite_verified(&staging.path().join("working.sqlite3"))?;
        match reserve {
            Some(PendingReserve::Activation { path, verification }) => {
                fs::hard_link(path, staging.path().join("legacy.sqlite3")).map_err(err)?;
                publication.record_activation_reserve(staging.path(), verification)?;
            }
            Some(PendingReserve::Reset { path, .. }) => fs::hard_link(path, staging.path().join("before-reset.sqlite3")).map_err(err)?,
            None | Some(PendingReserve::Replacement(_)) => {}
        }
        publication.persist(staging.path())?;
        Self::move_pending_directory(staging.path(), destination)
    }

    fn move_pending_directory(source: &Path, destination: &Path) -> Result<(), String> {
        #[cfg(windows)]
        shared_folder::move_write_through(source, destination).map_err(err)?;
        #[cfg(not(windows))]
        fs::rename(source, destination).map_err(err)?;
        Self::sync_pending_parent(destination)
    }

    fn sync_pending_parent(_directory: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            let parent = _directory.parent().ok_or("Не найдена папка ожидающей публикации.")?;
            fs::File::open(parent).and_then(|directory| directory.sync_all()).map_err(err)?;
        }
        Ok(())
    }

    fn finish_pending(&self, state: &mut State) -> Result<(), String> {
        self.finish_pending_with(state, || Ok(()))
    }

    fn finish_pending_with(&self, state: &mut State, after_admission: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let cache = self.cache_dir(state)?;
        let directory = cache.join(PENDING_DIRECTORY);
        let admission = cache.join(ADMISSION_DIRECTORY);
        let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
        let pending = state.pending.as_mut().ok_or("Нет подготовленной публикации.")?;
        if pending.publication.is_none() {
            let location = Self::pending_location(&cache)?;
            let resumed_from_admission = location.as_ref() == Some(&admission);
            let resumed = location.as_deref().map(|path| Publication::resume(folder, path)).transpose();
            let (publication, needs_admission) = match resumed {
                Ok(Some(publication)) => (publication, resumed_from_admission),
                Err(error) if resumed_from_admission || pending.candidate.is_none() => return Err(error),
                Ok(None) | Err(_) => {
                    let candidate = pending.candidate.as_ref().ok_or("Рабочая копия публикации недоступна.")?;
                    let mut publication = match &pending.reserve {
                        Some(PendingReserve::Activation { .. }) => candidate.snapshot.prepare_parts_activation(&candidate.storage)?,
                        Some(PendingReserve::Reset { verification, .. }) =>
                            candidate.snapshot.prepare_parts_reset(&candidate.storage, verification.clone())?,
                        None | Some(PendingReserve::Replacement(_)) => candidate.snapshot.prepare_publication(&candidate.storage)?,
                    };
                    if let Some(PendingReserve::Replacement(backup)) = &pending.reserve {
                        publication.replacement_backup = Some(backup.clone());
                    }
                    if publication.is_parts() {
                        if location.is_some() {
                            return Err("Локальный журнал F-32 не удалось проверить.".into());
                        }
                        // The exact payload must survive a failure after the shared pin
                        // but before promotion to the admitted local journal.
                        Self::save_parts_admission(candidate, &publication, pending.reserve.as_ref(), &admission)?;
                        (publication, true)
                    } else {
                        fs::create_dir_all(&directory).map_err(err)?;
                        publication.persist(&directory)?;
                        (publication, false)
                    }
                }
            };
            if needs_admission {
                if !publication.is_parts() {
                    return Err("Подготовленный допуск относится не к F-32.".into());
                }
                if !publication.is_parts_activation() && !state.selection.parts_checkout {
                    return Err("Формат подготовленного допуска не соответствует подтверждённой общей базе.".into());
                }
                // Also recheck durability on retry after an uncertain local rename.
                Self::sync_pending_parent(&admission)?;
                publication.admit_parts(Some(&admission))?;
                after_admission()?;
                Self::move_pending_directory(&admission, &directory)?;
            }
            // An in-memory candidate still owns its original export. A resumed
            // admission reads its payload from the promoted path.
            pending.publication = Some(if resumed_from_admission {
                Publication::resume(folder, &directory)?
            } else {
                publication
            });
        }
        let publication = pending.publication.as_ref().unwrap();
        if !publication.is_parts_activation() && publication.is_parts() != state.selection.parts_checkout {
            return Err("Формат ожидающей публикации не соответствует подтверждённой общей базе.".into());
        }
        publication.verify_staged_sqlite_reserve(&directory)?;
        if publication.is_parts() {
            Self::sync_pending_parent(&directory)?;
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
        state.retention_warning = shared_folder::retention::maintain(folder, state.selection.highest_generation,
            state.selection.highest_digest.as_deref()).err();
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
            if store.parts_checkout {
                return store.management_commit_settings(edit.stage_settings(store, revision)?);
            }
            use ReportIndependentEdit::*;
            match edit {
                CreateEmptyGroup { id, name } => store.unified_save_group(revision, None, &id, &name, &[]),
                CreateGroupUnder { id, name, parent } => {
                    store.unified_group_tree_edit(revision, GroupTreeEdit::Create { id, name, parent })
                }
                MoveGroup { group, parent } => {
                    store.unified_group_tree_edit(revision, GroupTreeEdit::Move { group, parent })
                }
                SaveGroupMembers { handle, id, name, works } =>
                    store.unified_save_group(revision, Some(handle), &id, &name, &works),
                CreateGroupWithMembers { id, name, works } =>
                    store.unified_save_group(revision, None, &id, &name, &works),
                AssignWorks { works, group } => store.unified_assign_works(revision, &works, group),
                RenameGroup { .. } | AddCatalogEntry { .. } | UpdateCatalogEntry { .. } =>
                    store.management_commit_settings(edit.stage_settings(store, revision)?),
            }
        })
    }

    pub(crate) fn edit_personal_ab_settings(
        &self, lease: &super::AppRestoreLock, workspace: &str, revision: i64,
        edit: ReportIndependentEdit, validate: impl FnOnce(&Storage) -> Result<(), String>,
    ) -> Result<ManagementReceipt, String> {
        self.execute(Some(workspace), Access::PersonalOnly, |store| {
            lease.edit_personal_settings(store, revision, edit, validate)
        })
    }

    pub(crate) fn rename_organizations(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, expected: i64,
        names: &[String], destination: &Path, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.rename_personal_ab_organizations(store, expected, names, destination, job)
            });
        }
        self.execute_inner(workspace, Access::Write, true, |store| {
            store.unified_rename_organizations(expected, names, destination, job)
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

    pub fn preview_metric_import(
        &self, workspace_token: Option<&str>, input: MetricImport<'_>,
    ) -> Result<MetricReview, String> {
        self.execute(workspace_token, Access::Read, |store| {
            store.preview_metric_import(input, workspace_token.filter(|_| store.parts_checkout || store.personal_parts_read_only))
        })
    }

    pub fn apply_metric_import(
        &self, workspace_token: Option<&str>, input: MetricImport<'_>, review_token: &str,
    ) -> Result<MetricReceipt, String> {
        self.execute_inner(workspace_token, Access::Write, true, |store| {
            store.apply_metric_import(input, review_token, workspace_token.filter(|_| store.parts_checkout))
        })
    }

    pub(crate) fn apply_workspace_metric_import(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, input: MetricImport<'_>, review_token: &str,
    ) -> Result<MetricReceipt, String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.apply_personal_metric_import(store, input, review_token, workspace)
            });
        }
        self.apply_metric_import(workspace, input, review_token)
    }

    #[cfg(test)]
    pub(crate) fn delete_workspace_report(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        id: String, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        self.delete_workspace_report_reviewed(lease, workspace, revision, None, id, job)
    }

    pub(crate) fn delete_workspace_report_reviewed(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        generation: Option<u64>, id: String, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        let scope = super::UnifiedReportDeletion::Selected { ids: vec![id.clone()] };
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.delete_personal_reports(store, revision, &scope, 1, job)
            });
        }
        self.execute_reviewed_change(workspace, generation, |store| {
            let receipt = if store.parts_checkout {
                store.unified_delete_reports(revision, &scope, 1, job)?
            } else {
                store.management_delete_report(revision, &id, job)?
            };
            Ok((receipt, None))
        })
    }

    #[cfg(test)]
    pub(crate) fn delete_workspace_reports(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        scope: &super::UnifiedReportDeletion, confirmed_count: i64, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        self.delete_workspace_reports_reviewed(lease, workspace, revision, None, scope, confirmed_count, job)
    }

    pub(crate) fn delete_workspace_reports_reviewed(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        generation: Option<u64>, scope: &super::UnifiedReportDeletion, confirmed_count: i64, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.delete_personal_reports(store, revision, scope, confirmed_count, job)
            });
        }
        self.execute_reviewed_change(workspace, generation, |store| {
            store.unified_delete_reports(revision, scope, confirmed_count, job).map(|receipt| (receipt, None))
        })
    }

    pub(crate) fn delete_personal_workspace_flat_group(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64, handle: i64,
    ) -> Result<ManagementReceipt, String> {
        self.execute(workspace, Access::PersonalOnly, |store| {
            lease.delete_personal_flat_group(store, revision, handle)
        })
    }

    pub(crate) fn delete_workspace_flat_group(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        generation: Option<u64>, handle: i64,
    ) -> Result<ManagementReceipt, String> {
        if self.status()?.personal_excel {
            return self.delete_personal_workspace_flat_group(lease, workspace, revision, handle);
        }
        self.execute_reviewed_change(workspace, generation, |store| {
            let mut editor = store.management_begin_settings(
                revision, 256 * 1024 * 1024, std::sync::Arc::new(ManagementJob::new()),
            )?;
            editor.delete_group(handle)?;
            store.management_commit_settings(editor).map(|receipt| (receipt, None))
        })
    }

    #[cfg(test)]
    pub(crate) fn delete_workspace_group_tree(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        edit: GroupTreeEdit, backup: Option<&Path>,
    ) -> Result<ManagementReceipt, String> {
        self.delete_workspace_group_tree_reviewed(lease, workspace, revision, None, edit, backup)
    }

    pub(crate) fn delete_workspace_group_tree_reviewed(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        generation: Option<u64>, edit: GroupTreeEdit, backup: Option<&Path>,
    ) -> Result<ManagementReceipt, String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.delete_personal_group_tree(store, revision, edit, backup)
            });
        }
        self.execute_reviewed_change(workspace, generation, |store| {
            let mut reserve = None;
            let receipt = store.edit_group_tree_using(revision, edit, backup, |editor, backup| {
                if store.parts_checkout {
                    reserve = backup.map(|(path, verification)| ReplacementBackup {
                        path: path.to_owned(), verification,
                    });
                }
                store.management_commit_settings(editor)
            })?;
            Ok((receipt, reserve))
        })
    }

    #[cfg(test)]
    pub(crate) fn delete_workspace_groups(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        handles: Option<&[i64]>, count: usize, backup: Option<&Path>, confirmed: bool,
    ) -> Result<ManagementReceipt, String> {
        self.delete_workspace_groups_reviewed(lease, workspace, revision, None, handles, count, backup, confirmed)
    }

    pub(crate) fn delete_workspace_groups_reviewed(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64, generation: Option<u64>,
        handles: Option<&[i64]>, count: usize, backup: Option<&Path>, confirmed: bool,
    ) -> Result<ManagementReceipt, String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.delete_personal_groups(store, revision, handles, count, backup, confirmed)
            });
        }
        self.execute_reviewed_change(workspace, generation, |store| {
            let mut reserve = None;
            let receipt = store.delete_groups_using(revision, handles, count, backup, confirmed, |editor, backup| {
                if store.parts_checkout {
                    reserve = backup.map(|(path, verification)| ReplacementBackup {
                        path: path.to_owned(), verification,
                    });
                }
                store.management_commit_settings(editor)
            })?;
            Ok((receipt, reserve))
        })
    }

    #[cfg(test)]
    pub(crate) fn import_workspace_groups(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        source: &Path, hash: &str, confirmed: bool, recovery: Option<&Path>,
    ) -> Result<(ManagementReceipt, Option<PathBuf>), String> {
        self.import_workspace_groups_reviewed(lease, workspace, revision, None, source, hash, confirmed, recovery)
    }

    pub(crate) fn import_workspace_groups_reviewed(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64, generation: Option<u64>,
        source: &Path, hash: &str, confirmed: bool, recovery: Option<&Path>,
    ) -> Result<(ManagementReceipt, Option<PathBuf>), String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.import_personal_groups(store, revision, source, hash, confirmed, recovery)
            });
        }
        let (mut receipt, path, shared_parts) = self.execute_reviewed_change(workspace, generation, |store| {
            let (receipt, backup) = store.import_groups_using(revision, source, hash, confirmed, recovery,
                |editor| store.management_commit_settings(editor))?;
            let path = backup.as_ref().map(|(path, _)| path.clone());
            let reserve = if store.parts_checkout {
                backup.map(|(path, verification)| ReplacementBackup {path, verification})
            } else { None };
            Ok(((receipt, path, store.parts_checkout), reserve))
        })?;
        if let Some(directory) = path.as_deref().and_then(Path::parent).filter(|_| shared_parts) {
            super::management::complete_group_recovery(directory, &mut receipt);
        }
        Ok((receipt, path))
    }

    #[cfg(test)]
    pub(crate) fn clear_workspace_reports(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        self.clear_workspace_reports_reviewed(lease, workspace, revision, None, job)
    }

    pub(crate) fn clear_workspace_reports_reviewed(
        &self, lease: &super::AppRestoreLock, workspace: Option<&str>, revision: i64,
        generation: Option<u64>, job: &ManagementJob,
    ) -> Result<ManagementReceipt, String> {
        if self.status()?.personal_excel {
            return self.execute(workspace, Access::PersonalOnly, |store| {
                lease.clear_personal_reports(store, revision, job)
            });
        }
        self.execute_reviewed_change(workspace, generation, |store| {
            store.unified_clear_reports(revision, job).map(|receipt| (receipt, None))
        })
    }

    fn execute_reviewed_change<T>(
        &self, workspace: Option<&str>, generation: Option<u64>,
        action: impl FnOnce(&Storage) -> Result<(T, Option<ReplacementBackup>), String>,
    ) -> Result<T, String> {
        self.execute_prepared(workspace, Access::Write, PartsWrite::Reviewed(generation), action)
    }

    // Unlisted commands still cannot write to an active F-32 checkout.
    fn execute_inner<T>(
        &self,
        workspace_token: Option<&str>,
        access: Access,
        allow_parts_write: bool,
        action: impl FnOnce(&Storage) -> Result<T, String>,
    ) -> Result<T, String> {
        let permission = if allow_parts_write { PartsWrite::Allowed } else { PartsWrite::Deny };
        self.execute_prepared(workspace_token, access, permission, |store| Ok((action(store)?, None)))
    }

    fn execute_prepared<T>(
        &self,
        workspace_token: Option<&str>,
        access: Access,
        parts_write: PartsWrite,
        action: impl FnOnce(&Storage) -> Result<(T, Option<ReplacementBackup>), String>,
    ) -> Result<T, String> {
        if access == Access::CachedRead {
            return self.execute_cached_read(workspace_token, None, |store| Ok(action(store)?.0))
                .map_err(Into::into);
        }
        let _action = WorkspaceAction::enter(self)?;
        let mut state = self.state.write().map_err(err)?;
        Self::checked_workspace(&state, workspace_token)?;
        if access != Access::CachedIndex || !Self::can_read_cached(&state) {
            self.latest(&mut state)?;
        }
        if !state.available {
            return Err(state.error.clone().unwrap_or_else(|| "База недоступна.".into()));
        }
        if state.selection.folder.is_none() {
            if matches!(access, Access::Write | Access::ManualPeriodWrite | Access::Local) {
                state.personal.ensure_personal_writable()?;
            }
            return action(&state.personal).map(|(value, _)| value);
        }
        if access == Access::PersonalOnly {
            return Err("Восстановление при перезапуске доступно только для личной базы.".into());
        }
        let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        if !matches!(access, Access::Write | Access::ManualPeriodWrite) {
            let (result, _) = action(&checkout.storage)?;
            if access == Access::Local {
                state.selection.config = Some(checkout.storage.local_config()?);
                self.save_selection(&state.selection)?;
            }
            return Ok(result);
        }
        if checkout.storage.parts_checkout && access != Access::ManualPeriodWrite {
            match parts_write {
                PartsWrite::Deny => return Err(shared_folder::PARTS_READ_ONLY.into()),
                PartsWrite::Reviewed(generation) => {
                    if generation != Some(checkout.snapshot.generation()) {
                        return Err("Поколение общей A/B изменилось. Повторите подтверждение.".into());
                    }
                    let folder = state.selection.folder.as_deref().ok_or("Общая папка не выбрана.")?;
                    if !shared_folder::retention::managed_parts(folder)? {
                        return Err("Для этой A/B нет проверенной контрольной записи публикации.".into());
                    }
                }
                PartsWrite::Allowed => {}
            }
        }
        let mut candidate = checkout.snapshot.fork(&checkout.storage, &self.cache_dir(&state)?)?;
        candidate.storage.inherit_folder_import(&checkout.storage);
        let (value, reserve) = action(&candidate.storage)?;
        if !checkout.storage.parts_checkout || !matches!(parts_write, PartsWrite::Reviewed(_)) {
            state.selection.config = Some(candidate.storage.local_config()?);
            self.save_selection(&state.selection)?;
        }
        self.publish_candidate_with_reserve(&mut state, candidate, reserve.map(PendingReserve::Replacement))?;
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

    fn check_transfer_workspace(&self, state: &mut State, workspace_token: Option<&str>) -> Result<(), String> {
        Self::checked_workspace(state, workspace_token)?;
        if state.selection.folder.is_none() {
            return Err("Подключите общую базу для переноса отчётов.".into());
        }
        self.latest(state)?;
        if !state.available || state.checkout.is_none() {
            return Err("Общая база недоступна.".into());
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn preview_report_transfer(
        &self, workspace_token: Option<&str>, page: usize,
        direction: TransferDirection, period: Option<&TransferPeriod>,
    ) -> Result<TransferPreview, String> {
        self.review_report_transfer(workspace_token, page, direction, period, None)
    }

    pub fn review_report_transfer(
        &self, workspace_token: Option<&str>, page: usize, direction: TransferDirection,
        period: Option<&TransferPeriod>, selection: Option<&TransferSelection>,
    ) -> Result<TransferPreview, String> {
        let mut state = self.state.write().map_err(err)?;
        self.check_transfer_workspace(&mut state, workspace_token)?;
        let shared = &state.checkout.as_ref().ok_or("Общая база недоступна.")?.storage;
        let personal = &state.personal;
        match direction {
            TransferDirection::ToShared => shared.report_transfer_preview(personal, page, direction, period, selection),
            TransferDirection::ToPersonal => personal.report_transfer_preview(shared, page, direction, period, selection),
        }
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

    #[cfg(test)]
    pub fn apply_report_transfer(
        &self, workspace_token: Option<&str>, source_revision: i64, target_revision: i64,
        selected_ids: Vec<String>, direction: TransferDirection,
    ) -> Result<TransferReceipt, String> {
        self.apply_reviewed_report_transfer(None, workspace_token, &TransferSelection {
            source_revision, target_revision, selected_ids,
        }, direction)
    }

    pub fn apply_reviewed_report_transfer(
        &self, lease: Option<&super::AppRestoreLock>, workspace_token: Option<&str>,
        selection: &TransferSelection, direction: TransferDirection,
    ) -> Result<TransferReceipt, String> {
        let _action = WorkspaceAction::enter(self)?;
        let mut state = self.state.write().map_err(err)?;
        self.check_transfer_workspace(&mut state, workspace_token)?;
        let checkout = state.checkout.as_ref().ok_or("Общая база недоступна.")?;
        let backup_dir = self.root.join("transfer-backups");
        let personal = &state.personal;
        let copy = |shared: &Storage| {
            if personal.personal_parts_read_only {
                return lease.ok_or("Не удалось подтвердить блокировку личной базы для переноса.")?
                    .transfer_ordinary_reports(personal, shared, selection, &backup_dir, direction);
            }
            let (source, target) = match direction {
                TransferDirection::ToShared => (personal, shared),
                TransferDirection::ToPersonal => (shared, personal),
            };
            target.import_selected_reports(source, selection, &backup_dir, direction, || target.connect())
        };
        if direction == TransferDirection::ToPersonal {
            return copy(&checkout.storage);
        }
        let mut candidate = checkout.snapshot.fork(&checkout.storage, &self.cache_dir(&state)?)?;
        candidate.storage.inherit_folder_import(&checkout.storage);
        let receipt = copy(&candidate.storage)?;
        state.selection.config = Some(candidate.storage.local_config()?);
        self.save_selection(&state.selection)?;
        self.publish_candidate(&mut state, candidate)?;
        Ok(receipt)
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
