//! Three explicit frames: reconciled geometry, swept support carry, then player
//! motion against the platforms' end-of-tick geometry. Rapier's implicit platform
//! friction is disabled in scratch queries so only explicit carry moves riders.
use super::{CharacterController2d, CharacterMotor2d, controller};
use crate::state::PhysicsState;
use engine_core::{EngineWorld, TickContext};
use rapier2d::{
    parry::{
        partitioning::{Bvh, BvhBuildStrategy},
        query::{ShapeCastOptions, cast_shapes},
    },
    prelude::*,
};
use std::collections::BTreeSet;

struct QueryScene {
    bodies: RigidBodySet,
    colliders: ColliderSet,
    bvh: Bvh,
}

impl QueryScene {
    fn new(physics: &PhysicsState, dt: Option<f32>) -> Self {
        let mut bodies = physics.world.bodies.clone();
        let mut colliders = physics.world.colliders.clone();
        for link in physics.links.values() {
            // All kinematic scratch bodies are obstacles. Otherwise Rapier can add
            // implicit friction after a sweep hits even an unmarked support,
            // bypassing the explicit carry receipt.
            if bodies[link.body].is_kinematic() {
                bodies[link.body].set_body_type(RigidBodyType::Fixed, false);
            }
            if link.platform.is_some()
                && let Some(dt) = dt
            {
                let body = &physics.world.bodies[link.body];
                let end = Pose::from_translation(body.linvel() * dt) * *body.position();
                colliders[link.collider].set_position(end);
            }
        }
        // Parry 0.31.1's bulk builder assumes leaf IDs 0/1 in its one- and
        // two-leaf fast paths. Despawn leaves sparse collider slots, so use
        // ordinary insertion for those cases instead of renumbering handles.
        let bvh = if physics.links.len() <= 2 {
            let mut bvh = Bvh::new();
            for link in physics.links.values() {
                bvh.insert(
                    colliders[link.collider].compute_aabb(),
                    link.collider.into_raw_parts().0,
                );
            }
            bvh
        } else {
            Bvh::from_iter(
                BvhBuildStrategy::Binned,
                physics.links.values().map(|link| {
                    (
                        link.collider.into_raw_parts().0 as usize,
                        colliders[link.collider].compute_aabb(),
                    )
                }),
            )
        };
        Self {
            bodies,
            colliders,
            bvh,
        }
    }

    fn queries<'a>(
        &'a self,
        physics: &'a PhysicsState,
        id: &str,
        predicate: &'a impl Fn(ColliderHandle, &Collider) -> bool,
    ) -> QueryPipeline<'a> {
        let link = &physics.links[id];
        QueryPipeline {
            dispatcher: physics.world.narrow_phase.query_dispatcher(),
            bvh: &self.bvh,
            bodies: &self.bodies,
            colliders: &self.colliders,
            filter: QueryFilter::default()
                .exclude_rigid_body(link.body)
                .exclude_sensors()
                .groups(crate::geometry::groups(&link.collider_config))
                .predicate(predicate),
        }
    }

    fn move_character(&mut self, handle: ColliderHandle, destination: Pose) {
        self.colliders[handle].set_position(destination);
        self.bvh.insert(
            self.colliders[handle].compute_aabb(),
            handle.into_raw_parts().0,
        );
    }
}

struct Support {
    id: String,
    normal: Vector,
    distance: f32,
}

/// Ground casts use UUID order for equal-distance seams, independent of BVH
/// insertion/handle order. Query filters still enforce sensors and mutual masks.
fn support(
    physics: &PhysicsState,
    queries: &QueryPipeline<'_>,
    shape: &dyn Shape,
    pose: &Pose,
    config: &CharacterController2d,
) -> Option<Support> {
    let cos = (glam::Quat::from_rotation_z(config.max_slope_angle) * glam::Vec3::Y).y;
    let distance = config.skin_width + 0.05;
    let area = shape.compute_aabb(pose).loosened(distance);
    let mut nearest: Option<Support> = None;
    for (id, link) in &physics.links {
        let collider = &queries.colliders[link.collider];
        if !queries.filter.test(queries.bodies, link.collider, collider)
            || !area.intersects(&collider.compute_aabb())
        {
            continue;
        }
        let hit = cast_shapes(
            collider.position(),
            Vector::ZERO,
            collider.shape(),
            pose,
            -Vector::Y,
            shape,
            ShapeCastOptions {
                max_time_of_impact: distance,
                target_distance: 0.,
                stop_at_penetration: false,
                compute_impact_geometry_on_penetration: true,
            },
        )
        .ok()
        .flatten();
        if let Some(hit) = hit {
            let normal = collider.position().rotation * hit.normal1;
            if normal.y >= cos
                && nearest
                    .as_ref()
                    .is_none_or(|old| hit.time_of_impact < old.distance)
            {
                nearest = Some(Support {
                    id: id.clone(),
                    normal,
                    distance: hit.time_of_impact,
                });
            }
        }
    }
    nearest
}

fn retained_ignore(
    physics: &PhysicsState,
    ignored: &Option<String>,
    shape: &dyn Shape,
    pose: &Pose,
) -> Option<String> {
    let id = ignored.as_ref()?;
    let link = physics.links.get(id)?;
    if !link
        .platform
        .as_ref()
        .is_some_and(|platform| platform.one_way)
    {
        return None;
    }
    let platform = physics.world.colliders[link.collider].compute_aabb();
    let character = shape.compute_aabb(pose);
    // Ignore the entire thickness; clearing only the top would re-enable a
    // penetrating box and push a dropping capsule back onto the same platform.
    (character.maxs.y >= platform.mins.y
        && character.maxs.x >= platform.mins.x
        && character.mins.x <= platform.maxs.x)
        .then(|| id.clone())
}

fn retained_blocked(
    physics: &PhysicsState,
    blocked: &Option<String>,
    shape: &dyn Shape,
    pose: &Pose,
    skin: f32,
) -> Option<String> {
    let id = blocked.as_ref()?;
    let link = physics.links.get(id)?;
    link.platform.as_ref()?;
    let platform = physics.world.colliders[link.collider]
        .compute_aabb()
        .loosened(skin);
    platform
        .intersects(&shape.compute_aabb(pose))
        .then(|| id.clone())
}

fn surface_exclusions(
    physics: &PhysicsState,
    shape: &dyn Shape,
    start: &Pose,
    config: &CharacterController2d,
    motor: &CharacterMotor2d,
) -> BTreeSet<(u32, u32)> {
    let bottom = shape.compute_aabb(start).mins.y;
    physics
        .links
        .iter()
        .filter_map(|(id, link)| {
            let platform = link.platform.as_ref()?;
            let top = physics.world.colliders[link.collider].compute_aabb().maxs.y;
            (motor.blocked_platform.as_ref() == Some(id)
                || (platform.one_way
                    && (motor.ignored_platform.as_ref() == Some(id)
                        || motor.vertical_velocity > 0.
                        || bottom < top - config.skin_width * 0.25)))
                .then(|| link.collider.into_raw_parts())
        })
        .collect()
}

struct Movement {
    translation: Vector,
    support: Option<Support>,
    jumped: bool,
    dropped: bool,
}

fn move_character(
    physics: &PhysicsState,
    before: &QueryScene,
    after: &QueryScene,
    id: &str,
    config: &CharacterController2d,
    motor: &mut CharacterMotor2d,
    dt: f32,
) -> Movement {
    let link = &physics.links[id];
    let shape = physics.world.colliders[link.collider].shape();
    let start = physics.world.bodies[link.body].position();
    let mut control = controller(config, link.world_template.scale[0]);
    motor.ignored_platform = retained_ignore(physics, &motor.ignored_platform, shape, start);
    motor.blocked_platform = retained_blocked(
        physics,
        &motor.blocked_platform,
        shape,
        start,
        config.skin_width,
    );
    let initial_excluded = surface_exclusions(physics, shape, start, config, motor);
    let initial_filter =
        |handle: ColliderHandle, _: &Collider| !initial_excluded.contains(&handle.into_raw_parts());
    let initial_queries = before.queries(physics, id, &initial_filter);
    let unpenetrated = control.move_shape(dt, &initial_queries, shape, start, Vector::ZERO, |_| {});
    let position = Pose::from_translation(unpenetrated.translation) * *start;
    let initial_support = support(physics, &initial_queries, shape, &position, config);
    let dropped = motor.drop_through
        && initial_support.as_ref().is_some_and(|ground| {
            physics.links[&ground.id]
                .platform
                .as_ref()
                .is_some_and(|platform| platform.one_way)
        });
    let jumped =
        !dropped && motor.jump && initial_support.is_some() && motor.vertical_velocity <= 0.;
    if dropped {
        let ground = initial_support.as_ref().unwrap();
        motor.ignored_platform = Some(ground.id.clone());
    }
    if jumped {
        motor.vertical_velocity = config.jump_speed;
    } else if initial_support.is_some() && !dropped && motor.vertical_velocity <= 0. {
        motor.vertical_velocity = 0.;
    } else {
        motor.vertical_velocity =
            (motor.vertical_velocity - config.gravity * dt).max(-config.max_fall_speed);
    }

    // Gravity may cross the jump apex this tick. Use the resolved velocity for
    // the sweep, otherwise a descending capsule can pass through a thin top.
    let mut excluded = surface_exclusions(physics, shape, start, config, motor);

    // Only explicit platform components participate in the carry contract.
    // Pre-step pose edits are teleports, never inferred platform displacement.
    let carrier = initial_support
        .as_ref()
        .filter(|_| !jumped && !dropped && motor.vertical_velocity <= 0.)
        .and_then(|ground| physics.links.get(&ground.id))
        .filter(|link| link.platform.is_some());
    let requested = carrier.map_or(Vector::ZERO, |link| {
        physics.world.bodies[link.body].linvel() * dt
    });
    let carry_filter = |handle: ColliderHandle, _: &Collider| {
        !excluded.contains(&handle.into_raw_parts())
            && carrier.is_none_or(|link| link.collider != handle)
    };
    let carry_queries = before.queries(physics, id, &carry_filter);
    let mut carry_control = control;
    carry_control.autostep = None;
    carry_control.snap_to_ground = None;
    let carry = if requested == Vector::ZERO {
        Vector::ZERO
    } else {
        carry_control
            .move_shape(dt, &carry_queries, shape, &position, requested, |_| {})
            .translation
    };
    motor.requested_carry = requested.to_array();
    motor.applied_carry = carry.to_array();
    motor.carry_blocked = (requested - carry).length_squared() > 1e-8;
    if motor.carry_blocked && requested.y > 0. && requested.y > carry.y {
        // A prescribed lift keeps moving when its rider hits a ceiling. Do not
        // let end-pose depenetration undo the safe carry sweep, now or next tick.
        // The marked carrier passes through this rider until they separate;
        // games may use this persistent receipt to implement crush damage.
        if let Some(ground) = &initial_support {
            motor.blocked_platform = Some(ground.id.clone());
            excluded.insert(physics.links[&ground.id].collider.into_raw_parts());
        }
    }
    let carried = Pose::from_translation(carry) * position;
    let motion_filter =
        |handle: ColliderHandle, _: &Collider| !excluded.contains(&handle.into_raw_parts());
    let motion_queries = after.queries(physics, id, &motion_filter);
    if motor.vertical_velocity > 0. || dropped {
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
        dt,
        &motion_queries,
        shape,
        &carried,
        velocity * dt,
        |collision| {
            ceiling |= collision.hit.normal1.y < -0.1;
        },
    );
    let end = Pose::from_translation(moved.translation) * carried;
    let ground = if motor.vertical_velocity <= 0. {
        support(physics, &motion_queries, shape, &end, config)
    } else {
        None
    };
    if ground.is_some() || (ceiling && motor.vertical_velocity > 0.) {
        motor.vertical_velocity = 0.;
    }
    Movement {
        translation: unpenetrated.translation + carry + moved.translation,
        support: ground,
        jumped,
        dropped,
    }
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
        let mut before = QueryScene::new(physics, None);
        let mut after = QueryScene::new(physics, Some(context.dt));
        for (id, config, mut motor) in inputs {
            let movement = move_character(
                physics, &before, &after, &id, &config, &mut motor, context.dt,
            );
            let landed = !motor.grounded && movement.support.is_some();
            motor.jump = false;
            motor.drop_through = false;
            motor.grounded = movement.support.is_some();
            motor.ground_normal = movement
                .support
                .as_ref()
                .map_or([0.; 2], |support| support.normal.to_array());
            motor.support = movement.support.map(|support| support.id);
            motor.applied_velocity = (movement.translation / context.dt).to_array();
            let link = &physics.links[&id];
            let destination = Pose::from_translation(movement.translation)
                * *physics.world.bodies[link.body].position();
            physics.world.bodies[link.body].set_next_kinematic_position(destination);
            // Later UUIDs see earlier resolved characters in both query frames.
            before.move_character(link.collider, destination);
            after.move_character(link.collider, destination);
            updates.push((id, motor, movement.jumped, movement.dropped, landed));
        }
    }
    for (id, motor, jumped, dropped, landed) in updates {
        world.insert(&id, motor)?;
        for (occurred, kind, message) in [
            (
                jumped,
                "physics2d.character.jumped",
                "Jumped from walkable support",
            ),
            (
                dropped,
                "physics2d.character.dropped",
                "Dropped through one-way support",
            ),
            (
                landed,
                "physics2d.character.landed",
                "Found walkable support",
            ),
        ] {
            if occurred {
                world.emit(kind, &id, None, message);
            }
        }
    }
    Ok(())
}
