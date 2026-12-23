//! Backwards-compatible re-export facade over [`engine_cli_authoring::tiles`].
pub use engine_cli_authoring::tiles::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn tiles(&self, request: TilesRequest) -> Result<Value, CliError> {
        engine_cli_authoring::tiles::tiles(self, request)
    }
}
