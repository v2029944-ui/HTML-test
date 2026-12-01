//! Stage and sync a new user export before publishing it without replacement.
use super::err;
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

pub(super) fn write_new_file_before(
    destination: &Path,
    write: impl FnOnce(&mut BufWriter<fs::File>) -> Result<(), String>,
    before_publish: impl FnOnce(),
) -> Result<(), String> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err("Export destination already exists".into());
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::Builder::new()
        .prefix(".analiz-export-")
        .tempfile_in(parent)
        .map_err(err)?;
    let (file, path) = staging.into_parts();
    let mut out = BufWriter::with_capacity(8192, file);
    write(&mut out)?;
    out.flush().map_err(err)?;
    out.get_ref().sync_all().map_err(err)?;
    drop(out);

    before_publish();
    path.persist_noclobber(destination).map_err(|error| err(error.error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_exports_are_invisible_and_cleaned_after_a_write_failure() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("groups.json");
        let result = write_new_file_before(&destination, |out| {
            out.write_all(b"{\"partial\":").map_err(err)?;
            out.flush().map_err(err)?;
            assert!(!destination.exists());
            Err("injected failure".into())
        }, || panic!("An incomplete export must not reach publication"));
        assert_eq!(result.unwrap_err(), "injected failure");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn publication_refuses_a_destination_created_while_the_export_is_staged() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("groups.json");
        let result = write_new_file_before(
            &destination,
            |out| out.write_all(b"new export").map_err(err),
            || fs::write(&destination, b"existing file").unwrap(),
        );
        assert!(result.is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"existing file");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
