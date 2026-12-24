//! Ordered, bounded joint orientation constraints, sampled after positional IK.
//! External targets are captured before solving; restored poses replay the same
//! samples rather than consulting a target that may have moved after sampling.
use crate::ik::{Node, Nodes, ancestors, joint_pose, world_nodes};
use crate::{Joint, TwoBoneIk};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, Scene};
use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const JOINT_CONSTRAINT: &str = "engine.joint_constraint@1";
pub const JOINT_CONSTRAINT_STATE: &str = "engine.joint_constraint_state@1";
fn one() -> f32 {
    1.
}
fn yes() -> bool {
    true
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointConstraint {
    pub rig: String,
    pub joint: String,
    #[serde(default)]
    pub order: u16,
    pub kind: JointConstraintKind,
    #[serde(default = "one")]
    pub weight: f32,
    #[serde(default = "yes")]
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum JointConstraintKind {
    /// Minimal world-normal tilt preserving the animated heading.
    AlignNormal { normal: [f32; 3], axis: [f32; 3] },
    /// Rotate a joint-local unit axis toward an external world target point.
    Aim { target: String, axis: [f32; 3] },
    /// Copy the external target's world orientation, converted to joint-local.
    CopyRotation { target: String },
    /// Clamp XYZ Euler angles of inverse(rest.rotation) * local.rotation.
    /// Euler branch is explicit; this is not a swing/twist anatomical solver.
    RotationLimit {
        minimum: [f32; 3],
        maximum: [f32; 3],
    },
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointConstraintState {
    pub sampled: JointConstraint,
    pub sampled_tick: u64,
    pub target_in_rig: [f32; 3],
    pub target_rotation_in_rig: [f32; 4],
    pub input_rotation: [f32; 4],
    pub output_rotation: [f32; 4],
    pub constrained: bool,
}
fn uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.hyphenated().to_string() == id)
}
fn target(kind: &JointConstraintKind) -> Option<&str> {
    match kind {
        JointConstraintKind::Aim { target, .. } | JointConstraintKind::CopyRotation { target } => {
            Some(target)
        }
        _ => None,
    }
}
fn validate(value: &JointConstraint) -> Result<(), String> {
    if !uuid(&value.rig)
        || !uuid(&value.joint)
        || !value.weight.is_finite()
        || !(0. ..=1.).contains(&value.weight)
        || target(&value.kind).is_some_and(|t| !uuid(t))
    {
        return Err("Constraint requires canonical rig/joint/target UUIDs and weight 0..1".into());
    }
    match &value.kind {
        JointConstraintKind::AlignNormal { normal, .. }
            if !Vec3::from_array(*normal).is_finite()
                || (Vec3::from_array(*normal).length_squared() - 1.).abs() > 0.0001 =>
        {
            return Err("Normal must be a finite unit world vector".into());
        }
        JointConstraintKind::Aim { axis, .. } | JointConstraintKind::AlignNormal { axis, .. }
            if !Vec3::from_array(*axis).is_finite()
                || (Vec3::from_array(*axis).length_squared() - 1.).abs() > 0.0001 =>
        {
            return Err("Aim axis must be a finite unit joint-local vector".into());
        }
        JointConstraintKind::RotationLimit { minimum, maximum }
            if minimum.iter().zip(maximum).any(|(a, b)| {
                !a.is_finite()
                    || !b.is_finite()
                    || *a < -std::f32::consts::PI
                    || *b > std::f32::consts::PI
                    || a > b
            }) =>
        {
            return Err(
                "Rotation limits require ordered finite XYZ radians within [-pi,pi]".into(),
            );
        }
        _ => {}
    }
    Ok(())
}
fn valid_rotation(q: [f32; 4]) -> bool {
    let q = Quat::from_array(q);
    q.is_finite() && (q.length_squared() - 1.).abs() <= 0.0001
}
fn validate_state(value: &JointConstraintState) -> Result<(), String> {
    validate(&value.sampled)?;
    if value.sampled_tick > MAX_TICK
        || value
            .target_in_rig
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 100000.)
        || ![
            value.target_rotation_in_rig,
            value.input_rotation,
            value.output_rotation,
        ]
        .into_iter()
        .all(valid_rotation)
    {
        return Err(
            "Constraint state requires bounded targets, tick and normalized rotations".into(),
        );
    }
    if let JointConstraintKind::AlignNormal { normal, .. } = value.sampled.kind
        && value.target_in_rig
            != (Quat::from_array(value.target_rotation_in_rig) * Vec3::from_array(normal))
                .to_array()
    {
        return Err(
            "Normal constraint target disagrees with its sampled inverse rig rotation".into(),
        );
    }
    Ok(())
}
fn bindings(
    nodes: &Nodes,
    constraints: &[(String, JointConstraint)],
    ik: &[TwoBoneIk],
    body: &[crate::FullBodyIk],
) -> Result<(), String> {
    if constraints.len() > 128 {
        return Err("At most 128 joint constraints per scene".into());
    }
    let mut per_rig = BTreeMap::new();
    for (_, c) in constraints {
        validate(c)?;
        *per_rig.entry(&c.rig).or_insert(0usize) += 1;
        if per_rig[&c.rig] > 32
            || !nodes.get(&c.rig).is_some_and(|n| n.rig)
            || !nodes
                .get(&c.joint)
                .and_then(|n| n.joint.as_ref())
                .is_some_and(|j| j.rig == c.rig)
        {
            return Err(
                "Constraint requires a joint of its rig and at most 32 constraints per rig".into(),
            );
        }
        let chain = ancestors(nodes, &c.joint)?;
        let end = chain
            .iter()
            .position(|id| *id == c.rig)
            .ok_or("Constrained joint must descend from rig")?;
        for id in &chain[..end] {
            if !nodes[*id].joint.as_ref().is_some_and(|j| j.rig == c.rig) {
                return Err("Constraint joint ancestors must belong to the same rig".into());
            }
        }
        for id in &chain[end..] {
            if nodes[*id].joint.is_some() {
                return Err("Constraint rig cannot descend from another animated rig".into());
            }
            if let Some(pose) = &nodes[*id].transform {
                crate::ik::uniform(pose)?;
            }
        }
        if let Some(t) = target(&c.kind) {
            if nodes.get(t).and_then(|n| n.transform.as_ref()).is_none()
                || ancestors(nodes, t)?
                    .iter()
                    .any(|id| *id == c.rig || nodes[*id].joint.is_some())
            {
                return Err(
                    "Constraint targets require external non-animated Transform hierarchies".into(),
                );
            }
            for ancestor in ancestors(nodes, t)? {
                if let Some(pose) = &nodes[ancestor].transform {
                    crate::ik::uniform(pose)?;
                }
            }
        }
        // Applying an orientation constraint above the end effector would undo
        // the positional solver and invalidate its reach/error observations.
        for modifier in body.iter().filter(|i| i.rig == c.rig) {
            for effector in &modifier.effectors {
                let tip = effector.chain.last().ok_or("Empty full-body chain")?;
                if ancestors(nodes, tip)?.iter().skip(1).any(|a| *a == c.joint) {
                    return Err("Orientation constraints cannot move ancestors of full-body effectors; tip orientation is supported".into());
                }
            }
        }
        for chain in ik.iter().filter(|i| i.rig == c.rig) {
            if ancestors(nodes, &chain.middle_joint)?.contains(&c.joint.as_str()) {
                return Err("Orientation constraints cannot move an IK root/middle or their ancestors; tip orientation is supported".into());
            }
        }
    }
    Ok(())
}
fn definitions<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<Vec<(String, JointConstraint)>, String> {
    let mut result = Vec::new();
    for id in world.query::<JointConstraint>()? {
        let c = world.get::<JointConstraint>(&id)?.unwrap().clone();
        result.push((id, c));
    }
    if result.is_empty() {
        return Ok(result);
    }
    let mut ik = Vec::new();
    if world.has_component_type::<TwoBoneIk>() {
        for id in world.query::<TwoBoneIk>()? {
            ik.push(world.get::<TwoBoneIk>(&id)?.unwrap().clone());
        }
    }
    let mut body = Vec::new();
    if world.has_component_type::<crate::FullBodyIk>() {
        for id in world.query::<crate::FullBodyIk>()? {
            body.push(world.get::<crate::FullBodyIk>(&id)?.unwrap().clone());
        }
    }
    bindings(&world_nodes(world)?, &result, &ik, &body)?;
    result.sort_by(|a, b| (a.1.order, &a.0).cmp(&(b.1.order, &b.0)));
    Ok(result)
}
fn solve(
    nodes: &Nodes,
    poses: &mut BTreeMap<String, Transform>,
    mut state: JointConstraintState,
) -> Result<JointConstraintState, String> {
    let c = &state.sampled;
    let current = joint_pose(nodes, poses, &c.joint, &c.rig)?;
    let name = &nodes[&c.joint].joint.as_ref().unwrap().name;
    let original = poses[name].clone();
    state.input_rotation = original.rotation;
    let parent_rotation = if nodes[&c.joint].parent.as_deref() == Some(&c.rig) {
        Quat::IDENTITY
    } else {
        joint_pose(
            nodes,
            poses,
            nodes[&c.joint]
                .parent
                .as_deref()
                .ok_or("Joint has no parent")?,
            &c.rig,
        )?
        .rotation
    };
    let rotation = match &c.kind {
        JointConstraintKind::AlignNormal { axis, .. } => (parent_rotation.inverse()
            * crate::ik::rotation_between(
                current.rotation * Vec3::from_array(*axis),
                Vec3::from_array(state.target_in_rig),
            )
            * current.rotation)
            .normalize(),
        JointConstraintKind::Aim { axis, .. } => {
            let delta = Vec3::from_array(state.target_in_rig) - current.position;
            if delta.length_squared() < 1e-12 {
                Quat::from_array(original.rotation)
            } else {
                (parent_rotation.inverse()
                    * crate::ik::rotation_between(
                        current.rotation * Vec3::from_array(*axis),
                        delta,
                    )
                    * current.rotation)
                    .normalize()
            }
        }
        JointConstraintKind::CopyRotation { .. } => {
            (parent_rotation.inverse() * Quat::from_array(state.target_rotation_in_rig)).normalize()
        }
        JointConstraintKind::RotationLimit { minimum, maximum } => {
            let rest = Quat::from_array(nodes[&c.joint].joint.as_ref().unwrap().rest.rotation);
            let q = (rest.inverse() * Quat::from_array(original.rotation)).normalize();
            let (x, y, z) = q.to_euler(EulerRot::XYZ);
            let e = [x, y, z];
            let limited: [f32; 3] = std::array::from_fn(|i| e[i].clamp(minimum[i], maximum[i]));
            if e == limited {
                Quat::from_array(original.rotation)
            } else {
                (rest * Quat::from_euler(EulerRot::XYZ, limited[0], limited[1], limited[2]))
                    .normalize()
            }
        }
    };
    let mut solved = original.clone();
    solved.rotation = rotation.to_array();
    let output = if c.enabled && c.weight > 0. {
        crate::rig::blend_pose(&original, &solved, c.weight)
    } else {
        original.clone()
    };
    crate::rig::validate_pose(&output)?;
    state.output_rotation = output.rotation;
    state.constrained = original.rotation != output.rotation;
    poses.insert(name.clone(), output);
    validate_state(&state)?;
    Ok(state)
}
pub(crate) fn prepare<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
    tier_override: Option<crate::AnimationLodTier>,
) -> Result<Vec<(String, JointConstraintState)>, String> {
    if crate::animation_lod::secondary_solvers_disabled_with_tier(world, rig, tier_override)? {
        return Ok(Vec::new());
    }
    let definitions = definitions(world)?;
    if !definitions.iter().any(|(_, c)| c.rig == rig) {
        return Ok(Vec::new());
    }
    let nodes = world_nodes(world)?;
    let inverse = world.world_matrix(rig)?.inverse();
    let (_, rig_rotation, _) = inverse.to_scale_rotation_translation();
    let mut inputs = Vec::new();
    for (id, c) in definitions.into_iter().filter(|(_, c)| c.rig == rig) {
        let (point, rotation) = if let Some(t) = target(&c.kind) {
            let matrix = world.world_matrix(t)?;
            let (_, rotation, _) = matrix.to_scale_rotation_translation();
            (
                inverse
                    .transform_point3(matrix.transform_point3(Vec3::ZERO))
                    .to_array(),
                (rig_rotation * rotation).normalize().to_array(),
            )
        } else if let JointConstraintKind::AlignNormal { normal, .. } = c.kind {
            let rotation = rig_rotation.normalize();
            (
                (rotation * Vec3::from_array(normal)).to_array(),
                rotation.to_array(),
            )
        } else {
            ([0.; 3], Quat::IDENTITY.to_array())
        };
        inputs.push((
            id,
            JointConstraintState {
                sampled: c,
                sampled_tick: world.tick(),
                target_in_rig: point,
                target_rotation_in_rig: rotation,
                input_rotation: Quat::IDENTITY.to_array(),
                output_rotation: Quat::IDENTITY.to_array(),
                constrained: false,
            },
        ));
    }
    inputs
        .into_iter()
        .map(|(id, state)| Ok((id, solve(&nodes, poses, state)?)))
        .collect()
}
pub(crate) fn replay<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<(), String> {
    if crate::animation_lod::secondary_solvers_disabled(world, rig)? {
        return Ok(());
    }
    let definitions = definitions(world)?;
    if !definitions.iter().any(|(_, c)| c.rig == rig) {
        return Ok(());
    }
    let nodes = world_nodes(world)?;
    for (id, c) in definitions.into_iter().filter(|(_, c)| c.rig == rig) {
        let Some(state) = world.get::<JointConstraintState>(&id)? else {
            continue;
        };
        validate_state(state)?;
        // Order, references and variant define structure. Live weights/limits
        // and external target values may validly remain pending while paused.
        if state.sampled.rig != c.rig
            || state.sampled.joint != c.joint
            || state.sampled.order != c.order
            || target(&state.sampled.kind) != target(&c.kind)
            || std::mem::discriminant(&state.sampled.kind) != std::mem::discriminant(&c.kind)
            || state.sampled_tick > world.tick()
        {
            return Err("Constraint sampled structure is stale".into());
        }
        if solve(&nodes, poses, state.clone())? != *state {
            return Err("Constraint observation disagrees with reconstructed pose".into());
        }
    }
    Ok(())
}
pub(crate) fn owns_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
) -> Result<bool, String> {
    if !world.has_component_type::<JointConstraint>() {
        return Ok(false);
    }
    let mut found = false;
    world.for_each::<JointConstraint>(|_, c| {
        if c.rig == rig {
            found = true;
        }
    })?;
    Ok(found)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<JointConstraint>() {
        definitions(world)?;
    }
    if world.has_component_type::<JointConstraintState>() {
        for (view, _) in world.iter_views_with::<JointConstraintState>() {
            let definition = view
                .get::<JointConstraint>()
                .ok_or("Orphan joint constraint state")?;
            if world.get::<crate::RigState>(&definition.rig).is_none()
                && world
                    .get::<crate::AnimationBlendState>(&definition.rig)
                    .is_none()
            {
                return Err(
                    "Joint constraint output requires initialized base animation state".into(),
                );
            }
        }
    }
    Ok(())
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    if !scene
        .entities
        .values()
        .any(|e| e.components.contains_key(JOINT_CONSTRAINT))
    {
        return Vec::new();
    }
    let read = || -> Result<(), String> {
        let mut nodes = Nodes::new();
        let mut constraints = Vec::new();
        let mut ik = Vec::new();
        let mut body = Vec::new();
        for (id, e) in &scene.entities {
            let decode = |key: &str| e.components.get(key).cloned();
            if let Some(value) = decode(JOINT_CONSTRAINT) {
                constraints.push((
                    id.clone(),
                    serde_json::from_value(value).map_err(|e| e.to_string())?,
                ));
            }
            if let Some(value) = decode(crate::FULL_BODY_IK) {
                body.push(serde_json::from_value(value).map_err(|e| e.to_string())?);
            }
            if let Some(value) = decode(crate::TWO_BONE_IK) {
                ik.push(serde_json::from_value(value).map_err(|e| e.to_string())?);
            }
            nodes.insert(
                id.clone(),
                Node {
                    parent: e.parent.clone(),
                    joint: decode(crate::JOINT)
                        .map(serde_json::from_value::<Joint>)
                        .transpose()
                        .map_err(|e| e.to_string())?,
                    transform: decode("engine.transform3d@1")
                        .map(serde_json::from_value::<Transform>)
                        .transpose()
                        .map_err(|e| e.to_string())?,
                    rig: e.components.contains_key(crate::RIG),
                },
            );
        }
        bindings(&nodes, &constraints, &ik, &body)
    };
    read()
        .err()
        .map(|e| vec![Diagnostic::new("joint_constraint_mapping", "/entities", e)])
        .unwrap_or_default()
}
fn constraint_runtime_eligible(c: &JointConstraint) -> bool {
    crate::wire_f32(c.weight)
        && match &c.kind {
            JointConstraintKind::AlignNormal { normal, axis } => {
                normal.iter().chain(axis).all(|&v| crate::wire_f32(v))
            }
            JointConstraintKind::Aim { axis, .. } => axis.iter().all(|&v| crate::wire_f32(v)),
            JointConstraintKind::CopyRotation { .. } => true,
            JointConstraintKind::RotationLimit { minimum, maximum } => {
                minimum.iter().chain(maximum).all(|&v| crate::wire_f32(v))
            }
        }
}

fn constraint_state_runtime_eligible(s: &JointConstraintState) -> bool {
    constraint_runtime_eligible(&s.sampled)
        && crate::wire_u64(s.sampled_tick)
        && s.target_in_rig.iter().all(|&v| crate::wire_f32(v))
        && s.target_rotation_in_rig.iter().all(|&v| crate::wire_f32(v))
        && s.input_rotation.iter().all(|&v| crate::wire_f32(v))
        && s.output_rotation.iter().all(|&v| crate::wire_f32(v))
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<JointConstraint>(JOINT_CONSTRAINT,json!({
        "entity_references":["/rig","/joint","/kind/target"],
        "description":"Post-IK joint orientation constraints in (order, UUID) order. Aim unit axis, copy external orientation, or rest-relative XYZ Euler limits. External nonanimated targets; cannot move IK chain roots/middles/ancestors. Max 128 per scene,32 per rig.",
        "fields":{"rig":"UUID","joint":"UUID","order":"u16, stable sorting key","kind":{"tag":"kind","variants":{"align_normal":{"normal":"unit world vector","axis":"unit local axis; shortest tilt preserves heading"},"aim":{"target":"UUID","axis":"unit local vector"},"copy_rotation":{"target":"UUID"},"rotation_limit":{"minimum":"XYZ radians [-pi,pi]","maximum":"XYZ radians [-pi,pi]"}}},"weight":"0..1, default1","enabled":"bool, defaulttrue"}
    }),validate)?;
    builder.register_component::<JointConstraintState>(JOINT_CONSTRAINT_STATE,json!({"scope":"runtime","requires":[JOINT_CONSTRAINT],"description":"Captured external targets and reconstructed input/output local rotations; exact replay validates solved poses."}),validate_state)?;
    builder.enable_runtime_component_validation::<JointConstraint>(
        JOINT_CONSTRAINT,
        constraint_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<JointConstraint>(JOINT_CONSTRAINT)?;
    builder.enable_runtime_component_validation::<JointConstraintState>(
        JOINT_CONSTRAINT_STATE,
        constraint_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<JointConstraintState>(JOINT_CONSTRAINT_STATE)?;
    let registry = builder.model_registry_mut();
    registry.register_scene_validator("engine.joint_constraint.scene@1", validate_scene)?;
    registry.declare_builtin_scene_validator_watch(
        "engine.joint_constraint.scene@1",
        &[
            JOINT_CONSTRAINT,
            crate::TWO_BONE_IK,
            crate::FULL_BODY_IK,
            crate::JOINT,
            engine_model::TRANSFORM,
        ],
        &[],
        true,
        true,
    )
}
