use super::{
    DesktopHostStats, HotReloadStats, Options, PageLoader, PlayerRuntime, PresentModeOption,
    SceneHotReloader, TraceMode, WindowMode, count_events_at_tick, data_dir,
    dispatch_desktop_host_requests, hot_reload::format_hot_reload_hud_line, resources::Resources,
    sprite_batch_texture_ids, ui_upload::DesktopUiUpload,
};
use crate::{
    Result, SaveStore, VerifiedPackage,
    native_audio::{NativeAudio, PreparedAudio},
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

fn scene_binds_escape(world: &engine_core::EngineWorld) -> bool {
    world.query::<engine_features::InputMap>().iter().any(|id| {
        world
            .get::<engine_features::InputMap>(id)
            .is_some_and(|map| {
                map.bindings.iter().any(|binding| {
                    matches!(
                        binding,
                        engine_features::input::InputBinding::Keyboard { code, .. }
                            if code == "Escape"
                    )
                })
            })
    })
}

fn native_wgpu_instance() -> wgpu::Instance {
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

const PERF_HISTORY_LEN: usize = 60;
const PERF_SPARKLINE_MAX_MS: f32 = 50.0;
const PERF_SPARKLINE_GREEN: [u8; 4] = [72, 224, 120, 255];
const PERF_SPARKLINE_YELLOW: [u8; 4] = [245, 205, 65, 255];
const PERF_SPARKLINE_RED: [u8; 4] = [240, 82, 82, 255];
const PERF_SPARKLINE_REF_LINE: [u8; 4] = [70, 140, 175, 220];

/// Host-only performance overlay telemetry. Never enters simulation state or checkpoints.
struct PerfOverlay {
    enabled: bool,
    last_draw: Option<Instant>,
    frame_ms: f64,
    tick_ms: f64,
    history_ms: [f32; PERF_HISTORY_LEN],
    history_head: usize,
    history_len: usize,
}

impl Default for PerfOverlay {
    fn default() -> Self {
        Self {
            enabled: false,
            last_draw: None,
            frame_ms: 0.0,
            tick_ms: 0.0,
            history_ms: [0.0; PERF_HISTORY_LEN],
            history_head: 0,
            history_len: 0,
        }
    }
}

impl PerfOverlay {
    fn toggle(&mut self) {
        self.enabled = !self.enabled;
        self.last_draw = None;
    }

    fn record_frame_ms(&mut self, dt_ms: f64) {
        if dt_ms.is_finite() && dt_ms > 0.0 && dt_ms < 5000.0 {
            self.frame_ms = if self.frame_ms == 0.0 {
                dt_ms
            } else {
                self.frame_ms * 0.8 + dt_ms * 0.2
            };
            self.history_ms[self.history_head] = dt_ms as f32;
            self.history_head = (self.history_head + 1) % PERF_HISTORY_LEN;
            self.history_len = (self.history_len + 1).min(PERF_HISTORY_LEN);
        }
    }

    fn observe_frame(&mut self, now: Instant) {
        if !self.enabled {
            self.last_draw = None;
            return;
        }
        if let Some(previous) = self.last_draw {
            let dt_ms = now.duration_since(previous).as_secs_f64() * 1000.0;
            self.record_frame_ms(dt_ms);
        }
        self.last_draw = Some(now);
    }

    fn observe_tick(&mut self, elapsed_ms: f64) {
        if !self.enabled {
            return;
        }
        if elapsed_ms.is_finite() && elapsed_ms >= 0.0 {
            self.tick_ms = if self.tick_ms == 0.0 {
                elapsed_ms
            } else {
                self.tick_ms * 0.8 + elapsed_ms * 0.2
            };
        }
    }

    fn history_samples(&self) -> impl Iterator<Item = f32> + '_ {
        let start = (self.history_head + PERF_HISTORY_LEN - self.history_len) % PERF_HISTORY_LEN;
        (0..self.history_len).map(move |i| self.history_ms[(start + i) % PERF_HISTORY_LEN])
    }

    fn fps(&self) -> f64 {
        if self.frame_ms > 0.0 {
            1000.0 / self.frame_ms
        } else {
            0.0
        }
    }
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Key {
        code: String,
        down: bool,
        #[serde(default)]
        repeat: bool,
    },
    Pointer {
        x: f32,
        y: f32,
    },
    Button {
        down: bool,
    },
    /// Scripted Tao wheel observations: positive Y is away/up, as on the OS path.
    Wheel {
        delta: [f32; 2],
        #[serde(default)]
        lines: bool,
    },
    /// Scripted relative device observations; ignored without captured ownership.
    RelativeMotion {
        delta: [f32; 2],
    },
    /// Lifecycle observation injected by the native acceptance harness.
    Focus {
        focused: bool,
    },
    GamepadClaim {
        slot: u8,
        player: Option<u8>,
    },
    Rebind {
        preferences: engine_features::InputPreferences,
    },
    Gamepad {
        slot: u8,
        connected: bool,
        #[serde(default)]
        buttons: Vec<f32>,
        #[serde(default)]
        axes: Vec<f32>,
    },
    Step {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trace: Option<TraceMode>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
    },
    DeviceLoss,
    Text {
        text: String,
    },
    Travel {
        transition: String,
        #[serde(default)]
        cancel: bool,
    },
    Pause {
        paused: bool,
    },
    Save,
    Load,
    PageCenters {
        tiles: std::collections::BTreeMap<String, [i32; 2]>,
        terrain: std::collections::BTreeMap<String, [i32; 2]>,
        #[serde(default)]
        cancel: bool,
    },
    TerrainEdit {
        entity: String,
        brushes: Vec<engine_model::TerrainBrush>,
    },
    Resize {
        width: u32,
        height: u32,
        /// Pins the render surface to exactly these physical pixels for the rest of
        /// the script, whatever size the OS gives the window. A proof uses it when a
        /// fit-table surface is taller than the display's visible frame; the report's
        /// `window` block records the window's own size next to the surface.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<[u32; 2]>,
    },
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

fn prepare_devices(
    renderer: &mut SceneRenderer,
    audio: &NativeAudio,
    images: &crate::native_ui::NativeUiImages,
    engine: &Engine,
    size: [u32; 2],
    device: engine_features::UiLayoutDevice,
    paused: bool,
) -> Result<PreparedDevices> {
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
        renderer.draw_entities_with_trails(
            engine.presentation_ref(),
            &engine_features::extract_particles(engine.world())?,
            &engine_features::extract_trails(engine.world())?,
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

struct Player {
    resources: Resources,
    pages: PageLoader,
    page_suspended: bool,
    pending: Option<PendingAdmission>,
    pending_record: Option<PendingRecord>,
    runtime: PlayerRuntime,
    presentation: engine_runtime::presentation::PresentationHistory,
    presentation_alpha: f32,
    renderer: RendererSlot,
    window: Arc<Window>,
    present_mode: PresentModeOption,
    game_owns_escape_flag: bool,
    perf_overlay: PerfOverlay,
    perf_overlay_scratch: Vec<u8>,
    runtime_ui_generation: u64,
    device_recoveries: u8,
    recovery_clock_reset: bool,
    audio: NativeAudio,
    ui: NativeUi,
    ui_upload: DesktopUiUpload,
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

impl Player {
    fn paused(&self) -> bool {
        if self.runtime.is_coop() {
            return false;
        }
        self.runtime
            .engine()
            .player_controls()
            .map_or(self.host_paused, |control| control.paused)
    }

    fn audio_paused(&self) -> bool {
        self.paused() || !self.focused || !self.visible || self.pending.is_some()
    }

    fn sync_audio(&mut self) -> Result<()> {
        self.audio
            .sync(self.runtime.engine().world(), FIXED_DT, self.audio_paused())
    }

    fn reset_pointer_device(&mut self) {
        if self.pointer_locked {
            self.pointer_seen = false;
        }
        self.pointer_locked = false;
        self.pointer_motion_origin = None;
        self.input.reset();
        self.input.set_keyboard_captured(self.ui.input_captured());
        self.shift = [false; 2];
        self.alt = [false; 2];
    }

    fn game_owns_escape(&self) -> bool {
        self.game_owns_escape_flag || scene_binds_escape(self.runtime.engine().world())
    }

    fn toggle_fullscreen(&mut self) {
        if self.window.fullscreen().is_some() {
            self.window.set_fullscreen(None);
        } else {
            self.window
                .set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
    }

    fn reset_capture(&mut self) {
        self.gamepads
            .baseline_feedback(self.runtime.engine().world());
        self.controller_ui.reset();
        self.scripted_gamepads.reset();
        self.reset_pointer_device();
        self.ui.cancel_input();
        self.input.set_keyboard_captured(false);
    }

    fn record(&mut self, operation: Value) -> Result<()> {
        self.record_with(PendingRecord {
            operation,
            trace_override: None,
            paths: Vec::new(),
        })
    }

    fn record_with(&mut self, pending: PendingRecord) -> Result<()> {
        if !self.capture_trace || self.trace_truncated {
            return Ok(());
        }
        let mode = pending.trace_override.unwrap_or(self.trace_mode);
        if mode == TraceMode::None {
            return Ok(());
        }
        let active_paths: &[String] = if pending.paths.is_empty() {
            &self.trace_paths
        } else {
            &pending.paths
        };
        let observation = self.runtime.observation()?;
        let entry = build_trace_entry(
            pending.operation,
            self.ui.focused(),
            self.ui.frame_modal(),
            serde_json::to_value(self.ui.stats()).map_err(|e| e.to_string())?,
            serde_json::to_value(self.resources.ledger.status()).map_err(|e| e.to_string())?,
            serde_json::to_value(self.audio.stats()).map_err(|e| e.to_string())?,
            self.runtime.engine().tick(),
            observation,
            mode,
            active_paths,
        )?;
        let remaining = MAX_TRACE_BYTES.saturating_sub(self.trace_bytes);
        let size = measured_json_size(&entry, remaining);
        if self.trace.len() >= 4096 || size.is_err() {
            self.trace_truncated = true;
            // Diagnostic capture is optional during ordinary play. Evidence
            // scripts require the complete tape and therefore fail explicitly.
            if self.strict_trace {
                return Err("Native trace exceeds 4096 operations or 32 MiB".into());
            }
            return Ok(());
        }
        self.trace_bytes += size?;
        self.trace.push(entry);
        Ok(())
    }

    fn refresh_pointer_world(&mut self) -> Result<()> {
        let available = self.pointer_seen
            && self.focused
            && self.visible
            && !self.ui.pointer_captured()
            && self.pointer[0] >= 0.
            && self.pointer[1] >= 0.
            && self.pointer[0] < self.size[0] as f32
            && self.pointer[1] < self.size[1] as f32;
        let point = if available && self.renderer.is_camera_2d() {
            self.renderer
                .screen_to_world_2d(
                    self.pointer[0] / self.size[0] as f32,
                    self.pointer[1] / self.size[1] as f32,
                    0.,
                )
                .ok()
                .and_then(|json| serde_json::from_str::<Vec<f32>>(&json).ok())
                .filter(|point| {
                    point.len() >= 2
                        && point[..2]
                            .iter()
                            .all(|v| v.is_finite() && v.abs() <= 10000.)
                })
                .map(|point| [point[0], point[1]])
        } else {
            None
        };
        // A failed/nonplanar projection explicitly releases the old observation.
        // Recompute even without CursorMoved: the camera can move every tick.
        self.input.pointer_world(point)?;
        let ray = if available {
            self.renderer.pointer_ray(
                self.pointer[0] / self.size[0] as f32,
                self.pointer[1] / self.size[1] as f32,
            )?
        } else {
            None
        };
        self.input.pointer_ray(ray)
    }

    fn step(
        &mut self,
        record: bool,
        trace_override: Option<TraceMode>,
        step_paths: Vec<String>,
    ) -> Result<()> {
        if self.page_suspended {
            return Ok(());
        }
        self.refresh_pointer_world()?;
        let ui = self.ui.take_input(self.runtime.engine().world())?;
        self.input.set_modal_captured(self.ui.modal_active());
        let mut mapped = Some(self.input.sample(
            self.runtime.engine().world(),
            ui,
            self.ui.input_captured(),
        )?);
        let skipped = !self.runtime.is_coop()
            && self.host_paused
            && self.runtime.engine().player_controls().is_none();
        if !skipped {
            let tick_before = self.runtime.engine().tick();
            let pre_tick_events = count_events_at_tick(&self.runtime, tick_before);
            let tick_start = self.perf_overlay.enabled.then(Instant::now);
            let step_input = if record {
                mapped.as_ref().expect("input sampled").clone()
            } else {
                mapped.take().expect("input sampled")
            };
            self.runtime.step(step_input)?;
            if let Some(tick_start) = tick_start {
                self.perf_overlay
                    .observe_tick(tick_start.elapsed().as_secs_f64() * 1000.0);
            }
            dispatch_desktop_host_requests(
                &mut self.runtime,
                &self.store,
                &self.app_id,
                tick_before,
                pre_tick_events,
                &mut self.host_requests,
                self.strict_trace,
            )?;
            self.activate_pending_world()?;
            if !self.runtime.is_coop() {
                self.presentation.observe(self.runtime.engine());
            }
        }
        if self.pending.is_none()
            && engine_features::needs_chunk_pages(self.runtime.engine().world())?
        {
            self.begin_active_pages()?;
        }
        if self.pending.is_none() {
            self.resources
                .own_engine("active", self.runtime.engine(), &self.renderer)?;
            self.resources
                .own_audio(self.runtime.engine(), &self.audio)?;
            self.resources.start(&mut self.renderer, &mut self.audio)?;
            if !self.resources.ready("active")? {
                self.pending = Some(PendingAdmission::Active);
            }
        }
        if record {
            let mut operation =
                json!({"op":"step","input":mapped.take().expect("input retained for record")});
            if skipped {
                operation["host_paused"] = json!(true);
            }
            self.pending_record = Some(PendingRecord {
                operation,
                trace_override,
                paths: step_paths,
            });
        }
        if self.pending.is_none() {
            self.sync_audio()?;
            if let Some(pending_record) = self.pending_record.take() {
                self.record_with(pending_record)?;
            }
        }
        Ok(())
    }

    fn activate_pending_world(&mut self) -> Result<()> {
        let PlayerRuntime::World(world) = &mut self.runtime else {
            return Ok(());
        };
        let Some(ticket) = world.status().pending else {
            return Ok(());
        };
        let candidate = world
            .take_prepared(ticket.epoch)
            .map_err(|error| error.to_string())?;
        self.resources.release("warm");
        if let Err(error) = self
            .resources
            .own_engine("candidate", candidate.simulation().engine(), &self.renderer)
            .and_then(|()| {
                self.resources
                    .own_initial_audio("candidate", candidate.simulation().engine())
            })
        {
            self.resources.release("candidate");
            world
                .cancel(ticket.epoch)
                .map_err(|error| error.to_string())?;
            if self.strict_trace {
                return Err(error);
            }
            return self.reject_save_control(&error);
        }
        self.pending = Some(PendingAdmission::World(Box::new(candidate)));
        self.sync_audio()
    }

    fn cancel_admission(&mut self) -> Result<()> {
        if matches!(self.pending, Some(PendingAdmission::Active)) {
            return Ok(());
        }
        let active_pages = matches!(self.pending, Some(PendingAdmission::Pages { .. }));
        if let Some(PendingAdmission::World(candidate)) = self.pending.take() {
            let PlayerRuntime::World(world) = &mut self.runtime else {
                unreachable!()
            };
            world
                .cancel(candidate.ticket().epoch)
                .map_err(|error| error.to_string())?;
        }
        self.pages.cancel();
        if active_pages {
            self.page_suspended = true;
            self.host_paused = true;
            self.runtime.pause(true)?;
        }
        self.resources.release("candidate");
        self.resources.ledger.trim();
        self.resources
            .reconcile(&mut self.renderer, &mut self.audio, false)?;
        self.reset_capture();
        if let Some(pending_record) = self.pending_record.take() {
            self.record_with(pending_record)?;
        }
        Ok(())
    }

    fn warm_resources(&mut self) -> Result<()> {
        if let PlayerRuntime::World(world) = &self.runtime {
            let plan = world.preload_plan().map_err(|error| error.to_string())?;
            self.resources.own_ids(
                "warm",
                plan.assets.into_iter().map(|asset| asset.id).collect(),
                2,
            )?;
        }
        Ok(())
    }

    fn begin_active_pages(&mut self) -> Result<()> {
        if self.runtime.is_coop() {
            return Err(
                "Local chunk-page admission is disabled during an authoritative co-op session"
                    .into(),
            );
        }
        self.resources.release("warm");
        self.pending = Some(PendingAdmission::Pages {
            candidate: None,
            guard: engine_core::canonical_hash(&self.runtime.observation()?)?,
        });
        self.sync_audio()
    }

    fn advance_pages(&mut self) -> Result<bool> {
        let engine = match self.pending.as_ref() {
            Some(PendingAdmission::World(candidate)) => candidate.simulation().engine(),
            Some(PendingAdmission::Load(candidate, _))
            | Some(PendingAdmission::HotReload(candidate)) => candidate.engine(),
            Some(PendingAdmission::Pages {
                candidate: Some(candidate),
                ..
            }) => candidate.engine(),
            _ => self.runtime.engine(),
        };
        if !engine_features::needs_chunk_pages(engine.world())? {
            return Ok(true);
        }
        let plan = engine_features::chunk_page_plan(engine)?;
        self.pages.select(&plan)?;
        self.pages.poll()?;
        let Some(pages) = self.pages.delivery(&plan)? else {
            return Ok(false);
        };
        match self.pending.as_mut() {
            Some(PendingAdmission::World(candidate)) => {
                **candidate = candidate.chunk_page_candidate(&plan, &pages)?;
                self.resources.own_engine(
                    "candidate",
                    candidate.simulation().engine(),
                    &self.renderer,
                )?;
                self.resources
                    .own_initial_audio("candidate", candidate.simulation().engine())?;
            }
            Some(PendingAdmission::Load(candidate, _))
            | Some(PendingAdmission::HotReload(candidate)) => {
                *candidate = candidate.chunk_page_candidate(&plan, &pages)?;
                self.resources
                    .own_engine("candidate", candidate.engine(), &self.renderer)?;
                self.resources
                    .own_initial_audio("candidate", candidate.engine())?;
            }
            Some(PendingAdmission::Pages { candidate, .. }) => {
                let prepared = self.runtime.chunk_page_candidate(&plan, &pages)?;
                self.resources
                    .own_engine("candidate", prepared.engine(), &self.renderer)?;
                self.resources
                    .own_initial_audio("candidate", prepared.engine())?;
                *candidate = Some(prepared);
            }
            _ => return Err("Page admission has no candidate owner".into()),
        }
        self.pages.cancel(); // The validated candidate now owns its saved page cache.
        self.resources.start(&mut self.renderer, &mut self.audio)?;
        Ok(true)
    }

    fn poll_resources(&mut self) -> Result<()> {
        self.pages.poll()?;
        // Rolling audio windows have their own owner: late segment decoding
        // produces silence/diagnostics without pausing authoritative gameplay.
        self.resources
            .own_audio(self.runtime.engine(), &self.audio)?;
        if let Err(error) = self.resources.poll(&mut self.renderer, &mut self.audio) {
            if matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            ) {
                self.recover_renderer()?;
                return self.poll_resources();
            }
            return Err(error);
        }
        if self.pending.is_none()
            && !self.page_suspended
            && engine_features::needs_chunk_pages(self.runtime.engine().world())?
        {
            self.begin_active_pages()?;
        }
        if self.pending.is_none() {
            return Ok(());
        }
        let page_admission = self.advance_pages();
        if matches!(page_admission, Ok(false)) {
            return Ok(());
        }
        let Some(pending) = self.pending.as_ref() else {
            return Ok(());
        };
        let owner = if matches!(pending, PendingAdmission::Active) {
            "active"
        } else {
            "candidate"
        };
        let admission = page_admission.and_then(|_| self.resources.ready(owner));
        if matches!(admission, Ok(false)) {
            return Ok(());
        }
        let pending = self.pending.take().unwrap();
        let device = ui_device(&self.window, self.pinned_surface, self.pixel_fit);
        let result = admission.and_then(|_| match &pending {
            PendingAdmission::World(candidate) => prepare_devices(
                &mut self.renderer,
                &self.audio,
                &self.resources.ui_images,
                candidate.simulation().engine(),
                self.size,
                device.clone(),
                !self.focused
                    || !self.visible
                    || candidate
                        .simulation()
                        .engine()
                        .player_controls()
                        .is_some_and(|c| c.paused),
            )
            .map(Some),
            PendingAdmission::Load(candidate, _) => prepare_devices(
                &mut self.renderer,
                &self.audio,
                &self.resources.ui_images,
                candidate.engine(),
                self.size,
                device.clone(),
                true,
            )
            .map(Some),
            PendingAdmission::HotReload(candidate) => {
                let paused = self.paused() || !self.focused || !self.visible;
                prepare_devices(
                    &mut self.renderer,
                    &self.audio,
                    &self.resources.ui_images,
                    candidate.engine(),
                    self.size,
                    device.clone(),
                    paused,
                )
                .map(Some)
            }
            PendingAdmission::Pages { candidate, guard } => {
                if *guard != engine_core::canonical_hash(&self.runtime.observation()?)? {
                    return Err("Page candidate belongs to a stale runtime observation".into());
                }
                let paused = self.paused() || !self.focused || !self.visible;
                prepare_devices(
                    &mut self.renderer,
                    &self.audio,
                    &self.resources.ui_images,
                    candidate.as_ref().ok_or("Missing page candidate")?.engine(),
                    self.size,
                    device.clone(),
                    paused,
                )
                .map(Some)
            }
            PendingAdmission::Active => Ok(None),
        });
        if result.is_err()
            && matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            )
        {
            // Keep the original candidate/ticket and its page guard. Device
            // admission is pure; repeating it never runs game startup again.
            self.pending = Some(pending);
            self.recover_renderer()?;
            return self.poll_resources();
        }
        match result {
            Ok(devices) => {
                self.page_suspended = false;
                match pending {
                    PendingAdmission::World(candidate) => {
                        let PlayerRuntime::World(world) = &mut self.runtime else {
                            unreachable!()
                        };
                        world
                            .activate(*candidate)
                            .map_err(|error| error.to_string())?;
                        self.accept_devices(devices.unwrap(), CameraPlacement::FrameScene)?;
                        self.resources.promote()?;
                    }
                    PendingAdmission::Load(candidate, record) => {
                        self.publish_load(candidate, devices.unwrap(), record)?;
                        self.resources.promote()?;
                    }
                    PendingAdmission::HotReload(candidate) => {
                        let camera = if self.runtime.engine().world().scene_id()
                            == candidate.engine().world().scene_id()
                        {
                            CameraPlacement::Preserve
                        } else {
                            CameraPlacement::FrameScene
                        };
                        self.runtime = candidate;
                        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
                        self.accept_devices(devices.unwrap(), camera)?;
                        self.resources.promote()?;
                        self.last_save_error = None;
                        if let Some(reloader) = &mut self.hot_reloader {
                            reloader
                                .record_success(format!("tick {}", self.runtime.engine().tick()));
                        }
                    }
                    PendingAdmission::Pages { candidate, .. } => {
                        self.runtime = candidate.unwrap();
                        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
                        // A page boundary preserves the same game and input
                        // owner. Keep held keys, queued clicks, UI focus and
                        // device voice phase; only the admitted geometry changes.
                        self.audio.commit(devices.unwrap().audio)?;
                        self.resources.promote()?;
                    }
                    PendingAdmission::Active => {
                        self.sync_audio()?;
                    }
                }
                self.resources
                    .reconcile(&mut self.renderer, &mut self.audio, false)?;
                self.warm_resources()?;
            }
            Err(error) => {
                self.pages.cancel();
                if matches!(pending, PendingAdmission::Pages { .. }) {
                    self.page_suspended = true;
                    self.host_paused = true;
                    self.runtime.pause(true)?;
                }
                if let PendingAdmission::World(candidate) = &pending {
                    let PlayerRuntime::World(world) = &mut self.runtime else {
                        unreachable!()
                    };
                    world
                        .cancel(candidate.ticket().epoch)
                        .map_err(|error| error.to_string())?;
                }
                self.resources.release("candidate");
                self.resources.ledger.trim();
                self.resources
                    .reconcile(&mut self.renderer, &mut self.audio, false)?;
                if matches!(pending, PendingAdmission::HotReload(_)) {
                    self.record_hot_reload_failure(&error);
                } else {
                    if self.strict_trace || matches!(pending, PendingAdmission::Active) {
                        return Err(error);
                    }
                    self.reject_save_control(&error)?;
                }
            }
        }
        if let Some(pending_record) = self.pending_record.take() {
            self.record_with(pending_record)?;
        }
        Ok(())
    }

    fn accept_devices(&mut self, devices: PreparedDevices, camera: CameraPlacement) -> Result<()> {
        if !self.runtime.is_coop() {
            self.presentation.set_enabled(true, self.runtime.engine());
            self.presentation.snap(self.runtime.engine());
        }
        self.presentation_alpha = 1.;
        self.ui = devices.ui;
        self.pixel_fit_stale = true;
        self.audio.reset()?;
        self.audio.commit(devices.audio)?;
        self.reset_capture();
        if matches!(camera, CameraPlacement::FrameScene) {
            self.renderer.frame_scene(
                self.runtime.engine().presentation_ref(),
                engine_features::follow_camera_view(self.runtime.engine().world())?,
            );
        }
        Ok(())
    }

    fn control(&mut self, op: &Operation, record: bool) -> Result<()> {
        if self.pending.is_some() {
            return Err("Resource admission is still pending".into());
        }
        match op {
            Operation::PageCenters {
                tiles,
                terrain,
                cancel,
            } => {
                if tiles.len() + terrain.len() > 8 {
                    return Err("Script page-center batch exceeds eight owners".into());
                }
                let PlayerRuntime::Scene(scene) = &mut self.runtime else {
                    return Err("Page-center script requires a scene fixture".into());
                };
                *scene.engine_mut() = scene.engine().edited_candidate(|world| {
                    for (owner, center) in tiles {
                        engine_features::request_chunk_center(world, owner, *center)?;
                    }
                    for (owner, center) in terrain {
                        engine_features::terrain::stream::request_center(world, owner, *center)?;
                    }
                    Ok(())
                })?;
                if engine_features::needs_chunk_pages(self.runtime.engine().world())? {
                    self.begin_active_pages()?;
                }
                if record {
                    self.pending_record = Some(PendingRecord {
                        operation: json!(op),
                        trace_override: None,
                        paths: Vec::new(),
                    });
                }
                if *cancel {
                    if self.pending.is_some() {
                        self.advance_pages()?;
                    }
                    self.cancel_admission()?;
                } else if self.pending.is_none()
                    && let Some(pending_record) = self.pending_record.take()
                {
                    self.record_with(pending_record)?;
                }
            }
            Operation::TerrainEdit { entity, brushes } => {
                let PlayerRuntime::Scene(scene) = &mut self.runtime else {
                    return Err("Terrain-edit script requires a scene fixture".into());
                };
                *scene.engine_mut() = scene.engine().edited_candidate(|world| {
                    let revision = world
                        .get::<engine_core::Terrain>(entity)
                        .ok_or("Missing terrain edit target")?
                        .0
                        .source_hash()?;
                    engine_features::terrain::deform(world, entity, &revision, brushes)?;
                    Ok(())
                })?;
                if record {
                    self.record(json!(op))?;
                }
            }
            Operation::Travel { transition, cancel } => {
                let PlayerRuntime::World(world) = &mut self.runtime else {
                    return Err("Travel requires a world".into());
                };
                world
                    .prepare_transition(transition, world.status().epoch)
                    .map_err(|error| error.to_string())?;
                self.activate_pending_world()?;
                self.resources.start(&mut self.renderer, &mut self.audio)?;
                if *cancel {
                    self.cancel_admission()?;
                }
                if record {
                    let operation = json!({"op":"travel","transition":transition,"cancel":cancel});
                    if *cancel {
                        self.record(operation)?;
                    } else {
                        self.pending_record = Some(PendingRecord {
                            operation,
                            trace_override: None,
                            paths: Vec::new(),
                        });
                    }
                }
            }
            Operation::Pause { paused } => {
                if self.runtime.is_coop() {
                    return Err(
                        "Local pause is disabled during an authoritative co-op session".into(),
                    );
                }
                if !paused {
                    self.page_suspended = false;
                }
                self.runtime.pause(*paused)?;
                if self.runtime.engine().player_controls().is_none() {
                    self.host_paused = *paused;
                } else {
                    self.host_paused = false;
                }
                self.reset_capture();
                self.sync_audio()?;
                if record {
                    self.record(json!({"op":"pause","paused":paused}))?;
                }
            }
            Operation::Save => {
                if self.runtime.is_coop() {
                    return Err(
                        "Offline saves are disabled during an authoritative co-op session".into(),
                    );
                }
                self.reset_capture();
                self.runtime.validate_full()?;
                self.runtime.write_slot(&self.store, &self.app_id)?;
                if record {
                    self.record(json!({"op":"save"}))?;
                }
            }
            Operation::Load => {
                self.prepare_load(record)?;
            }
            _ => return Err("Not a host control".into()),
        }
        Ok(())
    }

    fn prepare_load(&mut self, record: bool) -> Result<()> {
        if self.runtime.is_coop() {
            return Err(
                "Offline save loading is disabled during an authoritative co-op session".into(),
            );
        }
        if self.pending.is_some() {
            return Err("Resource admission is still pending".into());
        }
        let policy = self.runtime.engine().validation_policy();
        let mut candidate = self.runtime.read_slot(&self.store, &self.app_id)?;
        if matches!(candidate, PlayerRuntime::Scene(_)) {
            candidate.set_validation_policy(policy)?;
        }
        candidate.pause(true)?;
        self.resources.release("warm");
        self.resources
            .own_engine("candidate", candidate.engine(), &self.renderer)?;
        if let Err(error) = self
            .resources
            .own_initial_audio("candidate", candidate.engine())
        {
            self.resources.release("candidate");
            return Err(error);
        }
        self.pending = Some(PendingAdmission::Load(candidate, record));
        self.sync_audio()
    }

    fn publish_load(
        &mut self,
        candidate: PlayerRuntime,
        devices: PreparedDevices,
        record: bool,
    ) -> Result<()> {
        if self.runtime.is_coop() {
            return Err(
                "Offline save loading is disabled during an authoritative co-op session".into(),
            );
        }
        // The fallback camera is a host observation, not checkpoint state. Do
        // not fit it to moving/falling bodies when restoring the current scene.
        // Authored and follow cameras remain authoritative on every draw.
        let camera =
            if self.runtime.engine().world().scene_id() == candidate.engine().world().scene_id() {
                CameraPlacement::Preserve
            } else {
                CameraPlacement::FrameScene
            };
        self.runtime = candidate;
        self.runtime_ui_generation = self.runtime_ui_generation.wrapping_add(1);
        self.host_paused = self.runtime.engine().player_controls().is_none();
        self.accept_devices(devices, camera)?;
        if record {
            self.record(json!({"op":"load"}))?;
        }
        Ok(())
    }

    fn record_hot_reload_failure(&mut self, error: &str) {
        let message = if let Some(reloader) = &mut self.hot_reloader {
            reloader.record_failure(error)
        } else {
            error.chars().take(160).collect()
        };
        self.last_save_error = Some(format!("Hot-reload failed: {message}"));
    }

    fn begin_hot_reload(&mut self, scene_result: Result<engine_model::Scene>) -> Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let candidate =
            match scene_result.and_then(|scene| self.runtime.hot_reload_candidate(scene)) {
                Ok(candidate) => candidate,
                Err(error) => {
                    self.record_hot_reload_failure(&error);
                    return Ok(());
                }
            };
        if let Err(error) = self
            .resources
            .own_engine("candidate", candidate.engine(), &self.renderer)
            .and_then(|()| {
                self.resources
                    .own_initial_audio("candidate", candidate.engine())
            })
        {
            self.resources.release("candidate");
            self.record_hot_reload_failure(&error);
            return Ok(());
        }
        self.resources.release("warm");
        self.pending = Some(PendingAdmission::HotReload(candidate));
        self.resources.start(&mut self.renderer, &mut self.audio)?;
        Ok(())
    }

    fn poll_hot_reload(&mut self, now: Instant) -> Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let changed = self
            .hot_reloader
            .as_mut()
            .and_then(|reloader| reloader.poll_if_changed(now));
        if let Some(scene_result) = changed {
            self.begin_hot_reload(scene_result)?;
        }
        Ok(())
    }

    fn trigger_hot_reload(&mut self) -> Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let Some(reloader) = self.hot_reloader.as_mut() else {
            return Ok(());
        };
        let scene_result = reloader.force_read();
        self.begin_hot_reload(scene_result)
    }

    fn key(&mut self, code: &str, down: bool, repeat: bool) -> Result<()> {
        if code == "AltLeft" {
            self.alt[0] = down;
        }
        if code == "AltRight" {
            self.alt[1] = down;
        }
        let alt = self.alt.iter().any(|held| *held);
        if down && !repeat && alt && code == "Enter" && !self.strict_trace {
            self.toggle_fullscreen();
            return Ok(());
        }
        if down && !repeat && code == "F3" && !self.strict_trace {
            self.perf_overlay.toggle();
            return Ok(());
        }
        if down && !repeat && code == "F6" && !self.strict_trace && self.hot_reloader.is_some() {
            return self.trigger_hot_reload();
        }
        let game_owns_escape = self.game_owns_escape();
        if code == "Escape" {
            match escape_priority(down, repeat, self.pending.is_some(), self.paused()) {
                EscapePriority::CancelAdmission => return self.cancel_admission(),
                // Loading pauses the schedule, including modal close callbacks
                // and animations. Resume before UI routing so an open saved
                // modal cannot consume the only native host resume control.
                EscapePriority::Resume => {
                    return self.control(&Operation::Pause { paused: false }, true);
                }
                EscapePriority::Ui => {}
            }
        }
        if code == "ShiftLeft" {
            self.shift[0] = down;
        }
        if code == "ShiftRight" {
            self.shift[1] = down;
        }
        let shift = self.shift.iter().any(|held| *held);
        if code == "Escape" && !game_owns_escape {
            let captured = self.ui.key(code, down, repeat, shift);
            self.input.set_keyboard_captured(self.ui.input_captured());
            if captured {
                return Ok(());
            }
            if down && !repeat {
                self.reset_capture();
            }
        }
        if down && !repeat {
            let control = match code {
                "F5" => Some(Operation::Save),
                "F9" => Some(Operation::Load),
                "Escape" if !game_owns_escape => Some(Operation::Pause {
                    paused: !self.paused(),
                }),
                _ => None,
            };
            if let Some(control) = control {
                return self.control(&control, true);
            }
        }
        let captured = self.ui.key(code, down, repeat, shift);
        self.input.set_keyboard_captured(self.ui.input_captured());
        if !captured || !down {
            self.input.key(code, down, repeat)?;
        }
        Ok(())
    }

    fn manual_key(&mut self, code: &str, down: bool, repeat: bool) -> Result<()> {
        let storage_control = down && !repeat && matches!(code, "F5" | "F9");
        let coop_pause_control = self.runtime.is_coop()
            && down
            && !repeat
            && code == "Escape"
            && !self.game_owns_escape();
        match self.key(code, down, repeat) {
            Ok(()) => {
                if storage_control {
                    self.last_save_error = None;
                }
                Ok(())
            }
            Err(error) if storage_control || coop_pause_control => self.reject_save_control(&error),
            Err(error) => Err(error),
        }
    }

    fn reject_save_control(&mut self, error: &str) -> Result<()> {
        // Invalid/missing saves and filesystem conflicts are user-facing
        // rejections. Keep the active runtime/window and redraw its UI.
        if !matches!(self.pending, Some(PendingAdmission::Active)) {
            self.draw()?;
            self.sync_audio()?;
        }
        let message: String = error
            .chars()
            .filter(|c| !c.is_control())
            .take(180)
            .collect();
        self.rejected_save_controls = self.rejected_save_controls.saturating_add(1);
        self.last_save_error = Some(message);
        eprintln!("Native save control rejected: {error}");
        Ok(())
    }

    fn pointer(&mut self, position: [f32; 2]) -> Result<()> {
        if self.pointer_locked {
            return Ok(());
        }
        if position.iter().any(|value| !value.is_finite()) {
            return Err("Native pointer coordinates must be finite".into());
        }
        let motion_available = self.focused && self.visible && !self.ui.pointer_captured();
        if let Some(previous) = self.pointer_motion_origin.filter(|_| motion_available) {
            self.input
                .motion([position[0] - previous[0], position[1] - previous[1]])?;
        }
        self.pointer_motion_origin = motion_available.then_some(position);
        self.pointer = position;
        self.pointer_seen = true;
        self.ui.pointer_move(position);
        Ok(())
    }

    fn button(&mut self, button: u8, down: bool) -> Result<bool> {
        let captured = if button == 0 {
            self.ui.pointer_button(down)
        } else {
            self.ui.modal_active()
        };
        self.input.set_keyboard_captured(self.ui.input_captured());
        if !captured || !down {
            self.input.mouse_button(button, down)?;
        }
        Ok(captured)
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let was_available = self.surface_available;
        self.surface_available = width > 0 && height > 0;
        if !self.surface_available {
            return Ok(());
        }
        let size = logical_size(width, height, self.scale)?;
        let changed = size != self.size || !was_available;
        self.size = size;
        self.renderer.resize(width, height)?;
        self.renderer
            .set_logical_size([self.size[0] as f32, self.size[1] as f32])?;
        self.ui_upload.invalidate();
        self.pixel_fit_stale = true;
        // Window systems may repeat their initial size after input has begun.
        // Only a real logical viewport change invalidates pointer/key capture.
        if changed {
            self.reset_capture();
        }
        Ok(())
    }

    fn recover_renderer(&mut self) -> Result<()> {
        if self.device_recoveries >= 3 {
            return Err("GPU recovery limit reached (3 losses per launch)".into());
        }
        self.device_recoveries += 1;
        let physical = window_surface(&self.window, self.pinned_surface);
        let camera_json = self.renderer.camera_json();
        // Drop the lost swapchain surface before creating a new one: Windows DXGI
        // permits only one active swapchain per HWND.
        drop(self.renderer.take());
        let instance = native_wgpu_instance();
        let surface = instance
            .create_surface(self.window.clone())
            .map_err(|e| e.to_string())?;
        let mut candidate =
            pollster::block_on(SceneRenderer::create_native(instance, surface, physical))?;
        candidate.set_present_mode(requested_present_mode(self.present_mode));
        candidate.set_grid(false);
        candidate.set_gizmos(false);
        candidate.set_camera(&camera_json)?;
        candidate.set_logical_size([self.size[0] as f32, self.size[1] as f32])?;
        self.resources.reconstruct_gpu(&mut candidate)?;
        pollster::block_on(
            candidate.prepare_scene_render_pipeline(self.runtime.engine().presentation_ref())?,
        )?;
        if !matches!(candidate.status(), engine_render::RenderStatus::Ready) {
            return Err("Replacement GPU was lost during admission".into());
        }
        // No runtime, input, audio, UI capture or save object is replaced.
        self.renderer.replace(candidate);
        self.ui_upload.invalidate();
        self.pixel_fit_stale = true;
        self.recovery_clock_reset = true;
        Ok(())
    }

    fn draw(&mut self) -> Result<()> {
        if matches!(
            self.renderer.status(),
            engine_render::RenderStatus::Lost { .. }
        ) {
            self.recover_renderer()?;
        }
        let engine = self.runtime.engine();
        let presentation = self
            .runtime
            .coop_presentation()
            .unwrap_or(&self.presentation);
        NativeInput::validate(engine.world())?;
        let has_anchors = engine
            .world()
            .has_component_type::<engine_features::UiWorldAnchor>();
        let sample = presentation.sample(engine, self.presentation_alpha, has_anchors)?;
        let camera = presentation.camera(engine, self.presentation_alpha)?;
        self.renderer.set_scene_camera(&sample.entities, camera);
        let projections = if has_anchors {
            world_ui_projections(&self.renderer, engine, sample.matrices.as_ref())?
        } else {
            Default::default()
        };
        let device = ui_device(&self.window, self.pinned_surface, self.pixel_fit);
        self.ui.set_device(Some(device.clone()));
        let ui_world_key = {
            let world = engine.world();
            let status = presentation.status();
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for word in [
                self.runtime_ui_generation,
                engine.tick(),
                status.snaps,
                world.presentation_epoch(),
                world.presentation_reset_epoch(),
            ] {
                h = (h ^ word).wrapping_mul(0x1000_0000_01b3);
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
        };
        let frame = self.ui.render_with_projected_images_cached(
            engine.world(),
            self.size[0],
            self.size[1],
            &self.resources.ui_images,
            &projections,
            ui_world_key,
        )?;
        self.renderer
            .set_ui_views(frame.layout.view_surfaces(self.scale as f32)?)?;
        let overlay = frame.surface_overlay(device.surface);
        self.renderer
            .set_ui_overlay_nearest(frame.bitmap_text || overlay.oversized);
        if self.perf_overlay.enabled {
            self.perf_overlay.observe_frame(Instant::now());
            self.perf_overlay_scratch.clear();
            self.perf_overlay_scratch.extend_from_slice(&overlay.rgba);
            let stats = self.renderer.frame_stats();
            stamp_perf_overlay(
                &mut self.perf_overlay_scratch,
                overlay.size,
                &self.perf_overlay,
                engine.presentation_ref().len(),
                Some(stats),
                self.runtime.coop_stats(),
                self.hot_reloader.as_ref().map(SceneHotReloader::stats),
            );
            self.ui_upload.upload_keyed(
                &mut self.renderer,
                overlay.size,
                &self.perf_overlay_scratch,
                None,
            )?;
        } else {
            if !self.perf_overlay_scratch.is_empty() {
                self.perf_overlay_scratch = Vec::new();
            }
            self.ui_upload.upload_keyed(
                &mut self.renderer,
                overlay.size,
                &overlay.rgba,
                Some(frame.paint_key),
            )?;
        }
        self.input.set_keyboard_captured(self.ui.input_captured());
        self.renderer.set_presentation_tick(
            engine.tick().saturating_sub(1),
            if engine.tick() == 0 {
                0.
            } else {
                self.presentation_alpha
            },
        )?;
        self.renderer.set_presentation_time(
            (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32,
        )?;
        match presentation.sprite_batches_bracket(engine, self.presentation_alpha)? {
            Some(engine_runtime::presentation::SpriteBatchesBracket::Shared(batches)) => {
                self.renderer.set_sprite_batches_shared(batches)?;
            }
            Some(engine_runtime::presentation::SpriteBatchesBracket::Interpolate {
                previous,
                current,
                alpha,
            }) => {
                self.renderer
                    .set_interpolated_sprite_batches_shared(previous, current, alpha)?;
            }
            None => {
                self.renderer.clear_sprite_batches();
            }
        }
        if !self
            .renderer
            .render_pipeline_ready(engine.presentation_ref())
        {
            pollster::block_on(
                self.renderer
                    .prepare_scene_render_pipeline(engine.presentation_ref())?,
            )?;
            self.pixel_fit_stale = true;
        }
        let presented = self.renderer.frame_count();
        let result = self.renderer.draw_entities_with_trails(
            &sample.entities,
            &engine_features::extract_particles(engine.world())?,
            &engine_features::extract_trails(engine.world())?,
        );
        if pixel_fit_refresh_due(
            self.pixel_fit_stale,
            result.is_ok(),
            presented,
            self.renderer.frame_count(),
        ) {
            self.pixel_fit_stale = false;
            self.pixel_fit = renderer_pixel_fit(&self.renderer);
        }
        if result.is_err()
            && matches!(
                self.renderer.status(),
                engine_render::RenderStatus::Lost { .. }
            )
        {
            self.recover_renderer()?;
            return self.draw();
        }
        result
    }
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

struct HostLoop {
    player: Player,
    options: Options,
    title: String,
    title_paused: bool,
    title_error: Option<String>,
    script: Option<Vec<Operation>>,
    script_index: usize,
    completed_at: Option<Instant>,
    next_script: Instant,
    last: Instant,
    start: Instant,
    accumulator: Duration,
    frames: u64,
    max_backlog_seconds: f64,
    cursor_grabbed: bool,
    pointer_lock_acquisitions: u64,
    pointer_lock_releases: u64,
}

impl HostLoop {
    fn refresh_title(&mut self, window: &Window) {
        let paused = self.player.paused();
        if paused != self.title_paused || self.player.last_save_error != self.title_error {
            self.title_paused = paused;
            self.title_error.clone_from(&self.player.last_save_error);
            window.set_title(&window_title_for_controls(
                &self.title,
                paused,
                self.player.game_owns_escape(),
                self.title_error.as_deref(),
            ));
        }
    }

    fn reset_clock(&mut self, now: Instant) {
        self.last = now;
        self.accumulator = Duration::ZERO;
    }

    fn pointer_lock_allowed(&self) -> bool {
        self.player.focused
            && self.player.visible
            && !self.player.paused()
            && self.player.pending.is_none()
            && !self.player.ui.pointer_captured()
            && !self.player.ui.input_captured()
            && self
                .player
                .runtime
                .engine()
                .world()
                .query::<engine_features::InputMap>()
                .iter()
                .any(|id| {
                    self.player
                        .runtime
                        .engine()
                        .world()
                        .get::<engine_features::InputMap>(id)
                        .is_some_and(|map| map.pointer_lock)
                })
    }

    fn pointer_button(&mut self, button: u8, down: bool, window: &Window) -> Result<()> {
        let captured = self.player.button(button, down)?;
        if button == 0
            && down
            && !captured
            && !self.player.pointer_locked
            && self.pointer_lock_allowed()
        {
            // OS capture is requested only by a primary-button gesture. Refusal
            // leaves ordinary input usable and does not quarantine simulation.
            match window.set_cursor_grab(true) {
                Ok(()) => {
                    self.player.reset_capture();
                    self.player.pointer_locked = true;
                    self.player.pointer = [
                        self.player.size[0] as f32 * 0.5,
                        self.player.size[1] as f32 * 0.5,
                    ];
                    self.player.pointer_seen = true;
                    self.cursor_grabbed = true;
                    self.pointer_lock_acquisitions += 1;
                    window.set_cursor_visible(false);
                }
                Err(error) => eprintln!("Native pointer capture refused: {error}"),
            }
        }
        Ok(())
    }

    fn relative_motion(&mut self, delta: [f32; 2]) -> Result<()> {
        if self.player.pointer_locked && self.pointer_lock_allowed() {
            // Tao relative units are unspecified; do not divide these device
            // deltas by display density or pretend they are physical pixels.
            self.player.input.motion(delta)?;
        }
        Ok(())
    }

    fn sync_pointer_lock(&mut self, window: &Window) -> Result<()> {
        if self.player.pointer_locked && !self.pointer_lock_allowed() {
            self.player.reset_pointer_device();
        }
        if self.cursor_grabbed && !self.player.pointer_locked {
            // All reset paths (pause, focus, save/load, scene/device replacement)
            // revoke desired ownership. The event-loop device adapter releases it.
            window.set_cursor_visible(true);
            window
                .set_cursor_grab(false)
                .map_err(|error| error.to_string())?;
            self.cursor_grabbed = false;
            self.pointer_lock_releases += 1;
        }
        Ok(())
    }

    fn focus(&mut self, focused: bool) -> Result<()> {
        if focused != self.player.focused {
            self.player.focused = focused;
            self.player.reset_capture();
            self.reset_clock(Instant::now());
            self.player.sync_audio()?;
        }
        Ok(())
    }

    fn window_event(&mut self, event: WindowEvent<'_>, window: &Window) -> Result<bool> {
        if !accepts_window_event(self.script.is_some(), &event) {
            return Ok(false);
        }
        match event {
            WindowEvent::CloseRequested => return Ok(true),
            WindowEvent::Focused(focused) => self.focus(focused)?,
            WindowEvent::Resized(size) => {
                self.player.scale = window.scale_factor();
                let [width, height] = self
                    .player
                    .pinned_surface
                    .unwrap_or([size.width, size.height]);
                self.player.resize(width, height)?;
                self.update_visibility(window, Instant::now())?;
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                new_inner_size,
            } => {
                self.player.scale = scale_factor;
                let [width, height] = self
                    .player
                    .pinned_surface
                    .unwrap_or([new_inner_size.width, new_inner_size.height]);
                self.player.resize(width, height)?;
                self.update_visibility(window, Instant::now())?;
            }
            WindowEvent::ReceivedImeText(text) => {
                if self.player.focused {
                    self.player.ui.text_input(&text);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.player.physical_keys += 1;
                let down = event.state == ElementState::Pressed;
                #[cfg(not(target_os = "macos"))]
                if down
                    && self.player.focused
                    && let Some(text) = event.text
                {
                    self.player.ui.text_input(text);
                }
                if self.player.focused || !down {
                    self.player.manual_key(
                        &format!("{:?}", event.physical_key),
                        down,
                        event.repeat,
                    )?;
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.player.pointer([
                (position.x / self.player.scale) as f32,
                (position.y / self.player.scale) as f32,
            ])?,
            WindowEvent::CursorLeft { .. } if !self.player.pointer_locked => {
                self.player.ui.pointer_leave();
                self.player.pointer_seen = false;
                self.player.pointer_motion_origin = None;
                self.player.input.pointer_world(None)?;
                self.player.input.pointer_ray(None)?;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.player.physical_clicks += 1;
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 1,
                    _ => return Ok(false),
                };
                self.pointer_button(button, state == ElementState::Pressed, window)?;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let [x, y] = logical_wheel(delta, self.player.scale);
                if !self.player.ui.scroll([x, y]) {
                    self.player.input.wheel(y)?;
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn update_visibility(&mut self, window: &Window, now: Instant) -> Result<()> {
        let visible =
            window.is_visible() && !window.is_minimized() && self.player.surface_available;
        if self.player.visible != visible {
            self.player.visible = visible;
            self.player.reset_capture();
            self.reset_clock(now);
            self.player.sync_audio()?;
        }
        Ok(())
    }

    fn script_operation(&mut self, operation: Operation, window: &Window) -> Result<()> {
        match operation {
            Operation::DeviceLoss => {
                let before = self.player.runtime.observation()?;
                self.player.renderer.simulate_device_loss();
                self.player.draw()?;
                if before != self.player.runtime.observation()? {
                    return Err("GPU reconstruction changed the exact runtime observation".into());
                }
                Ok(())
            }
            Operation::Key { code, down, repeat } => self.player.key(&code, down, repeat),
            Operation::Pointer { x, y } => self.player.pointer([x, y]),
            Operation::Button { down } => self.pointer_button(0, down, window),
            Operation::RelativeMotion { delta } => self.relative_motion(delta),
            Operation::Focus { focused } => self.focus(focused),
            Operation::Rebind { preferences } => {
                self.player
                    .input
                    .rebind(self.player.runtime.engine().world(), preferences)?;
                self.player
                    .store
                    .put_input_preferences(self.player.input.preferences())?;
                self.player.gamepads.reset();
                self.player.scripted_gamepads.reset();
                Ok(())
            }
            Operation::GamepadClaim { slot, player } => {
                self.player.input.clear_controllers();
                let connection = self
                    .player
                    .scripted_connections
                    .get(slot as usize)
                    .and_then(|v| *v)
                    .ok_or("Script controller is disconnected")?;
                match player {
                    Some(player) => self.player.scripted_gamepads.claim(connection, player)?,
                    None => self.player.scripted_gamepads.release(connection)?,
                }
                self.player
                    .input
                    .player_gamepads(self.player.scripted_gamepads.player_samples())
            }
            Operation::Gamepad {
                slot,
                connected,
                buttons,
                axes,
            } => {
                let current = self
                    .player
                    .scripted_connections
                    .get_mut(slot as usize)
                    .ok_or("Invalid scripted controller slot")?;
                if connected {
                    let connection = match *current {
                        Some(connection) => connection,
                        None => {
                            let connection = self.player.scripted_gamepads.connect(slot)?;
                            *current = Some(connection);
                            connection
                        }
                    };
                    self.player
                        .scripted_gamepads
                        .sample(connection, engine_features::GamepadSample { buttons, axes })?;
                } else if let Some(connection) = current.take() {
                    self.player.scripted_gamepads.disconnect(connection)?;
                    self.player.input.clear_controllers();
                }
                let samples = self.player.scripted_gamepads.samples();
                let previous_focus = self.player.ui.focused().map(str::to_owned);
                self.player
                    .controller_ui
                    .update(&samples, &mut self.player.ui);
                if previous_focus != self.player.ui.focused().map(str::to_owned) {
                    self.player.gamepads.reset();
                    self.player.scripted_gamepads.reset();
                    self.player.input.clear_controllers();
                }
                let controller_captured = self.player.paused()
                    || self.player.ui.input_captured()
                    || previous_focus != self.player.ui.focused().map(str::to_owned);
                self.player.input.player_gamepads(if controller_captured {
                    Vec::new()
                } else {
                    self.player.scripted_gamepads.player_samples()
                })?;
                self.player.input.gamepads(
                    if self.player.paused()
                        || self.player.ui.input_captured()
                        || previous_focus != self.player.ui.focused().map(str::to_owned)
                    {
                        Vec::new()
                    } else {
                        samples
                    },
                )
            }
            Operation::Wheel { delta, lines } => {
                if delta.iter().any(|value| !value.is_finite()) {
                    return Err("Scripted wheel must be finite".into());
                }
                let observed = if lines {
                    MouseScrollDelta::LineDelta(delta[0], delta[1])
                } else {
                    MouseScrollDelta::PixelDelta(tao::dpi::PhysicalPosition::new(
                        f64::from(delta[0]) * self.player.scale,
                        f64::from(delta[1]) * self.player.scale,
                    ))
                };
                let logical = logical_wheel(observed, self.player.scale);
                if !self.player.ui.scroll(logical) {
                    self.player.input.wheel(logical[1])?;
                }
                Ok(())
            }
            Operation::Text { text } => {
                if text.len() > 8192 {
                    return Err("Scripted UI text exceeds 8192 bytes".into());
                }
                self.player.ui.text_input(&text);
                Ok(())
            }
            Operation::Step { trace, paths } => self.player.step(true, trace, paths),
            Operation::Resize {
                width,
                height,
                surface,
            } => {
                if width == 0
                    || height == 0
                    || width > MAX_LOGICAL_WINDOW_SIDE
                    || height > MAX_LOGICAL_WINDOW_SIDE
                {
                    return Err("Script resize exceeds native logical window bounds".into());
                }
                if surface.is_some_and(|surface| surface.contains(&0)) {
                    return Err("Script resize pins an empty surface".into());
                }
                window.set_inner_size(tao::dpi::LogicalSize::new(width, height));
                self.player.pinned_surface = surface;
                let [width, height] = surface.unwrap_or([
                    (f64::from(width) * self.player.scale).round() as u32,
                    (f64::from(height) * self.player.scale).round() as u32,
                ]);
                self.player.resize(width, height)
            }
            operation => self.player.control(&operation, true),
        }
    }

    fn advance(&mut self, window: &Window) -> Result<bool> {
        if matches!(
            self.player.renderer.status(),
            engine_render::RenderStatus::Lost { .. }
        ) {
            self.player.recover_renderer()?;
        }
        let now = Instant::now();
        if self.player.recovery_clock_reset {
            self.reset_clock(now);
            self.player.recovery_clock_reset = false;
        }
        self.update_visibility(window, now)?;
        if self.script.is_none() {
            let previous = self.player.gamepads.connections();
            let samples = self.player.gamepads.poll()?;
            if previous != self.player.gamepads.connections() {
                self.player.input.clear_controllers();
            }
            if self.player.focused && self.player.visible {
                let previous_focus = self.player.ui.focused().map(str::to_owned);
                self.player
                    .controller_ui
                    .update(&samples, &mut self.player.ui);
                if previous_focus != self.player.ui.focused().map(str::to_owned) {
                    self.player.gamepads.reset();
                    self.player.scripted_gamepads.reset();
                    self.player.input.clear_controllers();
                }
                self.player.input.player_gamepads(
                    if self.player.paused()
                        || self.player.ui.input_captured()
                        || previous_focus != self.player.ui.focused().map(str::to_owned)
                    {
                        Vec::new()
                    } else {
                        self.player.gamepads.slots.player_samples()
                    },
                )?;
                self.player.input.gamepads(
                    if self.player.paused()
                        || self.player.ui.input_captured()
                        || previous_focus != self.player.ui.focused().map(str::to_owned)
                    {
                        Vec::new()
                    } else {
                        samples
                    },
                )?;
            } else {
                self.player.gamepads.reset();
            }
        }
        self.player.gamepads.feedback(
            self.player.runtime.engine().world(),
            !self.player.audio_paused(),
        );
        if self.script.is_none() {
            self.player.poll_hot_reload(now)?;
        }
        self.player.poll_resources()?;
        if self.player.pending.is_some() {
            self.reset_clock(now);
            if self.start.elapsed() > Duration::from_secs(60) && self.script.is_some() {
                return Err("Native resource admission timed out".into());
            }
            if self.player.visible && !matches!(self.player.pending, Some(PendingAdmission::Active))
            {
                self.player.draw()?;
                self.frames += 1;
            }
            return Ok(false);
        }
        let mut finished = false;
        if self.script.is_some() {
            let operation = self
                .script
                .as_ref()
                .and_then(|script| script.get(self.script_index))
                .cloned();
            // The OS may initially report an occluded/not-yet-drawable surface.
            // Evidence must wait for an actual presentation before running a
            // fast tape, rather than exiting successfully without any GPU frames.
            if now >= self.next_script
                && self.player.renderer.frame_count() > 0
                && let Some(operation) = operation
            {
                self.next_script = now + Duration::from_millis(20);
                // Script input/control errors always fail acceptance evidence.
                self.script_operation(operation, window)?;
                self.script_index += 1;
            }
            if self
                .script
                .as_ref()
                .is_some_and(|script| self.script_index == script.len())
            {
                let completed = self.completed_at.get_or_insert(now);
                finished = now.duration_since(*completed) > Duration::from_millis(150);
            }
            if self.start.elapsed() > Duration::from_secs(60) {
                return Err("Native script timed out".into());
            }
        } else if (self.player.focused && self.player.visible) || self.player.runtime.is_coop() {
            self.accumulator += now.duration_since(self.last);
            self.max_backlog_seconds = self.max_backlog_seconds.max(self.accumulator.as_secs_f64());
            let dt = Duration::from_secs_f64(FIXED_DT);
            // Ordinary OS stalls/window dragging must not close a game. Retain
            // elapsed time, but let queued input/window events run between batches.
            for _ in 0..8 {
                if self.accumulator < dt {
                    break;
                }
                self.player.step(false, None, Vec::new())?;
                self.accumulator -= dt;
                if self.player.pending.is_some() {
                    self.reset_clock(now);
                    break;
                }
            }
        }
        self.last = now;
        if let Some([x, y]) = self.player.ui.ime_position() {
            window.set_ime_position(tao::dpi::LogicalPosition::new(f64::from(x), f64::from(y)));
        }
        if self.player.visible && !matches!(self.player.pending, Some(PendingAdmission::Active)) {
            self.player.presentation_alpha = if self.script.is_none() && !self.player.paused() {
                (self.accumulator.as_secs_f64() / FIXED_DT).clamp(0., 1.) as f32
            } else {
                1.
            };
            if self.player.runtime.is_coop() {
                let elapsed = self.accumulator.as_secs_f32().clamp(0.0, 0.25);
                self.player.runtime.set_coop_render_elapsed(elapsed)?;
            }
            self.player.draw()?;
            self.frames += 1;
        }
        Ok(finished)
    }

    fn finish(&mut self, mut failure: Option<String>) -> i32 {
        if let Err(error) = self.player.runtime.disconnect_coop() {
            eprintln!("Native player co-op disconnect: {error}");
        }
        if failure.is_none()
            && self
                .script
                .as_ref()
                .is_some_and(|script| self.script_index < script.len())
        {
            failure = Some("Window closed before native script completed".into());
        }
        if let Some(path) = &self.options.report {
            let report = json!({
                "passed":failure.is_none(), "error":failure, "runtime":"native", "app_id":self.player.app_id,
                "frames":self.frames, "presented_frames":self.player.renderer.as_ref().map_or(0, SceneRenderer::frame_count),
                "device_recoveries":self.player.device_recoveries,
                "renderer":self.player.renderer.as_ref().and_then(|r| serde_json::from_str::<Value>(&r.capabilities_json()).ok()).unwrap_or(Value::Null),
                "ui":NativeUi::capabilities(), "ui_stats":self.player.ui.stats(), "audio":self.player.audio.stats(), "trace":self.player.trace,
                "trace_bytes":self.player.trace_bytes, "trace_truncated":self.player.trace_truncated,
                "paused":self.player.paused(), "host_pause_fallback":self.player.runtime.engine().player_controls().is_none(),
                "controllers":{"backend":"gilrs","initialized":true,"hardware_tested":false,"connected":self.player.gamepads.connections(),"last_output_error":self.player.gamepads.last_output_error,"rumble_platform_supported":cfg!(target_os = "windows")},
                "physical_key_events":self.player.physical_keys, "physical_mouse_events":self.player.physical_clicks,
                "rejected_save_controls":self.player.rejected_save_controls, "last_save_error":self.player.last_save_error,
                "host_requests":self.player.host_requests,
                "max_backlog_seconds":self.max_backlog_seconds,
                "pointer_locked":self.player.pointer_locked,
                "window":window_report(&self.player),
                "pointer_lock_acquisitions":self.pointer_lock_acquisitions,
                "pointer_lock_releases":self.pointer_lock_releases,
                "resources":self.player.resources.ledger.status(),
                "resource_loads":self.player.resources.loads,
                "page_loading":self.player.pages.status(),
                "max_resource_upload_ms":self.player.resources.max_upload_ms,
                "resource_uploads":{
                    "turns":self.player.resources.upload_turns,
                    "bytes":self.player.resources.upload_bytes,
                    "max_bytes_per_turn":self.player.resources.max_upload_bytes,
                    "byte_budget":2 * 1024 * 1024,
                    "soft_time_budget_ms":2,
                    "max_transfer_ms":self.player.resources.max_transfer_ms,
                    "cancelled":self.player.resources.cancelled_uploads,
                },
                "elapsed_seconds":self.start.elapsed().as_secs_f64(), "final":self.player.runtime.observation().ok(),
            });
            if let Err(error) = write_report(path, &report) {
                failure = Some(error);
            }
        }
        if let Some(error) = &failure {
            eprintln!("Native player: {error}");
        }
        i32::from(failure.is_some())
    }
}

/// The window the OS gave next to the render surface it presents, so a proof can tell a
/// window the display constrained from the surface it asked for.
fn window_report(player: &Player) -> Value {
    let inner = player.window.inner_size();
    let mapping = player
        .renderer
        .as_ref()
        .and_then(|r| serde_json::from_str::<Value>(&r.viewport_mapping_json()).ok())
        .unwrap_or(Value::Null);
    json!({
        "inner_px":[inner.width, inner.height],
        "scale":player.window.scale_factor(),
        "surface_px":mapping["surface"],
        "pinned_surface":player.pinned_surface,
        "fullscreen":player.window.fullscreen().is_some(),
        "present_mode":player.renderer.as_ref().map(|r| present_mode_label(r.present_mode())),
        "ui_overlay_uploads":player.renderer.as_ref().map_or(0, SceneRenderer::ui_overlay_uploads),
        "frame_stats":player.renderer.as_ref().map(SceneRenderer::frame_stats),
        "monitor":player.window.current_monitor().map(|monitor| {
            let size = monitor.size();
            json!({"size_px":[size.width, size.height], "scale":monitor.scale_factor()})
        }),
    })
}

#[cfg(test)]
fn window_title(app_name: &str, paused: bool, error: Option<&str>) -> String {
    window_title_for_controls(app_name, paused, false, error)
}

fn window_title_for_controls(
    app_name: &str,
    paused: bool,
    game_owns_escape: bool,
    error: Option<&str>,
) -> String {
    let status = if paused { "Paused · " } else { "" };
    let mut title = if game_owns_escape && !paused {
        format!("{app_name} — {status}F5 Save · F9 Load")
    } else {
        let escape = if paused { "Resume" } else { "Pause" };
        format!("{app_name} — {status}F5 Save · F9 Load · Esc {escape}")
    };
    if let Some(error) = error {
        title.push_str(" — ");
        title.push_str(error);
    }
    title
}

fn write_report(path: &Path, value: &Value) -> Result<()> {
    let parent = path.parent().ok_or("Report requires parent directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    file.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

/// Count serialized bytes with a bounded writer instead of allocating a second
/// checkpoint-sized JSON string merely to enforce the diagnostic tape budget.
fn measured_json_size(value: &Value, limit: usize) -> Result<usize> {
    struct Counter {
        bytes: usize,
        limit: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes) {
                return Err(std::io::Error::other("Native trace byte budget exceeded"));
            }
            self.bytes += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, limit };
    serde_json::to_writer(&mut counter, value).map_err(|error| error.to_string())?;
    Ok(counter.bytes)
}

struct ParsedScript {
    operations: Vec<Operation>,
    trace: TraceMode,
    paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptEnvelope {
    #[serde(default)]
    trace: TraceMode,
    #[serde(default)]
    paths: Vec<String>,
    operations: Vec<Operation>,
}

fn validate_trace_paths(paths: &[String]) -> Result<()> {
    if paths.len() > 64 {
        return Err("Native script trace paths exceed 64 entries".into());
    }
    for path in paths {
        if path.is_empty() || !path.starts_with('/') || path.len() > 256 {
            return Err(format!(
                "Native script trace path must be a non-empty JSON pointer (<= 256 bytes): {path}"
            ));
        }
    }
    Ok(())
}

fn project_trace_paths(observation: &Value, paths: &[String]) -> Value {
    let mut map = serde_json::Map::new();
    for path in paths {
        let value = observation.pointer(path).cloned().unwrap_or(Value::Null);
        map.insert(path.clone(), value);
    }
    Value::Object(map)
}

#[allow(clippy::too_many_arguments)]
fn build_trace_entry(
    operation: Value,
    ui_focus: Option<&str>,
    ui_modal: Option<&str>,
    ui_stats: Value,
    resources: Value,
    audio: Value,
    tick: u64,
    observation: Value,
    mode: TraceMode,
    paths: &[String],
) -> Result<Value> {
    let mut entry = json!({
        "operation": operation,
        "ui_focus": ui_focus,
        "ui_modal": ui_modal,
        "ui_stats": ui_stats,
        "resources": resources,
        "audio": audio,
    });
    match mode {
        TraceMode::Full => {
            entry["state"] = if paths.is_empty() {
                observation
            } else {
                entry["paths"] = project_trace_paths(&observation, paths);
                observation
            };
        }
        TraceMode::Digest => {
            entry["tick"] = json!(tick);
            entry["state_sha256"] = json!(engine_core::canonical_hash(&observation)?);
            if !paths.is_empty() {
                entry["paths"] = project_trace_paths(&observation, paths);
            }
        }
        TraceMode::None => {}
    }
    Ok(entry)
}

fn parse_script_bytes(bytes: &[u8]) -> Result<ParsedScript> {
    if bytes.len() > 1024 * 1024 {
        return Err("Native script exceeds 1 MiB".into());
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let parsed = match raw {
        Value::Array(_) => {
            let operations: Vec<Operation> =
                serde_json::from_value(raw).map_err(|error| error.to_string())?;
            ParsedScript {
                operations,
                trace: TraceMode::Full,
                paths: Vec::new(),
            }
        }
        Value::Object(_) => {
            let envelope: ScriptEnvelope =
                serde_json::from_value(raw).map_err(|error| error.to_string())?;
            ParsedScript {
                operations: envelope.operations,
                trace: envelope.trace,
                paths: envelope.paths,
            }
        }
        _ => {
            return Err(
                "Native script must be a JSON array of operations or an object with operations"
                    .into(),
            );
        }
    };
    if parsed.operations.is_empty() || parsed.operations.len() > 4096 {
        return Err("Native script requires 1..4096 operations".into());
    }
    validate_trace_paths(&parsed.paths)?;
    for operation in &parsed.operations {
        if let Operation::Step { paths, .. } = operation {
            validate_trace_paths(paths)?;
        }
    }
    Ok(parsed)
}

fn read_script(path: Option<&Path>) -> Result<Option<ParsedScript>> {
    path.map(|path| {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        parse_script_bytes(&bytes)
    })
    .transpose()
}

/// 5x7 monochrome ASCII bitmap glyph (MSB-first in bits 4..0) for the host-only debug HUD.
fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        b'3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        b'_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        b':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => [0x00; 7],
    }
}

/// Format compact live co-op telemetry for the host F3 diagnostics HUD.
/// Uses `CoopStats` only, so private invitation tickets can never appear.
fn format_coop_hud_line(stats: &super::CoopStats) -> String {
    let peer: String = stats.peer.chars().take(12).collect();
    format!(
        "COOP {} S:{} P:{} R:{} L:{}",
        peer.to_ascii_uppercase(),
        stats.server_tick,
        stats.predicted_tick,
        stats.reconciliations,
        stats.late_inputs
    )
}

/// Draw the opt-in host performance HUD directly into the RGBA8 UI overlay buffer.
/// Strictly presentation-only; safely clips to any surface size without panicking.
fn stamp_perf_overlay(
    rgba: &mut [u8],
    size: [u32; 2],
    perf: &PerfOverlay,
    entities: usize,
    frame_stats: Option<engine_render::RenderFrameStats>,
    coop_stats: Option<&super::CoopStats>,
    hot_reload_stats: Option<&HotReloadStats>,
) {
    let [width, height] = size;
    if width == 0
        || height == 0
        || (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            != Some(rgba.len())
    {
        return;
    }
    let line1 = format!("FPS {:5.1}  FRAME {:5.2}MS", perf.fps(), perf.frame_ms);
    let line2 = format!("TICK {:5.2}MS  ENT {:4}", perf.tick_ms, entities);
    let line3 = frame_stats.map(|stats| {
        let mode = match stats.ui_upload_mode {
            engine_render::UiUploadMode::None => "NONE",
            engine_render::UiUploadMode::Skipped => "SKIP",
            engine_render::UiUploadMode::Partial => "PART",
            engine_render::UiUploadMode::Full => "FULL",
        };
        format!(
            "Q {:5} B {:3} UI {} {:4}K",
            stats.sprite_quads,
            stats.sprite_batches,
            mode,
            stats.ui_upload_bytes / 1024
        )
    });
    let line4 = coop_stats.map(format_coop_hud_line);
    let line5 = hot_reload_stats.map(format_hot_reload_hud_line);
    let mut lines: Vec<&[u8]> = vec![line1.as_bytes(), line2.as_bytes()];
    if let Some(ref extra) = line3 {
        lines.push(extra.as_bytes());
    }
    if let Some(ref coop_line) = line4 {
        lines.push(coop_line.as_bytes());
    }
    if let Some(ref reload_line) = line5 {
        lines.push(reload_line.as_bytes());
    }
    let scale: u32 = if width >= 1200 { 2 } else { 1 };
    let pad = 6 * scale;
    let char_w = 6 * scale;
    let line_h = 9 * scale;
    let bar_w = 2 * scale;
    let graph_w = (PERF_HISTORY_LEN as u32) * bar_w;
    let graph_h = 24 * scale;
    let graph_gap = 4 * scale;
    let max_chars = lines.iter().map(|line| line.len()).max().unwrap_or(0) as u32;
    let text_h = line_h * lines.len() as u32;
    let box_x = 8 * scale;
    let box_y = 8 * scale;
    let box_w = pad * 2 + (max_chars * char_w).max(graph_w);
    let box_h = pad * 2 + text_h + graph_gap + graph_h;
    let put = |buf: &mut [u8], x: u32, y: u32, color: [u8; 4]| {
        if x < width && y < height {
            let offset = ((y as usize) * (width as usize) + (x as usize)) * 4;
            buf[offset..offset + 4].copy_from_slice(&color);
        }
    };
    for y in box_y..box_y.saturating_add(box_h).min(height) {
        for x in box_x..box_x.saturating_add(box_w).min(width) {
            let border =
                x == box_x || y == box_y || x + 1 == box_x + box_w || y + 1 == box_y + box_h;
            let color = if border {
                [90, 110, 130, 230]
            } else {
                [12, 16, 22, 210]
            };
            put(rgba, x, y, color);
        }
    }
    for (row_index, text) in lines.into_iter().enumerate() {
        let base_y = box_y + pad + (row_index as u32) * line_h;
        for (col_index, &ch) in text.iter().enumerate() {
            let glyph = glyph_5x7(ch);
            let base_x = box_x + pad + (col_index as u32) * char_w;
            for (gy, bits) in glyph.iter().enumerate() {
                for gx in 0..5u32 {
                    if (bits & (1 << (4 - gx))) != 0 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                put(
                                    rgba,
                                    base_x + gx * scale + sx,
                                    base_y + (gy as u32) * scale + sy,
                                    [235, 248, 255, 255],
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    // 60-frame color-coded frame-time sparkline (green <= 16.7ms, yellow <= 33.3ms, red > 33.3ms)
    // with a 16.7ms (60 Hz) horizontal reference line.
    let graph_x = box_x + pad;
    let graph_y = box_y + pad + text_h + graph_gap;
    let graph_bottom = graph_y + graph_h;
    for y in graph_y..graph_bottom.min(height) {
        for x in graph_x..graph_x.saturating_add(graph_w).min(width) {
            put(rgba, x, y, [6, 9, 14, 220]);
        }
    }
    let ref_offset =
        ((16.7_f32 / PERF_SPARKLINE_MAX_MS) * (graph_h.saturating_sub(1) as f32)).round() as u32;
    let ref_y = graph_bottom.saturating_sub(1 + ref_offset);
    for sy in 0..scale {
        let line_y = ref_y.saturating_sub(sy);
        if line_y >= graph_y && line_y < graph_bottom {
            for x in graph_x..graph_x.saturating_add(graph_w).min(width) {
                put(rgba, x, line_y, PERF_SPARKLINE_REF_LINE);
            }
        }
    }
    let slot_offset = PERF_HISTORY_LEN - perf.history_len;
    for (index, ms) in perf.history_samples().enumerate() {
        let bar_x = graph_x + ((slot_offset + index) as u32) * bar_w;
        let bar_h = ((ms / PERF_SPARKLINE_MAX_MS).clamp(0.0, 1.0) * (graph_h as f32))
            .round()
            .max(1.0) as u32;
        let color = if ms <= 16.7 {
            PERF_SPARKLINE_GREEN
        } else if ms <= 33.3 {
            PERF_SPARKLINE_YELLOW
        } else {
            PERF_SPARKLINE_RED
        };
        let bar_top = graph_bottom.saturating_sub(bar_h.min(graph_h));
        for y in bar_top..graph_bottom.min(height) {
            for x in bar_x..bar_x.saturating_add(bar_w).min(width) {
                put(rgba, x, y, color);
            }
        }
    }
}

pub(super) fn run(
    package: VerifiedPackage,
    mut runtime: PlayerRuntime,
    mut options: Options,
) -> Result<()> {
    if let Some(coop_config) = options.coop.take() {
        runtime = runtime.into_coop(coop_config)?;
    }
    let hot_reloader = match options.hot_reload.take() {
        Some(config) => {
            if !matches!(runtime, PlayerRuntime::Scene(_)) {
                return Err(
                    "Live scene hot-reload requires a single scene package (not World or Co-op)"
                        .into(),
                );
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
    let mut renderer = pollster::block_on(SceneRenderer::create_native(
        instance,
        surface,
        [surface_size.width.max(1), surface_size.height.max(1)],
    ))?;
    renderer.set_present_mode(requested_present_mode(options.present_mode));
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_logical_size([size[0] as f32, size[1] as f32])?;
    let mut audio = NativeAudio::open()?;
    let mut resources = Resources::new(package)?;
    resources.own_engine("active", runtime.engine(), &renderer)?;
    resources.own_initial_audio("active", runtime.engine())?;
    loop {
        resources.poll(&mut renderer, &mut audio)?;
        if resources.ready("active")? {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    renderer.frame_scene(
        runtime.engine().presentation_ref(),
        engine_features::follow_camera_view(runtime.engine().world())?,
    );
    let initial_pixel_fit = renderer_pixel_fit(&renderer);
    let devices = prepare_devices(
        &mut renderer,
        &audio,
        &resources.ui_images,
        runtime.engine(),
        size,
        ui_device(&window, None, initial_pixel_fit),
        runtime.paused(),
    )?;
    let capture_trace = script.is_some() || options.report.is_some();
    let strict_trace = script.is_some();
    let mut player = Player {
        resources,
        pages,
        page_suspended: false,
        pending: None,
        pending_record: None,
        runtime,
        presentation: Default::default(),
        presentation_alpha: 1.,
        renderer: RendererSlot::new(renderer),
        window: window.clone(),
        present_mode: options.present_mode,
        game_owns_escape_flag: options.game_owns_escape,
        perf_overlay: PerfOverlay {
            enabled: options.fps_overlay,
            ..Default::default()
        },
        perf_overlay_scratch: Vec::new(),
        runtime_ui_generation: 0,
        device_recoveries: 0,
        recovery_clock_reset: false,
        audio,
        ui: NativeUi::new(),
        ui_upload: DesktopUiUpload::default(),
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
    };
    event_loop.run(move |event, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(8));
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
            Ok(false) => {}
            Ok(true) => *control = ControlFlow::ExitWithCode(host.finish(None)),
            Err(error) => *control = ControlFlow::ExitWithCode(host.finish(Some(error))),
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_skipped_draw_keeps_the_pixel_receipt_stale_until_a_frame_is_drawn() {
        use super::pixel_fit_refresh_due;

        // An occluded, outdated or timed-out surface returns Ok without a frame:
        // the receipt still lacks the new pipeline and surface, so it is not read.
        assert!(!pixel_fit_refresh_due(true, true, 0, 0));
        assert!(!pixel_fit_refresh_due(true, true, 7, 7));
        // The first drawn frame after the event refreshes it, across a wrap too.
        assert!(pixel_fit_refresh_due(true, true, 0, 1));
        assert!(pixel_fit_refresh_due(true, true, u32::MAX, 0));
        // A failed draw or a fresh receipt never re-reads.
        assert!(!pixel_fit_refresh_due(true, false, 0, 1));
        assert!(!pixel_fit_refresh_due(false, true, 0, 1));
    }

    #[test]
    fn a_scripted_resize_may_pin_the_surface_and_keeps_its_trace_shape_without_one() {
        use super::Operation;

        let plain = r#"{"op":"resize","width":540,"height":960}"#;
        let operation: Operation = serde_json::from_str(plain).unwrap();
        assert!(matches!(operation, Operation::Resize { surface: None, .. }));
        assert_eq!(serde_json::to_string(&operation).unwrap(), plain);
        let pinned: Operation = serde_json::from_str(
            r#"{"op":"resize","width":540,"height":960,"surface":[1080,1920]}"#,
        )
        .unwrap();
        assert!(matches!(
            pinned,
            Operation::Resize {
                surface: Some([1080, 1920]),
                ..
            }
        ));
    }

    #[test]
    fn escape_resumes_a_paused_modal_but_keeps_running_modal_routing() {
        use super::{EscapePriority, escape_priority};

        // Modal UI gets Escape only while running. Resuming must not submit a
        // close action to a saved dialog whose animation is still suspended.
        assert_eq!(
            escape_priority(true, false, false, true),
            EscapePriority::Resume
        );
        assert_eq!(
            escape_priority(true, false, false, false),
            EscapePriority::Ui
        );
        assert_eq!(
            escape_priority(false, false, false, true),
            EscapePriority::Ui
        );
        assert_eq!(escape_priority(true, true, false, true), EscapePriority::Ui);

        // Cancelling an in-flight load/travel keeps its existing precedence.
        for paused in [false, true] {
            assert_eq!(
                escape_priority(true, false, true, paused),
                EscapePriority::CancelAdmission
            );
        }
    }

    #[test]
    fn wheel_units_and_direction_match_logical_downward_pixels() {
        use super::*;
        assert_eq!(
            logical_wheel(MouseScrollDelta::LineDelta(0.5, -1.), 2.),
            [12., 24.]
        );
        assert_eq!(
            logical_wheel(
                MouseScrollDelta::PixelDelta(tao::dpi::PhysicalPosition::new(24., -48.)),
                2.
            ),
            [12., 24.]
        );
        assert_eq!(
            logical_wheel(MouseScrollDelta::LineDelta(0., f32::NAN), 1.),
            [0., 0.]
        );
    }
    use super::*;
    #[test]
    #[allow(deprecated)]
    fn scripted_input_ignores_ambient_devices_but_keeps_window_lifecycle() {
        // Tao explicitly provides this dummy identifier for unit tests. It is
        // used only for event classification, never passed to a device API.
        let device_id = unsafe { tao::event::DeviceId::dummy() };
        let events = [
            WindowEvent::CursorMoved {
                device_id,
                position: tao::dpi::PhysicalPosition::new(100., 90.),
                modifiers: Default::default(),
            },
            WindowEvent::CursorLeft { device_id },
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Pressed,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
            WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(0., 1.),
                phase: tao::event::TouchPhase::Moved,
                modifiers: Default::default(),
            },
        ];
        for event in events {
            assert!(!accepts_window_event(true, &event));
            assert!(accepts_window_event(false, &event));
        }
        for event in [
            WindowEvent::Focused(false),
            WindowEvent::Focused(true),
            WindowEvent::Resized(tao::dpi::PhysicalSize::new(800, 450)),
            WindowEvent::CloseRequested,
        ] {
            assert!(accepts_window_event(true, &event));
            assert!(accepts_window_event(false, &event));
        }
    }

    #[test]
    fn title_keeps_pause_state_and_save_rejection_visible_together() {
        assert_eq!(
            window_title("Fixture", false, None),
            "Fixture — F5 Save · F9 Load · Esc Pause"
        );
        assert_eq!(
            window_title("Fixture", true, Some("Save is incompatible")),
            "Fixture — Paused · F5 Save · F9 Load · Esc Resume — Save is incompatible"
        );
        assert_eq!(
            window_title("Fixture", false, Some("Save is incompatible")),
            "Fixture — F5 Save · F9 Load · Esc Pause — Save is incompatible"
        );
    }

    #[test]
    fn logical_viewport_accepts_hidpi_and_never_rounds_to_zero() {
        assert_eq!(logical_size(5120, 2880, 2.).unwrap(), [2560, 1440]);
        assert_eq!(logical_size(1, 1, 3.).unwrap(), [1, 1]);
        assert!(logical_size(800, 600, f64::NAN).is_err());
        assert!(logical_size(800, 600, 0.).is_err());
        assert!((MAX_LOGICAL_WINDOW_SIDE as usize).pow(2) * 4 <= 32 * 1024 * 1024);
    }

    #[test]
    fn diagnostic_json_measurement_obeys_exact_byte_budget() {
        let value = json!({"text":"Native ✓"});
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_eq!(
            measured_json_size(&value, bytes.len()).unwrap(),
            bytes.len()
        );
        assert!(measured_json_size(&value, bytes.len() - 1).is_err());
    }

    #[test]
    fn scene_binds_escape_detects_escape_keyboard_binding() {
        let plain = json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000001",
            "label": "No Escape",
            "entities": {}
        });
        let sim_plain =
            engine_runtime::Simulation::from_json(&plain.to_string(), 1, false).unwrap();
        assert!(!scene_binds_escape(sim_plain.engine().world()));

        let with_escape = json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000002",
            "label": "With Escape",
            "entities": {
                "00000000-0000-4000-8000-000000000010": {
                    "label": "Input",
                    "components": {
                        "engine.input_map@1": {
                            "bindings": [{
                                "kind": "keyboard",
                                "code": "Escape",
                                "action": "move_x",
                                "value": 1.0
                            }]
                        }
                    }
                }
            }
        });
        let sim_escape =
            engine_runtime::Simulation::from_json(&with_escape.to_string(), 1, false).unwrap();
        assert!(scene_binds_escape(sim_escape.engine().world()));
    }

    #[test]
    fn window_title_omits_escape_pause_hint_when_game_owns_escape() {
        assert_eq!(
            window_title_for_controls("Fixture", false, true, None),
            "Fixture — F5 Save · F9 Load"
        );
        assert_eq!(
            window_title_for_controls("Fixture", true, true, None),
            "Fixture — Paused · F5 Save · F9 Load · Esc Resume"
        );
    }

    #[test]
    fn parse_script_bytes_supports_legacy_array_and_trace_envelope() {
        let legacy = br#"[{"op":"step"},{"op":"pause","paused":true}]"#;
        let parsed_legacy = parse_script_bytes(legacy).unwrap();
        assert_eq!(parsed_legacy.trace, TraceMode::Full);
        assert!(parsed_legacy.paths.is_empty());
        assert_eq!(parsed_legacy.operations.len(), 2);
        assert_eq!(
            serde_json::to_string(&parsed_legacy.operations[0]).unwrap(),
            r#"{"op":"step"}"#
        );

        let envelope = br#"{
            "trace": "digest",
            "paths": ["/checkpoint/tick"],
            "operations": [
                {"op": "step"},
                {"op": "step", "trace": "none"},
                {"op": "step", "trace": "digest", "paths": ["/snapshot/entities"]}
            ]
        }"#;
        let parsed_env = parse_script_bytes(envelope).unwrap();
        assert_eq!(parsed_env.trace, TraceMode::Digest);
        assert_eq!(parsed_env.paths, vec!["/checkpoint/tick".to_owned()]);
        assert_eq!(parsed_env.operations.len(), 3);

        // Reject malformed trace pointers.
        let bad_pointer =
            br#"{"trace":"digest","paths":["no_leading_slash"],"operations":[{"op":"step"}]}"#;
        assert!(parse_script_bytes(bad_pointer).is_err());
    }

    #[test]
    fn build_trace_entry_digest_and_paths_avoid_full_state_bloat() {
        let large_blob = "x".repeat(64 * 1024);
        let observation = json!({
            "checkpoint": {"tick": 42, "payload": large_blob},
            "snapshot": {"entities": []},
            "session": null
        });
        let paths = vec!["/checkpoint/tick".to_owned()];
        let digest_entry = build_trace_entry(
            json!({"op": "step"}),
            None,
            None,
            json!({}),
            json!({}),
            json!({}),
            42,
            observation.clone(),
            TraceMode::Digest,
            &paths,
        )
        .unwrap();
        assert!(digest_entry.get("state").is_none());
        assert_eq!(digest_entry["tick"], 42);
        assert!(digest_entry["state_sha256"].as_str().unwrap().len() == 64);
        assert_eq!(digest_entry["paths"]["/checkpoint/tick"], 42);
        let digest_bytes = serde_json::to_vec(&digest_entry).unwrap().len();
        assert!(
            digest_bytes < 1024,
            "digest entry should stay tiny: {digest_bytes}"
        );

        let full_entry = build_trace_entry(
            json!({"op": "step"}),
            None,
            None,
            json!({}),
            json!({}),
            json!({}),
            42,
            observation,
            TraceMode::Full,
            &[],
        )
        .unwrap();
        assert!(full_entry.get("state").is_some());
    }

    #[test]
    fn stamp_perf_overlay_renders_within_bounds_and_handles_tiny_surfaces() {
        // Disabled overlay ignores tick/frame telemetry (zero cost when disabled).
        let mut disabled = PerfOverlay::default();
        disabled.observe_tick(5.0);
        disabled.observe_frame(Instant::now());
        assert_eq!(disabled.tick_ms, 0.0);
        assert_eq!(disabled.history_len, 0);

        let mut perf = PerfOverlay {
            enabled: true,
            frame_ms: 16.67,
            tick_ms: 0.42,
            ..Default::default()
        };
        assert!((perf.fps() - 60.0).abs() < 0.2);
        perf.observe_tick(1.0);
        assert!(perf.tick_ms > 0.42);
        // Populate green (<=16.7ms), yellow (<=33.3ms), and red (>33.3ms) samples.
        for _ in 0..10 {
            perf.record_frame_ms(10.0);
        }
        for _ in 0..5 {
            perf.record_frame_ms(24.0);
        }
        for _ in 0..5 {
            perf.record_frame_ms(44.0);
        }
        assert_eq!(perf.history_len, 20);

        // Tiny surfaces must not panic.
        let mut tiny = vec![0u8; 4];
        stamp_perf_overlay(&mut tiny, [1, 1], &perf, 5, None, None, None);
        let mut empty = Vec::new();
        stamp_perf_overlay(&mut empty, [0, 0], &perf, 0, None, None, None);

        // Standard surface receives HUD background, bitmap glyphs, 16.7ms reference line,
        // and green/yellow/red sparkline bars.
        let size = [320, 140];
        let mut rgba = vec![0u8; (size[0] * size[1] * 4) as usize];
        stamp_perf_overlay(
            &mut rgba,
            size,
            &perf,
            1497,
            Some(engine_render::RenderFrameStats {
                sprite_quads: 4000,
                culled_sprites: 120,
                sprite_batches: 3,
                ui_upload_mode: engine_render::UiUploadMode::Partial,
                ui_upload_bytes: 16384,
                ui_overlay_uploads: 5,
                present_mode: "fifo",
                backend: "Dx12",
            }),
            None,
            None,
        );
        let (pixels, _) = rgba.as_chunks::<4>();
        let non_zero_pixels = pixels.iter().filter(|px| px[3] > 0).count();
        let glyph_pixels = pixels
            .iter()
            .filter(|px| **px == [235, 248, 255, 255])
            .count();
        let ref_pixels = pixels
            .iter()
            .filter(|px| **px == PERF_SPARKLINE_REF_LINE)
            .count();
        let green_pixels = pixels
            .iter()
            .filter(|px| **px == PERF_SPARKLINE_GREEN)
            .count();
        let yellow_pixels = pixels
            .iter()
            .filter(|px| **px == PERF_SPARKLINE_YELLOW)
            .count();
        let red_pixels = pixels
            .iter()
            .filter(|px| **px == PERF_SPARKLINE_RED)
            .count();
        assert!(
            non_zero_pixels > 500,
            "expected HUD box pixels, got {non_zero_pixels}"
        );
        assert!(
            glyph_pixels > 100,
            "expected bitmap text pixels, got {glyph_pixels}"
        );
        assert!(ref_pixels > 0, "expected 16.7ms reference line pixels");
        assert!(green_pixels > 0, "expected green sparkline bar pixels");
        assert!(yellow_pixels > 0, "expected yellow sparkline bar pixels");
        assert!(red_pixels > 0, "expected red sparkline bar pixels");

        // Ring buffer wraps cleanly after >60 frames, keeping the newest 60 in order.
        let mut ring = PerfOverlay {
            enabled: true,
            ..Default::default()
        };
        for i in 1..=65 {
            ring.record_frame_ms(i as f64);
        }
        let samples: Vec<f32> = ring.history_samples().collect();
        assert_eq!(samples.len(), PERF_HISTORY_LEN);
        assert_eq!(samples[0], 6.0);
        assert_eq!(samples[PERF_HISTORY_LEN - 1], 65.0);
    }

    #[test]
    fn coop_hud_line_formats_telemetry_without_secrets_and_stamps_into_perf_overlay() {
        use super::{PerfOverlay, format_coop_hud_line, stamp_perf_overlay};

        let stats = super::super::CoopStats {
            connected: true,
            peer: "alice_01".into(),
            generation: 2,
            server_tick: 120,
            predicted_tick: 122,
            reconciliations: 3,
            late_inputs: 1,
            last_error: None,
        };
        let line = format_coop_hud_line(&stats);
        assert_eq!(line, "COOP ALICE_01 S:120 P:122 R:3 L:1");

        // Long peer names are bounded so the HUD box stays compact
        let long_stats = super::super::CoopStats {
            peer: "very_long_peer_name_exceeding_cap".into(),
            ..stats.clone()
        };
        assert_eq!(
            format_coop_hud_line(&long_stats),
            "COOP VERY_LONG_PE S:120 P:122 R:3 L:1"
        );

        let perf = PerfOverlay {
            enabled: true,
            frame_ms: 16.6,
            tick_ms: 0.5,
            ..Default::default()
        };
        let size = [420, 160];
        let mut without_coop = vec![0u8; (size[0] * size[1] * 4) as usize];
        let mut with_coop = vec![0u8; (size[0] * size[1] * 4) as usize];
        stamp_perf_overlay(&mut without_coop, size, &perf, 12, None, None, None);
        stamp_perf_overlay(&mut with_coop, size, &perf, 12, None, Some(&stats), None);

        let count_glyphs = |buf: &[u8]| {
            let (pixels, _) = buf.as_chunks::<4>();
            pixels
                .iter()
                .filter(|px| **px == [235, 248, 255, 255])
                .count()
        };
        assert!(
            count_glyphs(&with_coop) > count_glyphs(&without_coop),
            "expected co-op HUD line to stamp additional glyph pixels"
        );

        // Tiny surface with co-op stats must not panic
        let mut tiny = vec![0u8; 4];
        stamp_perf_overlay(&mut tiny, [1, 1], &perf, 1, None, Some(&stats), None);

        // Hot-reload HUD line formats cleanly and stamps additional glyph pixels
        let reload_stats = super::super::HotReloadStats {
            watched_path: "scenes/main.scene.json".into(),
            reloads_succeeded: 4,
            reloads_failed: 1,
            last_status: Some("tick 0".into()),
            last_error: None,
        };
        assert_eq!(
            super::format_hot_reload_hud_line(&reload_stats),
            "HOTRELOAD OK:4 ERR:1"
        );
        let mut with_reload = vec![0u8; (size[0] * size[1] * 4) as usize];
        stamp_perf_overlay(
            &mut with_reload,
            size,
            &perf,
            12,
            None,
            None,
            Some(&reload_stats),
        );
        assert!(
            count_glyphs(&with_reload) > count_glyphs(&without_coop),
            "expected hot-reload HUD line to stamp additional glyph pixels"
        );
        stamp_perf_overlay(&mut tiny, [1, 1], &perf, 1, None, None, Some(&reload_stats));
    }
}
