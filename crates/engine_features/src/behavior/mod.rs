//! Bounded gameplay composition over registered Rust commands and conditions.
//! Authored graphs select capabilities; all clocks, signal delivery and decisions
//! are authoritative state shared by native and Wasm runtimes.
mod builtin;
mod hierarchy;
mod regions;
pub use regions::*;
pub mod tree;
pub use tree::*;
pub mod interaction;
mod invocation;
mod parallel;
mod registry;
pub use invocation::BoundBehaviorCall;
pub(crate) use registry::BehaviorSceneView;
mod runtime;
mod validation;

use engine_core::{Component, EngineBuilder, Plugin, SystemDescriptor};
pub use registry::{BehaviorCapabilityDescriptor, BehaviorRegistry};
pub use runtime::{
    behavior_input_actions, emit_behavior_signal, inspect_behavior, pause_behavior,
    set_behavior_parameter,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
pub use validation::{behavior_source_hash, validate_behavior, validate_behavior_state};

pub const BEHAVIOR: &str = "engine.behavior@1";
pub const BEHAVIOR_STATE: &str = "engine.behavior_state@1";
pub const BEHAVIOR_SIGNALS: &str = "engine.behavior_signals@1";
pub const BEHAVIOR_REGISTRY: &str = "engine.behavior_registry@1";
pub const MAX_BEHAVIORS: usize = 128;
pub const MAX_BEHAVIOR_STATES: usize = 32;
pub const MAX_BEHAVIOR_TRANSITIONS: usize = 128;
pub const MAX_BEHAVIOR_BINDINGS: usize = 32;
pub const MAX_BEHAVIOR_PARAMETERS: usize = 32;
pub const MAX_BEHAVIOR_CALLS: usize = 16;
pub const MAX_BEHAVIOR_SIGNALS: usize = 256;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorValueType {
    Bool,
    Integer,
    Number,
    Text,
    /// Capability arguments only; resolves a named entry in the binding table.
    Entity,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum BehaviorValue {
    Bool(bool),
    Integer(i64),
    Number(f64),
    Text(String),
}
impl BehaviorValue {
    pub fn value_type(&self) -> BehaviorValueType {
        match self {
            Self::Bool(_) => BehaviorValueType::Bool,
            Self::Integer(_) => BehaviorValueType::Integer,
            Self::Number(_) => BehaviorValueType::Number,
            Self::Text(_) => BehaviorValueType::Text,
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Integer(value) if value.abs_diff(0) > 1_000_000_000_000 => {
                Err("Behavior integers must be within ±1e12".into())
            }
            Self::Number(value) if !value.is_finite() || value.abs() > 1e12 => {
                Err("Behavior numbers must be finite and within ±1e12".into())
            }
            Self::Text(value) if value.len() > 256 || value.chars().any(char::is_control) => Err(
                "Behavior text must contain at most 256 bytes without control characters".into(),
            ),
            _ => Ok(()),
        }
    }
    fn plain(&self) -> serde_json::Value {
        match self {
            Self::Bool(v) => json!(v),
            Self::Integer(v) => json!(v),
            Self::Number(v) => json!(v),
            Self::Text(v) => json!(v),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorArgument {
    Literal { value: BehaviorValue },
    Parameter { name: String },
    Binding { name: String },
}
impl BehaviorArgument {
    fn resolve(
        &self,
        parameters: &BTreeMap<String, BehaviorValue>,
    ) -> Result<BehaviorValue, String> {
        match self {
            Self::Binding { .. } => {
                Err("Entity bindings require an entity capability argument".into())
            }
            Self::Literal { value } => Ok(value.clone()),
            Self::Parameter { name } => parameters
                .get(name)
                .cloned()
                .ok_or_else(|| format!("Unknown behavior parameter {name}")),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorBinding {
    pub name: String,
    pub entity_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorCall {
    pub capability: String,
    /// Omitted means the owner. Otherwise this is a binding name, never a UUID
    /// hidden in an arbitrary argument; prefab remapping owns the binding table.
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub arguments: BTreeMap<String, BehaviorArgument>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorTrigger {
    Always,
    After {
        ticks: BehaviorArgument,
    },
    Signal {
        name: String,
        #[serde(default)]
        source: Option<String>,
    },
    Input {
        action: String,
        #[serde(default)]
        edge: BehaviorInputEdge,
        #[serde(default = "input_threshold")]
        threshold: f32,
    },
    /// The prior completed producer frame is consumed once. This is distinct
    /// from the engine's lossy diagnostic event history.
    SequenceMarker {
        source: String,
        name: String,
    },
}
fn input_threshold() -> f32 {
    0.5
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorInputEdge {
    #[default]
    Pressed,
    Released,
    Held,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTransition {
    pub to: String,
    #[serde(default)]
    pub priority: i32,
    pub trigger: BehaviorTrigger,
    #[serde(default)]
    pub conditions: Vec<BehaviorCall>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorNode {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<String>,
    #[serde(default)]
    pub enter: Vec<BehaviorCall>,
    #[serde(default)]
    pub exit: Vec<BehaviorCall>,
    #[serde(default)]
    pub transitions: Vec<BehaviorTransition>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Behavior {
    pub initial: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, BehaviorValue>,
    #[serde(default)]
    pub bindings: Vec<BehaviorBinding>,
    pub states: Vec<BehaviorNode>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub transition: u32,
    pub eligible: bool,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorFrame {
    pub state: String,
    pub entered_tick: u64,
    pub elapsed_ticks: u64,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hierarchy: Vec<BehaviorFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_transition_owner: Option<String>,
    pub source_hash: String,
    pub state: String,
    pub previous: Option<String>,
    pub entered_tick: u64,
    pub elapsed_ticks: u64,
    pub paused: bool,
    pub entry_pending: bool,
    pub transitions: u64,
    pub parameters: BTreeMap<String, BehaviorValue>,
    pub previous_input: BTreeMap<String, f32>,
    pub decisions: Vec<BehaviorDecision>,
    pub evaluated_state: String,
    pub last_transition: Option<u32>,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorSignal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    pub sequence: u64,
    pub delivery_tick: u64,
    pub name: String,
    pub source: String,
    /// None broadcasts; otherwise only this behavior owner receives the signal.
    pub target: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorSignals {
    pub next_sequence: u64,
    pub pending: Vec<BehaviorSignal>,
}

/// Optional standalone scheduler when a project registers FeaturesTypesPlugin
/// without FeaturesPlugin. FeaturesPlugin installs this scheduler automatically.
pub struct BehaviorPlugin;
impl Plugin for BehaviorPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.model_registry().catalog()["components"]
            .get(BEHAVIOR)
            .is_none()
        {
            register(builder)?;
        }
        let mut system = SystemDescriptor::new("features.behavior")
            .reads(engine_core::system_access::ENTITIES)
            .reads(BEHAVIOR)
            .reads(BEHAVIOR_TREE)
            .reads(BEHAVIOR_REGIONS)
            .writes(BEHAVIOR_REGIONS_STATE)
            .writes(BEHAVIOR_TREE_STATE)
            .writes(BEHAVIOR_STATE)
            .writes(BEHAVIOR_SIGNALS);
        let catalog = builder.catalog();
        for name in [
            "features.sequence",
            "features.rig",
            "features.sprite_animation",
            "features.tile_animation",
            "physics.step",
            "physics2d.step",
            "navigation2d.follow",
            "features.animation_machine",
            "features.animation_blend",
            "features.audio_mixer",
            "features.particles",
            "features.trails",
            "features.ui",
        ] {
            if catalog["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|s| s["name"] == name))
            {
                system = system.before(name);
            }
        }
        for name in ["features.ui_widgets", "features.ui_locale"] {
            if catalog["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|s| s["name"] == name))
            {
                system = system.after(name);
            }
        }
        let registry = builder.extension::<BehaviorRegistry>().unwrap().clone();
        builder.add_startup_system(
            SystemDescriptor::new("behavior.initialize")
                .writes(BEHAVIOR_STATE)
                .writes(BEHAVIOR_REGIONS_STATE),
            runtime::initialize,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("behavior.reconcile")
                .writes(BEHAVIOR_STATE)
                .writes(BEHAVIOR_REGIONS_STATE),
            runtime::initialize,
        )?;
        if !registry.has_custom_capabilities() {
            builder.add_parallel_write_system_when(
                system,
                parallel::is_active,
                parallel::update_parallel,
            )?;
            let mut optional_writes = parallel::optional_parallel_writes(&registry);
            if let Some(target_registry) =
                builder.extension::<crate::sequence_targets::SequenceTargetRegistry>()
            {
                for target in target_registry.descriptors() {
                    optional_writes.insert(target.component);
                }
            }
            for core in [
                BEHAVIOR_STATE,
                BEHAVIOR_TREE_STATE,
                BEHAVIOR_REGIONS_STATE,
                BEHAVIOR_SIGNALS,
            ] {
                optional_writes.remove(core);
            }
            let mut optional_reads = parallel::optional_parallel_reads(&registry);
            for core in [
                BEHAVIOR,
                BEHAVIOR_TREE,
                BEHAVIOR_REGIONS,
                BEHAVIOR_STATE,
                BEHAVIOR_TREE_STATE,
                BEHAVIOR_REGIONS_STATE,
                BEHAVIOR_SIGNALS,
            ] {
                optional_reads.remove(core);
            }
            for write in &optional_writes {
                optional_reads.remove(write);
            }
            for name in optional_reads {
                builder.add_optional_system_read("features.behavior", name)?;
            }
            for name in optional_writes {
                builder.add_optional_system_write("features.behavior", name)?;
            }
        } else {
            system = system.reads(crate::SEQUENCE_CUES);
            for descriptor in registry
                .command_descriptors()
                .into_iter()
                .chain(registry.condition_descriptors())
            {
                for name in descriptor.reads {
                    system = system.reads(name);
                }
                for name in descriptor.writes {
                    system = system.writes(name);
                }
            }
            builder.add_system(system, runtime::update)?;
        }
        builder.add_restore_validator(runtime::validate_world);
        Ok(())
    }
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    if builder.extension::<BehaviorRegistry>().is_none() {
        BehaviorRegistry::builtin().install(builder)?;
    }
    let registry = builder.extension::<BehaviorRegistry>().unwrap().clone();
    let references: Vec<_> = (0..MAX_BEHAVIOR_BINDINGS)
        .map(|i| format!("/bindings/{i}/entity_id"))
        .collect();
    builder.register_component::<Behavior>(BEHAVIOR, json!({
        "description":"Bounded deterministic gameplay state machine over registered typed Rust commands/conditions. One transition per owner per tick, descending priority then deepest source and authored order. Optional parent/default-child hierarchy retains parent timers. Binding table owns all UUID references.",
        "entity_references":references,
        "limits":{"owners":MAX_BEHAVIORS,"states":MAX_BEHAVIOR_STATES,"depth":8,"transitions":MAX_BEHAVIOR_TRANSITIONS,"parameters":MAX_BEHAVIOR_PARAMETERS,"bindings":MAX_BEHAVIOR_BINDINGS,"calls_per_list":MAX_BEHAVIOR_CALLS},
        "fields":{"initial":"existing state name","parameters":"map of names to {type:bool|integer|number|text,value}","bindings":"array {name,entity_id:UUID}","states":"array {name,parent?:state,initial?:direct child,enter?:[call],exit?:[call],transitions?:[{to,priority?:integer,trigger,conditions?:[call]}]}","call":"{capability,target?:binding name,arguments?:map argument -> {kind:literal,value} | {kind:parameter,name} | {kind:binding,name} (entity arguments only)}","trigger":"{kind:always} | {kind:after,ticks:integer argument} | {kind:signal,name,source?:binding} | {kind:input,action,edge?:pressed|released|held,threshold?:0..1} | {kind:sequence_marker,source:binding,name}"}
    }), validate_behavior)?;
    builder.register_component::<BehaviorState>(BEHAVIOR_STATE, json!({"scope":"runtime","requires":[BEHAVIOR],"description":"Source-bound active state, frozen timers, parameter values, input edges and ordered transition decisions."}), validate_behavior_state)?;
    builder.register_resource(
        BEHAVIOR_SIGNALS,
        BehaviorSignals::default(),
        validation::validate_signals,
    )?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.behavior.scene@1", move |context| {
            registry.validate_context_scene(context)
        })?;
    tree::register(builder)?;
    regions::register(builder)?;
    Ok(())
}
