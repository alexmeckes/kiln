//! Progressive discovery over one selected application's exact declarations.
//! Catalog cursors pin declarations and request schemas, not authored scenes.
mod catalog;
mod projection;
mod schema;
#[cfg(test)]
mod tests;
mod types;
mod validation;

use crate::CliError;
pub use engine_cli_core::suggest_names;
pub use schema::request_schema;
use serde_json::{Value, json};
use std::collections::BTreeMap;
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

pub fn discover_with_operations(
    request: &DiscoveryRequest,
    operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
    operation_description: fn(&str) -> Option<&'static str>,
) -> Result<Value, CliError> {
    let catalog = catalog::observe_with_operations(operation_schemas, operation_description)?;
    project_request(request, &catalog)
}

/// Use the exact scene registration, including the project's authored logical actions.
pub fn discover_scripted_entry(
    request: &DiscoveryRequest,
    scene: &engine_model::Scene,
    operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
    operation_description: fn(&str) -> Option<&'static str>,
) -> Result<Value, CliError> {
    let catalog =
        catalog::Catalog::for_scripted_entry(scene, operation_schemas, operation_description)?;
    project_request(request, &catalog)
}

fn project_request(
    request: &DiscoveryRequest,
    catalog: &catalog::Catalog,
) -> Result<Value, CliError> {
    match request {
        DiscoveryRequest::List {
            kind,
            search,
            limit,
            cursor,
            include_metadata,
        } => projection::list_with_metadata(
            catalog,
            *kind,
            search.as_deref(),
            *limit,
            cursor.as_ref(),
            &validation::selection_hash(request)?,
            include_metadata.unwrap_or(true),
        ),
        DiscoveryRequest::Get {
            kind,
            name,
            pointer,
            catalog_revision,
            include_metadata,
        } => projection::get_with_metadata(
            catalog,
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
            catalog,
            items,
            catalog_revision.as_deref(),
            include_metadata.unwrap_or(true),
        ),
    }
}

fn error(code: &str, message: impl Into<String>, details: Value) -> CliError {
    CliError::new(code, message, details)
}

fn limit_error(message: &str) -> CliError {
    error("discovery_limit", message, json!({"limits":limits()}))
}
