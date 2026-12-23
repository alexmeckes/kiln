//! Backwards-compatible re-export facade over [`engine_cli_changes::changes`] plus
//! `ChangesHost` implementation for `Project`.
pub use engine_cli_changes::changes::*;

use crate::{CliError, project::Project};
use engine_cli_changes::ChangesHost;
use serde_json::Value;
use std::path::Path;

impl ChangesHost for Project {
    fn import_asset(&self, bytes: &[u8]) -> Result<Value, CliError> {
        Project::import_asset(self, bytes)
    }

    fn supports_background_workers(&self) -> bool {
        crate::entry::supports_background_workers()
    }
}

pub fn run_job_worker(root: &Path, job_id: &str, generation: u64) -> Result<Value, CliError> {
    let project = Project::open(root)?;
    engine_cli_changes::changes::run_job_worker(&project, job_id, generation)
}

impl Project {
    pub fn change(&self, request: ChangeRequest) -> Result<Value, CliError> {
        engine_cli_changes::changes::change(self, request)
    }
}
