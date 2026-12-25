//! Complete Rapier state plus stable authored-to-backend correspondence.
use crate::link_map::LinkMap;
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d};
use engine_core::{EngineWorld, Transform};
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

mod pairs;
#[cfg(test)]
mod tests;
mod validation;

pub(crate) use pairs::{cap_pair_scratch, diff_pairs};
pub(crate) use validation::{validate, validate_restored};

#[cfg(test)]
use pairs::{MAX_PAIR_SCRATCH_CAP_2D, PAIR_DIFF_SCRATCH_2D};
#[cfg(test)]
use validation::shape_matches;

pub(crate) const BACKEND: &str = "rapier2d-0.36.0-parry2d-0.31.1-f32-enhanced-determinism-postcard1-geometry-joints-tile-surfaces-breakable-rope-lifecycle-activation-v9";
type Pair = (String, String);

fn default_enabled() -> bool {
    true
}
fn is_enabled(value: &bool) -> bool {
    *value
}

struct ShapeProof {
    shape: SharedShape,
    expected_mass_properties: MassProperties,
    collider_shape: ColliderShape2d,
    scale_bits: [u32; 2],
    has_tiles: bool,
    vertices_len: usize,
    parts_len: usize,
    mass_bits: u32,
    mass_properties: Option<crate::BodyMassProperties2d>,
}

/// Transient in-memory shape proof. Never serialized and cleared on Clone so
/// deserialized or cloned checkpoints always execute full shape verification.
#[derive(Default)]
pub(crate) struct TransientShapeProof(Option<ShapeProof>);

impl Clone for TransientShapeProof {
    fn clone(&self) -> Self {
        Self(None)
    }
}

impl TransientShapeProof {
    pub(crate) fn new(
        shape: SharedShape,
        expected_mass_properties: MassProperties,
        config: &RigidBody2d,
        collider_config: &Collider2d,
        world_template: &Transform,
        has_tiles: bool,
        mass_properties: Option<crate::BodyMassProperties2d>,
    ) -> Self {
        Self(Some(ShapeProof {
            shape,
            expected_mass_properties,
            collider_shape: collider_config.shape,
            scale_bits: [
                world_template.scale[0].to_bits(),
                world_template.scale[1].to_bits(),
            ],
            has_tiles,
            vertices_len: collider_config.vertices.len(),
            parts_len: collider_config.parts.len(),
            mass_bits: config.mass.to_bits(),
            mass_properties,
        }))
    }

    #[inline]
    pub(crate) fn is_valid(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn update_mass(
        &mut self,
        mass_properties: Option<crate::BodyMassProperties2d>,
        expected_mass_properties: MassProperties,
    ) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
            proof.expected_mass_properties = expected_mass_properties;
        }
    }

    pub(super) fn verify(&self, collider: &Collider, link: &BodyLink) -> Option<MassProperties> {
        let proof = self.0.as_ref()?;
        if Arc::ptr_eq(&proof.shape.0, &collider.shared_shape().0)
            && proof.collider_shape == link.collider_config.shape
            && proof.scale_bits
                == [
                    link.world_template.scale[0].to_bits(),
                    link.world_template.scale[1].to_bits(),
                ]
            && proof.has_tiles == link.tiles.is_some()
            && proof.vertices_len == link.collider_config.vertices.len()
            && proof.parts_len == link.collider_config.parts.len()
            && proof.mass_bits == link.config.mass.to_bits()
            && proof.mass_properties == link.mass_properties
        {
            Some(proof.expected_mass_properties)
        } else {
            None
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BodyLink {
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    pub generation: u64,
    pub body: RigidBodyHandle,
    pub collider: ColliderHandle,
    pub config: RigidBody2d,
    pub motion_settings: Option<crate::BodyMotionSettings2d>,
    pub mass_properties: Option<crate::BodyMassProperties2d>,
    pub physics_material: Option<crate::PhysicsMaterial2d>,
    pub collider_config: Collider2d,
    /// World scale/depth used by the collider and presentation conversion.
    pub world_template: Transform,
    pub last_local: Transform,
    pub parent_matrix: Option<[[f32; 4]; 4]>,
    pub tiles: Option<crate::TileCollider2d>,
    pub character: Option<crate::CharacterController2d>,
    pub motor: Option<crate::CharacterMotor2d>,
    pub platform: Option<crate::CharacterPlatform2d>,
    pub top_down: Option<crate::TopDownController2d>,
    pub top_down_motor: Option<crate::TopDownMotor2d>,
    #[serde(skip)]
    pub shape_proof: TransientShapeProof,
    #[serde(skip)]
    pub last_body_pose_bits: Option<[u32; 4]>,
}

/// Transient reconciliation stamp updated via interior mutability so capturing the
/// post-step mutation epoch never triggers spurious `resource_mut` change tracking.
#[derive(Default)]
pub(crate) struct ReconcileStampCache {
    pub(crate) mutation_stamp: engine_core::WorldMutationStamp,
    pub(crate) physics_state_ver: u64,
    pub(crate) collision_exceptions_ver: u64,
    pub(crate) valid: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhysicsState {
    pub collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    #[serde(with = "world_bytes")]
    pub world: PhysicsWorld,
    pub links: LinkMap<BodyLink>,
    pub joints: LinkMap<crate::joints_backend::JointLink>,
    pub contacts: BTreeSet<Pair>,
    pub sensors: BTreeSet<Pair>,
    #[serde(skip)]
    pub clean_no_motion_settings: bool,
    #[serde(skip)]
    pub clean_no_mass_properties: bool,
    #[serde(skip)]
    pub clean_no_physics_material: bool,
    #[serde(skip)]
    pub physics_material_link_count: usize,
    #[serde(skip)]
    pub material_links_valid: bool,
    #[serde(skip)]
    pub motor_link_count: usize,
    #[serde(skip)]
    pub top_down_motor_link_count: usize,
    #[serde(skip)]
    pub motor_counts_valid: bool,
    #[serde(skip)]
    pub reconcile_stamp: std::sync::Mutex<ReconcileStampCache>,
    #[serde(skip)]
    pub(super) collider_to_entity: Vec<Option<(u32, String)>>,
    #[serde(skip)]
    collider_index_valid: bool,
    #[serde(skip)]
    body_to_link: Vec<Option<(u32, u32)>>,
    #[serde(skip)]
    body_index_valid: bool,
    #[serde(skip)]
    pub dirty_writeback_bodies: Vec<RigidBodyHandle>,
    #[serde(skip)]
    pub writeback_synced: bool,
    #[serde(skip)]
    pub reconcile_presentation_epoch: u64,
    #[serde(skip)]
    pub reconcile_reset_epoch: u64,
    #[serde(skip)]
    pub reconcile_epoch_valid: bool,
    #[serde(skip)]
    pub full_validated_once: std::sync::atomic::AtomicBool,
    #[serde(skip)]
    pub live_validate_armed: std::sync::atomic::AtomicBool,
    #[serde(skip)]
    pub live_dirty_links: Vec<u32>,
    #[serde(skip)]
    pub contacts_synced_live: bool,
    #[serde(skip)]
    pub contacts_dirty: bool,
    #[serde(skip)]
    pub all_links_enabled: bool,
    #[serde(skip)]
    pub no_motor_links: bool,
    #[serde(skip)]
    query_cache: std::sync::OnceLock<crate::queries::QueryIndex>,
}

impl Default for PhysicsState {
    fn default() -> Self {
        Self {
            collision_exceptions: Vec::new(),
            backend: BACKEND.into(),
            world: PhysicsWorld::default(),
            links: LinkMap::new(),
            joints: LinkMap::new(),
            contacts: BTreeSet::new(),
            sensors: BTreeSet::new(),
            clean_no_motion_settings: true,
            clean_no_mass_properties: true,
            clean_no_physics_material: true,
            physics_material_link_count: 0,
            material_links_valid: true,
            motor_link_count: 0,
            top_down_motor_link_count: 0,
            motor_counts_valid: true,
            reconcile_stamp: std::sync::Mutex::new(ReconcileStampCache::default()),
            collider_to_entity: Vec::new(),
            collider_index_valid: true,
            body_to_link: Vec::new(),
            body_index_valid: true,
            dirty_writeback_bodies: Vec::new(),
            writeback_synced: false,
            reconcile_presentation_epoch: 0,
            reconcile_reset_epoch: 0,
            reconcile_epoch_valid: false,
            full_validated_once: std::sync::atomic::AtomicBool::new(false),
            live_validate_armed: std::sync::atomic::AtomicBool::new(false),
            live_dirty_links: Vec::new(),
            contacts_synced_live: false,
            contacts_dirty: false,
            all_links_enabled: true,
            no_motor_links: true,
            query_cache: std::sync::OnceLock::new(),
        }
    }
}

impl Clone for PhysicsState {
    fn clone(&self) -> Self {
        let bytes = postcard::to_allocvec(&self.world).expect("serializable Rapier2d state");
        let empty = self.links.is_empty();
        Self {
            collision_exceptions: self.collision_exceptions.clone(),
            backend: self.backend.clone(),
            world: postcard::from_bytes(&bytes).expect("valid internal Rapier2d state"),
            links: self.links.clone(),
            joints: self.joints.clone(),
            contacts: self.contacts.clone(),
            sensors: self.sensors.clone(),
            clean_no_motion_settings: false,
            clean_no_mass_properties: false,
            clean_no_physics_material: false,
            physics_material_link_count: 0,
            material_links_valid: empty,
            motor_link_count: 0,
            top_down_motor_link_count: 0,
            motor_counts_valid: empty,
            reconcile_stamp: std::sync::Mutex::new(ReconcileStampCache::default()),
            collider_to_entity: Vec::new(),
            collider_index_valid: empty,
            body_to_link: Vec::new(),
            body_index_valid: empty,
            dirty_writeback_bodies: Vec::new(),
            writeback_synced: false,
            reconcile_presentation_epoch: 0,
            reconcile_reset_epoch: 0,
            reconcile_epoch_valid: false,
            full_validated_once: std::sync::atomic::AtomicBool::new(false),
            live_validate_armed: std::sync::atomic::AtomicBool::new(false),
            live_dirty_links: Vec::new(),
            contacts_synced_live: false,
            contacts_dirty: false,
            all_links_enabled: empty,
            no_motor_links: empty,
            query_cache: std::sync::OnceLock::new(),
        }
    }
}

impl PhysicsState {
    pub(crate) fn stamp_reconciled(&self, world: &EngineWorld) {
        if let Ok(mut cache) = self.reconcile_stamp.lock() {
            cache.mutation_stamp = world.world_mutation_stamp();
            cache.physics_state_ver = world.resource_mutation_version::<PhysicsState>();
            cache.collision_exceptions_ver = world.resource_mutation_version_by_name(
                engine_core::collision_exceptions::collision_exceptions_name::<2>(),
            );
            cache.valid = true;
        }
    }

    pub(crate) fn matches_reconciled(&self, world: &EngineWorld) -> bool {
        if !self.reconcile_epoch_valid
            || !self.collider_index_valid
            || !self.links.is_handle_index_valid()
            || !self.joints.is_handle_index_valid()
        {
            return false;
        }
        let Ok(cache) = self.reconcile_stamp.lock() else {
            return false;
        };
        cache.valid
            && cache.mutation_stamp.matches(world)
            && cache.physics_state_ver == world.resource_mutation_version::<PhysicsState>()
            && cache.collision_exceptions_ver
                == world.resource_mutation_version_by_name(
                    engine_core::collision_exceptions::collision_exceptions_name::<2>(),
                )
    }

    #[inline]
    pub(super) fn backend(&self) -> &str {
        &self.backend
    }

    #[inline]
    pub(super) fn is_collider_index_valid(&self) -> bool {
        self.collider_index_valid
    }

    pub(crate) fn query_index(&self) -> &crate::queries::QueryIndex {
        self.query_cache
            .get_or_init(|| crate::queries::QueryIndex::build(self))
    }

    pub(crate) fn invalidate_query_cache(&mut self) {
        if self.query_cache.get().is_some() {
            let _ = self.query_cache.take();
        }
    }

    #[inline]
    pub(crate) fn mark_body_dirty(&mut self, handle: RigidBodyHandle) {
        self.dirty_writeback_bodies.push(handle);
        self.contacts_synced_live = false;
    }

    #[inline]
    pub(crate) fn invalidate_live_validation(&mut self) {
        self.full_validated_once
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.live_validate_armed
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn invalidate_body_index(&mut self) {
        self.body_index_valid = false;
        self.writeback_synced = false;
        self.contacts_synced_live = false;
        self.invalidate_live_validation();
    }

    pub(crate) fn ensure_body_index(&mut self) {
        if self.body_index_valid {
            return;
        }
        self.body_to_link.clear();
        for (link_idx, entry) in self.links.entries().iter().enumerate() {
            let (idx, generation) = entry.value.body.into_raw_parts();
            let idx = idx as usize;
            if self.body_to_link.len() <= idx {
                self.body_to_link.resize(idx + 1, None);
            }
            self.body_to_link[idx] = Some((generation, link_idx as u32));
        }
        self.body_index_valid = true;
    }

    #[inline]
    pub(crate) fn link_index_of_body(&self, handle: RigidBodyHandle) -> Option<u32> {
        let (idx, generation) = handle.into_raw_parts();
        self.body_to_link
            .get(idx as usize)
            .and_then(|slot| *slot)
            .and_then(|(g, link_idx)| (g == generation).then_some(link_idx))
    }

    pub(crate) fn ensure_collider_index(&mut self) {
        if self.collider_index_valid {
            return;
        }
        self.collider_to_entity.clear();
        for (id, link) in &self.links {
            let (idx, generation) = link.collider.into_raw_parts();
            let idx = idx as usize;
            if self.collider_to_entity.len() <= idx {
                self.collider_to_entity.resize(idx + 1, None);
            }
            self.collider_to_entity[idx] = Some((generation, id.clone()));
        }
        self.collider_index_valid = true;
    }

    pub(crate) fn index_collider(&mut self, handle: ColliderHandle, id: &str) {
        if !self.collider_index_valid {
            return;
        }
        let (idx, generation) = handle.into_raw_parts();
        let idx = idx as usize;
        if self.collider_to_entity.len() <= idx {
            self.collider_to_entity.resize(idx + 1, None);
        }
        self.collider_to_entity[idx] = Some((generation, id.to_owned()));
    }

    pub(crate) fn unindex_collider(&mut self, handle: ColliderHandle) {
        if !self.collider_index_valid {
            return;
        }
        let (idx, generation) = handle.into_raw_parts();
        if let Some(slot) = self.collider_to_entity.get_mut(idx as usize)
            && slot.as_ref().is_some_and(|(g, _)| *g == generation)
        {
            *slot = None;
        }
    }

    pub(crate) fn collider_entity(&self, handle: ColliderHandle) -> Option<&str> {
        if self.collider_index_valid {
            collider_entity_from_index(&self.collider_to_entity, handle)
        } else {
            self.links
                .iter()
                .find(|(_, link)| link.collider == handle)
                .map(|(id, _)| id.as_str())
        }
    }
}

#[inline]
pub(super) fn collider_entity_from_index(
    index: &[Option<(u32, String)>],
    handle: ColliderHandle,
) -> Option<&str> {
    let (idx, generation) = handle.into_raw_parts();
    index
        .get(idx as usize)
        .and_then(|slot| slot.as_ref())
        .and_then(|(g, id)| (*g == generation).then_some(id.as_str()))
}

mod world_bytes {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    const MAX_ENCODED: usize = 16 * 1024 * 1024;
    pub fn serialize<S: serde::Serializer>(
        world: &PhysicsWorld,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let bytes = postcard::to_allocvec(world).map_err(serde::ser::Error::custom)?;
        let encoded = STANDARD.encode(bytes);
        if encoded.len() > MAX_ENCODED {
            return Err(serde::ser::Error::custom(
                "2D solver checkpoint exceeds16MiB",
            ));
        }
        serializer.serialize_str(&encoded)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PhysicsWorld, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > MAX_ENCODED {
            return Err(serde::de::Error::custom(
                "2D solver checkpoint exceeds16MiB",
            ));
        }
        let bytes = STANDARD.decode(encoded).map_err(serde::de::Error::custom)?;
        postcard::from_bytes(&bytes).map_err(serde::de::Error::custom)
    }
}

pub(crate) fn body_kind(config: &RigidBody2d, swept_motor: bool) -> RigidBodyType {
    if swept_motor {
        return RigidBodyType::KinematicPositionBased;
    }
    match config.kind {
        BodyKind2d::Dynamic => RigidBodyType::Dynamic,
        BodyKind2d::Fixed => RigidBodyType::Fixed,
        BodyKind2d::Kinematic => RigidBodyType::KinematicVelocityBased,
    }
}

pub(crate) fn locked_axes(config: &RigidBody2d) -> LockedAxes {
    if config.lock_rotation {
        LockedAxes::ROTATION_LOCKED
    } else {
        LockedAxes::empty()
    }
}

pub(crate) fn sync_physics_handles(world: &mut EngineWorld) {
    let needs_sync = world
        .resource::<PhysicsState>()
        .is_some_and(|s| !s.links.is_handle_index_valid() || !s.joints.is_handle_index_valid());
    if !needs_sync {
        return;
    }
    let (link_handles, joint_handles) = {
        let state = world.resource::<PhysicsState>().unwrap();
        let lh = if !state.links.is_handle_index_valid() {
            Some(
                state
                    .links
                    .entries()
                    .iter()
                    .map(|e| world.entity_handle(&e.id))
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let jh = if !state.joints.is_handle_index_valid() {
            Some(
                state
                    .joints
                    .entries()
                    .iter()
                    .map(|e| world.entity_handle(&e.id))
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        (lh, jh)
    };
    let state = world.resource_mut::<PhysicsState>().unwrap();
    if let Some(handles) = link_handles {
        state.links.apply_synced_handles(&handles);
    }
    if let Some(handles) = joint_handles {
        state.joints.apply_synced_handles(&handles);
    }
}
