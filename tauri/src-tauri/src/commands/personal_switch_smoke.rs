//! Installed WebView2 fixture adapter. No public command or path input.
use crate::storage::{shared_runtime::{Access, PartsImportConfirmation, PartsImportReview, PartsWorkbook, Runtime},
    AppRestoreLock, PersonalSwitchReview, Storage};
use serde::Deserialize;
use std::{fs, path::{Path, PathBuf}, sync::{atomic::{AtomicU32, Ordering}, Mutex}};
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

const TOKEN: &str = "ANALIZ_SMOKE_PERSONAL_V2";
const PROFILE: &str = "personal-v2";
const MARKER: &str = ".analiz-ci-personal-v2";
const UNAVAILABLE: &str = "Диагностика личной v2 недоступна вне подтверждённого временного профиля Windows CI.";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
    ReviewActivation,
    ReviewRollback,
    Confirm,
    Cancel,
}

pub(crate) struct Profile {
    root: PathBuf,
    runner_temp: PathBuf,
    token: String,
    sequence: AtomicU32,
    review: Mutex<Option<(PersonalSwitchReview, bool)>>,
}

fn local_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| UNAVAILABLE.to_string())?;
    if metadata.file_type().is_symlink() {
        return Err(UNAVAILABLE.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(UNAVAILABLE.into());
        }
    }
    Ok(metadata)
}

#[cfg(windows)]
fn single_link(path: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct FileInformation {
        attributes: u32,
        times: [u32; 6],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index: [u32; 2],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(handle: std::os::windows::io::RawHandle, info: *mut FileInformation) -> i32;
    }
    let file = fs::OpenOptions::new().access_mode(0).open(path).map_err(|_| UNAVAILABLE.to_string())?;
    let mut info = std::mem::MaybeUninit::<FileInformation>::uninit();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(UNAVAILABLE.into());
    }
    let info = unsafe { info.assume_init() };
    if info.links != 1 || info.attributes & 0x400 != 0 {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

impl Profile {
    fn verify(&self) -> Result<(), String> {
        let root = fs::canonicalize(&self.root).map_err(|_| UNAVAILABLE.to_string())?;
        let relative = root.strip_prefix(&self.runner_temp).map_err(|_| UNAVAILABLE.to_string())?;
        let components = relative.iter().collect::<Vec<_>>();
        if components.len() != 2 || components[1] != PROFILE
            || !components[0].to_str().is_some_and(|name| name.starts_with("analiz-webview2-"))
            || root != self.root || !local_metadata(&root)?.is_dir()
            || !local_metadata(root.parent().ok_or(UNAVAILABLE)?)?.is_dir()
        {
            return Err(UNAVAILABLE.into());
        }
        let marker = root.join(MARKER);
        let metadata = local_metadata(&marker)?;
        if !metadata.is_file() || metadata.len() != 64
            || fs::read_to_string(&marker).map_err(|_| UNAVAILABLE.to_string())? != self.token
        {
            return Err(UNAVAILABLE.into());
        }
        for entry in fs::read_dir(&root).map_err(|_| UNAVAILABLE.to_string())? {
            let entry = entry.map_err(|_| UNAVAILABLE.to_string())?;
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| name.contains(".sqlite3")
                || matches!(name, MARKER | ".analiz-app-running.lock" | ".analiz-restore-pending.json"))
            {
                if !local_metadata(&entry.path())?.is_file() {
                    return Err(UNAVAILABLE.into());
                }
                #[cfg(windows)]
                single_link(&entry.path())?;
            }
        }
        Ok(())
    }

    fn require_store(&self, store: &Storage) -> Result<(), String> {
        if fs::canonicalize(store.root()).map_err(|_| UNAVAILABLE.to_string())? != self.root {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }

    fn workbook(&self, file: &str) -> Result<PathBuf, String> {
        if file.len() > 100 || !file.ends_with(".xlsx")
            || !file.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(UNAVAILABLE.into());
        }
        let path = self.root.join(file);
        if !local_metadata(&path)?.is_file()
            || fs::canonicalize(&path).map_err(|_| UNAVAILABLE.to_string())?.parent() != Some(self.root.as_path())
        {
            return Err(UNAVAILABLE.into());
        }
        #[cfg(windows)]
        single_link(&path)?;
        Ok(path)
    }
}

// Run before opening SQLite or applying any pending switch. A bad opt-in
// must not fall through to a normal or another diagnostic profile.
pub(crate) fn confirmed_profile(root: Option<&Path>) -> Result<Option<Profile>, String> {
    let Some(token) = std::env::var_os(TOKEN) else { return Ok(None); };
    if !cfg!(windows) || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_OS").as_deref() != Ok("Windows")
    {
        return Err(UNAVAILABLE.into());
    }
    let token = token.into_string().map_err(|_| UNAVAILABLE.to_string())?;
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(UNAVAILABLE.into());
    }
    let runner_temp = std::env::var_os("RUNNER_TEMP").map(PathBuf::from).ok_or(UNAVAILABLE)?;
    let provided = root.ok_or(UNAVAILABLE)?;
    if !local_metadata(provided)?.is_dir() || !local_metadata(provided.parent().ok_or(UNAVAILABLE)?)?.is_dir() {
        return Err(UNAVAILABLE.into());
    }
    let profile = Profile {
        root: fs::canonicalize(provided).map_err(|_| UNAVAILABLE.to_string())?,
        runner_temp: fs::canonicalize(runner_temp).map_err(|_| UNAVAILABLE.to_string())?,
        token,
        sequence: AtomicU32::new(0),
        review: Mutex::new(None),
    };
    crate::storage::shared_runtime::check_local_cache(&profile.root).map_err(|_| UNAVAILABLE.to_string())?;
    profile.verify()?;
    Ok(Some(profile))
}

#[tauri::command]
pub(crate) async fn smoke_personal_v2(
    app: AppHandle, window: WebviewWindow, workspace_token: String, operation: Operation,
) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let profile = app.try_state::<Profile>().ok_or(UNAVAILABLE)?;
        profile.verify()?;
        let lease = app.state::<AppRestoreLock>();
        let runtime = app.state::<Runtime>();
        let mut review = profile.review.lock().map_err(|error| error.to_string())?;
        let token = Some(workspace_token.as_str());
        match operation {
            Operation::ReviewActivation | Operation::ReviewRollback => {
                let rollback = matches!(operation, Operation::ReviewRollback);
                let nonce = profile.sequence.fetch_add(1, Ordering::Relaxed);
                let confirmation = if rollback { format!("diag-r-{nonce}") } else { format!("diag-a-{nonce}") };
                let prepared = runtime.execute(token, Access::PersonalOnly, |store| {
                    profile.require_store(store)?;
                    lease.review_smoke_personal_switch(store, &confirmation, rollback)
                })?;
                *review = Some((prepared, rollback));
                Ok(true)
            }
            Operation::Confirm => {
                runtime.execute(token, Access::PersonalOnly, |store| profile.require_store(store))?;
                let (prepared, rollback) = review.take().ok_or("Сначала проверьте исходную и целевую копии.")?;
                let prompt = if rollback { "Подтвердить диагностический возврат личной базы к v4?" }
                    else { "Подтвердить диагностический переход личной базы на v6?" };
                let accepted = app.dialog().message(prompt).parent(&window)
                    .buttons(MessageDialogButtons::OkCancel).blocking_show();
                if !accepted {
                    return Ok(false);
                }
                profile.verify()?;
                runtime.execute(token, Access::PersonalOnly, |store| {
                    profile.require_store(store)?;
                    lease.confirm_personal_switch(&prepared)
                })?;
                Ok(true)
            }
            Operation::Cancel => {
                let cancelled = runtime.execute(token, Access::PersonalOnly, |store| {
                    profile.require_store(store)?;
                    lease.cancel_personal_switch()
                })?;
                *review = None;
                Ok(cancelled)
            }
        }
    }).await.map_err(|error| error.to_string())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExcelReviewRequest {
    file: String,
    options: PartsWorkbook,
    source_id: String,
    confirmed: Option<ExcelConfirmation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExcelConfirmation {
    review_token: String,
    acknowledgments: PartsImportConfirmation,
}

#[tauri::command]
pub(crate) async fn smoke_personal_excel(
    app: AppHandle, window: WebviewWindow, workspace_token: String, request: ExcelReviewRequest,
) -> Result<Option<PartsImportReview>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let profile = app.try_state::<Profile>().ok_or(UNAVAILABLE)?;
        profile.verify()?;
        let workbook = profile.workbook(&request.file)?;
        let runtime = app.state::<Runtime>();
        if request.confirmed.is_some() {
            runtime.execute(Some(&workspace_token), Access::PersonalOnly, |store| profile.require_store(store))?;
            if !app.dialog().message("Применить проверенный Excel в диагностической личной v6?")
                .parent(&window).buttons(MessageDialogButtons::OkCancel).blocking_show()
            {
                return Ok(None);
            }
        }
        let confirmed = request.confirmed.as_ref().map(|accepted| (accepted.review_token.as_str(), &accepted.acknowledgments));
        let source = workbook.to_str().ok_or(UNAVAILABLE)?;
        runtime.smoke_personal_excel(&app.state::<AppRestoreLock>(), &workspace_token, source,
            &request.options, &request.source_id, confirmed, |store| {
                profile.verify()?;
                profile.require_store(store)?;
                profile.workbook(&request.file)?;
                Ok(())
            }).map(Some)
    }).await.map_err(|error| error.to_string())?
}
