//! Optional, reusable 3D rigid-body plugin backed by Rapier.
//!
//! Authoring components are engine-owned. Backend state is a version-pinned,
//! lossless binary resource so checkpoints retain contacts, sleeping and solver state.
#![forbid(unsafe_code)]
use engine_core::{
    Component, EngineBuilder, EngineWorld, EntityHandle, Plugin, SystemDescriptor, Terrain,
    TickContext, Transform,
};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

mod link_map;
use link_map::LinkMap;

mod material;
pub use material::{PHYSICS_MATERIAL, PhysicsMaterial3d, physics_material};
mod mass_properties;
pub use mass_properties::{BODY_MASS_PROPERTIES, BodyMassProperties3d, body_mass_properties};
mod motion_settings;
pub use motion_settings::{BODY_MOTION_SETTINGS, BodyMotionSettings3d};
mod collision_exceptions;
pub use collision_exceptions::add_collision_exception;
mod body_controls;
mod kinematic_batches;
mod kinematic_commands;
mod kinematic_sweep;
mod motion_test;
mod recovery_test;
mod relative_motion;
mod rotation_move;
mod rotation_sweep;
mod slide_test;
pub use body_controls::{add_body_influence, body_motion, queue_body_command};
pub use kinematic_batches::queue_kinematic_batch;
pub use kinematic_commands::{queue_kinematic_command, queue_platform_move};
pub use motion_test::test_motion;
pub use recovery_test::test_recovery;
pub use relative_motion::test_relative_motion;
pub use rotation_sweep::test_rotation_sweep;
pub use slide_test::test_slide;
mod contacts;
pub use contacts::PhysicsContactsPlugin;
mod behavior_interaction;
mod behavior_navigation;
mod camera;
mod camera_composition;
pub use behavior_interaction::{
    PHYSICS_INTERACTION_FRAME, PhysicsBehaviorPlugin, PhysicsBehaviorTypesPlugin,
    PhysicsInteractionFrame, inspect_physics_interactions, register_physics_behaviors,
};
pub use behavior_navigation::register_navigation_behaviors;
mod balance;
mod grounding;
pub use balance::{
    BalanceOutput, BalanceSample, CHARACTER_BALANCE, CHARACTER_BALANCE_STATE, CharacterBalance,
    CharacterBalanceState,
};
pub use grounding::{
    GROUND_PROBE, GROUND_PROBE_STATE, GroundAnchor, GroundProbe, GroundProbeState,
    PhysicsCharacterEnvironmentPlugin,
};
mod character;
mod character_frame;
mod character_push;
pub use character_frame::{CHARACTER_FRAME, CharacterFrame};
pub use character_push::{
    CHARACTER_PUSH, CHARACTER_PUSH_STATE, CharacterPush, CharacterPushHit, CharacterPushSample,
    CharacterPushState,
};
mod character_motion;
mod contact_separation;
mod platform;
mod platform_motion;
mod ragdoll;
mod ragdoll_balance;
mod ragdoll_fit;
pub use ragdoll_fit::{RagdollFit, RagdollFitBody, RagdollFitOptions, prepare_ragdoll_fit};
mod ragdoll_recovery;
pub use ragdoll::{
    PhysicsRagdollPlugin, PhysicsRagdollTypesPlugin, RAGDOLL, RAGDOLL_STATE, Ragdoll, RagdollBone,
    RagdollMode, RagdollRequest, RagdollState, request_ragdoll,
};
pub use ragdoll_balance::{
    RAGDOLL_BALANCE, RAGDOLL_BALANCE_STATE, RagdollBalance, RagdollBalanceSample,
    RagdollBalanceState, RagdollSupport,
};
pub use ragdoll_recovery::{
    RAGDOLL_RECOVERY, RAGDOLL_RECOVERY_STATE, RagdollRecovery, RagdollRecoverySample,
    RagdollRecoveryState,
};
mod vehicle;
pub use platform::{CHARACTER_PLATFORM, CharacterPlatform};
pub use vehicle::{
    VEHICLE, VEHICLE_CONTROL, VEHICLE_STATE, Vehicle, VehicleControl, VehicleDifferential,
    VehicleDriveFrame, VehicleDrivetrain, VehicleState, VehicleWheel, WheelContact, WheelDynamics,
    WheelReceipt,
};
mod collision_prepare;
mod geometry;
pub use collision_prepare::{
    CollisionMeshSource, CollisionPreparationKind, MAX_COLLISION_SOURCE_TRIANGLES,
    MAX_COLLISION_SOURCE_VERTICES, PreparedCollision, prepare_collision,
};
mod convex;
pub use convex::{
    COLLISION_GROUPS, COMPOUND_COLLIDER, CONVEX_COLLIDER, ColliderPart3d, CollisionGroups,
    CompoundCollider, ConvexCollider, ConvexShape3d, MAX_COLLISION_POINTS, MAX_COMPOUND_PARTS,
    MAX_CONVEX_VERTICES,
};
mod audio;
pub mod moldpack;
pub use moldpack::{StaticWorldBvh, pack_colliders_to_compound, pack_colliders_to_prepared};
mod joints;
mod joints_backend;
mod navigation;
pub mod parallel;
mod particles;
mod perception;
mod queries;
mod root_motion;
pub use camera::PhysicsCameraPlugin;
pub use camera_composition::PhysicsCameraCompositionPlugin;
pub use character::{
    CHARACTER_CONTROLLER, CHARACTER_MOTOR, CharacterController, CharacterMotor,
    PARALLEL_CHARACTER_THRESHOLD3D,
};
pub use character_motion::{
    CHARACTER_MOTION, CharacterMotion, CharacterMotionReceipt, CharacterMotionRequest,
    submit_character_motion,
};
pub use geometry::{TRIMESH_COLLIDER, TriMeshCollider};
pub use joints::{
    JOINT_STATE, JointBreak, JointFrame, JointKind, JointMotor, JointRope, JointState,
    MAX_PHYSICS_JOINTS, PHYSICS_JOINT, PhysicsJoint, repair_joint,
};
pub use navigation::{
    MAX_NAVIGATION_ADMISSIONS_PER_TICK, MAX_NAVIGATION_AGENTS, MAX_NAVIGATION_COMPLETIONS_PER_TICK,
    MAX_NAVIGATION_OBSTACLES, MAX_NAVIGATION_PASSAGES, MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK,
    MAX_NAVIGATION_SHARED_FIELDS, MAX_NAVIGATION_TARGET_UPDATES, NAV_AGENT, NAVIGATION_AGENT_STATE,
    NAVIGATION_CARRIERS, NAVIGATION_OBSTACLE, NAVIGATION_PASSAGE, NAVIGATION_PASSAGE_ROUTE,
    NAVIGATION_PASSAGE_ROUTES, NAVIGATION_PASSAGES, NAVIGATION_SHARED_PLANNING,
    NAVIGATION_TARGET_SETTINGS, NAVIGATION_TARGETS, NavigationAgent, NavigationAgentState,
    NavigationAvoidance, NavigationCarrierBinding, NavigationCarrierDecision,
    NavigationCarrierFrame, NavigationCarrierPhase, NavigationCarrierSample, NavigationCarriers,
    NavigationNeighbor, NavigationObstacle, NavigationObstacleSample, NavigationPassage,
    NavigationPassageEnd, NavigationPassageGate, NavigationPassageObservation,
    NavigationPassagePhase, NavigationPassageRoute, NavigationPassageRouteObservation,
    NavigationPlanningWork, NavigationRequestKind, NavigationRequestObservation,
    NavigationRequestState, NavigationSample, NavigationSharedObservation, NavigationSharedWork,
    NavigationStatus, NavigationSteeringSample, NavigationTargetObservation, NavigationTargetPhase,
    NavigationTargetSettings, NavigationTraversalState, PARALLEL_AVOIDANCE_THRESHOLD3D,
    PARALLEL_NAV_REBUILD_THRESHOLD3D, PARALLEL_SMOOTHING_THRESHOLD3D,
    PhysicsNavigationBudgetedPlugin, PhysicsNavigationPassagesPlugin, PhysicsNavigationPlugin,
    PhysicsNavigationSharedPlugin, PhysicsNavigationTargetsPlugin, cancel_navigation,
    cancel_navigation_passage, compute_routes_batch, follow_navigation_target,
    inspect_navigation_passage, inspect_navigation_passage_route, inspect_navigation_request,
    inspect_navigation_shared, inspect_navigation_target, move_navigation_to,
    navigation_agent_foot, navigation_planning_work, request_navigation_passage,
    retire_navigation_passage, retry_navigation_passage, smooth_routes_batch, steer_batch,
    take_navigation_passage,
};
pub use perception::{PARALLEL_PERCEPTION_THRESHOLD3D, perception_blocked_batch};
pub use queries::{
    MAX_OVERLAP_RESULTS3D, MAX_QUERY_EXCLUSIONS3D, OverlapQuery3d, OverlapResult3d,
    PARALLEL_QUERY_THRESHOLD3D, QueryFilter3d, QueryScene, RayHit3d, RayQuery3d, ShapeCastQuery3d,
    ShapeHit3d, ShapeQuery3d, SphereHit, filtered_ray_cast, filtered_ray_cast_batch, overlap,
    overlap_batch, ray_intersects, ray_intersects_batch, shape_cast, shape_cast_batch, sphere_cast,
};
pub use root_motion::{
    CHARACTER_ROOT_MOTION, CHARACTER_ROOT_MOTION_STATE, CharacterRootMotion,
    CharacterRootMotionSample, CharacterRootMotionState, PhysicsRootMotionPlugin,
};

pub const RIGID_BODY: &str = "engine.rigid_body@1";
pub const COLLIDER: &str = "engine.collider@1";
pub const PHYSICS_STATE: &str = "engine.physics.state@1";
pub const PHYSICS_SETTINGS: &str = "engine.physics.settings@1";
const MAX_BODIES: usize = 2048;
const BACKEND: &str =
    "rapier3d-0.36.0-f32-enhanced-determinism-postcard14-heightfields-lifecycle-activation";

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RigidBody {
    pub kind: String,
    pub mass: f32,
    pub restitution: f32,
    pub friction: f32,
    pub velocity: [f32; 3],
    pub gravity_scale: f32,
}
impl Default for RigidBody {
    fn default() -> Self {
        Self {
            kind: "dynamic".into(),
            mass: 1.,
            restitution: 0.2,
            friction: 0.6,
            velocity: [0.; 3],
            gravity_scale: 1.,
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collider {
    pub shape: String,
    pub sensor: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicsSettings {
    pub gravity: [f32; 3],
}
impl Default for PhysicsSettings {
    fn default() -> Self {
        Self {
            gravity: [0., -9.81, 0.],
        }
    }
}
fn default_enabled() -> bool {
    true
}
fn is_enabled(value: &bool) -> bool {
    *value
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShapeKind {
    Box,
    Sphere,
    Capsule,
    TriMesh,
    Heightfield,
    ConvexHull,
    Compound,
}

impl ShapeKind {
    #[inline]
    fn from_str(shape: &str) -> Option<Self> {
        match shape {
            "box" => Some(Self::Box),
            "sphere" => Some(Self::Sphere),
            "capsule" => Some(Self::Capsule),
            "trimesh" => Some(Self::TriMesh),
            "heightfield" => Some(Self::Heightfield),
            "convex_hull" => Some(Self::ConvexHull),
            "compound" => Some(Self::Compound),
            _ => None,
        }
    }
}

struct VerifiedShape {
    shape: SharedShape,
    expected_mass_properties: MassProperties,
    collider_shape: ShapeKind,
    scale_bits: [u32; 3],
    has_mesh: bool,
    has_terrain: bool,
    has_convex: bool,
    has_compound: bool,
    mass_bits: u32,
    mass_properties: Option<Box<BodyMassProperties3d>>,
}

/// Transient proof that a live Rapier `SharedShape` (by `Arc::ptr_eq`) and its
/// resolved `MassProperties` were built from and validated against this `BodyLink`'s
/// cached geometry configuration, scale, mass, and mass-property overrides. Never
/// serialized; resets to `None` on `Deserialize` and `Clone` so restored, cloned,
/// or tampered resources always run complete validation.
#[derive(Default)]
struct ShapeProof(Option<VerifiedShape>);

impl Clone for ShapeProof {
    fn clone(&self) -> Self {
        Self(None)
    }
}

impl ShapeProof {
    #[allow(clippy::too_many_arguments)]
    fn new(
        shape: SharedShape,
        expected_mass_properties: MassProperties,
        config: &RigidBody,
        collider_config: &Collider,
        last_transform: &Transform,
        has_mesh: bool,
        has_terrain: bool,
        has_convex: bool,
        has_compound: bool,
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
            has_mesh,
            has_terrain,
            has_convex,
            has_compound,
            mass_bits: config.mass.to_bits(),
            mass_properties,
        }))
    }

    fn update_mass(
        &mut self,
        mass_properties: Option<Box<BodyMassProperties3d>>,
        expected_mass_properties: MassProperties,
    ) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
            proof.expected_mass_properties = expected_mass_properties;
        }
    }

    fn set_mass_settings(&mut self, mass_properties: Option<Box<BodyMassProperties3d>>) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
        }
    }

    #[inline]
    fn matches_shape(&self, shape: &SharedShape, link: &BodyLink) -> bool {
        self.0.as_ref().is_some_and(|proof| {
            std::sync::Arc::ptr_eq(&proof.shape.0, &shape.0)
                && ShapeKind::from_str(&link.collider_config.shape) == Some(proof.collider_shape)
                && proof.scale_bits == link.last_transform.scale.map(f32::to_bits)
                && proof.has_mesh == link.mesh_config.is_some()
                && proof.has_terrain == link.terrain_config.is_some()
                && proof.has_convex == link.convex_config.is_some()
                && proof.has_compound == link.compound_config.is_some()
        })
    }

    #[inline]
    fn verify(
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BodyLink {
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    enabled: bool,
    generation: u64,
    body: RigidBodyHandle,
    collider: ColliderHandle,
    config: RigidBody,
    motion_settings: Option<Box<BodyMotionSettings3d>>,
    mass_properties: Option<Box<BodyMassProperties3d>>,
    physics_material: Option<Box<PhysicsMaterial3d>>,
    collider_config: Collider,
    mesh_config: Option<Box<TriMeshCollider>>,
    terrain_config: Option<Box<engine_model::TerrainDefinition>>,
    convex_config: Option<Box<ConvexCollider>>,
    compound_config: Option<Box<CompoundCollider>>,
    groups_config: Option<Box<CollisionGroups>>,
    character: bool,
    platform: bool,
    platform_policy: Option<Box<CharacterPlatform>>,
    last_transform: Transform,
    last_local: Transform,
    parent_matrix: Option<Box<[[f32; 4]; 4]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    motion_receipt: Option<Box<CharacterMotionReceipt>>,
    // A zero-time reactivation may retain historical motion until the next step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    motion_suspended: bool,
    #[serde(skip)]
    validated_shape: ShapeProof,
    #[serde(skip)]
    last_body_pose_bits: Option<[u32; 7]>,
    #[serde(skip)]
    local_matches_world: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhysicsState {
    collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    #[serde(with = "world_bytes")]
    world: PhysicsWorld,
    links: LinkMap<BodyLink>,
    joints: LinkMap<joints_backend::JointLink>,
    contacts: BTreeSet<(String, String)>,
    sensors: BTreeSet<(String, String)>,
    #[serde(skip)]
    clean_no_motion_settings: bool,
    #[serde(skip)]
    clean_no_mass_properties: bool,
    #[serde(skip)]
    clean_no_physics_material: bool,
    #[serde(skip)]
    collider_to_entity: Vec<Option<(u32, String)>>,
    #[serde(skip)]
    collider_index_valid: bool,
    #[serde(skip)]
    body_to_link: Vec<Option<(u32, u32)>>,
    #[serde(skip)]
    body_index_valid: bool,
    #[serde(skip)]
    dirty_writeback_bodies: Vec<RigidBodyHandle>,
    #[serde(skip)]
    writeback_synced: bool,
    #[serde(skip)]
    reconcile_presentation_epoch: u64,
    #[serde(skip)]
    reconcile_reset_epoch: u64,
    #[serde(skip)]
    reconcile_epoch_valid: bool,
    #[serde(skip)]
    full_validated_once: std::sync::atomic::AtomicBool,
    #[serde(skip)]
    live_validate_armed: std::sync::atomic::AtomicBool,
    #[serde(skip)]
    live_dirty_links: Vec<u32>,
    #[serde(skip)]
    contacts_synced_live: bool,
    #[serde(skip)]
    contacts_dirty: bool,
    #[serde(skip)]
    all_links_enabled: bool,
    #[serde(skip)]
    clean_no_motion_receipts: bool,
    #[serde(skip)]
    query_cache: std::sync::OnceLock<queries::QueryIndex>,
    #[serde(skip)]
    character_cache: Option<character::CharacterQueryCache>,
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
            clean_no_motion_receipts: true,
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
            clean_no_motion_settings: false,
            clean_no_mass_properties: false,
            clean_no_physics_material: false,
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
            clean_no_motion_receipts: empty,
            query_cache: std::sync::OnceLock::new(),
            character_cache: None,
        }
    }
}
impl PhysicsState {
    pub(crate) fn query_index(&self) -> &queries::QueryIndex {
        self.query_cache
            .get_or_init(|| queries::QueryIndex::build(self))
    }

    pub(crate) fn invalidate_query_cache(&mut self) {
        if self.query_cache.get().is_some() {
            let _ = self.query_cache.take();
        }
    }

    pub(crate) fn invalidate_character_cache(&mut self) {
        self.character_cache = None;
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
    fn invalidate_body_index(&mut self) {
        self.body_index_valid = false;
        self.writeback_synced = false;
        self.contacts_synced_live = false;
        self.invalidate_live_validation();
    }

    fn ensure_body_index(&mut self) {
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
    fn link_index_of_body(&self, handle: RigidBodyHandle) -> Option<u32> {
        let (idx, generation) = handle.into_raw_parts();
        self.body_to_link
            .get(idx as usize)
            .and_then(|slot| *slot)
            .and_then(|(g, link_idx)| (g == generation).then_some(link_idx))
    }

    fn ensure_collider_index(&mut self) {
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

    fn index_collider(&mut self, handle: ColliderHandle, id: &str) {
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

    fn unindex_collider(&mut self, handle: ColliderHandle) {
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
fn collider_entity_from_index(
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
    pub fn serialize<S: serde::Serializer>(
        world: &PhysicsWorld,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let bytes = postcard::to_allocvec(world).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&STANDARD.encode(bytes))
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
#[inline]
fn finite_range(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && value >= min && value <= max
}
#[inline]
fn validate_body(value: &RigidBody) -> Result<(), String> {
    if !matches!(value.kind.as_str(), "dynamic" | "fixed" | "kinematic")
        || !finite_range(value.mass, 0.001, 100_000.)
        || !finite_range(value.restitution, 0., 1.)
        || !finite_range(value.friction, 0., 10.)
        || !finite_range(value.gravity_scale, -10., 10.)
        || !finite_range(value.velocity[0], -1000., 1000.)
        || !finite_range(value.velocity[1], -1000., 1000.)
        || !finite_range(value.velocity[2], -1000., 1000.)
    {
        return Err("Rigid body requires a valid kind, positive bounded mass, finite velocity, and bounded material/gravity parameters".into());
    }
    Ok(())
}
#[inline]
fn validate_collider(value: &Collider) -> Result<(), String> {
    if ShapeKind::from_str(&value.shape).is_some() {
        Ok(())
    } else {
        Err("Collider shape must be box, sphere, capsule, trimesh, heightfield, convex_hull, or compound".into())
    }
}
fn validate_settings(value: &PhysicsSettings) -> Result<(), String> {
    if value.gravity.iter().all(|v| finite_range(*v, -100., 100.)) {
        Ok(())
    } else {
        Err("Gravity must be finite within +/-100".into())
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

const MAX_SCRATCH_CAP_3D: usize = MAX_BODIES * 2;

#[inline]
fn cap_vec_3d<T>(vec: &mut Vec<T>, cap: usize) {
    vec.clear();
    if vec.capacity() > cap {
        vec.shrink_to(cap);
    }
}

struct StepUpdate3d {
    handle: EntityHandle,
    transform: Option<Transform>,
    velocity: Option<[f32; 3]>,
}

#[derive(Default)]
struct SimulationScratch3d {
    reconcile_rebuilds: Vec<RebuildBody3d>,
    reconcile_updates: Vec<UpdateBody3d>,
    reconcile_removed: Vec<String>,
    step_events: Vec<(&'static str, (String, String))>,
    step_updates: Vec<StepUpdate3d>,
    current_pair_indices: Vec<(usize, usize)>,
    diff_to_add: Vec<(String, String)>,
    diff_to_remove: Vec<(String, String)>,
    activation_changes: Vec<(usize, bool)>,
    awake_candidates: Vec<RigidBodyHandle>,
    writeback_indices: Vec<u32>,
}

struct JsonByteLimitWriter {
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl std::io::Write for JsonByteLimitWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written = self.written.saturating_add(buf.len());
        if self.written > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("json byte limit exceeded"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_exceeds_limit<T: Serialize>(value: &T, limit: usize) -> Result<bool, String> {
    let mut writer = JsonByteLimitWriter {
        written: 0,
        limit,
        exceeded: false,
    };
    match serde_json::to_writer(&mut writer, value) {
        Ok(()) => Ok(false),
        Err(_) if writer.exceeded => Ok(true),
        Err(err) => Err(err.to_string()),
    }
}

#[inline]
fn is_valid_transform_fast(t: &Transform) -> bool {
    let [tx, ty, tz] = t.translation.map(f64::from);
    let [sx, sy, sz] = t.scale.map(f64::from);
    let [rx, ry, rz, rw] = t.rotation.map(f64::from);
    let norm_sq = ((rx * rx + ry * ry) + rz * rz) + rw * rw;
    (-100_000.0..=100_000.0).contains(&tx)
        && (-100_000.0..=100_000.0).contains(&ty)
        && (-100_000.0..=100_000.0).contains(&tz)
        && (0.001..=1000.0).contains(&sx)
        && (0.001..=1000.0).contains(&sy)
        && (0.001..=1000.0).contains(&sz)
        && (norm_sq - 1.0).abs() <= 0.001
}

#[inline]
fn push_step_update_3d(
    updates: &mut Vec<StepUpdate3d>,
    count: &mut usize,
    handle: EntityHandle,
    transform: Option<Transform>,
    velocity: Option<[f32; 3]>,
) {
    if let Some(slot) = updates.get_mut(*count) {
        slot.handle = handle;
        slot.transform = transform;
        slot.velocity = velocity;
    } else {
        updates.push(StepUpdate3d {
            handle,
            transform,
            velocity,
        });
    }
    *count += 1;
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

std::thread_local! {
    static VALIDATE_HANDLE_SCRATCH: std::cell::RefCell<ValidateHandleScratch> =
        std::cell::RefCell::new(ValidateHandleScratch::default());
    static SIMULATION_SCRATCH_3D: std::cell::RefCell<SimulationScratch3d> =
        std::cell::RefCell::new(SimulationScratch3d::default());
}

#[cfg(test)]
pub(crate) fn simulation_scratch_3d_capacities() -> [usize; 9] {
    SIMULATION_SCRATCH_3D.with(|cell| {
        let s = cell.borrow();
        [
            s.reconcile_rebuilds.capacity(),
            s.reconcile_updates.capacity(),
            s.reconcile_removed.capacity(),
            s.step_events.capacity(),
            s.step_updates.capacity(),
            s.current_pair_indices.capacity(),
            s.diff_to_add.capacity(),
            s.diff_to_remove.capacity(),
            s.activation_changes.capacity(),
        ]
    })
}

#[allow(clippy::too_many_arguments)]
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

fn validate_state(value: &PhysicsState) -> Result<(), String> {
    collision_exceptions::validate_applied(value)?;
    if value.backend != BACKEND
        || value.links.len() > MAX_BODIES
        || value.world.bodies.len() != value.links.len()
        || value.world.colliders.len() != value.links.len()
    {
        return Err("Physics checkpoint backend or entity count mismatch".into());
    }
    let has_collision_exceptions = !value.collision_exceptions.is_empty();
    let default_groups = CollisionGroups::default().backend();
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
            for (a, b) in value.contacts.iter().chain(&value.sensors) {
                if a >= b || !value.links.contains_key(a) || !value.links.contains_key(b) {
                    return Err("Physics checkpoint contains an invalid contact pair".into());
                }
            }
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
    for (a, b) in value.contacts.iter().chain(&value.sensors) {
        if a >= b || !value.links.contains_key(a) || !value.links.contains_key(b) {
            return Err("Physics checkpoint contains an invalid contact pair".into());
        }
    }
    joints_backend::validate_backend(value)?;
    value
        .full_validated_once
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

fn rigid_body_runtime_eligible(body: &RigidBody) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let RigidBody {
        kind: _,
        mass,
        restitution,
        friction,
        velocity,
        gravity_scale,
    } = body;
    let ok = |v: f32| v.is_finite() && f64::from(v).abs() <= SAFE;
    ok(*mass)
        && ok(*restitution)
        && ok(*friction)
        && ok(*gravity_scale)
        && velocity.iter().copied().all(ok)
}

fn collider_runtime_eligible(collider: &Collider) -> bool {
    let Collider {
        shape: _,
        sensor: _,
    } = collider;
    true
}

pub struct PhysicsTypesPlugin;
impl Plugin for PhysicsTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        motion_settings::register(builder)?;
        mass_properties::register(builder)?;
        material::register(builder)?;
        builder.register_component::<RigidBody>(
            RIGID_BODY,
            json!({
                "requires": ["engine.transform3d@1", COLLIDER],
                "fields": {
                    "kind": {
                        "type": "string",
                        "enum": ["dynamic", "fixed", "kinematic"]
                    },
                    "mass": {
                        "type": "number",
                        "minimum": 0.001,
                        "maximum": 100000
                    },
                    "restitution": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 1
                    },
                    "friction": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 10
                    },
                    "velocity": {
                        "type": "number_array",
                        "length": 3,
                        "minimum": -1000,
                        "maximum": 1000
                    },
                    "gravity_scale": {
                        "type": "number",
                        "minimum": -10,
                        "maximum": 10
                    }
                }
            }),
            validate_body,
        )?;
        builder.register_component::<Collider>(
            COLLIDER,
            json!({
                "description": "Completed solver contacts include ordinary kinematic/fixed and kinematic/kinematic pairs, including sensors. Pair IDs are ordered by UUID.",
                "requires": ["engine.transform3d@1", RIGID_BODY],
                "fields": {
                    "shape": {
                        "type": "string",
                        "enum": ["box", "sphere", "capsule", "trimesh", "heightfield", "convex_hull", "compound"]
                    },
                    "sensor": {
                        "type": "boolean"
                    }
                }
            }),
            validate_collider,
        )?;
        builder.enable_runtime_component_validation::<RigidBody>(
            RIGID_BODY,
            rigid_body_runtime_eligible,
        )?;
        builder.enable_runtime_component_hash::<RigidBody>(RIGID_BODY)?;
        builder
            .enable_runtime_component_validation::<Collider>(COLLIDER, collider_runtime_eligible)?;
        builder.enable_runtime_component_hash::<Collider>(COLLIDER)?;
        geometry::register(builder)?;
        character::register(builder)?;
        character_frame::register(builder)?;
        character_push::register(builder)?;
        platform::register(builder)?;
        vehicle::register(builder)?;
        character_motion::register(builder)?;
        grounding::register_types(builder)?;
        navigation::register(builder)?;
        joints::register(builder)?;
        builder.model_registry_mut().register_context_scene_validator("engine.physics.scene@1",|context|{
            let scene = context.scene();
            let mut diagnostics=Vec::new();
            let count=scene.entities.values().filter(|e|e.components.contains_key(RIGID_BODY)).count();
            if count>MAX_BODIES{diagnostics.push(engine_model::Diagnostic{code:"physics_capacity".into(),path:"/entities".into(),message:format!("At most {MAX_BODIES} rigid bodies are supported")});}
            for(id,e)in &scene.entities {
                if !e.components.contains_key(RIGID_BODY) { continue; }
                if let Some(mut parent_id) = e.parent.as_deref() {
                    let mut visited=BTreeSet::new();
                    let mut transforms=Vec::new();
                    loop {
                        if !visited.insert(parent_id) {break;}
                        let Some(ancestor)=scene.entities.get(parent_id) else {break;};
                        if ancestor.components.contains_key(RIGID_BODY) {diagnostics.push(engine_model::Diagnostic::new("physics_parent",format!("/entities/{id}/parent"),"A physical body cannot descend from another physical body; use a nonphysical prefab anchor"));break;}
                        if let Some(live) = context.runtime_component::<Transform>(parent_id, engine_model::TRANSFORM) {
                            transforms.push(live.clone());
                        } else if let Some(value)=ancestor.components.get(engine_model::TRANSFORM) && let Ok(transform)=Transform::deserialize(value){transforms.push(transform);}
                        match ancestor.parent.as_deref() {
                            Some(next) => parent_id = next,
                            None => break,
                        }
                    }
                    let mut matrix=glam::Mat4::IDENTITY;
                    for transform in transforms.iter().rev(){matrix*=glam::Mat4::from_scale_rotation_translation(glam::Vec3::from_array(transform.scale),glam::Quat::from_array(transform.rotation),glam::Vec3::from_array(transform.translation));}
                    if let Err(message)=validate_parent_matrix(matrix){diagnostics.push(engine_model::Diagnostic::new("physics_parent_transform",format!("/entities/{id}/parent"),message));}
                }
                if e.components.contains_key("engine.body@1") { diagnostics.push(engine_model::Diagnostic{code:"physics_authority_conflict".into(),path:format!("/entities/{id}/components"),message:"An entity cannot use both arena engine.body@1 and Rapier engine.rigid_body@1 simulation authorities".into()}); }
            }
            diagnostics
        })?;
        // Declare exact per-validator payload reads and presence triggers for every
        // built-in 3D physics scene validator (preserving the 3 core physics-helper
        // validators' existing fine-grained declarations).
        let registry = builder.model_registry_mut();
        // `engine.physics.characters@1` borrows withheld live `CharacterController`,
        // `RigidBody`, `Collider`, and `Transform` via `ValidationContext::runtime_component`.
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.characters@1",
            &[],
            &[(&[CHARACTER_CONTROLLER], &[CHARACTER_FRAME])],
            Some(&[CHARACTER_CONTROLLER]),
        )?;
        registry.declare_builtin_scene_validator_borrow::<CharacterController>(
            "engine.physics.characters@1",
            CHARACTER_CONTROLLER,
        )?;
        registry.declare_builtin_scene_validator_borrow::<RigidBody>(
            "engine.physics.characters@1",
            RIGID_BODY,
        )?;
        registry.declare_builtin_scene_validator_borrow::<Collider>(
            "engine.physics.characters@1",
            COLLIDER,
        )?;
        registry.declare_builtin_scene_validator_borrow::<Transform>(
            "engine.physics.characters@1",
            engine_model::TRANSFORM,
        )?;
        registry.declare_builtin_scene_validator_reads(
            CHARACTER_FRAME,
            &[],
            &[(&[CHARACTER_FRAME], &[CHARACTER_FRAME])],
            Some(&[CHARACTER_FRAME]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.character_motion@1",
            &[],
            &[(&[CHARACTER_MOTION], &[CHARACTER_MOTION, CHARACTER_MOTOR])],
            Some(&[CHARACTER_MOTION]),
        )?;
        registry.declare_builtin_scene_validator_borrow::<CharacterController>(
            "engine.physics.character_motion@1",
            CHARACTER_CONTROLLER,
        )?;
        // `engine.physics.geometry@1` borrows withheld live `RigidBody`, `Collider`,
        // and `Transform` via `ValidationContext::runtime_component`.
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.geometry@1",
            &[],
            &[
                (&[TRIMESH_COLLIDER], &[TRIMESH_COLLIDER]),
                (&[CONVEX_COLLIDER], &[CONVEX_COLLIDER]),
                (&[COMPOUND_COLLIDER], &[COMPOUND_COLLIDER]),
                (&[engine_model::TERRAIN], &[engine_model::TERRAIN]),
            ],
            Some(&[RIGID_BODY]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.character_environment@1",
            &[],
            &[
                (
                    &[GROUND_PROBE],
                    &[
                        GROUND_PROBE,
                        engine_features::TWO_BONE_IK,
                        engine_features::JOINT_CONSTRAINT,
                    ],
                ),
                (&[CHARACTER_BALANCE], &[CHARACTER_BALANCE, GROUND_PROBE]),
            ],
            Some(&[GROUND_PROBE, CHARACTER_BALANCE]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.joints@1",
            &[],
            &[(&[PHYSICS_JOINT], &[PHYSICS_JOINT, RIGID_BODY])],
            Some(&[PHYSICS_JOINT]),
        )?;
        // `engine.physics.scene@1` borrows withheld live ancestor `Transform`
        // via `ValidationContext::runtime_component`.
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.scene@1",
            &[],
            &[],
            Some(&[RIGID_BODY]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.navigation@1",
            &[],
            &[(&[NAV_AGENT], &[NAV_AGENT])],
            Some(&[NAV_AGENT, NAVIGATION_OBSTACLE]),
        )?;
        // The unbound ride-link check can borrow a live mesh. Explicit
        // carriers also need the raw mesh, body kind and station transforms.
        registry.declare_builtin_scene_validator_reads(
            "engine.navigation_carriers@1",
            &[],
            &[(
                &[NAVIGATION_CARRIERS],
                &[
                    NAVIGATION_CARRIERS,
                    engine_features::NAVIGATION_MESH,
                    engine_model::TRANSFORM,
                    RIGID_BODY,
                ],
            )],
            Some(&[NAVIGATION_CARRIERS, engine_features::NAVIGATION_MESH]),
        )?;
        registry.declare_builtin_scene_validator_borrow::<engine_features::NavigationMesh>(
            "engine.navigation_carriers@1",
            engine_features::NAVIGATION_MESH,
        )?;
        // `engine.character_platforms@2` borrows withheld live `RigidBody`,
        // `Collider`, and `Transform` via `ValidationContext::runtime_component`.
        registry.declare_builtin_scene_validator_reads(
            "engine.character_platforms@2",
            &[],
            &[(&[CHARACTER_PLATFORM], &[CHARACTER_PLATFORM])],
            Some(&[CHARACTER_PLATFORM]),
        )?;
        registry.declare_builtin_scene_validator_borrow::<RigidBody>(
            "engine.character_platforms@2",
            RIGID_BODY,
        )?;
        registry.declare_builtin_scene_validator_borrow::<Collider>(
            "engine.character_platforms@2",
            COLLIDER,
        )?;
        registry.declare_builtin_scene_validator_borrow::<Transform>(
            "engine.character_platforms@2",
            engine_model::TRANSFORM,
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.vehicle.scene@1",
            &[],
            &[(
                &[VEHICLE],
                &[
                    VEHICLE,
                    RIGID_BODY,
                    COLLIDER,
                    engine_model::TRANSFORM,
                    COLLISION_GROUPS,
                    TRIMESH_COLLIDER,
                    CONVEX_COLLIDER,
                    COMPOUND_COLLIDER,
                ],
            )],
            Some(&[VEHICLE]),
        )?;
        // Declare exact steady-state dirty-scoped watch dependencies for every built-in
        // 3D physics scene validator so unchanged ticks stay in O(dirty) Mode 1.
        registry.declare_builtin_scene_validator_watch(
            "engine.physics.scene@1",
            &[],
            &[],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics.geometry@1",
            &[RIGID_BODY, COLLIDER, engine_model::TRANSFORM],
            &[
                (&[TRIMESH_COLLIDER], &[TRIMESH_COLLIDER]),
                (&[CONVEX_COLLIDER], &[CONVEX_COLLIDER]),
                (&[COMPOUND_COLLIDER], &[COMPOUND_COLLIDER]),
                (&[engine_model::TERRAIN], &[engine_model::TERRAIN]),
            ],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics.characters@1",
            &[
                CHARACTER_CONTROLLER,
                RIGID_BODY,
                COLLIDER,
                engine_model::TRANSFORM,
            ],
            &[(&[CHARACTER_FRAME], &[CHARACTER_FRAME])],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            CHARACTER_FRAME,
            &[CHARACTER_FRAME],
            &[],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics.character_motion@1",
            &[CHARACTER_MOTION, CHARACTER_CONTROLLER, CHARACTER_MOTOR],
            &[],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.character_environment@1",
            &[],
            &[
                (
                    &[GROUND_PROBE],
                    &[
                        GROUND_PROBE,
                        engine_features::TWO_BONE_IK,
                        engine_features::JOINT_CONSTRAINT,
                    ],
                ),
                (&[CHARACTER_BALANCE], &[CHARACTER_BALANCE, GROUND_PROBE]),
            ],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics.joints@1",
            &[PHYSICS_JOINT, RIGID_BODY],
            &[],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics.navigation@1",
            &[],
            &[(&[NAV_AGENT], &[NAV_AGENT])],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.navigation_carriers@1",
            &[engine_features::NAVIGATION_MESH],
            &[(
                &[NAVIGATION_CARRIERS],
                &[NAVIGATION_CARRIERS, engine_model::TRANSFORM, RIGID_BODY],
            )],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.character_platforms@2",
            &[
                CHARACTER_PLATFORM,
                RIGID_BODY,
                COLLIDER,
                engine_model::TRANSFORM,
            ],
            &[],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.vehicle.scene@1",
            &[VEHICLE, RIGID_BODY, COLLIDER],
            &[],
            false,
            false,
        )?;
        // Register O(dirty) live guards for hot-path 3D physics validators so pure motion
        // and velocity updates validate dirty entities directly in Mode 1 while catching
        // every invalid scale/rotation/shape/kind mutation on the exact tick it occurs.
        builder.register_scene_validator_live_guard(
            "engine.physics.geometry@1",
            &[RIGID_BODY, COLLIDER, engine_model::TRANSFORM],
            |world, handle| {
                let Some(view) = world.entity_view_by_handle(handle) else {
                    return false;
                };
                if view.parent().is_some() || world.has_children_by_handle(handle) {
                    return false;
                }
                let (Some(body), Some(collider)) =
                    (view.get::<RigidBody>(), view.get::<Collider>())
                else {
                    return true;
                };
                if view.get::<TriMeshCollider>().is_some()
                    || view.get::<ConvexCollider>().is_some()
                    || view.get::<CompoundCollider>().is_some()
                    || view.get::<Terrain>().is_some()
                {
                    return false;
                }
                let Some(transform) = view.get::<Transform>() else {
                    return true;
                };
                geometry::validate_shape(body, collider, transform, None, None, None, None).is_ok()
            },
        )?;
        builder.register_scene_validator_live_guard(
            "engine.physics.characters@1",
            &[
                CHARACTER_CONTROLLER,
                RIGID_BODY,
                COLLIDER,
                engine_model::TRANSFORM,
                CHARACTER_FRAME,
            ],
            |world, handle| {
                let Some(view) = world.entity_view_by_handle(handle) else {
                    return false;
                };
                if view.parent().is_some() || world.has_children_by_handle(handle) {
                    return false;
                }
                let (Some(config), Some(body), Some(collider)) = (
                    view.get::<CharacterController>(),
                    view.get::<RigidBody>(),
                    view.get::<Collider>(),
                ) else {
                    return true;
                };
                let Some(transform) = view.get::<Transform>() else {
                    return true;
                };
                character::validate_character(
                    config,
                    body,
                    collider,
                    transform,
                    view.get::<CharacterFrame>(),
                )
                .is_ok()
            },
        )?;
        Ok(())
    }
}
pub struct PhysicsPlugin;
impl Plugin for PhysicsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        PhysicsTypesPlugin.build(builder)?;
        engine_core::body_controls::register_body_controls::<3>(builder)?;
        engine_core::kinematic_commands::register_kinematic_commands::<3>(builder)?;
        engine_core::kinematic_batches::register::<3>(builder)?;
        engine_core::body_influences::register_body_influences::<3>(builder)?;
        engine_core::collision_exceptions::register_collision_exceptions::<3>(builder)?;
        audio::register(builder)?;
        perception::register(builder)?;
        particles::register(builder)?;
        builder.register_resource(PHYSICS_STATE, PhysicsState::default(), validate_state)?;
        builder.register_resource_clock_fields::<PhysicsState>(
            PHYSICS_STATE,
            engine_core::ClockFields::new(&["/links/*/motion_receipt/tick"]),
        )?;
        builder.register_resource(
            PHYSICS_SETTINGS,
            PhysicsSettings::default(),
            validate_settings,
        )?;
        builder.add_startup_system(
            SystemDescriptor::new("physics.initialize")
                .reads(BODY_MASS_PROPERTIES)
                .reads(PHYSICS_MATERIAL)
                .reads(RIGID_BODY)
                .reads(COLLIDER)
                .reads(TRIMESH_COLLIDER)
                .reads(CONVEX_COLLIDER)
                .reads(COMPOUND_COLLIDER)
                .reads(COLLISION_GROUPS)
                .reads(CHARACTER_CONTROLLER)
                .reads(CHARACTER_MOTOR)
                .reads(CHARACTER_MOTION)
                .reads(PHYSICS_JOINT)
                .writes(JOINT_STATE)
                .writes(engine_core::collision_exceptions::collision_exceptions_name::<3>())
                .writes(PHYSICS_STATE),
            initialize,
        )?;
        let mut step_descriptor = SystemDescriptor::new("physics.step")
            .reads(BODY_MOTION_SETTINGS)
            .reads(BODY_MASS_PROPERTIES)
            .reads(PHYSICS_MATERIAL)
            .writes(engine_core::body_controls::body_controls_name::<3>())
            .writes(engine_core::kinematic_commands::kinematic_commands_name::<3>())
            .writes(engine_core::kinematic_batches::kinematic_batches_name::<3>())
            .writes(engine_core::body_influences::body_influences_name::<3>())
            .reads(PHYSICS_SETTINGS)
            .reads(COLLIDER)
            .reads(TRIMESH_COLLIDER)
            .reads(CONVEX_COLLIDER)
            .reads(COMPOUND_COLLIDER)
            .reads(COLLISION_GROUPS)
            .reads(CHARACTER_CONTROLLER)
            .reads(PHYSICS_JOINT)
            .writes(JOINT_STATE)
            .writes(CHARACTER_MOTOR)
            .writes(CHARACTER_MOTION)
            .writes(RIGID_BODY)
            .writes("engine.transform3d@1")
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<3>())
            .writes(PHYSICS_STATE);
        if builder.has_tick_system("features.behavior") {
            step_descriptor = step_descriptor.after("features.behavior");
        }
        // Features can be installed first. Trail samples must observe the
        // completed physical transform regardless of plugin registration order.
        if builder.has_tick_system("features.trails") {
            step_descriptor = step_descriptor.before("features.trails");
        }
        if builder.has_tick_system("features.particles") {
            step_descriptor = step_descriptor.before("features.particles");
        }
        // Ordinary constraints sample completed movement, in either plugin order.
        if builder.has_tick_system("features.transform_constraints") {
            step_descriptor = step_descriptor.before("features.transform_constraints");
        }
        builder.add_system(step_descriptor, step)?;
        builder.add_reconcile_system(
            SystemDescriptor::new("physics.reconcile")
                .reads(RIGID_BODY)
                .reads(COLLIDER)
                .reads(TRIMESH_COLLIDER)
                .reads(CONVEX_COLLIDER)
                .reads(COMPOUND_COLLIDER)
                .reads(COLLISION_GROUPS)
                .reads(PHYSICS_JOINT)
                .writes(JOINT_STATE)
                .writes(engine_core::collision_exceptions::collision_exceptions_name::<3>())
                .writes(PHYSICS_STATE),
            reconcile_layers,
        )?;
        builder.add_restore_validator(validate_restored_world);
        Ok(())
    }
}
fn validate_restored_world(world: &EngineWorld) -> Result<(), String> {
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
        // geometry validation. Live proven simple primitives skip redundant checks.
        if link.validated_shape.0.is_none()
            || mesh.is_some()
            || terrain.is_some()
            || convex.is_some()
            || compound.is_some()
        {
            geometry::validate_shape(
                body,
                collider,
                world_transform.as_ref(),
                mesh,
                convex,
                compound,
                terrain,
            )?;
            points += convex::point_count(convex, compound);
            if let Some(mesh) = mesh {
                vertices += mesh.vertices.len();
                triangles += mesh.triangles.len();
            }
        }
    }
    geometry::validate_total(vertices, triangles, points)?;
    if count != physics.links.len() {
        return Err("Physics checkpoint scene/body membership mismatch".into());
    }
    Ok(())
}
fn pose(transform: &Transform) -> Pose {
    Pose::from_parts(
        Vector::from_array(transform.translation),
        Rotation::from_xyzw(
            transform.rotation[0],
            transform.rotation[1],
            transform.rotation[2],
            transform.rotation[3],
        ),
    )
}
fn physical_parent(world: &EngineWorld, id: &str) -> Result<Option<[[f32; 4]; 4]>, String> {
    physical_parent_from(world, world.parent(id))
}
fn physical_parent_for_view(
    world: &EngineWorld,
    view: &engine_core::EntityView<'_>,
) -> Result<Option<[[f32; 4]; 4]>, String> {
    let Some(parent) = view.parent() else {
        return Ok(None);
    };
    let mut ancestor = world.parent_handle(view.handle());
    while let Some(handle) = ancestor {
        if world.get_by_handle::<RigidBody>(handle).is_some() {
            return Err("Nested physical bodies are unsupported; use a nonphysical anchor".into());
        }
        ancestor = world.parent_handle(handle);
    }
    let matrix = world.world_matrix(parent)?;
    validate_parent_matrix(matrix)?;
    Ok(Some(matrix.to_cols_array_2d()))
}
fn physical_parent_from(
    world: &EngineWorld,
    parent: Option<&str>,
) -> Result<Option<[[f32; 4]; 4]>, String> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    let mut ancestor = Some(parent);
    while let Some(id) = ancestor {
        if world.get::<RigidBody>(id).is_some() {
            return Err("Nested physical bodies are unsupported; use a nonphysical anchor".into());
        }
        ancestor = world.parent(id);
    }
    let matrix = world.world_matrix(parent)?;
    validate_parent_matrix(matrix)?;
    Ok(Some(matrix.to_cols_array_2d()))
}
fn validate_parent_matrix(matrix: glam::Mat4) -> Result<(), String> {
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let rebuilt = glam::Mat4::from_scale_rotation_translation(scale, rotation, translation);
    let error = matrix
        .to_cols_array()
        .iter()
        .zip(rebuilt.to_cols_array())
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    if !scale.is_finite()
        || scale.min_element() <= 0.
        || (scale.max_element() - scale.min_element()).abs() > 1e-5 * scale.max_element()
        || error > 1e-4 * scale.max_element().max(1.)
    {
        return Err(
            "Physical body parents must have positive uniform world scale without shear".into(),
        );
    }
    Ok(())
}
fn physical_world_transform(
    local: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Result<Transform, String> {
    let Some(parent) = parent else {
        return Ok(local.clone());
    };
    let matrix = glam::Mat4::from_cols_array_2d(&parent);
    let (scale, rotation, _) = matrix.to_scale_rotation_translation();
    let position = matrix.transform_point3(glam::Vec3::from_array(local.translation));
    let rotation = (rotation * glam::Quat::from_array(local.rotation)).normalize();
    Ok(Transform {
        translation: position.to_array(),
        rotation: rotation.to_array(),
        scale: local.scale.map(|v| v * scale.x),
    })
}
fn physical_local_transform(world: &Transform, parent: Option<[[f32; 4]; 4]>) -> Transform {
    let Some(parent) = parent else {
        return world.clone();
    };
    let matrix = glam::Mat4::from_cols_array_2d(&parent);
    let (scale, rotation, _) = matrix.to_scale_rotation_translation();
    Transform {
        translation: matrix
            .inverse()
            .transform_point3(glam::Vec3::from_array(world.translation))
            .to_array(),
        rotation: (rotation.inverse() * glam::Quat::from_array(world.rotation))
            .normalize()
            .to_array(),
        scale: world.scale.map(|v| v / scale.x),
    }
}
fn pose_near(a: &Transform, b: &Transform) -> bool {
    a.translation
        .iter()
        .zip(b.translation)
        .all(|(a, b)| (a - b).abs() <= 1e-4 * (1. + a.abs().max(b.abs())))
        && a.scale
            .iter()
            .zip(b.scale)
            .all(|(a, b)| (a - b).abs() <= 1e-4 * (1. + a.abs().max(b.abs())))
        && (glam::Quat::from_array(a.rotation)
            .dot(glam::Quat::from_array(b.rotation))
            .abs()
            - 1.)
            .abs()
            < 1e-4
}
/// Observe the exact pose that reconciliation will sweep. Recomposition of an
/// unchanged parented local pose introduces another float roundtrip; the cached
/// solver pose remains authoritative until the local transform or parent changes.
fn observed_physical_transform(
    world: &EngineWorld,
    id: &str,
    local: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Result<Transform, String> {
    if let Some(previous) = world
        .resource::<PhysicsState>()
        .and_then(|state| state.links.get(id))
        .filter(|link| {
            &link.last_local == local && link.parent_matrix.as_deref() == parent.as_ref()
        })
    {
        Ok(previous.last_transform.clone())
    } else {
        physical_world_transform(local, parent)
    }
}

#[derive(Clone, Copy)]
enum ReconcileIntent {
    /// Authored edits publish complete poses without advancing the solver.
    ImmediatePose,
    /// Ordinary kinematic movement keeps its next-step velocity/contact semantics.
    PrepareStep,
}

struct RebuildBody3d {
    id: String,
    handle: EntityHandle,
    generation: u64,
    transform: Transform,
    local: Transform,
    parent: Option<[[f32; 4]; 4]>,
    config: RigidBody,
    collider: Collider,
    mesh: Option<TriMeshCollider>,
    terrain: Option<Box<engine_model::TerrainDefinition>>,
    convex: Option<ConvexCollider>,
    compound: Option<CompoundCollider>,
    groups: Option<CollisionGroups>,
    character: bool,
    platform: bool,
    platform_policy: Option<CharacterPlatform>,
}

struct UpdateBody3d {
    handle: EntityHandle,
    link_idx: usize,
    transform: Option<Transform>,
    local: Option<Transform>,
    parent: Option<Option<[[f32; 4]; 4]>>,
    config: Option<RigidBody>,
    character: bool,
    platform: bool,
    platform_policy: Option<Option<CharacterPlatform>>,
}

fn reconcile(world: &mut EngineWorld, intent: ReconcileIntent) -> Result<(), String> {
    motion_settings::validate_world(world)?;
    mass_properties::validate_world(world)?;
    material::validate_world(world)?;
    vehicle::validate_world(world)?;
    geometry::validate_world_non_body_checks(world)?;
    character::validate_world(world)?;
    platform::validate_world(world)?;
    joints::validate_world(world)?;
    let has_trimesh = world.has_component_type::<TriMeshCollider>();
    let has_terrain = world.has_component_type::<Terrain>();
    let has_convex = world.has_component_type::<ConvexCollider>();
    let has_compound = world.has_component_type::<CompoundCollider>();
    let has_groups = world.has_component_type::<CollisionGroups>();
    let has_character = world.has_component_type::<CharacterController>();
    let has_platform = world.has_component_type::<CharacterPlatform>();
    if !world.has_component_type::<RigidBody>()
        && !has_trimesh
        && !has_terrain
        && !has_convex
        && !has_compound
        && !has_groups
        && !has_character
        && !has_platform
        && world
            .resource::<PhysicsState>()
            .is_some_and(|s| s.links.is_empty())
    {
        motion_settings::reconcile(world)?;
        mass_properties::reconcile(world)?;
        material::reconcile(world, false)?;
        collision_exceptions::reconcile(world)?;
        apply_activation(world);
        return joints_backend::reconcile(world);
    }
    sync_physics_handles(world);
    let (mut removed, mut rebuilds, mut updates) = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.reconcile_removed),
                    std::mem::take(&mut s.reconcile_rebuilds),
                    std::mem::take(&mut s.reconcile_updates),
                )
            })
            .unwrap_or_default()
    });
    removed.clear();
    rebuilds.clear();
    updates.clear();
    let mut handles_drifted = false;
    let collect_result: Result<(), String> = (|| {
        let physics = world
            .resource::<PhysicsState>()
            .ok_or("Physics plugin resource missing")?;
        let epoch_matches = physics.reconcile_epoch_valid
            && world.presentation_epoch() == physics.reconcile_presentation_epoch
            && world.presentation_reset_epoch() == physics.reconcile_reset_epoch
            && physics.links.is_handle_index_valid();
        let has_any_optional = has_trimesh
            || has_terrain
            || has_convex
            || has_compound
            || has_groups
            || has_character
            || has_platform;
        let mut matched_links = 0usize;
        let mut body_count = 0usize;
        let (mut vertices, mut triangles, mut points) = (0usize, 0usize, 0usize);
        for (view, config) in world.iter_views_with::<RigidBody>() {
            body_count += 1;
            if body_count > MAX_BODIES {
                return Err(format!("At most {MAX_BODIES} rigid bodies are supported"));
            }
            let handle = view.handle();
            let id = view.id();
            let local = view
                .get::<Transform>()
                .ok_or("Rigid body missing transform")?;
            let (existing_idx, trusted_hit) = if epoch_matches {
                if let Some(i) = physics.links.index_by_handle_trusted(handle) {
                    (Some(i), true)
                } else {
                    (physics.links.index_by_handle_checked(handle, id), false)
                }
            } else {
                (physics.links.index_by_handle_checked(handle, id), false)
            };
            let existing = existing_idx.map(|i| {
                let entry = &physics.links.entries()[i];
                if !trusted_hit && entry.handle != Some(handle) {
                    handles_drifted = true;
                }
                &entry.value
            });
            if existing.is_some() {
                matched_links += 1;
            }
            let collider = view
                .get::<Collider>()
                .ok_or("Rigid body missing collider")?;
            // Fast path for static / sleeping unchanged primitive bodies: when topology
            // epoch matches and all authored components are bit-identical to the already
            // validated BodyLink, skip generation lookup, parent resolution, shape
            // re-validation, and redundant rebuild/update comparisons.
            if trusted_hit
                && let Some(link) = existing
                && link.local_matches_world
                && link.parent_matrix.is_none()
                && link.validated_shape.0.is_some()
                && link.mesh_config.is_none()
                && link.terrain_config.is_none()
                && link.convex_config.is_none()
                && link.compound_config.is_none()
                && link.groups_config.is_none()
                && !link.character
                && !link.platform
                && (!has_any_optional
                    || ((!has_trimesh || view.get::<TriMeshCollider>().is_none())
                        && (!has_terrain || view.get::<Terrain>().is_none())
                        && (!has_convex || view.get::<ConvexCollider>().is_none())
                        && (!has_compound || view.get::<CompoundCollider>().is_none())
                        && (!has_groups || view.get::<CollisionGroups>().is_none())
                        && (!has_character || view.get::<CharacterController>().is_none())
                        && (!has_platform || view.get::<CharacterPlatform>().is_none())))
                && same_transform_bits(local, &link.last_local)
                && same_rigid_body_bits(config, &link.config)
                && collider.sensor == link.collider_config.sensor
                && collider.shape == link.collider_config.shape
            {
                continue;
            }
            let parent = if trusted_hit && existing.is_some_and(|l| l.parent_matrix.is_none()) {
                None
            } else {
                physical_parent_for_view(world, &view)?
            };
            let transform: std::borrow::Cow<'_, Transform> = if let Some(previous) = existing
                .filter(|link| {
                    &link.last_local == local && link.parent_matrix.as_deref() == parent.as_ref()
                }) {
                std::borrow::Cow::Borrowed(&previous.last_transform)
            } else if parent.is_none() {
                std::borrow::Cow::Borrowed(local)
            } else {
                std::borrow::Cow::Owned(physical_world_transform(local, parent)?)
            };
            let generation = if trusted_hit {
                existing.unwrap().generation
            } else {
                view.generation()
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
            let groups = if has_groups {
                view.get::<CollisionGroups>()
            } else {
                None
            };
            let character = has_character && view.get::<CharacterController>().is_some();
            let platform_policy = if has_platform {
                view.get::<CharacterPlatform>()
            } else {
                None
            };
            let platform = platform_policy.is_some();
            let rebuild = existing.is_none_or(|link| {
                link.generation != generation
                    || link.last_transform.scale != transform.scale
                    || link.config.kind != config.kind
                    || link.config.mass != config.mass
                    || link.config.gravity_scale != config.gravity_scale
                    || &link.collider_config != collider
                    || link.mesh_config.as_deref() != mesh
                    || link.terrain_config.as_deref() != terrain
                    || link.convex_config.as_deref() != convex
                    || link.compound_config.as_deref() != compound
                    || link.groups_config.as_deref() != groups
                    || link.character != character
                    || link.platform != platform
            });
            if rebuild
                || existing.is_none_or(|link| link.validated_shape.0.is_none())
                || mesh.is_some()
                || terrain.is_some()
                || convex.is_some()
                || compound.is_some()
            {
                geometry::validate_shape(
                    config,
                    collider,
                    transform.as_ref(),
                    mesh,
                    convex,
                    compound,
                    terrain,
                )?;
                points += convex::point_count(convex, compound);
                if let Some(mesh) = mesh {
                    vertices += mesh.vertices.len();
                    triangles += mesh.triangles.len();
                }
            }
            if rebuild {
                rebuilds.push(RebuildBody3d {
                    id: id.to_owned(),
                    handle,
                    generation,
                    transform: transform.into_owned(),
                    local: local.clone(),
                    parent,
                    config: config.clone(),
                    collider: collider.clone(),
                    mesh: mesh.cloned(),
                    terrain: terrain.cloned().map(Box::new),
                    convex: convex.cloned(),
                    compound: compound.cloned(),
                    groups: groups.cloned(),
                    character,
                    platform,
                    platform_policy: platform_policy.cloned(),
                });
            } else {
                let link = existing.unwrap();
                let link_idx = existing_idx.unwrap();
                let transform_changed =
                    !same_transform_bits(transform.as_ref(), &link.last_transform);
                let config_changed = !same_rigid_body_bits(config, &link.config);
                let policy_changed = platform_policy != link.platform_policy.as_deref();
                let local_changed = !same_transform_bits(local, &link.last_local);
                let parent_changed = parent.as_ref() != link.parent_matrix.as_deref();
                let needs_shape_proof = link.validated_shape.0.is_none();
                if transform_changed
                    || config_changed
                    || policy_changed
                    || local_changed
                    || parent_changed
                    || needs_shape_proof
                {
                    updates.push(UpdateBody3d {
                        handle,
                        link_idx,
                        transform: transform_changed.then(|| transform.into_owned()),
                        local: local_changed.then(|| local.clone()),
                        parent: parent_changed.then_some(parent),
                        config: config_changed.then(|| config.clone()),
                        character,
                        platform,
                        platform_policy: policy_changed.then(|| platform_policy.cloned()),
                    });
                }
            }
        }
        geometry::validate_total(vertices, triangles, points)?;
        if matched_links != physics.links.len() {
            removed.extend(
                physics
                    .links
                    .entries()
                    .iter()
                    .filter(|entry| {
                        let live_by_handle = entry.handle.is_some_and(|h| {
                            world.entity_id(h) == Some(entry.id.as_str())
                                && world.get_by_handle::<RigidBody>(h).is_some()
                        });
                        !live_by_handle && world.get::<RigidBody>(&entry.id).is_none()
                    })
                    .map(|entry| entry.id.clone()),
            );
        }
        Ok(())
    })();
    if let Err(err) = collect_result {
        cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
        cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
        SIMULATION_SCRATCH_3D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.reconcile_removed = removed;
                s.reconcile_rebuilds = rebuilds;
                s.reconcile_updates = updates;
            }
        });
        return Err(err);
    }
    if handles_drifted {
        if let Some(physics) = world.resource_mut::<PhysicsState>() {
            physics.links.invalidate_handles();
            physics.joints.invalidate_handles();
        }
        sync_physics_handles(world);
    }
    let mut legacy_material_dirty = false;
    let apply_result: Result<(), String> = if !removed.is_empty()
        || !rebuilds.is_empty()
        || !updates.is_empty()
    {
        (|| {
            let physics = world
                .resource_mut::<PhysicsState>()
                .ok_or("Physics plugin resource missing")?;
            physics.invalidate_query_cache();
            physics.invalidate_character_cache();
            let structural_change = !removed.is_empty() || !rebuilds.is_empty();
            if structural_change {
                physics.invalidate_body_index();
            }
            for id in removed.drain(..) {
                if let Some(link) = physics.links.remove(&id) {
                    physics.unindex_collider(link.collider);
                    physics.world.remove_body(link.body);
                }
            }
            for RebuildBody3d {
                id,
                handle,
                generation,
                transform,
                local,
                parent,
                config,
                collider,
                mesh,
                terrain,
                convex,
                compound,
                groups,
                character,
                platform,
                platform_policy,
            } in rebuilds.drain(..)
            {
                // A new incarnation must not inherit the previous entity's contact identity.
                // Zero-time reconciliation emits no events; the next completed step observes
                // fresh starts/enters for the replacement body.
                if physics
                    .links
                    .get(&id)
                    .is_some_and(|l| l.generation != generation)
                {
                    physics.contacts.retain(|(a, b)| a != &id && b != &id);
                    physics.sensors.retain(|(a, b)| a != &id && b != &id);
                }
                let angular_velocity = if let Some(old) = physics.links.remove(&id) {
                    // Mass/shape edits replace the Rapier allocation, not
                    // the body's motion. Preserve angular velocity for dynamic to
                    // dynamic replacement, just as the component carries linvel.
                    // A change of authority starts with zero angular velocity.
                    let velocity = if old.generation == generation
                        && old.config.kind == "dynamic"
                        && config.kind == "dynamic"
                    {
                        physics.world.bodies[old.body].angvel()
                    } else {
                        Vector::ZERO
                    };
                    physics.unindex_collider(old.collider);
                    physics.world.remove_body(old.body);
                    velocity
                } else {
                    Vector::ZERO
                };
                let angular_velocity = platform_policy
                    .as_ref()
                    .map_or(angular_velocity, |p| Vector::new(0., p.yaw_speed, 0.));
                let body = match config.kind.as_str() {
                    "fixed" => RigidBodyBuilder::fixed(),
                    "kinematic" if platform => RigidBodyBuilder::kinematic_velocity_based(),
                    "kinematic" => RigidBodyBuilder::kinematic_position_based(),
                    _ => RigidBodyBuilder::dynamic(),
                }
                .pose(pose(&transform))
                .linvel(Vector::from_array(config.velocity))
                .angvel(angular_velocity)
                .gravity_scale(config.gravity_scale)
                .ccd_enabled(true);
                let mut shape = geometry::build_shape(
                    &collider,
                    &transform,
                    mesh.as_ref(),
                    convex.as_ref(),
                    compound.as_ref(),
                    terrain.as_deref(),
                )?;
                let built_shape = shape.shape.clone();
                if config.kind == "kinematic" {
                    // Every kinematic body, not only character motors, must produce
                    // fixed/kinematic sensor events. Rapier still owns physical response.
                    shape = shape.active_collision_types(
                        ActiveCollisionTypes::default()
                            | ActiveCollisionTypes::KINEMATIC_FIXED
                            | ActiveCollisionTypes::KINEMATIC_KINEMATIC,
                    );
                }
                let (body, collider_handle) = physics.world.insert(
                    body,
                    shape
                        .mass(config.mass)
                        .restitution(config.restitution)
                        .friction(config.friction)
                        .sensor(collider.sensor)
                        .collision_groups(groups.as_ref().map_or_else(
                            || CollisionGroups::default().backend(),
                            CollisionGroups::backend,
                        )),
                );
                let expected_mass_properties =
                    physics.world.colliders[collider_handle].mass_properties();
                let validated_shape = ShapeProof::new(
                    built_shape,
                    expected_mass_properties,
                    &config,
                    &collider,
                    &transform,
                    mesh.is_some(),
                    terrain.is_some(),
                    convex.is_some(),
                    compound.is_some(),
                    None,
                );
                physics.index_collider(collider_handle, &id);
                let local_matches_world =
                    parent.is_none() && same_transform_bits(&local, &transform);
                physics.links.insert_with_handle(
                    id,
                    Some(handle),
                    BodyLink {
                        enabled: true,
                        generation,
                        body,
                        collider: collider_handle,
                        config,
                        motion_settings: None,
                        mass_properties: None,
                        physics_material: None,
                        collider_config: collider,
                        mesh_config: mesh.map(Box::new),
                        terrain_config: terrain,
                        convex_config: convex.map(Box::new),
                        compound_config: compound.map(Box::new),
                        groups_config: groups.map(Box::new),
                        character,
                        platform,
                        platform_policy: platform_policy.map(Box::new),
                        last_transform: transform,
                        last_local: local,
                        parent_matrix: parent.map(Box::new),
                        motion_receipt: None,
                        motion_suspended: false,
                        validated_shape,
                        last_body_pose_bits: None,
                        local_matches_world,
                    },
                );
            }
            for UpdateBody3d {
                handle,
                link_idx,
                transform,
                local,
                parent,
                config,
                character,
                platform,
                platform_policy,
            } in updates.drain(..)
            {
                let link = if !structural_change {
                    &mut physics.links.get_index_mut(link_idx).value
                } else {
                    physics
                        .links
                        .get_by_handle_scan_mut(handle)
                        .expect("reconciled physics link by handle")
                };
                if let Some(ref cfg) = config
                    && (cfg.friction != link.config.friction
                        || cfg.restitution != link.config.restitution)
                {
                    legacy_material_dirty = true;
                }
                let pose_differs = transform
                    .as_ref()
                    .is_some_and(|t| t != &link.last_transform);
                let vel_differs = config
                    .as_ref()
                    .is_some_and(|c| c.velocity != link.config.velocity);
                let policy_differs = platform_policy
                    .as_ref()
                    .is_some_and(|p| p.as_ref() != link.platform_policy.as_deref());
                // Rapier's mutable indexing queues a body as modified even when no
                // setter runs. Preserve complete solver state during a no-op edit.
                if pose_differs || vel_differs || policy_differs {
                    let body = &mut physics.world.bodies[link.body];
                    if pose_differs {
                        let next_t = transform.as_ref().unwrap();
                        let kind = config
                            .as_ref()
                            .map_or(link.config.kind.as_str(), |c| c.kind.as_str());
                        if matches!(intent, ReconcileIntent::PrepareStep)
                            && kind == "kinematic"
                            && !character
                            && !platform
                        {
                            body.set_next_kinematic_position(pose(next_t));
                        } else {
                            // Rapier updates both current and next poses here. A
                            // zero-time edit must not leave a queued destination
                            // behind a cache that already describes the new pose.
                            body.set_position(pose(next_t), true);
                        }
                    }
                    if policy_differs {
                        let next_policy = platform_policy.as_ref().unwrap();
                        body.set_angvel(
                            Vector::new(0., next_policy.as_ref().map_or(0., |p| p.yaw_speed), 0.),
                            true,
                        );
                    }
                    if vel_differs {
                        body.set_linvel(
                            Vector::from_array(config.as_ref().unwrap().velocity),
                            true,
                        );
                    }
                }
                if let Some(cfg) = config {
                    link.config = cfg;
                }
                if let Some(policy) = platform_policy {
                    link.platform_policy = policy.map(Box::new);
                }
                if let Some(t) = transform {
                    link.last_transform = t;
                    link.last_body_pose_bits = None;
                }
                if let Some(l) = local {
                    link.last_local = l;
                    link.last_body_pose_bits = None;
                }
                if let Some(p) = parent {
                    link.parent_matrix = p.map(Box::new);
                    link.last_body_pose_bits = None;
                }
                link.local_matches_world = link.parent_matrix.is_none()
                    && same_transform_bits(&link.last_local, &link.last_transform);
                let updated_body = link.body;
                if link.validated_shape.0.is_none() {
                    let collider = &physics.world.colliders[link.collider];
                    let collider_shape = collider.shared_shape();
                    if geometry::shape_matches(link, collider_shape)
                        && let Ok(expected_mass) = mass_properties::resolve(
                            collider_shape,
                            link.config.mass,
                            link.mass_properties.as_deref(),
                        )
                        && collider.mass_properties() == expected_mass
                    {
                        link.validated_shape = ShapeProof::new(
                            collider_shape.clone(),
                            expected_mass,
                            &link.config,
                            &link.collider_config,
                            &link.last_transform,
                            link.mesh_config.is_some(),
                            link.terrain_config.is_some(),
                            link.convex_config.is_some(),
                            link.compound_config.is_some(),
                            link.mass_properties.clone(),
                        );
                    }
                }
                physics.mark_body_dirty(updated_body);
            }
            Ok(())
        })()
    } else {
        Ok(())
    };
    cap_vec_3d(&mut removed, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut rebuilds, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut updates, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.reconcile_removed = removed;
            s.reconcile_rebuilds = rebuilds;
            s.reconcile_updates = updates;
        }
    });
    apply_result?;
    sync_physics_handles(world);
    motion_settings::reconcile(world)?;
    mass_properties::reconcile(world)?;
    material::reconcile(world, legacy_material_dirty)?;
    collision_exceptions::reconcile(world)?;
    if let Some(physics) = world.resource_mut::<PhysicsState>() {
        physics.ensure_collider_index();
    }
    apply_activation(world);
    let joint_res = joints_backend::reconcile(world);
    sync_physics_handles(world);
    if joint_res.is_ok() {
        let p_epoch = world.presentation_epoch();
        let r_epoch = world.presentation_reset_epoch();
        let needs_epoch_update = world.resource::<PhysicsState>().is_some_and(|p| {
            !p.reconcile_epoch_valid
                || p.reconcile_presentation_epoch != p_epoch
                || p.reconcile_reset_epoch != r_epoch
        });
        if needs_epoch_update && let Some(physics) = world.resource_mut::<PhysicsState>() {
            physics.reconcile_presentation_epoch = p_epoch;
            physics.reconcile_reset_epoch = r_epoch;
            physics.reconcile_epoch_valid = true;
        }
    }
    joint_res
}
/// Synchronize an atomic scene-layer edit without running startup or a physics
/// tick. Persistent solver clocks, surviving contacts and motion receipts remain.
fn reconcile_layers(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    vehicle::initialize(world)?;
    character_push::initialize(world)?;
    reconcile(world, ReconcileIntent::ImmediatePose)?;
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    physics.invalidate_live_validation();
    physics.contacts_synced_live = false;
    physics.writeback_synced = false;
    physics
        .contacts
        .retain(|(a, b)| physics.links.contains_key(a) && physics.links.contains_key(b));
    physics
        .sensors
        .retain(|(a, b)| physics.links.contains_key(a) && physics.links.contains_key(b));
    physics
        .world
        .bodies
        .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
    physics.invalidate_query_cache();
    physics.invalidate_character_cache();
    joints_backend::publish_status(world)
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    vehicle::initialize(world)?;
    character_push::initialize(world)?;
    reconcile(world, ReconcileIntent::ImmediatePose)?;
    joints_backend::publish_status(world)
}
fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    reconcile(world, ReconcileIntent::PrepareStep)?;
    let forced = body_controls::apply(world, context.dt)?;
    let mut kinematics = kinematic_commands::apply(world, context.dt)?;
    ragdoll_balance::apply(world, context)?;
    vehicle::apply(world, context)?;
    let motion = character::step(world, context)?;
    let gravity = world
        .resource::<PhysicsSettings>()
        .ok_or("Missing physics settings")?
        .gravity;
    let (mut events, mut updates, mut current_pairs, mut awake_candidates, mut writeback_indices) =
        SIMULATION_SCRATCH_3D.with(|cell| {
            cell.try_borrow_mut()
                .map(|mut s| {
                    (
                        std::mem::take(&mut s.step_events),
                        std::mem::take(&mut s.step_updates),
                        std::mem::take(&mut s.current_pair_indices),
                        std::mem::take(&mut s.awake_candidates),
                        std::mem::take(&mut s.writeback_indices),
                    )
                })
                .unwrap_or_default()
        });
    events.clear();
    let mut update_count = 0usize;
    current_pairs.clear();
    awake_candidates.clear();
    writeback_indices.clear();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics.invalidate_query_cache();
        physics.ensure_collider_index();
        physics.ensure_body_index();
        physics.world.gravity = Vector::from_array(gravity);
        physics.world.integration_parameters.dt = context.dt;
        // Capture pre-step awake bodies (so bodies that fall asleep during this step
        // still get their final zero-velocity/pose writeback) plus pre-step dirty bodies.
        awake_candidates.extend(physics.world.islands.active_bodies());
        awake_candidates.append(&mut physics.dirty_writeback_bodies);
        joints_backend::begin_step(physics);
        kinematic_commands::step_solver(physics, &kinematics, context.dt);
        body_controls::clear_transient(physics, &forced);
        kinematic_commands::finish(physics, &mut kinematics);
        // Capture post-step awake bodies (including any sleeping bodies woken by
        // collisions or joints during `step_solver`) plus any finish-mutated bodies.
        awake_candidates.extend(physics.world.islands.active_bodies());
        awake_candidates.append(&mut physics.dirty_writeback_bodies);

        let full_writeback = !physics.writeback_synced;
        if !full_writeback {
            for &body_handle in &awake_candidates {
                if let Some(link_idx) = physics.link_index_of_body(body_handle) {
                    writeback_indices.push(link_idx);
                }
            }
            writeback_indices.sort_unstable();
            writeback_indices.dedup();
        }
        let need_contact_diff =
            full_writeback || !writeback_indices.is_empty() || !physics.contacts_synced_live;
        if need_contact_diff {
            let collider_index = &physics.collider_to_entity;
            for p in physics.world.contact_pairs() {
                if !p.has_any_active_contact() {
                    continue;
                }
                if let (Some((ia, a)), Some((ib, b))) = (
                    collider_slot_from_index(collider_index, p.collider1),
                    collider_slot_from_index(collider_index, p.collider2),
                ) {
                    current_pairs.push(if a < b { (ia, ib) } else { (ib, ia) });
                }
            }
            diff_pair_set(
                &mut physics.contacts,
                &mut current_pairs,
                collider_index,
                "collision.started",
                "collision.ended",
                &mut events,
            );
            current_pairs.clear();
            for (a, _, b, _, intersects) in physics.world.intersection_pairs() {
                if !intersects {
                    continue;
                }
                if let (Some((ia, sa)), Some((ib, sb))) = (
                    collider_slot_from_index(collider_index, a),
                    collider_slot_from_index(collider_index, b),
                ) {
                    current_pairs.push(if sa < sb { (ia, ib) } else { (ib, ia) });
                }
            }
            diff_pair_set(
                &mut physics.sensors,
                &mut current_pairs,
                collider_index,
                "sensor.entered",
                "sensor.exited",
                &mut events,
            );
            physics.contacts_synced_live = true;
            physics.contacts_dirty = !events.is_empty();
        } else {
            physics.contacts_dirty = false;
        }
        let mut sync_entry = |entry: &mut link_map::LinkEntry<BodyLink>, bodies: &RigidBodySet| {
            let link = &mut entry.value;
            let body = &bodies[link.body];
            let next_translation = body.translation().to_array();
            let next_rotation = body.rotation().to_array();
            let next_velocity = body.linvel().to_array();
            let current_bits = pose_bits_3d(next_translation, next_rotation);
            let transform_changed = if link.last_body_pose_bits == Some(current_bits) {
                false
            } else {
                let pose_unchanged =
                    same_float_bits(link.last_transform.translation, next_translation)
                        && same_float_bits(link.last_transform.rotation, next_rotation);
                let changed = if pose_unchanged
                    && link.parent_matrix.is_none()
                    && same_transform_bits(&link.last_transform, &link.last_local)
                {
                    false
                } else {
                    link.last_transform.translation = next_translation;
                    link.last_transform.rotation = next_rotation;
                    let next_local = physical_local_transform(
                        &link.last_transform,
                        link.parent_matrix.as_deref().copied(),
                    );
                    let local_changed = !same_transform_bits(&link.last_local, &next_local);
                    link.last_local = next_local;
                    local_changed
                };
                link.last_body_pose_bits = Some(current_bits);
                changed
            };
            link.local_matches_world = link.parent_matrix.is_none()
                && same_transform_bits(&link.last_local, &link.last_transform);
            let body_changed = !same_float_bits(link.config.velocity, next_velocity);
            if body_changed {
                link.config.velocity = next_velocity;
            }
            if transform_changed || body_changed {
                let handle = entry
                    .handle
                    .expect("synced EntityHandle for live physics body");
                push_step_update_3d(
                    &mut updates,
                    &mut update_count,
                    handle,
                    transform_changed.then(|| link.last_local.clone()),
                    body_changed.then_some(next_velocity),
                );
            }
        };
        if full_writeback {
            let bodies = &physics.world.bodies;
            for entry in physics.links.entries_mut() {
                sync_entry(entry, bodies);
            }
            physics.writeback_synced = true;
            physics.invalidate_live_validation();
        } else {
            let bodies = &physics.world.bodies;
            for &link_idx in &writeback_indices {
                sync_entry(physics.links.get_index_mut(link_idx as usize), bodies);
            }
            physics.live_dirty_links.clear();
            physics
                .live_dirty_links
                .extend_from_slice(&writeback_indices);
            if physics
                .full_validated_once
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                physics
                    .live_validate_armed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    cap_vec_3d(&mut current_pairs, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut awake_candidates, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut writeback_indices, MAX_SCRATCH_CAP_3D);
    if let Some(plan) = kinematics {
        *world
            .resource_mut::<engine_core::kinematic_batches::KinematicBatches<3>>()
            .unwrap() = plan.batches.controls;
        *world
            .resource_mut::<engine_core::kinematic_commands::KinematicCommands<3>>()
            .unwrap() = plan.controls;
    }
    let publish_res: Result<(), String> = (|| {
        for slot in &mut updates[..update_count] {
            let handle = slot.handle;
            if let Some(transform) = slot.transform.take() {
                if let Some(current) = world.get_by_handle::<Transform>(handle) {
                    if !same_transform_bits(current, &transform) {
                        if is_valid_transform_fast(&transform) {
                            *world.get_mut_by_handle::<Transform>(handle).unwrap() = transform;
                        } else {
                            let id = world.entity_id(handle).unwrap().to_owned();
                            world.insert(&id, transform)?;
                        }
                    }
                } else {
                    let id = world.entity_id(handle).unwrap().to_owned();
                    world.insert(&id, transform)?;
                }
            }
            if let Some(velocity) = slot.velocity.take() {
                if let Some(current) = world.get_by_handle::<RigidBody>(handle) {
                    if !same_float_bits(current.velocity, velocity) {
                        let valid_vel = finite_range(velocity[0], -1000., 1000.)
                            && finite_range(velocity[1], -1000., 1000.)
                            && finite_range(velocity[2], -1000., 1000.);
                        if valid_vel && validate_body(current).is_ok() {
                            world
                                .get_mut_by_handle::<RigidBody>(handle)
                                .unwrap()
                                .velocity = velocity;
                        } else {
                            let mut next = current.clone();
                            next.velocity = velocity;
                            let id = world.entity_id(handle).unwrap().to_owned();
                            world.insert(&id, next)?;
                        }
                    }
                } else if let Some((id, config)) = world.resource::<PhysicsState>().and_then(|p| {
                    let id = world.entity_id(handle)?;
                    p.links
                        .get_by_handle_checked(handle, id)
                        .map(|l| (id.to_owned(), l.config.clone()))
                }) {
                    world.insert(&id, config)?;
                }
            }
        }
        Ok(())
    })();
    if updates.len() > MAX_SCRATCH_CAP_3D {
        updates.truncate(MAX_SCRATCH_CAP_3D);
    }
    if updates.capacity() > MAX_SCRATCH_CAP_3D {
        updates.shrink_to(MAX_SCRATCH_CAP_3D);
    }
    let finalize_res: Result<(), String> = (|| {
        publish_res?;
        vehicle::complete(world)?;
        character_motion::publish(world, motion)?;
        joints_backend::complete(world)?;
        joints_backend::publish_status(world)?;
        for (kind, (a, b)) in events.drain(..) {
            world.emit(kind, &a, Some(&b), kind);
        }
        Ok(())
    })();
    cap_vec_3d(&mut events, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.current_pair_indices = current_pairs;
            s.step_updates = updates;
            s.step_events = events;
            s.awake_candidates = awake_candidates;
            s.writeback_indices = writeback_indices;
        }
    });
    finalize_res
}
#[inline]
fn pose_bits_3d(translation: [f32; 3], rotation: [f32; 4]) -> [u32; 7] {
    [
        translation[0].to_bits(),
        translation[1].to_bits(),
        translation[2].to_bits(),
        rotation[0].to_bits(),
        rotation[1].to_bits(),
        rotation[2].to_bits(),
        rotation[3].to_bits(),
    ]
}
#[inline]
fn collider_slot_from_index(
    index: &[Option<(u32, String)>],
    handle: ColliderHandle,
) -> Option<(usize, &str)> {
    let (idx, generation) = handle.into_raw_parts();
    let idx = idx as usize;
    index
        .get(idx)
        .and_then(|slot| slot.as_ref())
        .and_then(|(g, id)| (*g == generation).then_some((idx, id.as_str())))
}
fn same_float_bits<const N: usize>(left: [f32; N], right: [f32; N]) -> bool {
    left.map(f32::to_bits) == right.map(f32::to_bits)
}
fn same_transform_bits(a: &Transform, b: &Transform) -> bool {
    same_float_bits(a.translation, b.translation)
        && same_float_bits(a.rotation, b.rotation)
        && same_float_bits(a.scale, b.scale)
}
fn same_rigid_body_bits(a: &RigidBody, b: &RigidBody) -> bool {
    a.kind == b.kind
        && same_float_bits(a.velocity, b.velocity)
        && same_float_bits(
            [a.mass, a.restitution, a.friction, a.gravity_scale],
            [b.mass, b.restitution, b.friction, b.gravity_scale],
        )
}
fn diff_pair_set(
    existing: &mut BTreeSet<(String, String)>,
    current: &mut Vec<(usize, usize)>,
    collider_index: &[Option<(u32, String)>],
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, (String, String))>,
) {
    if current.is_empty() && existing.is_empty() {
        return;
    }
    let id_of = |idx: usize| collider_index[idx].as_ref().unwrap().1.as_str();
    current.sort_unstable_by(|&(a1, b1), &(a2, b2)| {
        (id_of(a1), id_of(b1)).cmp(&(id_of(a2), id_of(b2)))
    });
    current.dedup_by(|(a1, b1), (a2, b2)| id_of(*a1) == id_of(*a2) && id_of(*b1) == id_of(*b2));
    let (mut to_add, mut to_remove) = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.diff_to_add),
                    std::mem::take(&mut s.diff_to_remove),
                )
            })
            .unwrap_or_default()
    });
    to_add.clear();
    to_remove.clear();
    {
        let mut old_iter = existing.iter().peekable();
        let mut new_iter = current.iter().peekable();
        while let (Some(&old), Some(&&(ia, ib))) = (old_iter.peek(), new_iter.peek()) {
            let new_pair = (id_of(ia), id_of(ib));
            match (old.0.as_str(), old.1.as_str()).cmp(&new_pair) {
                std::cmp::Ordering::Equal => {
                    old_iter.next();
                    new_iter.next();
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old.clone());
                    old_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    to_add.push((new_pair.0.to_owned(), new_pair.1.to_owned()));
                    new_iter.next();
                }
            }
        }
        for old in old_iter {
            to_remove.push(old.clone());
        }
        for &(ia, ib) in new_iter {
            to_add.push((id_of(ia).to_owned(), id_of(ib).to_owned()));
        }
    }
    for pair in to_add.drain(..) {
        events.push((started_kind, pair.clone()));
        existing.insert(pair);
    }
    for pair in to_remove.drain(..) {
        existing.remove(&pair);
        events.push((ended_kind, pair));
    }
    cap_vec_3d(&mut to_add, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut to_remove, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.diff_to_add = to_add;
            s.diff_to_remove = to_remove;
        }
    });
}
#[derive(Debug, Serialize)]
pub struct RayHit {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 3],
}
pub fn ray_cast(
    world: &EngineWorld,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
) -> Result<Option<RayHit>, String> {
    let direction = Vector::from_array(direction);
    let origin = Vector::from_array(origin);
    if !origin.is_finite()
        || !direction.is_finite()
        || direction.length_squared() < 1e-12
        || !finite_range(max_distance, 0., 100_000.)
    {
        return Err("Invalid ray query".into());
    }
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("PhysicsPlugin is not installed")?;
    let ray = Ray::new(origin, direction.normalize());
    Ok(physics
        .world
        .query_pipeline()
        .cast_ray(&ray, max_distance, true)
        .and_then(|(handle, distance)| {
            physics.collider_entity(handle).map(|id| RayHit {
                entity_id: id.to_owned(),
                distance,
                point: (origin + ray.dir * distance).to_array(),
            })
        }))
}

fn apply_activation(world: &mut EngineWorld) {
    let has_activation = world.has_activation_overrides();
    if !has_activation && world.resource::<PhysicsState>().unwrap().all_links_enabled {
        return;
    }
    let mut all_enabled = true;
    let mut activity = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.activation_changes))
            .unwrap_or_default()
    });
    activity.clear();
    {
        let state = world.resource::<PhysicsState>().unwrap();
        for (idx, entry) in state.links.entries().iter().enumerate() {
            let link = &entry.value;
            let enabled = !has_activation
                || entry.handle.map_or_else(
                    || world.is_entity_active(&entry.id),
                    |h| {
                        world
                            .entity_view_by_handle(h)
                            .is_some_and(|v| v.is_active())
                    },
                );
            if !enabled {
                all_enabled = false;
            }
            let differs = enabled != link.enabled
                || state.world.bodies[link.body].is_enabled() != enabled
                || state.world.colliders[link.collider].is_enabled() != enabled;
            if differs {
                activity.push((idx, enabled));
            }
        }
    }
    if activity.is_empty() {
        cap_vec_3d(&mut activity, MAX_SCRATCH_CAP_3D);
        SIMULATION_SCRATCH_3D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.activation_changes = activity;
            }
        });
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.all_links_enabled = all_enabled;
        return;
    }
    let state = world.resource_mut::<PhysicsState>().unwrap();
    state.invalidate_query_cache();
    state.invalidate_character_cache();
    state.invalidate_live_validation();
    state.contacts_synced_live = false;
    for (idx, enabled) in activity.drain(..) {
        let link = &mut state.links.get_index_mut(idx).value;
        let body_handle = link.body;
        let changed = state.world.bodies[body_handle].is_enabled() != enabled
            || state.world.colliders[link.collider].is_enabled() != enabled;
        if state.world.bodies[body_handle].is_enabled() != enabled {
            state.world.bodies[body_handle].set_enabled(enabled);
        }
        if state.world.colliders[link.collider].is_enabled() != enabled {
            state.world.colliders[link.collider].set_enabled(enabled);
        }
        if changed {
            // Collider activation changes solver mass participation. Complete
            // this update at zero delta too, so saves have one canonical state.
            state.world.bodies[body_handle]
                .recompute_mass_properties_from_colliders(&state.world.colliders);
        }
        link.enabled = enabled;
        state.mark_body_dirty(body_handle);
    }
    state.all_links_enabled = all_enabled;
    cap_vec_3d(&mut activity, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.activation_changes = activity;
        }
    });
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
mod watched_scene_validator_physics3d_tests {
    use super::*;
    use engine_core::InputState;
    use engine_model::{EntityDef, Scene};

    fn uuid(n: u32) -> String {
        format!("c3000000-0000-4000-8000-{n:012}")
    }

    fn legacy_validate(world: &EngineWorld) -> Result<(), String> {
        let scene = world.scene()?;
        let diags = scene.validate_with_registry(world.model_registry());
        if diags.is_empty() {
            Ok(())
        } else {
            Err(serde_json::to_string(&diags).unwrap())
        }
    }

    fn basic_physics3d_scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "c3000000-0000-4000-8000-ffffffffffff".into(),
            label: "Watched3DRegression".into(),
            entities: BTreeMap::from([
                (
                    uuid(1),
                    EntityDef {
                        label: "Floor".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [0.0, -2.0, 0.0],
                                    scale: [40.0, 1.0, 40.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                RIGID_BODY.into(),
                                json!(RigidBody {
                                    kind: "fixed".into(),
                                    ..Default::default()
                                }),
                            ),
                            (
                                COLLIDER.into(),
                                json!(Collider {
                                    shape: "box".into(),
                                    sensor: false,
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    uuid(2),
                    EntityDef {
                        label: "MovingCapsule".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [0.0, 4.0, 0.0],
                                    scale: [1.0, 2.0, 1.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                RIGID_BODY.into(),
                                json!(RigidBody {
                                    kind: "dynamic".into(),
                                    gravity_scale: 0.0,
                                    velocity: [1.0, 0.0, 0.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                COLLIDER.into(),
                                json!(Collider {
                                    shape: "capsule".into(),
                                    sensor: false,
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        }
    }

    #[test]
    fn watched_physics3d_catches_invalid_capsule_scale_collider_and_parent_on_exact_tick() {
        // 1. Mutating capsule scale to non-uniform X != Z on tick 3 is caught immediately.
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_capsule_scale").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Transform>(&uuid(2)).unwrap().scale = [1.0, 2.0, 1.5];
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(basic_physics3d_scene(), 1).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
            assert_eq!(
                engine.state_hash().unwrap(),
                engine.snapshot().unwrap().state_hash
            );
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("physics_geometry"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(engine.world()));

        // 2. Mutating collider shape to trimesh without TriMeshCollider on tick 3 is caught immediately.
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_collider_shape").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Collider>(&uuid(2)).unwrap().shape = "trimesh".into();
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(basic_physics3d_scene(), 2).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("physics_geometry"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(engine.world()));

        // 3. Mutating parent anchor to non-uniform scale above a RigidBody is caught immediately.
        let mut parented_scene = basic_physics3d_scene();
        parented_scene.entities.insert(
            uuid(99),
            EntityDef {
                label: "Anchor".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform::default()),
                )]),
            },
        );
        parented_scene.entities.get_mut(&uuid(2)).unwrap().parent = Some(uuid(99));
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_parent_scale").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Transform>(&uuid(99)).unwrap().scale = [1.0, 2.0, 1.0];
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(parented_scene, 3).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("physics_parent_transform"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(engine.world()));
    }

    #[test]
    fn watched_physics3d_catches_invalid_character_and_joint_mutations_on_exact_tick() {
        // 1. Character: mutating RigidBody.kind off kinematic or Transform rotation off +Y is caught.
        let mut char_scene = basic_physics3d_scene();
        char_scene.entities.insert(
            uuid(10),
            EntityDef {
                label: "Char".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [5.0, 1.0, 0.0],
                            scale: [0.8, 1.8, 0.8],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "kinematic".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "capsule".into(),
                            sensor: false,
                        }),
                    ),
                    (
                        CHARACTER_CONTROLLER.into(),
                        json!(CharacterController::default()),
                    ),
                    (
                        CHARACTER_MOTOR.into(),
                        json!(CharacterMotor {
                            desired_velocity: [2.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_char_kind").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<RigidBody>(&uuid(10)).unwrap().kind = "dynamic".into();
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(char_scene.clone(), 4).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("physics_character"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(engine.world()));

        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_char_tilt").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Transform>(&uuid(10)).unwrap().rotation =
                        glam::Quat::from_rotation_x(0.5).to_array();
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(char_scene, 5).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("physics_character"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(engine.world()));

        // 2. Joint: mutating the dynamic endpoint to fixed while joint is enabled is caught.
        let mut joint_scene = basic_physics3d_scene();
        joint_scene.entities.insert(
            uuid(20),
            EntityDef {
                label: "Joint".into(),
                parent: None,
                components: BTreeMap::from([(
                    PHYSICS_JOINT.into(),
                    json!(PhysicsJoint {
                        kind: JointKind::Fixed,
                        body_a: uuid(1),
                        body_b: uuid(2),
                        local_frame_a: JointFrame::default(),
                        local_frame_b: JointFrame::default(),
                        enabled: true,
                        contacts_enabled: false,
                        limits: None,
                        rope: None,
                        break_threshold: None,
                        motor: None,
                    }),
                )]),
            },
        );
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_joint_endpoint").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    let rb = world.get_mut::<RigidBody>(&uuid(2)).unwrap();
                    rb.kind = "fixed".into();
                    rb.velocity = [0.0; 3];
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(joint_scene, 6).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("physics_joint"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(engine.world()));
    }
}
