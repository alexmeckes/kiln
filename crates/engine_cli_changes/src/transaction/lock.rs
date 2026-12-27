use super::journal;
use crate::{CliError, store::ProjectFileLock};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    rc::{Rc, Weak},
};

thread_local! {
    static HELD: RefCell<BTreeMap<PathBuf, Weak<ProjectFileLock>>> = const { RefCell::new(BTreeMap::new()) };
}

/// Same-thread nested operations share ownership. The guard is deliberately not
/// Send: another thread must acquire its own OS lock, rather than inherit a bypass.
pub struct ProjectGuard {
    _owner: Rc<ProjectFileLock>,
}

impl ProjectGuard {
    pub fn acquire(project: &dyn crate::ChangesHost, recover: bool) -> Result<Self, CliError> {
        let root = project.root().to_path_buf();
        if let Some(owner) = HELD.with(|held| held.borrow().get(&root).and_then(Weak::upgrade)) {
            return Ok(Self { _owner: owner });
        }
        let owner = Rc::new(ProjectFileLock::acquire(&root)?);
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
