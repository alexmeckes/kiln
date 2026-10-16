//! Bounded interaction objectives and explicit in-place run restart.
mod runtime;
mod validation;
use engine_core::{Component, EngineBuilder, Plugin, SystemDescriptor};
use engine_features::{BehaviorRegistry, BoundBehaviorCall};
pub(super) use runtime::{blocks_controls, target_enabled};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub use validation::validate_game_flow_wiring;
pub const GAME_FLOW_RECIPE: &str = "objective_game_flow2d@1";
pub const GAME_FLOW: &str = "engine.objective_game_flow2d@1";
pub const GAME_FLOW_STATE: &str = "engine.game_flow_state@1";
pub const RESTART_RUN: &str = "game_flow.restart";
pub const FLOW_CONTROLS: &str = "recipe.game_flow.controls";
pub const FLOW_UPDATE: &str = "recipe.game_flow.update";
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionObjective {
    pub label: String,
    pub targets: Vec<String>,
    pub required_count: u32,
    #[serde(default)]
    pub prerequisites: Vec<String>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectiveGameFlow2d {
    pub hud: String,
    pub objectives: BTreeMap<String, InteractionObjective>,
    pub win_objectives: Vec<String>,
    pub won_text: String,
    pub failed_text: String,
    /// Mandatory game-owned reset: recipe cannot infer rewards or health.
    pub reset: BoundBehaviorCall,
    #[serde(default)]
    pub failure: Option<BoundBehaviorCall>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    #[default]
    Playing,
    Won,
    Failed,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectiveProgress {
    pub count: u32,
    pub unlocked: bool,
    pub complete: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameFlowState {
    pub source_hash: String,
    pub phase: RunPhase,
    pub objectives: BTreeMap<String, ObjectiveProgress>,
    pub restarts: u64,
    pub restart_held: bool,
    pub input_blocked: bool,
    pub failure_observed: bool,
    pub hud: String,
}
pub struct ObjectiveGameFlowPlugin;
impl Plugin for ObjectiveGameFlowPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        if super::interaction_recipe_descriptor(&b.catalog())["available"] != true {
            return Err("Install ObjectiveGameFlowPlugin after InteractionRecipePlugin".into());
        }
        let registry = b
            .extension::<BehaviorRegistry>()
            .cloned()
            .ok_or("Behavior registry missing")?;
        b.register_action(RESTART_RUN, "Restart the local run on a press edge", 0., 1.)?;
        b.register_component::<ObjectiveGameFlow2d>(GAME_FLOW,json!({"requires":[super::INTERACTOR],"entity_references":["/hud","/objectives/*/targets/*","/reset/bindings/*/entity_id","/failure/bindings/*/entity_id"],"description":"One local run: 1..32 interaction objectives with acyclic prerequisites, explicit victory objectives, game reset command and optional failure condition. See objective_game_flow2d@1 recipe."}),validation::config)?;
        b.register_resource(GAME_FLOW_STATE, GameFlowState::default(), validation::state)?;
        b.model_registry_mut()
            .register_scene_validator("engine.game_flow.wiring@1", move |s| {
                validate_game_flow_wiring(s, &registry)
            })?;
        b.add_startup_system(
            SystemDescriptor::new("recipe.game_flow.initialize")
                .after("recipe.interaction.initialize"),
            runtime::initialize,
        )?;
        b.add_reconcile_system(
            SystemDescriptor::new("recipe.game_flow.reconcile")
                .after("recipe.interaction.reconcile"),
            runtime::initialize,
        )?;
        b.add_restore_validator(runtime::validate_world);
        b.add_system(
            SystemDescriptor::new(FLOW_CONTROLS)
                .before(super::CONTROL_SYSTEM)
                .reads(GAME_FLOW)
                .writes(GAME_FLOW_STATE)
                .writes(super::CHARACTER_STATE)
                .writes(super::INTERACTION_STATE)
                .writes(super::INTERACTION_PROGRESS)
                .writes("engine.transform3d@1")
                .writes("engine.sprite_animation_state@1"),
            runtime::controls,
        )?;
        b.add_system(
            SystemDescriptor::new(FLOW_UPDATE)
                .after(super::INTERACTION_SYSTEM)
                .before("features.ui")
                .reads(GAME_FLOW)
                .reads(super::INTERACTION_PROGRESS)
                .writes(GAME_FLOW_STATE),
            runtime::update,
        )?;
        Ok(())
    }
}
pub fn game_flow_recipe_descriptor(catalog: &Value) -> Value {
    json!({"version":1,"available":super::interaction_recipe_descriptor(catalog)["available"]==true && catalog["components"].get(GAME_FLOW).is_some() && catalog["actions"].get(RESTART_RUN).is_some(),
        "description":"Interaction objective counters/prerequisites, progress/result HUD, playing/won/failed phases and explicit saved in-place restart.",
        "install":"Register game reset command and optional failure condition before FeaturesPlugin, then install ObjectiveGameFlowPlugin after InteractionRecipePlugin; rebuild native/Wasm.",
        "operations":{"prepare":{"command":"character","operation":"prepare_game_flow"},"validate":{"command":"character","operation":"validate_game_flow"}},
        "bounds":"One local interactor, 1..32 named objectives, 64 uniquely assigned interaction targets. Only explicit interaction completions count; prerequisite cycles and reused targets are rejected. No inferred quests, rewards, timers or campaign persistence.",
        "restart":"Press edge before physics: execute game reset, reset recipe holds/objectives/character pose and animation; require neutral controls. Clock and unrelated world/solver state continue. Not a full scene reload.",
        "save":"Source-pinned counts, phase, failure observation, restart edge and input barrier survive exact checkpoints; restore never calls reset/failure callbacks.",
        "guide":"docs/objective-game-flow.md"})
}
