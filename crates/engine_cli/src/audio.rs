//! Backwards-compatible re-export facade over [`engine_cli_authoring::audio`].
pub use engine_cli_authoring::audio::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn audio(&self, request: AudioRequest) -> Result<Value, CliError> {
        engine_cli_authoring::audio::audio(self, request)
    }
}
