//! Scene-lifecycle iOS host. A Swift `UIWindowSceneDelegate` shell owns UIKit, the
//! view's `CAMetalLayer`, the display link and touches; this module owns everything
//! below them, with the runtime, renderer, UI, audio and save behaviour of
//! `mobile.rs`. It exists because the winit host does not launch on the iOS 27 SDK
//! (UIScene is required). Temporary by design: MH-02a (MobileCore) and MH-03a (the
//! iOS host template) absorb it.
//!
//! `mobile.rs` keeps its loop private, so each piece reused from it is duplicated
//! here and marked `dup:` with its origin, for MH-02a to fold back into one place.
use super::{
    PlayerRuntime, admission,
    mobile::lab::{Lab, LabEvent, Phase},
    mobile_viewport::ui_viewport,
    resources::Resources,
};
use crate::{
    Result, SaveStore, VerifiedPackage,
    native_audio::NativeAudio,
    native_input::NativeInput,
    native_ui::{NativeUi, TouchPhase},
};
use engine_render::SceneRenderer;
use engine_runtime::ApplicationFactory;
use std::{cell::Cell, ffi::c_void, fs, path::PathBuf, ptr::NonNull, time::Instant};

// dup: mobile.rs DT
const DT: f64 = 1. / engine_core::TICK_HZ as f64;
// dup: ios::Platform::RUNTIME. The checkers key on it.
const RUNTIME: &str = "ios-native";

thread_local! {
    // `install_application` errors on a second install per thread, and a scene that
    // disconnects and reconnects starts a second host on the same main thread.
    static FACTORY_INSTALLED: Cell<bool> = const { Cell::new(false) };
}

/// UIScene lifecycle notifications, numbered as `engine_scene_lifecycle` passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleEvent {
    WillResignActive,
    DidEnterBackground,
    WillEnterForeground,
    DidBecomeActive,
    DidDisconnect,
}
impl LifecycleEvent {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::WillResignActive,
            1 => Self::DidEnterBackground,
            2 => Self::WillEnterForeground,
            3 => Self::DidBecomeActive,
            4 => Self::DidDisconnect,
            _ => return None,
        })
    }
}
/// `engine_scene_touch` phases: 0 began, 1 moved, 2 ended, 3 cancelled.
pub fn touch_phase_from_code(code: u32) -> Option<TouchPhase> {
    Some(match code {
        0 => TouchPhase::Started,
        1 => TouchPhase::Moved,
        2 => TouchPhase::Ended,
        3 => TouchPhase::Cancelled,
        _ => return None,
    })
}

// Field order matters: release/join producers and the GPU surface first.
struct Devices {
    resources: Resources,
    renderer: SceneRenderer,
    audio: NativeAudio,
    ui: NativeUi,
    input: NativeInput,
    size: [u32; 2],
    scale: f64,
    admitted: bool,
    ui_origin: [u32; 2],
    ui_size: [u32; 2],
    overlay: Vec<u8>,
}

pub struct SceneHost {
    root: PathBuf,
    /// The lab hooks of `mobile.rs`, at the same events (SPK-2); inactive without a request.
    lab: Lab,
    layer: NonNull<c_void>,
    /// Drawable size in pixels, kept while suspended so resume admits at the current size.
    pixels: [u32; 2],
    scale: f64,
    /// Safe-area insets in points: top, left, bottom, right.
    insets: [f64; 4],
    package: VerifiedPackage,
    runtime: PlayerRuntime,
    store: SaveStore,
    devices: Option<Devices>,
    last: Option<f64>,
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

// dup: ios::Platform::root
fn data_root() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").ok_or("Missing iOS data container")?)
            .join("Library/Application Support/engine"),
    )
}
// dup: ios::Platform::package
fn package() -> Result<VerifiedPackage> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let resources = executable
        .parent()
        .ok_or("Missing app bundle")?
        .join("EngineContent");
    crate::verify_native_package(&resources.join("desktop.json"), &resources.join("player"))
}
// dup: mobile.rs validate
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
/// The safe area as a window-relative pixel rectangle, the shape `ui_viewport` takes.
/// Counterpart of `ios::Platform::content_rect`, which reads winit's inner rectangle.
fn content_rect(pixels: [u32; 2], scale: f64, insets: [f64; 4]) -> [i32; 4] {
    let [top, left, bottom, right] = insets;
    [
        (left * scale).round() as i32,
        (top * scale).round() as i32,
        pixels[0] as i32 - (right * scale).round() as i32,
        pixels[1] as i32 - (bottom * scale).round() as i32,
    ]
}
fn logical_size(pixels: [u32; 2], scale: f64) -> [u32; 2] {
    [
        (pixels[0] as f64 / scale).round().max(1.) as u32,
        (pixels[1] as f64 / scale).round().max(1.) as u32,
    ]
}

impl SceneHost {
    /// Verify the package, restore the saved slot and admit the devices on `layer`.
    /// A failure is written to `mobile-report.json` like the winit host's entry.
    ///
    /// # Safety
    /// `layer` must be the host view's live `CAMetalLayer`. The shell keeps it alive
    /// until after the `DidDisconnect` notification, because the host re-creates its
    /// surface from it each time the scene becomes active.
    pub unsafe fn start(
        layer: NonNull<c_void>,
        size_px: [u32; 2],
        scale: f64,
        factory: Option<ApplicationFactory>,
    ) -> Result<Self> {
        let root = data_root()?;
        let result = Self::prepare(root.clone(), layer, size_px, scale, factory);
        if let Err(error) = &result {
            let _ = fs::create_dir_all(&root);
            let _ = fs::write(
                root.join("mobile-report.json"),
                serde_json::json!({"error":error}).to_string(),
            );
            eprintln!("engine-mobile: {error}");
        }
        result
    }
    // dup: the setup half of mobile.rs `entry`
    fn prepare(
        root: PathBuf,
        layer: NonNull<c_void>,
        pixels: [u32; 2],
        scale: f64,
        factory: Option<ApplicationFactory>,
    ) -> Result<Self> {
        if pixels.contains(&0) || !scale.is_finite() || scale <= 0. {
            return Err("Scene surface needs a positive size and scale".into());
        }
        if let Some(factory) = factory
            && !FACTORY_INSTALLED.with(Cell::get)
        {
            engine_runtime::install_application(factory)?;
            FACTORY_INSTALLED.with(|installed| installed.set(true));
        }
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
        let package = package()?;
        let mut lab = Lab::open_scene(&package);
        if let Some(done) = lab.run_headless(&package) {
            return Err(done
                .err()
                .unwrap_or_else(|| "lab headless run ended".into()));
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
        let initial_checkpoint = runtime.engine().checkpoint()?;
        let mut host = Self {
            root,
            lab,
            layer,
            pixels,
            scale,
            insets: [0.; 4],
            package,
            runtime,
            store,
            devices: None,
            last: None,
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
        host.open()?;
        Ok(host)
    }

    fn reset_clock(&mut self) {
        self.last = None;
        self.accumulator = 0.;
    }
    /// Record a failure: report it and release the devices. The host then ignores
    /// every call, as the winit host's event loop stops after `fail`.
    pub fn fail(&mut self, error: String) {
        eprintln!("engine-mobile: {error}");
        self.lab.lifecycle(LabEvent::Fault(&error));
        self.failure = Some(error);
        self.report();
        self.devices = None;
    }
    // dup: mobile.rs report (same keys, same cadence)
    fn report(&self) {
        // A bounded replaceable diagnostic, not game authority. Saves remain in
        // SaveStore, with their original factory/catalog validation on restore.
        let report = serde_json::json!({"runtime":RUNTIME,"paused":self.runtime.paused(), "error":self.failure,
            "frames":self.frames,"presented_frames":self.devices.as_ref().map(|d|d.renderer.frame_count()),"touch_events":self.touches,"resumes":self.resumes,
            "loaded_save":self.loaded,"restored_checkpoint_hash":self.restored_checkpoint_hash,
            "checkpoint_hash":self.runtime.engine().checkpoint().and_then(|value|engine_core::canonical_hash(&value)).ok(),
            "action_samples":self.action_samples,"focused":self.focused,
            "viewport":self.devices.as_ref().map(|d|serde_json::json!({"logical":d.size,"scale":d.scale,"content_rect":content_rect(self.pixels, self.scale, self.insets)})),
            "renderer":self.devices.as_ref().and_then(|d|serde_json::from_str::<serde_json::Value>(&d.renderer.capabilities_json()).ok()),
            "audio":self.devices.as_ref().map(|d|d.audio.stats()),"tick":self.runtime.engine().tick(),
            "initial_checkpoint":self.initial_checkpoint,"input_frames":self.input_frames,
            "trace_truncated":self.trace_truncated,"state":self.runtime.observation().ok()});
        match serde_json::to_vec(&report) {
            Ok(bytes) if bytes.len() <= 32 * 1024 * 1024 => {
                if let Err(error) = fs::write(self.lab.full_report_path(&self.root), bytes) {
                    eprintln!("engine-mobile report: {error}");
                }
            }
            _ => eprintln!("engine-mobile report exceeds bound"),
        }
    }
    // dup: mobile.rs open, with the surface built from the view's CAMetalLayer
    fn open(&mut self) -> Result<()> {
        if self.devices.is_some() {
            return Ok(());
        }
        let [width, height] = self.pixels;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let scale = self.scale;
        let size = logical_size(self.pixels, scale);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        // SAFETY: `start` requires the layer to outlive the host; the surface retains it too.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
                self.layer.as_ptr(),
            ))
        }
        .map_err(|e| e.to_string())?;
        let mut renderer = pollster::block_on(SceneRenderer::create_native(
            instance,
            surface,
            self.lab.surface_size([width, height]),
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

    /// One display-link callback. `timestamp_s` is on the display link's monotonic
    /// clock; ticks use its deltas, so a pause or a backwards step adds no time.
    pub fn frame(&mut self, timestamp_s: f64) {
        if self.failure.is_some() || !timestamp_s.is_finite() {
            return;
        }
        if let Err(error) = self.step_and_draw(timestamp_s) {
            self.fail(error);
        }
    }
    // dup: mobile.rs MobilePlayer::frame
    fn step_and_draw(&mut self, timestamp_s: f64) -> Result<()> {
        let elapsed = self
            .last
            .replace(timestamp_s)
            .map_or(0., |last| (timestamp_s - last).max(0.));
        self.lab
            .frame_begin(Instant::now(), elapsed, self.accumulator);
        let rect = content_rect(self.pixels, self.scale, self.insets);
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        if self.pixels.contains(&0) {
            self.accumulator = 0.;
            return Ok(());
        }
        let Some(viewport) = ui_viewport(devices.size, devices.scale, rect)? else {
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
            let surface = self.pixels;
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

    /// New drawable size or scale, in pixels and pixels per point.
    pub fn resize(&mut self, size_px: [u32; 2], scale: f64) {
        if self.failure.is_some() || !scale.is_finite() || scale <= 0. {
            return;
        }
        self.pixels = size_px;
        self.scale = scale;
        self.reset_clock();
        if let Err(error) = self.apply_size() {
            self.fail(error);
        }
    }
    // dup: mobile.rs Resized / ScaleFactorChanged arm
    fn apply_size(&mut self) -> Result<()> {
        let [width, height] = self.pixels;
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        if width == 0 || height == 0 {
            devices.admitted = false;
            self.lab.lifecycle(LabEvent::SurfaceLost);
            devices.ui.cancel_input();
            devices.input.reset();
            devices
                .audio
                .sync(self.runtime.engine().world(), DT, true)?;
            return Ok(());
        }
        devices.scale = self.scale;
        let size = logical_size(self.pixels, self.scale);
        if size != devices.size {
            devices.ui.cancel_input();
            devices.input.reset();
        }
        devices.size = size;
        let [width, height] = self.lab.surface_size([width, height]);
        devices.renderer.resize(width, height)?;
        self.lab.lifecycle(LabEvent::SurfaceRestored);
        devices
            .renderer
            .set_logical_size([size[0] as f32, size[1] as f32])?;
        Ok(())
    }

    /// One touch change, in view points from the view's top-left corner.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, point: [f64; 2]) {
        if self.failure.is_some() || !self.focused {
            return;
        }
        if let Some(devices) = &mut self.devices
            && devices.admitted
        {
            self.lab.touch(phase);
            devices.ui.touch(
                id,
                phase,
                [
                    point[0] as f32 - devices.ui_origin[0] as f32,
                    point[1] as f32 - devices.ui_origin[1] as f32,
                ],
            );
            self.touches += 1;
        }
    }

    /// The view's safe-area insets in points, in UIKit's order: top, left, bottom, right.
    /// UI painting and touch coordinates follow it from the next frame.
    pub fn safe_area(&mut self, insets: [f64; 4]) {
        if insets.iter().all(|inset| inset.is_finite()) {
            self.insets = insets.map(|inset| inset.max(0.));
        }
    }

    /// OS state changes. Leaving active releases the devices, freezes time and saves;
    /// becoming active admits devices before the first tick.
    pub fn lifecycle(&mut self, event: LifecycleEvent) {
        if self.failure.is_some() {
            return;
        }
        let result = match event {
            LifecycleEvent::WillResignActive
            | LifecycleEvent::DidEnterBackground
            | LifecycleEvent::DidDisconnect => self.suspend(),
            LifecycleEvent::WillEnterForeground => {
                self.reset_clock();
                Ok(())
            }
            LifecycleEvent::DidBecomeActive => self.resume(),
        };
        if let Err(error) = result {
            self.fail(error);
        }
    }
    // dup: mobile.rs ApplicationHandler::suspended. The shell keeps the layer, so no
    // window is retained here. Entering the background after resigning finds the
    // devices already gone and nothing has ticked since the save.
    fn suspend(&mut self) -> Result<()> {
        let was_running = self.devices.take().is_some();
        self.focused = false;
        self.reset_clock();
        if was_running {
            self.lab.lifecycle(LabEvent::Focused(false));
            self.lab.lifecycle(LabEvent::Suspended);
            self.runtime
                .write_slot(&self.store, &self.package.config.app_id)?;
        }
        self.report();
        Ok(())
    }
    // dup: mobile.rs ApplicationHandler::resumed plus its Focused(true) arm
    fn resume(&mut self) -> Result<()> {
        self.open()?;
        self.lab.lifecycle(LabEvent::Resumed);
        self.focused = self.devices.is_some();
        if self.focused {
            self.lab.lifecycle(LabEvent::Focused(true));
        }
        self.reset_clock();
        if let Some(devices) = &mut self.devices {
            devices.ui.cancel_input();
            devices.input.reset();
            devices
                .audio
                .sync(self.runtime.engine().world(), DT, self.runtime.paused())?;
        }
        Ok(())
    }
}
