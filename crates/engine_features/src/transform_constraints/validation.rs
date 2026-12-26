//! Configuration, saved-sample and complete-scene authority admission.
use super::math::{bounded, decompose, matrix, near_matrix, rotation, solve, unit};
use super::{
    MAX_TRANSFORM_CONSTRAINTS, TRANSFORM, TRANSFORM_CONSTRAINT, TRANSFORM_CONSTRAINT_STATE,
    TransformConstraint, TransformConstraintRotation, TransformConstraintState,
    TransformConstraintStatus,
};
use crate::sequence_targets::SequenceTargetDescriptor;
use engine_core::{EngineWorld, MAX_TICK, TICK_HZ, Transform, damping::DampedVector3};
use engine_model::Scene;
use glam::{Mat4, Vec3};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const PHYSICAL: &[&str] = &[
    "engine.body@1",
    "engine.rigid_body@1",
    "engine.rigid_body2d@1",
    "engine.character_controller@1",
    "engine.character_controller2d@1",
    "engine.character_motor@1",
    "engine.character_motor2d@1",
    "engine.top_down_motor2d@1",
    "engine.tile_collider2d@1",
];
pub(crate) const EXTRA_PHYSICAL: &[&str] = &[
    "engine.rigid_body@1",
    "engine.rigid_body2d@1",
    "engine.character_controller@1",
    "engine.character_controller2d@1",
    "engine.character_motor@1",
    "engine.character_motor2d@1",
    "engine.top_down_motor2d@1",
    "engine.tile_collider2d@1",
];

fn uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.hyphenated().to_string() == id)
}
pub(super) fn validate(c: &TransformConstraint) -> Result<(), String> {
    if !uuid(&c.target)
        || !c.weight.is_finite()
        || !(0. ..=1.).contains(&c.weight)
        || (c.position.is_none() && c.rotation.is_none())
    {
        return Err("Transform constraint requires a canonical target UUID, weight 0..1 and at least one channel".into());
    }
    if c.position
        .as_ref()
        .is_some_and(|p| p.offset.iter().any(|v| !v.is_finite() || v.abs() > 100000.))
    {
        return Err("Copy position requires finite world offsets within +/-100000".into());
    }
    if let Some(settings) = c.position.as_ref().and_then(|p| p.damping) {
        settings.validate()?;
        if c.weight != 1. {
            return Err("Damped position requires constraint weight one".into());
        }
    }
    if let Some(settings) = c.rotation.as_ref().and_then(|r| r.damping()) {
        settings.validate()?;
        if c.weight != 1. {
            return Err("Damped rotation requires constraint weight one".into());
        }
    }
    match &c.rotation {
        Some(TransformConstraintRotation::Aim {
            local_forward,
            local_up,
            world_up,
            ..
        }) if !unit(*local_forward)
            || !unit(*local_up)
            || !unit(*world_up)
            || Vec3::from_array(*local_forward)
                .dot(Vec3::from_array(*local_up))
                .abs()
                > 0.0001 =>
        {
            Err("Aim requires orthogonal unit local forward/up and a unit world up".into())
        }
        Some(TransformConstraintRotation::Copy { offset, .. }) if !rotation(*offset) => {
            Err("Copy rotation offset must be a normalized XYZW quaternion".into())
        }
        _ => Ok(()),
    }
}
pub(super) fn validate_state(s: &TransformConstraintState) -> Result<(), String> {
    validate(&s.sampled)?;
    for pin in [&s.owner, &s.target] {
        if !uuid(&pin.entity_id) || pin.generation > MAX_TICK {
            return Err("Transform constraint state requires valid incarnation pins".into());
        }
    }
    if s.target.entity_id != s.sampled.target || s.sampled_tick > MAX_TICK {
        return Err("Constraint sampled target or tick differs from its binding".into());
    }
    let damped = s
        .sampled
        .position
        .as_ref()
        .is_some_and(|p| p.damping.is_some());
    if damped != s.damping.is_some() {
        return Err("Constraint damping sample must match its captured configuration".into());
    }
    if s.sampled
        .rotation
        .as_ref()
        .and_then(|r| r.damping())
        .is_some()
        != s.angular_damping.is_some()
    {
        return Err(
            "Constraint angular damping sample must match its captured configuration".into(),
        );
    }
    for sample in [&s.damping, &s.angular_damping].into_iter().flatten() {
        for velocity in [sample.input_velocity, sample.output_velocity] {
            DampedVector3 {
                value: [0.; 3],
                velocity,
            }
            .validate()?;
        }
        if s.applied {
            if sample.dt != 1. / TICK_HZ as f32 {
                return Err("Applied damping sample requires one fixed gameplay tick".into());
            }
        } else if sample.dt != 0.
            || sample.input_velocity != [0.; 3]
            || sample.output_velocity != [0.; 3]
        {
            return Err("Unapplied damping sample requires zero time and momentum".into());
        }
    }
    bounded(&s.input_local, true)?;
    bounded(&s.output_local, true)?;
    for t in [&s.owner_world, &s.parent_world, &s.target_world] {
        bounded(t, false)?;
    }
    if !near_matrix(
        matrix(&s.parent_world) * matrix(&s.input_local),
        matrix(&s.owner_world),
    ) {
        return Err(
            "Constraint captured owner frame differs from parent and input local frame".into(),
        );
    }
    if s.applied {
        if !s.sampled.enabled || s.sampled.weight == 0. {
            return Err("Applied constraint sample requires enabled nonzero weight".into());
        }
        let solved = solve(s)?;
        if solved.velocity != s.damping.as_ref().map(|sample| sample.output_velocity)
            || solved.angular_velocity
                != s.angular_damping
                    .as_ref()
                    .map(|sample| sample.output_velocity)
        {
            return Err("Constraint damping velocity differs from captured solve".into());
        }
        if solved.output != s.output_local
            || (!matches!(
                s.status,
                TransformConstraintStatus::SourceChanged | TransformConstraintStatus::TargetExpired
            ) && solved.degenerate != (s.status == TransformConstraintStatus::DegenerateAim))
        {
            return Err("Constraint output differs from replay of its captured inputs".into());
        }
    } else if s.input_local != s.output_local {
        return Err("Unapplied constraint state must preserve its input transform".into());
    }
    Ok(())
}

/// A transform write overlaps only the channels this component explicitly owns.
pub(crate) fn owns(c: &TransformConstraint, path: &str) -> bool {
    fn overlap(a: &str, b: &str) -> bool {
        a.is_empty() || a == b || a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
    }
    (c.position.is_some() && overlap(path, "/translation"))
        || (c.rotation.is_some() && overlap(path, "/rotation"))
}
fn ancestors<'a>(scene: &'a Scene, start: &'a str) -> Result<Vec<&'a str>, String> {
    let mut result = vec![];
    let mut at = Some(start);
    while let Some(id) = at {
        if result.len() > scene.entities.len() || result.contains(&id) {
            return Err("Constraint hierarchy contains a cycle".into());
        }
        let Some(entity) = scene.entities.get(id) else {
            break;
        };
        result.push(id);
        at = entity.parent.as_deref();
    }
    Ok(result)
}
fn definitions(scene: &Scene) -> Result<BTreeMap<&str, TransformConstraint>, String> {
    scene
        .entities
        .iter()
        .filter_map(|(id, e)| e.components.get(TRANSFORM_CONSTRAINT).map(|v| (id, v)))
        .map(|(id, v)| {
            TransformConstraint::deserialize(v)
                .map(|c| (id.as_str(), c))
                .map_err(|_| "Invalid transform constraint".into())
        })
        .collect()
}
fn order(
    scene: &Scene,
    constraints: &BTreeMap<&str, TransformConstraint>,
) -> Result<Vec<String>, String> {
    if constraints.len() > MAX_TRANSFORM_CONSTRAINTS {
        return Err("At most 128 transform constraints per scene".into());
    }
    let mut pending: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (&id, c) in constraints {
        let mut chain = ancestors(scene, &c.target)?;
        if let Some(parent) = scene.entities[id].parent.as_deref() {
            chain.extend(ancestors(scene, parent)?);
        }
        let dependencies = chain
            .into_iter()
            .filter(|p| constraints.contains_key(p))
            .collect::<BTreeSet<_>>();
        pending.insert(id, dependencies);
    }
    let mut result = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let id = pending
            .iter()
            .find(|(_, deps)| deps.is_empty())
            .map(|(&id, _)| id)
            .ok_or("Transform constraint dependency cycle (including hierarchy influence)")?;
        pending.remove(id);
        for deps in pending.values_mut() {
            deps.remove(id);
        }
        result.push(id.to_owned());
    }
    Ok(result)
}
pub(super) fn scene_check(
    scene: &Scene,
    descriptors: &[SequenceTargetDescriptor],
) -> Result<Vec<String>, String> {
    let constraints = definitions(scene)?;
    let order = order(scene, &constraints)?;
    let empty = BTreeMap::new();
    for (&id, c) in &constraints {
        validate(c)?;
        let entity = &scene.entities[id];
        if !entity.components.contains_key(TRANSFORM)
            || PHYSICAL
                .iter()
                .chain(["engine.rig@1", "engine.joint@1"].iter())
                .any(|k| entity.components.contains_key(*k))
        {
            return Err("Transform constraint requires an ordinary nonphysical transform, excluding rigs and joints".into());
        }
        if entity.components.contains_key(crate::PATH_TRANSFORM) && c.position.is_some() {
            return Err("Path transform already owns this translation".into());
        }
        if entity
            .components
            .get(crate::ANIMATION)
            .and_then(|a| a["tracks"].as_array())
            .is_some_and(|tracks| {
                tracks.iter().any(|t| {
                    (c.position.is_some() && t["property"] == "translation")
                        || (c.rotation.is_some() && t["property"] == "rotation")
                })
            })
        {
            return Err("Legacy animation already owns a constrained channel".into());
        }
        match scene.entities.get(&c.target) {
            Some(target) if target.components.contains_key(TRANSFORM) => {}
            _ if entity.components.contains_key(TRANSFORM_CONSTRAINT_STATE) => {}
            _ => return Err("New transform constraint requires a live target transform".into()),
        }
        // Static frame admission also applies to paused and retained owners.
        // It validates geometry only: never solve from live targets on restore.
        decompose(world_matrix(scene, id, &empty)?)?;
        let parent = entity
            .parent
            .as_deref()
            .map(|parent| world_matrix(scene, parent, &empty))
            .transpose()?
            .map(decompose)
            .transpose()?
            .unwrap_or_default();
        if c.rotation.is_some()
            && parent
                .scale
                .iter()
                .any(|s| (*s - parent.scale[0]).abs() > 0.00001 * parent.scale[0].max(1.))
        {
            return Err("Rotation constraints require a positive uniform composed parent scale to preserve local scale without shear".into());
        }
        if scene
            .entities
            .get(&c.target)
            .is_some_and(|e| e.components.contains_key(TRANSFORM))
        {
            decompose(world_matrix(scene, &c.target, &empty)?)?;
        }
    }
    if !constraints.is_empty() {
        for (other_id, other) in &scene.entities {
            if PHYSICAL.iter().any(|k| other.components.contains_key(*k))
                && ancestors(scene, other_id)?
                    .iter()
                    .any(|a| constraints.contains_key(a))
            {
                return Err(
                    "Transform constraint cannot move an ancestor of a physical body".into(),
                );
            }
            if let Some(tracks) = other
                .components
                .get(crate::SEQUENCE)
                .and_then(|s| s["tracks"].as_array())
            {
                for track in tracks {
                    let target = &track["target"];
                    if let Some(target_id) = target["entity_id"].as_str()
                        && let Some(c) = constraints.get(target_id)
                        && descriptors.iter().any(|d| {
                            d.component == TRANSFORM
                                && Some(d.property.as_str()) == target["property"].as_str()
                                && d.write_paths.iter().any(|p| owns(c, p))
                        })
                    {
                        return Err("Sequence already owns a constrained transform channel".into());
                    }
                }
            }
        }
    }
    for entity in scene.entities.values() {
        if entity.components.contains_key(TRANSFORM_CONSTRAINT_STATE)
            && !entity.components.contains_key(TRANSFORM_CONSTRAINT)
        {
            return Err("Transform constraint state requires its constraint".into());
        }
    }
    Ok(order)
}

pub(super) fn world_matrix(
    scene: &Scene,
    id: &str,
    outputs: &BTreeMap<String, Transform>,
) -> Result<Mat4, String> {
    let mut m = Mat4::IDENTITY;
    for ancestor in ancestors(scene, id)?.into_iter().rev() {
        if let Some(t) = outputs.get(ancestor) {
            m *= matrix(t);
        } else if let Some(v) = scene.entities[ancestor].components.get(TRANSFORM) {
            let t = Transform::deserialize(v)
                .map_err(|_| "Invalid transform in constraint hierarchy")?;
            m *= matrix(&t);
        }
    }
    Ok(m)
}

fn ancestors_live<'a>(world: &'a EngineWorld, start: &'a str) -> Result<Vec<&'a str>, String> {
    let mut result = vec![];
    let mut at = Some(start);
    while let Some(id) = at {
        if result.len() > engine_model::MAX_ENTITIES || result.contains(&id) {
            return Err("Constraint hierarchy contains a cycle".into());
        }
        if !world.contains(id) {
            break;
        }
        result.push(id);
        at = world.parent(id);
    }
    Ok(result)
}

fn has_physical_live(
    world: &EngineWorld,
    view: &engine_core::EntityView<'_>,
    id: &str,
    extra_physical: &[&str],
) -> Result<bool, String> {
    if view.get::<engine_core::Body>().is_some() {
        return Ok(true);
    }
    for &name in extra_physical {
        if world.component_json(id, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn order_live(
    world: &EngineWorld,
    constraints: &BTreeMap<&str, &TransformConstraint>,
) -> Result<Vec<String>, String> {
    if constraints.len() > MAX_TRANSFORM_CONSTRAINTS {
        return Err("At most 128 transform constraints per scene".into());
    }
    let mut pending: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (&id, c) in constraints {
        let mut chain = ancestors_live(world, &c.target)?;
        if let Some(parent) = world.parent(id) {
            chain.extend(ancestors_live(world, parent)?);
        }
        let dependencies = chain
            .into_iter()
            .filter(|p| constraints.contains_key(p))
            .collect::<BTreeSet<_>>();
        pending.insert(id, dependencies);
    }
    let mut result = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let id = pending
            .iter()
            .find(|(_, deps)| deps.is_empty())
            .map(|(&id, _)| id)
            .ok_or("Transform constraint dependency cycle (including hierarchy influence)")?;
        pending.remove(id);
        for deps in pending.values_mut() {
            deps.remove(id);
        }
        result.push(id.to_owned());
    }
    Ok(result)
}

pub(super) fn world_matrix_live(
    world: &EngineWorld,
    id: &str,
    outputs: &BTreeMap<String, Transform>,
) -> Result<Mat4, String> {
    let mut m = Mat4::IDENTITY;
    for ancestor in ancestors_live(world, id)?.into_iter().rev() {
        if let Some(t) = outputs.get(ancestor) {
            m *= matrix(t);
        } else if let Some(t) = world.get::<Transform>(ancestor) {
            m *= matrix(t);
        }
    }
    Ok(m)
}

/// Live-world equivalent of [`scene_check`] without serializing the full `Scene`.
pub(super) fn world_check(
    world: &EngineWorld,
    descriptors: &[SequenceTargetDescriptor],
) -> Result<Vec<String>, String> {
    let constraints: BTreeMap<&str, &TransformConstraint> =
        world.iter::<TransformConstraint>().collect();
    let order = order_live(world, &constraints)?;
    let extra_physical: Vec<&str> = PHYSICAL[1..]
        .iter()
        .copied()
        .filter(|name| world.model_registry().contains(name))
        .collect();
    let empty = BTreeMap::new();
    for (&id, &c) in &constraints {
        validate(c)?;
        let view = world.entity_view(id).expect("existing constraint entity");
        if view.get::<Transform>().is_none()
            || has_physical_live(world, &view, id, &extra_physical)?
            || view.get::<crate::Rig>().is_some()
            || view.get::<crate::Joint>().is_some()
        {
            return Err("Transform constraint requires an ordinary nonphysical transform, excluding rigs and joints".into());
        }
        if view.get::<crate::PathTransform>().is_some() && c.position.is_some() {
            return Err("Path transform already owns this translation".into());
        }
        if let Some(clip) = view.get::<crate::AnimationClip>()
            && clip.tracks.iter().any(|t| {
                (c.position.is_some() && t.property == crate::AnimationProperty::Translation)
                    || (c.rotation.is_some() && t.property == crate::AnimationProperty::Rotation)
            })
        {
            return Err("Legacy animation already owns a constrained channel".into());
        }
        let target_has_transform = world.get::<Transform>(&c.target).is_some();
        if !target_has_transform && view.get::<TransformConstraintState>().is_none() {
            return Err("New transform constraint requires a live target transform".into());
        }
        decompose(world_matrix_live(world, id, &empty)?)?;
        let parent = view
            .parent()
            .map(|parent| world_matrix_live(world, parent, &empty))
            .transpose()?
            .map(decompose)
            .transpose()?
            .unwrap_or_default();
        if c.rotation.is_some()
            && parent
                .scale
                .iter()
                .any(|s| (*s - parent.scale[0]).abs() > 0.00001 * parent.scale[0].max(1.))
        {
            return Err("Rotation constraints require a positive uniform composed parent scale to preserve local scale without shear".into());
        }
        if target_has_transform {
            decompose(world_matrix_live(world, &c.target, &empty)?)?;
        }
    }
    if !constraints.is_empty() {
        if world.has_component_type::<engine_core::Body>() {
            for (body_id, _) in world.iter::<engine_core::Body>() {
                if ancestors_live(world, body_id)?
                    .iter()
                    .any(|a| constraints.contains_key(a))
                {
                    return Err(
                        "Transform constraint cannot move an ancestor of a physical body".into(),
                    );
                }
            }
        }
        if !extra_physical.is_empty() {
            for other_id in world.ids() {
                if world.parent(&other_id).is_none() {
                    continue;
                }
                if !ancestors_live(world, &other_id)?
                    .iter()
                    .any(|a| constraints.contains_key(a))
                {
                    continue;
                }
                for &name in &extra_physical {
                    if world.component_json(&other_id, name)?.is_some() {
                        return Err(
                            "Transform constraint cannot move an ancestor of a physical body"
                                .into(),
                        );
                    }
                }
            }
        }
        if world.has_component_type::<crate::Sequence>() {
            for (_, sequence) in world.iter::<crate::Sequence>() {
                for track in &sequence.tracks {
                    if let Some(&c) = constraints.get(track.target.entity_id.as_str())
                        && descriptors.iter().any(|d| {
                            d.component == TRANSFORM
                                && d.property == track.target.property
                                && d.write_paths.iter().any(|p| owns(c, p))
                        })
                    {
                        return Err("Sequence already owns a constrained transform channel".into());
                    }
                }
            }
        }
    }
    if world.has_component_type::<TransformConstraintState>() {
        for (id, _) in world.iter::<TransformConstraintState>() {
            if !constraints.contains_key(id) {
                return Err("Transform constraint state requires its constraint".into());
            }
        }
    }
    Ok(order)
}

fn ancestors_read(world: &engine_core::ReadWorld<'_>, start: &str) -> Result<Vec<String>, String> {
    let mut result = vec![];
    let mut at = Some(start.to_owned());
    while let Some(id) = at {
        if result.len() > engine_model::MAX_ENTITIES || result.iter().any(|p| p == &id) {
            return Err("Constraint hierarchy contains a cycle".into());
        }
        if !world.contains(&id)? {
            break;
        }
        let next = world.parent(&id)?.map(str::to_owned);
        result.push(id);
        at = next;
    }
    Ok(result)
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

fn order_read(
    world: &engine_core::ReadWorld<'_>,
    constraints: &BTreeMap<String, TransformConstraint>,
) -> Result<Vec<String>, String> {
    if constraints.len() > MAX_TRANSFORM_CONSTRAINTS {
        return Err("At most 128 transform constraints per scene".into());
    }
    let mut pending: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, c) in constraints {
        let mut chain = ancestors_read(world, &c.target)?;
        if let Some(parent) = world.parent(id)? {
            chain.extend(ancestors_read(world, parent)?);
        }
        let dependencies = chain
            .into_iter()
            .filter(|p| constraints.contains_key(p))
            .collect::<BTreeSet<_>>();
        pending.insert(id.clone(), dependencies);
    }
    let mut result = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let id = pending
            .iter()
            .find(|(_, deps)| deps.is_empty())
            .map(|(id, _)| id.clone())
            .ok_or("Transform constraint dependency cycle (including hierarchy influence)")?;
        pending.remove(&id);
        for deps in pending.values_mut() {
            deps.remove(&id);
        }
        result.push(id);
    }
    Ok(result)
}

pub(super) fn world_matrix_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    outputs: &BTreeMap<String, Transform>,
) -> Result<Mat4, String> {
    let mut m = Mat4::IDENTITY;
    for ancestor in ancestors_read(world, id)?.into_iter().rev() {
        if let Some(t) = outputs.get(&ancestor) {
            m *= matrix(t);
        } else if let Some(t) = world.get::<Transform>(&ancestor)? {
            m *= matrix(t);
        }
    }
    Ok(m)
}

pub(super) fn world_check_read(
    world: &engine_core::ReadWorld<'_>,
    descriptors: &[SequenceTargetDescriptor],
) -> Result<Vec<String>, String> {
    let mut constraints: BTreeMap<String, TransformConstraint> = BTreeMap::new();
    for (id, c) in world.iter::<TransformConstraint>()? {
        constraints.insert(id.to_owned(), c.clone());
    }
    let order = order_read(world, &constraints)?;
    let extra_physical: Vec<&str> = EXTRA_PHYSICAL
        .iter()
        .copied()
        .filter(|name| world.is_component_registered(name))
        .collect();
    let empty = BTreeMap::new();
    for (id, c) in &constraints {
        validate(c)?;
        let handle = world
            .entity_handle(id)?
            .expect("existing constraint entity");
        if world.get_by_handle::<Transform>(handle)?.is_none()
            || has_physical_read(world, handle, id, &extra_physical)?
            || world.get_by_handle::<crate::Rig>(handle)?.is_some()
            || world.get_by_handle::<crate::Joint>(handle)?.is_some()
        {
            return Err("Transform constraint requires an ordinary nonphysical transform, excluding rigs and joints".into());
        }
        if world
            .get_by_handle::<crate::PathTransform>(handle)?
            .is_some()
            && c.position.is_some()
        {
            return Err("Path transform already owns this translation".into());
        }
        if let Some(clip) = world.get_by_handle::<crate::AnimationClip>(handle)?
            && clip.tracks.iter().any(|t| {
                (c.position.is_some() && t.property == crate::AnimationProperty::Translation)
                    || (c.rotation.is_some() && t.property == crate::AnimationProperty::Rotation)
            })
        {
            return Err("Legacy animation already owns a constrained channel".into());
        }
        let target_has_transform = world.get::<Transform>(&c.target)?.is_some();
        if !target_has_transform
            && world
                .get_by_handle::<TransformConstraintState>(handle)?
                .is_none()
        {
            return Err("New transform constraint requires a live target transform".into());
        }
        decompose(world_matrix_read(world, id, &empty)?)?;
        let parent = world
            .parent_by_handle(handle)?
            .map(|parent| world_matrix_read(world, parent, &empty))
            .transpose()?
            .map(decompose)
            .transpose()?
            .unwrap_or_default();
        if c.rotation.is_some()
            && parent
                .scale
                .iter()
                .any(|s| (*s - parent.scale[0]).abs() > 0.00001 * parent.scale[0].max(1.))
        {
            return Err("Rotation constraints require a positive uniform composed parent scale to preserve local scale without shear".into());
        }
        if target_has_transform {
            decompose(world_matrix_read(world, &c.target, &empty)?)?;
        }
    }
    if !constraints.is_empty() {
        if world.has_component_type::<engine_core::Body>() {
            for (body_id, _) in world.iter::<engine_core::Body>()? {
                if ancestors_read(world, body_id)?
                    .iter()
                    .any(|a| constraints.contains_key(a))
                {
                    return Err(
                        "Transform constraint cannot move an ancestor of a physical body".into(),
                    );
                }
            }
        }
        if !extra_physical.is_empty() {
            for other_id in world.ids()? {
                if world.parent(&other_id)?.is_none() {
                    continue;
                }
                if !ancestors_read(world, &other_id)?
                    .iter()
                    .any(|a| constraints.contains_key(a))
                {
                    continue;
                }
                for &name in &extra_physical {
                    if world.has_component_named(&other_id, name)? {
                        return Err(
                            "Transform constraint cannot move an ancestor of a physical body"
                                .into(),
                        );
                    }
                }
            }
        }
        if world.has_component_type::<crate::Sequence>() {
            for (_, sequence) in world.iter::<crate::Sequence>()? {
                for track in &sequence.tracks {
                    if let Some(c) = constraints.get(track.target.entity_id.as_str())
                        && descriptors.iter().any(|d| {
                            d.component == TRANSFORM
                                && d.property == track.target.property
                                && d.write_paths.iter().any(|p| owns(c, p))
                        })
                    {
                        return Err("Sequence already owns a constrained transform channel".into());
                    }
                }
            }
        }
    }
    if world.has_component_type::<TransformConstraintState>() {
        for (id, _) in world.iter::<TransformConstraintState>()? {
            if !constraints.contains_key(id) {
                return Err("Transform constraint state requires its constraint".into());
            }
        }
    }
    Ok(order)
}
