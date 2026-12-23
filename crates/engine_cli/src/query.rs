//! Backwards-compatible re-export facade over [`engine_cli_changes::query`].
pub use engine_cli_changes::query::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn query(&self, request: QueryRequest) -> Result<Value, CliError> {
        engine_cli_changes::query::query(self, request)
    }
}
