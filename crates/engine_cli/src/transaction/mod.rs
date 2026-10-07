//! Guarded scene groups with one durable publication decision.
//!
//! Project operations acquire the project lock before prefab or scene locks.
//! Cooperating readers see a recovered complete group or an explicit recovery
//! error. Filesystem readers ignoring that lock may observe intermediate writes.
mod journal;
mod lock;
mod validation;

use crate::{CliError, project::Project};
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
        "scope":"declared scene read set; immutable assets referenced and validated, not edited"})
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
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation","request_id","validation_catalog","read_set","writes"],"properties":{
            "operation":{"const":"apply"},"request_id":id,"validation_catalog":hash,"read_set":reads,
            "writes":{"type":"object","minProperties":1,"maxProperties":MAX_DOCUMENTS,"additionalProperties":{"type":["object","null"],"description":"Complete Scene retaining guarded UUID, or null to delete"}},"world_roots":roots}},
        {"type":"object","additionalProperties":false,"required":["operation","request_id","transaction_id","validation_catalog","read_set"],"properties":{
            "operation":{"const":"undo"},"request_id":id,"transaction_id":{"type":"string","format":"uuid"},"validation_catalog":hash,"read_set":reads,"world_roots":roots}},
        {"type":"object","additionalProperties":false,"required":["operation","request_id"],"properties":{"operation":{"const":"status"},"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation"],"properties":{"operation":{"const":"recover"}}}
    ],"description":"Atomic cooperative publication of guarded scene groups. All consulted world members require guards; source/build files and prefab source archives are outside scope."})
}

impl Project {
    /// Acquire before any content/scene lock; never hold across application dispatch.
    pub fn authored_guard(&self) -> Result<ProjectGuard, CliError> {
        ProjectGuard::acquire(self, true)
    }

    /// Read-only observations refuse pending decisions instead of publishing them.
    pub fn observation_guard(&self) -> Result<ProjectGuard, CliError> {
        ProjectGuard::acquire(self, false)
    }

    pub fn transaction(&self, request: TransactionRequest) -> Result<Value, CliError> {
        if serde_json::to_vec(&request)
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
        let _guard = self.authored_guard()?;
        journal::execute(self, request)
    }
}
