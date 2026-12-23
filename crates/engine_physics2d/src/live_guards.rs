//! Runtime eligibility predicates, Mode 1 watched-validator declarations, and O(dirty) live guards for 2D physics.
use crate::{
    CHARACTER_CONTROLLER2D, CHARACTER_MOTOR2D, CHARACTER_PLATFORM2D, COLLIDER_OCCLUDER2D,
    COLLIDER2D, CharacterController2d, CharacterMotor2d, CharacterPlatform2d, Collider2d,
    ColliderPart2d, ConvexShape2d, JOINT_STATE2D, NAVIGATION_AGENT2D, NAVIGATION_OBSTACLE2D,
    NavigationAgent2d, PHYSICS_JOINT2D, PLATFORMER_AGENT2D, PLATFORMER_GRAPH2D, RIGID_BODY2D,
    RigidBody2d, TILE_COLLIDER2D, TOP_DOWN_CONTROLLER2D, TOP_DOWN_MOTOR2D, TileCollider2d,
    TopDownController2d, TopDownMotor2d, TopDownReceipt2d, character, geometry, platform, top_down,
    validation,
};
use engine_core::EngineBuilder;

pub(crate) const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;
const SAFE_WIRE_F64: f64 = 9_007_199_254_740_991.0;

#[inline]
fn f32_wire_eligible(v: f32) -> bool {
    v.is_finite() && f64::from(v).abs() <= SAFE_WIRE_F64
}

pub(crate) fn rigid_body2d_runtime_eligible(body: &RigidBody2d) -> bool {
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

pub(crate) fn collider2d_runtime_eligible(collider: &Collider2d) -> bool {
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

pub(crate) fn top_down_controller2d_runtime_eligible(c: &TopDownController2d) -> bool {
    let TopDownController2d {
        max_speed,
        skin_width,
        max_slide_iterations: _,
    } = c;
    f32_wire_eligible(*max_speed) && f32_wire_eligible(*skin_width)
}

pub(crate) fn top_down_motor2d_runtime_eligible(m: &TopDownMotor2d) -> bool {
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

pub(crate) fn navigation_agent2d_runtime_eligible(a: &NavigationAgent2d) -> bool {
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

pub(crate) fn character_controller2d_runtime_eligible(c: &CharacterController2d) -> bool {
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

pub(crate) fn character_motor2d_runtime_eligible(m: &CharacterMotor2d) -> bool {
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

pub(crate) fn register_scene_validator_declarations(
    builder: &mut EngineBuilder,
) -> Result<(), String> {
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.physics2d.scene@1", validation::validate_scene)?;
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
