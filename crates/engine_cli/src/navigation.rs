//! Backwards-compatible re-export facade over [`engine_cli_authoring::navigation`].
pub use engine_cli_authoring::navigation::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn navigation(&self, request: NavigationRequest) -> Result<Value, CliError> {
        engine_cli_authoring::navigation::navigation(self, request)
    }
}
