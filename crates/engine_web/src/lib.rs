//! Browser bindings use the same simulation as the native runner.
//! Rendering is deliberately separate so Node can run the simulation without a DOM/GPU.
#![forbid(unsafe_code)]
use engine_legacy::sample_scene;
use engine_runtime::session::{
    PreparedScene, SessionPhase, SessionSave, WorldBundle, WorldSession,
};
use engine_runtime::{Checkpoint, InputFrame, Simulation};
use wasm_bindgen::prelude::*;

mod chunk_pages;
mod controllers;
mod frame_pacer;
mod game_host;
mod json_f64;
mod moldpack;
mod navigation;
mod net_bridge;
mod network;
mod network_view;
mod particles;
mod platform;
mod presentation;
mod profile;
mod progress;
mod resource_loading;
mod visual_preview;
pub use frame_pacer::WasmFramePacer;
pub use moldpack::WasmMoldPackSession;
pub use net_bridge::{
    WasmFramedChannel, decode_net_frame_binary, decode_net_frame_json, encode_net_frame_binary,
    encode_net_frame_json,
};
pub use platform::WasmPlatformHost;
pub use resource_loading::WasmResourceLedger;

#[cfg(target_arch = "wasm32")]
mod renderer;
#[cfg(target_arch = "wasm32")]
pub use renderer::ArenaRenderer;

#[cold]
#[inline(never)]
fn js_error(message: &str) -> JsValue {
    JsValue::from_str(message)
}

#[cold]
#[inline(never)]
fn error_display(message: &dyn std::fmt::Display) -> JsValue {
    js_error(&message.to_string())
}

#[cold]
fn error(message: impl std::fmt::Display) -> JsValue {
    error_display(&message)
}

#[cold]
#[inline(never)]
fn scene_error(diagnostics: Vec<engine_model::Diagnostic>) -> JsValue {
    let mut out = String::new();
    for (i, d) in diagnostics.into_iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        use std::fmt::Write;
        let _ = write!(out, "{} at {}: {}", d.code, d.path, d.message);
    }
    js_error(&out)
}

#[wasm_bindgen]
pub fn initialize() {
    console_error_panic_hook::set_once();
}

#[wasm_bindgen]
pub fn default_scene_json() -> Result<String, JsValue> {
    serde_json::to_string_pretty(&sample_scene()).map_err(error)
}

fn decode_rig_clips_v2_json_inner(bytes: &[u8]) -> Result<String, String> {
    let asset = engine_features::rig::decode_rig_clips_v2(bytes)?;
    json_f64::to_string(&asset).map_err(|err| err.to_string())
}

/// Decode a compact binary `.rig` v2 (`KRIG2`) clip bank into its canonical
/// JSON representation (`{ format, version, clips }`) with exact `f32 -> f64`
/// wire numeric parity.
#[wasm_bindgen]
pub fn decode_rig_clips_v2_json(bytes: &[u8]) -> Result<String, JsValue> {
    decode_rig_clips_v2_json_inner(bytes).map_err(error)
}

/// Bounded detached trail preview using the same Rust stimulus and history as
/// native authoring. No selected-game startup or live simulation is executed.
#[wasm_bindgen]
pub fn preview_trails_json(
    scene_json: &str,
    emitter: &str,
    request_json: &str,
) -> Result<String, JsValue> {
    initialize();
    let scene = engine_runtime::parse_scene(scene_json).map_err(scene_error)?;
    let request = engine_model::parse_unique_json(request_json, 65_536).map_err(error)?;
    let request: engine_features::TrailPreviewRequest =
        serde_json::from_value(request).map_err(error)?;
    let preview = engine_features::preview_trails(&scene, emitter, &request).map_err(error)?;
    json_f64::to_string(&preview).map_err(error)
}

#[derive(Default)]
struct FrameJsonHints {
    host_state: std::cell::Cell<usize>,
    ui_layout: std::cell::Cell<usize>,
    presentation: std::cell::Cell<usize>,
    state: std::cell::Cell<usize>,
    particles: std::cell::Cell<usize>,
}

#[wasm_bindgen]
pub struct WasmSimulation {
    runtime: BrowserRuntime,
    controllers: controllers::ControllerHost,
    scene_json: std::sync::Arc<str>,
    seed: u64,
    editor_mode: bool,
    presentation: presentation::PresentationHistory,
    profiler: profile::RuntimeProfiler,
    visual_overrides: Option<engine_features::visual_preview::PreparedVisualOverrides>,
    page_owner: std::sync::Arc<()>,
    page_guard: Option<String>,
    network: Option<engine_runtime::network::PredictedClient>,
    json_hints: FrameJsonHints,
}

enum BrowserRuntime {
    Scene(Box<Simulation>),
    World(Box<WorldSession>),
    Prepared(Box<PreparedScene>),
}

impl BrowserRuntime {
    fn simulation(&self) -> &Simulation {
        match self {
            BrowserRuntime::Scene(simulation) => simulation,
            BrowserRuntime::World(session) => session.active(),
            BrowserRuntime::Prepared(prepared) => prepared.simulation(),
        }
    }

    fn set_validation_policy(
        &mut self,
        policy: engine_core::ValidationPolicy,
    ) -> Result<(), JsValue> {
        match self {
            Self::Scene(simulation) => simulation.engine_mut().set_validation_policy(policy),
            Self::World(session) => session.set_validation_policy(policy),
            Self::Prepared(_) => return Err(error("A prepared scene is read-only")),
        }
        .map_err(error)
    }
}

impl WasmSimulation {
    /// A prepared destination cannot run until its owning session admits it.
    pub(crate) fn simulation(&self) -> &Simulation {
        self.runtime.simulation()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn sprite_batches_shared(
        &self,
        alpha: f32,
    ) -> Result<Option<std::sync::Arc<engine_model::SpriteBatches2d>>, String> {
        self.presentation
            .sprite_batches_shared(self.simulation().engine(), alpha)
    }

    fn snap_presentation(&mut self) {
        self.visual_overrides = None;
        self.presentation.snap(self.runtime.simulation().engine());
    }

    fn construct(json: &str, seed: u64, editor: bool) -> Result<BrowserRuntime, JsValue> {
        if json.len() > 64 * 1024 * 1024 {
            return Err(error("Browser scene/world input exceeds 64 MiB"));
        }
        #[derive(serde::Deserialize)]
        struct FormatProbe<'a> {
            #[serde(default)]
            format: Option<std::borrow::Cow<'a, str>>,
        }
        if serde_json::from_str::<FormatProbe<'_>>(json)
            .ok()
            .and_then(|probe| probe.format)
            .as_deref()
            == Some("engine-world")
        {
            if editor {
                return Err(error("Edit an authored scene, not a world bundle"));
            }
            let value =
                engine_model::parse_unique_json(json, engine_runtime::session::MAX_WORLD_BYTES)
                    .map_err(error)?;
            return WorldSession::new(serde_json::from_value(value).map_err(error)?, seed)
                .map(|session| BrowserRuntime::World(Box::new(session)))
                .map_err(error);
        }
        let scene = engine_runtime::parse_scene(json).map_err(scene_error)?;
        let simulation = if editor {
            Simulation::preview(scene, seed)
        } else {
            Simulation::new(scene, seed)
        }
        .map_err(error)?;
        Ok(BrowserRuntime::Scene(Box::new(simulation)))
    }
}

#[wasm_bindgen]
impl WasmSimulation {
    #[wasm_bindgen(constructor)]
    pub fn new(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let runtime = Self::construct(scene_json, u64::from(seed), false)?;
        Ok(Self {
            runtime,
            scene_json: std::sync::Arc::from(scene_json),
            seed: u64::from(seed),
            editor_mode: false,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// Standalone player entry. Studio, replay and verification use the Full
    /// constructor or restore directly from pinned checkpoints.
    pub fn player(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        let mut player = Self::new(scene_json, seed)?;
        player
            .runtime
            .set_validation_policy(engine_core::ValidationPolicy::for_build())?;
        Ok(player)
    }

    /// Read-only proof for replay tools, including release Wasm packages.
    pub fn uses_full_validation(&self) -> bool {
        self.simulation().engine().validation_policy() == engine_core::ValidationPolicy::Full
    }

    /// Restore a pinned scene checkpoint without rerunning game startup. The
    /// caller must still admit its assets and first draw before installing it.
    pub fn from_checkpoint(scene_json: &str, checkpoint_json: &str) -> Result<Self, JsValue> {
        initialize();
        let scene = engine_runtime::parse_scene(scene_json).map_err(scene_error)?;
        let value =
            engine_model::parse_unique_json(checkpoint_json, 8 * 1024 * 1024).map_err(error)?;
        let checkpoint: Checkpoint = serde_json::from_value(value).map_err(error)?;
        let seed = checkpoint.seed;
        let simulation = Simulation::from_checkpoint(scene, checkpoint).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::Scene(Box::new(simulation)),
            scene_json: std::sync::Arc::from(scene_json),
            seed,
            editor_mode: false,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// Restore an entire pinned campaign, including its active scene and
    /// progression, without constructing the entry scene or invoking startup.
    pub fn from_session_save(world_json: &str, save_json: &str) -> Result<Self, JsValue> {
        initialize();
        let world =
            engine_model::parse_unique_json(world_json, engine_runtime::session::MAX_WORLD_BYTES)
                .map_err(error)?;
        let bundle: WorldBundle = serde_json::from_value(world).map_err(error)?;
        let value = engine_model::parse_unique_json(save_json, 8 * 1024 * 1024).map_err(error)?;
        let save: SessionSave = serde_json::from_value(value).map_err(error)?;
        let seed = save.checkpoint.seed;
        let session = WorldSession::from_save(bundle, save).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::World(Box::new(session)),
            scene_json: std::sync::Arc::from(world_json),
            seed,
            editor_mode: false,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// A separate authored world: no gameplay or physics systems execute here.
    pub fn editor(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let runtime = Self::construct(scene_json, u64::from(seed), true)?;
        Ok(Self {
            runtime,
            scene_json: std::sync::Arc::from(scene_json),
            seed: u64::from(seed),
            editor_mode: true,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// Create an independent authoring preview with sequence/effect systems only.
    /// Recreate this disposable instance to scrub; the original scene and live
    /// simulation remain untouched. Assets still require normal host admission.
    pub fn sequence_preview(
        scene_json: &str,
        owner: &str,
        ticks: u32,
        seed: u32,
    ) -> Result<Self, JsValue> {
        initialize();
        let scene = engine_runtime::parse_scene(scene_json).map_err(scene_error)?;
        let simulation =
            Simulation::sequence_preview(scene, owner, ticks, u64::from(seed)).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::Scene(Box::new(simulation)),
            scene_json: std::sync::Arc::from(scene_json),
            seed: u64::from(seed),
            editor_mode: true,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// Complete engine-only effects experiment; no selected application callbacks.
    pub fn effects_preview(scene_json: &str, ticks: u32, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let scene = serde_json::from_str(scene_json).map_err(error)?;
        let simulation =
            engine_runtime::effects_preview(scene, ticks, u64::from(seed)).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::Scene(Box::new(simulation)),
            scene_json: std::sync::Arc::from(scene_json),
            seed: u64::from(seed),
            editor_mode: true,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// Detached UI controls/localization preview. No game callbacks execute.
    pub fn ui_preview(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let scene = engine_runtime::parse_scene(scene_json).map_err(scene_error)?;
        let simulation = Simulation::ui_preview(scene, u64::from(seed)).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::Scene(Box::new(simulation)),
            scene_json: std::sync::Arc::from(scene_json),
            seed: u64::from(seed),
            editor_mode: true,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    /// Opt-in presentation-only history. Native/Wasm simulation observations remain exact.
    pub fn set_render_interpolation(&mut self, enabled: bool) {
        self.presentation.set_enabled(
            enabled && !self.editor_mode,
            self.runtime.simulation().engine(),
        );
    }

    /// Hosts can explicitly snap a discontinuity without changing gameplay state.
    pub fn snap_render_interpolation(&mut self) {
        self.snap_presentation();
    }

    pub fn interpolation_status_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.presentation.status()).map_err(error)
    }

    /// Explicit read-only render observation for diagnostics; never a save or assertion state.
    pub fn render_presentation_json(&self, alpha: f32) -> Result<String, JsValue> {
        let alpha = presentation::checked_alpha(alpha).map_err(error)?;
        let engine = self.simulation().engine();
        #[derive(serde::Serialize)]
        struct PresentationReply<'a> {
            alpha: f32,
            camera: Option<engine_features::FollowCameraView>,
            entities: std::borrow::Cow<'a, [engine_core::RenderEntity]>,
        }
        let reply = PresentationReply {
            alpha,
            camera: self.presentation.camera(engine, alpha).map_err(error)?,
            entities: self.visual_entities(alpha).map_err(error)?,
        };
        json_f64::to_string_hinted(&reply, &self.json_hints.presentation).map_err(error)
    }

    /// CPU observations are opt-in, bounded and excluded from saves/replay identities.
    pub fn set_profiling(&mut self, enabled: bool) {
        self.profiler.enabled = enabled;
    }
    pub fn reset_profile(&mut self) {
        self.profiler.reset();
    }
    pub fn runtime_profile_json(&self) -> Result<String, JsValue> {
        let mut profile = self.profiler.report();
        let engine = self.simulation().engine();
        let session = match &self.runtime {
            BrowserRuntime::World(world) => serde_json::json!({
                "world_id":world.world_id(), "world_revision":world.world_revision(),
                "active_scene":world.active_scene(), "session_tick":world.session_tick(),
                "transition_sequence":world.transition_sequence()
            }),
            _ => serde_json::Value::Null,
        };
        profile["identity"] = serde_json::json!({
            "application_identity":engine.application_identity(),
            "catalog_hash":engine.catalog_hash(), "scene_revision":engine.scene_revision(),
            "scene_id":engine.world().scene_id(), "tick":engine.tick(), "session":session
        });
        serde_json::to_string(&profile).map_err(error)
    }

    /// Exact safe-integer fixed tick; no serialization, state hash or presentation allocation.
    pub fn current_tick(&self) -> f64 {
        self.simulation().engine().tick() as f64
    }

    /// Zero-allocation cache key for steady-state UI layout memoization.
    /// Returns `None` while visual overrides are active so preview edits always recompute.
    pub fn ui_layout_cache_key(&self) -> Option<u64> {
        if self.visual_overrides.is_some() {
            return None;
        }
        let engine = self.simulation().engine();
        let status = self.presentation.status();
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for word in [
            engine.tick(),
            status.snaps,
            engine.world().presentation_epoch(),
            engine.world().presentation_reset_epoch(),
        ] {
            h = (h ^ word).wrapping_mul(0x1000_0000_01b3);
        }
        Some(h)
    }

    pub fn catalog_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation().catalog()).map_err(error)
    }

    /// All registered components/resources, not only the bundled game's HUD fields.
    pub fn state_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(session) => json_f64::serde_to_string_hinted(
                &session.snapshot().map_err(error)?,
                &self.json_hints.state,
            )
            .map_err(error),
            _ => json_f64::serde_to_string_hinted(
                &self.simulation().engine().snapshot().map_err(error)?,
                &self.json_hints.state,
            )
            .map_err(error),
        }
    }

    /// Read one component in the active scene. Returns JSON text, or undefined
    /// for a known component absent from an existing entity. Unknown IDs and
    /// names throw. Use state_json() for complete state and its digest.
    pub fn component_json(&self, entity: &str, name: &str) -> Result<Option<String>, JsValue> {
        self.simulation()
            .engine()
            .world()
            .component_json(entity, name)
            .map_err(error)?
            .map(|value| serde_json::to_string(&value))
            .transpose()
            .map_err(error)
    }

    /// Read one registered resource in the active scene as JSON text.
    /// Unknown names and snapshot codec or wire errors throw. A prepared
    /// destination reads its own resources before activation.
    pub fn resource_json(&self, name: &str) -> Result<String, JsValue> {
        let value = self
            .simulation()
            .engine()
            .world()
            .checked_resource_json(name)
            .map_err(error)?;
        serde_json::to_string(&value).map_err(error)
    }

    /// Exact top-level digest from `state_json()`. World sessions keep their
    /// session and archive identity, which differs from the active scene alone.
    pub fn state_hash(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(session) => session.state_hash(),
            _ => self.simulation().engine().state_hash(),
        }
        .map_err(error)
    }

    /// Lightweight host state excludes opaque backend resources and state hashing.
    pub fn host_state_json(&self) -> Result<String, JsValue> {
        let engine = self.simulation().engine();
        let scene = engine.world().scene().map_err(error)?;
        #[derive(serde::Serialize)]
        struct HostState<'a, E: serde::Serialize> {
            entities: &'a [engine_core::RenderEntity],
            events: &'a [E],
            scene: &'a engine_model::Scene,
            tick: u64,
        }
        json_f64::to_string_hinted(
            &HostState {
                entities: engine.presentation_ref(),
                events: engine.world().events(),
                scene: &scene,
                tick: engine.tick(),
            },
            &self.json_hints.host_state,
        )
        .map_err(error)
    }

    /// Device presentation only: live input maps, UI and audio transport, plus
    /// complete positional presentation/events. Full scene/state APIs are unchanged.
    pub fn game_host_state_json(&self) -> Result<String, JsValue> {
        let view = game_host::observe(self.simulation().engine());
        // Match host_state_json's Value-based numeric transport without allocating
        // an intermediate Value DOM or copying unrelated authored components.
        json_f64::to_string_hinted(&view, &self.json_hints.host_state).map_err(error)
    }

    /// Slim player host state: identical tick, device scene, events and audio mix as
    /// `game_host_state_json`, with `entities` trimmed to `{ id, translation }` entries
    /// for entities carrying an active `engine.audio_source@1` component.
    pub fn player_host_state_json(&self) -> Result<String, JsValue> {
        let view = game_host::observe_player(self.simulation().engine());
        json_f64::to_string_hinted(&view, &self.json_hints.host_state).map_err(error)
    }

    /// Stable-ID routes and physics receipts only. No stepping, pathfinding,
    /// cache population or scene/checkpoint serialization is performed here.
    pub fn navigation_state_json(&self) -> Result<String, JsValue> {
        let view = navigation::observe(self.simulation().engine()).map_err(error)?;
        // Keep f32 numeric transport identical to complete authoritative state.
        json_f64::to_string(&view).map_err(error)
    }

    /// Bounded emitter counters and budget observations without copying particle
    /// pools, stepping the runtime or populating presentation caches.
    pub fn particles_state_json(&self) -> Result<String, JsValue> {
        let view = particles::observe(self.simulation().engine()).map_err(error)?;
        json_f64::serde_to_string_hinted(&view, &self.json_hints.particles).map_err(error)
    }

    /// Immutable complete ribbon presentation. Float transport matches native
    /// JSON Value observations exactly; drawing and inspection never step history.
    pub fn trails_json(&self) -> Result<String, JsValue> {
        let strips =
            engine_features::extract_trails(self.simulation().engine().world()).map_err(error)?;
        json_f64::to_string(&strips).map_err(error)
    }

    /// Compact trail source/clock/counter observations without copying histories
    /// or advancing the runtime. Full history remains available in checkpoints.
    pub fn trails_state_json(&self) -> Result<String, JsValue> {
        let view =
            engine_features::inspect_trails(self.simulation().engine().world()).map_err(error)?;
        serde_json::to_string(&view).map_err(error)
    }

    /// Resolve current live UI without changing the simulation or checkpoint.
    pub fn ui_layout(&self, request_json: &str) -> Result<String, JsValue> {
        if request_json.len() > 64 * 1024 {
            return Err(error("UI query exceeds 64 KiB"));
        }
        let request: engine_features::UiLayoutRequest =
            serde_json::from_str(request_json).map_err(error)?;
        let world = self.simulation().engine().world();
        let report = match self.active_visual_overrides() {
            Some(preview) => preview.ui_layout(self.simulation().engine(), &request),
            None => engine_features::resolve_world_ui_layout(world, &request),
        }
        .map_err(error)?;
        json_f64::to_string_hinted(&report, &self.json_hints.ui_layout).map_err(error)
    }

    /// Shared geometric hit predicate for captured device pointers.
    pub fn ui_mask_hit(&self, request_json: &str) -> Result<bool, JsValue> {
        if request_json.len() > 64 * 1024 {
            return Err(error("UI mask request exceeds 64 KiB"));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            masks: Vec<engine_features::UiResolvedMask>,
            point: [f32; 2],
        }
        let request: Request = serde_json::from_str(request_json).map_err(error)?;
        engine_features::validate_ui_masks(&request.masks).map_err(error)?;
        Ok(engine_features::ui_masks_contain(
            &request.masks,
            request.point,
        ))
    }

    /// Pure shared focus policy over a compact, transient layout observation.
    pub fn ui_focus(&self, request_json: &str) -> Result<String, JsValue> {
        if request_json.len() > 2 * 1024 * 1024 {
            return Err(error("UI focus request exceeds 2 MiB"));
        }
        #[derive(serde::Deserialize)]
        struct Request {
            report: engine_features::UiFocusObservation,
            state: engine_features::UiFocusState,
            command: engine_features::UiFocusCommand,
        }
        let mut request: Request = serde_json::from_str(request_json).map_err(error)?;
        let focused = engine_features::ui_focus_observation_transition(
            &request.report,
            &mut request.state,
            request.command,
        );
        #[derive(serde::Serialize)]
        struct Reply<'a> {
            focused: Option<String>,
            state: &'a engine_features::UiFocusState,
        }
        serde_json::to_string(&Reply {
            focused,
            state: &request.state,
        })
        .map_err(error)
    }

    /// Pure bounded collection touch policy; hosts own drafts and clocks.
    pub fn ui_collection_touch(&self, request_json: &str) -> Result<String, JsValue> {
        if request_json.len() > 65536 {
            return Err(error("Collection touch request exceeds 64 KiB"));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            observation: Option<engine_features::UiCollectionTouchObservation>,
            state: engine_features::UiCollectionTouchState,
            command: engine_features::UiCollectionTouchCommand,
        }
        let mut request: Request = serde_json::from_str(request_json).map_err(error)?;
        let output = engine_features::ui_collection_touch_transition(
            request.observation.as_ref(),
            &mut request.state,
            request.command,
        );
        #[derive(serde::Serialize)]
        struct Reply<'a> {
            output: &'a engine_features::UiCollectionTouchOutput,
            state: &'a engine_features::UiCollectionTouchState,
        }
        json_f64::to_string(&Reply {
            output: &output,
            state: &request.state,
        })
        .map_err(error)
    }

    /// Embedded family for bounded device decorations such as drag captions.
    pub fn ui_default_font_family(&self) -> String {
        engine_features::ui_font_family().into()
    }

    /// Pure shared drag policy; device capture and queued inputs remain host-owned.
    pub fn ui_drag(&self, request_json: &str) -> Result<String, JsValue> {
        // At most 256 owners x 128 compact cells. Labels/source declarations
        // are not transported; the byte cap also bounds malformed JSON decoding.
        if request_json.len() > 16 * 1024 * 1024 {
            return Err(error("UI drag request exceeds 16 MiB"));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            report: engine_features::UiDragObservation,
            state: engine_features::UiDragState,
            command: engine_features::UiDragCommand,
        }
        let mut request: Request = serde_json::from_str(request_json).map_err(error)?;
        let output = engine_features::ui_drag_observation_transition(
            &request.report,
            &mut request.state,
            request.command,
        );
        #[derive(serde::Serialize)]
        struct Reply<'a, E: serde::Serialize, M: serde::Serialize> {
            events: &'a [E],
            feedback: &'a Option<engine_features::UiDragFeedback>,
            messages: &'a [M],
            state: &'a engine_features::UiDragState,
        }
        json_f64::to_string(&Reply {
            events: &output.events,
            feedback: &output.feedback,
            messages: &output.messages,
            state: &request.state,
        })
        .map_err(error)
    }

    /// Shared bounded collection projection and device draft transition. No live writes.
    pub fn ui_collection(&self, request_json: &str) -> Result<String, JsValue> {
        if request_json.len() > 16384 {
            return Err(error("Collection request exceeds 16 KiB"));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            entity: String,
            value: engine_features::UiCollectionValue,
            size: [f32; 2],
            command: Option<engine_features::UiCollectionCommand>,
        }
        let request: Request = serde_json::from_str(request_json).map_err(error)?;
        let widget = self
            .simulation()
            .engine()
            .world()
            .get::<engine_features::UiWidget>(&request.entity)
            .ok_or_else(|| error("Collection widget missing"))?;
        let engine_features::UiWidgetKind::Collection { collection } = &widget.control else {
            return Err(error("Not a collection widget"));
        };
        let value = match request.command {
            Some(command) => collection
                .command(&request.value, request.size, command)
                .map_err(error)?,
            None => request.value,
        };
        let mut view = collection.view(&value, request.size).map_err(error)?;
        engine_features::present_world_ui_collection(
            self.simulation().engine().world(),
            &request.entity,
            collection,
            &mut view,
        )
        .map_err(error)?;
        #[derive(serde::Serialize)]
        struct Reply<'a> {
            value: &'a engine_features::UiCollectionValue,
            view: &'a engine_features::UiCollectionView,
        }
        json_f64::to_string(&Reply {
            value: &value,
            view: &view,
        })
        .map_err(error)
    }

    /// Shared transient popup activation over already positioned Rust layout.
    pub fn ui_popup(&self, request_json: &str) -> Result<String, JsValue> {
        if request_json.len() > 2 * 1024 * 1024 {
            return Err(error("UI popup request exceeds 2 MiB"));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            report: engine_features::UiPopupObservation,
            state: engine_features::UiPopupState,
            sample: engine_features::UiPopupSample,
        }
        let mut request: Request = serde_json::from_str(request_json).map_err(error)?;
        let update = engine_features::ui_popup_observation_transition(
            &request.report,
            &mut request.state,
            request.sample,
        );
        #[derive(serde::Serialize)]
        struct Reply<'a> {
            state: &'a engine_features::UiPopupState,
            visibility: &'a std::collections::BTreeMap<String, bool>,
        }
        serde_json::to_string(&Reply {
            state: &request.state,
            visibility: &update.visibility,
        })
        .map_err(error)
    }

    /// World-anchor points use the same transient local-TRS bracket as drawing.
    pub fn ui_world_anchor_points(&self, alpha: f32) -> Result<Option<String>, JsValue> {
        let engine = self.simulation().engine();
        presentation::checked_alpha(alpha).map_err(error)?;
        if !engine
            .world()
            .has_component_type::<engine_features::UiWorldAnchor>()
        {
            return Ok(None);
        }
        let matrices = self
            .presentation
            .world_matrices(engine, alpha)
            .map_err(error)?;
        let points = engine_features::ui_world_anchor_points(engine.world(), Some(&matrices))
            .map_err(error)?;
        json_f64::to_string(&points).map(Some).map_err(error)
    }
    pub fn ui_layout_projected(
        &self,
        request_json: &str,
        projections_json: &str,
    ) -> Result<String, JsValue> {
        if request_json.len() > 64 * 1024 || projections_json.len() > 64 * 1024 {
            return Err(error("UI query exceeds 64 KiB"));
        }
        let request: engine_features::UiLayoutRequest =
            serde_json::from_str(request_json).map_err(error)?;
        let projections: engine_features::UiWorldProjections =
            serde_json::from_str(projections_json).map_err(error)?;
        let engine = self.simulation().engine();
        let report = match self.active_visual_overrides() {
            Some(preview) => preview.ui_layout_projected(engine, &request, &projections),
            None => engine_features::resolve_world_ui_layout_projected(
                engine.world(),
                &request,
                &projections,
            ),
        }
        .map_err(error)?;
        json_f64::to_string_hinted(&report, &self.json_hints.ui_layout).map_err(error)
    }

    /// Font data for measured UI. Its matching OFL notice travels with the runtime.
    pub fn ui_font_data(&self, italic: bool) -> Vec<u8> {
        engine_features::ui_font_bytes(italic).to_vec()
    }
    pub fn ui_font_license(&self) -> String {
        engine_features::FONT_LICENSE.into()
    }

    /// Map captured virtual controls with the native Rust deadzone/action rules.
    pub fn map_ui_input(&self, sample_json: &str) -> Result<String, JsValue> {
        if sample_json.len() > 4096 {
            return Err(error("UI sample exceeds 4 KiB"));
        }
        let sample: engine_features::UiInputSample =
            serde_json::from_str(sample_json).map_err(error)?;
        let input =
            engine_features::map_world_ui_input(self.simulation().engine().world(), &sample)
                .map_err(error)?;
        json_f64::to_string(&input).map_err(error)
    }

    /// Physical device input is mapped by the same Rust contract tested natively.
    pub fn map_input(&self, sample_json: &str) -> Result<String, JsValue> {
        if sample_json.len() > 64 * 1024 {
            return Err(error("Input sample exceeds 64 KiB"));
        }
        let mut sample: engine_features::InputSample =
            serde_json::from_str(sample_json).map_err(error)?;
        if self.controllers.managed {
            sample.gamepads = self.controllers.slots.samples();
            sample.player_gamepads = self.controllers.slots.player_samples();
        }
        let (maps, _) = engine_features::input::apply_input_preferences(
            &self.input_maps(),
            &self.controllers.preferences,
        )
        .map_err(error)?;
        serde_json::to_string(&engine_features::map_inputs(&maps, &sample).map_err(error)?)
            .map_err(error)
    }

    pub fn is_world(&self) -> bool {
        matches!(self.runtime, BrowserRuntime::World(_))
    }

    /// Host-only asset hints. No destination construction or gameplay callbacks.
    pub fn world_preload_plan_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(session) => {
                serde_json::to_string(&session.preload_plan().map_err(error)?).map_err(error)
            }
            _ => Ok("null".into()),
        }
    }

    /// Shared bounded audio admission; stream metadata never implies decoding all chunks.
    pub fn inspect_audio_asset(bytes: &[u8]) -> Result<String, JsValue> {
        if bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{') {
            let stream =
                engine_assets::audio::AudioStream::parse(bytes).map_err(|e| error(e.message))?;
            return serde_json::to_string(&stream).map_err(error);
        }
        let info = engine_assets::audio::inspect_audio(bytes).map_err(|e| error(e.message))?;
        serde_json::to_string(&info).map_err(error)
    }

    pub fn decode_compressed_audio(bytes: &[u8]) -> Result<Vec<f32>, JsValue> {
        engine_assets::audio::decode_compressed_audio(bytes)
            .map(|(_, samples)| samples)
            .map_err(|e| error(e.message))
    }

    pub fn decode_flac_audio(bytes: &[u8]) -> Result<Vec<f32>, JsValue> {
        engine_assets::audio::decode_flac(bytes)
            .map(|(_, samples)| samples)
            .map_err(|e| error(e.message))
    }

    /// Inspect the shared validated program contract without GPU admission.
    pub fn material_program_dependencies(bytes: &[u8]) -> Result<String, JsValue> {
        let program = engine_assets::material_program::MaterialProgram::parse(bytes)
            .map_err(|diagnostics| error(format!("{diagnostics:?}")))?;
        serde_json::to_string(&program.texture_dependencies()).map_err(error)
    }

    pub fn session_status_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(session) => {
                serde_json::to_string(&session.status()).map_err(error)
            }
            BrowserRuntime::Prepared(prepared) => {
                #[derive(serde::Serialize)]
                struct CandidateStatus<'a> {
                    epoch: u32,
                    pending: &'a engine_runtime::session::TransitionTicket,
                    phase: &'static str,
                }
                let ticket = prepared.ticket();
                serde_json::to_string(&CandidateStatus {
                    epoch: ticket.epoch,
                    pending: ticket,
                    phase: "candidate",
                })
                .map_err(error)
            }
            BrowserRuntime::Scene(_) => {
                Ok(r#"{"epoch":0,"failure":null,"pending":null,"phase":"active"}"#.to_owned())
            }
        }
    }

    pub fn prepare_transition(&mut self, edge: &str, epoch: u32) -> Result<String, JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions can transition"));
        };
        serde_json::to_string(&session.prepare_transition(edge, epoch).map_err(error)?)
            .map_err(error)
    }

    /// Prepare additive scene membership using the same device admission flow
    /// as a transition. A malformed request never mutates the current session.
    pub fn prepare_layers(&mut self, request_json: &str, epoch: u32) -> Result<String, JsValue> {
        let request = engine_model::parse_unique_json(request_json, 65536).map_err(error)?;
        let request: engine_features::SceneLayerRequest =
            serde_json::from_value(request).map_err(error)?;
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions own additive scenes"));
        };
        serde_json::to_string(&session.prepare_layers(request, epoch).map_err(error)?)
            .map_err(error)
    }

    pub fn take_prepared(&mut self, epoch: u32) -> Result<WasmSimulation, JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions own prepared scenes"));
        };
        let prepared = session.take_prepared(epoch).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::Prepared(Box::new(prepared)),
            scene_json: std::sync::Arc::from(""),
            seed: self.seed,
            editor_mode: false,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        })
    }

    pub fn activate_prepared(&mut self, candidate: WasmSimulation) -> Result<(), JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions can activate scenes"));
        };
        let BrowserRuntime::Prepared(prepared) = candidate.runtime else {
            return Err(error("Activation requires a prepared destination"));
        };
        session.activate(*prepared).map_err(error)?;
        self.reset_controller_capture();
        self.snap_presentation();
        Ok(())
    }

    pub fn cancel_transition(&mut self, epoch: u32) -> Result<(), JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions can cancel transitions"));
        };
        session.cancel(epoch).map_err(error)
    }

    pub fn save_game(&self, label: &str) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::Scene(simulation) => {
                serde_json::to_string(&simulation.save_game(label).map_err(error)?).map_err(error)
            }
            BrowserRuntime::World(session) => {
                serde_json::to_string(&session.save_game(label).map_err(error)?).map_err(error)
            }
            BrowserRuntime::Prepared(_) => {
                Err(error("A prepared scene cannot be saved independently"))
            }
        }
    }
    /// Independently validate a saved candidate against this owner's immutable
    /// application/source without rebuilding the initial scene or running startup.
    /// The caller still must admit assets/rendering before replacing the live owner.
    pub fn saved_candidate(&self, json: &str) -> Result<WasmSimulation, JsValue> {
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Save import is limited to 8 MiB"));
        }
        if self.editor_mode {
            return Err(error("An editor preview cannot load a saved candidate"));
        }
        let runtime = match &self.runtime {
            BrowserRuntime::Scene(simulation) => BrowserRuntime::Scene(Box::new(
                simulation
                    .saved_candidate(serde_json::from_str(json).map_err(error)?)
                    .map_err(error)?,
            )),
            BrowserRuntime::World(session) => BrowserRuntime::World(Box::new(
                session
                    .saved_candidate(serde_json::from_str(json).map_err(error)?)
                    .map_err(error)?,
            )),
            BrowserRuntime::Prepared(_) => return Err(error("A prepared scene is read-only")),
        };
        let mut candidate = Self {
            runtime,
            scene_json: std::sync::Arc::clone(&self.scene_json),
            seed: self.seed,
            editor_mode: false,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        };
        candidate.profiler.enabled = self.profiler.enabled;
        candidate.presentation.set_enabled(
            self.presentation.enabled(),
            candidate.runtime.simulation().engine(),
        );
        Ok(candidate)
    }

    pub fn load_game(&mut self, json: &str) -> Result<(), JsValue> {
        self.require_local_authority()?;
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Save import is limited to 8 MiB"));
        }
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => simulation
                .load_game(serde_json::from_str(json).map_err(error)?)
                .map_err(error),
            BrowserRuntime::World(session) => session
                .load_game(serde_json::from_str(json).map_err(error)?)
                .map_err(error),
            BrowserRuntime::Prepared(_) => Err(error("A prepared scene is read-only")),
        }?;
        self.reset_controller_capture();
        self.snap_presentation();
        Ok(())
    }

    /// Explicit registered pause authority; absent for legacy applications.
    pub fn player_controls_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation().engine().player_controls()).map_err(error)
    }

    /// Steady-state boolean pause check without JSON serialization across Wasm→JS.
    pub fn is_player_paused(&self) -> bool {
        self.simulation()
            .engine()
            .player_controls()
            .is_some_and(|controls| controls.paused)
    }

    pub fn has_input_contexts(&self) -> bool {
        self.simulation().engine().world().has_input_contexts()
    }

    /// Opt-in independent domains request neutral samples during gameplay pause.
    pub fn needs_paused_steps(&self) -> bool {
        self.require_local_authority().is_ok() && self.simulation().engine().needs_paused_steps()
    }

    pub fn set_player_paused(&mut self, paused: bool) -> Result<(), JsValue> {
        self.require_local_authority()?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => simulation
                .engine_mut()
                .set_player_paused(paused)
                .map_err(error)?,
            BrowserRuntime::World(session) => session.set_player_paused(paused).map_err(error)?,
            BrowserRuntime::Prepared(_) => return Err(error("A prepared scene is read-only")),
        }
        self.snap_presentation();
        Ok(())
    }

    /// Stop at a transition boundary; the browser must admit the candidate before
    /// consuming further ticks. Asset completion never runs simulation systems.
    pub fn action_step(&mut self, ticks: u32, input_json: &str) -> Result<(), JsValue> {
        self.require_local_authority()?;
        if ticks > 3600 {
            return Err(error("A browser step is limited to 3,600 ticks."));
        }
        if input_json.len() > 64 * 1024 {
            return Err(error("Actions exceed 64 KiB"));
        }
        let mut input: engine_core::InputState = serde_json::from_str(input_json).map_err(error)?;
        input.validate().map_err(error)?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => {
                if simulation
                    .engine()
                    .tick()
                    .checked_add(ticks as u64)
                    .is_none_or(|tick| tick > engine_core::MAX_TICK)
                {
                    return Err(error("Advance exceeds tick limits"));
                }
                for step in 0..ticks {
                    let step_input = if step + 1 == ticks {
                        std::mem::take(&mut input)
                    } else {
                        input.clone()
                    };
                    let result = if self.profiler.enabled {
                        let (result, report) = simulation
                            .engine_mut()
                            .step_profiled(step_input, &mut profile::now_ms);
                        self.profiler.tick(report);
                        result
                    } else {
                        simulation.engine_mut().step(step_input)
                    };
                    if let Err(message) = result {
                        self.presentation.clear();
                        return Err(error(message));
                    }
                    if step + 1 < ticks {
                        input.messages.clear();
                    }
                    self.presentation.observe(simulation.engine());
                }
                Ok(())
            }
            BrowserRuntime::World(session) => {
                for step in 0..ticks {
                    if session.status().phase != SessionPhase::Active {
                        break;
                    }
                    let step_input = if step + 1 == ticks {
                        std::mem::take(&mut input)
                    } else {
                        input.clone()
                    };
                    let result = if self.profiler.enabled {
                        let (result, report) =
                            session.step_profiled(step_input, &mut profile::now_ms);
                        self.profiler.session(report);
                        result
                    } else {
                        session.step(step_input)
                    };
                    if let Err(message) = result {
                        self.presentation.clear();
                        return Err(error(message));
                    }
                    if step + 1 < ticks {
                        input.messages.clear();
                    }
                    self.presentation.observe(session.active().engine());
                }
                Ok(())
            }
            BrowserRuntime::Prepared(_) => Err(error("A prepared scene is read-only")),
        }
    }

    /// Agent callers can distinguish requested ticks from ticks admitted before
    /// a transition boundary. This does not automatically activate destinations.
    pub fn action_step_report(&mut self, ticks: u32, input_json: &str) -> Result<String, JsValue> {
        let before = match &self.runtime {
            BrowserRuntime::World(session) => session.session_tick(),
            _ => self.simulation().engine().tick(),
        };
        self.action_step(ticks, input_json)?;
        let after = match &self.runtime {
            BrowserRuntime::World(session) => session.session_tick(),
            _ => self.simulation().engine().tick(),
        };
        let status_json = self.session_status_json()?;
        Ok(format!(
            r#"{{"consumed_ticks":{},"requested_ticks":{},"session_status":{}}}"#,
            after - before,
            ticks,
            status_json
        ))
    }

    /// Legacy compatibility input remains single-scene only; worlds use named actions.
    pub fn step(&mut self, ticks: u32, input_json: &str) -> Result<(), JsValue> {
        self.require_local_authority()?;
        if ticks > 3600 {
            return Err(error("A browser step is limited to 3,600 ticks."));
        }
        let input: InputFrame = serde_json::from_str(input_json).map_err(error)?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => {
                if !self.presentation.enabled() && !self.profiler.enabled {
                    return simulation.advance(ticks, input).map_err(error);
                }
                if simulation
                    .engine()
                    .tick()
                    .checked_add(ticks as u64)
                    .is_none_or(|tick| tick > engine_core::MAX_TICK)
                {
                    return Err(error("Advance exceeds tick limits"));
                }
                simulation.advance(0, input).map_err(error)?;
                for _ in 0..ticks {
                    let result = if self.profiler.enabled {
                        let (result, report) =
                            simulation.step_profiled(input, &mut profile::now_ms);
                        self.profiler.tick(report);
                        result
                    } else {
                        simulation.step(input)
                    };
                    if let Err(message) = result {
                        self.presentation.clear();
                        return Err(error(message));
                    }
                    self.presentation.observe(simulation.engine());
                }
                Ok(())
            }
            _ => Err(error("World sessions require named action_step inputs")),
        }
    }

    pub fn snapshot_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation().try_snapshot().map_err(error)?).map_err(error)
    }

    pub fn checkpoint_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(_) => self.save_game("checkpoint"),
            BrowserRuntime::Scene(simulation) => {
                serde_json::to_string(&simulation.try_checkpoint().map_err(error)?).map_err(error)
            }
            BrowserRuntime::Prepared(_) => Err(error(
                "A prepared scene cannot be checkpointed independently",
            )),
        }
    }

    pub fn restore_checkpoint(&mut self, json: &str) -> Result<(), JsValue> {
        self.require_local_authority()?;
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Checkpoint import is limited to 8 MiB."));
        }
        if self.is_world() {
            return self.load_game(json);
        }
        let checkpoint: Checkpoint = serde_json::from_str(json).map_err(error)?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => simulation.restore(checkpoint).map_err(error),
            _ => Err(error("A prepared scene is read-only")),
        }?;
        self.reset_controller_capture();
        self.snap_presentation();
        Ok(())
    }

    pub fn load_scene(&mut self, json: &str) -> Result<(), JsValue> {
        self.require_local_authority()?;
        if matches!(self.runtime, BrowserRuntime::Prepared(_)) {
            return Err(error("A prepared scene is read-only"));
        }
        let mut candidate = Self::construct(json, self.seed, self.editor_mode)?;
        candidate.set_validation_policy(self.simulation().engine().validation_policy())?;
        self.runtime = candidate;
        self.scene_json = std::sync::Arc::from(json);
        self.reset_controller_capture();
        self.snap_presentation();
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), JsValue> {
        self.require_local_authority()?;
        if matches!(self.runtime, BrowserRuntime::Prepared(_)) {
            return Err(error("A prepared scene is read-only"));
        }
        let mut candidate = Self::construct(&self.scene_json, self.seed, self.editor_mode)?;
        candidate.set_validation_policy(self.simulation().engine().validation_policy())?;
        self.runtime = candidate;
        self.reset_controller_capture();
        self.snap_presentation();
        Ok(())
    }

    pub fn scene_json(&self) -> String {
        self.scene_json.as_ref().to_owned()
    }
}

/// A generated application's Wasm start function calls this after installing its factory.
/// Referencing the runtime also retains the public binding module when linked as an rlib.
pub fn link_application() {
    initialize();
    std::hint::black_box(WasmSimulation::new as fn(&str, u32) -> Result<WasmSimulation, JsValue>);
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::ValidationPolicy;

    fn sample_scene_json() -> String {
        serde_json::json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000001",
            "label": "Policy Test",
            "entities": {}
        })
        .to_string()
    }

    #[test]
    fn wasm_scene_runtime_applies_build_validation_policy_and_preserves_across_save() {
        let scene_json = sample_scene_json();
        assert!(
            WasmSimulation::new(&scene_json, 1)
                .unwrap()
                .uses_full_validation()
        );
        let mut runtime = WasmSimulation::player(&scene_json, 1).ok().unwrap();
        assert_eq!(
            runtime.simulation().engine().validation_policy(),
            ValidationPolicy::for_build()
        );

        let checkpoint_json = runtime.checkpoint_json().ok().unwrap();
        runtime.restore_checkpoint(&checkpoint_json).unwrap();
        assert_eq!(
            runtime.simulation().engine().validation_policy(),
            ValidationPolicy::for_build()
        );
        let restored = WasmSimulation::from_checkpoint(&scene_json, &checkpoint_json)
            .ok()
            .unwrap();
        assert_eq!(
            restored.simulation().engine().validation_policy(),
            ValidationPolicy::Full
        );

        let periodic = ValidationPolicy::Periodic { every: 300 };
        if let BrowserRuntime::Scene(simulation) = &mut runtime.runtime {
            simulation
                .engine_mut()
                .set_validation_policy(periodic)
                .unwrap();
        }
        let save_json = runtime.save_game("slot-1").ok().unwrap();
        let candidate = runtime.saved_candidate(&save_json).ok().unwrap();
        assert_eq!(
            candidate.simulation().engine().validation_policy(),
            periodic
        );

        let editor = WasmSimulation::editor(&scene_json, 1).ok().unwrap();
        assert_eq!(
            editor.simulation().engine().validation_policy(),
            ValidationPolicy::Full
        );
    }

    fn progress_builder() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.register_progress(engine_core::progress::ProgressContract::new::<u32>(
            "games.policy.fixture",
            1,
            serde_json::json!({"score":"integer"}),
            |_| Ok(()),
            |_| Ok(1),
            |_| Ok(Default::default()),
        )?)?;
        Ok(builder)
    }

    #[test]
    fn standalone_world_policy_survives_recovery_progress_and_reset_while_replay_is_full() {
        engine_runtime::install_application(progress_builder).unwrap();
        let source = include_str!("../../../scripts/fixtures/resource-loading.json");
        assert!(
            WasmSimulation::new(source, 1)
                .unwrap()
                .uses_full_validation()
        );
        let mut runtime = WasmSimulation::player(source, 1).unwrap();
        assert_eq!(
            runtime.simulation().engine().validation_policy(),
            ValidationPolicy::for_build()
        );
        let policy = ValidationPolicy::Periodic { every: 7 };
        runtime.runtime.set_validation_policy(policy).unwrap();
        let check = |sim: &WasmSimulation| {
            assert_eq!(sim.simulation().engine().validation_policy(), policy)
        };
        let save = runtime.checkpoint_json().unwrap();
        let plan = runtime.chunk_page_plan_json().unwrap();
        let pages = runtime.chunk_pages_candidate(&plan, "{}").unwrap();
        check(&pages);
        runtime.activate_chunk_pages(pages).unwrap();
        check(&runtime);
        assert!(
            WasmSimulation::from_session_save(source, &save)
                .unwrap()
                .uses_full_validation()
        );
        let epoch = |sim: &WasmSimulation| {
            let status: serde_json::Value =
                serde_json::from_str(&sim.session_status_json().unwrap()).unwrap();
            status["epoch"].as_u64().unwrap() as u32
        };
        runtime
            .prepare_transition("be000000-0000-4000-8000-000000000005", epoch(&runtime))
            .unwrap();
        let pending = runtime.take_prepared(epoch(&runtime)).unwrap();
        check(&pending);
        runtime.activate_prepared(pending).unwrap();
        check(&runtime);
        check(&runtime.saved_candidate(&save).unwrap());
        runtime.restore_checkpoint(&save).unwrap();
        check(&runtime);
        let progress = runtime.save_progress("autosave").unwrap();
        let preview: serde_json::Value =
            serde_json::from_str(&runtime.prepare_progress(&progress).unwrap()).unwrap();
        check(
            &runtime
                .progress_candidate(&progress, preview["preparation_hash"].as_str().unwrap())
                .unwrap(),
        );
        runtime.reset().unwrap();
        check(&runtime);
        runtime.load_scene(source).unwrap();
        check(&runtime);
    }

    #[test]
    fn invalid_periodic_player_world_rejects_exact_and_progress_capture_before_serialization() {
        engine_runtime::install_application(|| {
            let mut builder = progress_builder()?;
            builder.add_restore_validator(|world| {
                if world.tick() == 1 {
                    return Err("invalid browser world".into());
                }
                Ok(())
            });
            Ok(builder)
        })
        .unwrap();
        let source = include_str!("../../../scripts/fixtures/resource-loading.json");
        let mut player = WasmSimulation::player(source, 1).unwrap();
        let policy = ValidationPolicy::Periodic { every: 300 };
        player.runtime.set_validation_policy(policy).unwrap();
        let valid = player.checkpoint_json().unwrap();
        player.save_progress("auto").unwrap();
        player.action_step(1, r#"{"actions":{}}"#).unwrap();
        // Native tests can inspect the binding's Rust errors before conversion to JsValue.
        let BrowserRuntime::World(world) = &player.runtime else {
            panic!("expected world owner")
        };
        assert_eq!(
            world.active().engine().validation_receipt().partial_steps,
            1
        );
        for label in ["resume", "checkpoint", "manual"] {
            let error = world.save_game(label).unwrap_err();
            assert_eq!(error.code, "session_checkpoint");
            assert!(error.message.contains("invalid browser world"));
        }
        assert_eq!(
            world.capture_progress("auto").unwrap_err().code,
            "progress_world_invalid"
        );
        player.restore_checkpoint(&valid).unwrap();
        assert_eq!(player.simulation().engine().validation_policy(), policy);
        assert_eq!(player.checkpoint_json().unwrap(), valid);
    }

    #[test]
    fn frame_json_hints_and_shared_scene_json_preserve_exact_output() {
        let scene_json = sample_scene_json();
        let runtime = WasmSimulation::new(&scene_json, 7).ok().unwrap();
        assert_eq!(runtime.scene_json(), scene_json);

        // First call populates capacity hints; second call must produce bit-identical JSON.
        let host1 = runtime.host_state_json().ok().unwrap();
        let host2 = runtime.host_state_json().ok().unwrap();
        assert_eq!(host1, host2);
        assert!(runtime.json_hints.host_state.get() >= 256);

        let game1 = runtime.game_host_state_json().ok().unwrap();
        let game2 = runtime.game_host_state_json().ok().unwrap();
        assert_eq!(game1, game2);

        let player1 = runtime.player_host_state_json().ok().unwrap();
        let player2 = runtime.player_host_state_json().ok().unwrap();
        assert_eq!(player1, player2);

        let state1 = runtime.state_json().ok().unwrap();
        let state2 = runtime.state_json().ok().unwrap();
        assert_eq!(state1, state2);
        assert!(runtime.json_hints.state.get() >= 256);

        let particles1 = runtime.particles_state_json().ok().unwrap();
        let particles2 = runtime.particles_state_json().ok().unwrap();
        assert_eq!(particles1, particles2);

        // Candidate creation shares scene_json via Arc<str> without copying bytes.
        let save_json = runtime.save_game("slot-arc").ok().unwrap();
        let candidate = runtime.saved_candidate(&save_json).ok().unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &runtime.scene_json,
            &candidate.scene_json
        ));
        assert_eq!(candidate.scene_json(), scene_json);
    }

    #[test]
    fn decode_rig_clips_v2_json_matches_rust_decoder_and_rejects_corrupt_bytes() {
        use engine_features::rig::{
            RIG_CLIPS_FORMAT, RIG_CLIPS_VERSION, RigClip, RigClipsAsset, RigCompressConfig,
            decode_rig_clips_v2, encode_rig_clips_v2,
        };
        use engine_features::{AnimationMarker, AnimationProperty, JointTrack, Keyframe};
        use std::collections::BTreeMap;

        let asset = RigClipsAsset {
            format: RIG_CLIPS_FORMAT.into(),
            version: RIG_CLIPS_VERSION,
            clips: BTreeMap::from([
                (
                    "long_idle".into(),
                    RigClip {
                        duration_ticks: 70_000,
                        looped: false,
                        markers: vec![AnimationMarker {
                            name: "bell".into(),
                            tick: 68_000,
                        }],
                        tracks: vec![
                            JointTrack {
                                joint: "hips".into(),
                                property: AnimationProperty::Translation,
                                keys: vec![
                                    Keyframe {
                                        tick: 0,
                                        value: vec![0.0, 1.0, 0.0],
                                    },
                                    Keyframe {
                                        tick: 66_000,
                                        value: vec![1.5, 1.0, -0.75],
                                    },
                                    Keyframe {
                                        tick: 70_000,
                                        value: vec![0.0, 1.0, 0.0],
                                    },
                                ],
                            },
                            JointTrack {
                                joint: "hips".into(),
                                property: AnimationProperty::Rotation,
                                keys: vec![Keyframe {
                                    tick: 0,
                                    value: vec![0.5, 0.5, 0.5, 0.5],
                                }],
                            },
                        ],
                    },
                ),
                (
                    "walk".into(),
                    RigClip {
                        duration_ticks: 60,
                        looped: true,
                        markers: vec![
                            AnimationMarker {
                                name: "step_l".into(),
                                tick: 15,
                            },
                            AnimationMarker {
                                name: "step_r".into(),
                                tick: 45,
                            },
                        ],
                        tracks: vec![
                            JointTrack {
                                joint: "hips".into(),
                                property: AnimationProperty::Translation,
                                keys: vec![
                                    Keyframe {
                                        tick: 0,
                                        value: vec![0.0, 1.0, 0.0],
                                    },
                                    Keyframe {
                                        tick: 30,
                                        value: vec![0.5, 1.25, -0.5],
                                    },
                                    Keyframe {
                                        tick: 60,
                                        value: vec![0.0, 1.0, 0.0],
                                    },
                                ],
                            },
                            JointTrack {
                                joint: "spine".into(),
                                property: AnimationProperty::Rotation,
                                keys: vec![
                                    Keyframe {
                                        tick: 0,
                                        value: vec![0.0, 0.0, 0.0, 1.0],
                                    },
                                    Keyframe {
                                        tick: 20,
                                        value: vec![0.8, 0.2, -0.3, 0.47958314],
                                    },
                                    Keyframe {
                                        tick: 40,
                                        value: vec![-0.1, -0.85, 0.25, 0.45276925],
                                    },
                                    Keyframe {
                                        tick: 60,
                                        value: vec![0.1, 0.2, 0.9, 0.37416574],
                                    },
                                ],
                            },
                            JointTrack {
                                joint: "head".into(),
                                property: AnimationProperty::Scale,
                                keys: vec![Keyframe {
                                    tick: 0,
                                    value: vec![1.0, 1.0, 1.0],
                                }],
                            },
                            JointTrack {
                                joint: "arm_l".into(),
                                property: AnimationProperty::Scale,
                                keys: vec![
                                    Keyframe {
                                        tick: 0,
                                        value: vec![1.0, 1.0, 1.0],
                                    },
                                    Keyframe {
                                        tick: 60,
                                        value: vec![1.5, 1.0, 0.75],
                                    },
                                ],
                            },
                        ],
                    },
                ),
            ]),
        };
        let bytes = encode_rig_clips_v2(&asset, RigCompressConfig::default()).unwrap();
        let json_str = decode_rig_clips_v2_json_inner(&bytes).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        // Pinned fixture shared with `scripts/host/check-rig-clips-krig2-host.mjs` for
        // byte-for-byte Rust <-> JS KRIG2 decoder parity.
        assert_eq!(
            hex,
            "4b524947320200000200430000000900050061726d5f6c040062656c6c04006865616404006869707309006c6f6e675f69646c6505007370696e650600737465705f6c0600737465705f72040077616c6b0400701101000001000100a00901000200030000020300000000000000d001010070110100000000000000803f000040bf0000c03f000000000000403f00000000ffffffff0000000000000000ffff030001010100000000b581da3f6d08003c00000001020006000f0007002d000400030000000300000000001e003c00000000000000803f000000bf0000003f0000803e0000003f00000000ffffffffffff000000000000ffff05000100040000000000140028003c00fffffe7fff3f6448b149666b3124bf520517322433a4dc6102000201010000000000803f0000803f0000803f000002000200000000003c000000803f0000803f0000403f0000003f000000000000803e00000000ffffffff00000000"
        );
        let parsed: RigClipsAsset = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed, decode_rig_clips_v2(&bytes).unwrap());
        assert_eq!(parsed.format, "engine-rig-clips");
        assert_eq!(parsed.version, 2);
        assert!(decode_rig_clips_v2_json_inner(b"KRIG2bad").is_err());
        assert!(decode_rig_clips_v2_json_inner(b"{}").is_err());
    }
}
