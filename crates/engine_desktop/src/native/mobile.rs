//! Android device host. Runtime/checkpoints, resource workers, UI mapping and
//! audio mixing are shared with desktop; Android owns only device lifetimes.
use super::{PlayerRuntime, admission, resources::Resources};
use crate::{
    DesktopConfig, Result, SaveStore, VerifiedPackage,
    native_audio::NativeAudio,
    native_input::NativeInput,
    native_ui::{NativeUi, TouchPhase},
};
use engine_render::SceneRenderer;
use std::{
    ffi::CString,
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use winit::platform::android::EventLoopBuilderExtAndroid;
pub use winit::platform::android::activity::AndroidApp;
use winit::{
    application::ApplicationHandler,
    event::{TouchPhase as DeviceTouch, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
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
    app: AndroidApp,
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

/// Install the selected factory before reading any authored data. No game
/// callbacks run on Android's JVM/UI thread or in an audio/device callback.
pub fn android_entry(app: AndroidApp, factory: Option<engine_runtime::ApplicationFactory>) {
    let result = (|| {
        if let Some(factory) = factory {
            engine_runtime::install_application(factory)?;
        }
        let root = app
            .internal_data_path()
            .ok_or("Android private storage unavailable")?;
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
        let package = unpack(&app, &root)?;
        let runtime = PlayerRuntime::from_package(&package)?;
        if !matches!(runtime, PlayerRuntime::Scene(_)) {
            return Err("Initial Android player supports single scenes, not world sessions".into());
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
        let event_loop = EventLoop::builder()
            .with_android_app(app.clone())
            .build()
            .map_err(|e| e.to_string())?;
        let initial_checkpoint = runtime.engine().checkpoint()?;
        let mut player = MobilePlayer {
            app,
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
        eprintln!("engine-mobile: {error}");
    }
}

fn validate(runtime: &PlayerRuntime) -> Result<()> {
    NativeUi::validate(runtime.engine().world())?;
    NativeInput::validate(runtime.engine().world())?;
    if engine_features::needs_chunk_pages(runtime.engine().world())? {
        return Err("Initial Android player does not support streamed terrain/tile pages".into());
    }
    Ok(())
}

fn unpack(app: &AndroidApp, root: &Path) -> Result<VerifiedPackage> {
    let read = |path: &str, limit: usize| -> Result<Vec<u8>> {
        let name = CString::new(path).map_err(|e| e.to_string())?;
        let mut asset = app
            .asset_manager()
            .open(&name)
            .ok_or_else(|| format!("Missing APK asset {path}"))?;
        if asset.length() > limit {
            return Err(format!("APK asset exceeds bound: {path}"));
        }
        Ok(asset.buffer().map_err(|e| e.to_string())?.to_vec())
    };
    let config_bytes = read("desktop.json", 8 * 1024 * 1024)?;
    let config: DesktopConfig = serde_json::from_slice(&config_bytes).map_err(|e| e.to_string())?;
    config.validate()?;
    // Private content cache is separated from saves and keyed to complete content.
    let directory = root.join(format!("content-{}", crate::digest(&config_bytes)));
    crate::package::reject_symlinks(root)?;
    if !directory.exists() {
        let staging = tempfile::Builder::new()
            .prefix(".engine-mobile-stage-")
            .tempdir_in(root)
            .map_err(|e| e.to_string())?;
        let player = staging.path().join("player");
        fs::create_dir(&player).map_err(|e| e.to_string())?;
        for payload in &config.payloads {
            let bytes = read(&format!("player/{}", payload.path), 128 * 1024 * 1024)?;
            if bytes.len() as u64 != payload.bytes || crate::digest(&bytes) != payload.sha256 {
                return Err(format!("APK content hash mismatch: {}", payload.path));
            }
            let path = player.join(&payload.path);
            fs::create_dir_all(path.parent().ok_or("Missing payload parent")?)
                .map_err(|e| e.to_string())?;
            fs::write(path, bytes).map_err(|e| e.to_string())?;
        }
        fs::write(staging.path().join("desktop.json"), config_bytes).map_err(|e| e.to_string())?;
        crate::verify_native_package(&staging.path().join("desktop.json"), &player)?;
        fs::rename(staging.path(), &directory).map_err(|e| e.to_string())?;
    }
    let package =
        crate::verify_native_package(&directory.join("desktop.json"), &directory.join("player"))?;
    // Only this host's private immutable cache is retired. Saves are independent.
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let old_content = name
            .strip_prefix("content-")
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
        if entry.path() != directory && (old_content || name.starts_with(".engine-mobile-stage-")) {
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                return Err("Unexpected mobile content cache entry".into());
            }
            fs::remove_dir_all(entry.path()).map_err(|e| e.to_string())?;
        }
    }
    Ok(package)
}

impl MobilePlayer {
    fn reset_clock(&mut self) {
        self.last = Instant::now();
        self.accumulator = 0.;
    }
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: String) {
        self.failure = Some(error);
        self.report();
        self.devices = None;
        event_loop.exit();
    }
    fn report(&self) {
        // A bounded replaceable diagnostic, not game authority. Saves remain in
        // SaveStore, with their original factory/catalog validation on restore.
        let report = serde_json::json!({"runtime":"android-native", "error":self.failure,
            "frames":self.frames,"presented_frames":self.devices.as_ref().map(|d|d.renderer.frame_count()),"touch_events":self.touches,"resumes":self.resumes,
            "loaded_save":self.loaded,"restored_checkpoint_hash":self.restored_checkpoint_hash,
            "checkpoint_hash":self.runtime.engine().checkpoint().and_then(|value|engine_core::canonical_hash(&value)).ok(),
            "action_samples":self.action_samples,"focused":self.focused,
            "viewport":self.devices.as_ref().map(|d|serde_json::json!({"logical":d.size,"scale":d.scale,"content_rect":[self.app.content_rect().left,self.app.content_rect().top,self.app.content_rect().right,self.app.content_rect().bottom]})),
            "renderer":self.devices.as_ref().and_then(|d|serde_json::from_str::<serde_json::Value>(&d.renderer.capabilities_json()).ok()),
            "audio":self.devices.as_ref().map(|d|d.audio.stats()),"tick":self.runtime.engine().tick(),
            "initial_checkpoint":self.initial_checkpoint,"input_frames":self.input_frames,
            "trace_truncated":self.trace_truncated,"state":self.runtime.observation().ok()});
        if let Some(root) = self.app.internal_data_path() {
            match serde_json::to_vec(&report) {
                Ok(bytes) if bytes.len() <= 32 * 1024 * 1024 => {
                    if let Err(error) = fs::write(root.join("mobile-report.json"), bytes) {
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
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes().with_title(&self.package.config.app_name),
                )
                .map_err(|e| e.to_string())?,
        );
        let pixels = window.inner_size();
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
            [pixels.width, pixels.height],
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
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        let pixels = devices.window.inner_size();
        if pixels.width == 0 || pixels.height == 0 {
            self.accumulator = 0.;
            return Ok(());
        }
        let rect = self.app.content_rect();
        let Some(viewport) = super::mobile_viewport::ui_viewport(
            devices.size,
            devices.scale,
            [rect.left, rect.top, rect.right, rect.bottom],
        )?
        else {
            self.accumulator = 0.;
            return Ok(());
        };
        if devices.ui_origin != viewport.origin || devices.ui_size != viewport.size {
            devices.ui.clear_input();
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
            let input = devices
                .input
                .sample(self.runtime.engine().world(), ui, false)?;
            if input.actions.values().any(|value| *value != 0.) {
                self.action_samples += 1;
            }
            let bytes = serde_json::to_vec(&input).map_err(|e| e.to_string())?.len();
            if !self.trace_truncated
                && self.input_frames.len() < 4096
                && self.trace_bytes + bytes <= 2 * 1024 * 1024
            {
                self.trace_bytes += bytes;
                self.input_frames.push(input.clone());
            } else {
                self.trace_truncated = true;
            }
            let paused = self.runtime.paused();
            self.runtime.step(input)?;
            if self.runtime.paused() != paused {
                devices.ui.clear_input();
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
        let frame = devices
            .ui
            .render(engine.world(), viewport.size[0], viewport.size[1])?;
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
        devices.renderer.set_scene_camera(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())?,
        );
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
        devices.admitted = true;
        self.frames += 1;
        if self.frames == 1 || self.frames.is_multiple_of(120) {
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
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        // Drop the surface before returning Android's suspension callback. No
        // background-time catch-up; native workers join before their owner dies.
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
                    self.reset_clock();
                    if let Some(devices) = &mut self.devices {
                        devices.ui.clear_input();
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
                        let pixels = devices.window.inner_size();
                        if pixels.width == 0 || pixels.height == 0 {
                            devices.admitted = false;
                            devices.ui.clear_input();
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
                                devices.ui.clear_input();
                                devices.input.reset();
                            }
                            devices.size = size;
                            devices.renderer.resize(pixels.width, pixels.height)?;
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
