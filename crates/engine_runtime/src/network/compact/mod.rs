//! Versioned compact binary network state protocol and nearby interest filtering.
//!
//! Replaces full-checkpoint JSON serialization on steady-state network ticks with
//! bounded, MTU-safe (`<= 1,200` byte) binary state packets carrying:
//! - Cached entity/peer/action index tables (`CompactLayoutTable`, sent once per
//!   `scene_revision` / `ownership_epoch`).
//! - Moving platforms (position, smallest-three quaternion, optional velocity).
//! - Platform-relative character/peer riders (zero world-space drift on turning
//!   or tilting decks).
//! - Distance-filtered nearby dynamic entities within `interest_radius`.
//! - Compact indexed `peer_last_actions` for held remote input prediction.

mod codec;
mod export;
mod import;
mod wire;

#[cfg(test)]
mod tests;

pub(crate) use import::apply_compact_state_to_world;

use super::{Actions, MAX_PEERS, valid_peer, validate_actions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 2-byte binary magic prefix for [`CompactWorldState`] wire packets.
pub const COMPACT_STATE_MAGIC: [u8; 2] = *b"KC";
/// 2-byte binary magic prefix for [`CompactLayoutTable`] wire packets.
pub const COMPACT_LAYOUT_MAGIC: [u8; 2] = *b"KL";
/// Current wire format version for compact network state.
pub const COMPACT_STATE_VERSION: u8 = 1;
/// MTU-safe maximum UDP datagram size in bytes (matches `udp::MAX_UDP_PACKET_BYTES`).
pub const MAX_COMPACT_UDP_BYTES: usize = 1200;
/// Maximum compact state payload bytes inside a single MTU-safe UDP datagram
/// (`MAX_COMPACT_UDP_BYTES - 24` bytes for `UdpHeader`).
pub const MAX_COMPACT_UDP_PAYLOAD_BYTES: usize = MAX_COMPACT_UDP_BYTES - 24;

pub(super) const MAX_COMPACT_PLATFORMS: usize = 128;
pub(super) const MAX_COMPACT_RIDERS: usize = 128;
pub(super) const MAX_COMPACT_DYNAMIC_ENTITIES: usize = 256;
pub(super) const MAX_COMPACT_ACTIONS_PER_PEER: usize = 64;
pub(super) const MAX_COMPACT_LAYOUT_BYTES: usize = 512 * 1024;

/// Compact index lookup table sent once per `(scene_revision, ownership_epoch)` and
/// cached on both server and client so steady-state packets never repeat UUIDs,
/// peer names, or action names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactLayoutTable {
    pub version: u8,
    pub scene_revision: String,
    pub ownership_epoch: u64,
    /// Compact `u16` entity index -> canonical entity UUID string (sorted).
    pub entities: Vec<String>,
    /// Compact `u8` peer index -> peer slot name (sorted).
    pub peers: Vec<String>,
    /// Compact `u8` action index -> registered action name (sorted).
    pub actions: Vec<String>,
}

impl CompactLayoutTable {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != COMPACT_STATE_VERSION {
            return Err(format!(
                "Unsupported compact layout version {}",
                self.version
            ));
        }
        if self.scene_revision.is_empty() || self.scene_revision.len() > 128 {
            return Err("Compact layout scene_revision out of bounds".into());
        }
        if self.entities.len() > usize::from(u16::MAX) {
            return Err("Compact layout exceeds u16 entity index capacity".into());
        }
        if self.peers.len() > MAX_PEERS {
            return Err(format!("Compact layout exceeds MAX_PEERS ({MAX_PEERS})"));
        }
        if self.actions.len() > usize::from(u8::MAX) {
            return Err("Compact layout exceeds u8 action index capacity".into());
        }
        if !self.entities.windows(2).all(|w| w[0] < w[1]) {
            return Err("Compact layout entities must be strictly sorted and unique".into());
        }
        if !self.peers.windows(2).all(|w| w[0] < w[1]) || self.peers.iter().any(|p| !valid_peer(p))
        {
            return Err("Compact layout peers must be valid, strictly sorted, and unique".into());
        }
        if !self.actions.windows(2).all(|w| w[0] < w[1])
            || self
                .actions
                .iter()
                .any(|a| a.is_empty() || a.len() > 96 || a.chars().any(char::is_control))
        {
            return Err("Compact layout actions must be valid, strictly sorted, and unique".into());
        }
        Ok(())
    }

    #[inline]
    pub fn entity_id(&self, idx: u16) -> Option<&str> {
        self.entities.get(usize::from(idx)).map(String::as_str)
    }

    #[inline]
    pub fn entity_index(&self, id: &str) -> Option<u16> {
        self.entities
            .binary_search_by(|entry| entry.as_str().cmp(id))
            .ok()
            .and_then(|idx| u16::try_from(idx).ok())
    }

    #[inline]
    pub fn peer_name(&self, idx: u8) -> Option<&str> {
        self.peers.get(usize::from(idx)).map(String::as_str)
    }

    #[inline]
    pub fn peer_index(&self, peer: &str) -> Option<u8> {
        self.peers
            .binary_search_by(|entry| entry.as_str().cmp(peer))
            .ok()
            .and_then(|idx| u8::try_from(idx).ok())
    }

    #[inline]
    pub fn action_name(&self, idx: u8) -> Option<&str> {
        self.actions.get(usize::from(idx)).map(String::as_str)
    }

    #[inline]
    pub fn action_index(&self, action: &str) -> Option<u8> {
        self.actions
            .binary_search_by(|entry| entry.as_str().cmp(action))
            .ok()
            .and_then(|idx| u8::try_from(idx).ok())
    }
}

/// Compact authoritative state of one moving or rotating/tilting platform.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactPlatformState {
    pub entity_idx: u16,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linear_velocity: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angular_velocity: Option<[f32; 3]>,
}

/// Compact authoritative state of one character/peer rider, stored platform-relative
/// when attached to or parented under a platform so deck motion never induces drift.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactRiderState {
    pub entity_idx: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_idx: Option<u16>,
    pub position: [f32; 3],
    pub yaw: f32,
    pub grounded: bool,
    #[serde(default)]
    pub vertical_velocity: f32,
    #[serde(default)]
    pub ride_velocity: [f32; 3],
}

/// Compact authoritative state of one nearby dynamic entity or projectile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactEntityState {
    pub entity_idx: u16,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linear_velocity: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angular_velocity: Option<[f32; 3]>,
}

/// Compact indexed action value inside [`CompactWorldState::peer_last_actions`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactActionValue {
    pub action_idx: u8,
    pub value: f32,
}

/// Compact authoritative world state snapshot for a single simulation tick, encoded
/// strictly within one MTU-safe UDP datagram (`<= 1,200` bytes).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactWorldState {
    pub version: u8,
    pub tick: u64,
    pub ownership_epoch: u64,
    pub presentation_epoch: u64,
    pub state_hash_prefix: [u8; 8],
    pub platforms: Vec<CompactPlatformState>,
    pub riders: Vec<CompactRiderState>,
    pub dynamic_entities: Vec<CompactEntityState>,
    pub peer_last_actions: Vec<(u8, Vec<CompactActionValue>)>,
}

impl CompactWorldState {
    /// Reconstructs the string-keyed `peer_last_actions` map using `layout`.
    pub fn decode_peer_last_actions(
        &self,
        layout: &CompactLayoutTable,
    ) -> Result<BTreeMap<String, Actions>, String> {
        let mut out = BTreeMap::new();
        for (peer_idx, entries) in &self.peer_last_actions {
            let peer = layout
                .peer_name(*peer_idx)
                .ok_or_else(|| format!("Unknown compact peer index {peer_idx}"))?;
            let mut actions = Actions::new();
            for entry in entries {
                let name = layout
                    .action_name(entry.action_idx)
                    .ok_or_else(|| format!("Unknown compact action index {}", entry.action_idx))?;
                actions.insert(name.to_owned(), entry.value);
            }
            validate_actions(&actions)?;
            if !actions.is_empty() {
                out.insert(peer.to_owned(), actions);
            }
        }
        Ok(out)
    }
}

/// Returns `true` if `bytes` begins with the binary [`COMPACT_STATE_MAGIC`] header.
#[inline]
pub fn is_compact_state_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && bytes[0..2] == COMPACT_STATE_MAGIC && bytes[2] == COMPACT_STATE_VERSION
}

/// Formats an 8-byte state hash prefix as 16 lowercase hexadecimal characters.
pub fn format_hash_prefix_hex(prefix: &[u8; 8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(16);
    for &b in prefix {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[inline]
pub(super) fn is_zero_vec3(v: [f32; 3]) -> bool {
    v[0].abs() <= 1e-6 && v[1].abs() <= 1e-6 && v[2].abs() <= 1e-6
}

#[inline]
pub(super) fn is_identity_quat(q: [f32; 4]) -> bool {
    let n = normalize_quat(q);
    n[0].abs() <= 1e-6
        && n[1].abs() <= 1e-6
        && n[2].abs() <= 1e-6
        && (n[3].abs() - 1.0).abs() <= 1e-5
}

#[inline]
pub(super) fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let quat = glam::Quat::from_array(q);
    let len_sq = quat.length_squared();
    if len_sq.is_finite() && len_sq > 1e-8 {
        quat.normalize().to_array()
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[inline]
pub(super) fn heading_yaw(q: [f32; 4]) -> f32 {
    let len_sq = q[1] * q[1] + q[3] * q[3];
    if !len_sq.is_finite() || len_sq <= 1e-8 {
        return 0.0;
    }
    let inv = 1.0 / libm::sqrtf(len_sq);
    let mut x = q[3] * inv;
    let mut y = q[1] * inv;
    if x < 0.0 {
        x = -x;
        y = -y;
    }
    2.0 * libm::atan2f(y, x)
}

#[inline]
pub(super) fn wrap_yaw(mut yaw: f32) -> f32 {
    if !yaw.is_finite() {
        return 0.0;
    }
    let tau = core::f32::consts::TAU;
    yaw = libm::remainderf(yaw, tau);
    if yaw > core::f32::consts::PI {
        yaw -= tau;
    } else if yaw < -core::f32::consts::PI {
        yaw += tau;
    }
    yaw
}
