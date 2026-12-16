//! Authored bounded pose graphs. All leaf clocks are checkpointed and advance once
//! per fixed tick, even when invisible. Graphs deliberately emit no rig markers:
//! local blend weights do not establish a unique gameplay-event contribution.
use crate::{AnimationParameter, AnimationParameters, Joint, Rig, RigState};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, TickContext, Transform};
use engine_model::{Diagnostic, ValidationContext};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[path = "animation_blend_eval.rs"]
mod eval;
#[path = "animation_blend_space.rs"]
mod space;

pub const ANIMATION_BLEND_GRAPH: &str = "engine.animation_blend_graph@1";
pub const ANIMATION_BLEND_STATE: &str = "engine.animation_blend_state@1";

pub(crate) fn evaluate_displacement(
    graph: &AnimationBlendGraph,
    parameters: &BTreeMap<String, f64>,
    joint: &str,
    leaves: &BTreeMap<String, [f32; 3]>,
) -> Result<[f32; 3], String> {
    eval::evaluate_displacement(graph, parameters, joint, leaves)
}
const MAX_NODES: usize = 64;
const MAX_LEAVES: usize = 32;
const MAX_DEPTH: usize = 16;
fn autoplay_default() -> bool {
    true
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationBlendGraph {
    pub root: String,
    pub nodes: BTreeMap<String, BlendNode>,
    #[serde(default = "autoplay_default")]
    pub autoplay: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlendNode {
    Clip {
        clip: String,
    },
    #[serde(rename = "blend_1d")]
    Blend1d {
        parameter: String,
        samples: Vec<BlendSample>,
    },
    #[serde(rename = "blend_2d")]
    Blend2d {
        parameters: [String; 2],
        samples: Vec<BlendSample2d>,
        triangles: Vec<[usize; 3]>,
    },
    Layer {
        base: String,
        overlay: String,
        /// Exact joint names. Descendants are not implicitly included.
        mask: Vec<String>,
        weight: BlendWeight,
        mode: BlendLayerMode,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendSample {
    pub position: f32,
    pub node: String,
}
/// Sample indices are part of the interpolation contract; triangles address this array.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendSample2d {
    pub position: [f32; 2],
    pub node: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendLayerMode {
    Override,
    /// Apply the overlay's local difference from each joint's authored rest pose.
    Additive,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlendWeight {
    Constant { value: f32 },
    Parameter { parameter: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendClipState {
    pub clip: String,
    pub position_ticks: u32,
    pub cycles: u64,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationBlendState {
    pub playing: bool,
    /// One clock per clip leaf node, including shared DAG leaves only once.
    pub clips: BTreeMap<String, BlendClipState>,
    /// Values at the last pose sample; live parameters may change after sampling.
    pub sampled_parameters: BTreeMap<String, f64>,
    /// Local child coefficients, not global skeleton or event contribution weights.
    /// Additive layers retain a base coefficient of one at every overlay weight.
    pub weights: BTreeMap<String, BTreeMap<String, f32>>,
    pub sampled_tick: u64,
}
fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 96 && !s.chars().any(char::is_control)
}
fn children(node: &BlendNode) -> Vec<&str> {
    match node {
        BlendNode::Clip { .. } => vec![],
        BlendNode::Blend1d { samples, .. } => samples.iter().map(|s| s.node.as_str()).collect(),
        BlendNode::Blend2d { samples, .. } => samples.iter().map(|s| s.node.as_str()).collect(),
        BlendNode::Layer { base, overlay, .. } => vec![base, overlay],
    }
}
/// Validate graph shape without a scene. Mapping validation additionally resolves
/// clip names, typed parameters, controller ownership and exact joint masks.
pub fn validate_blend_graph(graph: &AnimationBlendGraph) -> Result<(), String> {
    if graph.nodes.is_empty()
        || graph.nodes.len() > MAX_NODES
        || !graph.nodes.contains_key(&graph.root)
    {
        return Err("Blend graph requires 1..64 nodes and an existing root".into());
    }
    let mut leaves = 0;
    for (id, node) in &graph.nodes {
        if !valid_name(id) {
            return Err("Invalid blend node name".into());
        }
        match node {
            BlendNode::Clip { clip } => {
                leaves += 1;
                if !valid_name(clip) {
                    return Err("Invalid blend clip name".into());
                }
            }
            BlendNode::Blend1d { parameter, samples } => {
                let unique: BTreeSet<_> = samples.iter().map(|s| &s.node).collect();
                if !valid_name(parameter)
                    || !(2..=16).contains(&samples.len())
                    || unique.len() != samples.len()
                    || samples
                        .iter()
                        .any(|s| !s.position.is_finite() || s.position.abs() > 1e6)
                    || samples.windows(2).any(|p| p[0].position >= p[1].position)
                {
                    return Err("1D blends require a named numeric parameter and 2..16 distinct children at strictly ascending finite positions within ±1000000".into());
                }
            }
            BlendNode::Blend2d {
                parameters,
                samples,
                triangles,
            } => {
                if parameters[0] == parameters[1] || parameters.iter().any(|name| !valid_name(name))
                {
                    return Err("2D blends require two distinct named numeric parameters".into());
                }
                space::validate(samples, triangles)?;
            }
            BlendNode::Layer {
                base,
                overlay,
                mask,
                weight,
                ..
            } => {
                let unique: BTreeSet<_> = mask.iter().collect();
                if base == overlay
                    || mask.is_empty()
                    || mask.len() > 128
                    || unique.len() != mask.len()
                    || mask.iter().any(|n| !valid_name(n))
                {
                    return Err("Layers require distinct base/overlay nodes and 1..128 unique explicit joint names".into());
                }
                match weight {
                    BlendWeight::Constant { value }
                        if !value.is_finite() || !(0. ..=1.).contains(value) =>
                    {
                        return Err("Constant layer weight must be finite within [0,1]".into());
                    }
                    BlendWeight::Parameter { parameter } if !valid_name(parameter) => {
                        return Err("Invalid layer parameter name".into());
                    }
                    _ => {}
                }
            }
        }
        if children(node)
            .iter()
            .any(|id| !graph.nodes.contains_key(*id))
        {
            return Err("Blend graph references a missing node".into());
        }
    }
    if parameter_names(graph).len() > 64 {
        return Err("Blend graph references more than 64 distinct numeric parameters".into());
    }
    if leaves == 0 || leaves > MAX_LEAVES {
        return Err("Blend graph requires 1..32 clip leaves".into());
    }
    // Memoize subtree depth. Counting only first visits misses a long second path
    // into a shared DAG subtree; enumerating all paths can be exponential.
    fn visit<'a>(
        id: &'a str,
        graph: &'a AnimationBlendGraph,
        stack: &mut BTreeSet<&'a str>,
        depths: &mut BTreeMap<&'a str, usize>,
    ) -> Result<usize, String> {
        if let Some(depth) = depths.get(id) {
            return Ok(*depth);
        }
        if !stack.insert(id) {
            return Err("Blend graph must be acyclic".into());
        }
        let mut depth = 1;
        for child in children(&graph.nodes[id]) {
            depth = depth.max(1 + visit(child, graph, stack, depths)?);
        }
        if depth > MAX_DEPTH {
            return Err("Blend graph depth exceeds 16 nodes".into());
        }
        stack.remove(id);
        depths.insert(id, depth);
        Ok(depth)
    }
    let mut depths = BTreeMap::new();
    visit(&graph.root, graph, &mut BTreeSet::new(), &mut depths)?;
    if depths.len() != graph.nodes.len() {
        return Err("Every blend node must be reachable from the root".into());
    }
    Ok(())
}
fn parameter_names(graph: &AnimationBlendGraph) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    for node in graph.nodes.values() {
        match node {
            BlendNode::Blend1d { parameter, .. }
            | BlendNode::Layer {
                weight: BlendWeight::Parameter { parameter },
                ..
            } => {
                names.insert(parameter.as_str());
            }
            BlendNode::Blend2d { parameters, .. } => {
                names.extend(parameters.iter().map(String::as_str));
            }
            _ => {}
        }
    }
    names
}

pub(crate) fn parameters(
    graph: &AnimationBlendGraph,
    values: &AnimationParameters,
) -> Result<BTreeMap<String, f64>, String> {
    parameter_names(graph)
        .into_iter()
        .map(|name| match values.values.get(name) {
            Some(AnimationParameter::Number(value)) if value.is_finite() && value.abs() <= 1e12 => {
                Ok((name.into(), *value))
            }
            _ => Err(format!(
                "Blend parameter {name} must be a finite Number within ±1e12"
            )),
        })
        .collect()
}
pub(crate) fn validate_mapping(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    values: &AnimationParameters,
    joints: &BTreeSet<&str>,
) -> Result<(), String> {
    if rig.autoplay.is_some() {
        return Err("Blend graph owns playback; Rig.autoplay must be null".into());
    }
    parameters(graph, values)?;
    for node in graph.nodes.values() {
        match node {
            BlendNode::Clip { clip } if !rig.clips.contains_key(clip) => {
                return Err(format!("Blend leaf references missing rig clip {clip}"));
            }
            BlendNode::Layer { mask, .. } if mask.iter().any(|n| !joints.contains(n.as_str())) => {
                return Err("Blend mask names a missing rig joint".into());
            }
            _ => {}
        }
    }
    Ok(())
}
fn validate_state(state: &AnimationBlendState) -> Result<(), String> {
    if state.clips.is_empty()
        || state.clips.len() > MAX_LEAVES
        || state.weights.len() > MAX_NODES
        || state.sampled_parameters.len() > 64
        || state.sampled_tick > MAX_TICK
        || state.clips.iter().any(|(id, s)| {
            !valid_name(id)
                || !valid_name(&s.clip)
                || s.position_ticks > 216000
                || s.cycles > MAX_TICK
        })
        || state
            .sampled_parameters
            .iter()
            .any(|(id, v)| !valid_name(id) || !v.is_finite() || v.abs() > 1e12)
        || state.weights.iter().any(|(id, weights)| {
            !valid_name(id)
                || weights.len() > 16
                || weights.iter().any(|(child, w)| {
                    !valid_name(child) || !w.is_finite() || !(0. ..=1.).contains(w)
                })
        })
    {
        return Err("Invalid bounded animation blend observation state".into());
    }
    Ok(())
}
fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut joints_by_rig: Option<BTreeMap<String, BTreeSet<String>>> = None;
    let empty_names = BTreeSet::new();
    for (id, entity) in &context.scene().entities {
        let Some(graph) = context
            .decode::<AnimationBlendGraph>(id, ANIMATION_BLEND_GRAPH)
            .ok()
            .flatten()
        else {
            continue;
        };
        let result = (|| {
            if [
                crate::ANIMATION_MACHINE,
                crate::ANIMATION_MACHINE_STATE,
                crate::ANIMATION_CONTROLLER,
                crate::RIG_STATE,
            ]
            .iter()
            .any(|n| entity.components.contains_key(*n))
            {
                return Err(
                    "Blend graph cannot share an entity with AnimationMachine or RigState".into(),
                );
            }
            let rig = crate::rig::validation_rig(context, id)?.ok_or("Blend graph requires Rig")?;
            let values = context
                .decode::<AnimationParameters>(id, crate::ANIMATION_PARAMETERS)?
                .ok_or("Blend graph requires AnimationParameters")?;
            let names = joints_by_rig
                .get_or_insert_with(|| {
                    let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
                    for joint_id in context.scene().entities.keys() {
                        if let Ok(Some(joint)) = context.decode::<Joint>(joint_id, crate::JOINT) {
                            grouped
                                .entry(joint.rig.clone())
                                .or_default()
                                .insert(joint.name.clone());
                        }
                    }
                    grouped
                })
                .get(id)
                .unwrap_or(&empty_names);
            validate_mapping(
                &graph,
                &rig,
                &values,
                &names.iter().map(String::as_str).collect(),
            )
        })();
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "animation_blend_mapping",
                format!("/entities/{id}/components/{ANIMATION_BLEND_GRAPH}"),
                message,
            ));
        }
    }
    errors
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AnimationBlendGraph>(
        ANIMATION_BLEND_GRAPH,
        json!({
            "requires": [crate::RIG, crate::ANIMATION_PARAMETERS],
            "description": "Deterministic acyclic pose graph. Exclusive rig controller: no Rig autoplay, RigState or AnimationMachine. Untracked channels use rest pose.",
            "marker_policy": "none: no rig marker, loop or finish events, including zero-weight or shared leaves",
            "clock_policy": "Every leaf advances once per fixed tick independent of weights; loops wrap, nonloops hold endpoints; pause freezes all leaves",
            "bounds": {
                "nodes": 64,
                "clip_leaves": 32,
                "depth": 16,
                "samples_per_blend": 16,
                "triangles_per_2d_blend": 32,
                "distinct_numeric_parameters": 64,
                "joints_per_mask": 128
            },
            "fields": {
                "root": {"type": "string", "description": "Existing node ID"},
                "autoplay": {"type": "boolean", "default": true},
                "nodes": {
                    "type": "object",
                    "description": "1..64 bounded node names; all reachable from root, no cycles",
                    "values": {
                        "one_of": [
                            {
                                "kind": "clip",
                                "clip": "Existing Rig clip name"
                            },
                            {
                                "kind": "blend_1d",
                                "parameter": "Existing Number parameter",
                                "samples": {
                                    "type": "array",
                                    "min_length": 2,
                                    "max_length": 16,
                                    "ordering": "Strictly ascending positions; distinct child nodes",
                                    "items": {
                                        "position": {"type": "number", "minimum": -1000000, "maximum": 1000000},
                                        "node": "Existing node ID"
                                    }
                                }
                            },
                            {
                                "kind": "blend_2d",
                                "parameters": "Two distinct existing Number parameter names [x,y]",
                                "samples": {
                                    "type": "array", "min_length": 3, "max_length": 16,
                                    "items": {
                                        "position": {"type": "number_array", "length": 2, "minimum": -1000000, "maximum": 1000000},
                                        "node": "Distinct existing node ID"
                                    },
                                    "ordering": "Authored sample index fixes pairwise quaternion interpolation order"
                                },
                                "triangles": "1..32 counterclockwise triples of sample indices; one connected conforming convex domain, no holes, crossings, overlaps or unused samples",
                                "conditioning": "Twice signed triangle area > 1e-8 and > 1e-8 times the longest squared edge",
                                "outside_domain": "Euclidean nearest boundary point; exact vertex/edge branches",
                                "interpolation": "Barycentric coefficients; ascending sample-index cumulative pairwise interpolation, zero contributors skipped. Identical ordering and coefficients for pose and root displacement"
                            },
                            {
                                "kind": "layer",
                                "base": "Existing node ID",
                                "overlay": "Existing node ID, different from base",
                                "mask": "1..128 exact unique joint names; descendants not implicit",
                                "mode": {"enum": ["override", "additive"]},
                                "additive_reference": "Authored joint rest pose: base translation + weight*(overlay-rest); base scale * lerp(1,overlay/rest,weight); base rotation * shortest normalized identity-to-(inverse(rest)*overlay) delta. Final pose bounds still apply.",
                                "weight": {
                                    "one_of": [
                                        {"kind": "constant", "value": "Finite number in [0,1]"},
                                        {"kind": "parameter", "parameter": "Number parameter, clamped to [0,1]"}
                                    ]
                                }
                            }
                        ]
                    }
                }
            }
        }),
        validate_blend_graph,
    )?;
    builder.register_component::<AnimationBlendState>(
        ANIMATION_BLEND_STATE,
        json!({
            "scope": "runtime",
            "requires": [crate::RIG],
            "playback_authority": "Exactly one standalone AnimationBlendGraph or AnimationController",
            "initialization": "Missing state initializes on startup, next graph update or control call. Existing state is preserved. Restored weights and local poses must exactly match clocks and sampled parameters.",
            "fields": {
                "playing": {"type": "boolean"},
                "clips": "Every leaf node ID maps to {clip,position_ticks,cycles}; shared leaves appear once",
                "sampled_parameters": "Exactly referenced Number parameters at last sample; later live edits are pending",
                "weights": "Every nonleaf maps to all local child coefficients, including zeros. Override layers use base=1-weight, overlay=weight; additive layers use base=1, overlay=weight. Layer coefficients apply only to its mask; not global skeleton/event contribution",
                "sampled_tick": {"type": "integer", "maximum": MAX_TICK}
            }
        }),
        validate_state,
    )?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<AnimationBlendGraph>(ANIMATION_BLEND_GRAPH)?;
    // AnimationMachine uses these typed values too; cache registration is idempotent.
    registry.cache_component_decode::<AnimationParameters>(crate::ANIMATION_PARAMETERS)?;
    registry.register_context_scene_validator("engine.animation_blend.scene@1", validate_scene)?;
    Ok(())
}
pub(crate) fn validate_clip_map(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    clips: &BTreeMap<String, BlendClipState>,
) -> Result<(), String> {
    if clips.is_empty()
        || clips.len() > MAX_LEAVES
        || clips.iter().any(|(id, s)| {
            !valid_name(id)
                || !valid_name(&s.clip)
                || s.position_ticks > 216000
                || s.cycles > MAX_TICK
        })
    {
        return Err("Invalid bounded animation blend observation state".into());
    }
    let mut leaf_count = 0usize;
    for (id, node) in &graph.nodes {
        let BlendNode::Clip { clip } = node else {
            continue;
        };
        leaf_count += 1;
        let clock = clips.get(id).ok_or("Blend state missing a leaf clock")?;
        let definition = rig
            .clips
            .get(clip)
            .ok_or("Blend leaf references missing clip")?;
        if definition.duration_ticks == 0
            || clock.clip != *clip
            || clock.position_ticks > definition.duration_ticks
            || (!definition.looped && clock.cycles != 0)
        {
            return Err("Blend clock disagrees with its graph clip or duration".into());
        }
    }
    if leaf_count != clips.len() {
        return Err(
            "Blend state must contain exactly the graph leaf clocks; reset after structural edits"
                .into(),
        );
    }
    Ok(())
}
pub(crate) fn validate_clocks(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    state: &AnimationBlendState,
) -> Result<(), String> {
    // Trusted game systems can mutate typed state before the next world-wide
    // validation. Reject invalid timer bounds before fixed-tick arithmetic.
    validate_state(state)?;
    let leaf_count = graph
        .nodes
        .values()
        .filter(|node| matches!(node, BlendNode::Clip { .. }))
        .count();
    if leaf_count != state.clips.len() {
        return Err(
            "Blend state must contain exactly the graph leaf clocks; reset after structural edits"
                .into(),
        );
    }
    for (id, node) in &graph.nodes {
        let BlendNode::Clip { clip } = node else {
            continue;
        };
        let clock = state
            .clips
            .get(id)
            .ok_or("Blend state missing a leaf clock")?;
        let definition = rig
            .clips
            .get(clip)
            .ok_or("Blend leaf references missing clip")?;
        if definition.duration_ticks == 0
            || clock.clip != *clip
            || clock.position_ticks > definition.duration_ticks
            || (!definition.looped && clock.cycles != 0)
        {
            return Err("Blend clock disagrees with its graph clip or duration".into());
        }
    }
    Ok(())
}
fn initial_state(world: &EngineWorld, id: &str) -> Result<AnimationBlendState, String> {
    let graph = world
        .get::<AnimationBlendGraph>(id)
        .ok_or("Entity has no blend graph")?;
    Ok(AnimationBlendState {
        playing: graph.autoplay,
        clips: graph
            .nodes
            .iter()
            .filter_map(|(node_id, node)| match node {
                BlendNode::Clip { clip } => Some((
                    node_id.clone(),
                    BlendClipState {
                        clip: clip.clone(),
                        position_ticks: 0,
                        cycles: 0,
                    },
                )),
                _ => None,
            })
            .collect(),
        sampled_parameters: BTreeMap::new(),
        weights: BTreeMap::new(),
        sampled_tick: world.tick(),
    })
}
fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if crate::animation_controller::owns(world, id) {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    if world.get::<AnimationBlendState>(id).is_none() {
        reset_blend_graph(world, id)?;
    }
    Ok(())
}
fn ensure_state_with_joints(
    world: &mut EngineWorld,
    id: &str,
    joints: &crate::rig::RigJoints,
) -> Result<(), String> {
    if crate::animation_controller::owns(world, id) {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    if world.get::<AnimationBlendState>(id).is_none() {
        let state = initial_state(world, id)?;
        commit_sample_with_joints(world, id, state, None, joints)?;
    }
    Ok(())
}
fn commit_sample(
    world: &mut EngineWorld,
    id: &str,
    state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
) -> Result<(), String> {
    let joints = crate::rig::joints(world, id);
    commit_sample_with_joints(world, id, state, previous_clips, &joints)
}
fn commit_sample_with_joints(
    world: &mut EngineWorld,
    id: &str,
    mut state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    joints: &crate::rig::RigJoints,
) -> Result<(), String> {
    let graph = world
        .get::<AnimationBlendGraph>(id)
        .ok_or("Entity has no blend graph")?;
    if world.get::<RigState>(id).is_some() || world.get::<crate::AnimationMachine>(id).is_some() {
        return Err("Blend graph has conflicting playback authority".into());
    }
    let rig = world.get::<Rig>(id).ok_or("Blend graph requires Rig")?;
    // The ordinary end-of-tick validator is too late for malformed live keys:
    // the shared sampler assumes nonempty, correctly sized validated tracks.
    crate::rig::validate_rig(rig)?;
    let values = world
        .get::<AnimationParameters>(id)
        .ok_or("Blend graph requires AnimationParameters")?;
    for (_, rest) in joints.values() {
        crate::rig::validate_pose(rest)?;
    }
    let names = joints.keys().map(String::as_str).collect();
    validate_blend_graph(graph)?;
    validate_mapping(graph, rig, values, &names)?;
    validate_clocks(graph, rig, &state)?;
    state.sampled_parameters = parameters(graph, values)?;
    let evaluated = eval::evaluate(graph, rig, joints, &state)?;
    commit_evaluated_with_joints(world, id, state, evaluated, previous_clips, joints)
}
fn commit_evaluated_with_joints(
    world: &mut EngineWorld,
    id: &str,
    mut state: AnimationBlendState,
    mut evaluated: eval::Evaluated,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    joints: &crate::rig::RigJoints,
) -> Result<(), String> {
    state.weights = evaluated.weights;
    state.sampled_tick = world.tick();
    validate_state(&state)?;
    let root_motion = crate::root_motion::prepare_sample(
        world,
        id,
        &state,
        previous_clips,
        &mut evaluated.poses,
    )?;
    let modifiers = crate::ik::prepare_sample(world, id, &mut evaluated.poses)?;
    // Complete validation precedes writes. All target transforms are guaranteed
    // by Joint's required component and checked here for direct helper callers.
    for name in evaluated.poses.keys() {
        if world.get::<Transform>(&joints[name].0).is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit(world)?;
    if let Some(current) = world.get_mut::<AnimationBlendState>(id) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    if let Some(output) = root_motion {
        world.insert(id, output)?;
    }
    for (name, pose) in evaluated.poses {
        *world.get_mut::<Transform>(&joints[&name].0).unwrap() = pose;
    }
    Ok(())
}
/// Initialize or reset all leaf clocks and sample current numeric parameters.
pub fn reset_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if crate::animation_controller::owns(world, id) {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    let state = initial_state(world, id)?;
    commit_sample(world, id, state, None)
}
/// Resample without advancing clocks. Useful after a parameter edit while paused.
pub fn sample_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    commit_sample(
        world,
        id,
        world.get::<AnimationBlendState>(id).unwrap().clone(),
        None,
    )
}
pub fn pause_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    world.get_mut::<AnimationBlendState>(id).unwrap().playing = false;
    crate::root_motion::clear_output(world, id)
}
pub fn resume_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    world.get_mut::<AnimationBlendState>(id).unwrap().playing = true;
    Ok(())
}
/// Seek every leaf to the same elapsed tick: loops use modulo and cycle count;
/// one-shots clamp. This does not change playing and emits no events.
pub fn seek_blend_graph(world: &mut EngineWorld, id: &str, tick: u64) -> Result<(), String> {
    if tick > MAX_TICK {
        return Err("Blend seek exceeds maximum tick".into());
    }
    ensure_state(world, id)?;
    let mut state = world.get::<AnimationBlendState>(id).unwrap().clone();
    let rig = world.get::<Rig>(id).ok_or("Blend graph requires Rig")?;
    validate_clocks(world.get::<AnimationBlendGraph>(id).unwrap(), rig, &state)?;
    for clock in state.clips.values_mut() {
        let clip = rig
            .clips
            .get(&clock.clip)
            .ok_or("Blend clock references missing clip")?;
        if clip.looped {
            clock.position_ticks = (tick % clip.duration_ticks as u64) as u32;
            clock.cycles = tick / clip.duration_ticks as u64;
        } else {
            clock.position_ticks = tick.min(clip.duration_ticks as u64) as u32;
            clock.cycles = 0;
        }
    }
    commit_sample(world, id, state, None)
}
/// Restart one leaf independently without resetting locomotion or changing pause.
pub fn restart_blend_clip(world: &mut EngineWorld, id: &str, node: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let mut state = world.get::<AnimationBlendState>(id).unwrap().clone();
    let clock = state
        .clips
        .get_mut(node)
        .ok_or("Restart requires a clip leaf node ID")?;
    clock.position_ticks = 0;
    clock.cycles = 0;
    commit_sample(world, id, state, None)
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    for id in world.query::<AnimationBlendGraph>() {
        ensure_state(world, &id)?;
    }
    Ok(())
}
const PARALLEL_BLEND_THRESHOLD: usize = 8;

struct PendingBlendStep {
    id: String,
    state: AnimationBlendState,
    previous_clips: Option<BTreeMap<String, BlendClipState>>,
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    crate::animation_controller::update(world, context)?;
    update_graphs_with_mode(world, true)
}

fn update_graphs_with_mode(world: &mut EngineWorld, parallel: bool) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    let graph_ids = world.query::<AnimationBlendGraph>();
    if graph_ids.is_empty() {
        return Ok(());
    }
    let by_rig = crate::rig::joints_by_rig(world);
    let empty_joints = crate::rig::RigJoints::new();
    let use_parallel = parallel
        && graph_ids.len() >= PARALLEL_BLEND_THRESHOLD
        && crate::parallel::worker_count() > 1;
    if !use_parallel {
        for id in graph_ids {
            let rig_joints = by_rig.get(&id).unwrap_or(&empty_joints);
            ensure_state_with_joints(world, &id, rig_joints)?;
            {
                let state = world.get::<AnimationBlendState>(&id).unwrap();
                if !state.playing || !world.is_entity_active(&id) {
                    crate::root_motion::clear_output(world, &id)?;
                    continue;
                }
            }
            let mut state = world.get::<AnimationBlendState>(&id).unwrap().clone();
            let previous_clips = world
                .get::<crate::RootMotion>(&id)
                .is_some()
                .then(|| state.clips.clone());
            let rig = world.get::<Rig>(&id).ok_or("Blend graph requires Rig")?;
            validate_clocks(world.get::<AnimationBlendGraph>(&id).unwrap(), rig, &state)?;
            for clock in state.clips.values_mut() {
                let clip = &rig.clips[&clock.clip];
                let next = clock.position_ticks + 1;
                if clip.looped && next >= clip.duration_ticks {
                    clock.position_ticks = 0;
                    clock.cycles = clock
                        .cycles
                        .checked_add(1)
                        .filter(|c| *c <= MAX_TICK)
                        .ok_or("Blend cycle limit")?;
                } else {
                    clock.position_ticks = next.min(clip.duration_ticks);
                }
            }
            commit_sample_with_joints(world, &id, state, previous_clips.as_ref(), rig_joints)?;
        }
        return Ok(());
    }

    // Phase 1: sequential initialization, validation, clock advancement, and parameter sampling.
    let mut pending = Vec::with_capacity(graph_ids.len());
    for id in graph_ids {
        let rig_joints = by_rig.get(&id).unwrap_or(&empty_joints);
        ensure_state_with_joints(world, &id, rig_joints)?;
        {
            let state = world.get::<AnimationBlendState>(&id).unwrap();
            if !state.playing || !world.is_entity_active(&id) {
                crate::root_motion::clear_output(world, &id)?;
                continue;
            }
        }
        let mut state = world.get::<AnimationBlendState>(&id).unwrap().clone();
        let previous_clips = world
            .get::<crate::RootMotion>(&id)
            .is_some()
            .then(|| state.clips.clone());
        let graph = world
            .get::<AnimationBlendGraph>(&id)
            .ok_or("Entity has no blend graph")?;
        if world.get::<RigState>(&id).is_some()
            || world.get::<crate::AnimationMachine>(&id).is_some()
        {
            return Err("Blend graph has conflicting playback authority".into());
        }
        let rig = world.get::<Rig>(&id).ok_or("Blend graph requires Rig")?;
        validate_clocks(graph, rig, &state)?;
        for clock in state.clips.values_mut() {
            let clip = &rig.clips[&clock.clip];
            let next = clock.position_ticks + 1;
            if clip.looped && next >= clip.duration_ticks {
                clock.position_ticks = 0;
                clock.cycles = clock
                    .cycles
                    .checked_add(1)
                    .filter(|c| *c <= MAX_TICK)
                    .ok_or("Blend cycle limit")?;
            } else {
                clock.position_ticks = next.min(clip.duration_ticks);
            }
        }
        crate::rig::validate_rig(rig)?;
        let values = world
            .get::<AnimationParameters>(&id)
            .ok_or("Blend graph requires AnimationParameters")?;
        for (_, rest) in rig_joints.values() {
            crate::rig::validate_pose(rest)?;
        }
        let names = rig_joints.keys().map(String::as_str).collect();
        validate_blend_graph(graph)?;
        validate_mapping(graph, rig, values, &names)?;
        validate_clocks(graph, rig, &state)?;
        state.sampled_parameters = parameters(graph, values)?;
        pending.push(PendingBlendStep {
            id,
            state,
            previous_clips,
        });
    }
    if pending.is_empty() {
        return Ok(());
    }
    if pending.len() < PARALLEL_BLEND_THRESHOLD {
        for step in pending {
            let rig_joints = by_rig.get(&step.id).unwrap_or(&empty_joints);
            let graph = world.get::<AnimationBlendGraph>(&step.id).unwrap();
            let rig = world.get::<Rig>(&step.id).unwrap();
            let evaluated = eval::evaluate(graph, rig, rig_joints, &step.state)?;
            commit_evaluated_with_joints(
                world,
                &step.id,
                step.state,
                evaluated,
                step.previous_clips.as_ref(),
                rig_joints,
            )?;
        }
        return Ok(());
    }

    // Phase 2: evaluate independent blend graphs concurrently into disjoint output slots.
    let mut evaluated: Vec<Option<eval::Evaluated>> = (0..pending.len()).map(|_| None).collect();
    {
        let mut inputs = Vec::with_capacity(pending.len());
        for step in &pending {
            let graph = world
                .get::<AnimationBlendGraph>(&step.id)
                .ok_or("Entity has no blend graph")?;
            let rig = world
                .get::<Rig>(&step.id)
                .ok_or("Blend graph requires Rig")?;
            let rig_joints = by_rig.get(&step.id).unwrap_or(&empty_joints);
            inputs.push((graph, rig, rig_joints));
        }
        crate::parallel::try_for_each_chunk_mut(&mut evaluated, 2, |start, out_chunk| {
            for (offset, slot) in out_chunk.iter_mut().enumerate() {
                let idx = start + offset;
                let (graph, rig, rig_joints) = inputs[idx];
                *slot = Some(eval::evaluate(graph, rig, rig_joints, &pending[idx].state)?);
            }
            Ok::<(), String>(())
        })?;
    }

    // Phase 3: sequential root motion, IK, and world writes in ascending UUID order.
    for (step, eval_opt) in pending.into_iter().zip(evaluated) {
        let rig_joints = by_rig.get(&step.id).unwrap_or(&empty_joints);
        commit_evaluated_with_joints(
            world,
            &step.id,
            step.state,
            eval_opt.expect("evaluated blend graph"),
            step.previous_clips.as_ref(),
            rig_joints,
        )?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendState>()
        && !world.has_component_type::<AnimationBlendGraph>()
    {
        return Ok(());
    }
    for (id, _) in world.iter::<AnimationBlendState>() {
        if world.get::<AnimationBlendGraph>(id).is_none()
            && !crate::animation_controller::owns(world, id)
        {
            return Err("Blend state has no graph/controller authority".into());
        }
    }
    let mut by_rig: Option<BTreeMap<String, crate::rig::RigJoints>> = None;
    let empty_joints = crate::rig::RigJoints::new();
    for (id, graph) in world.iter::<AnimationBlendGraph>() {
        if world.get::<RigState>(id).is_some() || world.get::<crate::AnimationMachine>(id).is_some()
        {
            return Err("Blend graph has conflicting playback authority".into());
        }
        // A graph spawned after this system is a valid pending initialization.
        let Some(state) = world.get::<AnimationBlendState>(id) else {
            continue;
        };
        validate_state(state)?;
        let rig = world.get::<Rig>(id).ok_or("Blend graph requires Rig")?;
        validate_clocks(graph, rig, state)?;
        if state.sampled_tick > world.tick()
            || parameter_names(graph)
                != state
                    .sampled_parameters
                    .keys()
                    .map(String::as_str)
                    .collect()
        {
            return Err("Blend observation has invalid sample tick or parameter keys".into());
        }
        let joints = by_rig
            .get_or_insert_with(|| crate::rig::joints_by_rig(world))
            .get(id)
            .unwrap_or(&empty_joints);
        let mut evaluated = eval::evaluate(graph, rig, joints, state)?;
        crate::root_motion::strip_pose(world, id, &mut evaluated.poses)?;
        crate::ik::validate_sample(world, id, &mut evaluated.poses)?;
        if evaluated.weights != state.weights {
            return Err("Blend reported weights disagree with sampled parameters".into());
        }
        for (name, pose) in evaluated.poses {
            if world.get::<Transform>(&joints[&name].0) != Some(&pose) {
                return Err(
                    "Blend joint pose disagrees with checkpointed clocks and sampled parameters"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

/// Sample an explicit graph through the same evaluator as standalone playback.
pub(crate) type GraphPoses = BTreeMap<String, Transform>;
pub(crate) type GraphWeights = BTreeMap<String, BTreeMap<String, f32>>;
// Controller admission checked every graph and its rig before any clocks
// advanced. Incoming and outgoing samples still need their own clock checks.
pub(crate) fn evaluate_controller_graph(
    rig: &Rig,
    joints: &crate::rig::RigJoints,
    graph: &AnimationBlendGraph,
    state: &AnimationBlendState,
) -> Result<(GraphPoses, GraphWeights), String> {
    validate_clocks(graph, rig, state)?;
    let evaluated = eval::evaluate(graph, rig, joints, state)?;
    Ok((evaluated.poses, evaluated.weights))
}

#[cfg(test)]
mod parallel_tests {
    use super::*;
    use crate::{AnimationProperty, JointTrack, Keyframe, RigClip};

    #[test]
    fn parallel_multi_blend_graph_evaluation_matches_sequential_bit_exact() {
        let make_clips_and_graph = || {
            let mut clips = BTreeMap::new();
            clips.insert(
                "idle".into(),
                RigClip {
                    duration_ticks: 8,
                    looped: true,
                    tracks: vec![JointTrack {
                        joint: "hips".into(),
                        property: AnimationProperty::Translation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0],
                            },
                            Keyframe {
                                tick: 8,
                                value: vec![0.0, 0.2, 0.0],
                            },
                        ],
                    }],
                    markers: Vec::new(),
                },
            );
            clips.insert(
                "run".into(),
                RigClip {
                    duration_ticks: 10,
                    looped: true,
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                                Keyframe {
                                    tick: 5,
                                    value: vec![2.0, 0.5, -1.0],
                                },
                                Keyframe {
                                    tick: 10,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0, 1.0],
                                },
                                Keyframe {
                                    tick: 10,
                                    value: vec![
                                        0.0,
                                        std::f32::consts::FRAC_1_SQRT_2,
                                        0.0,
                                        std::f32::consts::FRAC_1_SQRT_2,
                                    ],
                                },
                            ],
                        },
                    ],
                    markers: Vec::new(),
                },
            );

            let mut nodes = BTreeMap::new();
            nodes.insert(
                "idle_leaf".into(),
                BlendNode::Clip {
                    clip: "idle".into(),
                },
            );
            nodes.insert("run_leaf".into(), BlendNode::Clip { clip: "run".into() });
            nodes.insert(
                "locomotion".into(),
                BlendNode::Blend1d {
                    parameter: "speed".into(),
                    samples: vec![
                        BlendSample {
                            position: 0.0,
                            node: "idle_leaf".into(),
                        },
                        BlendSample {
                            position: 1.0,
                            node: "run_leaf".into(),
                        },
                    ],
                },
            );
            let graph = AnimationBlendGraph {
                root: "locomotion".into(),
                nodes,
                autoplay: true,
            };
            (clips, graph)
        };

        type PoseBits = ([u32; 3], [u32; 4], [u32; 3]);
        type TickSnapshot = (Vec<AnimationBlendState>, Vec<PoseBits>);
        let run_mode = |parallel: bool| -> Vec<TickSnapshot> {
            let (clips, graph) = make_clips_and_graph();
            let mut entities = BTreeMap::new();
            let mut graph_ids = Vec::new();
            let mut joint_ids = Vec::new();
            for i in 0..12_u32 {
                let id = format!("00000000-0000-4000-8000-00001000{:04x}", i + 1);
                let hips_id = format!("00000000-0000-4000-8000-00001100{:04x}", i + 1);
                let spine_id = format!("00000000-0000-4000-8000-00001200{:04x}", i + 1);
                let rig = Rig {
                    autoplay: None,
                    clips: clips.clone(),
                };
                let mut g = graph.clone();
                g.autoplay = i != 11;
                let mut params = BTreeMap::new();
                params.insert(
                    "speed".into(),
                    AnimationParameter::Number(f64::from(i) / 11.0),
                );
                let anim_params = AnimationParameters { values: params };
                entities.insert(
                    id.clone(),
                    engine_model::EntityDef {
                        label: format!("actor_{i}"),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (crate::RIG.into(), serde_json::to_value(rig).unwrap()),
                            (
                                ANIMATION_BLEND_GRAPH.into(),
                                serde_json::to_value(g).unwrap(),
                            ),
                            (
                                crate::ANIMATION_PARAMETERS.into(),
                                serde_json::to_value(anim_params).unwrap(),
                            ),
                        ]),
                    },
                );
                let hips_joint = Joint {
                    rig: id.clone(),
                    name: "hips".into(),
                    rest: Transform::default(),
                };
                entities.insert(
                    hips_id.clone(),
                    engine_model::EntityDef {
                        label: format!("hips_{i}"),
                        parent: Some(id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                crate::JOINT.into(),
                                serde_json::to_value(hips_joint).unwrap(),
                            ),
                        ]),
                    },
                );
                let spine_joint = Joint {
                    rig: id.clone(),
                    name: "spine".into(),
                    rest: Transform::default(),
                };
                entities.insert(
                    spine_id.clone(),
                    engine_model::EntityDef {
                        label: format!("spine_{i}"),
                        parent: Some(id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                crate::JOINT.into(),
                                serde_json::to_value(spine_joint).unwrap(),
                            ),
                        ]),
                    },
                );
                graph_ids.push(id);
                joint_ids.push(hips_id);
                joint_ids.push(spine_id);
            }

            let mut builder = EngineBuilder::new();
            builder.add_plugin(crate::FeaturesPlugin).unwrap();
            let engine = builder
                .build(
                    engine_model::Scene {
                        schema_version: 1,
                        id: "11000000-0000-4000-8000-000000000002".into(),
                        label: "parallel blend parity".into(),
                        entities,
                    },
                    1,
                )
                .unwrap();

            let mut snapshots = Vec::new();
            let _ = engine
                .edited_candidate(|world| {
                    initialize(world)?;

                    for _ in 0..15 {
                        update_graphs_with_mode(world, parallel)?;
                        let states: Vec<AnimationBlendState> = graph_ids
                            .iter()
                            .map(|id| world.get::<AnimationBlendState>(id).unwrap().clone())
                            .collect();
                        let transforms = joint_ids
                            .iter()
                            .map(|jid| {
                                let t = world.get::<Transform>(jid).unwrap();
                                (
                                    t.translation.map(f32::to_bits),
                                    t.rotation.map(f32::to_bits),
                                    t.scale.map(f32::to_bits),
                                )
                            })
                            .collect();
                        snapshots.push((states, transforms));
                    }
                    Ok(())
                })
                .unwrap();
            snapshots
        };

        let seq = run_mode(false);
        let par = run_mode(true);
        assert_eq!(seq.len(), par.len());
        for (tick, (s, p)) in seq.iter().zip(par.iter()).enumerate() {
            assert_eq!(s, p, "blend graph parallel parity mismatch on tick {tick}");
        }
    }
}
