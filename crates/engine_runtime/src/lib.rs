//! Default engine composition and backwards-compatible tool/browser facade.
//! Reusable scheduling/state lives in engine_core; game rules live in game_arena.
pub use engine_core::{
    AlphaMode, Checkpoint, GameEvent, LightKind, MAX_ADVANCE_TICKS, RenderEntity, RenderLight,
    RenderMaterialFeatures, TICK_HZ,
};
mod effects_preview;
pub use effects_preview::effects_preview;

use engine_core::{Engine, EngineBuilder, Plugin};
use engine_model::{ComponentRegistry, Diagnostic, Scene};
pub use engine_physics::{NavigationAgent, NavigationAgentState, navigation_agent_foot};
pub use engine_physics2d::{NavigationAgent2d, NavigationAgentState2d};
pub use game_arena::{InputFrame, Snapshot};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
pub mod network;
pub mod presentation;
pub mod progress;
pub mod recipes;
pub mod session;
pub const RUNTIME_VERSION: &str = engine_core::CORE_VERSION;

/// Each application links one factory into both its native and Wasm runtimes.
pub type ApplicationFactory = fn() -> Result<EngineBuilder, String>;
thread_local! { static APPLICATION: Cell<Option<ApplicationFactory>> = const { Cell::new(None) }; }

pub fn install_application(factory: ApplicationFactory) -> Result<(), String> {
    factory()?;
    APPLICATION.with(|slot| {
        if slot.get().is_some() {
            return Err("Application factory is already installed on this thread".into());
        }
        slot.set(Some(factory));
        Ok(())
    })
}
pub fn has_application() -> bool {
    APPLICATION.with(|slot| slot.get().is_some())
}
fn application_builder() -> Result<Option<EngineBuilder>, String> {
    APPLICATION.with(|slot| slot.get().map(|factory| factory()).transpose())
}

/// Discover the same immutable animation adapters used by the selected factory.
/// A custom application that omits sequencing never inherits a fallback registry.
pub fn application_sequence_targets()
-> Result<engine_features::sequence_targets::SequenceTargetRegistry, String> {
    if let Some(builder) = application_builder()? {
        return builder
            .extension::<engine_features::sequence_targets::SequenceTargetRegistry>()
            .cloned()
            .ok_or_else(|| "The selected application has no sequence target registry".into());
    }
    Ok(engine_features::sequence_targets::SequenceTargetRegistry::builtin())
}

/// Discover the selected application's immutable typed gameplay capabilities.
pub fn application_behavior_registry() -> Result<engine_features::behavior::BehaviorRegistry, String>
{
    if let Some(builder) = application_builder()? {
        return builder
            .extension::<engine_features::behavior::BehaviorRegistry>()
            .cloned()
            .ok_or_else(|| "The selected application has no behavior registry".into());
    }
    gameplay_behavior_registry()
}

/// Builtin feature controls plus optional 2D/3D navigation and interaction
/// adapters. Install before FeaturesPlugin; install the matching physics and
/// observation plugins to execute their capabilities. Custom factories remain
/// authoritative and may register a smaller set instead.
pub fn gameplay_behavior_registry() -> Result<engine_features::behavior::BehaviorRegistry, String> {
    let mut registry = engine_features::behavior::BehaviorRegistry::builtin();
    engine_physics::register_navigation_behaviors(&mut registry)?;
    engine_physics2d::register_navigation2d_behaviors(&mut registry)?;
    engine_physics::register_physics_behaviors(&mut registry)?;
    engine_physics2d::register_physics2d_behaviors(&mut registry)?;
    Ok(registry)
}

pub fn application_registry() -> Result<ComponentRegistry, String> {
    Ok(authoring_builder()?.model_registry().clone())
}

fn builtin_type_builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    network::NetworkPlugin.build(&mut builder)?;
    engine_physics::PhysicsTypesPlugin.build(&mut builder)?;
    engine_physics2d::Physics2dTypesPlugin.build(&mut builder)?;
    gameplay_behavior_registry()?.install(&mut builder)?;
    engine_features::FeaturesTypesPlugin.build(&mut builder)?;
    engine_physics::PhysicsRagdollTypesPlugin.build(&mut builder)?;
    engine_physics::PhysicsBehaviorTypesPlugin.build(&mut builder)?;
    engine_physics2d::Physics2dBehaviorTypesPlugin.build(&mut builder)?;
    game_arena::ArenaTypesPlugin.build(&mut builder)?;
    Ok(builder)
}
/// The authored data contract plus the selected application's authoring identity.
/// Unlike the runtime catalog, this also changes for authoring-only code changes.
pub fn application_authoring_catalog() -> Result<serde_json::Value, String> {
    Ok(authoring_builder()?.authoring_catalog())
}

fn authoring_builder() -> Result<EngineBuilder, String> {
    // Application-specific identities belong in the small game factory. Embedding
    // a per-build environment value here recompiles the shared runtime and every
    // downstream host for each gameplay edit, including Wasm.
    let mut builder = application_builder()?.map_or_else(builtin_type_builder, Ok)?;
    // Features may be registered before a game declares its logical actions.
    // Admission uses the completed factory, and the captured action set is part
    // of the authoring catalog so adding/removing an action changes edit guards.
    if builder
        .model_registry()
        .contains(engine_features::behavior::BEHAVIOR)
    {
        let actions: std::collections::BTreeSet<String> = builder.catalog()["actions"]
            .as_object()
            .ok_or("Application action catalog must be an object")?
            .keys()
            .cloned()
            .collect();
        let identity = engine_core::canonical_hash(&actions)?;
        builder.model_registry_mut().register_scene_validator(
            &format!("engine.behavior.input_actions@1:{identity}"),
            move |scene| {
                let mut diagnostics = Vec::new();
                for (id, entity) in &scene.entities {
                    use engine_features::behavior::{
                        BEHAVIOR, BEHAVIOR_REGIONS, Behavior, BehaviorRegions,
                        behavior_input_actions,
                    };
                    // Component validators report malformed graphs separately.
                    let mut graphs = Vec::new();
                    if let Some(value) = entity.components.get(BEHAVIOR)
                        && let Ok(source) = serde_json::from_value::<Behavior>(value.clone())
                    {
                        graphs.push((BEHAVIOR, source));
                    }
                    if let Some(value) = entity.components.get(BEHAVIOR_REGIONS)
                        && let Ok(source) = serde_json::from_value::<BehaviorRegions>(value.clone())
                    {
                        graphs.extend(source.regions.into_iter().map(|r| (BEHAVIOR_REGIONS, r.behavior)));
                    }
                    for (component, source) in graphs {
                        for action in behavior_input_actions(&source) {
                            if !actions.contains(&action) {
                                diagnostics.push(Diagnostic::new(
                                    "behavior_input_action",
                                    format!("/entities/{id}/components/{component}"),
                                    format!("Behavior input action {action} is not registered by the selected application"),
                                ));
                            }
                        }
                    }
                }
                diagnostics
            },
        )?;
    }
    Ok(builder)
}
pub fn application_catalog() -> Result<serde_json::Value, String> {
    if let Some(builder) = application_builder()? {
        return Ok(builder.catalog());
    }
    let mut builder = EngineBuilder::new();
    network::NetworkPlugin.build(&mut builder)?;
    engine_physics::PhysicsPlugin.build(&mut builder)?;
    engine_physics2d::Physics2dPlugin.build(&mut builder)?;
    gameplay_behavior_registry()?.install(&mut builder)?;
    engine_features::FeaturesPlugin.build(&mut builder)?;
    engine_features::CameraCompositionPlugin.build(&mut builder)?;
    engine_physics::PhysicsCameraPlugin.build(&mut builder)?;
    engine_physics::PhysicsCameraCompositionPlugin.build(&mut builder)?;
    engine_features::PerceptionPlugin.build(&mut builder)?;
    engine_physics::PhysicsBehaviorPlugin.build(&mut builder)?;
    engine_physics::PhysicsCharacterEnvironmentPlugin.build(&mut builder)?;
    engine_physics::PhysicsRagdollPlugin.build(&mut builder)?;
    engine_physics2d::Physics2dBehaviorPlugin.build(&mut builder)?;
    engine_physics::PhysicsNavigationPlugin.build(&mut builder)?;
    engine_physics2d::PhysicsNavigation2dPlugin.build(&mut builder)?;
    engine_physics2d::PhysicsPlatformerNavigation2dPlugin.build(&mut builder)?;
    game_arena::ArenaTypesPlugin.build(&mut builder)?;
    Ok(builder.catalog())
}
pub fn parse_scene(text: &str) -> Result<Scene, Vec<Diagnostic>> {
    let registry = application_registry()
        .map_err(|e| vec![Diagnostic::new("application_registry", "/", e)])?;
    Scene::from_json_with_registry(text, &registry)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveGame {
    pub format: String,
    pub version: u32,
    pub label: String,
    pub checkpoint: Checkpoint,
    pub checksum: String,
}
impl SaveGame {
    fn digest(&self) -> Result<String, String> {
        engine_core::canonical_hash(&(&self.format, self.version, &self.label, &self.checkpoint))
    }
}

pub struct Simulation {
    engine: Engine,
}
impl Simulation {
    pub fn from_json(text: &str, seed: u64, preview: bool) -> Result<Self, String> {
        let scene = parse_scene(text)
            .map_err(|d| serde_json::to_string(&d).unwrap_or_else(|_| "Invalid scene".into()))?;
        if preview {
            Self::preview(scene, seed)
        } else {
            Self::new(scene, seed)
        }
    }
    pub fn parse_scene(text: &str) -> Result<Scene, Vec<Diagnostic>> {
        parse_scene(text)
    }
    pub fn new(scene: Scene, seed: u64) -> Result<Self, String> {
        Self::from_builder(Self::builder_for_scene(&scene)?, scene, seed)
    }

    /// Rehydrate trusted typed state without running startup callbacks again.
    /// The checkpoint still validates source, catalog, application and state.
    pub fn from_checkpoint(scene: Scene, checkpoint: Checkpoint) -> Result<Self, String> {
        Ok(Self {
            engine: Self::builder_for_scene(&scene)?.restore_checkpoint(scene, checkpoint)?,
        })
    }

    fn builder_for_scene(scene: &Scene) -> Result<EngineBuilder, String> {
        if let Some(builder) = application_builder()? {
            return Ok(builder);
        }
        let needs_audio_physics = |dimension| {
            scene
                .entities
                .values()
                .filter_map(|entity| entity.components.get(engine_features::AUDIO_MIXER))
                .filter_map(|value| {
                    serde_json::from_value::<engine_features::AudioMixer>(value.clone()).ok()
                })
                .any(|mixer| {
                    mixer.cues.values().any(|cue| {
                        cue.spatial
                            .as_ref()
                            .and_then(|s| s.physics.as_ref())
                            .is_some_and(|p| p.dimension == dimension)
                    })
                })
        };
        let needs_perception_physics = |dimension| {
            scene
                .entities
                .values()
                .filter_map(|e| e.components.get(engine_features::PERCEPTION))
                .filter_map(|v| {
                    serde_json::from_value::<engine_features::Perception>(v.clone()).ok()
                })
                .any(|s| s.occlusion && s.dimension == dimension)
        };
        let mut builder = EngineBuilder::new();
        network::NetworkPlugin.build(&mut builder)?;
        if needs_perception_physics(engine_features::PerceptionDimension::Xyz)
            || needs_audio_physics(engine_features::AudioPhysicsDimension::Xyz)
            || scene.entities.values().any(|e| {
                e.components.contains_key(engine_physics::RIGID_BODY)
                    || e.components
                        .get(engine_features::terrain::stream::TERRAIN_STREAM)
                        .and_then(|v| v.get("physics"))
                        .and_then(|v| v.as_bool())
                        == Some(true)
            })
        {
            engine_physics::PhysicsPlugin.build(&mut builder)?;
        }
        if needs_perception_physics(engine_features::PerceptionDimension::Xy)
            || needs_audio_physics(engine_features::AudioPhysicsDimension::Xy)
            || scene.entities.values().any(|entity| {
                entity
                    .components
                    .contains_key(engine_physics2d::RIGID_BODY2D)
                    || entity
                        .components
                        .contains_key(engine_features::CHUNKED_LEVEL_MAP)
                    || entity
                        .components
                        .contains_key(engine_physics2d::NAVIGATION_OBSTACLE2D)
            })
        {
            engine_physics2d::Physics2dPlugin.build(&mut builder)?;
        }
        if scene
            .entities
            .values()
            .any(|entity| entity.components.contains_key("game.player@1"))
        {
            game_arena::ArenaPlugin.build(&mut builder)?;
        } else {
            game_arena::ArenaTypesPlugin.build(&mut builder)?;
        }
        gameplay_behavior_registry()?.install(&mut builder)?;
        engine_features::FeaturesPlugin.build(&mut builder)?;
        engine_features::CameraCompositionPlugin.build(&mut builder)?;
        engine_features::PerceptionPlugin.build(&mut builder)?;
        if builder
            .resource_scope(engine_physics::PHYSICS_STATE)
            .is_some()
        {
            engine_physics::PhysicsCameraPlugin.build(&mut builder)?;
            engine_physics::PhysicsCameraCompositionPlugin.build(&mut builder)?;
            engine_physics::PhysicsBehaviorPlugin.build(&mut builder)?;
            engine_physics::PhysicsCharacterEnvironmentPlugin.build(&mut builder)?;
            engine_physics::PhysicsRagdollPlugin.build(&mut builder)?;
        }
        if builder
            .resource_scope(engine_physics2d::PHYSICS2D_STATE)
            .is_some()
        {
            engine_physics2d::Physics2dBehaviorPlugin.build(&mut builder)?;
        }
        if scene
            .entities
            .values()
            .any(|entity| entity.components.contains_key(engine_physics::NAV_AGENT))
        {
            engine_physics::PhysicsNavigationPlugin.build(&mut builder)?;
        }
        if scene.entities.values().any(|entity| {
            entity
                .components
                .contains_key(engine_physics2d::NAVIGATION_AGENT2D)
                || entity
                    .components
                    .contains_key(engine_physics2d::NAVIGATION_OBSTACLE2D)
        }) {
            engine_physics2d::PhysicsNavigation2dPlugin.build(&mut builder)?;
        }
        if scene.entities.values().any(|e| {
            e.components
                .contains_key(engine_physics2d::PLATFORMER_AGENT2D)
        }) {
            engine_physics2d::PhysicsPlatformerNavigation2dPlugin.build(&mut builder)?;
        }
        Ok(builder)
    }
    /// Static editing composition: schema-aware rendering without gameplay systems.
    pub fn preview(scene: Scene, seed: u64) -> Result<Self, String> {
        if let Some(builder) = application_builder()? {
            return Self::from_builder(builder.for_preview(), scene, seed);
        }
        Self::from_builder(builtin_type_builder()?, scene, seed)
    }

    /// Exercise a sequence with the selected application's target contracts and
    /// a narrow feature schedule. Game callbacks and physics never execute.
    pub fn sequence_preview(
        scene: Scene,
        owner: &str,
        ticks: u32,
        seed: u64,
    ) -> Result<Self, String> {
        let builder = if let Some(builder) = application_builder()? {
            builder
        } else {
            builtin_type_builder()?
        };
        Ok(Self {
            engine: engine_features::sequence_preview::preview_sequence(
                builder, scene, owner, ticks, seed,
            )?,
        })
    }
    /// Isolated typed UI edits and localization, without application callbacks.
    pub fn ui_preview(scene: Scene, seed: u64) -> Result<Self, String> {
        let builder = application_builder()?.map_or_else(builtin_type_builder, Ok)?;
        Self::from_builder(engine_features::ui_preview_builder(builder)?, scene, seed)
    }

    /// Compose independent plugins without modifying this facade or engine internals.
    pub fn from_builder(builder: EngineBuilder, scene: Scene, seed: u64) -> Result<Self, String> {
        Ok(Self {
            engine: builder.build(scene, seed)?,
        })
    }
    pub fn chunk_page_candidate(
        &self,
        plan: &engine_features::ChunkPagePlan,
        pages: &std::collections::BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Ok(Self {
            engine: engine_features::prepare_chunk_pages(&self.engine, plan, pages)?,
        })
    }
    pub fn engine(&self) -> &Engine {
        &self.engine
    }
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }
    pub fn catalog(&self) -> serde_json::Value {
        self.engine.catalog()
    }
    pub fn presentation(&self) -> Vec<RenderEntity> {
        self.engine.presentation()
    }
    pub fn step(&mut self, input: InputFrame) -> Result<(), String> {
        self.engine.step(self.compatibility_input(input)?)
    }
    /// Legacy input mapping followed by the same profiled logical-action step.
    pub fn step_profiled(
        &mut self,
        input: InputFrame,
        now_ms: &mut dyn FnMut() -> f64,
    ) -> (Result<(), String>, engine_core::TickProfile) {
        let mut clock = engine_core::profiling::ProfileClock::new(now_ms);
        let start = clock.now_ms();
        let mapped = self.compatibility_input(input);
        let mapping_ms = clock.elapsed_ms(start);
        let (result, mut report) = match mapped {
            Ok(input) => self.engine.step_profiled(input, &mut || clock.now_ms()),
            Err(error) => (
                Err(error.clone()),
                engine_core::TickProfile {
                    tick_before: self.engine.tick(),
                    tick_after: self.engine.tick(),
                    fault: Some(error),
                    failed_phase: Some("compatibility_input".into()),
                    clock_valid: true,
                    ..Default::default()
                },
            ),
        };
        report.phases.insert(
            0,
            engine_core::ProfileSample {
                name: "compatibility_input".into(),
                duration_ms: mapping_ms,
            },
        );
        report.total_ms = clock.elapsed_ms(start);
        report.clock_valid &= clock.is_valid();
        (result, report)
    }
    pub fn advance(&mut self, ticks: u32, input: InputFrame) -> Result<(), String> {
        self.engine.advance(ticks, self.compatibility_input(input)?)
    }
    fn compatibility_input(&self, input: InputFrame) -> Result<engine_core::InputState, String> {
        let mut mapped = input.into_input_state()?;
        mapped
            .actions
            .retain(|name, value| *value != 0. || self.engine.world().has_action(name));
        Ok(mapped)
    }
    pub fn try_snapshot(&self) -> Result<Snapshot, String> {
        game_arena::compatibility_snapshot(&self.engine)
    }
    pub fn snapshot(&self) -> Snapshot {
        self.try_snapshot()
            .expect("Registered state must remain serializable")
    }
    pub fn try_checkpoint(&self) -> Result<Checkpoint, String> {
        self.engine.checkpoint()
    }
    pub fn checkpoint(&self) -> Checkpoint {
        self.try_checkpoint().expect(
            "Cannot checkpoint invalid or faulted state; use try_checkpoint() for a fallible API",
        )
    }
    pub fn save_game(&self, label: &str) -> Result<SaveGame, String> {
        if label.len() > 128 || label.chars().any(char::is_control) {
            return Err("Save label must be at most 128 bytes without control characters".into());
        }
        let mut save = SaveGame {
            format: "engine-save".into(),
            version: 1,
            label: label.into(),
            checkpoint: self.try_checkpoint()?,
            checksum: String::new(),
        };
        save.checksum = save.digest()?;
        Ok(save)
    }
    pub fn load_game(&mut self, save: SaveGame) -> Result<(), String> {
        *self = self.saved_candidate(save)?;
        Ok(())
    }
    /// Restore a separate candidate without rebuilding the authored start scene.
    /// The original simulation remains available while the host admits its assets.
    pub fn saved_candidate(&self, save: SaveGame) -> Result<Self, String> {
        if save.format != "engine-save"
            || save.version != 1
            || save.label.len() > 128
            || save.label.chars().any(char::is_control)
            || save.digest()? != save.checksum
        {
            return Err("Savegame format, bounds or checksum mismatch".into());
        }
        Ok(Self {
            engine: self.engine.restored_candidate(save.checkpoint)?,
        })
    }
    pub fn restore(&mut self, checkpoint: Checkpoint) -> Result<(), String> {
        self.engine.restore(checkpoint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_application_factory_preserves_types_in_editor_and_binds_saves() {
        #[derive(engine_core::Component, Clone, Serialize, Deserialize)]
        struct Custom {
            value: f32,
        }
        fn factory() -> Result<EngineBuilder, String> {
            let mut b = EngineBuilder::new();
            b.register_component::<Custom>(
                "custom.value@1",
                serde_json::json!({"fields":{"value":{"type":"number"}}}),
                |v| {
                    if v.value.is_finite() {
                        Ok(())
                    } else {
                        Err("finite".into())
                    }
                },
            )?;
            b.set_application_identity(&"1".repeat(64))?;
            b.add_startup_system(
                engine_core::SystemDescriptor::new("custom.start"),
                |world, _| {
                    let id = world.query::<Custom>()[0].clone();
                    world.get_mut::<Custom>(&id).unwrap().value += 1.;
                    Ok(())
                },
            )?;
            Ok(b)
        }
        std::thread::spawn(|| {
            install_application(factory).unwrap();
            assert!(has_application());
            let mut scene = engine_model::sample_scene();
            scene.entities.clear();
            let id = "20000000-0000-4000-8000-000000000001";
            scene.entities.insert(
                id.into(),
                engine_model::EntityDef {
                    label: "Custom".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([(
                        "custom.value@1".into(),
                        serde_json::json!({"value":4.}),
                    )]),
                },
            );
            let source = serde_json::to_string(&scene).unwrap();
            let preview = Simulation::from_json(&source, 1, true).unwrap();
            assert_eq!(
                preview.engine().world().get::<Custom>(id).unwrap().value,
                4.
            );
            let mut game = Simulation::from_json(&source, 1, false).unwrap();
            assert_eq!(game.engine().world().get::<Custom>(id).unwrap().value, 5.);
            game.advance(1, InputFrame::default()).unwrap();
            assert_eq!(game.engine().tick(), 1);
            assert!(
                game.step(InputFrame {
                    move_x: 1.,
                    ..Default::default()
                })
                .is_err()
            );
            let save = game.save_game("Slot one").unwrap();
            game.engine_mut()
                .advance(3, engine_core::InputState::default())
                .unwrap();
            game.load_game(save.clone()).unwrap();
            assert_eq!(game.engine().tick(), 1);
            let before = game.engine().snapshot().unwrap().state_hash;
            let mut bad = save;
            bad.label = "modified".into();
            assert!(game.load_game(bad).is_err());
            assert_eq!(game.engine().snapshot().unwrap().state_hash, before);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn empty_and_static_scenes_need_no_player() {
        let mut scene = engine_model::sample_scene();
        scene.entities.clear();
        let mut simulation = Simulation::new(scene, 1).unwrap();
        simulation.advance(10, InputFrame::default()).unwrap();
        assert_eq!(simulation.snapshot().tick, 10);
        assert!(simulation.presentation().is_empty());
        let checkpoint = simulation.checkpoint();
        simulation.advance(10, InputFrame::default()).unwrap();
        simulation.restore(checkpoint).unwrap();
        assert_eq!(simulation.snapshot().tick, 10);
    }
    #[test]
    fn arena_runs_through_registered_kernel_and_restores() {
        let scene = engine_model::sample_scene();
        let mut run = Simulation::new(scene.clone(), 17).unwrap();
        run.advance(
            120,
            InputFrame {
                move_x: 1.,
                move_z: 0.,
                dash: true,
            },
        )
        .unwrap();
        let cp = run.checkpoint();
        run.advance(30, InputFrame::default()).unwrap();
        let expected = run.snapshot();
        let mut other = Simulation::new(scene, 99).unwrap();
        other.restore(cp).unwrap();
        other.advance(30, InputFrame::default()).unwrap();
        assert_eq!(expected, other.snapshot());
        assert!(
            run.catalog()["systems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"] == "arena.gameplay")
        );
    }
    #[test]
    fn preview_accepts_rotated_or_parented_arena_content_without_playing() {
        let mut scene = engine_model::sample_scene();
        let parent = scene
            .entities
            .iter()
            .find(|(_, e)| !e.components.contains_key("engine.body@1"))
            .unwrap()
            .0
            .clone();
        let player = scene
            .entities
            .values_mut()
            .find(|e| e.components.contains_key("game.player@1"))
            .unwrap();
        player.parent = Some(parent);
        let run = Simulation::preview(scene, 1).unwrap();
        assert!(run.catalog()["systems"].as_array().unwrap().is_empty());
    }
}
