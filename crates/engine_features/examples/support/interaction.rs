//! Game-owned policy around the reusable fixed-tick hold helper.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, Plugin, SystemDescriptor, TickContext,
    Transform,
};
use engine_features::{
    FeaturesPlugin, HoldInteraction, HoldInteractionConfig, HoldOutcome, UiState,
    within_interaction_radius,
};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const ACTOR: &str = "b8100000-0000-4000-8000-000000000001";
pub const TARGET: &str = "b8100000-0000-4000-8000-000000000002";
pub const PARENT: &str = "b8100000-0000-4000-8000-000000000003";
pub const HUD: &str = "b8100000-0000-4000-8000-000000000004";
pub const RESOURCE: &str = "demo.hold_interaction@1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InteractionDemo {
    pub interaction: HoldInteraction,
    pub activations: u32,
    pub restart_held: bool,
    pub hud: String,
}
impl InteractionDemo {
    fn expected_hud(&self) -> Result<String, String> {
        Ok(if self.interaction.is_complete() {
            "Switch: online".into()
        } else {
            format!(
                "Switch: offline ({}%)",
                self.interaction.progress_percent()?
            )
        })
    }
    fn validate(&self) -> Result<(), String> {
        self.interaction.validate()?;
        if self.interaction.config() != HoldInteractionConfig::nearby(30)
            || self.activations != u32::from(self.interaction.is_complete())
            || self.hud != self.expected_hud()?
        {
            return Err("Interaction policy, effect or HUD disagrees with saved progress".into());
        }
        Ok(())
    }
}
struct InteractionPlugin;
impl Plugin for InteractionPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_action("interact", "Hold to activate the selected switch", 0., 1.)?;
        builder.register_action("restart", "Start a new interaction run", 0., 1.)?;
        let mut initial = InteractionDemo {
            interaction: HoldInteraction::new(HoldInteractionConfig::nearby(30))?,
            activations: 0,
            restart_held: false,
            hud: String::new(),
        };
        initial.hud = initial.expected_hud()?;
        builder.register_resource(RESOURCE, initial, InteractionDemo::validate)?;
        builder.add_system(
            SystemDescriptor::new("demo.interaction")
                .before("features.ui")
                .reads("engine.transform3d@1")
                .writes(RESOURCE),
            update,
        )?;
        Ok(())
    }
}
fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // This example selects exactly one target. Selection, LOS and permissions
    // belong to the game. Compose the parent frame before measuring proximity.
    let actor = world.world_matrix(ACTOR)?.w_axis.truncate().to_array();
    let target = world.world_matrix(TARGET)?.w_axis.truncate().to_array();
    let eligible = within_interaction_radius(actor, target, 1.)?;
    let restart = context.input.action("restart") > 0.;
    let state = world
        .resource_mut::<InteractionDemo>()
        .ok_or("Missing interaction resource")?;
    let restarting = restart && !state.restart_held;
    state.restart_held = restart;
    if restarting {
        state.interaction.reset()?;
        state.activations = 0;
    } else if state
        .interaction
        .step(eligible, context.input.action("interact") > 0.)?
        == HoldOutcome::Completed
    {
        // Apply game-owned rewards/door requests here, in this same tick. Do not
        // issue them on every observation of `is_complete`, or during restore.
        state.activations += 1;
    }
    state.hud = state.expected_hud()?;
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&engine_core::canonical_hash(
        &json!({"example":"interaction-patterns","version":1}),
    )?)?;
    builder.enable_player_controls("pause")?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(InteractionPlugin)?;
    Ok(builder)
}
pub fn scene() -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,
        "id":"b8100000-0000-4000-8000-000000000000",
        "label":"Interaction pattern contract",
        "entities":{
            ACTOR:{"label":"Actor","components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
            PARENT:{"label":"Target anchor","components":{"engine.transform3d@1":{"translation":[5,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
            TARGET:{"label":"Selected switch","parent":PARENT,"components":{"engine.transform3d@1":{"translation":[1,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
            HUD:{"label":"Interaction feedback","components":{"engine.ui@1":{
                "rect":[12,12,300,36],"font_size":16,"fit_viewport":true,
                "binding":{"resource":RESOURCE,"pointer":"/hud","format":"{value}"}
            }}}
        }
    })).unwrap()
}
pub fn input(actions: &[(&str, f32)]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|(name, value)| ((*name).into(), *value))
            .collect(),
        ..Default::default()
    }
}
pub fn state(engine: &Engine) -> &InteractionDemo {
    engine.world().resource::<InteractionDemo>().unwrap()
}
/// Test arrangement for a nonphysical actor, not a physics teleport recipe.
pub fn place_actor(engine: &Engine, x: f32) -> Result<Engine, String> {
    engine.edited_candidate(|world| {
        world
            .get_mut::<Transform>(ACTOR)
            .ok_or("Actor missing")?
            .translation[0] = x;
        Ok(())
    })
}
fn check(engine: &Engine, progress: u32, activations: u32) -> Result<(), String> {
    let state = state(engine);
    state.validate()?;
    if state.interaction.progress_ticks() != progress
        || state.activations != activations
        || engine
            .world()
            .get::<UiState>(HUD)
            .ok_or("HUD missing")?
            .text
            != state.hud
    {
        return Err("Interaction progress, once-only effect or bound HUD diverged".into());
    }
    Ok(())
}
/// Shared acceptance proof, run unchanged by Rust tests and native/Wasm builds.
pub fn acceptance() -> Result<Value, String> {
    let mut engine = builder()?.build(scene(), 73)?;
    engine.advance(40, input(&[("interact", 1.)]))?;
    check(&engine, 0, 0)?; // Target is at world X=6, not local X=1.
    engine = place_actor(&engine, 5.5)?;
    engine.advance(13, input(&[("interact", 1.)]))?;
    check(&engine, 13, 0)?;
    engine.set_player_paused(true)?;
    let paused = engine.snapshot()?;
    engine.advance(20, input(&[("interact", 1.)]))?;
    if engine.snapshot()? != paused {
        return Err("Pause advanced interaction".into());
    }
    let checkpoint = engine.checkpoint()?;
    let transported =
        serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    // Admit against the original scene without running gameplay startup again.
    let mut restored = builder()?.restore_checkpoint(scene(), transported)?;
    for candidate in [&mut engine, &mut restored] {
        candidate.set_player_paused(false)?;
        candidate.advance(9, input(&[]))?; // Device-held keys are cleared on resume/load.
        check(candidate, 13, 0)?;
        candidate.advance(16, input(&[("interact", 1.)]))?;
        check(candidate, 29, 0)?;
        candidate.step(input(&[("interact", 1.)]))?;
        check(candidate, 30, 1)?;
    }
    if engine.snapshot()? != restored.snapshot()? {
        return Err("Partial save continuation diverged".into());
    }
    let completed = engine.snapshot()?;
    let completed_save = engine.checkpoint()?;
    let transported =
        serde_json::from_str(&serde_json::to_string(&completed_save).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    restored = builder()?.restore_checkpoint(scene(), transported)?;
    for candidate in [&mut engine, &mut restored] {
        candidate.advance(60, input(&[("interact", 1.)]))?;
        check(candidate, 30, 1)?;
        candidate.step(input(&[("restart", 1.), ("interact", 1.)]))?;
        check(candidate, 0, 0)?;
        candidate.step(input(&[("restart", 1.), ("interact", 1.)]))?;
        check(candidate, 1, 0)?; // Holding restart does not repeatedly reset.
    }
    if engine.snapshot()? != restored.snapshot()? {
        return Err("Completed save continuation diverged".into());
    }
    let restart_save = engine.checkpoint()?;
    let transported =
        serde_json::from_str(&serde_json::to_string(&restart_save).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    restored = builder()?.restore_checkpoint(scene(), transported)?;
    for candidate in [&mut engine, &mut restored] {
        candidate.step(input(&[("restart", 1.), ("interact", 1.)]))?;
        check(candidate, 2, 0)?;
        *candidate = place_actor(candidate, 0.)?;
        candidate.step(input(&[]))?;
        check(candidate, 0, 0)?;
    }
    if engine.snapshot()? != restored.snapshot()? {
        return Err("Restart latch continuation diverged".into());
    }
    Ok(
        json!({"paused":paused,"checkpoint":checkpoint,"completed":completed,
        "completed_save":completed_save,"restart_save":restart_save,"final":engine.snapshot()?,
        "partial_save_continuation":true,"completed_save_continuation":true,"restart_latch_continuation":true}),
    )
}
