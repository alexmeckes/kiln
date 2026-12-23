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
mod link_map;
mod navigation2d;
pub mod parallel;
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
pub use perception::{PARALLEL_PERCEPTION_THRESHOLD2D, perception_blocked_batch};
pub use platform::*;
pub use platformer_navigation::*;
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

fn character_controller2d_runtime_eligible(c: &CharacterController2d) -> bool {
    let CharacterController2d {
        max_speed,
        jump_speed,
        gravity,
        max_fall_speed,
        max_slope_angle,
        step_height,
        ground_snap,
        skin_width,
    } = c;
    f32_wire_eligible(*max_speed)
        && f32_wire_eligible(*jump_speed)
        && f32_wire_eligible(*gravity)
        && f32_wire_eligible(*max_fall_speed)
        && f32_wire_eligible(*max_slope_angle)
        && f32_wire_eligible(*step_height)
        && f32_wire_eligible(*ground_snap)
        && f32_wire_eligible(*skin_width)
}

fn character_motor2d_runtime_eligible(m: &CharacterMotor2d) -> bool {
    let CharacterMotor2d {
        desired_velocity,
        jump: _,
        drop_through: _,
        vertical_velocity,
        grounded: _,
        ground_normal,
        applied_velocity,
        support: _,
        support_tile: _,
        ignored_tile: _,
        ignored_platform: _,
        blocked_platform: _,
        pushed_by: _,
        requested_carry,
        applied_carry,
        carry_blocked: _,
    } = m;
    f32_wire_eligible(*desired_velocity)
        && f32_wire_eligible(*vertical_velocity)
        && ground_normal.iter().copied().all(f32_wire_eligible)
        && applied_velocity.iter().copied().all(f32_wire_eligible)
        && requested_carry.iter().copied().all(f32_wire_eligible)
        && applied_carry.iter().copied().all(f32_wire_eligible)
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
        builder.set_component_encode_checked::<RigidBody2d>(RIGID_BODY2D)?;
        builder.enable_runtime_component_hash::<RigidBody2d>(RIGID_BODY2D)?;
        builder.enable_runtime_component_validation::<Collider2d>(
            COLLIDER2D,
            collider2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<Collider2d>(COLLIDER2D)?;
        builder.enable_runtime_component_hash::<Collider2d>(COLLIDER2D)?;
        motion_settings::register(builder)?;
        mass_properties::register(builder)?;
        material::register(builder)?;
        joints::register(builder)?;
        character::register(builder)?;
        builder.enable_runtime_component_validation::<CharacterController2d>(
            CHARACTER_CONTROLLER2D,
            character_controller2d_runtime_eligible,
        )?;
        builder.enable_runtime_component_hash::<CharacterController2d>(CHARACTER_CONTROLLER2D)?;
        builder.enable_runtime_component_validation::<CharacterMotor2d>(
            CHARACTER_MOTOR2D,
            character_motor2d_runtime_eligible,
        )?;
        builder.enable_runtime_component_hash::<CharacterMotor2d>(CHARACTER_MOTOR2D)?;
        top_down::register(builder)?;
        builder.enable_runtime_component_validation::<TopDownController2d>(
            TOP_DOWN_CONTROLLER2D,
            top_down_controller2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<TopDownController2d>(TOP_DOWN_CONTROLLER2D)?;
        builder.enable_runtime_component_hash::<TopDownController2d>(TOP_DOWN_CONTROLLER2D)?;
        builder.enable_runtime_component_validation::<TopDownMotor2d>(
            TOP_DOWN_MOTOR2D,
            top_down_motor2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<TopDownMotor2d>(TOP_DOWN_MOTOR2D)?;
        builder.enable_runtime_component_hash::<TopDownMotor2d>(TOP_DOWN_MOTOR2D)?;
        navigation2d::register(builder)?;
        builder.enable_runtime_component_validation::<NavigationAgent2d>(
            NAVIGATION_AGENT2D,
            navigation_agent2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<NavigationAgent2d>(NAVIGATION_AGENT2D)?;
        builder.enable_runtime_component_hash::<NavigationAgent2d>(NAVIGATION_AGENT2D)?;
        builder.set_component_encode_checked::<NavigationAgentState2d>(NAVIGATION_AGENT_STATE2D)?;
        builder
            .enable_runtime_component_hash::<NavigationAgentState2d>(NAVIGATION_AGENT_STATE2D)?;
        platformer_navigation::register(builder)?;
        tiles::register(builder)?;
        platform::register(builder)?;
        lighting::register(builder)?;
        builder
            .model_registry_mut()
            .register_context_scene_validator(
                "engine.physics2d.scene@1",
                validation::validate_scene,
            )?;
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
        // `engine.physics2d.navigation@1` borrows withheld live `NavigationAgent2d` and
        // `TopDownController2d` via `ValidationContext::runtime_component`.
        registry.declare_builtin_scene_validator_reads(
            "engine.physics2d.navigation@1",
            &[],
            &[(&[NAVIGATION_AGENT2D], &[engine_features::GRID_MAP])],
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
        // `engine.physics2d.scene@1` borrows withheld live `Transform`, `Collider2d`,
        // `RigidBody2d`, `CharacterController2d`, `TopDownController2d`, and `TopDownMotor2d`
        // via `ValidationContext::runtime_component`; only remaining non-live payloads
        // are declared when present.
        registry.declare_builtin_scene_validator_reads(
            "engine.physics2d.scene@1",
            &[],
            &[
                (&[TILE_COLLIDER2D], &[TILE_COLLIDER2D]),
                (&["engine.animation@1"], &["engine.animation@1"]),
                (&[CHARACTER_PLATFORM2D], &[CHARACTER_PLATFORM2D]),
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
        registry.declare_builtin_scene_validator_borrow::<CharacterController2d>(
            "engine.physics2d.scene@1",
            CHARACTER_CONTROLLER2D,
        )?;
        // Declare exact steady-state dirty-scoped watch dependencies for every built-in
        // 2D physics scene validator so unchanged ticks stay in O(dirty) Mode 1.
        registry.declare_builtin_scene_validator_watch(
            "engine.physics2d.joints@1",
            &[],
            &[(&[PHYSICS_JOINT2D], &[PHYSICS_JOINT2D, RIGID_BODY2D])],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.collider_shadow2d@1",
            &[
                COLLIDER_OCCLUDER2D,
                COLLIDER2D,
                engine_model::TRANSFORM,
                engine_model::LIGHT2D,
                engine_model::LIGHT2D_OCCLUDER,
                "engine.presentation@1",
            ],
            &[],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics2d.navigation@1",
            &[
                NAVIGATION_AGENT2D,
                engine_features::GRID_MAP,
                TOP_DOWN_CONTROLLER2D,
            ],
            &[],
            false,
            false,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.navigation_obstacle2d.scene@1",
            &[NAVIGATION_OBSTACLE2D, engine_model::TRANSFORM],
            &[],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.platformer2d.scene@1",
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
            &[],
            true,
            true,
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.physics2d.scene@1",
            &[RIGID_BODY2D, COLLIDER2D, engine_model::TRANSFORM],
            &[
                (&[TILE_COLLIDER2D], &[TILE_COLLIDER2D]),
                (&["engine.animation@1"], &["engine.animation@1"]),
                (&[CHARACTER_PLATFORM2D], &[CHARACTER_PLATFORM2D]),
                (&[CHARACTER_CONTROLLER2D], &[CHARACTER_CONTROLLER2D]),
                (&[TOP_DOWN_CONTROLLER2D], &[TOP_DOWN_CONTROLLER2D]),
                (&[TOP_DOWN_MOTOR2D], &[TOP_DOWN_MOTOR2D]),
            ],
            true,
            true,
        )?;
        // Register O(dirty) live guard for `engine.physics2d.scene@1` so pure 2D body
        // and character motion validates dirty entities directly in Mode 1 while catching
        // every non-Z rotation, scale/shape, or body/controller violation immediately.
        builder.register_scene_validator_live_guard(
            "engine.physics2d.scene@1",
            &[
                RIGID_BODY2D,
                COLLIDER2D,
                engine_model::TRANSFORM,
                CHARACTER_CONTROLLER2D,
                TOP_DOWN_CONTROLLER2D,
                TOP_DOWN_MOTOR2D,
                CHARACTER_PLATFORM2D,
            ],
            |world, handle| {
                let Some(view) = world.entity_view_by_handle(handle) else {
                    return false;
                };
                if view.parent().is_some() || world.has_children_by_handle(handle) {
                    return false;
                }
                let Some(body) = view.get::<RigidBody2d>() else {
                    return true;
                };
                if view.get::<TileCollider2d>().is_some() {
                    return false;
                }
                let (Some(local), Some(collider)) = (
                    view.get::<engine_core::Transform>(),
                    view.get::<Collider2d>(),
                ) else {
                    return false;
                };
                if geometry::validate_transform(local).is_err()
                    || geometry::validate_shape(collider, local).is_err()
                {
                    return false;
                }
                if let Some(config) = view.get::<TopDownController2d>() {
                    if top_down::validate_geometry(config, body, collider, local).is_err() {
                        return false;
                    }
                    if view.get::<NavigationAgent2d>().is_some()
                        && engine_features::validate_navigation_profile2d(
                            &engine_features::NavigationProfile2d {
                                radius: local.scale[0] * 0.5,
                                skin_width: config.skin_width,
                            },
                        )
                        .is_err()
                    {
                        return false;
                    }
                }
                if let Some(policy) = view.get::<CharacterPlatform2d>()
                    && platform::validate_motion(policy, body, collider, local).is_err()
                {
                    return false;
                }
                if let Some(config) = view.get::<CharacterController2d>()
                    && character::validate_geometry(config, body, collider, local).is_err()
                {
                    return false;
                }
                true
            },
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
        if builder.has_tick_system("features.behavior") {
            step_descriptor = step_descriptor.after("features.behavior");
        }
        // Features can be installed first. Trail samples must observe the
        // completed physical transform regardless of plugin registration order.
        if builder.has_tick_system("features.trails") {
            step_descriptor = step_descriptor.before("features.trails");
        }
        if chunks {
            step_descriptor = step_descriptor.after("features.chunks");
        }
        if builder.has_tick_system("features.particles") {
            step_descriptor = step_descriptor.before("features.particles");
        }
        // Ordinary constraints sample completed movement, in either plugin order.
        if builder.has_tick_system("features.transform_constraints") {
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

#[inline]
fn encode_vec2_checked(v: [f32; 2], name: &str) -> Result<serde_json::Value, String> {
    Ok(serde_json::Value::Array(vec![
        engine_core::f32_to_json_checked(v[0], name)?,
        engine_core::f32_to_json_checked(v[1], name)?,
    ]))
}

#[inline]
fn encode_grid_cell(cell: [u16; 2]) -> serde_json::Value {
    serde_json::Value::Array(vec![
        serde_json::Value::Number(cell[0].into()),
        serde_json::Value::Number(cell[1].into()),
    ])
}

fn encode_rigid_body2d_checked(
    body: &RigidBody2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let RigidBody2d {
        kind,
        mass,
        velocity,
        angular_velocity,
        gravity_scale,
        lock_rotation,
    } = body;
    let mut map = serde_json::Map::new();
    map.insert(
        "kind".into(),
        serde_json::Value::String(
            match kind {
                BodyKind2d::Dynamic => "dynamic",
                BodyKind2d::Fixed => "fixed",
                BodyKind2d::Kinematic => "kinematic",
            }
            .into(),
        ),
    );
    map.insert(
        "mass".into(),
        engine_core::f32_to_json_checked(*mass, name)?,
    );
    map.insert("velocity".into(), encode_vec2_checked(*velocity, name)?);
    map.insert(
        "angular_velocity".into(),
        engine_core::f32_to_json_checked(*angular_velocity, name)?,
    );
    map.insert(
        "gravity_scale".into(),
        engine_core::f32_to_json_checked(*gravity_scale, name)?,
    );
    map.insert(
        "lock_rotation".into(),
        serde_json::Value::Bool(*lock_rotation),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_convex_shape2d_checked(
    shape: &ConvexShape2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let mut map = serde_json::Map::new();
    match shape {
        ConvexShape2d::Box { size } => {
            map.insert("kind".into(), serde_json::Value::String("box".into()));
            map.insert("size".into(), encode_vec2_checked(*size, name)?);
        }
        ConvexShape2d::Circle { diameter } => {
            map.insert("kind".into(), serde_json::Value::String("circle".into()));
            map.insert(
                "diameter".into(),
                engine_core::f32_to_json_checked(*diameter, name)?,
            );
        }
        ConvexShape2d::Capsule { size } => {
            map.insert("kind".into(), serde_json::Value::String("capsule".into()));
            map.insert("size".into(), encode_vec2_checked(*size, name)?);
        }
        ConvexShape2d::Polygon { vertices } => {
            map.insert("kind".into(), serde_json::Value::String("polygon".into()));
            let mut verts = Vec::with_capacity(vertices.len());
            for &v in vertices {
                verts.push(encode_vec2_checked(v, name)?);
            }
            map.insert("vertices".into(), serde_json::Value::Array(verts));
        }
    }
    Ok(serde_json::Value::Object(map))
}

fn encode_collider2d_checked(
    collider: &Collider2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let Collider2d {
        shape,
        vertices,
        parts,
        sensor,
        friction,
        restitution,
        memberships,
        filter,
    } = collider;
    let mut map = serde_json::Map::new();
    map.insert(
        "shape".into(),
        serde_json::Value::String(
            match shape {
                ColliderShape2d::Box => "box",
                ColliderShape2d::Circle => "circle",
                ColliderShape2d::Capsule => "capsule",
                ColliderShape2d::Polygon => "polygon",
                ColliderShape2d::Compound => "compound",
            }
            .into(),
        ),
    );
    if !vertices.is_empty() {
        let mut verts = Vec::with_capacity(vertices.len());
        for &v in vertices {
            verts.push(encode_vec2_checked(v, name)?);
        }
        map.insert("vertices".into(), serde_json::Value::Array(verts));
    }
    if !parts.is_empty() {
        let mut encoded_parts = Vec::with_capacity(parts.len());
        for part in parts {
            let ColliderPart2d {
                shape,
                translation,
                rotation,
            } = part;
            let mut part_map = serde_json::Map::new();
            part_map.insert("shape".into(), encode_convex_shape2d_checked(shape, name)?);
            part_map.insert(
                "translation".into(),
                encode_vec2_checked(*translation, name)?,
            );
            part_map.insert(
                "rotation".into(),
                engine_core::f32_to_json_checked(*rotation, name)?,
            );
            encoded_parts.push(serde_json::Value::Object(part_map));
        }
        map.insert("parts".into(), serde_json::Value::Array(encoded_parts));
    }
    map.insert("sensor".into(), serde_json::Value::Bool(*sensor));
    map.insert(
        "friction".into(),
        engine_core::f32_to_json_checked(*friction, name)?,
    );
    map.insert(
        "restitution".into(),
        engine_core::f32_to_json_checked(*restitution, name)?,
    );
    map.insert(
        "memberships".into(),
        serde_json::Value::Number((*memberships).into()),
    );
    map.insert("filter".into(), serde_json::Value::Number((*filter).into()));
    Ok(serde_json::Value::Object(map))
}

fn encode_top_down_controller2d_checked(
    controller: &TopDownController2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let TopDownController2d {
        max_speed,
        skin_width,
        max_slide_iterations,
    } = controller;
    let mut map = serde_json::Map::new();
    map.insert(
        "max_speed".into(),
        engine_core::f32_to_json_checked(*max_speed, name)?,
    );
    map.insert(
        "skin_width".into(),
        engine_core::f32_to_json_checked(*skin_width, name)?,
    );
    map.insert(
        "max_slide_iterations".into(),
        serde_json::Value::Number((*max_slide_iterations).into()),
    );
    Ok(serde_json::Value::Object(map))
}

#[inline]
fn intent_mode_str(mode: TopDownIntentMode2d) -> &'static str {
    match mode {
        TopDownIntentMode2d::Held => "held",
        TopDownIntentMode2d::Once => "once",
    }
}

fn encode_top_down_receipt2d_checked(
    receipt: &TopDownReceipt2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let TopDownReceipt2d {
        tick,
        intent_mode,
        start_position,
        end_position,
        requested_translation,
        applied_translation,
        blocked,
        started_overlapping,
        iteration_limit_reached,
        hits,
        hits_truncated,
    } = receipt;
    let mut map = serde_json::Map::new();
    map.insert(
        "tick".into(),
        engine_core::u64_to_json_checked(*tick, name)?,
    );
    map.insert(
        "intent_mode".into(),
        serde_json::Value::String(intent_mode_str(*intent_mode).into()),
    );
    map.insert(
        "start_position".into(),
        encode_vec2_checked(*start_position, name)?,
    );
    map.insert(
        "end_position".into(),
        encode_vec2_checked(*end_position, name)?,
    );
    map.insert(
        "requested_translation".into(),
        encode_vec2_checked(*requested_translation, name)?,
    );
    map.insert(
        "applied_translation".into(),
        encode_vec2_checked(*applied_translation, name)?,
    );
    map.insert("blocked".into(), serde_json::Value::Bool(*blocked));
    map.insert(
        "started_overlapping".into(),
        serde_json::Value::Bool(*started_overlapping),
    );
    map.insert(
        "iteration_limit_reached".into(),
        serde_json::Value::Bool(*iteration_limit_reached),
    );
    map.insert(
        "hits".into(),
        serde_json::Value::Array(
            hits.iter()
                .map(|id| serde_json::Value::String(id.clone()))
                .collect(),
        ),
    );
    map.insert(
        "hits_truncated".into(),
        serde_json::Value::Bool(*hits_truncated),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_top_down_motor2d_checked(
    motor: &TopDownMotor2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let TopDownMotor2d {
        desired_velocity,
        intent_mode,
        receipt,
    } = motor;
    let mut map = serde_json::Map::new();
    map.insert(
        "desired_velocity".into(),
        encode_vec2_checked(*desired_velocity, name)?,
    );
    map.insert(
        "intent_mode".into(),
        serde_json::Value::String(intent_mode_str(*intent_mode).into()),
    );
    map.insert(
        "receipt".into(),
        match receipt {
            Some(r) => encode_top_down_receipt2d_checked(r, name)?,
            None => serde_json::Value::Null,
        },
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_agent2d_checked(
    agent: &NavigationAgent2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationAgent2d {
        grid,
        destination,
        speed,
        arrival_radius,
        enabled,
        excluded_cells,
        max_cost,
        blocked_timeout_ticks,
        replan_interval_ticks,
        max_replans,
    } = agent;
    let mut map = serde_json::Map::new();
    map.insert("grid".into(), serde_json::Value::String(grid.clone()));
    map.insert(
        "destination".into(),
        match destination {
            Some(pos) => encode_vec2_checked(*pos, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "speed".into(),
        engine_core::f32_to_json_checked(*speed, name)?,
    );
    map.insert(
        "arrival_radius".into(),
        engine_core::f32_to_json_checked(*arrival_radius, name)?,
    );
    map.insert("enabled".into(), serde_json::Value::Bool(*enabled));
    map.insert(
        "excluded_cells".into(),
        serde_json::Value::Array(
            excluded_cells
                .iter()
                .copied()
                .map(encode_grid_cell)
                .collect(),
        ),
    );
    map.insert(
        "max_cost".into(),
        serde_json::Value::Number((*max_cost).into()),
    );
    map.insert(
        "blocked_timeout_ticks".into(),
        serde_json::Value::Number((*blocked_timeout_ticks).into()),
    );
    map.insert(
        "replan_interval_ticks".into(),
        serde_json::Value::Number((*replan_interval_ticks).into()),
    );
    map.insert(
        "max_replans".into(),
        serde_json::Value::Number((*max_replans).into()),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_profile2d_checked(
    profile: &engine_features::NavigationProfile2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let engine_features::NavigationProfile2d { radius, skin_width } = profile;
    let mut map = serde_json::Map::new();
    map.insert(
        "radius".into(),
        engine_core::f32_to_json_checked(*radius, name)?,
    );
    map.insert(
        "skin_width".into(),
        engine_core::f32_to_json_checked(*skin_width, name)?,
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_route_result2d_checked(
    result: &engine_features::NavigationRouteResult2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let engine_features::NavigationRouteResult2d {
        source_hash,
        preparation_hash,
        query,
        status,
        reason,
        route,
    } = result;
    let engine_features::NavigationQuery2d {
        start,
        goal,
        profile,
        excluded_cells,
        max_cost,
    } = query;
    let mut query_map = serde_json::Map::new();
    query_map.insert("start".into(), encode_vec2_checked(*start, name)?);
    query_map.insert("goal".into(), encode_vec2_checked(*goal, name)?);
    query_map.insert(
        "profile".into(),
        encode_navigation_profile2d_checked(profile, name)?,
    );
    query_map.insert(
        "excluded_cells".into(),
        serde_json::Value::Array(
            excluded_cells
                .iter()
                .copied()
                .map(encode_grid_cell)
                .collect(),
        ),
    );
    query_map.insert(
        "max_cost".into(),
        serde_json::Value::Number((*max_cost).into()),
    );

    let mut map = serde_json::Map::new();
    map.insert(
        "source_hash".into(),
        serde_json::Value::String(source_hash.clone()),
    );
    map.insert(
        "preparation_hash".into(),
        serde_json::Value::String(preparation_hash.clone()),
    );
    map.insert("query".into(), serde_json::Value::Object(query_map));
    map.insert(
        "status".into(),
        serde_json::Value::String(
            match status {
                engine_features::NavigationRouteStatus2d::Found => "found",
                engine_features::NavigationRouteStatus2d::StartBlocked => "start_blocked",
                engine_features::NavigationRouteStatus2d::GoalBlocked => "goal_blocked",
                engine_features::NavigationRouteStatus2d::Unreachable => "unreachable",
                engine_features::NavigationRouteStatus2d::RouteLimit => "route_limit",
            }
            .into(),
        ),
    );
    map.insert("reason".into(), serde_json::Value::String(reason.clone()));
    map.insert(
        "route".into(),
        match route {
            Some(engine_features::NavigationRoute2d {
                cells,
                waypoints,
                cost,
            }) => {
                let mut route_map = serde_json::Map::new();
                route_map.insert(
                    "cells".into(),
                    serde_json::Value::Array(cells.iter().copied().map(encode_grid_cell).collect()),
                );
                let mut wps = Vec::with_capacity(waypoints.len());
                for &wp in waypoints {
                    wps.push(encode_vec2_checked(wp, name)?);
                }
                route_map.insert("waypoints".into(), serde_json::Value::Array(wps));
                route_map.insert("cost".into(), serde_json::Value::Number((*cost).into()));
                serde_json::Value::Object(route_map)
            }
            None => serde_json::Value::Null,
        },
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_crowd_sample2d_checked(
    crowd: &NavigationCrowdSample2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationCrowdSample2d {
        owner,
        policy:
            NavigationCrowd2d {
                neighbor_distance,
                horizon_ticks,
                priority,
            },
        neighbors,
        clear,
    } = crowd;
    let mut policy_map = serde_json::Map::new();
    policy_map.insert(
        "neighbor_distance".into(),
        engine_core::f32_to_json_checked(*neighbor_distance, name)?,
    );
    policy_map.insert(
        "horizon_ticks".into(),
        serde_json::Value::Number((*horizon_ticks).into()),
    );
    policy_map.insert(
        "priority".into(),
        serde_json::Value::Number((*priority).into()),
    );
    let mut encoded_neighbors = Vec::with_capacity(neighbors.len());
    for neighbor in neighbors {
        let NavigationNeighbor2d {
            entity,
            position,
            velocity,
            radius,
            priority,
        } = neighbor;
        let mut nmap = serde_json::Map::new();
        nmap.insert("entity".into(), serde_json::Value::String(entity.clone()));
        nmap.insert("position".into(), encode_vec2_checked(*position, name)?);
        nmap.insert("velocity".into(), encode_vec2_checked(*velocity, name)?);
        nmap.insert(
            "radius".into(),
            engine_core::f32_to_json_checked(*radius, name)?,
        );
        nmap.insert(
            "priority".into(),
            serde_json::Value::Number((*priority).into()),
        );
        encoded_neighbors.push(serde_json::Value::Object(nmap));
    }
    let mut map = serde_json::Map::new();
    map.insert("owner".into(), serde_json::Value::String(owner.clone()));
    map.insert("policy".into(), serde_json::Value::Object(policy_map));
    map.insert(
        "neighbors".into(),
        serde_json::Value::Array(encoded_neighbors),
    );
    map.insert(
        "clear".into(),
        serde_json::Value::Array(clear.iter().copied().map(serde_json::Value::Bool).collect()),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_sample2d_checked(
    sample: &NavigationSample2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationSample2d {
        tick,
        request_revision,
        source_hash,
        preparation_hash,
        settings,
        profile,
        controller,
        start,
        target,
        velocity,
        requested_translation,
        crowd,
    } = sample;
    let mut map = serde_json::Map::new();
    map.insert(
        "tick".into(),
        engine_core::u64_to_json_checked(*tick, name)?,
    );
    map.insert(
        "request_revision".into(),
        engine_core::u64_to_json_checked(*request_revision, name)?,
    );
    map.insert(
        "source_hash".into(),
        serde_json::Value::String(source_hash.clone()),
    );
    map.insert(
        "preparation_hash".into(),
        serde_json::Value::String(preparation_hash.clone()),
    );
    map.insert(
        "settings".into(),
        encode_navigation_agent2d_checked(settings, name)?,
    );
    map.insert(
        "profile".into(),
        encode_navigation_profile2d_checked(profile, name)?,
    );
    map.insert(
        "controller".into(),
        encode_top_down_controller2d_checked(controller, name)?,
    );
    map.insert("start".into(), encode_vec2_checked(*start, name)?);
    map.insert(
        "target".into(),
        match target {
            Some(pos) => encode_vec2_checked(*pos, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert("velocity".into(), encode_vec2_checked(*velocity, name)?);
    map.insert(
        "requested_translation".into(),
        encode_vec2_checked(*requested_translation, name)?,
    );
    if let Some(crowd) = crowd {
        map.insert(
            "crowd".into(),
            encode_navigation_crowd_sample2d_checked(crowd, name)?,
        );
    }
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_agent_state2d_checked(
    state: &NavigationAgentState2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationAgentState2d {
        admitted_tick,
        request:
            NavigationRequestState2d {
                kind,
                revision,
                sampled_revision,
                submitted_tick,
            },
        status,
        reason,
        route,
        waypoint,
        planned_tick,
        replan_count,
        blocked_ticks,
        sample,
        last_motion,
    } = state;
    let mut req_map = serde_json::Map::new();
    req_map.insert(
        "kind".into(),
        match kind {
            Some(NavigationRequestKind2d::MoveTo) => serde_json::Value::String("move_to".into()),
            Some(NavigationRequestKind2d::Cancel) => serde_json::Value::String("cancel".into()),
            None => serde_json::Value::Null,
        },
    );
    req_map.insert(
        "revision".into(),
        engine_core::u64_to_json_checked(*revision, name)?,
    );
    req_map.insert(
        "sampled_revision".into(),
        engine_core::u64_to_json_checked(*sampled_revision, name)?,
    );
    req_map.insert(
        "submitted_tick".into(),
        match submitted_tick {
            Some(t) => engine_core::u64_to_json_checked(*t, name)?,
            None => serde_json::Value::Null,
        },
    );

    let mut map = serde_json::Map::new();
    map.insert(
        "admitted_tick".into(),
        engine_core::u64_to_json_checked(*admitted_tick, name)?,
    );
    map.insert("request".into(), serde_json::Value::Object(req_map));
    map.insert(
        "status".into(),
        serde_json::Value::String(
            match status {
                NavigationStatus2d::Idle => "idle",
                NavigationStatus2d::Disabled => "disabled",
                NavigationStatus2d::Following => "following",
                NavigationStatus2d::Pending => "pending",
                NavigationStatus2d::Arrived => "arrived",
                NavigationStatus2d::Unreachable => "unreachable",
                NavigationStatus2d::Blocked => "blocked",
            }
            .into(),
        ),
    );
    map.insert(
        "reason".into(),
        serde_json::Value::String(
            match reason {
                NavigationReason2d::None => "none",
                NavigationReason2d::Disabled => "disabled",
                NavigationReason2d::NoDestination => "no_destination",
                NavigationReason2d::Following => "following",
                NavigationReason2d::Arrived => "arrived",
                NavigationReason2d::StartBlocked => "start_blocked",
                NavigationReason2d::GoalBlocked => "goal_blocked",
                NavigationReason2d::Unreachable => "unreachable",
                NavigationReason2d::RouteLimit => "route_limit",
                NavigationReason2d::CollisionTimeout => "collision_timeout",
                NavigationReason2d::InitialOverlap => "initial_overlap",
                NavigationReason2d::ReplanLimit => "replan_limit",
                NavigationReason2d::SourceChanged => "source_changed",
                NavigationReason2d::Planning => "planning",
                NavigationReason2d::QueueCapacity => "queue_capacity",
                NavigationReason2d::AdmissionBudget => "admission_budget",
            }
            .into(),
        ),
    );
    map.insert(
        "route".into(),
        match route {
            Some(r) => encode_navigation_route_result2d_checked(r, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "waypoint".into(),
        engine_core::u64_to_json_checked(*waypoint as u64, name)?,
    );
    map.insert(
        "planned_tick".into(),
        match planned_tick {
            Some(t) => engine_core::u64_to_json_checked(*t, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "replan_count".into(),
        serde_json::Value::Number((*replan_count).into()),
    );
    map.insert(
        "blocked_ticks".into(),
        serde_json::Value::Number((*blocked_ticks).into()),
    );
    map.insert(
        "sample".into(),
        match sample {
            Some(s) => encode_navigation_sample2d_checked(s, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "last_motion".into(),
        match last_motion {
            Some(m) => encode_top_down_receipt2d_checked(m, name)?,
            None => serde_json::Value::Null,
        },
    );
    Ok(serde_json::Value::Object(map))
}

impl engine_core::CheckedComponentEncoder for RigidBody2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_rigid_body2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for Collider2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_collider2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for TopDownController2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_top_down_controller2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for TopDownMotor2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_top_down_motor2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for NavigationAgent2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_navigation_agent2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for NavigationAgentState2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_navigation_agent_state2d_checked(self, name)
    }
}

#[cfg(test)]
mod checked_encoder_tests {
    use super::*;
    use std::collections::BTreeSet;

    fn assert_wire_parity<T: serde::Serialize>(
        name: &str,
        value: &T,
        encode: fn(&T, &str) -> Result<serde_json::Value, String>,
    ) {
        let expected = serde_json::to_value(value).unwrap();
        let actual = encode(value, name).unwrap();
        assert_eq!(actual, expected, "JSON mismatch for {name}");
        assert_eq!(
            engine_core::canonical_hash(&actual).unwrap(),
            engine_core::canonical_hash(value).unwrap(),
            "canonical_hash mismatch for {name}"
        );
    }

    #[test]
    fn physics2d_checked_encoders_match_generic_json_and_canonical_hash() {
        for body in [
            RigidBody2d::default(),
            RigidBody2d {
                kind: BodyKind2d::Kinematic,
                mass: 4.5,
                velocity: [-0.0, 12.25],
                angular_velocity: -3.5,
                gravity_scale: 0.0,
                lock_rotation: true,
            },
            RigidBody2d {
                kind: BodyKind2d::Fixed,
                ..Default::default()
            },
        ] {
            assert_wire_parity(RIGID_BODY2D, &body, encode_rigid_body2d_checked);
        }

        for collider in [
            Collider2d::default(),
            Collider2d {
                shape: ColliderShape2d::Polygon,
                vertices: vec![[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]],
                parts: vec![],
                sensor: true,
                friction: 0.25,
                restitution: 0.8,
                memberships: 3,
                filter: 7,
            },
            Collider2d {
                shape: ColliderShape2d::Compound,
                vertices: vec![],
                parts: vec![
                    ColliderPart2d {
                        shape: ConvexShape2d::Box { size: [1.0, 2.0] },
                        translation: [0.5, -0.5],
                        rotation: 0.25,
                    },
                    ColliderPart2d {
                        shape: ConvexShape2d::Circle { diameter: 1.5 },
                        translation: [0.0, 0.0],
                        rotation: 0.0,
                    },
                    ColliderPart2d {
                        shape: ConvexShape2d::Capsule { size: [0.5, 1.5] },
                        translation: [-1.0, 1.0],
                        rotation: -0.5,
                    },
                    ColliderPart2d {
                        shape: ConvexShape2d::Polygon {
                            vertices: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                        },
                        translation: [0.0, 0.0],
                        rotation: 0.0,
                    },
                ],
                sensor: false,
                friction: 0.6,
                restitution: 0.0,
                memberships: u32::MAX,
                filter: u32::MAX,
            },
        ] {
            assert_wire_parity(COLLIDER2D, &collider, encode_collider2d_checked);
        }

        let controller = TopDownController2d {
            max_speed: 8.5,
            skin_width: 0.03,
            max_slide_iterations: 6,
        };
        assert_wire_parity(
            TOP_DOWN_CONTROLLER2D,
            &controller,
            encode_top_down_controller2d_checked,
        );

        let receipt = TopDownReceipt2d {
            tick: 42,
            intent_mode: TopDownIntentMode2d::Once,
            start_position: [1.0, 2.0],
            end_position: [1.5, 2.0],
            requested_translation: [1.0, 0.0],
            applied_translation: [0.5, 0.0],
            blocked: true,
            started_overlapping: false,
            iteration_limit_reached: false,
            hits: vec!["a".into(), "b".into()],
            hits_truncated: false,
        };
        for motor in [
            TopDownMotor2d::default(),
            TopDownMotor2d {
                desired_velocity: [3.0, -4.0],
                intent_mode: TopDownIntentMode2d::Once,
                receipt: Some(receipt.clone()),
            },
        ] {
            assert_wire_parity(TOP_DOWN_MOTOR2D, &motor, encode_top_down_motor2d_checked);
        }

        let agent = NavigationAgent2d {
            grid: "10000000-0000-4000-8000-000000000001".into(),
            destination: Some([4.5, -2.5]),
            speed: 3.5,
            arrival_radius: 0.1,
            enabled: true,
            excluded_cells: BTreeSet::from([[1, 2], [3, 4]]),
            max_cost: 5000,
            blocked_timeout_ticks: 60,
            replan_interval_ticks: 15,
            max_replans: 2,
        };
        assert_wire_parity(
            NAVIGATION_AGENT2D,
            &NavigationAgent2d::default(),
            encode_navigation_agent2d_checked,
        );
        assert_wire_parity(
            NAVIGATION_AGENT2D,
            &agent,
            encode_navigation_agent2d_checked,
        );

        let populated_state = NavigationAgentState2d {
            admitted_tick: 10,
            request: NavigationRequestState2d {
                kind: Some(NavigationRequestKind2d::MoveTo),
                revision: 3,
                sampled_revision: 2,
                submitted_tick: Some(9),
            },
            status: NavigationStatus2d::Following,
            reason: NavigationReason2d::Following,
            route: Some(engine_features::NavigationRouteResult2d {
                source_hash: "abc".into(),
                preparation_hash: "def".into(),
                query: engine_features::NavigationQuery2d {
                    start: [0.0, 0.0],
                    goal: [4.5, -2.5],
                    profile: engine_features::NavigationProfile2d {
                        radius: 0.4,
                        skin_width: 0.02,
                    },
                    excluded_cells: BTreeSet::from([[1, 2]]),
                    max_cost: 5000,
                },
                status: engine_features::NavigationRouteStatus2d::Found,
                reason: "ok".into(),
                route: Some(engine_features::NavigationRoute2d {
                    cells: vec![[0, 0], [1, 0]],
                    waypoints: vec![[0.0, 0.0], [1.0, 0.0]],
                    cost: 10,
                }),
            }),
            waypoint: 1,
            planned_tick: Some(10),
            replan_count: 1,
            blocked_ticks: 0,
            sample: Some(NavigationSample2d {
                tick: 11,
                request_revision: 3,
                source_hash: "abc".into(),
                preparation_hash: "def".into(),
                settings: agent.clone(),
                profile: engine_features::NavigationProfile2d {
                    radius: 0.4,
                    skin_width: 0.02,
                },
                controller: controller.clone(),
                start: [0.0, 0.0],
                target: Some([1.0, 0.0]),
                velocity: [2.0, 0.0],
                requested_translation: [0.03, 0.0],
                crowd: Some(NavigationCrowdSample2d {
                    owner: "owner".into(),
                    policy: NavigationCrowd2d {
                        neighbor_distance: 2.5,
                        horizon_ticks: 30,
                        priority: -5,
                    },
                    neighbors: vec![NavigationNeighbor2d {
                        entity: "nbr".into(),
                        position: [1.0, 1.0],
                        velocity: [0.0, -1.0],
                        radius: 0.4,
                        priority: 2,
                    }],
                    clear: [true, false, true, true, true, false, true, true, true],
                }),
            }),
            last_motion: Some(receipt),
        };
        assert_wire_parity(
            NAVIGATION_AGENT_STATE2D,
            &NavigationAgentState2d::default(),
            encode_navigation_agent_state2d_checked,
        );
        assert_wire_parity(
            NAVIGATION_AGENT_STATE2D,
            &populated_state,
            encode_navigation_agent_state2d_checked,
        );

        // Non-finite floats serialize to Value::Null (matching serde_json::to_value),
        // while integers exceeding JS SAFE_INTEGER fail with the exact wire error.
        let nan_body = RigidBody2d {
            mass: f32::NAN,
            ..Default::default()
        };
        assert_eq!(
            encode_rigid_body2d_checked(&nan_body, RIGID_BODY2D).unwrap(),
            serde_json::to_value(&nan_body).unwrap()
        );
        let unsafe_state = NavigationAgentState2d {
            admitted_tick: SAFE_WIRE_U64 + 1,
            ..Default::default()
        };
        assert!(
            encode_navigation_agent_state2d_checked(&unsafe_state, NAVIGATION_AGENT_STATE2D)
                .is_err()
        );
    }

    #[test]
    fn live_physics2d_validators_withhold_json_and_still_catch_authority_and_nav_errors() {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(engine_features::FeaturesTypesPlugin)
            .unwrap();
        builder.add_plugin(Physics2dTypesPlugin).unwrap();
        let present = BTreeSet::from([
            engine_model::TRANSFORM,
            RIGID_BODY2D,
            COLLIDER2D,
            TOP_DOWN_CONTROLLER2D,
            TOP_DOWN_MOTOR2D,
            NAVIGATION_AGENT2D,
            NAVIGATION_AGENT_STATE2D,
        ]);
        let withheld = builder
            .model_registry()
            .runtime_validation_components(&present);
        for name in present {
            assert!(
                withheld.contains(name),
                "{name} should be withheld from JSON projection during live validation"
            );
        }

        let grid_id = "10000000-0000-4000-8000-000000000001";
        let actor_id = "10000000-0000-4000-8000-000000000002";
        let scene = engine_model::Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000000".into(),
            label: "Withheld 2D physics".into(),
            entities: std::collections::BTreeMap::from([
                (
                    grid_id.into(),
                    engine_model::EntityDef {
                        label: "Grid".into(),
                        parent: None,
                        components: std::collections::BTreeMap::from([
                            (
                                engine_features::GRID_MAP.into(),
                                serde_json::json!(engine_features::GridMap {
                                    width: 4,
                                    height: 4,
                                    costs: vec![1; 16],
                                }),
                            ),
                            (
                                engine_features::NAVIGATION_GRID2D.into(),
                                serde_json::json!(engine_features::NavigationGrid2d {
                                    origin: [0.0, 0.0],
                                    cell_size: [1.0, 1.0],
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    actor_id.into(),
                    engine_model::EntityDef {
                        label: "Actor".into(),
                        parent: None,
                        components: std::collections::BTreeMap::from([
                            (
                                engine_model::TRANSFORM.into(),
                                serde_json::json!(engine_core::Transform {
                                    translation: [1.5, 1.5, 0.0],
                                    scale: [0.5, 0.5, 1.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                RIGID_BODY2D.into(),
                                serde_json::json!(RigidBody2d {
                                    kind: BodyKind2d::Kinematic,
                                    lock_rotation: true,
                                    ..Default::default()
                                }),
                            ),
                            (
                                COLLIDER2D.into(),
                                serde_json::json!(Collider2d {
                                    shape: ColliderShape2d::Circle,
                                    ..Default::default()
                                }),
                            ),
                            (
                                TOP_DOWN_CONTROLLER2D.into(),
                                serde_json::json!(TopDownController2d {
                                    max_speed: 6.0,
                                    skin_width: 0.02,
                                    max_slide_iterations: 4,
                                }),
                            ),
                            (
                                TOP_DOWN_MOTOR2D.into(),
                                serde_json::json!(TopDownMotor2d::default()),
                            ),
                            (
                                NAVIGATION_AGENT2D.into(),
                                serde_json::json!(NavigationAgent2d {
                                    grid: grid_id.into(),
                                    speed: 3.0,
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };
        let engine = builder.build(scene, 0).unwrap();

        // Non-circle top-down collider must still fail physics2d_authority while live-withheld.
        let err = engine
            .edited_candidate(|world| {
                world.insert(
                    actor_id,
                    Collider2d {
                        shape: ColliderShape2d::Box,
                        ..Default::default()
                    },
                )
            })
            .err()
            .expect("box collider with top-down controller must fail physics2d_authority");
        assert!(err.contains("physics2d_authority"), "{err}");

        // Navigation agent speed exceeding controller max_speed must still fail navigation2d_motor.
        let err = engine
            .edited_candidate(|world| {
                let mut agent = world.get::<NavigationAgent2d>(actor_id).unwrap().clone();
                agent.speed = 9.0;
                world.insert(actor_id, agent)
            })
            .err()
            .expect("speed > max_speed must fail navigation2d_motor");
        assert!(err.contains("navigation2d_motor"), "{err}");
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );
    }

    #[test]
    fn watched_physics2d_catches_invalid_rotation_scale_character_and_parent_on_exact_tick() {
        use engine_core::{InputState, SystemDescriptor, Transform};
        use engine_model::{EntityDef, Scene};
        use serde_json::json;
        use std::collections::BTreeMap;

        fn uuid(n: u32) -> String {
            format!("c4000000-0000-4000-8000-{n:012}")
        }

        fn legacy_validate(world: &engine_core::EngineWorld) -> Result<(), String> {
            let scene = world.scene()?;
            let diags = scene.validate_with_registry(world.model_registry());
            if diags.is_empty() {
                Ok(())
            } else {
                Err(serde_json::to_string(&diags).unwrap())
            }
        }

        let base_scene = Scene {
            schema_version: 1,
            id: "c4000000-0000-4000-8000-ffffffffffff".into(),
            label: "Watched2DRegression".into(),
            entities: BTreeMap::from([
                (
                    uuid(1),
                    EntityDef {
                        label: "Floor2d".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [0.0, -3.0, 0.0],
                                    scale: [40.0, 1.0, 1.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                RIGID_BODY2D.into(),
                                json!(RigidBody2d {
                                    kind: BodyKind2d::Fixed,
                                    ..Default::default()
                                }),
                            ),
                            (COLLIDER2D.into(), json!(Collider2d::default())),
                        ]),
                    },
                ),
                (
                    uuid(2),
                    EntityDef {
                        label: "MovingCircle2d".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [0.0, 2.0, 0.0],
                                    scale: [1.0, 1.0, 1.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                RIGID_BODY2D.into(),
                                json!(RigidBody2d {
                                    kind: BodyKind2d::Dynamic,
                                    gravity_scale: 0.0,
                                    velocity: [2.0, 0.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                COLLIDER2D.into(),
                                json!(Collider2d {
                                    shape: ColliderShape2d::Circle,
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        // 1. Non-Z rotation on tick 3 is caught immediately with bit-identical diagnostic.
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_rot_2d").after("physics2d.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Transform>(&uuid(2)).unwrap().rotation =
                        glam::Quat::from_rotation_x(0.4).to_array();
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(base_scene.clone(), 1).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
            assert_eq!(
                engine.state_hash().unwrap(),
                engine.snapshot().unwrap().state_hash
            );
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("physics2d_authority"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(engine.world()));

        // 2. Non-uniform XY scale on a 2D circle collider is caught immediately on tick 3.
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_circle_scale_2d").after("physics2d.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Transform>(&uuid(2)).unwrap().scale = [1.0, 2.0, 1.0];
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(base_scene.clone(), 2).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("physics2d_authority"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(engine.world()));

        // 3. 2D character: unlocking rotation on RigidBody2d on tick 3 is caught immediately.
        let mut char_scene = base_scene.clone();
        char_scene.entities.insert(
            uuid(10),
            EntityDef {
                label: "Char2d".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [3.0, 1.0, 0.0],
                            scale: [0.8, 1.8, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Capsule,
                            ..Default::default()
                        }),
                    ),
                    (
                        CHARACTER_CONTROLLER2D.into(),
                        json!(CharacterController2d::default()),
                    ),
                    (
                        CHARACTER_MOTOR2D.into(),
                        json!(CharacterMotor2d {
                            desired_velocity: 2.0,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_char_unlock_2d").after("physics2d.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world
                        .get_mut::<RigidBody2d>(&uuid(10))
                        .unwrap()
                        .lock_rotation = false;
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(char_scene, 3).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("physics2d_authority"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(engine.world()));

        // 4. Parent anchor non-uniform XY scale above a RigidBody2d is caught immediately.
        let mut parented_scene = base_scene;
        parented_scene.entities.insert(
            uuid(99),
            EntityDef {
                label: "Anchor2d".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform::default()),
                )]),
            },
        );
        parented_scene.entities.get_mut(&uuid(2)).unwrap().parent = Some(uuid(99));
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("bad_parent_2d").after("physics2d.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    world.get_mut::<Transform>(&uuid(99)).unwrap().scale = [1.0, 2.0, 1.0];
                }
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(parented_scene, 4).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("physics2d_authority"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(engine.world()));
    }
}
