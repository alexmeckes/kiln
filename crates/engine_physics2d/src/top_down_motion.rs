//! Bounded isotropic circle sweeps. Collision candidates retain UUID order so
//! equal-distance ties do not depend on backend handles or broad-phase traversal.
use super::{
    MAX_TOP_DOWN_SLIDES2D, TopDownController2d, TopDownIntentMode2d, TopDownMotor2d,
    TopDownReceipt2d,
};
use crate::state::PhysicsState;
use engine_core::{EngineWorld, TickContext};
use rapier2d::{
    parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
    prelude::*,
};
use std::cell::RefCell;

struct StepInput {
    id: String,
    config: TopDownController2d,
    desired_velocity: [f32; 2],
    intent_mode: TopDownIntentMode2d,
}

struct StepScratch {
    inputs: Vec<StepInput>,
    updates: Vec<(usize, TopDownReceipt2d, bool)>,
    aabbs: Vec<Aabb>,
}

impl StepScratch {
    fn new() -> Self {
        Self {
            inputs: Vec::new(),
            updates: Vec::new(),
            aabbs: Vec::new(),
        }
    }
}

thread_local! {
    static STEP_SCRATCH: RefCell<StepScratch> = RefCell::new(StepScratch::new());
}

struct Obstacle<'a> {
    id: &'a str,
    pose: Pose,
    shape: &'a dyn Shape,
    groups: InteractionGroups,
    ignored_by: Vec<&'a str>,
}

struct Hit<'a> {
    entity: &'a str,
    distance: f32,
    normal: Vector,
}

struct MovingCircle<'a> {
    id: &'a str,
    groups: InteractionGroups,
    shape: &'a dyn Shape,
    start: &'a Pose,
}

#[inline]
fn allows(obstacle: &Obstacle<'_>, id: &str, groups: InteractionGroups) -> bool {
    obstacle.id != id
        && groups.test(obstacle.groups)
        && (obstacle.ignored_by.is_empty() || !obstacle.ignored_by.contains(&id))
}

#[allow(clippy::too_many_arguments)]
fn first_hit<'a>(
    obstacles: &[Obstacle<'a>],
    aabbs: &[Aabb],
    id: &str,
    groups: InteractionGroups,
    shape: &dyn Shape,
    pose: &Pose,
    translation: Vector,
    skin: f32,
) -> Result<Option<Hit<'a>>, String> {
    let distance = translation.length();
    let direction = translation / distance;
    let end = Pose::from_translation(translation) * *pose;
    let bounds = shape
        .compute_aabb(pose)
        .merged(&shape.compute_aabb(&end))
        .loosened(skin);
    let mut nearest: Option<Hit<'a>> = None;
    for (idx, aabb) in aabbs.iter().enumerate() {
        if !bounds.intersects(aabb) {
            continue;
        }
        let obstacle = &obstacles[idx];
        if !allows(obstacle, id, groups) {
            continue;
        }
        let Some(hit) = cast_shapes(
            &obstacle.pose,
            Vector::ZERO,
            obstacle.shape,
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
                entity: obstacle.id,
                distance: hit.time_of_impact.clamp(0., distance),
                normal,
            });
        }
    }
    Ok(nearest)
}

fn move_circle(
    obstacles: &[Obstacle<'_>],
    aabbs: &[Aabb],
    circle: MovingCircle<'_>,
    config: &TopDownController2d,
    desired_velocity: [f32; 2],
    intent_mode: TopDownIntentMode2d,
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
        desired_velocity,
        context.dt,
    ));
    let mut receipt = TopDownReceipt2d {
        tick: context.tick,
        intent_mode,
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
    for (idx, aabb) in aabbs.iter().enumerate() {
        if !initial_bounds.intersects(aabb) {
            continue;
        }
        let obstacle = &obstacles[idx];
        if !allows(obstacle, id, groups) {
            continue;
        }
        let penetration = contact(&obstacle.pose, obstacle.shape, start, shape, 0.)
            .map_err(|_| "Top-down overlap geometry is unsupported")?
            .is_some_and(|contact| contact.dist < -1e-5);
        if penetration {
            receipt.started_overlapping = true;
            if receipt.hits.len() < MAX_TOP_DOWN_SLIDES2D {
                receipt.hits.push(obstacle.id.to_owned());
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
    let mut hits: Vec<&str> = Vec::new();
    for _ in 0..config.max_slide_iterations {
        if remaining.length_squared() <= 1e-12 {
            break;
        }
        let Some(hit) = first_hit(
            obstacles,
            aabbs,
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
        if !hits.contains(&hit.entity) {
            hits.push(hit.entity);
        }
    }
    receipt.iteration_limit_reached = remaining.length_squared() > 1e-12;
    if !hits.is_empty() {
        hits.sort_unstable();
        receipt.hits = hits.into_iter().map(str::to_owned).collect();
    }
    receipt.end_position = pose.translation.to_array();
    receipt.applied_translation = (pose.translation - start.translation).to_array();
    receipt.blocked = super::is_blocked(&receipt);
    Ok(receipt)
}

pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<TopDownController2d>() {
        return Ok(());
    }
    let has_activation = world.has_activation_overrides();
    let mut scratch = STEP_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, StepScratch::new()))
            .unwrap_or_else(|_| StepScratch::new())
    });
    let result = (|| -> Result<(), String> {
        let mut count = 0usize;
        for (view, config) in world.iter_views_with::<TopDownController2d>() {
            let id = view.id();
            if has_activation && !view.is_active() {
                continue;
            }
            let motor = view.get::<TopDownMotor2d>().unwrap();
            if count < scratch.inputs.len() {
                let slot = &mut scratch.inputs[count];
                slot.id.clear();
                slot.id.push_str(id);
                slot.config = config.clone();
                slot.desired_velocity = motor.desired_velocity;
                slot.intent_mode = motor.intent_mode;
            } else {
                scratch.inputs.push(StepInput {
                    id: id.to_owned(),
                    config: config.clone(),
                    desired_velocity: motor.desired_velocity,
                    intent_mode: motor.intent_mode,
                });
            }
            count += 1;
        }
        if count == 0 {
            return Ok(());
        }
        scratch.updates.clear();
        scratch.aabbs.clear();
        {
            let physics = world.resource_mut::<PhysicsState>().unwrap();
            physics.invalidate_query_cache();
            physics
                .world
                .bodies
                .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
            let links = &physics.links;
            let colliders = &physics.world.colliders;
            let bodies = &mut physics.world.bodies;
            let collision_exceptions = &physics.collision_exceptions;
            let has_exceptions = !collision_exceptions.is_empty();
            let mut obstacles: Vec<Obstacle<'_>> = Vec::with_capacity(links.len());
            scratch.aabbs.reserve(links.len());
            for (id, link) in links {
                let collider = &colliders[link.collider];
                if collider.is_sensor() {
                    continue;
                }
                // Platformer motors resolve first. Observe their planned endpoint;
                // other moving bodies remain sampled at the reconciled starting pose.
                let pose = if link.character.is_some() {
                    *bodies[link.body].next_position()
                } else {
                    *collider.position()
                };
                let shape = collider.shape();
                scratch.aabbs.push(shape.compute_aabb(&pose));
                let ignored_by = if has_exceptions {
                    collision_exceptions
                        .iter()
                        .filter_map(|p| p.other(id))
                        .map(|p| p.entity_id.as_str())
                        .collect()
                } else {
                    Vec::new()
                };
                obstacles.push(Obstacle {
                    id: id.as_str(),
                    pose,
                    shape,
                    groups: collider.collision_groups(),
                    ignored_by,
                });
            }
            for (input_idx, input) in scratch.inputs[..count].iter().enumerate() {
                let id = input.id.as_str();
                let link = &links[id];
                let collider = &colliders[link.collider];
                let start = *bodies[link.body].position();
                let receipt = move_circle(
                    &obstacles,
                    &scratch.aabbs,
                    MovingCircle {
                        id,
                        groups: collider.collision_groups(),
                        shape: collider.shape(),
                        start: &start,
                    },
                    &input.config,
                    input.desired_velocity,
                    input.intent_mode,
                    context,
                )?;
                let destination =
                    Pose::from_parts(Vector::from_array(receipt.end_position), start.rotation);
                if !destination.translation.is_finite()
                    || destination.translation.abs().max_element() > 100000.
                {
                    return Err("Top-down destination exceeds world XY bounds +/-100000".into());
                }
                bodies[link.body].set_next_kinematic_position(destination);
                // Later UUIDs see earlier completed sweeps. No implicit platform
                // friction, support carry or movement of another body enters intent.
                let idx = obstacles
                    .binary_search_by(|other| other.id.cmp(id))
                    .unwrap();
                obstacles[idx].pose = destination;
                scratch.aabbs[idx] = obstacles[idx].shape.compute_aabb(&destination);
                let clear_once = input.intent_mode == TopDownIntentMode2d::Once;
                scratch.updates.push((input_idx, receipt, clear_once));
            }
        }
        for (input_idx, receipt, clear_once) in scratch.updates.drain(..) {
            let id = scratch.inputs[input_idx].id.as_str();
            let motor = world.get_mut::<TopDownMotor2d>(id).unwrap();
            if let Some(existing) = motor.receipt.as_mut() {
                super::copy_receipt_into(existing, &receipt);
            } else {
                motor.receipt = Some(receipt);
            }
            if clear_once {
                motor.desired_velocity = [0.; 2];
                motor.intent_mode = TopDownIntentMode2d::Held;
            }
            super::validate_motor(motor)?;
        }
        Ok(())
    })();
    scratch.updates.clear();
    scratch.aabbs.clear();
    STEP_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

/// Read the actual solver endpoint after physics, never assume a scheduled target
/// was applied. The cached state is published only after these receipts complete.
pub(crate) fn complete(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<TopDownMotor2d>() {
        return Ok(());
    }
    let has_activation = world.has_activation_overrides();
    let mut updates: Vec<(String, [f32; 2], [f32; 2], bool)> = Vec::new();
    {
        let physics = world.resource::<PhysicsState>().unwrap();
        for (view, motor) in world.iter_views_with::<TopDownMotor2d>() {
            if has_activation && !view.is_active() {
                continue;
            }
            let id = view.id();
            let receipt = motor
                .receipt
                .as_ref()
                .ok_or("Missing top-down movement receipt")?;
            let end = physics.world.bodies[physics.links[id].body].translation();
            let end_position = end.to_array();
            let applied_translation = (end - Vector::from_array(receipt.start_position)).to_array();
            let blocked = receipt.started_overlapping
                || receipt.iteration_limit_reached
                || (!receipt.hits.is_empty()
                    && (glam::Vec2::from_array(receipt.requested_translation)
                        - glam::Vec2::from_array(applied_translation))
                    .length_squared()
                        > 1e-8);
            let unchanged = receipt.end_position[0].to_bits() == end_position[0].to_bits()
                && receipt.end_position[1].to_bits() == end_position[1].to_bits()
                && receipt.applied_translation[0].to_bits() == applied_translation[0].to_bits()
                && receipt.applied_translation[1].to_bits() == applied_translation[1].to_bits()
                && receipt.blocked == blocked;
            if !unchanged {
                updates.push((id.to_owned(), end_position, applied_translation, blocked));
            }
        }
    }
    for (id, end_position, applied_translation, blocked) in updates {
        let motor = world.get_mut::<TopDownMotor2d>(&id).unwrap();
        let receipt = motor.receipt.as_mut().unwrap();
        receipt.end_position = end_position;
        receipt.applied_translation = applied_translation;
        receipt.blocked = blocked;
        super::validate_receipt(receipt)?;
    }
    Ok(())
}
