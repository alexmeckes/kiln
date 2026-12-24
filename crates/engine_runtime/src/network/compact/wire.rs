//! Binary wire framing for [`CompactLayoutTable`] and [`CompactWorldState`].

use super::codec::{Reader, Writer};
use super::{
    COMPACT_LAYOUT_MAGIC, COMPACT_STATE_MAGIC, COMPACT_STATE_VERSION, CompactEntityState,
    CompactLayoutTable, CompactPlatformState, CompactRiderState, CompactWorldState,
    MAX_COMPACT_ACTIONS_PER_PEER, MAX_COMPACT_DYNAMIC_ENTITIES, MAX_COMPACT_LAYOUT_BYTES,
    MAX_COMPACT_PLATFORMS, MAX_COMPACT_RIDERS, MAX_COMPACT_UDP_BYTES,
    MAX_COMPACT_UDP_PAYLOAD_BYTES, is_identity_quat, is_zero_vec3,
};
use crate::network::MAX_PEERS;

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

impl CompactLayoutTable {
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
}
