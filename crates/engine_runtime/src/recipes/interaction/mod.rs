//! One local interactor, explicit targets and typed game-owned effects.
mod runtime;
mod validation;
use super::{CHARACTER, PRESENTATION_SYSTEM};
use engine_core::{Component, EngineBuilder, Plugin, SystemDescriptor};
use engine_features::{
    BehaviorRegistry, BoundBehaviorCall, HoldInteraction, HoldInteractionConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use validation::validate_interaction_wiring;
pub const INTERACTION_RECIPE: &str = "interaction2d@1";
pub const INTERACTOR: &str = "engine.interactor2d@1";
pub const INTERACTION_TARGET: &str = "engine.interaction_target2d@1";
pub const INTERACTION_PROGRESS: &str = "engine.interaction_progress@1";
pub const INTERACTION_STATE: &str = "engine.interaction_state@1";
pub const INTERACT: &str = "character.interact";
pub const INTERACTION_SYSTEM: &str = "recipe.interaction";
pub const MAX_TARGETS: usize = 64;

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interactor2d {
    pub hud: String,
    pub targets: Vec<String>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionTarget2d {
    pub radius: f32,
    pub prompt: String,
    pub unavailable_prompt: String,
    pub hold: HoldInteractionConfig,
    pub completion: BoundBehaviorCall,
    #[serde(default)]
    pub eligibility: Option<BoundBehaviorCall>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionProgress {
    pub source_hash: String,
    pub hold: HoldInteraction,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionState {
    pub selected: Option<String>,
    pub held: bool,
    pub must_release: bool,
    pub respawns: u64,
    pub progress_percent: u32,
    pub prompt: String,
    pub status: InteractionStatus,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractionStatus {
    #[default]
    None,
    Ready,
    Unavailable,
    Charging,
    Complete,
    Release,
}
pub struct InteractionRecipePlugin;
impl Plugin for InteractionRecipePlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        if !super::character_recipe_descriptor(&b.catalog())["available"]
            .as_bool()
            .unwrap_or(false)
        {
            return Err(
                "InteractionRecipePlugin requires ControllableCharacterPlugin first".into(),
            );
        }
        let capabilities = b
            .extension::<BehaviorRegistry>()
            .cloned()
            .ok_or("Install the typed behavior registry before FeaturesPlugin")?;
        b.register_action(
            INTERACT,
            "Press/hold to interact with selected local target",
            0.,
            1.,
        )?;
        b.register_component::<Interactor2d>(INTERACTOR,json!({"description":"Local character target selector; completed XY positions, distance then UUID order; hold cannot chain across targets.","requires":[CHARACTER],"entity_references":["/hud","/targets/*"],"fields":{"hud":"dedicated UI bound to interaction_state.prompt","targets":"1..64 distinct target UUIDs"}}),validation::interactor)?;
        b.register_component::<InteractionTarget2d>(INTERACTION_TARGET,json!({"description":"Explicit point-range target with a typed completion command and optional eligibility condition. Range does not imply line of sight.","requires":["engine.transform3d@1"],"entity_references":["/completion/bindings/*/entity_id","/eligibility/bindings/*/entity_id"],"fields":{"radius":"0.01..100 world XY meters","prompt":"1..128 UTF-8 bytes","unavailable_prompt":"1..128 UTF-8 bytes","hold":"HoldInteractionConfig: duration_ticks1..216000, on_release/on_ineligible retain/reset","completion":"BoundBehaviorCall; bindings plus call, no parameters","eligibility":"optional BoundBehaviorCall condition"}}),validation::target)?;
        b.register_component::<InteractionProgress>(INTERACTION_PROGRESS,json!({"scope":"runtime","requires":[INTERACTION_TARGET],"description":"Source-pinned hold progress; completion is synchronous, exactly once per authored target lifetime."}),|p| {p.hold.validate()?; if p.source_hash.len()!=64 {return Err("Invalid interaction source hash".into())} Ok(())})?;
        b.register_resource(
            INTERACTION_STATE,
            InteractionState::default(),
            validation::state,
        )?;
        b.model_registry_mut()
            .register_scene_validator("engine.interaction.wiring@1", move |s| {
                validate_interaction_wiring(s, &capabilities)
            })?;
        b.add_startup_system(
            SystemDescriptor::new("recipe.interaction.initialize"),
            runtime::initialize,
        )?;
        b.add_reconcile_system(
            SystemDescriptor::new("recipe.interaction.reconcile"),
            runtime::initialize,
        )?;
        b.add_restore_validator(runtime::validate_world);
        b.add_system(
            SystemDescriptor::new(INTERACTION_SYSTEM)
                .after(PRESENTATION_SYSTEM)
                .before("features.ui")
                .before("features.audio_mixer")
                .before("features.particles")
                .before("features.trails")
                .reads(INTERACTOR)
                .reads(INTERACTION_TARGET)
                .reads(super::CHARACTER_STATE)
                .reads("engine.transform3d@1")
                .writes(INTERACTION_PROGRESS)
                .writes(INTERACTION_STATE),
            runtime::update,
        )?;
        Ok(())
    }
}
pub fn interaction_recipe_descriptor(catalog: &Value) -> Value {
    let available = super::character_recipe_descriptor(catalog)["available"] == true
        && catalog["components"].get(INTERACTOR).is_some()
        && catalog["components"].get(INTERACTION_TARGET).is_some()
        && catalog["actions"].get(INTERACT).is_some()
        && catalog["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == INTERACTION_SYSTEM));
    json!({"description":"Local 2D interaction recipe: deterministic target selection, typed eligibility/completion, prompt and progress, pause and exact saved continuation.","version":1,"available":available,
        "install":"Register custom commands/conditions in BehaviorRegistry before FeaturesPlugin; install ControllableCharacterPlugin then InteractionRecipePlugin; rebuild native/Wasm.",
        "operations":{"prepare":{"command":"character","operation":"prepare_interaction"},"validate":{"command":"character","operation":"validate_interaction"}},
        "action":INTERACT,"capability_discovery":{"command":"behavior","action":"inspect","scene":"destination scene"},
        "bounds":"One character/interactor, 1..64 explicit XY point-range targets. No implicit raycast, inventory, reward or door policy. Eligibility reads immutable world state. Completion uses registered commands; callback writes must respect subsystem authority and schedule.",
        "selection":"Nearest eligible unfinished target; otherwise nearest in-range target reports unavailable/complete. Ties use UUID. Changing targets while held requires release; respawn interrupts without rearming completed targets.",
        "save":"Source-pinned target counters, selection, held/release latch and prompt are saved. Completion executes synchronously once, callback errors quarantine; no external side-effect exactly-once claim.",
        "guide":"docs/interaction-recipe.md"})
}
