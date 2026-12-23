//! Loopback multiplayer listener with optional authenticated HTTPS proxy ingress.
//! No authoring routes or credentials in bootstrap/checkpoint responses.
use crate::CliError;
pub use crate::network_proxy::ProxyTransport;
use engine_runtime::network::*;

pub type NetworkAssetLoader =
    Arc<dyn Fn(&str) -> Result<(Vec<u8>, &'static str), CliError> + Send + Sync>;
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
    assets: Option<NetworkAssetLoader>,
    port: u16,
    proxy: Option<ProxyTransport>,
}
impl NetworkHttpService {
    pub fn bind_with_assets(
        mut network: NetworkServer,
        source: engine_model::Scene,
        web: &Path,
        assets: Option<NetworkAssetLoader>,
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
        admit_pages(&mut network, assets.as_ref())?;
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
            assets,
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
                admit_pages(&mut self.network, self.assets.as_ref())?;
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
            let value: NetworkRequest = crate::read_json_bounded(request, MAX_PACKET_BYTES as u64)?;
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
            let (bytes, mime) = self
                .assets
                .as_ref()
                .ok_or_else(|| failure("No project assets"))?(id)?;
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
pub fn failure(message: impl ToString) -> CliError {
    CliError::new("network", message.to_string(), json!({}))
}

pub fn serve_ws_host(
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
            if ws_server.peer_count() > 0 {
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
            }
            next += dt;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    ws_server.shutdown();
    Ok(readiness)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplicationViewConfig {
    pub policy: ReplicationViewPolicy,
    #[serde(default)]
    pub interests: BTreeMap<String, PeerInterest>,
}

// Immutable page bytes are host authority. Peers receive only the resulting
// reviewed presentation; they never deliver collision data to the server.
fn admit_pages(
    network: &mut NetworkServer,
    assets: Option<&NetworkAssetLoader>,
) -> Result<(), CliError> {
    let Some(plan) = network.page_plan().map_err(failure)? else {
        return Ok(());
    };
    let assets =
        assets.ok_or_else(|| failure("Network terrain/tile pages require project assets"))?;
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
        let (source, _) = assets(id)?;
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
