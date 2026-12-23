//! Native desktop entrypoint: Rust simulation, shared wgpu renderer and OS devices.
mod admission;
pub mod coop;
#[cfg(feature = "native")]
mod desktop_progress;
pub mod hot_reload;
pub mod interpolation;
#[cfg(feature = "native")]
mod offscreen;
mod pages;
mod presentation_faults;
#[cfg(any(feature = "native", feature = "mobile"))]
mod progress_slots;
mod resources;
pub mod udp_coop;
pub use coop::{CoopJoinConfig, CoopStats, CoopTransport, NativeCoopSession};
pub use hot_reload::{HotReloadConfig, HotReloadStats, SceneHotReloader};
pub use interpolation::{
    DEFAULT_CAMERA_TELEPORT_THRESHOLD, DEFAULT_TELEPORT_DISTANCE_THRESHOLD,
    DesktopVisualInterpolator, InterpolationConfig, InterpolationTelemetry, VisualCamera,
    VisualTransform, compute_alpha, interpolate_camera_view, interpolate_transform, lerp_vec3,
    slerp_quat,
};
pub use pages::PageLoader;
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
#[cfg(feature = "native")]
use desktop_progress::DesktopProgress;
pub use runtime::{PlayerRuntime, SlotSave};
#[cfg(feature = "native")]
use serde_json::json;
use std::path::PathBuf;
#[cfg(feature = "native")]
pub use window::gpu_ui::{GPU_UI_WGSL, GpuUiRenderer, GpuUiUploadStats};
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

#[derive(Debug, Default)]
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
    pub coop: Option<CoopJoinConfig>,
    pub udp_coop: Option<UdpCoopJoinConfig>,
    pub hot_reload: Option<HotReloadConfig>,
    /// Restore durable progress in a scripted run, which starts fresh otherwise.
    pub restore_progress: bool,
    /// Start without the durable progress an interactive launch restores.
    pub fresh_progress: bool,
    /// Start with one record from `progress-kept`, by file name, and make it the current one.
    pub restore_kept: Option<String>,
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
    let mut hot_reload_path: Option<PathBuf> = None;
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
            "--restore-progress" => options.restore_progress = true,
            "--fresh-progress" => options.fresh_progress = true,
            "--restore-kept" => {
                options.restore_kept = Some(desktop_progress::parse_kept_name(
                    args.next().ok_or("Missing --restore-kept value")?,
                )?);
            }
            "--fixed-step-only" => options.fixed_step_only = true,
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
            "--hot-reload" => {
                if hot_reload_path.is_some() {
                    return Err("Duplicate --hot-reload argument".into());
                }
                let value = args.next().ok_or("Missing --hot-reload scene path")?;
                hot_reload_path = Some(PathBuf::from(value));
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
        options.hot_reload = Some(HotReloadConfig::new(scene_path)?);
    }
    if options.script.is_some() && options.report.is_none() {
        return Err("Script requires --report".into());
    }
    validate_progress_flags(&options)?;
    Ok(options)
}
/// Refuse a progress flag that contradicts the rest of the launch.
#[cfg(feature = "native")]
fn validate_progress_flags(options: &Options) -> Result<()> {
    let given: Vec<_> = [
        (options.restore_progress, "--restore-progress"),
        (options.fresh_progress, "--fresh-progress"),
        (options.restore_kept.is_some(), "--restore-kept"),
    ]
    .into_iter()
    .filter_map(|(given, flag)| given.then_some(flag))
    .collect();
    let flag = match given[..] {
        [] => return Ok(()),
        [flag] => flag,
        [one, other, ..] => return Err(format!("{one} and {other} cannot be combined")),
    };
    if options.coop.is_some() || options.udp_coop.is_some() {
        return Err(format!(
            "{flag} cannot be combined with co-op, which never restores or saves progress"
        ));
    }
    if options.verify {
        return Err(format!(
            "{flag} cannot be combined with --verify, which never opens a save directory"
        ));
    }
    if !options.fresh_progress && options.script.is_some() && options.data_dir.is_none() {
        return Err(format!("{flag} in a scripted run requires --data-dir"));
    }
    Ok(())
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
    runtime.apply_build_validation_policy()?;
    crate::native_ui::NativeUi::validate(runtime.engine().world())?;
    crate::native_input::NativeInput::validate(runtime.engine().world())?;
    let audio = admission::verify_content(&package, &runtime)?;
    if options.verify {
        println!(
            "{}",
            json!({"ok":true,"result":{"verified":true,"runtime":"native","app_id":package.config.app_id,"catalog_hash":engine_core::canonical_hash(&runtime.engine().catalog())?,"content_admission":"passed","device_admission":"not_run"}})
        );
        return Ok(());
    }
    let (runtime, progress) = DesktopProgress::launch(&package, runtime, &options, &|candidate| {
        admission::admit_restored(candidate, &audio)
    })?;
    drop(audio);
    if options.offscreen {
        offscreen::run(package, runtime, progress, options)
    } else {
        window::run(package, runtime, progress, options)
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
pub const HOST_SAVE_PROGRESS_EVENT: &str = "host.save_progress";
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
    SaveProgress {
        label: String,
    },
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DesktopHostStats {
    pub executed: u64,
    pub saves: u64,
    /// `host.save_progress` records written; an unchanged record is executed, not written.
    pub progress_saves: u64,
    pub documents: u64,
    pub failed: u64,
    pub last_error: Option<String>,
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HostSaveProgressPayload {
    label: String,
}

fn valid_label(event: &str, label: &str) -> Result<()> {
    if label.is_empty() || label.len() > 64 {
        return Err(format!("{event} label must be 1..64 bytes"));
    }
    Ok(())
}

/// Parse one game-emitted desktop host request event (`host.save`, `host.save_progress` or
/// `host.write_document`).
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
                            valid_label(HOST_SAVE_EVENT, &label)?;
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
        HOST_SAVE_PROGRESS_EVENT => {
            let trimmed = event.message.trim();
            if trimmed.is_empty() {
                return Some(Ok(DesktopHostRequest::SaveProgress {
                    label: "Game progress".into(),
                }));
            }
            let parsed: std::result::Result<HostSaveProgressPayload, _> =
                serde_json::from_str(trimmed);
            Some(
                parsed
                    .map_err(|e| format!("Invalid host.save_progress payload: {e}"))
                    .and_then(|HostSaveProgressPayload { label }| {
                        valid_label(HOST_SAVE_PROGRESS_EVENT, &label)?;
                        if label.chars().any(char::is_control) {
                            return Err(
                                "host.save_progress label cannot hold control characters".into()
                            );
                        }
                        Ok(DesktopHostRequest::SaveProgress { label })
                    }),
            )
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

/// Where one player's host requests go and how they are counted.
#[cfg(feature = "native")]
pub(super) struct HostRequestSink<'a> {
    pub store: &'a crate::SaveStore,
    pub app_id: &'a str,
    pub stats: &'a mut DesktopHostStats,
    pub progress: &'a mut DesktopProgress,
    /// A failed request fails the run (scripted and offscreen runs).
    pub fail_fast: bool,
}
#[cfg(feature = "native")]
impl HostRequestSink<'_> {
    /// Count one finished request; `Err` only when a failure fails the run.
    fn count(&mut self, outcome: Result<()>) -> Result<()> {
        match outcome {
            Ok(()) => self.stats.executed = self.stats.executed.saturating_add(1),
            Err(error) => {
                self.stats.failed = self.stats.failed.saturating_add(1);
                self.stats.last_error = Some(error.clone());
                if self.fail_fast {
                    return Err(error);
                }
                eprintln!("Native host request rejected: {error}");
            }
        }
        Ok(())
    }

    /// Count what became of a requested progress save, if it came to an end.
    pub fn settle(&mut self, outcome: Option<Result<bool>>) -> Result<()> {
        let Some(outcome) = outcome else {
            return Ok(());
        };
        let written = matches!(outcome, Ok(true));
        self.stats.progress_saves = self.stats.progress_saves.saturating_add(written.into());
        self.count(outcome.map(|_| ()))
    }
}

/// Process all game-raised desktop host requests emitted during the tick that just ran.
/// Never modifies simulation state or checkpoints.
#[cfg(feature = "native")]
pub(super) fn dispatch_desktop_host_requests(
    runtime: &mut PlayerRuntime,
    tick_before: u64,
    pre_tick_events: usize,
    mut sink: HostRequestSink<'_>,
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
                sink.stats.failed = sink.stats.failed.saturating_add(1);
                sink.stats.last_error = Some(err.clone());
                if sink.fail_fast {
                    return Err(err);
                }
                break;
            }
            requests.push(parsed);
        }
    }
    for parsed in requests {
        let outcome = parsed.and_then(|request| {
            match request {
                DesktopHostRequest::SaveSlot { slot, label } => {
                    runtime.write_named_slot(sink.store, sink.app_id, &slot, &label)?;
                    sink.stats.saves = sink.stats.saves.saturating_add(1);
                }
                DesktopHostRequest::WriteDocument { name, document } => {
                    sink.store.write_document(&name, &document)?;
                    sink.stats.documents = sink.stats.documents.saturating_add(1);
                }
                // Every request of this tick asks for the same state: one save, below.
                DesktopHostRequest::SaveProgress { label } => {
                    sink.progress.request(label);
                    return Ok(false);
                }
            }
            Ok(true)
        });
        match outcome {
            Ok(false) => {}
            outcome => sink.count(outcome.map(|_| ()))?,
        }
    }
    let outcome = sink.progress.after_step(runtime, sink.store);
    sink.settle(outcome)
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

        // Missing value, duplicate flag, missing file
        assert!(parse(&["--hot-reload"]).is_err());
        assert!(parse(&["--hot-reload", scene_arg, "--hot-reload", scene_arg]).is_err());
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
        for (message, label) in [("", "Game progress"), (r#"{"label":"Run 7"}"#, "Run 7")] {
            assert_eq!(
                parse_desktop_host_event(&mk(HOST_SAVE_PROGRESS_EVENT, message))
                    .unwrap()
                    .unwrap(),
                DesktopHostRequest::SaveProgress {
                    label: label.into()
                }
            );
        }
        for message in [
            "auto",
            r#"{"label":""}"#,
            r#"{"label":"Run\n7"}"#,
            r#"{"slot":"auto"}"#,
        ] {
            assert!(
                parse_desktop_host_event(&mk(HOST_SAVE_PROGRESS_EVENT, message))
                    .unwrap()
                    .is_err()
            );
        }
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
        let mut progress = DesktopProgress::for_test(app_id);
        let mut dispatch = |runtime: &mut PlayerRuntime, tick, events, stats: &mut _| {
            dispatch_desktop_host_requests(
                runtime,
                tick,
                events,
                HostRequestSink {
                    store: &store,
                    app_id,
                    stats,
                    progress: &mut progress,
                    fail_fast: true,
                },
            )
            .unwrap();
        };
        dispatch(&mut runtime, tick0, pre0, &mut stats);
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
        dispatch(&mut runtime, tick1, pre1, &mut stats);
        assert_eq!(stats.executed, 2);
    }
}
