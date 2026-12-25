//! Explicit translation consumer for root-level, nonphysical path followers.
use super::{
    PATH_FOLLOWER, PATH_FOLLOWER_STATE, PathFollower, PathFollowerState, PathStatus, SPATIAL_PATH,
    SpatialPath,
};
use crate::sequence_targets::{SequenceTargetDescriptor, SequenceTargetRegistry};
use engine_core::{Component, EngineBuilder, EngineWorld, TickContext, Transform};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const PATH_TRANSFORM: &str = "engine.path_transform@1";

/// Opts a follower into world-space translation writes. Rotation and scale are
/// untouched. Initial placement occurs on the first real gameplay update.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathTransform {}

const PHYSICAL: &[&str] = &[
    "engine.body@1",
    "engine.rigid_body@1",
    "engine.rigid_body2d@1",
    "engine.character_controller@1",
    "engine.character_controller2d@1",
    "engine.tile_collider2d@1",
];
pub(crate) const EXTRA_PHYSICAL: &[&str] = &[
    "engine.rigid_body@1",
    "engine.rigid_body2d@1",
    "engine.character_controller@1",
    "engine.character_controller2d@1",
    "engine.tile_collider2d@1",
];
const MAX_TRANSLATION: f64 = 100_000.;

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    let descriptors = builder
        .extension::<SequenceTargetRegistry>()
        .ok_or("Register sequence targets before path transform adapters")?
        .descriptors();
    builder.register_component::<PathTransform>(
        PATH_TRANSFORM,
        json!({
            "description":"Explicit world-space translation consumer for a root nonphysical path follower. Preserves rotation/scale. First placement is on a real gameplay tick; pause, inactivity, source changes and expired sources preserve the last transform. Physical descendants and competing translation owners are rejected. Complete control hulls, including unused handles, and retained samples must fit Transform translation bounds of +/-100000 on each axis.",
            "requires":[PATH_FOLLOWER,"engine.transform3d@1"],
            "fields":{}
        }),
        |_| Ok(()),
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.path_transform.scene@1", move |scene| {
            validate_scene(scene, &descriptors)
        })?;
    Ok(())
}

fn translation_path(path: &str) -> bool {
    path.is_empty() || path == "/translation" || path.starts_with("/translation/")
}

fn validate_scene(scene: &Scene, descriptors: &[SequenceTargetDescriptor]) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for (id, entity) in &scene.entities {
        if !entity.components.contains_key(PATH_TRANSFORM) {
            continue;
        }
        let result = (|| -> Result<(), String> {
            if entity.parent.is_some()
                || !entity.components.contains_key(PATH_FOLLOWER)
                || !entity.components.contains_key("engine.transform3d@1")
            {
                return Err(
                    "Path transform requires a root entity with a transform and path follower"
                        .into(),
                );
            }
            let follower: PathFollower =
                serde_json::from_value(entity.components[PATH_FOLLOWER].clone())
                    .map_err(|_| "Path transform requires a valid path follower")?;
            // Admit the complete conservative hull, not merely today's sampled
            // point. Missing paths remain valid historical observations.
            if let Some(value) = scene
                .entities
                .get(&follower.path)
                .and_then(|path| path.components.get(SPATIAL_PATH))
            {
                let path: SpatialPath = serde::Deserialize::deserialize(value)
                    .map_err(|_| "Path transform requires a valid live spatial path")?;
                for point in &path.points {
                    for axis in 0..3 {
                        let position = f64::from(point.position[axis]);
                        for coordinate in [
                            position,
                            position + f64::from(point.incoming[axis]),
                            position + f64::from(point.outgoing[axis]),
                        ] {
                            if !coordinate.is_finite() || coordinate.abs() > MAX_TRANSLATION {
                                return Err("Path transform requires its complete control hull within translation bounds +/-100000".into());
                            }
                        }
                    }
                }
            }
            if let Some(value) = entity.components.get(PATH_FOLLOWER_STATE) {
                let state: PathFollowerState = serde::Deserialize::deserialize(value)
                    .map_err(|_| "Path transform requires valid retained follower state")?;
                if state.sample.position.iter().any(|coordinate| {
                    !coordinate.is_finite() || f64::from(*coordinate).abs() > MAX_TRANSLATION
                }) {
                    return Err(
                        "Path transform retained sample exceeds translation bounds +/-100000"
                            .into(),
                    );
                }
            }
            if PHYSICAL
                .iter()
                .any(|name| entity.components.contains_key(*name))
                || ["engine.rig@1", "engine.joint@1"]
                    .iter()
                    .any(|name| entity.components.contains_key(*name))
            {
                return Err(
                    "Path translation cannot share physical or rig transform authority".into(),
                );
            }
            if entity
                .components
                .get("engine.animation@1")
                .and_then(|clip| clip.get("tracks"))
                .and_then(|tracks| tracks.as_array())
                .is_some_and(|tracks| {
                    tracks
                        .iter()
                        .any(|track| track["property"] == "translation")
                })
            {
                return Err("Legacy animation already owns path follower translation".into());
            }
            for candidate in scene.entities.values() {
                if PHYSICAL
                    .iter()
                    .any(|name| candidate.components.contains_key(*name))
                {
                    let mut ancestor = candidate.parent.as_deref();
                    for _ in 0..=scene.entities.len() {
                        let Some(parent) = ancestor else { break };
                        if parent == id {
                            return Err(
                                "Path transform cannot move an ancestor of a physical body".into(),
                            );
                        }
                        ancestor = scene
                            .entities
                            .get(parent)
                            .and_then(|entity| entity.parent.as_deref());
                    }
                }
                if candidate
                    .components
                    .get(crate::sequence::SEQUENCE)
                    .and_then(|sequence| sequence.get("tracks"))
                    .and_then(|tracks| tracks.as_array())
                    .is_some_and(|tracks| {
                        tracks.iter().any(|track| {
                            let target = &track["target"];
                            target["entity_id"].as_str() == Some(id.as_str())
                                && descriptors.iter().any(|descriptor| {
                                    descriptor.property == target["property"].as_str().unwrap_or("")
                                        && descriptor.component == "engine.transform3d@1"
                                        && descriptor
                                            .write_paths
                                            .iter()
                                            .any(|path| translation_path(path))
                                })
                        })
                    })
                {
                    return Err("Sequence already owns path follower translation".into());
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            errors.push(Diagnostic::new(
                "path_transform_authority",
                format!("/entities/{id}/components/{PATH_TRANSFORM}"),
                error,
            ));
        }
    }
    errors
}

fn has_physical_live(world: &EngineWorld, id: &str) -> Result<bool, String> {
    if world.get::<engine_core::Body>(id).is_some() {
        return Ok(true);
    }
    for &name in &PHYSICAL[1..] {
        if world.model_registry().contains(name) && world.component_json(id, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_ancestor_live(world: &EngineWorld, candidate: &str, target_ancestor: &str) -> bool {
    let mut ancestor = world.parent(candidate);
    for _ in 0..=engine_model::MAX_ENTITIES {
        let Some(parent) = ancestor else {
            return false;
        };
        if parent == target_ancestor {
            return true;
        }
        ancestor = world.parent(parent);
    }
    false
}

/// Live-world equivalent of [`validate_scene`] enforcing structural authority,
/// including registered sequence aliases, without serializing the full `Scene`.
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<PathTransform>()
        || world.iter::<PathTransform>().next().is_none()
    {
        return Ok(());
    }
    let descriptors = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing sequence target registry")?
        .descriptors();
    let extra_physical: Vec<&str> = PHYSICAL[1..]
        .iter()
        .copied()
        .filter(|name| world.model_registry().contains(name))
        .collect();
    for (id, _) in world.iter::<PathTransform>() {
        if world.parent(id).is_some() || world.get::<Transform>(id).is_none() {
            return Err(
                "Path transform requires a root entity with a transform and path follower".into(),
            );
        }
        let Some(follower) = world.get::<PathFollower>(id) else {
            return Err(
                "Path transform requires a root entity with a transform and path follower".into(),
            );
        };
        if let Some(path) = world.get::<SpatialPath>(&follower.path) {
            for point in &path.points {
                for axis in 0..3 {
                    let position = f64::from(point.position[axis]);
                    for coordinate in [
                        position,
                        position + f64::from(point.incoming[axis]),
                        position + f64::from(point.outgoing[axis]),
                    ] {
                        if !coordinate.is_finite() || coordinate.abs() > MAX_TRANSLATION {
                            return Err("Path transform requires its complete control hull within translation bounds +/-100000".into());
                        }
                    }
                }
            }
        }
        if let Some(state) = world.get::<PathFollowerState>(id)
            && state.sample.position.iter().any(|coordinate| {
                !coordinate.is_finite() || f64::from(*coordinate).abs() > MAX_TRANSLATION
            })
        {
            return Err(
                "Path transform retained sample exceeds translation bounds +/-100000".into(),
            );
        }
        if has_physical_live(world, id)?
            || world.get::<crate::Rig>(id).is_some()
            || world.get::<crate::Joint>(id).is_some()
        {
            return Err("Path translation cannot share physical or rig transform authority".into());
        }
        if let Some(clip) = world.get::<crate::AnimationClip>(id)
            && clip
                .tracks
                .iter()
                .any(|track| track.property == crate::AnimationProperty::Translation)
        {
            return Err("Legacy animation already owns path follower translation".into());
        }
        for (body_id, _) in world.iter::<engine_core::Body>() {
            if is_ancestor_live(world, body_id, id) {
                return Err("Path transform cannot move an ancestor of a physical body".into());
            }
        }
        if !extra_physical.is_empty() {
            for candidate_id in world.ids() {
                if world.parent(&candidate_id).is_none()
                    || !is_ancestor_live(world, &candidate_id, id)
                {
                    continue;
                }
                for &name in &extra_physical {
                    if world.component_json(&candidate_id, name)?.is_some() {
                        return Err(
                            "Path transform cannot move an ancestor of a physical body".into()
                        );
                    }
                }
            }
        }
        for (_, sequence) in world.iter::<crate::Sequence>() {
            if sequence.tracks.iter().any(|track| {
                track.target.entity_id == id
                    && descriptors.iter().any(|descriptor| {
                        descriptor.property == track.target.property
                            && descriptor.component == "engine.transform3d@1"
                            && descriptor
                                .write_paths
                                .iter()
                                .any(|path| translation_path(path))
                    })
            }) {
                return Err("Sequence already owns path follower translation".into());
            }
        }
    }
    Ok(())
}

fn is_ancestor_read(
    world: &engine_core::ReadWorld<'_>,
    candidate: &str,
    target_ancestor: &str,
) -> Result<bool, String> {
    let mut ancestor = world.parent(candidate)?;
    for _ in 0..=engine_model::MAX_ENTITIES {
        let Some(parent) = ancestor else {
            return Ok(false);
        };
        if parent == target_ancestor {
            return Ok(true);
        }
        ancestor = world.parent(parent)?;
    }
    Ok(false)
}

fn has_physical_read(
    world: &engine_core::ReadWorld<'_>,
    handle: engine_core::EntityHandle,
    id: &str,
    extra_physical: &[&str],
) -> Result<bool, String> {
    if world.get_by_handle::<engine_core::Body>(handle)?.is_some() {
        return Ok(true);
    }
    for &name in extra_physical {
        if world.has_component_named(id, name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_world_read(world: &engine_core::ReadWorld<'_>) -> Result<(), String> {
    if !world.has_component_type::<PathTransform>()
        || world.iter_handles::<PathTransform>()?.next().is_none()
    {
        return Ok(());
    }
    let descriptors = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing sequence target registry")?
        .descriptors();
    let extra_physical: Vec<&str> = EXTRA_PHYSICAL
        .iter()
        .copied()
        .filter(|name| world.is_component_registered(name))
        .collect();
    for (handle, _) in world.iter_handles::<PathTransform>()? {
        let id = world.entity_id(handle)?.ok_or("Unknown entity")?;
        if world.parent_by_handle(handle)?.is_some()
            || world.get_by_handle::<Transform>(handle)?.is_none()
        {
            return Err(
                "Path transform requires a root entity with a transform and path follower".into(),
            );
        }
        let Some(follower) = world.get_by_handle::<PathFollower>(handle)? else {
            return Err(
                "Path transform requires a root entity with a transform and path follower".into(),
            );
        };
        if let Some(path) = world.get::<SpatialPath>(&follower.path)? {
            for point in &path.points {
                for axis in 0..3 {
                    let position = f64::from(point.position[axis]);
                    for coordinate in [
                        position,
                        position + f64::from(point.incoming[axis]),
                        position + f64::from(point.outgoing[axis]),
                    ] {
                        if !coordinate.is_finite() || coordinate.abs() > MAX_TRANSLATION {
                            return Err("Path transform requires its complete control hull within translation bounds +/-100000".into());
                        }
                    }
                }
            }
        }
        if let Some(state) = world.get_by_handle::<PathFollowerState>(handle)?
            && state.sample.position.iter().any(|coordinate| {
                !coordinate.is_finite() || f64::from(*coordinate).abs() > MAX_TRANSLATION
            })
        {
            return Err(
                "Path transform retained sample exceeds translation bounds +/-100000".into(),
            );
        }
        if has_physical_read(world, handle, id, &extra_physical)?
            || world.get_by_handle::<crate::Rig>(handle)?.is_some()
            || world.get_by_handle::<crate::Joint>(handle)?.is_some()
        {
            return Err("Path translation cannot share physical or rig transform authority".into());
        }
        if let Some(clip) = world.get_by_handle::<crate::AnimationClip>(handle)?
            && clip
                .tracks
                .iter()
                .any(|track| track.property == crate::AnimationProperty::Translation)
        {
            return Err("Legacy animation already owns path follower translation".into());
        }
        for (body_id, _) in world.iter::<engine_core::Body>()? {
            if is_ancestor_read(world, body_id, id)? {
                return Err("Path transform cannot move an ancestor of a physical body".into());
            }
        }
        if !extra_physical.is_empty() {
            for candidate_id in world.ids()? {
                if world.parent(&candidate_id)?.is_none()
                    || !is_ancestor_read(world, &candidate_id, id)?
                {
                    continue;
                }
                for &name in &extra_physical {
                    if world.has_component_named(&candidate_id, name)? {
                        return Err(
                            "Path transform cannot move an ancestor of a physical body".into()
                        );
                    }
                }
            }
        }
        for (_, sequence) in world.iter::<crate::Sequence>()? {
            if sequence.tracks.iter().any(|track| {
                track.target.entity_id == id
                    && descriptors.iter().any(|descriptor| {
                        descriptor.property == track.target.property
                            && descriptor.component == "engine.transform3d@1"
                            && descriptor
                                .write_paths
                                .iter()
                                .any(|path| translation_path(path))
                    })
            }) {
                return Err("Sequence already owns path follower translation".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if context.dt <= 0. || !world.has_component_type::<PathTransform>() {
        return Ok(());
    }
    let mut candidates = Vec::new();
    for (handle, _) in world.iter_handles::<PathTransform>()? {
        if world.is_entity_active_by_handle(handle)? {
            candidates.push(handle);
        }
    }
    if candidates.is_empty() {
        return Ok(());
    }
    validate_world_read(world)?;
    let mut updates: Vec<(engine_core::EntityHandle, Transform)> = Vec::new();
    for handle in candidates {
        let id = world.entity_id(handle)?.ok_or("Unknown entity")?;
        let follower = world
            .get_by_handle::<PathFollower>(handle)?
            .ok_or("Path transform requires a follower")?;
        let state = world
            .get_by_handle::<PathFollowerState>(handle)?
            .ok_or("Path transform requires follower state")?;
        if state.owner.entity_id != id
            || world.entity_generation(id)? != Some(state.owner.generation)
            || state.path.entity_id != follower.path
            || world.entity_generation(&state.path.entity_id)? != Some(state.path.generation)
            || !super::binding_is_current_read(world, follower, state)?
            || !matches!(state.status, PathStatus::Ready | PathStatus::Finished)
        {
            continue;
        }
        let mut transform = world
            .get_by_handle::<Transform>(handle)?
            .ok_or("Path transform requires a transform")?
            .clone();
        transform.translation = state.sample.position;
        updates.push((handle, transform));
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.dt <= 0. || !world.has_component_type::<PathTransform>() {
        return Ok(());
    }
    let candidates = world.query_active::<PathTransform>();
    if candidates.is_empty() {
        return Ok(());
    }
    validate_world(world)?;
    for id in candidates {
        if !world.is_entity_active(&id) {
            continue;
        }
        let follower = world
            .get::<PathFollower>(&id)
            .ok_or("Path transform requires a follower")?;
        let state = world
            .get::<PathFollowerState>(&id)
            .ok_or("Path transform requires follower state")?;
        if state.owner.entity_id != id
            || world.entity_generation(&id) != Some(state.owner.generation)
            || state.path.entity_id != follower.path
            || world.entity_generation(&state.path.entity_id) != Some(state.path.generation)
            || !super::binding_is_current(world, follower, state)
            || !matches!(state.status, PathStatus::Ready | PathStatus::Finished)
        {
            continue;
        }
        let position = state.sample.position;
        world
            .get_mut::<Transform>(&id)
            .ok_or("Path transform requires a transform")?
            .translation = position;
    }
    Ok(())
}
