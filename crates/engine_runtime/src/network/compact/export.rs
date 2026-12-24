//! Server-side compact layout construction, state export, nearby `interest_radius`
//! filtering, and nearest-first MTU trimming.

#[cfg(feature = "physics3d")]
use super::is_zero_vec3;
use super::{
    COMPACT_STATE_VERSION, CompactActionValue, CompactEntityState, CompactLayoutTable,
    CompactPlatformState, CompactRiderState, CompactWorldState, MAX_COMPACT_DYNAMIC_ENTITIES,
    MAX_COMPACT_UDP_PAYLOAD_BYTES, heading_yaw, normalize_quat, wrap_yaw,
};
use crate::network::{NetworkOwner, NetworkServer};
use engine_core::{EngineWorld, Transform};
use std::collections::BTreeSet;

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
