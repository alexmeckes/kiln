//! Native desktop entrypoint: Rust simulation, shared wgpu renderer and OS devices.
mod admission;
pub mod async_sim;
pub mod coop;
pub mod coop_camera;
pub mod hot_reload;
pub mod interpolation;
#[cfg(feature = "native")]
mod offscreen;
mod pages;
pub mod pipeline_cache_disk;
pub mod pipelined_frame;
mod presentation_faults;
mod resources;
pub mod udp_coop;
pub use async_sim::{AsyncSimDriver, AsyncSimStats};
pub use coop::{
    CoopAsyncEvent, CoopJoinConfig, CoopStats, CoopTransport, NativeCoopSession,
    NonBlockingTcpTransport,
};
pub use coop_camera::{
    CoopCameraConfig, CoopCameraController, CoopCameraMode, CoopCameraState, resolve_coop_camera,
};
pub use hot_reload::{HotReloadConfig, HotReloadStats, SceneHotReloader};
pub use interpolation::{
    DEFAULT_CAMERA_TELEPORT_THRESHOLD, DEFAULT_TELEPORT_DISTANCE_THRESHOLD,
    DesktopVisualInterpolator, InterpolationConfig, InterpolationTelemetry, VisualCamera,
    VisualTransform, compute_alpha, interpolate_camera_view, interpolate_transform, lerp_vec3,
    slerp_quat,
};
pub use pages::PageLoader;
pub use pipeline_cache_disk::{DesktopPipelineCache, PipelineCacheKey, PipelineCacheStore};
pub use pipelined_frame::{
    DEFAULT_BUFFER_SLOTS, ExtractedFrameBuffer, MAX_BUFFER_SLOTS, PipelinedFrameChannel,
    PipelinedFrameStats,
};
pub use udp_coop::{
    DEFAULT_ROLLBACK_WINDOW, NativeUdpCoopSession, UdpCoopEndpoint, UdpCoopJoinConfig, UdpCoopStats,
};
#[cfg(feature = "mobile")]
pub mod mobile;
#[cfg(all(feature = "mobile", target_os = "ios"))]
pub mod mobile_scene;
#[cfg(any(feature = "mobile", test))]
mod mobile_viewport;
mod runtime;
pub(crate) mod ui_upload;
#[cfg(feature = "native")]
pub use ui_upload::UiUploadTelemetry;
#[cfg(feature = "native")]
mod window;
#[cfg(feature = "native")]
use crate::RendererBackend;
use crate::{Result, VerifiedPackage};
pub use runtime::{PlayerRuntime, SlotSave};
#[cfg(feature = "native")]
use serde_json::json;
use std::path::PathBuf;
#[cfg(feature = "native")]
pub use window::gpu_ui::{GPU_UI_WGSL, GpuUiRenderer, GpuUiUploadStats};
#[cfg(feature = "native")]
pub use window::inspector::{
    EntityCausalSummary, EntitySnapshot, GizmoAxis, GizmoDragState, InspectorAction, InspectorEdit,
    InspectorField, LiveInspector, ProjectedGizmo, RayPickHit, apply_inspector_edit_to_engine,
    apply_inspector_edit_to_world, compute_axis_drag_delta, euler_deg_to_quat,
    format_causal_summary_lines, hit_test_gizmo, inspect_entity, project_gizmo_with,
    quat_to_euler_deg, ray_pick_entity,
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowMode {
    #[default]
    Windowed,
    Fullscreen,
    Borderless,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentModeOption {
    #[default]
    Fifo,
    Mailbox,
    Immediate,
    Auto,
}

impl PresentModeOption {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fifo => "fifo",
            Self::Mailbox => "mailbox",
            Self::Immediate => "immediate",
            Self::Auto => "auto",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceMode {
    #[default]
    Full,
    Digest,
    None,
}

#[derive(Debug)]
pub struct Options {
    pub resources: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub verify: bool,
    pub offscreen: bool,
    pub script: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub game_owns_escape: bool,
    pub window_mode: WindowMode,
    pub present_mode: PresentModeOption,
    pub trace_mode: Option<TraceMode>,
    pub fps_overlay: bool,
    /// Lock visual presentation to exact fixed-step tick boundaries (`alpha = 1.0`),
    /// disabling high-refresh sub-tick visual interpolation for deterministic capture.
    pub fixed_step_only: bool,
    /// Enable opaque depth pre-pass + `CompareFunction::Equal` color pass (default `true`,
    /// disabled via `--no-z-prepass`).
    pub depth_prepass: bool,
    /// Enable previous-frame Hi-Z GPU occlusion culling when supported (default `true`,
    /// disabled via `--no-hi-z`).
    pub hi_z_occlusion: bool,
    /// Enable Tiled Forward+ compute light culling when supported (default `true`,
    /// disabled via `--no-tiled-lighting`).
    pub tiled_lighting: bool,
    /// Opt-in dynamic resolution scaling (`default false`, enabled via `--drs`).
    pub dynamic_resolution: bool,
    /// Opt-in background `"kiln-sim-worker"` overlapped simulation thread
    /// (`default false`, toggled via `--async-sim` / `--no-async-sim`).
    pub async_sim: bool,
    pub coop: Option<CoopJoinConfig>,
    pub udp_coop: Option<UdpCoopJoinConfig>,
    pub coop_camera: Option<CoopCameraConfig>,
    pub hot_reload: Option<HotReloadConfig>,
    pub hot_reload_assets: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            resources: None,
            data_dir: None,
            verify: false,
            offscreen: false,
            script: None,
            report: None,
            game_owns_escape: false,
            window_mode: WindowMode::default(),
            present_mode: PresentModeOption::default(),
            trace_mode: None,
            fps_overlay: false,
            fixed_step_only: false,
            depth_prepass: true,
            hi_z_occlusion: true,
            tiled_lighting: true,
            dynamic_resolution: false,
            async_sim: false,
            coop: None,
            udp_coop: None,
            coop_camera: None,
            hot_reload: None,
            hot_reload_assets: None,
        }
    }
}

/// Resolved desktop performance toggles derived from [`Options`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct DesktopPerfSettings {
    pub depth_prepass: bool,
    pub hi_z_occlusion: bool,
    pub tiled_lighting: bool,
    pub dynamic_resolution: bool,
    pub async_sim: bool,
}

impl Default for DesktopPerfSettings {
    fn default() -> Self {
        Self::from_options(&Options::default())
    }
}

impl DesktopPerfSettings {
    pub fn from_options(options: &Options) -> Self {
        Self {
            depth_prepass: options.depth_prepass,
            hi_z_occlusion: options.hi_z_occlusion,
            tiled_lighting: options.tiled_lighting,
            dynamic_resolution: options.dynamic_resolution,
            async_sim: options.async_sim,
        }
    }
}
#[cfg(feature = "native")]
pub fn main_entry(factory: Option<engine_runtime::ApplicationFactory>) {
    if let Err(error) = run(factory) {
        eprintln!(
            "{}",
            json!({"ok":false,"error":{"code":"native_player","message":error}})
        );
        std::process::exit(1);
    }
}
#[cfg(feature = "native")]
pub(super) fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    let mut saw_fullscreen = false;
    let mut saw_borderless = false;
    let mut coop_join: Option<std::net::SocketAddr> = None;
    let mut udp_join: Option<std::net::SocketAddr> = None;
    let mut udp_relay: Option<std::net::SocketAddr> = None;
    let mut room_code: Option<String> = None;
    let mut rollback_window: Option<usize> = None;
    let mut coop_peer: Option<String> = None;
    let mut coop_ticket_file: Option<PathBuf> = None;
    let mut coop_lead: Option<u8> = None;
    let mut coop_camera_mode: Option<CoopCameraMode> = None;
    let mut coop_camera_distance: Option<f32> = None;
    let mut coop_camera_follow_platform_yaw = false;
    let mut hot_reload_path: Option<PathBuf> = None;
    let mut hot_reload_assets: Option<PathBuf> = None;
    let mut hot_reload_poll_ms: Option<u64> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--resources" => {
                options.resources = Some(args.next().ok_or("Missing resources path")?.into())
            }
            "--data-dir" => {
                options.data_dir = Some(args.next().ok_or("Missing save directory")?.into())
            }
            "--verify" => options.verify = true,
            "--offscreen" => options.offscreen = true,
            "--script" => options.script = Some(args.next().ok_or("Missing script")?.into()),
            "--report" => options.report = Some(args.next().ok_or("Missing report")?.into()),
            "--game-owns-escape" => options.game_owns_escape = true,
            "--fullscreen" => {
                saw_fullscreen = true;
                options.window_mode = WindowMode::Fullscreen;
            }
            "--borderless" => {
                saw_borderless = true;
                options.window_mode = WindowMode::Borderless;
            }
            "--present-mode" => {
                let value = args
                    .next()
                    .ok_or("Missing present mode (expected fifo, mailbox, immediate, or auto)")?;
                options.present_mode = match value.as_str() {
                    "fifo" => PresentModeOption::Fifo,
                    "mailbox" => PresentModeOption::Mailbox,
                    "immediate" => PresentModeOption::Immediate,
                    "auto" => PresentModeOption::Auto,
                    _ => {
                        return Err(format!(
                            "Invalid --present-mode '{value}': expected fifo, mailbox, immediate, or auto"
                        ));
                    }
                };
            }
            "--trace" => {
                let value = args
                    .next()
                    .ok_or("Missing trace mode (expected full, digest, or none)")?;
                options.trace_mode = Some(match value.as_str() {
                    "full" => TraceMode::Full,
                    "digest" => TraceMode::Digest,
                    "none" => TraceMode::None,
                    _ => {
                        return Err(format!(
                            "Invalid --trace '{value}': expected full, digest, or none"
                        ));
                    }
                });
            }
            "--fps-overlay" => options.fps_overlay = true,
            "--fixed-step-only" => options.fixed_step_only = true,
            "--no-z-prepass" => options.depth_prepass = false,
            "--no-hi-z" => options.hi_z_occlusion = false,
            "--no-tiled-lighting" => options.tiled_lighting = false,
            "--drs" => options.dynamic_resolution = true,
            "--async-sim" => options.async_sim = true,
            "--no-async-sim" => options.async_sim = false,
            "--coop-join" => {
                if coop_join.is_some() {
                    return Err("Duplicate --coop-join argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --coop-join address (expected host:port)")?;
                let addr: std::net::SocketAddr = value.parse().map_err(|_| {
                    format!("Invalid --coop-join address '{value}': expected IP:PORT")
                })?;
                coop_join = Some(addr);
            }
            "--udp-join" => {
                if udp_join.is_some() {
                    return Err("Duplicate --udp-join argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --udp-join address (expected host:port)")?;
                let addr: std::net::SocketAddr = value.parse().map_err(|_| {
                    format!("Invalid --udp-join address '{value}': expected IP:PORT")
                })?;
                udp_join = Some(addr);
            }
            "--udp-relay" => {
                if udp_relay.is_some() {
                    return Err("Duplicate --udp-relay argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --udp-relay address (expected host:port)")?;
                let addr: std::net::SocketAddr = value.parse().map_err(|_| {
                    format!("Invalid --udp-relay address '{value}': expected IP:PORT")
                })?;
                udp_relay = Some(addr);
            }
            "--room" => {
                if room_code.is_some() {
                    return Err("Duplicate --room argument".into());
                }
                room_code = Some(args.next().ok_or("Missing --room code")?);
            }
            "--rollback-window" => {
                if rollback_window.is_some() {
                    return Err("Duplicate --rollback-window argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --rollback-window value (expected 1..30)")?;
                let window: usize = value.parse().map_err(|_| {
                    format!("Invalid --rollback-window '{value}': expected integer 1..30")
                })?;
                rollback_window = Some(window);
            }
            "--coop-peer" => {
                if coop_peer.is_some() {
                    return Err("Duplicate --coop-peer argument".into());
                }
                coop_peer = Some(args.next().ok_or("Missing --coop-peer name")?);
            }
            "--coop-ticket-file" => {
                if coop_ticket_file.is_some() {
                    return Err("Duplicate --coop-ticket-file argument".into());
                }
                coop_ticket_file =
                    Some(args.next().ok_or("Missing --coop-ticket-file path")?.into());
            }
            "--coop-lead" => {
                if coop_lead.is_some() {
                    return Err("Duplicate --coop-lead argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --coop-lead value (expected 1..7)")?;
                let lead: u8 = value
                    .parse()
                    .map_err(|_| format!("Invalid --coop-lead '{value}': expected integer 1..7"))?;
                coop_lead = Some(lead);
            }
            "--coop-camera" => {
                if coop_camera_mode.is_some() {
                    return Err("Duplicate --coop-camera argument".into());
                }
                let value = args.next().ok_or(
                    "Missing --coop-camera mode (expected auto, third-person, first-person, or scene)",
                )?;
                coop_camera_mode = Some(CoopCameraMode::parse(&value)?);
            }
            "--coop-camera-distance" => {
                if coop_camera_distance.is_some() {
                    return Err("Duplicate --coop-camera-distance argument".into());
                }
                let value = args.next().ok_or(format!(
                    "Missing --coop-camera-distance value (expected {}..={})",
                    coop_camera::MIN_THIRD_PERSON_DISTANCE,
                    coop_camera::MAX_THIRD_PERSON_DISTANCE
                ))?;
                let distance: f32 = value.parse().map_err(|_| {
                    format!(
                        "Invalid --coop-camera-distance '{value}': expected finite number in {}..={}",
                        coop_camera::MIN_THIRD_PERSON_DISTANCE,
                        coop_camera::MAX_THIRD_PERSON_DISTANCE
                    )
                })?;
                coop_camera_distance = Some(distance);
            }
            "--coop-camera-follow-platform-yaw" => {
                coop_camera_follow_platform_yaw = true;
            }
            "--hot-reload" => {
                if hot_reload_path.is_some() {
                    return Err("Duplicate --hot-reload argument".into());
                }
                let value = args.next().ok_or("Missing --hot-reload scene path")?;
                hot_reload_path = Some(PathBuf::from(value));
            }
            "--hot-reload-assets" => {
                if hot_reload_assets.is_some() {
                    return Err("Duplicate --hot-reload-assets argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --hot-reload-assets directory path")?;
                hot_reload_assets = Some(PathBuf::from(value));
            }
            "--hot-reload-poll-ms" => {
                if hot_reload_poll_ms.is_some() {
                    return Err("Duplicate --hot-reload-poll-ms argument".into());
                }
                let value = args
                    .next()
                    .ok_or("Missing --hot-reload-poll-ms value (expected 1..=60000)")?;
                let poll_ms: u64 = value.parse().map_err(|_| {
                    format!(
                        "Invalid --hot-reload-poll-ms '{value}': expected integer {}..={}",
                        hot_reload::MIN_HOT_RELOAD_POLL_MS,
                        hot_reload::MAX_HOT_RELOAD_POLL_MS
                    )
                })?;
                hot_reload_poll_ms = Some(poll_ms);
            }
            _ => return Err(format!("Unknown native player argument: {arg}")),
        }
    }
    let has_udp_flags = udp_join.is_some()
        || udp_relay.is_some()
        || room_code.is_some()
        || rollback_window.is_some();
    let has_tcp_only_flags = coop_join.is_some() || coop_lead.is_some();
    if has_udp_flags && has_tcp_only_flags {
        return Err(
            "Cannot combine TCP co-op flags (--coop-join/--coop-lead) with UDP rollback flags (--udp-join/--udp-relay/--room/--rollback-window)"
                .into(),
        );
    }
    if has_udp_flags {
        let endpoint = match (udp_join, udp_relay, room_code) {
            (Some(addr), None, None) => UdpCoopEndpoint::Direct { addr },
            (None, Some(addr), Some(code)) => UdpCoopEndpoint::Relay {
                addr,
                room_code: code,
            },
            (Some(_), Some(_), _) | (Some(_), None, Some(_)) => {
                return Err("--udp-join cannot be combined with --udp-relay or --room".into());
            }
            (None, Some(_), None) | (None, None, Some(_)) => {
                return Err(
                    "UDP relay co-op requires both --udp-relay <host:port> and --room <code> together"
                        .into(),
                );
            }
            (None, None, None) => {
                return Err(
                    "--udp-join <host:port> or --udp-relay <host:port> --room <code> is required with --rollback-window"
                        .into(),
                );
            }
        };
        let peer = coop_peer.ok_or("--coop-peer <peer> is required with UDP co-op")?;
        let ticket_file =
            coop_ticket_file.ok_or("--coop-ticket-file <path> is required with UDP co-op")?;
        let window = rollback_window.unwrap_or(udp_coop::DEFAULT_ROLLBACK_WINDOW);
        options.udp_coop = Some(UdpCoopJoinConfig::from_ticket_file(
            endpoint,
            peer,
            &ticket_file,
            window,
        )?);
    } else if coop_join.is_some()
        || coop_peer.is_some()
        || coop_ticket_file.is_some()
        || coop_lead.is_some()
    {
        let addr =
            coop_join.ok_or("--coop-join <host:port> is required when co-op flags are set")?;
        let peer = coop_peer.ok_or("--coop-peer <peer> is required with --coop-join")?;
        let ticket_file =
            coop_ticket_file.ok_or("--coop-ticket-file <path> is required with --coop-join")?;
        let lead = coop_lead.unwrap_or(coop::DEFAULT_COOP_LEAD);
        options.coop = Some(CoopJoinConfig::from_ticket_file(
            addr,
            peer,
            &ticket_file,
            lead,
        )?);
    }
    let has_coop_camera_flags = coop_camera_mode.is_some()
        || coop_camera_distance.is_some()
        || coop_camera_follow_platform_yaw;
    if options.coop.is_some() || options.udp_coop.is_some() {
        let mut cam = CoopCameraConfig::default();
        if let Some(mode) = coop_camera_mode {
            cam.mode = mode;
        }
        if let Some(distance) = coop_camera_distance {
            cam.third_person_distance = distance;
        }
        cam.follow_platform_yaw = coop_camera_follow_platform_yaw;
        cam.validate()?;
        options.coop_camera = Some(cam);
    } else if has_coop_camera_flags {
        return Err(
            "--coop-camera, --coop-camera-distance, and --coop-camera-follow-platform-yaw require --coop-join or --udp-join"
                .into(),
        );
    }
    if saw_fullscreen && saw_borderless {
        return Err("--fullscreen and --borderless cannot be combined".into());
    }
    if options.offscreen && (options.script.is_none() || options.report.is_none()) {
        return Err("--offscreen requires --script and --report".into());
    }
    if options.offscreen && (options.coop.is_some() || options.udp_coop.is_some()) {
        return Err("--offscreen cannot be combined with --coop-join or --udp-join".into());
    }
    if let Some(scene_path) = hot_reload_path {
        if options.coop.is_some() || options.udp_coop.is_some() {
            return Err("--hot-reload cannot be combined with --coop-join or --udp-join".into());
        }
        if options.offscreen {
            return Err("--hot-reload cannot be combined with --offscreen".into());
        }
        let poll_ms = hot_reload_poll_ms.unwrap_or(hot_reload::DEFAULT_HOT_RELOAD_POLL_MS);
        options.hot_reload = Some(HotReloadConfig::with_options(
            scene_path,
            poll_ms,
            hot_reload_assets,
        )?);
    } else if let Some(assets_dir) = hot_reload_assets {
        if options.coop.is_none() {
            return Err("--hot-reload-assets requires --hot-reload <scene> or --coop-join".into());
        }
        crate::package::validate_hot_reload_assets_dir(&assets_dir)?;
        options.hot_reload_assets = Some(assets_dir);
    } else if hot_reload_poll_ms.is_some() {
        return Err("--hot-reload-poll-ms requires --hot-reload <scene>".into());
    }
    if options.script.is_some() && options.report.is_none() {
        return Err("Script requires --report".into());
    }
    Ok(options)
}
#[cfg(feature = "native")]
fn run(factory: Option<engine_runtime::ApplicationFactory>) -> Result<()> {
    if let Some(factory) = factory {
        engine_runtime::install_application(factory)?;
    }
    let options = parse_args(std::env::args().skip(1))?;
    let resources = match &options.resources {
        Some(p) => p.clone(),
        None => {
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            let directory = executable.parent().ok_or("Missing executable directory")?;
            #[cfg(target_os = "macos")]
            let directory = directory
                .parent()
                .ok_or("Missing app bundle")?
                .join("Resources");
            directory.to_path_buf()
        }
    };
    let package = crate::package::verify_native_package(
        &resources.join("desktop.json"),
        &resources.join("player"),
    )?;
    if package.config.backend != RendererBackend::Native {
        return Err("Native player requires a native package".into());
    }
    let mut runtime = PlayerRuntime::from_package(&package)?;
    // Scripted verification/replay and network play keep the Full default.
    if !options.verify
        && options.script.is_none()
        && options.coop.is_none()
        && options.udp_coop.is_none()
    {
        runtime.apply_build_validation_policy()?;
    }
    crate::native_ui::NativeUi::validate(runtime.engine().world())?;
    crate::native_input::NativeInput::validate(runtime.engine().world())?;
    admission::verify_content(&package, &runtime)?;
    if options.verify {
        println!(
            "{}",
            json!({"ok":true,"result":{"verified":true,"runtime":"native","app_id":package.config.app_id,"catalog_hash":engine_core::canonical_hash(&runtime.engine().catalog())?,"content_admission":"passed","device_admission":"not_run"}})
        );
        return Ok(());
    }
    if options.offscreen {
        offscreen::run(package, runtime, options)
    } else {
        window::run(package, runtime, options)
    }
}
#[cfg(all(feature = "native", any(target_os = "linux", test)))]
fn linux_data_root(
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<PathBuf> {
    if let Some(xdg) = xdg_data_home.filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    Ok(PathBuf::from(home.ok_or("Missing HOME")?).join(".local/share"))
}
#[cfg(feature = "native")]
pub(super) fn data_dir(app_id: &str) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let root = PathBuf::from(std::env::var_os("HOME").ok_or("Missing HOME")?)
        .join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LOCALAPPDATA")?);
    #[cfg(target_os = "linux")]
    let root = linux_data_root(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))?;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let root: PathBuf = return Err("Native desktop saves require macOS, Windows, or Linux".into());
    Ok(root.join(app_id).join("saves"))
}
/// Collect deduplicated texture IDs referenced by `engine.sprite_batches@1`, if enabled.
pub(crate) fn sprite_batch_texture_ids(engine: &engine_core::Engine) -> Vec<String> {
    let Some(batches) = engine.sprite_batches() else {
        return Vec::new();
    };
    let mut ids: Vec<String> = batches
        .batches
        .iter()
        .map(|batch| batch.texture.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

impl VerifiedPackage {
    pub fn file(&self, path: &str) -> Result<&[u8]> {
        self.files
            .get(path)
            .map(|b| b.as_ref())
            .ok_or_else(|| format!("Missing verified payload: {path}"))
    }
}

/// Game-raised desktop host request event kinds (`GameEvent::kind`), processed strictly
/// after each simulation step as host-side I/O without mutating simulation state.
pub const HOST_SAVE_EVENT: &str = "host.save";
pub const HOST_WRITE_DOCUMENT_EVENT: &str = "host.write_document";
/// Close the player as if its window had been closed. Ignored in co-op and while a script drives
/// the player.
pub const HOST_QUIT_EVENT: &str = "host.quit";
/// Enter or leave borderless fullscreen; the message is `on` or `off`. Ignored like `host.quit`.
/// A game that registers an input action of the same name reads 1 from it while the player's
/// window is fullscreen, also after Alt+Enter or `--fullscreen`.
pub const HOST_FULLSCREEN_EVENT: &str = "host.fullscreen";
pub const MAX_HOST_REQUESTS_PER_TICK: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum DesktopHostRequest {
    SaveSlot {
        slot: String,
        label: String,
    },
    WriteDocument {
        name: String,
        document: serde_json::Value,
    },
    Quit,
    Fullscreen(bool),
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DesktopHostStats {
    pub executed: u64,
    pub saves: u64,
    pub documents: u64,
    pub failed: u64,
    pub last_error: Option<String>,
    /// Asked of the window and not yet done. Hosts without a window leave these alone.
    #[serde(skip)]
    pub quit: bool,
    #[serde(skip)]
    pub fullscreen: Option<bool>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HostSavePayload {
    slot: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HostWriteDocumentPayload {
    name: String,
    document: serde_json::Value,
}

/// Parse one game-emitted desktop host request event (`host.save`, `host.write_document`,
/// `host.quit` or `host.fullscreen`).
pub fn parse_desktop_host_event(
    event: &engine_core::GameEvent,
) -> Option<Result<DesktopHostRequest>> {
    match event.kind.as_str() {
        HOST_SAVE_EVENT => {
            let trimmed = event.message.trim();
            if trimmed.is_empty() {
                return Some(Ok(DesktopHostRequest::SaveSlot {
                    slot: "quick".into(),
                    label: "Game save".into(),
                }));
            }
            if trimmed.starts_with('{') {
                let parsed: std::result::Result<HostSavePayload, _> = serde_json::from_str(trimmed);
                Some(
                    parsed
                        .map_err(|e| format!("Invalid host.save payload: {e}"))
                        .and_then(|payload| {
                            runtime::validate_slot_name(&payload.slot)?;
                            let label = payload.label.unwrap_or_else(|| "Game save".into());
                            if label.is_empty() || label.len() > 64 {
                                return Err("host.save label must be 1..64 bytes".into());
                            }
                            Ok(DesktopHostRequest::SaveSlot {
                                slot: payload.slot,
                                label,
                            })
                        }),
                )
            } else {
                Some(
                    runtime::validate_slot_name(trimmed).map(|()| DesktopHostRequest::SaveSlot {
                        slot: trimmed.to_owned(),
                        label: "Game save".into(),
                    }),
                )
            }
        }
        HOST_WRITE_DOCUMENT_EVENT => {
            let parsed: std::result::Result<HostWriteDocumentPayload, _> =
                serde_json::from_str(event.message.trim());
            Some(
                parsed
                    .map_err(|e| format!("Invalid host.write_document payload: {e}"))
                    .and_then(|payload| {
                        crate::storage::validate_document_name(&payload.name)?;
                        Ok(DesktopHostRequest::WriteDocument {
                            name: payload.name,
                            document: payload.document,
                        })
                    }),
            )
        }
        HOST_QUIT_EVENT => Some(Ok(DesktopHostRequest::Quit)),
        HOST_FULLSCREEN_EVENT => Some(match event.message.trim() {
            "on" => Ok(DesktopHostRequest::Fullscreen(true)),
            "off" => Ok(DesktopHostRequest::Fullscreen(false)),
            other => Err(format!(
                "host.fullscreen message must be on or off, not {other:?}"
            )),
        }),
        _ => None,
    }
}

/// Count existing events for `tick` before calling `runtime.step(...)` so only newly emitted
/// events from this step are dispatched (never replaying restored or earlier-tick events).
#[cfg(feature = "native")]
pub(super) fn count_events_at_tick(runtime: &PlayerRuntime, tick: u64) -> usize {
    runtime
        .engine()
        .world()
        .events()
        .iter()
        .filter(|event| event.tick == tick)
        .count()
}

/// Process all game-raised desktop host requests emitted during the tick that just ran.
/// Never modifies simulation state or checkpoints.
#[cfg(feature = "native")]
pub(super) fn dispatch_desktop_host_requests(
    runtime: &mut PlayerRuntime,
    store: &crate::SaveStore,
    app_id: &str,
    tick_before: u64,
    pre_tick_events: usize,
    stats: &mut DesktopHostStats,
    fail_fast: bool,
) -> Result<()> {
    let mut requests = Vec::new();
    for event in runtime
        .engine()
        .world()
        .events()
        .iter()
        .filter(|event| event.tick == tick_before)
        .skip(pre_tick_events)
    {
        if let Some(parsed) = parse_desktop_host_event(event) {
            if requests.len() >= MAX_HOST_REQUESTS_PER_TICK {
                let err =
                    format!("Desktop host requests exceeded {MAX_HOST_REQUESTS_PER_TICK} per tick");
                stats.failed = stats.failed.saturating_add(1);
                stats.last_error = Some(err.clone());
                if fail_fast {
                    return Err(err);
                }
                break;
            }
            requests.push(parsed);
        }
    }
    for parsed in requests {
        let outcome = parsed.and_then(|request| match request {
            DesktopHostRequest::SaveSlot { slot, label } => {
                runtime.write_named_slot(store, app_id, &slot, &label)?;
                stats.saves = stats.saves.saturating_add(1);
                Ok(())
            }
            DesktopHostRequest::WriteDocument { name, document } => {
                // Like a save: nothing a partial step left unchecked reaches disk.
                runtime.validate_full()?;
                store.write_document(&name, &document)?;
                stats.documents = stats.documents.saturating_add(1);
                Ok(())
            }
            DesktopHostRequest::Quit => {
                stats.quit = true;
                Ok(())
            }
            DesktopHostRequest::Fullscreen(on) => {
                stats.fullscreen = Some(on);
                Ok(())
            }
        });
        match outcome {
            Ok(()) => stats.executed = stats.executed.saturating_add(1),
            Err(error) => {
                stats.failed = stats.failed.saturating_add(1);
                stats.last_error = Some(error.clone());
                if fail_fast {
                    return Err(error);
                }
                eprintln!("Native host request rejected: {error}");
            }
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn parse(args: &[&str]) -> Result<Options> {
        parse_args(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn parse_args_accepts_window_present_trace_escape_and_fps_flags() {
        let opts = parse(&[
            "--fullscreen",
            "--present-mode",
            "mailbox",
            "--game-owns-escape",
            "--fps-overlay",
            "--trace",
            "digest",
        ])
        .unwrap();
        assert_eq!(opts.window_mode, WindowMode::Fullscreen);
        assert_eq!(opts.present_mode, PresentModeOption::Mailbox);
        assert!(opts.game_owns_escape);
        assert!(opts.fps_overlay);
        assert_eq!(opts.trace_mode, Some(TraceMode::Digest));

        let borderless = parse(&["--borderless", "--present-mode", "auto"]).unwrap();
        assert_eq!(borderless.window_mode, WindowMode::Borderless);
        assert_eq!(borderless.present_mode, PresentModeOption::Auto);
        assert_eq!(borderless.present_mode.as_str(), "auto");

        let immediate = parse(&["--present-mode", "immediate", "--trace", "none"]).unwrap();
        assert_eq!(immediate.present_mode, PresentModeOption::Immediate);
        assert_eq!(immediate.trace_mode, Some(TraceMode::None));
        assert!(!immediate.fixed_step_only);

        let fixed = parse(&["--fixed-step-only"]).unwrap();
        assert!(fixed.fixed_step_only);
    }

    #[test]
    fn options_desktop_perf_defaults_and_cli_flags() {
        let defaults = Options::default();
        assert!(defaults.depth_prepass);
        assert!(defaults.hi_z_occlusion);
        assert!(defaults.tiled_lighting);
        assert!(!defaults.dynamic_resolution);

        let parsed_defaults = parse(&[]).unwrap();
        assert!(parsed_defaults.depth_prepass);
        assert!(parsed_defaults.hi_z_occlusion);
        assert!(parsed_defaults.tiled_lighting);
        assert!(!parsed_defaults.dynamic_resolution);

        let with_drs = parse(&["--drs"]).unwrap();
        assert!(with_drs.depth_prepass);
        assert!(with_drs.hi_z_occlusion);
        assert!(with_drs.tiled_lighting);
        assert!(with_drs.dynamic_resolution);

        let no_z = parse(&["--no-z-prepass"]).unwrap();
        assert!(!no_z.depth_prepass);
        assert!(no_z.hi_z_occlusion);
        assert!(no_z.tiled_lighting);
        assert!(!no_z.dynamic_resolution);

        let no_hiz = parse(&["--no-hi-z"]).unwrap();
        assert!(no_hiz.depth_prepass);
        assert!(!no_hiz.hi_z_occlusion);
        assert!(no_hiz.tiled_lighting);
        assert!(!no_hiz.dynamic_resolution);

        let no_tiled = parse(&["--no-tiled-lighting"]).unwrap();
        assert!(no_tiled.depth_prepass);
        assert!(no_tiled.hi_z_occlusion);
        assert!(!no_tiled.tiled_lighting);
        assert!(!no_tiled.dynamic_resolution);

        let all_toggled = parse(&[
            "--no-z-prepass",
            "--no-hi-z",
            "--no-tiled-lighting",
            "--drs",
            "--async-sim",
        ])
        .unwrap();
        assert!(!all_toggled.depth_prepass);
        assert!(!all_toggled.hi_z_occlusion);
        assert!(!all_toggled.tiled_lighting);
        assert!(all_toggled.dynamic_resolution);
        assert!(all_toggled.async_sim);

        let perf_default = DesktopPerfSettings::default();
        assert!(perf_default.depth_prepass);
        assert!(perf_default.hi_z_occlusion);
        assert!(perf_default.tiled_lighting);
        assert!(!perf_default.dynamic_resolution);
        assert!(!perf_default.async_sim);

        let perf_from_opts = DesktopPerfSettings::from_options(&all_toggled);
        assert!(!perf_from_opts.depth_prepass);
        assert!(!perf_from_opts.hi_z_occlusion);
        assert!(!perf_from_opts.tiled_lighting);
        assert!(perf_from_opts.dynamic_resolution);
        assert!(perf_from_opts.async_sim);

        let disabled_again = parse(&["--async-sim", "--no-async-sim"]).unwrap();
        assert!(!disabled_again.async_sim);
        assert!(!DesktopPerfSettings::from_options(&disabled_again).async_sim);
    }

    #[test]
    fn parse_args_rejects_conflicting_window_modes_and_invalid_values() {
        assert!(parse(&["--fullscreen", "--borderless"]).is_err());
        assert!(parse(&["--present-mode", "invalid"]).is_err());
        assert!(parse(&["--present-mode"]).is_err());
        assert!(parse(&["--trace", "verbose"]).is_err());
        assert!(parse(&["--trace"]).is_err());
    }

    #[test]
    fn parse_args_accepts_coop_flags_with_ticket_file_and_redacts_debug() {
        let temp = tempfile::tempdir().unwrap();
        let ticket = "desktop-cli-coop-secret-alice-0000000000000000";
        let ticket_path = temp.path().join("tickets.json");
        std::fs::write(&ticket_path, format!(r#"{{"alice":"{ticket}"}}"#)).unwrap();
        let ticket_arg = ticket_path.to_str().unwrap();

        let opts = parse(&[
            "--coop-join",
            "127.0.0.1:45100",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_arg,
            "--coop-lead",
            "3",
        ])
        .unwrap();
        let coop = opts.coop.as_ref().expect("coop config parsed");
        assert_eq!(coop.addr, "127.0.0.1:45100".parse().unwrap());
        assert_eq!(coop.peer, "alice");
        assert_eq!(coop.ticket, ticket);
        assert_eq!(coop.lead, 3);
        let debug = format!("{opts:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(ticket));

        // Omitting --coop-lead uses default lead (2)
        let default_lead = parse(&[
            "--coop-join",
            "192.168.1.50:45100",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_arg,
        ])
        .unwrap();
        assert_eq!(default_lead.coop.unwrap().lead, coop::DEFAULT_COOP_LEAD);
    }

    #[test]
    fn parse_args_rejects_incomplete_duplicate_or_invalid_coop_flags() {
        let temp = tempfile::tempdir().unwrap();
        let ticket_path = temp.path().join("alice.ticket");
        std::fs::write(
            &ticket_path,
            "desktop-cli-coop-secret-alice-0000000000000000\n",
        )
        .unwrap();
        let ticket_arg = ticket_path.to_str().unwrap();

        assert!(parse(&["--coop-join", "127.0.0.1:45100"]).is_err());
        assert!(parse(&["--coop-peer", "alice"]).is_err());
        assert!(parse(&["--coop-ticket-file", ticket_arg]).is_err());
        assert!(parse(&["--coop-lead", "2"]).is_err());
        assert!(
            parse(&[
                "--coop-join",
                "not-an-addr",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_arg,
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_arg,
                "--coop-lead",
                "0",
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_arg,
                "--coop-lead",
                "8",
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-join",
                "127.0.0.1:45101",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_arg,
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--offscreen",
                "--script",
                "script.json",
                "--report",
                "report.json",
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_arg,
            ])
            .is_err()
        );
    }

    #[test]
    fn parse_args_accepts_hot_reload_and_rejects_conflicts_and_invalid_paths() {
        let temp = tempfile::tempdir().unwrap();
        let scene_path = temp.path().join("main.scene.json");
        std::fs::write(
            &scene_path,
            r#"{"schema_version":1,"id":"00000000-0000-4000-8000-000000000001","label":"Test","entities":{}}"#,
        )
        .unwrap();
        let scene_arg = scene_path.to_str().unwrap();

        let opts = parse(&["--hot-reload", scene_arg]).unwrap();
        let hr = opts.hot_reload.as_ref().expect("hot-reload parsed");
        assert_eq!(hr.scene_path, scene_path);
        assert_eq!(hr.poll_interval_ms, hot_reload::DEFAULT_HOT_RELOAD_POLL_MS);
        assert_eq!(hr.hot_reload_assets, None);

        // Optional --hot-reload-assets and --hot-reload-poll-ms accepted in any order
        let assets_dir = temp.path().join("assets");
        std::fs::create_dir(&assets_dir).unwrap();
        let assets_arg = assets_dir.to_str().unwrap();
        let opts_with_assets = parse(&[
            "--hot-reload-assets",
            assets_arg,
            "--hot-reload-poll-ms",
            "100",
            "--hot-reload",
            scene_arg,
        ])
        .unwrap();
        let hr_assets = opts_with_assets.hot_reload.expect("hot-reload parsed");
        assert_eq!(hr_assets.scene_path, scene_path);
        assert_eq!(hr_assets.poll_interval_ms, 100);
        assert_eq!(
            hr_assets.hot_reload_assets.as_deref(),
            Some(assets_dir.as_path())
        );

        // Missing value, duplicate flag, missing file, standalone/invalid assets or poll-ms
        assert!(parse(&["--hot-reload"]).is_err());
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload", scene_arg]).is_err());
        assert!(parse(&["--hot-reload-assets", assets_arg]).is_err());
        assert!(parse(&["--hot-reload-poll-ms", "100"]).is_err());
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload-assets"]).is_err());
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload-poll-ms"]).is_err());
        assert!(
            parse(&[
                "--hot-reload",
                scene_arg,
                "--hot-reload-assets",
                assets_arg,
                "--hot-reload-assets",
                assets_arg,
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--hot-reload",
                scene_arg,
                "--hot-reload-poll-ms",
                "100",
                "--hot-reload-poll-ms",
                "200",
            ])
            .is_err()
        );
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload-poll-ms", "0"]).is_err());
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload-poll-ms", "60001"]).is_err());
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload-poll-ms", "fast"]).is_err());
        assert!(
            parse(&[
                "--hot-reload",
                scene_arg,
                "--hot-reload-assets",
                temp.path().join("missing-assets").to_str().unwrap(),
            ])
            .is_err()
        );
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload-assets", scene_arg,]).is_err());
        #[cfg(unix)]
        {
            let linked_assets = temp.path().join("linked-assets");
            std::os::unix::fs::symlink(&assets_dir, &linked_assets).unwrap();
            assert!(
                parse(&[
                    "--hot-reload",
                    scene_arg,
                    "--hot-reload-assets",
                    linked_assets.to_str().unwrap(),
                ])
                .is_err()
            );
        }
        assert!(
            parse(&[
                "--hot-reload",
                temp.path().join("absent.json").to_str().unwrap()
            ])
            .is_err()
        );

        // Incompatible with --offscreen and --coop-join
        assert!(
            parse(&[
                "--hot-reload",
                scene_arg,
                "--offscreen",
                "--script",
                "script.json",
                "--report",
                "report.json",
            ])
            .is_err()
        );
        let ticket_path = temp.path().join("alice.ticket");
        std::fs::write(
            &ticket_path,
            "desktop-cli-coop-secret-alice-0000000000000000\n",
        )
        .unwrap();
        assert!(
            parse(&[
                "--hot-reload",
                scene_arg,
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_path.to_str().unwrap(),
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--hot-reload",
                scene_arg,
                "--udp-join",
                "127.0.0.1:45101",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_path.to_str().unwrap(),
            ])
            .is_err()
        );

        // --hot-reload-assets IS accepted alongside --coop-join for live co-op asset sync
        let coop_with_assets = parse(&[
            "--coop-join",
            "127.0.0.1:45100",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_path.to_str().unwrap(),
            "--hot-reload-assets",
            assets_arg,
        ])
        .unwrap();
        assert!(coop_with_assets.coop.is_some());
        assert!(coop_with_assets.hot_reload.is_none());
        assert_eq!(
            coop_with_assets.hot_reload_assets.as_deref(),
            Some(assets_dir.as_path())
        );

        // Invalid --hot-reload-assets directory alongside --coop-join is still rejected
        assert!(
            parse(&[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_path.to_str().unwrap(),
                "--hot-reload-assets",
                temp.path().join("missing-coop-assets").to_str().unwrap(),
            ])
            .is_err()
        );
        // --hot-reload-assets without --hot-reload is rejected with --udp-join
        assert!(
            parse(&[
                "--udp-join",
                "127.0.0.1:45101",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_path.to_str().unwrap(),
                "--hot-reload-assets",
                assets_arg,
            ])
            .is_err()
        );
    }

    #[test]
    fn parse_args_validates_udp_join_relay_and_rollback_flags() {
        let temp = tempfile::tempdir().unwrap();
        let ticket_path = temp.path().join("alice.ticket");
        std::fs::write(
            &ticket_path,
            "desktop-cli-udp-secret-alice-0000000000000000\n",
        )
        .unwrap();
        let ticket = ticket_path.to_str().unwrap();

        // Direct UDP join with explicit rollback window
        let direct = parse(&[
            "--udp-join",
            "127.0.0.1:7779",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket,
            "--rollback-window",
            "12",
        ])
        .unwrap();
        let udp = direct.udp_coop.expect("udp_coop parsed");
        assert_eq!(
            udp.endpoint,
            UdpCoopEndpoint::Direct {
                addr: "127.0.0.1:7779".parse().unwrap()
            }
        );
        assert_eq!(udp.peer, "alice");
        assert_eq!(udp.rollback_window, 12);

        // Relay UDP join with default rollback window
        let relay = parse(&[
            "--udp-relay",
            "127.0.0.1:7780",
            "--room",
            "WAVE-17",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket,
        ])
        .unwrap();
        let udp_relay = relay.udp_coop.expect("udp_relay parsed");
        assert_eq!(
            udp_relay.endpoint,
            UdpCoopEndpoint::Relay {
                addr: "127.0.0.1:7780".parse().unwrap(),
                room_code: "WAVE-17".into()
            }
        );
        assert_eq!(udp_relay.rollback_window, udp_coop::DEFAULT_ROLLBACK_WINDOW);

        // Invalid combinations rejected cleanly
        assert!(
            parse(&[
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-join",
                "127.0.0.1:7777",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--udp-join",
                "127.0.0.1:7779",
                "--udp-relay",
                "127.0.0.1:7780",
                "--room",
                "WAVE-17",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--udp-relay",
                "127.0.0.1:7780",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--rollback-window",
                "31",
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--offscreen",
                "--script",
                "script.json",
                "--report",
                "report.json",
            ])
            .is_err()
        );
    }

    #[test]
    fn parse_args_validates_coop_camera_flags_and_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let ticket_path = temp.path().join("alice.ticket");
        std::fs::write(
            &ticket_path,
            "desktop-cli-coop-cam-alice-000000000000000000\n",
        )
        .unwrap();
        let ticket = ticket_path.to_str().unwrap();

        // Offline run leaves coop_camera as None
        assert!(parse(&[]).unwrap().coop_camera.is_none());

        // TCP co-op defaults to Auto camera config
        let tcp_default = parse(&[
            "--coop-join",
            "127.0.0.1:45100",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket,
        ])
        .unwrap();
        assert_eq!(tcp_default.coop_camera, Some(CoopCameraConfig::default()));

        // Explicit mode, distance, and follow-platform-yaw on TCP co-op
        let tcp_custom = parse(&[
            "--coop-join",
            "127.0.0.1:45100",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket,
            "--coop-camera",
            "first-person",
            "--coop-camera-distance",
            "12.5",
            "--coop-camera-follow-platform-yaw",
        ])
        .unwrap();
        assert_eq!(
            tcp_custom.coop_camera,
            Some(CoopCameraConfig {
                mode: CoopCameraMode::FirstPerson,
                third_person_distance: 12.5,
                follow_platform_yaw: true,
                ..Default::default()
            })
        );

        // UDP co-op supports all co-op camera flags too
        let udp_custom = parse(&[
            "--udp-join",
            "127.0.0.1:7779",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket,
            "--coop-camera",
            "third-person",
            "--coop-camera-distance",
            "8.0",
        ])
        .unwrap();
        assert_eq!(
            udp_custom.coop_camera,
            Some(CoopCameraConfig {
                mode: CoopCameraMode::ThirdPerson,
                third_person_distance: 8.0,
                ..Default::default()
            })
        );

        let scene_mode = parse(&[
            "--coop-join",
            "127.0.0.1:45100",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket,
            "--coop-camera",
            "scene",
        ])
        .unwrap();
        assert_eq!(scene_mode.coop_camera.unwrap().mode, CoopCameraMode::Scene);

        // Standalone co-op camera flags without --coop-join / --udp-join rejected
        assert!(parse(&["--coop-camera", "auto"]).is_err());
        assert!(parse(&["--coop-camera-distance", "6.0"]).is_err());
        assert!(parse(&["--coop-camera-follow-platform-yaw"]).is_err());

        // Invalid values, missing values, duplicates rejected
        for bad in [
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera",
                "invalid",
            ][..],
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera",
            ][..],
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera",
                "auto",
                "--coop-camera",
                "scene",
            ][..],
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera-distance",
                "0.4",
            ][..],
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera-distance",
                "64.5",
            ][..],
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera-distance",
                "NaN",
            ][..],
            &[
                "--coop-join",
                "127.0.0.1:45100",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket,
                "--coop-camera-distance",
                "6.0",
                "--coop-camera-distance",
                "8.0",
            ][..],
        ] {
            assert!(parse(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn linux_data_root_prefers_xdg_data_home_and_falls_back_to_home() {
        assert_eq!(
            linux_data_root(
                Some(OsString::from("/custom/xdg")),
                Some(OsString::from("/home/player"))
            )
            .unwrap(),
            PathBuf::from("/custom/xdg")
        );
        assert_eq!(
            linux_data_root(
                Some(OsString::from("")),
                Some(OsString::from("/home/player"))
            )
            .unwrap(),
            PathBuf::from("/home/player").join(".local/share")
        );
        assert_eq!(
            linux_data_root(None, Some(OsString::from("/home/player"))).unwrap(),
            PathBuf::from("/home/player").join(".local/share")
        );
        assert!(linux_data_root(None, None).is_err());
    }

    #[test]
    fn desktop_host_requests_parse_save_and_document_events() {
        let mk = |kind: &str, message: &str| engine_core::GameEvent {
            tick: 1,
            kind: kind.into(),
            entity_id: "00000000-0000-4000-8000-000000000001".into(),
            other_id: None,
            message: message.into(),
        };
        assert!(parse_desktop_host_event(&mk("game.hit", "10")).is_none());
        assert_eq!(
            parse_desktop_host_event(&mk(HOST_SAVE_EVENT, ""))
                .unwrap()
                .unwrap(),
            DesktopHostRequest::SaveSlot {
                slot: "quick".into(),
                label: "Game save".into(),
            }
        );
        assert_eq!(
            parse_desktop_host_event(&mk(HOST_SAVE_EVENT, "autosave"))
                .unwrap()
                .unwrap(),
            DesktopHostRequest::SaveSlot {
                slot: "autosave".into(),
                label: "Game save".into(),
            }
        );
        assert_eq!(
            parse_desktop_host_event(&mk(
                HOST_SAVE_EVENT,
                r#"{"slot":"run_end","label":"Run 1"}"#
            ))
            .unwrap()
            .unwrap(),
            DesktopHostRequest::SaveSlot {
                slot: "run_end".into(),
                label: "Run 1".into(),
            }
        );
        assert!(
            parse_desktop_host_event(&mk(HOST_SAVE_EVENT, "../bad"))
                .unwrap()
                .is_err()
        );
        assert_eq!(
            parse_desktop_host_event(&mk(
                HOST_WRITE_DOCUMENT_EVENT,
                r#"{"name":"settings","document":{"volume":0.8}}"#
            ))
            .unwrap()
            .unwrap(),
            DesktopHostRequest::WriteDocument {
                name: "settings".into(),
                document: json!({"volume": 0.8}),
            }
        );
        assert!(
            parse_desktop_host_event(&mk(
                HOST_WRITE_DOCUMENT_EVENT,
                r#"{"name":"../bad","document":{}}"#
            ))
            .unwrap()
            .is_err()
        );
    }

    #[test]
    fn desktop_host_requests_parse_quit_and_fullscreen_events() {
        let parse = |kind: &str, message: &str| {
            parse_desktop_host_event(&engine_core::GameEvent {
                tick: 0,
                kind: kind.into(),
                entity_id: "00000000-0000-4000-8000-000000000001".into(),
                other_id: None,
                message: message.into(),
            })
            .unwrap()
        };
        assert_eq!(parse(HOST_QUIT_EVENT, ""), Ok(DesktopHostRequest::Quit));
        for (message, on) in [("on", true), ("off", false)] {
            assert_eq!(
                parse(HOST_FULLSCREEN_EVENT, message),
                Ok(DesktopHostRequest::Fullscreen(on))
            );
        }
        assert!(parse(HOST_FULLSCREEN_EVENT, "maybe").is_err());
    }

    #[test]
    fn dispatch_desktop_host_requests_writes_named_slot_and_bounded_document() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap().join("saves");
        let app_id = "com.example.host-requests";
        let store = crate::SaveStore::open(&root, app_id).unwrap();

        let mut builder = engine_core::EngineBuilder::new();
        builder
            .add_system(
                engine_core::SystemDescriptor {
                    input_context: None,
                    processing: None,
                    owner: None,
                    name: "emit_host_requests".into(),
                    before: Vec::new(),
                    after: Vec::new(),
                    reads: Vec::new(),
                    writes: Vec::new(),
                },
                |world, _ctx| {
                    if world.tick() == 0 {
                        world.emit(
                            HOST_SAVE_EVENT,
                            "00000000-0000-4000-8000-000000000001",
                            None,
                            r#"{"slot":"autosave","label":"Run End"}"#,
                        );
                        world.emit(
                            HOST_WRITE_DOCUMENT_EVENT,
                            "00000000-0000-4000-8000-000000000001",
                            None,
                            r#"{"name":"run-log","document":{"kills":42,"cleared":true}}"#,
                        );
                    }
                    if world.tick() == 2 {
                        for (kind, message) in [
                            (HOST_FULLSCREEN_EVENT, "on"),
                            (HOST_FULLSCREEN_EVENT, "off"),
                            (HOST_QUIT_EVENT, ""),
                        ] {
                            world.emit(kind, "00000000-0000-4000-8000-000000000001", None, message);
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
        let scene = engine_model::Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000001".into(),
            label: "Host Requests".into(),
            entities: Default::default(),
        };
        let sim = engine_runtime::Simulation::from_builder(builder, scene, 1).unwrap();
        let mut runtime = PlayerRuntime::Scene(Box::new(sim));
        let mut stats = DesktopHostStats::default();

        // Tick 0 -> emits host.save + host.write_document
        let tick0 = runtime.engine().tick();
        let pre0 = count_events_at_tick(&runtime, tick0);
        runtime.step(Default::default()).unwrap();
        dispatch_desktop_host_requests(&mut runtime, &store, app_id, tick0, pre0, &mut stats, true)
            .unwrap();
        assert_eq!(stats.executed, 2);
        assert_eq!(stats.saves, 1);
        assert_eq!(stats.documents, 1);
        assert_eq!(stats.failed, 0);

        // Verify named checkpoint slot restores cleanly at tick 1.
        let restored = runtime.read_named_slot(&store, app_id, "autosave").unwrap();
        assert_eq!(restored.engine().tick(), 1);
        assert_eq!(
            restored.observation().unwrap(),
            runtime.observation().unwrap()
        );

        // Verify bounded JSON document was written atomically.
        assert_eq!(
            store.read_document("run-log").unwrap(),
            Some(json!({"kills": 42, "cleared": true}))
        );

        // Tick 1 emits nothing; earlier-tick events must NOT re-trigger.
        let tick1 = runtime.engine().tick();
        let pre1 = count_events_at_tick(&runtime, tick1);
        runtime.step(Default::default()).unwrap();
        dispatch_desktop_host_requests(&mut runtime, &store, app_id, tick1, pre1, &mut stats, true)
            .unwrap();
        assert_eq!(stats.executed, 2);
        assert!(!stats.quit && stats.fullscreen.is_none());

        // Tick 2 leaves the window requests for the host; the last fullscreen request wins.
        let tick2 = runtime.engine().tick();
        let pre2 = count_events_at_tick(&runtime, tick2);
        runtime.step(Default::default()).unwrap();
        dispatch_desktop_host_requests(&mut runtime, &store, app_id, tick2, pre2, &mut stats, true)
            .unwrap();
        assert_eq!(stats.executed, 5);
        assert!(stats.quit);
        assert_eq!(stats.fullscreen, Some(false));
    }
}
