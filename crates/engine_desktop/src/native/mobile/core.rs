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
    quality::{Quality, QualityFrame},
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
use engine_render::{RenderStatus, SceneRenderer};
use std::{
    collections::BTreeSet,
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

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
    /// `EhConfigFlags`: `EH_FLAG_DEV_DIAGNOSTICS` gates the development report (D1, EI-011).
    pub flags: u32,
    pub build: u64,
    pub data_dir: PathBuf,
    pub content: ContentSource,
    pub app_version: String,
    pub os_version: String,
    pub device_model: String,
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
            device_model: String::new(),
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
    /// `EH_SURFACE_HEADLESS`: the offscreen renderer (EI-056 caps it at 2,048 px per side).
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
    /// Read by MH-05 (world anchors) and MH-06 (device-scale raster).
    #[allow(dead_code)]
    pub safe_px: [f32; 4],
    pub origin_pt: [u32; 2],
    pub size_pt: [u32; 2],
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
    ui_origin: [u32; 2],
    ui_size: [u32; 2],
    sprite_batches_pool: Arc<engine_model::SpriteBatches2d>,
    sprite_batches_dirty: bool,
}

/// What survives a renderer re-creation (L8): everything but the GPU side of `Devices`. Parked
/// only between a failed re-admission and its retry.
struct Kept {
    audio: NativeAudio,
    ui: NativeUi,
    input: NativeInput,
    world_pointer: touch::WorldPointer,
    ui_origin: [u32; 2],
    ui_size: [u32; 2],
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

/// The release validation policy: `ValidationPolicy::for_build()` (`Full` in debug and dev
/// builds, `Periodic { every: 300 }` in release). Proof-only override: with development
/// diagnostics on, `ENGINE_VALIDATION_POLICY=full|periodic:N` wins; without them it is
/// ignored. No ABI or `EhConfig` field.
fn validation_policy(dev: bool) -> Result<ValidationPolicy> {
    match std::env::var("ENGINE_VALIDATION_POLICY") {
        Ok(text) if dev => ValidationPolicy::parse(&text),
        _ => Ok(ValidationPolicy::for_build()),
    }
}

/// EI-791, same gate as `validation_policy`: with development diagnostics on,
/// `ENGINE_PLATFORM_ENTROPY` (32 hex digits) fixes the platform driver's entropy.
fn platform_entropy(dev: bool) -> Result<Option<[u8; 16]>> {
    entropy_override(
        dev,
        std::env::var("ENGINE_PLATFORM_ENTROPY").ok().as_deref(),
    )
}

/// A7: everything `engine_host_prepare` does after the configuration is validated. Runs on any
/// thread and fires no callback.
pub(crate) fn prepare(config: Config) -> Result<Prepared> {
    fs::create_dir_all(&config.data_dir).map_err(|e| e.to_string())?;
    let root = fs::canonicalize(&config.data_dir).map_err(|e| e.to_string())?;
    crash::install(&root, config.build, &config.app_version);
    let dev = config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0;
    let result = prepare_in(config, &root);
    if let Err(error) = &result {
        // D1: a release build reports through `error` and the log, never a file.
        if dev {
            diagnostics::write_error_report(&root, error);
        }
        eprintln!("engine-mobile: {error}");
    }
    result
}

fn prepare_in(mut config: Config, root: &Path) -> Result<Prepared> {
    config.data_dir = root.to_path_buf();
    let package = match std::mem::replace(&mut config.content, ContentSource::AndroidAssets(0)) {
        ContentSource::Package(package) => *package,
        ContentSource::Dir(dir) => {
            crate::verify_native_package(&dir.join("desktop.json"), &dir.join("player"))?
        }
        ContentSource::AndroidAssets(assets) => android_package(root, assets)?,
    };
    let mut lab = Lab::open(config.lab_request.take(), config.lab_dir.take(), &package);
    if let Some(done) = lab.run_headless(&package) {
        return done.map(|()| Prepared::LabComplete);
    }
    let runtime = PlayerRuntime::from_package(&package)?;
    if !matches!(runtime, PlayerRuntime::Scene(_)) {
        return Err("Initial mobile player supports single scenes, not world sessions".into());
    }
    admission::verify_content(&package, &runtime)?;
    let mut saves = Saves::open(root, &package)?;
    let Restored {
        mut runtime,
        loaded,
        restored_checkpoint_hash,
        recovery,
    } = saves.restore(runtime)?;
    // After the restore, on the runtime this host keeps; every candidate inherits it.
    runtime.set_validation_policy(validation_policy(
        config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0,
    )?)?;
    validate(&runtime)?;
    let info = HostInfo {
        platform: config.platform,
        device_class: config.device_class,
        build: config.build,
        app_version: config.app_version.clone(),
        os_version: config.os_version.clone(),
        device_model: config.device_model.clone(),
        locale: config.locale.clone(),
        modules_json: config.modules_json.clone(),
        // PS-6a: an allowed payload, hash-checked with the rest of the package.
        platform_json: if package
            .config
            .payloads
            .iter()
            .any(|p| p.path == "platform.json")
        {
            Some(package.read_payload("platform.json")?.to_vec())
        } else {
            None
        },
        previous_exit: saves.previous_exit().map(str::to_owned),
        entropy: platform_entropy(config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0)?,
    };
    let services = Services::new(root, &info)?;
    let initial_checkpoint = runtime.engine().checkpoint()?;
    let diag = Diagnostics::new(
        lab,
        root.to_path_buf(),
        config.runtime,
        config.flags & EH_FLAG_DEV_DIAGNOSTICS != 0,
        loaded,
        restored_checkpoint_hash,
        initial_checkpoint,
    );
    Ok(Prepared::Ready(Box::new(Ready {
        config,
        package,
        runtime,
        saves,
        services,
        diag,
        logs: Vec::new(),
        recovery,
    })))
}

/// Unpack the APK's `desktop.json` and `player/` payloads into a private, hash-keyed cache under
/// `root` and verify them. Counterpart of `mobile/android.rs::unpack`, which reads the same assets
/// through `AndroidApp`; this one takes the reader as a closure (`read(path, limit)`).
#[cfg(any(target_os = "android", test))]
fn unpack_content(
    root: &Path,
    read: &mut dyn FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<VerifiedPackage> {
    let config_bytes = read("desktop.json", 8 * 1024 * 1024)?;
    let config: crate::DesktopConfig =
        serde_json::from_slice(&config_bytes).map_err(|e| e.to_string())?;
    config.validate()?;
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
        fs::rename(staging.keep(), &directory).map_err(|e| e.to_string())?;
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

#[cfg(target_os = "android")]
fn android_package(root: &Path, assets: usize) -> Result<VerifiedPackage> {
    use std::ffi::{CString, c_char, c_int};
    #[link(name = "android")]
    unsafe extern "C" {
        fn AAssetManager_open(
            manager: *mut c_void,
            name: *const c_char,
            mode: c_int,
        ) -> *mut c_void;
        fn AAsset_getLength64(asset: *mut c_void) -> i64;
        fn AAsset_read(asset: *mut c_void, buffer: *mut c_void, count: usize) -> c_int;
        fn AAsset_close(asset: *mut c_void);
    }
    const AASSET_MODE_BUFFER: c_int = 3;
    unpack_content(root, &mut |path, limit| {
        let name = CString::new(path).map_err(|e| e.to_string())?;
        // SAFETY: `assets` is the shell's live `AAssetManager*` (A7, J5).
        let asset =
            unsafe { AAssetManager_open(assets as *mut c_void, name.as_ptr(), AASSET_MODE_BUFFER) };
        if asset.is_null() {
            return Err(format!("Missing APK asset {path}"));
        }
        // SAFETY: `asset` is open until `AAsset_close`.
        let length = unsafe { AAsset_getLength64(asset) };
        let result = if length < 0 || length as usize > limit {
            Err(format!("APK asset exceeds bound: {path}"))
        } else {
            let mut bytes = vec![0u8; length as usize];
            let mut filled = 0;
            let mut failed = false;
            while filled < bytes.len() {
                // SAFETY: the slice has `len - filled` writable bytes.
                let read = unsafe {
                    AAsset_read(
                        asset,
                        bytes[filled..].as_mut_ptr().cast(),
                        bytes.len() - filled,
                    )
                };
                if read <= 0 {
                    failed = true;
                    break;
                }
                filled += read as usize;
            }
            if failed {
                Err(format!("Cannot read APK asset {path}"))
            } else {
                Ok(bytes)
            }
        };
        // SAFETY: closes the asset opened above.
        unsafe { AAsset_close(asset) };
        result
    })
}
#[cfg(not(target_os = "android"))]
fn android_package(_: &Path, _: usize) -> Result<VerifiedPackage> {
    Err("Android assets are available only on Android".into())
}

/// Test probe for H-stage order: stage names in call order.
macro_rules! stage {
    ($self:ident, $name:literal) => {
        if let Some(probe) = $self.probe.as_mut() {
            probe.push($name);
        }
    };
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
    /// This callback returned at a resource readiness wait (H6 or H8); nothing drew. Reset at H2.
    loading: bool,
    quality: Quality,
    ui_scale: UiScale,
    share: Share,
    device_loss: DeviceLoss,
    /// F5: presentation faults of this process; `Resources` records into it.
    faults: Faults,
    cb: Callbacks,
    devices: Option<Devices>,
    /// L8: audio, UI and input while the renderer could not be re-created.
    parked: Option<Kept>,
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
    presented: bool,
    last_render_ms: f64,
    last_render_at: Option<Instant>,
    environment: EhEnvironment,
    probe: Option<Vec<&'static str>>,
    /// F3, EI-801: the quarantine came from a panic, so `poll` no longer pumps the services.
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
            parked: None,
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
            last_render_ms: 0.,
            last_render_at: None,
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
    /// Whether the adapter must keep requesting frames: devices are present, or a failed
    /// re-admission is parked and H5 retries it each frame (L8).
    pub fn has_devices(&self) -> bool {
        self.devices.is_some() || self.parked.is_some()
    }
    /// Whether the latest `frame` presented: the winit dev route has no display link, so it
    /// bounds the callbacks that did not (MH-08 R1).
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn frame_presented(&self) -> bool {
        self.ui_changed.is_some()
    }
    /// Whether the latest `frame` waited on resource readiness: the dev route follows it at once.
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
        self.parked = None;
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

    // ---- surfaces ---------------------------------------------------------------------

    fn content_rect(&self) -> [i32; 4] {
        mobile_viewport::rect_minus_insets(
            self.surface.size_px[0] as i32,
            self.surface.size_px[1] as i32,
            self.safe_px.map(|v| v.round() as i32),
        )
    }

    /// A8: `size_px` is 1..=16,384 per side and `scale` in (0, 8].
    pub fn attach_surface(
        &mut self,
        source: SurfaceSource,
        size_px: [u32; 2],
        scale: f64,
    ) -> CoreResult<()> {
        if self.surface.source.is_some() {
            return arg("surface is already attached");
        }
        check_platform_surface(self.platform, &source)?;
        check_surface(&source, size_px, scale)?;
        let previous = std::mem::replace(
            &mut self.surface,
            Surface {
                source: Some(source),
                size_px,
                scale,
            },
        );
        let was_presented = std::mem::replace(&mut self.presented, false);
        self.diag.lab.lifecycle(LabEvent::SurfaceRestored);
        // L5: devices kept through an OBSCURED detach get the new surface size.
        if self.devices.is_some()
            && let Err(error) = self.resize_devices()
        {
            self.surface = previous;
            self.presented = was_presented;
            return Err(error);
        }
        let transition = self
            .lifecycle
            .transition(self.lifecycle.os(), self.overlay_open(), true);
        match self.run_transition(transition) {
            Ok(()) => {}
            // A5: an argument error leaves the handle as it was.
            Err(error @ CoreError::Arg(_)) => {
                self.surface = previous;
                self.presented = was_presented;
                return Err(error);
            }
            Err(error) => return Err(error),
        }
        self.update_callbacks();
        Ok(())
    }

    /// New drawable size or scale; resets touches and the UI capture.
    pub fn resize(&mut self, size_px: [u32; 2], scale: f64) -> CoreResult<()> {
        let Some(source) = self.surface.source.clone() else {
            return arg("no surface is attached");
        };
        check_surface(&source, size_px, scale)?;
        self.surface.size_px = size_px;
        self.surface.scale = scale;
        self.resize_devices()?;
        self.diag.lab.lifecycle(LabEvent::SurfaceRestored);
        Ok(())
    }
    /// Apply `self.surface` to the live renderer; resets touches and the UI capture.
    fn resize_devices(&mut self) -> CoreResult<()> {
        self.reset_clock();
        self.touch_ids.clear();
        if let Some(devices) = self.devices.as_mut() {
            touch::cancel_all(devices);
            let [width, height] = self.diag.lab.surface_size(self.surface.size_px);
            devices.renderer.resize(width, height)?;
            let logical = logical_size(self.surface.size_px, self.surface.scale);
            devices
                .renderer
                .set_logical_size([logical[0] as f32, logical[1] as f32])?;
        }
        Ok(())
    }

    /// `[left, top, right, bottom]` in surface pixels: finite, at least 0 and at most the surface
    /// dimension (16,384 before a surface exists).
    pub fn insets(&mut self, safe: [f32; 4], gesture: [f32; 4]) -> CoreResult<()> {
        let bound = if self.surface.source.is_some() {
            [self.surface.size_px[0], self.surface.size_px[1]]
        } else {
            [16_384; 2]
        };
        for set in [&safe, &gesture] {
            for (value, limit) in set.iter().zip([bound[0], bound[1], bound[0], bound[1]]) {
                if !value.is_finite() || *value < 0. || *value > limit as f32 {
                    return arg("insets must be finite, at least 0 and within the surface");
                }
            }
        }
        self.safe_px = safe;
        self.gesture_px = gesture;
        Ok(())
    }

    /// The safe area as a window-relative pixel rectangle `[left, top, right, bottom]` (the winit
    /// adapters' shape), clamped to the surface and passed on as insets.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn set_content_rect(&mut self, rect: [i32; 4]) -> CoreResult<()> {
        if self.surface.source.is_none() {
            return Ok(());
        }
        let [w, h] = self.surface.size_px;
        let clamp = |value: i32, max: u32| value.clamp(0, max as i32) as f32;
        let safe = [
            clamp(rect[0], w),
            clamp(rect[1], h),
            clamp(w as i32 - rect[2], w),
            clamp(h as i32 - rect[3], h),
        ];
        if safe == self.safe_px {
            return Ok(());
        }
        self.insets(safe, self.gesture_px)
    }

    /// L5: returns after the GPU released the surface. In OBSCURED only the wgpu surface goes and
    /// the device stays. A headless renderer has no wgpu surface, so it stays whole; a raw
    /// surface cannot be released alone (`SceneRenderer` has no such API, EI filed for the PX
    /// lane), so it takes the devices with it.
    pub fn detach_surface(&mut self) -> CoreResult<()> {
        if self.surface.source.is_none() {
            return Ok(());
        }
        let keep = self.lifecycle.effective() == Effective::Obscured
            && matches!(self.surface.source, Some(SurfaceSource::Headless));
        if !keep {
            self.release_devices();
        }
        self.surface.source = None;
        self.presented = false;
        self.touch_ids.clear();
        self.diag.lab.lifecycle(LabEvent::SurfaceLost);
        let transition = self
            .lifecycle
            .transition(self.lifecycle.os(), self.overlay_open(), false);
        self.run_transition(transition)?;
        self.update_callbacks();
        Ok(())
    }

    fn reset_clock(&mut self) {
        self.last_frame_s = None;
        self.accumulator = 0.;
    }

    // ---- lifecycle --------------------------------------------------------------------

    pub fn lifecycle(&mut self, os: OsState) -> CoreResult<()> {
        let transition =
            self.lifecycle
                .transition(os, self.overlay_open(), self.surface.source.is_some());
        self.run_transition(transition)?;
        self.update_callbacks();
        Ok(())
    }

    /// L4-L6: the steps of `transition`, in order. In FAULTED and RECOVERY the state is recorded
    /// but no save runs.
    fn run_transition(&mut self, transition: Transition) -> CoreResult<()> {
        let saving = self.phase == HandlePhase::Running;
        if transition.changed() {
            self.services.lifecycle(transition.to);
        }
        if transition.leave_active {
            self.diag.lab.lifecycle(LabEvent::Focused(false));
        }
        for step in transition.steps() {
            match step {
                Step::CancelTouches => {
                    self.touch_ids.clear();
                    if let Some(devices) = self.devices.as_mut() {
                        touch::cancel_all(devices);
                    }
                }
                Step::ResetAccumulator => self.reset_clock(),
                Step::SaveExactAndProgress => {
                    if saving {
                        self.saves
                            .on_exit_active(&mut self.runtime, &mut self.services)?;
                    }
                }
                Step::SuspendServices => {
                    if saving {
                        self.services
                            .suspend(self.runtime.engine().world(), &mut self.cb)?;
                    }
                }
                Step::SetMixer => {
                    if let Some(devices) = self.devices.as_mut() {
                        // A sync while clips are in flight would fault on them (same gate as
                        // enter-ACTIVE), but voices kept across a re-admission, or sounding
                        // while H8 loads a new asset, are still live: silence the mixer
                        // instead. H13 rebuilds it from the frozen world on the next admitted
                        // frame, and before the first admission it is already empty.
                        if devices.resources.ledger.ready("active") {
                            sync_audio(
                                &mut devices.audio,
                                &self.faults,
                                self.runtime.engine().world(),
                                true,
                            )?;
                        } else {
                            devices.audio.reset()?;
                        }
                    }
                }
                Step::ReleaseDevices => {
                    if self.devices.is_some() || self.parked.is_some() {
                        self.diag.lab.lifecycle(LabEvent::Suspended);
                        self.release_devices();
                        self.presented = false;
                    }
                }
                Step::AdmitDevices => {
                    if self.phase != HandlePhase::Faulted && self.devices.is_none() {
                        self.open_devices()?;
                        self.diag.lab.lifecycle(LabEvent::Resumed);
                    }
                }
                Step::ClockSample => {
                    let sample = self.cb.read_clock();
                    self.services.hold_clock(sample);
                }
                Step::ResumedFact => self.services.resumed(),
            }
        }
        if transition.enter_active() {
            self.diag.lab.lifecycle(LabEvent::Focused(true));
            self.reset_clock();
            if let Some(devices) = self.devices.as_mut() {
                touch::cancel_all(devices);
                // Fresh devices are still loading their clips: H13 syncs once H6 finds them
                // ready, and a sync before then would fault on a clip that is merely in flight.
                if devices.resources.ledger.ready("active") {
                    sync_audio(
                        &mut devices.audio,
                        &self.faults,
                        self.runtime.engine().world(),
                        self.runtime.paused(),
                    )?;
                }
            }
        }
        self.inactive_frame_pending =
            transition.to == Effective::Inactive && self.devices.is_some();
        if transition.changed() {
            self.diag.breadcrumbs.push(&format!(
                "lifecycle {} -> {}",
                transition.from.name(),
                transition.to.name()
            ));
            if saving {
                self.saves.lifecycle(transition.to);
            }
            self.write_report();
        }
        Ok(())
    }

    /// L6: re-create what was released, re-own resources and wait until ready.
    fn open_devices(&mut self) -> CoreResult<()> {
        if self.surface.source.is_none() {
            return Ok(());
        }
        let (renderer, resources) = self.create_gpu()?;
        self.parked = None;
        self.devices = Some(Devices {
            resources,
            renderer,
            audio: NativeAudio::open()?,
            ui: NativeUi::new(),
            input: fresh_input(),
            world_pointer: Default::default(),
            admitted: false,
            ui_origin: [0, 0],
            ui_size: [0, 0],
            sprite_batches_pool: Arc::new(engine_model::SpriteBatches2d::default()),
            sprite_batches_dirty: true,
        });
        // The new renderer has no overlay: the next H10/H11 must upload in full. An attach or a
        // resume is not a loss, so it does not count as an invalidation.
        self.ui_scale.forget_overlay();
        self.device_loss.readmitted();
        self.diag.resumes += 1;
        self.reset_clock();
        Ok(())
    }

    /// The GPU half of the devices: a renderer on the retained surface and the resources it owns.
    fn create_gpu(&mut self) -> CoreResult<(SceneRenderer, Resources)> {
        let Some(source) = self.surface.source.clone() else {
            return arg("no surface is attached");
        };
        let logical = logical_size(self.surface.size_px, self.surface.scale);
        let size = self.diag.lab.surface_size(self.surface.size_px);
        let mut renderer = match &source {
            SurfaceSource::Headless => {
                pollster::block_on(SceneRenderer::create_native_offscreen(size))?
            }
            other => {
                let instance =
                    wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
                let surface = create_surface(&instance, other)?;
                pollster::block_on(SceneRenderer::create_native(instance, surface, size))?
            }
        };
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer.set_logical_size([logical[0] as f32, logical[1] as f32])?;
        renderer.frame_scene(
            self.runtime.engine().presentation_ref(),
            engine_features::follow_camera_view(self.runtime.engine().world())?,
        );
        let mut resources = Resources::new_degrading(self.package.clone(), self.faults.clone())?;
        resources.own_engine("active", self.runtime.engine(), &renderer)?;
        resources.own_initial_audio("active", self.runtime.engine())?;
        Ok((renderer, resources))
    }

    /// L8: drop the lost renderer and its resources, then create new ones on the retained
    /// surface. Audio, UI and input stay; the runtime is not touched. A failure parks them for the
    /// retry.
    fn readmit_renderer(&mut self) -> CoreResult<()> {
        let kept = match self.devices.take() {
            Some(Devices {
                resources,
                renderer,
                audio,
                ui,
                input,
                world_pointer,
                ui_origin,
                ui_size,
                ..
            }) => {
                // The surface goes first: a raw platform surface admits one connection.
                drop(resources);
                drop(renderer);
                Kept {
                    audio,
                    ui,
                    input,
                    world_pointer,
                    ui_origin,
                    ui_size,
                }
            }
            None => self.parked.take().ok_or("no devices to re-admit")?,
        };
        let created = if self.fail_readmissions > 0 {
            self.fail_readmissions -= 1;
            arg("test hook: the new device could not be created")
        } else {
            self.create_gpu()
        };
        match created {
            Ok((renderer, resources)) => {
                self.devices = Some(Devices {
                    resources,
                    renderer,
                    audio: kept.audio,
                    ui: kept.ui,
                    input: kept.input,
                    world_pointer: kept.world_pointer,
                    admitted: false,
                    ui_origin: kept.ui_origin,
                    ui_size: kept.ui_size,
                    sprite_batches_pool: Arc::new(engine_model::SpriteBatches2d::default()),
                    sprite_batches_dirty: true,
                });
                // The new renderer has no overlay: the next H10/H11 must upload in full.
                self.ui_scale.invalidate();
                self.presented = false;
                self.reset_clock();
                Ok(())
            }
            Err(error) => {
                self.parked = Some(kept);
                Err(error)
            }
        }
    }

    // ---- input ------------------------------------------------------------------------

    /// U1: touches outside ACTIVE are dropped and not counted; at most 10 concurrent ids.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, point_px: [f32; 2]) -> CoreResult<()> {
        if !point_px.iter().all(|v| v.is_finite()) {
            return arg("touch coordinates must be finite");
        }
        let started = matches!(phase, TouchPhase::Started);
        if started && !self.touch_ids.contains(&id) && self.touch_ids.len() >= 10 {
            return Ok(());
        }
        if self.lifecycle.effective() != Effective::Active {
            return Ok(());
        }
        let Some(devices) = self.devices.as_mut().filter(|d| d.admitted) else {
            return Ok(());
        };
        if started {
            self.touch_ids.insert(id);
        } else if !self.touch_ids.contains(&id) {
            return Ok(());
        }
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.touch_ids.remove(&id);
        }
        self.diag.lab.touch(phase);
        self.pacing.touch(self.last_frame_s.unwrap_or(0.));
        let scale = self.surface.scale as f32;
        touch::route(
            devices,
            id,
            phase,
            [
                point_px[0] / scale - devices.ui_origin[0] as f32,
                point_px[1] / scale - devices.ui_origin[1] as f32,
            ],
        );
        self.diag.touches += 1;
        self.update_callbacks();
        Ok(())
    }

    /// U4: an `Escape` press and release to `NativeUi` (a modal's `back_action` pulse rides the
    /// next tick); true when consumed.
    pub fn back(&mut self) -> CoreResult<bool> {
        let Some(devices) = self.devices.as_mut() else {
            return Ok(false);
        };
        let consumed = touch::back(&mut devices.ui);
        self.update_callbacks();
        Ok(consumed)
    }

    /// Drops rebuildable caches only, never simulation state: the UI raster cache (rebuilt at the
    /// next paint) and the renderer's speculative render targets. Decoded audio and the renderer's
    /// active pipelines are owned by the resource ledger and the draw in flight, so they stay; a
    /// critical warning outside ACTIVE has nothing further the renderer can release today.
    pub fn memory_warning(&mut self, level: u32) -> CoreResult<()> {
        if level > 1 {
            return arg("unknown memory level");
        }
        self.ui_scale.invalidate();
        if let Some(devices) = self.devices.as_mut() {
            devices.renderer.discard_render_pipeline_hints();
        }
        self.diag
            .breadcrumbs
            .push(&format!("memory warning {level}"));
        if level == 1 {
            self.cb.log(
                1,
                "memory critical: dropped the UI raster cache and speculative render targets; decoded audio and active pipelines stay resident",
            );
        }
        Ok(())
    }
    /// Audio session events (the shell owns the OS session). The simulation and its ticks are
    /// untouched; with no devices the next admission opens a fresh stream anyway.
    pub fn audio(&mut self, event: u32) -> CoreResult<()> {
        if event > 2 {
            return arg("unknown audio event");
        }
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        let result = match event {
            AUDIO_INTERRUPTED => devices.audio.silence(),
            // RESUMED and ROUTE_CHANGED: a new stream on the current route.
            _ => devices.audio.reopen().or_else(|error| {
                // No output on the new route: keep the old stream playing if it can.
                devices.audio.play().map_err(|_| error)
            }),
        };
        if let Err(error) = result {
            // Audio never changes game state, so a failure is logged, not a fault.
            self.cb.log(1, &format!("audio event {event}: {error}"));
        }
        self.diag.breadcrumbs.push(&format!("audio event {event}"));
        Ok(())
    }
    pub fn environment(&mut self, env: &EhEnvironment) {
        self.environment = *env;
        self.services.environment(env);
        self.pacing.environment(env);
        self.quality.thermal(env.thermal);
    }
    pub fn clock_changed(&mut self) -> CoreResult<()> {
        let sample = self.cb.read_clock();
        self.services.clock_sample(sample);
        Ok(())
    }

    /// B4. Returns `EH_OK` or `EH_BUSY` for a full queue.
    pub fn service_event(&mut self, json: &[u8]) -> CoreResult<u32> {
        // F3: in FAULTED the event still queues; nothing reaches the quarantined world.
        match self.services.enqueue(json) {
            Ok(status) => Ok(status),
            Err(message) => arg(message),
        }
    }

    /// F4. The stub saves report `recovery_unsupported` until MH-07.
    pub fn recover(&mut self, action: u32, dir: Option<&Path>) -> CoreResult<()> {
        if action == EH_RECOVERY_START_NEW {
            return self.start_new().map(|_| ());
        }
        match self.saves.recover(action, dir) {
            Ok(Some(mut runtime)) => {
                // A recovered runtime keeps the validation policy chosen at prepare.
                runtime.set_validation_policy(self.runtime.engine().validation_policy())?;
                self.runtime = runtime;
                if let Some(devices) = self.devices.as_mut() {
                    devices.sprite_batches_dirty = true;
                }
                self.phase = HandlePhase::Running;
                self.services
                    .attach(self.runtime.engine().world(), &mut self.cb)?;
                self.update_callbacks();
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(message) => arg(message),
        }
    }

    /// The restore failure while in RECOVERY, for an adapter that takes START_NEW itself.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn recovery_reason(&self) -> Option<&str> {
        if self.phase == HandlePhase::Recovery {
            self.diag.failure.as_deref()
        } else {
            None
        }
    }

    /// F4 `START_NEW`: move the slots to `saves/backup-N/` and run a fresh game. Returns
    /// the backup directory name.
    pub fn start_new(&mut self) -> CoreResult<String> {
        if self.phase != HandlePhase::Recovery {
            return arg("START_NEW is valid only in RECOVERY");
        }
        let reason = self.diag.failure.clone().unwrap_or_default();
        let backup = self.saves.start_new(&reason)?;
        let mut runtime = PlayerRuntime::from_package(&self.package)?;
        runtime.set_validation_policy(self.runtime.engine().validation_policy())?;
        validate(&runtime)?;
        let checkpoint = runtime.engine().checkpoint()?;
        self.runtime = runtime;
        self.diag.restart(checkpoint);
        self.release_devices();
        self.ui_scale.invalidate();
        self.reset_clock();
        self.active_ms = 0.;
        if self.surface.source.is_some() && self.lifecycle.effective() != Effective::Background {
            self.open_devices()?;
        }
        self.phase = HandlePhase::Running;
        self.services
            .attach(self.runtime.engine().world(), &mut self.cb)?;
        self.update_callbacks();
        Ok(backup)
    }

    /// D4: `{"overlay": "shown" | "reward" | "dismissed"}` from a lab module.
    pub fn lab_event(&mut self, json: &[u8]) -> CoreResult<()> {
        use crate::lab_core::OverlayEvent;
        // A12: strict JSON, duplicate keys rejected, before the state check.
        let value = std::str::from_utf8(json)
            .map_err(|_| "lab event is not UTF-8".to_owned())
            .and_then(|text| engine_model::parse_unique_json(text, 4096))
            .map_err(|error| CoreError::Arg(format!("lab event: {error}")))?;
        if !self.diag.lab.active() {
            return arg("lab_disabled");
        }
        let event = match value["overlay"].as_str() {
            Some("shown") => OverlayEvent::Shown,
            Some("reward") => OverlayEvent::Reward,
            Some("dismissed") => OverlayEvent::Dismissed,
            _ => return arg("unknown lab event"),
        };
        self.diag.lab.overlay(event);
        Ok(())
    }

    /// H-less non-frame work (A9): inbound queue, save completions, pending callbacks.
    pub fn poll(&mut self) -> CoreResult<()> {
        self.cb.rearm_wake();
        self.cb.flush_logs();
        let host_ms = self.last_frame_s.map_or(0, |t| (t * 1000.) as u64);
        // F3, EI-801: after a `runtime_error` the queue still drains and grants are journaled;
        // a faulted runtime is never saved (F2). After a panic nothing runs.
        if !self.panicked {
            self.services
                .pump(self.runtime.engine().world(), host_ms, &mut self.cb)?;
        }
        if self.phase != HandlePhase::Faulted {
            self.saves.poll(&mut self.services)?;
        }
        // L2: in OBSCURED no frames run, so the overlay closes (or opens) here.
        if self.overlay_open() != (self.lifecycle.effective() == Effective::Obscured) {
            let transition = self.lifecycle.transition(
                self.lifecycle.os(),
                self.overlay_open(),
                self.surface.source.is_some(),
            );
            self.run_transition(transition)?;
        }
        self.update_callbacks();
        Ok(())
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

    // ---- the frame --------------------------------------------------------------------

    /// One display-link callback: H1-H17. `t` is the vsync target time in seconds; a decrease
    /// counts as zero elapsed. An error quarantines the runtime (the caller faults).
    pub fn frame(&mut self, t: f64) -> CoreResult<()> {
        if !t.is_finite() {
            return arg("frame_seconds must be finite");
        }
        self.cb.rearm_wake();
        self.cb.flush_logs();
        faults::lock(&self.faults).set_frame(self.diag.frames);
        let staged = self.frame_stages(t);
        self.flush_fault_lines();
        staged?;
        stage!(self, "H17");
        self.pacing.observe(
            t,
            if self.diag.lab.pins_active() {
                engine_features::presentation_activity::ActivityMode::Active
            } else {
                engine_features::presentation_activity::mode(self.runtime.engine().world())
            },
            self.ui_changed,
        );
        self.update_callbacks();
        Ok(())
    }

    /// F5: the newly recorded presentation faults, at most 8 lines per frame and no more than C1's
    /// current 1 s window still allows; the rest wait in the queue for a later frame.
    fn flush_fault_lines(&mut self) {
        let budget = self.cb.log_budget();
        let lines = faults::lock(&self.faults).take_lines(budget);
        for line in lines {
            self.cb.log(EH_LOG_WARN, &line);
        }
    }

    fn frame_stages(&mut self, t: f64) -> Result<()> {
        let elapsed = self
            .last_frame_s
            .replace(t)
            .map_or(0., |last| (t - last).max(0.));
        let host_ms = (t * 1000.) as u64;
        stage!(self, "H1");
        self.diag
            .lab
            .frame_begin(Instant::now(), elapsed, self.accumulator);
        stage!(self, "H2");
        // A Skip frame still admits its own elapsed time and runs every stage but H8-H14.
        let skip = matches!(self.pacing.vsync(t), FrameDecision::Skip);
        self.ui_changed = None;
        self.loading = false;
        stage!(self, "H3");
        self.services
            .pump(self.runtime.engine().world(), host_ms, &mut self.cb)?;
        stage!(self, "H4");
        self.saves.poll(&mut self.services)?;
        let effective = self.lifecycle.effective();
        let render = match effective {
            Effective::Active => true,
            Effective::Inactive => self.inactive_frame_pending,
            Effective::Obscured | Effective::Background => false,
        };
        // H5: a lost renderer, or a re-admission that failed and is retried, is re-admitted
        // before anything else; the frame is frozen like an unadmitted one (L8).
        if render && (self.device_loss_pending() || self.parked.is_some()) {
            stage!(self, "H5");
            self.accumulator = 0.;
            return self.recover_devices(host_ms);
        }
        if self.devices.is_none() || !render {
            self.accumulator = 0.;
            return Ok(());
        }
        let [width, height] = self.surface.size_px;
        let scale = self.surface.scale;
        let logical = logical_size(self.surface.size_px, scale);
        let rect = self.content_rect();
        let Some(devices) = self.devices.as_mut() else {
            return Ok(());
        };
        if width == 0 || height == 0 {
            self.accumulator = 0.;
            return Ok(());
        }
        let Some(viewport) = mobile_viewport::ui_viewport(logical, scale, rect)? else {
            self.accumulator = 0.;
            return Ok(());
        };
        let view = UiViewport {
            surface_px: self.surface.size_px,
            scale,
            safe_px: self.safe_px,
            origin_pt: viewport.origin,
            size_pt: viewport.size,
        };
        if devices.ui_origin != view.origin_pt || devices.ui_size != view.size_pt {
            touch::cancel_all(devices);
        }
        devices.ui_origin = view.origin_pt;
        devices.ui_size = view.size_pt;
        // H6: resource ownership, poll and readiness.
        stage!(self, "H6");
        let settlement_before = devices.resources.settlement_epoch();
        devices
            .resources
            .own_engine("active", self.runtime.engine(), &devices.renderer)?;
        // Until the first frame of these devices is drawn, admission waits for every mixer cue
        // clip (window.rs does the same through `own_initial_audio` before its first frame).
        if !devices.admitted {
            devices
                .resources
                .own_initial_audio("active", self.runtime.engine())?;
        }
        devices
            .resources
            .own_audio(self.runtime.engine(), &devices.audio)?;
        devices
            .resources
            .poll(&mut devices.renderer, &mut devices.audio)?;
        let poll_settled = devices.resources.settlement_epoch() != settlement_before;
        if !devices.resources.ready("active")? {
            self.accumulator = 0.;
            self.loading = true;
            return Ok(());
        }
        validate(&self.runtime)?;
        let ticking = effective == Effective::Active && devices.admitted;
        if ticking {
            let cap = f64::from(self.pacing.tick_cap(t)) * DT;
            self.diag.lab.tick_cap(cap);
            if self.accumulator + elapsed > cap {
                self.pacing.overloaded();
            }
            self.accumulator = (self.accumulator + elapsed).min(cap);
            self.active_ms += elapsed * 1000.;
        } else {
            self.accumulator = 0.;
        }
        // H7: the tick loop.
        let mut stepped = false;
        while self.accumulator >= DT {
            stepped = true;
            stage!(self, "H7");
            stage!(self, "H7.1");
            touch::refresh(devices, &view, self.runtime.paused())?;
            // B4: native UI keeps to 23 messages and 40 KiB beside the platform reservation.
            let ui = if self.runtime.engine().host_channels().is_empty() {
                devices.ui.take_input(self.runtime.engine().world())?
            } else {
                devices
                    .ui
                    .take_input_capped(self.runtime.engine().world(), 23, 40 * 1024)?
            };
            devices.input.set_modal_captured(devices.ui.modal_active());
            let sampled = devices.input.sample(
                self.runtime.engine().world(),
                ui,
                devices.ui.input_captured(),
            )?;
            stage!(self, "H7.2");
            let mut input = self
                .diag
                .lab
                .tape_input(self.runtime.engine().tick(), sampled);
            stage!(self, "H7.3");
            self.services
                .before_step(self.runtime.engine().world(), &mut input, host_ms)?;
            stage!(self, "H7.4");
            self.diag.record_input(&input)?;
            stage!(self, "H7.5");
            let paused = self.runtime.paused();
            if let Err(error) = self.diag.lab.step(&mut self.runtime, input) {
                self.services.step_failed();
                return Err(error);
            }
            devices.sprite_batches_dirty = true;
            if self.runtime.paused() != paused {
                touch::cancel_all(devices);
            }
            stage!(self, "H7.6");
            self.services
                .after_step(self.runtime.engine().world(), host_ms, &mut self.cb)?;
            stage!(self, "H7.7");
            self.saves.after_tick(&self.runtime, &mut self.services)?;
            self.accumulator -= DT;
        }
        if !skip {
            match self.render_frame(&view, effective, t, host_ms, stepped || poll_settled)? {
                None => return Ok(()),
                Some(changed) => self.ui_changed = Some(changed),
            }
        }
        let Some(devices) = self.devices.as_ref() else {
            return Ok(());
        };
        stage!(self, "H15");
        self.diag.frames += 1;
        self.diag.lab.frame_end(self.accumulator, !skip, || {
            devices.renderer.capabilities_json()
        });
        if self.diag.lab.full_report_due(self.diag.frames) {
            self.write_report();
        }
        // Only a running handle autosaves: a RECOVERY handle must not write over the slot.
        if effective == Effective::Active && self.phase == HandlePhase::Running {
            stage!(self, "H16");
            self.saves.autosave_due(
                self.active_ms as u64,
                &mut self.runtime,
                &mut self.services,
            )?;
        }
        Ok(())
    }

    /// H8-H14: resource start, the draw and the share capture. `None` is an early return (the
    /// frame is not counted at H15); `Some(changed)` is `UiPaint.changed` of a drawn frame.
    fn render_frame(
        &mut self,
        view: &UiViewport,
        effective: Effective,
        frame_t: f64,
        host_ms: u64,
        refresh_resources: bool,
    ) -> Result<Option<bool>> {
        let Some(devices) = self.devices.as_mut() else {
            return Ok(None);
        };
        // H8: resource start. When H7 ran no ticks, H6 settled nothing, and devices are already
        // admitted, H6 already updated ownership and verified readiness for the identical world.
        stage!(self, "H8");
        if refresh_resources || !devices.admitted {
            devices
                .resources
                .own_engine("active", self.runtime.engine(), &devices.renderer)?;
            // Until the first frame of these devices is drawn, admission waits for every mixer cue
            // clip (window.rs does the same through `own_initial_audio` before its first frame).
            if !devices.admitted {
                devices
                    .resources
                    .own_initial_audio("active", self.runtime.engine())?;
            }
            devices
                .resources
                .own_audio(self.runtime.engine(), &devices.audio)?;
            devices
                .resources
                .start(&mut devices.renderer, &mut devices.audio)?;
            if !devices.resources.ready("active")? {
                self.accumulator = 0.;
                self.loading = true;
                return Ok(None);
            }
        }
        let engine = self.runtime.engine();
        let lab = &mut self.diag.lab;
        let t_camera = lab.stamp();
        devices.renderer.set_scene_camera(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())?,
        );
        devices.renderer.set_presentation_tick(engine.tick(), 0.)?;
        devices.renderer.set_presentation_time(
            (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32,
        )?;
        lab.time(Phase::Render, t_camera);
        stage!(self, "H9");
        let anchors = if engine
            .world()
            .has_component_type::<engine_features::UiWorldAnchor>()
        {
            world_ui::project(&devices.renderer, engine, view)?
        } else {
            world_ui::UiWorldProjections::new()
        };
        stage!(self, "H10");
        let t = lab.stamp();
        let images = faults::lock(&self.faults).ui_images(&devices.resources.ui_images);
        let paint =
            self.ui_scale
                .paint(&mut devices.ui, engine.world(), view, &anchors, &images)?;
        lab.time(Phase::Ui, t);
        stage!(self, "H11");
        let t = lab.stamp();
        self.ui_scale.upload(&mut devices.renderer, &paint)?;
        lab.time(Phase::Upload, t);
        stage!(self, "H12");
        let now = Instant::now();
        let change = self.quality.apply(
            &mut devices.renderer,
            &QualityFrame {
                interval_ms: self
                    .last_render_at
                    .map_or(0., |at| now.duration_since(at).as_secs_f64() * 1000.),
                render_ms: self.last_render_ms,
                target_ms: 1000. / f64::from(self.pacing.preferred_rate(frame_t)),
            },
        );
        self.last_render_at = Some(now);
        if let Some(fps) = change.frame_cap {
            self.pacing.set_frame_cap(fps);
        }
        if let Some(divisor) = change.ui_divisor {
            self.ui_scale.set_quality_divisor(divisor);
        }
        // H13: draw. A lost device goes to `device_loss.lost()`.
        stage!(self, "H13");
        let t = lab.stamp();
        let draw_start = Instant::now();
        // F5: rows, particles and trails that need a degraded resource are left out of the draw;
        // `presentation_ref` itself, the camera and the UI anchors keep the unfiltered rows.
        let rows =
            faults::lock(&self.faults).filter_rows(engine.presentation_ref(), &devices.renderer);
        if !devices.renderer.render_pipeline_ready(&rows) {
            pollster::block_on(devices.renderer.prepare_scene_render_pipeline(&rows)?)?;
            self.ui_scale.mark_fit_stale();
        }
        sync_audio(
            &mut devices.audio,
            &self.faults,
            engine.world(),
            effective != Effective::Active || self.runtime.paused(),
        )?;
        let mut particles = engine_features::extract_particles(engine.world())?;
        let mut trails = engine_features::extract_trails(engine.world())?;
        if !particles.is_empty() || !trails.is_empty() {
            let faults = faults::lock(&self.faults);
            faults.filter_particles(&mut particles);
            faults.filter_trails(&mut trails);
        }
        if let Some(batches) = engine.sprite_batches()
            && !batches.batches.is_empty()
        {
            let faults = faults::lock(&self.faults);
            let kept_count = batches
                .batches
                .iter()
                .filter(|batch| !faults.contains(&batch.texture))
                .count();
            if kept_count == 0 {
                drop(faults);
                devices.renderer.clear_sprite_batches();
                devices.sprite_batches_dirty = true;
            } else if !devices.sprite_batches_dirty
                && devices.sprite_batches_pool.batches.len() == kept_count
                && devices
                    .sprite_batches_pool
                    .batches
                    .iter()
                    .all(|batch| !faults.contains(&batch.texture))
            {
                drop(faults);
                devices
                    .renderer
                    .set_sprite_batches_shared(Arc::clone(&devices.sprite_batches_pool))?;
            } else {
                devices.renderer.clear_sprite_batches();
                let dst = Arc::make_mut(&mut devices.sprite_batches_pool);
                let mut out_idx = 0;
                for src in &batches.batches {
                    if faults.contains(&src.texture) {
                        continue;
                    }
                    if let Some(slot) = dst.batches.get_mut(out_idx) {
                        if slot.texture != src.texture {
                            slot.texture.clear();
                            slot.texture.push_str(&src.texture);
                        }
                        if slot.filter != src.filter {
                            slot.filter.clear();
                            slot.filter.push_str(&src.filter);
                        }
                        slot.layer = src.layer;
                        slot.blend = src.blend;
                        slot.instances.clear();
                        slot.instances.extend_from_slice(&src.instances);
                    } else {
                        dst.batches.push(src.clone());
                    }
                    out_idx += 1;
                }
                dst.batches.truncate(out_idx);
                drop(faults);
                devices
                    .renderer
                    .set_sprite_batches_shared(Arc::clone(&devices.sprite_batches_pool))?;
                devices.sprite_batches_dirty = false;
            }
        } else {
            devices.renderer.clear_sprite_batches();
            devices.sprite_batches_dirty = true;
        }
        let drawn = devices
            .renderer
            .draw_entities_with_trails(&rows, &particles, &trails);
        if let Err(error) = drawn {
            // A lost device is counted here when the draw is the first to see it; the next frame
            // re-admits (H5). A validation error stays a fault.
            if let RenderStatus::Lost { reason } = devices.renderer.status() {
                return self.count_loss(host_ms, &reason).map(|()| None);
            }
            return Err(error.to_string());
        }
        lab.time(Phase::Render, t);
        self.last_render_ms = draw_start.elapsed().as_secs_f64() * 1000.;
        devices.admitted = true;
        self.ui_scale.after_draw(&devices.renderer);
        self.presented = true;
        self.inactive_frame_pending = false;
        stage!(self, "H14");
        self.share
            .capture(&mut devices.renderer, &mut self.services);
        Ok(Some(paint.changed))
    }

    fn device_loss_pending(&self) -> bool {
        self.devices
            .as_ref()
            .is_some_and(|d| matches!(d.renderer.status(), RenderStatus::Lost { .. }))
    }

    /// L8: count a loss once, at the first check that sees it. `Ok` leaves the re-admission to the
    /// next H5 and freezes ticks until then; the fourth loss in the window is terminal.
    fn count_loss(&mut self, host_ms: u64, reason: &str) -> Result<()> {
        self.accumulator = 0.;
        self.diag
            .breadcrumbs
            .push(&format!("device lost: {reason}"));
        match self.device_loss.lost(host_ms, reason) {
            LossVerdict::Recover => Ok(()),
            LossVerdict::Terminal => self.terminal_loss(reason),
        }
    }

    /// H5: re-create the renderer after a counted (or newly seen) loss. A failed re-admission is
    /// itself a loss and is retried on the next frame until the window runs out.
    fn recover_devices(&mut self, host_ms: u64) -> Result<()> {
        if !self.device_loss.pending() {
            let reason = match self.devices.as_ref().map(|d| d.renderer.status()) {
                Some(RenderStatus::Lost { reason }) => reason,
                _ => "devices were not re-admitted".to_owned(),
            };
            self.count_loss(host_ms, &reason)?;
        }
        match self.readmit_renderer() {
            Ok(()) => {
                self.device_loss.readmitted();
                self.diag.breadcrumbs.push("device re-admitted");
                Ok(())
            }
            Err(error) => {
                let reason = format!("re-admission failed: {}", error.message());
                self.count_loss(host_ms, &reason)
            }
        }
    }

    /// F2 `device_lost`: the runtime is healthy, so exact and progress are saved first.
    fn terminal_loss(&mut self, reason: &str) -> Result<()> {
        // As in `run_transition`: only a Running handle saves. In RECOVERY the runtime is the
        // fresh game and the slot on disk is the one that failed to restore; writing here
        // would overwrite it with no backup.
        if self.phase == HandlePhase::Running
            && let Err(error) = self
                .saves
                .on_exit_active(&mut self.runtime, &mut self.services)
        {
            self.cb
                .log(0, &format!("device_lost: save failed: {error}"));
        }
        self.saves.drain();
        let message = format!("GPU device lost: {reason}");
        self.fail(FaultCode::DeviceLost, &message, EH_RECOVERY_RESTART);
        // The handle is FAULTED: the caller's own fault is a no-op and the call reports it.
        Err(message)
    }
}

/// A8: IOS takes `EH_SURFACE_CA_METAL_LAYER`, ANDROID takes `EH_SURFACE_ANDROID_WINDOW`, and
/// `EH_SURFACE_HEADLESS` is the DESKTOP embed driver only. A window the adapter owns fits any
/// platform.
fn check_platform_surface(platform: u32, source: &SurfaceSource) -> CoreResult<()> {
    match (source, platform) {
        (SurfaceSource::Target(_), _) => Ok(()),
        (SurfaceSource::Raw { kind, .. }, EH_PLATFORM_IOS)
            if *kind == EH_SURFACE_CA_METAL_LAYER =>
        {
            Ok(())
        }
        (SurfaceSource::Raw { kind, .. }, EH_PLATFORM_ANDROID)
            if *kind == EH_SURFACE_ANDROID_WINDOW =>
        {
            Ok(())
        }
        (SurfaceSource::Headless, EH_PLATFORM_DESKTOP) => Ok(()),
        (SurfaceSource::Headless, _) => arg("EH_SURFACE_HEADLESS is the desktop embed driver only"),
        (SurfaceSource::Raw { .. }, EH_PLATFORM_IOS) => {
            arg("this platform takes EH_SURFACE_CA_METAL_LAYER")
        }
        (SurfaceSource::Raw { .. }, EH_PLATFORM_ANDROID) => {
            arg("this platform takes EH_SURFACE_ANDROID_WINDOW")
        }
        (SurfaceSource::Raw { .. }, _) => arg("this platform has only EH_SURFACE_HEADLESS"),
    }
}

/// A8's bounds, plus EI-056 for the offscreen surface.
fn check_surface(source: &SurfaceSource, size_px: [u32; 2], scale: f64) -> CoreResult<()> {
    if size_px.iter().any(|v| !(1..=16_384).contains(v)) {
        return arg("surface size must be 1..=16384 pixels per side");
    }
    if !scale.is_finite() || scale <= 0. || scale > 8. {
        return arg("scale must satisfy 0 < scale <= 8");
    }
    if matches!(source, SurfaceSource::Headless)
        && (size_px.iter().any(|v| *v > 2048)
            || u64::from(size_px[0]) * u64::from(size_px[1]) > 4_194_304)
    {
        return arg("a headless surface allows at most 2048 pixels per side");
    }
    Ok(())
}

fn create_surface(
    instance: &wgpu::Instance,
    source: &SurfaceSource,
) -> CoreResult<wgpu::Surface<'static>> {
    match source {
        SurfaceSource::Target(make) => instance
            .create_surface(make())
            .map_err(|e| CoreError::Fatal(e.to_string())),
        SurfaceSource::Raw { kind, handle } => raw_surface(instance, *kind, *handle as *mut c_void),
        SurfaceSource::Headless => arg("a headless surface has no wgpu surface"),
    }
}

#[cfg(target_vendor = "apple")]
fn raw_surface(
    instance: &wgpu::Instance,
    kind: u32,
    handle: *mut c_void,
) -> CoreResult<wgpu::Surface<'static>> {
    if kind != super::ffi::EH_SURFACE_CA_METAL_LAYER {
        return arg("this platform takes EH_SURFACE_CA_METAL_LAYER");
    }
    // SAFETY: A8: the shell keeps the CAMetalLayer alive until `engine_host_detach_surface`.
    unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(handle)) }
        .map_err(|e| CoreError::Fatal(e.to_string()))
}
#[cfg(target_os = "android")]
fn raw_surface(
    instance: &wgpu::Instance,
    kind: u32,
    handle: *mut c_void,
) -> CoreResult<wgpu::Surface<'static>> {
    use wgpu::rwh::{
        AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    if kind != super::ffi::EH_SURFACE_ANDROID_WINDOW {
        return arg("this platform takes EH_SURFACE_ANDROID_WINDOW");
    }
    let window = std::ptr::NonNull::new(handle).ok_or("surface handle is required")?;
    // SAFETY: A8: the caller holds a reference on the ANativeWindow until detach returns.
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window)),
        })
    }
    .map_err(|e| CoreError::Fatal(e.to_string()))
}
#[cfg(not(any(target_vendor = "apple", target_os = "android")))]
fn raw_surface(_: &wgpu::Instance, _: u32, _: *mut c_void) -> CoreResult<wgpu::Surface<'static>> {
    arg("this platform has only EH_SURFACE_HEADLESS")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T3: prepare runs on a worker and hands its result to the engine thread.
    #[test]
    fn prepared_state_is_send() {
        fn is_send<T: Send>() {}
        is_send::<Prepared>();
        is_send::<Config>();
    }

    #[test]
    fn unpack_reads_through_a_closure_and_verifies_hashes() {
        // A closure stands in for the APK's asset manager.
        let dir = tempfile::tempdir().unwrap();
        let payload = b"payload".to_vec();
        let payloads: Vec<_> = ["scene.json", "assets.index.json", "export-manifest.json"]
            .into_iter()
            .map(|path| serde_json::json!({"path":path,"bytes":payload.len(),"sha256":crate::digest(&payload)}))
            .collect();
        let config = serde_json::json!({"format":"engine-desktop","version":1,"app_id":"com.engine.t","app_name":"T","app_version":"1.0.0","backend":"native","width":320,"height":240,"payloads":payloads});
        let config_bytes = serde_json::to_vec(&config).unwrap();
        let mut reads = Vec::new();
        let root = dir.path().canonicalize().unwrap();
        let result = unpack_content(&root, &mut |path, _| {
            reads.push(path.to_owned());
            match path {
                "desktop.json" => Ok(config_bytes.clone()),
                "player/scene.json" => Ok(b"tampered".to_vec()),
                _ => Err(format!("Missing APK asset {path}")),
            }
        });
        let error = result.err().unwrap();
        assert!(error.contains("hash mismatch"), "{error}");
        assert_eq!(reads, ["desktop.json", "player/scene.json"]);
    }
}
