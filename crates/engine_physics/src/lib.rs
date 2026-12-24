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
pub use kinematic_commands::{
    queue_kinematic_command, queue_platform_move, queue_platform_move_with,
};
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
mod character_ride;
pub use character_frame::{CHARACTER_FRAME, CharacterFrame};
pub use character_push::{
    CHARACTER_PUSH, CHARACTER_PUSH_STATE, CharacterPush, CharacterPushHit, CharacterPushSample,
    CharacterPushState,
};
pub use character_ride::{CHARACTER_RIDE, CharacterRide, RideAttachment, character_foot_offset};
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
mod live_guards;
mod navigation;
pub mod parallel;
mod particles;
mod perception;
mod plugin;
mod queries;
mod reconcile;
mod root_motion;
mod simulation;
mod state;
mod types;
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
pub use plugin::{PhysicsPlugin, PhysicsTypesPlugin};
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
pub use simulation::ray_cast;
pub use types::{
    COLLIDER, Collider, PHYSICS_SETTINGS, PHYSICS_STATE, PhysicsSettings, RIGID_BODY, RayHit,
    RigidBody,
};

pub use reconcile::{body_angular_velocity, sync_patched_physics};
pub(crate) use reconcile::{
    observed_physical_transform, physical_local_transform, physical_parent,
    physical_parent_for_view, physical_world_transform, pose, pose_near, validate_parent_matrix,
};
#[cfg(test)]
pub(crate) use simulation::{
    MAX_SCRATCH_CAP_3D, SIMULATION_SCRATCH_3D, simulation_scratch_3d_capacities,
};
pub(crate) use simulation::{
    cap_vec_3d, same_float_bits, same_rigid_body_bits, same_transform_bits,
};
pub(crate) use state::{BodyLink, PhysicsState, ShapeProof, sync_physics_handles};
pub(crate) use types::{
    BACKEND, MAX_BODIES, ShapeKind, finite_range, json_exceeds_limit, validate_body,
    validate_collider,
};

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "watched_tests.rs"]
mod watched_scene_validator_physics3d_tests;
