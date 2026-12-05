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

const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;
const SAFE_WIRE_F64: f64 = 9_007_199_254_740_991.0;

#[inline]
fn f32_wire_eligible(v: f32) -> bool {
    v.is_finite() && f64::from(v).abs() <= SAFE_WIRE_F64
}

fn rigid_body2d_runtime_eligible(body: &RigidBody2d) -> bool {
    let RigidBody2d {
        kind: _,
        mass,
        velocity,
        angular_velocity,
        gravity_scale,
        lock_rotation: _,
    } = body;
    f32_wire_eligible(*mass)
        && velocity.iter().copied().all(f32_wire_eligible)
        && f32_wire_eligible(*angular_velocity)
        && f32_wire_eligible(*gravity_scale)
}

fn convex_shape2d_wire_eligible(shape: &ConvexShape2d) -> bool {
    match shape {
        ConvexShape2d::Box { size } | ConvexShape2d::Capsule { size } => {
            size.iter().copied().all(f32_wire_eligible)
        }
        ConvexShape2d::Circle { diameter } => f32_wire_eligible(*diameter),
        ConvexShape2d::Polygon { vertices } => vertices
            .iter()
            .all(|v| v.iter().copied().all(f32_wire_eligible)),
    }
}

fn collider2d_runtime_eligible(collider: &Collider2d) -> bool {
    let Collider2d {
        shape: _,
        vertices,
        parts,
        sensor: _,
        friction,
        restitution,
        memberships: _,
        filter: _,
    } = collider;
    f32_wire_eligible(*friction)
        && f32_wire_eligible(*restitution)
        && vertices
            .iter()
            .all(|v| v.iter().copied().all(f32_wire_eligible))
        && parts.iter().all(|part| {
            let ColliderPart2d {
                shape,
                translation,
                rotation,
            } = part;
            convex_shape2d_wire_eligible(shape)
                && translation.iter().copied().all(f32_wire_eligible)
                && f32_wire_eligible(*rotation)
        })
}

fn top_down_controller2d_runtime_eligible(c: &TopDownController2d) -> bool {
    let TopDownController2d {
        max_speed,
        skin_width,
        max_slide_iterations: _,
    } = c;
    f32_wire_eligible(*max_speed) && f32_wire_eligible(*skin_width)
}

fn top_down_motor2d_runtime_eligible(m: &TopDownMotor2d) -> bool {
    let TopDownMotor2d {
        desired_velocity,
        intent_mode: _,
        receipt,
    } = m;
    desired_velocity.iter().copied().all(f32_wire_eligible)
        && receipt.as_ref().is_none_or(|r| {
            let TopDownReceipt2d {
                tick,
                intent_mode: _,
                start_position,
                end_position,
                requested_translation,
                applied_translation,
                blocked: _,
                started_overlapping: _,
                iteration_limit_reached: _,
                hits: _,
                hits_truncated: _,
            } = r;
            *tick <= SAFE_WIRE_U64
                && start_position.iter().copied().all(f32_wire_eligible)
                && end_position.iter().copied().all(f32_wire_eligible)
                && requested_translation.iter().copied().all(f32_wire_eligible)
                && applied_translation.iter().copied().all(f32_wire_eligible)
        })
}

fn navigation_agent2d_runtime_eligible(a: &NavigationAgent2d) -> bool {
    let NavigationAgent2d {
        grid: _,
        destination,
        speed,
        arrival_radius,
        enabled: _,
        excluded_cells: _,
        max_cost: _,
        blocked_timeout_ticks: _,
        replan_interval_ticks: _,
        max_replans: _,
    } = a;
    destination.is_none_or(|p| p.iter().copied().all(f32_wire_eligible))
        && f32_wire_eligible(*speed)
        && f32_wire_eligible(*arrival_radius)
}

/// Authoring schemas and cross-component ownership validation, without simulation.
pub struct Physics2dTypesPlugin;
impl Plugin for Physics2dTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        types::register(builder)?;
        builder.enable_runtime_component_validation::<RigidBody2d>(
            RIGID_BODY2D,
            rigid_body2d_runtime_eligible,
        )?;
        builder.enable_runtime_component_validation::<Collider2d>(
            COLLIDER2D,
            collider2d_runtime_eligible,
        )?;
        motion_settings::register(builder)?;
        mass_properties::register(builder)?;
        material::register(builder)?;
        joints::register(builder)?;
        character::register(builder)?;
        top_down::register(builder)?;
        builder.enable_runtime_component_validation::<TopDownController2d>(
            TOP_DOWN_CONTROLLER2D,
            top_down_controller2d_runtime_eligible,
        )?;
        builder.enable_runtime_component_validation::<TopDownMotor2d>(
            TOP_DOWN_MOTOR2D,
            top_down_motor2d_runtime_eligible,
        )?;
        navigation2d::register(builder)?;
        builder.enable_runtime_component_validation::<NavigationAgent2d>(
            NAVIGATION_AGENT2D,
            navigation_agent2d_runtime_eligible,
        )?;
        platformer_navigation::register(builder)?;
        tiles::register(builder)?;
        platform::register(builder)?;
        lighting::register(builder)?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.physics2d.scene@1", validation::scene)?;
        // Declare exact per-validator payload reads and presence triggers for every
        // built-in 2D physics scene validator (preserving the 3 core physics-helper
        // validators' existing fine-grained declarations).
        let registry = builder.model_registry_mut();
        registry.declare_builtin_scene_validator_reads(
            "engine.physics2d.joints@1",
            &[],
            &[(&[PHYSICS_JOINT2D], &[PHYSICS_JOINT2D, RIGID_BODY2D])],
            Some(&[PHYSICS_JOINT2D, JOINT_STATE2D]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.collider_shadow2d@1",
            &[],
            &[(
                &[COLLIDER_OCCLUDER2D],
                &[
                    COLLIDER_OCCLUDER2D,
                    COLLIDER2D,
                    engine_model::TRANSFORM,
                    engine_model::LIGHT2D,
                    engine_model::LIGHT2D_OCCLUDER,
                    "engine.presentation@1",
                ],
            )],
            Some(&[COLLIDER_OCCLUDER2D]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.physics2d.navigation@1",
            &[],
            &[(
                &[NAVIGATION_AGENT2D],
                &[
                    NAVIGATION_AGENT2D,
                    engine_features::GRID_MAP,
                    TOP_DOWN_CONTROLLER2D,
                ],
            )],
            Some(&[NAVIGATION_AGENT2D]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.navigation_obstacle2d.scene@1",
            &[],
            &[(
                &[NAVIGATION_OBSTACLE2D],
                &[NAVIGATION_OBSTACLE2D, engine_model::TRANSFORM],
            )],
            Some(&[NAVIGATION_OBSTACLE2D]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.platformer2d.scene@1",
            &[],
            &[(
                &[PLATFORMER_GRAPH2D, PLATFORMER_AGENT2D],
                &[
                    PLATFORMER_GRAPH2D,
                    PLATFORMER_AGENT2D,
                    CHARACTER_CONTROLLER2D,
                    CHARACTER_MOTOR2D,
                    CHARACTER_PLATFORM2D,
                    TILE_COLLIDER2D,
                    RIGID_BODY2D,
                    COLLIDER2D,
                    engine_model::TRANSFORM,
                ],
            )],
            Some(&[PLATFORMER_GRAPH2D, PLATFORMER_AGENT2D]),
        )?;
        registry.declare_builtin_scene_validator_reads(
            "engine.physics2d.scene@1",
            &[],
            &[
                (&[TILE_COLLIDER2D], &[TILE_COLLIDER2D]),
                (
                    &[RIGID_BODY2D],
                    &[
                        "engine.animation@1",
                        engine_model::TRANSFORM,
                        COLLIDER2D,
                        RIGID_BODY2D,
                        TILE_COLLIDER2D,
                        TOP_DOWN_CONTROLLER2D,
                        TOP_DOWN_MOTOR2D,
                        CHARACTER_PLATFORM2D,
                        CHARACTER_CONTROLLER2D,
                    ],
                ),
            ],
            Some(&[
                RIGID_BODY2D,
                COLLIDER2D,
                TILE_COLLIDER2D,
                CHARACTER_CONTROLLER2D,
                CHARACTER_MOTOR2D,
                CHARACTER_PLATFORM2D,
                TOP_DOWN_CONTROLLER2D,
                TOP_DOWN_MOTOR2D,
                "engine.rigid_body@1",
                engine_model::BODY,
            ]),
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
