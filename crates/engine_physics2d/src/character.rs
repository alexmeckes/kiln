//! World-Y-up swept capsule movement. All mutable motor state is authored/checkpointed.
use crate::{
    BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d, state::PhysicsState, types::bounded,
};
use engine_core::{Component, EngineBuilder, EngineWorld, TickContext, Transform};
use rapier2d::{
    control::{CharacterAutostep, CharacterLength, KinematicCharacterController},
    parry::{
        partitioning::{Bvh, BvhBuildStrategy},
        query::ShapeCastOptions,
    },
    prelude::*,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CHARACTER_CONTROLLER2D: &str = "engine.character_controller2d@1";
pub const CHARACTER_MOTOR2D: &str = "engine.character_motor2d@1";
pub const MAX_CHARACTERS2D: usize = 64;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterController2d {
    pub max_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub max_fall_speed: f32,
    pub max_slope_angle: f32,
    pub step_height: f32,
    pub ground_snap: f32,
    pub skin_width: f32,
}
impl Default for CharacterController2d {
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
/// Write desired world-X velocity and a jump request before physics2d.step.
/// Jump is consumed even when airborne; games own button-edge/buffering policy.
/// Remaining fields are observed outputs, not additional controls.
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterMotor2d {
    pub desired_velocity: f32,
    pub jump: bool,
    pub vertical_velocity: f32,
    pub grounded: bool,
    pub ground_normal: [f32; 2],
    pub applied_velocity: [f32; 2],
}
pub(crate) fn validate_config(c: &CharacterController2d) -> Result<(), String> {
    if !bounded(c.max_speed, 0., 100.)
        || !bounded(c.jump_speed, 0., 100.)
        || !bounded(c.gravity, 0.01, 100.)
        || !bounded(c.max_fall_speed, 0.01, 100.)
        || !bounded(c.max_slope_angle, 0., 1.5)
        || !bounded(c.step_height, 0., 2.)
        || !bounded(c.ground_snap, 0., 2.)
        || !bounded(c.skin_width, 0.001, 0.2)
    {
        return Err("2D controller requires bounded speeds, positive gravity/skin, slope 0..1.5 radians and step/snap 0..2 meters".into());
    }
    Ok(())
}
pub(crate) fn validate_motor(m: &CharacterMotor2d) -> Result<(), String> {
    if !bounded(m.desired_velocity, -1000., 1000.)
        || !bounded(m.vertical_velocity, -1000., 1000.)
        || !m
            .applied_velocity
            .iter()
            .all(|v| bounded(*v, -1000., 1000.))
        || !m.ground_normal.iter().all(|v| bounded(*v, -1., 1.))
        || (m.grounded
            && (glam::Vec2::from_array(m.ground_normal).length_squared() - 1.).abs() > 0.001)
        || (!m.grounded && m.ground_normal != [0.; 2])
    {
        return Err("2D motor requires bounded finite velocities, unit grounded normal or zero airborne normal".into());
    }
    Ok(())
}
pub(crate) fn validate_geometry(
    c: &CharacterController2d,
    body: &RigidBody2d,
    collider: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    validate_config(c)?;
    if body.kind != BodyKind2d::Kinematic
        || !body.lock_rotation
        || collider.shape != ColliderShape2d::Capsule
        || collider.sensor
    {
        return Err(
            "2D character requires a rotation-locked kinematic body and nonsensor capsule".into(),
        );
    }
    let up = glam::Quat::from_array(transform.rotation) * glam::Vec3::Y;
    if (up - glam::Vec3::Y).length_squared() > 1e-8
        || c.skin_width > transform.scale[0] * 0.25
        || c.step_height > transform.scale[1] * 0.5
    {
        return Err(
            "2D character must be world-upright; skin <= quarter diameter and step <= half height"
                .into(),
        );
    }
    Ok(())
}
fn controller(c: &CharacterController2d, diameter: f32) -> KinematicCharacterController {
    KinematicCharacterController {
        up: Vector::Y,
        offset: CharacterLength::Absolute(c.skin_width),
        max_slope_climb_angle: c.max_slope_angle,
        min_slope_slide_angle: c.max_slope_angle,
        autostep: (c.step_height > 0.).then_some(CharacterAutostep {
            max_height: CharacterLength::Absolute(c.step_height),
            min_width: CharacterLength::Absolute(diameter * 0.25),
            include_dynamic_bodies: false,
        }),
        snap_to_ground: (c.ground_snap > 0.).then_some(CharacterLength::Absolute(c.ground_snap)),
        ..Default::default()
    }
}
fn support(
    queries: &QueryPipeline<'_>,
    shape: &dyn Shape,
    pose: &Pose,
    c: &CharacterController2d,
) -> Option<Vector> {
    let cos = (glam::Quat::from_rotation_z(c.max_slope_angle) * glam::Vec3::Y).y;
    queries
        .cast_shape(
            pose,
            -Vector::Y,
            shape,
            ShapeCastOptions {
                max_time_of_impact: c.skin_width + 0.05,
                target_distance: 0.,
                stop_at_penetration: false,
                compute_impact_geometry_on_penetration: true,
            },
        )
        .and_then(|(_, hit)| (hit.normal1.y >= cos).then_some(hit.normal1))
}

pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let inputs: Vec<_> = world
        .query::<CharacterController2d>()
        .into_iter()
        .map(|id| {
            let config = world.get::<CharacterController2d>(&id).unwrap().clone();
            let motor = world.get::<CharacterMotor2d>(&id).unwrap().clone();
            (id, config, motor)
        })
        .collect();
    if inputs.is_empty() {
        return Ok(());
    }
    let mut updates = Vec::new();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics
            .world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
        // Scratch spatial data sees pre-step teleports/spawns without stepping persistent
        // narrow-phase/island state twice. Characters are obstacles, not moving platforms.
        let mut query_colliders = physics.world.colliders.clone();
        let mut query_bodies = physics.world.bodies.clone();
        for link in physics.links.values().filter(|l| l.character.is_some()) {
            query_bodies[link.body].set_body_type(RigidBodyType::Fixed, false);
        }
        let mut bvh = Bvh::from_iter(
            BvhBuildStrategy::Binned,
            physics.links.values().map(|l| {
                (
                    l.collider.into_raw_parts().0 as usize,
                    query_colliders[l.collider].compute_aabb(),
                )
            }),
        );
        for (id, config, mut motor) in inputs {
            let link = &physics.links[&id];
            let shape = physics.world.colliders[link.collider]
                .shared_shape()
                .clone();
            let start = *physics.world.bodies[link.body].position();
            let mut control = controller(&config, link.world_template.scale[0]);
            let (translation, normal, ceiling, jumped) = {
                let queries = QueryPipeline {
                    dispatcher: physics.world.narrow_phase.query_dispatcher(),
                    bvh: &bvh,
                    bodies: &query_bodies,
                    colliders: &query_colliders,
                    filter: QueryFilter::default()
                        .exclude_rigid_body(link.body)
                        .exclude_sensors()
                        .groups(crate::geometry::groups(&link.collider_config)),
                };
                let unpenetrated = control.move_shape(
                    context.dt,
                    &queries,
                    shape.as_ref(),
                    &start,
                    Vector::ZERO,
                    |_| {},
                );
                let position = Pose::from_translation(unpenetrated.translation) * start;
                let grounded = support(&queries, shape.as_ref(), &position, &config).is_some();
                let jumped = motor.jump && grounded && motor.vertical_velocity <= 0.;
                if jumped {
                    motor.vertical_velocity = config.jump_speed;
                } else if grounded && motor.vertical_velocity <= 0. {
                    motor.vertical_velocity = 0.;
                } else {
                    motor.vertical_velocity = (motor.vertical_velocity
                        - config.gravity * context.dt)
                        .max(-config.max_fall_speed);
                }
                if motor.vertical_velocity > 0. {
                    control.snap_to_ground = None;
                }
                let velocity = Vector::new(
                    motor
                        .desired_velocity
                        .clamp(-config.max_speed, config.max_speed),
                    motor.vertical_velocity,
                );
                let mut ceiling = false;
                let moved = control.move_shape(
                    context.dt,
                    &queries,
                    shape.as_ref(),
                    &position,
                    velocity * context.dt,
                    |collision| {
                        if collision.hit.normal1.y < -0.1 {
                            ceiling = true;
                        }
                    },
                );
                let end = Pose::from_translation(moved.translation) * position;
                let normal = if motor.vertical_velocity <= 0. {
                    support(&queries, shape.as_ref(), &end, &config)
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
            motor.ground_normal = normal.map_or([0.; 2], |n| n.to_array());
            if motor.grounded || (ceiling && motor.vertical_velocity > 0.) {
                motor.vertical_velocity = 0.;
            }
            motor.applied_velocity = (translation / context.dt).to_array();
            let destination = Pose::from_translation(translation) * start;
            physics.world.bodies[link.body].set_next_kinematic_position(destination);
            // UUID-ordered movement prevents later characters from sweeping through
            // the already-resolved destination of an earlier character.
            query_colliders[link.collider].set_position(destination);
            bvh.insert(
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
                "physics2d.character.jumped",
                &id,
                None,
                "Jumped from walkable support",
            );
        }
        if landed {
            world.emit(
                "physics2d.character.landed",
                &id,
                None,
                "Found walkable support",
            );
        }
    }
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterController2d>(CHARACTER_CONTROLLER2D, json!({
        "requires":[crate::RIGID_BODY2D,crate::COLLIDER2D,CHARACTER_MOTOR2D,"engine.transform3d@1"],
        "description":"Upright world-Y capsule controller. Distances in world meters, speeds m/s, slope radians. Sweeps exclude self/sensors and respect mutual collision masks. At most64 characters.",
        "fields":{
            "max_speed":{"type":"number","minimum":0,"maximum":100,"default":12},
            "jump_speed":{"type":"number","minimum":0,"maximum":100,"default":7},
            "gravity":{"type":"number","minimum":0.01,"maximum":100,"default":20},
            "max_fall_speed":{"type":"number","minimum":0.01,"maximum":100,"default":50},
            "max_slope_angle":{"type":"number","minimum":0,"maximum":1.5,"default":std::f32::consts::FRAC_PI_4},
            "step_height":{"type":"number","minimum":0,"maximum":2,"default":0.3},
            "ground_snap":{"type":"number","minimum":0,"maximum":2,"default":0.15},
            "skin_width":{"type":"number","minimum":0.001,"maximum":0.2,"default":0.02}
        }
    }), validate_config)?;
    builder.register_component::<CharacterMotor2d>(CHARACTER_MOTOR2D, json!({
        "requires":[CHARACTER_CONTROLLER2D],
        "description":"Write desired_velocity world-X and jump before physics2d.step. Jump consumed once; game owns input edges. Other fields are observed checkpointed outputs. Grounded means walkable support.",
        "fields":{
            "desired_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "jump":{"type":"boolean","default":false},
            "vertical_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "grounded":{"type":"boolean","default":false},
            "ground_normal":{"type":"number_array","length":2,"minimum":-1,"maximum":1,"default":[0,0]},
            "applied_velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]}
        }
    }), validate_motor)?;
    Ok(())
}
