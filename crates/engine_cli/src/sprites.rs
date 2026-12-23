//! Backwards-compatible re-export facade over [`engine_cli_authoring::sprites`].
pub use engine_cli_authoring::sprites::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn sprites(&self, request: SpritesRequest) -> Result<Value, CliError> {
        engine_cli_authoring::sprites::sprites(self, request)
    }
}
