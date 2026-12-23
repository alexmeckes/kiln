//! Read-only skeletal collider fitting under the original scene/catalog guards.
use super::*;

#[cfg(feature = "physics3d")]
pub(super) fn prepare(
    project: &dyn crate::authoring::AuthoringHost,
    scene: &str,
    rig: &str,
    document_revision: &str,
    validation_catalog: &str,
    options: RagdollFitOptions,
) -> Result<Value, CliError> {
    let loaded = project.observe_authoring_scene(scene)?;
    if let Some(details) = loaded.guard_conflict(Some(document_revision), Some(validation_catalog))
    {
        return Err(CliError::new(
            "ragdoll_fit_conflict",
            "Original scene/catalog guards are stale; reconsider the fitting request",
            details,
        ));
    }
    let prepared = engine_physics::prepare_ragdoll_fit(&loaded.model, rig, &options)
        .map_err(|error| invalid(error, json!({"rig":rig})))?;
    let mut candidate = loaded.model.clone();
    candidate.entities.extend(prepared.entities.clone());
    candidate.entities.get_mut(rig).unwrap().components.insert(
        engine_physics::RAGDOLL.into(),
        wire_value(&prepared.ragdoll)?,
    );
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let diagnostics = candidate.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "ragdoll_fit_candidate",
            "Complete fitted candidate is invalid",
            json!({"diagnostics":diagnostics}),
        ));
    }
    if crate::store::json_byte_len(&candidate)? > engine_model::MAX_JSON_BYTES {
        return Err(invalid("Fitted scene exceeds8MiB", json!({})));
    }
    project.validate_assets(&candidate)?;
    let mut operations = Vec::new();
    for (id, entity) in &prepared.entities {
        operations.push(json!({"op":"entity.create","document_id":loaded.document_id,"entity_id":id,"entity":entity}));
    }
    operations.push(json!({"op":"component.add","document_id":loaded.document_id,"entity_id":rig,"component":engine_physics::RAGDOLL,"value":prepared.ragdoll}));
    let hash = engine_core::canonical_hash(&(
        &loaded.document_revision,
        &loaded.validation_catalog,
        rig,
        &options,
        &prepared,
    ))
    .map_err(crate::runtime_error)?;
    let mut result = loaded.response(scene, "skeletal_segment_fitting_without_startup");
    result["preparation_hash"] = json!(hash);
    result["preparation"] = wire_value(&prepared)?;
    result["operations"] = json!(operations);
    result["limits"] = json!(
        "Rest-pose bone segments, not a skinned-surface envelope. Single-child capsules; terminal/branch spheres or explicit local tails. Uniform-density masses and free spherical parent joints; review anatomy/limits before guarded publication."
    );
    Ok(result)
}

#[cfg(not(feature = "physics3d"))]
pub(super) fn prepare(
    _project: &dyn crate::authoring::AuthoringHost,
    _scene: &str,
    _rig: &str,
    _document_revision: &str,
    _validation_catalog: &str,
    _options: RagdollFitOptions,
) -> Result<Value, CliError> {
    Err(CliError::new(
        "physics3d_disabled",
        "3D ragdoll fitting requires the physics3d feature (set build.physics3d = true in engine.toml)",
        json!({"field": "build.physics3d"}),
    ))
}
