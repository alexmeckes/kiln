//! Blend-graph structural, mapping, clock, scene, and world validation plus component registration.
use super::eval;
use super::space;
use super::{
    ANIMATION_BLEND_GRAPH, ANIMATION_BLEND_STATE, AnimationBlendGraph, AnimationBlendState,
    BlendClipState, BlendNode, BlendWeight, MAX_DEPTH, MAX_LEAVES, MAX_NODES,
};
use crate::{AnimationParameter, AnimationParameters, Rig, RigState};
use engine_core::{EngineBuilder, EngineWorld, MAX_TICK};
use engine_model::{Diagnostic, ValidationContext};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;
const SAFE_WIRE_F64_LIMIT: f64 = 9_007_199_254_740_991.0;
const SAFE_WIRE_U64_LIMIT: u64 = 9_007_199_254_740_991;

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

pub(crate) fn graph_runtime_eligible(graph: &AnimationBlendGraph) -> bool {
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

pub(crate) fn blend_state_runtime_eligible(state: &AnimationBlendState) -> bool {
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
pub(crate) fn validate_mapping_and_sample_params_stack<'a>(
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

pub(crate) fn write_sampled_parameters_in_place(
    sampled: &[(&str, f64)],
    dst: &mut BTreeMap<String, f64>,
) {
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

pub(super) fn validate_state(state: &AnimationBlendState) -> Result<(), String> {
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
    registry.declare_builtin_scene_validator_watch(
        "engine.animation_blend.scene@1",
        &[
            ANIMATION_BLEND_GRAPH,
            crate::RIG,
            crate::ANIMATION_PARAMETERS,
            crate::JOINT,
        ],
        &[],
        false,
        false,
    )?;
    builder.register_scene_validator_live_guard(
        "engine.animation_blend.scene@1",
        &[crate::ANIMATION_PARAMETERS],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            let Some(graph) = view.get::<AnimationBlendGraph>() else {
                return true;
            };
            let Some(values) = view.get::<AnimationParameters>() else {
                return false;
            };
            blend_graph_parameters_valid(graph, values)
        },
    )?;
    Ok(())
}

pub(crate) fn blend_graph_parameters_valid(
    graph: &AnimationBlendGraph,
    values: &AnimationParameters,
) -> bool {
    let check = |name: &str| {
        matches!(
            values.values.get(name),
            Some(AnimationParameter::Number(value)) if value.is_finite() && value.abs() <= 1e12
        )
    };
    for node in graph.nodes.values() {
        let ok = match node {
            BlendNode::Blend1d { parameter, .. }
            | BlendNode::Layer {
                weight: BlendWeight::Parameter { parameter },
                ..
            } => check(parameter),
            BlendNode::Blend2d { parameters, .. } => check(&parameters[0]) && check(&parameters[1]),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    true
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
    let mut scratch = super::runtime::take_blend_eval_scratch();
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
            let dense = table.rig_view_for_handle(handle);
            eval::validate_dense_with_scratch(world, id, graph, rig, dense, state, &mut scratch)?;
        }
        Ok(())
    })();
    if let Some(table) = dense_table {
        crate::rig::return_dense_rig_table(table);
    }
    super::runtime::return_blend_eval_scratch(scratch);
    result
}
