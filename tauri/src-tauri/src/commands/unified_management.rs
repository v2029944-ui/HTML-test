//! Original UI management operations backed by revision-checked SQLite domains.
use crate::storage::{
    AnalysisReadError, GroupTreeEdit, ManagementReceipt, UnifiedCatalogReceipt, UnifiedManagementPage, UnifiedSettingsReview,
};
use crate::storage::shared_runtime::{ReportIndependentEdit, Runtime};
use tauri::{AppHandle, Manager};

pub(crate) fn group_handle(value: Option<String>) -> Result<Option<i64>, String> {
    value
        .map(|s| {
            s.parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| "Недопустимый идентификатор группы.".to_string())
        })
        .transpose()
}

#[tauri::command]
pub async fn unified_management_page(
    app: AppHandle,
    revision: i64,
    kind: String,
    query: String,
    group: Option<String>,
    offset: u32,
    limit: usize,
    workspace_token: Option<String>,
) -> Result<UnifiedManagementPage, AnalysisReadError> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute_cached_read(
            &app,
            workspace_token.as_deref(),
            |routed_storage| {
                routed_storage.unified_management_page(
                    revision,
                    &kind,
                    &query,
                    group_handle(group)?,
                    offset,
                    limit,
                )
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn unified_group_member_names(
    app: AppHandle,
    revision: i64,
    group: String,
    workspace_token: Option<String>,
) -> Result<Vec<String>, String> {
    let group = group_handle(Some(group))?.ok_or("Выберите группу.")?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |storage| storage.unified_group_member_names(revision, group),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn unified_group_save(
    app: AppHandle,
    revision: i64,
    handle: Option<String>,
    id: String,
    name: String,
    works: Vec<String>,
    workspace_token: Option<String>,
) -> Result<ManagementReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(handle) = group_handle(handle)? {
            return app.state::<Runtime>().edit_report_independent_settings(
                workspace_token.as_deref(), revision, ReportIndependentEdit::SaveGroupMembers { handle, id, name, works },
            );
        }
        if works.is_empty() {
            return app.state::<Runtime>().edit_report_independent_settings(
                workspace_token.as_deref(), revision, ReportIndependentEdit::CreateEmptyGroup { id, name },
            );
        }
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Write,
            |routed_storage| {
                routed_storage.unified_save_group(
                    revision,
                    None,
                    &id,
                    &name,
                    &works,
                )
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupTreeAction {
    Create { id: String, name: String, parent: Option<String> },
    Move { group: String, parent: Option<String> },
    Delete { group: String, delete_descendants: bool, confirmed: bool, backup: Option<String> },
}

#[tauri::command]
pub async fn unified_group_tree_edit(
    app: AppHandle,
    revision: i64,
    action: GroupTreeAction,
    workspace_token: Option<String>,
) -> Result<ManagementReceipt, String> {
    fn required(value: String) -> Result<i64, String> {
        group_handle(Some(value))?.ok_or_else(|| "Выберите группу.".into())
    }
    let (edit, backup) = match action {
        GroupTreeAction::Create { id, name, parent } => {
            let parent = group_handle(parent)?;
            return tauri::async_runtime::spawn_blocking(move || {
                app.state::<Runtime>().edit_report_independent_settings(
                    workspace_token.as_deref(), revision, ReportIndependentEdit::CreateGroupUnder { id, name, parent },
                )
            }).await.map_err(|error| error.to_string())?;
        }
        GroupTreeAction::Move { group, parent } => {
            let group = required(group)?;
            let parent = group_handle(parent)?;
            return tauri::async_runtime::spawn_blocking(move || {
                app.state::<Runtime>().edit_report_independent_settings(
                    workspace_token.as_deref(), revision, ReportIndependentEdit::MoveGroup { group, parent },
                )
            }).await.map_err(|error| error.to_string())?;
        }
        GroupTreeAction::Delete { group, delete_descendants, confirmed, backup } => (GroupTreeEdit::Delete {
            group: required(group)?, delete_descendants, confirmed,
        }, backup),
    };
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app, workspace_token.as_deref(), crate::storage::shared_runtime::Access::Write,
            |store| store.unified_group_tree_edit_with_backup(
                revision, edit, backup.as_deref().map(std::path::Path::new),
            ),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn unified_groups_delete(
    app: AppHandle,
    revision: i64,
    handles: Option<Vec<String>>,
    confirmed_count: usize,
    backup: Option<String>,
    confirmed: bool,
    workspace_token: Option<String>,
) -> Result<ManagementReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let handles = handles.map(|values| {
            if values.len() > 10_000 {
                return Err("Выберите не более 10 000 групп.".into());
            }
            values.into_iter().map(|value| {
                group_handle(Some(value))?.ok_or_else(|| "Укажите группу.".to_string())
            }).collect::<Result<Vec<_>, String>>()
        }).transpose()?;
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Write,
            |store| store.unified_delete_groups(
                revision, handles.as_deref(), confirmed_count,
                backup.as_deref().map(std::path::Path::new), confirmed,
            ),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn unified_work_assign(
    app: AppHandle,
    revision: i64,
    work: String,
    group: Option<String>,
    workspace_token: Option<String>,
) -> Result<ManagementReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Write,
            |routed_storage| {
                routed_storage.unified_assign_work(revision, &work, group_handle(group)?)
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn unified_works_assign(
    app: AppHandle,
    revision: i64,
    works: Vec<String>,
    group: Option<String>,
    workspace_token: Option<String>,
) -> Result<ManagementReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Write,
            |routed_storage| {
                routed_storage.unified_assign_works(revision, &works, group_handle(group)?)
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn unified_groups_preview(
    app: AppHandle,
    revision: i64,
    source: String,
    workspace_token: Option<String>,
) -> Result<UnifiedSettingsReview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                routed_storage.unified_groups_preview(revision, std::path::Path::new(&source))
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn unified_groups_import(
    app: AppHandle,
    revision: i64,
    source: String,
    hash: String,
    confirmed: bool,
    create_recovery: Option<bool>,
    workspace_token: Option<String>,
) -> Result<GroupsImportReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Write,
            |routed_storage| {
                let source = std::path::Path::new(&source);
                if create_recovery == Some(false) {
                    let receipt = routed_storage.unified_groups_import_without_recovery(
                        revision, source, &hash, confirmed,
                    )?;
                    return Ok(GroupsImportReceipt { receipt, recovery_path: None });
                }
                let recovery_root = app.path().app_local_data_dir().map_err(|error| error.to_string())?
                    .join("group-import-backups");
                let (receipt, recovery_path) = routed_storage.unified_groups_import_with_recovery(
                    revision,
                    source,
                    &hash,
                    confirmed,
                    &recovery_root,
                )?;
                Ok(GroupsImportReceipt { receipt, recovery_path })
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
#[derive(serde::Serialize)]
pub struct GroupsImportReceipt {
    #[serde(flatten)]
    receipt: ManagementReceipt,
    recovery_path: Option<std::path::PathBuf>,
}
#[tauri::command]
pub async fn unified_groups_export(
    app: AppHandle,
    revision: i64,
    destination: String,
    workspace_token: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                routed_storage.unified_groups_export(revision, std::path::Path::new(&destination))
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn unified_catalog_preview(
    app: AppHandle,
    revision: i64,
    source: String,
    workspace_token: Option<String>,
) -> Result<UnifiedSettingsReview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                routed_storage.unified_catalog_preview(revision, std::path::Path::new(&source))
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn unified_catalog_apply(
    app: AppHandle,
    revision: i64,
    source: String,
    hash: String,
    confirmed: bool,
    workspace_token: Option<String>,
) -> Result<UnifiedCatalogReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Runtime>().add_catalog_from_workbook(
            workspace_token.as_deref(), revision, std::path::Path::new(&source), &hash, confirmed,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
