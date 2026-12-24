//! Unified, cross-platform multiplayer transport abstraction (`NetTransport`).
//!
//! Compiles unconditionally on both native and `wasm32` targets with zero external
//! networking crates:
//! - [`NetTransport`] trait with [`TransportKind`], [`NetChannel`], and [`NetPacket`].
//! - [`MemoryNetTransport`]: deterministic bounded in-memory loopback pair for
//!   cross-platform unit/integration tests and local co-op harnesses.
//! - [`BrowserFramedTransport`] + compact binary (`ENGF`) and JSON/base64 codecs for
//!   browser JavaScript WebSocket / WebRTC DataChannel bridges.
//! - Native [`TcpTransportAdapter`] (wrapping [`super::transport::NativeNetworkClient`])
//!   and [`UdpTransportAdapter`] (wrapping [`super::udp::UdpNetworkClient`]) under
//!   `#[cfg(not(target_arch = "wasm32"))]`.

use super::MAX_STATE_BYTES;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

/// 4-byte magic prefix for compact `BrowserFramed` binary envelopes.
pub const BROWSER_FRAME_MAGIC: [u8; 4] = *b"ENGF";
/// Current `BrowserFramed` binary & JSON envelope version.
pub const BROWSER_FRAME_VERSION: u8 = 1;
/// Fixed binary header size: `magic(4) + version(1) + channel(1) + seq(8) + payload_len(4)`.
pub const BROWSER_FRAME_HEADER_BYTES: usize = 18;
/// Default maximum buffered packets in a `MemoryNetTransport` or `BrowserFramedTransport` queue.
pub const DEFAULT_MAX_CHANNEL_QUEUE: usize = 1024;
/// Default maximum single packet payload size (`MAX_STATE_BYTES`).
pub const DEFAULT_MAX_CHANNEL_PACKET_BYTES: usize = MAX_STATE_BYTES;

/// Identifies the underlying concrete transport implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Tcp,
    Udp,
    Memory,
    BrowserFramed,
}

/// Logical delivery channel shared across native TCP/UDP and browser transports.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetChannel {
    ReliableControl = 1,
    UnreliableInput = 2,
    UnreliableSnapshot = 3,
    Heartbeat = 4,
}

impl NetChannel {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(byte: u8) -> Result<Self, String> {
        match byte {
            1 => Ok(Self::ReliableControl),
            2 => Ok(Self::UnreliableInput),
            3 => Ok(Self::UnreliableSnapshot),
            4 => Ok(Self::Heartbeat),
            _ => Err(format!("Unknown NetChannel wire id {byte}")),
        }
    }
}

/// A framed logical packet exchanged across any [`NetTransport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetPacket {
    pub channel: NetChannel,
    pub seq: u64,
    pub payload: Vec<u8>,
}

impl NetPacket {
    pub fn new(channel: NetChannel, seq: u64, payload: Vec<u8>) -> Self {
        Self {
            channel,
            seq,
            payload,
        }
    }

    pub fn from_json<T: Serialize>(
        channel: NetChannel,
        seq: u64,
        value: &T,
    ) -> Result<Self, String> {
        let payload =
            serde_json::to_vec(value).map_err(|e| format!("NetPacket JSON encode failed: {e}"))?;
        Ok(Self {
            channel,
            seq,
            payload,
        })
    }

    pub fn decode_json<T: for<'de> Deserialize<'de>>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.payload)
            .map_err(|e| format!("NetPacket JSON decode failed: {e}"))
    }
}

/// Unified transport interface shared across native TCP/UDP, deterministic memory
/// loopbacks, and browser JS WebSocket/WebRTC bridges.
pub trait NetTransport {
    fn kind(&self) -> TransportKind;
    fn is_connected(&self) -> bool;
    fn send(&mut self, packet: NetPacket) -> Result<(), String>;
    fn recv(&mut self) -> Result<Option<NetPacket>, String>;
    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// MemoryNetTransport: deterministic bounded loopback pair (native + wasm32)
// ---------------------------------------------------------------------------

struct MemoryLink {
    a_to_b: VecDeque<NetPacket>,
    b_to_a: VecDeque<NetPacket>,
    max_queue: usize,
    max_payload_bytes: usize,
    closed: bool,
}

#[derive(Clone, Copy)]
enum MemorySide {
    A,
    B,
}

/// Deterministic bounded in-memory loopback transport endpoint.
///
/// Works identically on native and `wasm32` targets without opening OS sockets.
pub struct MemoryNetTransport {
    link: Arc<Mutex<MemoryLink>>,
    side: MemorySide,
}

impl MemoryNetTransport {
    /// Creates a connected pair of bounded in-memory endpoints `(a, b)`.
    pub fn pair(max_queue: usize, max_payload_bytes: usize) -> Result<(Self, Self), String> {
        if max_queue == 0 || max_queue > 65_536 {
            return Err("MemoryNetTransport max_queue must be within 1..=65536".into());
        }
        if max_payload_bytes == 0 || max_payload_bytes > MAX_STATE_BYTES {
            return Err(format!(
                "MemoryNetTransport max_payload_bytes must be within 1..={MAX_STATE_BYTES}"
            ));
        }
        let link = Arc::new(Mutex::new(MemoryLink {
            a_to_b: VecDeque::new(),
            b_to_a: VecDeque::new(),
            max_queue,
            max_payload_bytes,
            closed: false,
        }));
        Ok((
            Self {
                link: Arc::clone(&link),
                side: MemorySide::A,
            },
            Self {
                link,
                side: MemorySide::B,
            },
        ))
    }

    /// Creates a connected pair with default queue and payload bounds.
    pub fn default_pair() -> (Self, Self) {
        Self::pair(DEFAULT_MAX_CHANNEL_QUEUE, DEFAULT_MAX_CHANNEL_PACKET_BYTES)
            .expect("default bounds are valid")
    }

    pub fn pending_inbound(&self) -> usize {
        let Ok(guard) = self.link.lock() else {
            return 0;
        };
        match self.side {
            MemorySide::A => guard.b_to_a.len(),
            MemorySide::B => guard.a_to_b.len(),
        }
    }
}

impl NetTransport for MemoryNetTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Memory
    }

    fn is_connected(&self) -> bool {
        self.link.lock().is_ok_and(|guard| !guard.closed)
    }

    fn send(&mut self, packet: NetPacket) -> Result<(), String> {
        let mut guard = self
            .link
            .lock()
            .map_err(|_| "MemoryNetTransport lock poisoned".to_string())?;
        if guard.closed {
            return Err("MemoryNetTransport is closed".into());
        }
        if packet.payload.len() > guard.max_payload_bytes {
            return Err(format!(
                "Packet payload length {} exceeds MemoryNetTransport limit {}",
                packet.payload.len(),
                guard.max_payload_bytes
            ));
        }
        let max_queue = guard.max_queue;
        let queue = match self.side {
            MemorySide::A => &mut guard.a_to_b,
            MemorySide::B => &mut guard.b_to_a,
        };
        if queue.len() >= max_queue {
            return Err(format!(
                "MemoryNetTransport outbound queue full (limit {max_queue})"
            ));
        }
        queue.push_back(packet);
        Ok(())
    }

    fn recv(&mut self) -> Result<Option<NetPacket>, String> {
        let mut guard = self
            .link
            .lock()
            .map_err(|_| "MemoryNetTransport lock poisoned".to_string())?;
        let queue = match self.side {
            MemorySide::A => &mut guard.b_to_a,
            MemorySide::B => &mut guard.a_to_b,
        };
        Ok(queue.pop_front())
    }

    fn close(&mut self) -> Result<(), String> {
        let mut guard = self
            .link
            .lock()
            .map_err(|_| "MemoryNetTransport lock poisoned".to_string())?;
        guard.closed = true;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// ImpairedNetTransport: deterministic seeded bad-network wrapper (native + wasm32)
// ---------------------------------------------------------------------------

/// Basis-point denominator (100.00% = 10_000 bps).
pub const IMPAIRMENT_BPS_SCALE: u16 = 10_000;
/// Maximum number of packets queued in flight inside an [`ImpairedNetTransport`].
pub const MAX_IMPAIRED_IN_FLIGHT: usize = 65_536;

/// Seeded bad-network impairment parameters for one transport direction.
///
/// Use two [`ImpairedNetTransport`] endpoints (e.g. via [`ImpairedNetTransport::memory_pair`])
/// for full-duplex links: `one_way_delay_ms = 75` and `jitter_ms = 15` per direction
/// yields a 150 ms RTT with 30 ms RTT jitter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkImpairmentConfig {
    pub seed: u64,
    pub one_way_delay_ms: u32,
    pub jitter_ms: u32,
    pub loss_bps: u16,
    pub duplicate_bps: u16,
    pub reorder_bps: u16,
}

impl NetworkImpairmentConfig {
    /// Series target internet profile: 150 ms RTT (75 ms one-way), 30 ms RTT jitter
    /// (15 ms one-way), 2% packet loss (`200` bps), plus mild duplicate/reorder rates.
    pub fn target_internet(seed: u64) -> Self {
        Self {
            seed,
            one_way_delay_ms: 75,
            jitter_ms: 15,
            loss_bps: 200,
            duplicate_bps: 25,
            reorder_bps: 100,
        }
    }

    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    pub fn with_loss_bps(mut self, loss_bps: u16) -> Self {
        self.loss_bps = loss_bps;
        self
    }

    pub fn with_duplicate_bps(mut self, duplicate_bps: u16) -> Self {
        self.duplicate_bps = duplicate_bps;
        self
    }

    pub fn with_reorder_bps(mut self, reorder_bps: u16) -> Self {
        self.reorder_bps = reorder_bps;
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.loss_bps > IMPAIRMENT_BPS_SCALE {
            return Err(format!(
                "NetworkImpairmentConfig loss_bps {} exceeds {IMPAIRMENT_BPS_SCALE}",
                self.loss_bps
            ));
        }
        if self.duplicate_bps > IMPAIRMENT_BPS_SCALE {
            return Err(format!(
                "NetworkImpairmentConfig duplicate_bps {} exceeds {IMPAIRMENT_BPS_SCALE}",
                self.duplicate_bps
            ));
        }
        if self.reorder_bps > IMPAIRMENT_BPS_SCALE {
            return Err(format!(
                "NetworkImpairmentConfig reorder_bps {} exceeds {IMPAIRMENT_BPS_SCALE}",
                self.reorder_bps
            ));
        }
        Ok(())
    }
}

/// Deterministic delivery counters recorded by [`ImpairedNetTransport`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpairmentStats {
    pub sent: u64,
    pub delivered: u64,
    pub dropped: u64,
    pub duplicated: u64,
    pub reordered: u64,
}

struct ScheduledPacket {
    packet: NetPacket,
    send_order: u64,
    is_duplicate: bool,
}

/// Deterministic, virtual-clock bad-network wrapper over any [`NetTransport`].
///
/// Injects seeded one-way delay, jitter, loss, duplication, and reordering on
/// outbound sends using pure integer SplitMix64 PRNG math and an explicit virtual
/// millisecond clock (`advance_ms` / `set_time_ms`) so tests never sleep.
pub struct ImpairedNetTransport<T: NetTransport> {
    inner: T,
    config: NetworkImpairmentConfig,
    rng_state: u64,
    now_ms: u64,
    next_send_order: u64,
    next_tie_breaker: u64,
    highest_delivered_order: u64,
    scheduled: BTreeMap<(u64, u64), ScheduledPacket>,
    stats: ImpairmentStats,
}

fn splitmix64_next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl<T: NetTransport> ImpairedNetTransport<T> {
    pub fn new(inner: T, config: NetworkImpairmentConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            inner,
            config,
            rng_state: config.seed ^ 0xA076_1D64_78BD_642F,
            now_ms: 0,
            next_send_order: 0,
            next_tie_breaker: 0,
            highest_delivered_order: 0,
            scheduled: BTreeMap::new(),
            stats: ImpairmentStats::default(),
        })
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn config(&self) -> NetworkImpairmentConfig {
        self.config
    }

    pub fn stats(&self) -> ImpairmentStats {
        self.stats
    }

    pub fn in_flight(&self) -> usize {
        self.scheduled.len()
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    pub fn into_inner(self) -> T {
        self.inner
    }

    /// Advances the virtual clock by `delta_ms` and flushes all packets due at or
    /// before the new timestamp into the inner transport.
    pub fn advance_ms(&mut self, delta_ms: u64) -> Result<usize, String> {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        self.flush_due()
    }

    /// Sets the virtual clock to `now_ms` (monotonic; rejects backwards jumps) and
    /// flushes all packets due at or before `now_ms`.
    pub fn set_time_ms(&mut self, now_ms: u64) -> Result<usize, String> {
        if now_ms < self.now_ms {
            return Err(format!(
                "ImpairedNetTransport virtual clock cannot move backwards ({now_ms} < {})",
                self.now_ms
            ));
        }
        self.now_ms = now_ms;
        self.flush_due()
    }

    /// Delivers every scheduled packet whose delivery time is `<= now_ms` into the
    /// inner transport in deterministic `(deliver_at_ms, tie_breaker)` order.
    pub fn flush_due(&mut self) -> Result<usize, String> {
        let mut flushed = 0usize;
        while let Some((&(deliver_at_ms, _), _)) = self.scheduled.first_key_value() {
            if deliver_at_ms > self.now_ms {
                break;
            }
            let Some((_, entry)) = self.scheduled.pop_first() else {
                break;
            };
            self.inner.send(entry.packet)?;
            self.stats.delivered = self.stats.delivered.saturating_add(1);
            if !entry.is_duplicate {
                if entry.send_order < self.highest_delivered_order {
                    self.stats.reordered = self.stats.reordered.saturating_add(1);
                } else {
                    self.highest_delivered_order = entry.send_order;
                }
            }
            flushed += 1;
        }
        Ok(flushed)
    }

    fn next_u64(&mut self) -> u64 {
        splitmix64_next(&mut self.rng_state)
    }

    fn draw_bps(&mut self, bps: u16) -> bool {
        if bps == 0 {
            return false;
        }
        if bps >= IMPAIRMENT_BPS_SCALE {
            return true;
        }
        (self.next_u64() % u64::from(IMPAIRMENT_BPS_SCALE)) < u64::from(bps)
    }

    fn sample_one_way_delay_ms(&mut self) -> u64 {
        let base = u64::from(self.config.one_way_delay_ms);
        let jitter = u64::from(self.config.jitter_ms);
        if jitter == 0 {
            return base;
        }
        let span = jitter + 1;
        let offset = self.next_u64() % span;
        let half = jitter / 2;
        if base >= half {
            base - half + offset
        } else {
            offset
        }
    }

    fn schedule_packet(
        &mut self,
        deliver_at_ms: u64,
        packet: NetPacket,
        send_order: u64,
        is_duplicate: bool,
    ) -> Result<(), String> {
        if self.scheduled.len() >= MAX_IMPAIRED_IN_FLIGHT {
            return Err(format!(
                "ImpairedNetTransport in-flight queue full (limit {MAX_IMPAIRED_IN_FLIGHT})"
            ));
        }
        self.next_tie_breaker = self.next_tie_breaker.saturating_add(1);
        let key = (deliver_at_ms, self.next_tie_breaker);
        self.scheduled.insert(
            key,
            ScheduledPacket {
                packet,
                send_order,
                is_duplicate,
            },
        );
        Ok(())
    }
}

impl ImpairedNetTransport<MemoryNetTransport> {
    /// Creates a full-duplex impaired in-memory link with independent directional
    /// impairment configurations `(a_to_b, b_to_a)`.
    pub fn memory_pair(
        a_to_b: NetworkImpairmentConfig,
        b_to_a: NetworkImpairmentConfig,
    ) -> Result<(Self, Self), String> {
        a_to_b.validate()?;
        b_to_a.validate()?;
        let (a, b) = MemoryNetTransport::default_pair();
        Ok((Self::new(a, a_to_b)?, Self::new(b, b_to_a)?))
    }
}

impl<T: NetTransport> NetTransport for ImpairedNetTransport<T> {
    fn kind(&self) -> TransportKind {
        self.inner.kind()
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    fn send(&mut self, packet: NetPacket) -> Result<(), String> {
        if !self.inner.is_connected() {
            return self.inner.send(packet);
        }
        self.stats.sent = self.stats.sent.saturating_add(1);
        if self.draw_bps(self.config.loss_bps) {
            self.stats.dropped = self.stats.dropped.saturating_add(1);
            return Ok(());
        }
        self.next_send_order = self.next_send_order.saturating_add(1);
        let send_order = self.next_send_order;
        let mut delay_ms = self.sample_one_way_delay_ms();
        if self.draw_bps(self.config.reorder_bps) {
            let reorder_window = u64::from(self.config.jitter_ms)
                .max(u64::from(self.config.one_way_delay_ms))
                .max(20);
            let extra = 1 + (self.next_u64() % reorder_window);
            delay_ms = delay_ms.saturating_add(extra);
        }
        let deliver_at_ms = self.now_ms.saturating_add(delay_ms);
        if self.draw_bps(self.config.duplicate_bps) {
            self.stats.duplicated = self.stats.duplicated.saturating_add(1);
            let dup_window = u64::from(self.config.jitter_ms).max(5) + 1;
            let dup_extra = self.next_u64() % dup_window;
            self.schedule_packet(
                deliver_at_ms.saturating_add(dup_extra),
                packet.clone(),
                send_order,
                true,
            )?;
        }
        self.schedule_packet(deliver_at_ms, packet, send_order, false)?;
        self.flush_due()?;
        Ok(())
    }

    fn recv(&mut self) -> Result<Option<NetPacket>, String> {
        self.flush_due()?;
        self.inner.recv()
    }

    fn flush(&mut self) -> Result<(), String> {
        self.flush_due()?;
        self.inner.flush()
    }

    fn close(&mut self) -> Result<(), String> {
        self.inner.close()
    }
}

// ---------------------------------------------------------------------------
// BrowserFramedTransport & cross-platform binary/JSON codecs (native + wasm32)
// ---------------------------------------------------------------------------

/// JSON text envelope for browser JS WebSocket / WebRTC text-channel bridges.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserJsonFrame {
    pub version: u8,
    pub channel: NetChannel,
    pub seq: u64,
    pub payload_b64: String,
}

/// Encodes a [`NetPacket`] into the compact 18-byte-header `ENGF` binary format
/// suitable for WebSocket `ArrayBuffer` / WebRTC binary DataChannel frames.
pub fn encode_browser_binary(
    packet: &NetPacket,
    max_payload_bytes: usize,
) -> Result<Vec<u8>, String> {
    let limit = max_payload_bytes.min(MAX_STATE_BYTES);
    if packet.payload.len() > limit {
        return Err(format!(
            "Browser binary payload length {} exceeds limit {limit}",
            packet.payload.len()
        ));
    }
    let payload_len = u32::try_from(packet.payload.len())
        .map_err(|_| "Browser binary payload length overflow".to_string())?;
    let mut out = Vec::with_capacity(BROWSER_FRAME_HEADER_BYTES + packet.payload.len());
    out.extend_from_slice(&BROWSER_FRAME_MAGIC);
    out.push(BROWSER_FRAME_VERSION);
    out.push(packet.channel.as_u8());
    out.extend_from_slice(&packet.seq.to_be_bytes());
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(&packet.payload);
    Ok(out)
}

/// Decodes and validates a compact `ENGF` binary browser frame into a [`NetPacket`].
pub fn decode_browser_binary(bytes: &[u8], max_payload_bytes: usize) -> Result<NetPacket, String> {
    if bytes.len() < BROWSER_FRAME_HEADER_BYTES {
        return Err(format!(
            "Browser binary frame length {} is shorter than header {}",
            bytes.len(),
            BROWSER_FRAME_HEADER_BYTES
        ));
    }
    if bytes[0..4] != BROWSER_FRAME_MAGIC {
        return Err("Invalid BrowserFramed binary magic".into());
    }
    let version = bytes[4];
    if version != BROWSER_FRAME_VERSION {
        return Err(format!("Unsupported BrowserFramed version {version}"));
    }
    let channel = NetChannel::from_u8(bytes[5])?;
    let seq = u64::from_be_bytes([
        bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13],
    ]);
    let payload_len = u32::from_be_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]) as usize;
    let limit = max_payload_bytes.min(MAX_STATE_BYTES);
    if payload_len > limit {
        return Err(format!(
            "Browser binary frame payload length {payload_len} exceeds limit {limit}"
        ));
    }
    if bytes.len() != BROWSER_FRAME_HEADER_BYTES + payload_len {
        return Err(format!(
            "Browser binary frame length {} does not match header payload_len {payload_len}",
            bytes.len()
        ));
    }
    Ok(NetPacket {
        channel,
        seq,
        payload: bytes[BROWSER_FRAME_HEADER_BYTES..].to_vec(),
    })
}

/// Encodes a [`NetPacket`] into a JSON text frame carrying a standard RFC 4648 base64 payload.
pub fn encode_browser_json(packet: &NetPacket, max_payload_bytes: usize) -> Result<String, String> {
    let limit = max_payload_bytes.min(MAX_STATE_BYTES);
    if packet.payload.len() > limit {
        return Err(format!(
            "Browser JSON payload length {} exceeds limit {limit}",
            packet.payload.len()
        ));
    }
    let frame = BrowserJsonFrame {
        version: BROWSER_FRAME_VERSION,
        channel: packet.channel,
        seq: packet.seq,
        payload_b64: base64_encode(&packet.payload),
    };
    serde_json::to_string(&frame).map_err(|e| format!("Browser JSON encode failed: {e}"))
}

/// Decodes and validates a JSON text frame produced by [`encode_browser_json`].
pub fn decode_browser_json(text: &str, max_payload_bytes: usize) -> Result<NetPacket, String> {
    let limit = max_payload_bytes.min(MAX_STATE_BYTES);
    let max_b64 = limit.div_ceil(3).saturating_mul(4);
    if text.len() > max_b64.saturating_add(256) {
        return Err("Browser JSON frame exceeds bounded size".into());
    }
    let frame: BrowserJsonFrame =
        serde_json::from_str(text).map_err(|e| format!("Browser JSON decode failed: {e}"))?;
    if frame.version != BROWSER_FRAME_VERSION {
        return Err(format!(
            "Unsupported BrowserFramed JSON version {}",
            frame.version
        ));
    }
    let payload = base64_decode(&frame.payload_b64)?;
    if payload.len() > limit {
        return Err(format!(
            "Browser JSON decoded payload length {} exceeds limit {limit}",
            payload.len()
        ));
    }
    Ok(NetPacket {
        channel: frame.channel,
        seq: frame.seq,
        payload,
    })
}

/// Queue-backed browser WebSocket / WebRTC DataChannel framing bridge.
///
/// Rust simulation/netcode sends and receives [`NetPacket`] via [`NetTransport`],
/// while the JS host drains outbound frames (`take_outbound_binary` / `take_outbound_json`)
/// and feeds inbound frames (`push_inbound_binary` / `push_inbound_json`).
pub struct BrowserFramedTransport {
    connected: bool,
    max_queue: usize,
    max_payload_bytes: usize,
    outbound: VecDeque<NetPacket>,
    inbound: VecDeque<NetPacket>,
}

impl BrowserFramedTransport {
    pub fn new(max_queue: usize, max_payload_bytes: usize) -> Result<Self, String> {
        if max_queue == 0 || max_queue > 65_536 {
            return Err("BrowserFramedTransport max_queue must be within 1..=65536".into());
        }
        if max_payload_bytes == 0 || max_payload_bytes > MAX_STATE_BYTES {
            return Err(format!(
                "BrowserFramedTransport max_payload_bytes must be within 1..={MAX_STATE_BYTES}"
            ));
        }
        Ok(Self {
            connected: true,
            max_queue,
            max_payload_bytes,
            outbound: VecDeque::new(),
            inbound: VecDeque::new(),
        })
    }

    pub fn set_connected(&mut self, connected: bool) {
        self.connected = connected;
    }

    pub fn outbound_len(&self) -> usize {
        self.outbound.len()
    }

    pub fn inbound_len(&self) -> usize {
        self.inbound.len()
    }

    pub fn take_outbound_binary(&mut self) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::with_capacity(self.outbound.len());
        while let Some(packet) = self.outbound.pop_front() {
            out.push(encode_browser_binary(&packet, self.max_payload_bytes)?);
        }
        Ok(out)
    }

    pub fn take_outbound_json(&mut self) -> Result<Vec<String>, String> {
        let mut out = Vec::with_capacity(self.outbound.len());
        while let Some(packet) = self.outbound.pop_front() {
            out.push(encode_browser_json(&packet, self.max_payload_bytes)?);
        }
        Ok(out)
    }

    pub fn push_inbound_binary(&mut self, frame: &[u8]) -> Result<(), String> {
        if self.inbound.len() >= self.max_queue {
            return Err(format!(
                "BrowserFramedTransport inbound queue full (limit {})",
                self.max_queue
            ));
        }
        let packet = decode_browser_binary(frame, self.max_payload_bytes)?;
        self.inbound.push_back(packet);
        Ok(())
    }

    pub fn push_inbound_json(&mut self, json_frame: &str) -> Result<(), String> {
        if self.inbound.len() >= self.max_queue {
            return Err(format!(
                "BrowserFramedTransport inbound queue full (limit {})",
                self.max_queue
            ));
        }
        let packet = decode_browser_json(json_frame, self.max_payload_bytes)?;
        self.inbound.push_back(packet);
        Ok(())
    }
}

impl Default for BrowserFramedTransport {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CHANNEL_QUEUE, DEFAULT_MAX_CHANNEL_PACKET_BYTES)
            .expect("default bounds are valid")
    }
}

impl NetTransport for BrowserFramedTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::BrowserFramed
    }

    fn is_connected(&self) -> bool {
        self.connected
    }

    fn send(&mut self, packet: NetPacket) -> Result<(), String> {
        if !self.connected {
            return Err("BrowserFramedTransport is disconnected".into());
        }
        if packet.payload.len() > self.max_payload_bytes {
            return Err(format!(
                "Packet payload length {} exceeds BrowserFramedTransport limit {}",
                packet.payload.len(),
                self.max_payload_bytes
            ));
        }
        if self.outbound.len() >= self.max_queue {
            return Err(format!(
                "BrowserFramedTransport outbound queue full (limit {})",
                self.max_queue
            ));
        }
        self.outbound.push_back(packet);
        Ok(())
    }

    fn recv(&mut self) -> Result<Option<NetPacket>, String> {
        Ok(self.inbound.pop_front())
    }

    fn close(&mut self) -> Result<(), String> {
        self.connected = false;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Zero-dependency RFC 4648 base64 codec for BrowserJsonFrame
// ---------------------------------------------------------------------------

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub(crate) fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("Invalid base64 payload length".into());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let last_chunk = (idx + 1) * 4 == bytes.len();
        let a = base64_val(chunk[0]).ok_or("Invalid base64 character")?;
        let b = base64_val(chunk[1]).ok_or("Invalid base64 character")?;
        let pad_c = chunk[2] == b'=';
        let pad_d = chunk[3] == b'=';
        if (pad_c || pad_d) && !last_chunk {
            return Err("Base64 padding is only valid in the final quantum".into());
        }
        if pad_c && !pad_d {
            return Err("Invalid base64 padding".into());
        }
        let c = if pad_c {
            0
        } else {
            base64_val(chunk[2]).ok_or("Invalid base64 character")?
        };
        let d = if pad_d {
            0
        } else {
            base64_val(chunk[3]).ok_or("Invalid base64 character")?
        };
        if pad_c && (b & 0x0f) != 0 {
            return Err("Non-canonical base64 padding bits".into());
        }
        if !pad_c && pad_d && (c & 0x03) != 0 {
            return Err("Non-canonical base64 padding bits".into());
        }
        out.push((a << 2) | (b >> 4));
        if !pad_c {
            out.push((b << 4) | (c >> 2));
        }
        if !pad_d {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Native TCP & UDP NetTransport adapters (compiled only outside wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native_adapters {
    use super::*;
    use crate::network::transport::{NativeNetworkClient, WireRequest};
    use crate::network::udp::{UdpChannel, UdpControlMessage, UdpInputDatagram, UdpNetworkClient};
    use std::time::Instant;

    impl From<UdpChannel> for NetChannel {
        fn from(channel: UdpChannel) -> Self {
            match channel {
                UdpChannel::ReliableControl => Self::ReliableControl,
                UdpChannel::UnreliableInput => Self::UnreliableInput,
                UdpChannel::UnreliableSnapshot => Self::UnreliableSnapshot,
                UdpChannel::Heartbeat => Self::Heartbeat,
            }
        }
    }

    impl From<NetChannel> for UdpChannel {
        fn from(channel: NetChannel) -> Self {
            match channel {
                NetChannel::ReliableControl => Self::ReliableControl,
                NetChannel::UnreliableInput => Self::UnreliableInput,
                NetChannel::UnreliableSnapshot => Self::UnreliableSnapshot,
                NetChannel::Heartbeat => Self::Heartbeat,
            }
        }
    }

    /// [`NetTransport`] adapter over the persistent framed TCP [`NativeNetworkClient`].
    ///
    /// Expects `NetPacket.payload` to contain JSON-encoded [`WireRequest`] bytes and
    /// enqueues the matching JSON-encoded [`crate::network::transport::WireResponse`]
    /// bytes for [`NetTransport::recv`].
    pub struct TcpTransportAdapter {
        client: NativeNetworkClient,
        connected: bool,
        inbound: VecDeque<NetPacket>,
    }

    impl TcpTransportAdapter {
        pub fn new(client: NativeNetworkClient) -> Self {
            Self {
                client,
                connected: true,
                inbound: VecDeque::new(),
            }
        }

        pub fn client(&self) -> &NativeNetworkClient {
            &self.client
        }

        pub fn client_mut(&mut self) -> &mut NativeNetworkClient {
            &mut self.client
        }

        pub fn into_inner(self) -> NativeNetworkClient {
            self.client
        }
    }

    impl NetTransport for TcpTransportAdapter {
        fn kind(&self) -> TransportKind {
            TransportKind::Tcp
        }

        fn is_connected(&self) -> bool {
            self.connected
        }

        fn send(&mut self, packet: NetPacket) -> Result<(), String> {
            if !self.connected {
                return Err("TcpTransportAdapter is closed".into());
            }
            let request: WireRequest = serde_json::from_slice(&packet.payload)
                .map_err(|e| format!("TCP NetPacket payload must be WireRequest JSON: {e}"))?;
            let response = match self.client.request(&request) {
                Ok(resp) => resp,
                Err(err) => {
                    self.connected = false;
                    return Err(err);
                }
            };
            let payload = serde_json::to_vec(&response)
                .map_err(|e| format!("TCP WireResponse encode failed: {e}"))?;
            self.inbound.push_back(NetPacket {
                channel: packet.channel,
                seq: packet.seq,
                payload,
            });
            Ok(())
        }

        fn recv(&mut self) -> Result<Option<NetPacket>, String> {
            Ok(self.inbound.pop_front())
        }

        fn close(&mut self) -> Result<(), String> {
            self.connected = false;
            Ok(())
        }
    }

    /// [`NetTransport`] adapter over the non-blocking [`UdpNetworkClient`].
    ///
    /// Dispatches outbound [`NetChannel::UnreliableInput`] (`UdpInputDatagram` JSON),
    /// [`NetChannel::ReliableControl`] (`UdpControlMessage` JSON), and
    /// [`NetChannel::Heartbeat`], and surfaces received controls & snapshots via
    /// [`NetTransport::flush`] / [`NetTransport::recv`].
    pub struct UdpTransportAdapter {
        client: UdpNetworkClient,
        inbound: VecDeque<NetPacket>,
        recv_seq: u64,
    }

    impl UdpTransportAdapter {
        pub fn new(client: UdpNetworkClient) -> Self {
            Self {
                client,
                inbound: VecDeque::new(),
                recv_seq: 0,
            }
        }

        pub fn client(&self) -> &UdpNetworkClient {
            &self.client
        }

        pub fn client_mut(&mut self) -> &mut UdpNetworkClient {
            &mut self.client
        }

        pub fn into_inner(self) -> UdpNetworkClient {
            self.client
        }

        /// Pumps the underlying non-blocking UDP socket at an explicit timestamp `now`
        /// and buffers any decoded control/snapshot packets for [`NetTransport::recv`].
        pub fn pump_at(&mut self, now: Instant) -> Result<usize, String> {
            let processed = self.client.pump_once(now)?;
            for control in self.client.take_controls() {
                self.recv_seq = self.recv_seq.saturating_add(1);
                self.inbound.push_back(NetPacket::from_json(
                    NetChannel::ReliableControl,
                    self.recv_seq,
                    &control,
                )?);
            }
            for snapshot in self.client.take_snapshots() {
                self.recv_seq = self.recv_seq.saturating_add(1);
                self.inbound.push_back(NetPacket::from_json(
                    NetChannel::UnreliableSnapshot,
                    self.recv_seq,
                    &snapshot,
                )?);
            }
            Ok(processed)
        }
    }

    impl NetTransport for UdpTransportAdapter {
        fn kind(&self) -> TransportKind {
            TransportKind::Udp
        }

        fn is_connected(&self) -> bool {
            self.client.is_connected()
        }

        fn send(&mut self, packet: NetPacket) -> Result<(), String> {
            match packet.channel {
                NetChannel::UnreliableInput => {
                    let input: UdpInputDatagram = packet.decode_json()?;
                    self.client.send_input(&input)?;
                    Ok(())
                }
                NetChannel::ReliableControl => {
                    let control: UdpControlMessage = packet.decode_json()?;
                    self.client.send_control(&control, Instant::now())?;
                    Ok(())
                }
                NetChannel::Heartbeat => {
                    self.client.send_heartbeat()?;
                    Ok(())
                }
                NetChannel::UnreliableSnapshot => {
                    Err("UdpTransportAdapter client cannot send host snapshot packets".into())
                }
            }
        }

        fn recv(&mut self) -> Result<Option<NetPacket>, String> {
            if self.inbound.is_empty() {
                let _ = self.pump_at(Instant::now())?;
            }
            Ok(self.inbound.pop_front())
        }

        fn flush(&mut self) -> Result<(), String> {
            let _ = self.pump_at(Instant::now())?;
            Ok(())
        }

        fn close(&mut self) -> Result<(), String> {
            if self.client.is_connected() {
                let _ = self.client.leave(Instant::now())?;
            }
            Ok(())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native_adapters::{TcpTransportAdapter, UdpTransportAdapter};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_net_transport_round_trips_channels_enforces_bounds_and_closes_cleanly() {
        let (mut a, mut b) = MemoryNetTransport::pair(2, 64).unwrap();
        assert_eq!(a.kind(), TransportKind::Memory);
        assert_eq!(b.kind(), TransportKind::Memory);
        assert!(a.is_connected() && b.is_connected());

        let p1 = NetPacket::new(NetChannel::ReliableControl, 1, b"join".to_vec());
        let p2 = NetPacket::new(NetChannel::UnreliableInput, 2, b"move".to_vec());
        a.send(p1.clone()).unwrap();
        a.send(p2.clone()).unwrap();
        assert_eq!(b.pending_inbound(), 2);

        // Queue capacity bound is enforced.
        let p3 = NetPacket::new(NetChannel::Heartbeat, 3, vec![]);
        assert!(a.send(p3).is_err());

        // Oversized payload is rejected.
        assert!(
            b.send(NetPacket::new(
                NetChannel::ReliableControl,
                1,
                vec![0u8; 65]
            ))
            .is_err()
        );

        assert_eq!(b.recv().unwrap(), Some(p1));
        assert_eq!(b.recv().unwrap(), Some(p2));
        assert_eq!(b.recv().unwrap(), None);

        // Bidirectional send before close, then drain after close.
        let reply = NetPacket::new(NetChannel::UnreliableSnapshot, 9, b"snap".to_vec());
        b.send(reply.clone()).unwrap();
        a.close().unwrap();
        assert!(!a.is_connected());
        assert!(!b.is_connected());
        assert!(
            b.send(NetPacket::new(NetChannel::Heartbeat, 10, vec![]))
                .is_err()
        );
        assert_eq!(a.recv().unwrap(), Some(reply));
        assert_eq!(a.recv().unwrap(), None);
    }

    #[test]
    fn impaired_net_transport_is_seed_deterministic_and_tracks_impairment_stats() {
        let cfg = NetworkImpairmentConfig::target_internet(0x00C0_FFEE_1234);
        assert_eq!(cfg.one_way_delay_ms, 75);
        assert_eq!(cfg.jitter_ms, 15);
        assert_eq!(cfg.loss_bps, 200);
        assert!(cfg.validate().is_ok());

        let run_once = |seed: u64| {
            let c = NetworkImpairmentConfig::target_internet(seed)
                .with_loss_bps(800)
                .with_duplicate_bps(400)
                .with_reorder_bps(1200);
            let (mut tx, mut rx) =
                ImpairedNetTransport::memory_pair(c, NetworkImpairmentConfig::default()).unwrap();
            let mut arrivals = Vec::new();
            for seq in 1..=200u64 {
                tx.send(NetPacket::new(
                    NetChannel::UnreliableInput,
                    seq,
                    seq.to_le_bytes().to_vec(),
                ))
                .unwrap();
                tx.advance_ms(16).unwrap();
                while let Some(pkt) = rx.recv().unwrap() {
                    arrivals.push((tx.now_ms(), pkt.seq));
                }
            }
            // Drain all remaining in-flight packets.
            tx.advance_ms(1000).unwrap();
            while let Some(pkt) = rx.recv().unwrap() {
                arrivals.push((tx.now_ms(), pkt.seq));
            }
            assert_eq!(tx.in_flight(), 0);
            (arrivals, tx.stats())
        };

        let (arr_a, stats_a) = run_once(42);
        let (arr_b, stats_b) = run_once(42);
        let (arr_c, stats_c) = run_once(43);

        assert_eq!(arr_a, arr_b, "identical seeds must produce exact arrivals");
        assert_eq!(stats_a, stats_b, "identical seeds must produce exact stats");
        assert_ne!(arr_a, arr_c, "distinct seeds should diverge");
        assert_eq!(stats_a.sent, 200);
        assert!(stats_a.dropped > 0, "expected packet drops");
        assert!(stats_a.duplicated > 0, "expected packet duplicates");
        assert!(stats_a.reordered > 0, "expected packet reorders");
        assert_eq!(
            stats_a.delivered,
            stats_a.sent - stats_a.dropped + stats_a.duplicated
        );
        assert_eq!(arr_a.len() as u64, stats_a.delivered);
        assert!(stats_c.sent == 200);
    }

    #[test]
    fn impaired_net_transport_respects_delay_bounds_and_rejects_invalid_config() {
        assert!(
            NetworkImpairmentConfig {
                loss_bps: 10_001,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            NetworkImpairmentConfig {
                duplicate_bps: 10_001,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            NetworkImpairmentConfig {
                reorder_bps: 10_001,
                ..Default::default()
            }
            .validate()
            .is_err()
        );

        let cfg = NetworkImpairmentConfig {
            seed: 7,
            one_way_delay_ms: 75,
            jitter_ms: 15,
            loss_bps: 0,
            duplicate_bps: 0,
            reorder_bps: 0,
        };
        let (mut tx, mut rx) =
            ImpairedNetTransport::memory_pair(cfg, NetworkImpairmentConfig::default()).unwrap();
        let pkt = NetPacket::new(NetChannel::UnreliableInput, 1, b"hello".to_vec());
        tx.send(pkt.clone()).unwrap();
        // Minimum possible delay is 75 - 7 = 68 ms.
        tx.advance_ms(67).unwrap();
        assert_eq!(rx.recv().unwrap(), None);
        assert_eq!(tx.in_flight(), 1);
        // Maximum possible delay is 75 + 8 = 83 ms.
        tx.advance_ms(16).unwrap();
        assert_eq!(tx.now_ms(), 83);
        assert_eq!(rx.recv().unwrap(), Some(pkt));
        assert_eq!(tx.in_flight(), 0);
        assert!(tx.set_time_ms(80).is_err());
    }

    #[test]
    fn browser_framed_binary_and_json_round_trip_all_byte_values_and_reject_corrupt_frames() {
        let all_bytes: Vec<u8> = (0u8..=255u8).collect();
        let samples = [
            NetPacket::new(NetChannel::Heartbeat, 0, vec![]),
            NetPacket::new(NetChannel::ReliableControl, 1, vec![0x42]),
            NetPacket::new(NetChannel::UnreliableInput, 2, vec![0x00, 0xff]),
            NetPacket::new(NetChannel::UnreliableSnapshot, u64::MAX - 7, all_bytes),
        ];

        let mut client = BrowserFramedTransport::new(16, 4096).unwrap();
        let mut server = BrowserFramedTransport::new(16, 4096).unwrap();
        assert_eq!(client.kind(), TransportKind::BrowserFramed);
        assert!(client.is_connected());

        for packet in &samples {
            client.send(packet.clone()).unwrap();
        }
        assert_eq!(client.outbound_len(), samples.len());
        let wire_bin = client.take_outbound_binary().unwrap();
        assert_eq!(client.outbound_len(), 0);
        for frame in &wire_bin {
            server.push_inbound_binary(frame).unwrap();
        }
        for expected in &samples {
            assert_eq!(server.recv().unwrap().as_ref(), Some(expected));
        }
        assert_eq!(server.recv().unwrap(), None);

        // JSON text framing round-trip (with base64 binary payload fidelity).
        for packet in &samples {
            server.send(packet.clone()).unwrap();
        }
        let wire_json = server.take_outbound_json().unwrap();
        for text in &wire_json {
            client.push_inbound_json(text).unwrap();
        }
        for expected in &samples {
            assert_eq!(client.recv().unwrap().as_ref(), Some(expected));
        }

        // Corrupt binary frames are rejected deterministically.
        assert!(decode_browser_binary(b"short", 4096).is_err());
        let mut bad_magic = wire_bin[1].clone();
        bad_magic[0] = b'X';
        assert!(decode_browser_binary(&bad_magic, 4096).is_err());
        let mut bad_ver = wire_bin[1].clone();
        bad_ver[4] = 99;
        assert!(decode_browser_binary(&bad_ver, 4096).is_err());
        let mut bad_chan = wire_bin[1].clone();
        bad_chan[5] = 77;
        assert!(decode_browser_binary(&bad_chan, 4096).is_err());
        let mut truncated = wire_bin[3].clone();
        truncated.pop();
        assert!(decode_browser_binary(&truncated, 4096).is_err());
        assert!(decode_browser_binary(&wire_bin[3], 64).is_err());

        // Corrupt JSON/base64 frames are rejected deterministically.
        assert!(
            decode_browser_json(
                r#"{"version":2,"channel":"heartbeat","seq":0,"payload_b64":""}"#,
                4096
            )
            .is_err()
        );
        assert!(
            decode_browser_json(
                r#"{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"!!!"}"#,
                4096
            )
            .is_err()
        );
        assert!(
            decode_browser_json(
                r#"{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"AB=="}"#,
                4096
            )
            .is_err()
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_tcp_and_udp_transport_adapters_round_trip_over_loopback() {
        use crate::Simulation;
        use crate::network::transport::{
            NativeClientConfig, NativeNetworkClient, NativeNetworkHost, NativeTransportConfig,
            WireRequest, WireResponse,
        };
        use crate::network::udp::{
            UdpControlMessage, UdpInputDatagram, UdpNetworkClient, UdpNetworkHost,
            UdpSnapshotDatagram, UdpTransportConfig,
        };
        use crate::network::{Actions, NETWORK_OWNER, NetworkPlugin, NetworkServer};
        use engine_core::{EngineBuilder, Transform};
        use serde_json::json;
        use std::collections::BTreeMap;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};
        use std::time::{Duration, Instant};

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "f1000000-0000-4000-8000-000000000000",
            "label": "NetTransport adapter fixture",
            "entities": {
                "f1000000-0000-4000-8000-000000000001": {
                    "label": "Alice",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                }
            }
        }))
        .unwrap();
        let mut builder = EngineBuilder::new();
        builder
            .set_application_identity(&engine_core::canonical_hash(&"channel-adapter-v1").unwrap())
            .unwrap();
        builder.add_plugin(NetworkPlugin).unwrap();
        builder
            .register_action("move_x", "Move", -1.0, 1.0)
            .unwrap();
        let sim = Simulation::from_builder(builder, scene.clone(), 11).unwrap();
        let ticket = "0123456789abcdef0123456789abcdef0123456789abcdef".to_string();
        let tickets = BTreeMap::from([("alice".to_string(), ticket.clone())]);
        let server = NetworkServer::new(sim, "session-channel-1".into(), tickets.clone()).unwrap();

        // 1. TCP adapter round-trip over live loopback NativeNetworkHost.
        let mut tcp_host =
            NativeNetworkHost::bind(server, scene, 11, NativeTransportConfig::default()).unwrap();
        let host_addr = tcp_host.local_addr();
        let handle = std::thread::spawn(move || {
            for _ in 0..200 {
                if tcp_host.pump_once().unwrap() > 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let raw_tcp =
            NativeNetworkClient::connect(host_addr, NativeClientConfig::default()).unwrap();
        let mut tcp = TcpTransportAdapter::new(raw_tcp);
        assert_eq!(tcp.kind(), TransportKind::Tcp);
        assert!(tcp.is_connected());
        tcp.send(
            NetPacket::from_json(NetChannel::ReliableControl, 1, &WireRequest::Bootstrap).unwrap(),
        )
        .unwrap();
        let resp_pkt = tcp.recv().unwrap().expect("TCP bootstrap reply");
        let wire_resp: WireResponse = resp_pkt.decode_json().unwrap();
        assert!(matches!(wire_resp, WireResponse::Bootstrap(_)));
        tcp.close().unwrap();
        assert!(!tcp.is_connected());
        handle.join().unwrap();

        // 2. UDP adapter round-trip over live loopback UdpNetworkHost.
        let udp_cfg = UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
        let mut udp_host = UdpNetworkHost::bind("session-udp-1".into(), tickets, udp_cfg).unwrap();
        let udp_addr = udp_host.local_addr();
        let raw_udp =
            UdpNetworkClient::connect(udp_addr, "alice".into(), Duration::from_millis(50)).unwrap();
        let mut udp = UdpTransportAdapter::new(raw_udp);
        assert_eq!(udp.kind(), TransportKind::Udp);
        assert!(!udp.is_connected());

        let now = Instant::now();
        udp.send(
            NetPacket::from_json(
                NetChannel::ReliableControl,
                1,
                &UdpControlMessage::JoinRequest {
                    peer: "alice".into(),
                    ticket,
                },
            )
            .unwrap(),
        )
        .unwrap();
        for _ in 0..50 {
            let _ = udp_host.pump_once(now).unwrap();
            let _ = udp.pump_at(now).unwrap();
            if udp.is_connected() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(udp.is_connected());
        let join_pkt = udp
            .recv()
            .unwrap()
            .expect("UDP JoinAccepted control packet");
        let join_msg: UdpControlMessage = join_pkt.decode_json().unwrap();
        assert!(matches!(join_msg, UdpControlMessage::JoinAccepted { .. }));

        // Client sends input via NetTransport, host receives and replies with snapshot.
        let input = UdpInputDatagram {
            tick: 1,
            actions: Actions::from([("move_x".into(), 1.0)]),
            recent_inputs: vec![],
        };
        udp.send(NetPacket::from_json(NetChannel::UnreliableInput, 2, &input).unwrap())
            .unwrap();
        for _ in 0..50 {
            let _ = udp_host.pump_once(now).unwrap();
            if !udp_host.poll_inputs().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        udp_host
            .broadcast_snapshot(&UdpSnapshotDatagram {
                tick: 1,
                state_hash: "0".repeat(64),
                payload: b"ok".to_vec(),
            })
            .unwrap();
        let mut snap_received = None;
        for _ in 0..50 {
            if let Some(pkt) = udp.recv().unwrap()
                && pkt.channel == NetChannel::UnreliableSnapshot
            {
                snap_received = Some(pkt.decode_json::<UdpSnapshotDatagram>().unwrap());
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(snap_received.expect("UDP snapshot packet").tick, 1);
        udp.close().unwrap();
        assert!(!udp.is_connected());
    }
}
