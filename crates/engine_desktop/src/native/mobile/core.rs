//! MobileCore: one host object that owns the runtime, devices, lifecycle state machine and the
//! `engine_host_frame` stage order H1-H17 of `docs/mobile-hosts.md`. The C ABI (`ffi.rs`) and the
//! winit/UIScene adapters call the same methods; nothing here knows winit or the shell.
use super::{
    crash,
    device_loss::{DeviceLoss, LossVerdict},
    diagnostics::{self, Diagnostics, ReportView},
    ffi::{
        Callbacks, EH_FLAG_DEV_DIAGNOSTICS, EH_LOG_WARN, EH_PLATFORM_ANDROID, EH_PLATFORM_DESKTOP,
        EH_PLATFORM_IOS, EH_RECOVERY_EXPORT_SAVES, EH_RECOVERY_RESTART, EH_RECOVERY_START_NEW,
        EH_STATE_KEEP_SCREEN_ON, EH_STATE_PRESENTED, EH_STATE_SAVE_IN_FLIGHT, EH_STATE_WANTS_BACK,
        EH_SURFACE_ANDROID_WINDOW, EH_SURFACE_CA_METAL_LAYER, EhEnvironment,
    },
    lab::{Lab, LabEvent, Phase},
    lifecycle::{Effective, Lifecycle, OsState, Step, Transition},
    pacing::{FrameDecision, Pacing},
    quality::Quality,
    saves::{Restored, Saves},
    services::{HostInfo, Services, entropy_override},
    share::Share,
    touch,
    ui_scale::UiScale,
    world_ui,
};
use crate::{
    Result, VerifiedPackage,
    native::{
        PlayerRuntime, admission, mobile_viewport,
        presentation_faults::{self as faults, Shared as Faults},
        resources::Resources,
    },
    native_audio::NativeAudio,
    native_input::NativeInput,
    native_ui::{NativeUi, TouchPhase},
};
use engine_core::ValidationPolicy;
use engine_render::{RenderError, RenderStatus, SceneRenderer};
use std::{
    collections::BTreeSet,
    ffi::c_void,
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Instant,
};

mod frame;
mod lifecycle_ops;
mod prepare;
mod surface;
#[cfg(test)]
mod tests;

pub(crate) use prepare::prepare;

/// `EhAudioEvent::EH_AUDIO_INTERRUPTED`; `RESUMED` and `ROUTE_CHANGED` share one rule.
const AUDIO_INTERRUPTED: u32 = 0;

pub(crate) const DT: f64 = 1. / engine_core::TICK_HZ as f64;

/// A failure inside a core call. `Arg` is an invalid argument or call (`EH_ERR`, nothing
/// changed); `Fatal` quarantines the runtime (`EH_FAULTED` plus `fault("runtime_error")`).
#[derive(Debug)]
pub(crate) enum CoreError {
    Arg(String),
    Fatal(String),
}
impl CoreError {
    fn message(&self) -> &str {
        match self {
            Self::Arg(message) | Self::Fatal(message) => message,
        }
    }
}
impl From<String> for CoreError {
    fn from(message: String) -> Self {
        Self::Fatal(message)
    }
}
impl From<&str> for CoreError {
    fn from(message: &str) -> Self {
        Self::Fatal(message.to_owned())
    }
}
pub(crate) type CoreResult<T> = std::result::Result<T, CoreError>;
fn arg<T>(message: impl Into<String>) -> CoreResult<T> {
    Err(CoreError::Arg(message.into()))
}

#[derive(Clone, Copy)]
pub(crate) enum FaultCode {
    Panic,
    RuntimeError,
    /// F2: the fourth GPU loss in 60 s.
    DeviceLost,
}
impl FaultCode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Panic => "panic",
            Self::RuntimeError => "runtime_error",
            Self::DeviceLost => "device_lost",
        }
    }
}

/// F1, minus PREPARED and LAB_COMPLETE, which `ffi.rs` tracks around the host.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HandlePhase {
    Running,
    Recovery,
    Faulted,
}

/// Where the verified package comes from (A7).
pub(crate) enum ContentSource {
    /// iOS and desktop: a directory with `desktop.json` and `player/`.
    Dir(PathBuf),
    /// Android: an `AAssetManager*` holding the same files (unpacked into `data_dir`).
    AndroidAssets(usize),
    /// An adapter that already verified its package (the winit host).
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    Package(Box<VerifiedPackage>),
}
/// `EhConfig`, validated and copied.
pub(crate) struct Config {
    /// The report's `runtime` key, which the host checks key on.
    pub runtime: &'static str,
    pub platform: u32,
    pub device_class: u32,
    /// `EhConfigFlags`: `EH_FLAG_DEV_DIAGNOSTICS` gates the development report (D1).
    pub flags: u32,
    pub build: u64,
    pub data_dir: PathBuf,
    pub content: ContentSource,
    pub app_version: String,
    pub os_version: String,
    pub locale: String,
    pub modules_json: String,
    pub lab_request: Option<String>,
    pub lab_dir: Option<PathBuf>,
    pub environment: EhEnvironment,
}

impl Config {
    /// The winit and UIScene adapters: no shell, so no version strings or modules; the
    /// development route is development-only and always reports (D1).
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn adapter(
        runtime: &'static str,
        platform: u32,
        data_dir: PathBuf,
        content: ContentSource,
        (lab_request, lab_dir): (Option<String>, Option<PathBuf>),
    ) -> Self {
        Self {
            runtime,
            platform,
            device_class: 1,
            flags: EH_FLAG_DEV_DIAGNOSTICS,
            build: 1,
            data_dir,
            content,
            app_version: env!("CARGO_PKG_VERSION").into(),
            os_version: String::new(),
            locale: "en".into(),
            modules_json: r#"{"modules":[]}"#.into(),
            lab_request,
            lab_dir,
            environment: EhEnvironment {
                thermal: 0,
                flags: 0,
                text_scale_percent: 100,
                reserved: 0,
            },
        }
    }
}

/// A surface the host can (re-)create a wgpu surface from.
#[derive(Clone)]
pub(crate) enum SurfaceSource {
    /// A raw platform handle that the shell keeps alive until detach (A8).
    Raw { kind: u32, handle: usize },
    /// `EH_SURFACE_HEADLESS`: the offscreen renderer (capped at 2,048 px per side).
    Headless,
    /// A window the adapter owns (winit).
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    Target(Arc<dyn Fn() -> wgpu::SurfaceTarget<'static>>),
}

/// The safe area as the painter sees it (mobile-hosts.md "Provides").
#[derive(Clone, Copy, Debug)]
pub(crate) struct UiViewport {
    pub surface_px: [u32; 2],
    pub scale: f64,
    /// Whole points, or the exact pixel rectangle divided by `scale` in an `engine.ui_grid@1`
    /// scene.
    pub origin_pt: [f64; 2],
    pub size_pt: [f64; 2],
}

pub(crate) fn logical_size(pixels: [u32; 2], scale: f64) -> [u32; 2] {
    [
        (f64::from(pixels[0]) / scale).round().max(1.) as u32,
        (f64::from(pixels[1]) / scale).round().max(1.) as u32,
    ]
}

// Field order matters: release/join producers and the GPU surface before anything else.
pub(super) struct Devices {
    pub(super) resources: Resources,
    pub(super) renderer: SceneRenderer,
    pub(super) audio: NativeAudio,
    pub(super) ui: NativeUi,
    pub(super) input: NativeInput,
    pub(super) world_pointer: touch::WorldPointer,
    pub(super) admitted: bool,
    ui_origin: [f64; 2],
    ui_size: [f64; 2],
    sprite_batches_pool: Arc<engine_model::SpriteBatches2d>,
    sprite_batches_dirty: bool,
}

/// A renderer being created, one slice per frame callback (L6). It owns its surface.
type Opening = Pin<Box<dyn Future<Output = std::result::Result<SceneRenderer, RenderError>>>>;

/// What survives a renderer re-creation (L8): everything but the GPU side of `Devices`. Parked
/// only between a failed re-admission and its retry.
struct Kept {
    audio: NativeAudio,
    ui: NativeUi,
    input: NativeInput,
    world_pointer: touch::WorldPointer,
    ui_origin: [f64; 2],
    ui_size: [f64; 2],
}

struct Surface {
    source: Option<SurfaceSource>,
    size_px: [u32; 2],
    scale: f64,
}

/// Everything `prepare` produced, handed to the engine thread at the binding call (T3).
pub(crate) enum Prepared {
    Ready(Box<Ready>),
    /// A headless lab run finished inside prepare (F1).
    LabComplete,
}
impl Prepared {
    /// B10 (`debug_platform_mock`): rebuild the prepared handle's platform services before the
    /// binding call.
    pub(crate) fn debug_platform_mock(&mut self, json: &str) -> Result<()> {
        match self {
            Prepared::Ready(ready) => {
                ready.services = ready.services.debug_mock(json)?;
                Ok(())
            }
            Prepared::LabComplete => Err("the lab run completed in prepare".into()),
        }
    }
}
pub(crate) struct Ready {
    config: Config,
    package: VerifiedPackage,
    runtime: PlayerRuntime,
    saves: Saves,
    services: Services,
    diag: Diagnostics,
    /// C1: lines logged during prepare, at most 64, delivered at the binding call.
    logs: Vec<(u32, String)>,
    recovery: Option<String>,
}

/// F5: the lenient audio sync. A voice whose clip is not loaded is silent for the frame; one that
/// is merely not resident yet is logged once as `not_resident` and plays once it arrives.
fn sync_audio(
    audio: &mut NativeAudio,
    faults: &Faults,
    world: &engine_core::EngineWorld,
    paused: bool,
) -> Result<()> {
    let skipped = audio.sync_lenient(world, DT, paused)?;
    if !skipped.is_empty() {
        let mut faults = faults::lock(faults);
        for id in skipped {
            faults.record_not_resident(&id);
        }
    }
    Ok(())
}

fn fresh_input() -> NativeInput {
    let mut input = NativeInput::default();
    input.reset();
    input
}

/// The checks the mobile player adds to `NativeUi`/`NativeInput` validation.
pub(crate) fn validate(runtime: &PlayerRuntime) -> Result<()> {
    let world = runtime.engine().world();
    NativeUi::validate(world)?;
    NativeInput::validate(world)?;
    if world.has_component_type::<engine_features::UiWidget>() {
        for (_, widget) in world.iter::<engine_features::UiWidget>() {
            if matches!(
                widget.control,
                engine_features::UiWidgetKind::TextEntry { .. }
            ) {
                return Err(
                    "Mobile text entry requires an unsupported software-keyboard adapter".into(),
                );
            }
        }
    }
    if (world.has_component_type::<engine_features::terrain::stream::TerrainStream>()
        || world.has_component_type::<engine_features::ChunkedLevelMap>())
        && engine_features::needs_chunk_pages(world)?
    {
        return Err("Initial mobile player does not support streamed terrain/tile pages".into());
    }
    Ok(())
}

pub(crate) struct Host {
    /// `EH_PLATFORM_*`, which decides the surface kinds `attach_surface` accepts (A8).
    platform: u32,
    package: VerifiedPackage,
    runtime: PlayerRuntime,
    saves: Saves,
    services: Services,
    diag: Diagnostics,
    lifecycle: Lifecycle,
    pacing: Pacing,
    /// `UiPaint.changed` of this callback's rendered frame; `None` when it presented nothing (a
    /// Skip frame or an early return). Reset at H2.
    ui_changed: Option<bool>,
    /// This callback returned at an opening renderer or a resource readiness wait (H6 or H8);
    /// nothing drew. Reset at H2.
    loading: bool,
    quality: Quality,
    ui_scale: UiScale,
    share: Share,
    device_loss: DeviceLoss,
    /// F5: presentation faults of this process; `Resources` records into it.
    faults: Faults,
    cb: Callbacks,
    devices: Option<Devices>,
    /// L6: the renderer of the next `devices`. `None` while `devices` is `Some`.
    opening: Option<Opening>,
    /// L8: audio, UI and input while the renderer could not be re-created.
    parked: Option<Kept>,
    /// BACKGROUND was entered with devices and no admission has run since.
    suspended: bool,
    /// The last audio event was INTERRUPTED, and the app was not in BACKGROUND since. New devices
    /// then start silenced.
    interrupted: bool,
    /// Test hook: an overlay that is open although no provider opened one.
    force_overlay: bool,
    /// Test hook: how many coming re-admissions fail as if the new device could not be created.
    fail_readmissions: u32,
    surface: Surface,
    safe_px: [f32; 4],
    gesture_px: [f32; 4],
    phase: HandlePhase,
    last_frame_s: Option<f64>,
    accumulator: f64,
    active_ms: f64,
    touch_ids: BTreeSet<u64>,
    /// INACTIVE renders one frame, then asks for none (L3 table).
    inactive_frame_pending: bool,
    /// `EH_STATE_PRESENTED`: a frame of a `ticked` runtime was presented since the last attach.
    presented: bool,
    /// The runtime holds the state of a tick: an exact restore, or a step of the world. A paused
    /// world steps without advancing its tick, so the tick number alone does not tell.
    ticked: bool,
    environment: EhEnvironment,
    probe: Option<Vec<&'static str>>,
    /// F3: the quarantine came from a panic, so `poll` no longer pumps the services.
    panicked: bool,
}

impl Host {
    /// T2: the binding call. Delivers what prepare left pending, then attaches the platform
    /// session (B2). A restore that found saves it cannot restore starts in RECOVERY (F1).
    pub fn bind(prepared: Prepared, mut cb: Callbacks) -> Result<Self> {
        let Prepared::Ready(ready) = prepared else {
            return Err("nothing to bind".into());
        };
        let Ready {
            config,
            package,
            runtime,
            saves,
            services,
            diag,
            logs,
            recovery,
        } = *ready;
        for (level, line) in &logs {
            cb.log(*level, line);
        }
        let environment = config.environment;
        let ui_raster = package.config.ui_raster.clone();
        let mut host = Self {
            platform: config.platform,
            package,
            ticked: runtime.engine().tick() > 0,
            runtime,
            saves,
            services,
            diag,
            lifecycle: Lifecycle::new(),
            pacing: Pacing::new(),
            ui_changed: None,
            loading: false,
            quality: Quality::new(),
            ui_scale: UiScale::new(ui_raster),
            share: Share::new(),
            device_loss: DeviceLoss::new(),
            faults: faults::shared(),
            cb,
            devices: None,
            opening: None,
            parked: None,
            suspended: false,
            interrupted: false,
            force_overlay: false,
            fail_readmissions: 0,
            surface: Surface {
                source: None,
                size_px: [0, 0],
                scale: 1.,
            },
            safe_px: [0.; 4],
            gesture_px: [0.; 4],
            phase: HandlePhase::Running,
            last_frame_s: None,
            accumulator: 0.,
            active_ms: 0.,
            touch_ids: BTreeSet::new(),
            inactive_frame_pending: false,
            presented: false,
            environment,
            probe: None,
            panicked: false,
        };
        faults::lock(&host.faults).inject(&host.diag.lab.presentation_fault_kinds());
        host.saves.set_wake(host.cb.wake_handle());
        host.pacing.environment(&environment);
        host.quality.thermal(environment.thermal);
        host.services.environment(&environment);
        host.services
            .attach(host.runtime.engine().world(), &mut host.cb)?;
        if let Some(reason) = recovery {
            crash::record(
                "restore_failed",
                &reason,
                Some(host.runtime.engine().tick()),
                &host.diag.breadcrumbs.snapshot(),
            );
            host.phase = HandlePhase::Recovery;
            host.diag.failure = Some(reason.clone());
            host.cb.fault(
                "restore_failed",
                &reason,
                EH_RECOVERY_RESTART | EH_RECOVERY_EXPORT_SAVES | EH_RECOVERY_START_NEW,
            );
        }
        host.update_callbacks();
        Ok(host)
    }

    pub fn is_running(&self) -> bool {
        self.phase == HandlePhase::Running
    }
    pub fn is_faulted(&self) -> bool {
        self.phase == HandlePhase::Faulted
    }
    /// A host whose fault ended its life: the adapters stop on it.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn failure(&self) -> Option<&str> {
        if self.phase == HandlePhase::Faulted {
            self.diag.failure.as_deref()
        } else {
            None
        }
    }
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn package(&self) -> &VerifiedPackage {
        &self.package
    }
    /// Whether the adapter must keep requesting frames: devices are present, their renderer is
    /// opening (L6), or a failed re-admission is parked and H5 retries it each frame (L8).
    pub fn has_devices(&self) -> bool {
        self.devices.is_some() || self.opening.is_some() || self.parked.is_some()
    }
    /// Whether the latest `frame` presented: the winit dev route has no display link, so it
    /// bounds callbacks that did not present.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn frame_presented(&self) -> bool {
        self.ui_changed.is_some()
    }
    /// Whether the latest `frame` waited on the renderer or on resource readiness: the dev route
    /// follows it at once.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn frame_loading(&self) -> bool {
        self.loading
    }

    // ---- faults and reports -------------------------------------------------------------

    /// F2: quarantine the runtime. The report is written first, then the devices are released and
    /// the shell is told once.
    pub fn fail(&mut self, code: FaultCode, message: &str, options: u32) {
        if matches!(code, FaultCode::Panic) {
            self.panicked = true;
        }
        if self.phase == HandlePhase::Faulted {
            return;
        }
        self.diag.breadcrumbs.push(message);
        crash::record(
            code.name(),
            message,
            Some(self.runtime.engine().tick()),
            &self.diag.breadcrumbs.snapshot(),
        );
        self.diag.lab.lifecycle(LabEvent::Fault(message));
        self.diag.failure = Some(message.to_owned());
        self.phase = HandlePhase::Faulted;
        self.write_report();
        self.release_devices();
        self.cb.set_frame_rate(0., 0., 0.);
        self.cb.fault(code.name(), message, options);
        eprintln!("engine-mobile: {message}");
    }

    fn report_value(&self) -> serde_json::Value {
        let devices = self.devices.as_ref();
        let mut report = self.diag.report(ReportView {
            runtime: &self.runtime,
            renderer: devices.map(|d| &d.renderer),
            audio: devices.map(|d| &d.audio),
            viewport: devices.map(|_| {
                serde_json::json!({"logical":logical_size(self.surface.size_px, self.surface.scale),
                    "scale":self.surface.scale,"content_rect":self.content_rect()})
            }),
            focused: self.lifecycle.effective() == Effective::Active,
            effective: self.lifecycle.effective().name(),
            host_state: self.host_state_flags(),
            ui: serde_json::to_value(self.ui_scale.stats()).unwrap_or_default(),
            saves: self.saves.report(),
            platform: self.services.report(),
            device_loss: self.device_loss.stats(self.host_ms()),
            presentation: faults::lock(&self.faults).report_json(),
            pacing: self.pacing.report(),
        });
        // The policy that ran (docs/validation-policy.md); development report only.
        report["validation_receipt"] =
            serde_json::to_value(self.runtime.validation_receipt()).unwrap_or_default();
        report
    }

    /// D1: only development builds build and write the report.
    fn write_report(&self) {
        if self.diag.dev() {
            self.diag.write(&self.report_value());
        }
    }

    /// Host monotonic milliseconds of the last frame (the clock of M6's window).
    fn host_ms(&self) -> u64 {
        self.last_frame_s.map_or(0, |t| (t * 1000.) as u64)
    }

    fn overlay_open(&self) -> bool {
        self.force_overlay || self.services.overlay_open()
    }

    fn release_devices(&mut self) {
        self.devices = None;
        self.opening = None;
        self.parked = None;
        self.inactive_frame_pending = false;
    }

    /// For tests and the embed driver (outside the ABI).
    pub fn debug_report(&self) -> serde_json::Value {
        self.report_value()
    }

    /// For tests (outside the ABI): one engine log line through C1's bounds.
    #[cfg(any(test, debug_assertions))]
    pub fn debug_log(&mut self, level: u32, message: &str) {
        self.cb.log(level, message);
    }

    /// For tests (outside the ABI): destroy the live renderer's GPU device, as a real loss would.
    pub fn debug_lose_device(&mut self) {
        if let Some(devices) = self.devices.as_mut() {
            devices.renderer.simulate_device_loss();
        }
    }

    /// For tests (outside the ABI): make the next `count` re-admissions fail.
    pub fn debug_fail_readmissions(&mut self, count: u32) {
        self.fail_readmissions = count;
    }

    /// For tests (outside the ABI): behave as if a provider overlay were (not) open.
    pub fn debug_force_overlay(&mut self, open: bool) -> CoreResult<()> {
        self.force_overlay = open;
        self.lifecycle(self.lifecycle.os())
    }

    pub fn debug_stages(&mut self, enable: bool) -> Vec<&'static str> {
        let taken = self.probe.take().unwrap_or_default();
        if enable {
            self.probe = Some(Vec::new());
        }
        taken
    }

    /// C3 and C4: recompute and send what changed.
    fn update_callbacks(&mut self) {
        // A pending INACTIVE frame still renders, so it keeps the pacer awake (L3).
        let awake = self.phase == HandlePhase::Running
            && (self.inactive_frame_pending || self.lifecycle.effective() == Effective::Active);
        self.pacing.set_suspended(!awake);
        let [min, max, preferred] = if awake { self.pacing.policy() } else { [0.; 3] };
        self.cb.set_frame_rate(min, max, preferred);
        let flags = self.host_state_flags();
        self.cb.host_state(flags);
    }

    fn host_state_flags(&self) -> u32 {
        let mut flags = 0;
        if let Some(devices) = &self.devices
            && (devices.ui.modal_active()
                || devices.ui.pointer_captured()
                || devices.ui.focused().is_some())
        {
            flags |= EH_STATE_WANTS_BACK;
        }
        if self.diag.lab.active() {
            flags |= EH_STATE_KEEP_SCREEN_ON;
        }
        if self.saves.in_flight() {
            flags |= EH_STATE_SAVE_IN_FLIGHT;
        }
        if self.presented {
            flags |= EH_STATE_PRESENTED;
        }
        flags
    }

    fn reset_clock(&mut self) {
        self.last_frame_s = None;
        self.accumulator = 0.;
    }

    /// A10: leave ACTIVE if needed (saves unless faulted), release the devices.
    pub fn destroy(&mut self) {
        if self.phase == HandlePhase::Running
            && let Err(error) = self.lifecycle(OsState::Background)
        {
            self.cb.log(0, &format!("destroy: {error:?}"));
        }
        self.saves.drain();
        self.release_devices();
        self.surface.source = None;
    }
}
