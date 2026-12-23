//! Backwards-compatible re-export facade over [`engine_cli_authoring::material`].
pub use engine_cli_authoring::material::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn material(&self, request: MaterialRequest) -> Result<Value, CliError> {
        engine_cli_authoring::material::material(self, request)
    }
}
