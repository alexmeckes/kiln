//! Read-only retarget preparation. All authoring writes remain guarded apply/group operations.
use super::*;
use engine_assets::{RetargetRequest, RetargetSource};

pub(super) struct Preparation {
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub root_id: String,
    pub parent: Option<String>,
    pub transform: Transform,
    pub autoplay: Option<String>,
    pub request: RetargetRequest,
}

pub(super) fn request_schema() -> Value {
    let asset = json!({"type": "string", "pattern": "^[a-f0-9]{64}$"});
    let translation = json!({
        "oneOf": [
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["mode"],
                "properties": {"mode": {"const": "rest"}}
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["mode", "scale"],
                "properties": {
                    "mode": {"const": "scaled_delta"},
                    "scale": {"type": "number", "minimum": 0, "maximum": 1000}
                }
            }
        ],
        "description": "Rest preserves target offsets. Scaled deltas are source-parent-space offsets unless explicit anatomical calibration supplies their reviewed axis map."
    });
    let vector = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-100000,"maximum":100000}});
    let axis = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["mode","node","pole"],"properties":{"mode":{"const":"child"},"node":{"type":"integer","minimum":0,"maximum":127},"pole":vector}},
        {"type":"object","additionalProperties":false,"required":["mode","axis","pole","length"],"properties":{"mode":{"const":"explicit"},"axis":vector,"pole":vector,"length":{"type":"number","minimum":0.00001,"maximum":100000}}}
    ]});
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "operation", "source_asset_id", "target_asset_id", "root_id",
            "mapping", "translation", "clips"
        ],
        "properties": {
            "operation": {"const": "retarget"},
            "source_asset_id": asset,
            "target_asset_id": asset,
            "root_id": {"type": "string", "format": "uuid"},
            "parent": {"type": ["string", "null"], "format": "uuid"},
            "transform": {
                "type": "object",
                "description": "engine.transform3d@1; defaults to identity"
            },
            "autoplay": {
                "type": ["string", "null"],
                "description": "Retargeted clip alias to play at startup"
            },
            "mapping": {
                "type": "array",
                "minItems": 1,
                "maxItems": 128,
                "description": "One-to-one explicit glTF node indices. Nearest mapped ancestors must correspond. No naming/anatomical inference.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["source_node", "target_node"],
                    "properties": {
                        "source_node": {"type": "integer", "minimum": 0, "maximum": 127},
                        "target_node": {"type": "integer", "minimum": 0, "maximum": 127},
                        "translation": {
                            "oneOf": [translation, {"type": "null"}],
                            "description": "Omitted or null inherits the required global translation policy"
                        }
                    }
                }
            },
            "calibration":{"type":"array","maxItems":128,"items":{"type":"object","additionalProperties":false,"required":["source_node","source","target"],"properties":{"source_node":{"type":"integer","minimum":0,"maximum":127},"source":axis,"target":axis,"scale_translation":{"type":"boolean","default":false}}},"description":"Optional explicit anatomical calibration per mapped source_node. source/target each select {mode:child,node,pole:[x,y,z]} or {mode:explicit,axis:[x,y,z],pole:[x,y,z],length}. +Y follows bone; projected pole defines +X. Optional scale_translation multiplies scaled deltas by local target/source bone length. Parallel poles and conflicting mapped tips are rejected."},
            "translation": translation,
            "clips": {
                "type": "object",
                "minProperties": 1,
                "maxProperties": 32,
                "additionalProperties": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["source"],
                    "properties": {
                        "source": {
                            "type": ["string", "null"],
                            "description": "Exact source clip name; null explicitly creates a target-rest clip"
                        },
                        "looped": {"type": "boolean", "default": false}
                    }
                }
            }
        }
    })
}

pub(super) fn prepare(
    project: &dyn crate::authoring::AuthoringHost,
    input: Preparation,
) -> Result<Value, CliError> {
    let source = parse(project, &input.source_asset_id)?;
    let source_summary = source.inspect();
    // Drop source mesh pixels/vertices before decoding the target. Only its
    // validated node/rest data and baked animation samples participate in transfer.
    let source = RetargetSource::from(source);
    let target = parse(project, &input.target_asset_id)?;
    let result = source
        .retarget(&target.nodes, &input.request)
        .map_err(|diagnostics| {
            CliError::new(
                "character_retarget_failed",
                "Explicit animation retarget preparation failed",
                json!({
                    "source_asset_id":input.source_asset_id,
                    "target_asset_id":input.target_asset_id,
                    "diagnostics":diagnostics
                }),
            )
        })?;
    let mut clips = BTreeMap::new();
    for output in &result.clips {
        let clip = baked_clip(&output.clip, output.looped);
        clips.insert(output.clip.name.clone(), clip);
    }
    let rig = Rig {
        clips: clips.into(),
        clips_asset: None,
        autoplay: input.autoplay,
    };
    engine_features::validate_rig(&rig).map_err(|message| {
        CliError::new(
            "character_retarget_failed",
            message,
            json!({
                "path": "/clips",
                "maximum_keys_per_track": 4096,
                "maximum_total_keys": engine_features::MAX_RIG_KEYS
            }),
        )
    })?;
    let entities = prepare_rig(
        &target,
        &input.target_asset_id,
        &input.root_id,
        input.parent,
        input.transform,
        PreparedRigAnimation {
            rig,
            morph_animations: BTreeMap::new(),
        },
    )?;
    let fragment = wire_value(&entities)?;
    // The returned fragment must fit a scene document before the caller attempts
    // a merge; the final merged scene still has its own 8MiB admission bound.
    let bytes = serde_json::to_vec(&fragment)
        .map_err(crate::serialization_error)?
        .len();
    if bytes as u64 > crate::MAX_DOCUMENT_BYTES {
        return Err(CliError::new(
            "character_retarget_failed",
            "Retargeted fragment exceeds the scene byte budget",
            json!({"actual_bytes":bytes,"maximum_bytes":crate::MAX_DOCUMENT_BYTES}),
        ));
    }
    let request_hash = engine_core::canonical_hash(&input.request).map_err(crate::runtime_error)?;
    let node_entities = target
        .nodes
        .iter()
        .map(|node| Ok((node.index.to_string(), node_id(&input.root_id, node.index)?)))
        .collect::<Result<BTreeMap<_, _>, CliError>>()?;
    let clip_summaries: Vec<_> = result
        .clips
        .iter()
        .map(|clip| {
            json!({
                "name": clip.clip.name,
                "source": clip.source,
                "looped": clip.looped,
                "duration_ticks": clip.clip.duration_ticks,
                "tracks": clip.clip.tracks.len()
            })
        })
        .collect();
    Ok(json!({
        "operation": "retarget",
        "root_id": input.root_id,
        "asset_id": input.target_asset_id,
        "source_asset_id": input.source_asset_id,
        "target_asset_id": input.target_asset_id,
        "validation_catalog": crate::catalog_revision(),
        "entities": fragment,
        "node_entities": node_entities,
        "summary": target.inspect(),
        "source_summary": source_summary,
        "retarget": {
            "mapping": result.mapping,
            "calibration": result.calibration,
            "tick_hz": result.tick_hz,
            "clips": clip_summaries,
            "baked_samples": result.baked_samples,
            "unmapped_target_nodes": result.unmapped_target_nodes,
            "diagnostics": result.diagnostics,
            "diagnostics_omitted": result.diagnostics_omitted
        },
        "provenance": {
            "algorithm": if input.request.calibration.is_empty() {"engine.local-rest-retarget@1"} else {"engine.anatomical-frame-retarget@1"},
            "transfer_request_sha256": request_hash,
            "source_asset_id": input.source_asset_id,
            "target_asset_id": input.target_asset_id,
            "rotation": "target_rest * C * (inverse(source_rest) * source_sample) * inverse(C); C=identity unless explicitly calibrated from reviewed anatomical axes/poles",
            "scale": "target_rest * source_sample / source_rest",
            "translation": input.request.translation,
            "source_samples": "Original 60Hz baked ticks and endpoint; exact constant output tracks compacted only",
            "target_skin": "Original target mesh node/skin indices, palette order and immutable inverse-bind asset data preserved"
        },
        "write_contract": "Read-only preparation refuses pending project recovery. Merge entities into an observed scene and use its original document revision and validation catalog with apply/transact. This operation neither writes nor updates an existing rig."
    }))
}
