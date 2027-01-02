use super::{
    AsyncSimDriver, AsyncSimStats, CoopCameraController, DesktopHostStats, DesktopPerfSettings,
    DesktopPipelineCache, DesktopVisualInterpolator, ExtractedFrameBuffer, HotReloadStats,
    InterpolationConfig, Options, PageLoader, PipelinedFrameChannel, PlayerRuntime,
    PresentModeOption, SceneHotReloader, TraceMode, WindowMode, compute_alpha,
    count_events_at_tick, data_dir, dispatch_desktop_host_requests,
    hot_reload::write_hot_reload_hud_line, resources::Resources, sprite_batch_texture_ids,
    ui_upload::DesktopUiUpload,
};
use crate::{
    Result, SaveStore, VerifiedPackage,
    native_audio::{NativeAudio, PreparedAudio},
    native_gamepad::ControllerUi,
    native_input::NativeInput,
    native_ui::{NativeUi, PixelFit},
};
use engine_core::Engine;
use engine_render::SceneRenderer;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tao::{
    event::{DeviceEvent, ElementState, Event, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::{Fullscreen, Window, WindowBuilder},
};

pub(crate) mod gpu_ui;
mod host_loop;
#[path = "../window_hud.rs"]
mod hud;
#[path = "../window_inspector.rs"]
pub(crate) mod inspector;
mod player_controls;
mod player_resources;
#[path = "../window_script.rs"]
mod script;
#[cfg(test)]
use super::hot_reload::format_hot_reload_hud_line;
use host_loop::*;
#[cfg(test)]
use hud::{
    FrameTimePercentiles, PERF_HISTORY_LEN, PERF_SPARKLINE_GREEN, PERF_SPARKLINE_LEN,
    PERF_SPARKLINE_RED, PERF_SPARKLINE_REF_LINE, PERF_SPARKLINE_YELLOW, format_async_sim_hud_line,
    format_coop_hud_line, format_gpu_frame_stats_hud_line, format_gpu_timing_hud_line,
    format_tick_timing_hud_line, format_udp_coop_hud_lines, present_mode_short_tag,
    stamp_perf_overlay,
};
use hud::{PerfHudStats, PerfOverlay, PreparedPerfHud, frame_time_stats_json};
#[cfg(test)]
use player_controls::select_drs_frame_time_ms;
#[cfg(test)]
use script::parse_script_bytes;
use script::{
    Operation, TraceEntryInput, build_trace_entry, measured_json_size, read_script, write_report,
};
const FIXED_DT: f64 = 1. / engine_core::TICK_HZ as f64;
// A square at this logical size fits the overlay's 32 MiB budget. Physical
// framebuffer dimensions remain independent, including Retina/HiDPI displays.
const MAX_LOGICAL_WINDOW_SIDE: u32 = 2896;
const MAX_TRACE_BYTES: usize = 32 * 1024 * 1024;

// Tao's positive Y means away/up; DOM and UI scroll offsets increase downwards.
// Normalize before both UI routing and gameplay mapping, once per event.
fn logical_wheel(delta: MouseScrollDelta, scale: f64) -> [f32; 2] {
    let value = match delta {
        MouseScrollDelta::LineDelta(x, y) => [x * 24., -y * 24.],
        MouseScrollDelta::PixelDelta(point) => {
            [(point.x / scale) as f32, (-point.y / scale) as f32]
        }
        _ => [0.; 2],
    };
    value.map(|v| {
        if v.is_finite() {
            v.clamp(-10000., 10000.)
        } else {
            0.
        }
    })
}

fn accepts_window_event(scripted: bool, event: &WindowEvent<'_>) -> bool {
    // A proof tape exclusively owns gameplay input. Ambient typing or pointer
    // movement must not alter it; real window lifecycle and presentation remain
    // authoritative even during scripted acceptance.
    !scripted
        || !matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::ReceivedImeText(..)
                | WindowEvent::CursorMoved { .. }
                | WindowEvent::CursorLeft { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
        )
}

#[derive(Debug, PartialEq, Eq)]
enum EscapePriority {
    CancelAdmission,
    Resume,
    Ui,
}

fn escape_priority(down: bool, repeat: bool, pending: bool, paused: bool) -> EscapePriority {
    if down && !repeat {
        if pending {
            return EscapePriority::CancelAdmission;
        }
        if paused {
            return EscapePriority::Resume;
        }
    }
    EscapePriority::Ui
}

/// Whether this tick's input should carry [`HOST_FULLSCREEN_EVENT`](super::HOST_FULLSCREEN_EVENT)
/// for a fullscreen window. Input contexts mute a held action after a focus loss or pause until it
/// is released, which a window state never is, so it is left out for one sample then.
fn reports_fullscreen(world: &engine_core::EngineWorld) -> bool {
    world.has_action(super::HOST_FULLSCREEN_EVENT)
        && !world.action_awaits_release(super::HOST_FULLSCREEN_EVENT)
}

fn scene_binds_escape(world: &engine_core::EngineWorld) -> bool {
    world.iter::<engine_features::InputMap>().any(|(_, map)| {
        map.bindings.iter().any(|binding| {
            matches!(
                binding,
                engine_features::input::InputBinding::Keyboard { code, .. }
                    if code == "Escape"
            )
        })
    })
}

/// Computes an O(1) cache key for `NativeUi::steady_cache` and `UiLayoutCache` that stays
/// stable across unchanged simulation ticks while invalidating immediately on any UI
/// component write, structural/topology change, world swap, game/UI resource write, or write
/// to any `engine.*` resource explicitly bound by a UI element/text/progress component.
#[derive(Default)]
pub(super) struct UiWorldKeyTracker {
    /// Cached `(world_instance_id, world_swap_epoch, ui_component_epoch)` for `bound_engine_resources`.
    bound_key: Option<(u64, u64, u64)>,
    /// Deduplicated sorted `engine.*` (non-`engine.ui*`) resource names explicitly bound by UI.
    bound_engine_resources: Vec<String>,
}

impl UiWorldKeyTracker {
    fn refresh_bound_engine_resources(&mut self, world: &engine_core::EngineWorld) {
        let key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.ui_component_epoch(),
        );
        if self.bound_key == Some(key) {
            return;
        }
        self.bound_engine_resources.clear();
        let mut push_if_engine_non_ui = |name: &str| {
            if name.starts_with("engine.") && !name.starts_with("engine.ui") {
                self.bound_engine_resources.push(name.to_owned());
            }
        };
        if world.has_component_type::<engine_features::UiElement>() {
            for (_, element) in world.iter::<engine_features::UiElement>() {
                if let Some(binding) = &element.binding {
                    push_if_engine_non_ui(&binding.resource);
                }
            }
        }
        if world.has_component_type::<engine_features::UiText>() {
            for (_, text) in world.iter::<engine_features::UiText>() {
                for span in &text.spans {
                    if let Some(binding) = &span.binding {
                        push_if_engine_non_ui(&binding.resource);
                    }
                }
            }
        }
        if world.has_component_type::<engine_features::UiProgress>() {
            for (_, progress) in world.iter::<engine_features::UiProgress>() {
                if let Some(binding) = &progress.binding {
                    push_if_engine_non_ui(&binding.resource);
                }
            }
        }
        if self.bound_engine_resources.len() > 1 {
            self.bound_engine_resources.sort_unstable();
            self.bound_engine_resources.dedup();
        }
        self.bound_key = Some(key);
    }

    pub(super) fn compute(
        &mut self,
        engine: &Engine,
        runtime_ui_generation: u64,
        coop_snaps: u64,
    ) -> u64 {
        let world = engine.world();
        self.refresh_bound_engine_resources(world);
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for word in [
            runtime_ui_generation,
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.ui_mutation_epoch(),
            coop_snaps,
        ] {
            h = (h ^ word).wrapping_mul(0x1000_0000_01b3);
        }
        for resource_name in &self.bound_engine_resources {
            let ver = world.resource_version_by_name(resource_name).unwrap_or(0);
            h = (h ^ ver).wrapping_mul(0x1000_0000_01b3);
        }
        for byte in engine
            .scene_revision()
            .as_bytes()
            .iter()
            .chain(world.scene_id().as_bytes())
        {
            h = (h ^ u64::from(*byte)).wrapping_mul(0x1000_0000_01b3);
        }
        h
    }
}

fn native_wgpu_instance() -> wgpu::Instance {
    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    #[cfg(target_os = "windows")]
    {
        // Prefer DX12 for Windows native windows: Windows Vulkan swapchains can hit
        // VK_ERROR_DEVICE_LOST during windowed presentation on AMD GPUs. WGPU_BACKEND
        // still overrides this via with_env() when explicitly set.
        descriptor.backends = wgpu::Backends::DX12;
    }
    wgpu::Instance::new(descriptor.with_env())
}

fn requested_present_mode(option: PresentModeOption) -> Option<wgpu::PresentMode> {
    match option {
        PresentModeOption::Fifo => Some(wgpu::PresentMode::Fifo),
        PresentModeOption::Mailbox => Some(wgpu::PresentMode::Mailbox),
        PresentModeOption::Immediate => Some(wgpu::PresentMode::Immediate),
        PresentModeOption::Auto => None,
    }
}

fn present_mode_label(mode: wgpu::PresentMode) -> &'static str {
    match mode {
        wgpu::PresentMode::Fifo => "fifo",
        wgpu::PresentMode::FifoRelaxed => "fifo_relaxed",
        wgpu::PresentMode::Mailbox => "mailbox",
        wgpu::PresentMode::Immediate => "immediate",
        wgpu::PresentMode::AutoVsync => "auto_vsync",
        wgpu::PresentMode::AutoNoVsync => "auto_no_vsync",
    }
}

struct PreparedDevices {
    ui: NativeUi,
    audio: PreparedAudio,
}

enum CameraPlacement {
    Preserve,
    FrameScene,
}

use crate::native_capture::world_ui_projections;

/// Reusable presentation extraction cache for particles and trails keyed by world revision.
/// Retaining this struct across frames reuses `ParticleExtractionScratch` scheduling state,
/// `Vec<ParticleRenderInstance>` (including inner `String` capacities), and
/// `Vec<TrailRenderStrip>` (including inner `emitter`/`texture`/`points` capacities) with
/// zero steady-state heap reallocations.
#[derive(Default)]
pub(super) struct ParticleTrailCache {
    world_key: Option<u64>,
    particle_scratch: engine_features::ParticleExtractionScratch,
    particles: Vec<engine_features::ParticleRenderInstance>,
    trails: Vec<engine_features::TrailRenderStrip>,
}

impl ParticleTrailCache {
    fn extract_into_buffers(&mut self, world: &engine_core::EngineWorld) -> Result<()> {
        if world.has_component_type::<engine_features::ParticleEmitter>() {
            engine_features::extract_particles_with_scratch(
                world,
                &mut self.particle_scratch,
                &mut self.particles,
            )?;
        } else {
            self.particles.clear();
        }
        if world.has_component_type::<engine_features::TrailEmitter>()
            || world.has_component_type::<engine_features::TrailState>()
            || world.has_component_type::<engine_features::ParticleEmitter>()
        {
            engine_features::extract_trails_into(world, &mut self.trails)?;
        } else {
            self.trails.clear();
        }
        Ok(())
    }

    /// Extract particles and trails into the retained buffers without caching a `world_key`,
    /// so candidate admission/rejection always leaves the active loop ready to re-sync while
    /// reusing allocated buffer capacity.
    pub(super) fn extract_uncached(&mut self, world: &engine_core::EngineWorld) -> Result<()> {
        self.world_key = None;
        self.extract_into_buffers(world)
    }

    pub(super) fn sync(&mut self, world: &engine_core::EngineWorld, world_key: u64) -> Result<()> {
        if self.world_key == Some(world_key) {
            return Ok(());
        }
        self.world_key = None;
        self.extract_into_buffers(world)?;
        self.world_key = Some(world_key);
        Ok(())
    }

    pub(super) fn clear_retaining_capacity(&mut self) {
        self.world_key = None;
        self.particles.clear();
        self.trails.clear();
    }

    pub(super) fn particles(&self) -> &[engine_features::ParticleRenderInstance] {
        &self.particles
    }

    pub(super) fn trails(&self) -> &[engine_features::TrailRenderStrip] {
        &self.trails
    }
}

struct PrepareDevicesConfig {
    size: [u32; 2],
    device: engine_features::UiLayoutDevice,
    paused: bool,
}

fn prepare_devices(
    renderer: &mut SceneRenderer,
    audio: &NativeAudio,
    images: &crate::native_ui::NativeUiImages,
    engine: &Engine,
    config: PrepareDevicesConfig,
    particle_trail_cache: &mut ParticleTrailCache,
) -> Result<PreparedDevices> {
    let PrepareDevicesConfig {
        size,
        device,
        paused,
    } = config;
    NativeUi::validate(engine.world())?;
    NativeInput::validate(engine.world())?;
    let prepared_audio = audio.prepare(engine.world(), FIXED_DT, paused)?;
    let missing: Vec<String> =
        serde_json::from_str(&renderer.missing_assets(engine.presentation_ref()))
            .map_err(|error| error.to_string())?;
    let mut texture_ids = engine_features::particle_texture_ids(engine.world());
    texture_ids.extend(engine_features::trail_texture_ids(engine.world()));
    texture_ids.extend(engine_features::ui_texture_ids(engine.world()));
    texture_ids.extend(sprite_batch_texture_ids(engine));
    let textures: Vec<String> =
        serde_json::from_str(&renderer.missing_textures(engine.presentation_ref(), texture_ids))
            .map_err(|error| error.to_string())?;
    if !missing.is_empty() || !textures.is_empty() {
        return Err(format!(
            "Unadmitted native assets: {missing:?}, textures {textures:?}"
        ));
    }
    renderer.validate_particle_mesh_assets(&engine_features::particle_mesh_ids(engine.world()))?;
    let mut ui = NativeUi::new();
    ui.set_device(Some(device.clone()));
    let previous_camera = renderer.camera_json();
    renderer.set_scene_camera(
        engine.presentation_ref(),
        engine_features::follow_camera_view(engine.world())?,
    );
    let projected = world_ui_projections(renderer, engine, None);
    renderer.set_camera(&previous_camera)?;
    let projections = projected?;
    let frame =
        ui.render_with_projected_images(engine.world(), size[0], size[1], images, &projections)?;
    pollster::block_on(renderer.prepare_scene_render_pipeline(engine.presentation_ref())?)?;

    // A failed manual load must not leave the active game's device camera aimed
    // at the rejected scene. The caller repaints its retained UI on rejection.
    let previous_camera = renderer.camera_json();
    let drawing = (|| {
        renderer.set_ui_views(frame.layout.view_surfaces(device.scale)?)?;
        let overlay = frame.surface_overlay(device.surface);
        renderer.set_ui_overlay_nearest(frame.bitmap_text || overlay.oversized);
        renderer.set_ui_overlay(overlay.size[0], overlay.size[1], &overlay.rgba)?;
        renderer.set_scene_camera(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())?,
        );
        renderer.set_presentation_tick(engine.tick(), 0.)?;
        renderer.set_presentation_time(
            (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32,
        )?;
        if let Some(batches) = engine.sprite_batches() {
            renderer.set_sprite_batches(batches.clone())?;
        } else {
            renderer.clear_sprite_batches();
        }
        particle_trail_cache.extract_uncached(engine.world())?;
        renderer.draw_entities_with_trails(
            engine.presentation_ref(),
            particle_trail_cache.particles(),
            particle_trail_cache.trails(),
        )
    })();
    renderer.set_camera(&previous_camera)?;
    drawing?;
    Ok(PreparedDevices {
        ui,
        audio: prepared_audio,
    })
}

enum PendingAdmission {
    World(Box<engine_runtime::session::PreparedScene>),
    Load(PlayerRuntime, bool),
    HotReload(PlayerRuntime),
    Active,
    Pages {
        candidate: Option<PlayerRuntime>,
        guard: String,
    },
}

struct PendingRecord {
    operation: Value,
    trace_override: Option<TraceMode>,
    paths: Vec<String>,
}

/// Wraps `SceneRenderer` so `recover_renderer` can drop the lost swapchain surface
/// before creating a replacement on platforms whose HWND permits only one swapchain
/// (Windows DXGI/DX12), while keeping fallible exit reporting panic-free if recovery fails.
struct RendererSlot(Option<SceneRenderer>);

impl RendererSlot {
    fn new(renderer: SceneRenderer) -> Self {
        Self(Some(renderer))
    }
    fn as_ref(&self) -> Option<&SceneRenderer> {
        self.0.as_ref()
    }
    fn take(&mut self) -> Option<SceneRenderer> {
        self.0.take()
    }
    fn replace(&mut self, renderer: SceneRenderer) {
        self.0 = Some(renderer);
    }
}

impl std::ops::Deref for RendererSlot {
    type Target = SceneRenderer;
    fn deref(&self) -> &Self::Target {
        self.0
            .as_ref()
            .expect("active renderer is present during normal window operations")
    }
}

impl std::ops::DerefMut for RendererSlot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
            .as_mut()
            .expect("active renderer is present during normal window operations")
    }
}

pub(super) type DesktopPerfConfig = DesktopPerfSettings;
type PipelineReadyKey = (u64, u64, u64, u64, [u32; 2]);
type SceneCameraKey = (PipelineReadyKey, Option<engine_features::FollowCameraView>);

/// Wraps `PlayerRuntime` so opt-in `--async-sim` mode can hand ownership of the single-scene
/// `Engine` to `"kiln-sim-worker"` and reclaim it cleanly on Save/Load/Recovery/Shutdown.
struct RuntimeSlot(Option<PlayerRuntime>);

impl RuntimeSlot {
    fn new(runtime: PlayerRuntime) -> Self {
        Self(Some(runtime))
    }
    fn as_ref(&self) -> Option<&PlayerRuntime> {
        self.0.as_ref()
    }
    fn take(&mut self) -> Option<PlayerRuntime> {
        self.0.take()
    }
    fn replace(&mut self, runtime: PlayerRuntime) {
        self.0 = Some(runtime);
    }
}

impl std::ops::Deref for RuntimeSlot {
    type Target = PlayerRuntime;
    fn deref(&self) -> &Self::Target {
        self.0
            .as_ref()
            .expect("active synchronous PlayerRuntime is present")
    }
}

impl std::ops::DerefMut for RuntimeSlot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
            .as_mut()
            .expect("active synchronous PlayerRuntime is present")
    }
}

/// Active background simulation session owned by `Player` when `--async-sim` is active.
pub(super) struct AsyncSimSession {
    pub(super) driver: AsyncSimDriver,
    pub(super) active_frame: Option<ExtractedFrameBuffer>,
    pub(super) input_maps: Vec<engine_features::InputMap>,
    pub(super) has_input_contexts: bool,
    pub(super) scene_binds_escape: bool,
    pub(super) pointer_lock_authored: bool,
    pub(super) has_player_controls: bool,
    pub(super) paused: bool,
}

impl AsyncSimSession {
    pub(super) fn spawn(engine: Engine) -> Result<Self> {
        let input_maps: Vec<engine_features::InputMap> = engine
            .world()
            .query::<engine_features::InputMap>()
            .iter()
            .filter_map(|id| engine.world().get::<engine_features::InputMap>(id).cloned())
            .collect();
        let has_input_contexts = engine.world().has_input_contexts();
        let scene_binds_escape = scene_binds_escape(engine.world());
        let pointer_lock_authored = input_maps.iter().any(|map| map.pointer_lock);
        let has_player_controls = engine.player_controls().is_some();
        let paused = engine.player_controls().is_some_and(|c| c.paused);

        let mut initial_frame = ExtractedFrameBuffer::new();
        let mut particle_scratch = engine_features::ParticleExtractionScratch::default();
        let tick = engine.tick().saturating_sub(1);
        let alpha = if engine.tick() == 0 { 0.0 } else { 1.0 };
        let presentation_time = (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32;
        initial_frame.extract_from_world(
            engine.presentation_ref(),
            engine.world(),
            &mut particle_scratch,
            tick,
            alpha,
            presentation_time,
            0,
        )?;
        initial_frame.sprite_batches = engine.sprite_batches().cloned().map(Arc::new);

        let driver = AsyncSimDriver::new(engine)?;
        if paused {
            driver.set_paused(true);
        }
        Ok(Self {
            driver,
            active_frame: Some(initial_frame),
            input_maps,
            has_input_contexts,
            scene_binds_escape,
            pointer_lock_authored,
            has_player_controls,
            paused,
        })
    }

    /// Consume the newest published frame from `"kiln-sim-worker"`, recycling the previously
    /// held frame back into [`AsyncSimDriver`]'s bounded triple-buffer pool.
    pub(super) fn consume_latest_frame(&mut self) -> Option<&ExtractedFrameBuffer> {
        if let Some(next_frame) = self.driver.try_take_frame()
            && let Some(prev) = self.active_frame.replace(next_frame)
        {
            self.driver.recycle_frame(prev);
        }
        self.active_frame.as_ref()
    }

    pub(super) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.driver.set_paused(paused);
    }

    pub(super) fn shutdown(mut self) -> (AsyncSimStats, Result<Engine>) {
        if let Some(frame) = self.active_frame.take() {
            self.driver.recycle_frame(frame);
        }
        let stats = self.driver.stats();
        let engine = self.driver.shutdown();
        (stats, engine)
    }
}

/// Pure eligibility predicate determining whether `--async-sim` should activate for the
/// current window session without conflicting with sync-only lockstep/scripted modes.
pub(super) fn should_activate_async_sim(
    requested: bool,
    is_scene_runtime: bool,
    is_scripted: bool,
    is_hot_reload: bool,
    needs_chunk_pages: bool,
) -> bool {
    requested && is_scene_runtime && !is_scripted && !is_hot_reload && !needs_chunk_pages
}

/// Structured telemetry JSON reported under `desktop_perf["async_sim"]`.
pub(super) fn async_sim_telemetry_json(enabled: bool, active: bool, stats: AsyncSimStats) -> Value {
    json!({
        "enabled": enabled,
        "active": active,
        "steps_completed": stats.ticks_stepped,
        "frames_published": stats.frames_published,
        "frames_dropped": stats.dropped_stale_frames,
    })
}

pub(super) fn apply_desktop_perf_config(renderer: &mut SceneRenderer, perf: DesktopPerfConfig) {
    renderer.set_depth_prepass_enabled(perf.depth_prepass);
    renderer.set_hi_z_occlusion_enabled(perf.hi_z_occlusion && renderer.gpu_culling_supported());
    renderer.set_tiled_lighting_enabled(
        perf.tiled_lighting && renderer.tiled_lighting_stats().supported,
    );
    if perf.dynamic_resolution {
        renderer.set_dynamic_resolution(engine_render::DynamicResolutionConfig {
            enabled: true,
            ..Default::default()
        });
    }
}

struct Player {
    resources: Resources,
    pages: PageLoader,
    page_suspended: bool,
    pending: Option<PendingAdmission>,
    pending_record: Option<PendingRecord>,
    runtime: RuntimeSlot,
    async_sim: Option<AsyncSimSession>,
    async_sim_was_active: bool,
    async_sim_retired_stats: AsyncSimStats,
    async_sim_overlay_rgba: Vec<u8>,
    coop_camera: CoopCameraController,
    interpolator: DesktopVisualInterpolator,
    presentation_alpha: f32,
    renderer: RendererSlot,
    pipeline_cache: DesktopPipelineCache,
    desktop_perf: DesktopPerfConfig,
    window: Arc<Window>,
    present_mode: PresentModeOption,
    game_owns_escape_flag: bool,
    perf_overlay: PerfOverlay,
    perf_hud: PreparedPerfHud,
    perf_hud_quads: Vec<engine_desktop_ui::GpuUiQuad>,
    perf_overlay_scratch: Vec<u8>,
    inspector: inspector::LiveInspector,
    inspector_quads: Vec<engine_desktop_ui::GpuUiQuad>,
    inspector_overlay_size: [u32; 2],
    runtime_ui_generation: u64,
    ui_world_key: UiWorldKeyTracker,
    particle_trail_cache: ParticleTrailCache,
    pipelined_frames: PipelinedFrameChannel,
    last_validated_input_key: Option<(u64, u64, u64, u64, u64)>,
    last_ui_views_key: Option<([u8; 32], u32)>,
    last_retained_sync_key: Option<(u64, u64, u64)>,
    last_pipeline_ready_key: Option<PipelineReadyKey>,
    last_scene_camera_key: Option<SceneCameraKey>,
    surface_size: [u32; 2],
    device_recoveries: u8,
    recovery_clock_reset: bool,
    audio: NativeAudio,
    ui: NativeUi,
    ui_upload: DesktopUiUpload,
    gpu_ui: Option<gpu_ui::GpuUiRenderer>,
    gpu_ui_active: bool,
    input: NativeInput,
    gamepads: crate::native_gamepad::NativeGamepads,
    controller_ui: crate::native_gamepad::ControllerUi,
    scripted_gamepads: engine_features::ControllerSlots,
    scripted_connections: [Option<engine_features::ControllerConnection>; 8],
    store: SaveStore,
    app_id: String,
    size: [u32; 2],
    pointer: [f32; 2],
    pointer_seen: bool,
    pointer_motion_origin: Option<[f32; 2]>,
    pointer_locked: bool,
    scale: f64,
    shift: [bool; 2],
    alt: [bool; 2],
    focused: bool,
    visible: bool,
    surface_available: bool,
    // The pixel receipt feeding the UI grid device facts. The renderer has a fit only
    // after a frame was drawn with the current pipeline and surface, so it is read
    // again after the first drawn frame following creation, a resize, a scene swap, a
    // pipeline prepare or a renderer replacement, not every frame.
    pixel_fit: Option<PixelFit>,
    pixel_fit_stale: bool,
    // A scripted resize's pinned render surface (physical pixels); window resizes keep it.
    pinned_surface: Option<[u32; 2]>,
    // Factories may omit kernel player controls. Like the standalone browser,
    // those applications pause the host loop without adding save authority.
    host_paused: bool,
    trace: Vec<Value>,
    trace_mode: TraceMode,
    trace_paths: Vec<String>,
    capture_trace: bool,
    strict_trace: bool,
    trace_bytes: usize,
    trace_truncated: bool,
    physical_keys: u64,
    physical_clicks: u64,
    rejected_save_controls: u64,
    last_save_error: Option<String>,
    host_requests: DesktopHostStats,
    hot_reloader: Option<SceneHotReloader>,
}

/// Device facts for grid scenes: the render surface (the window's, or a scripted pinned
/// one) and scale, and the cached pixel receipt (`Player::pixel_fit`), never parsed per
/// frame.
fn ui_device(
    window: &Window,
    pinned: Option<[u32; 2]>,
    fit: Option<PixelFit>,
) -> engine_features::UiLayoutDevice {
    PixelFit::device(
        fit,
        window_surface(window, pinned),
        window.scale_factor() as f32,
    )
}

/// The render surface in physical pixels: a scripted pinned surface, else the window's.
fn window_surface(window: &Window, pinned: Option<[u32; 2]>) -> [u32; 2] {
    pinned.unwrap_or_else(|| {
        let size = window.inner_size();
        [size.width.max(1), size.height.max(1)]
    })
}

/// Whether a draw refreshes a stale pixel receipt. The renderer returns `Ok` without
/// drawing when the surface is outdated, timed out or occluded, and records the
/// active pipeline the receipt reads only on a drawn frame, so the fit is re-read
/// only once `frame_count` advanced. A skipped draw keeps the flag for the next one.
fn pixel_fit_refresh_due(stale: bool, ok: bool, frames_before: u32, frames_after: u32) -> bool {
    stale && ok && frames_after != frames_before
}

/// The renderer's current pixel receipt. It has a fit only after a frame was drawn
/// with the current pipeline and surface.
fn renderer_pixel_fit(renderer: &SceneRenderer) -> Option<PixelFit> {
    PixelFit::from_capabilities(&serde_json::from_str(&renderer.capabilities_json()).ok()?)
}

fn logical_size(width: u32, height: u32, scale: f64) -> Result<[u32; 2]> {
    if !scale.is_finite() || scale <= 0. {
        return Err("Invalid native display scale".into());
    }
    Ok([
        (f64::from(width) / scale).round().max(1.) as u32,
        (f64::from(height) / scale).round().max(1.) as u32,
    ])
}

pub(super) fn run(
    mut package: VerifiedPackage,
    mut runtime: PlayerRuntime,
    mut options: Options,
) -> Result<()> {
    if let Some(coop_config) = options.coop.take() {
        runtime = runtime.into_coop(coop_config)?;
    }
    if let Some(udp_config) = options.udp_coop.take() {
        runtime = runtime.into_udp_coop(udp_config)?;
    }
    if let Some(assets_dir) = options.hot_reload_assets.take() {
        package.set_hot_reload_assets(assets_dir)?;
    }
    let hot_reloader = match options.hot_reload.take() {
        Some(config) => {
            if !matches!(runtime, PlayerRuntime::Scene(_)) {
                return Err(
                    "Live scene hot-reload requires a single scene package (not World or Co-op)"
                        .into(),
                );
            }
            if let Some(assets_dir) = &config.hot_reload_assets {
                package.set_hot_reload_assets(assets_dir.clone())?;
            }
            Some(SceneHotReloader::new(config)?)
        }
        None => None,
    };
    let config = package.config.clone();
    let mut pages = PageLoader::new(package.clone())?;
    if engine_features::needs_chunk_pages(runtime.engine().world())? {
        let plan = engine_features::chunk_page_plan(runtime.engine())?;
        pages.select(&plan)?;
        loop {
            pages.poll()?;
            if let Some(delivery) = pages.delivery(&plan)? {
                runtime = runtime.chunk_page_candidate(&plan, &delivery)?;
                pages.cancel();
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let save_root = options
        .data_dir
        .clone()
        .unwrap_or(data_dir(&config.app_id)?);
    let store = SaveStore::open(&save_root, &config.app_id)?;
    let parsed_script = read_script(options.script.as_deref())?;
    let trace_mode = options
        .trace_mode
        .or_else(|| parsed_script.as_ref().map(|script| script.trace))
        .unwrap_or(TraceMode::Full);
    let trace_paths = parsed_script
        .as_ref()
        .map(|script| script.paths.clone())
        .unwrap_or_default();
    let script = parsed_script.map(|script| script.operations);
    let event_loop = EventLoop::new();
    let title = config.app_name.clone();
    let title_paused = runtime.paused();
    let initial_game_owns_escape =
        options.game_owns_escape || scene_binds_escape(runtime.engine().world());
    let mut builder = WindowBuilder::new()
        .with_title(window_title_for_controls(
            &title,
            title_paused,
            initial_game_owns_escape,
            None,
        ))
        .with_inner_size(tao::dpi::LogicalSize::new(
            config.width.min(MAX_LOGICAL_WINDOW_SIDE),
            config.height.min(MAX_LOGICAL_WINDOW_SIDE),
        ))
        .with_min_inner_size(tao::dpi::LogicalSize::new(1, 1));
    match options.window_mode {
        WindowMode::Windowed => {
            builder = builder.with_max_inner_size(tao::dpi::LogicalSize::new(
                MAX_LOGICAL_WINDOW_SIDE,
                MAX_LOGICAL_WINDOW_SIDE,
            ));
        }
        WindowMode::Fullscreen => {
            builder = builder.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        WindowMode::Borderless => {
            builder =
                builder
                    .with_decorations(false)
                    .with_max_inner_size(tao::dpi::LogicalSize::new(
                        MAX_LOGICAL_WINDOW_SIDE,
                        MAX_LOGICAL_WINDOW_SIDE,
                    ));
        }
    }
    let window = Arc::new(
        builder
            .build(&event_loop)
            .map_err(|error| error.to_string())?,
    );
    let surface_size = window.inner_size();
    let scale = window.scale_factor();
    let size = logical_size(surface_size.width, surface_size.height, scale)?;
    let instance = native_wgpu_instance();
    let surface = instance
        .create_surface(window.clone())
        .map_err(|error| error.to_string())?;
    let desktop_perf = DesktopPerfConfig::from_options(&options);
    let mut pipeline_cache = DesktopPipelineCache::new_default();
    let mut renderer = pollster::block_on(SceneRenderer::create_native_with_pipeline_cache(
        instance,
        surface,
        [surface_size.width.max(1), surface_size.height.max(1)],
        |device, info| pipeline_cache.attach_for_renderer(device, info),
    ))?;
    if let Some(limits) = package.config.limits {
        renderer.set_resource_limits(limits)?;
    }
    renderer.set_present_mode(requested_present_mode(options.present_mode));
    apply_desktop_perf_config(&mut renderer, desktop_perf);
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_logical_size([size[0] as f32, size[1] as f32])?;
    let mut audio = NativeAudio::open()?;
    let mut resources = Resources::new(package)?;
    resources.own_engine("active", runtime.engine(), &renderer)?;
    resources.own_initial_audio("active", runtime.engine())?;
    let mut startup_spins = 0u32;
    loop {
        resources.poll(&mut renderer, &mut audio)?;
        if resources.ready("active")? {
            break;
        }
        if startup_spins < 8 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_micros(200));
        }
        startup_spins = startup_spins.saturating_add(1);
    }
    renderer.frame_scene(
        runtime.engine().presentation_ref(),
        engine_features::follow_camera_view(runtime.engine().world())?,
    );
    let initial_pixel_fit = renderer_pixel_fit(&renderer);
    let mut particle_trail_cache = ParticleTrailCache::default();
    let devices = prepare_devices(
        &mut renderer,
        &audio,
        &resources.ui_images,
        runtime.engine(),
        PrepareDevicesConfig {
            size,
            device: ui_device(&window, None, initial_pixel_fit),
            paused: runtime.paused(),
        },
        &mut particle_trail_cache,
    )?;
    let capture_trace = script.is_some() || options.report.is_some();
    let strict_trace = script.is_some();
    let fixed_step_only = options.fixed_step_only || script.is_some();
    let coop_camera = CoopCameraController::new(options.coop_camera.unwrap_or_default())?;
    let gpu_ui = Some(gpu_ui::GpuUiRenderer::for_renderer(&renderer));
    let mut player = Player {
        resources,
        pages,
        page_suspended: false,
        pending: None,
        pending_record: None,
        runtime: RuntimeSlot::new(runtime),
        async_sim: None,
        async_sim_was_active: false,
        async_sim_retired_stats: AsyncSimStats::default(),
        async_sim_overlay_rgba: Vec::new(),
        coop_camera,
        interpolator: DesktopVisualInterpolator::new(InterpolationConfig {
            fixed_step_only,
            ..Default::default()
        }),
        presentation_alpha: 1.,
        renderer: RendererSlot::new(renderer),
        pipeline_cache,
        desktop_perf,
        window: window.clone(),
        present_mode: options.present_mode,
        game_owns_escape_flag: options.game_owns_escape,
        perf_overlay: PerfOverlay {
            enabled: options.fps_overlay,
            ..Default::default()
        },
        perf_hud: PreparedPerfHud::default(),
        perf_hud_quads: Vec::new(),
        perf_overlay_scratch: Vec::new(),
        inspector: inspector::LiveInspector::default(),
        inspector_quads: Vec::new(),
        inspector_overlay_size: size,
        runtime_ui_generation: 0,
        ui_world_key: UiWorldKeyTracker::default(),
        particle_trail_cache,
        pipelined_frames: PipelinedFrameChannel::new_synchronous(),
        last_validated_input_key: None,
        last_ui_views_key: None,
        last_retained_sync_key: None,
        last_pipeline_ready_key: None,
        last_scene_camera_key: None,
        surface_size: window_surface(&window, None),
        device_recoveries: 0,
        recovery_clock_reset: false,
        audio,
        ui: NativeUi::new(),
        ui_upload: DesktopUiUpload::default(),
        gpu_ui,
        gpu_ui_active: false,
        input: NativeInput::default(),
        gamepads: crate::native_gamepad::NativeGamepads::new()?,
        controller_ui: Default::default(),
        scripted_gamepads: Default::default(),
        scripted_connections: [None; 8],
        store,
        app_id: config.app_id,
        size,
        pointer: [0.; 2],
        pointer_seen: false,
        pointer_motion_origin: None,
        pointer_locked: false,
        scale,
        shift: [false; 2],
        alt: [false; 2],
        focused: true,
        visible: true,
        surface_available: true,
        pixel_fit: initial_pixel_fit,
        pixel_fit_stale: true,
        pinned_surface: None,
        host_paused: false,
        trace: Vec::new(),
        trace_mode,
        trace_paths,
        capture_trace,
        strict_trace,
        trace_bytes: 0,
        trace_truncated: false,
        physical_keys: 0,
        physical_clicks: 0,
        rejected_save_controls: 0,
        last_save_error: None,
        host_requests: DesktopHostStats::default(),
        hot_reloader,
    };
    if let Some(preferences) = player.store.input_preferences()? {
        player
            .input
            .rebind(player.runtime.engine().world(), preferences)?;
    }
    player.accept_devices(devices, CameraPlacement::Preserve)?;
    player.draw()?;
    player.warm_resources()?;
    player.activate_async_sim_if_eligible(script.is_some())?;
    let now = Instant::now();
    let mut host = HostLoop {
        player,
        options,
        title,
        title_paused,
        title_error: None,
        script,
        script_index: 0,
        completed_at: None,
        // Let initial OS focus/scale events settle before injecting observations.
        // The real event loop and renderer keep running during this warmup.
        next_script: now + Duration::from_millis(250),
        last: now,
        start: now,
        accumulator: Duration::ZERO,
        frames: 0,
        max_backlog_seconds: 0.,
        cursor_grabbed: false,
        pointer_lock_acquisitions: 0,
        pointer_lock_releases: 0,
        focus_scratch: FocusScratch::default(),
    };
    event_loop.run(move |event, _, control| {
        let outcome = match event {
            Event::WindowEvent { event, .. } => host.window_event(event, &window),
            Event::MainEventsCleared => host.advance(&window),
            Event::DeviceEvent {
                event: DeviceEvent::MouseMotion { delta, .. },
                ..
            } if host.script.is_none() => host
                .relative_motion([delta.0 as f32, delta.1 as f32])
                .map(|_| false),
            _ => Ok(false),
        }
        .and_then(|finished| {
            host.sync_pointer_lock(&window)?;
            Ok(finished)
        });
        host.refresh_title(&window);
        match outcome {
            Ok(false) => {
                *control = desktop_control_flow(
                    host.player.visible,
                    host.player.paused(),
                    host.player.is_coop(),
                    host.script.is_some(),
                    Instant::now(),
                );
            }
            Ok(true) => *control = ControlFlow::ExitWithCode(host.finish(None)),
            Err(error) => *control = ControlFlow::ExitWithCode(host.finish(Some(error))),
        }
    })
}

/// Adaptive native desktop event-loop pacing:
/// - Active visible gameplay (or visible co-op): `ControlFlow::Poll` (zero OS sleep;
///   `Fifo` paces cleanly on GPU vsync at 60/120/144/240 Hz while `Mailbox`/`Immediate`
///   deliver low-latency frames).
/// - Scripted acceptance harnesses: 8 ms timer preserves deterministic script timing.
/// - Visible paused single-player: 16 ms (~60 Hz responsive UI with low CPU).
/// - Hidden/minimized co-op: 8 ms keeps network sessions responsive.
/// - Hidden/minimized single-player: 50 ms minimizes idle CPU usage.
pub(super) fn desktop_control_flow(
    visible: bool,
    paused: bool,
    coop: bool,
    scripted: bool,
    now: Instant,
) -> ControlFlow {
    if scripted {
        ControlFlow::WaitUntil(now + Duration::from_millis(8))
    } else if visible && (!paused || coop) {
        ControlFlow::Poll
    } else if visible {
        ControlFlow::WaitUntil(now + Duration::from_millis(16))
    } else if coop {
        ControlFlow::WaitUntil(now + Duration::from_millis(8))
    } else {
        ControlFlow::WaitUntil(now + Duration::from_millis(50))
    }
}

#[cfg(test)]
#[path = "../window_tests.rs"]
mod tests;
