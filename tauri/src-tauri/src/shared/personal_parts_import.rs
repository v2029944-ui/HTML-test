//! Native workbook review/apply for an isolated personal v6 diagnostic profile.
use super::*;
use crate::storage::{ensure_import_active, AppRestoreLock, ImportJob};

impl Runtime {
    #[cfg(feature = "ci-webview2")]
    pub(crate) fn diagnostic_personal_excel_sources(&self, workspace: &str,
        validate: impl FnOnce(&Storage) -> Result<(), String>) -> Result<Vec<PartsSource>, String> {
        self.execute(Some(workspace), Access::PersonalOnly, |store| {
            validate(store)?;
            if !store.personal_parts_read_only {
                return Err("Для импорта Excel нужна подтверждённая личная v6.".into());
            }
            PartsSource::list(&store.connect()?).map_err(err)
        })
    }

    pub(crate) fn diagnostic_personal_rename_source(
        &self, lease: &AppRestoreLock, workspace: &str, revision: i64, source_id: &str, name: &str,
        validate: impl FnOnce(&Storage) -> Result<(), String>,
    ) -> Result<PersonalSourceRenameReceipt, String> {
        self.execute(Some(workspace), Access::PersonalOnly, |store| {
            validate(store)?;
            lease.rename_personal_source(store, revision, source_id, name)
        })
    }

    /// Only the two short workspace checks and the actual SQLite operation
    /// pin Runtime state. No SQLite handle crosses the staging phase.
    pub(crate) fn smoke_personal_excel(
        &self, lease: &AppRestoreLock, workspace: &str, source: &str, options: &PartsWorkbook,
        source_id: &str, expected: Option<(&str, &PartsImportConfirmation)>, job: &ImportJob,
        validate_fixture: impl Fn(&Path) -> Result<(), String>,
    ) -> Result<PartsImportReview, String> {
        let check = |store: &Storage| {
            validate_fixture(store.root())?;
            if !store.personal_parts_read_only || store.parts_checkout {
                return Err("Для импорта Excel нужна подтверждённая личная v6.".into());
            }
            let conn = store.connect()?;
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM report_data_sources WHERE id=?1)",
                [source_id], |row| row.get(0),
            ).map_err(err)?;
            if !exists {
                return Err("Выбранный источник F-32 отсутствует.".into());
            }
            Ok((store.root().canonicalize().map_err(err)?, read_model::revision(&conn)?))
        };
        let (profile, revision) = self.execute(Some(workspace), Access::PersonalOnly, &check)?;
        validate_fixture(&profile)?;
        ensure_import_active(job.cancellation())?;
        let scratch = tempfile::tempdir_in(&profile).map_err(err)?;
        let area = StageArea::open(scratch.path().to_path_buf()).map_err(err)?;
        with_workbook(&area, source, options, job.cancellation_handle(), |prepared, options_key, cancel| {
            prepared.validate(cancel).map_err(err)?;
            self.execute(Some(workspace), Access::PersonalOnly, |store| {
                if check(store)? != (profile.clone(), revision) {
                    return Err("Профиль или ревизия изменились. Повторите предпросмотр.".into());
                }
                ensure_import_active(cancel)?;
                lease.with_personal_excel_transaction(store, expected.is_some(), job, |tx| {
                    if read_model::revision(tx)? != revision {
                        return Err("Ревизия изменилась. Повторите предпросмотр.".into());
                    }
                    let review = WorkbookReview { workspace, source, selected_id: source_id, replace_legacy: false }
                        .inspect(WorkbookTarget::Personal(&profile, tx), prepared, options_key, expected, cancel)?;
                    validate_fixture(&profile)?;
                    ensure_import_active(cancel)?;
                    prepared.validate_source_and_database(cancel).map_err(err)?;
                    ensure_import_active(cancel)?;
                    Ok(review)
                })
            })
        })
    }
}

#[cfg(test)]
#[path = "personal_parts_import_tests.rs"]
mod tests;
