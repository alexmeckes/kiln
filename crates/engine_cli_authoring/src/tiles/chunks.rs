//! Chunk authoring validates the complete selected application without initializing
//! runtime geometry. Returned detached previews never become persistent chunks.
use super::*;
use engine_features::{CHUNK_STREAM_STATE, CHUNKED_LEVEL_MAP, ChunkedLevelMap, LEVEL_CHUNK};
use std::collections::{BTreeMap, BTreeSet};
fn invalid(error: String) -> CliError {
    CliError::new("chunk_tiles_invalid", error, json!({}))
}
fn describe(
    project: &dyn crate::authoring::AuthoringHost,
    loaded: &AuthoringObservation,
    owner: &str,
    source: &ChunkedLevelMap,
    center: [i32; 2],
    result: &mut Value,
) -> Result<(), CliError> {
    let selected =
        engine_features::select_chunks(source, center, &BTreeSet::new()).map_err(invalid)?;
    let resolved = crate::tile_assets::preview_source(project, source, &selected)?;
    let mut fragments = BTreeMap::new();
    for coordinate in &selected {
        let id = engine_features::chunk_entity_id(owner, *coordinate).map_err(invalid)?;
        let mut entity =
            engine_features::project_chunk(&resolved, owner, *coordinate).map_err(invalid)?;
        entity.parent = None;
        entity.components.remove(LEVEL_CHUNK);
        // Detached rendering preview has no physics or runtime ownership.
        for name in [
            "engine.rigid_body2d@1",
            "engine.collider2d@1",
            "engine.tile_collider2d@1",
        ] {
            entity.components.remove(name);
        }
        fragments.insert(id, entity);
    }
    result["entity"] = json!(owner);
    result["summary"] = json!({"source_hash":engine_features::chunk_source_hash(source).map_err(invalid)?,"chunk_count":source.chunks.len()+source.chunk_assets.len(),"source_cells":source.chunks.values().map(Vec::len).sum::<usize>(),"coordinates":source.chunks.keys().chain(source.chunk_assets.keys()).collect::<Vec<_>>(),"selected":selected,"resident_limit":source.max_resident,"source_residency":if source.chunk_assets.is_empty(){"inline"}else{"on_demand_with_terrain_halo"}});
    result["preview"] = json!({"detached":true,"persistable":false,"scene":engine_model::Scene{schema_version:1,id:loaded.model.id.clone(),label:"Detached chunk terrain preview".into(),entities:fragments}});
    Ok(())
}
pub(super) fn inspect(
    project: &dyn crate::authoring::AuthoringHost,
    loaded: &AuthoringObservation,
    owner: &str,
    center: Option<[i32; 2]>,
    result: &mut Value,
) -> Result<(), CliError> {
    let value = loaded
        .model
        .entities
        .get(owner)
        .and_then(|e| e.components.get(CHUNKED_LEVEL_MAP))
        .ok_or_else(|| invalid("Selected entity has no chunked source".into()))?;
    let source: ChunkedLevelMap =
        serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
    describe(
        project,
        loaded,
        owner,
        &source,
        center.unwrap_or(source.initial_center),
        result,
    )
}
pub(super) fn prepare(
    project: &dyn crate::authoring::AuthoringHost,
    loaded: &AuthoringObservation,
    owner: &str,
    document: &str,
    catalog: &str,
    source: ChunkedLevelMap,
    result: &mut Value,
) -> Result<(), CliError> {
    if let Some(details) = loaded.guard_conflict(Some(document), Some(catalog)) {
        return Err(CliError::new(
            "tiles_conflict",
            "Chunk source guards changed; inspect and reconsider the edit",
            details,
        ));
    }
    engine_features::validate_chunked_level_map(&source).map_err(invalid)?;
    let old = loaded.model.entities.get(owner).ok_or_else(|| {
        invalid("Chunk preparation requires an existing destination entity".into())
    })?;
    if old.components.contains_key(CHUNK_STREAM_STATE) {
        return Err(invalid(
            "Prepare authored sources, not initialized runtime snapshots".into(),
        ));
    }
    let candidate = wire_value(&source)?;
    let mut scene = loaded.model.clone();
    scene
        .entities
        .get_mut(owner)
        .unwrap()
        .components
        .insert(CHUNKED_LEVEL_MAP.into(), candidate.clone());
    validate_candidate_bytes(&scene)?;
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let diagnostics = scene.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "tiles_unsupported",
            "Selected application rejects the complete chunk source candidate",
            json!({"diagnostics":diagnostics}),
        ));
    }
    {
        let _guard = project.observation_guard()?;
        project.validate_assets(&scene)?;
    }
    result["operations"] = json!(component_change_operations(
        &loaded.document_id,
        owner,
        CHUNKED_LEVEL_MAP,
        old.components.get(CHUNKED_LEVEL_MAP),
        Some(&candidate)
    )?);
    result["candidate_component"] = json!({CHUNKED_LEVEL_MAP:candidate});
    describe(
        project,
        loaded,
        owner,
        &source,
        source.initial_center,
        result,
    )
}
