//! A durable decision is the boundary between rejection and required recovery.
//! Snapshots and the decision are synced before `pending.json` is published.
//! Recovery checks the *whole* read set before writing any remaining document.
use super::{
    MAX_DOCUMENTS, MAX_RECEIPT_BYTES, MAX_SOURCE_BYTES, TransactionRequest,
    document::{self, DocumentKind},
    validation::{self, StagedDocument},
};
use crate::{
    CliError,
    store::{
        atomic_write, atomic_write_new, check_request_id, create_durable_directory, digest,
        history_file_exists, json_byte_len, json_digest, read_history_file, sync_directory,
        sync_file,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_RECORD_BYTES: u64 = 512 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentRecord {
    path: String,
    document_id: String,
    before_revision: Option<String>,
    after_revision: Option<String>,
    scene_revision: Option<String>,
    write: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub protocol_version: String,
    pub request_id: String,
    pub request_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_context_digest: Option<String>,
    pub transaction_id: String,
    pub validation_catalog: String,
    pub kind: String,
    pub undo_of: Option<String>,
    pub status: String,
    pub runtime: String,
    pub visibility: String,
    pub documents: Vec<DocumentRecord>,
    pub validated_worlds: Value,
}

#[derive(Default)]
pub struct Publication {
    pub undo_of: Option<String>,
    pub request_context_digest: Option<String>,
    pub content: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub version: u32,
    pub receipt: Receipt,
    pub world_roots: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredDecision {
    pub decision: Decision,
    pub checksum: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionPointer {
    pub transaction_id: String,
    pub checksum: String,
}

fn history(project: &dyn crate::ChangesHost) -> PathBuf {
    project.root().join(".engine/transactions")
}
pub fn pending(project: &dyn crate::ChangesHost) -> PathBuf {
    history(project).join("pending.json")
}
pub fn group(project: &dyn crate::ChangesHost, id: &str) -> Result<PathBuf, CliError> {
    if Uuid::parse_str(id).is_err() {
        return Err(corrupt(
            "Invalid transaction UUID",
            json!({"transaction_id":id}),
        ));
    }
    Ok(history(project).join(id))
}
fn request_path(project: &dyn crate::ChangesHost, id: &str) -> PathBuf {
    history(project)
        .join("requests")
        .join(format!("{}.json", digest(id.as_bytes())))
}
pub fn encode(value: &impl Serialize) -> Result<Vec<u8>, CliError> {
    serde_json::to_vec(value).map_err(crate::serialization_error)
}
fn corrupt(message: &str, details: Value) -> CliError {
    CliError::new("transaction_corrupt", message, details)
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path, maximum: u64) -> Result<T, CliError> {
    serde_json::from_slice(&read_history_file(path, maximum)?).map_err(|error| {
        corrupt(
            "Transaction journal JSON is invalid",
            json!({"path":path,"reason":error.to_string()}),
        )
    })
}

pub fn has_pending(project: &dyn crate::ChangesHost) -> Result<bool, CliError> {
    // Validate directories even on observation: do not follow a replaced history
    // directory into an unrelated tree while checking for a pending decision.
    let directory = history(project);
    match fs::symlink_metadata(&directory) {
        Ok(meta) if meta.is_dir() => history_file_exists(&pending(project)),
        Ok(_) => Err(corrupt(
            "Transaction history must be a directory",
            json!({"path":directory}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CliError::io(&directory, error)),
    }
}

pub fn execute(
    project: &dyn crate::ChangesHost,
    request: TransactionRequest,
) -> Result<Value, CliError> {
    let request_digest = json_digest(&request)?;
    match request {
        TransactionRequest::Status { request_id } => {
            check_request_id(&request_id)?;
            let stored = lookup_request(project, &request_id)?.ok_or_else(|| {
                CliError::new(
                    "transaction_not_found",
                    "No committed project transaction has this request ID",
                    json!({"request_id":request_id}),
                )
            })?;
            crate::wire_value(&stored.decision.receipt)
        }
        TransactionRequest::Recover {} => Ok(json!({"status":"ready","pending":false})),
        TransactionRequest::Apply {
            request_id,
            validation_catalog,
            read_set,
            writes,
            world_roots,
            query_observation,
        } => {
            if let Some(receipt) = retry(project, &request_id, &request_digest)? {
                return Ok(receipt);
            }
            validate_query_read_set(project, query_observation.as_ref(), &read_set)?;
            let writes = writes
                .into_iter()
                .map(|(path, scene)| {
                    let bytes = scene
                        .map(|scene| {
                            scene
                                .to_pretty_json()
                                .map(String::into_bytes)
                                .map_err(crate::serialization_error)
                        })
                        .transpose()?;
                    Ok((path, bytes))
                })
                .collect::<Result<BTreeMap<_, _>, CliError>>()?;
            let documents = validation::stage(project, &validation_catalog, &read_set, writes)?;
            commit(
                project,
                request_id,
                request_digest,
                validation_catalog,
                documents,
                world_roots,
                Publication::default(),
            )
        }
        TransactionRequest::ApplyContent {
            request_id,
            validation_catalog,
            read_set,
            writes,
            world_roots,
            request_context_digest,
            query_observation,
        } => {
            if let Some(context) = &request_context_digest {
                validate_context_digest(context)?;
            }
            if let Some(receipt) = retry(project, &request_id, &request_digest)? {
                return Ok(receipt);
            }
            validate_query_read_set(project, query_observation.as_ref(), &read_set)?;
            let documents = validation::stage_content(
                project,
                &validation_catalog,
                &read_set,
                document::encode_writes(&writes)?,
            )?;
            commit(
                project,
                request_id,
                request_digest,
                validation_catalog,
                documents,
                world_roots,
                Publication {
                    content: true,
                    request_context_digest,
                    undo_of: None,
                },
            )
        }
        TransactionRequest::Undo {
            request_id,
            transaction_id,
            validation_catalog,
            read_set,
            world_roots,
        } => {
            if let Some(receipt) = retry(project, &request_id, &request_digest)? {
                return Ok(receipt);
            }
            let original = load_decision(project, &transaction_id)?;
            require_committed(project, &original)?;
            let archived = load_snapshots(project, &original)?;
            let mut writes = BTreeMap::new();
            for document in archived.into_iter().filter(|document| document.write) {
                let guard = read_set.get(&document.path).ok_or_else(|| {
                    CliError::new(
                        "read_set_incomplete",
                        "Grouped undo requires guards for every original write",
                        json!({"path":document.path}),
                    )
                })?;
                if guard.document_id != document.document_id
                    || guard.revision != validation::revision(&document.after)
                {
                    return Err(CliError::new(
                        "undo_conflict",
                        "Undo guard must match the original group's published document",
                        json!({"path":document.path,"expected_document_id":document.document_id,"expected_revision":validation::revision(&document.after),"actual":guard}),
                    ));
                }
                writes.insert(document.path, document.before);
            }
            let documents =
                validation::stage_content(project, &validation_catalog, &read_set, writes)?;
            commit(
                project,
                request_id,
                request_digest,
                validation_catalog,
                documents,
                world_roots,
                Publication {
                    undo_of: Some(transaction_id),
                    ..Default::default()
                },
            )
        }
    }
}

/// Query-derived decisions consumed the entire authored inventory, including
/// absence of other matching entities. Check after historical retry lookup but
/// before staging, while holding the project guard. Archive every consumed
/// document as a read dependency so recovery retains the same contract.
pub fn validate_query_read_set(
    project: &dyn crate::ChangesHost,
    observation: Option<&crate::query::ProjectObservation>,
    read_set: &BTreeMap<String, super::DocumentGuard>,
) -> Result<(), CliError> {
    let Some(observation) = observation else {
        return Ok(());
    };
    crate::query::validate_observation_shape(observation)?;
    let graph = crate::asset_pipeline::graph::observe(project)?;
    crate::query::require_observation(project, &graph, observation)?;
    for (path, expected) in &graph.read_set {
        if read_set.get(path).is_none_or(|actual| {
            actual.document_id != expected.document_id || actual.revision != expected.revision
        }) {
            return Err(CliError::new(
                "query_read_set_incomplete",
                "Query-derived edits require the complete original read set from query guards",
                json!({"path":path,"expected":expected,"actual":read_set.get(path)}),
            ));
        }
    }
    Ok(())
}

fn validate_context_digest(digest: &str) -> Result<(), CliError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(CliError::new(
            "invalid_request_context",
            "Request context digest must be a lowercase SHA256",
            json!({}),
        ));
    }
    Ok(())
}

pub fn replay_context(
    project: &dyn crate::ChangesHost,
    request_id: &str,
    context_digest: &str,
) -> Result<Option<Value>, CliError> {
    check_request_id(request_id)?;
    validate_context_digest(context_digest)?;
    let Some(stored) = lookup_request(project, request_id)? else {
        return Ok(None);
    };
    if stored.decision.receipt.request_context_digest.as_deref() != Some(context_digest) {
        return Err(CliError::new(
            "request_id_conflict",
            "Request ID already names a different enclosing operation",
            json!({"request_id":request_id,"transaction_id":stored.decision.receipt.transaction_id}),
        ));
    }
    crate::wire_value(&stored.decision.receipt).map(Some)
}

fn retry(
    project: &dyn crate::ChangesHost,
    request_id: &str,
    expected_digest: &str,
) -> Result<Option<Value>, CliError> {
    check_request_id(request_id)?;
    let Some(stored) = lookup_request(project, request_id)? else {
        return Ok(None);
    };
    if stored.decision.receipt.request_digest != expected_digest {
        return Err(CliError::new(
            "request_id_conflict",
            "Request ID already names a different transaction payload",
            json!({"request_id":request_id,"transaction_id":stored.decision.receipt.transaction_id}),
        ));
    }
    crate::wire_value(&stored.decision.receipt).map(Some)
}

fn lookup_request(
    project: &dyn crate::ChangesHost,
    request_id: &str,
) -> Result<Option<StoredDecision>, CliError> {
    let path = request_path(project, request_id);
    validate_optional_directory(&history(project).join("requests"))?;
    if !history_file_exists(&path)? {
        return Ok(None);
    }
    let pointer: DecisionPointer = read_json(&path, 4096)?;
    let stored = load_decision(project, &pointer.transaction_id)?;
    if stored.checksum != pointer.checksum || stored.decision.receipt.request_id != request_id {
        return Err(corrupt(
            "Request receipt does not match its durable decision",
            json!({"request_id":request_id}),
        ));
    }
    require_committed(project, &stored)?;
    Ok(Some(stored))
}

fn validate_optional_directory(path: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(corrupt(
            "Journal directory has been replaced",
            json!({"path":path}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CliError::io(path, error)),
    }
}

fn load_decision(project: &dyn crate::ChangesHost, id: &str) -> Result<StoredDecision, CliError> {
    let directory = group(project, id)?;
    validate_optional_directory(&directory)?;
    let stored: StoredDecision = read_json(&directory.join("decision.json"), MAX_RECORD_BYTES)?;
    let receipt = &stored.decision.receipt;
    if stored.checksum != json_digest(&stored.decision)?
        || stored.decision.version != 1
        || receipt.transaction_id != id
        || receipt.documents.is_empty()
        || receipt.documents.len() > MAX_DOCUMENTS
        || json_byte_len(receipt)? > MAX_RECEIPT_BYTES
    {
        return Err(corrupt(
            "Decision identity, checksum or bounds failed",
            json!({"transaction_id":id}),
        ));
    }
    check_request_id(&receipt.request_id)?;
    validation::validate_paths(
        project,
        receipt
            .documents
            .iter()
            .map(|document| (document.path.as_str(), document.before_revision.is_some())),
    )?;
    let mut paths = BTreeSet::new();
    for document in &receipt.documents {
        document::path(project, &document.path)?;
        // Archived prefab dependencies retain absence guards through retries
        // and recovery. This exception never permits an absent write decision.
        let absent_prefab_read =
            document::kind(&document.path)? == DocumentKind::Prefab && !document.write;
        if !paths.insert(&document.path)
            || Uuid::parse_str(&document.document_id).is_err()
            || (document.before_revision.is_none()
                && document.after_revision.is_none()
                && !absent_prefab_read)
            || (!document.write && document.before_revision != document.after_revision)
            || (document::kind(&document.path)? == DocumentKind::Prefab && document.write)
            || (document::kind(&document.path)? != DocumentKind::Scene
                && document.scene_revision.is_some())
        {
            return Err(corrupt(
                "Decision read-set invariants failed",
                json!({"transaction_id":id,"path":document.path}),
            ));
        }
    }
    Ok(stored)
}

fn require_committed(
    project: &dyn crate::ChangesHost,
    stored: &StoredDecision,
) -> Result<(), CliError> {
    let path = group(project, &stored.decision.receipt.transaction_id)?.join("committed.json");
    let pointer: DecisionPointer = read_json(&path, 4096)?;
    if pointer.transaction_id != stored.decision.receipt.transaction_id
        || pointer.checksum != stored.checksum
    {
        return Err(corrupt(
            "Commit marker differs from decision",
            json!({"path":path}),
        ));
    }
    Ok(())
}

pub fn snapshot_path(directory: &Path, index: usize, before: bool) -> PathBuf {
    directory.join(format!(
        "{index:02}-{}.scene.json",
        if before { "before" } else { "after" }
    ))
}

fn load_snapshots(
    project: &dyn crate::ChangesHost,
    stored: &StoredDecision,
) -> Result<Vec<StagedDocument>, CliError> {
    let directory = group(project, &stored.decision.receipt.transaction_id)?;
    let mut total = 0;
    let mut documents = Vec::new();
    for (index, document) in stored.decision.receipt.documents.iter().enumerate() {
        let mut load = |expected: &Option<String>, before| -> Result<Option<Vec<u8>>, CliError> {
            let Some(expected) = expected else {
                return Ok(None);
            };
            let bytes = read_history_file(
                &snapshot_path(&directory, index, before),
                engine_model::MAX_JSON_BYTES as u64,
            )?;
            total += bytes.len();
            if total > MAX_SOURCE_BYTES || digest(&bytes) != *expected {
                return Err(corrupt(
                    "Archived document hash or aggregate size failed",
                    json!({"path":document.path,"before":before}),
                ));
            }
            // Recovery deliberately avoids current scene/recipe/prefab validators.
            // The durable decision admitted these bytes under its recorded catalog.
            let value = std::str::from_utf8(&bytes)
                .map_err(|error| error.to_string())
                .and_then(|source| {
                    engine_model::parse_unique_json(source, engine_model::MAX_JSON_BYTES)
                })
                .map_err(|error| {
                    corrupt(
                        "Archived document JSON is invalid",
                        json!({"path":document.path,"reason":error}),
                    )
                })?;
            if value.get("id").and_then(Value::as_str) != Some(&document.document_id) {
                return Err(corrupt(
                    "Archived document UUID differs from its decision",
                    json!({"path":document.path}),
                ));
            }
            Ok(Some(bytes))
        };
        documents.push(StagedDocument {
            path: document.path.clone(),
            document_id: document.document_id.clone(),
            before: load(&document.before_revision, true)?,
            after: load(&document.after_revision, false)?,
            after_scene: None,
            write: document.write,
        });
    }
    Ok(documents)
}

fn commit(
    project: &dyn crate::ChangesHost,
    request_id: String,
    request_digest: String,
    validation_catalog: String,
    documents: Vec<StagedDocument>,
    world_roots: Vec<String>,
    publication: Publication,
) -> Result<Value, CliError> {
    let stored = decide(
        project,
        request_id,
        request_digest,
        validation_catalog,
        &documents,
        world_roots,
        publication,
    )?;
    finish(project, &stored, &documents).map_err(|error| {
        pending_error(
            &stored.decision.receipt,
            "A durable group decision exists; retry the identical request or recover before further authoring",
            error,
        )
    })?;
    crate::wire_value(&stored.decision.receipt)
}

/// After the decision boundary, callers must distinguish an uncertain/unfinished
/// publication from a rejected proposal. Always retain its lookup identity.
fn pending_error(receipt: &Receipt, message: &str, cause: CliError) -> CliError {
    CliError::new(
        "transaction_pending",
        message,
        json!({
            "transaction_id": receipt.transaction_id,
            "request_id": receipt.request_id,
            "cause": cause
        }),
    )
}

pub fn decide(
    project: &dyn crate::ChangesHost,
    request_id: String,
    request_digest: String,
    validation_catalog: String,
    documents: &[StagedDocument],
    world_roots: Vec<String>,
    publication: Publication,
) -> Result<StoredDecision, CliError> {
    let validated_worlds = validation::validate_overlay(project, documents, &world_roots)?;
    let receipt = receipt(
        request_id,
        request_digest,
        validation_catalog,
        documents,
        validated_worlds,
        publication,
    )?;
    let transaction_id = receipt.transaction_id.clone();
    let decision = Decision {
        version: 1,
        receipt,
        world_roots,
    };
    let stored = StoredDecision {
        checksum: json_digest(&decision)?,
        decision,
    };
    let directory = group(project, &transaction_id)?;
    create_durable_directory(&history(project))?;
    create_durable_directory(&history(project).join("requests"))?;
    create_durable_directory(&directory)?;
    for (index, document) in documents.iter().enumerate() {
        for (before, bytes) in [(true, &document.before), (false, &document.after)] {
            if let Some(bytes) = bytes {
                atomic_write_new(&snapshot_path(&directory, index, before), bytes)?;
            }
        }
    }
    atomic_write_new(&directory.join("decision.json"), &encode(&stored)?)?;
    // Last pre-decision check: an uncontrolled writer may have changed a file
    // while validation/staging ran. No authored bytes have been published yet.
    preflight(project, documents, false)?;
    let pointer = DecisionPointer {
        transaction_id,
        checksum: stored.checksum.clone(),
    };
    atomic_write_new(&pending(project), &encode(&pointer)?).map_err(|error| {
        pending_error(
            &stored.decision.receipt,
            "The decision marker publication has an uncertain outcome; retain this request and recover before further authoring",
            error,
        )
    })?;
    Ok(stored)
}

/// Build the ordinary receipt in memory with maximum enclosing metadata. This
/// catches large guarded paths/world reports before import preparation says ready.
pub fn validate_import_receipt(
    validation_catalog: &str,
    documents: &[StagedDocument],
    validated_worlds: &Value,
) -> Result<(), CliError> {
    receipt(
        "\"".repeat(256),
        "0".repeat(64),
        validation_catalog.into(),
        documents,
        validated_worlds.clone(),
        Publication {
            content: true,
            request_context_digest: Some("0".repeat(64)),
            undo_of: None,
        },
    )?;
    Ok(())
}

fn receipt(
    request_id: String,
    request_digest: String,
    validation_catalog: String,
    documents: &[StagedDocument],
    validated_worlds: Value,
    publication: Publication,
) -> Result<Receipt, CliError> {
    let transaction_id = Uuid::new_v4().to_string();
    let mut records = Vec::new();
    for document in documents {
        records.push(DocumentRecord {
            path: document.path.clone(),
            document_id: document.document_id.clone(),
            before_revision: validation::revision(&document.before),
            after_revision: validation::revision(&document.after),
            scene_revision: if document::kind(&document.path)? == DocumentKind::Scene {
                if let Some(scene) = &document.after_scene {
                    Some(scene.revision())
                } else {
                    document
                        .after
                        .as_ref()
                        .map(|bytes| {
                            crate::store::load_scene_model(bytes)
                                .map(|scene| scene.model.revision())
                        })
                        .transpose()?
                }
            } else {
                None
            },
            write: document.write,
        });
    }
    let receipt = Receipt {
        protocol_version: "1.0".into(),
        request_id,
        request_digest,
        request_context_digest: publication.request_context_digest,
        transaction_id,
        validation_catalog,
        kind: if publication.undo_of.is_some() {
            "undo"
        } else if publication.content {
            "apply_content"
        } else {
            "apply"
        }
        .into(),
        undo_of: publication.undo_of,
        status: "committed".into(),
        runtime: "not_attached".into(),
        visibility: "cooperative_project_lock".into(),
        documents: records,
        validated_worlds,
    };
    if json_byte_len(&receipt)? > MAX_RECEIPT_BYTES {
        return Err(CliError::new(
            "transaction_limit",
            "Group receipt exceeds 128 KiB",
            super::limits(),
        ));
    }
    Ok(receipt)
}

pub fn recover(project: &dyn crate::ChangesHost) -> Result<(), CliError> {
    if !has_pending(project)? {
        return Ok(());
    }
    let pointer: DecisionPointer = read_json(&pending(project), 4096)?;
    let stored = load_decision(project, &pointer.transaction_id)?;
    if stored.checksum != pointer.checksum {
        return Err(corrupt(
            "Pending pointer differs from its decision",
            json!({"transaction_id":pointer.transaction_id}),
        ));
    }
    // The durable decision already admitted these exact bytes. Recovery is
    // roll-forward, not a new edit: newer plugins or removed assets must not
    // invalidate the earlier publication decision halfway through the group.
    // Undo, unlike recovery, performs normal validation under today's catalog.
    let documents = load_snapshots(project, &stored)?;
    finish(project, &stored, &documents)
}

fn preflight(
    project: &dyn crate::ChangesHost,
    documents: &[StagedDocument],
    allow_after: bool,
) -> Result<(), CliError> {
    for document in documents {
        let current = validation::current_bytes(project, &document.path)?;
        if current != document.before
            && !(allow_after && document.write && current == document.after)
        {
            return Err(CliError::new(
                "reconciliation_required",
                "A read-set document has a third value; no remaining group documents were written",
                json!({
                    "path": document.path,
                    "before_revision": validation::revision(&document.before),
                    "after_revision": validation::revision(&document.after),
                    "actual_revision": validation::revision(&current)
                }),
            ));
        }
    }
    Ok(())
}

fn ensure_parent(project: &dyn crate::ChangesHost, path: &Path) -> Result<(), CliError> {
    let relative = path
        .parent()
        .expect("confined scene has parent")
        .strip_prefix(project.root())
        .expect("confined scene parent");
    let mut parent = project.root().to_path_buf();
    for component in relative.components() {
        parent.push(component);
        create_durable_directory(&parent)?;
    }
    Ok(())
}

fn finish(
    project: &dyn crate::ChangesHost,
    stored: &StoredDecision,
    documents: &[StagedDocument],
) -> Result<(), CliError> {
    finish_with_sync(project, stored, documents, sync_path)
}

pub fn sync_path(path: &Path) -> Result<(), CliError> {
    #[cfg(not(windows))]
    {
        sync_file(path)
    }
    #[cfg(windows)]
    {
        let metadata = fs::metadata(path).map_err(|error| CliError::io(path, error))?;
        if metadata.is_dir() {
            sync_directory(path)
        } else {
            sync_file(path)
        }
    }
}

/// The callback isolates the durability barrier so tests can fail that exact
/// boundary without weakening production writes or using global failpoints.
pub fn finish_with_sync(
    project: &dyn crate::ChangesHost,
    stored: &StoredDecision,
    documents: &[StagedDocument],
    mut sync: impl FnMut(&Path) -> Result<(), CliError>,
) -> Result<(), CliError> {
    // This single preflight covers every target and every unchanged dependency.
    // Never repair a first file and only then discover a conflict in a later file.
    preflight(project, documents, true)?;
    for document in documents.iter().filter(|document| document.write) {
        let current = validation::current_bytes(project, &document.path)?;
        if current == document.after {
            continue;
        }
        // Recheck immediately before each write as a courtesy to external writers;
        // advisory locking cannot isolate an adversary racing this check.
        if current != document.before {
            return Err(CliError::new(
                "reconciliation_required",
                "Document changed after group preflight",
                json!({"path":document.path}),
            ));
        }
        let path = document::path(project, &document.path)?;
        if let Some(bytes) = &document.after {
            ensure_parent(project, &path)?;
            if current.is_none() {
                atomic_write_new(&path, bytes)?;
            } else {
                atomic_write(&path, bytes)?;
            }
        } else {
            fs::remove_file(&path).map_err(|error| CliError::io(&path, error))?;
            sync_directory(path.parent().expect("scene parent"))?;
        }
    }
    for document in documents {
        if validation::current_bytes(project, &document.path)? != document.after {
            return Err(CliError::new(
                "reconciliation_required",
                "Published group changed before commit receipt",
                json!({"path":document.path}),
            ));
        }
    }
    // Seeing the after bytes does not prove their rename/unlink was synced: a
    // previous process may have stopped between publication and parent fsync.
    // Repeat the barrier for all writes, including already-deleted documents.
    // Sync deepest directories first so newly-created ancestors are durable too.
    let mut directories = BTreeSet::new();
    for document in documents.iter().filter(|document| document.write) {
        let path = document::path(project, &document.path)?;
        if document.after.is_some() {
            sync(&path)?;
        }
        for parent in path.ancestors().skip(1) {
            if !parent.starts_with(project.root()) {
                break;
            }
            if parent.exists() {
                directories.insert(parent.to_path_buf());
            }
        }
    }
    let mut directories: Vec<_> = directories.into_iter().collect();
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for directory in directories {
        sync(&directory)?;
    }
    let pointer = DecisionPointer {
        transaction_id: stored.decision.receipt.transaction_id.clone(),
        checksum: stored.checksum.clone(),
    };
    let bytes = encode(&pointer)?;
    publish_marker(
        &group(project, &pointer.transaction_id)?.join("committed.json"),
        &bytes,
    )?;
    publish_marker(
        &request_path(project, &stored.decision.receipt.request_id),
        &bytes,
    )?;
    fs::remove_file(pending(project)).map_err(|error| CliError::io(&pending(project), error))?;
    sync_directory(&history(project))
}

pub fn publish_marker(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    if history_file_exists(path)? {
        if read_history_file(path, 4096)? != bytes {
            return Err(corrupt(
                "Existing receipt points to a different decision",
                json!({"path":path}),
            ));
        }
        // A prior attempt may have published this marker but not synced its
        // directory. Do not clear pending until this marker is durable as well.
        sync_path(path)?;
        sync_directory(path.parent().expect("journal marker has parent"))
    } else {
        atomic_write_new(path, bytes)
    }
}
