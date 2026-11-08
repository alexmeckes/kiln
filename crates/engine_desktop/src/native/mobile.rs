//! Shared mobile device loop. Platform adapters own paths, safe areas and OS
//! lifecycle entry; runtime, input, UI, audio and saves retain one implementation.
use super::{PlayerRuntime, admission, resources::Resources};
use crate::{
    Result, SaveStore, VerifiedPackage,
    native_audio::NativeAudio,
    native_input::NativeInput,
    native_ui::{NativeUi, TouchPhase},
};
use engine_render::SceneRenderer;
use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;
pub(crate) mod lab;
mod lab_profile;
#[cfg(target_os = "android")]
use android::Platform;
#[cfg(target_os = "ios")]
use ios::Platform;
use lab::{Lab, LabEvent, Phase};
#[cfg(target_os = "android")]
pub use winit::platform::android::activity::AndroidApp;
use winit::{
    application::ApplicationHandler,
    event::{TouchPhase as DeviceTouch, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow},
    window::{Window, WindowId},
};
const DT: f64 = 1. / engine_core::TICK_HZ as f64;

// Field order matters: release/join producers and GPU surface before the window.
struct Devices {
    resources: Resources,
    renderer: SceneRenderer,
    audio: NativeAudio,
    ui: NativeUi,
    input: NativeInput,
    window: Arc<Window>,
    size: [u32; 2],
    scale: f64,
    admitted: bool,
    ui_origin: [u32; 2],
    ui_size: [u32; 2],
    overlay: Vec<u8>,
}
struct MobilePlayer {
    platform: Platform,
    lab: Lab,
    retained_window: Option<Arc<Window>>,
    package: VerifiedPackage,
    runtime: PlayerRuntime,
    store: SaveStore,
    devices: Option<Devices>,
    last: Instant,
    accumulator: f64,
    focused: bool,
    failure: Option<String>,
    frames: u64,
    touches: u64,
    resumes: u64,
    loaded: bool,
    restored_checkpoint_hash: Option<String>,
    action_samples: u64,
    initial_checkpoint: engine_core::Checkpoint,
    input_frames: Vec<engine_core::InputState>,
    trace_bytes: usize,
    trace_truncated: bool,
}

/// Android supplies the activity; UIKit enters from the executable's main thread.
#[cfg(target_os = "android")]
pub fn android_entry(app: AndroidApp, factory: Option<engine_runtime::ApplicationFactory>) {
    entry(Platform { app }, factory);
}
#[cfg(target_os = "ios")]
pub fn ios_entry(factory: Option<engine_runtime::ApplicationFactory>) {
    entry(Platform, factory);
}
fn entry(platform: Platform, factory: Option<engine_runtime::ApplicationFactory>) {
    let diagnostic_root = platform.root().ok();
    let result = (|| {
        if let Some(factory) = factory {
            engine_runtime::install_application(factory)?;
        }
        let root = platform.root()?;
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
        let package = platform.package(&root)?;
        let mut lab = Lab::open(&platform, &package);
        if let Some(done) = lab.run_headless(&package) {
            return done;
        }
        let runtime = PlayerRuntime::from_package(&package)?;
        if !matches!(runtime, PlayerRuntime::Scene(_)) {
            return Err("Initial mobile player supports single scenes, not world sessions".into());
        }
        admission::verify_content(&package, &runtime)?;
        let store = SaveStore::open(&root.join("saves"), &package.config.app_id)?;
        let saved = runtime.restore_slot(&store, &package.config.app_id)?;
        let loaded = saved.is_some();
        let runtime = saved.unwrap_or(runtime);
        validate(&runtime)?;
        let restored_checkpoint_hash = loaded
            .then(|| engine_core::canonical_hash(&runtime.engine().checkpoint()?))
            .transpose()?;
        let event_loop = platform.event_loop()?;
        let initial_checkpoint = runtime.engine().checkpoint()?;
        let mut player = MobilePlayer {
            platform,
            lab,
            retained_window: None,
            package,
            runtime,
            store,
            devices: None,
            last: Instant::now(),
            accumulator: 0.,
            focused: false,
            failure: None,
            frames: 0,
            touches: 0,
            resumes: 0,
            loaded,
            restored_checkpoint_hash,
            action_samples: 0,
            initial_checkpoint,
            input_frames: Vec::new(),
            trace_bytes: 0,
            trace_truncated: false,
        };
        event_loop.run_app(&mut player).map_err(|e| e.to_string())?;
        player.failure.map_or(Ok(()), Err)
    })();
    if let Err(error) = result {
        if let Some(root) = diagnostic_root {
            let _ = fs::create_dir_all(&root);
            let _ = fs::write(
                root.join("mobile-report.json"),
                serde_json::json!({"error":error}).to_string(),
            );
        }
        eprintln!("engine-mobile: {error}");
    }
}

fn validate(runtime: &PlayerRuntime) -> Result<()> {
    NativeUi::validate(runtime.engine().world())?;
    NativeInput::validate(runtime.engine().world())?;
    for id in runtime
        .engine()
        .world()
        .query::<engine_features::UiWidget>()
    {
        if runtime
            .engine()
            .world()
            .get::<engine_features::UiWidget>(&id)
            .is_some_and(|widget| {
                matches!(
                    widget.control,
                    engine_features::UiWidgetKind::TextEntry { .. }
                )
            })
        {
            return Err(
                "Mobile text entry requires an unsupported software-keyboard adapter".into(),
            );
        }
    }
    if engine_features::needs_chunk_pages(runtime.engine().world())? {
        return Err("Initial mobile player does not support streamed terrain/tile pages".into());
    }
    Ok(())
}

impl MobilePlayer {
    fn reset_clock(&mut self) {
        self.last = Instant::now();
        self.accumulator = 0.;
    }
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: String) {
        self.lab.lifecycle(LabEvent::Fault(&error));
        self.failure = Some(error);
        self.report();
        self.devices = None;
        event_loop.exit();
    }
    fn report(&self) {
        // A bounded replaceable diagnostic, not game authority. Saves remain in
        // SaveStore, with their original factory/catalog validation on restore.
        let report = serde_json::json!({"runtime":Platform::RUNTIME,"paused":self.runtime.paused(), "error":self.failure,
            "frames":self.frames,"presented_frames":self.devices.as_ref().map(|d|d.renderer.frame_count()),"touch_events":self.touches,"resumes":self.resumes,
            "loaded_save":self.loaded,"restored_checkpoint_hash":self.restored_checkpoint_hash,
            "checkpoint_hash":self.runtime.engine().checkpoint().and_then(|value|engine_core::canonical_hash(&value)).ok(),
            "action_samples":self.action_samples,"focused":self.focused,
            "viewport":self.devices.as_ref().map(|d|serde_json::json!({"logical":d.size,"scale":d.scale,"content_rect":self.platform.content_rect(&d.window)})),
            "renderer":self.devices.as_ref().and_then(|d|serde_json::from_str::<serde_json::Value>(&d.renderer.capabilities_json()).ok()),
            "audio":self.devices.as_ref().map(|d|d.audio.stats()),"tick":self.runtime.engine().tick(),
            "initial_checkpoint":self.initial_checkpoint,"input_frames":self.input_frames,
            "trace_truncated":self.trace_truncated,"state":self.runtime.observation().ok()});
        if let Ok(root) = self.platform.root() {
            match serde_json::to_vec(&report) {
                Ok(bytes) if bytes.len() <= 32 * 1024 * 1024 => {
                    if let Err(error) = fs::write(self.lab.full_report_path(&root), bytes) {
                        eprintln!("engine-mobile report: {error}");
                    }
                }
                _ => eprintln!("engine-mobile report exceeds bound"),
            }
        }
    }
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        if self.devices.is_some() {
            return Ok(());
        }
        let window = match self.retained_window.take() {
            Some(window) => window,
            None => Arc::new(
                event_loop
                    .create_window(
                        Window::default_attributes().with_title(&self.package.config.app_name),
                    )
                    .map_err(|e| e.to_string())?,
            ),
        };
        let pixels = Platform::pixels(&window);
        if pixels.width == 0 || pixels.height == 0 {
            return Ok(());
        }
        let scale = window.scale_factor();
        let size = [
            (pixels.width as f64 / scale).round().max(1.) as u32,
            (pixels.height as f64 / scale).round().max(1.) as u32,
        ];
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| e.to_string())?;
        let mut renderer = pollster::block_on(SceneRenderer::create_native(
            instance,
            surface,
            self.lab.surface_size([pixels.width, pixels.height]),
        ))?;
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer.set_logical_size([size[0] as f32, size[1] as f32])?;
        renderer.frame_scene(
            self.runtime.engine().presentation_ref(),
            engine_features::follow_camera_view(self.runtime.engine().world())?,
        );
        let audio = NativeAudio::open()?;
        let mut resources = Resources::new(self.package.clone())?;
        resources.own_engine("active", self.runtime.engine(), &renderer)?;
        let mut input = NativeInput::default();
        input.reset();
        self.devices = Some(Devices {
            resources,
            renderer,
            audio,
            ui: NativeUi::new(),
            input,
            window,
            size,
            scale,
            admitted: false,
            ui_origin: [0, 0],
            ui_size: [0, 0],
            overlay: Vec::new(),
        });
        self.resumes += 1;
        self.reset_clock();
        Ok(())
    }
    fn frame(&mut self) -> Result<()> {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.lab.frame_begin(now, elapsed, self.accumulator);
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        let pixels = Platform::pixels(&devices.window);
        if pixels.width == 0 || pixels.height == 0 {
            self.accumulator = 0.;
            return Ok(());
        }
        let rect = self.platform.content_rect(&devices.window);
        let Some(viewport) =
            super::mobile_viewport::ui_viewport(devices.size, devices.scale, rect)?
        else {
            self.accumulator = 0.;
            return Ok(());
        };
        if devices.ui_origin != viewport.origin || devices.ui_size != viewport.size {
            devices.ui.cancel_input();
            devices.input.reset();
        }
        devices.ui_origin = viewport.origin;
        devices.ui_size = viewport.size;
        devices
            .resources
            .own_engine("active", self.runtime.engine(), &devices.renderer)?;
        devices
            .resources
            .poll(&mut devices.renderer, &mut devices.audio)?;
        if !devices.resources.ready("active")? {
            self.accumulator = 0.;
            return Ok(());
        }
        validate(&self.runtime)?;
        if !devices.admitted {
            self.accumulator = 0.;
        } else if self.focused {
            self.accumulator = (self.accumulator + elapsed).min(4. * DT);
        } else {
            self.accumulator = 0.;
        }
        while self.accumulator >= DT {
            let ui = devices.ui.take_input(self.runtime.engine().world())?;
            devices.input.set_modal_captured(devices.ui.modal_active());
            let input = devices.input.sample(
                self.runtime.engine().world(),
                ui,
                devices.ui.input_captured(),
            )?;
            let input = self.lab.tape_input(self.runtime.engine().tick(), input);
            if input.actions.values().any(|value| *value != 0.) {
                self.action_samples += 1;
            }
            let bytes = serde_json::to_vec(&input).map_err(|e| e.to_string())?.len();
            if !self.trace_truncated
                && self.input_frames.len() < 4096
                && self.trace_bytes + bytes <= 2 * 1024 * 1024
                && self.lab.trace_inputs()
            {
                self.trace_bytes += bytes;
                self.input_frames.push(input.clone());
            } else {
                self.trace_truncated = true;
            }
            let paused = self.runtime.paused();
            self.lab.step(&mut self.runtime, input)?;
            if self.runtime.paused() != paused {
                devices.ui.cancel_input();
                devices.input.reset();
            }
            self.accumulator -= DT;
        }
        devices
            .resources
            .own_engine("active", self.runtime.engine(), &devices.renderer)?;
        devices
            .resources
            .start(&mut devices.renderer, &mut devices.audio)?;
        if !devices.resources.ready("active")? {
            self.accumulator = 0.;
            return Ok(());
        }
        let engine = self.runtime.engine();
        let ui_surface = viewport
            .size
            .map(|v| (f64::from(v) * devices.scale).round().max(1.) as u32);
        devices.ui.set_device(Some(engine_features::UiLayoutDevice {
            surface: ui_surface,
            scale: devices.scale as f32,
            pixel_k: None,
            align: [0; 2],
        }));
        let t = self.lab.stamp();
        let frame = devices.ui.render_with_images(
            engine.world(),
            viewport.size[0],
            viewport.size[1],
            &devices.resources.ui_images,
        )?;
        self.lab.time(Phase::Ui, t);
        let t = self.lab.stamp();
        let mut surfaces = frame.layout.view_surfaces(devices.scale as f32)?;
        let origin = viewport.origin.map(|v| v as f32 * devices.scale as f32);
        for surface in &mut surfaces {
            for rect in std::iter::once(&mut surface.rect)
                .chain(std::iter::once(&mut surface.clip))
                .chain(surface.masks.iter_mut().map(|m| &mut m.rect))
            {
                rect[0] += origin[0];
                rect[1] += origin[1];
            }
        }
        devices.renderer.set_ui_views(surfaces)?;
        devices.renderer.set_ui_overlay_nearest(frame.bitmap_text);
        if frame.layout.grid.is_some() {
            let surface = [pixels.width, pixels.height];
            let safe = frame.surface_rgba(ui_surface)?;
            devices
                .overlay
                .resize(surface[0] as usize * surface[1] as usize * 4, 0);
            devices.overlay.fill(0);
            let origin = viewport
                .origin
                .map(|v| (f64::from(v) * devices.scale).round() as u32);
            for y in 0..ui_surface[1].min(surface[1].saturating_sub(origin[1])) {
                let columns = ui_surface[0].min(surface[0].saturating_sub(origin[0])) as usize;
                let target = (((y + origin[1]) * surface[0] + origin[0]) * 4) as usize;
                let source = (y * ui_surface[0] * 4) as usize;
                devices.overlay[target..target + columns * 4]
                    .copy_from_slice(&safe[source..source + columns * 4]);
            }
            devices
                .renderer
                .set_ui_overlay(surface[0], surface[1], &devices.overlay)?;
        } else {
            devices
                .overlay
                .resize(devices.size[0] as usize * devices.size[1] as usize * 4, 0);
            devices.overlay.fill(0);
            let stride = devices.size[0] as usize * 4;
            let row_bytes = frame.width as usize * 4;
            for row in 0..frame.height as usize {
                let offset =
                    (row + viewport.origin[1] as usize) * stride + viewport.origin[0] as usize * 4;
                devices.overlay[offset..offset + row_bytes]
                    .copy_from_slice(&frame.rgba[row * row_bytes..(row + 1) * row_bytes]);
            }
            devices
                .renderer
                .set_ui_overlay(devices.size[0], devices.size[1], &devices.overlay)?;
        }
        self.lab.time(Phase::Upload, t);
        let t = self.lab.stamp();
        devices.renderer.set_scene_camera(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())?,
        );
        devices.renderer.set_presentation_tick(engine.tick(), 0.)?;
        devices.renderer.set_presentation_time(
            (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32,
        )?;
        if !devices
            .renderer
            .render_pipeline_ready(engine.presentation_ref())
        {
            pollster::block_on(
                devices
                    .renderer
                    .prepare_scene_render_pipeline(engine.presentation_ref())?,
            )?;
        }
        devices
            .audio
            .sync(engine.world(), DT, !self.focused || self.runtime.paused())?;
        devices.renderer.draw_entities_with_trails(
            engine.presentation_ref(),
            &engine_features::extract_particles(engine.world())?,
            &engine_features::extract_trails(engine.world())?,
        )?;
        self.lab.time(Phase::Render, t);
        devices.admitted = true;
        self.frames += 1;
        self.lab
            .frame_end(self.accumulator, || devices.renderer.capabilities_json());
        if self.lab.full_report_due(self.frames) {
            self.report();
        }
        Ok(())
    }
}
impl ApplicationHandler for MobilePlayer {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(error) = self.open(event_loop) {
            self.fail(event_loop, error);
        }
        self.lab.lifecycle(LabEvent::Resumed);
        #[cfg(target_os = "ios")]
        {
            self.focused = self.devices.is_some();
        }
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        // Drop the surface before returning Android's suspension callback. No
        // background-time catch-up; native workers join before their owner dies.
        // UIKit keeps its key window across resign-active notifications. Release
        // GPU/audio/workers now, but reuse that window when becoming active again.
        self.lab.lifecycle(LabEvent::Suspended);
        if Platform::RETAIN_WINDOW {
            self.retained_window = self.devices.as_ref().map(|d| d.window.clone());
        }
        self.devices = None;
        self.focused = false;
        self.reset_clock();
        if let Err(error) = self
            .runtime
            .write_slot(&self.store, &self.package.config.app_id)
        {
            self.fail(event_loop, error);
        } else {
            self.report();
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let result = (|| -> Result<()> {
            match event {
                WindowEvent::CloseRequested => {
                    self.suspended(event_loop);
                    event_loop.exit();
                }
                WindowEvent::Focused(focus) => {
                    self.focused = focus;
                    self.lab.lifecycle(LabEvent::Focused(focus));
                    self.reset_clock();
                    if let Some(devices) = &mut self.devices {
                        devices.ui.cancel_input();
                        devices.input.reset();
                        devices.audio.sync(
                            self.runtime.engine().world(),
                            DT,
                            !focus || self.runtime.paused(),
                        )?;
                    }
                }
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    self.reset_clock();
                    if let Some(devices) = &mut self.devices {
                        let pixels = Platform::pixels(&devices.window);
                        if pixels.width == 0 || pixels.height == 0 {
                            devices.admitted = false;
                            self.lab.lifecycle(LabEvent::SurfaceLost);
                            devices.ui.cancel_input();
                            devices.input.reset();
                            devices
                                .audio
                                .sync(self.runtime.engine().world(), DT, true)?;
                        } else {
                            devices.scale = devices.window.scale_factor();
                            let size = [
                                (pixels.width as f64 / devices.scale).round().max(1.) as u32,
                                (pixels.height as f64 / devices.scale).round().max(1.) as u32,
                            ];
                            if size != devices.size {
                                devices.ui.cancel_input();
                                devices.input.reset();
                            }
                            devices.size = size;
                            let [width, height] =
                                self.lab.surface_size([pixels.width, pixels.height]);
                            devices.renderer.resize(width, height)?;
                            self.lab.lifecycle(LabEvent::SurfaceRestored);
                            devices
                                .renderer
                                .set_logical_size([size[0] as f32, size[1] as f32])?;
                        }
                    }
                }
                WindowEvent::Touch(touch) if self.focused => {
                    if let Some(devices) = &mut self.devices
                        && devices.admitted
                    {
                        let phase = match touch.phase {
                            DeviceTouch::Started => TouchPhase::Started,
                            DeviceTouch::Moved => TouchPhase::Moved,
                            DeviceTouch::Ended => TouchPhase::Ended,
                            DeviceTouch::Cancelled => TouchPhase::Cancelled,
                        };
                        self.lab.touch(phase);
                        devices.ui.touch(
                            touch.id,
                            phase,
                            [
                                (touch.location.x / devices.scale) as f32
                                    - devices.ui_origin[0] as f32,
                                (touch.location.y / devices.scale) as f32
                                    - devices.ui_origin[1] as f32,
                            ],
                        );
                        self.touches += 1;
                    }
                }
                WindowEvent::RedrawRequested => self.frame()?,
                _ => {}
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.fail(event_loop, error);
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(devices) = &self.devices {
            devices.window.request_redraw();
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}
