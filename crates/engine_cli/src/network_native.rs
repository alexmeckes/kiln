//! Native desktop co-op host/client CLI configuration and secret-hygienic ticket loading.
//!
//! Private invitation tickets remain out-of-band transport credentials: they are
//! bounded on read, validated without echoing secret bytes, and redacted from
//! `Debug`, `Display`, logs, error messages, and JSON receipts.
use crate::CliError;
use crate::store::read_bounded;
use engine_runtime::network::{MAX_PEERS, valid_peer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Maximum ticket file size accepted on disk (64 KiB).
pub const MAX_TICKET_FILE_BYTES: usize = 64 * 1024;
/// Minimum invitation ticket length in bytes, matching `engine_runtime::network`.
pub const MIN_TICKET_BYTES: usize = 32;
/// Maximum invitation ticket length in bytes, matching `engine_runtime::network`.
pub const MAX_TICKET_BYTES: usize = 256;
/// Maximum peer identifier length in bytes, matching `engine_runtime::network`.
pub const MAX_PEER_LEN: usize = 32;
/// Minimum client prediction/input lead in simulation ticks.
pub const MIN_COOP_LEAD: u8 = 1;
/// Maximum client prediction/input lead in simulation ticks.
pub const MAX_COOP_LEAD: u8 = 7;
/// Default client prediction/input lead when `--coop-lead` is omitted.
pub const DEFAULT_COOP_LEAD: u8 = 2;
/// Default concurrent TCP connection limit for native co-op hosting.
pub const DEFAULT_MAX_CONNECTIONS: usize = 16;
/// Upper bound on concurrent TCP connections for native co-op hosting.
pub const MAX_CONNECTIONS_LIMIT: usize = 64;
/// Minimum relay room code length in bytes (`4..=16` ASCII `[A-Z0-9-]`).
pub const MIN_ROOM_CODE_LEN: usize = 4;
/// Maximum relay room code length in bytes (`4..=16` ASCII `[A-Z0-9-]`).
pub const MAX_ROOM_CODE_LEN: usize = 16;
/// Minimum rollback history window in simulation ticks for native UDP co-op.
pub const MIN_ROLLBACK_WINDOW: usize = 1;
/// Maximum rollback history window in simulation ticks for native UDP co-op.
pub const MAX_ROLLBACK_WINDOW: usize = engine_runtime::network::rollback::MAX_ROLLBACK_TICKS;
/// Default rollback history window when `--rollback-window` is omitted.
pub const DEFAULT_ROLLBACK_WINDOW: usize = 8;

/// A validated private invitation ticket whose formatting always redacts its value.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedTicket(String);

impl RedactedTicket {
    pub fn new(raw: String) -> Result<Self, CliError> {
        validate_ticket(&raw)?;
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Debug for RedactedTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactedTicket([REDACTED])")
    }
}

impl fmt::Display for RedactedTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Validated configuration for hosting a native TCP co-op session (`--native-bind`).
#[derive(Clone, PartialEq, Eq)]
pub struct NativeCoopHostSpec {
    pub bind: SocketAddr,
    pub tickets_path: PathBuf,
    pub max_connections: usize,
}

impl fmt::Debug for NativeCoopHostSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeCoopHostSpec")
            .field("bind", &self.bind)
            .field("tickets_path", &self.tickets_path)
            .field("max_connections", &self.max_connections)
            .finish()
    }
}

impl NativeCoopHostSpec {
    pub fn parse(
        bind: &str,
        tickets_path: PathBuf,
        max_connections: Option<usize>,
    ) -> Result<Self, CliError> {
        let bind = bind.parse::<SocketAddr>().map_err(|_| {
            CliError::new(
                "invalid_coop_host",
                "Native co-op --native-bind must be a valid IP:PORT socket address (e.g. 127.0.0.1:7777 or 0.0.0.0:7777)",
                json!({ "bind": bind }),
            )
        })?;
        let spec = Self {
            bind,
            tickets_path,
            max_connections: max_connections.unwrap_or(DEFAULT_MAX_CONNECTIONS),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), CliError> {
        validate_max_connections(self.max_connections)?;
        if self.tickets_path.as_os_str().is_empty() {
            return Err(CliError::new(
                "invalid_coop_host",
                "Native co-op hosting requires a non-empty invitation ticket file path",
                json!({}),
            ));
        }
        Ok(())
    }

    /// Canonicalizes `tickets_path` and confirms it lives outside the static web root.
    pub fn canonicalize_outside_web(&self, web_root: &Path) -> Result<PathBuf, CliError> {
        let tickets_path = fs::canonicalize(&self.tickets_path)
            .map_err(|e| CliError::io(&self.tickets_path, e))?;
        if tickets_path.starts_with(web_root) {
            return Err(CliError::new(
                "network",
                "Invitation file must be outside the static web root",
                json!({ "tickets_path": self.tickets_path }),
            ));
        }
        Ok(tickets_path)
    }

    pub fn load_tickets(&self) -> Result<BTreeMap<String, String>, CliError> {
        load_tickets_map(&self.tickets_path)
    }

    pub fn redacted_summary(&self) -> Value {
        json!({
            "bind": self.bind.to_string(),
            "tickets_path": self.tickets_path,
            "max_connections": self.max_connections,
        })
    }
}

/// Validated configuration for joining a native TCP co-op session via `engine play`.
#[derive(Clone, PartialEq, Eq)]
pub struct NativeCoopJoinSpec {
    pub addr: SocketAddr,
    pub peer: String,
    pub ticket_file: PathBuf,
    pub lead: u8,
}

impl fmt::Debug for NativeCoopJoinSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeCoopJoinSpec")
            .field("addr", &self.addr)
            .field("peer", &self.peer)
            .field("ticket_file", &self.ticket_file)
            .field("lead", &self.lead)
            .finish()
    }
}

impl NativeCoopJoinSpec {
    pub fn parse(
        addr: &str,
        peer: String,
        ticket_file: PathBuf,
        lead: Option<u8>,
    ) -> Result<Self, CliError> {
        let addr = addr.parse::<SocketAddr>().map_err(|_| {
            CliError::new(
                "invalid_coop_addr",
                "Native co-op --coop-join must be a valid IP:PORT socket address (e.g. 127.0.0.1:7777 or 192.168.1.20:7777)",
                json!({ "addr": addr }),
            )
        })?;
        let spec = Self {
            addr,
            peer,
            ticket_file,
            lead: lead.unwrap_or(DEFAULT_COOP_LEAD),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), CliError> {
        if self.addr.port() == 0 {
            return Err(CliError::new(
                "invalid_coop_addr",
                "Native co-op --coop-join requires a nonzero server port",
                json!({ "addr": self.addr.to_string() }),
            ));
        }
        if self.addr.ip().is_unspecified() {
            return Err(CliError::new(
                "invalid_coop_addr",
                "Native co-op --coop-join requires a concrete host address, not an unspecified wildcard address",
                json!({ "addr": self.addr.to_string() }),
            ));
        }
        validate_peer_id(&self.peer)?;
        validate_lead(self.lead)?;
        if self.ticket_file.as_os_str().is_empty() {
            return Err(CliError::new(
                "invalid_coop_ticket_file",
                "Native co-op --coop-ticket-file requires a non-empty file path",
                json!({}),
            ));
        }
        Ok(())
    }

    /// Loads and validates this peer's ticket without exposing secret bytes.
    pub fn load_ticket(&self) -> Result<RedactedTicket, CliError> {
        let ticket = load_peer_ticket(&self.ticket_file, &self.peer)?;
        RedactedTicket::new(ticket)
    }

    /// Command-line arguments forwarded to the native desktop player binary.
    /// Passes `--coop-ticket-file` (never raw secret bytes on argv).
    pub fn player_args(&self) -> Vec<OsString> {
        vec![
            OsString::from("--coop-join"),
            OsString::from(self.addr.to_string()),
            OsString::from("--coop-peer"),
            OsString::from(&self.peer),
            OsString::from("--coop-ticket-file"),
            self.ticket_file.as_os_str().to_os_string(),
            OsString::from("--coop-lead"),
            OsString::from(self.lead.to_string()),
        ]
    }

    pub fn redacted_summary(&self) -> Value {
        json!({
            "addr": self.addr.to_string(),
            "peer": self.peer,
            "ticket_file": self.ticket_file,
            "lead": self.lead,
        })
    }
}

/// Validated native co-op host state prepared for `engine network-serve --native-bind`.
///
/// The coordinator binds `engine_runtime::network::transport::NativeNetworkHost`
/// against `spec.bind` and `spec.max_connections` while keeping `tickets` redacted.
pub struct PreparedNativeCoopHost {
    pub spec: NativeCoopHostSpec,
    tickets: BTreeMap<String, String>,
}

impl fmt::Debug for PreparedNativeCoopHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let peers: Vec<&str> = self.tickets.keys().map(String::as_str).collect();
        f.debug_struct("PreparedNativeCoopHost")
            .field("spec", &self.spec)
            .field("peers", &peers)
            .field("tickets", &"[REDACTED]")
            .finish()
    }
}

impl PreparedNativeCoopHost {
    pub fn tickets(&self) -> &BTreeMap<String, String> {
        &self.tickets
    }

    pub fn peer_count(&self) -> usize {
        self.tickets.len()
    }

    /// Binds a live persistent-TCP `NativeNetworkHost` using this validated host spec.
    pub fn bind(
        &self,
        network: engine_runtime::network::NetworkServer,
        source: engine_model::Scene,
        seed: u64,
    ) -> Result<engine_runtime::network::transport::NativeNetworkHost, CliError> {
        let mut config =
            engine_runtime::network::transport::NativeTransportConfig::new(self.spec.bind);
        config.max_connections = self.spec.max_connections;
        engine_runtime::network::transport::NativeNetworkHost::bind(network, source, seed, config)
            .map_err(|message| CliError::new("network_error", message, json!({})))
    }
}

/// Validates and loads the host spec and ticket map for `engine network-serve --native-bind`.
pub fn prepare_native_host(
    bind: &str,
    tickets_path: &Path,
    web_root: &Path,
    max_connections: Option<usize>,
) -> Result<PreparedNativeCoopHost, CliError> {
    let mut spec = NativeCoopHostSpec::parse(bind, tickets_path.to_path_buf(), max_connections)?;
    spec.tickets_path = spec.canonicalize_outside_web(web_root)?;
    let tickets = spec.load_tickets()?;
    Ok(PreparedNativeCoopHost { spec, tickets })
}

/// Validated configuration for hosting a native UDP fast-action session (`--udp-bind`).
#[derive(Clone, PartialEq, Eq)]
pub struct NativeUdpHostSpec {
    pub bind: SocketAddr,
    pub tickets_path: PathBuf,
    pub max_peers: usize,
}

impl fmt::Debug for NativeUdpHostSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeUdpHostSpec")
            .field("bind", &self.bind)
            .field("tickets_path", &self.tickets_path)
            .field("max_peers", &self.max_peers)
            .finish()
    }
}

impl NativeUdpHostSpec {
    pub fn parse(
        bind: &str,
        tickets_path: PathBuf,
        max_peers: Option<usize>,
    ) -> Result<Self, CliError> {
        let bind = bind.parse::<SocketAddr>().map_err(|_| {
            CliError::new(
                "invalid_udp_host",
                "Native UDP --udp-bind must be a valid IP:PORT socket address (e.g. 127.0.0.1:7779 or 0.0.0.0:7779)",
                json!({ "bind": bind }),
            )
        })?;
        let spec = Self {
            bind,
            tickets_path,
            max_peers: max_peers.unwrap_or(MAX_PEERS),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), CliError> {
        if !(1..=MAX_CONNECTIONS_LIMIT).contains(&self.max_peers) {
            return Err(CliError::new(
                "invalid_udp_host",
                "Native UDP max_peers must be within 1..=64",
                json!({
                    "max_peers": self.max_peers,
                    "minimum": 1,
                    "maximum": MAX_CONNECTIONS_LIMIT,
                }),
            ));
        }
        if self.tickets_path.as_os_str().is_empty() {
            return Err(CliError::new(
                "invalid_udp_host",
                "Native UDP hosting requires a non-empty invitation ticket file path",
                json!({}),
            ));
        }
        Ok(())
    }

    /// Canonicalizes `tickets_path` and confirms it lives outside the static web root.
    pub fn canonicalize_outside_web(&self, web_root: &Path) -> Result<PathBuf, CliError> {
        let tickets_path = fs::canonicalize(&self.tickets_path)
            .map_err(|e| CliError::io(&self.tickets_path, e))?;
        if tickets_path.starts_with(web_root) {
            return Err(CliError::new(
                "network",
                "Invitation file must be outside the static web root",
                json!({ "tickets_path": self.tickets_path }),
            ));
        }
        Ok(tickets_path)
    }

    pub fn load_tickets(&self) -> Result<BTreeMap<String, String>, CliError> {
        load_tickets_map(&self.tickets_path)
    }

    pub fn redacted_summary(&self) -> Value {
        json!({
            "bind": self.bind.to_string(),
            "tickets_path": self.tickets_path,
            "max_peers": self.max_peers,
        })
    }
}

/// Validated UDP host state prepared for `engine network-serve --udp-bind`.
pub struct PreparedUdpHost {
    pub spec: NativeUdpHostSpec,
    tickets: BTreeMap<String, String>,
}

impl fmt::Debug for PreparedUdpHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let peers: Vec<&str> = self.tickets.keys().map(String::as_str).collect();
        f.debug_struct("PreparedUdpHost")
            .field("spec", &self.spec)
            .field("peers", &peers)
            .field("tickets", &"[REDACTED]")
            .finish()
    }
}

impl PreparedUdpHost {
    pub fn tickets(&self) -> &BTreeMap<String, String> {
        &self.tickets
    }

    pub fn peer_count(&self) -> usize {
        self.tickets.len()
    }

    /// Binds a live non-blocking `UdpNetworkHost` using this validated host spec.
    pub fn bind(
        &self,
        session_id: String,
    ) -> Result<engine_runtime::network::udp::UdpNetworkHost, CliError> {
        let mut config = engine_runtime::network::udp::UdpTransportConfig::new(self.spec.bind);
        config.max_peers = self.spec.max_peers;
        engine_runtime::network::udp::UdpNetworkHost::bind(session_id, self.tickets.clone(), config)
            .map_err(|message| CliError::new("network_error", message, json!({})))
    }
}

/// Validates and loads the host spec and ticket map for `engine network-serve --udp-bind`.
pub fn prepare_udp_host(
    bind: &str,
    tickets_path: &Path,
    web_root: &Path,
    max_peers: Option<usize>,
) -> Result<PreparedUdpHost, CliError> {
    let mut spec = NativeUdpHostSpec::parse(bind, tickets_path.to_path_buf(), max_peers)?;
    spec.tickets_path = spec.canonicalize_outside_web(web_root)?;
    let tickets = spec.load_tickets()?;
    Ok(PreparedUdpHost { spec, tickets })
}

/// Validated configuration for hosting an RFC 6455 WebSocket `ENGF` v1 session (`--ws-bind`).
#[derive(Clone, PartialEq, Eq)]
pub struct NativeWsHostSpec {
    pub bind: SocketAddr,
    pub tickets_path: PathBuf,
    pub max_peers: usize,
    pub max_frame_bytes: usize,
}

impl fmt::Debug for NativeWsHostSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeWsHostSpec")
            .field("bind", &self.bind)
            .field("tickets_path", &self.tickets_path)
            .field("max_peers", &self.max_peers)
            .field("max_frame_bytes", &self.max_frame_bytes)
            .finish()
    }
}

impl NativeWsHostSpec {
    pub fn parse(
        bind: &str,
        tickets_path: PathBuf,
        max_peers: Option<usize>,
        max_frame_bytes: Option<usize>,
    ) -> Result<Self, CliError> {
        let bind = bind.parse::<SocketAddr>().map_err(|_| {
            CliError::new(
                "invalid_ws_host",
                "WebSocket --ws-bind must be a valid IP:PORT socket address (e.g. 127.0.0.1:7781 or 0.0.0.0:7781)",
                json!({ "ws_bind": bind }),
            )
        })?;
        let spec = Self {
            bind,
            tickets_path,
            max_peers: max_peers.unwrap_or(MAX_PEERS),
            max_frame_bytes: max_frame_bytes
                .unwrap_or(engine_runtime::network::ws::DEFAULT_WS_MAX_FRAME_BYTES),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), CliError> {
        if !(1..=MAX_PEERS).contains(&self.max_peers) {
            return Err(CliError::new(
                "invalid_ws_host",
                format!("WebSocket max_peers must be within 1..={MAX_PEERS}"),
                json!({
                    "max_peers": self.max_peers,
                    "minimum": 1,
                    "maximum": MAX_PEERS,
                }),
            ));
        }
        let max_limit = engine_runtime::network::ws::MAX_WS_FRAME_BYTES_LIMIT;
        if !(1..=max_limit).contains(&self.max_frame_bytes) {
            return Err(CliError::new(
                "invalid_ws_host",
                format!("WebSocket max_frame_bytes must be within 1..={max_limit}"),
                json!({
                    "max_frame_bytes": self.max_frame_bytes,
                    "minimum": 1,
                    "maximum": max_limit,
                }),
            ));
        }
        if self.tickets_path.as_os_str().is_empty() {
            return Err(CliError::new(
                "invalid_ws_host",
                "WebSocket hosting requires a non-empty invitation ticket file path",
                json!({}),
            ));
        }
        Ok(())
    }

    /// Canonicalizes `tickets_path` and confirms it lives outside the static web root.
    pub fn canonicalize_outside_web(&self, web_root: &Path) -> Result<PathBuf, CliError> {
        let tickets_path = fs::canonicalize(&self.tickets_path)
            .map_err(|e| CliError::io(&self.tickets_path, e))?;
        if tickets_path.starts_with(web_root) {
            return Err(CliError::new(
                "network",
                "Invitation file must be outside the static web root",
                json!({ "tickets_path": self.tickets_path }),
            ));
        }
        Ok(tickets_path)
    }

    pub fn load_tickets(&self) -> Result<BTreeMap<String, String>, CliError> {
        load_tickets_map(&self.tickets_path)
    }

    pub fn redacted_summary(&self) -> Value {
        json!({
            "ws_bind": self.bind.to_string(),
            "tickets_path": self.tickets_path,
            "max_peers": self.max_peers,
            "max_frame_bytes": self.max_frame_bytes,
        })
    }
}

/// Validated WebSocket `ENGF` v1 host state prepared for `kiln network-serve --ws-bind`.
pub struct PreparedWsHost {
    pub spec: NativeWsHostSpec,
    tickets: BTreeMap<String, String>,
}

impl fmt::Debug for PreparedWsHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let peers: Vec<&str> = self.tickets.keys().map(String::as_str).collect();
        f.debug_struct("PreparedWsHost")
            .field("spec", &self.spec)
            .field("peers", &peers)
            .field("tickets", &"[REDACTED]")
            .finish()
    }
}

impl PreparedWsHost {
    pub fn tickets(&self) -> &BTreeMap<String, String> {
        &self.tickets
    }

    pub fn peer_count(&self) -> usize {
        self.tickets.len()
    }

    /// Binds a live non-blocking [`engine_runtime::network::WsNetworkServer`].
    pub fn bind(&self) -> Result<engine_runtime::network::WsNetworkServer, CliError> {
        let mut config = engine_runtime::network::WsServerConfig::new(self.spec.bind);
        config.max_peers = self.spec.max_peers;
        config.max_frame_bytes = self.spec.max_frame_bytes;
        engine_runtime::network::WsNetworkServer::bind(config)
            .map_err(|message| CliError::new("network_error", message, json!({})))
    }

    /// Structured readiness metadata for `kiln network-serve --ws-bind` (zero secret leaks).
    pub fn readiness_metadata(&self, local_addr: SocketAddr) -> Value {
        json!({
            "transport": "websocket",
            "ws_bind": local_addr.to_string(),
            "addr": local_addr.to_string(),
            "url": format!("ws://{local_addr}"),
            "max_peers": self.spec.max_peers,
            "max_frame_bytes": self.spec.max_frame_bytes,
            "peer_slots": self.tickets.len(),
        })
    }
}

/// Validates and loads the host spec and ticket map for `kiln network-serve --ws-bind`.
pub fn prepare_ws_host(
    bind: &str,
    tickets_path: &Path,
    web_root: &Path,
    max_peers: Option<usize>,
    max_frame_bytes: Option<usize>,
) -> Result<PreparedWsHost, CliError> {
    let mut spec =
        NativeWsHostSpec::parse(bind, tickets_path.to_path_buf(), max_peers, max_frame_bytes)?;
    spec.tickets_path = spec.canonicalize_outside_web(web_root)?;
    let tickets = spec.load_tickets()?;
    Ok(PreparedWsHost { spec, tickets })
}

/// Validated configuration for hosting or joining a room-code WAN co-op relay
/// (`--relay <IP:PORT> --room <CODE>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeRelaySpec {
    pub relay: SocketAddr,
    pub room_code: String,
}

impl NativeRelaySpec {
    pub fn parse(relay: &str, room_code: &str) -> Result<Self, CliError> {
        let relay = relay.parse::<SocketAddr>().map_err(|_| {
            CliError::new(
                "invalid_coop_relay",
                "Co-op --relay must be a valid IP:PORT socket address (e.g. 127.0.0.1:7780)",
                json!({ "relay": relay }),
            )
        })?;
        let spec = Self {
            relay,
            room_code: room_code.to_owned(),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), CliError> {
        if self.relay.port() == 0 {
            return Err(CliError::new(
                "invalid_coop_relay",
                "Co-op --relay requires a nonzero server port",
                json!({ "relay": self.relay.to_string() }),
            ));
        }
        if self.relay.ip().is_unspecified() {
            return Err(CliError::new(
                "invalid_coop_relay",
                "Co-op --relay requires a concrete host address, not an unspecified wildcard address",
                json!({ "relay": self.relay.to_string() }),
            ));
        }
        validate_room_code(&self.room_code)?;
        Ok(())
    }

    pub fn redacted_summary(&self) -> Value {
        json!({
            "relay": self.relay.to_string(),
            "room_code": self.room_code,
        })
    }
}

/// Returns `true` when `code` is 4..=16 uppercase ASCII `[A-Z0-9-]` starting and
/// ending with an alphanumeric character.
pub fn valid_room_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if !(MIN_ROOM_CODE_LEN..=MAX_ROOM_CODE_LEN).contains(&bytes.len()) {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    is_alnum(bytes[0])
        && is_alnum(bytes[bytes.len() - 1])
        && bytes.iter().all(|&b| is_alnum(b) || b == b'-')
}

pub fn validate_room_code(code: &str) -> Result<(), CliError> {
    if !valid_room_code(code) {
        return Err(CliError::new(
            "invalid_coop_room",
            "Co-op room code must be 4..=16 uppercase ASCII [A-Z0-9-] starting and ending with an alphanumeric character",
            json!({
                "length": code.len(),
                "minimum": MIN_ROOM_CODE_LEN,
                "maximum": MAX_ROOM_CODE_LEN,
            }),
        ));
    }
    Ok(())
}

/// Validates paired `--relay <IP:PORT>` and `--room <CODE>` flags.
///
/// Returns `Ok(None)` when neither flag is provided, and rejects partial flag pairs.
pub fn validate_relay_flags(
    relay: Option<&str>,
    room: Option<&str>,
) -> Result<Option<NativeRelaySpec>, CliError> {
    match (relay, room) {
        (None, None) => Ok(None),
        (Some(relay), Some(room)) => Ok(Some(NativeRelaySpec::parse(relay, room)?)),
        _ => Err(CliError::new(
            "invalid_coop_relay",
            "Relay co-op requires both --relay <IP:PORT> and --room <CODE> together",
            json!({
                "has_relay": relay.is_some(),
                "has_room": room.is_some(),
            }),
        )),
    }
}

/// Validates `--coop-*` flags passed to `engine play`.
///
/// Returns `Ok(None)` if no co-op flags are present. Rejects partial flag combinations
/// before any build, export, or native launch begins.
pub fn validate_play_coop_flags(
    join: Option<&str>,
    peer: Option<&str>,
    ticket_file: Option<&Path>,
    lead: Option<u8>,
) -> Result<Option<NativeCoopJoinSpec>, CliError> {
    if join.is_none() && peer.is_none() && ticket_file.is_none() && lead.is_none() {
        return Ok(None);
    }
    let (Some(join), Some(peer), Some(ticket_file)) = (join, peer, ticket_file) else {
        return Err(CliError::new(
            "invalid_play_options",
            "Native co-op play requires --coop-join, --coop-peer, and --coop-ticket-file together",
            json!({
                "has_coop_join": join.is_some(),
                "has_coop_peer": peer.is_some(),
                "has_coop_ticket_file": ticket_file.is_some(),
                "has_coop_lead": lead.is_some(),
            }),
        ));
    };
    let spec = NativeCoopJoinSpec::parse(join, peer.to_owned(), ticket_file.to_path_buf(), lead)?;
    Ok(Some(spec))
}

/// Target endpoint for joining a native UDP + rollback co-op session via `engine play`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeUdpPlayEndpoint {
    Direct(SocketAddr),
    Relay(NativeRelaySpec),
}

/// Validated configuration for joining a native UDP + rollback session via `engine play`.
#[derive(Clone, PartialEq, Eq)]
pub struct NativeUdpJoinSpec {
    pub endpoint: NativeUdpPlayEndpoint,
    pub peer: String,
    pub ticket_file: PathBuf,
    pub rollback_window: usize,
}

impl fmt::Debug for NativeUdpJoinSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeUdpJoinSpec")
            .field("endpoint", &self.endpoint)
            .field("peer", &self.peer)
            .field("ticket_file", &self.ticket_file)
            .field("rollback_window", &self.rollback_window)
            .finish()
    }
}

impl NativeUdpJoinSpec {
    pub fn parse_direct(
        addr: &str,
        peer: String,
        ticket_file: PathBuf,
        rollback_window: Option<usize>,
    ) -> Result<Self, CliError> {
        let addr = addr.parse::<SocketAddr>().map_err(|_| {
            CliError::new(
                "invalid_udp_addr",
                "Native UDP --udp-join must be a valid IP:PORT socket address (e.g. 127.0.0.1:7779)",
                json!({ "addr": addr }),
            )
        })?;
        let spec = Self {
            endpoint: NativeUdpPlayEndpoint::Direct(addr),
            peer,
            ticket_file,
            rollback_window: rollback_window.unwrap_or(DEFAULT_ROLLBACK_WINDOW),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn parse_relay(
        relay: &str,
        room_code: &str,
        peer: String,
        ticket_file: PathBuf,
        rollback_window: Option<usize>,
    ) -> Result<Self, CliError> {
        let relay_spec = NativeRelaySpec::parse(relay, room_code)?;
        let spec = Self {
            endpoint: NativeUdpPlayEndpoint::Relay(relay_spec),
            peer,
            ticket_file,
            rollback_window: rollback_window.unwrap_or(DEFAULT_ROLLBACK_WINDOW),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), CliError> {
        match &self.endpoint {
            NativeUdpPlayEndpoint::Direct(addr) => {
                if addr.port() == 0 {
                    return Err(CliError::new(
                        "invalid_udp_addr",
                        "Native UDP --udp-join requires a nonzero server port",
                        json!({ "addr": addr.to_string() }),
                    ));
                }
                if addr.ip().is_unspecified() {
                    return Err(CliError::new(
                        "invalid_udp_addr",
                        "Native UDP --udp-join requires a concrete host address, not an unspecified wildcard address",
                        json!({ "addr": addr.to_string() }),
                    ));
                }
            }
            NativeUdpPlayEndpoint::Relay(relay_spec) => relay_spec.validate()?,
        }
        validate_peer_id(&self.peer)?;
        validate_rollback_window(self.rollback_window)?;
        if self.ticket_file.as_os_str().is_empty() {
            return Err(CliError::new(
                "invalid_coop_ticket_file",
                "Native UDP co-op --coop-ticket-file requires a non-empty file path",
                json!({}),
            ));
        }
        Ok(())
    }

    /// Loads and validates this peer's ticket without exposing secret bytes.
    pub fn load_ticket(&self) -> Result<RedactedTicket, CliError> {
        let ticket = load_peer_ticket(&self.ticket_file, &self.peer)?;
        RedactedTicket::new(ticket)
    }

    /// Command-line arguments forwarded to the native desktop player binary.
    /// Passes `--coop-ticket-file` (never raw secret bytes on argv).
    pub fn player_args(&self) -> Vec<OsString> {
        let mut args = match &self.endpoint {
            NativeUdpPlayEndpoint::Direct(addr) => {
                vec![
                    OsString::from("--udp-join"),
                    OsString::from(addr.to_string()),
                ]
            }
            NativeUdpPlayEndpoint::Relay(spec) => vec![
                OsString::from("--udp-relay"),
                OsString::from(spec.relay.to_string()),
                OsString::from("--room"),
                OsString::from(&spec.room_code),
            ],
        };
        args.extend([
            OsString::from("--coop-peer"),
            OsString::from(&self.peer),
            OsString::from("--coop-ticket-file"),
            self.ticket_file.as_os_str().to_os_string(),
            OsString::from("--rollback-window"),
            OsString::from(self.rollback_window.to_string()),
        ]);
        args
    }

    pub fn redacted_summary(&self) -> Value {
        match &self.endpoint {
            NativeUdpPlayEndpoint::Direct(addr) => json!({
                "transport": "udp",
                "addr": addr.to_string(),
                "peer": self.peer,
                "ticket_file": self.ticket_file,
                "rollback_window": self.rollback_window,
            }),
            NativeUdpPlayEndpoint::Relay(spec) => json!({
                "transport": "udp_relay",
                "relay": spec.relay.to_string(),
                "room_code": spec.room_code,
                "peer": self.peer,
                "ticket_file": self.ticket_file,
                "rollback_window": self.rollback_window,
            }),
        }
    }
}

pub fn validate_rollback_window(window: usize) -> Result<usize, CliError> {
    if !(MIN_ROLLBACK_WINDOW..=MAX_ROLLBACK_WINDOW).contains(&window) {
        return Err(CliError::new(
            "invalid_rollback_window",
            "Native UDP --rollback-window must be within 1..=30 ticks",
            json!({
                "rollback_window": window,
                "minimum": MIN_ROLLBACK_WINDOW,
                "maximum": MAX_ROLLBACK_WINDOW,
            }),
        ));
    }
    Ok(window)
}

/// Validates `--udp-join` / `--udp-relay` / `--room` / `--rollback-window` flags
/// passed to `engine play`.
pub fn validate_play_udp_flags(
    udp_join: Option<&str>,
    udp_relay: Option<&str>,
    room: Option<&str>,
    peer: Option<&str>,
    ticket_file: Option<&Path>,
    rollback_window: Option<usize>,
) -> Result<Option<NativeUdpJoinSpec>, CliError> {
    if udp_join.is_none() && udp_relay.is_none() && room.is_none() && rollback_window.is_none() {
        return Ok(None);
    }
    if udp_join.is_some() && (udp_relay.is_some() || room.is_some()) {
        return Err(CliError::new(
            "invalid_play_options",
            "--udp-join cannot be combined with --udp-relay or --room",
            json!({
                "has_udp_join": true,
                "has_udp_relay": udp_relay.is_some(),
                "has_room": room.is_some(),
            }),
        ));
    }
    if udp_join.is_none() && (udp_relay.is_some() ^ room.is_some()) {
        return Err(CliError::new(
            "invalid_coop_relay",
            "UDP relay play requires both --udp-relay <IP:PORT> and --room <CODE> together",
            json!({
                "has_udp_relay": udp_relay.is_some(),
                "has_room": room.is_some(),
            }),
        ));
    }
    if udp_join.is_none() && udp_relay.is_none() {
        return Err(CliError::new(
            "invalid_play_options",
            "--rollback-window requires --udp-join <IP:PORT> or --udp-relay <IP:PORT> --room <CODE>",
            json!({ "has_rollback_window": true }),
        ));
    }
    let (Some(peer), Some(ticket_file)) = (peer, ticket_file) else {
        return Err(CliError::new(
            "invalid_play_options",
            "Native UDP co-op play requires --coop-peer and --coop-ticket-file together",
            json!({
                "has_coop_peer": peer.is_some(),
                "has_coop_ticket_file": ticket_file.is_some(),
            }),
        ));
    };
    let spec = if let Some(addr) = udp_join {
        NativeUdpJoinSpec::parse_direct(
            addr,
            peer.to_owned(),
            ticket_file.to_path_buf(),
            rollback_window,
        )?
    } else {
        NativeUdpJoinSpec::parse_relay(
            udp_relay.expect("checked above"),
            room.expect("checked above"),
            peer.to_owned(),
            ticket_file.to_path_buf(),
            rollback_window,
        )?
    };
    Ok(Some(spec))
}

pub fn validate_peer_id(peer: &str) -> Result<(), CliError> {
    if !valid_peer(peer) {
        return Err(CliError::new(
            "invalid_coop_peer",
            "Co-op peer name must be 1..=32 ASCII alphanumeric, '_' or '-' characters",
            json!({ "length": peer.len(), "maximum": MAX_PEER_LEN }),
        ));
    }
    Ok(())
}

pub fn validate_ticket(ticket: &str) -> Result<(), CliError> {
    if !(MIN_TICKET_BYTES..=MAX_TICKET_BYTES).contains(&ticket.len())
        || !ticket.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(CliError::new(
            "invalid_coop_ticket",
            "Invitation ticket must be 32..=256 printable ASCII bytes without whitespace or control characters",
            json!({
                "length": ticket.len(),
                "minimum": MIN_TICKET_BYTES,
                "maximum": MAX_TICKET_BYTES,
            }),
        ));
    }
    Ok(())
}

pub fn validate_lead(lead: u8) -> Result<u8, CliError> {
    if !(MIN_COOP_LEAD..=MAX_COOP_LEAD).contains(&lead) {
        return Err(CliError::new(
            "invalid_coop_lead",
            "Native co-op --coop-lead must be within 1..=7 ticks",
            json!({
                "lead": lead,
                "minimum": MIN_COOP_LEAD,
                "maximum": MAX_COOP_LEAD,
            }),
        ));
    }
    Ok(lead)
}

pub fn validate_max_connections(max_connections: usize) -> Result<usize, CliError> {
    if !(1..=MAX_CONNECTIONS_LIMIT).contains(&max_connections) {
        return Err(CliError::new(
            "invalid_coop_host",
            "Native co-op max_connections must be within 1..=64",
            json!({
                "max_connections": max_connections,
                "minimum": 1,
                "maximum": MAX_CONNECTIONS_LIMIT,
            }),
        ));
    }
    Ok(max_connections)
}

/// Loads a JSON peer-to-ticket invitation map (`{"peer": "<ticket>"}`) from disk,
/// enforcing the 64 KiB file bound, peer count/name rules, distinctness, and ticket syntax
/// without ever echoing secret values on failure.
pub fn load_tickets_map(path: &Path) -> Result<BTreeMap<String, String>, CliError> {
    let raw = read_ticket_file_utf8(path)?;
    let map = parse_ticket_json_map(path, &raw)?;
    if map.is_empty() || map.len() > MAX_PEERS {
        return Err(CliError::new(
            "invalid_coop_ticket_file",
            "Invitation file must contain between 1 and 8 peer tickets",
            json!({ "path": path, "peers": map.len(), "maximum": MAX_PEERS }),
        ));
    }
    let mut distinct = BTreeSet::new();
    for (peer, ticket) in &map {
        validate_peer_id(peer)?;
        validate_ticket(ticket)?;
        if !distinct.insert(ticket.as_str()) {
            return Err(CliError::new(
                "invalid_coop_ticket",
                "Invitation file must assign a distinct ticket to every peer",
                json!({ "path": path, "peer": peer }),
            ));
        }
    }
    Ok(map)
}

/// Loads a single peer's invitation ticket from either:
/// - a JSON peer-to-ticket object (`{"alice": "<ticket>", "bob": "<ticket>"}`), or
/// - a raw single-ticket file containing one 32..=256 byte printable ASCII ticket
///   (optional trailing `\r`/`\n` stripped).
///
/// Enforces the 64 KiB file bound and never echoes ticket bytes into error messages.
pub fn load_peer_ticket(path: &Path, peer: &str) -> Result<String, CliError> {
    validate_peer_id(peer)?;
    let raw = read_ticket_file_utf8(path)?;
    if raw.trim_start().starts_with('{') {
        let map = parse_ticket_json_map(path, &raw)?;
        let ticket = map.get(peer).ok_or_else(|| {
            CliError::new(
                "coop_ticket_missing_peer",
                "Invitation file does not contain a ticket for the requested peer",
                json!({ "path": path, "peer": peer }),
            )
        })?;
        validate_ticket(ticket)?;
        return Ok(ticket.clone());
    }
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    validate_ticket(trimmed)?;
    Ok(trimmed.to_owned())
}

fn read_ticket_file_utf8(path: &Path) -> Result<String, CliError> {
    let bytes = read_bounded(path, MAX_TICKET_FILE_BYTES as u64)?;
    String::from_utf8(bytes).map_err(|_| {
        CliError::new(
            "invalid_coop_ticket_file",
            "Invitation ticket file must be valid UTF-8",
            json!({ "path": path }),
        )
    })
}

fn parse_ticket_json_map(path: &Path, raw: &str) -> Result<BTreeMap<String, String>, CliError> {
    // Sanitize all parse failures so raw ticket fragments never appear in error strings.
    let value = engine_model::parse_unique_json(raw, MAX_TICKET_FILE_BYTES).map_err(|_| {
        CliError::new(
            "invalid_coop_ticket_file",
            "Invitation ticket file is not a valid unique-key JSON document",
            json!({ "path": path }),
        )
    })?;
    serde_json::from_value::<BTreeMap<String, String>>(value).map_err(|_| {
        CliError::new(
            "invalid_coop_ticket_file",
            "Invitation ticket file must be a JSON object mapping peer names to string tickets",
            json!({ "path": path }),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;

    fn sample_ticket(tag: &str) -> String {
        format!("secret_coop_ticket_{tag}_0123456789abcdef0123456789")
    }

    #[test]
    fn load_peer_ticket_supports_json_map_and_raw_ticket_files() {
        let dir = tempfile::tempdir().unwrap();
        let alice = sample_ticket("alice");
        let bob = sample_ticket("bob");

        let json_path = dir.path().join("tickets.json");
        fs::write(
            &json_path,
            serde_json::to_string(&json!({ "alice": alice, "bob": bob })).unwrap(),
        )
        .unwrap();
        assert_eq!(load_peer_ticket(&json_path, "alice").unwrap(), alice);
        assert_eq!(load_peer_ticket(&json_path, "bob").unwrap(), bob);

        let raw_lf = dir.path().join("alice.ticket");
        fs::write(&raw_lf, format!("{alice}\n")).unwrap();
        assert_eq!(load_peer_ticket(&raw_lf, "alice").unwrap(), alice);

        let raw_crlf = dir.path().join("bob.ticket");
        fs::write(&raw_crlf, format!("{bob}\r\n")).unwrap();
        assert_eq!(load_peer_ticket(&raw_crlf, "bob").unwrap(), bob);
    }

    #[test]
    fn load_peer_ticket_rejects_bad_inputs_and_never_leaks_secret_values() {
        let dir = tempfile::tempdir().unwrap();
        let leaked_marker = "TOPSECRET_DO_NOT_LEAK_998877665544332211";

        // Missing peer in JSON map.
        let json_path = dir.path().join("tickets.json");
        fs::write(
            &json_path,
            serde_json::to_string(&json!({ "alice": leaked_marker })).unwrap(),
        )
        .unwrap();
        let err = load_peer_ticket(&json_path, "charlie").unwrap_err();
        assert_eq!(err.code, "coop_ticket_missing_peer");
        assert!(!format!("{err:?}").contains(leaked_marker));

        // Short ticket (< 32 bytes).
        let short_secret = "SHORT_SECRET_VALUE";
        let short_path = dir.path().join("short.ticket");
        fs::write(&short_path, format!("{short_secret}\n")).unwrap();
        let err = load_peer_ticket(&short_path, "alice").unwrap_err();
        assert_eq!(err.code, "invalid_coop_ticket");
        assert!(!format!("{err:?}").contains(short_secret));

        // Too long ticket (> 256 bytes).
        let long_secret = "X".repeat(257);
        let long_path = dir.path().join("long.ticket");
        fs::write(&long_path, &long_secret).unwrap();
        let err = load_peer_ticket(&long_path, "alice").unwrap_err();
        assert_eq!(err.code, "invalid_coop_ticket");
        assert!(!format!("{err:?}").contains(&long_secret));

        // Ticket with whitespace / control character.
        let space_secret = format!("{leaked_marker} trailing");
        let space_path = dir.path().join("space.ticket");
        fs::write(&space_path, &space_secret).unwrap();
        let err = load_peer_ticket(&space_path, "alice").unwrap_err();
        assert_eq!(err.code, "invalid_coop_ticket");
        assert!(!format!("{err:?}").contains(leaked_marker));

        // Malformed JSON containing secret must not echo secret in error.
        let bad_json_path = dir.path().join("broken.json");
        fs::write(&bad_json_path, format!("{{\"alice\": \"{leaked_marker}\"")).unwrap();
        let err = load_peer_ticket(&bad_json_path, "alice").unwrap_err();
        assert_eq!(err.code, "invalid_coop_ticket_file");
        assert!(!format!("{err:?}").contains(leaked_marker));

        // Non-string JSON value containing secret must not echo secret.
        let wrong_type_path = dir.path().join("wrong_type.json");
        fs::write(
            &wrong_type_path,
            format!("{{\"alice\": [\"{leaked_marker}\"]}}"),
        )
        .unwrap();
        let err = load_peer_ticket(&wrong_type_path, "alice").unwrap_err();
        assert_eq!(err.code, "invalid_coop_ticket_file");
        assert!(!format!("{err:?}").contains(leaked_marker));

        // Oversized ticket file (> 64 KiB).
        let oversized_path = dir.path().join("oversized.ticket");
        fs::write(&oversized_path, vec![b'a'; MAX_TICKET_FILE_BYTES + 1]).unwrap();
        let err = load_peer_ticket(&oversized_path, "alice").unwrap_err();
        assert_eq!(err.code, "size_limit");
    }

    #[test]
    fn redacted_ticket_and_prepared_host_never_expose_secrets_in_debug_or_display() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        let web = fs::canonicalize(&web).unwrap();

        let secret = sample_ticket("host_redaction");
        let tickets_path = dir.path().join("tickets.json");
        fs::write(
            &tickets_path,
            serde_json::to_string(&json!({ "p1": secret })).unwrap(),
        )
        .unwrap();

        let redacted = RedactedTicket::new(secret.clone()).unwrap();
        assert_eq!(redacted.as_str(), secret);
        assert!(!format!("{redacted:?}").contains(&secret));
        assert!(!format!("{redacted}").contains(&secret));
        assert!(format!("{redacted:?}").contains("[REDACTED]"));

        let prepared = prepare_native_host("127.0.0.1:0", &tickets_path, &web, None).unwrap();
        let debug_str = format!("{prepared:?}");
        assert!(!debug_str.contains(&secret));
        assert!(debug_str.contains("[REDACTED]"));
        let summary_str = prepared.spec.redacted_summary().to_string();
        assert!(!summary_str.contains(&secret));
        assert_eq!(prepared.peer_count(), 1);
    }

    #[test]
    fn host_and_join_specs_validate_addresses_peers_leads_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let tickets = dir.path().join("tickets.json");

        // Host accepts loopback and LAN addresses, including ephemeral port 0.
        let host_loopback =
            NativeCoopHostSpec::parse("127.0.0.1:0", tickets.clone(), None).unwrap();
        assert_eq!(host_loopback.max_connections, DEFAULT_MAX_CONNECTIONS);
        let host_lan =
            NativeCoopHostSpec::parse("192.168.1.42:7777", tickets.clone(), Some(8)).unwrap();
        assert_eq!(host_lan.bind.port(), 7777);
        assert_eq!(host_lan.max_connections, 8);
        let host_v6 = NativeCoopHostSpec::parse("[::1]:7778", tickets.clone(), Some(64)).unwrap();
        assert_eq!(host_v6.bind.port(), 7778);

        assert_eq!(
            NativeCoopHostSpec::parse("not-an-addr", tickets.clone(), None)
                .unwrap_err()
                .code,
            "invalid_coop_host"
        );
        assert_eq!(
            NativeCoopHostSpec::parse("127.0.0.1:7777", tickets.clone(), Some(0))
                .unwrap_err()
                .code,
            "invalid_coop_host"
        );
        assert_eq!(
            NativeCoopHostSpec::parse("127.0.0.1:7777", tickets.clone(), Some(65))
                .unwrap_err()
                .code,
            "invalid_coop_host"
        );

        // Join accepts loopback and LAN concrete IP:PORT, defaults lead to 2, accepts lead 1..=7.
        let join =
            NativeCoopJoinSpec::parse("127.0.0.1:7777", "player_1-a".into(), tickets.clone(), None)
                .unwrap();
        assert_eq!(join.lead, DEFAULT_COOP_LEAD);
        let join_lan =
            NativeCoopJoinSpec::parse("10.0.0.5:9001", "p2".into(), tickets.clone(), Some(7))
                .unwrap();
        assert_eq!(join_lan.lead, 7);

        // Player args pass file path, never ticket secret.
        let args = join.player_args();
        assert_eq!(args[0], "--coop-join");
        assert_eq!(args[1], "127.0.0.1:7777");
        assert_eq!(args[2], "--coop-peer");
        assert_eq!(args[3], "player_1-a");
        assert_eq!(args[4], "--coop-ticket-file");
        assert_eq!(args[5], tickets.as_os_str());
        assert_eq!(args[6], "--coop-lead");
        assert_eq!(args[7], "2");

        // Reject port 0 and unspecified wildcard IP on client join.
        assert_eq!(
            NativeCoopJoinSpec::parse("127.0.0.1:0", "p1".into(), tickets.clone(), None)
                .unwrap_err()
                .code,
            "invalid_coop_addr"
        );
        assert_eq!(
            NativeCoopJoinSpec::parse("0.0.0.0:7777", "p1".into(), tickets.clone(), None)
                .unwrap_err()
                .code,
            "invalid_coop_addr"
        );
        // Reject bad peers and out-of-range leads.
        for bad_peer in ["", "bad peer", "bad.peer", "peer\n1", &"a".repeat(33)] {
            assert_eq!(
                NativeCoopJoinSpec::parse("127.0.0.1:7777", bad_peer.into(), tickets.clone(), None)
                    .unwrap_err()
                    .code,
                "invalid_coop_peer"
            );
        }
        for bad_lead in [0u8, 8u8, 255u8] {
            assert_eq!(
                NativeCoopJoinSpec::parse(
                    "127.0.0.1:7777",
                    "p1".into(),
                    tickets.clone(),
                    Some(bad_lead)
                )
                .unwrap_err()
                .code,
                "invalid_coop_lead"
            );
        }
    }

    #[test]
    fn cli_parses_and_validates_play_coop_and_network_serve_native_bind_flags() {
        let dir = tempfile::tempdir().unwrap();
        let ticket_file = dir.path().join("p1.ticket");
        fs::write(&ticket_file, format!("{}\n", sample_ticket("cli_test"))).unwrap();

        // `engine play` co-op flags parse cleanly.
        let cli = Cli::try_parse_from([
            "engine",
            "play",
            "--coop-join",
            "127.0.0.1:7777",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_file.to_str().unwrap(),
            "--coop-lead",
            "3",
        ])
        .unwrap();
        let Command::Play(opts) = cli.command else {
            panic!("expected Play command");
        };
        assert_eq!(opts.coop_join.as_deref(), Some("127.0.0.1:7777"));
        assert_eq!(opts.coop_peer.as_deref(), Some("alice"));
        assert_eq!(
            opts.coop_ticket_file.as_deref(),
            Some(ticket_file.as_path())
        );
        assert_eq!(opts.coop_lead, Some(3));

        // Partial co-op flags reject before any export/build.
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for flags in [
            vec!["--coop-join", "127.0.0.1:7777"],
            vec!["--coop-peer", "alice"],
            vec!["--coop-lead", "2"],
            vec![
                "--target",
                "web",
                "--coop-join",
                "127.0.0.1:7777",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_file.to_str().unwrap(),
            ],
        ] {
            let mut args = vec![
                "engine",
                "play",
                "--project",
                sdk.to_str().unwrap(),
                "--scene",
                "examples/physics.scene.json",
            ];
            args.extend(flags);
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(
                crate::execute(cli).unwrap_err().code,
                "invalid_play_options"
            );
        }

        // Invalid lead on `engine play` rejects before platform availability check.
        let cli = Cli::try_parse_from([
            "engine",
            "play",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
            "--coop-join",
            "127.0.0.1:7777",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_file.to_str().unwrap(),
            "--coop-lead",
            "9",
        ])
        .unwrap();
        assert_eq!(crate::execute(cli).unwrap_err().code, "invalid_coop_lead");

        // `engine network-serve --native-bind` parses cleanly and rejects invalid addresses early.
        let cli = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_file.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
        ])
        .unwrap();
        let Command::NetworkServe { native_bind, .. } = cli.command else {
            panic!("expected NetworkServe command");
        };
        assert_eq!(native_bind.as_deref(), Some("127.0.0.1:7777"));

        let bad_serve = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_file.to_str().unwrap(),
            "--native-bind",
            "invalid-socket-addr",
        ])
        .unwrap();
        assert_eq!(
            crate::execute(bad_serve).unwrap_err().code,
            "invalid_coop_host"
        );
    }

    #[test]
    fn load_tickets_map_rejects_duplicates_and_tickets_inside_web_root() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        let web_canon = fs::canonicalize(&web).unwrap();

        let dup_ticket = sample_ticket("duplicate_secret");
        let dup_path = dir.path().join("dup.json");
        fs::write(
            &dup_path,
            serde_json::to_string(&json!({ "p1": dup_ticket, "p2": dup_ticket })).unwrap(),
        )
        .unwrap();
        let err = load_tickets_map(&dup_path).unwrap_err();
        assert_eq!(err.code, "invalid_coop_ticket");
        assert!(!format!("{err:?}").contains(&dup_ticket));

        let web_ticket_path = web.join("tickets.json");
        fs::write(
            &web_ticket_path,
            serde_json::to_string(&json!({ "p1": sample_ticket("inside_web") })).unwrap(),
        )
        .unwrap();
        let err =
            prepare_native_host("127.0.0.1:0", &web_ticket_path, &web_canon, None).unwrap_err();
        assert_eq!(err.code, "network");
    }

    #[test]
    fn relay_spec_and_room_code_validation_enforce_bounds_and_paired_flags() {
        for ok in ["ABCD", "COOP-1234", "A1-B2-C3-D4-E5-F", "9999"] {
            assert!(valid_room_code(ok), "expected valid room code: {ok}");
            validate_room_code(ok).unwrap();
        }
        for bad in [
            "",
            "ABC",
            "12345678901234567",
            "abcd",
            "-ABCD",
            "ABCD-",
            "AB_CD",
            "AB CD",
        ] {
            assert!(!valid_room_code(bad), "expected invalid room code: {bad}");
            assert_eq!(
                validate_room_code(bad).unwrap_err().code,
                "invalid_coop_room"
            );
        }

        let spec = NativeRelaySpec::parse("127.0.0.1:7780", "COOP-42").unwrap();
        assert_eq!(spec.relay.port(), 7780);
        assert_eq!(spec.room_code, "COOP-42");
        assert_eq!(
            spec.redacted_summary(),
            json!({ "relay": "127.0.0.1:7780", "room_code": "COOP-42" })
        );

        let v6 = NativeRelaySpec::parse("[::1]:7780", "ROOM-99").unwrap();
        assert_eq!(v6.room_code, "ROOM-99");

        for bad_addr in ["not-an-addr", "127.0.0.1:0", "0.0.0.0:7780"] {
            assert_eq!(
                NativeRelaySpec::parse(bad_addr, "COOP-42")
                    .unwrap_err()
                    .code,
                "invalid_coop_relay"
            );
        }

        assert!(validate_relay_flags(None, None).unwrap().is_none());
        assert_eq!(
            validate_relay_flags(Some("127.0.0.1:7780"), Some("COOP-42"))
                .unwrap()
                .unwrap(),
            spec
        );
        assert_eq!(
            validate_relay_flags(Some("127.0.0.1:7780"), None)
                .unwrap_err()
                .code,
            "invalid_coop_relay"
        );
        assert_eq!(
            validate_relay_flags(None, Some("COOP-42"))
                .unwrap_err()
                .code,
            "invalid_coop_relay"
        );
    }

    #[test]
    fn udp_host_spec_redacts_secrets_binds_live_socket_and_parses_cli_flag() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        let web_canon = fs::canonicalize(&web).unwrap();
        let secret = sample_ticket("udp_alice");
        let ticket_path = dir.path().join("udp_tickets.json");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "alice": secret })).unwrap(),
        )
        .unwrap();

        let prepared = prepare_udp_host("127.0.0.1:0", &ticket_path, &web_canon, None).unwrap();
        assert_eq!(prepared.peer_count(), 1);
        let debug_str = format!("{prepared:?}");
        assert!(debug_str.contains("[REDACTED]"));
        assert!(!debug_str.contains(&secret));
        let host = prepared.bind("cli-udp-session".into()).unwrap();
        assert_ne!(host.local_addr().port(), 0);

        // CLI flag parsing for --udp-bind preserves --native-bind compatibility.
        let cli = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--udp-bind",
            "127.0.0.1:7779",
        ])
        .unwrap();
        let Command::NetworkServe {
            native_bind,
            udp_bind,
            ..
        } = cli.command
        else {
            panic!("expected NetworkServe command");
        };
        assert!(native_bind.is_none());
        assert_eq!(udp_bind.as_deref(), Some("127.0.0.1:7779"));

        let bad_udp = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--udp-bind",
            "not-a-udp-addr",
        ])
        .unwrap();
        assert_eq!(
            crate::execute(bad_udp).unwrap_err().code,
            "invalid_udp_host"
        );

        let both = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
            "--udp-bind",
            "127.0.0.1:7779",
        ])
        .unwrap();
        assert_eq!(crate::execute(both).unwrap_err().code, "network");
    }

    #[test]
    fn ws_host_spec_validates_redacts_secrets_and_emits_readiness_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        let web_canon = fs::canonicalize(&web).unwrap();
        let secret = sample_ticket("ws_alice");
        let ticket_path = dir.path().join("ws_tickets.json");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "alice": secret })).unwrap(),
        )
        .unwrap();

        // Reject invalid addresses and out-of-range limits.
        assert_eq!(
            NativeWsHostSpec::parse("not-a-ws-addr", ticket_path.clone(), None, None)
                .unwrap_err()
                .code,
            "invalid_ws_host"
        );
        assert_eq!(
            NativeWsHostSpec::parse("127.0.0.1:7781", ticket_path.clone(), Some(0), None)
                .unwrap_err()
                .code,
            "invalid_ws_host"
        );
        assert_eq!(
            NativeWsHostSpec::parse(
                "127.0.0.1:7781",
                ticket_path.clone(),
                None,
                Some(engine_runtime::network::ws::MAX_WS_FRAME_BYTES_LIMIT + 1),
            )
            .unwrap_err()
            .code,
            "invalid_ws_host"
        );

        // Reject tickets placed inside the static web root.
        let web_tickets = web.join("leaked_tickets.json");
        fs::write(
            &web_tickets,
            serde_json::to_string(&json!({ "alice": secret })).unwrap(),
        )
        .unwrap();
        assert_eq!(
            prepare_ws_host("127.0.0.1:0", &web_tickets, &web_canon, None, None)
                .unwrap_err()
                .code,
            "network"
        );

        // Valid prepare + bind + readiness metadata with zero secret leaks.
        let prepared = prepare_ws_host(
            "127.0.0.1:0",
            &ticket_path,
            &web_canon,
            Some(4),
            Some(65_536),
        )
        .unwrap();
        assert_eq!(prepared.peer_count(), 1);
        let debug_str = format!("{prepared:?}");
        assert!(debug_str.contains("[REDACTED]"));
        assert!(!debug_str.contains(&secret));

        let mut ws_server = prepared.bind().unwrap();
        let local_addr = ws_server.local_addr();
        assert_ne!(local_addr.port(), 0);
        let readiness = prepared.readiness_metadata(local_addr);
        let readiness_json = serde_json::to_string(&readiness).unwrap();
        assert_eq!(readiness["transport"], "websocket");
        assert_eq!(readiness["ws_bind"], local_addr.to_string());
        assert_eq!(readiness["url"], format!("ws://{local_addr}"));
        assert_eq!(readiness["max_peers"], 4);
        assert_eq!(readiness["max_frame_bytes"], 65_536);
        assert_eq!(readiness["peer_slots"], 1);
        assert!(!readiness_json.contains(&secret));
        ws_server.shutdown();
    }

    #[test]
    fn ws_bind_cli_flag_parses_rejects_invalid_and_enforces_mutual_exclusion() {
        let dir = tempfile::tempdir().unwrap();
        let secret = sample_ticket("ws_cli_bob");
        let ticket_path = dir.path().join("ws_cli_tickets.json");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "bob": secret })).unwrap(),
        )
        .unwrap();

        let cli = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--ws-bind",
            "127.0.0.1:7781",
        ])
        .unwrap();
        let Command::NetworkServe {
            native_bind,
            udp_bind,
            ws_bind,
            ..
        } = cli.command
        else {
            panic!("expected NetworkServe command");
        };
        assert!(native_bind.is_none());
        assert!(udp_bind.is_none());
        assert_eq!(ws_bind.as_deref(), Some("127.0.0.1:7781"));

        let bad_ws = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--ws-bind",
            "not-a-ws-addr",
        ])
        .unwrap();
        assert_eq!(crate::execute(bad_ws).unwrap_err().code, "invalid_ws_host");

        let ws_and_native = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
            "--ws-bind",
            "127.0.0.1:7781",
        ])
        .unwrap();
        assert_eq!(crate::execute(ws_and_native).unwrap_err().code, "network");

        let ws_and_udp = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--udp-bind",
            "127.0.0.1:7779",
            "--ws-bind",
            "127.0.0.1:7781",
        ])
        .unwrap();
        assert_eq!(crate::execute(ws_and_udp).unwrap_err().code, "network");
    }

    #[test]
    fn ws_host_loop_starts_and_shuts_down_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        let web_canon = fs::canonicalize(&web).unwrap();
        let secret = sample_ticket("ws_loop_peer");
        let ticket_path = dir.path().join("ws_loop_tickets.json");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "alice": secret })).unwrap(),
        )
        .unwrap();

        let prepared =
            prepare_ws_host("127.0.0.1:0", &ticket_path, &web_canon, None, None).unwrap();
        let scene = engine_model::Scene {
            schema_version: 1,
            id: "11111111-1111-4111-8111-111111111111".into(),
            label: "WS Test".into(),
            entities: BTreeMap::new(),
        };
        let sim = engine_runtime::Simulation::new(scene, 1).unwrap();
        let mut net_server = engine_runtime::network::NetworkServer::new(
            sim,
            "ws-loop-session".into(),
            prepared.tickets().clone(),
        )
        .unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let readiness = crate::network::serve_ws_host(&mut net_server, &prepared, stop).unwrap();
        assert_eq!(readiness["transport"], "websocket");
        assert!(
            readiness["ws_bind"]
                .as_str()
                .is_some_and(|s| s.starts_with("127.0.0.1:"))
        );
        assert!(!serde_json::to_string(&readiness).unwrap().contains(&secret));
    }

    #[test]
    fn ws_host_end_to_end_loopback_handshake_binary_json_and_clean_shutdown() {
        use engine_runtime::network::{
            NetChannel, NetPacket, WsServerEvent, WsWireMode, decode_browser_binary,
            decode_browser_json, encode_browser_binary, encode_browser_json,
            ws::{
                DEFAULT_WS_MAX_FRAME_BYTES, MAX_WS_FRAME_BYTES_LIMIT, WsOpcode, compute_accept_key,
                decode_frame, encode_masked_frame,
            },
        };
        use std::io::{ErrorKind, Read, Write};
        use std::net::TcpStream;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        let web_canon = fs::canonicalize(&web).unwrap();
        let secret = sample_ticket("ws_e2e_secret_ticket");
        let ticket_path = dir.path().join("ws_e2e_tickets.json");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "alice": secret })).unwrap(),
        )
        .unwrap();

        let prepared = prepare_ws_host(
            "127.0.0.1:0",
            &ticket_path,
            &web_canon,
            Some(4),
            Some(65_536),
        )
        .unwrap();
        let mut ws_server = prepared.bind().unwrap();
        let addr = ws_server.local_addr();
        assert_ne!(addr.port(), 0);

        let readiness = prepared.readiness_metadata(addr);
        let readiness_str = serde_json::to_string(&readiness).unwrap();
        assert_eq!(readiness["transport"], "websocket");
        assert_eq!(readiness["ws_bind"], addr.to_string());
        assert_eq!(readiness["url"], format!("ws://{addr}"));
        assert_eq!(readiness["max_peers"], 4);
        assert_eq!(readiness["max_frame_bytes"], 65_536);
        assert!(!readiness_str.contains(&secret));

        // 1. Raw TCP RFC 6455 HTTP/1.1 Upgrade handshake.
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let expected_accept = compute_accept_key(key);
        let mut stream = TcpStream::connect(addr).expect("connect raw tcp to WsNetworkServer");
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .write_all(
                format!(
                    "GET /ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        stream.set_nonblocking(true).unwrap();

        let mut client_buf = Vec::new();
        let mut connected_peer = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut tmp = [0u8; 4096];
        loop {
            for ev in ws_server.poll().unwrap() {
                if let WsServerEvent::Connected { peer_id, .. } = ev {
                    connected_peer = Some(peer_id);
                }
            }
            match stream.read(&mut tmp) {
                Ok(0) => panic!("server closed before handshake completed"),
                Ok(n) => client_buf.extend_from_slice(&tmp[..n]),
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => panic!("handshake read error: {err}"),
            }
            if let Some(end) = client_buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|p| p + 4)
            {
                let resp_head = std::str::from_utf8(&client_buf[..end]).unwrap();
                assert!(resp_head.starts_with("HTTP/1.1 101 "));
                assert!(resp_head.contains(&format!("Sec-WebSocket-Accept: {expected_accept}")));
                client_buf.drain(..end);
                break;
            }
            assert!(Instant::now() < deadline, "handshake timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        let peer_id = connected_peer.expect("Connected event");
        assert_eq!(ws_server.peer_count(), 1);

        let recv_server_frame = |server: &mut engine_runtime::network::WsNetworkServer,
                                 sock: &mut TcpStream,
                                 buf: &mut Vec<u8>| {
            let dl = Instant::now() + Duration::from_secs(2);
            let mut chunk = [0u8; 4096];
            loop {
                let _ = server.poll().unwrap();
                if let Some((frame, consumed)) =
                    decode_frame(buf, MAX_WS_FRAME_BYTES_LIMIT, false).unwrap()
                {
                    buf.drain(..consumed);
                    return frame;
                }
                match sock.read(&mut chunk) {
                    Ok(0) => panic!("EOF before server frame"),
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                    Err(err) => panic!("socket read failed: {err}"),
                }
                assert!(Instant::now() < dl, "timed out waiting for server frame");
                std::thread::sleep(Duration::from_millis(2));
            }
        };

        // 2. Masked ENGF v1 Binary NetPacket round-trip.
        let bin_in = NetPacket::new(
            NetChannel::UnreliableInput,
            11,
            br#"{"move_x":1.0,"jump":1.0}"#.to_vec(),
        );
        let bin_engf = encode_browser_binary(&bin_in, DEFAULT_WS_MAX_FRAME_BYTES).unwrap();
        let masked_bin = encode_masked_frame(WsOpcode::Binary, &bin_engf, [1, 2, 3, 4]).unwrap();
        stream.write_all(&masked_bin).unwrap();

        let dl = Instant::now() + Duration::from_secs(2);
        let mut received_bin = None;
        while received_bin.is_none() {
            for ev in ws_server.poll().unwrap() {
                if let WsServerEvent::Packet {
                    peer_id: got_id,
                    packet,
                    wire_mode,
                } = ev
                {
                    assert_eq!(got_id, peer_id);
                    assert_eq!(wire_mode, WsWireMode::Binary);
                    received_bin = Some(packet);
                }
            }
            assert!(Instant::now() < dl, "timed out waiting for binary packet");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(received_bin.unwrap(), bin_in);

        let bin_out = NetPacket::new(NetChannel::UnreliableSnapshot, 12, b"state-snap".to_vec());
        ws_server.send(peer_id, &bin_out).unwrap();
        let srv_bin = recv_server_frame(&mut ws_server, &mut stream, &mut client_buf);
        assert_eq!(srv_bin.opcode, WsOpcode::Binary);
        assert_eq!(
            decode_browser_binary(&srv_bin.payload, DEFAULT_WS_MAX_FRAME_BYTES).unwrap(),
            bin_out
        );

        // 3. Masked JSON Text ENGF v1 NetPacket round-trip.
        let txt_in = NetPacket::new(NetChannel::ReliableControl, 21, b"join-ok".to_vec());
        let txt_engf = encode_browser_json(&txt_in, DEFAULT_WS_MAX_FRAME_BYTES).unwrap();
        let masked_txt =
            encode_masked_frame(WsOpcode::Text, txt_engf.as_bytes(), [9, 8, 7, 6]).unwrap();
        stream.write_all(&masked_txt).unwrap();

        let dl = Instant::now() + Duration::from_secs(2);
        let mut received_txt = None;
        while received_txt.is_none() {
            for ev in ws_server.poll().unwrap() {
                if let WsServerEvent::Packet {
                    peer_id: got_id,
                    packet,
                    wire_mode,
                } = ev
                {
                    assert_eq!(got_id, peer_id);
                    assert_eq!(wire_mode, WsWireMode::Text);
                    received_txt = Some(packet);
                }
            }
            assert!(Instant::now() < dl, "timed out waiting for text packet");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(received_txt.unwrap(), txt_in);

        let txt_out = NetPacket::new(NetChannel::Heartbeat, 22, b"hb-ack".to_vec());
        ws_server.send_text(peer_id, &txt_out).unwrap();
        let srv_txt = recv_server_frame(&mut ws_server, &mut stream, &mut client_buf);
        assert_eq!(srv_txt.opcode, WsOpcode::Text);
        let srv_txt_str = std::str::from_utf8(&srv_txt.payload).unwrap();
        assert_eq!(
            decode_browser_json(srv_txt_str, DEFAULT_WS_MAX_FRAME_BYTES).unwrap(),
            txt_out
        );

        // 4. Clean shutdown emits RFC 6455 Close (1001 Going Away) and clears peers.
        ws_server.shutdown();
        assert_eq!(ws_server.peer_count(), 0);
        let close_frame = recv_server_frame(&mut ws_server, &mut stream, &mut client_buf);
        assert_eq!(close_frame.opcode, WsOpcode::Close);
        assert_eq!(&close_frame.payload[..2], &1001u16.to_be_bytes());
    }
}
