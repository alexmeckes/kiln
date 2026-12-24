//! One-shot standalone play. Export owns application selection and admission;
//! this adapter owns launch, package leases, immutable HTTP bytes and staging.
use crate::{CliError, project::Project, service, store::read_bounded, toolchain};
use clap::{Args, ValueEnum};
mod mobile;
mod mobile_devices;
mod mobile_test;
mod native;
pub(crate) mod package;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Cursor,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_FILES: usize = 4096;
const MAX_BYTES: usize = 256 * 1024 * 1024;
pub(crate) type Payloads = BTreeMap<String, Arc<[u8]>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum PlayTarget {
    #[default]
    Native,
    Web,
    Ios,
    Android,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum PlayPresentMode {
    /// Automatic lowest-latency VSync (prefers Mailbox when supported, falling back to Fifo).
    #[default]
    Auto,
    /// Tear-free vertical sync.
    Fifo,
    /// Low-latency triple-buffered VSync.
    Mailbox,
    /// Uncapped minimum-latency presentation (may tear).
    Immediate,
}

impl PlayPresentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fifo => "fifo",
            Self::Mailbox => "mailbox",
            Self::Immediate => "immediate",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PlayCoopCameraMode {
    /// Automatically follow the local peer's `engine.network_owner@1` entity in third-person, falling back to the scene camera.
    Auto,
    /// Third-person local camera behind the local peer's owned entity.
    ThirdPerson,
    /// First-person local camera at eye height of the local peer's owned entity.
    FirstPerson,
    /// Use the shared authored scene camera.
    Scene,
}

impl PlayCoopCameraMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ThirdPerson => "third-person",
            Self::FirstPerson => "first-person",
            Self::Scene => "scene",
        }
    }
}

#[derive(Debug, Args)]
pub struct PlayOptions {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Native desktop (currently macOS) by default; web opens the browser player; ios/android build and launch on Simulator or Android device/emulator.
    #[arg(long, value_enum, default_value = "native")]
    pub target: PlayTarget,
    /// Build profile for a manifest game. Release (default) plays what ships;
    /// dev reuses development artifacts for iteration.
    #[arg(long, value_enum)]
    pub profile: Option<toolchain::BuildProfile>,
    /// Stable native save identity; defaults to a project-path-derived development ID.
    #[arg(long)]
    pub app_id: Option<String>,
    /// Optional native window/application name.
    #[arg(long)]
    pub app_name: Option<String>,
    /// Native save directory override, useful for isolated playtests.
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Native player input tape for automated checks; requires --report.
    #[arg(long, requires = "report")]
    pub script: Option<PathBuf>,
    /// Native script evidence output; requires --script.
    #[arg(long, requires = "script")]
    pub report: Option<PathBuf>,
    /// Defaults to engine.toml's entry_scene; required for a scene-only project.
    #[arg(long)]
    pub scene: Option<String>,
    /// Stable ports retain browser save origins. Zero chooses an available port.
    #[arg(long, default_value_t = 4181)]
    pub port: u16,
    /// Bundled browser files for a scene-only project; defaults to this SDK's web/.
    #[arg(long)]
    pub web: Option<PathBuf>,
    /// Print the ready URL without opening the default browser.
    #[arg(long)]
    pub no_open: bool,
    /// Native co-op host socket address to join (`HOST:PORT`).
    #[arg(long)]
    pub coop_join: Option<String>,
    /// Native UDP fast-action host socket address to join (`HOST:PORT`).
    #[arg(long)]
    pub udp_join: Option<String>,
    /// Native UDP room relay socket address (`HOST:PORT`, paired with `--room`).
    #[arg(long)]
    pub udp_relay: Option<String>,
    /// Relay room code (`4..=16` uppercase `[A-Z0-9-]`, paired with `--udp-relay`).
    #[arg(long)]
    pub room: Option<String>,
    /// Deterministic rollback window in ticks (`1..=30`, default `8`) for UDP co-op.
    #[arg(long)]
    pub rollback_window: Option<usize>,
    /// Native co-op peer slot name (1..=32 ASCII alphanumeric, '_' or '-').
    #[arg(long)]
    pub coop_peer: Option<String>,
    /// Path to a bounded JSON peer-map or single-ticket invitation file.
    #[arg(long)]
    pub coop_ticket_file: Option<PathBuf>,
    /// Client input lead in simulation ticks (1..=7, default 2).
    #[arg(long)]
    pub coop_lead: Option<u8>,
    /// Local presentation-only co-op camera mode (`auto`, `third-person`, `first-person`, `scene`; cycle live with F4).
    #[arg(long, value_enum)]
    pub coop_camera: Option<PlayCoopCameraMode>,
    /// Third-person follow distance in meters (`0.5..=64.0`, default `6.0`; requires co-op).
    #[arg(long)]
    pub coop_camera_distance: Option<f32>,
    /// Rotate the local co-op camera with the platform/deck yaw the player is riding (requires co-op).
    #[arg(long)]
    pub coop_camera_follow_platform_yaw: bool,
    /// Watch the authored scene file and hot-reload valid edits (or forward `--hot-reload-assets` alongside `--coop-join`; incompatible with --target web and --udp-join).
    #[arg(long)]
    pub hot_reload: bool,
    /// Native desktop swapchain presentation mode (`auto` prefers `mailbox` -> `fifo`, default `auto`).
    #[arg(long, value_enum)]
    pub present_mode: Option<PlayPresentMode>,
    /// Show the native desktop F3 FPS / frame-time diagnostics HUD overlay on launch.
    #[arg(long)]
    pub fps_overlay: bool,
    /// Optional iOS Simulator UDID/name or Android adb serial/AVD name (`--target ios|android`).
    #[arg(long)]
    pub device: Option<String>,
    /// List available/booted iOS Simulators and connected Android devices/AVDs as JSON and exit without building.
    #[arg(long)]
    pub list_devices: bool,
    /// Automated end-to-end mobile verification: export, install, launch, check live frames, capture PNG screenshot, and verify clean relaunch (`--target ios|android`).
    #[arg(long)]
    pub smoke_test: bool,
    /// Capture a PNG screenshot after launching on a mobile device or simulator (`--target ios|android`).
    #[arg(long)]
    pub screenshot: Option<PathBuf>,
    /// Timeout in seconds for mobile device boot and smoke-test readiness (default 30).
    #[arg(long, default_value_t = mobile::DEFAULT_TIMEOUT_SECS)]
    pub timeout_secs: u64,
}

fn selection(options: &PlayOptions) -> Result<(PathBuf, String, PathBuf), CliError> {
    let project = Project::open(&options.project)?;
    let root = project.root().to_owned();
    let manifest = if toolchain::has_manifest(&root) {
        Some(toolchain::manifest(&root)?.1)
    } else {
        None
    };
    let scene = options
        .scene
        .clone()
        .or_else(|| manifest.as_ref().map(|m| m.entry_scene.clone()))
        .ok_or_else(|| {
            CliError::new(
                "play_scene_required",
                "Use --scene PATH for a project without engine.toml",
                json!({"project":root}),
            )
        })?;
    // Reject invalid scene paths before compiling or opening a browser.
    project.scene_path(&scene)?;
    let sdk = manifest
        .as_ref()
        .filter(|m| !m.engine_path.as_os_str().is_empty())
        .map(|m| m.engine_path.clone())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let web = options.web.clone().unwrap_or_else(|| sdk.join("web"));
    Ok((root, scene, web))
}

/// Read only a generated export, with a bounded inventory and byte total. Once
/// this returns, no live authored files or staging paths are used by requests.
fn read_payloads(root: &Path) -> Result<Payloads, CliError> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    let mut bytes = 0usize;
    let mut entries = 0usize;
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).map_err(|e| CliError::io(&directory, e))? {
            let entry = entry.map_err(|e| CliError::io(&directory, e))?;
            let path = entry.path();
            entries += 1;
            if entries > MAX_FILES {
                return Err(CliError::new(
                    "play_payload_limit",
                    "Player exceeds 4096 entries",
                    json!({}),
                ));
            }
            let kind = entry.file_type().map_err(|e| CliError::io(&path, e))?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let value = read_bounded(&path, (MAX_BYTES - bytes).min(128 * 1024 * 1024) as u64)?;
                bytes += value.len();
                let name = path
                    .strip_prefix(root)
                    .expect("Export child")
                    .to_str()
                    .ok_or_else(|| {
                        CliError::new("play_payload_path", "Player paths must be UTF-8", json!({}))
                    })?
                    .replace('\\', "/");
                files.insert(name, Arc::from(value));
            } else {
                return Err(CliError::new(
                    "play_payload_path",
                    "Player payloads must be regular files",
                    json!({"path":path}),
                ));
            }
        }
    }
    Ok(files)
}

fn prepare(
    root: &Path,
    scene: &str,
    web: &Path,
    profile: toolchain::BuildProfile,
) -> Result<Payloads, CliError> {
    if profile == toolchain::BuildProfile::Dev
        && toolchain::has_manifest(root)
        && !crate::scripted_runtime::is_scripted_project(root)
    {
        return toolchain::web_play::prepare(root, scene);
    }
    from_temporary_export(|output| Project::open(root)?.export(scene, web, output))
}

/// Release play and older pinned game workers hand over a directory. Remove it
/// before advertising readiness, including when the builder or reader fails.
pub(crate) fn from_temporary_export(
    export: impl FnOnce(&Path) -> Result<Value, CliError>,
) -> Result<Payloads, CliError> {
    let temporary = tempfile::Builder::new()
        .prefix("engine-play-")
        .tempdir()
        .map_err(|e| CliError::new("play_staging", e.to_string(), json!({})))?;
    let result = (|| {
        let output = temporary.path().join("player");
        export(&output)?;
        read_payloads(&output)
    })();
    // Remove staging before any URL is published. Even killing a running player
    // cannot leave a per-launch export behind. Never remove user export trees.
    temporary.close().map_err(|e| {
        CliError::new(
            "play_cleanup",
            e.to_string(),
            json!({"cause":result.as_ref().err()}),
        )
    })?;
    result
}

struct PlayerServer {
    server: Server,
    address: SocketAddr,
    files: Payloads,
}

impl PlayerServer {
    fn bind(port: u16) -> Result<Self, CliError> {
        let server = Server::http(("127.0.0.1", port)).map_err(|e| CliError::new("server_bind", e.to_string(), json!({"port":port,"hint":"Use --port PORT or --port 0 to choose an available port."})))?;
        let address = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| CliError::new("server_bind", "Expected TCP listener", json!({})))?;
        Ok(Self {
            server,
            address,
            files: BTreeMap::new(),
        })
    }

    fn reply(&self, request: &Request) -> (u16, &'static str, Arc<[u8]>) {
        if service::validate_loopback_origin(request, self.address).is_err() {
            return (403, "text/plain", Arc::from(&b"Forbidden origin"[..]));
        }
        if !matches!(request.method(), Method::Get | Method::Head) {
            return (405, "text/plain", Arc::from(&b"Read-only player"[..]));
        }
        let path = request.url().split('?').next().unwrap_or("");
        let path = if path == "/" {
            "index.html"
        } else {
            path.strip_prefix('/').unwrap_or("")
        };
        let Ok(path) = percent_encoding::percent_decode_str(path).decode_utf8() else {
            return (400, "text/plain", Arc::from(&b"Invalid URL encoding"[..]));
        };
        // Decode URL filenames, then match exact exported keys only. No path
        // normalization, filesystem access, directory indexes or project API.
        match self.files.get(path.as_ref()) {
            Some(bytes) => (
                200,
                service::mime_type(Path::new(path.as_ref())),
                bytes.clone(),
            ),
            None => (404, "text/plain", Arc::from(&b"Player file not found"[..])),
        }
    }

    fn serve_one(&self) -> Result<(), CliError> {
        let Some(request) = self
            .server
            .recv_timeout(Duration::from_secs(1))
            .map_err(|e| CliError::new("server_receive", e.to_string(), json!({})))?
        else {
            return Ok(());
        };
        let (status, mime, bytes) = self.reply(&request);
        let length = bytes.len();
        let headers = vec![
            header("Content-Type", mime),
            header("Cache-Control", "no-store"),
            header("X-Content-Type-Options", "nosniff"),
        ];
        let response = Response::new(
            StatusCode(status),
            headers,
            Cursor::new(bytes),
            Some(length),
            None,
        );
        if let Err(error) = request.respond(response) {
            eprintln!(
                "{}",
                json!({"event":"response_disconnected","message":error.to_string()})
            );
        }
        Ok(())
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("Static HTTP header")
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    // Desktop helper output is not part of the CLI's JSON protocol.
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "Browser opener exited with {status}"
        )))
    }
}

fn has_mobile_only_flags(options: &PlayOptions) -> bool {
    options.device.is_some()
        || options.smoke_test
        || options.screenshot.is_some()
        || options.timeout_secs != mobile::DEFAULT_TIMEOUT_SECS
}

fn has_desktop_only_flags(options: &PlayOptions) -> bool {
    options.data_dir.is_some()
        || options.script.is_some()
        || options.report.is_some()
        || options.coop_join.is_some()
        || options.udp_join.is_some()
        || options.udp_relay.is_some()
        || options.room.is_some()
        || options.rollback_window.is_some()
        || options.coop_peer.is_some()
        || options.coop_ticket_file.is_some()
        || options.coop_lead.is_some()
        || options.coop_camera.is_some()
        || options.coop_camera_distance.is_some()
        || options.coop_camera_follow_platform_yaw
        || options.hot_reload
        || options.present_mode.is_some()
        || options.fps_overlay
}

pub fn run(options: PlayOptions) -> Result<Value, CliError> {
    if options.list_devices {
        if has_mobile_only_flags(&options)
            || has_desktop_only_flags(&options)
            || options.no_open
            || options.port != 4181
        {
            return Err(CliError::new(
                "invalid_play_options",
                "--list-devices cannot be combined with launch, smoke-test, web, or co-op options",
                json!({}),
            ));
        }
        return mobile::list_devices(options.target);
    }
    if matches!(options.target, PlayTarget::Ios | PlayTarget::Android) {
        if has_desktop_only_flags(&options) || options.port != 4181 {
            return Err(CliError::new(
                "invalid_play_options",
                "Desktop, web port, hot-reload, script, and co-op options cannot be combined with --target ios or --target android",
                json!({"target": match options.target {
                    PlayTarget::Ios => "ios",
                    PlayTarget::Android => "android",
                    _ => unreachable!(),
                }}),
            ));
        }
        if options.profile == Some(toolchain::BuildProfile::Dev) {
            return Err(CliError::new(
                "invalid_play_options",
                "Mobile targets (--target ios, --target android) use release cross-builds; omit --profile or pass --profile release",
                json!({}),
            ));
        }
        let (root, scene, web) = selection(&options)?;
        let platform = match options.target {
            PlayTarget::Ios => mobile::MobilePlatform::Ios,
            PlayTarget::Android => mobile::MobilePlatform::Android,
            _ => unreachable!(),
        };
        return mobile::run(&root, &scene, &web, &options, platform);
    }
    if has_mobile_only_flags(&options) {
        return Err(CliError::new(
            "invalid_play_options",
            "--device, --smoke-test, --screenshot, and --timeout-secs require --target ios or --target android",
            json!({}),
        ));
    }
    let (root, scene, web) = selection(&options)?;
    if options.target == PlayTarget::Native {
        if options.no_open || options.port != 4181 {
            return Err(CliError::new(
                "invalid_play_options",
                "--no-open and --port require --target web",
                json!({}),
            ));
        }
        let has_udp_flags = options.udp_join.is_some()
            || options.udp_relay.is_some()
            || options.room.is_some()
            || options.rollback_window.is_some();
        let has_tcp_only_flags = options.coop_join.is_some() || options.coop_lead.is_some();
        if has_udp_flags && has_tcp_only_flags {
            return Err(CliError::new(
                "invalid_play_options",
                "Cannot combine TCP co-op flags (--coop-join/--coop-lead) with UDP rollback flags (--udp-join/--udp-relay/--room/--rollback-window)",
                json!({}),
            ));
        }
        let (coop, udp_coop) = if has_udp_flags {
            let udp = crate::network_native::validate_play_udp_flags(
                options.udp_join.as_deref(),
                options.udp_relay.as_deref(),
                options.room.as_deref(),
                options.coop_peer.as_deref(),
                options.coop_ticket_file.as_deref(),
                options.rollback_window,
            )?;
            (None, udp)
        } else {
            let tcp = crate::network_native::validate_play_coop_flags(
                options.coop_join.as_deref(),
                options.coop_peer.as_deref(),
                options.coop_ticket_file.as_deref(),
                options.coop_lead,
            )?;
            (tcp, None)
        };
        let has_coop_camera_flags = options.coop_camera.is_some()
            || options.coop_camera_distance.is_some()
            || options.coop_camera_follow_platform_yaw;
        if has_coop_camera_flags && coop.is_none() && udp_coop.is_none() {
            return Err(CliError::new(
                "invalid_play_options",
                "--coop-camera, --coop-camera-distance, and --coop-camera-follow-platform-yaw require --coop-join, --udp-join, or --udp-relay",
                json!({}),
            ));
        }
        if let Some(distance) = options.coop_camera_distance
            && (!distance.is_finite() || !(0.5..=64.0).contains(&distance))
        {
            return Err(CliError::new(
                "invalid_play_options",
                "--coop-camera-distance must be finite and within 0.5..=64.0 meters",
                json!({ "coop_camera_distance": distance }),
            ));
        }
        if options.hot_reload && udp_coop.is_some() {
            return Err(CliError::new(
                "invalid_play_options",
                "--hot-reload cannot be combined with UDP rollback flags (--udp-join/--udp-relay)",
                json!({}),
            ));
        }
        if let Some(spec) = &coop {
            let _ = spec.load_ticket()?;
        }
        if let Some(spec) = &udp_coop {
            let _ = spec.load_ticket()?;
        }
        return native::run(
            &root,
            &scene,
            &web,
            &options,
            coop.as_ref(),
            udp_coop.as_ref(),
        );
    }
    if options.app_id.is_some()
        || options.app_name.is_some()
        || options.data_dir.is_some()
        || options.script.is_some()
        || options.report.is_some()
        || options.coop_join.is_some()
        || options.udp_join.is_some()
        || options.udp_relay.is_some()
        || options.room.is_some()
        || options.rollback_window.is_some()
        || options.coop_peer.is_some()
        || options.coop_ticket_file.is_some()
        || options.coop_lead.is_some()
        || options.coop_camera.is_some()
        || options.coop_camera_distance.is_some()
        || options.coop_camera_follow_platform_yaw
        || options.hot_reload
        || options.present_mode.is_some()
        || options.fps_overlay
    {
        return Err(CliError::new(
            "invalid_play_options",
            "Native app, save, script, display, hot-reload and co-op options require --target native",
            json!({}),
        ));
    }
    let profile = options.profile.unwrap_or_default();
    if options.profile.is_some() && !toolchain::has_manifest(&root) {
        return Err(CliError::new(
            "invalid_play_options",
            "Web play with --profile requires an engine.toml project; omit --profile to use the supplied browser files",
            json!({}),
        ));
    }
    // Reserve the port before potentially expensive export/build work.
    let mut player = PlayerServer::bind(options.port)?;
    eprintln!(
        "{}",
        json!({"event":"play_preparing","project":root,"scene":scene,"build_profile":profile,"preview":"preserved"})
    );
    player.files = prepare(&root, &scene, &web, profile)?;
    let url = format!("http://{}/", player.address);
    eprintln!(
        "{}",
        json!({"event":"play_ready","build_profile":profile,"url":url,"project":root,"scene":scene,"studio_included":false,"watch":false,"staging_removed":true,"hint":"Keep this terminal running; Ctrl-C stops the player server. Rerun after edits."})
    );
    if !options.no_open
        && let Err(error) = open_browser(&url)
    {
        eprintln!(
            "{}",
            json!({"event":"browser_open_failed","url":url,"message":error.to_string(),"hint":"Open this URL manually; the player server is still running."})
        );
    }
    loop {
        player.serve_one()?;
    }
}

#[cfg(test)]
mod tests;
