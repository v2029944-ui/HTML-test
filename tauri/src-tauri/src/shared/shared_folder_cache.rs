//! Private working SQLite and its verified transport payload, retained between launches.
use super::*;
use std::io::ErrorKind;

const MARKER: &str = "checkout.json";
const DIRECTORY_PREFIX: &str = "checkout-";
pub(super) const WIRE: &str = "snapshot.sqlite3";

pub(super) struct LocalDirectory {
    path: PathBuf,
    temporary: Option<TempDir>,
}

impl LocalDirectory {
    pub(super) fn new(parent: &Path) -> Result<Self, String> {
        let temporary = tempfile::Builder::new()
            .prefix(DIRECTORY_PREFIX)
            .tempdir_in(parent)
            .map_err(err)?;
        Ok(Self {
            path: temporary.path().to_owned(),
            temporary: Some(temporary),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    folder: PathBuf,
    leaf: String,
    generation: u64,
    digest: Option<[u8; 32]>,
}

pub(super) struct SavedCheckout {
    record: Record,
    dir: PathBuf,
}

impl SavedCheckout {
    pub(super) fn read(parent: &Path, folder: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        let file = open_regular(&parent.join(MARKER)).ok()?;
        file.take(64 * 1024 + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() > 64 * 1024 {
            return None;
        }
        let record: Record = serde_json::from_slice(&bytes).ok()?;
        let suffix = record.leaf.strip_prefix(DIRECTORY_PREFIX)?;
        if record.folder != folder
            || suffix.is_empty()
            || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return None;
        }
        let dir = parent.join(&record.leaf);
        if directory(&dir).ok().as_ref() != Some(&dir) {
            return None;
        }
        Some(Self { record, dir })
    }

    pub(super) fn open_wire(&self) -> Result<File, String> {
        open_regular(&self.dir.join(WIRE))
    }

    pub(super) fn reopen(
        &self,
        folder: &Path,
        generation: u64,
        digest: Option<[u8; 32]>,
    ) -> Option<Checkout> {
        if self.record.generation != generation || self.record.digest != digest {
            return None;
        }
        let storage = Storage::new(self.dir.clone()).ok()?;
        let mut file = open_regular(&storage.db_path()).ok()?;
        let mut header = [0; 16];
        file.read_exact(&mut header).ok()?;
        if &header != b"SQLite format 3\0" {
            return None;
        }
        drop(file);
        for sidecar in [
            "reports.sqlite3-wal",
            "reports.sqlite3-shm",
            "reports.sqlite3-journal",
        ] {
            let path = self.dir.join(sidecar);
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Ok(_) => {
                    open_regular(&path).ok()?;
                }
                Err(_) => return None,
            }
        }
        // A readable revision and SQLite header don't establish that the
        // report tables survived a crash. A damaged copy must fall back to
        // Checkout::open's verified wire path.
        let connection = storage.connect().ok()?;
        let integrity: String = connection
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .ok()?;
        if integrity != "ok" {
            return None;
        }
        crate::storage::read_model::revision(&connection).ok()?;
        drop(connection);
        Some(Checkout {
            storage,
            snapshot: LocalSnapshot {
                folder: folder.to_owned(),
                local: LocalDirectory {
                    path: self.dir.clone(),
                    temporary: None,
                },
                generation,
                digest,
                reset_missing: false,
            },
        })
    }
}

impl Checkout {
    pub(in crate::storage) fn retain(&mut self, publication: Option<&Publication>) {
        if self.retain_inner(publication).is_err() {
            // A failed local cache write must not invalidate an already verified
            // checkout or report a successfully published mutation as failed.
            eprintln!("Не удалось сохранить рабочую копию общей базы для следующего запуска.");
        }
    }

    fn retain_inner(&mut self, publication: Option<&Publication>) -> Result<(), String> {
        let snapshot = &mut self.snapshot;
        let local = &mut snapshot.local;
        if local.temporary.is_none() {
            return Ok(());
        }
        let parent = local.path.parent().ok_or("Нет папки кэша общей базы.")?;
        let leaf = local
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Нет имени локальной копии.")?;
        if let Some(publication) = publication {
            let mut wire = NamedTempFile::new_in(&local.path).map_err(err)?;
            publication.copy(wire.as_file_mut())?;
            wire.as_file().sync_all().map_err(err)?;
            wire.into_temp_path()
                .persist(local.path.join(WIRE))
                .map_err(err)?;
        }
        let previous = SavedCheckout::read(parent, &snapshot.folder);
        let mut temporary = NamedTempFile::new_in(parent).map_err(err)?;
        serde_json::to_writer(
            &mut temporary,
            &Record {
                folder: snapshot.folder.clone(),
                leaf: leaf.to_owned(),
                generation: snapshot.generation,
                digest: snapshot.digest,
            },
        )
        .map_err(err)?;
        temporary.as_file().sync_all().map_err(err)?;
        temporary
            .into_temp_path()
            .persist(parent.join(MARKER))
            .map_err(err)?;
        if let Some(directory) = local.temporary.take() {
            local.path = directory.keep();
        }
        if let Some(previous) = previous {
            if previous.dir != local.path && fs::remove_dir_all(previous.dir).is_err() {
                eprintln!("Не удалось очистить предыдущую рабочую копию общей базы.");
            }
        }
        Ok(())
    }
}
