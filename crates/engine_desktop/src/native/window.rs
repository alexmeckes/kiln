use super::{Options, PageLoader, PlayerRuntime, data_dir, resources::Resources};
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
    window::{Window, WindowBuilder},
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
    Step,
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
    Active,
    Pages {
        candidate: Option<PlayerRuntime>,
        guard: String,
    },
}

struct Player {
    resources: Resources,
    pages: PageLoader,
    page_suspended: bool,
    pending: Option<PendingAdmission>,
    pending_record: Option<Value>,
    runtime: PlayerRuntime,
    presentation: engine_runtime::presentation::PresentationHistory,
    presentation_alpha: f32,
    renderer: SceneRenderer,
    window: Arc<Window>,
    device_recoveries: u8,
    recovery_clock_reset: bool,
    audio: NativeAudio,
    ui: NativeUi,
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
    capture_trace: bool,
    strict_trace: bool,
    trace_bytes: usize,
    trace_truncated: bool,
    physical_keys: u64,
    physical_clicks: u64,
    rejected_save_controls: u64,
    last_save_error: Option<String>,
}

impl Player {
    fn paused(&self) -> bool {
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
        if !self.capture_trace || self.trace_truncated {
            return Ok(());
        }
        let entry = json!({"operation":operation,"ui_focus":self.ui.focused(),"ui_modal":self.ui.frame_modal(),"ui_stats":self.ui.stats(),"state":self.runtime.observation()?,"resources":self.resources.ledger.status(),"audio":self.audio.stats()});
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

    fn step(&mut self, record: bool) -> Result<()> {
        if self.page_suspended {
            return Ok(());
        }
        self.refresh_pointer_world()?;
        let ui = self.ui.take_input(self.runtime.engine().world())?;
        self.input.set_modal_captured(self.ui.modal_active());
        let mapped =
            self.input
                .sample(self.runtime.engine().world(), ui, self.ui.input_captured())?;
        let skipped = self.host_paused && self.runtime.engine().player_controls().is_none();
        if !skipped {
            self.runtime.step(mapped.clone())?;
            self.activate_pending_world()?;
            self.presentation.observe(self.runtime.engine());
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
            let mut operation = json!({"op":"step","input":mapped});
            if skipped {
                operation["host_paused"] = json!(true);
            }
            self.pending_record = Some(operation);
        }
        if self.pending.is_none() {
            self.sync_audio()?;
            if let Some(operation) = self.pending_record.take() {
                self.record(operation)?;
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
        if let Some(operation) = self.pending_record.take() {
            self.record(operation)?;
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
            Some(PendingAdmission::Load(candidate, _)) => candidate.engine(),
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
            Some(PendingAdmission::Load(candidate, _)) => {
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
                    PendingAdmission::Pages { candidate, .. } => {
                        self.runtime = candidate.unwrap();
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
                if self.strict_trace || matches!(pending, PendingAdmission::Active) {
                    return Err(error);
                }
                self.reject_save_control(&error)?;
            }
        }
        if let Some(operation) = self.pending_record.take() {
            self.record(operation)?;
        }
        Ok(())
    }

    fn accept_devices(&mut self, devices: PreparedDevices, camera: CameraPlacement) -> Result<()> {
        self.presentation.set_enabled(true, self.runtime.engine());
        self.presentation.snap(self.runtime.engine());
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
                    self.pending_record = Some(json!(op));
                }
                if *cancel {
                    if self.pending.is_some() {
                        self.advance_pages()?;
                    }
                    self.cancel_admission()?;
                } else if self.pending.is_none()
                    && let Some(operation) = self.pending_record.take()
                {
                    self.record(operation)?;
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
                        self.pending_record = Some(operation);
                    }
                }
            }
            Operation::Pause { paused } => {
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
                self.reset_capture();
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
        if self.pending.is_some() {
            return Err("Resource admission is still pending".into());
        }
        let mut candidate = self.runtime.read_slot(&self.store, &self.app_id)?;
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
        self.host_paused = self.runtime.engine().player_controls().is_none();
        self.accept_devices(devices, camera)?;
        if record {
            self.record(json!({"op":"load"}))?;
        }
        Ok(())
    }

    fn key(&mut self, code: &str, down: bool, repeat: bool) -> Result<()> {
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
        if code == "Escape" {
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
                "Escape" => Some(Operation::Pause {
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
        match self.key(code, down, repeat) {
            Ok(()) => {
                if storage_control {
                    self.last_save_error = None;
                }
                Ok(())
            }
            Err(error) if storage_control => self.reject_save_control(&error),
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
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(self.window.clone())
            .map_err(|e| e.to_string())?;
        let mut candidate =
            pollster::block_on(SceneRenderer::create_native(instance, surface, physical))?;
        candidate.set_grid(false);
        candidate.set_gizmos(false);
        candidate.set_camera(&self.renderer.camera_json())?;
        candidate.set_logical_size([self.size[0] as f32, self.size[1] as f32])?;
        self.resources.reconstruct_gpu(&mut candidate)?;
        pollster::block_on(
            candidate.prepare_scene_render_pipeline(self.runtime.engine().presentation_ref())?,
        )?;
        if !matches!(candidate.status(), engine_render::RenderStatus::Ready) {
            return Err("Replacement GPU was lost during admission".into());
        }
        // No runtime, input, audio, UI capture or save object is replaced.
        self.renderer = candidate;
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
        NativeInput::validate(engine.world())?;
        let has_anchors = !engine
            .world()
            .query::<engine_features::UiWorldAnchor>()
            .is_empty();
        let sample = self
            .presentation
            .sample(engine, self.presentation_alpha, has_anchors)?;
        let camera = self.presentation.camera(engine, self.presentation_alpha)?;
        self.renderer.set_scene_camera(&sample.entities, camera);
        let projections = world_ui_projections(&self.renderer, engine, sample.matrices.as_ref())?;
        let device = ui_device(&self.window, self.pinned_surface, self.pixel_fit);
        self.ui.set_device(Some(device.clone()));
        let frame = self.ui.render_with_projected_images(
            engine.world(),
            self.size[0],
            self.size[1],
            &self.resources.ui_images,
            &projections,
        )?;
        self.renderer
            .set_ui_views(frame.layout.view_surfaces(self.scale as f32)?)?;
        let overlay = frame.surface_overlay(device.surface);
        self.renderer
            .set_ui_overlay_nearest(frame.bitmap_text || overlay.oversized);
        self.renderer
            .set_ui_overlay(overlay.size[0], overlay.size[1], &overlay.rgba)?;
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
            window.set_title(&window_title(
                &self.title,
                paused,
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
            Operation::Step => self.player.step(true),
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
        } else if self.player.focused && self.player.visible {
            self.accumulator += now.duration_since(self.last);
            self.max_backlog_seconds = self.max_backlog_seconds.max(self.accumulator.as_secs_f64());
            let dt = Duration::from_secs_f64(FIXED_DT);
            // Ordinary OS stalls/window dragging must not close a game. Retain
            // elapsed time, but let queued input/window events run between batches.
            for _ in 0..8 {
                if self.accumulator < dt {
                    break;
                }
                self.player.step(false)?;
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
            self.player.draw()?;
            self.frames += 1;
        }
        Ok(finished)
    }

    fn finish(&mut self, mut failure: Option<String>) -> i32 {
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
                "frames":self.frames, "presented_frames":self.player.renderer.frame_count(),
                "device_recoveries":self.player.device_recoveries,
                "renderer":serde_json::from_str::<Value>(&self.player.renderer.capabilities_json()).unwrap_or(Value::Null),
                "ui":NativeUi::capabilities(), "ui_stats":self.player.ui.stats(), "audio":self.player.audio.stats(), "trace":self.player.trace,
                "trace_bytes":self.player.trace_bytes, "trace_truncated":self.player.trace_truncated,
                "paused":self.player.paused(), "host_pause_fallback":self.player.runtime.engine().player_controls().is_none(),
                "controllers":{"backend":"gilrs","initialized":true,"hardware_tested":false,"connected":self.player.gamepads.connections(),"last_output_error":self.player.gamepads.last_output_error,"rumble_platform_supported":cfg!(target_os = "windows")},
                "physical_key_events":self.player.physical_keys, "physical_mouse_events":self.player.physical_clicks,
                "rejected_save_controls":self.player.rejected_save_controls, "last_save_error":self.player.last_save_error,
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
    let mapping = serde_json::from_str::<Value>(&player.renderer.viewport_mapping_json())
        .unwrap_or(Value::Null);
    json!({
        "inner_px":[inner.width, inner.height],
        "scale":player.window.scale_factor(),
        "surface_px":mapping["surface"],
        "pinned_surface":player.pinned_surface,
        "monitor":player.window.current_monitor().map(|monitor| {
            let size = monitor.size();
            json!({"size_px":[size.width, size.height], "scale":monitor.scale_factor()})
        }),
    })
}

fn window_title(app_name: &str, paused: bool, error: Option<&str>) -> String {
    let status = if paused { "Paused · " } else { "" };
    let escape = if paused { "Resume" } else { "Pause" };
    let mut title = format!("{app_name} — {status}F5 Save · F9 Load · Esc {escape}");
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

fn read_script(path: Option<&Path>) -> Result<Option<Vec<Operation>>> {
    path.map(|path| {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        if bytes.len() > 1024 * 1024 {
            return Err("Native script exceeds 1 MiB".into());
        }
        let operations: Vec<Operation> =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        if operations.is_empty() || operations.len() > 1024 {
            return Err("Native script requires 1..1024 operations".into());
        }
        Ok(operations)
    })
    .transpose()
}

pub(super) fn run(
    package: VerifiedPackage,
    mut runtime: PlayerRuntime,
    options: Options,
) -> Result<()> {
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
    let script = read_script(options.script.as_deref())?;
    let event_loop = EventLoop::new();
    let title = config.app_name.clone();
    let title_paused = runtime.paused();
    let window = Arc::new(
        WindowBuilder::new()
            .with_title(window_title(&title, title_paused, None))
            .with_inner_size(tao::dpi::LogicalSize::new(
                config.width.min(MAX_LOGICAL_WINDOW_SIDE),
                config.height.min(MAX_LOGICAL_WINDOW_SIDE),
            ))
            .with_min_inner_size(tao::dpi::LogicalSize::new(1, 1))
            .with_max_inner_size(tao::dpi::LogicalSize::new(
                MAX_LOGICAL_WINDOW_SIDE,
                MAX_LOGICAL_WINDOW_SIDE,
            ))
            .build(&event_loop)
            .map_err(|error| error.to_string())?,
    );
    let surface_size = window.inner_size();
    let scale = window.scale_factor();
    let size = logical_size(surface_size.width, surface_size.height, scale)?;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let surface = instance
        .create_surface(window.clone())
        .map_err(|error| error.to_string())?;
    let mut renderer = pollster::block_on(SceneRenderer::create_native(
        instance,
        surface,
        [surface_size.width.max(1), surface_size.height.max(1)],
    ))?;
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
        renderer,
        window: window.clone(),
        device_recoveries: 0,
        recovery_clock_reset: false,
        audio,
        ui: NativeUi::new(),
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
        focused: true,
        visible: true,
        surface_available: true,
        pixel_fit: initial_pixel_fit,
        pixel_fit_stale: true,
        pinned_surface: None,
        host_paused: false,
        trace: Vec::new(),
        capture_trace,
        strict_trace,
        trace_bytes: 0,
        trace_truncated: false,
        physical_keys: 0,
        physical_clicks: 0,
        rejected_save_controls: 0,
        last_save_error: None,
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
}
