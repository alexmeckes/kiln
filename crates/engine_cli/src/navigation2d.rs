//! Backwards-compatible re-export facade over [`engine_cli_authoring::navigation2d`].
pub use engine_cli_authoring::navigation2d::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn navigation2d(&self, request: Navigation2dRequest) -> Result<Value, CliError> {
        engine_cli_authoring::navigation2d::navigation2d(self, request)
    }
}
