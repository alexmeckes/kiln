//! Backwards-compatible re-export facade over [`engine_cli_authoring::effects`].
pub use engine_cli_authoring::effects::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn effects(&self, request: EffectsRequest) -> Result<Value, CliError> {
        engine_cli_authoring::effects::effects(self, request)
    }
}
