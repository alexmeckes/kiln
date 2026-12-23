//! Backwards-compatible re-export facade over [`engine_cli_changes::asset_pipeline`].
pub use engine_cli_changes::asset_pipeline::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn asset_pipeline(&self, request: AssetRequest) -> Result<Value, CliError> {
        engine_cli_changes::asset_pipeline::asset_pipeline(self, request)
    }
}
