//! Backwards-compatible re-export facade over [`engine_cli_authoring::sequence`].
pub use engine_cli_authoring::sequence::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn sequence(&self, request: SequenceRequest) -> Result<Value, CliError> {
        engine_cli_authoring::sequence::sequence(self, request)
    }
}
