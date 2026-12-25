//! Bounded analytic two-bone IK layered over a reconstructed animation pose.
//! Sampled target inputs are checkpoint state; live targets may change afterward.
use crate::{Joint, Rig};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const TWO_BONE_IK: &str = "engine.two_bone_ik@1";
pub const TWO_BONE_IK_STATE: &str = "engine.two_bone_ik_state@1";
const MAX_MODIFIERS: usize = 32;
const MAX_PER_RIG: usize = 8;
const MIN_LENGTH: f32 = 0.0001;
fn one() -> f32 {
    1.
}
fn enabled() -> bool {
    true
}

/// UUID-addressed direct root→middle→tip chain. Only root/middle rotations change.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwoBoneIk {
    pub rig: String,
    pub root_joint: String,
    pub middle_joint: String,
    pub tip_joint: String,
    pub target: String,
    pub pole: String,
    #[serde(default = "one")]
    pub weight: f32,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
/// Observation from the last sample. Replayed from base animation and these inputs
/// during restore; no cached solved pose is trusted as a replacement for validation.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwoBoneIkState {
    pub sampled: TwoBoneIk,
    pub sampled_tick: u64,
    pub target_in_rig: [f32; 3],
    pub pole_in_rig: [f32; 3],
    pub tip_in_rig: [f32; 3],
    pub error: f32,
    pub clamped: bool,
    pub singular: bool,
}
fn valid_uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id)
}
fn validate_definition(definition: &TwoBoneIk) -> Result<(), String> {
    if [
        &definition.rig,
        &definition.root_joint,
        &definition.middle_joint,
        &definition.tip_joint,
        &definition.target,
        &definition.pole,
    ]
    .iter()
    .any(|id| !valid_uuid(id))
        || !definition.weight.is_finite()
        || !(0. ..=1.).contains(&definition.weight)
        || BTreeSet::from([
            &definition.root_joint,
            &definition.middle_joint,
            &definition.tip_joint,
        ])
        .len()
            != 3
    {
        return Err(
            "Two-bone IK requires canonical UUID references, three distinct joints and weight 0..1"
                .into(),
        );
    }
    Ok(())
}
fn bounded_point(point: [f32; 3]) -> bool {
    point.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
fn validate_state(state: &TwoBoneIkState) -> Result<(), String> {
    validate_definition(&state.sampled)?;
    if state.sampled_tick > MAX_TICK
        || !bounded_point(state.target_in_rig)
        || !bounded_point(state.pole_in_rig)
        || !bounded_point(state.tip_in_rig)
        || !state.error.is_finite()
        || !(0. ..=400000.).contains(&state.error)
    {
        return Err(
            "IK observations require bounded finite rig-space points/error and sample tick".into(),
        );
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Node {
    pub(crate) parent: Option<String>,
    pub(crate) joint: Option<Joint>,
    pub(crate) transform: Option<Transform>,
    pub(crate) rig: bool,
}
pub(crate) type Nodes = BTreeMap<String, Node>;
pub(crate) fn world_nodes_for<'a, W: crate::world_read::AnimWorldRead>(
    world: &W,
    seeds: impl IntoIterator<Item = &'a str>,
) -> Result<Nodes, String> {
    let mut nodes = Nodes::new();
    for seed in seeds {
        let mut current = Some(seed);
        let mut steps = 0usize;
        while let Some(id) = current {
            if nodes.contains_key(id) || steps > 257 {
                break;
            }
            if !world.contains(id)? {
                break;
            }
            let parent = world.parent(id)?;
            let node = Node {
                parent: parent.map(str::to_owned),
                joint: world.get::<Joint>(id)?.cloned(),
                transform: world.get::<Transform>(id)?.cloned(),
                rig: world.get::<Rig>(id)?.is_some(),
            };
            nodes.insert(id.to_owned(), node);
            current = parent;
            steps += 1;
        }
    }
    Ok(nodes)
}
pub(crate) fn world_nodes<W: crate::world_read::AnimWorldRead>(world: &W) -> Result<Nodes, String> {
    let mut nodes = Nodes::new();
    for id in world.ids()? {
        let node = Node {
            parent: world.parent(&id)?.map(str::to_owned),
            joint: world.get::<Joint>(&id)?.cloned(),
            transform: world.get::<Transform>(&id)?.cloned(),
            rig: world.get::<Rig>(&id)?.is_some(),
        };
        nodes.insert(id, node);
    }
    Ok(nodes)
}
pub(crate) fn ancestors<'a>(nodes: &'a Nodes, id: &'a str) -> Result<Vec<&'a str>, String> {
    let mut current = Some(id);
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    while let Some(id) = current {
        if !seen.insert(id) || result.len() > 256 {
            return Err("IK hierarchy is cyclic or exceeds 256 ancestors".into());
        }
        result.push(id);
        current = nodes
            .get(id)
            .ok_or("IK references a missing entity")?
            .parent
            .as_deref();
    }
    Ok(result)
}
pub(crate) fn uniform(pose: &Transform) -> Result<(), String> {
    crate::rig::validate_pose(pose)?;
    if pose.scale[0] != pose.scale[1] || pose.scale[0] != pose.scale[2] {
        return Err(
            "IK requires positive uniform scale on the sampled chain and its ancestors".into(),
        );
    }
    Ok(())
}
fn validate_bindings(nodes: &Nodes, definitions: &[(String, TwoBoneIk)]) -> Result<(), String> {
    if definitions.len() > MAX_MODIFIERS {
        return Err("At most 32 IK modifiers per scene".into());
    }
    let mut per_rig: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, d) in definitions {
        validate_definition(d)?;
        let count = per_rig.entry(&d.rig).or_default();
        *count += 1;
        if *count > MAX_PER_RIG {
            return Err("At most 8 IK modifiers per rig".into());
        }
        if !nodes.get(&d.rig).is_some_and(|n| n.rig) {
            return Err("IK owner must reference a Rig".into());
        }
        for id in [&d.root_joint, &d.middle_joint, &d.tip_joint] {
            if !nodes
                .get(id)
                .and_then(|n| n.joint.as_ref())
                .is_some_and(|j| j.rig == d.rig)
            {
                return Err("IK chain joints must belong to the same referenced rig".into());
            }
        }
        if nodes[&d.middle_joint].parent.as_deref() != Some(d.root_joint.as_str())
            || nodes[&d.tip_joint].parent.as_deref() != Some(d.middle_joint.as_str())
        {
            return Err("IK requires direct root→middle→tip parent links".into());
        }
        let lineage = ancestors(nodes, &d.root_joint)?;
        let rig_index = lineage
            .iter()
            .position(|id| *id == d.rig)
            .ok_or("IK root must descend from its rig")?;
        for ancestor in &lineage[..rig_index] {
            let node = &nodes[*ancestor];
            if !node.joint.as_ref().is_some_and(|j| j.rig == d.rig) {
                return Err("IK chain ancestors inside the rig must be joints of that rig".into());
            }
        }
        // Nested rigs driven by another rig's joint would make independent rig
        // sampling order observable. Keep that authority outside this modifier.
        for ancestor in &lineage[rig_index..] {
            let node = &nodes[*ancestor];
            if node.joint.is_some() {
                return Err("IK rig owner/ancestors cannot themselves be animated joints".into());
            }
            if let Some(t) = &node.transform {
                uniform(t)?;
            }
        }
        for id in [&d.middle_joint, &d.tip_joint] {
            if let Some(j) = &nodes[id].joint {
                uniform(&j.rest)?;
                if Vec3::from_array(j.rest.translation).length() < MIN_LENGTH {
                    return Err("IK rest bones must have nonzero length >=0.0001".into());
                }
            }
        }
        for id in [&d.target, &d.pole] {
            if nodes.get(id).and_then(|n| n.transform.as_ref()).is_none() {
                return Err("IK target and pole require Transform".into());
            }
            let lineage = ancestors(nodes, id)?;
            if lineage
                .iter()
                .any(|a| *a == d.rig || nodes[*a].joint.is_some())
            {
                return Err("IK target/pole must be outside its rig and all animated-joint hierarchies to avoid feedback".into());
            }
        }
    }
    for (index, (_, a)) in definitions.iter().enumerate() {
        for (_, b) in &definitions[index + 1..] {
            if a.rig == b.rig
                && (ancestors(nodes, &a.root_joint)?.contains(&b.root_joint.as_str())
                    || ancestors(nodes, &b.root_joint)?.contains(&a.root_joint.as_str()))
            {
                return Err("IK chains cannot overlap or move another chain's ancestors".into());
            }
        }
    }
    Ok(())
}
fn definitions_with_nodes<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<(Vec<(String, TwoBoneIk)>, Nodes), String> {
    let mut definitions = Vec::new();
    world.for_each::<TwoBoneIk>(|id, d| {
        definitions.push((id.to_owned(), d.clone()));
    })?;
    if definitions.is_empty() {
        return Ok((definitions, Nodes::new()));
    }
    let nodes = world_nodes_for(
        world,
        definitions.iter().flat_map(|(_, d)| {
            [
                d.rig.as_str(),
                d.root_joint.as_str(),
                d.middle_joint.as_str(),
                d.tip_joint.as_str(),
                d.target.as_str(),
                d.pole.as_str(),
            ]
        }),
    )?;
    validate_bindings(&nodes, &definitions)?;
    Ok((definitions, nodes))
}
fn definitions(world: &EngineWorld) -> Result<Vec<(String, TwoBoneIk)>, String> {
    Ok(definitions_with_nodes(world)?.0)
}
fn same_binding(a: &TwoBoneIk, b: &TwoBoneIk) -> bool {
    a.rig == b.rig
        && a.root_joint == b.root_joint
        && a.middle_joint == b.middle_joint
        && a.tip_joint == b.tip_joint
        && a.target == b.target
        && a.pole == b.pole
}

#[derive(Clone, Copy)]
pub(crate) struct Pose {
    pub(crate) position: Vec3,
    pub(crate) rotation: Quat,
    pub(crate) scale: f32,
}
pub(crate) fn joint_pose(
    nodes: &Nodes,
    poses: &BTreeMap<String, Transform>,
    id: &str,
    rig: &str,
) -> Result<Pose, String> {
    let mut chain = ancestors(nodes, id)?;
    let end = chain
        .iter()
        .position(|id| *id == rig)
        .ok_or("IK joint is outside rig")?;
    chain.truncate(end);
    let mut result = Pose {
        position: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: 1.,
    };
    for id in chain.into_iter().rev() {
        let joint = nodes[id]
            .joint
            .as_ref()
            .ok_or("IK ancestor must be a joint")?;
        let pose = poses
            .get(&joint.name)
            .ok_or("IK base pose is missing joint")?;
        uniform(pose)?;
        result.position += result.rotation * (Vec3::from_array(pose.translation) * result.scale);
        result.rotation = (result.rotation * Quat::from_array(pose.rotation)).normalize();
        result.scale *= pose.scale[0];
        if !result.position.is_finite() || !result.scale.is_finite() || result.scale <= 0. {
            return Err("IK composed chain transform is invalid".into());
        }
    }
    Ok(result)
}
fn fallback_perpendicular(direction: Vec3) -> Vec3 {
    let axis = if direction.x.abs() <= direction.y.abs() && direction.x.abs() <= direction.z.abs() {
        Vec3::X
    } else if direction.y.abs() <= direction.z.abs() {
        Vec3::Y
    } else {
        Vec3::Z
    };
    (axis - direction * axis.dot(direction)).normalize()
}
pub(crate) fn rotation_between(from: Vec3, to: Vec3) -> Quat {
    let a = from.normalize();
    let b = to.normalize();
    let dot = a.dot(b).clamp(-1., 1.);
    let cross = a.cross(b);
    // The usual [cross, 1+dot] formula loses the small angle when dot rounds
    // to -1. Recover that information from cross length on the negative side.
    if dot < 0. {
        let length = cross.length();
        if length == 0. {
            let axis = fallback_perpendicular(a);
            return Quat::from_xyzw(axis.x, axis.y, axis.z, 0.);
        }
        let sine_half = ((1. - dot) * 0.5).sqrt();
        let vector = cross * (sine_half / length);
        Quat::from_xyzw(vector.x, vector.y, vector.z, length / (2. * sine_half)).normalize()
    } else {
        Quat::from_xyzw(cross.x, cross.y, cross.z, 1. + dot).normalize()
    }
}

fn solve(
    nodes: &Nodes,
    poses: &mut BTreeMap<String, Transform>,
    mut state: TwoBoneIkState,
) -> Result<TwoBoneIkState, String> {
    let d = &state.sampled;
    let root = joint_pose(nodes, poses, &d.root_joint, &d.rig)?;
    let mid = joint_pose(nodes, poses, &d.middle_joint, &d.rig)?;
    let tip = joint_pose(nodes, poses, &d.tip_joint, &d.rig)?;
    let a = (mid.position - root.position).length();
    let b = (tip.position - mid.position).length();
    if !a.is_finite()
        || !b.is_finite()
        || a < MIN_LENGTH
        || b < MIN_LENGTH
        || a > 100000.
        || b > 100000.
    {
        return Err("IK sampled bones require finite length 0.0001..100000 in rig space".into());
    }
    let target = Vec3::from_array(state.target_in_rig);
    let delta = target - root.position;
    let distance = delta.length();
    let direction = if distance > MIN_LENGTH {
        delta / distance
    } else {
        (tip.position - root.position)
            .try_normalize()
            .unwrap_or((mid.position - root.position) / a)
    };
    let pole = Vec3::from_array(state.pole_in_rig) - root.position;
    let projected = pole - direction * pole.dot(direction);
    let singular = distance <= MIN_LENGTH || projected.length_squared() < MIN_LENGTH * MIN_LENGTH;
    let bend = if projected.length_squared() >= MIN_LENGTH * MIN_LENGTH {
        projected.normalize()
    } else {
        let old = mid.position - root.position;
        let bend = old - direction * old.dot(direction);
        bend.try_normalize()
            .filter(|_| bend.length_squared() >= MIN_LENGTH * MIN_LENGTH)
            .unwrap_or_else(|| fallback_perpendicular(direction))
    };
    let minimum = (a - b).abs().max(MIN_LENGTH);
    let maximum = a + b;
    let reach = distance.clamp(minimum, maximum);
    let along = ((a * a + reach * reach - b * b) / (2. * reach)).clamp(-a, a);
    let height = (a * a - along * along).max(0.).sqrt();
    let elbow = root.position + direction * along + bend * height;
    let end = root.position + direction * reach;
    let root_delta = rotation_between(mid.position - root.position, elbow - root.position);
    let mid_delta = rotation_between(root_delta * (tip.position - mid.position), end - elbow);
    let root_rotation = (root_delta * root.rotation).normalize();
    let mid_rotation = (mid_delta * root_delta * mid.rotation).normalize();
    let root_name = &nodes[&d.root_joint].joint.as_ref().unwrap().name;
    let mid_name = &nodes[&d.middle_joint].joint.as_ref().unwrap().name;
    let parent_rotation = if nodes[&d.root_joint].parent.as_deref() == Some(&d.rig) {
        Quat::IDENTITY
    } else {
        joint_pose(
            nodes,
            poses,
            nodes[&d.root_joint].parent.as_deref().unwrap(),
            &d.rig,
        )?
        .rotation
    };
    let weight = if d.enabled { d.weight } else { 0. };
    if weight > 0. {
        for (name, rotation) in [
            (
                root_name,
                (parent_rotation.inverse() * root_rotation).normalize(),
            ),
            (
                mid_name,
                (root_rotation.inverse() * mid_rotation).normalize(),
            ),
        ] {
            let original = &poses[name];
            let mut solved = original.clone();
            solved.rotation = rotation.to_array();
            let result = crate::rig::blend_pose(original, &solved, weight);
            crate::rig::validate_pose(&result)?;
            poses.insert(name.clone(), result);
        }
    }
    let endpoint = joint_pose(nodes, poses, &d.tip_joint, &d.rig)?.position;
    state.tip_in_rig = endpoint.to_array();
    state.error = (target - endpoint).length();
    state.clamped = distance < minimum || distance > maximum;
    state.singular = singular;
    validate_state(&state)?;
    Ok(state)
}
fn sample_input<W: crate::world_read::AnimWorldRead>(
    world: &W,
    d: &TwoBoneIk,
) -> Result<TwoBoneIkState, String> {
    let matrix = world.world_matrix(&d.rig)?;
    if !matrix.is_finite() || matrix.determinant() <= 0. {
        return Err("IK rig frame must be finite and invertible".into());
    }
    let inverse = matrix.inverse();
    let point = |id: &str| -> Result<[f32; 3], String> {
        Ok(inverse
            .transform_point3(world.world_matrix(id)?.transform_point3(Vec3::ZERO))
            .to_array())
    };
    let state = TwoBoneIkState {
        sampled: d.clone(),
        sampled_tick: world.tick(),
        target_in_rig: point(&d.target)?,
        pole_in_rig: point(&d.pole)?,
        tip_in_rig: [0.; 3],
        error: 0.,
        clamped: false,
        singular: false,
    };
    validate_state(&state)?;
    Ok(state)
}

/// Prepare every modifier from the same immutable input world before committing.
/// Pose map starts from animation each time; previous IK transforms never feed back.
pub(crate) struct PreparedModifiers {
    ik: Vec<(String, TwoBoneIkState)>,
    feet: Vec<(String, crate::FootPlantState)>,
    constraints: Vec<(String, crate::JointConstraintState)>,
    body: Vec<(String, crate::FullBodyIkState)>,
}
impl PreparedModifiers {
    pub(crate) fn empty() -> Self {
        Self {
            ik: Vec::new(),
            feet: Vec::new(),
            constraints: Vec::new(),
            body: Vec::new(),
        }
    }

    pub(crate) fn commit(self, world: &mut EngineWorld) -> Result<(), String> {
        for (id, state) in self.body {
            world.insert(&id, state)?;
        }
        for (id, state) in self.ik {
            world.insert(&id, state)?;
        }
        for (id, state) in self.feet {
            world.insert(&id, state)?;
        }
        for (id, state) in self.constraints {
            world.insert(&id, state)?;
        }
        Ok(())
    }

    pub(crate) fn commit_parallel(
        self,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        if !self.body.is_empty() {
            out.set_components(self.body)?;
        }
        if !self.ik.is_empty() {
            out.set_components(self.ik)?;
        }
        if !self.feet.is_empty() {
            out.set_components(self.feet)?;
        }
        if !self.constraints.is_empty() {
            out.set_components(self.constraints)?;
        }
        Ok(())
    }
}
pub(crate) fn prepare_sample<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<PreparedModifiers, String> {
    prepare_sample_with_tier(world, rig, poses, None, None)
}

/// `stale_before` is set on the first solve after animation LOD had disabled this rig's
/// secondary solvers: foot samples captured before that tick must be reacquired.
pub(crate) fn prepare_sample_with_tier<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
    tier_override: Option<crate::AnimationLodTier>,
    stale_before: Option<u64>,
) -> Result<PreparedModifiers, String> {
    if crate::animation_lod::secondary_solvers_disabled_with_tier(world, rig, tier_override)? {
        return Ok(PreparedModifiers::empty());
    }
    let has_two_bone = world.has_component_type::<TwoBoneIk>();
    let has_full_body = world.has_component_type::<crate::FullBodyIk>();
    let has_constraints = world.has_component_type::<crate::JointConstraint>();
    if !has_two_bone && !has_full_body && !has_constraints {
        return Ok(PreparedModifiers::empty());
    }
    let mut ik = Vec::new();
    let mut feet = Vec::new();
    if has_two_bone {
        let (all_definitions, nodes) = definitions_with_nodes(world)?;
        let definitions: Vec<_> = all_definitions
            .into_iter()
            .filter(|(_, d)| d.rig == rig)
            .collect();
        if !definitions.is_empty() {
            let mut inputs = Vec::with_capacity(definitions.len());
            for (id, definition) in definitions {
                let mut input = sample_input(world, &definition)?;
                if let Some(foot) =
                    crate::foot_plant::prepare(world, &id, &mut input, tier_override, stale_before)?
                {
                    feet.push((id.clone(), foot));
                }
                inputs.push((id, input));
            }
            ik = inputs
                .into_iter()
                .map(|(id, state)| Ok((id, solve(&nodes, poses, state)?)))
                .collect::<Result<Vec<_>, String>>()?;
        }
    }
    let body = if has_full_body {
        crate::full_body_ik::prepare(world, rig, poses, tier_override)?
    } else {
        Vec::new()
    };
    let constraints = if has_constraints {
        crate::pose_constraints::prepare(world, rig, poses, tier_override)?
    } else {
        Vec::new()
    };
    Ok(PreparedModifiers {
        ik,
        feet,
        constraints,
        body,
    })
}
/// Replay sampled inputs. Missing state denotes a late-added, not-yet-sampled
/// modifier; it must leave the existing base pose untouched until explicit sampling.
pub(crate) fn validate_sample<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<(), String> {
    if crate::animation_lod::secondary_solvers_disabled(world, rig)? {
        return Ok(());
    }
    let has_two_bone = world.has_component_type::<TwoBoneIk>();
    let has_full_body = world.has_component_type::<crate::FullBodyIk>();
    let has_constraints = world.has_component_type::<crate::JointConstraint>();
    if !has_two_bone && !has_full_body && !has_constraints {
        return Ok(());
    }
    if has_two_bone {
        let (all_definitions, nodes) = definitions_with_nodes(world)?;
        let definitions: Vec<_> = all_definitions
            .into_iter()
            .filter(|(_, d)| d.rig == rig)
            .collect();
        if !definitions.is_empty() {
            for (id, d) in definitions {
                let Some(state) = world.get::<TwoBoneIkState>(&id)? else {
                    continue;
                };
                validate_state(state)?;
                if !same_binding(&d, &state.sampled) || state.sampled_tick > world.tick() {
                    return Err("IK sampled binding/tick disagrees with authored modifier".into());
                }
                crate::foot_plant::validate_sample(world, &id, &d, state)?;
                let expected = solve(&nodes, poses, state.clone())?;
                if expected != *state {
                    return Err(
                        "IK observation disagrees with reconstructed animation pose and sampled inputs"
                            .into(),
                    );
                }
            }
        }
    }
    if has_full_body {
        crate::full_body_ik::replay(world, rig, poses)?;
    }
    if has_constraints {
        crate::pose_constraints::replay(world, rig, poses)?;
    }
    Ok(())
}
/// Resample base animation and IK from current targets/weights without advancing time.
/// Normal paused animation preserves its prior sample until this helper is called.
pub fn sample_two_bone_ik(world: &mut EngineWorld, rig: &str) -> Result<(), String> {
    sample_pose_modifiers(world, rig)
}
/// Reconstruct base animation and sample IK, foot contacts and ordered constraints.
pub fn sample_pose_modifiers(world: &mut EngineWorld, rig: &str) -> Result<(), String> {
    if crate::animation_controller::owns(world, rig) {
        crate::sample_animation_controller(world, rig)
    } else if world.get::<crate::AnimationBlendGraph>(rig).is_some() {
        crate::sample_blend_graph(world, rig)
    } else {
        crate::sample_rig(world, rig)
    }
}
pub(crate) fn has_modifiers_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
) -> Result<bool, String> {
    if crate::full_body_ik::owns_read(world, rig)?
        || crate::pose_constraints::owns_read(world, rig)?
    {
        return Ok(true);
    }
    if !world.has_component_type::<TwoBoneIk>() {
        return Ok(false);
    }
    let mut found = false;
    world.for_each::<TwoBoneIk>(|_, definition| {
        if definition.rig == rig {
            found = true;
        }
    })?;
    Ok(found)
}
pub(crate) fn owns_rig(world: &EngineWorld, rig: &str) -> bool {
    owns_rig_read(world, rig).unwrap_or(false)
}
pub(crate) fn owns_rig_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
) -> Result<bool, String> {
    if crate::animation_lod::secondary_solvers_disabled(world, rig)? {
        return Ok(false);
    }
    has_modifiers_read(world, rig)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<TwoBoneIk>() {
        definitions(world)?;
    }
    crate::foot_plant::validate_world(world)?;
    crate::full_body_ik::validate_world(world)?;
    crate::pose_constraints::validate_world(world)?;
    if world.has_component_type::<TwoBoneIkState>() {
        for (view, _) in world.iter_views_with::<TwoBoneIkState>() {
            let definition = view
                .get::<TwoBoneIk>()
                .ok_or("IK output has no modifier definition")?;
            if world.get::<crate::RigState>(&definition.rig).is_none()
                && world
                    .get::<crate::AnimationBlendState>(&definition.rig)
                    .is_none()
            {
                return Err("IK output requires initialized base animation state".into());
            }
        }
    }
    Ok(())
}
fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    if !context
        .scene()
        .entities
        .values()
        .any(|entity| entity.components.contains_key(TWO_BONE_IK))
    {
        return Vec::new();
    }
    let result = (|| -> Result<(), String> {
        let mut definitions = Vec::new();
        let mut nodes = Nodes::new();
        for (id, entity) in &context.scene().entities {
            if let Some(d) = context.decode::<TwoBoneIk>(id, TWO_BONE_IK)? {
                definitions.push((id.clone(), (*d).clone()));
            }
            nodes.insert(
                id.clone(),
                Node {
                    parent: entity.parent.clone(),
                    joint: context
                        .decode::<Joint>(id, crate::JOINT)?
                        .map(|j| (*j).clone()),
                    transform: entity
                        .components
                        .get("engine.transform3d@1")
                        .map(|v| serde::Deserialize::deserialize(v).map_err(|e| e.to_string()))
                        .transpose()?,
                    rig: entity.components.contains_key(crate::RIG),
                },
            );
        }
        validate_bindings(&nodes, &definitions)
    })();
    result
        .err()
        .map(|message| vec![Diagnostic::new("two_bone_ik_mapping", "/entities", message)])
        .unwrap_or_default()
}
fn two_bone_ik_runtime_eligible(definition: &TwoBoneIk) -> bool {
    crate::wire_f32(definition.weight)
}

fn two_bone_ik_state_runtime_eligible(state: &TwoBoneIkState) -> bool {
    two_bone_ik_runtime_eligible(&state.sampled)
        && crate::wire_u64(state.sampled_tick)
        && state.target_in_rig.iter().all(|&v| crate::wire_f32(v))
        && state.pole_in_rig.iter().all(|&v| crate::wire_f32(v))
        && state.tip_in_rig.iter().all(|&v| crate::wire_f32(v))
        && crate::wire_f32(state.error)
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TwoBoneIk>(
        TWO_BONE_IK,
        definition_schema(),
        validate_definition,
    )?;
    builder.register_component::<TwoBoneIkState>(
        TWO_BONE_IK_STATE,
        state_schema(),
        validate_state,
    )?;
    builder.enable_runtime_component_validation::<TwoBoneIk>(
        TWO_BONE_IK,
        two_bone_ik_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<TwoBoneIk>(TWO_BONE_IK)?;
    builder.enable_runtime_component_validation::<TwoBoneIkState>(
        TWO_BONE_IK_STATE,
        two_bone_ik_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<TwoBoneIkState>(TWO_BONE_IK_STATE)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<TwoBoneIk>(TWO_BONE_IK)?;
    registry.register_context_scene_validator("engine.two_bone_ik.scene@1", validate_scene)?;
    registry.declare_builtin_scene_validator_watch(
        "engine.two_bone_ik.scene@1",
        &[TWO_BONE_IK, crate::JOINT, engine_model::TRANSFORM],
        &[],
        true,
        true,
    )?;
    Ok(())
}
fn definition_schema() -> serde_json::Value {
    json!({
        "entity_references": [
            "/rig", "/root_joint", "/middle_joint", "/tip_joint", "/target", "/pole"
        ],
        "description": "Analytic two-bone rig modifier. Direct root-middle-tip joints; rotates root/middle only. Target and pole are external world-position entities sampled into rig space. Uniform positive scales; disjoint chains. At most 32 modifiers per scene and 8 per rig.",
        "fields": {
            "rig": {"type": "string", "format": "uuid"},
            "root_joint": {"type": "string", "format": "uuid"},
            "middle_joint": {"type": "string", "format": "uuid"},
            "tip_joint": {"type": "string", "format": "uuid"},
            "target": {"type": "string", "format": "uuid"},
            "pole": {"type": "string", "format": "uuid"},
            "weight": {"type": "number", "minimum": 0, "maximum": 1, "default": 1},
            "enabled": {"type": "boolean", "default": true}
        },
        "control_policy": "Applied after base rig/blend sampling and root-motion stripping. Paused targets/weights remain pending until explicit sample. No orientation target, stretch, foot planting or full-body solving."
    })
}
fn state_schema() -> serde_json::Value {
    json!({
        "scope": "runtime",
        "requires": [TWO_BONE_IK],
        "description": "Sampled modifier inputs and observations. Restore replays full base animation plus IK exactly; target/weight changes after sample are pending. Structural binding changes require resample.",
        "fields": {
            "sampled": "TwoBoneIk used for this sample",
            "sampled_tick": {"type": "integer", "maximum": MAX_TICK},
            "target_in_rig": "Sampled target point [x,y,z]",
            "pole_in_rig": "Sampled pole point [x,y,z]",
            "tip_in_rig": "Resolved tip point [x,y,z]",
            "error": "Rig-space distance from resolved tip to requested target",
            "clamped": "Target was outside geometric reach",
            "singular": "Coincident target or collinear pole required deterministic fallback"
        }
    })
}
