//! Persistent Rapier3D backend state, transient shape proofs, and checkpoint validation.
use crate::link_map::LinkMap;
use crate::{
    BACKEND, BodyMassProperties3d, BodyMotionSettings3d, CharacterController,
    CharacterMotionReceipt, CharacterPlatform, Collider, CollisionGroups, CompoundCollider,
    ConvexCollider, MAX_BODIES, PhysicsMaterial3d, RigidBody, ShapeKind, TriMeshCollider,
    character, character_motion, collision_exceptions, convex, geometry, joints_backend,
    mass_properties, material, motion_settings, physical_parent_for_view, physical_world_transform,
    platform, pose_near, queries, same_transform_bits, validate_body, validate_collider, vehicle,
};
use engine_core::{EngineWorld, Terrain, Transform};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};

pub(crate) type IdPair = (String, String);

fn default_enabled() -> bool {
    true
}

fn is_enabled(value: &bool) -> bool {
    *value
}

#[derive(Clone, Copy)]
pub(crate) struct ShapeSourceFlags {
    pub(crate) has_mesh: bool,
    pub(crate) has_terrain: bool,
    pub(crate) has_convex: bool,
    pub(crate) has_compound: bool,
}

pub(crate) struct VerifiedShape {
    shape: SharedShape,
    expected_mass_properties: MassProperties,
    collider_shape: ShapeKind,
    scale_bits: [u32; 3],
    sources: ShapeSourceFlags,
    mass_bits: u32,
    mass_properties: Option<Box<BodyMassProperties3d>>,
}

/// Transient proof that a live Rapier `SharedShape` (by `Arc::ptr_eq`) and its
/// resolved `MassProperties` were built from and validated against this `BodyLink`'s
/// cached geometry configuration, scale, mass, and mass-property overrides. Never
/// serialized; resets to `None` on `Deserialize` and `Clone` so restored, cloned,
/// or tampered resources always run complete validation.
#[derive(Default)]
pub(crate) struct ShapeProof(pub(crate) Option<VerifiedShape>);

impl Clone for ShapeProof {
    fn clone(&self) -> Self {
        Self(None)
    }
}

impl ShapeProof {
    pub(crate) fn new(
        shape: SharedShape,
        expected_mass_properties: MassProperties,
        config: &RigidBody,
        collider_config: &Collider,
        last_transform: &Transform,
        sources: ShapeSourceFlags,
        mass_properties: Option<Box<BodyMassProperties3d>>,
    ) -> Self {
        let Some(collider_shape) = ShapeKind::from_str(&collider_config.shape) else {
            return Self(None);
        };
        Self(Some(VerifiedShape {
            shape,
            expected_mass_properties,
            collider_shape,
            scale_bits: last_transform.scale.map(f32::to_bits),
            sources,
            mass_bits: config.mass.to_bits(),
            mass_properties,
        }))
    }

    pub(crate) fn update_mass(
        &mut self,
        mass_properties: Option<Box<BodyMassProperties3d>>,
        expected_mass_properties: MassProperties,
    ) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
            proof.expected_mass_properties = expected_mass_properties;
        }
    }

    pub(crate) fn set_mass_settings(&mut self, mass_properties: Option<Box<BodyMassProperties3d>>) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
        }
    }

    #[inline]
    pub(crate) fn matches_shape(&self, shape: &SharedShape, link: &BodyLink) -> bool {
        self.0.as_ref().is_some_and(|proof| {
            std::sync::Arc::ptr_eq(&proof.shape.0, &shape.0)
                && ShapeKind::from_str(&link.collider_config.shape) == Some(proof.collider_shape)
                && proof.scale_bits == link.last_transform.scale.map(f32::to_bits)
                && proof.sources.has_mesh == link.mesh_config.is_some()
                && proof.sources.has_terrain == link.terrain_config.is_some()
                && proof.sources.has_convex == link.convex_config.is_some()
                && proof.sources.has_compound == link.compound_config.is_some()
        })
    }

    #[inline]
    pub(crate) fn verify(
        &self,
        collider: &rapier3d::prelude::Collider,
        link: &BodyLink,
    ) -> Option<MassProperties> {
        let proof = self.0.as_ref()?;
        if self.matches_shape(collider.shared_shape(), link)
            && proof.mass_bits == link.config.mass.to_bits()
            && proof.mass_properties.as_deref() == link.mass_properties.as_deref()
        {
            Some(proof.expected_mass_properties)
        } else {
            None
        }
    }
}

const MAX_SAFE_CHANGE_TICK_DELTA: u32 = 1_000_000;

/// Transient per-link change-tick proof for unchanged complex geometry components
/// (`TriMeshCollider`, `Terrain`, `ConvexCollider`, `CompoundCollider`). Never
/// serialized and resets on `Clone` so restored or cloned resources always run
/// complete geometry comparisons and validation.
#[derive(Default)]
pub(crate) struct ComplexGeomStamp {
    swap_epoch: std::sync::atomic::AtomicU64,
    // Encodes `0` (unset) or `(1u64 << 32) | (change_tick as u64)`.
    mesh_tick: std::sync::atomic::AtomicU64,
    terrain_tick: std::sync::atomic::AtomicU64,
    convex_tick: std::sync::atomic::AtomicU64,
    compound_tick: std::sync::atomic::AtomicU64,
}

impl Clone for ComplexGeomStamp {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl ComplexGeomStamp {
    #[inline]
    fn matches_slot(
        &self,
        slot: &std::sync::atomic::AtomicU64,
        swap_epoch: u64,
        now_tick: u32,
        current_tick: Option<u32>,
    ) -> bool {
        let Some(cur) = current_tick else {
            return false;
        };
        let stamped_epoch = self.swap_epoch.load(std::sync::atomic::Ordering::Relaxed);
        if stamped_epoch == 0 || stamped_epoch != swap_epoch {
            return false;
        }
        let packed = slot.load(std::sync::atomic::Ordering::Relaxed);
        if packed == 0 {
            return false;
        }
        let stamped_tick = packed as u32;
        stamped_tick == cur && now_tick.wrapping_sub(stamped_tick) < MAX_SAFE_CHANGE_TICK_DELTA
    }

    #[inline]
    fn record_slot(
        &self,
        slot: &std::sync::atomic::AtomicU64,
        swap_epoch: u64,
        now_tick: u32,
        current_tick: Option<u32>,
    ) {
        if swap_epoch == 0 {
            return;
        }
        if let Some(cur) = current_tick
            && cur != now_tick
            && now_tick.wrapping_sub(cur) < MAX_SAFE_CHANGE_TICK_DELTA
        {
            let prev_epoch = self.swap_epoch.load(std::sync::atomic::Ordering::Relaxed);
            if prev_epoch != swap_epoch {
                self.mesh_tick
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.terrain_tick
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.convex_tick
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.compound_tick
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.swap_epoch
                    .store(swap_epoch, std::sync::atomic::Ordering::Relaxed);
            }
            slot.store(
                (1u64 << 32) | (cur as u64),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }

    #[inline]
    pub(crate) fn matches_mesh(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) -> bool {
        self.matches_slot(&self.mesh_tick, swap_epoch, now_tick, cur)
    }

    #[inline]
    pub(crate) fn matches_terrain(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) -> bool {
        self.matches_slot(&self.terrain_tick, swap_epoch, now_tick, cur)
    }

    #[inline]
    pub(crate) fn matches_convex(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) -> bool {
        self.matches_slot(&self.convex_tick, swap_epoch, now_tick, cur)
    }

    #[inline]
    pub(crate) fn matches_compound(
        &self,
        swap_epoch: u64,
        now_tick: u32,
        cur: Option<u32>,
    ) -> bool {
        self.matches_slot(&self.compound_tick, swap_epoch, now_tick, cur)
    }

    #[inline]
    pub(crate) fn record_mesh(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) {
        self.record_slot(&self.mesh_tick, swap_epoch, now_tick, cur);
    }

    #[inline]
    pub(crate) fn record_terrain(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) {
        self.record_slot(&self.terrain_tick, swap_epoch, now_tick, cur);
    }

    #[inline]
    pub(crate) fn record_convex(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) {
        self.record_slot(&self.convex_tick, swap_epoch, now_tick, cur);
    }

    #[inline]
    pub(crate) fn record_compound(&self, swap_epoch: u64, now_tick: u32, cur: Option<u32>) {
        self.record_slot(&self.compound_tick, swap_epoch, now_tick, cur);
    }
}

/// Transient reconciliation plan computed from fine-grained `PHYSICS3D` epochs and the
/// bounded dirty-handle log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReconcilePlan {
    /// Zero 3D physics-relevant mutations since the last reconcile: O(1) skip.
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BodyLink {
    pub(crate) body: RigidBodyHandle,
    pub(crate) character: bool,
    pub(crate) collider: ColliderHandle,
    pub(crate) collider_config: Collider,
    pub(crate) compound_config: Option<Box<CompoundCollider>>,
    pub(crate) config: RigidBody,
    pub(crate) convex_config: Option<Box<ConvexCollider>>,
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    pub(crate) enabled: bool,
    pub(crate) generation: u64,
    pub(crate) groups_config: Option<Box<CollisionGroups>>,
    pub(crate) last_local: Transform,
    pub(crate) last_transform: Transform,
    pub(crate) mass_properties: Option<Box<BodyMassProperties3d>>,
    pub(crate) mesh_config: Option<Box<TriMeshCollider>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) motion_receipt: Option<Box<CharacterMotionReceipt>>,
    pub(crate) motion_settings: Option<Box<BodyMotionSettings3d>>,
    // A zero-time reactivation may retain historical motion until the next step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) motion_suspended: bool,
    pub(crate) parent_matrix: Option<Box<[[f32; 4]; 4]>>,
    pub(crate) physics_material: Option<Box<PhysicsMaterial3d>>,
    pub(crate) platform: bool,
    pub(crate) platform_policy: Option<Box<CharacterPlatform>>,
    pub(crate) terrain_config: Option<Box<engine_model::TerrainDefinition>>,
    #[serde(skip)]
    pub(crate) validated_shape: ShapeProof,
    #[serde(skip)]
    pub(crate) geom_stamp: ComplexGeomStamp,
    #[serde(skip)]
    pub(crate) last_body_pose_bits: Option<[u32; 7]>,
    #[serde(skip)]
    pub(crate) local_matches_world: bool,
}

pub(crate) struct PhysicsState {
    pub(crate) collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    pub(crate) backend: String,
    pub(crate) world: PhysicsWorld,
    pub(crate) links: LinkMap<BodyLink>,
    pub(crate) joints: LinkMap<joints_backend::JointLink>,
    /// Sorted, deduplicated active contact pairs as `(link_idx_a, link_idx_b)` with `a < b`.
    /// Because `LinkMap` is strictly sorted by ascending UUID, integer order is 100% isomorphic
    /// to `(uuid_a, uuid_b)` order. Serialized identically to `BTreeSet<(String, String)>`.
    pub(crate) contacts: Vec<(u32, u32)>,
    /// Sorted, deduplicated active sensor pairs as `(link_idx_a, link_idx_b)` with `a < b`.
    pub(crate) sensors: Vec<(u32, u32)>,
    pub(crate) invalid_deserialized_pairs: bool,
    pub(crate) pending_removed_contacts: Vec<(String, String)>,
    pub(crate) pending_removed_sensors: Vec<(String, String)>,
    pub(crate) clean_no_motion_settings: bool,
    pub(crate) clean_no_mass_properties: bool,
    pub(crate) clean_no_physics_material: bool,
    pub(crate) physics_material_link_count: usize,
    pub(crate) material_links_valid: bool,
    pub(crate) cached_world_vertices: usize,
    pub(crate) cached_world_triangles: usize,
    pub(crate) cached_world_points: usize,
    pub(crate) geom_totals_valid: bool,
    pub(crate) reconcile_stamp: std::sync::Mutex<ReconcileStampCache>,
    pub(crate) collider_to_link: Vec<Option<(u32, u32)>>,
    pub(crate) collider_index_valid: bool,
    pub(crate) body_to_link: Vec<Option<(u32, u32)>>,
    pub(crate) body_index_valid: bool,
    pub(crate) dirty_writeback_bodies: Vec<RigidBodyHandle>,
    pub(crate) writeback_synced: bool,
    pub(crate) reconcile_presentation_epoch: u64,
    pub(crate) reconcile_reset_epoch: u64,
    pub(crate) reconcile_epoch_valid: bool,
    pub(crate) full_validated_once: std::sync::atomic::AtomicBool,
    pub(crate) live_validate_armed: std::sync::atomic::AtomicBool,
    pub(crate) live_dirty_links: Vec<u32>,
    pub(crate) contacts_synced_live: bool,
    pub(crate) contacts_dirty: bool,
    pub(crate) all_links_enabled: bool,
    pub(crate) has_parented_links: bool,
    pub(crate) clean_no_motion_receipts: bool,
    pub(crate) motion_receipt_links: Vec<u32>,
    pub(crate) motion_receipt_links_valid: bool,
    pub(crate) cached_pair_filter: Option<std::sync::Arc<collision_exceptions::PairFilter>>,
    pub(crate) query_cache: std::sync::OnceLock<queries::QueryIndex>,
    pub(crate) character_cache: Option<character::CharacterQueryCache>,
}

struct ContactPairsRef<'a> {
    links: &'a LinkMap<BodyLink>,
    pairs: &'a [(u32, u32)],
}

impl Serialize for ContactPairsRef<'_> {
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
    backend: &'a str,
    collision_exceptions: &'a [engine_core::collision_exceptions::CollisionException],
    contacts: ContactPairsRef<'a>,
    joints: &'a LinkMap<joints_backend::JointLink>,
    links: &'a LinkMap<BodyLink>,
    sensors: ContactPairsRef<'a>,
    #[serde(with = "world_bytes")]
    world: &'a PhysicsWorld,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PhysicsStateWireDe {
    collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    #[serde(with = "world_bytes")]
    world: PhysicsWorld,
    links: LinkMap<BodyLink>,
    joints: LinkMap<joints_backend::JointLink>,
    contacts: Vec<(String, String)>,
    sensors: Vec<(String, String)>,
}

fn decode_pair_set(
    links: &LinkMap<BodyLink>,
    raw: Vec<(String, String)>,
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
            contacts: ContactPairsRef {
                links: &self.links,
                pairs: &self.contacts,
            },
            sensors: ContactPairsRef {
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
        let contacts = decode_pair_set(&wire.links, wire.contacts, &mut invalid_deserialized_pairs);
        let sensors = decode_pair_set(&wire.links, wire.sensors, &mut invalid_deserialized_pairs);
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
            cached_world_vertices: 0,
            cached_world_triangles: 0,
            cached_world_points: 0,
            geom_totals_valid: false,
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
            all_links_enabled: false,
            has_parented_links: true,
            clean_no_motion_receipts: false,
            motion_receipt_links: Vec::new(),
            motion_receipt_links_valid: false,
            cached_pair_filter: None,
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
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
            cached_world_vertices: 0,
            cached_world_triangles: 0,
            cached_world_points: 0,
            geom_totals_valid: true,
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
            all_links_enabled: true,
            has_parented_links: false,
            clean_no_motion_receipts: true,
            motion_receipt_links: Vec::new(),
            motion_receipt_links_valid: true,
            cached_pair_filter: None,
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
        }
    }
}

impl Clone for PhysicsState {
    fn clone(&self) -> Self {
        // The builder clones its validated initial resource when creating worlds.
        let bytes = postcard::to_allocvec(&self.world).expect("serializable Rapier world");
        let empty = self.links.is_empty();
        Self {
            collision_exceptions: self.collision_exceptions.clone(),
            backend: self.backend.clone(),
            world: postcard::from_bytes(&bytes).expect("valid internal Rapier bytes"),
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
            cached_world_vertices: 0,
            cached_world_triangles: 0,
            cached_world_points: 0,
            geom_totals_valid: empty,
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
            all_links_enabled: empty,
            has_parented_links: !empty,
            clean_no_motion_receipts: empty,
            motion_receipt_links: Vec::new(),
            motion_receipt_links_valid: empty,
            cached_pair_filter: None,
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
        }
    }
}

impl PhysicsState {
    #[inline]
    pub(crate) fn geom_counts(
        mesh: Option<&TriMeshCollider>,
        convex: Option<&ConvexCollider>,
        compound: Option<&CompoundCollider>,
    ) -> (usize, usize, usize) {
        let (v, t) = mesh.map_or((0, 0), |m| (m.vertices.len(), m.triangles.len()));
        let p = convex::point_count(convex, compound);
        (v, t, p)
    }

    #[inline]
    pub(crate) fn link_geom_counts(link: &BodyLink) -> (usize, usize, usize) {
        Self::geom_counts(
            link.mesh_config.as_deref(),
            link.convex_config.as_deref(),
            link.compound_config.as_deref(),
        )
    }

    pub(crate) fn ensure_geom_totals(&mut self) {
        if self.geom_totals_valid {
            return;
        }
        let (mut v, mut t, mut p) = (0usize, 0usize, 0usize);
        for link in self.links.values() {
            let (lv, lt, lp) = Self::link_geom_counts(link);
            v += lv;
            t += lt;
            p += lp;
        }
        self.cached_world_vertices = v;
        self.cached_world_triangles = t;
        self.cached_world_points = p;
        self.geom_totals_valid = true;
    }

    #[inline]
    pub(crate) fn add_geom_counts(&mut self, (v, t, p): (usize, usize, usize)) {
        if self.geom_totals_valid {
            self.cached_world_vertices += v;
            self.cached_world_triangles += t;
            self.cached_world_points += p;
        }
    }

    #[inline]
    pub(crate) fn sub_geom_counts(&mut self, (v, t, p): (usize, usize, usize)) {
        if self.geom_totals_valid {
            self.cached_world_vertices -= v;
            self.cached_world_triangles -= t;
            self.cached_world_points -= p;
        }
    }

    pub(crate) fn stamp_reconciled(&self, world: &EngineWorld) {
        if let Ok(mut cache) = self.reconcile_stamp.lock() {
            cache.world_instance_id = world.world_instance_id();
            cache.world_swap_epoch = world.world_swap_epoch();
            cache.topology_epoch = world.topology_epoch();
            cache.physics_epoch = world.physics3d_mutation_epoch();
            cache.physics_state_ver = world.resource_mutation_version::<PhysicsState>();
            cache.collision_exceptions_ver = world.resource_mutation_version_by_name(
                engine_core::collision_exceptions::collision_exceptions_name::<3>(),
            );
            cache.valid = true;
        }
    }

    pub(crate) fn reconcile_plan(&self, world: &EngineWorld) -> ReconcilePlan {
        if !self.reconcile_epoch_valid
            || !self.geom_totals_valid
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
                    engine_core::collision_exceptions::collision_exceptions_name::<3>(),
                )
        {
            return ReconcilePlan::Full;
        }
        let current_epoch = world.physics3d_mutation_epoch();
        if current_epoch == cache.physics_epoch {
            return ReconcilePlan::Skip;
        }
        match world.physics3d_dirty_handles_since(cache.physics_epoch) {
            Some(entries) if !entries.is_empty() => ReconcilePlan::Incremental {
                since_epoch: cache.physics_epoch,
            },
            _ => ReconcilePlan::Full,
        }
    }

    pub(crate) fn query_index(&self) -> &queries::QueryIndex {
        self.query_cache
            .get_or_init(|| queries::QueryIndex::build(self))
    }

    pub(crate) fn invalidate_query_cache(&mut self) {
        if self.query_cache.get().is_some() {
            let _ = self.query_cache.take();
        }
    }

    /// Incrementally update dynamic colliders in an existing persistent `QueryIndex`
    /// without dropping or rebuilding the static BVH. Drops the index only if a static
    /// collider moved or link topology changed.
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

    pub(crate) fn pair_filter(&mut self) -> std::sync::Arc<collision_exceptions::PairFilter> {
        if let Some(filter) = &self.cached_pair_filter {
            return std::sync::Arc::clone(filter);
        }
        let filter = std::sync::Arc::new(collision_exceptions::PairFilter::new(self));
        self.cached_pair_filter = Some(std::sync::Arc::clone(&filter));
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
        self.motion_receipt_links_valid = false;
        self.cached_pair_filter = None;
        self.invalidate_live_validation();
    }

    pub(crate) fn snapshot_contact_ids(&self) -> (Vec<IdPair>, Vec<IdPair>) {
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
        contacts: Vec<(String, String)>,
        sensors: Vec<(String, String)>,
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
        let (idx, generation) = handle.into_raw_parts();
        self.collider_to_link
            .get(idx as usize)
            .and_then(|slot| *slot)
            .and_then(|(g, link_idx)| (g == generation).then_some(link_idx))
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

mod world_bytes {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::cell::RefCell;

    const MAX_SCRATCH_BYTES: usize = 512 * 1024;

    thread_local! {
        static WORLD_BYTES_SCRATCH: RefCell<(Vec<u8>, String)> =
            const { RefCell::new((Vec::new(), String::new())) };
    }

    pub fn serialize<S: serde::Serializer>(
        world: &PhysicsWorld,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        WORLD_BYTES_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let (raw, encoded) = &mut *scratch;
            raw.clear();
            encoded.clear();
            let raw_vec = std::mem::take(raw);
            let filled = postcard::to_extend(world, raw_vec).map_err(serde::ser::Error::custom)?;
            *raw = filled;
            STANDARD.encode_string(raw.as_slice(), encoded);
            let res = serializer.serialize_str(encoded.as_str());
            raw.clear();
            encoded.clear();
            if raw.capacity() > MAX_SCRATCH_BYTES {
                *raw = Vec::new();
            }
            if encoded.capacity() > MAX_SCRATCH_BYTES * 2 {
                *encoded = String::new();
            }
            res
        })
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PhysicsWorld, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > 64 * 1024 * 1024 {
            return Err(serde::de::Error::custom("Physics checkpoint exceeds64MiB"));
        }
        let bytes = STANDARD.decode(encoded).map_err(serde::de::Error::custom)?;
        postcard::from_bytes(&bytes).map_err(serde::de::Error::custom)
    }
}

mod fast_merkle {
    use super::*;
    use serde::ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant, Serializer,
    };
    use std::fmt;

    const WIRE_ERROR: &str = "Wire values must be finite numbers";

    struct HashSink<'a> {
        sink: &'a mut dyn FnMut(&[u8]),
        buf: [u8; 1024],
        len: usize,
    }

    impl<'a> HashSink<'a> {
        fn new(sink: &'a mut dyn FnMut(&[u8])) -> Self {
            Self {
                sink,
                buf: [0u8; 1024],
                len: 0,
            }
        }

        #[inline]
        fn flush(&mut self) {
            if self.len > 0 {
                (self.sink)(&self.buf[..self.len]);
                self.len = 0;
            }
        }

        #[inline]
        fn write_byte(&mut self, b: u8) {
            if self.len == self.buf.len() {
                self.flush();
            }
            self.buf[self.len] = b;
            self.len += 1;
        }

        #[inline]
        fn write_bytes(&mut self, data: &[u8]) {
            if data.len() > self.buf.len() - self.len {
                self.flush();
                if data.len() >= self.buf.len() {
                    (self.sink)(data);
                    return;
                }
            }
            self.buf[self.len..self.len + data.len()].copy_from_slice(data);
            self.len += data.len();
        }
    }

    struct PostcardSink<'a, 'b>(&'a mut HashSink<'b>);

    impl postcard::ser_flavors::Flavor for PostcardSink<'_, '_> {
        type Output = ();

        #[inline]
        fn try_push(&mut self, data: u8) -> postcard::Result<()> {
            self.0.write_byte(data);
            Ok(())
        }

        #[inline]
        fn try_extend(&mut self, data: &[u8]) -> postcard::Result<()> {
            self.0.write_bytes(data);
            Ok(())
        }

        #[inline]
        fn finalize(self) -> postcard::Result<()> {
            self.0.flush();
            Ok(())
        }
    }

    #[derive(Debug)]
    struct BinarySerError(String);

    impl fmt::Display for BinarySerError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for BinarySerError {}

    impl ser::Error for BinarySerError {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    struct BinaryNormSerializer<'a, 'b>(&'a mut HashSink<'b>);

    impl<'a, 'b> Serializer for &mut BinaryNormSerializer<'a, 'b> {
        type Ok = ();
        type Error = BinarySerError;
        type SerializeSeq = Self;
        type SerializeTuple = Self;
        type SerializeTupleStruct = Self;
        type SerializeTupleVariant = Self;
        type SerializeMap = Self;
        type SerializeStruct = Self;
        type SerializeStructVariant = Self;

        #[inline]
        fn serialize_bool(self, v: bool) -> Result<(), Self::Error> {
            self.0.write_bytes(&[0x01, u8::from(v)]);
            Ok(())
        }
        #[inline]
        fn serialize_i8(self, v: i8) -> Result<(), Self::Error> {
            self.serialize_i64(i64::from(v))
        }
        #[inline]
        fn serialize_i16(self, v: i16) -> Result<(), Self::Error> {
            self.serialize_i64(i64::from(v))
        }
        #[inline]
        fn serialize_i32(self, v: i32) -> Result<(), Self::Error> {
            self.serialize_i64(i64::from(v))
        }
        #[inline]
        fn serialize_i64(self, v: i64) -> Result<(), Self::Error> {
            self.0.write_byte(0x02);
            self.0.write_bytes(&v.to_le_bytes());
            Ok(())
        }
        #[inline]
        fn serialize_u8(self, v: u8) -> Result<(), Self::Error> {
            self.serialize_u64(u64::from(v))
        }
        #[inline]
        fn serialize_u16(self, v: u16) -> Result<(), Self::Error> {
            self.serialize_u64(u64::from(v))
        }
        #[inline]
        fn serialize_u32(self, v: u32) -> Result<(), Self::Error> {
            self.serialize_u64(u64::from(v))
        }
        #[inline]
        fn serialize_u64(self, v: u64) -> Result<(), Self::Error> {
            self.0.write_byte(0x03);
            self.0.write_bytes(&v.to_le_bytes());
            Ok(())
        }
        #[inline]
        fn serialize_f32(self, v: f32) -> Result<(), Self::Error> {
            if !v.is_finite() {
                return Err(BinarySerError(WIRE_ERROR.into()));
            }
            let norm = if v == 0.0 { 0.0f32 } else { v };
            self.0.write_byte(0x04);
            self.0.write_bytes(&norm.to_le_bytes());
            Ok(())
        }
        #[inline]
        fn serialize_f64(self, v: f64) -> Result<(), Self::Error> {
            if !v.is_finite() {
                return Err(BinarySerError(WIRE_ERROR.into()));
            }
            let norm = if v == 0.0 { 0.0f64 } else { v };
            self.0.write_byte(0x05);
            self.0.write_bytes(&norm.to_le_bytes());
            Ok(())
        }
        #[inline]
        fn serialize_char(self, v: char) -> Result<(), Self::Error> {
            let mut buf = [0u8; 4];
            self.serialize_str(v.encode_utf8(&mut buf))
        }
        #[inline]
        fn serialize_str(self, v: &str) -> Result<(), Self::Error> {
            self.0.write_byte(0x06);
            self.0.write_bytes(&(v.len() as u64).to_le_bytes());
            self.0.write_bytes(v.as_bytes());
            Ok(())
        }
        #[inline]
        fn serialize_bytes(self, v: &[u8]) -> Result<(), Self::Error> {
            self.0.write_byte(0x07);
            self.0.write_bytes(&(v.len() as u64).to_le_bytes());
            self.0.write_bytes(v);
            Ok(())
        }
        #[inline]
        fn serialize_none(self) -> Result<(), Self::Error> {
            self.0.write_byte(0x08);
            Ok(())
        }
        #[inline]
        fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), Self::Error> {
            self.0.write_byte(0x09);
            value.serialize(self)
        }
        #[inline]
        fn serialize_unit(self) -> Result<(), Self::Error> {
            self.0.write_byte(0x0A);
            Ok(())
        }
        #[inline]
        fn serialize_unit_struct(self, _name: &'static str) -> Result<(), Self::Error> {
            self.0.write_byte(0x0A);
            Ok(())
        }
        #[inline]
        fn serialize_unit_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            variant: &'static str,
        ) -> Result<(), Self::Error> {
            self.0.write_byte(0x0B);
            self.serialize_str(variant)
        }
        #[inline]
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            value: &T,
        ) -> Result<(), Self::Error> {
            value.serialize(self)
        }
        #[inline]
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            _variant_index: u32,
            variant: &'static str,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.0.write_byte(0x0C);
            self.serialize_str(variant)?;
            value.serialize(self)
        }
        #[inline]
        fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
            self.0.write_byte(0x0D);
            Ok(self)
        }
        #[inline]
        fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, Self::Error> {
            self.0.write_byte(0x0D);
            Ok(self)
        }
        #[inline]
        fn serialize_tuple_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleStruct, Self::Error> {
            self.0.write_byte(0x0D);
            Ok(self)
        }
        #[inline]
        fn serialize_tuple_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleVariant, Self::Error> {
            self.0.write_byte(0x0E);
            self.serialize_str(variant)?;
            Ok(self)
        }
        #[inline]
        fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
            self.0.write_byte(0x0F);
            Ok(self)
        }
        #[inline]
        fn serialize_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStruct, Self::Error> {
            self.0.write_byte(0x10);
            Ok(self)
        }
        #[inline]
        fn serialize_struct_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStructVariant, Self::Error> {
            self.0.write_byte(0x11);
            self.serialize_str(variant)?;
            Ok(self)
        }
    }

    impl SerializeSeq for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> Result<(), Self::Error> {
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }
    impl SerializeTuple for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> Result<(), Self::Error> {
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }
    impl SerializeTupleStruct for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }
    impl SerializeTupleVariant for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }
    impl SerializeMap for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
            key.serialize(&mut **self)
        }
        #[inline]
        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }
    impl SerializeStruct for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.serialize_str(key)?;
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }
    impl SerializeStructVariant for &mut BinaryNormSerializer<'_, '_> {
        type Ok = ();
        type Error = BinarySerError;
        #[inline]
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<(), Self::Error> {
            self.serialize_str(key)?;
            value.serialize(&mut **self)
        }
        #[inline]
        fn end(self) -> Result<(), Self::Error> {
            self.0.write_byte(0xFF);
            Ok(())
        }
    }

    #[derive(Serialize)]
    struct PhysicsMetaSer<'a> {
        backend: &'a str,
        collision_exceptions: &'a [engine_core::collision_exceptions::CollisionException],
        contacts: ContactPairsRef<'a>,
        joints: &'a LinkMap<joints_backend::JointLink>,
        links: &'a LinkMap<BodyLink>,
        sensors: ContactPairsRef<'a>,
    }

    pub(super) fn hash_physics_state(
        state: &PhysicsState,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<(), String> {
        let mut hash_sink = HashSink::new(sink);
        let meta = PhysicsMetaSer {
            backend: &state.backend,
            collision_exceptions: &state.collision_exceptions,
            contacts: ContactPairsRef {
                links: &state.links,
                pairs: &state.contacts,
            },
            joints: &state.joints,
            links: &state.links,
            sensors: ContactPairsRef {
                links: &state.links,
                pairs: &state.sensors,
            },
        };
        meta.serialize(&mut BinaryNormSerializer(&mut hash_sink))
            .map_err(|e| e.0)?;
        hash_sink.write_bytes(b"\xFEworld\0");
        postcard::serialize_with_flavor(&state.world, PostcardSink(&mut hash_sink))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl PhysicsState {
    pub(crate) fn fast_merkle_hash(&self, sink: &mut dyn FnMut(&[u8])) -> Result<(), String> {
        fast_merkle::hash_physics_state(self, sink)
    }
}

#[derive(Default)]
struct ValidateHandleScratch {
    epoch: u64,
    seen_bodies: Vec<u64>,
    seen_colliders: Vec<u64>,
}

impl ValidateHandleScratch {
    fn begin(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.seen_bodies.fill(0);
            self.seen_colliders.fill(0);
            self.epoch = 1;
        }
        self.epoch
    }

    #[inline]
    fn mark(slots: &mut Vec<u64>, idx: usize, epoch: u64) -> bool {
        if idx >= slots.len() {
            slots.resize(idx + 1, 0);
        }
        if slots[idx] == epoch {
            false
        } else {
            slots[idx] = epoch;
            true
        }
    }
}

std::thread_local! {
    static VALIDATE_HANDLE_SCRATCH: std::cell::RefCell<ValidateHandleScratch> =
        std::cell::RefCell::new(ValidateHandleScratch::default());
}

/// Lazily synchronize transient `EntityHandle` indices on `PhysicsState::links` and `joints`.
/// O(1) no-op on steady-state ticks when already valid.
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

fn validate_single_link(
    value: &PhysicsState,
    id: &str,
    link: &BodyLink,
    has_collision_exceptions: bool,
    default_groups: InteractionGroups,
) -> Result<(), String> {
    if link.motion_suspended && link.motion_receipt.is_none() {
        return Err("Suspended character history requires a receipt".into());
    }
    if let Some(receipt) = link.motion_receipt.as_deref() {
        character_motion::validate_receipt(receipt)?;
        if !link.character
            || receipt.end_translation != link.last_transform.translation
            || receipt.end_rotation != link.last_transform.rotation
        {
            return Err("Character receipt endpoint differs from cached physical pose".into());
        }
    }
    let body = value
        .world
        .bodies
        .get(link.body)
        .ok_or("Missing physics body handle")?;
    let collider = value
        .world
        .colliders
        .get(link.collider)
        .ok_or("Missing physics collider handle")?;
    let expected_hooks = if has_collision_exceptions {
        collision_exceptions::active_hooks_for(value, id)
    } else {
        ActiveHooks::empty()
    };
    if collider.active_hooks() != expected_hooks
        || collider.active_events() != ActiveEvents::COLLISION_EVENTS
        || body.is_enabled() != link.enabled
        || collider.is_enabled() != link.enabled
        || collider.parent() != Some(link.body)
        // Every authored body owns one centered collider. Rapier serializes the
        // collider's local and world poses independently: validating only the body
        // would allow a re-signed checkpoint to move invisible collision geometry.
        || collider.position_wrt_parent() != Some(&Pose::IDENTITY)
        || collider.position() != body.position()
        || !body.translation().is_finite()
        || !body.rotation().is_finite()
        || !body.linvel().is_finite()
        || !body.angvel().is_finite()
        || body.user_force() != Vector::ZERO
        || body.user_torque() != Vector::ZERO
        || !collider.translation().is_finite()
        || !collider.rotation().is_finite()
    {
        return Err(
            "Physics checkpoint contains invalid transforms or handle relationships".into(),
        );
    }
    if body.translation().to_array() != link.last_transform.translation
        || body.rotation().to_array() != link.last_transform.rotation
        || body.linvel().to_array() != link.config.velocity
    {
        return Err(
            "Physics checkpoint backend pose or velocity disagrees with its cached state".into(),
        );
    }
    motion_settings::validate_backend(body, link.motion_settings.as_deref())?;
    material::validate_backend(
        collider,
        link.config.friction,
        link.config.restitution,
        link.physics_material.as_deref(),
    )?;
    let proven_mass = link.validated_shape.verify(collider, link);
    let expected_mass = match proven_mass {
        Some(mass) => mass,
        None => mass_properties::resolve(
            collider.shared_shape(),
            link.config.mass,
            link.mass_properties.as_deref(),
        )?,
    };
    if collider.mass_properties() != expected_mass
        || body.mass_properties().additional_local_mprops.is_some()
        || body.mass_properties().local_mprops
            != if link.enabled {
                expected_mass
            } else {
                MassProperties::default()
            }
    {
        return Err("Body mass properties disagree with solver checkpoint".into());
    }

    validate_body(&link.config)?;
    let shape_proven = proven_mass.is_some();
    if !shape_proven {
        validate_collider(&link.collider_config)?;
    }
    if link.platform {
        if link.character {
            return Err("Checkpoint body cannot be character and platform".into());
        }
        platform::validate(
            link.platform_policy
                .as_deref()
                .ok_or("Missing cached platform policy")?,
            &link.config,
            &link.collider_config,
            &link.last_transform,
        )?;
        if body.angvel().to_array() != [0., link.platform_policy.as_deref().unwrap().yaw_speed, 0.]
        {
            return Err("Platform backend angular intent differs from cached policy".into());
        }
    }
    if !shape_proven {
        geometry::validate_shape(
            &link.config,
            &link.collider_config,
            &link.last_transform,
            link.mesh_config.as_deref(),
            link.convex_config.as_deref(),
            link.compound_config.as_deref(),
            link.terrain_config.as_deref(),
        )?;
    }
    if link.platform != link.platform_policy.is_some() {
        return Err("Platform policy membership mismatch".into());
    }
    let expected_kind = match link.config.kind.as_str() {
        "fixed" => RigidBodyType::Fixed,
        "kinematic" if link.platform => RigidBodyType::KinematicVelocityBased,
        "kinematic" => RigidBodyType::KinematicPositionBased,
        _ => RigidBodyType::Dynamic,
    };
    let expected_groups = link
        .groups_config
        .as_deref()
        .map_or(default_groups, CollisionGroups::backend);
    if body.body_type() != expected_kind
        || collider.is_sensor() != link.collider_config.sensor
        || collider.collision_groups() != expected_groups
        || (!shape_proven && !geometry::shape_matches(link, collider.shared_shape()))
    {
        return Err(
            "Physics checkpoint backend shape or authority disagrees with its cached state".into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_state(value: &PhysicsState) -> Result<(), String> {
    collision_exceptions::validate_applied(value)?;
    if value.backend != BACKEND
        || value.links.len() > MAX_BODIES
        || value.world.bodies.len() != value.links.len()
        || value.world.colliders.len() != value.links.len()
    {
        return Err("Physics checkpoint backend or entity count mismatch".into());
    }
    if value.invalid_deserialized_pairs {
        return Err("Physics checkpoint contains an invalid contact pair".into());
    }
    let has_collision_exceptions = !value.collision_exceptions.is_empty();
    let default_groups = CollisionGroups::default().backend();
    let validate_pair_slice = |pairs: &[(u32, u32)]| -> Result<(), String> {
        let len = value.links.len() as u32;
        let mut prev: Option<(u32, u32)> = None;
        for &(a, b) in pairs {
            if a >= b || b >= len || prev.is_some_and(|p| p >= (a, b)) {
                return Err("Physics checkpoint contains an invalid contact pair".into());
            }
            prev = Some((a, b));
        }
        Ok(())
    };
    // Steady-state live ticks arm a one-shot incremental check over the exact
    // O(awake + dirty) subset tracked in `live_dirty_links`. Consuming the arm
    // ensures any subsequent `validate_state` (checkpoint, edit, or tampered state)
    // always runs complete O(N) verification. Deserialized/cloned resources start
    // unarmed and unvalidated so they always execute complete verification.
    if value
        .live_validate_armed
        .swap(false, std::sync::atomic::Ordering::Relaxed)
        && value
            .full_validated_once
            .load(std::sync::atomic::Ordering::Relaxed)
    {
        let entries = value.links.entries();
        for &link_idx in &value.live_dirty_links {
            let entry = entries
                .get(link_idx as usize)
                .ok_or("Missing physics body link index")?;
            validate_single_link(
                value,
                &entry.id,
                &entry.value,
                has_collision_exceptions,
                default_groups,
            )?;
        }
        if value.contacts_dirty {
            validate_pair_slice(&value.contacts)?;
            validate_pair_slice(&value.sensors)?;
        }
        joints_backend::validate_backend(value)?;
        return Ok(());
    }
    VALIDATE_HANDLE_SCRATCH.with(|cell| -> Result<(), String> {
        let mut fallback = None;
        let mut borrow = cell.try_borrow_mut().ok();
        let scratch = match &mut borrow {
            Some(guard) => &mut **guard,
            None => fallback.insert(ValidateHandleScratch::default()),
        };
        let epoch = scratch.begin();
        for (id, link) in &value.links {
            if !ValidateHandleScratch::mark(
                &mut scratch.seen_bodies,
                link.body.into_raw_parts().0 as usize,
                epoch,
            ) || !ValidateHandleScratch::mark(
                &mut scratch.seen_colliders,
                link.collider.into_raw_parts().0 as usize,
                epoch,
            ) {
                return Err(
                    "Physics checkpoint contains duplicate body or collider handles".into(),
                );
            }
            validate_single_link(value, id, link, has_collision_exceptions, default_groups)?;
        }
        Ok(())
    })?;
    validate_pair_slice(&value.contacts)?;
    validate_pair_slice(&value.sensors)?;
    joints_backend::validate_backend(value)?;
    value
        .full_validated_once
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

pub(crate) fn validate_restored_world(world: &EngineWorld) -> Result<(), String> {
    motion_settings::validate_world(world)?;
    mass_properties::validate_world(world)?;
    material::validate_world(world)?;
    vehicle::validate_restored(world)?;
    vehicle::validate_world(world)?;
    geometry::validate_world_non_body_checks(world)?;
    character::validate_world(world)?;
    platform::validate_world(world)?;
    character_motion::validate_restored(world)?;
    joints_backend::validate_restored(world)?;
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?;
    let has_motion = world.has_component_type::<BodyMotionSettings3d>();
    let has_mass = world.has_component_type::<BodyMassProperties3d>();
    let has_material = world.has_component_type::<PhysicsMaterial3d>();
    let has_trimesh = world.has_component_type::<TriMeshCollider>();
    let has_terrain = world.has_component_type::<Terrain>();
    let has_convex = world.has_component_type::<ConvexCollider>();
    let has_compound = world.has_component_type::<CompoundCollider>();
    let has_groups = world.has_component_type::<CollisionGroups>();
    let has_character = world.has_component_type::<CharacterController>();
    let has_platform = world.has_component_type::<CharacterPlatform>();
    let mut count = 0usize;
    let (mut vertices, mut triangles, mut points) = (0usize, 0usize, 0usize);
    let epoch_matches = physics.reconcile_epoch_valid
        && world.presentation_epoch() == physics.reconcile_presentation_epoch
        && world.presentation_reset_epoch() == physics.reconcile_reset_epoch
        && physics.links.is_handle_index_valid();
    for (view, body) in world.iter_views_with::<RigidBody>() {
        count += 1;
        if count > MAX_BODIES {
            return Err(format!("At most {MAX_BODIES} rigid bodies are supported"));
        }
        let id = view.id();
        let link = if epoch_matches {
            physics
                .links
                .index_by_handle_trusted(view.handle())
                .map(|i| &physics.links.entries()[i].value)
                .or_else(|| physics.links.get_by_handle_checked(view.handle(), id))
        } else {
            physics.links.get_by_handle_checked(view.handle(), id)
        }
        .ok_or("Physics checkpoint has an unknown entity")?;
        let transform = view.get::<Transform>().ok_or("Physics transform missing")?;
        let collider = view
            .get::<Collider>()
            .ok_or("Physics collider component missing")?;
        let parent = physical_parent_for_view(world, &view)?;
        let world_transform: std::borrow::Cow<'_, Transform> = if parent.is_some() {
            std::borrow::Cow::Owned(physical_world_transform(transform, parent)?)
        } else {
            std::borrow::Cow::Borrowed(transform)
        };
        let mesh = if has_trimesh {
            view.get::<TriMeshCollider>()
        } else {
            None
        };
        let terrain = if has_terrain {
            view.get::<Terrain>().map(|t| &t.0)
        } else {
            None
        };
        let convex = if has_convex {
            view.get::<ConvexCollider>()
        } else {
            None
        };
        let compound = if has_compound {
            view.get::<CompoundCollider>()
        } else {
            None
        };
        let pose_matches =
            if parent.is_none() && same_transform_bits(transform, &link.last_transform) {
                (glam::Quat::from_array(transform.rotation).length_squared() - 1.).abs() < 1e-4
            } else {
                pose_near(world_transform.as_ref(), &link.last_transform)
            };
        if view.is_active() != link.enabled
            || view.generation() != link.generation
            || transform != &link.last_local
            || parent.as_ref() != link.parent_matrix.as_deref()
            || !pose_matches
            || (if has_motion {
                view.get::<BodyMotionSettings3d>()
            } else {
                None
            }) != link.motion_settings.as_deref()
            || (if has_mass {
                view.get::<BodyMassProperties3d>()
            } else {
                None
            }) != link.mass_properties.as_deref()
            || (if has_material {
                view.get::<PhysicsMaterial3d>()
            } else {
                None
            }) != link.physics_material.as_deref()
            || body != &link.config
            || collider != &link.collider_config
            || mesh != link.mesh_config.as_deref()
            || terrain != link.terrain_config.as_deref()
            || convex != link.convex_config.as_deref()
            || compound != link.compound_config.as_deref()
            || (if has_groups {
                view.get::<CollisionGroups>()
            } else {
                None
            }) != link.groups_config.as_deref()
            || (has_character && view.get::<CharacterController>().is_some()) != link.character
            || (if has_platform {
                view.get::<CharacterPlatform>()
            } else {
                None
            }) != link.platform_policy.as_deref()
        {
            return Err("Physics checkpoint components disagree with backend state".into());
        }
        // On cold restore/clone `validated_shape.0` is `None`, guaranteeing complete
        // geometry validation. Live proven bodies have already been validated and
        // verified above against their cached geometry/scale/kind/collider configs.
        if link.validated_shape.0.is_none() {
            geometry::validate_shape(
                body,
                collider,
                world_transform.as_ref(),
                mesh,
                convex,
                compound,
                terrain,
            )?;
        }
        points += convex::point_count(convex, compound);
        if let Some(mesh) = mesh {
            vertices += mesh.vertices.len();
            triangles += mesh.triangles.len();
        }
    }
    geometry::validate_total(vertices, triangles, points)?;
    if count != physics.links.len() {
        return Err("Physics checkpoint scene/body membership mismatch".into());
    }
    Ok(())
}
