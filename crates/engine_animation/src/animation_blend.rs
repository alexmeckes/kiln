//! Authored bounded pose graphs. All leaf clocks are checkpointed and advance once
//! per fixed tick, even when invisible. Graphs deliberately emit no rig markers:
//! local blend weights do not establish a unique gameplay-event contribution.
use engine_core::Component;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[path = "animation_blend_eval.rs"]
mod eval;
mod runtime;
#[path = "animation_blend_space.rs"]
mod space;
mod validation;

#[cfg(test)]
mod parallel_tests;

pub const ANIMATION_BLEND_GRAPH: &str = "engine.animation_blend_graph@1";
pub const ANIMATION_BLEND_STATE: &str = "engine.animation_blend_state@1";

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

pub(crate) fn evaluate_displacement(
    graph: &AnimationBlendGraph,
    parameters: &BTreeMap<String, f64>,
    joint: &str,
    leaves: &BTreeMap<String, [f32; 3]>,
) -> Result<[f32; 3], String> {
    eval::evaluate_displacement(graph, parameters, joint, leaves)
}

pub(crate) use eval::{
    BlendEvalScratch, CompactBlendWeights, DenseEvalInput, DenseEvalOutput,
    evaluate_dense_soa_with_scratch,
};
#[cfg(test)]
pub(crate) use runtime::update_parallel_with_mode;
pub(crate) use runtime::{
    GraphWeights, evaluate_controller_graph, initialize, return_blend_eval_scratch,
    take_blend_eval_scratch, update, update_parallel,
};
pub use runtime::{
    pause_blend_graph, reset_blend_graph, restart_blend_clip, resume_blend_graph,
    sample_blend_graph, seek_blend_graph,
};
pub use validation::validate_blend_graph;
pub(crate) use validation::{
    blend_graph_parameters_valid, blend_state_runtime_eligible, graph_runtime_eligible, parameters,
    register, validate_clip_map, validate_clocks, validate_mapping_and_sample_params_stack,
    validate_mapping_with_options, validate_world,
};
