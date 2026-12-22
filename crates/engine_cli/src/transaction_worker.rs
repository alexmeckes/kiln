//! Minimal project observation lock for slim `engine-feedback-worker` builds.
use crate::{
    CliError,
    project::Project,
    store::{create_durable_directory, history_file_exists},
};
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    path::PathBuf,
    rc::{Rc, Weak},
};

thread_local! {
    static HELD: RefCell<BTreeMap<PathBuf, Weak<LockOwner>>> = const { RefCell::new(BTreeMap::new()) };
}

struct LockOwner {
    _file: File,
}

pub struct ProjectGuard {
    _owner: Rc<LockOwner>,
}

fn has_pending(project: &Project) -> Result<bool, CliError> {
    let directory = project.root().join(".engine/transactions");
    match fs::symlink_metadata(&directory) {
        Ok(meta) if meta.is_dir() => history_file_exists(&directory.join("pending.json")),
        Ok(_) => Err(CliError::new(
            "transaction_corrupt",
            "Transaction history must be a directory",
            json!({"path": directory}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CliError::io(&directory, error)),
    }
}

impl ProjectGuard {
    fn acquire_observation(project: &Project) -> Result<Self, CliError> {
        let root = project.root().to_path_buf();
        if let Some(owner) = HELD.with(|held| held.borrow().get(&root).and_then(Weak::upgrade)) {
            return Ok(Self { _owner: owner });
        }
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
        let owner = Rc::new(LockOwner { _file: file });
        HELD.with(|held| {
            let mut held = held.borrow_mut();
            held.retain(|_, value| value.strong_count() > 0);
            held.insert(root, Rc::downgrade(&owner));
        });
        let guard = Self { _owner: owner };
        if has_pending(project)? {
            return Err(CliError::new(
                "pending_recovery",
                "Read-only observation requires recovery of the pending project transaction",
                json!({"operation": "transact", "request": {"operation": "recover"}}),
            ));
        }
        Ok(guard)
    }
}

impl Project {
    pub fn authored_guard(&self) -> Result<ProjectGuard, CliError> {
        self.observation_guard()
    }

    pub fn observation_guard(&self) -> Result<ProjectGuard, CliError> {
        ProjectGuard::acquire_observation(self)
    }
}
