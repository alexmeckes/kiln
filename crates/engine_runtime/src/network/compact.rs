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

use super::{Actions, MAX_PEERS, NetworkOwner, NetworkServer, valid_peer, validate_actions};
use engine_core::{EngineWorld, Transform};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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

const MAX_COMPACT_PLATFORMS: usize = 128;
const MAX_COMPACT_RIDERS: usize = 128;
const MAX_COMPACT_DYNAMIC_ENTITIES: usize = 256;
const MAX_COMPACT_ACTIONS_PER_PEER: usize = 64;
const MAX_COMPACT_LAYOUT_BYTES: usize = 512 * 1024;

const QUAT_QUANT_SCALE: f32 = 32767.0 * core::f32::consts::SQRT_2;
const QUAT_DEQUANT_SCALE: f32 = core::f32::consts::FRAC_1_SQRT_2 / 32767.0;
const YAW_QUANT_SCALE: f32 = 32767.0 / core::f32::consts::PI;
const YAW_DEQUANT_SCALE: f32 = core::f32::consts::PI / 32767.0;
const VEL_QUANT_SCALE: f32 = 256.0;
const VEL_DEQUANT_SCALE: f32 = 1.0 / 256.0;

const FLAG_PLAT_LINVEL: u8 = 1 << 0;
const FLAG_PLAT_ANGVEL: u8 = 1 << 1;
const FLAG_PLAT_ROTATED: u8 = 1 << 2;

const FLAG_RIDER_HAS_PLATFORM: u8 = 1 << 0;
const FLAG_RIDER_GROUNDED: u8 = 1 << 1;
const FLAG_RIDER_HAS_YAW: u8 = 1 << 2;
const FLAG_RIDER_HAS_VERT_VEL: u8 = 1 << 3;
const FLAG_RIDER_HAS_RIDE_VEL: u8 = 1 << 4;

const FLAG_ENT_ROTATED: u8 = 1 << 0;
const FLAG_ENT_LINVEL: u8 = 1 << 1;
const FLAG_ENT_ANGVEL: u8 = 1 << 2;

const ACTION_KIND_ZERO: u8 = 0;
const ACTION_KIND_ONE: u8 = 1;
const ACTION_KIND_NEG_ONE: u8 = 2;
const ACTION_KIND_F32: u8 = 3;
const ACTION_IDX_EXTENDED: u8 = 63;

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

    /// Encodes the layout table to a compact deterministic binary buffer.
    pub fn encode_binary(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut w = Writer::with_capacity(256);
        w.write_bytes(&COMPACT_LAYOUT_MAGIC);
        w.write_u8(self.version);
        w.write_str(&self.scene_revision)?;
        w.write_var_u64(self.ownership_epoch);
        w.write_var_usize(self.entities.len());
        for entity in &self.entities {
            w.write_str(entity)?;
        }
        w.write_var_usize(self.peers.len());
        for peer in &self.peers {
            w.write_str(peer)?;
        }
        w.write_var_usize(self.actions.len());
        for action in &self.actions {
            w.write_str(action)?;
        }
        if w.buf.len() > MAX_COMPACT_LAYOUT_BYTES {
            return Err("Compact layout exceeds byte bound".into());
        }
        Ok(w.buf)
    }

    /// Decodes and validates a binary [`CompactLayoutTable`].
    pub fn decode_binary(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_COMPACT_LAYOUT_BYTES {
            return Err("Compact layout exceeds byte bound".into());
        }
        let mut r = Reader::new(bytes);
        let magic = r.read_fixed::<2>()?;
        if magic != COMPACT_LAYOUT_MAGIC {
            return Err("Invalid compact layout magic".into());
        }
        let version = r.read_u8()?;
        if version != COMPACT_STATE_VERSION {
            return Err(format!("Unsupported compact layout version {version}"));
        }
        let scene_revision = r.read_str(128)?;
        let ownership_epoch = r.read_var_u64()?;
        let entity_count = r.read_var_usize(usize::from(u16::MAX))?;
        let mut entities = Vec::with_capacity(entity_count);
        for _ in 0..entity_count {
            entities.push(r.read_str(128)?);
        }
        let peer_count = r.read_var_usize(MAX_PEERS)?;
        let mut peers = Vec::with_capacity(peer_count);
        for _ in 0..peer_count {
            peers.push(r.read_str(32)?);
        }
        let action_count = r.read_var_usize(usize::from(u8::MAX))?;
        let mut actions = Vec::with_capacity(action_count);
        for _ in 0..action_count {
            actions.push(r.read_str(96)?);
        }
        r.finish()?;
        let table = Self {
            version,
            scene_revision,
            ownership_epoch,
            entities,
            peers,
            actions,
        };
        table.validate()?;
        Ok(table)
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
    /// Fast header-only inspection of an encoded compact state buffer without allocating.
    pub fn decode_header(bytes: &[u8]) -> Result<(u64, [u8; 8]), String> {
        if bytes.len() > MAX_COMPACT_UDP_BYTES {
            return Err(format!(
                "Compact world state {} bytes exceeds MTU limit {MAX_COMPACT_UDP_BYTES}",
                bytes.len()
            ));
        }
        let mut r = Reader::new(bytes);
        let magic = r.read_fixed::<2>()?;
        if magic != COMPACT_STATE_MAGIC {
            return Err("Invalid compact world state magic".into());
        }
        let version = r.read_u8()?;
        if version != COMPACT_STATE_VERSION {
            return Err(format!("Unsupported compact world state version {version}"));
        }
        let tick = r.read_var_u64()?;
        let _ownership_epoch = r.read_var_u64()?;
        let _presentation_epoch = r.read_var_u64()?;
        let state_hash_prefix = r.read_fixed::<8>()?;
        Ok((tick, state_hash_prefix))
    }

    /// Encodes this [`CompactWorldState`] into a deterministic binary packet, rejecting
    /// payloads that exceed `max_bytes`.
    pub fn encode_binary_bounded(&self, max_bytes: usize) -> Result<Vec<u8>, String> {
        if self.version != COMPACT_STATE_VERSION {
            return Err(format!(
                "Unsupported compact world state version {}",
                self.version
            ));
        }
        if self.platforms.len() > MAX_COMPACT_PLATFORMS
            || self.riders.len() > MAX_COMPACT_RIDERS
            || self.dynamic_entities.len() > MAX_COMPACT_DYNAMIC_ENTITIES
            || self.peer_last_actions.len() > MAX_PEERS
        {
            return Err("Compact world state section exceeds capacity bound".into());
        }
        let mut w = Writer::with_capacity(256);
        w.write_bytes(&COMPACT_STATE_MAGIC);
        w.write_u8(self.version);
        w.write_var_u64(self.tick);
        w.write_var_u64(self.ownership_epoch);
        w.write_var_u64(self.presentation_epoch);
        w.write_bytes(&self.state_hash_prefix);

        // Platforms
        w.write_var_usize(self.platforms.len());
        for p in &self.platforms {
            let rotated = !is_identity_quat(p.rotation);
            let linvel = p.linear_velocity.filter(|v| !is_zero_vec3(*v));
            let angvel = p.angular_velocity.filter(|v| !is_zero_vec3(*v));
            let mut flags = 0u8;
            if linvel.is_some() {
                flags |= FLAG_PLAT_LINVEL;
            }
            if angvel.is_some() {
                flags |= FLAG_PLAT_ANGVEL;
            }
            if rotated {
                flags |= FLAG_PLAT_ROTATED;
            }
            w.write_var_u16(p.entity_idx);
            w.write_u8(flags);
            w.write_vec3(p.position)?;
            if rotated {
                w.write_quat_smallest3(p.rotation)?;
            }
            if let Some(v) = linvel {
                w.write_vec3(v)?;
            }
            if let Some(av) = angvel {
                w.write_vec3(av)?;
            }
        }

        // Riders
        w.write_var_usize(self.riders.len());
        for r in &self.riders {
            let has_yaw = r.yaw.abs() > 1e-5;
            let has_vert_vel = r.vertical_velocity.abs() > 1e-4;
            let has_ride_vel = !is_zero_vec3(r.ride_velocity);
            let mut flags = 0u8;
            if r.platform_idx.is_some() {
                flags |= FLAG_RIDER_HAS_PLATFORM;
            }
            if r.grounded {
                flags |= FLAG_RIDER_GROUNDED;
            }
            if has_yaw {
                flags |= FLAG_RIDER_HAS_YAW;
            }
            if has_vert_vel {
                flags |= FLAG_RIDER_HAS_VERT_VEL;
            }
            if has_ride_vel {
                flags |= FLAG_RIDER_HAS_RIDE_VEL;
            }
            w.write_var_u16(r.entity_idx);
            w.write_u8(flags);
            if let Some(pidx) = r.platform_idx {
                w.write_var_u16(pidx);
            }
            w.write_vec3(r.position)?;
            if has_yaw {
                w.write_yaw_i16(r.yaw)?;
            }
            if has_vert_vel {
                w.write_vel_i16(r.vertical_velocity)?;
            }
            if has_ride_vel {
                for comp in r.ride_velocity {
                    w.write_vel_i16(comp)?;
                }
            }
        }

        // Nearby dynamic entities
        w.write_var_usize(self.dynamic_entities.len());
        for e in &self.dynamic_entities {
            let rotated = !is_identity_quat(e.rotation);
            let linvel = e.linear_velocity.filter(|v| !is_zero_vec3(*v));
            let angvel = e.angular_velocity.filter(|v| !is_zero_vec3(*v));
            let mut flags = 0u8;
            if rotated {
                flags |= FLAG_ENT_ROTATED;
            }
            if linvel.is_some() {
                flags |= FLAG_ENT_LINVEL;
            }
            if angvel.is_some() {
                flags |= FLAG_ENT_ANGVEL;
            }
            w.write_var_u16(e.entity_idx);
            w.write_u8(flags);
            w.write_vec3(e.position)?;
            if rotated {
                w.write_quat_smallest3(e.rotation)?;
            }
            if let Some(v) = linvel {
                w.write_vec3(v)?;
            }
            if let Some(av) = angvel {
                w.write_vec3(av)?;
            }
        }

        // Compact peer_last_actions
        w.write_var_usize(self.peer_last_actions.len());
        for (peer_idx, entries) in &self.peer_last_actions {
            if entries.len() > MAX_COMPACT_ACTIONS_PER_PEER {
                return Err("Compact peer_last_actions exceeds per-peer action bound".into());
            }
            w.write_u8(*peer_idx);
            w.write_u8(entries.len() as u8);
            for entry in entries {
                w.write_action_value(*entry)?;
            }
        }

        if w.buf.len() > max_bytes {
            return Err(format!(
                "Compact world state encoded {} bytes, exceeding limit {max_bytes}",
                w.buf.len()
            ));
        }
        Ok(w.buf)
    }

    /// Encodes this [`CompactWorldState`] strictly within [`MAX_COMPACT_UDP_PAYLOAD_BYTES`].
    pub fn encode_binary(&self) -> Result<Vec<u8>, String> {
        self.encode_binary_bounded(MAX_COMPACT_UDP_PAYLOAD_BYTES)
    }

    /// Decodes and validates a binary [`CompactWorldState`] packet (`<= MAX_COMPACT_UDP_BYTES`).
    pub fn decode_binary(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_COMPACT_UDP_BYTES {
            return Err(format!(
                "Compact world state {} bytes exceeds MTU limit {MAX_COMPACT_UDP_BYTES}",
                bytes.len()
            ));
        }
        let mut r = Reader::new(bytes);
        let magic = r.read_fixed::<2>()?;
        if magic != COMPACT_STATE_MAGIC {
            return Err("Invalid compact world state magic".into());
        }
        let version = r.read_u8()?;
        if version != COMPACT_STATE_VERSION {
            return Err(format!("Unsupported compact world state version {version}"));
        }
        let tick = r.read_var_u64()?;
        let ownership_epoch = r.read_var_u64()?;
        let presentation_epoch = r.read_var_u64()?;
        if tick > engine_core::MAX_TICK
            || ownership_epoch > engine_core::MAX_TICK
            || presentation_epoch > engine_core::MAX_TICK
        {
            return Err("Compact world state clocks exceed MAX_TICK".into());
        }
        let state_hash_prefix = r.read_fixed::<8>()?;

        let platform_count = r.read_var_usize(MAX_COMPACT_PLATFORMS)?;
        let mut platforms = Vec::with_capacity(platform_count);
        for _ in 0..platform_count {
            let entity_idx = r.read_var_u16()?;
            let flags = r.read_u8()?;
            if (flags & !(FLAG_PLAT_LINVEL | FLAG_PLAT_ANGVEL | FLAG_PLAT_ROTATED)) != 0 {
                return Err("Invalid compact platform flags".into());
            }
            let position = r.read_vec3()?;
            let rotation = if (flags & FLAG_PLAT_ROTATED) != 0 {
                r.read_quat_smallest3()?
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
            let linear_velocity = if (flags & FLAG_PLAT_LINVEL) != 0 {
                Some(r.read_vec3()?)
            } else {
                None
            };
            let angular_velocity = if (flags & FLAG_PLAT_ANGVEL) != 0 {
                Some(r.read_vec3()?)
            } else {
                None
            };
            platforms.push(CompactPlatformState {
                entity_idx,
                position,
                rotation,
                linear_velocity,
                angular_velocity,
            });
        }

        let rider_count = r.read_var_usize(MAX_COMPACT_RIDERS)?;
        let mut riders = Vec::with_capacity(rider_count);
        for _ in 0..rider_count {
            let entity_idx = r.read_var_u16()?;
            let flags = r.read_u8()?;
            let valid_mask = FLAG_RIDER_HAS_PLATFORM
                | FLAG_RIDER_GROUNDED
                | FLAG_RIDER_HAS_YAW
                | FLAG_RIDER_HAS_VERT_VEL
                | FLAG_RIDER_HAS_RIDE_VEL;
            if (flags & !valid_mask) != 0 {
                return Err("Invalid compact rider flags".into());
            }
            let platform_idx = if (flags & FLAG_RIDER_HAS_PLATFORM) != 0 {
                Some(r.read_var_u16()?)
            } else {
                None
            };
            let position = r.read_vec3()?;
            let yaw = if (flags & FLAG_RIDER_HAS_YAW) != 0 {
                r.read_yaw_i16()?
            } else {
                0.0
            };
            let vertical_velocity = if (flags & FLAG_RIDER_HAS_VERT_VEL) != 0 {
                r.read_vel_i16()?
            } else {
                0.0
            };
            let ride_velocity = if (flags & FLAG_RIDER_HAS_RIDE_VEL) != 0 {
                [r.read_vel_i16()?, r.read_vel_i16()?, r.read_vel_i16()?]
            } else {
                [0.0; 3]
            };
            riders.push(CompactRiderState {
                entity_idx,
                platform_idx,
                position,
                yaw,
                grounded: (flags & FLAG_RIDER_GROUNDED) != 0,
                vertical_velocity,
                ride_velocity,
            });
        }

        let dynamic_count = r.read_var_usize(MAX_COMPACT_DYNAMIC_ENTITIES)?;
        let mut dynamic_entities = Vec::with_capacity(dynamic_count);
        for _ in 0..dynamic_count {
            let entity_idx = r.read_var_u16()?;
            let flags = r.read_u8()?;
            if (flags & !(FLAG_ENT_ROTATED | FLAG_ENT_LINVEL | FLAG_ENT_ANGVEL)) != 0 {
                return Err("Invalid compact entity flags".into());
            }
            let position = r.read_vec3()?;
            let rotation = if (flags & FLAG_ENT_ROTATED) != 0 {
                r.read_quat_smallest3()?
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
            let linear_velocity = if (flags & FLAG_ENT_LINVEL) != 0 {
                Some(r.read_vec3()?)
            } else {
                None
            };
            let angular_velocity = if (flags & FLAG_ENT_ANGVEL) != 0 {
                Some(r.read_vec3()?)
            } else {
                None
            };
            dynamic_entities.push(CompactEntityState {
                entity_idx,
                position,
                rotation,
                linear_velocity,
                angular_velocity,
            });
        }

        let peer_action_count = r.read_var_usize(MAX_PEERS)?;
        let mut peer_last_actions = Vec::with_capacity(peer_action_count);
        for _ in 0..peer_action_count {
            let peer_idx = r.read_u8()?;
            let action_count = usize::from(r.read_u8()?);
            if action_count > MAX_COMPACT_ACTIONS_PER_PEER {
                return Err("Compact peer_last_actions exceeds per-peer action bound".into());
            }
            let mut entries = Vec::with_capacity(action_count);
            for _ in 0..action_count {
                entries.push(r.read_action_value()?);
            }
            peer_last_actions.push((peer_idx, entries));
        }

        r.finish()?;
        Ok(Self {
            version,
            tick,
            ownership_epoch,
            presentation_epoch,
            state_hash_prefix,
            platforms,
            riders,
            dynamic_entities,
            peer_last_actions,
        })
    }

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

impl NetworkServer {
    /// Builds (or returns the cached) [`CompactLayoutTable`] for the current
    /// `scene_revision` and `ownership_epoch`. Clients cache this once per revision/epoch.
    pub fn compact_layout(&self) -> CompactLayoutTable {
        let entity_count = self.simulation.engine().world().entity_count();
        if let Ok(guard) = self.compact_layout_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.scene_revision == self.identity.source
            && cached.ownership_epoch == self.ownership_epoch
            && cached.entities.len() == entity_count
        {
            return cached.clone();
        }
        let mut entities = self.simulation.engine().world().ids();
        entities.sort();
        entities.dedup();
        let peers: Vec<String> = self.peers.keys().cloned().collect();
        let mut actions: Vec<String> = self
            .simulation
            .catalog()
            .get("actions")
            .and_then(|v| v.as_object())
            .map(|obj| obj.keys().cloned().collect())
            .unwrap_or_default();
        actions.sort();
        actions.dedup();
        let table = CompactLayoutTable {
            version: COMPACT_STATE_VERSION,
            scene_revision: self.identity.source.clone(),
            ownership_epoch: self.ownership_epoch,
            entities,
            peers,
            actions,
        };
        if let Ok(mut guard) = self.compact_layout_cache.lock() {
            *guard = Some(table.clone());
        }
        table
    }

    /// Exports authoritative compact world state tailored for `peer` with optional
    /// Euclidean `interest_radius` (meters) around `peer`'s owned entity.
    pub fn export_compact_state(
        &self,
        peer: &str,
        interest_radius: Option<f32>,
    ) -> Result<CompactWorldState, String> {
        let layout = self.compact_layout();
        self.export_compact_state_with_layout(peer, interest_radius, &layout)
    }

    /// Exports authoritative compact world state using a caller-cached [`CompactLayoutTable`].
    pub fn export_compact_state_with_layout(
        &self,
        peer: &str,
        interest_radius: Option<f32>,
        layout: &CompactLayoutTable,
    ) -> Result<CompactWorldState, String> {
        self.healthy()?;
        if self.view_policy.is_some() || self.world_observation().is_some() {
            return Err("Private/world sessions never publish full-world compact state".into());
        }
        if !self.peers.contains_key(peer) {
            return Err("Unknown peer".into());
        }
        if let Some(radius) = interest_radius
            && (!radius.is_finite() || radius < 0.0)
        {
            return Err("interest_radius must be finite and non-negative".into());
        }
        layout.validate()?;
        let world = self.simulation.engine().world();
        let full_hash = self.simulation.engine().fast_state_hash()?;
        let mut state_hash_prefix = [0u8; 8];
        state_hash_prefix.copy_from_slice(&full_hash[..8]);

        let (platform_set, rider_set) = classify_platforms_and_riders(world);
        let anchor = peer_anchor_position(world, peer, &platform_set);
        let radius_sq = interest_radius.map(|r| r * r);

        let mut platforms = Vec::with_capacity(platform_set.len());
        for id in &platform_set {
            let Some(entity_idx) = layout.entity_index(id) else {
                continue;
            };
            let Some(t) = world
                .world_transform(id)
                .ok()
                .or_else(|| world.get::<Transform>(id).cloned())
            else {
                continue;
            };
            let (linear_velocity, angular_velocity) = export_platform_velocities(world, id);
            platforms.push(CompactPlatformState {
                entity_idx,
                position: t.translation,
                rotation: normalize_quat(t.rotation),
                linear_velocity,
                angular_velocity,
            });
        }
        platforms.sort_by_key(|p| p.entity_idx);

        let mut riders = Vec::with_capacity(rider_set.len());
        for id in &rider_set {
            let Some(entity_idx) = layout.entity_index(id) else {
                continue;
            };
            if let Some(rider) = export_rider_state(world, id, entity_idx, &platform_set, layout) {
                riders.push(rider);
            }
        }
        riders.sort_by_key(|r| r.entity_idx);

        let mut dynamic_candidates: Vec<(f32, CompactEntityState)> = Vec::new();
        for (id, local_t) in world.iter::<Transform>() {
            if platform_set.contains(id) || rider_set.contains(id) {
                continue;
            }
            if !is_dynamic_candidate(world, id) {
                continue;
            }
            let Some(entity_idx) = layout.entity_index(id) else {
                continue;
            };
            let world_pos = world
                .world_transform(id)
                .ok()
                .map_or(local_t.translation, |wt| wt.translation);
            let d2 = vec3_dist_sq(world_pos, anchor);
            if let Some(limit_sq) = radius_sq
                && d2 > limit_sq
            {
                continue;
            }
            let (linear_velocity, angular_velocity) = export_dynamic_velocities(world, id);
            dynamic_candidates.push((
                d2,
                CompactEntityState {
                    entity_idx,
                    position: local_t.translation,
                    rotation: normalize_quat(local_t.rotation),
                    linear_velocity,
                    angular_velocity,
                },
            ));
        }
        dynamic_candidates.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.entity_idx.cmp(&b.1.entity_idx))
        });
        let dynamic_entities = dynamic_candidates
            .into_iter()
            .take(MAX_COMPACT_DYNAMIC_ENTITIES)
            .map(|(_, e)| e)
            .collect();

        let mut peer_last_actions = Vec::new();
        for (peer_name, p) in &self.peers {
            if !p.connected || p.last_actions.is_empty() {
                continue;
            }
            let Some(peer_idx) = layout.peer_index(peer_name) else {
                continue;
            };
            let mut entries = Vec::with_capacity(p.last_actions.len());
            for (action_name, &value) in &p.last_actions {
                if let Some(action_idx) = layout.action_index(action_name) {
                    entries.push(CompactActionValue { action_idx, value });
                }
            }
            if !entries.is_empty() {
                peer_last_actions.push((peer_idx, entries));
            }
        }

        Ok(CompactWorldState {
            version: COMPACT_STATE_VERSION,
            tick: world.tick(),
            ownership_epoch: self.ownership_epoch,
            presentation_epoch: self.current_presentation_epoch(),
            state_hash_prefix,
            platforms,
            riders,
            dynamic_entities,
            peer_last_actions,
        })
    }

    /// Exports and encodes a compact binary snapshot guaranteed to fit inside a single
    /// MTU-safe UDP datagram (`<= MAX_COMPACT_UDP_PAYLOAD_BYTES`, total datagram `<= 1,200` B).
    ///
    /// If nearby `dynamic_entities` would push the packet over the MTU budget, the
    /// farthest dynamic entities from `peer`'s owned entity are trimmed first while
    /// preserving all platforms, riders, and `peer_last_actions`.
    pub fn encode_compact_state(
        &self,
        peer: &str,
        interest_radius: Option<f32>,
    ) -> Result<Vec<u8>, String> {
        let layout = self.compact_layout();
        self.encode_compact_state_with_layout(peer, interest_radius, &layout)
    }

    /// Exports and encodes a compact binary snapshot using a caller-cached [`CompactLayoutTable`].
    pub fn encode_compact_state_with_layout(
        &self,
        peer: &str,
        interest_radius: Option<f32>,
        layout: &CompactLayoutTable,
    ) -> Result<Vec<u8>, String> {
        let mut state = self.export_compact_state_with_layout(peer, interest_radius, layout)?;
        // `export_compact_state` already orders `dynamic_entities` nearest-first.
        // Try encoding the full nearby set first; if over MTU, binary-search the
        // largest prefix of nearest dynamic entities that fits within the budget.
        if let Ok(bytes) = state.encode_binary() {
            return Ok(bytes);
        }
        if state.dynamic_entities.is_empty() {
            return state.encode_binary();
        }
        let all_dynamic = std::mem::take(&mut state.dynamic_entities);
        let mut lo = 0usize;
        let mut hi = all_dynamic.len();
        let mut best: Option<Vec<u8>> = None;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            state.dynamic_entities.clear();
            state
                .dynamic_entities
                .extend_from_slice(&all_dynamic[..mid]);
            match state.encode_binary() {
                Ok(bytes) => {
                    best = Some(bytes);
                    lo = mid + 1;
                }
                Err(_) => {
                    if mid == 0 {
                        break;
                    }
                    hi = mid - 1;
                }
            }
        }
        best.ok_or_else(|| {
            format!(
                "Compact world state exceeds MTU payload limit ({MAX_COMPACT_UDP_PAYLOAD_BYTES} bytes) even with 0 dynamic entities"
            )
        })
    }
}

/// Applies a decoded [`CompactWorldState`] onto a restored [`EngineWorld`] at `state.tick`
/// and synchronizes Rapier 3D physics cleanly without breaking contacts or ride invariants.
pub(crate) fn apply_compact_state_to_world(
    world: &mut EngineWorld,
    state: &CompactWorldState,
    layout: &CompactLayoutTable,
) -> Result<(), String> {
    // 1. Patch platforms first so platform-relative riders observe authoritative deck poses.
    for platform in &state.platforms {
        let id = layout
            .entity_id(platform.entity_idx)
            .ok_or_else(|| format!("Unknown compact platform index {}", platform.entity_idx))?;
        apply_platform_patch(world, id, platform)?;
    }

    // 2. Patch riders (reconstructing world pose from platform-local foot + relative yaw).
    for rider in &state.riders {
        let id = layout
            .entity_id(rider.entity_idx)
            .ok_or_else(|| format!("Unknown compact rider index {}", rider.entity_idx))?;
        let platform_id = match rider.platform_idx {
            Some(pidx) => Some(
                layout
                    .entity_id(pidx)
                    .ok_or_else(|| format!("Unknown compact rider platform index {pidx}"))?,
            ),
            None => None,
        };
        apply_rider_patch(world, id, platform_id, rider)?;
    }

    // 3. Patch nearby dynamic entities and collect dynamic angular velocities for Rapier sync.
    let mut dynamic_angvels: Vec<(String, [f32; 3])> = Vec::new();
    for ent in &state.dynamic_entities {
        let id = layout
            .entity_id(ent.entity_idx)
            .ok_or_else(|| format!("Unknown compact entity index {}", ent.entity_idx))?;
        apply_dynamic_patch(world, id, ent, &mut dynamic_angvels)?;
    }

    // 4. Synchronize Rapier 3D physics bodies/colliders/caches cleanly in place.
    #[cfg(feature = "physics3d")]
    {
        let refs: Vec<(&str, [f32; 3])> = dynamic_angvels
            .iter()
            .map(|(id, av)| (id.as_str(), *av))
            .collect();
        engine_physics::sync_patched_physics(world, &refs)?;
    }
    #[cfg(not(feature = "physics3d"))]
    let _ = dynamic_angvels;

    Ok(())
}

fn classify_platforms_and_riders(world: &EngineWorld) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut platforms = BTreeSet::new();
    let mut riders = BTreeSet::new();

    #[cfg(feature = "physics3d")]
    for (id, _) in world.iter::<engine_physics::CharacterPlatform>() {
        platforms.insert(id.to_owned());
    }

    for (id, _) in world.iter::<NetworkOwner>() {
        if let Some(parent) = world.parent(id)
            && world.get::<Transform>(parent).is_some()
        {
            platforms.insert(parent.to_owned());
        }
    }

    #[cfg(feature = "physics3d")]
    for (id, _) in world.iter::<engine_physics::CharacterController>() {
        if !platforms.contains(id) {
            riders.insert(id.to_owned());
        }
    }

    for (id, _) in world.iter::<NetworkOwner>() {
        if !platforms.contains(id) && world.get::<Transform>(id).is_some() {
            riders.insert(id.to_owned());
        }
    }

    (platforms, riders)
}

fn peer_anchor_position(world: &EngineWorld, peer: &str, platforms: &BTreeSet<String>) -> [f32; 3] {
    let mut fallback = None;
    for (id, owner) in world.iter::<NetworkOwner>() {
        if owner.peer != peer {
            continue;
        }
        let pos = world
            .world_transform(id)
            .ok()
            .or_else(|| world.get::<Transform>(id).cloned())
            .map(|t| t.translation);
        if let Some(pos) = pos {
            if !platforms.contains(id) {
                return pos;
            }
            if fallback.is_none() {
                fallback = Some(pos);
            }
        }
    }
    fallback.unwrap_or([0.0; 3])
}

fn export_platform_velocities(
    world: &EngineWorld,
    id: &str,
) -> (Option<[f32; 3]>, Option<[f32; 3]>) {
    #[cfg(feature = "physics3d")]
    {
        let lin = world
            .get::<engine_physics::RigidBody>(id)
            .map(|b| b.velocity)
            .filter(|v| !is_zero_vec3(*v));
        let ang = world
            .get::<engine_physics::CharacterPlatform>(id)
            .map(|p| [0.0, p.yaw_speed, 0.0])
            .filter(|v| !is_zero_vec3(*v));
        (lin, ang)
    }
    #[cfg(not(feature = "physics3d"))]
    {
        let _ = (world, id);
        (None, None)
    }
}

fn export_dynamic_velocities(
    world: &EngineWorld,
    id: &str,
) -> (Option<[f32; 3]>, Option<[f32; 3]>) {
    #[cfg(feature = "physics3d")]
    {
        let lin = world
            .get::<engine_physics::RigidBody>(id)
            .map(|b| b.velocity)
            .filter(|v| !is_zero_vec3(*v));
        let ang = engine_physics::body_angular_velocity(world, id).filter(|v| !is_zero_vec3(*v));
        (lin, ang)
    }
    #[cfg(not(feature = "physics3d"))]
    {
        let _ = (world, id);
        (None, None)
    }
}

fn is_dynamic_candidate(world: &EngineWorld, id: &str) -> bool {
    #[cfg(feature = "physics3d")]
    {
        if let Some(body) = world.get::<engine_physics::RigidBody>(id) {
            return body.kind != "fixed";
        }
    }
    // Non-physics movable entities (no fixed rigid body) participate in nearby sync.
    let _ = (world, id);
    true
}

fn export_rider_state(
    world: &EngineWorld,
    id: &str,
    entity_idx: u16,
    platforms: &BTreeSet<String>,
    layout: &CompactLayoutTable,
) -> Option<CompactRiderState> {
    let local_t = world.get::<Transform>(id)?;

    #[cfg(feature = "physics3d")]
    if world
        .get::<engine_physics::CharacterController>(id)
        .is_some()
    {
        let world_t = world
            .world_transform(id)
            .ok()
            .unwrap_or_else(|| local_t.clone());
        let motor = world.get::<engine_physics::CharacterMotor>(id);
        let ride = world.get::<engine_physics::CharacterRide>(id);
        let grounded = motor.is_some_and(|m| m.grounded);
        let vertical_velocity = motor.map_or(0.0, |m| m.vertical_velocity);
        let ride_velocity = ride.map_or([0.0; 3], |r| r.velocity);

        if let Some(att) = ride.and_then(|r| r.attachment.as_ref())
            && let Some(pidx) = layout.entity_index(&att.platform.entity_id)
        {
            return Some(CompactRiderState {
                entity_idx,
                platform_idx: Some(pidx),
                position: att.foot,
                yaw: wrap_yaw(att.yaw),
                grounded,
                vertical_velocity,
                ride_velocity,
            });
        }
        if let Some(support_id) = motor.and_then(|m| m.support.as_deref())
            && platforms.contains(support_id)
            && let Some(pidx) = layout.entity_index(support_id)
            && let Ok(plat_t) = world.world_transform(support_id)
        {
            let foot_off =
                glam::Vec3::from_array(engine_physics::character_foot_offset(world_t.scale));
            let foot_world = glam::Vec3::from_array(world_t.translation) + foot_off;
            let local_foot = inverse_rigid_point(&plat_t, foot_world.to_array());
            let rel_yaw = wrap_yaw(heading_yaw(world_t.rotation) - heading_yaw(plat_t.rotation));
            return Some(CompactRiderState {
                entity_idx,
                platform_idx: Some(pidx),
                position: local_foot,
                yaw: rel_yaw,
                grounded,
                vertical_velocity,
                ride_velocity,
            });
        }
        return Some(CompactRiderState {
            entity_idx,
            platform_idx: None,
            position: world_t.translation,
            yaw: wrap_yaw(heading_yaw(world_t.rotation)),
            grounded,
            vertical_velocity,
            ride_velocity,
        });
    }

    // Scene-parented or non-physics rider (e.g., crew parented under a moving ship).
    let parent_platform_idx = world
        .parent(id)
        .filter(|parent| platforms.contains(*parent))
        .and_then(|parent| layout.entity_index(parent));
    let yaw = wrap_yaw(heading_yaw(local_t.rotation));
    Some(CompactRiderState {
        entity_idx,
        platform_idx: parent_platform_idx,
        position: local_t.translation,
        yaw,
        grounded: parent_platform_idx.is_some(),
        vertical_velocity: 0.0,
        ride_velocity: [0.0; 3],
    })
}

fn apply_platform_patch(
    world: &mut EngineWorld,
    id: &str,
    patch: &CompactPlatformState,
) -> Result<(), String> {
    let mut rot = normalize_quat(patch.rotation);

    #[cfg(feature = "physics3d")]
    let (is_tilting, is_rotating) = world
        .get::<engine_physics::CharacterPlatform>(id)
        .map_or((false, false), |p| (p.tilting, p.rotating));
    #[cfg(not(feature = "physics3d"))]
    let (is_tilting, is_rotating) = (false, false);

    // Enforce exact upright/identity invariants on CharacterPlatform bodies so
    // smallest-three quantization never introduces a 1e-5 tilt that fails validation.
    #[cfg(feature = "physics3d")]
    if world.get::<engine_physics::CharacterPlatform>(id).is_some() {
        if !is_rotating && !is_tilting {
            rot = [0.0, 0.0, 0.0, 1.0];
        } else if is_rotating && !is_tilting {
            rot = upright_yaw_quat(rot);
        }
    }

    let local_t = world_to_local_pose(world, id, patch.position, rot)?;
    if let Some(t) = world.get_mut::<Transform>(id) {
        t.translation = local_t.translation;
        t.rotation = local_t.rotation;
    }

    #[cfg(feature = "physics3d")]
    {
        if !is_tilting && let Some(body) = world.get_mut::<engine_physics::RigidBody>(id) {
            body.velocity = patch.linear_velocity.unwrap_or([0.0; 3]);
        }
        if is_rotating
            && !is_tilting
            && let Some(plat) = world.get_mut::<engine_physics::CharacterPlatform>(id)
        {
            let yaw_speed = patch
                .angular_velocity
                .map_or(0.0, |av| av[1].clamp(-1.0, 1.0));
            plat.yaw_speed = yaw_speed;
        }
    }
    Ok(())
}

fn apply_rider_patch(
    world: &mut EngineWorld,
    id: &str,
    platform_id: Option<&str>,
    patch: &CompactRiderState,
) -> Result<(), String> {
    #[cfg(feature = "physics3d")]
    if world
        .get::<engine_physics::CharacterController>(id)
        .is_some()
    {
        let scale = world
            .world_transform(id)
            .ok()
            .or_else(|| world.get::<Transform>(id).cloned())
            .ok_or("Compact rider missing Transform")?
            .scale;

        let (world_pos, world_rot, plat_normal, plat_lifetime) = if let Some(pid) = platform_id {
            let plat_t = world.world_transform(pid)?;
            let plat_rot = glam::Quat::from_array(normalize_quat(plat_t.rotation));
            let world_foot = glam::Vec3::from_array(plat_t.translation)
                + plat_rot * glam::Vec3::from_array(patch.position);
            let foot_off = glam::Vec3::from_array(engine_physics::character_foot_offset(scale));
            let world_pos = (world_foot - foot_off).to_array();
            let world_yaw = heading_yaw(plat_t.rotation) + patch.yaw;
            let world_rot = glam::Quat::from_rotation_y(world_yaw).to_array();
            let normal = (plat_rot * glam::Vec3::Y).normalize_or_zero();
            let normal = if normal.length_squared() > 0.5 {
                normal.to_array()
            } else {
                [0.0, 1.0, 0.0]
            };
            (world_pos, world_rot, normal, world.entity_lifetime(pid))
        } else {
            let world_rot = glam::Quat::from_rotation_y(patch.yaw).to_array();
            (patch.position, world_rot, [0.0, 1.0, 0.0], None)
        };

        let local_t = world_to_local_pose(world, id, world_pos, world_rot)?;
        if let Some(t) = world.get_mut::<Transform>(id) {
            t.translation = local_t.translation;
            t.rotation = local_t.rotation;
        }

        if let Some(ride) = world.get_mut::<engine_physics::CharacterRide>(id) {
            ride.velocity = patch.ride_velocity.map(|v| v.clamp(-100.0, 100.0));
            ride.attachment = plat_lifetime.map(|platform| engine_physics::RideAttachment {
                platform,
                foot: patch.position,
                yaw: wrap_yaw(patch.yaw),
            });
        }

        if let Some(motor) = world.get_mut::<engine_physics::CharacterMotor>(id) {
            motor.grounded = patch.grounded;
            motor.vertical_velocity = patch.vertical_velocity.clamp(-1000.0, 1000.0);
            if patch.grounded {
                if let Some(pid) = platform_id {
                    motor.support = Some(pid.to_owned());
                }
                if glam::Vec3::from_array(motor.ground_normal).length_squared() < 0.5
                    || platform_id.is_some()
                {
                    motor.ground_normal = plat_normal;
                }
            } else {
                motor.support = None;
                motor.ground_normal = [0.0; 3];
            }
        }
        return Ok(());
    }

    // Non-physics rider (e.g., crew parented directly under a moving ship entity).
    let same_parent = platform_id.is_some() && world.parent(id) == platform_id;
    if same_parent || platform_id.is_none() {
        let rot = glam::Quat::from_rotation_y(patch.yaw).to_array();
        if let Some(t) = world.get_mut::<Transform>(id) {
            t.translation = patch.position;
            t.rotation = rot;
        }
    } else if let Some(pid) = platform_id {
        let plat_t = world.world_transform(pid)?;
        let plat_rot = glam::Quat::from_array(normalize_quat(plat_t.rotation));
        let world_pos = (glam::Vec3::from_array(plat_t.translation)
            + plat_rot * glam::Vec3::from_array(patch.position))
        .to_array();
        let world_yaw = heading_yaw(plat_t.rotation) + patch.yaw;
        let world_rot = glam::Quat::from_rotation_y(world_yaw).to_array();
        let local_t = world_to_local_pose(world, id, world_pos, world_rot)?;
        if let Some(t) = world.get_mut::<Transform>(id) {
            t.translation = local_t.translation;
            t.rotation = local_t.rotation;
        }
    }
    Ok(())
}

fn apply_dynamic_patch(
    world: &mut EngineWorld,
    id: &str,
    patch: &CompactEntityState,
    dynamic_angvels: &mut Vec<(String, [f32; 3])>,
) -> Result<(), String> {
    let rot = normalize_quat(patch.rotation);
    if let Some(t) = world.get_mut::<Transform>(id) {
        t.translation = patch.position;
        t.rotation = rot;
    }
    #[cfg(feature = "physics3d")]
    {
        if let Some(body) = world.get_mut::<engine_physics::RigidBody>(id)
            && body.kind != "fixed"
        {
            body.velocity = patch.linear_velocity.unwrap_or([0.0; 3]);
            if body.kind == "dynamic" {
                dynamic_angvels.push((id.to_owned(), patch.angular_velocity.unwrap_or([0.0; 3])));
            }
        }
    }
    #[cfg(not(feature = "physics3d"))]
    let _ = dynamic_angvels;
    Ok(())
}

fn world_to_local_pose(
    world: &EngineWorld,
    id: &str,
    world_pos: [f32; 3],
    world_rot: [f32; 4],
) -> Result<Transform, String> {
    let current = world
        .get::<Transform>(id)
        .ok_or("Compact patch target missing Transform")?;
    let Some(parent) = world.parent(id) else {
        return Ok(Transform {
            translation: world_pos,
            rotation: world_rot,
            scale: current.scale,
        });
    };
    let parent_mat = world.world_matrix(parent)?;
    let (_, parent_rot, _) = parent_mat.to_scale_rotation_translation();
    let local_pos = parent_mat
        .inverse()
        .transform_point3(glam::Vec3::from_array(world_pos))
        .to_array();
    let local_rot = (parent_rot.inverse() * glam::Quat::from_array(world_rot))
        .normalize()
        .to_array();
    Ok(Transform {
        translation: local_pos,
        rotation: local_rot,
        scale: current.scale,
    })
}

#[inline]
fn is_zero_vec3(v: [f32; 3]) -> bool {
    v[0].abs() <= 1e-6 && v[1].abs() <= 1e-6 && v[2].abs() <= 1e-6
}

#[inline]
fn is_identity_quat(q: [f32; 4]) -> bool {
    let n = normalize_quat(q);
    n[0].abs() <= 1e-6
        && n[1].abs() <= 1e-6
        && n[2].abs() <= 1e-6
        && (n[3].abs() - 1.0).abs() <= 1e-5
}

#[inline]
fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let quat = glam::Quat::from_array(q);
    let len_sq = quat.length_squared();
    if len_sq.is_finite() && len_sq > 1e-8 {
        quat.normalize().to_array()
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[cfg(feature = "physics3d")]
#[inline]
fn upright_yaw_quat(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[1] * q[1] + q[3] * q[3];
    if len_sq.is_finite() && len_sq > 1e-8 {
        let inv = 1.0 / libm::sqrtf(len_sq);
        [0.0, q[1] * inv, 0.0, q[3] * inv]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[inline]
fn heading_yaw(q: [f32; 4]) -> f32 {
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
fn wrap_yaw(mut yaw: f32) -> f32 {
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

#[inline]
fn vec3_dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

#[cfg(feature = "physics3d")]
fn inverse_rigid_point(platform: &Transform, world_point: [f32; 3]) -> [f32; 3] {
    let delta = glam::Vec3::from_array(world_point) - glam::Vec3::from_array(platform.translation);
    let inv_q = glam::Quat::from_array(normalize_quat(platform.rotation)).conjugate();
    (inv_q * delta).to_array()
}

#[inline]
fn canonical_f32(v: f32) -> Result<f32, String> {
    if !v.is_finite() {
        return Err("Compact binary codec rejects non-finite float".into());
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn write_var_u64(&mut self, mut v: u64) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            self.buf.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn write_var_u16(&mut self, v: u16) {
        self.write_var_u64(u64::from(v));
    }

    fn write_var_usize(&mut self, v: usize) {
        self.write_var_u64(v as u64);
    }

    fn write_str(&mut self, s: &str) -> Result<(), String> {
        let bytes = s.as_bytes();
        self.write_var_usize(bytes.len());
        self.write_bytes(bytes);
        Ok(())
    }

    fn write_f32(&mut self, v: f32) -> Result<(), String> {
        let v = canonical_f32(v)?;
        self.buf.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn write_vec3(&mut self, v: [f32; 3]) -> Result<(), String> {
        self.write_f32(v[0])?;
        self.write_f32(v[1])?;
        self.write_f32(v[2])
    }

    fn write_quat_smallest3(&mut self, q: [f32; 4]) -> Result<(), String> {
        let mut c = normalize_quat(q);
        let mut largest = 0usize;
        let mut max_abs = c[0].abs();
        for (idx, &val) in c.iter().enumerate().skip(1) {
            if val.abs() > max_abs {
                max_abs = val.abs();
                largest = idx;
            }
        }
        if c[largest] < 0.0 {
            for val in &mut c {
                *val = -*val;
            }
        }
        self.write_u8(largest as u8);
        for (idx, &val) in c.iter().enumerate() {
            if idx == largest {
                continue;
            }
            let scaled = (val * QUAT_QUANT_SCALE).clamp(-32767.0, 32767.0);
            let quantized = libm::roundf(scaled) as i16;
            self.buf.extend_from_slice(&quantized.to_le_bytes());
        }
        Ok(())
    }

    fn write_yaw_i16(&mut self, yaw: f32) -> Result<(), String> {
        let y = wrap_yaw(canonical_f32(yaw)?);
        let quantized = libm::roundf((y * YAW_QUANT_SCALE).clamp(-32767.0, 32767.0)) as i16;
        self.buf.extend_from_slice(&quantized.to_le_bytes());
        Ok(())
    }

    fn write_vel_i16(&mut self, vel: f32) -> Result<(), String> {
        let v = canonical_f32(vel)?;
        let quantized = libm::roundf((v * VEL_QUANT_SCALE).clamp(-32767.0, 32767.0)) as i16;
        self.buf.extend_from_slice(&quantized.to_le_bytes());
        Ok(())
    }

    fn write_action_value(&mut self, entry: CompactActionValue) -> Result<(), String> {
        let v = canonical_f32(entry.value)?;
        let kind = if v == 0.0 {
            ACTION_KIND_ZERO
        } else if v == 1.0 {
            ACTION_KIND_ONE
        } else if v == -1.0 {
            ACTION_KIND_NEG_ONE
        } else {
            ACTION_KIND_F32
        };
        if entry.action_idx < ACTION_IDX_EXTENDED {
            self.write_u8((kind << 6) | entry.action_idx);
        } else {
            self.write_u8((kind << 6) | ACTION_IDX_EXTENDED);
            self.write_u8(entry.action_idx);
        }
        if kind == ACTION_KIND_F32 {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
        Ok(())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        if self.pos >= self.buf.len() {
            return Err("Unexpected EOF in compact binary payload".into());
        }
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn read_fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let end = self
            .pos
            .checked_add(N)
            .ok_or("Compact binary reader overflow")?;
        if end > self.buf.len() {
            return Err("Unexpected EOF in compact binary payload".into());
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.buf[self.pos..end]);
        self.pos = end;
        Ok(out)
    }

    fn read_var_u64(&mut self) -> Result<u64, String> {
        let mut out = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let byte = self.read_u8()?;
            out |= u64::from(byte & 0x7f) << shift;
            if (byte & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
            if shift >= 64 {
                return Err("Compact varint overflow".into());
            }
        }
        Err("Compact varint exceeds 10 bytes".into())
    }

    fn read_var_u16(&mut self) -> Result<u16, String> {
        let v = self.read_var_u64()?;
        u16::try_from(v).map_err(|_| "Compact u16 index out of range".into())
    }

    fn read_var_usize(&mut self, max: usize) -> Result<usize, String> {
        let v = self.read_var_u64()?;
        let n = usize::try_from(v).map_err(|_| "Compact length out of range")?;
        if n > max {
            return Err(format!("Compact length {n} exceeds bound {max}"));
        }
        Ok(n)
    }

    fn read_str(&mut self, max_len: usize) -> Result<String, String> {
        let len = self.read_var_usize(max_len)?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or("Compact string length overflow")?;
        if end > self.buf.len() {
            return Err("Unexpected EOF reading compact string".into());
        }
        let s = std::str::from_utf8(&self.buf[self.pos..end])
            .map_err(|_| "Compact string is not valid UTF-8")?
            .to_owned();
        self.pos = end;
        Ok(s)
    }

    fn read_f32(&mut self) -> Result<f32, String> {
        let v = f32::from_le_bytes(self.read_fixed::<4>()?);
        canonical_f32(v)
    }

    fn read_vec3(&mut self) -> Result<[f32; 3], String> {
        Ok([self.read_f32()?, self.read_f32()?, self.read_f32()?])
    }

    fn read_quat_smallest3(&mut self) -> Result<[f32; 4], String> {
        let largest = usize::from(self.read_u8()?);
        if largest >= 4 {
            return Err("Invalid smallest-three quaternion index".into());
        }
        let mut c = [0.0f32; 4];
        let mut sum_sq = 0.0f32;
        for (idx, slot) in c.iter_mut().enumerate() {
            if idx == largest {
                continue;
            }
            let q = i16::from_le_bytes(self.read_fixed::<2>()?);
            let val = f32::from(q) * QUAT_DEQUANT_SCALE;
            *slot = val;
            sum_sq += val * val;
        }
        if !sum_sq.is_finite() || sum_sq > 1.001 {
            return Err("Invalid smallest-three quaternion magnitude".into());
        }
        c[largest] = libm::sqrtf((1.0 - sum_sq).max(0.0));
        Ok(normalize_quat(c))
    }

    fn read_yaw_i16(&mut self) -> Result<f32, String> {
        let q = i16::from_le_bytes(self.read_fixed::<2>()?);
        Ok(f32::from(q) * YAW_DEQUANT_SCALE)
    }

    fn read_vel_i16(&mut self) -> Result<f32, String> {
        let q = i16::from_le_bytes(self.read_fixed::<2>()?);
        Ok(f32::from(q) * VEL_DEQUANT_SCALE)
    }

    fn read_action_value(&mut self) -> Result<CompactActionValue, String> {
        let tag = self.read_u8()?;
        let kind = tag >> 6;
        let low = tag & 0x3f;
        let action_idx = if low == ACTION_IDX_EXTENDED {
            self.read_u8()?
        } else {
            low
        };
        let value = match kind {
            ACTION_KIND_ZERO => 0.0,
            ACTION_KIND_ONE => 1.0,
            ACTION_KIND_NEG_ONE => -1.0,
            ACTION_KIND_F32 => self.read_f32()?,
            _ => return Err("Invalid compact action value tag".into()),
        };
        Ok(CompactActionValue { action_idx, value })
    }

    fn finish(&self) -> Result<(), String> {
        if self.pos != self.buf.len() {
            return Err(format!(
                "Trailing {} bytes in compact binary payload",
                self.buf.len() - self.pos
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_world_state_binary_roundtrip_and_quat_accuracy() {
        let q = (glam::Quat::from_rotation_y(0.95)
            * glam::Quat::from_rotation_x(-0.27)
            * glam::Quat::from_rotation_z(0.18))
        .normalize();
        let state = CompactWorldState {
            version: COMPACT_STATE_VERSION,
            tick: 12_345,
            ownership_epoch: 2,
            presentation_epoch: 9,
            state_hash_prefix: [1, 2, 3, 4, 5, 6, 7, 8],
            platforms: vec![CompactPlatformState {
                entity_idx: 0,
                position: [12.5, -0.25, -4.75],
                rotation: q.to_array(),
                linear_velocity: Some([2.0, 0.0, -1.0]),
                angular_velocity: Some([0.0, 0.4, 0.0]),
            }],
            riders: vec![CompactRiderState {
                entity_idx: 3,
                platform_idx: Some(0),
                position: [1.25, 0.25, -0.5],
                yaw: -1.35,
                grounded: true,
                vertical_velocity: 0.0,
                ride_velocity: [2.0, 0.25, -1.0],
            }],
            dynamic_entities: vec![CompactEntityState {
                entity_idx: 42,
                position: [-3.0, 4.0, 5.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                linear_velocity: Some([0.5, -1.5, 0.25]),
                angular_velocity: None,
            }],
            peer_last_actions: vec![(
                0,
                vec![
                    CompactActionValue {
                        action_idx: 0,
                        value: 1.0,
                    },
                    CompactActionValue {
                        action_idx: 1,
                        value: -1.0,
                    },
                    CompactActionValue {
                        action_idx: 2,
                        value: 0.0,
                    },
                    CompactActionValue {
                        action_idx: 75,
                        value: 0.425,
                    },
                ],
            )],
        };

        let bytes = state.encode_binary().unwrap();
        assert!(bytes.len() <= MAX_COMPACT_UDP_PAYLOAD_BYTES);
        assert!(is_compact_state_bytes(&bytes));
        let (hdr_tick, hdr_prefix) = CompactWorldState::decode_header(&bytes).unwrap();
        assert_eq!(hdr_tick, state.tick);
        assert_eq!(hdr_prefix, state.state_hash_prefix);

        let decoded = CompactWorldState::decode_binary(&bytes).unwrap();
        assert_eq!(decoded.version, state.version);
        assert_eq!(decoded.tick, state.tick);
        assert_eq!(decoded.ownership_epoch, state.ownership_epoch);
        assert_eq!(decoded.presentation_epoch, state.presentation_epoch);
        assert_eq!(decoded.state_hash_prefix, state.state_hash_prefix);
        assert_eq!(decoded.platforms.len(), 1);
        assert_eq!(decoded.platforms[0].position, state.platforms[0].position);
        assert_eq!(
            decoded.platforms[0].linear_velocity,
            state.platforms[0].linear_velocity
        );
        let dq = glam::Quat::from_array(decoded.platforms[0].rotation);
        assert!(
            dq.dot(q).abs() > 0.99999,
            "smallest-three quat roundtrip accuracy degraded: dot={}",
            dq.dot(q).abs()
        );
        assert_eq!(decoded.riders[0].platform_idx, Some(0));
        assert_eq!(decoded.riders[0].position, state.riders[0].position);
        assert!((decoded.riders[0].yaw - state.riders[0].yaw).abs() < 2e-4);
        assert!(decoded.riders[0].grounded);
        assert_eq!(decoded.peer_last_actions, state.peer_last_actions);
    }

    #[test]
    fn compact_binary_rejects_malformed_oversized_and_trailing_buffers() {
        assert!(CompactWorldState::decode_binary(&[]).is_err());
        assert!(CompactWorldState::decode_binary(&[0u8; MAX_COMPACT_UDP_BYTES + 1]).is_err());
        assert!(CompactWorldState::decode_binary(b"XX\x01").is_err());
        assert!(CompactWorldState::decode_binary(b"KC\x99").is_err());

        let empty = CompactWorldState {
            version: COMPACT_STATE_VERSION,
            tick: 1,
            ownership_epoch: 0,
            presentation_epoch: 0,
            state_hash_prefix: [0; 8],
            platforms: Vec::new(),
            riders: Vec::new(),
            dynamic_entities: Vec::new(),
            peer_last_actions: Vec::new(),
        };
        let mut bytes = empty.encode_binary().unwrap();
        bytes.push(0xFF);
        assert!(CompactWorldState::decode_binary(&bytes).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn udp_snapshot_datagram_roundtrips_compact_binary_and_legacy_json() {
        use crate::network::udp::UdpSnapshotDatagram;

        let empty = CompactWorldState {
            version: COMPACT_STATE_VERSION,
            tick: 77,
            ownership_epoch: 1,
            presentation_epoch: 3,
            state_hash_prefix: [0xde, 0xad, 0xbe, 0xef, 0x01, 0x23, 0x45, 0x67],
            platforms: Vec::new(),
            riders: Vec::new(),
            dynamic_entities: Vec::new(),
            peer_last_actions: Vec::new(),
        };
        let compact_bytes = empty.encode_binary().unwrap();
        let dg = UdpSnapshotDatagram::from_compact_bytes(compact_bytes.clone()).unwrap();
        assert!(dg.is_compact_state());
        assert_eq!(dg.tick, 77);
        assert_eq!(dg.state_hash, "deadbeef01234567");
        let wire = dg.encode_wire().unwrap();
        assert_eq!(wire, compact_bytes);
        let back = UdpSnapshotDatagram::decode_wire(&wire).unwrap();
        assert_eq!(back, dg);

        let legacy = UdpSnapshotDatagram {
            tick: 5,
            state_hash: "a".repeat(64),
            payload: b"legacy".to_vec(),
        };
        assert!(!legacy.is_compact_state());
        let legacy_wire = legacy.encode_wire().unwrap();
        assert_eq!(legacy_wire[0], b'{');
        assert_eq!(
            UdpSnapshotDatagram::decode_wire(&legacy_wire).unwrap(),
            legacy
        );
    }
}
