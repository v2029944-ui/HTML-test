//! Native workbook review/apply for an isolated personal v6 diagnostic profile.
use super::*;
use crate::storage::AppRestoreLock;

impl Runtime {
    /// The caller validates the diagnostic profile and fixture path again while
    /// holding SQLite's write transaction. There is no writable Runtime access.
    pub(crate) fn smoke_personal_excel(
        &self, lease: &AppRestoreLock, workspace: &str, source: &str, options: &PartsWorkbook,
        source_id: &str, expected: Option<(&str, &PartsImportConfirmation)>,
        validate_fixture: impl Fn(&Storage) -> Result<(), String>,
    ) -> Result<PartsImportReview, String> {
        self.execute(Some(workspace), Access::PersonalOnly, |store| {
            validate_fixture(store)?;
            if !store.personal_parts_read_only {
                return Err("Для импорта Excel нужна подтверждённая личная v6.".into());
            }
            let profile = store.root().canonicalize().map_err(err)?;
            let scratch = tempfile::tempdir_in(&profile).map_err(err)?;
            let area = StageArea::open(scratch.path().to_path_buf()).map_err(err)?;
            with_workbook(&area, source, options, |prepared, options_key, cancel| {
                lease.with_personal_excel_transaction(store, expected.is_some(), |tx| {
                    validate_fixture(store)?;
                    let review = WorkbookReview { workspace, source, selected_id: source_id, replace_legacy: false }
                        .inspect(WorkbookTarget::Personal(&profile, tx), prepared, options_key, expected, cancel)?;
                    validate_fixture(store)?;
                    if expected.is_some() {
                        prepared.validate_source_and_database(cancel).map_err(err)?;
                    }
                    Ok(review)
                })
            })
        })
    }
}

#[cfg(test)]
#[path = "personal_parts_import_tests.rs"]
mod tests;
