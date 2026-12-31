//! Default engine composition and backwards-compatible tool/browser facade.
//! Reusable scheduling/state lives in engine_core; legacy arena glue is isolated
//! in compatibility. New games install their own application factory.
#![forbid(unsafe_code)]
pub use engine_core::{
    AlphaMode, Checkpoint, GameEvent, LightKind, MAX_ADVANCE_TICKS, RenderEntity, RenderLight,
    RenderMaterialFeatures, TICK_HZ,
};
mod effects_preview;
pub use effects_preview::effects_preview;

use engine_core::{Engine, EngineBuilder, Plugin};
use engine_model::{ComponentRegistry, Diagnostic, Scene};
#[cfg(feature = "physics3d")]
pub use engine_physics::{NavigationAgent, NavigationAgentState, navigation_agent_foot};
#[cfg(feature = "physics2d")]
pub use engine_physics2d::{NavigationAgent2d, NavigationAgentState2d};
pub mod compatibility;
pub use compatibility::{InputFrame, Snapshot};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::sync::{Arc, OnceLock};
pub mod animation_lod_focus;
pub use animation_lod_focus::{
    collect_player_lod_focus_points, sync_animation_lod_focus_from_players,
};
pub mod rig_clips {
    pub use engine_features::rig::{
        RIG_CLIPS_BINARY_MAGIC, RIG_CLIPS_BINARY_VERSION, RigClipsAsset, RigCompressConfig,
        RigCompressStats, RigEncodeError, compress_rig_clips_asset, decode_rig_clips_v2,
        encode_rig_clips_v2, encode_rig_clips_v2_with_stats, parse_rig_clips_asset,
    };
}
pub mod frame_pacer;
pub mod network;
pub mod presentation;
pub mod profile_stats;
pub mod progress;
pub mod recipes;
pub mod schedule_telemetry;
pub mod session;
pub const RUNTIME_VERSION: &str = engine_core::CORE_VERSION;

struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Exact compact JSON byte length matching `serde_json::to_vec(value)?.len()` with zero heap allocation.
pub(crate) fn encoded_json_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, String> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_err(|error| error.to_string())?;
    Ok(counter.0)
}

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
/// The factory installed on this thread, if any. Unlike [`application_catalog`] it never
/// falls back to the bundled registry.
pub fn installed_application() -> Option<ApplicationFactory> {
    APPLICATION.with(|slot| slot.get())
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
    #[cfg_attr(
        not(any(feature = "physics3d", feature = "physics2d")),
        allow(unused_mut)
    )]
    let mut registry = engine_features::behavior::BehaviorRegistry::builtin();
    #[cfg(feature = "physics3d")]
    engine_physics::register_navigation_behaviors(&mut registry)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::register_navigation2d_behaviors(&mut registry)?;
    #[cfg(feature = "physics3d")]
    engine_physics::register_physics_behaviors(&mut registry)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::register_physics2d_behaviors(&mut registry)?;
    Ok(registry)
}

pub fn application_registry() -> Result<ComponentRegistry, String> {
    if !has_application() {
        static BUILTIN: OnceLock<ComponentRegistry> = OnceLock::new();
        if let Some(cached) = BUILTIN.get() {
            return Ok(cached.clone());
        }
        let built = authoring_builder()?.model_registry().clone();
        return Ok(BUILTIN.get_or_init(|| built).clone());
    }
    Ok(authoring_builder()?.model_registry().clone())
}

fn builtin_type_builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    network::NetworkPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsTypesPlugin.build(&mut builder)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::Physics2dTypesPlugin.build(&mut builder)?;
    gameplay_behavior_registry()?.install(&mut builder)?;
    engine_features::FeaturesTypesPlugin.build(&mut builder)?;
    engine_features::ScriptTypesPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsRagdollTypesPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsBehaviorTypesPlugin.build(&mut builder)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::Physics2dBehaviorTypesPlugin.build(&mut builder)?;
    compatibility::install_types(&mut builder)?;
    Ok(builder)
}
/// Borrowed/shared authoring catalog. Caches the immutable built-in catalog
/// across calls while re-evaluating installed custom factories dynamically.
pub fn application_authoring_catalog_shared() -> Result<Arc<serde_json::Value>, String> {
    if !has_application() {
        static BUILTIN: OnceLock<Arc<serde_json::Value>> = OnceLock::new();
        if let Some(cached) = BUILTIN.get() {
            return Ok(Arc::clone(cached));
        }
        let built = Arc::new(authoring_builder()?.authoring_catalog());
        return Ok(Arc::clone(BUILTIN.get_or_init(|| built)));
    }
    Ok(Arc::new(authoring_builder()?.authoring_catalog()))
}
/// The authored data contract plus the selected application's authoring identity.
/// Unlike the runtime catalog, this also changes for authoring-only code changes.
pub fn application_authoring_catalog() -> Result<serde_json::Value, String> {
    Ok((*application_authoring_catalog_shared()?).clone())
}

/// Re-run factory and authoring registration at each verification boundary.
pub fn application_identities() -> Result<engine_core::CompiledApplicationIdentities, String> {
    Ok(authoring_builder()?.into_compiled_identities())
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
        let actions: std::collections::BTreeSet<String> =
            builder.action_names().map(str::to_owned).collect();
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
pub fn application_catalog_shared() -> Result<Arc<serde_json::Value>, String> {
    if let Some(builder) = application_builder()? {
        return Ok(Arc::new(builder.catalog()));
    }
    static BUILTIN: OnceLock<Arc<serde_json::Value>> = OnceLock::new();
    if let Some(cached) = BUILTIN.get() {
        return Ok(Arc::clone(cached));
    }
    let mut builder = EngineBuilder::new();
    network::NetworkPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsPlugin.build(&mut builder)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::Physics2dPlugin.build(&mut builder)?;
    gameplay_behavior_registry()?.install(&mut builder)?;
    engine_features::FeaturesPlugin.build(&mut builder)?;
    engine_features::CameraCompositionPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsCameraPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsCameraCompositionPlugin.build(&mut builder)?;
    engine_features::PerceptionPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsBehaviorPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsCharacterEnvironmentPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsRagdollPlugin.build(&mut builder)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::Physics2dBehaviorPlugin.build(&mut builder)?;
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsNavigationPlugin.build(&mut builder)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::PhysicsNavigation2dPlugin.build(&mut builder)?;
    #[cfg(feature = "physics2d")]
    engine_physics2d::PhysicsPlatformerNavigation2dPlugin.build(&mut builder)?;
    compatibility::install_types(&mut builder)?;
    let built = Arc::new(builder.catalog());
    Ok(Arc::clone(BUILTIN.get_or_init(|| built)))
}
pub fn application_catalog() -> Result<serde_json::Value, String> {
    Ok((*application_catalog_shared()?).clone())
}
pub fn parse_scene(text: &str) -> Result<Scene, Vec<Diagnostic>> {
    let registry = application_registry()
        .map_err(|e| vec![Diagnostic::new("application_registry", "/", e)])?;
    #[cfg(all(feature = "physics3d", feature = "physics2d"))]
    {
        Scene::from_json_with_registry(text, &registry)
    }
    #[cfg(not(all(feature = "physics3d", feature = "physics2d")))]
    Scene::from_json_with_registry(text, &registry).map_err(|mut diagnostics| {
        for diagnostic in &mut diagnostics {
            if diagnostic.code != "unknown_component" {
                continue;
            }
            #[cfg(not(feature = "physics3d"))]
            if PHYSICS3D_COMPONENTS
                .iter()
                .any(|name| diagnostic.path.ends_with(name))
            {
                diagnostic.code = "feature_disabled".into();
                diagnostic.message = "This component requires the physics3d Cargo feature".into();
                continue;
            }
            #[cfg(not(feature = "physics2d"))]
            if PHYSICS2D_COMPONENTS
                .iter()
                .any(|name| diagnostic.path.ends_with(name))
            {
                diagnostic.code = "feature_disabled".into();
                diagnostic.message = "This component requires the physics2d Cargo feature".into();
            }
        }
        diagnostics
    })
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

fn check_save_label(label: &str) -> Result<(), String> {
    if label.len() > 128 || label.chars().any(char::is_control) {
        return Err("Save label must be at most 128 bytes without control characters".into());
    }
    Ok(())
}

// Use one deterministic action catalog across all scenes in a scripted world,
// including a script first encountered after a transition or save restore.
// A custom application's factory remains solely responsible for its plugins.
fn install_scene_scripts<'a>(
    builder: &mut EngineBuilder,
    scenes: impl Iterator<Item = &'a Scene> + Clone,
) -> Result<(), String> {
    let entities = scenes.flat_map(|scene| scene.entities.values());
    if !entities
        .clone()
        .any(|entity| entity.components.contains_key(engine_features::SCRIPT))
    {
        return Ok(());
    }
    engine_features::ScriptPlugin.build(builder)?;
    let existing: std::collections::BTreeSet<String> =
        builder.action_names().map(str::to_owned).collect();
    let mut declared = std::collections::BTreeSet::new();
    for entity in entities {
        if let Some(value) = entity.components.get(engine_features::INPUT_MAP)
            && let Ok(map) = serde_json::from_value::<engine_features::InputMap>(value.clone())
        {
            for binding in map.bindings {
                let action = binding.action();
                if !existing.contains(action) {
                    declared.insert(action.to_owned());
                }
            }
        }
    }
    for action in declared {
        builder.register_action(&action, "Scripted scene input action", -1.0, 1.0)?;
    }
    Ok(())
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

    /// Exact declarations for this scene, including actions from its input maps.
    /// Registration only: no world is constructed and no startup callbacks run.
    pub fn scene_catalog(scene: &Scene) -> Result<serde_json::Value, String> {
        Ok(Self::builder_for_scene(scene)?.catalog())
    }

    fn builder_for_scene(scene: &Scene) -> Result<EngineBuilder, String> {
        if let Some(builder) = application_builder()? {
            return Ok(builder);
        }
        #[cfg(any(feature = "physics3d", feature = "physics2d"))]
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
        #[cfg(any(feature = "physics3d", feature = "physics2d"))]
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
        #[cfg(feature = "physics3d")]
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
        #[cfg(feature = "physics2d")]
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
        compatibility::install_for_scene(&mut builder, scene)?;
        gameplay_behavior_registry()?.install(&mut builder)?;
        engine_features::FeaturesPlugin.build(&mut builder)?;
        engine_features::CameraCompositionPlugin.build(&mut builder)?;
        engine_features::PerceptionPlugin.build(&mut builder)?;
        #[cfg(feature = "physics3d")]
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
        #[cfg(feature = "physics2d")]
        if builder
            .resource_scope(engine_physics2d::PHYSICS2D_STATE)
            .is_some()
        {
            engine_physics2d::Physics2dBehaviorPlugin.build(&mut builder)?;
        }
        #[cfg(feature = "physics3d")]
        if scene
            .entities
            .values()
            .any(|entity| entity.components.contains_key(engine_physics::NAV_AGENT))
        {
            engine_physics::PhysicsNavigationPlugin.build(&mut builder)?;
        }
        #[cfg(feature = "physics2d")]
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
        #[cfg(feature = "physics2d")]
        if scene.entities.values().any(|e| {
            e.components
                .contains_key(engine_physics2d::PLATFORMER_AGENT2D)
        }) {
            engine_physics2d::PhysicsPlatformerNavigation2dPlugin.build(&mut builder)?;
        }
        install_scene_scripts(&mut builder, std::iter::once(scene))?;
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
        Self::check_scene_features(&builder, &scene)?;
        Ok(Self {
            engine: builder.build(scene, seed)?,
        })
    }

    /// Freeze this scene's registration and decoded initial data for a batch
    /// of independent starts. Applications requiring fresh factory calls should
    /// keep using [`Self::new`].
    pub fn prepare_scene(scene: Scene) -> Result<engine_core::PreparedScene, String> {
        let builder = Self::builder_for_scene(&scene)?;
        Self::check_scene_features(&builder, &scene)?;
        builder.prepare_scene(scene)
    }

    fn check_scene_features(_builder: &EngineBuilder, _scene: &Scene) -> Result<(), String> {
        #[cfg(not(feature = "physics3d"))]
        for (id, entity) in &_scene.entities {
            for component in entity.components.keys() {
                if PHYSICS3D_COMPONENTS.contains(&component.as_str())
                    && !_builder.model_registry().contains(component)
                {
                    return Err(format!(
                        "feature_disabled: /entities/{id}/components/{component} requires the physics3d Cargo feature"
                    ));
                }
            }
        }
        #[cfg(not(feature = "physics2d"))]
        for (id, entity) in &_scene.entities {
            for component in entity.components.keys() {
                if PHYSICS2D_COMPONENTS.contains(&component.as_str())
                    && !_builder.model_registry().contains(component)
                {
                    return Err(format!(
                        "feature_disabled: /entities/{id}/components/{component} requires the physics2d Cargo feature"
                    ));
                }
            }
        }
        Ok(())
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
    pub fn into_engine(self) -> Engine {
        self.engine
    }
    pub fn from_engine(engine: Engine) -> Self {
        Self { engine }
    }
    pub fn catalog(&self) -> serde_json::Value {
        self.engine.catalog()
    }
    pub fn presentation(&self) -> Vec<RenderEntity> {
        self.engine.presentation()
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
        check_save_label(label)?;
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
    /// The text of `save_game(label)`, byte for byte what its JSON value prints, without
    /// building it.
    pub fn save_game_json(&self, label: &str) -> Result<String, String> {
        check_save_label(label)?;
        // Declared in sorted order, the order a JSON value prints.
        #[derive(Serialize)]
        struct Text<'a> {
            checkpoint: &'a engine_core::LiveCheckpoint<'a>,
            checksum: String,
            format: &'a str,
            label: &'a str,
            version: u32,
        }
        let checkpoint = self.engine.live_checkpoint()?;
        let checksum = checkpoint.save_digest("engine-save", 1, label)?;
        serde_json::to_string(&Text {
            checkpoint: &checkpoint,
            checksum,
            format: "engine-save",
            label,
            version: 1,
        })
        .map_err(|e| e.to_string())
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
    fn compiled_identities_come_from_one_fresh_factory_per_probe() {
        thread_local! { static CALLS: Cell<u32> = const { Cell::new(0) }; }
        fn factory() -> Result<EngineBuilder, String> {
            let call = CALLS.get() + 1;
            CALLS.set(call);
            let mut builder = EngineBuilder::new();
            builder.set_application_identity(&format!("{call:064x}"))?;
            builder.set_authoring_identity(&format!("{:064x}", call + 10))?;
            Ok(builder)
        }
        std::thread::spawn(|| {
            let unbound = application_identities().unwrap();
            assert_eq!((unbound.simulation, unbound.authoring), (None, None));
            install_application(factory).unwrap();
            for call in 2..=3 {
                let ids = application_identities().unwrap();
                assert_eq!(ids.simulation, Some(format!("{call:064x}")));
                assert_eq!(ids.authoring, Some(format!("{:064x}", call + 10)));
                assert_eq!(CALLS.get(), call);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn identity_probe_preserves_authoring_registration_errors() {
        fn factory() -> Result<EngineBuilder, String> {
            let mut builder = builtin_type_builder()?;
            builder.register_action("interact", "", 0., 1.)?;
            let catalog = builder.catalog();
            let names: std::collections::BTreeSet<_> =
                catalog["actions"].as_object().unwrap().keys().collect();
            let hash = engine_core::canonical_hash(&names)?;
            builder.model_registry_mut().register_scene_validator(
                &format!("engine.behavior.input_actions@1:{hash}"),
                |_| vec![],
            )?;
            Ok(builder)
        }
        std::thread::spawn(|| {
            install_application(factory).unwrap();
            let expected = application_authoring_catalog().unwrap_err();
            assert!(expected.contains("already exists"));
            assert_eq!(application_identities().unwrap_err(), expected);
        })
        .join()
        .unwrap();
    }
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
            let mut scene = engine_legacy::sample_scene();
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
        let mut scene = engine_legacy::sample_scene();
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
    #[cfg(feature = "bundled-arena")]
    #[test]
    fn arena_runs_through_registered_kernel_and_restores() {
        let scene = engine_legacy::sample_scene();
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
    #[cfg(feature = "bundled-arena")]
    #[test]
    fn preview_accepts_rotated_or_parented_arena_content_without_playing() {
        let mut scene = engine_legacy::sample_scene();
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

#[cfg(any(test, not(feature = "physics3d")))]
const PHYSICS3D_COMPONENTS: &[&str] = &[
    "engine.body_mass3d@1",
    "engine.body_motion3d@1",
    "engine.character_balance@1",
    "engine.character_balance_state@1",
    "engine.character_controller@1",
    "engine.character_frame@1",
    "engine.character_motion@1",
    "engine.character_motor@1",
    "engine.character_platform@1",
    "engine.character_push@1",
    "engine.character_push_state@1",
    "engine.character_ride@1",
    "engine.character_root_motion@1",
    "engine.character_root_motion_state@1",
    "engine.collider@1",
    "engine.collision_groups@1",
    "engine.compound_collider@1",
    "engine.convex_collider@1",
    "engine.ground_probe@1",
    "engine.ground_probe_state@1",
    "engine.navigation_agent@1",
    "engine.navigation_agent_state@1",
    "engine.navigation_carriers@1",
    "engine.navigation_obstacle@1",
    "engine.navigation_passage@1",
    "engine.navigation_passage_route@1",
    "engine.navigation_passage_routes@1",
    "engine.navigation_passages@1",
    "engine.navigation_shared_planning3d@1",
    "engine.navigation_target_settings@1",
    "engine.navigation_targets@1",
    "engine.physics.behavior_interactions@1",
    "engine.physics.settings@1",
    "engine.physics.state@1",
    "engine.physics_joint@1",
    "engine.physics_joint_state@1",
    "engine.physics_material3d@1",
    "engine.ragdoll@1",
    "engine.ragdoll_balance@1",
    "engine.ragdoll_balance_state@1",
    "engine.ragdoll_recovery@1",
    "engine.ragdoll_recovery_state@1",
    "engine.ragdoll_state@1",
    "engine.rigid_body@1",
    "engine.trimesh_collider@1",
    "engine.vehicle@1",
    "engine.vehicle_control@1",
    "engine.vehicle_state@1",
];

#[cfg(test)]
mod physics3d_selection_tests {
    use super::*;

    #[cfg(feature = "physics3d")]
    #[test]
    fn disabled_component_list_covers_physics3d_catalog() {
        let mut builder = EngineBuilder::new();
        let base = builder.model_registry().catalog();
        engine_physics::PhysicsTypesPlugin
            .build(&mut builder)
            .unwrap();
        engine_physics::PhysicsRagdollTypesPlugin
            .build(&mut builder)
            .unwrap();
        engine_physics::PhysicsBehaviorTypesPlugin
            .build(&mut builder)
            .unwrap();
        for component in builder.model_registry().catalog()["components"]
            .as_object()
            .unwrap()
            .keys()
        {
            if base["components"].get(component).is_some() {
                continue;
            }
            assert!(
                PHYSICS3D_COMPONENTS.contains(&component.as_str()),
                "missing disabled-feature diagnostic for {component}"
            );
        }
    }

    #[cfg(not(feature = "physics3d"))]
    #[test]
    fn disabled_3d_components_report_feature_requirement() {
        let id = "00000000-0000-4000-8000-000000000001";
        let scene: Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "id": "00000000-0000-4000-8000-000000000002", "label": "Physics 3D selection",
            "entities": {id: {"label": "Body", "parent": null, "components": {"engine.rigid_body@1": {}}}}
        })).unwrap();
        let registry = application_registry().unwrap();
        assert!(!registry.contains("engine.rigid_body@1"));
        let diagnostics = parse_scene(&serde_json::to_string(&scene).unwrap()).unwrap_err();
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "feature_disabled" && d.path.ends_with("engine.rigid_body@1"))
        );
        let error = Simulation::from_builder(EngineBuilder::new(), scene.clone(), 1)
            .err()
            .unwrap();
        assert!(error.contains("feature_disabled"));
        assert!(error.contains("physics3d Cargo feature"));
        assert!(error.contains(id));
        // Optional fallback registration does not override an independent
        // factory that supplies its own component implementation.
        #[derive(Clone, engine_core::Component, serde::Serialize, serde::Deserialize)]
        struct RegisteredBody3d {}
        let mut custom = EngineBuilder::new();
        custom
            .register_component::<RegisteredBody3d>(
                "engine.rigid_body@1",
                serde_json::json!({"fields": {}}),
                |_| Ok(()),
            )
            .unwrap();
        assert!(Simulation::from_builder(custom, scene, 1).is_ok());
    }
}

// Keep this dependency-free so disabled builds can explain unavailable authored
// contracts. The enabled catalog coverage test guards against missing additions.
#[cfg(any(test, not(feature = "physics2d")))]
const PHYSICS2D_COMPONENTS: &[&str] = &[
    "engine.body_mass2d@1",
    "engine.body_motion2d@1",
    "engine.character_controller2d@1",
    "engine.character_motor2d@1",
    "engine.character_platform2d@1",
    "engine.collider2d@1",
    "engine.collider_occluder2d@1",
    "engine.controllable_character2d@1",
    "engine.interactor2d@1",
    "engine.interaction_target2d@1",
    "engine.interaction_progress@1",
    "engine.objective_game_flow2d@1",
    "engine.navigation_agent2d@1",
    "engine.navigation_agent_state2d@1",
    "engine.navigation_carving2d@1",
    "engine.navigation_crowd2d@1",
    "engine.navigation_obstacle2d@1",
    "engine.navigation_ownership2d@1",
    "engine.navigation_shared_planning2d@1",
    "engine.physics2d.behavior_interactions@1",
    "engine.physics2d.settings@1",
    "engine.physics2d.state@1",
    "engine.physics_joint2d@1",
    "engine.physics_joint_state2d@1",
    "engine.physics_material2d@1",
    "engine.platformer_agent2d@1",
    "engine.platformer_graph2d@1",
    "engine.platformer_state2d@1",
    "engine.rigid_body2d@1",
    "engine.tile_collider2d@1",
    "engine.top_down_controller2d@1",
    "engine.top_down_motor2d@1",
];

#[cfg(test)]
mod physics2d_selection_tests {
    use super::*;

    #[cfg(feature = "physics2d")]
    #[test]
    fn disabled_component_list_covers_physics_catalog() {
        let mut builder = EngineBuilder::new();
        let base = builder.model_registry().catalog();
        engine_physics2d::Physics2dTypesPlugin
            .build(&mut builder)
            .unwrap();
        engine_physics2d::Physics2dBehaviorTypesPlugin
            .build(&mut builder)
            .unwrap();
        for component in builder.model_registry().catalog()["components"]
            .as_object()
            .unwrap()
            .keys()
        {
            if base["components"].get(component).is_some() {
                continue;
            }
            assert!(
                PHYSICS2D_COMPONENTS.contains(&component.as_str()),
                "missing disabled-feature diagnostic for {component}"
            );
        }
    }

    #[cfg(not(feature = "physics2d"))]
    #[test]
    fn disabled_components_and_character_report_feature_requirement() {
        let id = "00000000-0000-4000-8000-000000000001";
        let scene: Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "id": "00000000-0000-4000-8000-000000000002", "label": "Physics selection",
            "entities": {id: {"label": "Body", "parent": null, "components": {"engine.rigid_body2d@1": {}}}}
        })).unwrap();
        let registry = application_registry().unwrap();
        assert!(!registry.contains("engine.rigid_body2d@1"));
        assert!(registry.contains(engine_features::NAVIGATION_GRID2D));
        let diagnostics = parse_scene(&serde_json::to_string(&scene).unwrap()).unwrap_err();
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "feature_disabled" && d.path.ends_with("engine.rigid_body2d@1"))
        );
        let error = Simulation::from_builder(EngineBuilder::new(), scene.clone(), 1)
            .err()
            .unwrap();
        assert!(error.contains("feature_disabled"));
        assert!(error.contains(id));
        // Optional fallback registration does not override an independent
        // factory that supplies its own component implementation.
        #[derive(Clone, engine_core::Component, serde::Serialize, serde::Deserialize)]
        struct RegisteredBody {}
        let mut custom = EngineBuilder::new();
        custom
            .register_component::<RegisteredBody>(
                "engine.rigid_body2d@1",
                serde_json::json!({"fields": {}}),
                |_| Ok(()),
            )
            .unwrap();
        assert!(Simulation::from_builder(custom, scene, 1).is_ok());
        let error = recipes::ControllableCharacterPlugin
            .build(&mut EngineBuilder::new())
            .unwrap_err();
        assert!(error.contains("physics2d Cargo feature"));
        assert_eq!(
            recipes::character_recipe_descriptor(&serde_json::json!({}))["feature_enabled"],
            false
        );
    }
}
