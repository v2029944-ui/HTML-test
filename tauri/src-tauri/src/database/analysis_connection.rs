//! A bounded SQLite session for analytics, reports and management reads.
use super::{err, Storage, STORAGE_SCHEMA_VERSION};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashMap,
    fs,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
    time::Duration,
};

const SESSION_PRAGMAS: &str = "PRAGMA synchronous=FULL; PRAGMA temp_store=FILE;
     PRAGMA main.cache_size=-32768; PRAGMA temp.cache_size=-32768;";

#[derive(Default)]
pub(super) struct LocalConnections {
    analysis: Mutex<Option<Connection>>,
    snapshots: Mutex<Option<Connection>>,
    pub(super) migrated: Mutex<bool>,
}

pub(super) fn for_database(root: &Path) -> Result<Arc<LocalConnections>, String> {
    static DATABASES: OnceLock<Mutex<HashMap<PathBuf, Weak<LocalConnections>>>> = OnceLock::new();
    let path = fs::canonicalize(root).map_err(err)?;
    let mut databases = DATABASES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(err)?;
    databases.retain(|_, state| state.strong_count() != 0);
    if let Some(state) = databases.get(&path).and_then(Weak::upgrade) {
        return Ok(state);
    }
    let state = Arc::new(LocalConnections::default());
    databases.insert(path, Arc::downgrade(&state));
    Ok(state)
}

pub(super) struct AnalysisConnection<'a> {
    slot: MutexGuard<'a, Option<Connection>>,
    keep_snapshot: bool,
}

impl Storage {
    pub(super) fn connect_analysis(&self) -> Result<AnalysisConnection<'_>, String> {
        self.connect_analysis_with(|| self.connect())
    }

    pub(super) fn connect_analysis_with(
        &self,
        open: impl FnOnce() -> Result<Connection, String>,
    ) -> Result<AnalysisConnection<'_>, String> {
        self.analysis_session(&self.local_connections.analysis, false, || {
            // Preserve each caller's initialization rules before converting
            // the long-lived connection into a read-only SQLite handle.
            drop(open()?);
            self.open_analysis_reader()
        })
    }

    pub(super) fn connect_analysis_snapshot(&self) -> Result<AnalysisConnection<'_>, String> {
        self.analysis_session(&self.local_connections.snapshots, true, || {
            self.open_analysis_reader()
        })
    }

    fn open_analysis_reader(&self) -> Result<Connection, String> {
        let connection =
            Connection::open_with_flags(self.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(err)?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(err)?;
        if version > STORAGE_SCHEMA_VERSION {
            return Err("Версия схемы SQLite новее поддерживаемой программой.".into());
        }
        Ok(connection)
    }

    fn analysis_session<'a>(
        &self,
        connection: &'a Mutex<Option<Connection>>,
        keep_snapshot: bool,
        open: impl FnOnce() -> Result<Connection, String>,
    ) -> Result<AnalysisConnection<'a>, String> {
        let mut slot = connection.lock().map_err(err)?;
        if slot.is_none() {
            let connection = open()?;
            connection.execute_batch(SESSION_PRAGMAS).map_err(err)?;
            *slot = Some(connection);
        }
        Ok(AnalysisConnection {
            slot,
            keep_snapshot,
        })
    }
}

impl Deref for AnalysisConnection<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.slot.as_ref().expect("checked-out analysis connection")
    }
}

impl DerefMut for AnalysisConnection<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.slot.as_mut().expect("checked-out analysis connection")
    }
}

impl Drop for AnalysisConnection<'_> {
    fn drop(&mut self) {
        if reset(self, self.keep_snapshot).is_err() {
            self.slot.take();
            eprintln!("Не удалось сбросить соединение SQLite. Оно будет открыто заново.");
        }
    }
}

fn reset(connection: &Connection, keep_snapshot: bool) -> rusqlite::Result<()> {
    connection.progress_handler(0, None::<fn() -> bool>);
    if !connection.is_autocommit() {
        connection.execute_batch("ROLLBACK")?;
    }
    let attached: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_database_list WHERE name NOT IN ('main','temp'))",
        [],
        |row| row.get(0),
    )?;
    if attached {
        return Err(rusqlite::Error::InvalidQuery);
    }
    connection.busy_timeout(Duration::from_secs(5))?;
    // Changing temp_store invalidates the entire TEMP schema. No SQL runs
    // while MEMORY is selected, and the main database page cache stays warm.
    if keep_snapshot {
        connection.execute_batch(
            "DROP TABLE IF EXISTS temp.analysis_filter_items; DROP TABLE IF EXISTS temp.analysis_filters;",
        )?;
    } else {
        connection.execute_batch("PRAGMA temp_store=MEMORY;")?;
    }
    connection.execute_batch(SESSION_PRAGMAS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_reads_warm_the_same_session_used_by_analytics() {
        let root = tempfile::tempdir().unwrap();
        let store = Storage::new(root.path().to_owned()).unwrap();
        let revision = crate::storage::read_model::revision(&store.connect().unwrap()).unwrap();
        assert!(store
            .report_page(revision, &crate::storage::ReadFilter::default(), None, 10)
            .unwrap()
            .is_empty());
        assert_eq!(store.management_revision().unwrap(), revision);
        let connection = store
            .connect_analysis_with(|| panic!("read connection was not retained"))
            .unwrap();
        assert_eq!(
            connection
                .pragma_query_value(Some("main"), "cache_size", |r| r.get::<_, i64>(0))
                .unwrap(),
            -32768
        );
    }

    #[test]
    fn analytics_reuses_a_session_for_the_same_database_and_resets_it_on_error() {
        let root = tempfile::tempdir().unwrap();
        let first = Storage::new(root.path().to_owned()).unwrap();
        let second = Storage::new(root.path().join(".")).unwrap();
        assert!(Arc::ptr_eq(
            &first.local_connections,
            &second.local_connections
        ));
        let changes = {
            let connection = first.connect_analysis().unwrap();
            connection.execute_batch("CREATE TEMP TABLE pending(k); CREATE TEMP VIEW summaries AS SELECT k FROM pending; BEGIN; INSERT INTO pending VALUES('live');").unwrap();
            // A cancellation from this request must never affect the next one.
            connection.progress_handler(1, Some(|| true));
            assert!(connection
                .query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
                .is_err());
            connection.total_changes()
        };
        let connection = second.connect_analysis().unwrap();
        assert_eq!(connection.total_changes(), changes);
        assert!(connection.is_autocommit());
        assert!(connection
            .query_row("SELECT count(*) FROM temp.sqlite_schema", [], |row| row
                .get::<_, i64>(0))
            .is_ok_and(|objects| objects == 0));
        assert!(connection.is_readonly("main").unwrap());
        for schema in ["main", "temp"] {
            let kib: i64 = connection
                .pragma_query_value(Some(schema), "cache_size", |row| row.get(0))
                .unwrap();
            assert_eq!(kib, -32768);
        }
        assert_eq!(
            connection
                .pragma_query_value(None, "temp_store", |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
