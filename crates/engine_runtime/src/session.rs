//! A campaign owns one authoritative composed world and one prepared candidate.
//!
//! Additive layers share ECS/physics state; explicit persistent groups and
//! session-scoped resources enter a travel destination before startup. Ordinary
//! scene-local backend resources are fresh on travel; additive edits reconcile
//! membership without running gameplay startup or advancing the world clock.
//! Host asset loading happens while the authoritative world is frozen. A prepared
//! candidate is an owned Rust value: validation or device admission can discard it
//! without replacing the active world. Trusted plugins must keep startup free of
//! external side effects; arbitrary external work cannot be rolled back here.

#[path = "session_background.rs"]
mod background;

#[path = "session_archive.rs"]
mod archive;
pub use archive::ArchivedScene;
#[path = "session_layer_archive.rs"]
mod layer_archive;
pub use layer_archive::LayerArchives;

#[path = "session_layers.rs"]
mod layers;
#[path = "session_preload.rs"]
mod preload;
pub use preload::{PreloadAsset, WorldPreloadPlan};

use crate::Simulation;
use engine_core::profiling::ProfileClock;
use engine_core::{
    EngineBuilder, InputState, Plugin, ResourceScope, SystemTrace, SystemWatchConfig, TickProfile,
    ValidationPolicy, ValidationReceipt, canonical_hash,
};
use engine_features::{
    FeaturesPlugin, LAYER_REQUEST, LAYER_STATE, SESSION_CONTEXT, SESSION_TRANSITION,
    SceneLayerRequest, SessionContext, SessionTransition, WORLD, WorldDefinition,
};
use engine_model::{ComponentRegistry, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub const MAX_WORLD_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SESSION_SAVE_BYTES: usize = 8 * 1024 * 1024;

/// CPU observations of the ordinary world-session step. Preparation includes
/// candidate construction; host asset loading and activation happen separately.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionStepProfile {
    pub session_before: u64,
    pub session_after: u64,
    pub scene_id: String,
    pub tick: Option<TickProfile>,
    pub total_ms: f64,
    pub admission_ms: f64,
    pub context_ms: f64,
    pub transition_prepare_ms: f64,
    pub fault: Option<String>,
    pub clock_valid: bool,
}

struct SessionProfiler<'a> {
    options: engine_core::ProfileOptions,
    clock: ProfileClock<'a>,
    report: SessionStepProfile,
}

/// Immutable authored inputs resolved by the project service or static export.
/// Paths remain descriptive graph data; this runtime never reads a filesystem.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldBundle {
    pub format: String,
    pub version: u32,
    pub root_scene: String,
    pub scenes: BTreeMap<String, Scene>,
}

impl WorldBundle {
    pub fn from_json(source: &str) -> Result<Self, String> {
        let value = engine_model::parse_unique_json(source, MAX_WORLD_BYTES)?;
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    pub fn revision(&self) -> Result<String, String> {
        let needs_dehydration = self
            .scenes
            .values()
            .any(|scene| scene.dehydrated_for_revision().is_some());
        if !needs_dehydration {
            return canonical_hash(self);
        }
        let mut dehydrated = self.clone();
        for scene in dehydrated.scenes.values_mut() {
            if let Some(clean) = scene.dehydrated_for_revision() {
                *scene = clean;
            }
        }
        canonical_hash(&dehydrated)
    }

    pub fn validate(&self) -> Result<WorldDefinition, String> {
        self.validate_with_registry(&crate::application_registry()?)
    }

    pub fn validate_with_registry(
        &self,
        registry: &ComponentRegistry,
    ) -> Result<WorldDefinition, String> {
        if self.format != "engine-world" || self.version != 1 {
            return Err("Expected engine-world bundle version 1".into());
        }
        if self.scenes.is_empty() || self.scenes.len() > engine_features::MAX_WORLD_SCENES {
            return Err("World bundle requires 1..64 declared scenes".into());
        }
        if crate::encoded_json_len(self)? > MAX_WORLD_BYTES {
            return Err("World bundle exceeds 64 MiB".into());
        }
        let root = self
            .scenes
            .get(&self.root_scene)
            .ok_or("World root scene is absent")?;
        let definitions: Vec<_> = root
            .entities
            .values()
            .filter_map(|entity| entity.components.get(WORLD))
            .collect();
        if definitions.len() != 1 {
            return Err("World root requires exactly one engine.world@1 component".into());
        }
        let definition =
            WorldDefinition::deserialize(definitions[0]).map_err(|error| error.to_string())?;
        engine_features::world::validate_world_definition(&definition)?;
        if definition.scenes.keys().ne(self.scenes.keys()) {
            return Err("Bundle scene IDs must exactly match the world graph".into());
        }
        let mut paths = BTreeSet::new();
        for (id, scene) in &self.scenes {
            if scene.id != *id {
                return Err(format!("Scene ID mismatch for {id}"));
            }
            if !paths.insert(&definition.scenes[id].path) {
                return Err("Two world scenes use the same source path".into());
            }
            if id != &self.root_scene
                && scene
                    .entities
                    .values()
                    .any(|entity| entity.components.contains_key(WORLD))
            {
                return Err(format!("Scene {id} contains a nested world definition"));
            }
            if crate::encoded_json_len(scene)? > engine_model::MAX_JSON_BYTES {
                return Err(format!("Scene {id} exceeds the 8 MiB scene limit"));
            }
            let diagnostics = scene.validate_with_registry(registry);
            if !diagnostics.is_empty() {
                return Err(format!(
                    "Scene {id}: {}",
                    serde_json::to_string(&diagnostics.into_iter().take(64).collect::<Vec<_>>())
                        .map_err(|error| error.to_string())?
                ));
            }
        }
        let layers = layers::validate_bundle(self, &definition)?;
        archive::validate_policy(self, &layers)?;
        layer_archive::policy(self)?;
        background::policy(self)?;
        let mut reachable = BTreeSet::from([definition.entry_scene.clone()]);
        loop {
            let previous = reachable.len();
            for edge in definition.transitions.values() {
                if reachable.contains(&edge.from) {
                    reachable.insert(edge.to.clone());
                }
                if let Some(anchor) = &edge.entry_anchor {
                    let destination = &self.scenes[&edge.to];
                    if !destination.entities.get(anchor).is_some_and(|entity| {
                        entity.components.contains_key(engine_model::TRANSFORM)
                    }) {
                        return Err(format!(
                            "Destination {} has no transformed entry anchor {anchor}",
                            edge.to
                        ));
                    }
                }
            }
            if previous == reachable.len() {
                break;
            }
        }
        if reachable.len() + layers.layers.len() != self.scenes.len() {
            return Err(format!(
                "World has unreachable scenes: {:?}",
                self.scenes
                    .keys()
                    .filter(|id| !reachable.contains(*id) && !layers.layers.contains_key(*id))
                    .collect::<Vec<_>>()
            ));
        }
        Ok(definition)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionError {
    pub code: String,
    pub message: String,
    pub details: Value,
}
impl SessionError {
    fn new(code: &str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }
}
impl std::fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for SessionError {}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionPhase {
    Active,
    Prepared,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionOperation {
    #[default]
    Scene,
    Layers,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TransitionTicket {
    #[serde(default)]
    pub kind: SessionOperation,
    pub epoch: u32,
    pub edge: String,
    pub from: String,
    pub to: String,
    pub sequence: u64,
    pub source_state_hash: String,
    pub world_revision: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionStatus {
    pub loaded_layers: BTreeSet<String>,
    /// An admission guard, never restored from a save. Hosts also guard owner identity.
    pub epoch: u32,
    pub phase: SessionPhase,
    pub pending: Option<TransitionTicket>,
    pub failure: Option<SessionError>,
    pub world_id: String,
    pub world_revision: String,
    pub active_scene: String,
    pub session_tick: u64,
    pub transition_sequence: u64,
}

/// Complete authoritative game state. Async ownership is observed separately in
/// SessionStatus so a load can invalidate old callbacks without changing replay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSnapshot {
    pub world_id: String,
    pub world_revision: String,
    pub active_scene: String,
    pub session_tick: u64,
    pub transition_sequence: u64,
    pub active: engine_core::Snapshot,
    pub state_hash: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub archives: BTreeMap<String, ArchivedScene>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layer_archives: LayerArchives,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSave {
    pub format: String,
    pub version: u32,
    pub label: String,
    pub world_id: String,
    pub world_revision: String,
    pub active_scene: String,
    pub session_tick: u64,
    pub transition_sequence: u64,
    pub checkpoint: engine_core::Checkpoint,
    pub checksum: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub archives: BTreeMap<String, ArchivedScene>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layer_archives: LayerArchives,
}
impl SessionSave {
    fn digest(&self) -> Result<String, String> {
        let legacy = canonical_hash(&(
            &self.format,
            self.version,
            &self.label,
            &self.world_id,
            &self.world_revision,
            &self.active_scene,
            self.session_tick,
            self.transition_sequence,
            &self.checkpoint,
        ))?;
        let digest = if self.archives.is_empty() {
            legacy
        } else {
            canonical_hash(&(legacy, &self.archives))?
        };
        if self.layer_archives.is_empty() {
            Ok(digest)
        } else {
            canonical_hash(&(digest, &self.layer_archives))
        }
    }
}

/// An unmodifiable candidate owned by the host until device admission succeeds.
/// Only its originating session and current ticket may activate it.
pub struct PreparedScene {
    simulation: Simulation,
    ticket: TransitionTicket,
    owner: Arc<()>,
    archives: Option<BTreeMap<String, ArchivedScene>>,
    layer_archives: LayerArchives,
}
impl PreparedScene {
    pub fn chunk_page_candidate(
        &self,
        plan: &engine_features::ChunkPagePlan,
        pages: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Ok(Self {
            simulation: self.simulation.chunk_page_candidate(plan, pages)?,
            ticket: self.ticket.clone(),
            owner: self.owner.clone(),
            archives: self.archives.clone(),
            layer_archives: self.layer_archives.clone(),
        })
    }

    pub fn simulation(&self) -> &Simulation {
        &self.simulation
    }
    pub fn ticket(&self) -> &TransitionTicket {
        &self.ticket
    }
}

pub struct WorldSession {
    layers: Arc<layers::LayerCatalog>,
    background_policy: Option<engine_features::background::WorldBackground>,
    owner: Arc<()>,
    bundle: Arc<WorldBundle>,
    definition: WorldDefinition,
    revision: String,
    builder: EngineBuilder,
    active: Simulation,
    active_scene: String,
    active_entry: Option<String>,
    session_tick: u64,
    transition_sequence: u64,
    epoch: u32,
    pending: Option<TransitionTicket>,
    prepared: Option<PreparedScene>,
    failure: Option<SessionError>,
    /// An automatic step advanced the session clock and has not passed source admission.
    step_uncommitted: bool,
    /// Host diagnostics only: preparations that reached source admission.
    preparation_entries: u64,
    archives: BTreeMap<String, ArchivedScene>,
    layer_archives: LayerArchives,
}

impl WorldSession {
    pub fn new(bundle: WorldBundle, seed: u64) -> Result<Self, SessionError> {
        let builder = Self::builder_for_bundle(&bundle)?;
        Self::from_builder(bundle, seed, builder)
    }

    /// Restore a pinned campaign without constructing or starting its entry scene.
    pub fn from_save(bundle: WorldBundle, save: SessionSave) -> Result<Self, SessionError> {
        let builder = Self::builder_for_bundle(&bundle)?;
        Self::from_builder_save(bundle, save, builder)
    }

    pub(crate) fn builder_for_bundle(bundle: &WorldBundle) -> Result<EngineBuilder, SessionError> {
        let builder = match crate::application_builder()
            .map_err(|error| SessionError::new("session_factory", error, json!({})))?
        {
            Some(builder) => builder,
            None => {
                // Choose one stable fallback catalog for the entire bundle, never
                // a different application composition at each destination.
                let mut builder = EngineBuilder::new();
                crate::network::NetworkPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                #[cfg(feature = "physics3d")]
                engine_physics::PhysicsPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                #[cfg(feature = "physics2d")]
                engine_physics2d::Physics2dPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                crate::gameplay_behavior_registry()
                    .and_then(|registry| registry.install(&mut builder))
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                FeaturesPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                engine_features::PerceptionPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                #[cfg(feature = "physics3d")]
                engine_physics::PhysicsCharacterEnvironmentPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                #[cfg(feature = "physics3d")]
                engine_physics::PhysicsRagdollPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                #[cfg(feature = "physics3d")]
                engine_physics::PhysicsBehaviorPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                #[cfg(feature = "physics2d")]
                engine_physics2d::Physics2dBehaviorPlugin
                    .build(&mut builder)
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                // A dormant layer may be the first source of navigation agents.
                // Choose the optional bridge from the whole pinned bundle so
                // loading it never changes catalog or checkpoint identity.
                #[cfg(feature = "physics3d")]
                if bundle.scenes.values().any(|scene| {
                    scene
                        .entities
                        .values()
                        .any(|entity| entity.components.contains_key(engine_physics::NAV_AGENT))
                }) {
                    engine_physics::PhysicsNavigationPlugin
                        .build(&mut builder)
                        .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                }
                #[cfg(feature = "physics2d")]
                if bundle.scenes.values().any(|scene| {
                    scene.entities.values().any(|entity| {
                        entity
                            .components
                            .contains_key(engine_physics2d::NAVIGATION_AGENT2D)
                            || entity
                                .components
                                .contains_key(engine_physics2d::NAVIGATION_OBSTACLE2D)
                    })
                }) {
                    engine_physics2d::PhysicsNavigation2dPlugin
                        .build(&mut builder)
                        .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                }
                #[cfg(feature = "physics2d")]
                if bundle.scenes.values().any(|scene| {
                    scene.entities.values().any(|entity| {
                        entity
                            .components
                            .contains_key(engine_physics2d::PLATFORMER_AGENT2D)
                    })
                }) {
                    engine_physics2d::PhysicsPlatformerNavigation2dPlugin
                        .build(&mut builder)
                        .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                }
                crate::compatibility::install_for_scenes(&mut builder, &bundle.scenes)
                    .and_then(|()| {
                        crate::install_scene_scripts(&mut builder, bundle.scenes.values())
                    })
                    .map_err(|error| SessionError::new("session_factory", error, json!({})))?;
                builder
            }
        };
        Ok(builder)
    }

    pub fn from_builder(
        bundle: WorldBundle,
        seed: u64,
        builder: EngineBuilder,
    ) -> Result<Self, SessionError> {
        Self::from_builder_resources(bundle, seed, builder, BTreeMap::new())
    }

    /// Durable progress always enters the current world's declared entry scene.
    /// Migration prepares game-owned resources; session authority is reconstructed
    /// here and cannot be imported from historical progress.
    pub fn from_builder_progress(
        bundle: WorldBundle,
        save: engine_core::progress::ProgressSave,
        builder: EngineBuilder,
        expected_preparation_hash: &str,
    ) -> engine_core::progress::ProgressResult<Self> {
        let prepared = builder.guarded_progress(&save, expected_preparation_hash)?;
        Self::from_builder_resources(
            bundle,
            u64::from(save.seed),
            builder,
            prepared.resource_seeds,
        )
        .map_err(|error| {
            engine_core::progress::ProgressError::new(
                "progress_startup",
                error.to_string(),
                json!({}),
            )
        })
    }

    fn from_builder_resources(
        bundle: WorldBundle,
        seed: u64,
        builder: EngineBuilder,
        mut resources: BTreeMap<String, Value>,
    ) -> Result<Self, SessionError> {
        if [
            SESSION_CONTEXT,
            SESSION_TRANSITION,
            LAYER_STATE,
            LAYER_REQUEST,
            engine_features::background::BACKGROUND_STATE,
        ]
        .iter()
        .any(|key| resources.contains_key(*key))
        {
            return Err(SessionError::new(
                "progress_resource_reserved",
                "Progress cannot replace session or scene-layer authority",
                json!({}),
            ));
        }
        let (definition, revision, background_policy, background) =
            Self::validate_inputs(&bundle, &builder)?;
        resources.insert(
            engine_features::background::BACKGROUND_STATE.into(),
            serde_json::to_value(background).expect("background state"),
        );
        let active_scene = definition.entry_scene.clone();
        let context = SessionContext {
            world_id: bundle.root_scene.clone(),
            scene_id: active_scene.clone(),
            entry_transition: None,
            entry_anchor: None,
            transition_sequence: 0,
        };
        resources.insert(
            SESSION_CONTEXT.into(),
            serde_json::to_value(context).expect("session context"),
        );
        let (entities, layer_state) = layers::initial_entities(
            &bundle,
            &active_scene,
            builder.model_registry(),
            BTreeMap::new(),
        )
        .map_err(|e| SessionError::new("layer_startup", e, json!({})))?;
        resources.insert(
            LAYER_STATE.into(),
            serde_json::to_value(layer_state).expect("layer state"),
        );
        let engine = builder
            .clone()
            .build_composed(
                bundle.scenes[&active_scene].clone(),
                seed,
                0,
                resources,
                entities,
            )
            .map_err(|error| {
                SessionError::new("scene_startup", error, json!({"scene":active_scene}))
            })?;
        Self::check_idle_request(&engine)?;
        let layer_catalog = layers::LayerCatalog::new(&bundle)
            .map_err(|e| SessionError::new("layer_catalog", e, json!({})))?;
        let session = Self {
            layers: Arc::new(layer_catalog),
            background_policy,
            owner: Arc::new(()),
            bundle: Arc::new(bundle),
            definition,
            revision,
            builder,
            active: Simulation { engine },
            active_scene,
            active_entry: None,
            session_tick: 0,
            transition_sequence: 0,
            epoch: 0,
            pending: None,
            prepared: None,
            failure: None,
            step_uncommitted: false,
            preparation_entries: 0,
            archives: BTreeMap::new(),
            layer_archives: BTreeMap::new(),
        };
        session.check_context(session.active.engine(), &session.active_scene, 0, None)?;
        Ok(session)
    }

    fn validate_inputs(
        bundle: &WorldBundle,
        builder: &EngineBuilder,
    ) -> Result<
        (
            WorldDefinition,
            String,
            Option<engine_features::background::WorldBackground>,
            engine_features::background::BackgroundState,
        ),
        SessionError,
    > {
        let definition = bundle
            .validate_with_registry(builder.model_registry())
            .map_err(|error| SessionError::new("world_invalid", error, json!({})))?;
        for name in [
            SESSION_CONTEXT,
            SESSION_TRANSITION,
            LAYER_STATE,
            LAYER_REQUEST,
        ] {
            if builder.resource_scope(name) != Some(ResourceScope::Scene) {
                return Err(SessionError::new(
                    "session_contract",
                    "FeaturesPlugin scene-local session resources are required",
                    json!({"resource":name}),
                ));
            }
        }
        let background_policy = background::policy(bundle)
            .map_err(|e| SessionError::new("background_admission", e, json!({})))?;
        let background =
            background::initial(&bundle.root_scene, background_policy.as_ref(), builder)
                .map_err(|e| SessionError::new("background_admission", e, json!({})))?;
        let revision = bundle
            .revision()
            .map_err(|error| SessionError::new("world_invalid", error, json!({})))?;
        Ok((definition, revision, background_policy, background))
    }

    /// Explicit factory variant for independent plugins and isolated experiments.
    pub fn from_builder_save(
        bundle: WorldBundle,
        save: SessionSave,
        builder: EngineBuilder,
    ) -> Result<Self, SessionError> {
        let (definition, revision, background_policy, _) =
            Self::validate_inputs(&bundle, &builder)?;
        Self::restore_saved(
            RestoreContext {
                bundle: Arc::new(bundle),
                definition,
                revision,
                background_policy,
                layers: None,
                builder,
            },
            save,
            None,
        )
    }

    fn check_idle_request(engine: &engine_core::Engine) -> Result<(), SessionError> {
        if engine
            .world()
            .resource::<SessionTransition>()
            .is_none_or(|request| request.transition.is_some())
            || engine
                .world()
                .resource::<SceneLayerRequest>()
                .is_none_or(|r| *r != SceneLayerRequest::default())
        {
            return Err(SessionError::new(
                "scene_startup_transition",
                "A scene must finish startup with no queued transition",
                json!({}),
            ));
        }
        Ok(())
    }

    pub(crate) fn network_control_failure(&self) -> bool {
        self.failure.is_some()
            && self.active.engine().checkpoint().is_ok()
            && self
                .check_context(
                    self.active.engine(),
                    &self.active_scene,
                    self.transition_sequence,
                    self.active_entry.as_deref(),
                )
                .is_ok()
    }
    pub(crate) fn network_fail_preparation(&mut self) {
        self.failure = Some(SessionError::new(
            "network_admission",
            "Network destination admission failed; host must cancel or retry explicitly",
            json!({}),
        ));
    }
    pub(crate) fn network_active_mut(&mut self) -> &mut Simulation {
        &mut self.active
    }
    pub(crate) fn network_shared_clock(&self) -> bool {
        self.layers.shared_clock
    }
    pub(crate) fn network_admit_pages(
        &mut self,
        prepared_epoch: Option<u32>,
        plan: &engine_features::ChunkPagePlan,
        pages: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        if let Some(epoch) = prepared_epoch {
            if self.phase() != SessionPhase::Prepared || self.epoch != epoch {
                return Err("Stale prepared-world page epoch".into());
            }
            let prepared = self.prepared.as_ref().ok_or("No prepared world")?;
            let candidate = prepared.chunk_page_candidate(plan, pages)?;
            self.prepared = Some(candidate);
        } else {
            if self.phase() != SessionPhase::Active {
                return Err("Active pages require active world".into());
            }
            let candidate = self.active.chunk_page_candidate(plan, pages)?;
            self.check_context(
                candidate.engine(),
                &self.active_scene,
                self.transition_sequence,
                self.active_entry.as_deref(),
            )
            .map_err(|e| e.to_string())?;
            self.active = candidate;
        }
        Ok(())
    }

    pub(crate) fn network_prepared(&self) -> Option<&Simulation> {
        self.prepared.as_ref().map(|p| p.simulation())
    }

    pub fn active(&self) -> &Simulation {
        &self.active
    }

    /// Host configuration only. Detached candidates are synchronized at activation.
    pub fn set_validation_policy(&mut self, policy: ValidationPolicy) -> Result<(), String> {
        self.active.engine_mut().set_validation_policy(policy)?;
        if let Some(prepared) = &mut self.prepared {
            prepared
                .simulation
                .engine_mut()
                .set_validation_policy(policy)?;
        }
        Ok(())
    }

    /// F7: a failed save-time check quarantines the source like a failed step.
    pub fn validate_full(&mut self) -> Result<ValidationReceipt, SessionError> {
        self.active
            .engine_mut()
            .validate_full()
            .map_err(|e| self.step_failure(e))
    }

    /// Transition and layer preparations that reached source admission, including
    /// those it refused. Host diagnostics only; never state.
    pub fn preparation_entries(&self) -> u64 {
        self.preparation_entries
    }

    fn validate_admission(&mut self) -> Result<(), SessionError> {
        self.preparation_entries += 1;
        self.active.engine_mut().validate_admission().map_err(|e| {
            // Full faults inside Engine::step, before the session clock advances.
            // A periodic step refused by its own automatic admission must match.
            if std::mem::take(&mut self.step_uncommitted) {
                self.session_tick -= 1;
            }
            self.step_failure(e)
        })
    }

    fn step_failure(&mut self, message: String) -> SessionError {
        let error = SessionError::new(
            "session_step",
            message,
            json!({"scene":self.active_scene,"session_tick":self.session_tick}),
        );
        self.failure = Some(error.clone());
        error
    }

    pub fn set_player_paused(&mut self, paused: bool) -> Result<(), SessionError> {
        self.admit_step()?;
        let epoch = self.next_epoch()?;
        let engine = self
            .active
            .engine()
            .player_paused_candidate(paused)
            .map_err(|error| SessionError::new("player_controls", error, json!({})))?;
        self.check_context(
            &engine,
            &self.active_scene,
            self.transition_sequence,
            self.active_entry.as_deref(),
        )?;
        self.active = Simulation { engine };
        self.epoch = epoch;
        Ok(())
    }

    pub fn world_id(&self) -> &str {
        &self.bundle.root_scene
    }
    pub fn world_revision(&self) -> &str {
        &self.revision
    }
    pub fn active_scene(&self) -> &str {
        &self.active_scene
    }
    pub fn session_tick(&self) -> u64 {
        self.session_tick
    }
    pub fn transition_sequence(&self) -> u64 {
        self.transition_sequence
    }

    fn check_context(
        &self,
        engine: &engine_core::Engine,
        scene: &str,
        sequence: u64,
        expected_entry: Option<&str>,
    ) -> Result<(), SessionError> {
        background::validate_live(
            &self.bundle.root_scene,
            self.background_policy.as_ref(),
            engine,
        )?;
        if self.layers.shared_clock && engine.tick() != self.session_tick {
            return Err(SessionError::new(
                "composition_clock",
                "Composed simulation clock differs from the session clock",
                json!({"simulation_tick":engine.tick(),"session_tick":self.session_tick}),
            ));
        }
        let context = engine.world().resource::<SessionContext>().ok_or_else(|| {
            SessionError::new("session_context", "Missing session context", json!({}))
        })?;
        let valid_entry = if sequence == 0 {
            scene == self.definition.entry_scene
                && context.entry_transition.is_none()
                && context.entry_anchor.is_none()
        } else {
            context.entry_transition.as_ref().is_some_and(|id| {
                self.definition.transitions.get(id).is_some_and(|edge| {
                    edge.to == scene && edge.entry_anchor == context.entry_anchor
                })
            })
        };
        if context.world_id != self.bundle.root_scene
            || context.scene_id != scene
            || context.transition_sequence != sequence
            || context.entry_transition.as_deref() != expected_entry
            || !valid_entry
        {
            return Err(SessionError::new(
                "session_context",
                "Scene context differs from the pinned world and transition sequence",
                json!({"scene":scene,"sequence":sequence}),
            ));
        }
        let valid_graph = if engine.world().has_component_type::<WorldDefinition>() {
            let mut iter = engine.world().iter::<WorldDefinition>();
            if scene == self.bundle.root_scene {
                matches!(
                    (iter.next(), iter.next()),
                    (Some((id, def)), None)
                        if def == &self.definition
                            && self.bundle.scenes[scene]
                                .entities
                                .get(id)
                                .is_some_and(|entity| entity.components.contains_key(WORLD))
                )
            } else {
                iter.next().is_none()
            }
        } else {
            scene != self.bundle.root_scene
        };
        if !valid_graph {
            return Err(SessionError::new(
                "world_mutated",
                "Runtime systems must not change the pinned authored world graph",
                json!({"scene":scene}),
            ));
        }
        layers::validate_live(
            &self.layers,
            &self.bundle,
            scene,
            engine.world(),
            self.builder.model_registry(),
        )
        .map_err(|e| SessionError::new("scene_layers", e, json!({"scene":scene})))?;
        Ok(())
    }
    #[inline]
    fn phase(&self) -> SessionPhase {
        if self.failure.is_some() {
            SessionPhase::Failed
        } else if self.pending.is_some() {
            SessionPhase::Prepared
        } else {
            SessionPhase::Active
        }
    }

    /// Lightweight control observation; unlike snapshot(), this does not hash state.
    pub fn status(&self) -> SessionStatus {
        SessionStatus {
            loaded_layers: self.loaded_layers(),
            epoch: self.epoch,
            phase: self.phase(),
            pending: self.pending.clone(),
            failure: self.failure.clone(),
            world_id: self.world_id().into(),
            world_revision: self.world_revision().into(),
            active_scene: self.active_scene.clone(),
            session_tick: self.session_tick,
            transition_sequence: self.transition_sequence,
        }
    }
    fn guard_epoch(&self, epoch: u32) -> Result<(), SessionError> {
        if epoch != self.epoch {
            Err(SessionError::new(
                "stale_transition",
                "Session control epoch changed",
                json!({"expected":epoch,"actual":self.epoch}),
            ))
        } else {
            Ok(())
        }
    }
    fn next_epoch(&self) -> Result<u32, SessionError> {
        self.epoch.checked_add(1).ok_or_else(|| {
            SessionError::new(
                "session_epoch_limit",
                "Session control epoch exhausted",
                json!({}),
            )
        })
    }

    /// The authoritative digest from `snapshot()` without cloning presentation
    /// or archives. Prepared candidates and control epochs stay outside replay state.
    pub fn state_hash(&self) -> Result<String, String> {
        self.hash_snapshot_state(&self.active.engine().state_hash()?)
    }

    fn hash_snapshot_state(&self, active_hash: &str) -> Result<String, String> {
        let state_hash = canonical_hash(&(
            &self.bundle.root_scene,
            &self.revision,
            &self.active_scene,
            self.session_tick,
            self.transition_sequence,
            active_hash,
        ))?;
        let state_hash = if self.archives.is_empty() {
            state_hash
        } else {
            canonical_hash(&(state_hash, &self.archives))?
        };
        if self.layer_archives.is_empty() {
            Ok(state_hash)
        } else {
            canonical_hash(&(state_hash, &self.layer_archives))
        }
    }

    pub fn snapshot(&self) -> Result<SessionSnapshot, String> {
        let active = self.active.engine().snapshot()?;
        let state_hash = self.hash_snapshot_state(&active.state_hash)?;
        Ok(SessionSnapshot {
            world_id: self.bundle.root_scene.clone(),
            world_revision: self.revision.clone(),
            active_scene: self.active_scene.clone(),
            session_tick: self.session_tick,
            transition_sequence: self.transition_sequence,
            active,
            state_hash,
            archives: self.archives.clone(),
            layer_archives: self.layer_archives.clone(),
        })
    }

    pub fn step(&mut self, input: InputState) -> Result<(), SessionError> {
        self.step_inner(input, None, None, None)
    }

    /// Observe the same scheduled systems and transition preparation as step().
    /// The host still admits the resulting candidate through activate_pending().
    pub fn step_traced(
        &mut self,
        input: InputState,
    ) -> (Result<(), SessionError>, Vec<SystemTrace>) {
        let mut trace = Vec::new();
        let result = self.step_inner(input, None, Some(&mut trace), None);
        (result, trace)
    }

    pub fn validate_system_watch(&self, config: &SystemWatchConfig) -> Result<(), String> {
        self.active.engine().validate_system_watch(config)
    }

    /// Watch only actual active-world callbacks. Startup and transition
    /// preparation are outside those callback boundaries, as with step_traced.
    pub fn step_watched(
        &mut self,
        input: InputState,
        config: &SystemWatchConfig,
    ) -> (Result<(), SessionError>, Vec<SystemTrace>) {
        if let Err(error) = self.validate_system_watch(config) {
            return (
                Err(SessionError::new("system_watch", error, json!({}))),
                Vec::new(),
            );
        }
        let mut trace = Vec::new();
        let result = self.step_inner(input, None, Some(&mut trace), Some(config));
        (result, trace)
    }

    pub fn step_profiled(
        &mut self,
        input: InputState,
        now_ms: &mut dyn FnMut() -> f64,
    ) -> (Result<(), SessionError>, SessionStepProfile) {
        self.step_profiled_with_options(input, now_ms, engine_core::ProfileOptions::default())
    }

    /// Apply optional child timings to the active scene on this session step.
    pub fn step_profiled_with_options(
        &mut self,
        input: InputState,
        now_ms: &mut dyn FnMut() -> f64,
        options: engine_core::ProfileOptions,
    ) -> (Result<(), SessionError>, SessionStepProfile) {
        let mut profiler = SessionProfiler {
            options,
            clock: ProfileClock::new(now_ms),
            report: SessionStepProfile {
                session_before: self.session_tick,
                scene_id: self.active_scene.clone(),
                ..Default::default()
            },
        };
        let start = profiler.clock.now_ms();
        let result = self.step_inner(input, Some(&mut profiler), None, None);
        profiler.report.total_ms = profiler.clock.elapsed_ms(start);
        profiler.report.session_after = self.session_tick;
        profiler.report.clock_valid = profiler.clock.is_valid()
            && profiler
                .report
                .tick
                .as_ref()
                .is_none_or(|tick| tick.clock_valid);
        profiler.report.fault = result.as_ref().err().map(|error| error.message.clone());
        (result, profiler.report)
    }

    fn step_inner(
        &mut self,
        input: InputState,
        mut profiler: Option<&mut SessionProfiler<'_>>,
        trace: Option<&mut Vec<SystemTrace>>,
        watch: Option<&SystemWatchConfig>,
    ) -> Result<(), SessionError> {
        let admission_start = profiler.as_mut().map(|p| p.clock.now_ms());
        let admitted = self.admit_step();
        if let (Some(p), Some(start)) = (&mut profiler, admission_start) {
            p.report.admission_ms = p.clock.elapsed_ms(start);
        }
        admitted?;
        let tick_before = self.active.engine().tick();
        let stepped = if let Some(p) = &mut profiler {
            let (result, tick) = self.active.engine_mut().step_profiled_with_options(
                input,
                &mut || p.clock.now_ms(),
                p.options,
            );
            p.report.tick = Some(tick);
            result
        } else if let Some(trace) = trace {
            let (result, systems) = if let Some(config) = watch {
                self.active.engine_mut().step_watched(input, config)
            } else {
                self.active.engine_mut().step_traced(input)
            };
            *trace = systems;
            result
        } else {
            self.active.engine_mut().step(input)
        };
        stepped.map_err(|error| self.step_failure(error))?;
        // Pause control input can change checkpointed control state without
        // running a fixed tick. Keep session/composed clocks and travel frozen.
        let advanced = self.active.engine().tick() != tick_before;
        if advanced {
            self.session_tick += 1;
        }
        let context_start = profiler.as_mut().map(|p| p.clock.now_ms());
        let context = self.check_context(
            self.active.engine(),
            &self.active_scene,
            self.transition_sequence,
            self.active_entry.as_deref(),
        );
        if let (Some(p), Some(start)) = (&mut profiler, context_start) {
            p.report.context_ms = p.clock.elapsed_ms(start);
        }
        if let Err(error) = context {
            self.failure = Some(error.clone());
            return Err(error);
        }
        if !advanced {
            return Ok(());
        }
        self.step_uncommitted = true;
        let prepared = self.prepare_requested(profiler);
        self.step_uncommitted = false;
        prepared
    }

    /// Prepare whatever scene or layer change the completed step requested.
    fn prepare_requested(
        &mut self,
        mut profiler: Option<&mut SessionProfiler<'_>>,
    ) -> Result<(), SessionError> {
        let request = self
            .active
            .engine()
            .world()
            .resource::<SessionTransition>()
            .and_then(|request| request.transition.clone());
        if let Some(edge) = request {
            let start = profiler.as_mut().map(|p| p.clock.now_ms());
            let prepared = self.prepare_transition(&edge, self.epoch);
            if let (Some(p), Some(start)) = (&mut profiler, start) {
                p.report.transition_prepare_ms = p.clock.elapsed_ms(start);
            }
            prepared?;
        } else if let Err(error) = self.prepare_requested_layers() {
            self.failure = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }

    fn admit_step(&self) -> Result<(), SessionError> {
        if self.phase() != SessionPhase::Active {
            return Err(SessionError::new(
                "session_paused",
                "Activate or cancel the current scene transition before stepping",
                json!({"status":self.status()}),
            ));
        }
        if self.session_tick >= engine_core::MAX_TICK {
            return Err(SessionError::new(
                "session_tick_limit",
                "Session tick limit reached",
                json!({}),
            ));
        }
        Ok(())
    }

    /// Privileged graph control: callers supply the current status epoch, and the
    /// returned ticket carries a new epoch for take/activate/cancel. Gameplay
    /// unlock rules belong to the requesting game system, not this operation.
    /// A construction failure retains the source and requires cancel or restore.
    pub fn prepare_transition(
        &mut self,
        edge_id: &str,
        epoch: u32,
    ) -> Result<TransitionTicket, SessionError> {
        self.guard_epoch(epoch)?;
        if self.pending.is_some() || self.failure.is_some() {
            return Err(SessionError::new(
                "transition_busy",
                "Activate or cancel the existing transition first",
                json!({"status":self.status()}),
            ));
        }
        let next_epoch = self.next_epoch()?;
        self.validate_admission()?;
        let candidate = (|| {
            self.check_context(
                self.active.engine(),
                &self.active_scene,
                self.transition_sequence,
                self.active_entry.as_deref(),
            )?;
            let edge = self.definition.transitions.get(edge_id).ok_or_else(|| {
                SessionError::new(
                    "unknown_transition",
                    "Transition UUID is not declared in the world graph",
                    json!({"edge":edge_id}),
                )
            })?;
            if edge.from != self.active_scene {
                return Err(SessionError::new(
                    "transition_source",
                    "Transition does not leave the active scene",
                    json!({"edge":edge_id,"active_scene":self.active_scene,"from":edge.from}),
                ));
            }
            let sequence = self
                .transition_sequence
                .checked_add(1)
                .filter(|value| *value <= engine_core::MAX_TICK)
                .ok_or_else(|| {
                    SessionError::new(
                        "transition_limit",
                        "Transition sequence limit reached",
                        json!({}),
                    )
                })?;
            let source_state_hash = self
                .active
                .engine()
                .state_hash()
                .map_err(|error| SessionError::new("transition_source", error, json!({})))?;
            let mut resources = self
                .active
                .engine()
                .world()
                .resource_values_with_scope(ResourceScope::Session)
                .map_err(|error| SessionError::new("session_resources", error, json!({})))?;
            let context = SessionContext {
                world_id: self.bundle.root_scene.clone(),
                scene_id: edge.to.clone(),
                entry_transition: Some(edge_id.into()),
                entry_anchor: edge.entry_anchor.clone(),
                transition_sequence: sequence,
            };
            resources.insert(
                SESSION_CONTEXT.into(),
                serde_json::to_value(context).expect("session context"),
            );
            let retained = layers::persistent_entities(
                self.active.engine().world(),
                self.builder.model_registry(),
            )
            .map_err(|e| SessionError::new("persistent_entities", e, json!({})))?;
            let archives = self.archives_for_transition(&edge.to)?;
            let mut layer_archives = self.layer_archives.clone();
            self.capture_layers(&mut layer_archives, &self.loaded_layers())?;
            let mut engine = if let Some(engine) = self
                .archived_destination(&edge.to, resources.clone(), retained.clone())
                .map_err(|error| {
                    SessionError::new("archive_admission", error, json!({"scene":edge.to}))
                })? {
                engine
            } else {
                let (mut entities, layer_state) = layers::initial_entities(
                    &self.bundle,
                    &edge.to,
                    self.builder.model_registry(),
                    retained,
                )
                .map_err(|e| SessionError::new("layer_startup", e, json!({})))?;
                for layer in &layer_state.loaded {
                    if let Some(fragment) = self
                        .take_layer_entities(&mut layer_archives, &edge.to, layer)
                        .map_err(|e| SessionError::new("layer_archive_admission", e, json!({})))?
                    {
                        let mut composed = self.bundle.scenes[&edge.to].clone();
                        composed.entities = entities.clone();
                        for id in layer_archive::ordinary_entities(&composed, layer)
                            .map_err(|e| {
                                SessionError::new("layer_archive_admission", e, json!({}))
                            })?
                            .keys()
                        {
                            entities.remove(id);
                        }
                        for (id, entity) in fragment {
                            if entities.insert(id, entity).is_some() {
                                return Err(SessionError::new(
                                    "layer_archive_collision",
                                    "Dormant entity collides with destination",
                                    json!({}),
                                ));
                            }
                        }
                    }
                }
                resources.insert(
                    LAYER_STATE.into(),
                    serde_json::to_value(layer_state).expect("layer state"),
                );
                self.builder
                    .clone()
                    .build_composed(
                        self.bundle.scenes[&edge.to].clone(),
                        self.active.engine().seed(),
                        if self.layers.shared_clock {
                            self.session_tick
                        } else {
                            0
                        },
                        resources,
                        entities,
                    )
                    .map_err(|error| {
                        SessionError::new(
                            "scene_startup",
                            error,
                            json!({"edge":edge_id,"destination":edge.to}),
                        )
                    })?
            };
            // Keep the destination's own watermark registry and startup baseline.
            engine
                .set_validation_policy(self.active.engine().validation_policy())
                .map_err(|e| SessionError::new("scene_admission", e, json!({})))?;
            Self::check_idle_request(&engine)?;
            self.check_context(&engine, &edge.to, sequence, Some(edge_id))?;
            engine.checkpoint().map_err(|error| {
                SessionError::new("scene_admission", error, json!({"destination":edge.to}))
            })?;
            // Complete base archives already contain their loaded layer state.
            if let Some(entries) = layer_archives.get_mut(&edge.to) {
                for layer in &engine
                    .world()
                    .resource::<engine_features::SceneLayerState>()
                    .unwrap()
                    .loaded
                {
                    entries.remove(layer);
                }
                if entries.is_empty() {
                    layer_archives.remove(&edge.to);
                }
            }
            self.check_archived_save_admission(
                &engine,
                &edge.to,
                sequence,
                &archives,
                &layer_archives,
            )?;
            let ticket = TransitionTicket {
                kind: SessionOperation::Scene,
                epoch: next_epoch,
                edge: edge_id.into(),
                from: edge.from.clone(),
                to: edge.to.clone(),
                sequence,
                source_state_hash,
                world_revision: self.revision.clone(),
            };
            Ok(PreparedScene {
                simulation: Simulation { engine },
                ticket,
                owner: self.owner.clone(),
                archives: Some(archives),
                layer_archives,
            })
        })();
        self.epoch = next_epoch;
        match candidate {
            Ok(candidate) => {
                let ticket = candidate.ticket.clone();
                self.pending = Some(ticket.clone());
                self.prepared = Some(candidate);
                Ok(ticket)
            }
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Move the candidate to a device host. The source remains paused and owns
    /// the pending ticket until that candidate is activated or cancelled.
    pub fn take_prepared(&mut self, epoch: u32) -> Result<PreparedScene, SessionError> {
        self.guard_epoch(epoch)?;
        self.prepared.take().ok_or_else(|| {
            SessionError::new(
                "candidate_unavailable",
                "No owned candidate is available; it may already be with the host",
                json!({"epoch":epoch}),
            )
        })
    }

    /// Consume an admitted candidate. Foreign/stale candidates are discarded;
    /// every fallible check precedes replacement of the authoritative source.
    pub fn activate(&mut self, mut candidate: PreparedScene) -> Result<(), SessionError> {
        if !Arc::ptr_eq(&candidate.owner, &self.owner) {
            return Err(SessionError::new(
                "candidate_owner",
                "Candidate belongs to another session",
                json!({}),
            ));
        }
        self.guard_epoch(candidate.ticket.epoch)?;
        if self.pending.as_ref() != Some(&candidate.ticket)
            || candidate.ticket.world_revision != self.revision
            || candidate.ticket.source_state_hash
                != self
                    .active
                    .engine()
                    .state_hash()
                    .map_err(|error| SessionError::new("transition_source", error, json!({})))?
        {
            return Err(SessionError::new(
                "stale_transition",
                "Candidate does not match the frozen source and pending ticket",
                json!({}),
            ));
        }
        let next_epoch = self.next_epoch()?;
        // All fallible checks precede replacement. Dropping the previous Engine
        // releases its ECS, physics state, camera state and scene-local resources.
        candidate
            .simulation
            .engine()
            .checkpoint()
            .map_err(|error| SessionError::new("scene_admission", error, json!({})))?;
        self.check_archived_save_admission(
            candidate.simulation.engine(),
            &candidate.ticket.to,
            candidate.ticket.sequence,
            candidate.archives.as_ref().unwrap_or(&self.archives),
            &candidate.layer_archives,
        )?;
        // The host may have changed policy while it owned the detached candidate.
        candidate
            .simulation
            .engine_mut()
            .set_validation_policy(self.active.engine().validation_policy())
            .map_err(|e| SessionError::new("scene_admission", e, json!({})))?;
        self.layer_archives = candidate.layer_archives;
        if let Some(archives) = candidate.archives {
            self.archives = archives;
        }
        self.active_scene = candidate.ticket.to.clone();
        if candidate.ticket.kind == SessionOperation::Scene {
            self.active_entry = Some(candidate.ticket.edge.clone());
        }
        self.transition_sequence = candidate.ticket.sequence;
        self.active = candidate.simulation;
        self.epoch = next_epoch;
        self.pending = None;
        self.prepared = None;
        self.failure = None;
        Ok(())
    }

    /// Headless execution uses the same candidate admission, without GPU/device work.
    pub fn activate_pending(&mut self) -> Result<(), SessionError> {
        if self.pending.is_some() {
            let candidate = self.take_prepared(self.epoch)?;
            self.activate(candidate)?;
        }
        Ok(())
    }

    /// Clear a queued request and invalidate any externally held candidate.
    /// Cancellation cannot recover a quarantined engine; load or restart it.
    pub fn cancel(&mut self, epoch: u32) -> Result<(), SessionError> {
        self.guard_epoch(epoch)?;
        let next_epoch = self.next_epoch()?;
        self.active
            .engine_mut()
            .replace_resources(BTreeMap::from([
                (
                    SESSION_TRANSITION.into(),
                    serde_json::to_value(SessionTransition::default()).expect("transition request"),
                ),
                (
                    LAYER_REQUEST.into(),
                    serde_json::to_value(SceneLayerRequest::default()).expect("layer request"),
                ),
            ]))
            .map_err(|error| SessionError::new("transition_cancel", error, json!({})))?;
        self.epoch = next_epoch;
        self.pending = None;
        self.prepared = None;
        self.failure = None;
        Ok(())
    }

    /// Capture portable domain state only from a settled authoritative session.
    /// Pending or failed transitions cannot silently choose a resume policy.
    pub fn capture_progress(
        &self,
        label: &str,
    ) -> crate::progress::ProgressResult<crate::progress::ProgressSave> {
        let phase = self.phase();
        if phase != SessionPhase::Active {
            return Err(crate::progress::ProgressError::new(
                "progress_session_busy",
                "Progress capture requires an active settled world",
                json!({"phase":phase}),
            ));
        }
        self.check_context(
            self.active.engine(),
            &self.active_scene,
            self.transition_sequence,
            self.active_entry.as_deref(),
        )
        .map_err(|error| {
            crate::progress::ProgressError::new(
                "progress_session_invalid",
                error.to_string(),
                json!({}),
            )
        })?;
        self.active.capture_progress(label)
    }

    pub fn save_game(&self, label: &str) -> Result<SessionSave, SessionError> {
        if self.phase() != SessionPhase::Active {
            return Err(SessionError::new(
                "session_busy",
                "Save after activating or cancelling the pending transition",
                json!({}),
            ));
        }
        if label.len() > 128 || label.chars().any(char::is_control) {
            return Err(SessionError::new(
                "save_label",
                "Save label must be at most 128 bytes without control characters",
                json!({}),
            ));
        }
        self.check_context(
            self.active.engine(),
            &self.active_scene,
            self.transition_sequence,
            self.active_entry.as_deref(),
        )?;
        let mut save = SessionSave {
            format: "engine-session-save".into(),
            version: 1,
            label: label.into(),
            world_id: self.bundle.root_scene.clone(),
            world_revision: self.revision.clone(),
            active_scene: self.active_scene.clone(),
            session_tick: self.session_tick,
            transition_sequence: self.transition_sequence,
            checkpoint: self
                .active
                .try_checkpoint()
                .map_err(|error| SessionError::new("session_checkpoint", error, json!({})))?,
            checksum: String::new(),
            archives: self.archives.clone(),
            layer_archives: self.layer_archives.clone(),
        };
        save.checksum = save
            .digest()
            .map_err(|error| SessionError::new("session_checkpoint", error, json!({})))?;
        Self::check_save_size(&save)?;
        Ok(save)
    }

    fn check_save_size(save: &SessionSave) -> Result<(), SessionError> {
        let bytes = crate::encoded_json_len(save)
            .map_err(|error| SessionError::new("session_save", error, json!({})))?;
        if bytes > MAX_SESSION_SAVE_BYTES {
            return Err(SessionError::new(
                "save_size",
                "Session save exceeds 8 MiB",
                json!({"bytes":bytes}),
            ));
        }
        Ok(())
    }

    /// Restore into a separately validated runtime, then replace atomically.
    /// The control epoch advances even when saved deterministic counters rewind.
    pub fn load_game(&mut self, save: SessionSave) -> Result<(), SessionError> {
        let next_epoch = self.next_epoch()?;
        let mut candidate = self.saved_candidate(save)?;
        // In-place restoration keeps this session's owner and advances the
        // nonrestorable epoch. Independent host candidates have a fresh owner.
        candidate.owner = self.owner.clone();
        candidate.epoch = next_epoch;
        *self = candidate;
        Ok(())
    }

    /// Admit a separately owned saved session against the already pinned world.
    /// Immutable authored data is shared; all live state comes from a fully
    /// validated checkpoint. No initial scene startup or world reparse is needed.
    pub fn chunk_page_candidate(
        &self,
        plan: &engine_features::ChunkPagePlan,
        pages: &BTreeMap<String, String>,
    ) -> Result<Self, SessionError> {
        let simulation = self
            .active
            .chunk_page_candidate(plan, pages)
            .map_err(|e| SessionError::new("chunk_pages", e, json!({})))?;
        let mut candidate = self.saved_candidate(self.save_game("chunk pages")?)?;
        candidate.active = simulation;
        candidate.epoch = self.next_epoch()?;
        candidate.owner = self.owner.clone();
        candidate.check_context(
            candidate.active.engine(),
            &candidate.active_scene,
            candidate.transition_sequence,
            candidate.active_entry.as_deref(),
        )?;
        candidate.save_game("chunk page admission")?;
        Ok(candidate)
    }
    pub fn saved_candidate(&self, save: SessionSave) -> Result<Self, SessionError> {
        Self::restore_saved(
            RestoreContext {
                bundle: self.bundle.clone(),
                definition: self.definition.clone(),
                revision: self.revision.clone(),
                background_policy: self.background_policy.clone(),
                layers: Some(self.layers.clone()),
                builder: self.builder.clone(),
            },
            save,
            Some(&self.active),
        )
    }

    fn restore_saved(
        ctx: RestoreContext,
        save: SessionSave,
        current: Option<&Simulation>,
    ) -> Result<Self, SessionError> {
        let RestoreContext {
            bundle,
            definition,
            revision,
            background_policy,
            layers,
            builder,
        } = ctx;
        Self::check_save_size(&save)?;
        if save.format != "engine-session-save"
            || save.version != 1
            || save.label.len() > 128
            || save.label.chars().any(char::is_control)
            || save.world_id != bundle.root_scene
            || save.world_revision != revision
            || !bundle.scenes.contains_key(&save.active_scene)
            || save.session_tick > engine_core::MAX_TICK
            || save.checkpoint.tick > save.session_tick
            || save.transition_sequence > engine_core::MAX_TICK
            || save.checksum
                != save
                    .digest()
                    .map_err(|error| SessionError::new("session_save", error, json!({})))?
        {
            return Err(SessionError::new(
                "session_save_mismatch",
                "Session save format, world identity, bounds or checksum mismatch",
                json!({}),
            ));
        }
        let restored = if let Some(current) = current
            && save.active_scene == current.engine().world().scene_id()
        {
            current.engine().restored_candidate(save.checkpoint)
        } else {
            builder
                .clone()
                .restore_checkpoint(bundle.scenes[&save.active_scene].clone(), save.checkpoint)
                .and_then(|mut engine| {
                    if let Some(source) = current {
                        engine.set_validation_policy(source.engine().validation_policy())?;
                    }
                    Ok(engine)
                })
        };
        let engine = restored.map_err(|error| {
            SessionError::new("session_restore", error, json!({"scene":save.active_scene}))
        })?;
        let active_entry = engine
            .world()
            .resource::<SessionContext>()
            .and_then(|context| context.entry_transition.clone());
        Self::check_idle_request(&engine)?;
        let layers = match layers {
            Some(layers) => layers,
            None => Arc::new(
                layers::LayerCatalog::new(&bundle)
                    .map_err(|e| SessionError::new("layer_catalog", e, json!({})))?,
            ),
        };
        let session = Self {
            layers,
            background_policy,
            owner: Arc::new(()),
            bundle,
            definition,
            revision,
            builder,
            active: Simulation { engine },
            active_scene: save.active_scene,
            active_entry,
            session_tick: save.session_tick,
            transition_sequence: save.transition_sequence,
            epoch: 0,
            pending: None,
            prepared: None,
            failure: None,
            step_uncommitted: false,
            preparation_entries: 0,
            archives: save.archives,
            layer_archives: save.layer_archives,
        };
        session.validate_archives()?;
        session.validate_layer_archives()?;
        session.check_context(
            session.active.engine(),
            &session.active_scene,
            session.transition_sequence,
            session.active_entry.as_deref(),
        )?;
        Ok(session)
    }
}

struct RestoreContext {
    bundle: Arc<WorldBundle>,
    definition: WorldDefinition,
    revision: String,
    background_policy: Option<engine_features::background::WorldBackground>,
    layers: Option<Arc<layers::LayerCatalog>>,
    builder: EngineBuilder,
}
