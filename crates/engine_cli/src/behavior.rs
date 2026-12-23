//! Backwards-compatible re-export facade over [`engine_cli_authoring::behavior`].
pub use engine_cli_authoring::behavior::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn behavior(&self, request: BehaviorRequest) -> Result<Value, CliError> {
        engine_cli_authoring::behavior::behavior(self, request)
    }
}
