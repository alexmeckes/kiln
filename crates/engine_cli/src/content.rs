//! Backwards-compatible re-export facade over [`engine_cli_authoring::content`].
pub use engine_cli_authoring::content::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn prefab_operation(&self, operation: &str, args: Value) -> Result<Value, CliError> {
        engine_cli_authoring::content::prefab_operation(self, operation, args)
    }
}
