#![forbid(unsafe_code)]
//! Project observation queries, asset pipeline graph/preparation, atomic
//! multi-document transactions/journaling, and staged change evaluation & jobs.
//!
//! Executes against [`ChangesHost`] (supertrait [`engine_cli_authoring::AuthoringHost`]),
//! implemented by `engine_cli::project::Project`.

pub mod asset_pipeline;
pub mod changes;
pub mod query;
pub mod transaction;

pub use engine_cli_authoring::{
    AuthoringHost, asset_format, character, content, world_helpers as world,
};
pub use engine_cli_core::{
    CliError, DocumentGuard, MAX_DOCUMENT_BYTES, runtime_error, serialization_error, wire_value,
};
pub use engine_cli_inspect::asset_references;
pub use engine_cli_sim::{debug, regression_suite, scenario, store};

/// Host operations required by `query`, `asset_pipeline`, `transaction`, and `changes`.
/// Implemented by `engine_cli::project::Project`.
pub trait ChangesHost: AuthoringHost {
    /// Import a project-relative source asset into immutable storage.
    fn import_asset(&self, bytes: &[u8]) -> Result<serde_json::Value, CliError>;
    /// Whether this binary supports spawning background change-evaluation worker jobs.
    fn supports_background_workers(&self) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_and_limits_are_well_formed() {
        assert!(transaction::limits()["max_documents"].as_u64().unwrap() >= 1);
        assert!(transaction::request_schema()["oneOf"].is_array());
        assert!(query::observation_schema()["properties"].is_object());
        assert!(query::request_schema()["oneOf"].is_array());
        assert!(asset_pipeline::request_schema()["oneOf"].is_array());
        assert!(changes::request_schema()["oneOf"].is_array());
    }
}
