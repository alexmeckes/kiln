//! Backwards-compatible re-export facade over [`engine_cli_authoring::collider`].
pub use engine_cli_authoring::collider::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn collider(&self, request: ColliderRequest) -> Result<Value, CliError> {
        engine_cli_authoring::collider::collider(self, request)
    }
}
