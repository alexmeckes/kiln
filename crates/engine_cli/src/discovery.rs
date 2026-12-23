//! Backwards-compatible re-export facade over [`engine_cli_inspect::discovery`] plus
//! `Project::discover`.

pub use engine_cli_inspect::discovery::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    /// Inspect registered declarations without building or running a game world.
    pub fn discover(&self, request: DiscoveryRequest) -> Result<Value, CliError> {
        request.validate()?;
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "discover",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        discover_with_operations(
            &request,
            crate::schema::operation_schemas,
            crate::schema::operation_description,
        )
    }
}
