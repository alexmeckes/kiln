//! Optional, reusable 3D rigid-body plugin backed by Rapier.
//!
//! Authoring components are engine-owned. Backend state is a version-pinned,
//! lossless binary resource so checkpoints retain contacts, sleeping and solver state.
use engine_core::{
    Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, Terrain, TickContext,
    Transform,
};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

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
pub use character::{CHARACTER_CONTROLLER, CHARACTER_MOTOR, CharacterController, CharacterMotor};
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
    PARALLEL_NAV_REBUILD_THRESHOLD3D, PhysicsNavigationBudgetedPlugin,
    PhysicsNavigationPassagesPlugin, PhysicsNavigationPlugin, PhysicsNavigationSharedPlugin,
    PhysicsNavigationTargetsPlugin, cancel_navigation, cancel_navigation_passage,
    compute_routes_batch, follow_navigation_target, inspect_navigation_passage,
    inspect_navigation_passage_route, inspect_navigation_request, inspect_navigation_shared,
    inspect_navigation_target, move_navigation_to, navigation_agent_foot, navigation_planning_work,
    request_navigation_passage, retire_navigation_passage, retry_navigation_passage, steer_batch,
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
struct VerifiedShape {
    shape: SharedShape,
    expected_mass_properties: MassProperties,
    collider_shape: String,
    scale_bits: [u32; 3],
    has_mesh: bool,
    has_terrain: bool,
    has_convex: bool,
    has_compound: bool,
    mass_bits: u32,
    mass_properties: Option<BodyMassProperties3d>,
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
        mass_properties: Option<BodyMassProperties3d>,
    ) -> Self {
        Self(Some(VerifiedShape {
            shape,
            expected_mass_properties,
            collider_shape: collider_config.shape.clone(),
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
        mass_properties: Option<BodyMassProperties3d>,
        expected_mass_properties: MassProperties,
    ) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
            proof.expected_mass_properties = expected_mass_properties;
        }
    }

    fn set_mass_settings(&mut self, mass_properties: Option<BodyMassProperties3d>) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
        }
    }

    fn matches_shape(&self, shape: &SharedShape, link: &BodyLink) -> bool {
        self.0.as_ref().is_some_and(|proof| {
            std::sync::Arc::ptr_eq(&proof.shape.0, &shape.0)
                && proof.collider_shape == link.collider_config.shape
                && proof.scale_bits == link.last_transform.scale.map(f32::to_bits)
                && proof.has_mesh == link.mesh_config.is_some()
                && proof.has_terrain == link.terrain_config.is_some()
                && proof.has_convex == link.convex_config.is_some()
                && proof.has_compound == link.compound_config.is_some()
        })
    }

    fn verify(
        &self,
        collider: &rapier3d::prelude::Collider,
        link: &BodyLink,
    ) -> Option<MassProperties> {
        let proof = self.0.as_ref()?;
        if self.matches_shape(collider.shared_shape(), link)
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
struct BodyLink {
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    enabled: bool,
    generation: u64,
    body: RigidBodyHandle,
    collider: ColliderHandle,
    config: RigidBody,
    motion_settings: Option<BodyMotionSettings3d>,
    mass_properties: Option<BodyMassProperties3d>,
    physics_material: Option<PhysicsMaterial3d>,
    collider_config: Collider,
    mesh_config: Option<TriMeshCollider>,
    terrain_config: Option<engine_model::TerrainDefinition>,
    convex_config: Option<ConvexCollider>,
    compound_config: Option<CompoundCollider>,
    groups_config: Option<CollisionGroups>,
    character: bool,
    platform: bool,
    platform_policy: Option<CharacterPlatform>,
    last_transform: Transform,
    last_local: Transform,
    parent_matrix: Option<[[f32; 4]; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    motion_receipt: Option<CharacterMotionReceipt>,
    // A zero-time reactivation may retain historical motion until the next step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    motion_suspended: bool,
    #[serde(skip)]
    validated_shape: ShapeProof,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhysicsState {
    collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    #[serde(with = "world_bytes")]
    world: PhysicsWorld,
    links: BTreeMap<String, BodyLink>,
    joints: BTreeMap<String, joints_backend::JointLink>,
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
    all_links_enabled: bool,
}
impl Default for PhysicsState {
    fn default() -> Self {
        Self {
            collision_exceptions: Vec::new(),
            backend: BACKEND.into(),
            world: PhysicsWorld::default(),
            links: BTreeMap::new(),
            joints: BTreeMap::new(),
            contacts: BTreeSet::new(),
            sensors: BTreeSet::new(),
            clean_no_motion_settings: true,
            clean_no_mass_properties: true,
            clean_no_physics_material: true,
            collider_to_entity: Vec::new(),
            collider_index_valid: true,
            all_links_enabled: true,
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
            all_links_enabled: empty,
        }
    }
}
impl PhysicsState {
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
fn finite_range(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && value >= min && value <= max
}
fn validate_body(value: &RigidBody) -> Result<(), String> {
    if !["dynamic", "fixed", "kinematic"].contains(&value.kind.as_str())
        || !finite_range(value.mass, 0.001, 100_000.)
        || !finite_range(value.restitution, 0., 1.)
        || !finite_range(value.friction, 0., 10.)
        || !finite_range(value.gravity_scale, -10., 10.)
        || !value
            .velocity
            .iter()
            .all(|v| finite_range(*v, -1000., 1000.))
    {
        return Err("Rigid body requires a valid kind, positive bounded mass, finite velocity, and bounded material/gravity parameters".into());
    }
    Ok(())
}
fn validate_collider(value: &Collider) -> Result<(), String> {
    if [
        "box",
        "sphere",
        "capsule",
        "trimesh",
        "heightfield",
        "convex_hull",
        "compound",
    ]
    .contains(&value.shape.as_str())
    {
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
fn validate_state(value: &PhysicsState) -> Result<(), String> {
    collision_exceptions::validate_applied(value)?;
    if value.backend != BACKEND
        || value.links.len() > MAX_BODIES
        || value.world.bodies.len() != value.links.len()
        || value.world.colliders.len() != value.links.len()
    {
        return Err("Physics checkpoint backend or entity count mismatch".into());
    }
    let mut bodies = std::collections::HashSet::with_capacity(value.links.len());
    let mut colliders = std::collections::HashSet::with_capacity(value.links.len());
    let has_collision_exceptions = !value.collision_exceptions.is_empty();
    for (id, link) in &value.links {
        if link.motion_suspended && link.motion_receipt.is_none() {
            return Err("Suspended character history requires a receipt".into());
        }
        if let Some(receipt) = &link.motion_receipt {
            character_motion::validate_receipt(receipt)?;
            if !link.character
                || receipt.end_translation != link.last_transform.translation
                || receipt.end_rotation != link.last_transform.rotation
            {
                return Err("Character receipt endpoint differs from cached physical pose".into());
            }
        }
        if !bodies.insert(link.body.into_raw_parts())
            || !colliders.insert(link.collider.into_raw_parts())
        {
            return Err("Physics checkpoint contains duplicate body or collider handles".into());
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
                "Physics checkpoint backend pose or velocity disagrees with its cached state"
                    .into(),
            );
        }
        motion_settings::validate_backend(body, link.motion_settings.as_ref())?;
        material::validate_backend(
            collider,
            link.config.friction,
            link.config.restitution,
            link.physics_material.as_ref(),
        )?;
        let proven_mass = link.validated_shape.verify(collider, link);
        let expected_mass = match proven_mass {
            Some(mass) => mass,
            None => mass_properties::resolve(
                collider.shared_shape(),
                link.config.mass,
                link.mass_properties.as_ref(),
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
        validate_collider(&link.collider_config)?;
        if link.platform {
            if link.character {
                return Err("Checkpoint body cannot be character and platform".into());
            }
            platform::validate(
                link.platform_policy
                    .as_ref()
                    .ok_or("Missing cached platform policy")?,
                &link.config,
                &link.collider_config,
                &link.last_transform,
            )?;
            if body.angvel().to_array()
                != [0., link.platform_policy.as_ref().unwrap().yaw_speed, 0.]
            {
                return Err("Platform backend angular intent differs from cached policy".into());
            }
        }
        let shape_proven = proven_mass.is_some();
        if !shape_proven {
            geometry::validate_shape(
                &link.config,
                &link.collider_config,
                &link.last_transform,
                link.mesh_config.as_ref(),
                link.convex_config.as_ref(),
                link.compound_config.as_ref(),
                link.terrain_config.as_ref(),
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
        let expected_groups = link.groups_config.as_ref().map_or_else(
            || CollisionGroups::default().backend(),
            CollisionGroups::backend,
        );
        if body.body_type() != expected_kind
            || collider.is_sensor() != link.collider_config.sensor
            || collider.collision_groups() != expected_groups
            || (!shape_proven && !geometry::shape_matches(link, collider.shared_shape()))
        {
            return Err(
                "Physics checkpoint backend shape or authority disagrees with its cached state"
                    .into(),
            );
        }
    }
    for (a, b) in value.contacts.iter().chain(&value.sensors) {
        if a >= b || !value.links.contains_key(a) || !value.links.contains_key(b) {
            return Err("Physics checkpoint contains an invalid contact pair".into());
        }
    }
    joints_backend::validate_backend(value)?;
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
        registry.declare_builtin_scene_validator_reads(
            "engine.physics.characters@1",
            &[],
            &[(
                &[CHARACTER_CONTROLLER],
                &[
                    CHARACTER_CONTROLLER,
                    RIGID_BODY,
                    COLLIDER,
                    CHARACTER_FRAME,
                    engine_model::TRANSFORM,
                ],
            )],
            Some(&[CHARACTER_CONTROLLER]),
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
            &[(
                &[CHARACTER_MOTION],
                &[CHARACTER_MOTION, CHARACTER_CONTROLLER, CHARACTER_MOTOR],
            )],
            Some(&[CHARACTER_MOTION]),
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
        registry.declare_builtin_scene_validator_reads(
            "engine.character_platforms@2",
            &[],
            &[(
                &[CHARACTER_PLATFORM],
                &[
                    CHARACTER_PLATFORM,
                    RIGID_BODY,
                    COLLIDER,
                    engine_model::TRANSFORM,
                ],
            )],
            Some(&[CHARACTER_PLATFORM]),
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
    geometry::validate_world(world)?;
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
    for (view, body) in world.iter_views_with::<RigidBody>() {
        count += 1;
        let id = view.id();
        let link = physics
            .links
            .get(id)
            .ok_or("Physics checkpoint has an unknown entity")?;
        let transform = view.get::<Transform>().ok_or("Physics transform missing")?;
        let collider = view
            .get::<Collider>()
            .ok_or("Physics collider component missing")?;
        let parent = physical_parent_for_view(world, &view)?;
        let pose_matches = match parent {
            Some(_) => pose_near(
                &physical_world_transform(transform, parent)?,
                &link.last_transform,
            ),
            None => pose_near(transform, &link.last_transform),
        };
        if view.is_active() != link.enabled
            || view.generation() != link.generation
            || transform != &link.last_local
            || parent != link.parent_matrix
            || !pose_matches
            || (if has_motion {
                view.get::<BodyMotionSettings3d>()
            } else {
                None
            }) != link.motion_settings.as_ref()
            || (if has_mass {
                view.get::<BodyMassProperties3d>()
            } else {
                None
            }) != link.mass_properties.as_ref()
            || (if has_material {
                view.get::<PhysicsMaterial3d>()
            } else {
                None
            }) != link.physics_material.as_ref()
            || body != &link.config
            || collider != &link.collider_config
            || (if has_trimesh {
                view.get::<TriMeshCollider>()
            } else {
                None
            }) != link.mesh_config.as_ref()
            || (if has_terrain {
                view.get::<Terrain>().map(|t| &t.0)
            } else {
                None
            }) != link.terrain_config.as_ref()
            || (if has_convex {
                view.get::<ConvexCollider>()
            } else {
                None
            }) != link.convex_config.as_ref()
            || (if has_compound {
                view.get::<CompoundCollider>()
            } else {
                None
            }) != link.compound_config.as_ref()
            || (if has_groups {
                view.get::<CollisionGroups>()
            } else {
                None
            }) != link.groups_config.as_ref()
            || (has_character && view.get::<CharacterController>().is_some()) != link.character
            || (if has_platform {
                view.get::<CharacterPlatform>()
            } else {
                None
            }) != link.platform_policy.as_ref()
        {
            return Err("Physics checkpoint components disagree with backend state".into());
        }
    }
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
    physical_parent_from(world, view.parent())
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
        .filter(|link| &link.last_local == local && link.parent_matrix == parent)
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

enum ReconcileAction {
    Rebuild {
        id: String,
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
    },
    Update {
        id: String,
        transform: Transform,
        local: Transform,
        parent: Option<[[f32; 4]; 4]>,
        config: RigidBody,
        character: bool,
        platform: bool,
        platform_policy: Option<CharacterPlatform>,
    },
}

fn reconcile(world: &mut EngineWorld, intent: ReconcileIntent) -> Result<(), String> {
    motion_settings::validate_world(world)?;
    mass_properties::validate_world(world)?;
    material::validate_world(world)?;
    vehicle::validate_world(world)?;
    geometry::validate_world(world)?;
    character::validate_world(world)?;
    platform::validate_world(world)?;
    joints::validate_world(world)?;
    let (removed, actions) = {
        let physics = world
            .resource::<PhysicsState>()
            .ok_or("Physics plugin resource missing")?;
        let has_trimesh = world.has_component_type::<TriMeshCollider>();
        let has_terrain = world.has_component_type::<Terrain>();
        let has_convex = world.has_component_type::<ConvexCollider>();
        let has_compound = world.has_component_type::<CompoundCollider>();
        let has_groups = world.has_component_type::<CollisionGroups>();
        let has_character = world.has_component_type::<CharacterController>();
        let has_platform = world.has_component_type::<CharacterPlatform>();
        let mut matched_links = 0usize;
        let mut actions = Vec::new();
        for (view, config) in world.iter_views_with::<RigidBody>() {
            let id = view.id();
            let local = view
                .get::<Transform>()
                .ok_or("Rigid body missing transform")?;
            let parent = physical_parent_for_view(world, &view)?;
            let existing = physics.links.get(id);
            if existing.is_some() {
                matched_links += 1;
            }
            let transform: std::borrow::Cow<'_, Transform> = if let Some(previous) =
                existing.filter(|link| &link.last_local == local && link.parent_matrix == parent)
            {
                std::borrow::Cow::Borrowed(&previous.last_transform)
            } else if parent.is_none() {
                std::borrow::Cow::Borrowed(local)
            } else {
                std::borrow::Cow::Owned(physical_world_transform(local, parent)?)
            };
            let generation = view.generation();
            let collider = view
                .get::<Collider>()
                .ok_or("Rigid body missing collider")?;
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
                    || link.mesh_config.as_ref() != mesh
                    || link.terrain_config.as_ref() != terrain
                    || link.convex_config.as_ref() != convex
                    || link.compound_config.as_ref() != compound
                    || link.groups_config.as_ref() != groups
                    || link.character != character
                    || link.platform != platform
            });
            if rebuild {
                actions.push(ReconcileAction::Rebuild {
                    id: id.to_owned(),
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
                let needs_update = !same_transform_bits(transform.as_ref(), &link.last_transform)
                    || !same_rigid_body_bits(config, &link.config)
                    || platform_policy != link.platform_policy.as_ref()
                    || !same_transform_bits(local, &link.last_local)
                    || parent != link.parent_matrix
                    || link.validated_shape.0.is_none();
                if needs_update {
                    actions.push(ReconcileAction::Update {
                        id: id.to_owned(),
                        transform: transform.into_owned(),
                        local: local.clone(),
                        parent,
                        config: config.clone(),
                        character,
                        platform,
                        platform_policy: platform_policy.cloned(),
                    });
                }
            }
        }
        let removed: Vec<String> = if matched_links == physics.links.len() {
            Vec::new()
        } else {
            physics
                .links
                .keys()
                .filter(|id| world.get::<RigidBody>(id).is_none())
                .cloned()
                .collect()
        };
        (removed, actions)
    };
    let mut legacy_material_dirty = false;
    if !removed.is_empty() || !actions.is_empty() {
        let physics = world
            .resource_mut::<PhysicsState>()
            .ok_or("Physics plugin resource missing")?;
        for id in removed {
            if let Some(link) = physics.links.remove(&id) {
                physics.unindex_collider(link.collider);
                physics.world.remove_body(link.body);
            }
        }
        for action in actions {
            match action {
                ReconcileAction::Rebuild {
                    id,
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
                } => {
                    let terrain = terrain.map(|value| *value);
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
                        terrain.as_ref(),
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
                    physics.links.insert(
                        id,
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
                            mesh_config: mesh,
                            terrain_config: terrain,
                            convex_config: convex,
                            compound_config: compound,
                            groups_config: groups,
                            character,
                            platform,
                            platform_policy,
                            last_transform: transform,
                            last_local: local,
                            parent_matrix: parent,
                            motion_receipt: None,
                            motion_suspended: false,
                            validated_shape,
                        },
                    );
                }
                ReconcileAction::Update {
                    id,
                    transform,
                    local,
                    parent,
                    config,
                    character,
                    platform,
                    platform_policy,
                } => {
                    let link = physics.links.get_mut(&id).unwrap();
                    if config.friction != link.config.friction
                        || config.restitution != link.config.restitution
                    {
                        legacy_material_dirty = true;
                    }
                    // Rapier's mutable indexing queues a body as modified even when no
                    // setter runs. Preserve complete solver state during a no-op edit.
                    if transform != link.last_transform
                        || config.velocity != link.config.velocity
                        || platform_policy != link.platform_policy
                    {
                        let body = &mut physics.world.bodies[link.body];
                        if transform != link.last_transform {
                            if matches!(intent, ReconcileIntent::PrepareStep)
                                && config.kind == "kinematic"
                                && !character
                                && !platform
                            {
                                body.set_next_kinematic_position(pose(&transform));
                            } else {
                                // Rapier updates both current and next poses here. A
                                // zero-time edit must not leave a queued destination
                                // behind a cache that already describes the new pose.
                                body.set_position(pose(&transform), true);
                            }
                        }
                        if platform_policy != link.platform_policy {
                            body.set_angvel(
                                Vector::new(
                                    0.,
                                    platform_policy.as_ref().map_or(0., |p| p.yaw_speed),
                                    0.,
                                ),
                                true,
                            );
                        }
                        if config.velocity != link.config.velocity {
                            body.set_linvel(Vector::from_array(config.velocity), true);
                        }
                    }
                    link.config = config;
                    link.platform_policy = platform_policy;
                    link.last_transform = transform;
                    link.last_local = local;
                    link.parent_matrix = parent;
                    if link.validated_shape.0.is_none() {
                        let collider = &physics.world.colliders[link.collider];
                        let collider_shape = collider.shared_shape();
                        if geometry::shape_matches(link, collider_shape)
                            && let Ok(expected_mass) = mass_properties::resolve(
                                collider_shape,
                                link.config.mass,
                                link.mass_properties.as_ref(),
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
                }
            }
        }
    }
    motion_settings::reconcile(world)?;
    mass_properties::reconcile(world)?;
    material::reconcile(world, legacy_material_dirty)?;
    collision_exceptions::reconcile(world)?;
    if let Some(physics) = world.resource_mut::<PhysicsState>() {
        physics.ensure_collider_index();
    }
    apply_activation(world);
    joints_backend::reconcile(world)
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
    let mut events = Vec::new();
    let mut updates: Vec<(String, Option<Transform>, Option<RigidBody>)> = Vec::new();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics.ensure_collider_index();
        physics.world.gravity = Vector::from_array(gravity);
        physics.world.integration_parameters.dt = context.dt;
        joints_backend::begin_step(physics);
        kinematic_commands::step_solver(physics, &kinematics, context.dt);
        body_controls::clear_transient(physics, &forced);
        kinematic_commands::finish(physics, &mut kinematics);
        {
            let collider_index = &physics.collider_to_entity;
            let mut current_contacts: Vec<(&str, &str)> = Vec::new();
            for p in physics.world.contact_pairs() {
                if !p.has_any_active_contact() {
                    continue;
                }
                if let (Some(a), Some(b)) = (
                    collider_entity_from_index(collider_index, p.collider1),
                    collider_entity_from_index(collider_index, p.collider2),
                ) {
                    current_contacts.push(if a < b { (a, b) } else { (b, a) });
                }
            }
            diff_pair_set(
                &mut physics.contacts,
                &mut current_contacts,
                "collision.started",
                "collision.ended",
                &mut events,
            );
            current_contacts.clear();
            for (a, _, b, _, intersects) in physics.world.intersection_pairs() {
                if !intersects {
                    continue;
                }
                if let (Some(a), Some(b)) = (
                    collider_entity_from_index(collider_index, a),
                    collider_entity_from_index(collider_index, b),
                ) {
                    current_contacts.push(if a < b { (a, b) } else { (b, a) });
                }
            }
            diff_pair_set(
                &mut physics.sensors,
                &mut current_contacts,
                "sensor.entered",
                "sensor.exited",
                &mut events,
            );
        }
        for (id, link) in &mut physics.links {
            let body = &physics.world.bodies[link.body];
            let next_translation = body.translation().to_array();
            let next_rotation = body.rotation().to_array();
            let next_velocity = body.linvel().to_array();
            let pose_unchanged = same_float_bits(link.last_transform.translation, next_translation)
                && same_float_bits(link.last_transform.rotation, next_rotation);
            let transform_changed = if pose_unchanged
                && link.parent_matrix.is_none()
                && same_transform_bits(&link.last_transform, &link.last_local)
            {
                false
            } else {
                link.last_transform.translation = next_translation;
                link.last_transform.rotation = next_rotation;
                let next_local = physical_local_transform(&link.last_transform, link.parent_matrix);
                let changed = !same_transform_bits(&link.last_local, &next_local);
                link.last_local = next_local;
                changed
            };
            let body_changed = !same_float_bits(link.config.velocity, next_velocity);
            if body_changed {
                link.config.velocity = next_velocity;
            }
            if transform_changed || body_changed {
                updates.push((
                    id.clone(),
                    transform_changed.then(|| link.last_local.clone()),
                    body_changed.then(|| link.config.clone()),
                ));
            }
        }
    }
    if let Some(plan) = kinematics {
        *world
            .resource_mut::<engine_core::kinematic_batches::KinematicBatches<3>>()
            .unwrap() = plan.batches.controls;
        *world
            .resource_mut::<engine_core::kinematic_commands::KinematicCommands<3>>()
            .unwrap() = plan.controls;
    }
    for (id, transform, config) in updates {
        if let Some(transform) = transform {
            world.insert(&id, transform)?;
        }
        if let Some(config) = config {
            world.insert(&id, config)?;
        }
    }
    vehicle::complete(world)?;
    character_motion::publish(world, motion)?;
    joints_backend::complete(world)?;
    joints_backend::publish_status(world)?;
    for (kind, (a, b)) in events {
        world.emit(kind, &a, Some(&b), kind);
    }
    Ok(())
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
    current: &mut Vec<(&str, &str)>,
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, (String, String))>,
) {
    if current.is_empty() && existing.is_empty() {
        return;
    }
    current.sort_unstable();
    current.dedup();
    let mut to_add: Vec<(String, String)> = Vec::new();
    let mut to_remove: Vec<(String, String)> = Vec::new();
    {
        let mut old_iter = existing.iter().peekable();
        let mut new_iter = current.iter().peekable();
        while let (Some(&old), Some(&&new)) = (old_iter.peek(), new_iter.peek()) {
            match (old.0.as_str(), old.1.as_str()).cmp(&new) {
                std::cmp::Ordering::Equal => {
                    old_iter.next();
                    new_iter.next();
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old.clone());
                    old_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    to_add.push((new.0.to_owned(), new.1.to_owned()));
                    new_iter.next();
                }
            }
        }
        for old in old_iter {
            to_remove.push(old.clone());
        }
        for &new in new_iter {
            to_add.push((new.0.to_owned(), new.1.to_owned()));
        }
    }
    for pair in to_add {
        events.push((started_kind, pair.clone()));
        existing.insert(pair);
    }
    for pair in to_remove {
        existing.remove(&pair);
        events.push((ended_kind, pair));
    }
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
    let activity: Vec<_> = {
        let state = world.resource::<PhysicsState>().unwrap();
        state
            .links
            .iter()
            .filter_map(|(id, link)| {
                let enabled = !has_activation || world.is_entity_active(id);
                if !enabled {
                    all_enabled = false;
                }
                let differs = enabled != link.enabled
                    || state.world.bodies[link.body].is_enabled() != enabled
                    || state.world.colliders[link.collider].is_enabled() != enabled;
                differs.then(|| (id.clone(), enabled))
            })
            .collect()
    };
    if activity.is_empty() {
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.all_links_enabled = all_enabled;
        return;
    }
    let state = world.resource_mut::<PhysicsState>().unwrap();
    for (id, enabled) in activity {
        let link = state.links.get_mut(&id).unwrap();
        let changed = state.world.bodies[link.body].is_enabled() != enabled
            || state.world.colliders[link.collider].is_enabled() != enabled;
        if state.world.bodies[link.body].is_enabled() != enabled {
            state.world.bodies[link.body].set_enabled(enabled);
        }
        if state.world.colliders[link.collider].is_enabled() != enabled {
            state.world.colliders[link.collider].set_enabled(enabled);
        }
        if changed {
            // Collider activation changes solver mass participation. Complete
            // this update at zero delta too, so saves have one canonical state.
            state.world.bodies[link.body]
                .recompute_mass_properties_from_colliders(&state.world.colliders);
        }
        link.enabled = enabled;
    }
    state.all_links_enabled = all_enabled;
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;
    use engine_model::{EntityDef, Scene};
    const FLOOR: &str = "10000000-0000-4000-8000-000000000001";
    const BALL: &str = "10000000-0000-4000-8000-000000000002";
    fn scene() -> Scene {
        let entity = |label: &str, position, scale, kind: &str, shape: &str| EntityDef {
            label: label.into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: position,
                        scale,
                        ..Default::default()
                    }),
                ),
                (
                    "engine.shape@1".into(),
                    json!({"kind":shape,"color":[0.5,0.7,0.9]}),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: kind.into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: shape.into(),
                        sensor: false
                    }),
                ),
            ]),
        };
        Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000000".into(),
            label: "Physics test".into(),
            entities: BTreeMap::from([
                (
                    FLOOR.into(),
                    entity("Floor", [0., -0.5, 0.], [20., 1., 20.], "fixed", "box"),
                ),
                (
                    BALL.into(),
                    entity("Ball", [0., 5., 0.], [1., 1., 1.], "dynamic", "sphere"),
                ),
            ]),
        }
    }
    fn engine() -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene(), 17).unwrap()
    }
    #[test]
    fn parented_prefab_bodies_use_world_physics_and_restore_local_state() {
        let mut scene = scene();
        let anchor = "10000000-0000-4000-8000-000000000003";
        scene.entities.insert(
            anchor.into(),
            EntityDef {
                label: "Prefab anchor".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [3., 2., -1.],
                        rotation: glam::Quat::from_rotation_y(0.4).to_array(),
                        scale: [1.5; 3]
                    }),
                )]),
            },
        );
        scene.entities.get_mut(BALL).unwrap().parent = Some(anchor.into());
        let make = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(PhysicsPlugin).unwrap();
            builder.build(scene.clone(), 17).unwrap()
        };
        let mut run = make();
        run.advance(240, InputState::default()).unwrap();
        let pose = run.world().world_transform(BALL).unwrap();
        assert!((pose.translation[1] - 0.75).abs() < 0.04);
        assert!((pose.translation[0] - 3.).abs() < 0.01);
        assert!(run.world().get::<Transform>(BALL).unwrap().translation[1] < 0.);
        let cp = run.checkpoint().unwrap();
        let mut restored = make();
        restored
            .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
            .unwrap();
        run.advance(90, InputState::default()).unwrap();
        restored.advance(90, InputState::default()).unwrap();
        assert_eq!(
            run.snapshot().unwrap().state_hash,
            restored.snapshot().unwrap().state_hash
        );
    }
    #[test]
    fn nonuniform_physical_parent_and_nested_physics_are_rejected() {
        let mut scene = scene();
        let anchor = "10000000-0000-4000-8000-000000000003";
        scene.entities.insert(
            anchor.into(),
            EntityDef {
                label: "Anchor".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        scale: [1., 2., 1.],
                        ..Default::default()
                    }),
                )]),
            },
        );
        scene.entities.get_mut(BALL).unwrap().parent = Some(anchor.into());
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        assert!(
            Scene::from_json_with_registry(
                &serde_json::to_string(&scene).unwrap(),
                builder.model_registry()
            )
            .unwrap_err()
            .iter()
            .any(|d| d.code == "physics_parent_transform")
        );
        assert!(builder.build(scene.clone(), 17).is_err());
        scene.entities.get_mut(BALL).unwrap().parent = Some(FLOOR.into());
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        assert!(builder.build(scene, 17).is_err());
    }
    #[test]
    fn bodies_fall_collide_sleep_and_can_be_queried() {
        let mut run = engine();
        run.advance(240, InputState::default()).unwrap();
        let body = run.world().get::<Transform>(BALL).unwrap();
        assert!(
            (body.translation[1] - 0.5).abs() < 0.05,
            "{:?}",
            body.translation
        );
        assert!(
            run.world()
                .events()
                .iter()
                .any(|e| e.kind == "collision.started")
        );
        let hit = ray_cast(run.world(), [0., 10., 0.], [0., -1., 0.], 100.)
            .unwrap()
            .unwrap();
        assert_eq!(hit.entity_id, BALL);
    }
    #[test]
    fn checkpoint_retains_contact_solver_and_future_motion() {
        let mut run = engine();
        run.advance(35, InputState::default()).unwrap();
        let cp = run.checkpoint().unwrap();
        let serialized = serde_json::to_string(&cp).unwrap();
        let mut restored = engine();
        restored
            .restore(serde_json::from_str(&serialized).unwrap())
            .unwrap();
        for _ in 0..160 {
            run.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                run.world().get::<Transform>(BALL),
                restored.world().get::<Transform>(BALL)
            );
        }
        assert_eq!(
            run.snapshot().unwrap().state_hash,
            restored.snapshot().unwrap().state_hash
        );
    }
    #[test]
    fn no_op_reconciliation_preserves_solver_bytes_and_continued_motion() {
        for phase in ["initial", "active", "contact", "sleeping"] {
            let mut run = engine();
            let mut reached = phase == "initial";
            for _ in 0..600 {
                if reached {
                    break;
                }
                run.step(InputState::default()).unwrap();
                let physics = run.world().resource::<PhysicsState>().unwrap();
                let sleeping = physics.world.bodies[physics.links[BALL].body].is_sleeping();
                reached = match phase {
                    "active" => !sleeping && physics.contacts.is_empty(),
                    "contact" => !sleeping && !physics.contacts.is_empty(),
                    "sleeping" => sleeping && !physics.contacts.is_empty(),
                    _ => unreachable!(),
                };
            }
            assert!(reached, "Fixture never reached {phase} physics");
            let before = run.checkpoint().unwrap();
            let mut candidate = run.edited_candidate(|_| Ok(())).unwrap();
            assert_eq!(candidate.checkpoint().unwrap(), before, "{phase}");
            candidate = candidate.edited_candidate(|_| Ok(())).unwrap();
            assert_eq!(candidate.checkpoint().unwrap(), before, "Repeated {phase}");
            for _ in 0..60 {
                run.step(InputState::default()).unwrap();
                candidate.step(InputState::default()).unwrap();
                assert_eq!(
                    candidate.checkpoint().unwrap(),
                    run.checkpoint().unwrap(),
                    "Continued {phase} at tick {}",
                    run.tick()
                );
            }
        }
    }
    #[test]
    fn sensor_events_do_not_block_falling_bodies() {
        let mut scene = scene();
        scene
            .entities
            .get_mut(FLOOR)
            .unwrap()
            .components
            .get_mut(COLLIDER)
            .unwrap()["sensor"] = json!(true);
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let mut run = builder.build(scene, 17).unwrap();
        run.advance(120, InputState::default()).unwrap();
        assert!(run.world().get::<Transform>(BALL).unwrap().translation[1] < -2.);
        assert!(
            run.world()
                .events()
                .iter()
                .any(|e| e.kind == "sensor.entered")
        );
        assert!(
            run.world()
                .events()
                .iter()
                .any(|e| e.kind == "sensor.exited")
        );
    }
    fn resign(checkpoint: &mut engine_core::Checkpoint) {
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
    }
    #[test]
    fn signed_but_inconsistent_backend_checkpoints_are_rejected_without_mutation() {
        let mutations: [fn(&mut PhysicsState); 6] = [
            |state| {
                let duplicate = state.links[BALL].clone();
                state.links.insert(FLOOR.into(), duplicate);
            },
            |state| {
                let handle = state.links[BALL].body;
                state.world.bodies[handle].set_translation(Vector::new(8., 9., 10.), true);
            },
            |state| {
                let handle = state.links[BALL].body;
                state.world.bodies[handle].set_linvel(Vector::new(1., 2., 3.), true);
            },
            |state| {
                let handle = state.links[BALL].body;
                state.world.bodies[handle].set_angvel(Vector::new(f32::NAN, 0., 0.), true);
            },
            |state| {
                let handle = state.links[BALL].collider;
                state.world.colliders[handle].set_translation_wrt_parent(Vector::new(2., 0., 0.));
            },
            |state| {
                let handle = state.links[BALL].collider;
                state.world.colliders[handle].set_translation(Vector::new(8., 9., 10.));
            },
        ];
        for mutate in mutations {
            let mut run = engine();
            run.advance(12, InputState::default()).unwrap();
            let before = run.snapshot().unwrap();
            let mut checkpoint = run.checkpoint().unwrap();
            let mut state: PhysicsState =
                serde_json::from_value(checkpoint.resources[PHYSICS_STATE].clone()).unwrap();
            mutate(&mut state);
            checkpoint
                .resources
                .insert(PHYSICS_STATE.into(), serde_json::to_value(state).unwrap());
            resign(&mut checkpoint);
            let error = run.restore(checkpoint).unwrap_err();
            assert!(error.contains("Physics checkpoint"), "{error}");
            assert_eq!(before, run.snapshot().unwrap());
        }
    }
    #[test]
    fn dual_simulation_authority_is_rejected_in_authoring_and_runtime() {
        let mut scene = scene();
        scene.entities.get_mut(BALL).unwrap().components.insert(
            "engine.body@1".into(),
            json!({"kind":"dynamic","solid":true}),
        );
        // Authoring validates against the application's own builder registry. Since 1bd7b58
        // (arena compatibility is opt-in) the bare `Scene::validate()` default registry no
        // longer carries arena/legacy physics; that route is `engine_legacy::default_registry()`.
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let authoring = scene.validate_with_registry(builder.model_registry());
        assert!(authoring.iter().any(|error| {
            error.code == "physics_authority_conflict"
                && error.path == format!("/entities/{BALL}/components")
        }));
        // Runtime admission refuses the same scene.
        let error = builder.build(scene, 0).err().unwrap();
        assert!(error.contains("physics_authority_conflict"), "{error}");
    }
    #[test]
    fn decimal_physics_checkpoint_survives_raw_json_and_value_roundtrips_at_tick983() {
        let mut scene = scene();
        scene.entities.get_mut(FLOOR).unwrap().components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [0.1234, -0.6789, 0.2345],
                scale: [21.4321, 1.3579, 19.8765],
                ..Default::default()
            }),
        );
        scene.entities.get_mut(BALL).unwrap().components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [0.1234, 5.6789, -0.2345],
                scale: [0.7654; 3],
                ..Default::default()
            }),
        );
        scene.entities.get_mut(BALL).unwrap().components.insert(
            RIGID_BODY.into(),
            json!(RigidBody {
                mass: 1.2345,
                restitution: 0.2345,
                friction: 0.6789,
                velocity: [0.1234, 0.3456, -0.2345],
                gravity_scale: 0.9876,
                ..Default::default()
            }),
        );
        let make = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(PhysicsPlugin).unwrap();
            builder.build(scene.clone(), 17).unwrap()
        };
        let mut run = make();
        run.advance(983, InputState::default()).unwrap();
        let checkpoint = run.checkpoint().unwrap();
        let raw = serde_json::to_string(&checkpoint).unwrap();
        let raw_roundtrip: engine_core::Checkpoint = serde_json::from_str(&raw).unwrap();
        assert_eq!(checkpoint, raw_roundtrip);
        let value_roundtrip: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let value_roundtrip: engine_core::Checkpoint =
            serde_json::from_str(&serde_json::to_string(&value_roundtrip).unwrap()).unwrap();
        assert_eq!(checkpoint, value_roundtrip);
        let mut from_raw = make();
        let mut from_value = make();
        from_raw.restore(raw_roundtrip).unwrap();
        from_value.restore(value_roundtrip).unwrap();
        for _ in 0..10 {
            run.step(InputState::default()).unwrap();
            from_raw.step(InputState::default()).unwrap();
            from_value.step(InputState::default()).unwrap();
            assert_eq!(run.snapshot().unwrap(), from_raw.snapshot().unwrap());
            assert_eq!(run.snapshot().unwrap(), from_value.snapshot().unwrap());
        }
    }
    #[test]
    fn shape_proof_tracks_mass_overrides_and_legacy_material_updates_reconcile() {
        let mut run = engine();
        run.advance(2, InputState::default()).unwrap();
        {
            let state = run.world().resource::<PhysicsState>().unwrap();
            let link = &state.links[BALL];
            assert!(
                link.validated_shape
                    .verify(&state.world.colliders[link.collider], link)
                    .is_some()
            );
            assert!(link.validated_shape.clone().0.is_none());
            assert!(state.clean_no_motion_settings);
            assert!(state.clean_no_mass_properties);
            assert!(state.clean_no_physics_material);
        }
        // Editing legacy RigidBody friction/restitution without PhysicsMaterial3d
        // must still reconcile into Rapier even after clean_no_physics_material is set.
        let edited = run
            .edited_candidate(|world| {
                let mut body = world.get::<RigidBody>(BALL).unwrap().clone();
                body.friction = 0.9;
                body.restitution = 0.75;
                world.insert(BALL, body)
            })
            .unwrap();
        let mat = physics_material(edited.world(), BALL).unwrap();
        assert_eq!(mat.friction, 0.9);
        assert_eq!(mat.restitution, 0.75);

        // Attaching and removing BodyMassProperties3d keeps ShapeProof exact.
        let with_mass = edited
            .edited_candidate(|world| {
                world.insert(
                    BALL,
                    BodyMassProperties3d {
                        center_of_mass: Some([0.1, 0.0, 0.0]),
                        inertia: None,
                    },
                )
            })
            .unwrap();
        {
            let state = with_mass.world().resource::<PhysicsState>().unwrap();
            let link = &state.links[BALL];
            assert!(!state.clean_no_mass_properties);
            let verified = link
                .validated_shape
                .verify(&state.world.colliders[link.collider], link)
                .expect("shape proof updated after mass override");
            assert_eq!(verified.local_com.to_array(), [0.1, 0.0, 0.0]);
        }
        let restored_mass = with_mass
            .edited_candidate(|world| {
                world.remove_component::<BodyMassProperties3d>(BALL)?;
                Ok(())
            })
            .unwrap();
        {
            let state = restored_mass.world().resource::<PhysicsState>().unwrap();
            let link = &state.links[BALL];
            assert!(state.clean_no_mass_properties);
            let verified = link
                .validated_shape
                .verify(&state.world.colliders[link.collider], link)
                .expect("shape proof updated after removing mass override");
            assert_eq!(verified.local_com.to_array(), [0.0, 0.0, 0.0]);
        }
    }
    #[test]
    fn live_physics3d_validators_withhold_json_and_still_catch_geometry_and_parent_errors() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsTypesPlugin).unwrap();
        let present = BTreeSet::from([engine_model::TRANSFORM, RIGID_BODY, COLLIDER]);
        let withheld = builder
            .model_registry()
            .runtime_validation_components(&present);
        assert_eq!(
            withheld,
            BTreeSet::from([
                engine_model::TRANSFORM.into(),
                RIGID_BODY.into(),
                COLLIDER.into(),
            ])
        );

        let anchor_id = "10000000-0000-4000-8000-000000000099";
        let mut scene = scene();
        scene.entities.insert(
            anchor_id.into(),
            EntityDef {
                label: "Anchor".into(),
                parent: None,
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!(Transform::default()),
                )]),
            },
        );
        scene.entities.get_mut(BALL).unwrap().parent = Some(anchor_id.into());
        let engine = builder.build(scene, 0).unwrap();

        // Non-uniform capsule scale must still be rejected by engine.physics.geometry@1
        // while Transform, RigidBody, and Collider are all live-withheld.
        let err = engine
            .edited_candidate(|world| {
                world.insert(
                    BALL,
                    Collider {
                        shape: "capsule".into(),
                        sensor: false,
                    },
                )?;
                let mut t = world.get::<Transform>(BALL).unwrap().clone();
                t.scale = [1.0, 2.0, 1.5];
                world.insert(BALL, t)
            })
            .err()
            .expect("invalid capsule scale must fail live physics_geometry check");
        assert!(err.contains("physics_geometry"), "{err}");

        // Non-uniform parent scale must still be rejected by engine.physics.scene@1
        // while ancestor Transform is live-withheld.
        let err = engine
            .edited_candidate(|world| {
                world.insert(
                    anchor_id,
                    Transform {
                        scale: [2.0, 1.0, 1.0],
                        ..Default::default()
                    },
                )
            })
            .err()
            .expect("non-uniform parent scale must fail live physics_parent_transform check");
        assert!(err.contains("physics_parent_transform"), "{err}");
    }

    #[test]
    fn streaming_physics_component_hash_matches_full_snapshot_hash() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let mut engine = builder.build(scene(), 7).unwrap();
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
            assert_eq!(
                engine.state_hash().unwrap(),
                engine.snapshot().unwrap().state_hash
            );
        }
    }
}
