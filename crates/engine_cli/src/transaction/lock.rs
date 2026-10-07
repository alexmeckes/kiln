use super::journal;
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
    fs::{File, OpenOptions},
    path::PathBuf,
    rc::{Rc, Weak},
};

thread_local! {
    static HELD: RefCell<BTreeMap<PathBuf, Weak<LockOwner>>> = const { RefCell::new(BTreeMap::new()) };
}
struct LockOwner {
    _file: File,
}

/// Same-thread nested operations share ownership. The guard is deliberately not
/// Send: another thread must acquire its own OS lock, rather than inherit a bypass.
pub struct ProjectGuard {
    _owner: Rc<LockOwner>,
}

impl ProjectGuard {
    pub(super) fn acquire(project: &Project, recover: bool) -> Result<Self, CliError> {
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
        // Register ownership before recovery: asset checks may enter Project
        // again. They still execute inside this same project lock.
        if recover {
            journal::recover(project)?;
        } else if journal::has_pending(project)? {
            return Err(CliError::new(
                "pending_recovery",
                "Read-only observation requires recovery of the pending project transaction",
                json!({"operation":"transact","request":{"operation":"recover"}}),
            ));
        }
        Ok(guard)
    }
}
