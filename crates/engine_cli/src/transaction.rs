//! Backwards-compatible re-export facade over [`engine_cli_changes::transaction`].
pub use engine_cli_changes::transaction::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn authored_guard(&self) -> Result<ProjectGuard, CliError> {
        engine_cli_changes::transaction::authored_guard(self)
    }

    pub fn observation_guard(&self) -> Result<ProjectGuard, CliError> {
        engine_cli_changes::transaction::observation_guard(self)
    }

    pub fn transaction(&self, request: TransactionRequest) -> Result<Value, CliError> {
        engine_cli_changes::transaction::transaction(self, request)
    }

    #[doc(hidden)]
    pub fn prepare_change_overlay(
        &self,
        validation_catalog: &str,
        read_set: &std::collections::BTreeMap<String, DocumentGuard>,
        writes: &std::collections::BTreeMap<String, Option<engine_model::Scene>>,
        world_roots: &[String],
        observation: &crate::query::ProjectObservation,
    ) -> Result<PreparedChangeOverlay, CliError> {
        engine_cli_changes::transaction::prepare_change_overlay(
            self,
            validation_catalog,
            read_set,
            writes,
            world_roots,
            observation,
        )
    }

    #[doc(hidden)]
    pub fn transaction_replay(
        &self,
        request_id: &str,
        context_digest: &str,
    ) -> Result<Option<Value>, CliError> {
        engine_cli_changes::transaction::transaction_replay(self, request_id, context_digest)
    }

    #[doc(hidden)]
    pub fn validate_import_transaction(
        &self,
        validation_catalog: &str,
        read_set: &std::collections::BTreeMap<String, DocumentGuard>,
        writes: &std::collections::BTreeMap<String, Option<Value>>,
        world_roots: &[String],
        validate_assets: impl Fn(&engine_model::Scene) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        engine_cli_changes::transaction::validate_import_transaction(
            self,
            validation_catalog,
            read_set,
            writes,
            world_roots,
            validate_assets,
        )
    }
}
