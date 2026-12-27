//! Advisory project lock shared by the CLI and the slim feedback worker.
//! The host's ProjectGuard owns nesting and transaction recovery.
use super::{create_durable_directory, history_file_exists};
use crate::CliError;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{File, OpenOptions},
    path::Path,
};

/// One exclusive lock, shared by all nested guards on the acquiring thread.
pub struct ProjectFileLock(File);

impl ProjectFileLock {
    pub fn acquire(root: &Path) -> Result<Self, CliError> {
        let engine = root.join(".engine");
        create_durable_directory(&engine)?;
        let path = engine.join("project.lock");
        history_file_exists(&path)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options
            .open(&path)
            .map_err(|error| CliError::io(&path, error))?;
        fs2::FileExt::lock_exclusive(&file).map_err(|error| CliError::io(&path, error))?;
        Ok(Self(file))
    }
}

impl Drop for ProjectFileLock {
    fn drop(&mut self) {
        // A duplicate descriptor can outlive the File during process creation.
        // Release explicitly as soon as the last project guard goes away.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

#[cfg(all(test, unix))]
#[test]
fn last_guard_unlocks_even_when_another_descriptor_is_still_open() {
    use std::rc::Rc;
    let dir = tempfile::tempdir().unwrap();
    let first = Rc::new(ProjectFileLock::acquire(dir.path()).unwrap());
    let nested = Rc::clone(&first);
    let duplicate = first.0.try_clone().unwrap();
    let independent = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join(".engine/project.lock"))
        .unwrap();
    drop(first);
    assert_eq!(
        fs2::FileExt::try_lock_exclusive(&independent)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(nested);
    fs2::FileExt::try_lock_exclusive(&independent).unwrap();
    drop(duplicate);
}
