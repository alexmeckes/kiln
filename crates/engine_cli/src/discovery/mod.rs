//! Progressive discovery over one selected application's exact declarations.
//! Catalog cursors pin declarations and request schemas, not authored scenes.
mod catalog;
mod projection;
mod schema;
#[cfg(test)]
mod tests;
mod types;
mod validation;

use crate::{CliError, project::Project};
pub(crate) use projection::suggest_names;
pub use schema::request_schema;
use serde_json::{Value, json};
pub use types::{DiscoveryCursor, DiscoveryGetItem, DiscoveryKind, DiscoveryRequest};

pub const MAX_REQUEST_BYTES: usize = 16 * 1024;
pub const MAX_REPORT_BYTES: usize = 64 * 1024;
pub(super) const MAX_DESCRIPTION_BYTES: usize = 512;

pub fn limits() -> Value {
    json!({
        "request_bytes":MAX_REQUEST_BYTES,"report_bytes":MAX_REPORT_BYTES,
        "report_scope":"compact JSON result; excludes transport envelopes and CLI pretty formatting",
        "default_rows":25,"maximum_rows":100,"search_bytes":128,
        "name_bytes":256,"pointer_bytes":1024,
        "description_bytes":MAX_DESCRIPTION_BYTES,
        "pagination":"whole rows; deterministic kind/name order; catalog and selection pinned",
        "search":"case-insensitive substring of declaration name or description",
        "operation_coverage":"JSON request contracts exposed by engine schema plus discover; not every CLI command",
        "component_descriptors":"engine descriptors, not necessarily JSON Schema",
        "system_access":"advisory unless descriptor.access_enforcement is checked; checked access is a restricted Rust API, not a sandbox or parallel execution guarantee",
        "system_order":"declaration_index is catalog declaration order; before/after determine runtime execution order"
    })
}

impl Project {
    /// Inspect registered declarations without building or running a game world.
    pub fn discover(&self, request: DiscoveryRequest) -> Result<Value, CliError> {
        request.validate()?;
        // The selected worker owns the registry. Resolve it before reading any
        // catalog. Unlike schema(), this path never compiles or selects a build.
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "discover",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        // No project/content lock is needed: this operation reads no authored
        // sources or transaction state. Identity pins the compiled declarations,
        // and later editing still requires its original document/query guards.
        let catalog = catalog::Catalog::observe()?;
        match &request {
            DiscoveryRequest::List {
                kind,
                search,
                limit,
                cursor,
                include_metadata,
            } => projection::list_with_metadata(
                &catalog,
                *kind,
                search.as_deref(),
                *limit,
                cursor.as_ref(),
                &validation::selection_hash(&request)?,
                include_metadata.unwrap_or(true),
            ),
            DiscoveryRequest::Get {
                kind,
                name,
                pointer,
                catalog_revision,
                include_metadata,
            } => projection::get_with_metadata(
                &catalog,
                *kind,
                name,
                pointer,
                catalog_revision.as_deref(),
                include_metadata.unwrap_or(true),
            ),
            DiscoveryRequest::GetMany {
                items,
                catalog_revision,
                include_metadata,
            } => projection::get_many(
                &catalog,
                items,
                catalog_revision.as_deref(),
                include_metadata.unwrap_or(true),
            ),
        }
    }
}

fn error(code: &str, message: impl Into<String>, details: Value) -> CliError {
    CliError::new(code, message, details)
}

fn limit_error(message: &str) -> CliError {
    error("discovery_limit", message, json!({"limits":limits()}))
}
