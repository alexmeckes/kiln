//! Complete Rapier state plus stable authored-to-backend correspondence.
use crate::link_map::LinkMap;
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d};
use engine_core::{EngineWorld, Transform};
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

mod pairs;
#[cfg(test)]
mod tests;
mod validation;

pub(crate) use pairs::{apply_delta_pairs, diff_pairs};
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

/// Transient reconciliation plan computed from fine-grained `PHYSICS2D` epochs and the
/// bounded dirty-handle log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReconcilePlan {
    /// Zero 2D physics-relevant mutations since the last reconcile: O(1) skip.
    Skip,
    /// Only in-place component mutations on `k <= 512` dirty handles: O(k) reconcile.
    Incremental { since_epoch: u64 },
    /// Structural/topology change, resource write, log overflow, or cold state: O(N) full reconcile.
    Full,
}

/// Transient reconciliation stamp updated via interior mutability so capturing the
/// post-step mutation epoch never triggers spurious `resource_mut` change tracking.
#[derive(Default)]
pub(crate) struct ReconcileStampCache {
    pub(crate) world_instance_id: u64,
    pub(crate) world_swap_epoch: u64,
    pub(crate) topology_epoch: u64,
    pub(crate) physics_epoch: u64,
    pub(crate) physics_state_ver: u64,
    pub(crate) collision_exceptions_ver: u64,
    pub(crate) valid: bool,
}

pub(crate) struct PhysicsState {
    pub collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    pub world: PhysicsWorld,
    pub links: LinkMap<BodyLink>,
    pub joints: LinkMap<crate::joints_backend::JointLink>,
    /// Sorted, deduplicated active contact pairs as `(link_idx_a, link_idx_b)` with `a < b`.
    /// Serialized identically to `BTreeSet<(String, String)>`.
    pub contacts: Vec<(u32, u32)>,
    /// Sorted, deduplicated active sensor pairs as `(link_idx_a, link_idx_b)` with `a < b`.
    pub sensors: Vec<(u32, u32)>,
    pub invalid_deserialized_pairs: bool,
    pub pending_removed_contacts: Vec<Pair>,
    pub pending_removed_sensors: Vec<Pair>,
    pub clean_no_motion_settings: bool,
    pub clean_no_mass_properties: bool,
    pub clean_no_physics_material: bool,
    pub physics_material_link_count: usize,
    pub material_links_valid: bool,
    pub motor_link_count: usize,
    pub top_down_motor_link_count: usize,
    pub motor_counts_valid: bool,
    pub reconcile_stamp: std::sync::Mutex<ReconcileStampCache>,
    pub(super) collider_to_link: Vec<Option<(u32, u32)>>,
    collider_index_valid: bool,
    body_to_link: Vec<Option<(u32, u32)>>,
    body_index_valid: bool,
    pub dirty_writeback_bodies: Vec<RigidBodyHandle>,
    pub writeback_synced: bool,
    pub reconcile_presentation_epoch: u64,
    pub reconcile_reset_epoch: u64,
    pub reconcile_epoch_valid: bool,
    pub full_validated_once: std::sync::atomic::AtomicBool,
    pub live_validate_armed: std::sync::atomic::AtomicBool,
    pub live_dirty_links: Vec<u32>,
    pub contacts_synced_live: bool,
    pub contacts_dirty: bool,
    pub contacts_delta_only: bool,
    pub live_dirty_contact_pairs: Vec<(u32, u32)>,
    pub live_dirty_sensor_pairs: Vec<(u32, u32)>,
    pub all_links_enabled: bool,
    pub has_parented_links: bool,
    pub no_motor_links: bool,
    pub(crate) cached_pair_filter: Option<Arc<crate::collision_exceptions::PairFilter>>,
    pub(crate) shadow_cache: std::sync::Mutex<crate::lighting::ColliderShadowCache>,
    query_cache: std::sync::OnceLock<crate::queries::QueryIndex>,
    pub(crate) character_cache: Option<crate::character::CharacterQueryCache2d>,
    pub(crate) top_down_cache: Option<crate::top_down::TopDownQueryCache2d>,
}

struct ContactPairsRef2d<'a> {
    links: &'a LinkMap<BodyLink>,
    pairs: &'a [(u32, u32)],
}

impl Serialize for ContactPairsRef2d<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let entries = self.links.entries();
        let mut seq = serializer.serialize_seq(Some(self.pairs.len()))?;
        for &(a, b) in self.pairs {
            let ida = &entries[a as usize].id;
            let idb = &entries[b as usize].id;
            seq.serialize_element(&(ida.as_str(), idb.as_str()))?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct PhysicsStateWireSer<'a> {
    collision_exceptions: &'a [engine_core::collision_exceptions::CollisionException],
    backend: &'a str,
    #[serde(with = "world_bytes")]
    world: &'a PhysicsWorld,
    links: &'a LinkMap<BodyLink>,
    joints: &'a LinkMap<crate::joints_backend::JointLink>,
    contacts: ContactPairsRef2d<'a>,
    sensors: ContactPairsRef2d<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PhysicsStateWireDe {
    collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    #[serde(with = "world_bytes")]
    world: PhysicsWorld,
    links: LinkMap<BodyLink>,
    joints: LinkMap<crate::joints_backend::JointLink>,
    contacts: Vec<Pair>,
    sensors: Vec<Pair>,
}

fn decode_pair_set_2d(
    links: &LinkMap<BodyLink>,
    raw: Vec<Pair>,
    invalid: &mut bool,
) -> Vec<(u32, u32)> {
    let mut out = Vec::with_capacity(raw.len());
    for (a, b) in raw {
        if a >= b {
            *invalid = true;
            continue;
        }
        if let (Some(ia), Some(ib)) = (links.position(&a), links.position(&b)) {
            out.push((ia as u32, ib as u32));
        } else {
            *invalid = true;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl Serialize for PhysicsState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        PhysicsStateWireSer {
            collision_exceptions: &self.collision_exceptions,
            backend: &self.backend,
            world: &self.world,
            links: &self.links,
            joints: &self.joints,
            contacts: ContactPairsRef2d {
                links: &self.links,
                pairs: &self.contacts,
            },
            sensors: ContactPairsRef2d {
                links: &self.links,
                pairs: &self.sensors,
            },
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PhysicsState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PhysicsStateWireDe::deserialize(deserializer)?;
        let mut invalid_deserialized_pairs = false;
        let contacts =
            decode_pair_set_2d(&wire.links, wire.contacts, &mut invalid_deserialized_pairs);
        let sensors =
            decode_pair_set_2d(&wire.links, wire.sensors, &mut invalid_deserialized_pairs);
        Ok(Self {
            collision_exceptions: wire.collision_exceptions,
            backend: wire.backend,
            world: wire.world,
            links: wire.links,
            joints: wire.joints,
            contacts,
            sensors,
            invalid_deserialized_pairs,
            pending_removed_contacts: Vec::new(),
            pending_removed_sensors: Vec::new(),
            clean_no_motion_settings: false,
            clean_no_mass_properties: false,
            clean_no_physics_material: false,
            physics_material_link_count: 0,
            material_links_valid: false,
            motor_link_count: 0,
            top_down_motor_link_count: 0,
            motor_counts_valid: false,
            reconcile_stamp: std::sync::Mutex::new(ReconcileStampCache::default()),
            collider_to_link: Vec::new(),
            collider_index_valid: false,
            body_to_link: Vec::new(),
            body_index_valid: false,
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
            contacts_delta_only: false,
            live_dirty_contact_pairs: Vec::new(),
            live_dirty_sensor_pairs: Vec::new(),
            all_links_enabled: false,
            has_parented_links: true,
            no_motor_links: false,
            cached_pair_filter: None,
            shadow_cache: std::sync::Mutex::new(crate::lighting::ColliderShadowCache::default()),
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
            top_down_cache: None,
        })
    }
}

impl Default for PhysicsState {
    fn default() -> Self {
        Self {
            collision_exceptions: Vec::new(),
            backend: BACKEND.into(),
            world: PhysicsWorld::default(),
            links: LinkMap::new(),
            joints: LinkMap::new(),
            contacts: Vec::new(),
            sensors: Vec::new(),
            invalid_deserialized_pairs: false,
            pending_removed_contacts: Vec::new(),
            pending_removed_sensors: Vec::new(),
            clean_no_motion_settings: true,
            clean_no_mass_properties: true,
            clean_no_physics_material: true,
            physics_material_link_count: 0,
            material_links_valid: true,
            motor_link_count: 0,
            top_down_motor_link_count: 0,
            motor_counts_valid: true,
            reconcile_stamp: std::sync::Mutex::new(ReconcileStampCache::default()),
            collider_to_link: Vec::new(),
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
            contacts_delta_only: false,
            live_dirty_contact_pairs: Vec::new(),
            live_dirty_sensor_pairs: Vec::new(),
            all_links_enabled: true,
            has_parented_links: false,
            no_motor_links: true,
            cached_pair_filter: None,
            shadow_cache: std::sync::Mutex::new(crate::lighting::ColliderShadowCache::default()),
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
            top_down_cache: None,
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
            invalid_deserialized_pairs: self.invalid_deserialized_pairs,
            pending_removed_contacts: Vec::new(),
            pending_removed_sensors: Vec::new(),
            clean_no_motion_settings: false,
            clean_no_mass_properties: false,
            clean_no_physics_material: false,
            physics_material_link_count: 0,
            material_links_valid: empty,
            motor_link_count: 0,
            top_down_motor_link_count: 0,
            motor_counts_valid: empty,
            reconcile_stamp: std::sync::Mutex::new(ReconcileStampCache::default()),
            collider_to_link: Vec::new(),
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
            contacts_delta_only: false,
            live_dirty_contact_pairs: Vec::new(),
            live_dirty_sensor_pairs: Vec::new(),
            all_links_enabled: empty,
            has_parented_links: !empty,
            no_motor_links: empty,
            cached_pair_filter: None,
            shadow_cache: std::sync::Mutex::new(crate::lighting::ColliderShadowCache::default()),
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
            top_down_cache: None,
        }
    }
}

impl PhysicsState {
    pub(crate) fn stamp_reconciled(&self, world: &EngineWorld) {
        if let Ok(mut cache) = self.reconcile_stamp.lock() {
            cache.world_instance_id = world.world_instance_id();
            cache.world_swap_epoch = world.world_swap_epoch();
            cache.topology_epoch = world.topology_epoch();
            cache.physics_epoch = world.physics2d_mutation_epoch();
            cache.physics_state_ver = world.resource_mutation_version::<PhysicsState>();
            cache.collision_exceptions_ver = world.resource_mutation_version_by_name(
                engine_core::collision_exceptions::collision_exceptions_name::<2>(),
            );
            cache.valid = true;
        }
    }

    pub(crate) fn reconcile_plan(&self, world: &EngineWorld) -> ReconcilePlan {
        if !self.reconcile_epoch_valid
            || !self.collider_index_valid
            || !self.links.is_handle_index_valid()
            || !self.joints.is_handle_index_valid()
            || world.presentation_epoch() != self.reconcile_presentation_epoch
            || world.presentation_reset_epoch() != self.reconcile_reset_epoch
        {
            return ReconcilePlan::Full;
        }
        let Ok(cache) = self.reconcile_stamp.lock() else {
            return ReconcilePlan::Full;
        };
        if !cache.valid
            || cache.world_instance_id != world.world_instance_id()
            || cache.world_swap_epoch != world.world_swap_epoch()
            || cache.topology_epoch != world.topology_epoch()
            || cache.physics_state_ver != world.resource_mutation_version::<PhysicsState>()
            || cache.collision_exceptions_ver
                != world.resource_mutation_version_by_name(
                    engine_core::collision_exceptions::collision_exceptions_name::<2>(),
                )
        {
            return ReconcilePlan::Full;
        }
        let current_epoch = world.physics2d_mutation_epoch();
        if current_epoch == cache.physics_epoch {
            return ReconcilePlan::Skip;
        }
        match world.physics2d_dirty_handles_since(cache.physics_epoch) {
            Some(entries) if !entries.is_empty() => ReconcilePlan::Incremental {
                since_epoch: cache.physics_epoch,
            },
            _ => ReconcilePlan::Full,
        }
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

    pub(crate) fn update_query_cache_dynamic(&mut self, link_indices: Option<&[u32]>) {
        if let Some(index) = self.query_cache.get_mut()
            && !index.update_dynamic_links(&self.world.colliders, self.links.len(), link_indices)
        {
            let _ = self.query_cache.take();
        }
    }

    pub(crate) fn invalidate_character_cache(&mut self) {
        self.character_cache = None;
    }

    pub(crate) fn invalidate_top_down_cache(&mut self) {
        self.top_down_cache = None;
    }

    pub(crate) fn pair_filter(&mut self) -> Arc<crate::collision_exceptions::PairFilter> {
        if let Some(filter) = &self.cached_pair_filter {
            return Arc::clone(filter);
        }
        let filter = Arc::new(crate::collision_exceptions::PairFilter::new(self));
        self.cached_pair_filter = Some(Arc::clone(&filter));
        filter
    }

    #[inline]
    pub(crate) fn invalidate_pair_filter(&mut self) {
        self.cached_pair_filter = None;
    }

    #[inline]
    pub(crate) fn mark_body_dirty(&mut self, handle: RigidBodyHandle) {
        self.dirty_writeback_bodies.push(handle);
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
        self.collider_index_valid = false;
        self.writeback_synced = false;
        self.contacts_synced_live = false;
        self.contacts_delta_only = false;
        self.cached_pair_filter = None;
        self.invalidate_live_validation();
    }

    pub(crate) fn snapshot_contact_ids(&self) -> (Vec<Pair>, Vec<Pair>) {
        let entries = self.links.entries();
        let contacts = self
            .contacts
            .iter()
            .map(|&(a, b)| {
                (
                    entries[a as usize].id.clone(),
                    entries[b as usize].id.clone(),
                )
            })
            .collect();
        let sensors = self
            .sensors
            .iter()
            .map(|&(a, b)| {
                (
                    entries[a as usize].id.clone(),
                    entries[b as usize].id.clone(),
                )
            })
            .collect();
        (contacts, sensors)
    }

    pub(crate) fn restore_contact_ids(
        &mut self,
        contacts: Vec<Pair>,
        sensors: Vec<Pair>,
        dropped: &impl Fn(&str) -> bool,
    ) {
        self.contacts.clear();
        self.sensors.clear();
        for (a, b) in contacts {
            if dropped(&a) || dropped(&b) {
                continue;
            }
            if let (Some(ia), Some(ib)) = (self.links.position(&a), self.links.position(&b)) {
                self.contacts.push((ia as u32, ib as u32));
            } else {
                self.pending_removed_contacts.push((a, b));
            }
        }
        self.contacts.sort_unstable();
        self.contacts.dedup();
        for (a, b) in sensors {
            if dropped(&a) || dropped(&b) {
                continue;
            }
            if let (Some(ia), Some(ib)) = (self.links.position(&a), self.links.position(&b)) {
                self.sensors.push((ia as u32, ib as u32));
            } else {
                self.pending_removed_sensors.push((a, b));
            }
        }
        self.sensors.sort_unstable();
        self.sensors.dedup();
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
        self.collider_to_link.clear();
        for (link_idx, entry) in self.links.entries().iter().enumerate() {
            let (idx, generation) = entry.value.collider.into_raw_parts();
            let idx = idx as usize;
            if self.collider_to_link.len() <= idx {
                self.collider_to_link.resize(idx + 1, None);
            }
            self.collider_to_link[idx] = Some((generation, link_idx as u32));
        }
        self.collider_index_valid = true;
    }

    #[inline]
    pub(crate) fn link_index_of_collider(&self, handle: ColliderHandle) -> Option<u32> {
        link_idx_from_collider_index(&self.collider_to_link, handle)
    }

    pub(crate) fn collider_entity(&self, handle: ColliderHandle) -> Option<&str> {
        if self.collider_index_valid {
            self.link_index_of_collider(handle)
                .and_then(|idx| self.links.entries().get(idx as usize))
                .map(|entry| entry.id.as_str())
        } else {
            self.links
                .iter()
                .find(|(_, link)| link.collider == handle)
                .map(|(id, _)| id.as_str())
        }
    }
}

#[inline]
pub(super) fn link_idx_from_collider_index(
    index: &[Option<(u32, u32)>],
    handle: ColliderHandle,
) -> Option<u32> {
    let (idx, generation) = handle.into_raw_parts();
    index
        .get(idx as usize)
        .and_then(|slot| *slot)
        .and_then(|(g, link_idx)| (g == generation).then_some(link_idx))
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
