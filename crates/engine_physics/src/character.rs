//! Fixed-tick, world-Y-up capsule locomotion using Rapier's swept kinematic controller.
use super::*;
use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::parry::partitioning::{Bvh, BvhBuildStrategy};
use rapier3d::parry::query::ShapeCastOptions;

pub const CHARACTER_CONTROLLER: &str = "engine.character_controller@1";
pub const CHARACTER_MOTOR: &str = "engine.character_motor@1";
const MAX_CHARACTERS: usize = 64;

/// Controller distances are world meters, angles radians, and speeds meters/second.
/// The collider's transform defines capsule diameter (X=Z) and total height (Y).
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterController {
    pub max_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub max_fall_speed: f32,
    pub max_slope_angle: f32,
    pub step_height: f32,
    pub ground_snap: f32,
    pub skin_width: f32,
}
impl Default for CharacterController {
    fn default() -> Self {
        Self {
            max_speed: 12.,
            jump_speed: 7.,
            gravity: 20.,
            max_fall_speed: 50.,
            max_slope_angle: std::f32::consts::FRAC_PI_4,
            step_height: 0.3,
            ground_snap: 0.15,
            skin_width: 0.02,
        }
    }
}

/// Games write `desired_velocity` and a one-tick `jump` request before `physics.step`.
/// The plugin consumes jump regardless of whether it succeeds. Games implement button
/// edges/buffering themselves; setting jump every tick deliberately requests auto-jump.
/// With CharacterMotion present, desired_velocity must be zero and its per-tick
/// world displacement selects planar intent. All other fields are physics output,
/// retained exactly in snapshots/checkpoints.
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterMotor {
    pub desired_velocity: [f32; 2],
    pub jump: bool,
    pub vertical_velocity: f32,
    pub grounded: bool,
    /// World-space walkable support normal, or [0,0,0] when airborne.
    pub ground_normal: [f32; 3],
    /// Actual world-space displacement/dt, including stepping and collision sliding.
    pub applied_velocity: [f32; 3],
}

fn validate_controller(config: &CharacterController) -> Result<(), String> {
    if !finite_range(config.max_speed, 0., 100.)
        || !finite_range(config.jump_speed, 0., 100.)
        || !finite_range(config.gravity, 0.01, 100.)
        || !finite_range(config.max_fall_speed, 0.01, 100.)
        || !finite_range(config.max_slope_angle, 0., 1.5)
        || !finite_range(config.step_height, 0., 2.)
        || !finite_range(config.ground_snap, 0., 2.)
        || !finite_range(config.skin_width, 0.001, 0.2)
    {
        return Err("Character controller requires finite bounded speeds, positive gravity/skin, slope 0..1.5 radians and step/snap 0..2 meters".into());
    }
    Ok(())
}
fn validate_motor(motor: &CharacterMotor) -> Result<(), String> {
    if !motor
        .desired_velocity
        .iter()
        .all(|v| finite_range(*v, -1000., 1000.))
        || !finite_range(motor.vertical_velocity, -1000., 1000.)
        || !motor
            .applied_velocity
            .iter()
            .all(|v| finite_range(*v, -1000., 1000.))
        || !motor
            .ground_normal
            .iter()
            .all(|v| finite_range(*v, -1., 1.))
        || (motor.grounded
            && (glam::Vec3::from_array(motor.ground_normal).length_squared() - 1.).abs() > 0.001)
        || (!motor.grounded && motor.ground_normal != [0.; 3])
    {
        return Err("Character motor requires finite bounded velocities and a unit support normal when grounded (zero when airborne)".into());
    }
    Ok(())
}
fn validate_character(
    config: &CharacterController,
    body: &RigidBody,
    collider: &Collider,
    transform: &Transform,
) -> Result<(), String> {
    validate_controller(config)?;
    if body.kind != "kinematic" || collider.shape != "capsule" || collider.sensor {
        return Err(
            "Characters require a kinematic rigid body and a nonsensor capsule collider".into(),
        );
    }
    let up = glam::Quat::from_array(transform.rotation) * glam::Vec3::Y;
    if (up - glam::Vec3::Y).length_squared() > 1e-8 {
        return Err("Characters must stay upright in world Y; yaw and positive uniform parent scale are supported".into());
    }
    if config.skin_width > transform.scale[0] * 0.25
        || config.step_height > transform.scale[1] * 0.5
    {
        return Err("Character skin must be at most one quarter capsule diameter, and step height at most half total capsule height".into());
    }
    Ok(())
}

pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    character_motion::validate_live(world)?;
    let characters = world.query::<CharacterController>();
    if characters.len() > MAX_CHARACTERS {
        return Err(format!("At most {MAX_CHARACTERS} characters are supported"));
    }
    for id in characters {
        let local = world
            .get::<Transform>(&id)
            .ok_or("Character missing transform")?;
        let transform = physical_world_transform(local, physical_parent(world, &id)?)?;
        validate_character(
            world.get::<CharacterController>(&id).unwrap(),
            world
                .get::<RigidBody>(&id)
                .ok_or("Character missing rigid body")?,
            world
                .get::<Collider>(&id)
                .ok_or("Character missing collider")?,
            &transform,
        )?;
        validate_motor(
            world
                .get::<CharacterMotor>(&id)
                .ok_or("Character missing motor")?,
        )?;
    }
    if world
        .query::<CharacterMotor>()
        .iter()
        .any(|id| world.get::<CharacterController>(id).is_none())
    {
        return Err("Character motor requires a character controller".into());
    }
    Ok(())
}

fn controller(config: &CharacterController, diameter: f32) -> KinematicCharacterController {
    KinematicCharacterController {
        up: Vector::Y,
        offset: CharacterLength::Absolute(config.skin_width),
        max_slope_climb_angle: config.max_slope_angle,
        min_slope_slide_angle: config.max_slope_angle,
        autostep: (config.step_height > 0.).then_some(CharacterAutostep {
            max_height: CharacterLength::Absolute(config.step_height),
            min_width: CharacterLength::Absolute(diameter * 0.25),
            include_dynamic_bodies: false,
        }),
        snap_to_ground: (config.ground_snap > 0.)
            .then_some(CharacterLength::Absolute(config.ground_snap)),
        ..Default::default()
    }
}

/// Rapier's grounded flag includes unwalkable slopes. Our public grounded contract means
/// a walkable supporting surface, so jumping cannot be refreshed against a steep wall.
fn support_normal(
    queries: &QueryPipeline<'_>,
    shape: &dyn Shape,
    position: &Pose,
    config: &CharacterController,
) -> Option<Vector> {
    queries
        .cast_shape(
            position,
            -Vector::Y,
            shape,
            ShapeCastOptions {
                max_time_of_impact: config.skin_width + 0.05,
                target_distance: 0.,
                stop_at_penetration: false,
                compute_impact_geometry_on_penetration: true,
            },
        )
        .and_then(|(_, hit)| {
            // Shape-cast normal1 is the obstacle's normal in world coordinates.
            (hit.normal1.y >= angle_cos(config.max_slope_angle)).then_some(hit.normal1)
        })
}

fn angle_cos(angle: f32) -> f32 {
    // glam's pinned scalar/libm path also controls the slope threshold on native/Wasm.
    (glam::Quat::from_rotation_z(angle) * glam::Vec3::Y).y
}

pub(super) fn step(
    world: &mut EngineWorld,
    context: &TickContext,
) -> Result<Vec<character_motion::PendingMotion>, String> {
    let mut inputs = Vec::new();
    for id in world.query::<CharacterController>() {
        inputs.push((
            id.clone(),
            world.get::<CharacterController>(&id).unwrap().clone(),
            world.get::<CharacterMotor>(&id).unwrap().clone(),
            character_motion::request_for_step(world, &id),
        ));
    }
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let mut updates = Vec::new();
    let mut motion_receipts = Vec::new();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics.world.integration_parameters.dt = context.dt;
        // Reconciliation may add/remove/teleport colliders. A separate derived query
        // BVH sees those edits without running collision_pipeline before physics_pipeline:
        // doing both mutates persistent-island bookkeeping twice and breaks Rapier's
        // touching-pair invariants. This scratch tree contains no checkpoint state.
        physics
            .world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
        let mut query_colliders = physics.world.colliders.clone();
        let mut query_bodies = physics.world.bodies.clone();
        // Other characters are swept obstacles, not moving platforms. Rapier's
        // controller otherwise applies their previous-tick kinematic velocity
        // as contact friction and can carry/push the next character through its
        // own requested direction. Keep ordinary kinematic platform velocities.
        for link in physics.links.values().filter(|link| link.character) {
            query_bodies[link.body].set_body_type(RigidBodyType::Fixed, false);
        }
        let mut query_bvh = Bvh::from_iter(
            BvhBuildStrategy::Binned,
            physics.links.values().map(|link| {
                let collider = &query_colliders[link.collider];
                (
                    link.collider.into_raw_parts().0 as usize,
                    collider.compute_aabb(),
                )
            }),
        );
        for (id, config, mut motor, motion) in inputs {
            let link = &physics.links[&id];
            let handle = link.body;
            let shape = physics.world.colliders[link.collider]
                .shared_shape()
                .clone();
            let start = *physics.world.bodies[handle].position();
            let mut controller = controller(&config, link.last_transform.scale[0]);
            let (translation, normal, ceiling, jumped) = {
                let queries = QueryPipeline {
                    dispatcher: physics.world.narrow_phase.query_dispatcher(),
                    bvh: &query_bvh,
                    bodies: &query_bodies,
                    colliders: &query_colliders,
                    filter: QueryFilter::default()
                        .groups(physics.world.colliders[link.collider].collision_groups())
                        .exclude_rigid_body(handle)
                        .exclude_sensors(),
                };
                let unpenetrated = controller.move_shape(
                    context.dt,
                    &queries,
                    shape.as_ref(),
                    &start,
                    Vector::ZERO,
                    |_| {},
                );
                let position = Pose::from_translation(unpenetrated.translation) * start;
                let supported =
                    support_normal(&queries, shape.as_ref(), &position, &config).is_some();
                let jumped = motor.jump && supported && motor.vertical_velocity <= 0.;
                if jumped {
                    motor.vertical_velocity = config.jump_speed;
                } else if supported && motor.vertical_velocity <= 0. {
                    // Fresh walkable support cancels gravity. Feeding a downward
                    // component into Rapier's slope decomposition every grounded
                    // tick can turn a nearly-unit floor normal into a negative
                    // roundoff residual and incorrectly discard planar movement.
                    // Ground snap follows descending terrain; losing support
                    // resumes gravity on the next tick. Solid sweeps stay active.
                    motor.vertical_velocity = 0.;
                } else {
                    motor.vertical_velocity = (motor.vertical_velocity
                        - config.gravity * context.dt)
                        .max(-config.max_fall_speed);
                }
                if motor.vertical_velocity > 0. {
                    controller.snap_to_ground = None;
                }
                let desired_translation = if let Some(request) = &motion {
                    Vector::new(
                        request.displacement[0],
                        motor.vertical_velocity * context.dt,
                        request.displacement[2],
                    )
                } else {
                    // Preserve the existing velocity branch and multiplication
                    // order exactly when explicit displacement mode is absent.
                    let planar = glam::Vec2::from_array(motor.desired_velocity)
                        .clamp_length_max(config.max_speed);
                    let velocity = Vector::new(planar.x, motor.vertical_velocity, planar.y);
                    velocity * context.dt
                };
                let mut ceiling = false;
                let moved = controller.move_shape(
                    context.dt,
                    &queries,
                    shape.as_ref(),
                    &position,
                    desired_translation,
                    |collision| {
                        if collision.hit.normal1.y < -0.1 {
                            ceiling = true;
                        }
                    },
                );
                let end = Pose::from_translation(moved.translation) * position;
                let normal = if motor.vertical_velocity <= 0. {
                    support_normal(&queries, shape.as_ref(), &end, &config)
                } else {
                    None
                };
                (
                    unpenetrated.translation + moved.translation,
                    normal,
                    ceiling,
                    jumped,
                )
            };
            let landed = !motor.grounded && normal.is_some();
            motor.jump = false;
            motor.grounded = normal.is_some();
            motor.ground_normal = normal.map_or([0.; 3], |normal| normal.to_array());
            if motor.grounded || (ceiling && motor.vertical_velocity > 0.) {
                motor.vertical_velocity = 0.;
            }
            motor.applied_velocity = (translation / context.dt).to_array();
            let mut destination = Pose::from_translation(translation) * start;
            if let Some(request) = motion {
                let rotation =
                    character_motion::turned_rotation(start.rotation.to_array(), request.delta_yaw);
                destination.rotation =
                    Rotation::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]);
                motion_receipts.push(character_motion::PendingMotion {
                    id: id.clone(),
                    request,
                    start_translation: start.translation.to_array(),
                    start_rotation: start.rotation.to_array(),
                });
            }
            physics.world.bodies[handle].set_next_kinematic_position(destination);
            // Stable entity-ID order gives later characters the already-resolved poses
            // of earlier characters. Two simultaneous sweeps must not cross through
            // each other by both treating the other's old position as stationary.
            query_colliders[link.collider].set_position(destination);
            query_bvh.insert(
                query_colliders[link.collider].compute_aabb(),
                link.collider.into_raw_parts().0,
            );
            updates.push((id, motor, jumped, landed));
        }
    }
    for (id, motor, jumped, landed) in updates {
        world.insert(&id, motor)?;
        if jumped {
            world.emit(
                "character.jumped",
                &id,
                None,
                "Character jumped from a walkable surface",
            );
        }
        if landed {
            world.emit(
                "character.landed",
                &id,
                None,
                "Character found a walkable supporting surface",
            );
        }
    }
    Ok(motion_receipts)
}

pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterController>(CHARACTER_CONTROLLER, json!({
        "requires":["engine.transform3d@1",RIGID_BODY,COLLIDER,CHARACTER_MOTOR],
        "description":"World-Y-up kinematic capsule with swept collision, walkable slopes, fixed-obstacle autostep, gravity and ground snap. All distances use world meters.",
        "fields":{
            "max_speed":{"type":"number","minimum":0,"maximum":100,"default":12},
            "jump_speed":{"type":"number","minimum":0,"maximum":100,"default":7},
            "gravity":{"type":"number","minimum":0.01,"maximum":100,"default":20},
            "max_fall_speed":{"type":"number","minimum":0.01,"maximum":100,"default":50},
            "max_slope_angle":{"type":"number","minimum":0,"maximum":1.5,"default":std::f32::consts::FRAC_PI_4},
            "step_height":{"type":"number","minimum":0,"maximum":2,"default":0.3},
            "ground_snap":{"type":"number","minimum":0,"maximum":2,"default":0.15},
            "skin_width":{"type":"number","minimum":0.001,"maximum":0.2,"default":0.02}
        }, "scene_limit":MAX_CHARACTERS
    }), validate_controller)?;
    builder.register_component::<CharacterMotor>(CHARACTER_MOTOR, json!({
        "requires":[CHARACTER_CONTROLLER],
        "description":"Games write desired_velocity [world X,Z] and jump before physics.step. Jump is consumed once; button-edge policy belongs to the game. With CharacterMotion present desired_velocity must be zero. Remaining fields are checkpointed physics output. Grounded means walkable support, not a steep wall.",
        "fields":{
            "desired_velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]},
            "jump":{"type":"boolean","default":false},
            "vertical_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "grounded":{"type":"boolean","default":false},
            "ground_normal":{"type":"number_array","length":3,"minimum":-1,"maximum":1,"default":[0,0,0]},
            "applied_velocity":{"type":"number_array","length":3,"minimum":-1000,"maximum":1000,"default":[0,0,0]}
        }
    }), validate_motor)?;
    builder.model_registry_mut().register_scene_validator(
        "engine.physics.characters@1",
        |scene| {
            let mut errors = Vec::new();
            let mut count = 0;
            for (id, entity) in &scene.entities {
                let Some(config) = entity
                    .components
                    .get(CHARACTER_CONTROLLER)
                    .and_then(|v| serde_json::from_value::<CharacterController>(v.clone()).ok())
                else {
                    continue;
                };
                count += 1;
                let Some(body) = entity
                    .components
                    .get(RIGID_BODY)
                    .and_then(|v| serde_json::from_value::<RigidBody>(v.clone()).ok())
                else {
                    continue;
                };
                let Some(collider) = entity
                    .components
                    .get(COLLIDER)
                    .and_then(|v| serde_json::from_value::<Collider>(v.clone()).ok())
                else {
                    continue;
                };
                if let Some(pose) = geometry::scene_pose(scene, id)
                    && let Err(message) = validate_character(&config, &body, &collider, &pose)
                {
                    errors.push(engine_model::Diagnostic::new(
                        "physics_character",
                        format!("/entities/{id}/components/{CHARACTER_CONTROLLER}"),
                        message,
                    ));
                }
            }
            if count > MAX_CHARACTERS {
                errors.push(engine_model::Diagnostic::new(
                    "physics_character_capacity",
                    "/entities",
                    format!("At most {MAX_CHARACTERS} characters are supported"),
                ));
            }
            errors
        },
    )?;
    Ok(())
}
