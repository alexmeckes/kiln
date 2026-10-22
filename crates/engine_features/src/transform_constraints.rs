//! Bounded ordinary-entity transform ownership with captured, replayable samples.
//! Dependencies include the complete owner-parent and target ancestor chains.
use crate::sequence_targets::{SequenceTargetDescriptor, SequenceTargetRegistry};
use engine_core::deferred_commands::EntityLifetime;
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, TickContext, Transform};
use engine_model::{Diagnostic, Scene};
use glam::{Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const TRANSFORM_CONSTRAINT: &str = "engine.transform_constraint@1";
pub const TRANSFORM_CONSTRAINT_STATE: &str = "engine.transform_constraint_state@1";
pub const MAX_TRANSFORM_CONSTRAINTS: usize = 128;
const TRANSFORM: &str = "engine.transform3d@1";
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
fn one() -> f32 {
    1.
}
fn yes() -> bool {
    true
}
fn identity_rotation() -> [f32; 4] {
    [0., 0., 0., 1.]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyPosition {
    /// Offset in world meters, independent of target rotation and scale.
    #[serde(default)]
    pub offset: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransformConstraintRotation {
    /// Maps an orthonormal local forward/up frame to target direction/world up.
    Aim {
        local_forward: [f32; 3],
        local_up: [f32; 3],
        world_up: [f32; 3],
    },
    /// Target world orientation multiplied by an explicit local quaternion offset.
    Copy {
        #[serde(default = "identity_rotation")]
        offset: [f32; 4],
    },
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformConstraint {
    pub target: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "one")]
    pub weight: f32,
    #[serde(default)]
    pub position: Option<CopyPosition>,
    #[serde(default)]
    pub rotation: Option<TransformConstraintRotation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransformConstraintStatus {
    Ready,
    SourceChanged,
    TargetExpired,
    DegenerateAim,
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformConstraintState {
    pub owner: EntityLifetime,
    pub target: EntityLifetime,
    /// All configuration is pinned until explicit reset, including enabled/weight.
    pub sampled: TransformConstraint,
    pub sampled_tick: u64,
    pub input_local: Transform,
    pub owner_world: Transform,
    pub parent_world: Transform,
    pub target_world: Transform,
    pub output_local: Transform,
    /// False at initialization/reset; these operations never move the owner.
    pub applied: bool,
    pub status: TransformConstraintStatus,
}

fn uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.hyphenated().to_string() == id)
}
fn unit(v: [f32; 3]) -> bool {
    let v = Vec3::from_array(v);
    v.is_finite() && (v.length_squared() - 1.).abs() <= 0.0001
}
fn rotation(q: [f32; 4]) -> bool {
    let q = Quat::from_array(q);
    q.is_finite() && (q.length_squared() - 1.).abs() <= 0.0001
}
fn validate(c: &TransformConstraint) -> Result<(), String> {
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
    match &c.rotation {
        Some(TransformConstraintRotation::Aim {
            local_forward,
            local_up,
            world_up,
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
        Some(TransformConstraintRotation::Copy { offset }) if !rotation(*offset) => {
            Err("Copy rotation offset must be a normalized XYZW quaternion".into())
        }
        _ => Ok(()),
    }
}
fn matrix(t: &Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(t.scale),
        Quat::from_array(t.rotation),
        Vec3::from_array(t.translation),
    )
}
fn near_matrix(a: Mat4, b: Mat4) -> bool {
    a.to_cols_array()
        .iter()
        .zip(b.to_cols_array())
        .all(|(a, b)| (*a - b).abs() <= 0.00002 * (1. + a.abs()))
}
fn bounded(t: &Transform, local: bool) -> Result<(), String> {
    if t.translation
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100000.)
        || !rotation(t.rotation)
        || t.scale
            .iter()
            .any(|v| !v.is_finite() || *v < 0.001 || *v > if local { 1000. } else { 100000. })
    {
        return Err("Constraint frames require bounded finite translation, normalized rotation and positive nonsingular scale".into());
    }
    Ok(())
}
fn decompose(m: Mat4) -> Result<Transform, String> {
    let (s, r, t) = m.to_scale_rotation_translation();
    let pose = Transform {
        translation: t.to_array(),
        rotation: r.to_array(),
        scale: s.to_array(),
    };
    bounded(&pose, false)?;
    if !m.is_finite() || !near_matrix(m, matrix(&pose)) {
        return Err(
            "Transform constraint requires representable world/local TRS without shear".into(),
        );
    }
    Ok(pose)
}

/// Solve only captured frames. Used identically by sampling and restore validation.
fn solve(s: &TransformConstraintState) -> Result<(Transform, bool), String> {
    let c = &s.sampled;
    if !c.enabled || c.weight == 0. {
        return Ok((s.input_local.clone(), false));
    }
    let mut desired = s.owner_world.clone();
    if let Some(p) = &c.position {
        let target = Vec3::from_array(s.target_world.translation) + Vec3::from_array(p.offset);
        desired.translation = Vec3::from_array(s.owner_world.translation)
            .lerp(target, c.weight)
            .to_array();
    }
    let mut degenerate = false;
    if let Some(kind) = &c.rotation {
        let current = Quat::from_array(s.owner_world.rotation);
        let target = match kind {
            TransformConstraintRotation::Copy { offset } => Some(
                (Quat::from_array(s.target_world.rotation) * Quat::from_array(*offset)).normalize(),
            ),
            TransformConstraintRotation::Aim {
                local_forward,
                local_up,
                world_up,
            } => {
                let direction = Vec3::from_array(s.target_world.translation)
                    - Vec3::from_array(desired.translation);
                let up = Vec3::from_array(*world_up);
                if direction.length_squared() <= 1e-12
                    || direction.normalize().cross(up).length_squared() <= 1e-10
                {
                    degenerate = true;
                    None
                } else {
                    let forward = direction.normalize();
                    let side = forward.cross(up).normalize();
                    let up = side.cross(forward).normalize();
                    let lf = Vec3::from_array(*local_forward);
                    let lu = Vec3::from_array(*local_up);
                    let local = Mat3::from_cols(lf, lu, lf.cross(lu));
                    let world = Mat3::from_cols(forward, up, forward.cross(up));
                    Some(Quat::from_mat3(&(world * local.transpose())).normalize())
                }
            }
        };
        if let Some(target) = target {
            desired.rotation = if c.weight == 1. {
                target
            } else {
                current.slerp(target, c.weight).normalize()
            }
            .to_array();
        }
    }
    bounded(&desired, false)?;
    let parent = matrix(&s.parent_world);
    let local = parent.inverse() * matrix(&desired);
    let decomposed = decompose(local)?;
    // Preserve the exact authored/local scale. Also preserve unowned channels
    // exactly instead of accumulating matrix decomposition round-off each tick.
    let mut output = s.input_local.clone();
    if c.position.is_some() {
        output.translation = decomposed.translation;
    }
    if c.rotation.is_some() && !degenerate {
        output.rotation = decomposed.rotation;
    }
    bounded(&output, true)?;
    if !near_matrix(parent * matrix(&output), matrix(&desired)) {
        return Err(
            "Constraint output cannot preserve local scale and unowned channels without shear"
                .into(),
        );
    }
    Ok((output, degenerate))
}

fn validate_state(s: &TransformConstraintState) -> Result<(), String> {
    validate(&s.sampled)?;
    for pin in [&s.owner, &s.target] {
        if !uuid(&pin.entity_id) || pin.generation > MAX_TICK {
            return Err("Transform constraint state requires valid incarnation pins".into());
        }
    }
    if s.target.entity_id != s.sampled.target || s.sampled_tick > MAX_TICK {
        return Err("Constraint sampled target or tick differs from its binding".into());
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
        let (output, degenerate) = solve(s)?;
        if output != s.output_local
            || (!matches!(
                s.status,
                TransformConstraintStatus::SourceChanged | TransformConstraintStatus::TargetExpired
            ) && degenerate != (s.status == TransformConstraintStatus::DegenerateAim))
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
        a.is_empty() || a == b || a.starts_with(&format!("{b}/"))
    }
    (c.position.is_some() && overlap(path, "/translation"))
        || (c.rotation.is_some() && overlap(path, "/rotation"))
}
fn ancestors(scene: &Scene, start: &str) -> Result<Vec<String>, String> {
    let mut result = vec![];
    let mut at = Some(start);
    while let Some(id) = at {
        if result.len() > scene.entities.len() || result.iter().any(|p| p == id) {
            return Err("Constraint hierarchy contains a cycle".into());
        }
        let Some(entity) = scene.entities.get(id) else {
            break;
        };
        result.push(id.into());
        at = entity.parent.as_deref();
    }
    Ok(result)
}
fn definitions(scene: &Scene) -> Result<BTreeMap<String, TransformConstraint>, String> {
    scene
        .entities
        .iter()
        .filter_map(|(id, e)| e.components.get(TRANSFORM_CONSTRAINT).map(|v| (id, v)))
        .map(|(id, v)| {
            serde_json::from_value(v.clone())
                .map(|c| (id.clone(), c))
                .map_err(|_| "Invalid transform constraint".into())
        })
        .collect()
}
fn order(
    scene: &Scene,
    constraints: &BTreeMap<String, TransformConstraint>,
) -> Result<Vec<String>, String> {
    if constraints.len() > MAX_TRANSFORM_CONSTRAINTS {
        return Err("At most 128 transform constraints per scene".into());
    }
    let mut pending = BTreeMap::new();
    for (id, c) in constraints {
        let mut chain = ancestors(scene, &c.target)?;
        if let Some(parent) = &scene.entities[id].parent {
            chain.extend(ancestors(scene, parent)?);
        }
        let dependencies = chain
            .into_iter()
            .filter(|p| constraints.contains_key(p))
            .collect::<BTreeSet<_>>();
        pending.insert(id.clone(), dependencies);
    }
    let mut result = vec![];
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
fn scene_check(
    scene: &Scene,
    descriptors: &[SequenceTargetDescriptor],
) -> Result<Vec<String>, String> {
    let constraints = definitions(scene)?;
    let order = order(scene, &constraints)?;
    for (id, c) in &constraints {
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
        let empty = BTreeMap::new();
        decompose(world_matrix(scene, id, &empty)?)?;
        let parent = entity
            .parent
            .as_ref()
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
        for (other_id, other) in &scene.entities {
            if PHYSICAL.iter().any(|k| other.components.contains_key(*k))
                && ancestors(scene, other_id)?.contains(id)
            {
                return Err(
                    "Transform constraint cannot move an ancestor of a physical body".into(),
                );
            }
            if other
                .components
                .get(crate::SEQUENCE)
                .and_then(|s| s["tracks"].as_array())
                .is_some_and(|tracks| {
                    tracks.iter().any(|track| {
                        let target = &track["target"];
                        target["entity_id"].as_str() == Some(id.as_str())
                            && descriptors.iter().any(|d| {
                                d.component == TRANSFORM
                                    && Some(d.property.as_str()) == target["property"].as_str()
                                    && d.write_paths.iter().any(|p| owns(c, p))
                            })
                    })
                })
            {
                return Err("Sequence already owns a constrained transform channel".into());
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

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TransformConstraint>(TRANSFORM_CONSTRAINT,json!({
        "requires":[TRANSFORM],"entity_references":["/target"],
        "retain_entity_references_on_delete":true,
        "description":"Ordinary nonphysical entity world-space copy position and/or aim/copy rotation. Owns declared channels even disabled/weight zero; preserves local scale. All config edits require explicit reset. Topological complete staged sampling after movement/animation, before cameras/trails. Target incarnation expiry latches; never silently rebinds. No expression graph or physical movement.",
        "limits":{"constraints":MAX_TRANSFORM_CONSTRAINTS},
        "fields":{"target":{"type":"string","format":"uuid"},"enabled":{"type":"boolean","default":true},"weight":{"type":"number","minimum":0,"maximum":1,"default":1},"position":"optional {offset:world meters [x,y,z],default zero}","rotation":"optional {kind:aim,local_forward:unit xyz,local_up:orthogonal unit xyz,world_up:unit xyz} or {kind:copy,offset:normalized XYZW default identity}; at least one channel"}
    }),validate)?;
    builder.register_component::<TransformConstraintState>(TRANSFORM_CONSTRAINT_STATE,json!({
        "scope":"runtime","requires":[TRANSFORM_CONSTRAINT,TRANSFORM],
        "description":"Historical owner/target incarnation pins, immutable source config and captured local/world input frames, exact local output, sampled tick/status. Replay validates captures without resampling live transforms or rewriting later edits. Initial/reset state is unapplied.",
        "fields":{"owner":"entity lifetime","target":"entity lifetime","sampled":"TransformConstraint","sampled_tick":"tick","input_local":"Transform","owner_world":"Transform","parent_world":"Transform","target_world":"Transform","output_local":"Transform","applied":"boolean","status":{"enum":["ready","source_changed","target_expired","degenerate_aim"]}}
    }),validate_state)?;
    let descriptors = builder
        .extension::<SequenceTargetRegistry>()
        .ok_or("Register sequence targets before constraints")?
        .descriptors();
    builder.model_registry_mut().register_scene_validator(
        "engine.transform_constraints.scene@1",
        move |scene| {
            scene_check(scene, &descriptors)
                .err()
                .map(|e| Diagnostic::new("transform_constraint_authority", "/entities", e))
                .into_iter()
                .collect()
        },
    )?;
    Ok(())
}

fn scene_order(world: &EngineWorld) -> Result<(Scene, Vec<String>), String> {
    let scene = world.scene()?;
    let descriptors = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing sequence target registry")?
        .descriptors();
    let order = scene_check(&scene, &descriptors)?;
    Ok((scene, order))
}
fn world_matrix(
    scene: &Scene,
    id: &str,
    outputs: &BTreeMap<String, Transform>,
) -> Result<Mat4, String> {
    let mut m = Mat4::IDENTITY;
    for ancestor in ancestors(scene, id)?.iter().rev() {
        if let Some(t) = outputs.get(ancestor) {
            m *= matrix(t);
        } else if let Some(v) = scene.entities[ancestor].components.get(TRANSFORM) {
            let t: Transform = serde_json::from_value(v.clone())
                .map_err(|_| "Invalid transform in constraint hierarchy")?;
            m *= matrix(&t);
        }
    }
    Ok(m)
}
fn new_state(world: &EngineWorld, id: &str) -> Result<TransformConstraintState, String> {
    let c = world
        .get::<TransformConstraint>(id)
        .ok_or("Missing transform constraint")?
        .clone();
    validate(&c)?;
    let scene = world.scene()?;
    let parent_world = scene.entities[id]
        .parent
        .as_ref()
        .map(|p| world.world_matrix(p))
        .transpose()?
        .map(decompose)
        .transpose()?
        .unwrap_or_default();
    let input_local = world
        .get::<Transform>(id)
        .ok_or("Constraint requires local transform")?
        .clone();
    let state = TransformConstraintState {
        owner: world
            .entity_lifetime(id)
            .ok_or("Missing constraint owner")?,
        target: world
            .entity_lifetime(&c.target)
            .filter(|_| world.get::<Transform>(&c.target).is_some())
            .ok_or("Constraint reset requires live target transform")?,
        sampled_tick: world.tick(),
        owner_world: decompose(world.world_matrix(id)?)?,
        target_world: decompose(world.world_matrix(&c.target)?)?,
        sampled: c,
        input_local: input_local.clone(),
        parent_world,
        output_local: input_local,
        applied: false,
        status: TransformConstraintStatus::Ready,
    };
    validate_state(&state)?;
    Ok(state)
}
/// Explicitly adopts current configuration and target incarnation without moving.
/// Call before features.transform_constraints; failed reset preserves prior state.
pub fn reset_transform_constraint(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    scene_order(world)?;
    crate::runtime_tweens::validate_target_authority(world)?;
    let state = new_state(world, id)?;
    world.insert(id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if world.query::<TransformConstraint>().is_empty() {
        return Ok(());
    }
    scene_order(world)?;
    crate::runtime_tweens::validate_target_authority(world)?;
    let states: Result<Vec<_>, String> = world
        .query::<TransformConstraint>()
        .into_iter()
        .filter(|id| world.get::<TransformConstraintState>(id).is_none())
        .map(|id| new_state(world, &id).map(|s| (id, s)))
        .collect();
    for (id, s) in states? {
        world.insert(&id, s)?;
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if ctx.dt <= 0. || world.query::<TransformConstraint>().is_empty() {
        return Ok(());
    }
    let (scene, order) = scene_order(world)?;
    crate::runtime_tweens::validate_target_authority(world)?;
    let mut outputs = BTreeMap::new();
    let mut states = vec![];
    for id in order {
        if !world.is_entity_active(&id) {
            continue;
        }
        let c = world.get::<TransformConstraint>(&id).unwrap();
        let mut s = world
            .get::<TransformConstraintState>(&id)
            .cloned()
            .map(Ok)
            .unwrap_or_else(|| new_state(world, &id))?;
        if world.entity_lifetime(&id).as_ref() != Some(&s.owner) {
            return Err("Constraint owner incarnation differs".into());
        }
        if matches!(
            s.status,
            TransformConstraintStatus::SourceChanged | TransformConstraintStatus::TargetExpired
        ) {
            continue;
        }
        if *c != s.sampled {
            s.status = TransformConstraintStatus::SourceChanged;
        } else if world.entity_lifetime(&s.target.entity_id).as_ref() != Some(&s.target)
            || world.get::<Transform>(&s.target.entity_id).is_none()
        {
            s.status = TransformConstraintStatus::TargetExpired;
        } else if c.enabled && c.weight > 0. {
            s.input_local = world
                .get::<Transform>(&id)
                .ok_or("Missing constraint transform")?
                .clone();
            s.parent_world = scene.entities[&id]
                .parent
                .as_ref()
                .map(|p| world_matrix(&scene, p, &outputs))
                .transpose()?
                .map(decompose)
                .transpose()?
                .unwrap_or_default();
            s.owner_world = decompose(matrix(&s.parent_world) * matrix(&s.input_local))?;
            s.target_world = decompose(world_matrix(&scene, &c.target, &outputs)?)?;
            s.sampled_tick = ctx.tick;
            let (output, degenerate) = solve(&s)?;
            s.output_local = output.clone();
            s.applied = true;
            s.status = if degenerate {
                TransformConstraintStatus::DegenerateAim
            } else {
                TransformConstraintStatus::Ready
            };
            outputs.insert(id.clone(), output);
        }
        validate_state(&s)?;
        states.push((id, s));
    }
    // All dependency reads, authority, frame bounds and outputs succeeded before
    // any write. These typed replacements cannot fail after this preflight.
    for (id, output) in outputs {
        *world.get_mut::<Transform>(&id).unwrap() = output;
    }
    for (id, s) in states {
        world.insert(&id, s)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if world.query::<TransformConstraint>().is_empty()
        && world.query::<TransformConstraintState>().is_empty()
    {
        return Ok(());
    }
    scene_order(world)?;
    for id in world.query::<TransformConstraint>() {
        let s = world
            .get::<TransformConstraintState>(&id)
            .ok_or("Constraint missing saved state; restore cannot initialize it")?;
        validate_state(s)?;
        world.validate_entity_lifetime_history(&s.owner)?;
        world.validate_entity_lifetime_history(&s.target)?;
        if world.entity_lifetime(&id).as_ref() != Some(&s.owner) || s.sampled_tick > world.tick() {
            return Err("Constraint saved owner or sampled tick differs".into());
        }
    }
    Ok(())
}
