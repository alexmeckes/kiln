//! Bounded isotropic circle sweeps. Collision candidates retain UUID order so
//! equal-distance ties do not depend on backend handles or broad-phase traversal.
use super::{MAX_TOP_DOWN_SLIDES2D, TopDownController2d, TopDownMotor2d, TopDownReceipt2d};
use crate::state::PhysicsState;
use engine_core::{EngineWorld, TickContext};
use rapier2d::{
    parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
    prelude::*,
};
use std::collections::BTreeSet;

struct Obstacle {
    id: String,
    pose: Pose,
    shape: SharedShape,
    groups: InteractionGroups,
    sensor: bool,
    ignored_by: BTreeSet<String>,
}

struct Hit {
    entity: String,
    distance: f32,
    normal: Vector,
}

struct MovingCircle<'a> {
    id: &'a str,
    groups: InteractionGroups,
    shape: &'a dyn Shape,
    start: &'a Pose,
}

fn allows(obstacle: &Obstacle, id: &str, groups: InteractionGroups) -> bool {
    obstacle.id != id
        && !obstacle.sensor
        && !obstacle.ignored_by.contains(id)
        && groups.test(obstacle.groups)
}

fn first_hit(
    obstacles: &[Obstacle],
    id: &str,
    groups: InteractionGroups,
    shape: &dyn Shape,
    pose: &Pose,
    translation: Vector,
    skin: f32,
) -> Result<Option<Hit>, String> {
    let distance = translation.length();
    let direction = translation / distance;
    let end = Pose::from_translation(translation) * *pose;
    let bounds = shape
        .compute_aabb(pose)
        .merged(&shape.compute_aabb(&end))
        .loosened(skin);
    let mut nearest: Option<Hit> = None;
    for obstacle in obstacles {
        if !allows(obstacle, id, groups)
            || !bounds.intersects(&obstacle.shape.compute_aabb(&obstacle.pose))
        {
            continue;
        }
        let Some(hit) = cast_shapes(
            &obstacle.pose,
            Vector::ZERO,
            obstacle.shape.as_ref(),
            pose,
            direction,
            shape,
            ShapeCastOptions {
                max_time_of_impact: distance,
                target_distance: skin,
                stop_at_penetration: false,
                compute_impact_geometry_on_penetration: true,
            },
        )
        .map_err(|_| "Top-down sweep geometry is unsupported")?
        else {
            continue;
        };
        if matches!(
            hit.status,
            ShapeCastStatus::Failed | ShapeCastStatus::OutOfIterations
        ) {
            return Err("Top-down shape cast did not converge".into());
        }
        let normal = obstacle.pose.rotation * hit.normal1;
        if !normal.is_finite()
            || (normal.length_squared() - 1.).abs() > 0.001
            || !hit.time_of_impact.is_finite()
        {
            return Err("Top-down sweep returned invalid contact geometry".into());
        }
        // A tangent or separating contact does not constrain this movement.
        // In particular, holding against a wall must not prevent retreating.
        if direction.dot(normal) >= 0. {
            continue;
        }
        if nearest
            .as_ref()
            .is_none_or(|old| hit.time_of_impact < old.distance)
        {
            nearest = Some(Hit {
                entity: obstacle.id.clone(),
                distance: hit.time_of_impact.clamp(0., distance),
                normal,
            });
        }
    }
    Ok(nearest)
}

fn move_circle(
    obstacles: &[Obstacle],
    circle: MovingCircle<'_>,
    config: &TopDownController2d,
    motor: &TopDownMotor2d,
    context: &TickContext,
) -> Result<TopDownReceipt2d, String> {
    let MovingCircle {
        id,
        groups,
        shape,
        start,
    } = circle;
    let requested = Vector::from_array(super::requested_translation(
        config,
        motor.desired_velocity,
        context.dt,
    ));
    let mut receipt = TopDownReceipt2d {
        tick: context.tick,
        intent_mode: motor.intent_mode,
        start_position: start.translation.to_array(),
        end_position: start.translation.to_array(),
        requested_translation: requested.to_array(),
        applied_translation: [0.; 2],
        blocked: false,
        started_overlapping: false,
        iteration_limit_reached: false,
        hits: Vec::new(),
        hits_truncated: false,
    };
    let initial_bounds = shape.compute_aabb(start);
    for obstacle in obstacles {
        if !allows(obstacle, id, groups)
            || !initial_bounds.intersects(&obstacle.shape.compute_aabb(&obstacle.pose))
        {
            continue;
        }
        let penetration = contact(&obstacle.pose, obstacle.shape.as_ref(), start, shape, 0.)
            .map_err(|_| "Top-down overlap geometry is unsupported")?
            .is_some_and(|contact| contact.dist < -1e-5);
        if penetration {
            receipt.started_overlapping = true;
            if receipt.hits.len() < MAX_TOP_DOWN_SLIDES2D {
                receipt.hits.push(obstacle.id.clone());
            } else {
                receipt.hits_truncated = true;
            }
        }
    }
    if receipt.started_overlapping {
        receipt.blocked = true;
        return Ok(receipt);
    }

    let mut pose = *start;
    let mut remaining = requested;
    let mut hits = BTreeSet::new();
    for _ in 0..config.max_slide_iterations {
        if remaining.length_squared() <= 1e-12 {
            break;
        }
        let Some(hit) = first_hit(
            obstacles,
            id,
            groups,
            shape,
            &pose,
            remaining,
            config.skin_width,
        )?
        else {
            pose.translation += remaining;
            remaining = Vector::ZERO;
            break;
        };
        let allowed = remaining.normalize() * hit.distance;
        pose.translation += allowed;
        remaining -= allowed;
        // Remove only the part entering the surface; no world-up slope policy.
        remaining -= hit.normal * remaining.dot(hit.normal).min(0.);
        hits.insert(hit.entity);
    }
    receipt.iteration_limit_reached = remaining.length_squared() > 1e-12;
    receipt.hits = hits.into_iter().collect();
    receipt.end_position = pose.translation.to_array();
    receipt.applied_translation = (pose.translation - start.translation).to_array();
    receipt.blocked = super::is_blocked(&receipt);
    Ok(receipt)
}

pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let inputs: Vec<_> = world
        .query_active::<TopDownController2d>()
        .into_iter()
        .map(|id| {
            let config = world.get::<TopDownController2d>(&id).unwrap().clone();
            let motor = world.get::<TopDownMotor2d>(&id).unwrap().clone();
            (id, config, motor)
        })
        .collect();
    if inputs.is_empty() {
        return Ok(());
    }
    let mut updates = Vec::with_capacity(inputs.len());
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics
            .world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
        let mut obstacles: Vec<_> = physics
            .links
            .iter()
            .map(|(id, link)| {
                let collider = &physics.world.colliders[link.collider];
                // Platformer motors resolve first. Observe their planned endpoint;
                // other moving bodies remain sampled at the reconciled starting pose.
                let pose = if link.character.is_some() {
                    *physics.world.bodies[link.body].next_position()
                } else {
                    *collider.position()
                };
                Obstacle {
                    id: id.clone(),
                    pose,
                    shape: collider.shared_shape().clone(),
                    groups: collider.collision_groups(),
                    sensor: collider.is_sensor(),
                    ignored_by: physics
                        .collision_exceptions
                        .iter()
                        .filter_map(|p| p.other(id))
                        .map(|p| p.entity_id.clone())
                        .collect(),
                }
            })
            .collect();
        for (id, config, mut motor) in inputs {
            let link = &physics.links[&id];
            let collider = &physics.world.colliders[link.collider];
            let start = *physics.world.bodies[link.body].position();
            let receipt = move_circle(
                &obstacles,
                MovingCircle {
                    id: &id,
                    groups: collider.collision_groups(),
                    shape: collider.shape(),
                    start: &start,
                },
                &config,
                &motor,
                context,
            )?;
            let destination =
                Pose::from_parts(Vector::from_array(receipt.end_position), start.rotation);
            if !destination.translation.is_finite()
                || destination.translation.abs().max_element() > 100000.
            {
                return Err("Top-down destination exceeds world XY bounds +/-100000".into());
            }
            physics.world.bodies[link.body].set_next_kinematic_position(destination);
            // Later UUIDs see earlier completed sweeps. No implicit platform
            // friction, support carry or movement of another body enters intent.
            obstacles
                .iter_mut()
                .find(|other| other.id == id)
                .unwrap()
                .pose = destination;
            motor.receipt = Some(receipt);
            if motor.intent_mode == super::TopDownIntentMode2d::Once {
                motor.desired_velocity = [0.; 2];
                motor.intent_mode = super::TopDownIntentMode2d::Held;
            }
            updates.push((id, motor));
        }
    }
    for (id, motor) in updates {
        world.insert(&id, motor)?;
    }
    Ok(())
}

/// Read the actual solver endpoint after physics, never assume a scheduled target
/// was applied. The cached state is published only after these receipts complete.
pub(crate) fn complete(world: &mut EngineWorld) -> Result<(), String> {
    for id in world.query_active::<TopDownMotor2d>() {
        let mut motor = world.get::<TopDownMotor2d>(&id).unwrap().clone();
        let receipt = motor
            .receipt
            .as_mut()
            .ok_or("Missing top-down movement receipt")?;
        let physics = world.resource::<PhysicsState>().unwrap();
        let end = physics.world.bodies[physics.links[&id].body].translation();
        receipt.end_position = end.to_array();
        receipt.applied_translation = (end - Vector::from_array(receipt.start_position)).to_array();
        receipt.blocked = super::is_blocked(receipt);
        world.insert(&id, motor)?;
    }
    Ok(())
}
