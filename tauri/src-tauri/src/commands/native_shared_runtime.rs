use crate::storage::{
    shared_runtime::{Access, PartsActivationPreview, PartsActivationReceipt, Runtime, WorkspaceResetPreview, WorkspaceStatus},
    AnalysisReadError, Storage, TransferDirection, TransferPeriod,
};
use tauri::{Manager, Runtime as TauriRuntime};
use tauri_plugin_dialog::DialogExt;

pub fn execute<T, R: TauriRuntime, M: Manager<R>>(
    manager: &M,
    token: Option<&str>,
    access: Access,
    action: impl FnOnce(&Storage) -> Result<T, String>,
) -> Result<T, String> {
    manager.state::<Runtime>().execute(token, access, action)
}

pub fn execute_cached_read<T, R: TauriRuntime, M: Manager<R>>(
    manager: &M,
    token: Option<&str>,
    action: impl FnOnce(&Storage) -> Result<T, String>,
) -> Result<T, AnalysisReadError> {
    manager.state::<Runtime>().execute_cached_read(token, None, |store| {
        action(store).map_err(AnalysisReadError::from)
    })
}
#[tauri::command]
pub async fn shared_workspace_status(app: tauri::AppHandle) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().status())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn open_database_folder(
    app: tauri::AppHandle,
    shared: bool,
    workspace_token: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let folder = app.state::<Runtime>().database_folder(shared, workspace_token.as_deref())?;
        tauri_plugin_opener::open_path(folder, None::<&str>)
            .map_err(|_| "Проверьте, доступна ли папка в Проводнике.".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn shared_workspace_choose_folder(
    app: tauri::AppHandle,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let parent = app
            .get_webview_window("main")
            .ok_or("Главное окно недоступно.")?;
        let Some(folder) = app
            .dialog()
            .file()
            .set_title("Общая папка команды")
            .set_parent(&parent)
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let folder = folder.into_path().map_err(|e| e.to_string())?;
        app.state::<Runtime>().grant(folder.clone())?;
        Ok(Some(folder.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn shared_workspace_connect(
    app: tauri::AppHandle,
    folder: String,
) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Runtime>()
            .connect(std::path::Path::new(&folder))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn shared_workspace_sync(app: tauri::AppHandle) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().sync())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn shared_workspace_disconnect(app: tauri::AppHandle, workspace_token: Option<String>) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().disconnect(workspace_token.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn shared_workspace_discard_pending(
    app: tauri::AppHandle,
    workspace_token: Option<String>,
) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Runtime>()
            .discard_pending(workspace_token.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_reset_preview(
    app: tauri::AppHandle,
    workspace_token: String,
) -> Result<WorkspaceResetPreview, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().preview_reset(&workspace_token))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_reset_apply(
    app: tauri::AppHandle,
    workspace_token: String,
    preview: WorkspaceResetPreview,
) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().reset_shared(&workspace_token, &preview))
        .await
        .map_err(|e| e.to_string())?
}

fn require_parts_activation_smoke() -> Result<(), String> {
    #[cfg(feature = "ci-webview2")]
    if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && crate::smoke_configuration()?.is_some()
    {
        return Ok(());
    }

    Err("Включение источников отчётов пока доступно только в изолированной проверке Windows.".into())
}

#[tauri::command]
pub async fn shared_workspace_parts_activation_preview(
    app: tauri::AppHandle,
    workspace_token: String,
) -> Result<PartsActivationPreview, String> {
    require_parts_activation_smoke()?;
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().preview_parts_activation(&workspace_token))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_parts_activation_apply(
    app: tauri::AppHandle,
    workspace_token: String,
    preview: PartsActivationPreview,
    clients_confirmed: bool,
) -> Result<PartsActivationReceipt, String> {
    require_parts_activation_smoke()?;
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().activate_parts(&workspace_token, &preview, clients_confirmed))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_set_snapshot_retention(
    app: tauri::AppHandle,
    workspace_token: String,
    enabled: bool,
) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().set_snapshot_retention(&workspace_token, enabled))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_transfer_preview(
    app: tauri::AppHandle,
    workspace_token: String,
    page: usize,
    direction: Option<TransferDirection>,
    period: Option<TransferPeriod>,
) -> Result<crate::storage::TransferPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Runtime>().preview_report_transfer(Some(&workspace_token), page, direction.unwrap_or_default(), period.as_ref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_transfer_apply(
    app: tauri::AppHandle,
    workspace_token: String,
    source_revision: i64,
    target_revision: i64,
    selected_ids: Vec<String>,
    direction: Option<TransferDirection>,
) -> Result<crate::storage::TransferReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Runtime>().apply_report_transfer(
            Some(&workspace_token), source_revision, target_revision, selected_ids, direction.unwrap_or_default()
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shared_workspace_rename_parts_source(
    app: tauri::AppHandle,
    workspace_token: String,
    generation: u64,
    source_id: String,
    name: String,
) -> Result<WorkspaceStatus, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Runtime>().rename_parts_source(
        &workspace_token, generation, &source_id, &name,
    )).await.map_err(|error| error.to_string())?
}
