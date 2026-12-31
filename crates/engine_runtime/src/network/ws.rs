//! Pure-`std::net` RFC 6455 WebSocket server bridging browser `ENGF` v1 binary
//! and JSON frames into [`super::channel::NetPacket`].
//!
//! Designed with zero external crates and zero `unsafe`:
//! - RFC 3174 SHA-1 + RFC 4648 Base64 for `Sec-WebSocket-Accept` handshake.
//! - Bounded RFC 6455 frame codec supporting 7-bit, 16-bit, and 64-bit lengths,
//!   strictly enforcing client-to-server masking (RFC 6455 §5.1) and emitting
//!   unmasked server-to-client frames.
//! - Handles `Binary (0x2)` (`ENGF` v1), `Text (0x1)` (JSON/base64 `ENGF` v1),
//!   fragmented `Continuation (0x0)` reassembly, `Ping (0x9)` -> automatic
//!   `Pong (0xA)`, `Pong (0xA)`, and `Close (0x8)`.
//! - Non-blocking `TcpListener` accept/poll loop with bounded peer capacity,
//!   bounded per-peer queues, clean `Drop`/shutdown, and redacted `Debug`.

use super::MAX_PEERS;
use super::channel::{
    NetPacket, base64_decode, base64_encode, decode_browser_binary, decode_browser_json,
    encode_browser_binary, encode_browser_json,
};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// RFC 6455 §1.3 WebSocket handshake GUID.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Default maximum WebSocket message / frame payload size (256 KiB).
pub const DEFAULT_WS_MAX_FRAME_BYTES: usize = 256 * 1024;
/// Hard ceiling on configurable maximum WebSocket frame size (2 MiB).
pub const MAX_WS_FRAME_BYTES_LIMIT: usize = 2 * 1024 * 1024;
/// Default maximum queued outbound frames per peer.
pub const DEFAULT_WS_MAX_QUEUE: usize = 256;
/// Hard ceiling on configurable outbound queue depth per peer.
pub const MAX_WS_QUEUE_LIMIT: usize = 4096;
/// Maximum HTTP upgrade handshake header block size in bytes.
pub const MAX_WS_HANDSHAKE_BYTES: usize = 8 * 1024;
/// Maximum control frame payload length per RFC 6455 §5.5.
pub const MAX_WS_CONTROL_PAYLOAD_BYTES: usize = 125;
/// Default timeout for completing the HTTP Upgrade handshake.
pub const DEFAULT_WS_HANDSHAKE_TIMEOUT_MS: u64 = 5_000;
/// Maximum read iterations per peer per `poll()` call to prevent spin starvation.
const MAX_READ_STEPS_PER_POLL: usize = 64;
/// Maximum accepted TCP sockets per `poll()` call.
const MAX_ACCEPTS_PER_POLL: usize = 32;

const CLOSE_NORMAL: u16 = 1000;
const CLOSE_GOING_AWAY: u16 = 1001;
const CLOSE_PROTOCOL_ERROR: u16 = 1002;
const CLOSE_INVALID_PAYLOAD: u16 = 1007;
const CLOSE_MESSAGE_TOO_BIG: u16 = 1009;

/// RFC 6455 WebSocket frame opcode.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsOpcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl WsOpcode {
    pub fn from_u8(value: u8) -> Result<Self, String> {
        match value {
            0x0 => Ok(Self::Continuation),
            0x1 => Ok(Self::Text),
            0x2 => Ok(Self::Binary),
            0x8 => Ok(Self::Close),
            0x9 => Ok(Self::Ping),
            0xA => Ok(Self::Pong),
            _ => Err(format!("Unsupported WebSocket opcode 0x{value:x}")),
        }
    }

    pub fn is_control(self) -> bool {
        (self as u8) >= 0x8
    }
}

/// Wire encoding used for an exchanged `NetPacket` over WebSocket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsWireMode {
    /// Compact `ENGF` v1 binary frame (`WsOpcode::Binary`).
    Binary,
    /// Structured JSON/base64 `ENGF` v1 text frame (`WsOpcode::Text`).
    Text,
}

/// Configuration for [`WsNetworkServer`].
#[derive(Clone, PartialEq, Eq)]
pub struct WsServerConfig {
    pub bind: SocketAddr,
    pub max_peers: usize,
    pub max_frame_bytes: usize,
    pub max_queue: usize,
    pub handshake_timeout_ms: u64,
}

impl WsServerConfig {
    pub fn new(bind: SocketAddr) -> Self {
        Self {
            bind,
            max_peers: MAX_PEERS,
            max_frame_bytes: DEFAULT_WS_MAX_FRAME_BYTES,
            max_queue: DEFAULT_WS_MAX_QUEUE,
            handshake_timeout_ms: DEFAULT_WS_HANDSHAKE_TIMEOUT_MS,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.max_peers == 0 || self.max_peers > MAX_PEERS {
            return Err(format!(
                "WsServerConfig max_peers {} must be in 1..={MAX_PEERS}",
                self.max_peers
            ));
        }
        if self.max_frame_bytes == 0 || self.max_frame_bytes > MAX_WS_FRAME_BYTES_LIMIT {
            return Err(format!(
                "WsServerConfig max_frame_bytes {} must be in 1..={MAX_WS_FRAME_BYTES_LIMIT}",
                self.max_frame_bytes
            ));
        }
        if self.max_queue == 0 || self.max_queue > MAX_WS_QUEUE_LIMIT {
            return Err(format!(
                "WsServerConfig max_queue {} must be in 1..={MAX_WS_QUEUE_LIMIT}",
                self.max_queue
            ));
        }
        if self.handshake_timeout_ms == 0 || self.handshake_timeout_ms > 60_000 {
            return Err(format!(
                "WsServerConfig handshake_timeout_ms {} must be in 1..=60000",
                self.handshake_timeout_ms
            ));
        }
        Ok(())
    }
}

impl Default for WsServerConfig {
    fn default() -> Self {
        Self::new(SocketAddr::from(([127, 0, 0, 1], 0)))
    }
}

impl fmt::Debug for WsServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsServerConfig")
            .field("bind", &self.bind)
            .field("max_peers", &self.max_peers)
            .field("max_frame_bytes", &self.max_frame_bytes)
            .field("max_queue", &self.max_queue)
            .field("handshake_timeout_ms", &self.handshake_timeout_ms)
            .finish()
    }
}

/// Peer lifecycle and decoded packet events produced by [`WsNetworkServer::poll`].
#[derive(Clone, PartialEq, Eq)]
pub enum WsServerEvent {
    Connected {
        peer_id: u64,
        remote_addr: SocketAddr,
    },
    Packet {
        peer_id: u64,
        packet: NetPacket,
        wire_mode: WsWireMode,
    },
    Disconnected {
        peer_id: u64,
        reason: String,
    },
}

impl fmt::Debug for WsServerEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connected {
                peer_id,
                remote_addr,
            } => f
                .debug_struct("Connected")
                .field("peer_id", peer_id)
                .field("remote_addr", remote_addr)
                .finish(),
            Self::Packet {
                peer_id,
                packet,
                wire_mode,
            } => f
                .debug_struct("Packet")
                .field("peer_id", peer_id)
                .field("channel", &packet.channel)
                .field("seq", &packet.seq)
                .field("payload_len", &packet.payload.len())
                .field("wire_mode", wire_mode)
                .finish(),
            Self::Disconnected { peer_id, reason } => f
                .debug_struct("Disconnected")
                .field("peer_id", peer_id)
                .field("reason", reason)
                .finish(),
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal pure-Rust RFC 3174 SHA-1 + RFC 6455 Sec-WebSocket-Accept
// ---------------------------------------------------------------------------

/// Computes the 20-byte RFC 3174 SHA-1 digest of `input`.
pub fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((input.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for block in padded.as_chunks::<64>().0 {
        for (slot, word_bytes) in w[..16].iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word_bytes);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;

        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut digest = [0u8; 20];
    digest[0..4].copy_from_slice(&h0.to_be_bytes());
    digest[4..8].copy_from_slice(&h1.to_be_bytes());
    digest[8..12].copy_from_slice(&h2.to_be_bytes());
    digest[12..16].copy_from_slice(&h3.to_be_bytes());
    digest[16..20].copy_from_slice(&h4.to_be_bytes());
    digest
}

/// Computes the RFC 6455 §4.2.2 `Sec-WebSocket-Accept` response header value.
pub fn compute_accept_key(client_key: &str) -> String {
    let mut material = Vec::with_capacity(client_key.trim().len() + WS_GUID.len());
    material.extend_from_slice(client_key.trim().as_bytes());
    material.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1(&material);
    base64_encode(&digest)
}

// ---------------------------------------------------------------------------
// RFC 6455 HTTP/1.1 Upgrade Handshake
// ---------------------------------------------------------------------------

enum HandshakeError {
    BadRequest,
    UpgradeRequired,
}

impl HandshakeError {
    fn http_response(&self) -> &'static [u8] {
        match self {
            Self::BadRequest => {
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            }
            Self::UpgradeRequired => {
                b"HTTP/1.1 426 Upgrade Required\r\nSec-WebSocket-Version: 13\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            }
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn header_contains_token(value: &str, expected: &str) -> bool {
    value
        .split(',')
        .any(|token| token.trim().eq_ignore_ascii_case(expected))
}

fn parse_upgrade_request(header_bytes: &[u8]) -> Result<String, HandshakeError> {
    let text = std::str::from_utf8(header_bytes).map_err(|_| HandshakeError::BadRequest)?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or(HandshakeError::BadRequest)?;
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().ok_or(HandshakeError::BadRequest)?;
    let target = parts.next().ok_or(HandshakeError::BadRequest)?;
    let version = parts.next().ok_or(HandshakeError::BadRequest)?;
    if parts.next().is_some()
        || method != "GET"
        || !target.starts_with('/')
        || version != "HTTP/1.1"
    {
        return Err(HandshakeError::BadRequest);
    }

    let mut has_host = false;
    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut ws_version: Option<&str> = None;
    let mut ws_key: Option<&str> = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(HandshakeError::BadRequest);
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("host") {
            has_host = !value.is_empty();
        } else if name.eq_ignore_ascii_case("upgrade") {
            if header_contains_token(value, "websocket") {
                has_upgrade = true;
            }
        } else if name.eq_ignore_ascii_case("connection") {
            if header_contains_token(value, "upgrade") {
                has_connection = true;
            }
        } else if name.eq_ignore_ascii_case("sec-websocket-version") {
            ws_version = Some(value);
        } else if name.eq_ignore_ascii_case("sec-websocket-key") {
            ws_key = Some(value);
        }
    }

    if ws_version != Some("13") {
        return Err(HandshakeError::UpgradeRequired);
    }
    if !has_host || !has_upgrade || !has_connection {
        return Err(HandshakeError::BadRequest);
    }
    let key = ws_key.ok_or(HandshakeError::BadRequest)?;
    let decoded = base64_decode(key).map_err(|_| HandshakeError::BadRequest)?;
    if decoded.len() != 16 {
        return Err(HandshakeError::BadRequest);
    }
    Ok(compute_accept_key(key))
}

fn format_upgrade_response(accept_key: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_key}\r\n\r\n"
    )
    .into_bytes()
}

// ---------------------------------------------------------------------------
// Bounded RFC 6455 Frame Codec
// ---------------------------------------------------------------------------

/// A decoded single RFC 6455 WebSocket frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsFrame {
    pub fin: bool,
    pub opcode: WsOpcode,
    pub payload: Vec<u8>,
}

/// Errors produced when decoding an RFC 6455 frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsFrameError {
    /// Frame violated RFC 6455 wire syntax or masking rules (Close 1002).
    Protocol(String),
    /// Frame exceeded configured `max_frame_bytes` (Close 1009).
    TooLarge(String),
}

impl WsFrameError {
    fn close_code(&self) -> u16 {
        match self {
            Self::Protocol(_) => CLOSE_PROTOCOL_ERROR,
            Self::TooLarge(_) => CLOSE_MESSAGE_TOO_BIG,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Protocol(msg) | Self::TooLarge(msg) => msg,
        }
    }
}

/// Attempts to decode one RFC 6455 frame from `buf`.
///
/// Returns:
/// - `Ok(Some((frame, consumed_bytes)))` when a complete frame was decoded.
/// - `Ok(None)` when more bytes are needed from the socket.
/// - `Err(WsFrameError)` immediately when headers violate RFC 6455 or exceed
///   `max_frame_bytes` (even before the full payload arrives).
pub fn decode_frame(
    buf: &[u8],
    max_frame_bytes: usize,
    require_masked: bool,
) -> Result<Option<(WsFrame, usize)>, WsFrameError> {
    if buf.len() < 2 {
        return Ok(None);
    }

    let b0 = buf[0];
    let b1 = buf[1];
    let fin = (b0 & 0x80) != 0;
    let rsv = b0 & 0x70;
    if rsv != 0 {
        return Err(WsFrameError::Protocol(
            "Non-zero RFC 6455 RSV bits are not supported".into(),
        ));
    }

    let opcode = WsOpcode::from_u8(b0 & 0x0F).map_err(WsFrameError::Protocol)?;
    let masked = (b1 & 0x80) != 0;
    if require_masked && !masked {
        return Err(WsFrameError::Protocol(
            "Client WebSocket frame must be masked per RFC 6455 §5.1".into(),
        ));
    }

    let len7 = b1 & 0x7F;
    let (payload_len, mut offset): (usize, usize) = match len7 {
        0..=125 => (usize::from(len7), 2),
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            let len = u16::from_be_bytes([buf[2], buf[3]]);
            (usize::from(len), 4)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let raw = u64::from_be_bytes([
                buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
            ]);
            if (raw & (1u64 << 63)) != 0 {
                return Err(WsFrameError::Protocol(
                    "RFC 6455 64-bit payload length must have MSB cleared".into(),
                ));
            }
            let len = usize::try_from(raw).map_err(|_| {
                WsFrameError::TooLarge(format!(
                    "WebSocket frame length {raw} exceeds platform capacity"
                ))
            })?;
            (len, 10)
        }
        _ => unreachable!("7-bit mask always produces 0..=127"),
    };

    if opcode.is_control() {
        if !fin {
            return Err(WsFrameError::Protocol(
                "Control WebSocket frames must not be fragmented".into(),
            ));
        }
        if payload_len > MAX_WS_CONTROL_PAYLOAD_BYTES {
            return Err(WsFrameError::Protocol(format!(
                "Control WebSocket frame payload {payload_len} exceeds 125-byte limit"
            )));
        }
    }

    if payload_len > max_frame_bytes {
        return Err(WsFrameError::TooLarge(format!(
            "WebSocket frame payload {payload_len} exceeds limit {max_frame_bytes}"
        )));
    }

    let mask_key = if masked {
        if buf.len() < offset + 4 {
            return Ok(None);
        }
        let key = [
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ];
        offset += 4;
        Some(key)
    } else {
        None
    };

    let total_len = offset
        .checked_add(payload_len)
        .ok_or_else(|| WsFrameError::TooLarge("WebSocket frame total length overflow".into()))?;
    if buf.len() < total_len {
        return Ok(None);
    }

    let mut payload = buf[offset..total_len].to_vec();
    if let Some(key) = mask_key {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[i & 3];
        }
    }

    Ok(Some((
        WsFrame {
            fin,
            opcode,
            payload,
        },
        total_len,
    )))
}

/// Encodes an unmasked server-to-client RFC 6455 frame (`FIN = 1`, `MASK = 0`).
pub fn encode_server_frame(opcode: WsOpcode, payload: &[u8]) -> Result<Vec<u8>, String> {
    if opcode.is_control() && payload.len() > MAX_WS_CONTROL_PAYLOAD_BYTES {
        return Err(format!(
            "Control WebSocket frame payload {} exceeds 125-byte limit",
            payload.len()
        ));
    }
    encode_frame_raw(true, opcode, payload, None)
}

/// Encodes a masked client-to-server RFC 6455 frame (`FIN = 1`, `MASK = 1`).
pub fn encode_masked_frame(
    opcode: WsOpcode,
    payload: &[u8],
    mask_key: [u8; 4],
) -> Result<Vec<u8>, String> {
    if opcode.is_control() && payload.len() > MAX_WS_CONTROL_PAYLOAD_BYTES {
        return Err(format!(
            "Control WebSocket frame payload {} exceeds 125-byte limit",
            payload.len()
        ));
    }
    encode_frame_raw(true, opcode, payload, Some(mask_key))
}

fn encode_frame_raw(
    fin: bool,
    opcode: WsOpcode,
    payload: &[u8],
    mask_key: Option<[u8; 4]>,
) -> Result<Vec<u8>, String> {
    let header_cap =
        2 + if payload.len() <= 125 {
            0
        } else if payload.len() <= usize::from(u16::MAX) {
            2
        } else {
            8
        } + if mask_key.is_some() { 4 } else { 0 };
    let mut out = Vec::with_capacity(header_cap + payload.len());

    let b0 = (if fin { 0x80 } else { 0x00 }) | (opcode as u8);
    out.push(b0);

    let mask_bit = if mask_key.is_some() { 0x80u8 } else { 0x00u8 };
    if payload.len() <= 125 {
        out.push(mask_bit | (payload.len() as u8));
    } else if payload.len() <= usize::from(u16::MAX) {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }

    if let Some(key) = mask_key {
        out.extend_from_slice(&key);
        for (i, &byte) in payload.iter().enumerate() {
            out.push(byte ^ key[i & 3]);
        }
    } else {
        out.extend_from_slice(payload);
    }

    Ok(out)
}

fn encode_close_frame(code: u16, reason: &str) -> Vec<u8> {
    let max_reason = MAX_WS_CONTROL_PAYLOAD_BYTES - 2;
    let mut reason_bytes = reason.as_bytes();
    if reason_bytes.len() > max_reason {
        let mut end = max_reason;
        while end > 0 && !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason_bytes = &reason_bytes[..end];
    }
    let mut payload = Vec::with_capacity(2 + reason_bytes.len());
    payload.extend_from_slice(&code.to_be_bytes());
    payload.extend_from_slice(reason_bytes);
    encode_server_frame(WsOpcode::Close, &payload).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Non-blocking WsNetworkServer
// ---------------------------------------------------------------------------

struct PendingHandshake {
    stream: TcpStream,
    remote_addr: SocketAddr,
    read_buf: Vec<u8>,
    accepted_at: Instant,
}

struct WsPeer {
    stream: TcpStream,
    read_buf: Vec<u8>,
    outbound: VecDeque<Vec<u8>>,
    write_offset: usize,
    fragment_opcode: Option<WsOpcode>,
    fragment_buf: Vec<u8>,
}

impl WsPeer {
    fn enqueue(&mut self, frame: Vec<u8>, max_queue: usize) -> Result<(), String> {
        if self.outbound.len() >= max_queue {
            return Err(format!(
                "WebSocket peer outbound queue full (limit {max_queue})"
            ));
        }
        self.outbound.push_back(frame);
        Ok(())
    }

    fn flush_outbound(&mut self) -> Result<(), String> {
        while let Some(front) = self.outbound.front() {
            match self.stream.write(&front[self.write_offset..]) {
                Ok(0) => return Err("WebSocket peer write returned EOF".into()),
                Ok(n) => {
                    self.write_offset += n;
                    if self.write_offset >= front.len() {
                        self.outbound.pop_front();
                        self.write_offset = 0;
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("WebSocket write failed: {err}")),
            }
        }
        Ok(())
    }
}

/// Non-blocking pure-`std::net` RFC 6455 WebSocket server bridging `ENGF` v1
/// binary and JSON frames into [`NetPacket`].
pub struct WsNetworkServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    config: WsServerConfig,
    next_peer_id: u64,
    pending: BTreeMap<u64, PendingHandshake>,
    peers: BTreeMap<u64, WsPeer>,
    closed: bool,
}

impl WsNetworkServer {
    /// Binds a non-blocking TCP listener for incoming RFC 6455 WebSocket connections.
    pub fn bind(config: WsServerConfig) -> Result<Self, String> {
        config.validate()?;
        let listener = TcpListener::bind(config.bind)
            .map_err(|e| format!("Failed to bind WebSocket listener on {}: {e}", config.bind))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to set WebSocket listener non-blocking: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to query WebSocket listener address: {e}"))?;
        Ok(Self {
            listener,
            local_addr,
            config,
            next_peer_id: 1,
            pending: BTreeMap::new(),
            peers: BTreeMap::new(),
            closed: false,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn config(&self) -> &WsServerConfig {
        &self.config
    }

    /// Number of connected peers that have completed the RFC 6455 handshake.
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    /// Sorted list of connected peer IDs.
    pub fn peer_ids(&self) -> Vec<u64> {
        self.peers.keys().copied().collect()
    }

    /// Accepts pending sockets, advances HTTP Upgrade handshakes, flushes
    /// outbound queues, and decodes incoming RFC 6455 frames into [`WsServerEvent`].
    pub fn poll(&mut self) -> Result<Vec<WsServerEvent>, String> {
        if self.closed {
            return Ok(Vec::new());
        }

        let mut events = Vec::new();
        let now = Instant::now();

        self.accept_pending(now);
        self.advance_handshakes(now, &mut events);
        self.poll_peers(&mut events);

        Ok(events)
    }

    /// Sends a [`NetPacket`] to `peer_id` as an unmasked RFC 6455 `Binary`
    /// (`ENGF` v1) frame.
    pub fn send(&mut self, peer_id: u64, packet: &NetPacket) -> Result<(), String> {
        self.send_with_mode(peer_id, packet, WsWireMode::Binary)
    }

    /// Sends a [`NetPacket`] to `peer_id` as an unmasked RFC 6455 `Text`
    /// (JSON/base64 `ENGF` v1) frame.
    pub fn send_text(&mut self, peer_id: u64, packet: &NetPacket) -> Result<(), String> {
        self.send_with_mode(peer_id, packet, WsWireMode::Text)
    }

    /// Sends a [`NetPacket`] to `peer_id` using the requested [`WsWireMode`].
    pub fn send_with_mode(
        &mut self,
        peer_id: u64,
        packet: &NetPacket,
        wire_mode: WsWireMode,
    ) -> Result<(), String> {
        if self.closed {
            return Err("WsNetworkServer is shut down".into());
        }
        let max_frame_bytes = self.config.max_frame_bytes;
        let max_queue = self.config.max_queue;
        let encoded = match wire_mode {
            WsWireMode::Binary => {
                let engf = encode_browser_binary(packet, max_frame_bytes)?;
                if engf.len() > max_frame_bytes {
                    return Err(format!(
                        "Encoded ENGF binary frame {} exceeds max_frame_bytes {max_frame_bytes}",
                        engf.len()
                    ));
                }
                encode_server_frame(WsOpcode::Binary, &engf)?
            }
            WsWireMode::Text => {
                let json_text = encode_browser_json(packet, max_frame_bytes)?;
                if json_text.len() > max_frame_bytes {
                    return Err(format!(
                        "Encoded ENGF JSON frame {} exceeds max_frame_bytes {max_frame_bytes}",
                        json_text.len()
                    ));
                }
                encode_server_frame(WsOpcode::Text, json_text.as_bytes())?
            }
        };
        let peer = self
            .peers
            .get_mut(&peer_id)
            .ok_or_else(|| format!("Unknown WebSocket peer {peer_id}"))?;
        peer.enqueue(encoded, max_queue)?;
        let _ = peer.flush_outbound();
        Ok(())
    }

    /// Broadcasts a [`NetPacket`] as `ENGF` v1 `Binary` to all connected peers.
    /// Returns the number of peers the frame was queued for.
    pub fn broadcast(&mut self, packet: &NetPacket) -> Result<usize, String> {
        if self.closed {
            return Err("WsNetworkServer is shut down".into());
        }
        let max_frame_bytes = self.config.max_frame_bytes;
        let max_queue = self.config.max_queue;
        let engf = encode_browser_binary(packet, max_frame_bytes)?;
        if engf.len() > max_frame_bytes {
            return Err(format!(
                "Encoded ENGF binary frame {} exceeds max_frame_bytes {max_frame_bytes}",
                engf.len()
            ));
        }
        let frame = encode_server_frame(WsOpcode::Binary, &engf)?;
        let mut sent = 0usize;
        for peer in self.peers.values_mut() {
            if peer.enqueue(frame.clone(), max_queue).is_ok() {
                let _ = peer.flush_outbound();
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Gracefully disconnects a single peer by sending an RFC 6455 Close frame.
    pub fn disconnect(&mut self, peer_id: u64, reason: &str) -> bool {
        if let Some(mut peer) = self.peers.remove(&peer_id) {
            let close = encode_close_frame(CLOSE_NORMAL, reason);
            let _ = peer.stream.write_all(&close);
            let _ = peer.stream.shutdown(std::net::Shutdown::Both);
            return true;
        }
        false
    }

    /// Gracefully closes all connected and pending peers.
    pub fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let close = encode_close_frame(CLOSE_GOING_AWAY, "server shutting down");
        for (_, mut peer) in std::mem::take(&mut self.peers) {
            let _ = peer.stream.write_all(&close);
            let _ = peer.stream.shutdown(std::net::Shutdown::Both);
        }
        for (_, pending) in std::mem::take(&mut self.pending) {
            let _ = pending.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn accept_pending(&mut self, now: Instant) {
        for _ in 0..MAX_ACCEPTS_PER_POLL {
            match self.listener.accept() {
                Ok((mut stream, remote_addr)) => {
                    if self.peers.len() + self.pending.len() >= self.config.max_peers {
                        let _ = stream.set_nonblocking(true);
                        let _ = stream.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                        );
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        continue;
                    }
                    if stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    let _ = stream.set_nodelay(true);
                    let id = self.next_peer_id;
                    self.next_peer_id = self.next_peer_id.wrapping_add(1).max(1);
                    self.pending.insert(
                        id,
                        PendingHandshake {
                            stream,
                            remote_addr,
                            read_buf: Vec::with_capacity(512),
                            accepted_at: now,
                        },
                    );
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    fn advance_handshakes(&mut self, now: Instant, events: &mut Vec<WsServerEvent>) {
        let timeout = Duration::from_millis(self.config.handshake_timeout_ms);
        let pending_ids: Vec<u64> = self.pending.keys().copied().collect();
        let mut temp = [0u8; 2048];

        for id in pending_ids {
            let Some(mut entry) = self.pending.remove(&id) else {
                continue;
            };
            if now.saturating_duration_since(entry.accepted_at) > timeout {
                let _ = entry.stream.shutdown(std::net::Shutdown::Both);
                continue;
            }

            let mut eof_or_err = false;
            for _ in 0..8 {
                match entry.stream.read(&mut temp) {
                    Ok(0) => {
                        eof_or_err = true;
                        break;
                    }
                    Ok(n) => {
                        entry.read_buf.extend_from_slice(&temp[..n]);
                        if entry.read_buf.len() > MAX_WS_HANDSHAKE_BYTES
                            && find_header_end(&entry.read_buf).is_none()
                        {
                            let _ = entry.stream.write_all(
                                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                            );
                            let _ = entry.stream.shutdown(std::net::Shutdown::Both);
                            eof_or_err = true;
                            break;
                        }
                        if find_header_end(&entry.read_buf).is_some() {
                            break;
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => {
                        eof_or_err = true;
                        break;
                    }
                }
            }

            if eof_or_err {
                continue;
            }

            if let Some(header_end) = find_header_end(&entry.read_buf) {
                if header_end > MAX_WS_HANDSHAKE_BYTES {
                    let _ = entry.stream.write_all(
                        b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                    );
                    let _ = entry.stream.shutdown(std::net::Shutdown::Both);
                    continue;
                }
                match parse_upgrade_request(&entry.read_buf[..header_end]) {
                    Ok(accept_key) => {
                        let response = format_upgrade_response(&accept_key);
                        let leftover = entry.read_buf[header_end..].to_vec();
                        let remote_addr = entry.remote_addr;
                        let mut peer = WsPeer {
                            stream: entry.stream,
                            read_buf: leftover,
                            outbound: VecDeque::new(),
                            write_offset: 0,
                            fragment_opcode: None,
                            fragment_buf: Vec::new(),
                        };
                        peer.outbound.push_back(response);
                        if peer.flush_outbound().is_err() {
                            let _ = peer.stream.shutdown(std::net::Shutdown::Both);
                            continue;
                        }
                        self.peers.insert(id, peer);
                        events.push(WsServerEvent::Connected {
                            peer_id: id,
                            remote_addr,
                        });
                    }
                    Err(err) => {
                        let _ = entry.stream.write_all(err.http_response());
                        let _ = entry.stream.shutdown(std::net::Shutdown::Both);
                    }
                }
            } else {
                self.pending.insert(id, entry);
            }
        }
    }

    fn poll_peers(&mut self, events: &mut Vec<WsServerEvent>) {
        let peer_ids: Vec<u64> = self.peers.keys().copied().collect();
        let max_frame_bytes = self.config.max_frame_bytes;
        let max_queue = self.config.max_queue;
        let mut temp = [0u8; 4096];

        for peer_id in peer_ids {
            let mut disconnect_reason: Option<(Option<u16>, String)> = None;

            if let Some(peer) = self.peers.get_mut(&peer_id) {
                if let Err(err) = peer.flush_outbound() {
                    disconnect_reason = Some((None, err));
                }

                if disconnect_reason.is_none() {
                    for _ in 0..MAX_READ_STEPS_PER_POLL {
                        match peer.stream.read(&mut temp) {
                            Ok(0) => {
                                disconnect_reason = Some((None, "peer closed connection".into()));
                                break;
                            }
                            Ok(n) => {
                                peer.read_buf.extend_from_slice(&temp[..n]);
                                // Guard against unbounded unread buffering even before frame decode.
                                let max_buf = max_frame_bytes.saturating_add(64 * 1024);
                                if peer.read_buf.len() > max_buf {
                                    disconnect_reason = Some((
                                        Some(CLOSE_MESSAGE_TOO_BIG),
                                        "WebSocket read buffer exceeded limit".into(),
                                    ));
                                    break;
                                }
                            }
                            Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                            Err(err) => {
                                disconnect_reason =
                                    Some((None, format!("WebSocket read failed: {err}")));
                                break;
                            }
                        }
                    }
                }

                if disconnect_reason.is_none() {
                    loop {
                        match decode_frame(&peer.read_buf, max_frame_bytes, true) {
                            Ok(Some((frame, consumed))) => {
                                peer.read_buf.drain(..consumed);
                                match handle_peer_frame(
                                    peer_id,
                                    peer,
                                    frame,
                                    max_frame_bytes,
                                    max_queue,
                                    events,
                                ) {
                                    FrameOutcome::Continue => {}
                                    FrameOutcome::Close(code, reason) => {
                                        disconnect_reason = Some((code, reason));
                                        break;
                                    }
                                }
                            }
                            Ok(None) => break,
                            Err(err) => {
                                disconnect_reason =
                                    Some((Some(err.close_code()), err.message().to_owned()));
                                break;
                            }
                        }
                    }
                }

                if disconnect_reason.is_none()
                    && let Err(err) = peer.flush_outbound()
                {
                    disconnect_reason = Some((None, err));
                }
            }

            if let Some((close_code, reason)) = disconnect_reason
                && let Some(mut peer) = self.peers.remove(&peer_id)
            {
                if let Some(code) = close_code {
                    let close_frame = encode_close_frame(code, &reason);
                    peer.outbound.push_back(close_frame);
                    let _ = peer.flush_outbound();
                }
                let _ = peer.stream.shutdown(std::net::Shutdown::Both);
                events.push(WsServerEvent::Disconnected { peer_id, reason });
            }
        }
    }
}

impl Drop for WsNetworkServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl fmt::Debug for WsNetworkServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsNetworkServer")
            .field("local_addr", &self.local_addr)
            .field("peer_count", &self.peers.len())
            .field("pending_count", &self.pending.len())
            .field("max_peers", &self.config.max_peers)
            .field("max_frame_bytes", &self.config.max_frame_bytes)
            .field("closed", &self.closed)
            .finish()
    }
}

enum FrameOutcome {
    Continue,
    Close(Option<u16>, String),
}

fn handle_peer_frame(
    peer_id: u64,
    peer: &mut WsPeer,
    frame: WsFrame,
    max_frame_bytes: usize,
    max_queue: usize,
    events: &mut Vec<WsServerEvent>,
) -> FrameOutcome {
    match frame.opcode {
        WsOpcode::Ping => match encode_server_frame(WsOpcode::Pong, &frame.payload) {
            Ok(pong) => {
                if let Err(err) = peer.enqueue(pong, max_queue) {
                    return FrameOutcome::Close(Some(CLOSE_GOING_AWAY), err);
                }
                FrameOutcome::Continue
            }
            Err(err) => FrameOutcome::Close(Some(CLOSE_PROTOCOL_ERROR), err),
        },
        WsOpcode::Pong => FrameOutcome::Continue,
        WsOpcode::Close => {
            let reply_code = if frame.payload.len() >= 2 {
                u16::from_be_bytes([frame.payload[0], frame.payload[1]])
            } else {
                CLOSE_NORMAL
            };
            FrameOutcome::Close(Some(reply_code), "client closed WebSocket".into())
        }
        WsOpcode::Binary | WsOpcode::Text => {
            if peer.fragment_opcode.is_some() {
                return FrameOutcome::Close(
                    Some(CLOSE_PROTOCOL_ERROR),
                    "Unexpected data frame during fragmented message".into(),
                );
            }
            if frame.fin {
                deliver_complete_message(
                    peer_id,
                    frame.opcode,
                    &frame.payload,
                    max_frame_bytes,
                    events,
                )
            } else {
                peer.fragment_opcode = Some(frame.opcode);
                peer.fragment_buf = frame.payload;
                FrameOutcome::Continue
            }
        }
        WsOpcode::Continuation => {
            let Some(opcode) = peer.fragment_opcode else {
                return FrameOutcome::Close(
                    Some(CLOSE_PROTOCOL_ERROR),
                    "Unexpected continuation frame without active fragmented message".into(),
                );
            };
            if peer.fragment_buf.len().saturating_add(frame.payload.len()) > max_frame_bytes {
                return FrameOutcome::Close(
                    Some(CLOSE_MESSAGE_TOO_BIG),
                    format!(
                        "Reassembled fragmented WebSocket message exceeds limit {max_frame_bytes}"
                    ),
                );
            }
            peer.fragment_buf.extend_from_slice(&frame.payload);
            if frame.fin {
                peer.fragment_opcode = None;
                let assembled = std::mem::take(&mut peer.fragment_buf);
                deliver_complete_message(peer_id, opcode, &assembled, max_frame_bytes, events)
            } else {
                FrameOutcome::Continue
            }
        }
    }
}

fn deliver_complete_message(
    peer_id: u64,
    opcode: WsOpcode,
    payload: &[u8],
    max_frame_bytes: usize,
    events: &mut Vec<WsServerEvent>,
) -> FrameOutcome {
    match opcode {
        WsOpcode::Binary => match decode_browser_binary(payload, max_frame_bytes) {
            Ok(packet) => {
                events.push(WsServerEvent::Packet {
                    peer_id,
                    packet,
                    wire_mode: WsWireMode::Binary,
                });
                FrameOutcome::Continue
            }
            Err(err) => FrameOutcome::Close(Some(CLOSE_INVALID_PAYLOAD), err),
        },
        WsOpcode::Text => match std::str::from_utf8(payload) {
            Ok(text) => match decode_browser_json(text, max_frame_bytes) {
                Ok(packet) => {
                    events.push(WsServerEvent::Packet {
                        peer_id,
                        packet,
                        wire_mode: WsWireMode::Text,
                    });
                    FrameOutcome::Continue
                }
                Err(err) => FrameOutcome::Close(Some(CLOSE_INVALID_PAYLOAD), err),
            },
            Err(_) => FrameOutcome::Close(
                Some(CLOSE_INVALID_PAYLOAD),
                "WebSocket text frame is not valid UTF-8".into(),
            ),
        },
        _ => FrameOutcome::Close(
            Some(CLOSE_PROTOCOL_ERROR),
            "Unexpected opcode in completed message delivery".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::channel::NetChannel;
    use std::thread;

    /// Pure-`std::net` RFC 6455 test client for in-process round-trip verification.
    struct TestWsClient {
        stream: TcpStream,
        read_buf: Vec<u8>,
        mask_seq: u32,
    }

    impl TestWsClient {
        fn connect(addr: SocketAddr, key: &str) -> Result<Self, String> {
            let mut stream =
                TcpStream::connect(addr).map_err(|e| format!("connect failed: {e}"))?;
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .map_err(|e| format!("set_read_timeout failed: {e}"))?;
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .map_err(|e| format!("set_write_timeout failed: {e}"))?;

            let req = format!(
                "GET /ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            stream
                .write_all(req.as_bytes())
                .map_err(|e| format!("write handshake failed: {e}"))?;

            Ok(Self {
                stream,
                read_buf: Vec::new(),
                mask_seq: 0x1234_5678,
            })
        }

        fn finish_handshake(
            &mut self,
            server: &mut WsNetworkServer,
            key: &str,
        ) -> Result<Vec<WsServerEvent>, String> {
            let expected_accept = compute_accept_key(key);
            let mut events = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut tmp = [0u8; 1024];
            self.stream
                .set_nonblocking(true)
                .map_err(|e| format!("set_nonblocking failed: {e}"))?;

            loop {
                events.extend(server.poll()?);
                match self.stream.read(&mut tmp) {
                    Ok(0) => return Err("server closed before handshake completed".into()),
                    Ok(n) => self.read_buf.extend_from_slice(&tmp[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("read handshake failed: {e}")),
                }
                if let Some(end) = find_header_end(&self.read_buf) {
                    let header = std::str::from_utf8(&self.read_buf[..end])
                        .map_err(|_| "handshake response not UTF-8")?;
                    if !header.starts_with("HTTP/1.1 101 ") {
                        return Err(format!("unexpected handshake status: {header}"));
                    }
                    let expected_line = format!("Sec-WebSocket-Accept: {expected_accept}");
                    if !header.contains(&expected_line) {
                        return Err(format!("missing expected accept header: {header}"));
                    }
                    self.read_buf.drain(..end);
                    break;
                }
                if Instant::now() > deadline {
                    return Err("timed out waiting for handshake response".into());
                }
                thread::sleep(Duration::from_millis(2));
            }
            Ok(events)
        }

        fn next_mask(&mut self) -> [u8; 4] {
            self.mask_seq = self
                .mask_seq
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            self.mask_seq.to_be_bytes()
        }

        fn send_masked(&mut self, opcode: WsOpcode, payload: &[u8]) -> Result<(), String> {
            let mask = self.next_mask();
            let frame = encode_masked_frame(opcode, payload, mask)?;
            self.write_all_nonblocking(&frame)
        }

        fn send_unmasked(&mut self, opcode: WsOpcode, payload: &[u8]) -> Result<(), String> {
            let frame = encode_server_frame(opcode, payload)?;
            self.write_all_nonblocking(&frame)
        }

        fn send_raw(&mut self, bytes: &[u8]) -> Result<(), String> {
            self.write_all_nonblocking(bytes)
        }

        fn write_all_nonblocking(&mut self, data: &[u8]) -> Result<(), String> {
            let mut written = 0usize;
            let deadline = Instant::now() + Duration::from_secs(2);
            while written < data.len() {
                match self.stream.write(&data[written..]) {
                    Ok(0) => return Err("write returned EOF".into()),
                    Ok(n) => written += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if Instant::now() > deadline {
                            return Err("timed out writing to socket".into());
                        }
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => return Err(format!("write failed: {e}")),
                }
            }
            Ok(())
        }

        fn recv_frame(&mut self, server: &mut WsNetworkServer) -> Result<WsFrame, String> {
            self.recv_frame_with_events(server).map(|(frame, _)| frame)
        }

        fn recv_frame_with_events(
            &mut self,
            server: &mut WsNetworkServer,
        ) -> Result<(WsFrame, Vec<WsServerEvent>), String> {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut tmp = [0u8; 4096];
            let mut events = Vec::new();
            loop {
                events.extend(server.poll()?);
                if let Some((frame, consumed)) =
                    decode_frame(&self.read_buf, MAX_WS_FRAME_BYTES_LIMIT, false)
                        .map_err(|e| e.message().to_owned())?
                {
                    self.read_buf.drain(..consumed);
                    return Ok((frame, events));
                }
                match self.stream.read(&mut tmp) {
                    Ok(0) => return Err("peer closed before frame arrived".into()),
                    Ok(n) => self.read_buf.extend_from_slice(&tmp[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("read frame failed: {e}")),
                }
                if Instant::now() > deadline {
                    return Err("timed out waiting for server frame".into());
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn poll_until_events(
        server: &mut WsNetworkServer,
        min_events: usize,
    ) -> Result<Vec<WsServerEvent>, String> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut all = Vec::new();
        while all.len() < min_events {
            all.extend(server.poll()?);
            if all.len() >= min_events {
                break;
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "timed out waiting for {min_events} server events (got {})",
                    all.len()
                ));
            }
            thread::sleep(Duration::from_millis(2));
        }
        Ok(all)
    }

    #[test]
    fn rfc6455_canonical_sha1_and_accept_vector() {
        // RFC 6455 §1.3 / §4.2.2 canonical test vector.
        let accept = compute_accept_key("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

        // FIPS 180-4 empty-string SHA-1 vector.
        let empty = sha1(b"");
        let empty_hex: String = empty.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(empty_hex, "da39a3ee5e6b4b0d3255bfef95601890afd80709");

        // FIPS 180-4 "abc" SHA-1 vector.
        let abc = sha1(b"abc");
        let abc_hex: String = abc.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(abc_hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn websocket_binary_engf_roundtrip_all_channels() {
        let mut server =
            WsNetworkServer::bind(WsServerConfig::default()).expect("bind loopback ws server");
        let addr = server.local_addr();
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let mut client = TestWsClient::connect(addr, key).expect("connect ws client");
        let connected = client
            .finish_handshake(&mut server, key)
            .expect("complete handshake");
        let peer_id = match connected.as_slice() {
            [WsServerEvent::Connected { peer_id, .. }] => *peer_id,
            other => panic!("expected Connected event, got {other:?}"),
        };
        assert_eq!(server.peer_count(), 1);

        let channels = [
            NetChannel::ReliableControl,
            NetChannel::UnreliableInput,
            NetChannel::UnreliableSnapshot,
            NetChannel::Heartbeat,
        ];
        for (idx, &channel) in channels.iter().enumerate() {
            let seq = (idx as u64) + 10;
            let payload = format!("engf-channel-{idx}-payload").into_bytes();
            let outbound = NetPacket::new(channel, seq, payload);
            let engf = encode_browser_binary(&outbound, DEFAULT_WS_MAX_FRAME_BYTES)
                .expect("encode ENGF binary");
            client
                .send_masked(WsOpcode::Binary, &engf)
                .expect("send binary frame");

            let events = poll_until_events(&mut server, 1).expect("poll packet event");
            match &events[0] {
                WsServerEvent::Packet {
                    peer_id: got_peer,
                    packet,
                    wire_mode,
                } => {
                    assert_eq!(*got_peer, peer_id);
                    assert_eq!(*wire_mode, WsWireMode::Binary);
                    assert_eq!(packet, &outbound);
                }
                other => panic!("expected Packet event, got {other:?}"),
            }

            let reply = NetPacket::new(channel, seq + 100, b"server-ack".to_vec());
            server.send(peer_id, &reply).expect("server binary send");
            let frame = client.recv_frame(&mut server).expect("recv binary frame");
            assert_eq!(frame.opcode, WsOpcode::Binary);
            let decoded =
                decode_browser_binary(&frame.payload, DEFAULT_WS_MAX_FRAME_BYTES).expect("decode");
            assert_eq!(decoded, reply);
        }
    }

    #[test]
    fn websocket_json_text_roundtrip() {
        let mut server =
            WsNetworkServer::bind(WsServerConfig::default()).expect("bind loopback ws server");
        let key = "MDEyMzQ1Njc4OWFiY2RlZg==";
        let mut client = TestWsClient::connect(server.local_addr(), key).expect("connect");
        let connected = client
            .finish_handshake(&mut server, key)
            .expect("handshake");
        let WsServerEvent::Connected { peer_id, .. } = connected[0] else {
            panic!("expected Connected event");
        };

        let packet = NetPacket::new(
            NetChannel::UnreliableInput,
            42,
            br#"{"move_x":1.0,"jump":1.0}"#.to_vec(),
        );
        let json_frame =
            encode_browser_json(&packet, DEFAULT_WS_MAX_FRAME_BYTES).expect("encode json");
        client
            .send_masked(WsOpcode::Text, json_frame.as_bytes())
            .expect("send text frame");

        let events = poll_until_events(&mut server, 1).expect("poll text packet");
        match &events[0] {
            WsServerEvent::Packet {
                peer_id: got_peer,
                packet: got_packet,
                wire_mode,
            } => {
                assert_eq!(*got_peer, peer_id);
                assert_eq!(*wire_mode, WsWireMode::Text);
                assert_eq!(got_packet, &packet);
            }
            other => panic!("expected Text Packet event, got {other:?}"),
        }

        let server_reply = NetPacket::new(
            NetChannel::UnreliableSnapshot,
            99,
            b"snapshot-bytes".to_vec(),
        );
        server
            .send_text(peer_id, &server_reply)
            .expect("server send_text");
        let frame = client.recv_frame(&mut server).expect("recv text frame");
        assert_eq!(frame.opcode, WsOpcode::Text);
        let text = std::str::from_utf8(&frame.payload).expect("valid utf8");
        let decoded = decode_browser_json(text, DEFAULT_WS_MAX_FRAME_BYTES).expect("decode json");
        assert_eq!(decoded, server_reply);
    }

    #[test]
    fn websocket_ping_pong_and_graceful_close() {
        let mut server =
            WsNetworkServer::bind(WsServerConfig::default()).expect("bind loopback ws server");
        let key = "YWJjZGVmZ2hpamtsbW5vcA==";
        let mut client = TestWsClient::connect(server.local_addr(), key).expect("connect");
        let connected = client
            .finish_handshake(&mut server, key)
            .expect("handshake");
        let WsServerEvent::Connected { peer_id, .. } = connected[0] else {
            panic!("expected Connected event");
        };

        // Ping -> automatic Pong with identical payload.
        client
            .send_masked(WsOpcode::Ping, b"kiln-ping-123")
            .expect("send ping");
        let pong = client.recv_frame(&mut server).expect("recv pong");
        assert_eq!(pong.opcode, WsOpcode::Pong);
        assert_eq!(pong.payload, b"kiln-ping-123");

        // Graceful Close -> echoed Close + Disconnected event.
        client
            .send_masked(WsOpcode::Close, &CLOSE_NORMAL.to_be_bytes())
            .expect("send close");
        let events = poll_until_events(&mut server, 1).expect("poll disconnect");
        match &events[0] {
            WsServerEvent::Disconnected {
                peer_id: closed_id, ..
            } => assert_eq!(*closed_id, peer_id),
            other => panic!("expected Disconnected event, got {other:?}"),
        }
        assert_eq!(server.peer_count(), 0);
        let close_reply = client.recv_frame(&mut server).expect("recv close reply");
        assert_eq!(close_reply.opcode, WsOpcode::Close);
        assert_eq!(&close_reply.payload[..2], &CLOSE_NORMAL.to_be_bytes());
    }

    #[test]
    fn websocket_rejects_unmasked_client_frames() {
        let mut server =
            WsNetworkServer::bind(WsServerConfig::default()).expect("bind loopback ws server");
        let key = "MTIzNDU2Nzg5MDEyMzQ1Ng==";
        let mut client = TestWsClient::connect(server.local_addr(), key).expect("connect");
        let _ = client
            .finish_handshake(&mut server, key)
            .expect("handshake");

        let packet = NetPacket::new(NetChannel::Heartbeat, 1, b"ping".to_vec());
        let engf = encode_browser_binary(&packet, DEFAULT_WS_MAX_FRAME_BYTES).expect("encode");
        client
            .send_unmasked(WsOpcode::Binary, &engf)
            .expect("send unmasked frame");

        let events = poll_until_events(&mut server, 1).expect("poll protocol violation");
        match &events[0] {
            WsServerEvent::Disconnected { reason, .. } => {
                assert!(
                    reason.contains("masked"),
                    "expected masking violation reason, got: {reason}"
                );
            }
            other => panic!("expected Disconnected event, got {other:?}"),
        }
        assert_eq!(server.peer_count(), 0);
        let close = client.recv_frame(&mut server).expect("recv close 1002");
        assert_eq!(close.opcode, WsOpcode::Close);
        assert_eq!(&close.payload[..2], &CLOSE_PROTOCOL_ERROR.to_be_bytes());
    }

    #[test]
    fn websocket_handles_extended_lengths_and_rejects_oversized_frames() {
        let cfg = WsServerConfig {
            max_frame_bytes: 2048,
            ..Default::default()
        };
        let mut server = WsNetworkServer::bind(cfg).expect("bind ws server");
        let key = "cXVlcnl0ZXN0MTIzNDU2Nw==";
        let mut client = TestWsClient::connect(server.local_addr(), key).expect("connect");
        let connected = client
            .finish_handshake(&mut server, key)
            .expect("handshake");
        let WsServerEvent::Connected { peer_id, .. } = connected[0] else {
            panic!("expected Connected event");
        };

        // 16-bit extended length (> 125 bytes, <= 2048 bytes) succeeds.
        let medium = NetPacket::new(NetChannel::UnreliableSnapshot, 7, vec![0xAB; 512]);
        let engf = encode_browser_binary(&medium, 2048).expect("encode 512B packet");
        assert!(engf.len() > 125);
        client
            .send_masked(WsOpcode::Binary, &engf)
            .expect("send 16-bit length frame");
        let events = poll_until_events(&mut server, 1).expect("poll medium frame");
        assert!(matches!(
            &events[0],
            WsServerEvent::Packet { peer_id: id, packet, .. } if *id == peer_id && packet == &medium
        ));

        // Oversized frame header (> max_frame_bytes) rejected immediately with Close 1009.
        let mut oversized_header = Vec::new();
        oversized_header.push(0x82); // FIN + Binary
        oversized_header.push(0x80 | 126); // MASK + 16-bit length
        oversized_header.extend_from_slice(&(4096u16).to_be_bytes());
        oversized_header.extend_from_slice(&[1, 2, 3, 4]);
        client
            .send_raw(&oversized_header)
            .expect("send oversized header");

        let events = poll_until_events(&mut server, 1).expect("poll oversized disconnect");
        match &events[0] {
            WsServerEvent::Disconnected { reason, .. } => {
                assert!(
                    reason.contains("exceeds limit"),
                    "unexpected reason: {reason}"
                );
            }
            other => panic!("expected Disconnected event, got {other:?}"),
        }
        let close = client.recv_frame(&mut server).expect("recv close 1009");
        assert_eq!(close.opcode, WsOpcode::Close);
        assert_eq!(&close.payload[..2], &CLOSE_MESSAGE_TOO_BIG.to_be_bytes());
    }

    #[test]
    fn websocket_multi_peer_routing_broadcast_and_max_peers_cap() {
        let cfg = WsServerConfig {
            max_peers: 2,
            ..Default::default()
        };
        let mut server = WsNetworkServer::bind(cfg).expect("bind ws server");
        let addr = server.local_addr();

        let k1 = "MTExMTExMTExMTExMTExMQ==";
        let k2 = "MjIyMjIyMjIyMjIyMjIyMg==";
        let mut c1 = TestWsClient::connect(addr, k1).expect("connect c1");
        let e1 = c1.finish_handshake(&mut server, k1).expect("handshake c1");
        let WsServerEvent::Connected { peer_id: p1, .. } = e1[0] else {
            panic!("expected p1 Connected");
        };

        let mut c2 = TestWsClient::connect(addr, k2).expect("connect c2");
        let e2 = c2.finish_handshake(&mut server, k2).expect("handshake c2");
        let WsServerEvent::Connected { peer_id: p2, .. } = e2[0] else {
            panic!("expected p2 Connected");
        };
        assert_eq!(server.peer_ids(), vec![p1, p2]);

        // Third connection exceeds max_peers=2 and gets 503 Service Unavailable.
        let mut c3 = TcpStream::connect(addr).expect("connect c3");
        c3.set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let mut buf = [0u8; 256];
        // One poll can come before the listener has seen the connection.
        let deadline = Instant::now() + Duration::from_secs(5);
        let n = loop {
            let _ = server.poll().expect("poll third connection");
            match c3.read(&mut buf) {
                Err(e)
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                        && Instant::now() < deadline => {}
                read => break read.expect("read 503 response"),
            }
        };
        let resp = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 503 "),
            "expected 503, got {resp}"
        );
        assert_eq!(server.peer_count(), 2);

        // Targeted send reaches only peer 1.
        let targeted = NetPacket::new(NetChannel::ReliableControl, 1, b"only-p1".to_vec());
        server.send(p1, &targeted).expect("send to p1");
        let f1 = c1.recv_frame(&mut server).expect("c1 recv targeted");
        assert_eq!(
            decode_browser_binary(&f1.payload, DEFAULT_WS_MAX_FRAME_BYTES).unwrap(),
            targeted
        );

        // Broadcast reaches both peers.
        let bcast = NetPacket::new(NetChannel::UnreliableSnapshot, 2, b"all-peers".to_vec());
        let delivered = server.broadcast(&bcast).expect("broadcast");
        assert_eq!(delivered, 2);
        let bf1 = c1.recv_frame(&mut server).expect("c1 recv broadcast");
        let bf2 = c2.recv_frame(&mut server).expect("c2 recv broadcast");
        assert_eq!(
            decode_browser_binary(&bf1.payload, DEFAULT_WS_MAX_FRAME_BYTES).unwrap(),
            bcast
        );
        assert_eq!(
            decode_browser_binary(&bf2.payload, DEFAULT_WS_MAX_FRAME_BYTES).unwrap(),
            bcast
        );

        // Debug representation is clean and redacted.
        let dbg = format!("{server:?}");
        assert!(dbg.contains("WsNetworkServer"));
        assert!(dbg.contains("peer_count: 2"));
    }

    #[test]
    fn websocket_fragmented_binary_message_reassembly() {
        let mut server = WsNetworkServer::bind(WsServerConfig::default()).expect("bind ws server");
        let key = "ZnJhZ21lbnR0ZXN0MTIzNA==";
        let mut client = TestWsClient::connect(server.local_addr(), key).expect("connect");
        let _ = client
            .finish_handshake(&mut server, key)
            .expect("handshake");

        let packet = NetPacket::new(
            NetChannel::ReliableControl,
            77,
            b"fragmented-engf-payload-test".to_vec(),
        );
        let engf = encode_browser_binary(&packet, DEFAULT_WS_MAX_FRAME_BYTES).expect("encode");
        let split = engf.len() / 2;

        // First fragment: FIN=0, Binary.
        let frag1 =
            encode_frame_raw(false, WsOpcode::Binary, &engf[..split], Some([1, 2, 3, 4])).unwrap();
        // Interleaved Ping control frame (allowed by RFC 6455 §5.4).
        let ping = encode_masked_frame(WsOpcode::Ping, b"mid", [5, 6, 7, 8]).unwrap();
        // Final fragment: FIN=1, Continuation.
        let frag2 = encode_frame_raw(
            true,
            WsOpcode::Continuation,
            &engf[split..],
            Some([9, 10, 11, 12]),
        )
        .unwrap();

        client.send_raw(&frag1).expect("send frag1");
        client.send_raw(&ping).expect("send ping");
        client.send_raw(&frag2).expect("send frag2");

        let (pong, mut events) = client
            .recv_frame_with_events(&mut server)
            .expect("recv interleaved pong");
        assert_eq!(pong.opcode, WsOpcode::Pong);
        assert_eq!(pong.payload, b"mid");

        if events.is_empty() {
            events.extend(poll_until_events(&mut server, 1).expect("poll reassembled packet"));
        }
        match &events[0] {
            WsServerEvent::Packet {
                packet: got,
                wire_mode,
                ..
            } => {
                assert_eq!(*wire_mode, WsWireMode::Binary);
                assert_eq!(got, &packet);
            }
            other => panic!("expected reassembled Packet, got {other:?}"),
        }
    }

    #[test]
    fn websocket_64bit_extended_length_and_msb_rejection() {
        let cfg = WsServerConfig {
            max_frame_bytes: 128 * 1024,
            ..Default::default()
        };
        let mut server = WsNetworkServer::bind(cfg).expect("bind ws server");
        let key = "NjRiaXRsZW5ndGh0ZXN0MQ==";
        let mut client = TestWsClient::connect(server.local_addr(), key).expect("connect");
        let _ = client
            .finish_handshake(&mut server, key)
            .expect("handshake");

        // Payload > 65535 bytes exercises 64-bit RFC 6455 extended length encoding/decoding.
        let large = NetPacket::new(NetChannel::UnreliableSnapshot, 500, vec![0x5Au8; 70_000]);
        let engf = encode_browser_binary(&large, 128 * 1024).expect("encode 70KB ENGF");
        assert!(engf.len() > usize::from(u16::MAX));
        client
            .send_masked(WsOpcode::Binary, &engf)
            .expect("send 64-bit length frame");
        let events = poll_until_events(&mut server, 1).expect("poll 64-bit length packet");
        match &events[0] {
            WsServerEvent::Packet {
                packet, wire_mode, ..
            } => {
                assert_eq!(*wire_mode, WsWireMode::Binary);
                assert_eq!(packet, &large);
            }
            other => panic!("expected large Packet, got {other:?}"),
        }

        // Unit-check MSB-set 64-bit length rejection per RFC 6455 §5.2.
        let mut bad_msb = vec![0x82, 0x80 | 127];
        bad_msb.extend_from_slice(&(1u64 << 63).to_be_bytes());
        bad_msb.extend_from_slice(&[0, 0, 0, 0]);
        assert!(matches!(
            decode_frame(&bad_msb, MAX_WS_FRAME_BYTES_LIMIT, true),
            Err(WsFrameError::Protocol(_))
        ));
    }

    #[test]
    fn websocket_rejects_invalid_http_upgrade_requests() {
        let mut server = WsNetworkServer::bind(WsServerConfig::default()).expect("bind ws server");
        let addr = server.local_addr();

        // Missing WebSocket headers -> 426 Upgrade Required (version missing) or 400.
        let mut s1 = TcpStream::connect(addr).expect("connect s1");
        s1.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        s1.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut buf = [0u8; 256];
        let mut resp1 = String::new();
        while Instant::now() < deadline {
            let _ = server.poll().unwrap();
            if let Ok(n) = s1.read(&mut buf)
                && n > 0
            {
                resp1.push_str(std::str::from_utf8(&buf[..n]).unwrap());
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            resp1.starts_with("HTTP/1.1 426 "),
            "expected 426 Upgrade Required, got {resp1:?}"
        );

        // Version 13 present, but bad Sec-WebSocket-Key -> 400 Bad Request.
        let mut s2 = TcpStream::connect(addr).expect("connect s2");
        s2.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        s2.write_all(
            b"GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: short\r\n\r\n",
        )
        .unwrap();
        let mut resp2 = String::new();
        let deadline2 = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline2 {
            let _ = server.poll().unwrap();
            if let Ok(n) = s2.read(&mut buf)
                && n > 0
            {
                resp2.push_str(std::str::from_utf8(&buf[..n]).unwrap());
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            resp2.starts_with("HTTP/1.1 400 "),
            "expected 400 Bad Request, got {resp2:?}"
        );
        assert_eq!(server.peer_count(), 0);
    }
}
