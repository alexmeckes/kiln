//! Memory behavior trees reuse the typed behavior capability registry. No source
//! preparation executes callbacks; running task state is explicit and bounded.
mod runtime;
mod validation;
use super::*;
use engine_core::{Component, EngineBuilder};
pub(super) use runtime::{initialize_with_scene, update, validate_world_with_scene};
pub use runtime::{
    inspect_behavior_tree, pause_behavior_tree, restart_behavior_tree, set_behavior_tree_parameter,
    stop_behavior_tree,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use validation::validate_behavior_tree;
pub(super) use validation::{
    children as tree_children, pair as tree_validate_pair, state_valid as tree_state_valid,
};
pub const BEHAVIOR_TREE: &str = "engine.behavior_tree@1";
pub const BEHAVIOR_TREE_STATE: &str = "engine.behavior_tree_state@1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorTreeNode {
    Sequence {
        children: Vec<String>,
    },
    Selector {
        children: Vec<String>,
    },
    /// Select the first eligible branch every tick, cancelling the displaced subtree first.
    ReactiveSelector {
        branches: Vec<BehaviorTreeBranch>,
    },
    /// Reevaluate a pure condition prefix before resuming one child subtree.
    ReactiveSequence {
        conditions: Vec<BehaviorCall>,
        child: String,
    },
    /// Cooperative children execute in authored order, with completed children latched.
    Parallel {
        children: Vec<String>,
        success: BehaviorTreeParallelSuccess,
    },
    Invert {
        child: String,
    },
    Repeat {
        child: String,
        count: u32,
    },
    Condition {
        call: BehaviorCall,
    },
    Wait {
        trigger: BehaviorTrigger,
    },
    Task {
        #[serde(default)]
        start: Vec<BehaviorCall>,
        #[serde(default)]
        tick: Vec<BehaviorCall>,
        #[serde(default)]
        cancel: Vec<BehaviorCall>,
        #[serde(default)]
        success: Option<BehaviorCall>,
        #[serde(default)]
        failure: Option<BehaviorCall>,
        timeout_ticks: u32,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTreeBranch {
    pub conditions: Vec<BehaviorCall>,
    pub child: String,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorTreeParallelSuccess {
    All,
    Any,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTree {
    pub root: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, BehaviorValue>,
    #[serde(default)]
    pub bindings: Vec<BehaviorBinding>,
    pub nodes: BTreeMap<String, BehaviorTreeNode>,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorTreeStatus {
    #[default]
    Idle,
    Running,
    Success,
    Failure,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTreeMemory {
    pub status: BehaviorTreeStatus,
    pub cursor: u32,
    pub elapsed_ticks: u64,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTreeState {
    pub source_hash: String,
    pub admitted_tick: u64,
    pub sampled_tick: u64,
    pub paused: bool,
    pub cancelled: bool,
    /// True only during trusted callbacks. Checkpoint admission rejects it.
    pub executing: bool,
    pub parameters: BTreeMap<String, BehaviorValue>,
    pub previous_input: BTreeMap<String, f32>,
    pub memory: BTreeMap<String, BehaviorTreeMemory>,
    pub visited: Vec<String>,
}
pub(super) fn adapter(source: &BehaviorTree) -> Behavior {
    Behavior {
        initial: "tree".into(),
        parameters: source.parameters.clone(),
        bindings: source.bindings.clone(),
        states: vec![BehaviorNode {
            name: "tree".into(),
            parent: None,
            initial: None,
            enter: vec![],
            exit: vec![],
            transitions: vec![],
        }],
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    let registry = builder
        .extension::<BehaviorRegistry>()
        .ok_or("Register behavior capabilities first")?
        .clone();
    builder.register_component::<BehaviorTree>(BEHAVIOR_TREE,json!({"description":"Bounded rooted memory behavior tree: memory sequence/selector, guarded reactive selector/sequence, cooperative parallel (all/any success), inversion, fixed repeat, condition, trigger wait and cancellable task. Tasks reuse typed registered commands and success/failure conditions; one iteration per repeat per tick. Explicit restart after completion.","entity_references":["/bindings/*/entity_id"],"limits":{"owners":128,"nodes":32,"depth":8,"visits_per_tick":32,"repeat":256,"task_timeout_ticks":216000},"fields":{"root":"node name","parameters":"typed scalar map, same as Behavior","bindings":"named UUID bindings","nodes":"map name -> tagged BehaviorTreeNode; ordered children, no shared children/cycles. Task has start/tick/cancel command lists, optional success/failure conditions and timeout_ticks1..216000"}}),validate_behavior_tree)?;
    builder.register_component::<BehaviorTreeState>(BEHAVIOR_TREE_STATE,json!({"scope":"runtime","requires":[BEHAVIOR_TREE],"description":"Source-bound node statuses, memory cursors, wait/task clocks, typed parameters, input edges and visited-node trace. Terminal trees require explicit restart; cancellation runs active task cleanup exactly once."}),validation::state_valid)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.behavior_tree.scene@1", move |context| {
            let view = super::registry::BehaviorSceneView::Context(context);
            let mut errors = Vec::new();
            let mut count = 0;
            for (id, e) in &context.scene().entities {
                if e.components.contains_key(BEHAVIOR_TREE) {
                    count += 1;
                    if let Ok(s) = view.component::<BehaviorTree>(id, BEHAVIOR_TREE)
                        && let Err(message) =
                            validation::source_view(&registry, &view, id, &s, &s.parameters)
                    {
                        errors.push(engine_model::Diagnostic::new(
                            "behavior_tree",
                            format!("/entities/{id}"),
                            message,
                        ));
                    }
                }
            }
            if count > 128 {
                errors.push(engine_model::Diagnostic::new(
                    "behavior_tree_capacity",
                    "/entities",
                    "At most128 behavior trees",
                ));
            }
            errors
        })?;
    Ok(())
}
