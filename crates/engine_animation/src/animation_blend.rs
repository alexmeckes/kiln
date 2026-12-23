//! Authored bounded pose graphs. All leaf clocks are checkpointed and advance once
//! per fixed tick, even when invisible. Graphs deliberately emit no rig markers:
//! local blend weights do not establish a unique gameplay-event contribution.
#[cfg(test)]
use crate::Joint;
use crate::{AnimationParameter, AnimationParameters, Rig, RigState};
use engine_core::{
    Component, EngineBuilder, EngineWorld, EntityHandle, MAX_TICK, TickContext, Transform,
};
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
#[inline]
fn valid_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 96 {
        return false;
    }
    if s.is_ascii() {
        s.bytes().all(|b| b >= 0x20 && b != 0x7f)
    } else {
        !s.chars().any(char::is_control)
    }
}
const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;
const SAFE_WIRE_F64_LIMIT: f64 = 9_007_199_254_740_991.0;
const SAFE_WIRE_U64_LIMIT: u64 = 9_007_199_254_740_991;
const MAX_BLEND_SCRATCH_CAP: usize = 64;

#[derive(Default)]
struct BlendUpdateScratch {
    graph_handles: Vec<EntityHandle>,
    pose_slots: Vec<Vec<Transform>>,
    weight_slots: Vec<eval::CompactBlendWeights>,
}

std::thread_local! {
    static BLEND_EVAL_SCRATCH: std::cell::RefCell<eval::BlendEvalScratch> =
        std::cell::RefCell::new(eval::BlendEvalScratch::default());
    static BLEND_UPDATE_SCRATCH: std::cell::RefCell<BlendUpdateScratch> =
        std::cell::RefCell::new(BlendUpdateScratch::default());
}

fn graph_runtime_eligible(graph: &AnimationBlendGraph) -> bool {
    graph.nodes.values().all(|node| match node {
        BlendNode::Clip { .. } => true,
        BlendNode::Blend1d { samples, .. } => samples
            .iter()
            .all(|s| s.position.abs() < SAFE_WIRE_F32_LIMIT),
        BlendNode::Blend2d { samples, .. } => samples.iter().all(|s| {
            s.position[0].abs() < SAFE_WIRE_F32_LIMIT && s.position[1].abs() < SAFE_WIRE_F32_LIMIT
        }),
        BlendNode::Layer { weight, .. } => match weight {
            BlendWeight::Constant { value } => value.abs() < SAFE_WIRE_F32_LIMIT,
            BlendWeight::Parameter { .. } => true,
        },
    })
}

fn blend_state_runtime_eligible(state: &AnimationBlendState) -> bool {
    state.sampled_tick <= SAFE_WIRE_U64_LIMIT
        && state
            .clips
            .values()
            .all(|c| c.cycles <= SAFE_WIRE_U64_LIMIT)
        && state
            .sampled_parameters
            .values()
            .all(|v| v.is_finite() && v.abs() <= SAFE_WIRE_F64_LIMIT)
        && state
            .weights
            .values()
            .all(|m| m.values().all(|w| w.abs() < SAFE_WIRE_F32_LIMIT))
}

fn for_each_child<'a, E>(
    node: &'a BlendNode,
    mut f: impl FnMut(&'a str) -> Result<(), E>,
) -> Result<(), E> {
    match node {
        BlendNode::Clip { .. } => Ok(()),
        BlendNode::Blend1d { samples, .. } => {
            for s in samples {
                f(s.node.as_str())?;
            }
            Ok(())
        }
        BlendNode::Blend2d { samples, .. } => {
            for s in samples {
                f(s.node.as_str())?;
            }
            Ok(())
        }
        BlendNode::Layer { base, overlay, .. } => {
            f(base.as_str())?;
            f(overlay.as_str())
        }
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
    let mut param_buf = [""; 65];
    let mut param_count = 0usize;
    fn record_param<'a>(buf: &mut [&'a str; 65], count: &mut usize, p: &'a str) -> bool {
        if buf[..*count].contains(&p) {
            return true;
        }
        if *count >= 64 {
            return false;
        }
        buf[*count] = p;
        *count += 1;
        true
    }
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
                let dup = samples
                    .iter()
                    .enumerate()
                    .any(|(i, s)| samples[..i].iter().any(|o| o.node == s.node));
                if !valid_name(parameter)
                    || !(2..=16).contains(&samples.len())
                    || dup
                    || samples
                        .iter()
                        .any(|s| !s.position.is_finite() || s.position.abs() > 1e6)
                    || samples.windows(2).any(|p| p[0].position >= p[1].position)
                {
                    return Err("1D blends require a named numeric parameter and 2..16 distinct children at strictly ascending finite positions within ±1000000".into());
                }
                if !record_param(&mut param_buf, &mut param_count, parameter.as_str()) {
                    return Err(
                        "Blend graph references more than 64 distinct numeric parameters".into(),
                    );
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
                if !record_param(&mut param_buf, &mut param_count, parameters[0].as_str())
                    || !record_param(&mut param_buf, &mut param_count, parameters[1].as_str())
                {
                    return Err(
                        "Blend graph references more than 64 distinct numeric parameters".into(),
                    );
                }
            }
            BlendNode::Layer {
                base,
                overlay,
                mask,
                weight,
                ..
            } => {
                let dup = mask
                    .iter()
                    .enumerate()
                    .any(|(i, m)| mask[..i].iter().any(|o| o == m));
                if base == overlay
                    || mask.is_empty()
                    || mask.len() > 128
                    || dup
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
                    BlendWeight::Parameter { parameter } => {
                        if !valid_name(parameter) {
                            return Err("Invalid layer parameter name".into());
                        }
                        if !record_param(&mut param_buf, &mut param_count, parameter.as_str()) {
                            return Err(
                                "Blend graph references more than 64 distinct numeric parameters"
                                    .into(),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        for_each_child(node, |child| -> Result<(), String> {
            if !graph.nodes.contains_key(child) {
                Err("Blend graph references a missing node".into())
            } else {
                Ok(())
            }
        })?;
    }
    if leaves == 0 || leaves > MAX_LEAVES {
        return Err("Blend graph requires 1..32 clip leaves".into());
    }
    // Memoize subtree depth using fixed stack arrays (graph has <= MAX_NODES=64, depth <= MAX_DEPTH=16).
    struct Dfs<'a> {
        graph: &'a AnimationBlendGraph,
        stack: [&'a str; MAX_DEPTH + 1],
        stack_len: usize,
        depths: [(&'a str, usize); MAX_NODES],
        depths_len: usize,
    }
    impl<'a> Dfs<'a> {
        fn visit(&mut self, id: &'a str) -> Result<usize, String> {
            for &(k, d) in &self.depths[..self.depths_len] {
                if k == id {
                    return Ok(d);
                }
            }
            if self.stack[..self.stack_len].contains(&id) {
                return Err("Blend graph must be acyclic".into());
            }
            if self.stack_len >= MAX_DEPTH {
                return Err("Blend graph depth exceeds 16 nodes".into());
            }
            self.stack[self.stack_len] = id;
            self.stack_len += 1;
            let mut depth = 1usize;
            for_each_child(&self.graph.nodes[id], |child| {
                depth = depth.max(1 + self.visit(child)?);
                Ok::<(), String>(())
            })?;
            if depth > MAX_DEPTH {
                return Err("Blend graph depth exceeds 16 nodes".into());
            }
            self.stack_len -= 1;
            self.depths[self.depths_len] = (id, depth);
            self.depths_len += 1;
            Ok(depth)
        }
    }
    let mut dfs = Dfs {
        graph,
        stack: [""; MAX_DEPTH + 1],
        stack_len: 0,
        depths: [("", 0); MAX_NODES],
        depths_len: 0,
    };
    dfs.visit(&graph.root)?;
    if dfs.depths_len != graph.nodes.len() {
        return Err("Every blend node must be reachable from the root".into());
    }
    Ok(())
}

fn parameter_names_match(graph: &AnimationBlendGraph, sampled: &BTreeMap<String, f64>) -> bool {
    let mut seen = [""; 64];
    let mut seen_count = 0usize;
    for node in graph.nodes.values() {
        match node {
            BlendNode::Blend1d { parameter, .. }
            | BlendNode::Layer {
                weight: BlendWeight::Parameter { parameter },
                ..
            } => {
                if !sampled.contains_key(parameter) {
                    return false;
                }
                if !seen[..seen_count].contains(&parameter.as_str()) {
                    if seen_count >= 64 {
                        return false;
                    }
                    seen[seen_count] = parameter.as_str();
                    seen_count += 1;
                }
            }
            BlendNode::Blend2d { parameters, .. } => {
                for parameter in parameters {
                    if !sampled.contains_key(parameter) {
                        return false;
                    }
                    if !seen[..seen_count].contains(&parameter.as_str()) {
                        if seen_count >= 64 {
                            return false;
                        }
                        seen[seen_count] = parameter.as_str();
                        seen_count += 1;
                    }
                }
            }
            _ => {}
        }
    }
    seen_count == sampled.len()
}

/// Validate graph mapping and sample referenced numeric parameters into a sorted stack
/// buffer (zero heap allocations).
fn validate_mapping_and_sample_params_stack<'a>(
    graph: &'a AnimationBlendGraph,
    rig: &Rig,
    values: &AnimationParameters,
    joints: &[crate::rig::DenseJoint],
    out: &mut [(&'a str, f64); 64],
) -> Result<usize, String> {
    if rig.autoplay.is_some() {
        return Err("Blend graph owns playback; Rig.autoplay must be null".into());
    }
    let mut len = 0usize;
    let mut push_param = |parameter: &'a str| -> Result<(), String> {
        if out[..len].iter().any(|&(k, _)| k == parameter) {
            return Ok(());
        }
        if len >= 64 {
            return Err("Blend graph references more than 64 distinct numeric parameters".into());
        }
        match values.values.get(parameter) {
            Some(AnimationParameter::Number(value)) if value.is_finite() && value.abs() <= 1e12 => {
                out[len] = (parameter, *value);
                len += 1;
                Ok(())
            }
            _ => Err(format!(
                "Blend parameter {parameter} must be a finite Number within ±1e12"
            )),
        }
    };
    for node in graph.nodes.values() {
        match node {
            BlendNode::Clip { clip } if !rig.clips.contains_key(clip) => {
                return Err(format!("Blend leaf references missing rig clip {clip}"));
            }
            BlendNode::Layer { mask, weight, .. } => {
                if mask.iter().any(|n| {
                    joints
                        .binary_search_by(|j| j.name.as_ref().cmp(n.as_str()))
                        .is_err()
                }) {
                    return Err("Blend mask names a missing rig joint".into());
                }
                if let BlendWeight::Parameter { parameter } = weight {
                    push_param(parameter.as_str())?;
                }
            }
            BlendNode::Blend1d { parameter, .. } => {
                push_param(parameter.as_str())?;
            }
            BlendNode::Blend2d { parameters, .. } => {
                for parameter in parameters {
                    push_param(parameter.as_str())?;
                }
            }
            _ => {}
        }
    }
    out[..len].sort_unstable_by(|a, b| a.0.cmp(b.0));
    Ok(len)
}

fn write_sampled_parameters_in_place(sampled: &[(&str, f64)], dst: &mut BTreeMap<String, f64>) {
    if dst.len() == sampled.len()
        && dst
            .keys()
            .zip(sampled.iter())
            .all(|(k, &(name, _))| k.as_str() == name)
    {
        for (slot, &(_, val)) in dst.values_mut().zip(sampled.iter()) {
            *slot = val;
        }
        return;
    }
    dst.clear();
    for &(name, val) in sampled {
        dst.insert(name.to_owned(), val);
    }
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
    validate_mapping_with_options(graph, rig, values, joints, false)
}
pub(crate) fn validate_mapping_with_options(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    values: &AnimationParameters,
    joints: &BTreeSet<&str>,
    skip_unhydrated_clips: bool,
) -> Result<(), String> {
    if rig.autoplay.is_some() {
        return Err("Blend graph owns playback; Rig.autoplay must be null".into());
    }
    parameters(graph, values)?;
    for node in graph.nodes.values() {
        match node {
            BlendNode::Clip { clip } if !skip_unhydrated_clips && !rig.clips.contains_key(clip) => {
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
enum ValidationGraph<'a> {
    Live(&'a AnimationBlendGraph),
    Decoded(std::rc::Rc<AnimationBlendGraph>),
}

impl std::ops::Deref for ValidationGraph<'_> {
    type Target = AnimationBlendGraph;

    fn deref(&self) -> &AnimationBlendGraph {
        match self {
            Self::Live(graph) => graph,
            Self::Decoded(graph) => graph,
        }
    }
}

fn validation_graph<'a>(
    context: &'a ValidationContext<'_>,
    id: &str,
) -> Result<Option<ValidationGraph<'a>>, String> {
    if let Some(graph) = context.runtime_component::<AnimationBlendGraph>(id, ANIMATION_BLEND_GRAPH)
    {
        return Ok(Some(ValidationGraph::Live(graph)));
    }
    Ok(context
        .decode::<AnimationBlendGraph>(id, ANIMATION_BLEND_GRAPH)?
        .map(ValidationGraph::Decoded))
}

fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut joints_by_rig: Option<BTreeMap<String, BTreeSet<String>>> = None;
    let empty_names: BTreeSet<String> = BTreeSet::new();
    for (id, entity) in &context.scene().entities {
        let Some(graph) = validation_graph(context, id).ok().flatten() else {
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
            let values = crate::animation_machine::validation_parameters(context, id)?
                .ok_or("Blend graph requires AnimationParameters")?;
            let needs_joint_names = graph
                .nodes
                .values()
                .any(|node| matches!(node, BlendNode::Layer { .. }));
            let names_owned = if needs_joint_names {
                joints_by_rig
                    .get_or_insert_with(|| {
                        let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
                        for joint_id in context.scene().entities.keys() {
                            if let Ok(Some(joint)) = crate::rig::validation_joint(context, joint_id)
                            {
                                grouped
                                    .entry(joint.rig.clone())
                                    .or_default()
                                    .insert(joint.name.clone());
                            }
                        }
                        grouped
                    })
                    .get(id)
                    .unwrap_or(&empty_names)
            } else {
                &empty_names
            };
            let names: BTreeSet<&str> = names_owned.iter().map(String::as_str).collect();
            let skip_unhydrated = crate::rig::rig_has_unhydrated_clips(&rig)
                && !crate::rig::rig_raw_clips_explicitly_empty(context, id);
            validate_mapping_with_options(&graph, &rig, &values, &names, skip_unhydrated)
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
    builder.enable_runtime_component_validation::<AnimationBlendGraph>(
        ANIMATION_BLEND_GRAPH,
        graph_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationBlendGraph>(ANIMATION_BLEND_GRAPH)?;
    builder.enable_runtime_component_validation::<AnimationBlendState>(
        ANIMATION_BLEND_STATE,
        blend_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationBlendState>(ANIMATION_BLEND_STATE)?;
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
fn commit_sample(
    world: &mut EngineWorld,
    id: &str,
    state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
) -> Result<(), String> {
    let joints = crate::rig::joints(world, id);
    let mut scratch = eval::BlendEvalScratch::default();
    commit_sample_with_joints(world, id, state, previous_clips, &joints, &mut scratch)
}
fn commit_sample_with_joints(
    world: &mut EngineWorld,
    id: &str,
    mut state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    joints: &crate::rig::RigJoints,
    scratch: &mut eval::BlendEvalScratch,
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
    let evaluated = eval::evaluate_with_scratch(graph, rig, joints, &state, scratch)?;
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
const PARALLEL_BLEND_THRESHOLD: usize = 4;

/// Pure scalar clock & parameter plan for advancing one blend graph without cloning
/// `AnimationBlendState` (`clips`, `sampled_parameters`, `weights` BTreeMaps).
struct PendingBlendPlan {
    handle: EntityHandle,
    leaf_count: usize,
    /// Next `(position_ticks, cycles)` in canonical `state.clips` BTreeMap iteration order.
    next_clocks: [(u32, u64); MAX_LEAVES],
    previous_clips: Option<BTreeMap<String, BlendClipState>>,
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    crate::animation_controller::update(world, context)?;
    update_graphs_with_mode(world, true)
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    crate::animation_controller::update_parallel(world, context, out)?;
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    let mut graph_handles = Vec::new();
    for (handle, _) in world.iter_handles::<AnimationBlendGraph>()? {
        graph_handles.push(handle);
    }
    if graph_handles.is_empty() {
        return Ok(());
    }
    let has_any_root_motion = world.has_component_type::<crate::RootMotion>();
    let has_any_ik = world.has_component_type::<crate::TwoBoneIk>()
        || world.has_component_type::<crate::FullBodyIk>()
        || world.has_component_type::<crate::FootPlant>()
        || world.has_component_type::<crate::JointConstraint>();
    let dense_table = crate::rig::take_dense_rig_table_read(world)?;
    let mut scratch = BLEND_EVAL_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    let result = (|| -> Result<(), String> {
        let mut poses_buf = Vec::new();
        let mut weights_buf = eval::CompactBlendWeights::default();
        let mut blend_state_writes = Vec::new();
        let mut root_motion_writes = Vec::new();
        let mut transform_writes = Vec::new();

        for handle in graph_handles {
            if world
                .get_by_handle::<crate::AnimationController>(handle)?
                .is_some()
            {
                return Err("Use controller helpers for controller-owned playback".into());
            }
            let id = world.entity_id(handle)?.ok_or("Unknown blend entity")?;
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(handle)?
                .ok_or("Entity has no blend graph")?;
            let (rig_joints, rest_poses, clip_bindings) = dense_table.rig_for_handle(handle);

            let (mut state, freshly_initialized) =
                match world.get_by_handle::<AnimationBlendState>(handle)? {
                    Some(existing) => (existing.clone(), false),
                    None => (
                        AnimationBlendState {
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
                        },
                        true,
                    ),
                };

            let active = world.is_entity_active(id)?;
            if !state.playing || !active {
                if freshly_initialized {
                    stage_blend_commit_parallel(
                        world,
                        handle,
                        id,
                        graph,
                        state,
                        None,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        has_any_root_motion,
                        has_any_ik,
                        &mut poses_buf,
                        &mut weights_buf,
                        &mut scratch,
                        &mut blend_state_writes,
                        &mut root_motion_writes,
                        &mut transform_writes,
                        out,
                    )?;
                } else if has_any_root_motion
                    && let Some(output) =
                        crate::root_motion::prepare_clear_output(world, id, &state, Some(graph))?
                {
                    root_motion_writes.push((id.to_owned(), output));
                }
                continue;
            }

            if world.get_by_handle::<RigState>(handle)?.is_some()
                || world
                    .get_by_handle::<crate::AnimationMachine>(handle)?
                    .is_some()
            {
                return Err("Blend graph has conflicting playback authority".into());
            }
            let rig = world
                .get_by_handle::<Rig>(handle)?
                .ok_or("Blend graph requires Rig")?;
            validate_clocks(graph, rig, &state)?;
            let previous_clips = (has_any_root_motion
                && world.get_by_handle::<crate::RootMotion>(handle)?.is_some())
            .then(|| state.clips.clone());
            for clock in state.clips.values_mut() {
                let clip = &rig.clips[&clock.clip];
                let next = clock.position_ticks + 1;
                if clip.looped && next >= clip.duration_ticks {
                    clock.cycles = clock
                        .cycles
                        .checked_add(1)
                        .filter(|c| *c <= MAX_TICK)
                        .ok_or("Blend cycle limit")?;
                    clock.position_ticks = 0;
                } else {
                    clock.position_ticks = next.min(clip.duration_ticks);
                }
            }
            stage_blend_commit_parallel(
                world,
                handle,
                id,
                graph,
                state,
                previous_clips.as_ref(),
                rig_joints,
                rest_poses,
                clip_bindings,
                has_any_root_motion,
                has_any_ik,
                &mut poses_buf,
                &mut weights_buf,
                &mut scratch,
                &mut blend_state_writes,
                &mut root_motion_writes,
                &mut transform_writes,
                out,
            )?;
        }

        if !blend_state_writes.is_empty() {
            out.set_components(blend_state_writes)?;
        }
        if !root_motion_writes.is_empty() {
            out.set_components(root_motion_writes)?;
        }
        if !transform_writes.is_empty() {
            out.set_components(transform_writes)?;
        }
        Ok(())
    })();
    BLEND_EVAL_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    crate::rig::return_dense_rig_table(dense_table);
    result
}

#[allow(clippy::too_many_arguments)]
fn stage_blend_commit_parallel(
    world: &engine_core::ReadWorld<'_>,
    handle: EntityHandle,
    id: &str,
    graph: &AnimationBlendGraph,
    mut state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    joints: &[crate::rig::DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[crate::rig::DenseClipBinding],
    has_any_root_motion: bool,
    has_any_ik: bool,
    poses_buf: &mut Vec<Transform>,
    weights_buf: &mut eval::CompactBlendWeights,
    scratch: &mut eval::BlendEvalScratch,
    blend_state_writes: &mut Vec<(String, AnimationBlendState)>,
    root_motion_writes: &mut Vec<(String, crate::RootMotionState)>,
    transform_writes: &mut Vec<(String, Transform)>,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if world.get_by_handle::<RigState>(handle)?.is_some()
        || world
            .get_by_handle::<crate::AnimationMachine>(handle)?
            .is_some()
    {
        return Err("Blend graph has conflicting playback authority".into());
    }
    let rig = world
        .get_by_handle::<Rig>(handle)?
        .ok_or("Blend graph requires Rig")?;
    let bindings_valid = crate::rig::validate_rig_with_dense(rig, joints, clip_bindings)?;
    let values = world
        .get_by_handle::<AnimationParameters>(handle)?
        .ok_or("Blend graph requires AnimationParameters")?;
    for rest in rest_poses {
        crate::rig::validate_pose(rest)?;
    }
    validate_blend_graph(graph)?;
    let mut sampled_buf = [("", 0.0f64); 64];
    let sampled_len =
        validate_mapping_and_sample_params_stack(graph, rig, values, joints, &mut sampled_buf)?;
    validate_clocks(graph, rig, &state)?;
    let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
    let mut leaf_len = 0usize;
    for (k, c) in &state.clips {
        leaf_ticks[leaf_len] = (k.as_str(), c.position_ticks);
        leaf_len += 1;
    }
    eval::evaluate_dense_with_scratch(
        graph,
        rig,
        joints,
        rest_poses,
        clip_bindings,
        bindings_valid,
        &leaf_ticks[..leaf_len],
        &sampled_buf[..sampled_len],
        poses_buf,
        weights_buf,
        scratch,
    )?;
    weights_buf.validate()?;
    write_sampled_parameters_in_place(&sampled_buf[..sampled_len], &mut state.sampled_parameters);
    weights_buf.write_into(graph, &mut state.weights);
    state.sampled_tick = world.tick();
    validate_state(&state)?;

    let has_root_motion =
        has_any_root_motion && world.get_by_handle::<crate::RootMotion>(handle)?.is_some();
    let has_ik = has_any_ik && crate::ik::owns_rig_read(world, id)?;
    if !has_ik {
        let root_motion = if has_root_motion {
            crate::root_motion::prepare_sample_slice(
                world,
                id,
                &state,
                previous_clips,
                joints,
                poses_buf,
            )?
        } else {
            None
        };
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        blend_state_writes.push((id.to_owned(), state));
        if let Some(output) = root_motion {
            root_motion_writes.push((id.to_owned(), output));
        }
        for (joint, pose) in joints.iter().zip(poses_buf.iter()) {
            transform_writes.push((joint.entity_id.to_string(), pose.clone()));
        }
        return Ok(());
    }

    let mut pose_map: BTreeMap<String, Transform> = joints
        .iter()
        .zip(poses_buf.iter().cloned())
        .map(|(j, pose)| (j.name.to_string(), pose))
        .collect();
    let root_motion = if has_root_motion {
        crate::root_motion::prepare_sample(world, id, &state, previous_clips, &mut pose_map)?
    } else {
        None
    };
    let modifiers = crate::ik::prepare_sample(world, id, &mut pose_map)?;
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit_parallel(out)?;
    blend_state_writes.push((id.to_owned(), state));
    if let Some(output) = root_motion {
        root_motion_writes.push((id.to_owned(), output));
    }
    for joint in joints {
        if let Some(pose) = pose_map.remove(joint.name.as_ref()) {
            transform_writes.push((joint.entity_id.to_string(), pose));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn ensure_state_with_dense_joints(
    world: &mut EngineWorld,
    handle: EntityHandle,
    joints: &[crate::rig::DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[crate::rig::DenseClipBinding],
    poses_buf: &mut Vec<Transform>,
    weights_buf: &mut eval::CompactBlendWeights,
    scratch: &mut eval::BlendEvalScratch,
) -> Result<(), String> {
    if world
        .get_by_handle::<crate::AnimationController>(handle)
        .is_some()
    {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    if world.get_by_handle::<AnimationBlendState>(handle).is_none() {
        let id = world.entity_id(handle).unwrap().to_owned();
        let state = initial_state(world, &id)?;
        commit_initial_sample_dense(
            world,
            handle,
            &id,
            state,
            joints,
            rest_poses,
            clip_bindings,
            poses_buf,
            weights_buf,
            scratch,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn commit_initial_sample_dense(
    world: &mut EngineWorld,
    handle: EntityHandle,
    id: &str,
    mut state: AnimationBlendState,
    joints: &[crate::rig::DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[crate::rig::DenseClipBinding],
    poses_buf: &mut Vec<Transform>,
    weights_buf: &mut eval::CompactBlendWeights,
    scratch: &mut eval::BlendEvalScratch,
) -> Result<(), String> {
    {
        let graph = world
            .get_by_handle::<AnimationBlendGraph>(handle)
            .ok_or("Entity has no blend graph")?;
        if world.get_by_handle::<RigState>(handle).is_some()
            || world
                .get_by_handle::<crate::AnimationMachine>(handle)
                .is_some()
        {
            return Err("Blend graph has conflicting playback authority".into());
        }
        let rig = world
            .get_by_handle::<Rig>(handle)
            .ok_or("Blend graph requires Rig")?;
        let bindings_valid = crate::rig::validate_rig_with_dense(rig, joints, clip_bindings)?;
        let values = world
            .get_by_handle::<AnimationParameters>(handle)
            .ok_or("Blend graph requires AnimationParameters")?;
        for rest in rest_poses {
            crate::rig::validate_pose(rest)?;
        }
        validate_blend_graph(graph)?;
        let mut sampled_buf = [("", 0.0f64); 64];
        let sampled_len =
            validate_mapping_and_sample_params_stack(graph, rig, values, joints, &mut sampled_buf)?;
        validate_clocks(graph, rig, &state)?;
        let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
        let mut leaf_len = 0usize;
        for (k, c) in &state.clips {
            leaf_ticks[leaf_len] = (k.as_str(), c.position_ticks);
            leaf_len += 1;
        }
        eval::evaluate_dense_with_scratch(
            graph,
            rig,
            joints,
            rest_poses,
            clip_bindings,
            bindings_valid,
            &leaf_ticks[..leaf_len],
            &sampled_buf[..sampled_len],
            poses_buf,
            weights_buf,
            scratch,
        )?;
        weights_buf.validate()?;
        write_sampled_parameters_in_place(
            &sampled_buf[..sampled_len],
            &mut state.sampled_parameters,
        );
        weights_buf.write_into(graph, &mut state.weights);
        state.sampled_tick = world.tick();
        validate_state(&state)?;
    }

    let has_root_motion = world.get_by_handle::<crate::RootMotion>(handle).is_some();
    let has_ik = crate::ik::owns_rig(world, id);
    if !has_root_motion && !has_ik {
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
            *current = state;
        } else {
            world.insert(id, state)?;
        }
        for (joint, pose) in joints.iter().zip(poses_buf.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }
    if has_root_motion && !has_ik {
        let root_motion =
            crate::root_motion::prepare_sample_slice(world, id, &state, None, joints, poses_buf)?;
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
            *current = state;
        } else {
            world.insert(id, state)?;
        }
        if let Some(output) = root_motion {
            world.insert(id, output)?;
        }
        for (joint, pose) in joints.iter().zip(poses_buf.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = joints
        .iter()
        .zip(poses_buf.iter().cloned())
        .map(|(j, pose)| (j.name.to_string(), pose))
        .collect();
    let root_motion = crate::root_motion::prepare_sample(world, id, &state, None, &mut pose_map)?;
    let modifiers = crate::ik::prepare_sample(world, id, &mut pose_map)?;
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit(world)?;
    if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    if let Some(output) = root_motion {
        world.insert(id, output)?;
    }
    for (joint, (_, pose)) in joints.iter().zip(pose_map) {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn evaluate_plan_dense(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    values: &AnimationParameters,
    cur_state: &AnimationBlendState,
    plan: &PendingBlendPlan,
    joints: &[crate::rig::DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[crate::rig::DenseClipBinding],
    dst_poses: &mut Vec<Transform>,
    dst_weights: &mut eval::CompactBlendWeights,
    scratch: &mut eval::BlendEvalScratch,
) -> Result<(), String> {
    let bindings_valid = crate::rig::validate_rig_with_dense(rig, joints, clip_bindings)?;
    for rest in rest_poses {
        crate::rig::validate_pose(rest)?;
    }
    validate_blend_graph(graph)?;
    let mut sampled_buf = [("", 0.0f64); 64];
    let sampled_len =
        validate_mapping_and_sample_params_stack(graph, rig, values, joints, &mut sampled_buf)?;
    let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
    for (i, (node_id, _)) in cur_state.clips.iter().enumerate() {
        leaf_ticks[i] = (node_id.as_str(), plan.next_clocks[i].0);
    }
    eval::evaluate_dense_with_scratch(
        graph,
        rig,
        joints,
        rest_poses,
        clip_bindings,
        bindings_valid,
        &leaf_ticks[..plan.leaf_count],
        &sampled_buf[..sampled_len],
        dst_poses,
        dst_weights,
        scratch,
    )?;
    dst_weights.validate()
}

#[allow(clippy::too_many_arguments)]
fn commit_plan_in_place_dense(
    world: &mut EngineWorld,
    plan: &PendingBlendPlan,
    poses: &mut [Transform],
    compact_weights: &eval::CompactBlendWeights,
    joints: &[crate::rig::DenseJoint],
    has_any_root_motion: bool,
    has_any_ik: bool,
) -> Result<(), String> {
    let tick = world.tick();
    if tick > MAX_TICK {
        return Err("Invalid bounded animation blend observation state".into());
    }
    let has_root_motion = has_any_root_motion
        && world
            .get_by_handle::<crate::RootMotion>(plan.handle)
            .is_some();
    let has_ik = has_any_ik && crate::ik::owns_rig(world, world.entity_id(plan.handle).unwrap());

    if !has_root_motion && !has_ik {
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        // Sample current parameters onto stack (already validated in evaluate_plan_dense).
        let mut param_keys = [("", 0.0f64); 64];
        let param_len = {
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(plan.handle)
                .unwrap();
            let rig = world.get_by_handle::<Rig>(plan.handle).unwrap();
            let values = world
                .get_by_handle::<AnimationParameters>(plan.handle)
                .unwrap();
            let len = validate_mapping_and_sample_params_stack(
                graph,
                rig,
                values,
                joints,
                &mut param_keys,
            )?;
            // Copy parameter values into a local buffer before borrowing `world` mutably.
            let _ = len;
            len
        };
        // Fast in-place update of AnimationBlendState without cloning BTreeMaps or Strings.
        // We need `graph` (immutable) and `state` (mutable). Check if existing keys already match
        // so we can avoid cloning `graph`!
        let mut param_vals = [0.0f64; 64];
        let mut keys_match_params = {
            let cur = world
                .get_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            cur.sampled_parameters.len() == param_len
                && cur
                    .sampled_parameters
                    .keys()
                    .zip(param_keys[..param_len].iter())
                    .all(|(k, &(name, _))| k.as_str() == name)
        };
        for (dst, &(_, v)) in param_vals[..param_len]
            .iter_mut()
            .zip(param_keys[..param_len].iter())
        {
            *dst = v;
        }

        // Check whether existing `weights` map keys already match the graph structure so we can
        // update all f32 weights in-place without cloning `graph`.
        let weights_match = {
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(plan.handle)
                .unwrap();
            let cur = world
                .get_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            if cur.weights.len() != compact_weights.nodes.len() {
                false
            } else {
                let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
                for (i, (k, v)) in graph.nodes.iter().enumerate() {
                    graph_nodes[i] = (k.as_str(), Some(v));
                }
                let mut ok = true;
                for &(node_idx, _, len) in &compact_weights.nodes {
                    let (node_name, node_def) = graph_nodes[usize::from(node_idx)];
                    let Some(child_map) = cur.weights.get(node_name) else {
                        ok = false;
                        break;
                    };
                    if child_map.len() != usize::from(len) {
                        ok = false;
                        break;
                    }
                    match node_def.unwrap() {
                        BlendNode::Blend1d { samples, .. } => {
                            if samples.iter().any(|s| !child_map.contains_key(&s.node)) {
                                ok = false;
                                break;
                            }
                        }
                        BlendNode::Blend2d { samples, .. } => {
                            if samples.iter().any(|s| !child_map.contains_key(&s.node)) {
                                ok = false;
                                break;
                            }
                        }
                        BlendNode::Layer { base, overlay, .. } => {
                            if !child_map.contains_key(base) || !child_map.contains_key(overlay) {
                                ok = false;
                                break;
                            }
                        }
                        BlendNode::Clip { .. } => unreachable!(),
                    }
                }
                ok
            }
        };

        if keys_match_params && weights_match {
            // Map compact_weights entries to BTreeMap iteration order of `cur.weights` in one stack pass.
            // Because `BTreeMap` iterates keys in sorted order, collect the sorted value array per node!
            let mut sorted_weights_buf = [0.0f32; MAX_NODES * 16];
            let mut sorted_len = 0usize;
            {
                let graph = world
                    .get_by_handle::<AnimationBlendGraph>(plan.handle)
                    .unwrap();
                let cur = world
                    .get_by_handle::<AnimationBlendState>(plan.handle)
                    .unwrap();
                let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
                for (i, (k, v)) in graph.nodes.iter().enumerate() {
                    graph_nodes[i] = (k.as_str(), Some(v));
                }
                for (w_node_name, child_map) in &cur.weights {
                    // Find matching node in compact_weights.
                    let &(node_idx, start, len) = compact_weights
                        .nodes
                        .iter()
                        .find(|&&(ni, _, _)| graph_nodes[usize::from(ni)].0 == w_node_name.as_str())
                        .unwrap();
                    let node_def = graph_nodes[usize::from(node_idx)].1.unwrap();
                    let entries = &compact_weights.entries
                        [usize::from(start)..usize::from(start) + usize::from(len)];
                    for child_name in child_map.keys() {
                        let w = match node_def {
                            BlendNode::Blend1d { samples, .. } => samples
                                .iter()
                                .zip(entries.iter())
                                .find_map(|(s, &w)| (s.node == *child_name).then_some(w))
                                .unwrap(),
                            BlendNode::Blend2d { samples, .. } => samples
                                .iter()
                                .zip(entries.iter())
                                .find_map(|(s, &w)| (s.node == *child_name).then_some(w))
                                .unwrap(),
                            BlendNode::Layer { base, overlay, .. } => {
                                if *child_name == *base {
                                    entries[0]
                                } else {
                                    debug_assert_eq!(*child_name, *overlay);
                                    entries[1]
                                }
                            }
                            BlendNode::Clip { .. } => unreachable!(),
                        };
                        sorted_weights_buf[sorted_len] = w;
                        sorted_len += 1;
                    }
                }
            }
            let current = world
                .get_mut_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            for (clock, &(pos, cyc)) in current
                .clips
                .values_mut()
                .zip(plan.next_clocks[..plan.leaf_count].iter())
            {
                clock.position_ticks = pos;
                clock.cycles = cyc;
            }
            for (slot, &val) in current
                .sampled_parameters
                .values_mut()
                .zip(param_vals[..param_len].iter())
            {
                *slot = val;
            }
            let mut cursor = 0usize;
            for child_map in current.weights.values_mut() {
                for slot in child_map.values_mut() {
                    *slot = sorted_weights_buf[cursor];
                    cursor += 1;
                }
            }
            current.sampled_tick = tick;
        } else {
            // Cold fallback: keys changed (e.g., first tick after structural edit).
            keys_match_params = false;
            let _ = keys_match_params;
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(plan.handle)
                .unwrap()
                .clone();
            let values = world
                .get_by_handle::<AnimationParameters>(plan.handle)
                .unwrap()
                .clone();
            let new_params = parameters(&graph, &values)?;
            let current = world
                .get_mut_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            for (clock, &(pos, cyc)) in current
                .clips
                .values_mut()
                .zip(plan.next_clocks[..plan.leaf_count].iter())
            {
                clock.position_ticks = pos;
                clock.cycles = cyc;
            }
            current.sampled_parameters = new_params;
            compact_weights.write_into(&graph, &mut current.weights);
            current.sampled_tick = tick;
        }
        for (joint, pose) in joints.iter().zip(poses.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }

    // RootMotion / IK path: build candidate AnimationBlendState before mutating world.
    let id = world.entity_id(plan.handle).unwrap().to_owned();
    let mut state = {
        let graph = world
            .get_by_handle::<AnimationBlendGraph>(plan.handle)
            .unwrap();
        let values = world
            .get_by_handle::<AnimationParameters>(plan.handle)
            .unwrap();
        let mut s = world
            .get_by_handle::<AnimationBlendState>(plan.handle)
            .unwrap()
            .clone();
        for (clock, &(pos, cyc)) in s
            .clips
            .values_mut()
            .zip(plan.next_clocks[..plan.leaf_count].iter())
        {
            clock.position_ticks = pos;
            clock.cycles = cyc;
        }
        s.sampled_parameters = parameters(graph, values)?;
        compact_weights.write_into(graph, &mut s.weights);
        s.sampled_tick = tick;
        validate_state(&s)?;
        s
    };
    if has_root_motion && !has_ik {
        let root_motion = crate::root_motion::prepare_sample_slice(
            world,
            &id,
            &state,
            plan.previous_clips.as_ref(),
            joints,
            poses,
        )?;
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        *world
            .get_mut_by_handle::<AnimationBlendState>(plan.handle)
            .unwrap() = state;
        if let Some(output) = root_motion {
            world.insert(&id, output)?;
        }
        for (joint, pose) in joints.iter().zip(poses.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = joints
        .iter()
        .zip(poses.iter().cloned())
        .map(|(j, pose)| (j.name.to_string(), pose))
        .collect();
    let root_motion = crate::root_motion::prepare_sample(
        world,
        &id,
        &state,
        plan.previous_clips.as_ref(),
        &mut pose_map,
    )?;
    let modifiers = crate::ik::prepare_sample(world, &id, &mut pose_map)?;
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit(world)?;
    state.sampled_tick = tick;
    *world
        .get_mut_by_handle::<AnimationBlendState>(plan.handle)
        .unwrap() = state;
    if let Some(output) = root_motion {
        world.insert(&id, output)?;
    }
    for (joint, (_, pose)) in joints.iter().zip(pose_map) {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn prepare_blend_plan(
    world: &mut EngineWorld,
    handle: EntityHandle,
    joints: &[crate::rig::DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[crate::rig::DenseClipBinding],
    has_activation: bool,
    has_any_root_motion: bool,
    poses_buf: &mut Vec<Transform>,
    weights_buf: &mut eval::CompactBlendWeights,
    scratch: &mut eval::BlendEvalScratch,
) -> Result<Option<PendingBlendPlan>, String> {
    ensure_state_with_dense_joints(
        world,
        handle,
        joints,
        rest_poses,
        clip_bindings,
        poses_buf,
        weights_buf,
        scratch,
    )?;
    {
        let state = world.get_by_handle::<AnimationBlendState>(handle).unwrap();
        let active = !has_activation || world.is_entity_active(world.entity_id(handle).unwrap());
        if !state.playing || !active {
            if has_any_root_motion && world.get_by_handle::<crate::RootMotion>(handle).is_some() {
                let id = world.entity_id(handle).unwrap().to_owned();
                crate::root_motion::clear_output(world, &id)?;
            }
            return Ok(None);
        }
    }
    let graph = world
        .get_by_handle::<AnimationBlendGraph>(handle)
        .ok_or("Entity has no blend graph")?;
    if world.get_by_handle::<RigState>(handle).is_some()
        || world
            .get_by_handle::<crate::AnimationMachine>(handle)
            .is_some()
    {
        return Err("Blend graph has conflicting playback authority".into());
    }
    let rig = world
        .get_by_handle::<Rig>(handle)
        .ok_or("Blend graph requires Rig")?;
    let state = world.get_by_handle::<AnimationBlendState>(handle).unwrap();
    validate_clocks(graph, rig, state)?;

    let mut next_clocks = [(0u32, 0u64); MAX_LEAVES];
    let mut leaf_count = 0usize;
    for clock in state.clips.values() {
        let clip = &rig.clips[&clock.clip];
        let next = clock.position_ticks + 1;
        let (pos, cyc) = if clip.looped && next >= clip.duration_ticks {
            let cycles = clock
                .cycles
                .checked_add(1)
                .filter(|c| *c <= MAX_TICK)
                .ok_or("Blend cycle limit")?;
            (0u32, cycles)
        } else {
            (next.min(clip.duration_ticks), clock.cycles)
        };
        next_clocks[leaf_count] = (pos, cyc);
        leaf_count += 1;
    }
    let previous_clips = (has_any_root_motion
        && world.get_by_handle::<crate::RootMotion>(handle).is_some())
    .then(|| state.clips.clone());

    Ok(Some(PendingBlendPlan {
        handle,
        leaf_count,
        next_clocks,
        previous_clips,
    }))
}

fn update_graphs_with_mode(world: &mut EngineWorld, parallel: bool) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    let mut update_scratch = BLEND_UPDATE_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    });
    update_scratch.graph_handles.clear();
    for (handle, _) in world.iter_handles::<AnimationBlendGraph>() {
        update_scratch.graph_handles.push(handle);
    }
    let graph_count = update_scratch.graph_handles.len();
    if graph_count == 0 {
        BLEND_UPDATE_SCRATCH.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = update_scratch;
            }
        });
        return Ok(());
    }
    let has_activation = world.has_activation_overrides();
    let has_any_root_motion = world.has_component_type::<crate::RootMotion>();
    let has_any_ik = world.has_component_type::<crate::TwoBoneIk>()
        || world.has_component_type::<crate::FullBodyIk>()
        || world.has_component_type::<crate::FootPlant>()
        || world.has_component_type::<crate::JointConstraint>();
    let dense_table = crate::rig::take_dense_rig_table(world);
    let mut scratch = BLEND_EVAL_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    if update_scratch.pose_slots.is_empty() {
        update_scratch.pose_slots.push(Vec::new());
    }
    if update_scratch.weight_slots.is_empty() {
        update_scratch
            .weight_slots
            .push(eval::CompactBlendWeights::default());
    }
    let result = (|| -> Result<(), String> {
        let active_handles = &update_scratch.graph_handles[..graph_count];
        let use_parallel = parallel
            && graph_count >= PARALLEL_BLEND_THRESHOLD
            && crate::parallel::worker_count() > 1;
        if !use_parallel {
            let poses_buf = &mut update_scratch.pose_slots[0];
            let weights_buf = &mut update_scratch.weight_slots[0];
            for &handle in active_handles {
                let (rig_joints, rest_poses, clip_bindings) = dense_table.rig_for_handle(handle);
                let Some(plan) = prepare_blend_plan(
                    world,
                    handle,
                    rig_joints,
                    rest_poses,
                    clip_bindings,
                    has_activation,
                    has_any_root_motion,
                    poses_buf,
                    weights_buf,
                    &mut scratch,
                )?
                else {
                    continue;
                };
                {
                    let graph = world.get_by_handle::<AnimationBlendGraph>(handle).unwrap();
                    let rig = world.get_by_handle::<Rig>(handle).unwrap();
                    let values = world
                        .get_by_handle::<AnimationParameters>(handle)
                        .ok_or("Blend graph requires AnimationParameters")?;
                    let cur_state = world.get_by_handle::<AnimationBlendState>(handle).unwrap();
                    evaluate_plan_dense(
                        graph,
                        rig,
                        values,
                        cur_state,
                        &plan,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        poses_buf,
                        weights_buf,
                        &mut scratch,
                    )?;
                }
                commit_plan_in_place_dense(
                    world,
                    &plan,
                    poses_buf,
                    weights_buf,
                    rig_joints,
                    has_any_root_motion,
                    has_any_ik,
                )?;
            }
            return Ok(());
        }

        // Phase 1: sequential initialization and scalar clock advancement in canonical handle order.
        let mut pending = Vec::with_capacity(graph_count);
        for &handle in active_handles {
            let (rig_joints, rest_poses, clip_bindings) = dense_table.rig_for_handle(handle);
            if let Some(plan) = prepare_blend_plan(
                world,
                handle,
                rig_joints,
                rest_poses,
                clip_bindings,
                has_activation,
                has_any_root_motion,
                &mut update_scratch.pose_slots[0],
                &mut update_scratch.weight_slots[0],
                &mut scratch,
            )? {
                pending.push(plan);
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        if pending.len() < PARALLEL_BLEND_THRESHOLD {
            let poses_buf = &mut update_scratch.pose_slots[0];
            let weights_buf = &mut update_scratch.weight_slots[0];
            for plan in &pending {
                let (rig_joints, rest_poses, clip_bindings) =
                    dense_table.rig_for_handle(plan.handle);
                {
                    let graph = world
                        .get_by_handle::<AnimationBlendGraph>(plan.handle)
                        .unwrap();
                    let rig = world.get_by_handle::<Rig>(plan.handle).unwrap();
                    let values = world
                        .get_by_handle::<AnimationParameters>(plan.handle)
                        .ok_or("Blend graph requires AnimationParameters")?;
                    let cur_state = world
                        .get_by_handle::<AnimationBlendState>(plan.handle)
                        .unwrap();
                    evaluate_plan_dense(
                        graph,
                        rig,
                        values,
                        cur_state,
                        plan,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        poses_buf,
                        weights_buf,
                        &mut scratch,
                    )?;
                }
                commit_plan_in_place_dense(
                    world,
                    plan,
                    poses_buf,
                    weights_buf,
                    rig_joints,
                    has_any_root_motion,
                    has_any_ik,
                )?;
            }
            return Ok(());
        }

        // Phase 2: validate and evaluate independent blend graphs concurrently into reused slots.
        if update_scratch.pose_slots.len() < pending.len() {
            update_scratch
                .pose_slots
                .resize_with(pending.len(), Vec::new);
        }
        if update_scratch.weight_slots.len() < pending.len() {
            update_scratch
                .weight_slots
                .resize_with(pending.len(), eval::CompactBlendWeights::default);
        }
        {
            let mut inputs = Vec::with_capacity(pending.len());
            for plan in &pending {
                let graph = world
                    .get_by_handle::<AnimationBlendGraph>(plan.handle)
                    .ok_or("Entity has no blend graph")?;
                let rig = world
                    .get_by_handle::<Rig>(plan.handle)
                    .ok_or("Blend graph requires Rig")?;
                let values = world
                    .get_by_handle::<AnimationParameters>(plan.handle)
                    .ok_or("Blend graph requires AnimationParameters")?;
                let cur_state = world
                    .get_by_handle::<AnimationBlendState>(plan.handle)
                    .unwrap();
                let (rig_joints, rest_poses, clip_bindings) =
                    dense_table.rig_for_handle(plan.handle);
                inputs.push((
                    graph,
                    rig,
                    values,
                    cur_state,
                    rig_joints,
                    rest_poses,
                    clip_bindings,
                ));
            }
            // Pair reused pose & weight buffers into disjoint per-rig slots without reallocating.
            let mut paired: Vec<(Vec<Transform>, eval::CompactBlendWeights)> = update_scratch
                .pose_slots
                .drain(..pending.len())
                .zip(update_scratch.weight_slots.drain(..pending.len()))
                .collect();
            let par_res =
                crate::parallel::try_for_each_chunk_mut(&mut paired, 1, |start, out_chunk| {
                    let mut chunk_scratch = BLEND_EVAL_SCRATCH.with(|cell| {
                        cell.try_borrow_mut()
                            .map(|mut s| std::mem::take(&mut *s))
                            .unwrap_or_default()
                    });
                    let chunk_res = (|| {
                        for (offset, (dst_poses, dst_weights)) in out_chunk.iter_mut().enumerate() {
                            let idx = start + offset;
                            let (
                                graph,
                                rig,
                                values,
                                cur_state,
                                rig_joints,
                                rest_poses,
                                clip_bindings,
                            ) = inputs[idx];
                            evaluate_plan_dense(
                                graph,
                                rig,
                                values,
                                cur_state,
                                &pending[idx],
                                rig_joints,
                                rest_poses,
                                clip_bindings,
                                dst_poses,
                                dst_weights,
                                &mut chunk_scratch,
                            )?;
                        }
                        Ok::<(), String>(())
                    })();
                    BLEND_EVAL_SCRATCH.with(|cell| {
                        if let Ok(mut s) = cell.try_borrow_mut() {
                            *s = chunk_scratch;
                        }
                    });
                    chunk_res
                });
            for (p, w) in paired {
                update_scratch.pose_slots.push(p);
                update_scratch.weight_slots.push(w);
            }
            par_res?;
        }

        // Phase 3: sequential root motion, IK, and in-place world writes in canonical handle order.
        let tail_start = update_scratch.pose_slots.len() - pending.len();
        for (idx, plan) in pending.iter().enumerate() {
            let (rig_joints, _, _) = dense_table.rig_for_handle(plan.handle);
            let slot_idx = tail_start + idx;
            commit_plan_in_place_dense(
                world,
                plan,
                &mut update_scratch.pose_slots[slot_idx],
                &update_scratch.weight_slots[slot_idx],
                rig_joints,
                has_any_root_motion,
                has_any_ik,
            )?;
        }
        Ok(())
    })();
    crate::rig::return_dense_rig_table(dense_table);
    BLEND_EVAL_SCRATCH.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = scratch;
        }
    });
    if update_scratch.graph_handles.capacity() > MAX_BLEND_SCRATCH_CAP {
        update_scratch.graph_handles.clear();
        update_scratch
            .graph_handles
            .shrink_to(MAX_BLEND_SCRATCH_CAP);
    }
    if update_scratch.pose_slots.len() > MAX_BLEND_SCRATCH_CAP {
        update_scratch.pose_slots.truncate(MAX_BLEND_SCRATCH_CAP);
        update_scratch.pose_slots.shrink_to(MAX_BLEND_SCRATCH_CAP);
    }
    if update_scratch.weight_slots.len() > MAX_BLEND_SCRATCH_CAP {
        update_scratch.weight_slots.truncate(MAX_BLEND_SCRATCH_CAP);
        update_scratch.weight_slots.shrink_to(MAX_BLEND_SCRATCH_CAP);
    }
    BLEND_UPDATE_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = update_scratch;
        }
    });
    result
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendState>()
        && !world.has_component_type::<AnimationBlendGraph>()
    {
        return Ok(());
    }
    for (handle, _) in world.iter_handles::<AnimationBlendState>() {
        if world.get_by_handle::<AnimationBlendGraph>(handle).is_none()
            && world
                .get_by_handle::<crate::AnimationController>(handle)
                .is_none()
        {
            return Err("Blend state has no graph/controller authority".into());
        }
    }
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    let mut dense_table: Option<crate::rig::DenseRigTable> = None;
    let mut scratch = BLEND_EVAL_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    let result = (|| -> Result<(), String> {
        for (handle, graph) in world.iter_handles::<AnimationBlendGraph>() {
            if world.get_by_handle::<RigState>(handle).is_some()
                || world
                    .get_by_handle::<crate::AnimationMachine>(handle)
                    .is_some()
            {
                return Err("Blend graph has conflicting playback authority".into());
            }
            // A graph spawned after this system is a valid pending initialization.
            let Some(state) = world.get_by_handle::<AnimationBlendState>(handle) else {
                continue;
            };
            validate_state(state)?;
            let rig = world
                .get_by_handle::<Rig>(handle)
                .ok_or("Blend graph requires Rig")?;
            validate_clocks(graph, rig, state)?;
            if state.sampled_tick > world.tick()
                || !parameter_names_match(graph, &state.sampled_parameters)
            {
                return Err("Blend observation has invalid sample tick or parameter keys".into());
            }
            let id = world.entity_id(handle).unwrap();
            let table = dense_table.get_or_insert_with(|| crate::rig::take_dense_rig_table(world));
            let (joints, rest_poses, clip_bindings) = table.rig_for_handle(handle);
            eval::validate_dense_with_scratch(
                world,
                id,
                graph,
                rig,
                joints,
                rest_poses,
                clip_bindings,
                state,
                &mut scratch,
            )?;
        }
        Ok(())
    })();
    if let Some(table) = dense_table {
        crate::rig::return_dense_rig_table(table);
    }
    BLEND_EVAL_SCRATCH.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = scratch;
        }
    });
    result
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
                    clips_asset: None,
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
            crate::animation_observations::register(&mut builder).unwrap();
            crate::rig::register(&mut builder).unwrap();
            crate::ik::register(&mut builder).unwrap();
            crate::full_body_ik::register(&mut builder).unwrap();
            crate::animation_machine::register(&mut builder).unwrap();
            crate::animation_blend::register(&mut builder).unwrap();
            crate::animation_controller::register(&mut builder).unwrap();
            crate::root_motion::register(&mut builder).unwrap();
            builder
                .add_startup_system(
                    engine_core::SystemDescriptor::new("anim.init"),
                    |world, ctx| {
                        crate::rig::initialize(world, ctx)?;
                        crate::animation_blend::initialize(world)?;
                        crate::animation_controller::initialize(world)
                    },
                )
                .unwrap();
            builder
                .add_system(
                    engine_core::SystemDescriptor::new("features.animation_blend"),
                    crate::animation_blend::update,
                )
                .unwrap();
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

    #[test]
    fn wave43_indexed_blend_parity_1d_2d_override_additive_and_scratch_reuse() {
        use glam::Quat;

        // Build a 4-joint rig with non-identity rest poses and 5 clips exercising
        // translation, antipodal quaternion rotation, and non-uniform scale.
        let rest_hips = Transform {
            translation: [0.0, 1.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        let rest_spine = Transform {
            translation: [0.0, 0.5, 0.0],
            rotation: Quat::from_rotation_y(0.25).to_array(),
            scale: [1.0, 1.1, 1.0],
        };
        let rest_left_arm = Transform {
            translation: [-0.4, 0.4, 0.0],
            rotation: Quat::from_rotation_z(0.2).to_array(),
            scale: [1.0, 1.0, 1.0],
        };
        let rest_right_arm = Transform {
            translation: [0.4, 0.4, 0.0],
            rotation: Quat::from_rotation_z(-0.2).to_array(),
            scale: [1.0, 1.0, 1.0],
        };

        let joints: crate::rig::RigJoints = BTreeMap::from([
            ("hips".into(), ("j-hips".into(), rest_hips.clone())),
            ("left_arm".into(), ("j-la".into(), rest_left_arm.clone())),
            ("right_arm".into(), ("j-ra".into(), rest_right_arm.clone())),
            ("spine".into(), ("j-spine".into(), rest_spine.clone())),
        ]);

        let make_clip =
            |hips_t: [f32; 3], spine_q: Quat, la_t: [f32; 3], ra_s: [f32; 3]| -> RigClip {
                RigClip {
                    duration_ticks: 10,
                    looped: true,
                    markers: Vec::new(),
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: rest_hips.translation.to_vec(),
                                },
                                Keyframe {
                                    tick: 10,
                                    value: hips_t.to_vec(),
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: rest_spine.rotation.to_vec(),
                                },
                                Keyframe {
                                    tick: 10,
                                    value: spine_q.normalize().to_array().to_vec(),
                                },
                            ],
                        },
                        JointTrack {
                            joint: "left_arm".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: rest_left_arm.translation.to_vec(),
                                },
                                Keyframe {
                                    tick: 10,
                                    value: la_t.to_vec(),
                                },
                            ],
                        },
                        JointTrack {
                            joint: "right_arm".into(),
                            property: AnimationProperty::Scale,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: rest_right_arm.scale.to_vec(),
                                },
                                Keyframe {
                                    tick: 10,
                                    value: ra_s.to_vec(),
                                },
                            ],
                        },
                    ],
                }
            };

        let rig = Rig {
            autoplay: None,
            clips_asset: None,
            clips: BTreeMap::from([
                (
                    "idle".into(),
                    make_clip(
                        [0.0, 1.05, 0.0],
                        Quat::from_rotation_y(0.35),
                        [-0.4, 0.45, 0.0],
                        [1.0, 1.0, 1.0],
                    ),
                ),
                (
                    "walk".into(),
                    make_clip(
                        [0.0, 1.15, 0.8],
                        -Quat::from_rotation_y(0.95), // antipodal hemisphere
                        [-0.45, 0.5, 0.25],
                        [1.05, 1.0, 1.0],
                    ),
                ),
                (
                    "run".into(),
                    make_clip(
                        [0.0, 1.25, 2.2],
                        Quat::from_rotation_x(0.3) * Quat::from_rotation_y(1.1),
                        [-0.5, 0.6, 0.5],
                        [1.15, 1.05, 0.95],
                    ),
                ),
                (
                    "strafe".into(),
                    make_clip(
                        [1.4, 1.1, 0.4],
                        Quat::from_rotation_z(0.5),
                        [-0.3, 0.4, -0.3],
                        [0.95, 1.1, 1.0],
                    ),
                ),
                (
                    "aim".into(),
                    make_clip(
                        [0.0, 1.0, 0.0],
                        Quat::from_rotation_x(-0.4) * Quat::from_rotation_y(0.6),
                        [-0.2, 0.8, 0.6],
                        [1.2, 1.2, 1.2],
                    ),
                ),
            ]),
        };

        let graph = AnimationBlendGraph {
            root: "additive_root".into(),
            autoplay: true,
            nodes: BTreeMap::from([
                (
                    "c_idle".into(),
                    BlendNode::Clip {
                        clip: "idle".into(),
                    },
                ),
                (
                    "c_walk".into(),
                    BlendNode::Clip {
                        clip: "walk".into(),
                    },
                ),
                ("c_run".into(), BlendNode::Clip { clip: "run".into() }),
                (
                    "c_strafe".into(),
                    BlendNode::Clip {
                        clip: "strafe".into(),
                    },
                ),
                ("c_aim".into(), BlendNode::Clip { clip: "aim".into() }),
                (
                    "b1d".into(),
                    BlendNode::Blend1d {
                        parameter: "speed".into(),
                        samples: vec![
                            BlendSample {
                                position: 0.0,
                                node: "c_idle".into(),
                            },
                            BlendSample {
                                position: 1.0,
                                node: "c_walk".into(),
                            },
                            BlendSample {
                                position: 2.0,
                                node: "c_run".into(),
                            },
                        ],
                    },
                ),
                (
                    "b2d".into(),
                    BlendNode::Blend2d {
                        parameters: ["vx".into(), "vy".into()],
                        samples: vec![
                            BlendSample2d {
                                position: [0.0, 0.0],
                                node: "c_idle".into(),
                            },
                            BlendSample2d {
                                position: [1.0, 0.0],
                                node: "c_strafe".into(),
                            },
                            BlendSample2d {
                                position: [0.0, 1.0],
                                node: "c_run".into(),
                            },
                            BlendSample2d {
                                position: [1.0, 1.0],
                                node: "b1d".into(),
                            },
                        ],
                        triangles: vec![[0, 1, 2], [1, 3, 2]],
                    },
                ),
                (
                    "override_layer".into(),
                    BlendNode::Layer {
                        base: "b2d".into(),
                        overlay: "c_aim".into(),
                        mask: vec!["spine".into(), "right_arm".into()],
                        weight: BlendWeight::Parameter {
                            parameter: "aim_override".into(),
                        },
                        mode: BlendLayerMode::Override,
                    },
                ),
                (
                    "additive_root".into(),
                    BlendNode::Layer {
                        base: "override_layer".into(),
                        overlay: "c_aim".into(),
                        mask: vec!["spine".into(), "left_arm".into()],
                        weight: BlendWeight::Parameter {
                            parameter: "aim_add".into(),
                        },
                        mode: BlendLayerMode::Additive,
                    },
                ),
            ]),
        };
        validate_blend_graph(&graph).unwrap();

        // Direct reference BTreeMap evaluator matching the exact specification.
        let reference_eval = |state: &AnimationBlendState| -> BTreeMap<String, Transform> {
            let sample = |node_id: &str, clip: &str| {
                crate::rig::sample_clip_poses_from_joints(
                    &joints,
                    &rig.clips[clip],
                    state.clips[node_id].position_ticks,
                )
                .unwrap()
            };
            let interp_map = |a: &BTreeMap<String, Transform>,
                              b: &BTreeMap<String, Transform>,
                              amount: f32|
             -> BTreeMap<String, Transform> {
                a.iter()
                    .map(|(n, p)| (n.clone(), crate::rig::blend_pose(p, &b[n], amount)))
                    .collect()
            };
            let p_idle = sample("c_idle", "idle");
            let p_walk = sample("c_walk", "walk");
            let p_run = sample("c_run", "run");
            let p_strafe = sample("c_strafe", "strafe");
            let p_aim = sample("c_aim", "aim");

            let speed = state.sampled_parameters["speed"];
            let p_b1d = if speed <= 0.0 {
                p_idle.clone()
            } else if speed >= 2.0 {
                p_run.clone()
            } else if speed < 1.0 {
                interp_map(&p_idle, &p_walk, speed as f32)
            } else {
                interp_map(&p_walk, &p_run, (speed - 1.0) as f32)
            };

            let BlendNode::Blend2d {
                samples, triangles, ..
            } = &graph.nodes["b2d"]
            else {
                unreachable!()
            };
            let sel = space::select(
                samples,
                triangles,
                [
                    state.sampled_parameters["vx"],
                    state.sampled_parameters["vy"],
                ],
            );
            let sample_maps = [&p_idle, &p_strafe, &p_run, &p_b1d];
            let contributors = sel.as_slice();
            let (first, mut total) = contributors[0];
            let mut p_b2d = sample_maps[first].clone();
            for &(idx, w) in &contributors[1..] {
                let next = total + w;
                p_b2d = interp_map(&p_b2d, sample_maps[idx], w / next);
                total = next;
            }

            let ov_w = state.sampled_parameters["aim_override"].clamp(0., 1.) as f32;
            let mut p_ov = p_b2d;
            for name in ["spine", "right_arm"] {
                let cur = p_ov.get_mut(name).unwrap();
                *cur = crate::rig::blend_pose(cur, &p_aim[name], ov_w);
            }

            let add_w = state.sampled_parameters["aim_add"].clamp(0., 1.) as f32;
            let mut p_add = p_ov;
            for name in ["spine", "left_arm"] {
                let cur = p_add.get_mut(name).unwrap();
                *cur = eval::additive_pose(cur, &p_aim[name], &joints[name].1, add_w);
            }
            p_add
        };

        type JointPoseBits = (String, [u32; 3], [u32; 4], [u32; 3]);
        let pose_bits = |map: &BTreeMap<String, Transform>| -> Vec<JointPoseBits> {
            map.iter()
                .map(|(k, t)| {
                    (
                        k.clone(),
                        t.translation.map(f32::to_bits),
                        t.rotation.map(f32::to_bits),
                        t.scale.map(f32::to_bits),
                    )
                })
                .collect()
        };

        let cases = [
            // (speed, vx, vy, aim_override, aim_add, tick)
            (0.0, 0.0, 0.0, 0.0, 0.0, 3_u32),
            (0.37, 0.25, 0.45, 0.5, 0.65, 5_u32),
            (1.62, 0.8, 0.7, 1.0, 1.0, 7_u32),
            (2.0, 1.5, 0.5, 0.25, 0.0, 9_u32), // outside-domain clamped 2D blend
        ];

        let mut scratch = eval::BlendEvalScratch::default();
        let mut warmed_cap = 0usize;
        for rep in 0..4 {
            for (case_idx, &(speed, vx, vy, aim_override, aim_add, tick)) in
                cases.iter().enumerate()
            {
                let state = AnimationBlendState {
                    playing: true,
                    clips: BTreeMap::from([
                        (
                            "c_idle".into(),
                            BlendClipState {
                                clip: "idle".into(),
                                position_ticks: tick,
                                cycles: 0,
                            },
                        ),
                        (
                            "c_walk".into(),
                            BlendClipState {
                                clip: "walk".into(),
                                position_ticks: tick,
                                cycles: 0,
                            },
                        ),
                        (
                            "c_run".into(),
                            BlendClipState {
                                clip: "run".into(),
                                position_ticks: tick,
                                cycles: 0,
                            },
                        ),
                        (
                            "c_strafe".into(),
                            BlendClipState {
                                clip: "strafe".into(),
                                position_ticks: tick,
                                cycles: 0,
                            },
                        ),
                        (
                            "c_aim".into(),
                            BlendClipState {
                                clip: "aim".into(),
                                position_ticks: tick,
                                cycles: 0,
                            },
                        ),
                    ]),
                    sampled_parameters: BTreeMap::from([
                        ("speed".into(), speed),
                        ("vx".into(), vx),
                        ("vy".into(), vy),
                        ("aim_override".into(), aim_override),
                        ("aim_add".into(), aim_add),
                    ]),
                    weights: BTreeMap::new(),
                    sampled_tick: tick as u64,
                };

                let evaluated =
                    eval::evaluate_with_scratch(&graph, &rig, &joints, &state, &mut scratch)
                        .unwrap();
                let expected = reference_eval(&state);
                assert_eq!(
                    pose_bits(&evaluated.poses),
                    pose_bits(&expected),
                    "bit-exact mismatch for rep={rep} case={case_idx}"
                );
                if rep == 0 && case_idx == 0 {
                    warmed_cap = scratch.pose_arena_capacity();
                    assert!(warmed_cap >= graph.nodes.len() * joints.len());
                } else {
                    assert_eq!(
                        scratch.pose_arena_capacity(),
                        warmed_cap,
                        "pose_arena must not reallocate across repeated evaluations"
                    );
                }
            }
        }

        // Direct unit check on slice helpers: interpolate_into, interpolate_in_place, additive_into.
        let a = vec![rest_hips.clone(), rest_spine.clone()];
        let b = vec![rest_left_arm.clone(), rest_right_arm.clone()];
        let mut out = vec![Transform::default(); 2];
        eval::interpolate_into(&mut out, &a, &b, 0.35);
        let mut in_place = a.clone();
        eval::interpolate_in_place(&mut in_place, &b, 0.35);
        assert_eq!(out, in_place);
        let mut add_slice = a.clone();
        eval::additive_into(&mut add_slice, &b, &a, &[1], 0.5);
        assert_eq!(add_slice[0], a[0]);
        assert_eq!(add_slice[1], eval::additive_pose(&a[1], &b[1], &a[1], 0.5));
    }
}
