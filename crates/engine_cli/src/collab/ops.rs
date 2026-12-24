//! Collaborative hub operations (`status`, `claim`, `release`, `apply_request`,
//! and `asset_job`) shared by the CLI and MCP tools.

use super::fs_helpers::resolve_asset_source_file;
use crate::CliError;
use engine_cli_core::{digest, read_bounded};
use engine_cli_network::collab::{
    ApplyCollabRequest, ApplyCollabResponse, AssetJobStatus, ClaimRequest, CollabClientConfig,
    MAX_ASSET_BYTES, ReleaseClaimRequest, UpsertAssetJobRequest, sync_snapshot_to_mirror,
    validate_scene_relative_path,
};
use engine_cli_sim::pending_assets::{
    PendingAssetJob, PendingAssetStatus, build_asset_swap_operation,
};
use engine_cli_sim::store::{ApplyParams, ApplyRequest};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Shared input struct for `collab claim` (CLI and MCP).
#[derive(Clone, Debug)]
pub struct CollabClaimInput {
    pub scene: String,
    pub entities: Vec<String>,
    pub intent: String,
    pub area: Option<String>,
    pub ttl_secs: Option<u64>,
}

/// Shared input struct for `collab asset-job` (CLI and MCP).
#[derive(Clone, Debug)]
pub struct CollabAssetJobInput {
    pub job_id: String,
    pub scene: String,
    pub entity: String,
    pub component: String,
    pub pointer: String,
    pub kind: String,
    pub label: String,
    pub status: PendingAssetStatus,
    pub placeholder: Option<String>,
    pub asset_file: Option<PathBuf>,
    pub asset_sha256: Option<String>,
    pub error: Option<String>,
    pub auto_swap: bool,
    pub confine_asset_file_to_project: bool,
}

pub fn status(project: &Path) -> Result<Value, CliError> {
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let live = client.status()?;
    Ok(json!({
        "hub_url": config.hub_url,
        "actor": config.actor,
        "protocol_version": live.protocol_version,
        "room_code": live.room_code,
        "entry_scene": live.entry_scene,
        "seq": live.seq,
        "scenes": live.scenes,
        "presence": live.presence,
        "claims": live.claims,
        "asset_jobs": live.asset_jobs,
    }))
}

pub fn claim(project: &Path, input: CollabClaimInput) -> Result<Value, CliError> {
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let response = client.claim(&ClaimRequest {
        claim_id: None,
        actor: config.actor,
        scene_path: input.scene,
        entity_ids: input.entities,
        area_label: input.area,
        intent: input.intent,
        ttl_secs: input.ttl_secs,
    })?;
    serde_json::to_value(response).map_err(crate::serialization_error)
}

pub fn release(project: &Path, claim_id: &str) -> Result<Value, CliError> {
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let response = client.release_claim(&ReleaseClaimRequest {
        actor_id: config.actor.actor_id,
        claim_id: Some(claim_id.to_owned()),
        scene_path: None,
    })?;
    serde_json::to_value(response).map_err(crate::serialization_error)
}

pub fn apply_request(
    project: &Path,
    path: &str,
    request: ApplyRequest,
    summary: Option<String>,
) -> Result<Value, CliError> {
    let dry_run = request.params.dry_run;
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let response = client.apply(&ApplyCollabRequest {
        path: path.to_owned(),
        actor: config.actor,
        request,
        summary,
    })?;
    if !dry_run {
        let _ = sync_snapshot_to_mirror(&client, project, &response.path);
    }
    Ok(format_apply_receipt(&response))
}

pub fn asset_job(project: &Path, input: CollabAssetJobInput) -> Result<Value, CliError> {
    if input.status == PendingAssetStatus::Failed && (input.asset_file.is_some() || input.auto_swap)
    {
        return Err(CliError::new(
            "invalid_arguments",
            "Cannot combine --status failed with --asset-file or --auto-swap",
            json!({ "job_id": input.job_id }),
        ));
    }

    let normalized_scene = validate_scene_relative_path(&input.scene)?;
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;

    let mut upload_receipt: Option<Value> = None;
    let mut resolved_sha256 = input.asset_sha256.clone();
    let mut effective_status = input.status;

    if let Some(asset_path) = &input.asset_file {
        let resolved_file =
            resolve_asset_source_file(project, asset_path, input.confine_asset_file_to_project)?;
        let meta = fs::symlink_metadata(&resolved_file)
            .map_err(|err| CliError::io(&resolved_file, err))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(CliError::new(
                "invalid_asset_file",
                "Asset file must be an ordinary non-symlink file",
                json!({ "path": resolved_file }),
            ));
        }
        let bytes = read_bounded(&resolved_file, MAX_ASSET_BYTES as u64)?;
        let sha256 = digest(&bytes);
        let uploaded = client.upload_asset(&sha256, &bytes, Some(&config.actor))?;
        upload_receipt = Some(serde_json::to_value(&uploaded).map_err(crate::serialization_error)?);
        resolved_sha256 = Some(sha256);
        effective_status = PendingAssetStatus::Ready;
    } else if input.auto_swap && resolved_sha256.is_none() {
        let existing = client.list_asset_jobs()?;
        if let Some(found) = existing.jobs.iter().find(|job| job.job_id == input.job_id) {
            resolved_sha256 = found.asset_sha256.clone();
        }
    }

    let placeholder_description = input
        .placeholder
        .clone()
        .unwrap_or_else(|| format!("Placeholder for {}", input.label));

    let hub_status = pending_status_to_hub(effective_status);
    let mut job_resp = client.upsert_asset_job(&UpsertAssetJobRequest {
        job_id: Some(input.job_id.clone()),
        actor_id: config.actor.actor_id.clone(),
        scene_path: normalized_scene.clone(),
        entity_id: input.entity.clone(),
        component: input.component.clone(),
        pointer: input.pointer.clone(),
        asset_kind: input.kind.clone(),
        label: input.label.clone(),
        placeholder_description: placeholder_description.clone(),
        status: hub_status,
        asset_sha256: resolved_sha256.clone(),
        error: input.error.clone(),
    })?;

    let mut swap_receipt: Option<Value> = None;
    if input.auto_swap {
        let pending_job = PendingAssetJob {
            job_id: job_resp.job.job_id.clone(),
            actor_id: job_resp.job.actor_id.clone(),
            scene_path: job_resp.job.scene_path.clone(),
            entity_id: job_resp.job.entity_id.clone(),
            component: job_resp.job.component.clone(),
            pointer: job_resp.job.pointer.clone(),
            asset_kind: job_resp.job.asset_kind.clone(),
            label: job_resp.job.label.clone(),
            placeholder_description: job_resp.job.placeholder_description.clone(),
            status: effective_status,
            asset_sha256: resolved_sha256.clone(),
            error: input.error.clone(),
            created_ms: job_resp.job.created_ms,
            updated_ms: job_resp.job.updated_ms,
        };

        let snapshot = client.snapshot(&normalized_scene)?;
        let current_expected = extract_current_pointer_value(
            &snapshot.scene_json,
            &input.entity,
            &input.component,
            &input.pointer,
        )?;
        let swap_op =
            build_asset_swap_operation(&snapshot.document_id, &pending_job, current_expected)?;

        let mut documents = BTreeMap::new();
        documents.insert(snapshot.document_id, snapshot.document_revision);
        let apply_req = ApplyRequest {
            protocol_version: "1.0".to_owned(),
            request_id: Uuid::new_v4().to_string(),
            method: "project.apply".to_owned(),
            params: ApplyParams {
                documents,
                validation_catalog: None,
                operations: vec![swap_op],
                dry_run: false,
            },
        };
        let applied = client.apply(&ApplyCollabRequest {
            path: normalized_scene.clone(),
            actor: config.actor.clone(),
            request: apply_req,
            summary: Some(format!(
                "Swap generated asset '{}' ({})",
                input.label, input.job_id
            )),
        })?;

        job_resp = client.upsert_asset_job(&UpsertAssetJobRequest {
            job_id: Some(job_resp.job.job_id.clone()),
            actor_id: config.actor.actor_id,
            scene_path: normalized_scene.clone(),
            entity_id: input.entity,
            component: input.component,
            pointer: input.pointer,
            asset_kind: input.kind,
            label: input.label,
            placeholder_description,
            status: AssetJobStatus::Applied,
            asset_sha256: resolved_sha256.clone(),
            error: None,
        })?;
        let _ = sync_snapshot_to_mirror(&client, project, &normalized_scene);
        swap_receipt = Some(format_apply_receipt(&applied));
    }

    let mut out = json!({
        "seq": job_resp.seq,
        "status": effective_status,
        "hub_status": job_resp.job.status,
        "job": job_resp.job,
    });
    if let Some(sha) = resolved_sha256 {
        out["asset_sha256"] = Value::String(sha);
    }
    if let Some(upload) = upload_receipt {
        out["upload"] = upload;
    }
    if let Some(swap) = swap_receipt {
        out["swap"] = swap;
    }
    Ok(out)
}

fn format_apply_receipt(response: &ApplyCollabResponse) -> Value {
    json!({
        "seq": response.seq,
        "path": response.path,
        "rebased": response.rebased,
        "rebased_from": response.rebased_from,
        "rebased_over_commits": response.rebased_over_commits,
        "before_revision": response.before_revision,
        "after_revision": response.after_revision,
        "scene_revision": response.scene_revision,
        "claim_warnings": response.warnings,
        "referenced_assets": response.referenced_assets,
        "receipt": response.receipt,
    })
}

fn pending_status_to_hub(status: PendingAssetStatus) -> AssetJobStatus {
    match status {
        PendingAssetStatus::Pending => AssetJobStatus::Queued,
        PendingAssetStatus::Generating => AssetJobStatus::Generating,
        PendingAssetStatus::Ready => AssetJobStatus::Uploaded,
        PendingAssetStatus::Failed => AssetJobStatus::Failed,
    }
}

fn extract_current_pointer_value(
    scene_json: &str,
    entity_id: &str,
    component: &str,
    pointer: &str,
) -> Result<Value, CliError> {
    let scene: Value = serde_json::from_str(scene_json).map_err(|error| {
        CliError::new(
            "invalid_scene",
            format!("Hub snapshot JSON is malformed: {error}"),
            json!({}),
        )
    })?;
    let entity = scene
        .get("entities")
        .and_then(|entities| entities.get(entity_id))
        .ok_or_else(|| {
            CliError::new(
                "entity_not_found",
                format!("Entity '{entity_id}' not found in scene snapshot"),
                json!({ "entity_id": entity_id }),
            )
        })?;
    let comp = entity
        .get("components")
        .and_then(|components| components.get(component))
        .ok_or_else(|| {
            CliError::new(
                "component_not_found",
                format!("Component '{component}' not found on entity '{entity_id}'"),
                json!({ "entity_id": entity_id, "component": component }),
            )
        })?;
    comp.pointer(pointer).cloned().ok_or_else(|| {
        CliError::new(
            "pointer_not_found",
            format!("Pointer '{pointer}' not found in component '{component}'"),
            json!({
                "entity_id": entity_id,
                "component": component,
                "pointer": pointer,
            }),
        )
    })
}
