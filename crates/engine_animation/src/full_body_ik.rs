//! Fixed-budget multi-effector CCD over a shared joint tree. Every solve starts
//! from base animation; the optional root offset belongs to a joint, not a body.
use crate::{
    Joint, TwoBoneIk,
    ik::{Nodes, Pose, ancestors, joint_pose, rotation_between, uniform, world_nodes},
};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, Scene};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
pub const FULL_BODY_IK: &str = "engine.full_body_ik@1";
pub const FULL_BODY_IK_STATE: &str = "engine.full_body_ik_state@1";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyEffector {
    pub chain: Vec<String>,
    pub target: String,
    pub weight: f32,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FullBodyIk {
    pub rig: String,
    pub root_joint: String,
    pub effectors: Vec<BodyEffector>,
    pub iterations: u32,
    pub max_root_offset: f32,
    pub enabled: bool,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FullBodyIkState {
    pub sampled: FullBodyIk,
    pub sampled_tick: u64,
    pub targets_in_rig: Vec<[f32; 3]>,
    pub tips_in_rig: Vec<[f32; 3]>,
    pub errors: Vec<f32>,
    pub root_offset: [f32; 3],
}
fn id(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|v| v.to_string() == s)
}
fn point(p: &[f32; 3]) -> bool {
    p.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
fn definition(d: &FullBodyIk) -> Result<(), String> {
    if !id(&d.rig)
        || !id(&d.root_joint)
        || d.effectors.is_empty()
        || d.effectors.len() > 8
        || !(1..=16).contains(&d.iterations)
        || !d.max_root_offset.is_finite()
        || !(0. ..=10.).contains(&d.max_root_offset)
    {
        return Err("Full-body IK requires canonical rig/root,1..8 effectors,1..16 iterations and root offset0..10".into());
    }
    let mut tips = BTreeSet::new();
    for e in &d.effectors {
        if !id(&e.target)
            || !(2..=16).contains(&e.chain.len())
            || e.chain.iter().any(|v| !id(v))
            || e.chain.first() != Some(&d.root_joint)
            || e.chain.iter().collect::<BTreeSet<_>>().len() != e.chain.len()
            || !tips.insert(e.chain.last())
            || !e.weight.is_finite()
            || !(0. ..=1.).contains(&e.weight)
        {
            return Err("Full-body effectors require distinct tips, direct root-to-tip chains and weight0..1".into());
        }
    }
    Ok(())
}
fn state_valid(s: &FullBodyIkState) -> Result<(), String> {
    definition(&s.sampled)?;
    let count = s.sampled.effectors.len();
    if s.sampled_tick > MAX_TICK
        || s.targets_in_rig.len() != count
        || s.tips_in_rig.len() != count
        || s.errors.len() != count
        || s.targets_in_rig
            .iter()
            .chain(&s.tips_in_rig)
            .any(|p| !point(p))
        || !point(&s.root_offset)
        || Vec3::from_array(s.root_offset).length() > s.sampled.max_root_offset + 0.00001
        || s.errors
            .iter()
            .any(|v| !v.is_finite() || !(0. ..=400000.).contains(v))
    {
        return Err("Invalid bounded full-body sample/outputs".into());
    }
    Ok(())
}
fn bindings(nodes: &Nodes, d: &FullBodyIk) -> Result<(), String> {
    definition(d)?;
    if !nodes.get(&d.rig).is_some_and(|n| n.rig)
        || nodes.get(&d.root_joint).and_then(|n| n.parent.as_deref()) != Some(d.rig.as_str())
    {
        return Err("Full-body root must be a direct joint child of its rig".into());
    }
    for ancestor in ancestors(nodes, &d.rig)? {
        let n = &nodes[ancestor];
        if n.joint.is_some() {
            return Err("Full-body rig cannot descend from animated joints".into());
        }
        if let Some(t) = &n.transform {
            uniform(t)?;
        }
    }
    for e in &d.effectors {
        for (i, joint) in e.chain.iter().enumerate() {
            let node = nodes.get(joint).ok_or("Full-body chain joint missing")?;
            let j = node
                .joint
                .as_ref()
                .ok_or("Full-body chain requires Joint")?;
            if j.rig != d.rig || (i > 0 && node.parent.as_ref() != Some(&e.chain[i - 1])) {
                return Err("Full-body chain must be direct and belong to one rig".into());
            }
            uniform(&j.rest)?;
            if i > 0 && Vec3::from_array(j.rest.translation).length() < 0.0001 {
                return Err("Full-body bones must have nonzero rest length".into());
            }
            if let Some(t) = &node.transform {
                uniform(t)?;
            }
        }
        for ancestor in ancestors(nodes, &e.target)? {
            if ancestor == d.rig || nodes[ancestor].joint.is_some() {
                return Err("Full-body target must be outside animated hierarchy".into());
            }
        }
        if nodes[&e.target].transform.is_none() {
            return Err("Full-body target requires Transform".into());
        }
    }
    Ok(())
}
fn selected<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<Vec<(String, FullBodyIk)>, String> {
    let mut found = Vec::new();
    let mut rigs = BTreeSet::new();
    let ids = world.query::<FullBodyIk>()?;
    if ids.is_empty() {
        return Ok(found);
    }
    let nodes = world_nodes(world)?;
    let two_bone_rigs = if world.has_component_type::<TwoBoneIk>() {
        let mut set = BTreeSet::new();
        world.for_each::<TwoBoneIk>(|_, d| {
            set.insert(d.rig.clone());
        })?;
        set
    } else {
        BTreeSet::new()
    };
    for id in ids {
        let d = world.get::<FullBodyIk>(&id)?.unwrap();
        bindings(&nodes, d)?;
        if !rigs.insert(d.rig.clone()) || rigs.len() > 8 || two_bone_rigs.contains(&d.rig) {
            return Err(
                "At most8 full-body rigs, one modifier per rig and no TwoBoneIk on that rig".into(),
            );
        }
        found.push((id, d.clone()));
    }
    Ok(found)
}
fn solve(
    nodes: &Nodes,
    poses: &mut BTreeMap<String, Transform>,
    mut state: FullBodyIkState,
) -> Result<FullBodyIkState, String> {
    let d = &state.sampled;
    let root_name = &nodes[&d.root_joint].joint.as_ref().unwrap().name;
    let base_root = Vec3::from_array(
        poses
            .get(root_name)
            .ok_or("Full-body base root missing")?
            .translation,
    );
    if d.enabled {
        for _ in 0..d.iterations {
            if d.max_root_offset > 0. {
                let mut delta = Vec3::ZERO;
                let mut total = 0.;
                for (e, target) in d.effectors.iter().zip(&state.targets_in_rig) {
                    let tip = joint_pose(nodes, poses, e.chain.last().unwrap(), &d.rig)?.position;
                    delta += (Vec3::from_array(*target) - tip) * e.weight;
                    total += e.weight;
                }
                if total > 0. {
                    let root = poses.get_mut(root_name).unwrap();
                    let offset = (Vec3::from_array(root.translation) - base_root
                        + delta * (0.5 / total))
                        .clamp_length_max(d.max_root_offset);
                    root.translation = (base_root + offset).to_array();
                }
            }
            for (e, target) in d.effectors.iter().zip(&state.targets_in_rig) {
                if e.weight == 0. {
                    continue;
                }
                for joint in e.chain[..e.chain.len() - 1].iter().rev() {
                    let current = joint_pose(nodes, poses, joint, &d.rig)?;
                    let tip = joint_pose(nodes, poses, e.chain.last().unwrap(), &d.rig)?.position;
                    let from = tip - current.position;
                    let to = Vec3::from_array(*target) - current.position;
                    if from.length_squared() < 1e-8 || to.length_squared() < 1e-8 {
                        continue;
                    }
                    let parent = if nodes[joint].parent.as_deref() == Some(&d.rig) {
                        Pose {
                            position: Vec3::ZERO,
                            rotation: Quat::IDENTITY,
                            scale: 1.,
                        }
                    } else {
                        joint_pose(
                            nodes,
                            poses,
                            nodes[joint].parent.as_deref().unwrap(),
                            &d.rig,
                        )?
                    };
                    let name = &nodes[joint].joint.as_ref().unwrap().name;
                    let original = poses.get(name).ok_or("Full-body pose missing joint")?;
                    let mut result = original.clone();
                    result.rotation =
                        (parent.rotation.inverse() * rotation_between(from, to) * current.rotation)
                            .normalize()
                            .to_array();
                    let result = crate::rig::blend_pose(original, &result, e.weight);
                    crate::rig::validate_pose(&result)?;
                    poses.insert(name.clone(), result);
                }
            }
        }
    }
    state.root_offset = (Vec3::from_array(poses[root_name].translation) - base_root).to_array();
    state.tips_in_rig = d
        .effectors
        .iter()
        .map(|e| {
            joint_pose(nodes, poses, e.chain.last().unwrap(), &d.rig).map(|p| p.position.to_array())
        })
        .collect::<Result<_, _>>()?;
    state.errors = state
        .tips_in_rig
        .iter()
        .zip(&state.targets_in_rig)
        .map(|(a, b)| (Vec3::from_array(*a) - Vec3::from_array(*b)).length())
        .collect();
    state_valid(&state)?;
    Ok(state)
}
pub(crate) fn prepare<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
    tier_override: Option<crate::AnimationLodTier>,
) -> Result<Vec<(String, FullBodyIkState)>, String> {
    if crate::animation_lod::secondary_solvers_disabled_with_tier(world, rig, tier_override)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (id, d) in selected(world)?.into_iter().filter(|(_, d)| d.rig == rig) {
        let inverse = world.world_matrix(rig)?.inverse();
        let targets = d
            .effectors
            .iter()
            .map(|e| {
                world.world_transform(&e.target).map(|t| {
                    inverse
                        .transform_point3(Vec3::from_array(t.translation))
                        .to_array()
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let state = FullBodyIkState {
            sampled: d.clone(),
            sampled_tick: world.tick(),
            targets_in_rig: targets,
            tips_in_rig: vec![[0.; 3]; d.effectors.len()],
            errors: vec![0.; d.effectors.len()],
            root_offset: [0.; 3],
        };
        state_valid(&state)?;
        out.push((id, solve(&world_nodes(world)?, poses, state)?));
    }
    Ok(out)
}
fn same_binding(a: &FullBodyIk, b: &FullBodyIk) -> bool {
    a.rig == b.rig
        && a.root_joint == b.root_joint
        && a.effectors.len() == b.effectors.len()
        && a.effectors
            .iter()
            .zip(&b.effectors)
            .all(|(a, b)| a.chain == b.chain && a.target == b.target)
}
pub(crate) fn replay<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<(), String> {
    if crate::animation_lod::secondary_solvers_disabled(world, rig)? {
        return Ok(());
    }
    for (id, d) in selected(world)?.into_iter().filter(|(_, d)| d.rig == rig) {
        if let Some(state) = world.get::<FullBodyIkState>(&id)? {
            state_valid(state)?;
            if state.sampled_tick > world.tick()
                || !same_binding(&d, &state.sampled)
                || solve(&world_nodes(world)?, poses, state.clone())? != *state
            {
                return Err(
                    "Full-body saved output disagrees with replayed sampled inputs/base animation"
                        .into(),
                );
            }
        }
    }
    Ok(())
}
pub(crate) fn owns_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
) -> Result<bool, String> {
    if !world.has_component_type::<FullBodyIk>() {
        return Ok(false);
    }
    let mut found = false;
    world.for_each::<FullBodyIk>(|_, d| {
        if d.rig == rig {
            found = true;
        }
    })?;
    Ok(found)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<FullBodyIk>() {
        selected(world)?;
    }
    if world.has_component_type::<FullBodyIkState>() {
        for (view, _) in world.iter_views_with::<FullBodyIkState>() {
            let d = view.get::<FullBodyIk>().ok_or("Orphan full-body state")?;
            if world.get::<crate::RigState>(&d.rig).is_none()
                && world.get::<crate::AnimationBlendState>(&d.rig).is_none()
            {
                return Err("Full-body state requires sampled base animation".into());
            }
        }
    }
    Ok(())
}
fn scene_valid(scene: &Scene) -> Vec<Diagnostic> {
    let check = || -> Result<(), String> {
        let nodes: Nodes = scene
            .entities
            .iter()
            .map(|(id, e)| {
                Ok((
                    id.clone(),
                    crate::ik::Node {
                        parent: e.parent.clone(),
                        rig: e.components.contains_key(crate::RIG),
                        joint: e
                            .components
                            .get(crate::JOINT)
                            .map(|v| {
                                <Joint as serde::Deserialize>::deserialize(v)
                                    .map_err(|e| e.to_string())
                            })
                            .transpose()?,
                        transform: e
                            .components
                            .get("engine.transform3d@1")
                            .map(|v| {
                                <Transform as serde::Deserialize>::deserialize(v)
                                    .map_err(|e| e.to_string())
                            })
                            .transpose()?,
                    },
                ))
            })
            .collect::<Result<_, String>>()?;
        let mut rigs = BTreeSet::new();
        for e in scene.entities.values() {
            if let Some(v) = e.components.get(FULL_BODY_IK) {
                let d: FullBodyIk =
                    serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
                bindings(&nodes, &d)?;
                if !rigs.insert(d.rig) || rigs.len() > 8 {
                    return Err("One full-body modifier per rig, at most8 rigs".into());
                }
            }
        }
        for e in scene.entities.values() {
            if let Some(v) = e.components.get(crate::TWO_BONE_IK) {
                let d: TwoBoneIk = serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
                if rigs.contains(&d.rig) {
                    return Err("Full-body IK and TwoBoneIk cannot own one rig".into());
                }
            }
        }
        Ok(())
    };
    if !scene
        .entities
        .values()
        .any(|e| e.components.contains_key(FULL_BODY_IK))
    {
        return vec![];
    }
    check()
        .err()
        .map(|message| vec![Diagnostic::new("full_body_ik", "/entities", message)])
        .unwrap_or_default()
}
fn full_body_ik_runtime_eligible(d: &FullBodyIk) -> bool {
    crate::wire_f32(d.max_root_offset) && d.effectors.iter().all(|e| crate::wire_f32(e.weight))
}

fn full_body_ik_state_runtime_eligible(s: &FullBodyIkState) -> bool {
    full_body_ik_runtime_eligible(&s.sampled)
        && crate::wire_u64(s.sampled_tick)
        && s.targets_in_rig
            .iter()
            .flatten()
            .all(|&v| crate::wire_f32(v))
        && s.tips_in_rig.iter().flatten().all(|&v| crate::wire_f32(v))
        && s.errors.iter().all(|&v| crate::wire_f32(v))
        && s.root_offset.iter().all(|&v| crate::wire_f32(v))
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<FullBodyIk>(FULL_BODY_IK,json!({"entity_references":["/rig","/root_joint","/effectors/*/chain/*","/effectors/*/target"],"description":"Fixed-budget shared-tree multi-effector CCD, optional bounded root-joint offset. No physical body movement, bone stretching or balance simulation. Exclusive with TwoBoneIk on a rig; orientation constraints run afterward.","fields":{"rig":"Rig UUID","root_joint":"direct child Joint UUID","effectors":"1..8 ordered {chain:2..16 direct Joint UUIDs starting at root,target:external transform UUID,weight:0..1}","iterations":"1..16","max_root_offset":"0..10 rig units","enabled":"bool"}}),definition)?;
    builder.register_component::<FullBodyIkState>(FULL_BODY_IK_STATE,json!({"requires":[FULL_BODY_IK],"scope":"runtime","description":"Sampled targets/config/tick and reconstructed tip/error/root-offset receipts. Restore replays base animation and fixed solver budget; pending target/weight changes do not alter the prior sample."}),state_valid)?;
    builder.enable_runtime_component_validation::<FullBodyIk>(
        FULL_BODY_IK,
        full_body_ik_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<FullBodyIk>(FULL_BODY_IK)?;
    builder.enable_runtime_component_validation::<FullBodyIkState>(
        FULL_BODY_IK_STATE,
        full_body_ik_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<FullBodyIkState>(FULL_BODY_IK_STATE)?;
    let registry = builder.model_registry_mut();
    registry.register_scene_validator("engine.full_body_ik.scene@1", scene_valid)?;
    registry.declare_builtin_scene_validator_watch(
        "engine.full_body_ik.scene@1",
        &[
            FULL_BODY_IK,
            crate::TWO_BONE_IK,
            crate::JOINT,
            engine_model::TRANSFORM,
        ],
        &[],
        true,
        true,
    )?;
    Ok(())
}
