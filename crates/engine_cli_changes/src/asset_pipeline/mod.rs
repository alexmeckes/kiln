//! Tracked source imports: inspect dependencies, prepare a three-way merge, then
//! publish recipes and scenes in one recoverable project transaction.
pub mod graph;
mod merge;
mod prepare;
mod record;
mod schema;
mod types;

use crate::{
    CliError,
    store::{bounded_file_digest, json_byte_len},
    wire_value,
};
pub use schema::request_schema;
use serde_json::{Value, json};
pub use types::{AssetRequest, Binding, Importer, PreparationRequest, RecipeRecord, RecipeSpec};

pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;
pub const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;

pub fn limits() -> Value {
    json!({"request_bytes":MAX_REQUEST_BYTES,"report_bytes":MAX_REPORT_BYTES,
        "source_bytes":crate::asset_format::MAX_ASSET_BYTES,"bindings":256,"documents":64,
        "graph":graph::limits(),"declared_references":engine_model::asset_reference_limits(),
        "scene_references":crate::asset_references::MAX_SCENE_REFERENCES,
        "reference_coverage":graph::REFERENCE_COVERAGE,
        "importers":["copy@1","character@1"],"topology_policy":"fixed source node indices, names, hierarchy and ordered skin palettes"})
}

pub fn validate_record_bytes(bytes: &[u8]) -> Result<String, CliError> {
    Ok(record::parse(bytes)?.id)
}

impl AssetRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?;
        let value = engine_model::parse_unique_json(text, MAX_REQUEST_BYTES)
            .map_err(|error| CliError::new("invalid_request", error, json!({})))?;
        serde_json::from_value(value).map_err(crate::serialization_error)
    }
}

pub fn asset_pipeline(
    project: &dyn crate::ChangesHost,
    request: AssetRequest,
) -> Result<Value, CliError> {
    if json_byte_len(&request)? > MAX_REQUEST_BYTES {
        return Err(CliError::new(
            "asset_pipeline_limit",
            "Request exceeds 1 MiB",
            limits(),
        ));
    }
    // Dispatch before taking a project guard. A receipt for a completed
    // edit can outlive the build that admitted it (e.g. an embedded scene).
    if let Some(result) = project.dispatch_read_only("asset_pipeline", wire_value(&request)?) {
        return match (result, &request) {
            (
                Err(error),
                AssetRequest::Apply {
                    request_id,
                    request,
                    preparation_hash,
                },
            ) if error.code == "build_not_fresh" => {
                let context = apply_context(request, preparation_hash)?;
                crate::transaction::committed_transaction_replay(project, request_id, &context)?
                    .ok_or(error)
            }
            (result, _) => result,
        };
    }
    let result = asset_pipeline_local(project, request)?;
    if json_byte_len(&result)? > MAX_REPORT_BYTES {
        return Err(CliError::new(
            "asset_pipeline_limit",
            "Report exceeds 8 MiB; narrow bindings or split the recipe",
            limits(),
        ));
    }
    Ok(result)
}

fn asset_pipeline_local(
    project: &dyn crate::ChangesHost,
    request: AssetRequest,
) -> Result<Value, CliError> {
    match request {
        AssetRequest::Inspect {
            path,
            source_path,
            include_generated,
        } => {
            let _guard = project.observation_guard()?;
            let graph = graph::observe(project)?;
            let mut recipes = Vec::new();
            for (relative, guard) in &graph.read_set {
                if relative.ends_with(".asset.json") {
                    recipes.push(
                        json!({"path":relative,"id":guard.document_id,"revision":guard.revision}),
                    );
                }
            }
            let recipe = path
                .as_deref()
                .map(|path| prepare::read_record(project, path))
                .transpose()?;
            let source = source_path
                .as_deref()
                .or_else(|| recipe.as_ref().map(|record| record.source_path.as_str()));
            let source_observation = source
                .map(|path| {
                    record::source_path(path)?;
                    let full = engine_cli_core::confined_path(project.root(), path, false)?;
                    let (hash, bytes) =
                        bounded_file_digest(&full, crate::asset_format::MAX_ASSET_BYTES)?;
                    Ok::<_, CliError>(json!({"path":path,"hash":hash,"bytes":bytes}))
                })
                .transpose()?;
            Ok(
                json!({"read_only":true,"inventory_hash":graph.inventory_hash,"read_set":graph.read_set,
                    "dependencies":graph.dependencies,"world_roots":graph.world_roots,"recipes":recipes,
                    "recipe":recipe.as_ref().map(|recipe| record::observation(recipe,include_generated)).transpose()?,"source":source_observation,"limits":limits()}),
            )
        }
        AssetRequest::Prepare { request } => {
            let _guard = project.observation_guard()?;
            Ok(prepare::plan(project, request)?.response)
        }
        AssetRequest::Apply {
            request_id,
            request,
            preparation_hash,
        } => {
            let context = apply_context(&request, &preparation_hash)?;
            let _guard = project.authored_guard()?;
            if let Some(receipt) =
                crate::transaction::transaction_replay(project, &request_id, &context)?
            {
                return Ok(receipt);
            }
            let prepared = prepare::plan(project, request)?;
            if prepared.response["preparation_hash"] != preparation_hash {
                return Err(CliError::new(
                    "asset_preparation_conflict",
                    "Source, dependencies, build or candidate changed; inspect and prepare again",
                    json!({"expected":preparation_hash,"actual":prepared.response["preparation_hash"]}),
                ));
            }
            if prepared.response["ready"] != true {
                return Err(CliError::new(
                    "asset_merge_conflict",
                    "Prepared import has unresolved conflicts",
                    json!({"conflicts":prepared.response["conflicts"]}),
                ));
            }
            // A verified orphan blob is harmless if publication fails. Only
            // the single durable scene/recipe decision makes it reachable.
            project.import_asset(&prepared.source_bytes)?;
            crate::transaction::transaction(
                project,
                crate::transaction::TransactionRequest::ApplyContent {
                    request_id,
                    request_context_digest: Some(context),
                    validation_catalog: prepared.validation_catalog,
                    read_set: prepared.read_set,
                    writes: prepared.writes,
                    world_roots: prepared.world_roots,
                    // The enclosing plan already checked its original query
                    // observation under this same project guard. Its context
                    // digest retains that observation for historical retries.
                    query_observation: None,
                },
            )
        }
    }
}

fn apply_context(request: &PreparationRequest, preparation_hash: &str) -> Result<String, CliError> {
    engine_core::canonical_hash(&json!({"request":request,"preparation_hash":preparation_hash}))
        .map_err(crate::runtime_error)
}
