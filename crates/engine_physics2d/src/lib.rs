//! Dedicated XY rigid-body physics. Authoring uses ordinary sprite-compatible
//! transforms; complete pinned Rapier2D solver state lives in a registered resource.
#![forbid(unsafe_code)]
#[cfg(test)]
extern crate self as engine_physics2d;
mod audio;
mod material;
pub use material::{PHYSICS_MATERIAL, PhysicsMaterial2d, physics_material};
mod mass_properties;
pub use mass_properties::{BODY_MASS_PROPERTIES, BodyMassProperties2d, body_mass_properties};
mod motion_settings;
pub use motion_settings::{BODY_MOTION_SETTINGS, BodyMotionSettings2d};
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
pub use contacts::Physics2dContactsPlugin;
mod behavior_interaction;
mod character;
mod checked_encoders;
mod contact_separation;
mod geometry;
mod joints;
mod joints_backend;
mod lighting;
mod link_map;
mod live_guards;
mod navigation2d;
pub mod parallel;
mod particles;
mod perception;
mod platform;
mod platform_motion;
mod platformer_navigation;
mod plugin;
mod queries;
mod simulation;
mod state;
mod tiles;
mod top_down;
mod types;
mod validation;

pub use behavior_interaction::{
    PHYSICS2D_INTERACTION_FRAME, Physics2dBehaviorPlugin, Physics2dBehaviorTypesPlugin,
    Physics2dInteractionFrame, inspect_physics2d_interactions, register_physics2d_behaviors,
};
pub use character::*;
pub use joints::*;
pub use lighting::*;
pub use navigation2d::*;
pub use perception::{PARALLEL_PERCEPTION_THRESHOLD2D, perception_blocked_batch};
pub use platform::*;
pub use platformer_navigation::*;
pub use plugin::{Physics2dPlugin, Physics2dTypesPlugin};
pub use queries::{
    MAX_OVERLAP_RESULTS2D, MAX_QUERY_EXCLUSIONS2D, OverlapQuery2d, OverlapResult2d,
    PARALLEL_QUERY_THRESHOLD2D, QueryFilter2d, QueryScene2d, RayHit2d, RayQuery2d,
    ShapeCastQuery2d, ShapeHit2d, ShapeQuery2d, overlap, overlap_batch, ray_cast, ray_cast_batch,
    ray_intersects, ray_intersects_batch, shape_cast, shape_cast_batch,
};
pub use simulation::{apply_impulse, apply_impulse_at_point, set_velocity};
pub use tiles::*;
pub use top_down::*;
pub use types::*;

#[cfg(test)]
#[path = "lib_tests.rs"]
mod checked_encoder_tests;
