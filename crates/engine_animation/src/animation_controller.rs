//! State selection over reusable pose graphs. Graph clocks remain the only
//! playback clocks; controller state records decisions and bounded visual fades.
use crate::*;
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, ValidationContext};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[path = "animation_controller_clock.rs"]
mod clock;
#[path = "animation_controller_fade.rs"]
mod fade;
#[path = "animation_controller_runtime.rs"]
mod runtime;
#[doc(hidden)]
pub use clock::event_leaves;
pub(crate) use clock::{advance_clocks, advance_leaf, interval_steps, validate_sync_clocks};
pub(crate) use runtime::{
    initialize, update, update_parallel, update_parallel_with_mode, validate_world,
};
pub use runtime::{
    pause_animation_controller, reset_animation_controller, resume_animation_controller,
    sample_animation_controller, seek_animation_controller,
};

pub const ANIMATION_CONTROLLER: &str = "engine.animation_controller@1";
pub const ANIMATION_CONTROLLER_STATE: &str = "engine.animation_controller_state@1";
pub(crate) const MAX_INTERVAL: u32 = 16;
fn yes() -> bool {
    true
}
fn name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationController {
    pub initial: String,
    #[serde(default = "yes")]
    pub autoplay: bool,
    pub graphs: BTreeMap<String, AnimationBlendGraph>,
    pub states: BTreeMap<String, AnimationControllerNode>,
    pub transitions: Vec<AnimationControllerTransition>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerNode {
    pub graph: String,
    #[serde(default)]
    pub sync_groups: Vec<AnimationSyncGroup>,
    pub events: AnimationEventPolicy,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationSyncGroup {
    pub leader: String,
    pub followers: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnimationEventPolicy {
    None,
    Leaf {
        leaf: String,
    },
    /// Explicit streams. Conditions use the controller's sampled parameters;
    /// visual mask weights never implicitly admit or suppress gameplay events.
    Sources {
        sources: Vec<AnimationEventSource>,
        #[serde(default)]
        deduplicate_markers: bool,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationEventSource {
    pub leaf: String,
    pub condition: Option<AnimationCondition>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnimationTransitionSync {
    Restart,
    Phase {
        source_leaf: String,
        target_leaf: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerTransition {
    pub from: String,
    pub to: String,
    pub priority: i32,
    pub conditions: Vec<AnimationCondition>,
    pub blend_ticks: u32,
    #[serde(default = "yes")]
    pub interruptible: bool,
    pub sync: AnimationTransitionSync,
    #[serde(default, skip_serializing_if = "AnimationFadeMode::is_frozen")]
    pub fade_mode: AnimationFadeMode,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationFadeMode {
    #[default]
    Frozen,
    Live,
}
impl AnimationFadeMode {
    fn is_frozen(&self) -> bool {
        *self == Self::Frozen
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationDecisionKind {
    Initialize,
    Tick,
    Sample,
    Seek,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerDecision {
    pub tick: u64,
    pub kind: AnimationDecisionKind,
    pub from: String,
    pub matched: Vec<u32>,
    pub condition_results: BTreeMap<u32, Vec<bool>>,
    pub selected: Option<u32>,
    pub taken: bool,
    pub blocked_by_fade: bool,
    pub fade_before: Option<AnimationFadeProgress>,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationFadeProgress {
    pub transition: u32,
    pub elapsed_ticks: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerFade {
    pub transition: u32,
    /// Frozen root-stripped, pre-IK local pose, including an interrupted fade.
    pub from_pose: BTreeMap<String, Transform>,
    pub elapsed_ticks: u32,
    /// A live outgoing graph and its interrupted fade. At most four retained
    /// live sources; source events and root movement never acquire authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<Box<AnimationControllerSource>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerSource {
    pub state: String,
    pub blend: AnimationBlendState,
    pub previous_clips: BTreeMap<String, BlendClipState>,
    pub fade: Option<AnimationControllerFade>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationControllerEventKind {
    Marker,
    Looped,
    Finished,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerEvent {
    pub leaf: String,
    pub clip: String,
    pub kind: AnimationControllerEventKind,
    pub tick: u32,
    pub cycle: u64,
    pub marker: Option<String>,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationControllerState {
    pub state: String,
    pub sampled_parameters: AnimationParameters,
    pub decision: AnimationControllerDecision,
    pub fade: Option<AnimationControllerFade>,
    pub previous_clips: BTreeMap<String, BlendClipState>,
    pub advanced: bool,
    pub events: Vec<AnimationControllerEvent>,
}

/// Resolve graph authority without creating a public temporary graph component.
/// A pending controller resolves its initial graph until its first sample.
pub fn active_animation_graph<'a>(
    world: &'a EngineWorld,
    id: &str,
) -> Result<&'a AnimationBlendGraph, String> {
    active_animation_graph_read(world, id)
}
pub(crate) fn active_animation_graph_read<'a, W: crate::world_read::AnimWorldRead>(
    world: &'a W,
    id: &str,
) -> Result<&'a AnimationBlendGraph, String> {
    if let Some(controller) = world.get::<AnimationController>(id)? {
        if world.get::<AnimationBlendGraph>(id)?.is_some() {
            return Err("Controller conflicts with standalone graph".into());
        }
        let state = world
            .get::<AnimationControllerState>(id)?
            .map_or(controller.initial.as_str(), |s| s.state.as_str());
        let node = controller
            .states
            .get(state)
            .ok_or("Unknown animation controller state")?;
        controller
            .graphs
            .get(&node.graph)
            .ok_or("Unknown controller graph".into())
    } else {
        world
            .get::<AnimationBlendGraph>(id)?
            .ok_or("Entity has no graph playback authority".into())
    }
}
pub(crate) fn owns(world: &EngineWorld, id: &str) -> bool {
    world.get::<AnimationController>(id).is_some()
}
pub(crate) fn owns_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
) -> Result<bool, String> {
    Ok(world.get::<AnimationController>(id)?.is_some())
}
fn leaf<'a>(graph: &'a AnimationBlendGraph, id: &str, rig: &'a Rig) -> Result<&'a RigClip, String> {
    let Some(BlendNode::Clip { clip }) = graph.nodes.get(id) else {
        return Err(format!("Expected clip leaf {id}"));
    };
    rig.clips
        .get(clip)
        .ok_or_else(|| format!("Missing rig clip {clip}"))
}
pub fn validate_animation_controller(controller: &AnimationController) -> Result<(), String> {
    if !(1..=32).contains(&controller.states.len())
        || !(1..=16).contains(&controller.graphs.len())
        || controller.transitions.len() > 128
        || !controller.states.contains_key(&controller.initial)
        || controller
            .graphs
            .keys()
            .chain(controller.states.keys())
            .any(|s| !name(s) || s == "*")
        || controller
            .graphs
            .values()
            .map(|g| g.nodes.len())
            .sum::<usize>()
            > 256
        || controller
            .graphs
            .values()
            .flat_map(|g| g.nodes.values())
            .filter(|n| matches!(n, BlendNode::Clip { .. }))
            .count()
            > 128
    {
        return Err("Controller requires 1..32 states, 1..16 graphs, <=256 aggregate nodes/128 leaves and <=128 transitions".into());
    }
    for graph in controller.graphs.values() {
        validate_blend_graph(graph)?;
    }
    for node in controller.states.values() {
        if !controller.graphs.contains_key(&node.graph) || node.sync_groups.len() > 8 {
            return Err("Unknown controller graph or more than 8 synchronization groups".into());
        }
        if let AnimationEventPolicy::Sources { sources, .. } = &node.events {
            let leaves: BTreeSet<_> = sources.iter().map(|s| &s.leaf).collect();
            if sources.is_empty()
                || sources.len() > 8
                || leaves.len() != sources.len()
                || sources.iter().any(|s| {
                    !name(&s.leaf)
                        || s.condition.as_ref().is_some_and(|c| {
                            !name(&c.parameter)
                                || !crate::animation_machine::valid_parameter(&c.value)
                        })
                })
            {
                return Err("Animation event sources require 1..8 distinct named leaves and valid conditions".into());
            }
        }
        let mut used = BTreeSet::new();
        for group in &node.sync_groups {
            if group.followers.is_empty()
                || group.followers.len() > 31
                || !name(&group.leader)
                || !used.insert(&group.leader)
            {
                return Err(
                    "Sync groups require distinct leaders and 1..31 disjoint followers".into(),
                );
            }
            for follower in &group.followers {
                if !name(follower) || !used.insert(follower) {
                    return Err("Sync leaves must belong to exactly one disjoint group".into());
                }
            }
        }
    }
    for transition in &controller.transitions {
        if (transition.from != "*" && !controller.states.contains_key(&transition.from))
            || !controller.states.contains_key(&transition.to)
            || transition.blend_ticks > 3600
            || transition.conditions.len() > 16
            || transition.conditions.iter().any(|c| {
                !name(&c.parameter) || !crate::animation_machine::valid_parameter(&c.value)
            })
        {
            return Err("Invalid controller transition state, duration or condition count".into());
        }
        if let AnimationTransitionSync::Phase {
            source_leaf,
            target_leaf,
        } = &transition.sync
            && (!name(source_leaf) || !name(target_leaf))
        {
            return Err("Invalid phase synchronization leaf name".into());
        }
    }
    Ok(())
}
fn validate_mapping(
    controller: &AnimationController,
    rig: &Rig,
    parameters: &AnimationParameters,
    joints: &BTreeSet<&str>,
    defer_unhydrated_clips: bool,
) -> Result<(), String> {
    validate_animation_controller(controller)?;
    crate::animation_machine::validate_parameters(parameters)?;
    crate::rig::validate_rig(rig)?;
    validate_bindings(controller, rig, parameters, joints, defer_unhydrated_clips)
}

fn validate_bindings(
    controller: &AnimationController,
    rig: &Rig,
    parameters: &AnimationParameters,
    joints: &BTreeSet<&str>,
    defer_unhydrated_clips: bool,
) -> Result<(), String> {
    let skip_clips = defer_unhydrated_clips && crate::rig::rig_has_unhydrated_clips(rig);
    for graph in controller.graphs.values() {
        crate::animation_blend::validate_mapping_with_options(
            graph, rig, parameters, joints, skip_clips,
        )?;
    }
    for node in controller.states.values() {
        let graph = &controller.graphs[&node.graph];
        match &node.events {
            AnimationEventPolicy::None => {}
            AnimationEventPolicy::Leaf { leaf: id } => {
                if !skip_clips {
                    leaf(graph, id, rig)?;
                } else if !matches!(graph.nodes.get(id), Some(BlendNode::Clip { .. })) {
                    return Err(format!("Expected clip leaf {id}"));
                }
            }
            AnimationEventPolicy::Sources { sources, .. } => {
                for source in sources {
                    if !skip_clips {
                        leaf(graph, &source.leaf, rig)?;
                    } else if !matches!(graph.nodes.get(&source.leaf), Some(BlendNode::Clip { .. }))
                    {
                        return Err(format!("Expected clip leaf {}", source.leaf));
                    }
                    if let Some(condition) = &source.condition {
                        crate::animation_machine::compare(condition, parameters)?;
                    }
                }
            }
        }
        for group in &node.sync_groups {
            if skip_clips {
                if !matches!(graph.nodes.get(&group.leader), Some(BlendNode::Clip { .. })) {
                    return Err(format!("Expected clip leaf {}", group.leader));
                }
                for follower in &group.followers {
                    if !matches!(graph.nodes.get(follower), Some(BlendNode::Clip { .. })) {
                        return Err(format!("Expected clip leaf {follower}"));
                    }
                }
                continue;
            }
            let leader = leaf(graph, &group.leader, rig)?;
            if !leader.looped {
                return Err("Synchronization groups require looped clips".into());
            }
            for follower in &group.followers {
                let clip = leaf(graph, follower, rig)?;
                if !clip.looped
                    || clip.duration_ticks as u64
                        > leader.duration_ticks as u64 * MAX_INTERVAL as u64
                {
                    return Err(
                        "Sync followers must loop and have duration <=16 times their leader".into(),
                    );
                }
            }
        }
    }
    for transition in &controller.transitions {
        for condition in &transition.conditions {
            crate::animation_machine::compare(condition, parameters)?;
        }
        if let AnimationTransitionSync::Phase {
            source_leaf,
            target_leaf,
        } = &transition.sync
        {
            let target = &controller.states[&transition.to];
            if skip_clips {
                if !matches!(
                    controller.graphs[&target.graph].nodes.get(target_leaf),
                    Some(BlendNode::Clip { .. })
                ) {
                    return Err(format!("Expected clip leaf {target_leaf}"));
                }
            } else {
                leaf(&controller.graphs[&target.graph], target_leaf, rig)?;
            }
            if target
                .sync_groups
                .iter()
                .any(|g| g.followers.contains(target_leaf))
            {
                return Err("Phase target must be an independent leaf or sync leader".into());
            }
            for (name, node) in &controller.states {
                if transition.from == "*" || transition.from == *name {
                    if skip_clips {
                        if !matches!(
                            controller.graphs[&node.graph].nodes.get(source_leaf),
                            Some(BlendNode::Clip { .. })
                        ) {
                            return Err(format!("Expected clip leaf {source_leaf}"));
                        }
                    } else {
                        leaf(&controller.graphs[&node.graph], source_leaf, rig)?;
                    }
                }
            }
        }
    }
    Ok(())
}
fn validate_bindings_dense(
    controller: &AnimationController,
    rig: &Rig,
    parameters: &AnimationParameters,
    joints: &[crate::rig::DenseJoint],
) -> Result<(), String> {
    let mut param_buf = [("", 0.0f64); 64];
    for graph in controller.graphs.values() {
        crate::animation_blend::validate_mapping_and_sample_params_stack(
            graph,
            rig,
            parameters,
            joints,
            &mut param_buf,
        )?;
    }
    for node in controller.states.values() {
        let graph = &controller.graphs[&node.graph];
        match &node.events {
            AnimationEventPolicy::None => {}
            AnimationEventPolicy::Leaf { leaf: id } => {
                leaf(graph, id, rig)?;
            }
            AnimationEventPolicy::Sources { sources, .. } => {
                for source in sources {
                    leaf(graph, &source.leaf, rig)?;
                    if let Some(condition) = &source.condition {
                        crate::animation_machine::compare(condition, parameters)?;
                    }
                }
            }
        }
        for group in &node.sync_groups {
            let leader = leaf(graph, &group.leader, rig)?;
            if !leader.looped {
                return Err("Synchronization groups require looped clips".into());
            }
            for follower in &group.followers {
                let clip = leaf(graph, follower, rig)?;
                if !clip.looped
                    || clip.duration_ticks as u64
                        > leader.duration_ticks as u64 * MAX_INTERVAL as u64
                {
                    return Err(
                        "Sync followers must loop and have duration <=16 times their leader".into(),
                    );
                }
            }
        }
    }
    for transition in &controller.transitions {
        for condition in &transition.conditions {
            crate::animation_machine::compare(condition, parameters)?;
        }
        if let AnimationTransitionSync::Phase {
            source_leaf,
            target_leaf,
        } = &transition.sync
        {
            let target = &controller.states[&transition.to];
            leaf(&controller.graphs[&target.graph], target_leaf, rig)?;
            if target
                .sync_groups
                .iter()
                .any(|g| g.followers.contains(target_leaf))
            {
                return Err("Phase target must be an independent leaf or sync leader".into());
            }
            for (name, node) in &controller.states {
                if transition.from == "*" || transition.from == *name {
                    leaf(&controller.graphs[&node.graph], source_leaf, rig)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_state(state: &AnimationControllerState) -> Result<(), String> {
    crate::animation_machine::validate_parameters(&state.sampled_parameters)?;
    if !name(&state.state)
        || !name(&state.decision.from)
        || state.decision.tick > MAX_TICK
        || state.decision.reason.len() > 256
        || state.decision.condition_results.len() > 128
        || state
            .decision
            .condition_results
            .iter()
            .any(|(i, r)| *i >= 128 || r.len() > 16)
        || state.decision.matched.len() > 128
        || state.decision.matched.windows(2).any(|p| p[0] >= p[1])
        || state.decision.matched.iter().any(|i| *i >= 128)
        || state.decision.selected.is_some_and(|i| i >= 128)
        || state.previous_clips.len() > 32
        || state.events.len() > 256
    {
        return Err("Invalid bounded controller observation".into());
    }
    if let Some(fade) = &state.fade {
        self::fade::validate_shape(fade, 0)?;
    }
    for event in &state.events {
        if !name(&event.leaf)
            || !name(&event.clip)
            || event.tick > 216000
            || event.cycle > MAX_TICK
            || event.marker.as_ref().is_some_and(|s| !name(s))
        {
            return Err("Invalid controller event".into());
        }
    }
    Ok(())
}
fn condition_runtime_eligible(condition: &AnimationCondition) -> bool {
    match &condition.value {
        AnimationParameter::Bool(_) | AnimationParameter::Text(_) => true,
        AnimationParameter::Number(n) => crate::wire_f64(*n),
    }
}

fn controller_runtime_eligible(controller: &AnimationController) -> bool {
    controller
        .graphs
        .values()
        .all(crate::animation_blend::graph_runtime_eligible)
        && controller.states.values().all(|node| match &node.events {
            AnimationEventPolicy::None | AnimationEventPolicy::Leaf { .. } => true,
            AnimationEventPolicy::Sources { sources, .. } => sources
                .iter()
                .all(|s| s.condition.as_ref().is_none_or(condition_runtime_eligible)),
        })
        && controller
            .transitions
            .iter()
            .all(|t| t.conditions.iter().all(condition_runtime_eligible))
}

fn fade_runtime_eligible(fade: &AnimationControllerFade) -> bool {
    fade.from_pose.values().all(crate::wire_transform)
        && fade.live.as_deref().is_none_or(|src| {
            crate::animation_blend::blend_state_runtime_eligible(&src.blend)
                && src
                    .previous_clips
                    .values()
                    .all(|c| crate::wire_u64(c.cycles))
                && src.fade.as_ref().is_none_or(fade_runtime_eligible)
        })
}

fn controller_state_runtime_eligible(state: &AnimationControllerState) -> bool {
    crate::animation_machine::parameters_runtime_eligible(&state.sampled_parameters)
        && crate::wire_u64(state.decision.tick)
        && state.fade.as_ref().is_none_or(fade_runtime_eligible)
        && state
            .previous_clips
            .values()
            .all(|c| crate::wire_u64(c.cycles))
        && state.events.iter().all(|e| crate::wire_u64(e.cycle))
}

enum ValidationController<'a> {
    Live(&'a AnimationController),
    Decoded(std::rc::Rc<AnimationController>),
}

impl std::ops::Deref for ValidationController<'_> {
    type Target = AnimationController;

    fn deref(&self) -> &AnimationController {
        match self {
            Self::Live(controller) => controller,
            Self::Decoded(controller) => controller,
        }
    }
}

fn validation_controller<'a>(
    context: &'a ValidationContext<'_>,
    id: &str,
) -> Result<Option<ValidationController<'a>>, String> {
    if let Some(controller) =
        context.runtime_component::<AnimationController>(id, ANIMATION_CONTROLLER)
    {
        return Ok(Some(ValidationController::Live(controller)));
    }
    Ok(context
        .decode::<AnimationController>(id, ANIMATION_CONTROLLER)?
        .map(ValidationController::Decoded))
}

fn controller_parameters_valid(
    controller: &AnimationController,
    params: &AnimationParameters,
) -> bool {
    if crate::animation_machine::validate_parameters(params).is_err() {
        return false;
    }
    for graph in controller.graphs.values() {
        if !crate::animation_blend::blend_graph_parameters_valid(graph, params) {
            return false;
        }
    }
    for node in controller.states.values() {
        if let AnimationEventPolicy::Sources { sources, .. } = &node.events {
            for source in sources {
                if let Some(condition) = &source.condition
                    && crate::animation_machine::compare(condition, params).is_err()
                {
                    return false;
                }
            }
        }
    }
    for transition in &controller.transitions {
        for condition in &transition.conditions {
            if crate::animation_machine::compare(condition, params).is_err() {
                return false;
            }
        }
    }
    true
}

fn validate_scene(
    context: &ValidationContext<'_>,
    rig_registration: &engine_model::RuntimeComponentRegistration,
) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for (id, entity) in &context.scene().entities {
        let Some(controller) = validation_controller(context, id).ok().flatten() else {
            continue;
        };
        let result = (|| {
            if [
                ANIMATION_BLEND_GRAPH,
                ANIMATION_MACHINE,
                ANIMATION_MACHINE_STATE,
                RIG_STATE,
            ]
            .iter()
            .any(|key| entity.components.contains_key(*key))
            {
                return Err("AnimationController cannot share standalone graph, machine or RigState authority".into());
            }
            let rig = crate::rig::validation_rig(context, id)?.ok_or("Controller requires Rig")?;
            let params = crate::animation_machine::validation_parameters(context, id)?
                .ok_or("Controller requires AnimationParameters")?;
            let mut names = BTreeSet::new();
            for joint_id in context.scene().entities.keys() {
                if let Some(joint) = crate::rig::validation_joint(context, joint_id)?
                    && joint.rig == *id
                {
                    names.insert(joint.name.clone());
                }
            }
            let names = names.iter().map(String::as_str).collect();
            let defer_unhydrated = !crate::rig::rig_raw_clips_explicitly_empty(context, id);
            // A live rig has already passed validate_rig in this scene pass.
            // On any error, preserve the full path and its secondary diagnostics.
            if let Some(checked) =
                context.validated_runtime_component::<Rig>(id, RIG, rig_registration)
            {
                validate_animation_controller(&controller)?;
                crate::animation_machine::validate_parameters(&params)?;
                validate_bindings(&controller, checked, &params, &names, defer_unhydrated)
            } else {
                validate_mapping(&controller, &rig, &params, &names, defer_unhydrated)
            }
        })();
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "animation_controller",
                format!("/entities/{id}/components/{ANIMATION_CONTROLLER}"),
                message,
            ));
        }
    }
    errors
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AnimationController>(ANIMATION_CONTROLLER,json!({
        "requires":[RIG,ANIMATION_PARAMETERS],
        "description":"Exclusive state-selected graph playback. Highest priority matching transition then authored index; a match to current state blocks lower-priority fallback. Default frozen or opt-in bounded live outgoing pre-IK fades; destination-only root motion and events. Runs inside features.animation_blend.",
        "bounds":{"states":32,"graphs":16,"aggregate_nodes":256,"aggregate_leaves":128,"transitions":128,"sync_groups_per_state":8,"crossed_ticks_per_leaf":16},
        "fields":{
            "initial":"Existing state name",
            "autoplay":{"type":"boolean","default":true},
            "graphs":"Named AnimationBlendGraph values; embedded autoplay is superseded by controller autoplay",
            "states":"{name:{graph,sync_groups:[{leader,followers}],events:{kind:none}|{kind:leaf,leaf}|{kind:sources,sources:[{leaf,condition:AnimationCondition|null}],deduplicate_markers:false}}}. Sync groups are disjoint looped leaves; followers use integer normalized phase floor. Explicit sources emit regardless of pose weight; optional sampled conditions gate each stream. Sources are visited in authored order; optional marker-name dedup retains the first occurrence per sample. Nonmarker records remain per leaf.",
            "transitions":"[{from:state or *,to,priority,conditions:[AnimationCondition],blend_ticks,interruptible:true,fade_mode:frozen|live,sync:{kind:restart}|{kind:phase,source_leaf,target_leaf}}]. Phase sets destination entry clocks before normal advancement, never synthesizes root travel."
        }
    }),validate_animation_controller)?;
    builder.register_component::<AnimationControllerState>(ANIMATION_CONTROLLER_STATE,json!({
        "requires":[ANIMATION_CONTROLLER,ANIMATION_BLEND_STATE],"scope":"runtime",
        "description":"Checkpointed decision, sampled typed parameters, previous destination clocks, explicit events and frozen/live pre-IK fade. AnimationBlendState owns destination clocks; a live fade retains at most four outgoing graph clock records. Missing paired states are pending initialization; restore reconstructs current pose, events and decisions exactly.",
        "fields": {
            "state": "Selected state name",
            "sampled_parameters": "AnimationParameters used for decision and graph sample",
            "decision": {
                "tick": "World tick at this sampled decision",
                "kind": "initialize, tick, sample or seek",
                "from": "State before evaluating this decision",
                "matched": "All eligible matching transition indices in authored order",
                "condition_results": "Authored transition index to ordered booleans for every applicable condition, including failures",
                "selected": "Highest priority matching transition index, with authored order breaking ties, or null",
                "taken": "Whether the selected transition changed state",
                "blocked_by_fade": "Whether a noninterruptible prior fade prevented a state change",
                "fade_before": "Prior fade progress {transition,elapsed_ticks}, or null; reconstructed to validate interruption policy",
                "reason": "Bounded explanation of this decision"
            },
            "fade": "null or {transition,from_pose,elapsed_ticks,live?:{state,blend,previous_clips,fade}}; live fades have an empty from_pose; outgoing clocks advance but never emit events/root motion",
            "previous_clips": "Exact pre-advance destination clocks after phase handoff",
            "advanced": "Whether this sample crossed ordinary clock intervals",
            "events": "Ordered {leaf,clip,kind,tick,cycle,marker} records from explicit admitted leaves, max 256 per sample"
        }
    }),validate_state)?;
    builder.enable_runtime_component_validation::<AnimationController>(
        ANIMATION_CONTROLLER,
        controller_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationController>(ANIMATION_CONTROLLER)?;
    builder.enable_runtime_component_validation::<AnimationControllerState>(
        ANIMATION_CONTROLLER_STATE,
        controller_state_runtime_eligible,
    )?;
    builder
        .enable_runtime_component_hash::<AnimationControllerState>(ANIMATION_CONTROLLER_STATE)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<AnimationController>(ANIMATION_CONTROLLER)?;
    let rig_registration = registry
        .capture_runtime_component_registration(RIG)
        .ok_or("Controller requires the registered rig validator")?;
    registry.register_context_scene_validator(
        "engine.animation_controller.scene@1",
        move |context| validate_scene(context, &rig_registration),
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.animation_controller.scene@1",
        &[ANIMATION_CONTROLLER, RIG, ANIMATION_PARAMETERS, JOINT],
        &[],
        false,
        false,
    )?;
    builder.register_scene_validator_live_guard(
        "engine.animation_controller.scene@1",
        &[ANIMATION_PARAMETERS],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            let Some(controller) = view.get::<AnimationController>() else {
                return true;
            };
            let Some(params) = view.get::<AnimationParameters>() else {
                return false;
            };
            controller_parameters_valid(controller, params)
        },
    )?;
    Ok(())
}
