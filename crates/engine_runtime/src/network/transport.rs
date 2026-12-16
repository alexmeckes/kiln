//! Persistent TCP native multiplayer transport using bounded length-prefixed JSON framing.
//!
//! Pure `std::net` implementation (zero external network crates) preserving every
//! `NetworkServer` invariant: private invitation tickets never enter bootstrap responses,
//! checkpoints, `Debug` output, or error messages.
use super::*;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

/// Default maximum serialized JSON frame payload size (2 MiB).
pub const MAX_WIRE_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Default cap on concurrent persistent TCP peer connections per host.
pub const DEFAULT_MAX_CONNECTIONS: usize = 16;
/// Hard upper bound on configurable concurrent peer connections.
pub const MAX_ALLOWED_CONNECTIONS: usize = 64;
/// Default read/write/connect socket timeout.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Default maximum wire requests serviced in a single `pump_once` call.
pub const DEFAULT_MAX_REQUESTS_PER_PUMP: usize = 64;

/// Configuration for [`NativeNetworkHost`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeTransportConfig {
    pub bind_addr: SocketAddr,
    pub max_connections: usize,
    pub max_frame_bytes: usize,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub max_requests_per_pump: usize,
}

impl Default for NativeTransportConfig {
    fn default() -> Self {
        Self::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
    }
}

impl NativeTransportConfig {
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            max_frame_bytes: MAX_WIRE_FRAME_BYTES,
            read_timeout: DEFAULT_IO_TIMEOUT,
            write_timeout: DEFAULT_IO_TIMEOUT,
            max_requests_per_pump: DEFAULT_MAX_REQUESTS_PER_PUMP,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.max_connections == 0 || self.max_connections > MAX_ALLOWED_CONNECTIONS {
            return Err(format!(
                "Native transport max_connections must be within 1..={MAX_ALLOWED_CONNECTIONS}"
            ));
        }
        if self.max_frame_bytes < 1024 || self.max_frame_bytes > MAX_STATE_BYTES {
            return Err(format!(
                "Native transport max_frame_bytes must be within 1024..={MAX_STATE_BYTES}"
            ));
        }
        if self.read_timeout.is_zero() || self.write_timeout.is_zero() {
            return Err("Native transport read/write timeouts must be nonzero".into());
        }
        if self.max_requests_per_pump == 0 || self.max_requests_per_pump > 4096 {
            return Err("Native transport max_requests_per_pump must be within 1..=4096".into());
        }
        Ok(())
    }
}

/// Configuration for [`NativeNetworkClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeClientConfig {
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub max_frame_bytes: usize,
}

impl Default for NativeClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_IO_TIMEOUT,
            read_timeout: DEFAULT_IO_TIMEOUT,
            write_timeout: DEFAULT_IO_TIMEOUT,
            max_frame_bytes: MAX_WIRE_FRAME_BYTES,
        }
    }
}

impl NativeClientConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.connect_timeout.is_zero()
            || self.read_timeout.is_zero()
            || self.write_timeout.is_zero()
        {
            return Err("Native client timeouts must be nonzero".into());
        }
        if self.max_frame_bytes < 1024 || self.max_frame_bytes > MAX_STATE_BYTES {
            return Err(format!(
                "Native client max_frame_bytes must be within 1024..={MAX_STATE_BYTES}"
            ));
        }
        Ok(())
    }
}

/// Public session bootstrap descriptor. Never contains invitation tickets.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetworkBootstrap {
    pub session_id: String,
    pub source: engine_model::Scene,
    pub seed: u64,
    pub identity: NetworkIdentity,
    pub view_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_identity: Option<ViewIdentity>,
}

/// Receipt returned after submitting a client [`InputPacket`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InputReceipt {
    pub admission: InputAdmission,
}

/// Client-to-host framed wire request.
///
/// Custom [`fmt::Debug`] always redacts private invitation tickets.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireRequest {
    Bootstrap,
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
    Disconnect {
        peer: String,
        ticket: String,
        generation: u64,
    },
}

impl fmt::Debug for WireRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bootstrap => f.write_str("Bootstrap"),
            Self::Join { peer, identity, .. } => f
                .debug_struct("Join")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("identity", identity)
                .finish(),
            Self::JoinView { peer, identity, .. } => f
                .debug_struct("JoinView")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("identity", identity)
                .finish(),
            Self::Input { packet, .. } => f
                .debug_struct("Input")
                .field("ticket", &"[REDACTED]")
                .field("packet", packet)
                .finish(),
            Self::Poll {
                peer, generation, ..
            } => f
                .debug_struct("Poll")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("generation", generation)
                .finish(),
            Self::PollUpdate {
                peer,
                generation,
                acknowledged,
                ..
            } => f
                .debug_struct("PollUpdate")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("generation", generation)
                .field("acknowledged", acknowledged)
                .finish(),
            Self::PollView {
                peer, generation, ..
            } => f
                .debug_struct("PollView")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("generation", generation)
                .finish(),
            Self::PreparedWorldView {
                peer,
                generation,
                epoch,
                ..
            } => f
                .debug_struct("PreparedWorldView")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("generation", generation)
                .field("epoch", epoch)
                .finish(),
            Self::ReadyForWorld {
                peer,
                generation,
                epoch,
                ..
            } => f
                .debug_struct("ReadyForWorld")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("generation", generation)
                .field("epoch", epoch)
                .finish(),
            Self::Disconnect {
                peer, generation, ..
            } => f
                .debug_struct("Disconnect")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .field("generation", generation)
                .finish(),
        }
    }
}

/// Host-to-client framed wire response.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    content = "payload",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum WireResponse {
    Bootstrap(Box<NetworkBootstrap>),
    ServerFrame(Box<ServerFrame>),
    FrameUpdate(Box<FrameUpdate>),
    ViewFrame(Box<ViewFrame>),
    InputReceipt(InputReceipt),
    Ack,
    Error { message: String },
}

pub(super) fn encode_frame(payload: &[u8], max_frame_bytes: usize) -> Result<Vec<u8>, String> {
    if payload.is_empty() {
        return Err("Wire frame payload must be nonempty".into());
    }
    if payload.len() > max_frame_bytes {
        return Err(format!(
            "Wire frame payload ({} bytes) exceeds {} byte limit",
            payload.len(),
            max_frame_bytes
        ));
    }
    let len = u32::try_from(payload.len()).map_err(|_| "Wire frame length overflow".to_owned())?;
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

pub(super) fn write_all_with_timeout(
    stream: &mut TcpStream,
    data: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut offset = 0;
    while offset < data.len() {
        match stream.write(&data[offset..]) {
            Ok(0) => return Err("Peer closed connection during write".into()),
            Ok(n) => offset += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("Timed out writing wire frame".into());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => return Err(format!("Wire write failed: {err}")),
        }
    }
    Ok(())
}

pub(super) fn write_response_nonblocking(
    stream: &mut TcpStream,
    response: &WireResponse,
    max_frame_bytes: usize,
    timeout: Duration,
) -> Result<(), String> {
    let payload = serde_json::to_vec(response).map_err(|e| format!("Wire encode failed: {e}"))?;
    let framed = encode_frame(&payload, max_frame_bytes)?;
    write_all_with_timeout(stream, &framed, timeout)
}

pub(super) fn read_frame_blocking(
    stream: &mut TcpStream,
    max_frame_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut header = [0u8; 4];
    stream
        .read_exact(&mut header)
        .map_err(|e| format!("Wire header read failed: {e}"))?;
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 {
        return Err("Empty wire frame".into());
    }
    if len > max_frame_bytes {
        return Err(format!(
            "Wire frame ({len} bytes) exceeds {max_frame_bytes} byte limit"
        ));
    }
    let mut body = vec![0u8; len];
    stream
        .read_exact(&mut body)
        .map_err(|e| format!("Wire body read failed: {e}"))?;
    Ok(body)
}

pub(super) struct PeerConnection {
    pub(super) stream: TcpStream,
    header: [u8; 4],
    header_read: usize,
    body: Vec<u8>,
    body_read: usize,
    expected_len: Option<usize>,
    in_flight_since: Option<Instant>,
}

pub(super) enum ReadFrameOutcome {
    Pending,
    Frame(Vec<u8>),
    Closed,
    ProtocolError(String),
}

impl PeerConnection {
    pub(super) fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            header: [0u8; 4],
            header_read: 0,
            body: Vec::new(),
            body_read: 0,
            expected_len: None,
            in_flight_since: None,
        }
    }

    fn reset_frame(&mut self) {
        self.header_read = 0;
        self.body.clear();
        self.body_read = 0;
        self.expected_len = None;
        self.in_flight_since = None;
    }

    pub(super) fn poll_frame(
        &mut self,
        max_frame_bytes: usize,
        read_timeout: Duration,
    ) -> ReadFrameOutcome {
        loop {
            if let Some(len) = self.expected_len {
                while self.body_read < len {
                    match self.stream.read(&mut self.body[self.body_read..len]) {
                        Ok(0) => return ReadFrameOutcome::Closed,
                        Ok(n) => {
                            self.body_read += n;
                        }
                        Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {
                            if self
                                .in_flight_since
                                .is_some_and(|start| start.elapsed() > read_timeout)
                            {
                                return ReadFrameOutcome::ProtocolError(
                                    "Timed out reading partial wire frame".into(),
                                );
                            }
                            return ReadFrameOutcome::Pending;
                        }
                        Err(_) => return ReadFrameOutcome::Closed,
                    }
                }
                let frame = std::mem::take(&mut self.body);
                self.reset_frame();
                return ReadFrameOutcome::Frame(frame);
            }

            while self.header_read < 4 {
                match self.stream.read(&mut self.header[self.header_read..4]) {
                    Ok(0) => return ReadFrameOutcome::Closed,
                    Ok(n) => {
                        if self.header_read == 0 {
                            self.in_flight_since = Some(Instant::now());
                        }
                        self.header_read += n;
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        if self.header_read > 0
                            && self
                                .in_flight_since
                                .is_some_and(|start| start.elapsed() > read_timeout)
                        {
                            return ReadFrameOutcome::ProtocolError(
                                "Timed out reading wire frame header".into(),
                            );
                        }
                        return ReadFrameOutcome::Pending;
                    }
                    Err(_) => return ReadFrameOutcome::Closed,
                }
            }

            let len = u32::from_be_bytes(self.header) as usize;
            if len == 0 {
                return ReadFrameOutcome::ProtocolError("Empty wire frame".into());
            }
            if len > max_frame_bytes {
                return ReadFrameOutcome::ProtocolError(format!(
                    "Wire frame ({len} bytes) exceeds {max_frame_bytes} byte limit"
                ));
            }
            self.body = vec![0u8; len];
            self.body_read = 0;
            self.expected_len = Some(len);
        }
    }
}

/// Shared authoritative session + wire-request dispatch used by both [`NativeNetworkHost`]
/// and [`super::relay::RelayNetworkHost`].
pub(super) struct NetworkSessionCore {
    pub(super) network: NetworkServer,
    pub(super) bootstrap: NetworkBootstrap,
    bootstrap_payload: Vec<u8>,
    bootstrap_framed: Vec<u8>,
}

impl NetworkSessionCore {
    pub(super) fn new(
        network: NetworkServer,
        source: engine_model::Scene,
        seed: u64,
        max_frame_bytes: usize,
    ) -> Result<Self, String> {
        let view_mode = network.view_policy().is_some();
        if network.world_observation().is_some() && !view_mode {
            return Err("Network worlds require an explicit private-view policy".into());
        }
        if !view_mode && source.revision() != network.identity().source {
            return Err("Bootstrap source disagrees with the simulation identity".into());
        }
        let view_identity = if view_mode {
            Some(network.view_identity()?)
        } else {
            None
        };
        let bootstrap = NetworkBootstrap {
            session_id: network.session().to_owned(),
            source,
            seed,
            identity: network.identity().clone(),
            view_mode,
            view_identity,
        };
        let bootstrap_payload =
            serde_json::to_vec(&WireResponse::Bootstrap(Box::new(bootstrap.clone())))
                .map_err(|e| format!("Failed to encode bootstrap response: {e}"))?;
        let bootstrap_framed = encode_frame(&bootstrap_payload, max_frame_bytes)?;
        Ok(Self {
            network,
            bootstrap,
            bootstrap_payload,
            bootstrap_framed,
        })
    }

    pub(super) fn dispatch(&mut self, request: WireRequest) -> WireResponse {
        match request {
            WireRequest::Bootstrap => WireResponse::Bootstrap(Box::new(self.bootstrap.clone())),
            WireRequest::Join {
                peer,
                ticket,
                identity,
            } => match self.network.connect(&peer, &ticket, &identity) {
                Ok(frame) => WireResponse::ServerFrame(Box::new(frame)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::JoinView {
                peer,
                ticket,
                identity,
            } => match self.network.connect_view(&peer, &ticket, &identity) {
                Ok(frame) => WireResponse::ViewFrame(Box::new(frame)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::Input { ticket, packet } => match self.network.submit(&ticket, packet) {
                Ok(admission) => WireResponse::InputReceipt(InputReceipt { admission }),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::Poll {
                peer,
                ticket,
                generation,
            } => match self.network.poll(&peer, &ticket, generation) {
                Ok(frame) => WireResponse::ServerFrame(Box::new(frame)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::PollUpdate {
                peer,
                ticket,
                generation,
                acknowledged,
            } => match self
                .network
                .poll_update(&peer, &ticket, generation, acknowledged.as_deref())
            {
                Ok(update) => WireResponse::FrameUpdate(Box::new(update)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::PollView {
                peer,
                ticket,
                generation,
            } => match self.network.poll_view(&peer, &ticket, generation) {
                Ok(frame) => WireResponse::ViewFrame(Box::new(frame)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::PreparedWorldView {
                peer,
                ticket,
                generation,
                epoch,
            } => match self
                .network
                .prepared_world_view(&peer, &ticket, generation, epoch)
            {
                Ok(frame) => WireResponse::ViewFrame(Box::new(frame)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::ReadyForWorld {
                peer,
                ticket,
                generation,
                epoch,
            } => match self
                .network
                .ready_for_world(&peer, &ticket, generation, epoch)
                .and_then(|()| self.network.poll_view(&peer, &ticket, generation))
            {
                Ok(frame) => WireResponse::ViewFrame(Box::new(frame)),
                Err(message) => WireResponse::Error { message },
            },
            WireRequest::Disconnect {
                peer,
                ticket,
                generation,
            } => match self.network.disconnect(&peer, &ticket, generation) {
                Ok(()) => WireResponse::Ack,
                Err(message) => WireResponse::Error { message },
            },
        }
    }

    pub(super) fn handle_request_payload(
        &mut self,
        bytes: &[u8],
        max_frame_bytes: usize,
    ) -> Vec<u8> {
        let encoded = match serde_json::from_slice::<WireRequest>(bytes) {
            Ok(WireRequest::Bootstrap) => return self.bootstrap_payload.clone(),
            Ok(request) => {
                let response = self.dispatch(request);
                serde_json::to_vec(&response)
            }
            Err(_) => serde_json::to_vec(&WireResponse::Error {
                message: "Malformed wire request JSON".into(),
            }),
        };
        match encoded {
            Ok(payload) if !payload.is_empty() && payload.len() <= max_frame_bytes => payload,
            _ => serde_json::to_vec(&WireResponse::Error {
                message: "Response exceeded wire frame limit".into(),
            })
            .unwrap_or_default(),
        }
    }

    pub(super) fn step_tick(&mut self) -> Result<u64, String> {
        self.network.tick()?;
        let _ = self.network.activate_ready_world();
        Ok(self.network.simulation().engine().tick())
    }
}

/// Authoritative native TCP host wrapping [`NetworkServer`] and [`NetworkBootstrap`].
pub struct NativeNetworkHost {
    listener: TcpListener,
    local_addr: SocketAddr,
    core: NetworkSessionCore,
    config: NativeTransportConfig,
    connections: Vec<PeerConnection>,
    poll_cursor: usize,
}

impl NativeNetworkHost {
    /// Bind a persistent `TCP_NODELAY` listener on `config.bind_addr` (loopback or LAN).
    pub fn bind(
        network: NetworkServer,
        source: engine_model::Scene,
        seed: u64,
        config: NativeTransportConfig,
    ) -> Result<Self, String> {
        config.validate()?;
        let core = NetworkSessionCore::new(network, source, seed, config.max_frame_bytes)?;

        let listener = TcpListener::bind(config.bind_addr)
            .map_err(|e| format!("Failed to bind {}: {e}", config.bind_addr))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to configure nonblocking listener: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound socket address: {e}"))?;

        Ok(Self {
            listener,
            local_addr,
            core,
            config,
            connections: Vec::new(),
            poll_cursor: 0,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn bootstrap(&self) -> &NetworkBootstrap {
        &self.core.bootstrap
    }

    pub fn network(&self) -> &NetworkServer {
        &self.core.network
    }

    pub fn network_mut(&mut self) -> &mut NetworkServer {
        &mut self.core.network
    }

    pub fn connection_count(&self) -> usize {
        self.connections.len()
    }

    fn accept_pending(&mut self) -> Result<(), String> {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _peer_addr)) => {
                    let _ = stream.set_nodelay(true);
                    if self.connections.len() >= self.config.max_connections {
                        let _ = stream.set_nonblocking(true);
                        let _ = write_response_nonblocking(
                            &mut stream,
                            &WireResponse::Error {
                                message: "Maximum concurrent peer connections reached".into(),
                            },
                            self.config.max_frame_bytes,
                            Duration::from_millis(100),
                        );
                        let _ = stream.shutdown(Shutdown::Write);
                        continue;
                    }
                    if stream.set_nonblocking(true).is_ok() {
                        self.connections.push(PeerConnection::new(stream));
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("Accept failed: {err}")),
            }
        }
        Ok(())
    }

    /// Non-blocking accept + bounded request service across all connected peers.
    pub fn pump_once(&mut self) -> Result<usize, String> {
        self.accept_pending()?;
        let mut serviced = 0usize;
        let max_requests = self.config.max_requests_per_pump;
        let mut idle_streak = 0usize;

        while serviced < max_requests && !self.connections.is_empty() {
            if idle_streak >= self.connections.len() {
                break;
            }
            if self.poll_cursor >= self.connections.len() {
                self.poll_cursor = 0;
            }
            let idx = self.poll_cursor;
            let outcome = self.connections[idx]
                .poll_frame(self.config.max_frame_bytes, self.config.read_timeout);
            match outcome {
                ReadFrameOutcome::Pending => {
                    idle_streak += 1;
                    self.poll_cursor = (idx + 1) % self.connections.len();
                }
                ReadFrameOutcome::Closed => {
                    self.connections.swap_remove(idx);
                    idle_streak = 0;
                }
                ReadFrameOutcome::ProtocolError(message) => {
                    let _ = write_response_nonblocking(
                        &mut self.connections[idx].stream,
                        &WireResponse::Error { message },
                        self.config.max_frame_bytes,
                        Duration::from_millis(100),
                    );
                    let _ = self.connections[idx].stream.shutdown(Shutdown::Write);
                    self.connections.swap_remove(idx);
                    idle_streak = 0;
                }
                ReadFrameOutcome::Frame(bytes) => {
                    idle_streak = 0;
                    serviced += 1;
                    let write_res = match serde_json::from_slice::<WireRequest>(&bytes) {
                        Ok(WireRequest::Bootstrap) => write_all_with_timeout(
                            &mut self.connections[idx].stream,
                            &self.core.bootstrap_framed,
                            self.config.write_timeout,
                        ),
                        Ok(request) => {
                            let response = self.core.dispatch(request);
                            let res = write_response_nonblocking(
                                &mut self.connections[idx].stream,
                                &response,
                                self.config.max_frame_bytes,
                                self.config.write_timeout,
                            );
                            if res.is_err() {
                                // Response exceeded frame bound or peer failed; send bounded error if possible.
                                let _ = write_response_nonblocking(
                                    &mut self.connections[idx].stream,
                                    &WireResponse::Error {
                                        message: "Response exceeded wire frame limit".into(),
                                    },
                                    self.config.max_frame_bytes,
                                    Duration::from_millis(100),
                                );
                            }
                            res
                        }
                        Err(_) => write_response_nonblocking(
                            &mut self.connections[idx].stream,
                            &WireResponse::Error {
                                message: "Malformed wire request JSON".into(),
                            },
                            self.config.max_frame_bytes,
                            self.config.write_timeout,
                        ),
                    };
                    if write_res.is_err() {
                        let _ = self.connections[idx].stream.shutdown(Shutdown::Write);
                        self.connections.swap_remove(idx);
                    } else {
                        self.poll_cursor = (idx + 1) % self.connections.len();
                    }
                }
            }
        }
        Ok(serviced)
    }

    /// Pump pending requests, advance the authoritative simulation 1 fixed tick, and pump again.
    pub fn step_and_pump(&mut self) -> Result<u64, String> {
        self.pump_once()?;
        let tick = self.core.step_tick()?;
        self.pump_once()?;
        Ok(tick)
    }

    /// Run a 60 Hz authoritative loop serving persistent `TCP_NODELAY` peers until `stop` is set.
    pub fn serve_until(mut self, stop: Arc<AtomicBool>) -> Result<(), String> {
        let dt = Duration::from_nanos(1_000_000_000 / 60);
        let mut next_tick = Instant::now() + dt;
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now.saturating_duration_since(next_tick) > Duration::from_secs(2) {
                return Err(
                    "Native multiplayer scheduler exceeded 2s backlog; session stopped without discarding ticks"
                        .into(),
                );
            }
            let mut ticks = 0u32;
            while Instant::now() >= next_tick && ticks < 8 && !stop.load(Ordering::Relaxed) {
                self.pump_once()?;
                self.core.step_tick()?;
                next_tick += dt;
                ticks += 1;
            }
            let serviced = self.pump_once()?;
            if serviced == 0 {
                let sleep_for = next_tick
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(1));
                if !sleep_for.is_zero() {
                    std::thread::sleep(sleep_for);
                }
            }
        }
        Ok(())
    }
}

/// Persistent `TCP_NODELAY` client for [`NativeNetworkHost`].
pub struct NativeNetworkClient {
    stream: TcpStream,
    config: NativeClientConfig,
}

impl NativeNetworkClient {
    pub fn connect(addr: SocketAddr, config: NativeClientConfig) -> Result<Self, String> {
        config.validate()?;
        let stream = TcpStream::connect_timeout(&addr, config.connect_timeout)
            .map_err(|e| format!("Failed to connect to {addr}: {e}"))?;
        stream
            .set_nodelay(true)
            .map_err(|e| format!("Failed to enable TCP_NODELAY: {e}"))?;
        stream
            .set_read_timeout(Some(config.read_timeout))
            .map_err(|e| format!("Failed to set read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(config.write_timeout))
            .map_err(|e| format!("Failed to set write timeout: {e}"))?;
        Ok(Self { stream, config })
    }

    /// Connect to a [`super::relay::CoopRelayServer`] and join `room_code`, returning a
    /// standard [`NativeNetworkClient`] whose framed RPCs transparently traverse the relay.
    pub fn connect_via_relay(
        relay_addr: SocketAddr,
        room_code: &str,
        config: NativeClientConfig,
    ) -> Result<Self, String> {
        if !super::relay::valid_room_code(room_code) {
            return Err(
                "Room code must be 4..=16 uppercase ASCII [A-Z0-9-] starting and ending with A-Z/0-9"
                    .into(),
            );
        }
        let mut client = Self::connect(relay_addr, config)?;
        let handshake = super::relay::RelayHandshake::JoinRoom {
            room_code: room_code.to_owned(),
        };
        let payload = serde_json::to_vec(&handshake)
            .map_err(|e| format!("Relay handshake encode failed: {e}"))?;
        let framed = encode_frame(&payload, client.config.max_frame_bytes)?;
        client
            .stream
            .write_all(&framed)
            .map_err(|e| format!("Relay handshake send failed: {e}"))?;
        let ack_bytes = read_frame_blocking(&mut client.stream, client.config.max_frame_bytes)?;
        let ack: super::relay::RelayHandshakeAck = serde_json::from_slice(&ack_bytes)
            .map_err(|e| format!("Relay handshake decode failed: {e}"))?;
        match ack {
            super::relay::RelayHandshakeAck::Joined { .. } => Ok(client),
            super::relay::RelayHandshakeAck::Error { message } => Err(message),
            other => Err(format!("Unexpected relay join response: {other:?}")),
        }
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.stream.peer_addr()
    }

    pub fn request(&mut self, request: &WireRequest) -> Result<WireResponse, String> {
        let payload =
            serde_json::to_vec(request).map_err(|e| format!("Wire request encode failed: {e}"))?;
        let framed = encode_frame(&payload, self.config.max_frame_bytes)?;
        self.stream
            .write_all(&framed)
            .map_err(|e| format!("Wire request send failed: {e}"))?;
        let response_bytes = read_frame_blocking(&mut self.stream, self.config.max_frame_bytes)?;
        serde_json::from_slice(&response_bytes)
            .map_err(|e| format!("Wire response decode failed: {e}"))
    }

    pub fn bootstrap(&mut self) -> Result<NetworkBootstrap, String> {
        match self.request(&WireRequest::Bootstrap)? {
            WireResponse::Bootstrap(bootstrap) => Ok(*bootstrap),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected bootstrap wire response: {other:?}")),
        }
    }

    pub fn join(
        &mut self,
        peer: &str,
        ticket: &str,
        identity: NetworkIdentity,
    ) -> Result<ServerFrame, String> {
        match self.request(&WireRequest::Join {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            identity,
        })? {
            WireResponse::ServerFrame(frame) => Ok(*frame),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected join wire response: {other:?}")),
        }
    }

    pub fn join_view(
        &mut self,
        peer: &str,
        ticket: &str,
        identity: ViewIdentity,
    ) -> Result<ViewFrame, String> {
        match self.request(&WireRequest::JoinView {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            identity,
        })? {
            WireResponse::ViewFrame(frame) => Ok(*frame),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected join_view wire response: {other:?}")),
        }
    }

    pub fn send_input(
        &mut self,
        ticket: &str,
        packet: InputPacket,
    ) -> Result<InputReceipt, String> {
        match self.request(&WireRequest::Input {
            ticket: ticket.to_owned(),
            packet,
        })? {
            WireResponse::InputReceipt(receipt) => Ok(receipt),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected input wire response: {other:?}")),
        }
    }

    pub fn poll(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
    ) -> Result<ServerFrame, String> {
        match self.request(&WireRequest::Poll {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            generation,
        })? {
            WireResponse::ServerFrame(frame) => Ok(*frame),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected poll wire response: {other:?}")),
        }
    }

    pub fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<FrameUpdate, String> {
        match self.request(&WireRequest::PollUpdate {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            generation,
            acknowledged,
        })? {
            WireResponse::FrameUpdate(update) => Ok(*update),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected poll_update wire response: {other:?}")),
        }
    }

    pub fn poll_view(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
    ) -> Result<ViewFrame, String> {
        match self.request(&WireRequest::PollView {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            generation,
        })? {
            WireResponse::ViewFrame(frame) => Ok(*frame),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected poll_view wire response: {other:?}")),
        }
    }

    pub fn prepared_world_view(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        epoch: u32,
    ) -> Result<ViewFrame, String> {
        match self.request(&WireRequest::PreparedWorldView {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            generation,
            epoch,
        })? {
            WireResponse::ViewFrame(frame) => Ok(*frame),
            WireResponse::Error { message } => Err(message),
            other => Err(format!(
                "Unexpected prepared_world_view wire response: {other:?}"
            )),
        }
    }

    pub fn ready_for_world(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        epoch: u32,
    ) -> Result<ViewFrame, String> {
        match self.request(&WireRequest::ReadyForWorld {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            generation,
            epoch,
        })? {
            WireResponse::ViewFrame(frame) => Ok(*frame),
            WireResponse::Error { message } => Err(message),
            other => Err(format!(
                "Unexpected ready_for_world wire response: {other:?}"
            )),
        }
    }

    pub fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<(), String> {
        match self.request(&WireRequest::Disconnect {
            peer: peer.to_owned(),
            ticket: ticket.to_owned(),
            generation,
        })? {
            WireResponse::Ack => Ok(()),
            WireResponse::Error { message } => Err(message),
            other => Err(format!("Unexpected disconnect wire response: {other:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_request_debug_redacts_tickets() {
        let secret = "super-secret-invitation-ticket-0123456789abcdef";
        let req = WireRequest::Poll {
            peer: "alice".into(),
            ticket: secret.into(),
            generation: 1,
        };
        let debug = format!("{req:?}");
        assert!(!debug.contains(secret));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn transport_configs_reject_invalid_bounds() {
        let mut host = NativeTransportConfig {
            max_connections: 0,
            ..Default::default()
        };
        assert!(host.validate().is_err());
        host.max_connections = MAX_ALLOWED_CONNECTIONS + 1;
        assert!(host.validate().is_err());
        host.max_connections = 4;
        host.max_frame_bytes = 512;
        assert!(host.validate().is_err());
        host.max_frame_bytes = MAX_STATE_BYTES + 1;
        assert!(host.validate().is_err());

        let client = NativeClientConfig {
            connect_timeout: Duration::ZERO,
            ..Default::default()
        };
        assert!(client.validate().is_err());
    }
}
