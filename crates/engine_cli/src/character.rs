//! Backwards-compatible re-export facade over [`engine_cli_authoring::character`].
pub use engine_cli_authoring::character::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn character(&self, request: CharacterRequest) -> Result<Value, CliError> {
        engine_cli_authoring::character::character(self, request)
    }
}
