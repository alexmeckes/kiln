//! Browser `NetTransport` (`ENGF` v1) framing bridge for `engine_web`.
//!
//! Thin `wasm_bindgen` bindings over `engine_runtime::network::channel` that expose:
//! - Stateless `ENGF` v1 binary (`Uint8Array`) and JSON/base64 frame encoders/decoders
//!   (`encode_net_frame_binary`, `decode_net_frame_binary`, `encode_net_frame_json`,
//!   `decode_net_frame_json`).
//! - Stateful [`WasmFramedChannel`] wrapping [`BrowserFramedTransport`] so browser JS
//!   WebSocket / WebRTC DataChannel hosts can push inbound frames and drain outbound
//!   frames with bounded queues and bit-exact native/`wasm32` framing.
//!
//! All validation and framing logic lives in pure-Rust helpers returning `Result<_, String>`
//! so native `cargo test -p engine_web --lib` exercises every success and error path without
//! requiring a JS runtime.

use crate::error;
use engine_runtime::network::channel::{
    BROWSER_FRAME_HEADER_BYTES, BROWSER_FRAME_MAGIC, BROWSER_FRAME_VERSION, BrowserFramedTransport,
    DEFAULT_MAX_CHANNEL_PACKET_BYTES, DEFAULT_MAX_CHANNEL_QUEUE, NetChannel, NetPacket,
    NetTransport, TransportKind, decode_browser_json,
};
use serde::Serialize;
use serde::ser::SerializeSeq;
use std::collections::VecDeque;
use wasm_bindgen::prelude::*;

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode_into(input: &[u8], out: &mut String) {
    out.clear();
    if input.is_empty() {
        return;
    }
    let encoded_len = input.len().div_ceil(3).saturating_mul(4);
    out.reserve(encoded_len);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(BASE64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
}

#[derive(Serialize)]
struct BorrowedNetPacket<'a> {
    channel: NetChannel,
    seq: u64,
    payload: &'a [u8],
}

#[derive(Serialize)]
struct BorrowedBrowserJsonFrame<'a> {
    version: u8,
    channel: NetChannel,
    seq: u64,
    payload_b64: &'a str,
}

struct OutboundJsonList<'a> {
    pending: &'a VecDeque<String>,
    fresh: &'a [String],
}

impl Serialize for OutboundJsonList<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.pending.len() + self.fresh.len()))?;
        for frame in self.pending {
            seq.serialize_element(frame)?;
        }
        for frame in self.fresh {
            seq.serialize_element(frame)?;
        }
        seq.end()
    }
}

fn serialize_packet_json(channel: NetChannel, seq: u64, payload: &[u8]) -> Result<String, String> {
    let mut buf = Vec::with_capacity(64 + payload.len().saturating_mul(4));
    serde_json::to_writer(
        &mut buf,
        &BorrowedNetPacket {
            channel,
            seq,
            payload,
        },
    )
    .map_err(|e| format!("NetPacket JSON encode failed: {e}"))?;
    Ok(String::from_utf8(buf).expect("serde_json emits valid UTF-8"))
}

pub(crate) fn parse_channel(channel: &str) -> Result<NetChannel, String> {
    match channel {
        "reliable_control" => Ok(NetChannel::ReliableControl),
        "unreliable_input" => Ok(NetChannel::UnreliableInput),
        "unreliable_snapshot" => Ok(NetChannel::UnreliableSnapshot),
        "heartbeat" => Ok(NetChannel::Heartbeat),
        other => Err(format!("Unknown NetChannel '{other}'")),
    }
}

pub(crate) fn transport_kind_name(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::Tcp => "tcp",
        TransportKind::Udp => "udp",
        TransportKind::Memory => "memory",
        TransportKind::BrowserFramed => "browser_framed",
    }
}

pub(crate) fn encode_binary_frame(
    channel: &str,
    seq: u64,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let channel = parse_channel(channel)?;
    if payload.len() > DEFAULT_MAX_CHANNEL_PACKET_BYTES {
        return Err(format!(
            "Browser binary payload length {} exceeds limit {DEFAULT_MAX_CHANNEL_PACKET_BYTES}",
            payload.len()
        ));
    }
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| "Browser binary payload length overflow".to_string())?;
    let mut out = Vec::with_capacity(BROWSER_FRAME_HEADER_BYTES + payload.len());
    out.extend_from_slice(&BROWSER_FRAME_MAGIC);
    out.push(BROWSER_FRAME_VERSION);
    out.push(channel.as_u8());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

pub(crate) fn decode_binary_frame_json(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < BROWSER_FRAME_HEADER_BYTES {
        return Err(format!(
            "Browser binary frame length {} is shorter than header {BROWSER_FRAME_HEADER_BYTES}",
            bytes.len()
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
    if payload_len > DEFAULT_MAX_CHANNEL_PACKET_BYTES {
        return Err(format!(
            "Browser binary frame payload length {payload_len} exceeds limit {DEFAULT_MAX_CHANNEL_PACKET_BYTES}"
        ));
    }
    if bytes.len() != BROWSER_FRAME_HEADER_BYTES + payload_len {
        return Err(format!(
            "Browser binary frame length {} does not match header payload_len {payload_len}",
            bytes.len()
        ));
    }
    serialize_packet_json(channel, seq, &bytes[BROWSER_FRAME_HEADER_BYTES..])
}

pub(crate) fn encode_json_frame(channel: &str, seq: u64, payload: &[u8]) -> Result<String, String> {
    let channel = parse_channel(channel)?;
    if payload.len() > DEFAULT_MAX_CHANNEL_PACKET_BYTES {
        return Err(format!(
            "Browser JSON payload length {} exceeds limit {DEFAULT_MAX_CHANNEL_PACKET_BYTES}",
            payload.len()
        ));
    }
    let mut payload_b64 = String::new();
    base64_encode_into(payload, &mut payload_b64);
    let mut buf = Vec::with_capacity(64 + payload_b64.len());
    serde_json::to_writer(
        &mut buf,
        &BorrowedBrowserJsonFrame {
            version: BROWSER_FRAME_VERSION,
            channel,
            seq,
            payload_b64: &payload_b64,
        },
    )
    .map_err(|e| format!("Browser JSON encode failed: {e}"))?;
    Ok(String::from_utf8(buf).expect("serde_json emits valid UTF-8"))
}

pub(crate) fn decode_json_frame_json(json: &str) -> Result<String, String> {
    let packet = decode_browser_json(json, DEFAULT_MAX_CHANNEL_PACKET_BYTES)?;
    serialize_packet_json(packet.channel, packet.seq, &packet.payload)
}

/// Encodes `(channel, seq, payload)` into a compact 18-byte-header `ENGF` v1 binary frame.
#[wasm_bindgen]
pub fn encode_net_frame_binary(
    channel: &str,
    seq: u64,
    payload: &[u8],
) -> Result<Vec<u8>, JsValue> {
    encode_binary_frame(channel, seq, payload).map_err(error)
}

/// Validates and decodes an `ENGF` v1 binary frame into a JSON `NetPacket` string.
#[wasm_bindgen]
pub fn decode_net_frame_binary(bytes: &[u8]) -> Result<String, JsValue> {
    decode_binary_frame_json(bytes).map_err(error)
}

/// Encodes `(channel, seq, payload)` into a versioned `BrowserJsonFrame` text string.
#[wasm_bindgen]
pub fn encode_net_frame_json(channel: &str, seq: u64, payload: &[u8]) -> Result<String, JsValue> {
    encode_json_frame(channel, seq, payload).map_err(error)
}

/// Validates and decodes a `BrowserJsonFrame` text string into a JSON `NetPacket` string.
#[wasm_bindgen]
pub fn decode_net_frame_json(json: &str) -> Result<String, JsValue> {
    decode_json_frame_json(json).map_err(error)
}

/// Pure-Rust core behind [`WasmFramedChannel`], testable on native hosts.
pub(crate) struct FramedChannelCore {
    transport: BrowserFramedTransport,
    max_queue: usize,
    pending_outbound_binary: VecDeque<Vec<u8>>,
    pending_outbound_json: VecDeque<String>,
}

impl FramedChannelCore {
    pub(crate) fn new() -> Self {
        Self {
            transport: BrowserFramedTransport::default(),
            max_queue: DEFAULT_MAX_CHANNEL_QUEUE,
            pending_outbound_binary: VecDeque::new(),
            pending_outbound_json: VecDeque::new(),
        }
    }

    pub(crate) fn with_bounds(max_queue: usize, max_payload_bytes: usize) -> Result<Self, String> {
        let transport = BrowserFramedTransport::new(max_queue, max_payload_bytes)?;
        Ok(Self {
            transport,
            max_queue,
            pending_outbound_binary: VecDeque::new(),
            pending_outbound_json: VecDeque::new(),
        })
    }

    pub(crate) fn kind(&self) -> &'static str {
        transport_kind_name(self.transport.kind())
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.transport.is_connected()
    }

    pub(crate) fn set_connected(&mut self, connected: bool) {
        self.transport.set_connected(connected);
    }

    pub(crate) fn close(&mut self) -> Result<(), String> {
        self.transport.close()
    }

    pub(crate) fn outbound_len(&self) -> usize {
        self.transport.outbound_len()
            + self.pending_outbound_binary.len()
            + self.pending_outbound_json.len()
    }

    pub(crate) fn inbound_len(&self) -> usize {
        self.transport.inbound_len()
    }

    pub(crate) fn send(&mut self, channel: &str, seq: u64, payload: &[u8]) -> Result<(), String> {
        if self.outbound_len() >= self.max_queue {
            return Err(format!(
                "WasmFramedChannel outbound queue full (limit {})",
                self.max_queue
            ));
        }
        let channel = parse_channel(channel)?;
        self.transport
            .send(NetPacket::new(channel, seq, payload.to_vec()))
    }

    pub(crate) fn recv_json(&mut self) -> Result<Option<String>, String> {
        match self.transport.recv()? {
            Some(packet) => {
                serialize_packet_json(packet.channel, packet.seq, &packet.payload).map(Some)
            }
            None => Ok(None),
        }
    }

    pub(crate) fn push_inbound_binary(&mut self, frame: &[u8]) -> Result<(), String> {
        self.transport.push_inbound_binary(frame)
    }

    pub(crate) fn push_inbound_json(&mut self, json_frame: &str) -> Result<(), String> {
        self.transport.push_inbound_json(json_frame)
    }

    pub(crate) fn take_outbound_binary(&mut self) -> Result<Option<Vec<u8>>, String> {
        if let Some(frame) = self.pending_outbound_binary.pop_front() {
            return Ok(Some(frame));
        }
        if self.transport.outbound_len() == 0 {
            return Ok(None);
        }
        let mut iter = self.transport.take_outbound_binary()?.into_iter();
        let first = iter.next();
        self.pending_outbound_binary.extend(iter);
        Ok(first)
    }

    pub(crate) fn take_outbound_json(&mut self) -> Result<Option<String>, String> {
        if let Some(frame) = self.pending_outbound_json.pop_front() {
            return Ok(Some(frame));
        }
        if self.transport.outbound_len() == 0 {
            return Ok(None);
        }
        let mut iter = self.transport.take_outbound_json()?.into_iter();
        let first = iter.next();
        self.pending_outbound_json.extend(iter);
        Ok(first)
    }

    pub(crate) fn drain_outbound_json(&mut self) -> Result<String, String> {
        if self.pending_outbound_json.is_empty() && self.transport.outbound_len() == 0 {
            return Ok("[]".to_owned());
        }
        let fresh = if self.transport.outbound_len() > 0 {
            self.transport.take_outbound_json()?
        } else {
            Vec::new()
        };
        let estimated: usize = 2 + self
            .pending_outbound_json
            .iter()
            .chain(fresh.iter())
            .map(|s| s.len().saturating_add(16))
            .sum::<usize>();
        let mut buf = Vec::with_capacity(estimated);
        serde_json::to_writer(
            &mut buf,
            &OutboundJsonList {
                pending: &self.pending_outbound_json,
                fresh: &fresh,
            },
        )
        .map_err(|e| format!("Outbound JSON array encode failed: {e}"))?;
        self.pending_outbound_json.clear();
        Ok(String::from_utf8(buf).expect("serde_json emits valid UTF-8"))
    }
}

/// Stateful browser framing queue backed by [`BrowserFramedTransport`].
///
/// Bridges JS WebSocket / WebRTC DataChannel binary (`ENGF` v1) or JSON frames
/// directly into `engine_runtime::network::channel::BrowserFramedTransport`.
#[wasm_bindgen]
pub struct WasmFramedChannel(FramedChannelCore);

impl Default for WasmFramedChannel {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl WasmFramedChannel {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self(FramedChannelCore::new())
    }

    pub fn with_bounds(max_queue: usize, max_payload_bytes: usize) -> Result<Self, JsValue> {
        FramedChannelCore::with_bounds(max_queue, max_payload_bytes)
            .map(Self)
            .map_err(error)
    }

    pub fn kind(&self) -> String {
        self.0.kind().to_owned()
    }

    pub fn is_connected(&self) -> bool {
        self.0.is_connected()
    }

    pub fn set_connected(&mut self, connected: bool) {
        self.0.set_connected(connected);
    }

    pub fn close(&mut self) -> Result<(), JsValue> {
        self.0.close().map_err(error)
    }

    pub fn outbound_len(&self) -> usize {
        self.0.outbound_len()
    }

    pub fn inbound_len(&self) -> usize {
        self.0.inbound_len()
    }

    /// Enqueues a logical packet from the simulation/netcode side for JS wire drain.
    pub fn send(&mut self, channel: &str, seq: u64, payload: &[u8]) -> Result<(), JsValue> {
        self.0.send(channel, seq, payload).map_err(error)
    }

    /// Pops the next decoded inbound packet as a JSON `NetPacket` string, or `undefined`.
    pub fn recv_json(&mut self) -> Result<Option<String>, JsValue> {
        self.0.recv_json().map_err(error)
    }

    /// Feeds an inbound `ENGF` v1 binary wire frame from JS into the transport queue.
    pub fn push_inbound_binary(&mut self, frame: &[u8]) -> Result<(), JsValue> {
        self.0.push_inbound_binary(frame).map_err(error)
    }

    /// Feeds an inbound `BrowserJsonFrame` wire string from JS into the transport queue.
    pub fn push_inbound_json(&mut self, json_frame: &str) -> Result<(), JsValue> {
        self.0.push_inbound_json(json_frame).map_err(error)
    }

    /// Drains one outbound `ENGF` v1 binary wire frame (`Uint8Array`) for `socket.send(...)`.
    pub fn take_outbound_binary(&mut self) -> Result<Option<Vec<u8>>, JsValue> {
        self.0.take_outbound_binary().map_err(error)
    }

    /// Drains one outbound `BrowserJsonFrame` wire string for `socket.send(...)`.
    pub fn take_outbound_json(&mut self) -> Result<Option<String>, JsValue> {
        self.0.take_outbound_json().map_err(error)
    }

    /// Drains all queued outbound `BrowserJsonFrame` strings as a JSON array of strings.
    pub fn drain_outbound_json(&mut self) -> Result<String, JsValue> {
        self.0.drain_outbound_json().map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_runtime::network::channel::{
        BROWSER_FRAME_HEADER_BYTES, BROWSER_FRAME_MAGIC, BROWSER_FRAME_VERSION,
    };

    #[test]
    fn binary_codec_matches_exact_engf_v1_golden_layout() {
        // Golden vector 1: reliable_control, seq = 0x0102_0304_0506_0708, payload = b"kiln"
        let seq = 0x0102_0304_0506_0708u64;
        let payload = b"kiln";
        let frame = encode_binary_frame("reliable_control", seq, payload).unwrap();
        let expected: Vec<u8> = vec![
            b'E', b'N', b'G', b'F', // magic
            1,    // version
            1,    // NetChannel::ReliableControl
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, // seq (big-endian u64)
            0x00, 0x00, 0x00, 0x04, // payload_len = 4 (big-endian u32)
            b'k', b'i', b'l', b'n', // payload
        ];
        assert_eq!(frame.len(), BROWSER_FRAME_HEADER_BYTES + payload.len());
        assert_eq!(&frame[0..4], &BROWSER_FRAME_MAGIC);
        assert_eq!(frame[4], BROWSER_FRAME_VERSION);
        assert_eq!(frame, expected);

        let decoded_json = decode_binary_frame_json(&frame).unwrap();
        let packet: NetPacket = serde_json::from_str(&decoded_json).unwrap();
        assert_eq!(packet.channel, NetChannel::ReliableControl);
        assert_eq!(packet.seq, seq);
        assert_eq!(packet.payload, payload);

        // Verify all 4 channels wire IDs & round-trip.
        for (name, wire_id, expected_channel) in [
            ("reliable_control", 1u8, NetChannel::ReliableControl),
            ("unreliable_input", 2u8, NetChannel::UnreliableInput),
            ("unreliable_snapshot", 3u8, NetChannel::UnreliableSnapshot),
            ("heartbeat", 4u8, NetChannel::Heartbeat),
        ] {
            let encoded = encode_binary_frame(name, 42, &[wire_id, 0xff]).unwrap();
            assert_eq!(encoded[5], wire_id);
            let decoded: NetPacket =
                serde_json::from_str(&decode_binary_frame_json(&encoded).unwrap()).unwrap();
            assert_eq!(decoded.channel, expected_channel);
            assert_eq!(decoded.seq, 42);
            assert_eq!(decoded.payload, vec![wire_id, 0xff]);
        }
    }

    #[test]
    fn json_codec_round_trips_all_byte_values_and_rejects_corrupt_frames() {
        let all_bytes: Vec<u8> = (0u8..=255u8).collect();
        let encoded =
            encode_json_frame("unreliable_snapshot", 9007199254740991, &all_bytes).unwrap();
        let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["channel"], "unreliable_snapshot");
        assert_eq!(value["seq"], 9007199254740991u64);

        let decoded: NetPacket =
            serde_json::from_str(&decode_json_frame_json(&encoded).unwrap()).unwrap();
        assert_eq!(decoded.channel, NetChannel::UnreliableSnapshot);
        assert_eq!(decoded.seq, 9007199254740991);
        assert_eq!(decoded.payload, all_bytes);

        // Empty payload on heartbeat produces empty base64 string.
        let hb = encode_json_frame("heartbeat", 0, &[]).unwrap();
        assert_eq!(
            hb,
            r#"{"version":1,"channel":"heartbeat","seq":0,"payload_b64":""}"#
        );
        let hb_decoded: NetPacket =
            serde_json::from_str(&decode_json_frame_json(&hb).unwrap()).unwrap();
        assert_eq!(hb_decoded, NetPacket::new(NetChannel::Heartbeat, 0, vec![]));

        // Reject invalid channels, corrupt binary headers, and bad JSON/base64.
        assert!(encode_binary_frame("unknown_channel", 1, b"x").is_err());
        assert!(encode_json_frame("unknown_channel", 1, b"x").is_err());
        assert!(decode_binary_frame_json(b"ENGF").is_err());
        assert!(
            decode_json_frame_json(
                r#"{"version":2,"channel":"heartbeat","seq":0,"payload_b64":""}"#
            )
            .is_err()
        );
        assert!(
            decode_json_frame_json(
                r#"{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"AB=="}"#
            )
            .is_err()
        );
        assert!(
            decode_json_frame_json(
                r#"{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"","extra":1}"#
            )
            .is_err()
        );
    }

    #[test]
    fn wasm_framed_channel_bridges_binary_and_json_queues_with_strict_bounds() {
        let mut client = FramedChannelCore::with_bounds(2, 32).unwrap();
        let mut peer = FramedChannelCore::with_bounds(2, 32).unwrap();
        assert_eq!(client.kind(), "browser_framed");
        assert!(client.is_connected());

        // Binary bridge: client -> wire ENGF -> peer -> recv_json.
        client.send("reliable_control", 1, b"join").unwrap();
        client.send("unreliable_input", 2, b"move").unwrap();
        assert_eq!(client.outbound_len(), 2);

        // Queue limit enforced (including while partially drained).
        assert!(client.send("heartbeat", 3, b"").is_err());
        let first_wire = client.take_outbound_binary().unwrap().unwrap();
        assert_eq!(client.outbound_len(), 1);
        // Oversized payload rejected.
        assert!(client.send("unreliable_snapshot", 3, &[0u8; 33]).is_err());

        let second_wire = client.take_outbound_binary().unwrap().unwrap();
        assert_eq!(client.outbound_len(), 0);
        assert!(client.take_outbound_binary().unwrap().is_none());

        peer.push_inbound_binary(&first_wire).unwrap();
        peer.push_inbound_binary(&second_wire).unwrap();
        assert_eq!(peer.inbound_len(), 2);
        // Inbound queue bound enforced.
        assert!(peer.push_inbound_binary(&first_wire).is_err());

        let r1: NetPacket = serde_json::from_str(&peer.recv_json().unwrap().unwrap()).unwrap();
        let r2: NetPacket = serde_json::from_str(&peer.recv_json().unwrap().unwrap()).unwrap();
        assert_eq!(
            r1,
            NetPacket::new(NetChannel::ReliableControl, 1, b"join".to_vec())
        );
        assert_eq!(
            r2,
            NetPacket::new(NetChannel::UnreliableInput, 2, b"move".to_vec())
        );
        assert!(peer.recv_json().unwrap().is_none());

        // JSON bridge: peer -> drain_outbound_json / take_outbound_json -> client -> recv_json.
        peer.send("unreliable_snapshot", 10, &[0x00, 0x7f, 0xff])
            .unwrap();
        peer.send("heartbeat", 11, &[]).unwrap();
        let drained_array: Vec<String> =
            serde_json::from_str(&peer.drain_outbound_json().unwrap()).unwrap();
        assert_eq!(drained_array.len(), 2);
        assert_eq!(peer.outbound_len(), 0);

        for frame in &drained_array {
            client.push_inbound_json(frame).unwrap();
        }
        let c1: NetPacket = serde_json::from_str(&client.recv_json().unwrap().unwrap()).unwrap();
        let c2: NetPacket = serde_json::from_str(&client.recv_json().unwrap().unwrap()).unwrap();
        assert_eq!(
            c1,
            NetPacket::new(NetChannel::UnreliableSnapshot, 10, vec![0x00, 0x7f, 0xff])
        );
        assert_eq!(c2, NetPacket::new(NetChannel::Heartbeat, 11, vec![]));

        // Single-step take_outbound_json + disconnect/close semantics.
        peer.send("heartbeat", 12, b"ok").unwrap();
        let single = peer.take_outbound_json().unwrap().unwrap();
        assert!(peer.take_outbound_json().unwrap().is_none());
        client.push_inbound_json(&single).unwrap();

        client.set_connected(false);
        assert!(!client.is_connected());
        assert!(client.send("heartbeat", 13, &[]).is_err());
        // Inbound frames already buffered can still be drained after disconnect/close.
        client.close().unwrap();
        let c3: NetPacket = serde_json::from_str(&client.recv_json().unwrap().unwrap()).unwrap();
        assert_eq!(
            c3,
            NetPacket::new(NetChannel::Heartbeat, 12, b"ok".to_vec())
        );

        // Happy-path smoke through WasmFramedChannel wrapper itself (no JsValue error created).
        let mut wasm = WasmFramedChannel::new();
        assert_eq!(wasm.kind(), "browser_framed");
        wasm.send("heartbeat", 99, b"hi").ok().unwrap();
        let bin = wasm.take_outbound_binary().ok().unwrap().unwrap();
        wasm.push_inbound_binary(&bin).ok().unwrap();
        let got: NetPacket =
            serde_json::from_str(&wasm.recv_json().ok().unwrap().unwrap()).unwrap();
        assert_eq!(
            got,
            NetPacket::new(NetChannel::Heartbeat, 99, b"hi".to_vec())
        );
    }

    #[test]
    fn zero_copy_codecs_match_runtime_reference_bit_for_bit() {
        use engine_runtime::network::channel::{
            decode_browser_binary, encode_browser_binary, encode_browser_json,
        };
        let payloads: [&[u8]; 6] = [
            b"",
            b"a",
            b"ab",
            b"abc",
            b"kiln-net",
            &[0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff],
        ];
        for (channel_name, channel) in [
            ("reliable_control", NetChannel::ReliableControl),
            ("unreliable_input", NetChannel::UnreliableInput),
            ("unreliable_snapshot", NetChannel::UnreliableSnapshot),
            ("heartbeat", NetChannel::Heartbeat),
        ] {
            for (i, payload) in payloads.iter().enumerate() {
                let seq = (i as u64) * 1000 + 7;
                let packet = NetPacket::new(channel, seq, payload.to_vec());
                let ref_bin =
                    encode_browser_binary(&packet, DEFAULT_MAX_CHANNEL_PACKET_BYTES).unwrap();
                let fast_bin = encode_binary_frame(channel_name, seq, payload).unwrap();
                assert_eq!(fast_bin, ref_bin);

                let ref_decoded =
                    decode_browser_binary(&ref_bin, DEFAULT_MAX_CHANNEL_PACKET_BYTES).unwrap();
                let ref_decoded_json = serde_json::to_string(&ref_decoded).unwrap();
                let fast_decoded_json = decode_binary_frame_json(&fast_bin).unwrap();
                assert_eq!(fast_decoded_json, ref_decoded_json);

                let ref_json =
                    encode_browser_json(&packet, DEFAULT_MAX_CHANNEL_PACKET_BYTES).unwrap();
                let fast_json = encode_json_frame(channel_name, seq, payload).unwrap();
                assert_eq!(fast_json, ref_json);
                assert_eq!(
                    decode_json_frame_json(&fast_json).unwrap(),
                    ref_decoded_json
                );
            }
        }
    }

    #[test]
    fn drain_outbound_json_empty_fast_path_and_mixed_queue_order() {
        let mut core = FramedChannelCore::new();
        // Empty fast path returns exact "[]" without touching serializer queues.
        assert_eq!(core.drain_outbound_json().unwrap(), "[]");

        // Send 2 frames, pop 1 via take_outbound_json (leaving 1 in pending_outbound_json),
        // then send 2 more (sitting in transport) and drain all in strict FIFO order.
        core.send("reliable_control", 1, b"one").unwrap();
        core.send("unreliable_input", 2, b"two").unwrap();
        let first = core.take_outbound_json().unwrap().unwrap();
        assert!(first.contains("\"seq\":1"));
        assert_eq!(core.outbound_len(), 1);

        core.send("unreliable_snapshot", 3, b"three").unwrap();
        core.send("heartbeat", 4, b"four").unwrap();
        assert_eq!(core.outbound_len(), 3);

        let drained: Vec<String> =
            serde_json::from_str(&core.drain_outbound_json().unwrap()).unwrap();
        assert_eq!(drained.len(), 3);
        let seqs: Vec<u64> = drained
            .iter()
            .map(|frame| {
                let pkt: NetPacket =
                    serde_json::from_str(&decode_json_frame_json(frame).unwrap()).unwrap();
                pkt.seq
            })
            .collect();
        assert_eq!(seqs, vec![2, 3, 4]);
        assert_eq!(core.outbound_len(), 0);
        assert_eq!(core.drain_outbound_json().unwrap(), "[]");
    }
}
