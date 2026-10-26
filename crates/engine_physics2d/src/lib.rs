//! Dedicated XY rigid-body physics. Authoring uses ordinary sprite-compatible
//! transforms; complete pinned Rapier2D solver state lives in a registered resource.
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
pub use kinematic_commands::{queue_kinematic_command, queue_platform_move};
pub use motion_test::test_motion;
pub use recovery_test::test_recovery;
pub use relative_motion::test_relative_motion;
pub use rotation_sweep::test_rotation_sweep;
pub use slide_test::test_slide;
mod contacts;
pub use contacts::Physics2dContactsPlugin;
mod behavior_interaction;
mod character;
mod contact_separation;
mod geometry;
mod joints;
mod joints_backend;
mod lighting;
mod navigation2d;
mod particles;
mod perception;
mod platform;
mod platform_motion;
mod platformer_navigation;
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
pub use platform::*;
pub use platformer_navigation::*;
pub use queries::{
    MAX_OVERLAP_RESULTS2D, MAX_QUERY_EXCLUSIONS2D, OverlapQuery2d, OverlapResult2d, QueryFilter2d,
    RayHit2d, RayQuery2d, ShapeCastQuery2d, ShapeHit2d, ShapeQuery2d, overlap, ray_cast,
    ray_intersects, shape_cast,
};
pub use simulation::{apply_impulse, apply_impulse_at_point, set_velocity};
pub use tiles::*;
pub use top_down::*;
pub use types::*;

use engine_core::{EngineBuilder, Plugin, SystemDescriptor};

/// Authoring schemas and cross-component ownership validation, without simulation.
pub struct Physics2dTypesPlugin;
impl Plugin for Physics2dTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let scene_validators = builder
            .model_registry()
            .capture_scene_validator_registrations();
        types::register(builder)?;
        motion_settings::register(builder)?;
        mass_properties::register(builder)?;
        material::register(builder)?;
        joints::register(builder)?;
        character::register(builder)?;
        top_down::register(builder)?;
        navigation2d::register(builder)?;
        platformer_navigation::register(builder)?;
        tiles::register(builder)?;
        platform::register(builder)?;
        lighting::register(builder)?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.physics2d.scene@1", validation::scene)?;
        // These built-in callbacks inspect geometry, sources and membership,
        // never the navigation follower's historical state payload. Certify
        // only the exact callbacks installed here, preserving earlier custom
        // callbacks as complete-scene consumers. Keep this deliberately broad
        // read set for the other registered component payloads.
        let reads = builder.model_registry().catalog()["components"]
            .as_object()
            .expect("Component catalog is an object")
            .keys()
            .filter(|name| name.as_str() != NAVIGATION_AGENT_STATE2D)
            .cloned()
            .collect();
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(
                &scene_validators,
                &reads,
                &std::collections::BTreeSet::new(),
            )?;
        Ok(())
    }
}
/// Fixed60Hz dedicated 2D solver. Install once; mutate bodies before physics2d.step.
pub struct Physics2dPlugin;
impl Plugin for Physics2dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        Physics2dTypesPlugin.build(builder)?;
        engine_core::body_controls::register_body_controls::<2>(builder)?;
        engine_core::kinematic_commands::register_kinematic_commands::<2>(builder)?;
        engine_core::kinematic_batches::register::<2>(builder)?;
        engine_core::body_influences::register_body_influences::<2>(builder)?;
        engine_core::collision_exceptions::register_collision_exceptions::<2>(builder)?;
        audio::register(builder)?;
        perception::register(builder)?;
        particles::register(builder)?;
        builder.register_resource(
            PHYSICS2D_STATE,
            state::PhysicsState::default(),
            state::validate,
        )?;
        builder.register_resource_clock_fields::<state::PhysicsState>(
            PHYSICS2D_STATE,
            engine_core::ClockFields::new(&["/links/*/top_down_motor/receipt/tick"]),
        )?;
        builder.register_resource(
            PHYSICS2D_SETTINGS,
            Physics2dSettings::default(),
            types::validate_settings,
        )?;
        let chunks = builder.catalog()["startup"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "features.chunks.initialize")
            });
        let initialize_descriptor = SystemDescriptor::new("physics2d.initialize")
            .reads(BODY_MASS_PROPERTIES)
            .reads(PHYSICS_MATERIAL)
            .reads(PHYSICS_JOINT2D)
            .writes(JOINT_STATE2D)
            .reads(COLLIDER2D)
            .reads(TILE_COLLIDER2D)
            .reads(TOP_DOWN_CONTROLLER2D)
            .writes(TOP_DOWN_MOTOR2D)
            .reads(CHARACTER_CONTROLLER2D)
            .reads(CHARACTER_PLATFORM2D)
            .writes(CHARACTER_MOTOR2D)
            .reads(PHYSICS2D_SETTINGS)
            .writes(RIGID_BODY2D)
            .writes("engine.transform3d@1")
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<2>())
            .writes(PHYSICS2D_STATE);
        builder.add_startup_system(
            if chunks {
                initialize_descriptor.after("features.chunks.initialize")
            } else {
                initialize_descriptor
            },
            simulation::initialize,
        )?;
        let mut step_descriptor = SystemDescriptor::new("physics2d.step")
            .reads(BODY_MOTION_SETTINGS)
            .reads(BODY_MASS_PROPERTIES)
            .reads(PHYSICS_MATERIAL)
            .writes(engine_core::body_controls::body_controls_name::<2>())
            .writes(engine_core::kinematic_commands::kinematic_commands_name::<2>())
            .writes(engine_core::kinematic_batches::kinematic_batches_name::<2>())
            .writes(engine_core::body_influences::body_influences_name::<2>())
            .reads(PHYSICS_JOINT2D)
            .writes(JOINT_STATE2D)
            .reads(COLLIDER2D)
            .reads(TILE_COLLIDER2D)
            .reads(TOP_DOWN_CONTROLLER2D)
            .writes(TOP_DOWN_MOTOR2D)
            .reads(CHARACTER_CONTROLLER2D)
            .reads(CHARACTER_PLATFORM2D)
            .writes(CHARACTER_MOTOR2D)
            .reads(PHYSICS2D_SETTINGS)
            .writes(RIGID_BODY2D)
            .writes("engine.transform3d@1")
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<2>())
            .writes(PHYSICS2D_STATE);
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "features.behavior")
            })
        {
            step_descriptor = step_descriptor.after("features.behavior");
        }
        // Features can be installed first. Trail samples must observe the
        // completed physical transform regardless of plugin registration order.
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "features.trails")
            })
        {
            step_descriptor = step_descriptor.before("features.trails");
        }
        if chunks {
            step_descriptor = step_descriptor.after("features.chunks");
        }
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "features.particles"))
        {
            step_descriptor = step_descriptor.before("features.particles");
        }
        // Ordinary constraints sample completed movement, in either plugin order.
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "features.transform_constraints")
            })
        {
            step_descriptor = step_descriptor.before("features.transform_constraints");
        }
        builder.add_system(step_descriptor, simulation::step)?;
        let reconcile_descriptor = SystemDescriptor::new("physics2d.reconcile")
            .reads(RIGID_BODY2D)
            .reads(COLLIDER2D)
            .reads(TILE_COLLIDER2D)
            .reads(PHYSICS_JOINT2D)
            .writes(JOINT_STATE2D)
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<2>())
            .writes(PHYSICS2D_STATE);
        builder.add_reconcile_system(
            if chunks {
                reconcile_descriptor.after("features.chunks.reconcile")
            } else {
                reconcile_descriptor
            },
            simulation::reconcile_layers,
        )?;
        builder.add_restore_validator(state::validate_restored);
        Ok(())
    }
}
