//! Loopback multiplayer listener with optional authenticated HTTPS proxy ingress.
//! No authoring routes or credentials in bootstrap/checkpoint responses.
pub use crate::network_proxy::ProxyTransport;
use crate::{CliError, project::Project};
use engine_runtime::{Simulation, network::*};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tiny_http::{Header, Request, Response, Server, StatusCode};
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum NetworkRequest {
    Join {
        peer: String,
        ticket: String,
        identity: NetworkIdentity,
    },
    JoinView {
        peer: String,
        ticket: String,
        identity: ViewIdentity,
    },
    PollView {
        peer: String,
        ticket: String,
        generation: u64,
    },
    PreparedWorldView {
        peer: String,
        ticket: String,
        generation: u64,
        epoch: u32,
    },
    ReadyForWorld {
        peer: String,
        ticket: String,
        generation: u64,
        epoch: u32,
    },
    Input {
        ticket: String,
        packet: InputPacket,
    },
    Poll {
        peer: String,
        ticket: String,
        generation: u64,
    },
    PollUpdate {
        peer: String,
        ticket: String,
        generation: u64,
        acknowledged: Option<String>,
    },
    Disconnect {
        peer: String,
        ticket: String,
        generation: u64,
    },
}
pub struct NetworkHttpService {
    http: Server,
    network: NetworkServer,
    bootstrap_bytes: Vec<u8>,
    allowed_hosts: [String; 2],
    allowed_origins: [String; 2],
    web: PathBuf,
    project: Option<Project>,
    port: u16,
    proxy: Option<ProxyTransport>,
}
impl NetworkHttpService {
    pub fn bind(
        mut network: NetworkServer,
        source: engine_model::Scene,
        web: &Path,
        project: Option<Project>,
        port: u16,
    ) -> Result<Self, CliError> {
        if network.world_observation().is_some() && network.view_policy().is_none() {
            return Err(failure(
                "Network worlds require an explicit private-view policy",
            ));
        }
        if network.view_policy().is_none() && source.revision() != network.identity().source {
            return Err(failure(
                "Bootstrap source disagrees with the simulation identity",
            ));
        }
        let web = fs::canonicalize(web).map_err(|e| CliError::io(web, e))?;
        if !web.is_dir() {
            return Err(failure("Static web root must be a directory"));
        }
        admit_pages(&mut network, project.as_ref())?;
        let bootstrap = if network.view_policy().is_some() {
            json!({"format":"engine-network-bootstrap","version":PROTOCOL,"mode":"view","session":network.session(),"identity":network.view_identity().map_err(failure)?,"actions":network.simulation().catalog()["actions"],"limits":{"future_ticks":MAX_FUTURE_TICKS,"max_view_bytes":MAX_VIEW_BYTES}})
        } else {
            json!({"format":"engine-network-bootstrap","version":PROTOCOL,"session":network.session(),"identity":network.identity(),"source":source,"seed":network.simulation().engine().seed(),"peer_slots":network.peer_slots(),"limits":{"future_ticks":MAX_FUTURE_TICKS,"lease_ticks":LEASE_TICKS,"max_packet_bytes":MAX_PACKET_BYTES,"max_state_bytes":MAX_STATE_BYTES},"actions":network.simulation().catalog()["actions"]})
        };
        let bootstrap_bytes = serde_json::to_vec(&OkEnvelope {
            ok: true,
            result: &bootstrap,
        })
        .map_err(crate::serialization_error)?;
        let http = Server::http((std::net::Ipv4Addr::LOCALHOST, port))
            .map_err(|e| failure(e.to_string()))?;
        let port = http
            .server_addr()
            .to_ip()
            .ok_or_else(|| failure("Missing loopback address"))?
            .port();
        let allowed_hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        let allowed_origins = [
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ];
        Ok(Self {
            http,
            network,
            bootstrap_bytes,
            allowed_hosts,
            allowed_origins,
            web,
            project,
            port,
            proxy: None,
        })
    }
    /// Configure before serving; never accept arbitrary forwarded origins.
    pub fn with_proxy(mut self, proxy: ProxyTransport) -> Result<Self, CliError> {
        proxy.validate()?;
        self.proxy = Some(proxy);
        Ok(self)
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    /// The owner supplies a stop flag and may cap ticks for disposable proofs.
    /// Dropping this service closes the listener; no unowned child is spawned.
    pub fn run(mut self, stop: Arc<AtomicBool>, max_ticks: Option<u64>) -> Result<Value, CliError> {
        let initial = self.network.simulation().engine().tick();
        let dt = Duration::from_nanos(1_000_000_000 / 60);
        let mut next = Instant::now() + dt;
        let mut requests = 0u64;
        let mut window = Instant::now();
        let mut window_requests = 0u32;
        while !stop.load(Ordering::Relaxed)
            && max_ticks.is_none_or(|n| self.network.simulation().engine().tick() - initial < n)
        {
            let now = Instant::now();
            if now.saturating_duration_since(next) > Duration::from_secs(2) {
                return Err(failure(
                    "Multiplayer scheduler exceeded 2s backlog; session stopped without discarding ticks",
                ));
            }
            let mut count = 0;
            while Instant::now() >= next
                && count < 8
                && max_ticks.is_none_or(|n| self.network.simulation().engine().tick() - initial < n)
            {
                self.network.tick().map_err(failure)?;
                admit_pages(&mut self.network, self.project.as_ref())?;
                if let Err(error) = self.network.activate_ready_world() {
                    eprintln!("Network travel admission failed: {error}");
                }
                next += dt;
                count += 1;
            }
            let timeout = next
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(4));
            if let Some(mut request) = self
                .http
                .recv_timeout(timeout)
                .map_err(|e| failure(e.to_string()))?
            {
                requests += 1;
                if window.elapsed() >= Duration::from_secs(1) {
                    window = Instant::now();
                    window_requests = 0;
                }
                window_requests = window_requests.saturating_add(1);
                let result = if window_requests > 2048 {
                    Err(failure("Session transport request budget exceeded"))
                } else {
                    self.handle(&mut request)
                };
                let (status, mime, bytes) = match result {
                    Ok((mime, bytes)) => (200, mime, bytes),
                    Err(error) => (
                        400,
                        "application/json",
                        serde_json::to_vec(&json!({
                            "ok": false, "error": {"code": error.code, "message": error.message}
                        }))
                        .unwrap(),
                    ),
                };
                let response = Response::from_data(bytes)
                    .with_status_code(StatusCode(status))
                    .with_header(header("Content-Type", mime))
                    .with_header(header("Cache-Control", "no-store"))
                    .with_header(header("X-Content-Type-Options", "nosniff"));
                let _ = request.respond(response);
            }
        }
        Ok(
            json!({"passed":true,"ticks":self.network.simulation().engine().tick()-initial,"requests":requests,"checkpoint":self.network.simulation().try_checkpoint().map_err(failure)?}),
        )
    }
    fn handle(&mut self, request: &mut Request) -> Result<(&'static str, Vec<u8>), CliError> {
        if let Some(proxy) = &self.proxy {
            proxy.check(request)?;
        } else {
            let host = crate::network_proxy::unique(request, "Host")?;
            if !host.is_some_and(|h| self.allowed_hosts.iter().any(|v| v == h)) {
                return Err(failure("Unexpected Host"));
            }
            if crate::network_proxy::unique(request, "Origin")?
                .is_some_and(|o| !self.allowed_origins.iter().any(|allowed| o == allowed))
            {
                return Err(failure("Unexpected Origin"));
            }
        }
        let path = request.url().split('?').next().unwrap_or("").to_owned();
        if request.method().as_str() == "GET" && (path == "/" || path == "/net/bootstrap") {
            return Ok(("application/json", self.bootstrap_bytes.clone()));
        }
        if request.method().as_str() == "POST" && path == "/net" {
            let value: NetworkRequest =
                crate::service::read_json_bounded(request, MAX_PACKET_BYTES as u64)?;
            return match value {
                NetworkRequest::Join {
                    peer,
                    ticket,
                    identity,
                } => encode_ok(
                    &self
                        .network
                        .connect(&peer, &ticket, &identity)
                        .map_err(failure)?,
                ),
                NetworkRequest::JoinView {
                    peer,
                    ticket,
                    identity,
                } => encode_ok(
                    &self
                        .network
                        .connect_view(&peer, &ticket, &identity)
                        .map_err(failure)?,
                ),
                NetworkRequest::PollView {
                    peer,
                    ticket,
                    generation,
                } => encode_ok(
                    &self
                        .network
                        .poll_view(&peer, &ticket, generation)
                        .map_err(failure)?,
                ),
                NetworkRequest::PreparedWorldView {
                    peer,
                    ticket,
                    generation,
                    epoch,
                } => encode_ok(
                    &self
                        .network
                        .prepared_world_view(&peer, &ticket, generation, epoch)
                        .map_err(failure)?,
                ),
                NetworkRequest::ReadyForWorld {
                    peer,
                    ticket,
                    generation,
                    epoch,
                } => {
                    self.network
                        .ready_for_world(&peer, &ticket, generation, epoch)
                        .map_err(failure)?;
                    encode_ok(&json!({"ready":true,"epoch":epoch}))
                }
                NetworkRequest::Input { ticket, packet } => encode_ok(
                    &json!({"admission":self.network.submit(&ticket,packet).map_err(failure)?}),
                ),
                NetworkRequest::Poll {
                    peer,
                    ticket,
                    generation,
                } => encode_ok(
                    &self
                        .network
                        .poll(&peer, &ticket, generation)
                        .map_err(failure)?,
                ),
                NetworkRequest::PollUpdate {
                    peer,
                    ticket,
                    generation,
                    acknowledged,
                } => encode_ok(
                    &self
                        .network
                        .poll_update(&peer, &ticket, generation, acknowledged.as_deref())
                        .map_err(failure)?,
                ),
                NetworkRequest::Disconnect {
                    peer,
                    ticket,
                    generation,
                } => {
                    self.network
                        .disconnect(&peer, &ticket, generation)
                        .map_err(failure)?;
                    encode_ok(&json!({"disconnected":true}))
                }
            };
        }
        if request.method().as_str() != "GET" {
            return Err(failure("Unknown network route"));
        }
        if let Some(id) = path.strip_prefix("/assets/") {
            if self.network.view_policy().is_some() {
                let one_header = |name: &str| -> Result<&str, CliError> {
                    let mut values = request
                        .headers()
                        .iter()
                        .filter(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name));
                    let value = values
                        .next()
                        .ok_or_else(|| failure("Missing view asset credentials"))?
                        .value
                        .as_str();
                    if values.next().is_some() {
                        return Err(failure("Duplicate view asset credential header"));
                    }
                    Ok(value)
                };
                let ticket = one_header("Authorization")?
                    .strip_prefix("Bearer ")
                    .ok_or_else(|| failure("Bearer credential required"))?;
                let peer = one_header("X-Network-Peer")?;
                let generation = one_header("X-Network-Generation")?
                    .parse()
                    .map_err(|_| failure("Invalid connection generation"))?;
                self.network
                    .authorize_view_asset(peer, ticket, generation, id)
                    .map_err(failure)?;
            }

            if id.len() != 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err(failure("Invalid asset hash"));
            }
            let (bytes, _, mime) = self
                .project
                .as_ref()
                .ok_or_else(|| failure("No project assets"))?
                .asset_bytes_with_format(id)?;
            return Ok((mime, bytes));
        }
        if !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_- .".contains(&b))
        {
            return Err(failure("Invalid static path"));
        }
        let relative = Path::new(path.trim_start_matches('/'));
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(failure("Invalid static path"));
        }
        let file = fs::canonicalize(self.web.join(relative)).map_err(|e| failure(e.to_string()))?;
        if !file.starts_with(&self.web) || !file.is_file() {
            return Err(failure("Static path escapes web root"));
        }
        let mime = match file.extension().and_then(|s| s.to_str()) {
            Some("js" | "mjs") => "text/javascript",
            Some("wasm") => "application/wasm",
            Some("html") => "text/html",
            Some("css") => "text/css",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            Some("woff2") => "font/woff2",
            Some("ttf") => "font/ttf",
            _ => return Err(failure("Unsupported static file type")),
        };
        let mut bytes = vec![];
        fs::File::open(&file)
            .map_err(|e| CliError::io(&file, e))?
            .take(64 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| CliError::io(&file, e))?;
        if bytes.len() > 64 * 1024 * 1024 {
            return Err(failure("Static file exceeds 64 MiB"));
        }
        Ok((mime, bytes))
    }
}
fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static HTTP header")
}
#[derive(serde::Serialize)]
struct OkEnvelope<'a, T: serde::Serialize> {
    ok: bool,
    result: &'a T,
}

fn encode_ok<T: serde::Serialize>(result: &T) -> Result<(&'static str, Vec<u8>), CliError> {
    Ok((
        "application/json",
        serde_json::to_vec(&OkEnvelope { ok: true, result }).map_err(crate::serialization_error)?,
    ))
}
pub(super) fn failure(message: impl ToString) -> CliError {
    CliError::new("network", message.to_string(), json!({}))
}
pub fn serve_project(
    root: &Path,
    scene: &str,
    web: &Path,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
) -> Result<Value, CliError> {
    serve_project_with_native(root, scene, web, port, tickets, view, proxy, None)
}

#[allow(clippy::too_many_arguments)]
pub fn serve_project_with_native(
    root: &Path,
    scene: &str,
    web: &Path,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    native_bind: Option<&str>,
) -> Result<Value, CliError> {
    serve_project_with_transports(
        root,
        scene,
        web,
        port,
        tickets,
        view,
        proxy,
        native_bind,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn serve_project_with_transports(
    root: &Path,
    scene: &str,
    web: &Path,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    native_bind: Option<&str>,
    udp_bind: Option<&str>,
) -> Result<Value, CliError> {
    serve_project_with_all_transports(
        root,
        scene,
        web,
        port,
        tickets,
        view,
        proxy,
        native_bind,
        udp_bind,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn serve_project_with_all_transports(
    root: &Path,
    scene: &str,
    web: &Path,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    native_bind: Option<&str>,
    udp_bind: Option<&str>,
    ws_bind: Option<&str>,
) -> Result<Value, CliError> {
    let selected_transports = usize::from(native_bind.is_some())
        + usize::from(udp_bind.is_some())
        + usize::from(ws_bind.is_some());
    if selected_transports > 1 {
        return Err(failure(
            "--native-bind, --udp-bind, and --ws-bind cannot be combined in a single network-serve listener",
        ));
    }
    if let Some(bind) = native_bind {
        crate::network_native::NativeCoopHostSpec::parse(bind, tickets.to_path_buf(), None)?;
    }
    if let Some(bind) = udp_bind {
        crate::network_native::NativeUdpHostSpec::parse(bind, tickets.to_path_buf(), None)?;
    }
    if let Some(bind) = ws_bind {
        crate::network_native::NativeWsHostSpec::parse(bind, tickets.to_path_buf(), None, None)?;
    }
    if crate::toolchain::has_manifest(root) && !engine_runtime::has_application() {
        return crate::toolchain::serve_network_project_with_all_transports(
            root,
            scene,
            port,
            tickets,
            view,
            proxy,
            web,
            native_bind,
            udp_bind,
            ws_bind,
        );
    }
    let web = fs::canonicalize(web).map_err(|e| CliError::io(web, e))?;
    let tickets_path = fs::canonicalize(tickets).map_err(|e| CliError::io(tickets, e))?;
    if tickets_path.starts_with(&web) {
        return Err(failure(
            "Invitation file must be outside the static web root",
        ));
    }
    let native_host = native_bind
        .map(|bind| crate::network_native::prepare_native_host(bind, &tickets_path, &web, None))
        .transpose()?;
    let udp_host = udp_bind
        .map(|bind| crate::network_native::prepare_udp_host(bind, &tickets_path, &web, None))
        .transpose()?;
    let ws_host = ws_bind
        .map(|bind| crate::network_native::prepare_ws_host(bind, &tickets_path, &web, None, None))
        .transpose()?;
    let tickets: BTreeMap<String, String> = if let Some(host) = &native_host {
        host.tickets().clone()
    } else if let Some(host) = &udp_host {
        host.tickets().clone()
    } else if let Some(host) = &ws_host {
        host.tickets().clone()
    } else {
        let bytes = crate::store::read_bounded(&tickets_path, 4096)?;
        let value =
            engine_model::parse_unique_json(std::str::from_utf8(&bytes).map_err(failure)?, 4096)
                .map_err(failure)?;
        serde_json::from_value(value).map_err(crate::serialization_error)?
    };
    let project = Project::open(root)?;
    let path = project.scene_path(scene)?;
    let text = crate::store::read_bounded(&path, crate::store::MAX_DOCUMENT_BYTES)?;
    let source = engine_runtime::parse_scene(std::str::from_utf8(&text).map_err(failure)?)
        .map_err(|e| failure(serde_json::to_string(&e).unwrap()))?;
    project.validate_assets(&source)?;
    let session_id = uuid::Uuid::new_v4().to_string();
    let mut server = if source
        .entities
        .values()
        .any(|e| e.components.contains_key(engine_features::WORLD))
    {
        if view.is_none() {
            return Err(failure(
                "Network world hosting requires --view and a reviewed public client",
            ));
        }
        let mut resolved = project.resolve_world(scene)?;
        project.hydrate_world_rigs(&mut resolved.bundle)?;
        let world =
            engine_runtime::session::WorldSession::new(resolved.bundle, 1).map_err(failure)?;
        NetworkServer::from_world(world, session_id, tickets).map_err(failure)?
    } else {
        let mut hydrated = source.clone();
        project.hydrate_scene_rigs(&mut hydrated)?;
        let sim = Simulation::new(hydrated, 1).map_err(failure)?;
        NetworkServer::new(sim, session_id, tickets).map_err(failure)?
    };
    if let Some(path) = view {
        let path = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
        if path.starts_with(&web) {
            return Err(failure(
                "Replication policy must be outside static web root",
            ));
        }
        let bytes = crate::store::read_bounded(&path, 256 * 1024)?;
        let value = engine_model::parse_unique_json(
            std::str::from_utf8(&bytes).map_err(failure)?,
            256 * 1024,
        )
        .map_err(failure)?;
        let config: ReplicationViewConfig =
            serde_json::from_value(value).map_err(crate::serialization_error)?;
        server.configure_view(config.policy).map_err(failure)?;
        for (peer, interest) in config.interests {
            server.set_peer_interest(&peer, interest).map_err(failure)?;
        }
    }
    if let Some(host) = native_host {
        if proxy.is_some() {
            return Err(failure(
                "--proxy applies only to the HTTP transport and cannot be combined with --native-bind",
            ));
        }
        let native_server = host.bind(server, source, 1)?;
        let local_addr = native_server.local_addr();
        eprintln!(
            "Multiplayer native co-op server: {} (max_connections={})",
            local_addr, host.spec.max_connections
        );
        native_server
            .serve_until(Arc::new(AtomicBool::new(false)))
            .map_err(failure)?;
        return Ok(json!({
            "transport": "native_tcp",
            "addr": local_addr.to_string(),
            "max_connections": host.spec.max_connections,
        }));
    }
    if let Some(host) = udp_host {
        if proxy.is_some() {
            return Err(failure(
                "--proxy applies only to the HTTP transport and cannot be combined with --udp-bind",
            ));
        }
        let mut udp_server = host.bind(server.session().to_owned())?;
        let local_addr = udp_server.local_addr();
        eprintln!(
            "Multiplayer native UDP server: {} (max_peers={})",
            local_addr, host.spec.max_peers
        );
        let dt = Duration::from_nanos(1_000_000_000 / 60);
        let mut next = Instant::now() + dt;
        let stop = Arc::new(AtomicBool::new(false));
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            udp_server.pump_once(now).map_err(failure)?;
            let _ = udp_server.poll_inputs();
            let _ = udp_server.poll_controls();
            if now >= next {
                server.tick().map_err(failure)?;
                let cp = server.simulation().try_checkpoint().map_err(failure)?;
                let snapshot = engine_runtime::network::udp::UdpSnapshotDatagram {
                    tick: cp.tick,
                    state_hash: cp.checksum,
                    payload: Vec::new(),
                };
                let _ = udp_server.broadcast_snapshot(&snapshot);
                next += dt;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        return Ok(json!({
            "transport": "native_udp",
            "addr": local_addr.to_string(),
            "max_peers": host.spec.max_peers,
        }));
    }
    if let Some(host) = ws_host {
        if proxy.is_some() {
            return Err(failure(
                "--proxy applies only to the HTTP transport and cannot be combined with --ws-bind",
            ));
        }
        return serve_ws_host(&mut server, &host, Arc::new(AtomicBool::new(false)));
    }
    let mut service = NetworkHttpService::bind(server, source, &web, Some(project), port)?;
    if let Some(path) = proxy {
        let path = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
        if path.starts_with(&web) {
            return Err(failure("Proxy credentials must be outside static web root"));
        }
        let bytes = crate::store::read_bounded(&path, 4096)?;
        let value =
            engine_model::parse_unique_json(std::str::from_utf8(&bytes).map_err(failure)?, 4096)
                .map_err(failure)?;
        service = service
            .with_proxy(serde_json::from_value(value).map_err(crate::serialization_error)?)?;
    }
    eprintln!(
        "Multiplayer loopback server: http://127.0.0.1:{}/net/bootstrap",
        service.port()
    );
    service.run(Arc::new(AtomicBool::new(false)), None)
}

pub(crate) fn serve_ws_host(
    server: &mut NetworkServer,
    host: &crate::network_native::PreparedWsHost,
    stop: Arc<AtomicBool>,
) -> Result<Value, CliError> {
    let mut ws_server = host.bind()?;
    let local_addr = ws_server.local_addr();
    let readiness = host.readiness_metadata(local_addr);
    eprintln!(
        "Multiplayer WebSocket ENGF server: ws://{} (max_peers={}, max_frame_bytes={})",
        local_addr, host.spec.max_peers, host.spec.max_frame_bytes
    );
    let dt = Duration::from_nanos(1_000_000_000 / 60);
    let mut next = Instant::now() + dt;
    let mut seq = 1u64;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let _ = ws_server.poll().map_err(failure)?;
        if now >= next {
            server.tick().map_err(failure)?;
            let cp = server.simulation().try_checkpoint().map_err(failure)?;
            let packet = engine_runtime::network::NetPacket::from_json(
                engine_runtime::network::NetChannel::UnreliableSnapshot,
                seq,
                &json!({
                    "tick": cp.tick,
                    "checksum": cp.checksum,
                }),
            )
            .map_err(failure)?;
            let _ = ws_server.broadcast(&packet);
            seq = seq.wrapping_add(1);
            next += dt;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    ws_server.shutdown();
    Ok(readiness)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplicationViewConfig {
    policy: ReplicationViewPolicy,
    #[serde(default)]
    interests: BTreeMap<String, PeerInterest>,
}

// Immutable page bytes are host authority. Peers receive only the resulting
// reviewed presentation; they never deliver collision data to the server.
fn admit_pages(network: &mut NetworkServer, project: Option<&Project>) -> Result<(), CliError> {
    let Some(plan) = network.page_plan().map_err(failure)? else {
        return Ok(());
    };
    let project =
        project.ok_or_else(|| failure("Network terrain/tile pages require project assets"))?;
    let wanted: std::collections::BTreeSet<_> = plan
        .pages
        .owners
        .iter()
        .flat_map(|p| p.assets.iter())
        .chain(plan.pages.terrain.iter().flat_map(|p| p.assets.iter()))
        .collect();
    let mut pages = BTreeMap::new();
    let mut bytes = 0usize;
    for id in wanted {
        let source = project.asset_bytes(id)?;
        bytes = bytes
            .checked_add(source.len())
            .ok_or_else(|| failure("Page size overflow"))?;
        if bytes > 8 * 1024 * 1024 {
            return Err(failure("Network page batch exceeds8MiB"));
        }
        pages.insert(
            id.clone(),
            String::from_utf8(source).map_err(|_| failure("Page is not UTF-8"))?,
        );
    }
    network.admit_pages(&plan, &pages).map_err(failure)
}
