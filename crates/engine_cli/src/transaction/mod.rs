//! Guarded scene groups with one durable publication decision.
//!
//! Project operations acquire the project lock before prefab or scene locks.
//! Cooperating readers see a recovered complete group or an explicit recovery
//! error. Filesystem readers ignoring that lock may observe intermediate writes.
mod candidate;
mod document;
mod journal;
mod lock;
mod validation;

use crate::{CliError, project::Project};
pub(crate) use candidate::{PreparedChangeOverlay, pinned_scene, pinned_world};
use engine_model::Scene;
pub use lock::ProjectGuard;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MAX_DOCUMENTS: usize = 64;
pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_RECEIPT_BYTES: usize = 128 * 1024;
pub const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentGuard {
    pub document_id: String,
    /// Null means this path must be absent, including when undo deletes a creation.
    pub revision: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransactionRequest {
    Apply {
        request_id: String,
        validation_catalog: String,
        read_set: BTreeMap<String, DocumentGuard>,
        /// Complete candidate scenes. Null explicitly deletes a guarded scene.
        writes: BTreeMap<String, Option<Scene>>,
        #[serde(default)]
        world_roots: Vec<String>,
        /// Original authored query identity; requires the complete consumed read set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_observation: Option<crate::query::ProjectObservation>,
    },
    ApplyContent {
        request_id: String,
        validation_catalog: String,
        read_set: BTreeMap<String, DocumentGuard>,
        /// Complete scenes or tracked asset recipes; prefab sources are read-only dependencies.
        writes: BTreeMap<String, Option<Value>>,
        #[serde(default)]
        world_roots: Vec<String>,
        /// Optional digest of an immutable enclosing operation, checked before replanning a retry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_context_digest: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_observation: Option<crate::query::ProjectObservation>,
    },
    Undo {
        request_id: String,
        transaction_id: String,
        validation_catalog: String,
        read_set: BTreeMap<String, DocumentGuard>,
        #[serde(default)]
        world_roots: Vec<String>,
    },
    Status {
        request_id: String,
    },
    Recover {},
}

pub fn limits() -> Value {
    json!({"max_documents":MAX_DOCUMENTS,"max_path_bytes":1024,"path_syntax":"canonical relative path; case-insensitive uniqueness; missing components of new paths must be ASCII","max_scene_bytes":engine_model::MAX_JSON_BYTES,
        "max_staged_source_bytes":MAX_SOURCE_BYTES,"max_receipt_bytes":MAX_RECEIPT_BYTES,"max_request_bytes":MAX_REQUEST_BYTES,
        "scope":"guarded scenes and asset-sources/*.asset.json recipes; .prefab.json read dependencies; immutable assets referenced and validated, not edited"})
}

pub fn request_schema() -> Value {
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let reads = json!({"type":"object","minProperties":1,"maxProperties":MAX_DOCUMENTS,
        "additionalProperties":{"type":"object","additionalProperties":false,
        "required":["document_id","revision"],"properties":{
            "document_id":{"type":"string","format":"uuid"},
            "revision":{"anyOf":[hash.clone(),{"type":"null"}]}}}});
    let roots = json!({"type":"array","maxItems":MAX_DOCUMENTS,"uniqueItems":true,"items":{"type":"string"}});
    let id = json!({"type":"string","minLength":1,"maxLength":256});
    let query = json!({"anyOf":[crate::query::observation_schema(),{"type":"null"}],
        "description":"Pin the original query inventory and catalogs; include the complete read_set from query guards"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation","request_id","validation_catalog","read_set","writes"],"properties":{
            "operation":{"const":"apply"},"request_id":id,"validation_catalog":hash,"read_set":reads,
            "writes":{"type":"object","minProperties":1,"maxProperties":MAX_DOCUMENTS,"additionalProperties":{"type":["object","null"],"description":"Complete Scene retaining guarded UUID, or null to delete"}},"world_roots":roots,"query_observation":query}},
        {"type":"object","additionalProperties":false,"required":["operation","request_id","transaction_id","validation_catalog","read_set"],"properties":{
            "operation":{"const":"undo"},"request_id":id,"transaction_id":{"type":"string","format":"uuid"},"validation_catalog":hash,"read_set":reads,"world_roots":roots}},
        {"type":"object","additionalProperties":false,"required":["operation","request_id","validation_catalog","read_set","writes"],"properties":{
            "operation":{"const":"apply_content"},"request_id":id,"validation_catalog":hash,"read_set":reads,
            "writes":{"type":"object","minProperties":1,"maxProperties":MAX_DOCUMENTS,"additionalProperties":{"type":["object","null"],"description":"Complete scene or asset-sources/*.asset.json recipe retaining guarded UUID; null deletes. Prefab writes forbidden."}},"world_roots":roots,"request_context_digest":{"anyOf":[hash,{"type":"null"}]},"query_observation":query}},
        {"type":"object","additionalProperties":false,"required":["operation","request_id"],"properties":{"operation":{"const":"status"},"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation"],"properties":{"operation":{"const":"recover"}}}
    ],"description":"Atomic cooperative publication of guarded scenes and tracked asset recipes. All consulted world members require guards. Prefabs may be read guards only; source/build files and immutable asset blobs are not writes."})
}

impl Project {
    /// Preflight the same document admission used by publication without
    /// recovering decisions or publishing files. Call after application dispatch.
    /// The resolver may supply a prepared immutable blob that is not on disk yet.
    pub(crate) fn validate_import_transaction(
        &self,
        validation_catalog: &str,
        read_set: &BTreeMap<String, DocumentGuard>,
        writes: &BTreeMap<String, Option<Value>>,
        world_roots: &[String],
        validate_assets: impl Fn(&Scene) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        let _guard = self.observation_guard()?;
        // Reserve the largest legal request ID including JSON escaping so a
        // prepared proposal cannot later fail solely on enclosing metadata size.
        let request = TransactionRequest::ApplyContent {
            request_id: "\"".repeat(256),
            validation_catalog: validation_catalog.into(),
            read_set: read_set.clone(),
            writes: writes.clone(),
            world_roots: world_roots.to_vec(),
            request_context_digest: Some("0".repeat(64)),
            query_observation: None,
        };
        validate_request_size(&request)?;
        let documents = validation::stage_observation(
            self,
            validation_catalog,
            read_set,
            document::encode_writes(writes)?,
        )?;
        let worlds = validation::validate_overlay_with_assets(
            self,
            &documents,
            world_roots,
            validate_assets,
        )?;
        journal::validate_import_receipt(validation_catalog, &documents, &worlds)?;
        Ok(worlds)
    }

    /// Look up an enclosing operation's exact retry before recomputing a plan
    /// against now-changed source. Call only after application dispatch.
    pub(crate) fn transaction_replay(
        &self,
        request_id: &str,
        context_digest: &str,
    ) -> Result<Option<Value>, CliError> {
        let _guard = self.authored_guard()?;
        journal::replay_context(self, request_id, context_digest)
    }

    /// Look up a completed operation without acquiring write authority or recovering a decision.
    pub(crate) fn committed_transaction_replay(
        &self,
        request_id: &str,
        context_digest: &str,
    ) -> Result<Option<Value>, CliError> {
        let _guard = self.observation_guard()?;
        journal::replay_context(self, request_id, context_digest)
    }

    /// Acquire before any content/scene lock; never hold across application dispatch.
    pub fn authored_guard(&self) -> Result<ProjectGuard, CliError> {
        ProjectGuard::acquire(self, true)
    }

    /// Read-only observations refuse pending decisions instead of publishing them.
    pub fn observation_guard(&self) -> Result<ProjectGuard, CliError> {
        ProjectGuard::acquire(self, false)
    }

    pub fn transaction(&self, request: TransactionRequest) -> Result<Value, CliError> {
        validate_request_size(&request)?;
        // Receipt lookup and byte-level roll-forward require no application
        // factory. A broken game build must not prevent recovery of its decision.
        if !matches!(
            &request,
            TransactionRequest::Status { .. } | TransactionRequest::Recover {}
        ) && let Some(result) = crate::toolchain::dispatch(
            self.root(),
            "project_transaction",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        self.transaction_current_application(request)
    }

    /// Execute after the enclosing operation dispatched into its selected
    /// application. Never dispatch again while it holds a project/source guard:
    /// a concurrent build selection could otherwise launch a child under that
    /// lock and change the validator that admitted the candidate.
    pub(crate) fn transaction_current_application(
        &self,
        request: TransactionRequest,
    ) -> Result<Value, CliError> {
        validate_request_size(&request)?;
        let _guard = self.authored_guard()?;
        journal::execute(self, request)
    }
}

fn validate_request_size(request: &TransactionRequest) -> Result<(), CliError> {
    if serde_json::to_vec(request)
        .map_err(crate::serialization_error)?
        .len()
        > MAX_REQUEST_BYTES
    {
        return Err(CliError::new(
            "transaction_limit",
            "Transaction request exceeds 8 MiB",
            limits(),
        ));
    }
    Ok(())
}
