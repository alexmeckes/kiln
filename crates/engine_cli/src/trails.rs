//! Backwards-compatible re-export facade over [`engine_cli_authoring::trails`].
pub use engine_cli_authoring::trails::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn trails(&self, request: TrailsRequest) -> Result<Value, CliError> {
        engine_cli_authoring::trails::trails(self, request)
    }
}
