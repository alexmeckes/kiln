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

#[cfg(test)]
thread_local! {
    static FORCE_SEQUENTIAL_TOP_DOWN_SWEEPS_2D: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_force_sequential_top_down_sweeps(force: bool) {
    FORCE_SEQUENTIAL_TOP_DOWN_SWEEPS_2D.with(|cell| cell.set(force));
}

#[cfg(test)]
fn force_sequential_top_down_sweeps() -> bool {
    FORCE_SEQUENTIAL_TOP_DOWN_SWEEPS_2D.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn force_sequential_top_down_sweeps() -> bool {
    false
}

struct StepInput {
    id: String,
    config: TopDownController2d,
    desired_velocity: [f32; 2],
    intent_mode: TopDownIntentMode2d,
}

#[derive(Clone, Copy)]
struct ScratchObstacle {
    id_start: u32,
    id_len: u32,
    collider: ColliderHandle,
    pose: Pose,
    groups: InteractionGroups,
    ignored_start: u32,
    ignored_len: u32,
}

struct CompleteUpdate {
    id: String,
    end_position: [f32; 2],
    applied_translation: [f32; 2],
    blocked: bool,
}

struct StepScratch {
    inputs: Vec<StepInput>,
    updates: Vec<(usize, TopDownReceipt2d, bool)>,
    aabbs: Vec<Aabb>,
    obstacles: Vec<ScratchObstacle>,
    id_arena: String,
    ignored_ids: Vec<(u32, u32)>,
    complete_updates: Vec<CompleteUpdate>,
}

impl StepScratch {
    fn new() -> Self {
        Self {
            inputs: Vec::new(),
            updates: Vec::new(),
            aabbs: Vec::new(),
            obstacles: Vec::new(),
            id_arena: String::new(),
            ignored_ids: Vec::new(),
            complete_updates: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        if self.inputs.len() > super::MAX_TOP_DOWN_MOTORS2D {
            self.inputs.truncate(super::MAX_TOP_DOWN_MOTORS2D);
        }
        if self.inputs.capacity() > super::MAX_TOP_DOWN_MOTORS2D {
            self.inputs.shrink_to(super::MAX_TOP_DOWN_MOTORS2D);
        }
        self.updates.clear();
        if self.updates.capacity() > super::MAX_TOP_DOWN_MOTORS2D {
            self.updates.shrink_to(super::MAX_TOP_DOWN_MOTORS2D);
        }
        self.aabbs.clear();
        if self.aabbs.capacity() > crate::MAX_BODIES2D {
            self.aabbs.shrink_to(crate::MAX_BODIES2D);
        }
        self.obstacles.clear();
        if self.obstacles.capacity() > crate::MAX_BODIES2D {
            self.obstacles.shrink_to(crate::MAX_BODIES2D);
        }
        self.id_arena.clear();
        let max_arena = crate::MAX_BODIES2D * 36;
        if self.id_arena.capacity() > max_arena {
            self.id_arena.shrink_to(max_arena);
        }
        self.ignored_ids.clear();
        if self.ignored_ids.capacity() > crate::MAX_BODIES2D {
            self.ignored_ids.shrink_to(crate::MAX_BODIES2D);
        }
        self.complete_updates.clear();
        if self.complete_updates.capacity() > super::MAX_TOP_DOWN_MOTORS2D {
            self.complete_updates
                .shrink_to(super::MAX_TOP_DOWN_MOTORS2D);
        }
    }
}

thread_local! {
    static STEP_SCRATCH: RefCell<StepScratch> = RefCell::new(StepScratch::new());
}

struct Hit {
    obstacle_idx: usize,
    distance: f32,
    normal: Vector,
}

#[derive(Clone, Copy)]
struct MovingCircle<'a> {
    id: &'a str,
    self_idx: usize,
    groups: InteractionGroups,
    shape: &'a dyn Shape,
    start: &'a Pose,
}

#[inline]
fn obstacle_id<'a>(arena: &'a str, obstacle: &ScratchObstacle) -> &'a str {
    let start = obstacle.id_start as usize;
    &arena[start..start + obstacle.id_len as usize]
}

#[inline]
fn allows(
    obstacle: &ScratchObstacle,
    idx: usize,
    self_idx: usize,
    id: &str,
    groups: InteractionGroups,
    arena: &str,
    ignored_ids: &[(u32, u32)],
) -> bool {
    if idx == self_idx || !groups.test(obstacle.groups) {
        return false;
    }
    if obstacle.ignored_len == 0 {
        return true;
    }
    let start = obstacle.ignored_start as usize;
    let end = start + obstacle.ignored_len as usize;
    !ignored_ids[start..end]
        .iter()
        .any(|&(s, l)| &arena[s as usize..(s + l) as usize] == id)
}

struct SweepWorld<'a> {
    colliders: &'a ColliderSet,
    obstacles: &'a [ScratchObstacle],
    aabbs: &'a [Aabb],
    arena: &'a str,
    ignored_ids: &'a [(u32, u32)],
    all_memberships: Group,
    all_filters: Group,
}

fn first_hit(
    world: &SweepWorld<'_>,
    circle: &MovingCircle<'_>,
    pose: &Pose,
    translation: Vector,
    skin: f32,
) -> Result<Option<Hit>, String> {
    let SweepWorld {
        colliders,
        obstacles,
        aabbs,
        arena,
        ignored_ids,
        ..
    } = *world;
    let MovingCircle {
        id,
        self_idx,
        groups,
        shape,
        ..
    } = *circle;
    let distance = translation.length();
    let direction = translation / distance;
    let end = Pose::from_translation(translation) * *pose;
    let bounds = shape
        .compute_aabb(pose)
        .merged(&shape.compute_aabb(&end))
        .loosened(skin);
    let mut nearest: Option<Hit> = None;
    for (idx, aabb) in aabbs.iter().enumerate() {
        if !bounds.intersects(aabb) {
            continue;
        }
        let obstacle = &obstacles[idx];
        if !allows(obstacle, idx, self_idx, id, groups, arena, ignored_ids) {
            continue;
        }
        let obstacle_shape = colliders[obstacle.collider].shape();
        let Some(hit) = cast_shapes(
            &obstacle.pose,
            Vector::ZERO,
            obstacle_shape,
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
                obstacle_idx: idx,
                distance: hit.time_of_impact.clamp(0., distance),
                normal,
            });
        }
    }
    Ok(nearest)
}

fn move_circle(
    world: &SweepWorld<'_>,
    circle: MovingCircle<'_>,
    config: &TopDownController2d,
    desired_velocity: [f32; 2],
    intent_mode: TopDownIntentMode2d,
    context: &TickContext,
) -> Result<TopDownReceipt2d, String> {
    let SweepWorld {
        colliders,
        obstacles,
        aabbs,
        arena,
        ignored_ids,
        all_memberships,
        all_filters,
    } = *world;
    let MovingCircle {
        id,
        self_idx,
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
    let can_collide =
        groups.memberships.intersects(all_filters) && all_memberships.intersects(groups.filter);
    if !can_collide {
        let mut pose = *start;
        let mut remaining = requested;
        if config.max_slide_iterations > 0 && remaining.length_squared() > 1e-12 {
            pose.translation += remaining;
            remaining = Vector::ZERO;
        }
        receipt.iteration_limit_reached = remaining.length_squared() > 1e-12;
        receipt.end_position = pose.translation.to_array();
        receipt.applied_translation = (pose.translation - start.translation).to_array();
        receipt.blocked = super::is_blocked(&receipt);
        return Ok(receipt);
    }

    let initial_bounds = shape.compute_aabb(start);
    for (idx, aabb) in aabbs.iter().enumerate() {
        if !initial_bounds.intersects(aabb) {
            continue;
        }
        let obstacle = &obstacles[idx];
        if !allows(obstacle, idx, self_idx, id, groups, arena, ignored_ids) {
            continue;
        }
        let obstacle_shape = colliders[obstacle.collider].shape();
        let penetration = contact(&obstacle.pose, obstacle_shape, start, shape, 0.)
            .map_err(|_| "Top-down overlap geometry is unsupported")?
            .is_some_and(|contact| contact.dist < -1e-5);
        if penetration {
            receipt.started_overlapping = true;
            if receipt.hits.len() < MAX_TOP_DOWN_SLIDES2D {
                receipt.hits.push(obstacle_id(arena, obstacle).to_owned());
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
    let mut hits: Vec<usize> = Vec::new();
    for _ in 0..config.max_slide_iterations {
        if remaining.length_squared() <= 1e-12 {
            break;
        }
        let Some(hit) = first_hit(world, &circle, &pose, remaining, config.skin_width)? else {
            pose.translation += remaining;
            remaining = Vector::ZERO;
            break;
        };
        let allowed = remaining.normalize() * hit.distance;
        pose.translation += allowed;
        remaining -= allowed;
        // Remove only the part entering the surface; no world-up slope policy.
        remaining -= hit.normal * remaining.dot(hit.normal).min(0.);
        if !hits.contains(&hit.obstacle_idx) {
            hits.push(hit.obstacle_idx);
        }
    }
    receipt.iteration_limit_reached = remaining.length_squared() > 1e-12;
    if !hits.is_empty() {
        // Obstacle indices are already in ascending UUID order.
        hits.sort_unstable();
        receipt.hits = hits
            .into_iter()
            .map(|idx| obstacle_id(arena, &obstacles[idx]).to_owned())
            .collect();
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
        scratch.obstacles.clear();
        scratch.id_arena.clear();
        scratch.ignored_ids.clear();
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
            scratch.obstacles.reserve(links.len());
            scratch.aabbs.reserve(links.len());
            let mut all_memberships = Group::NONE;
            let mut all_filters = Group::NONE;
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
                let id_start = scratch.id_arena.len() as u32;
                scratch.id_arena.push_str(id);
                let id_len = id.len() as u32;
                let ignored_start = scratch.ignored_ids.len() as u32;
                if has_exceptions {
                    for p in collision_exceptions {
                        if let Some(other) = p.other(id) {
                            let s = scratch.id_arena.len() as u32;
                            scratch.id_arena.push_str(&other.entity_id);
                            scratch.ignored_ids.push((s, other.entity_id.len() as u32));
                        }
                    }
                }
                let ignored_len = scratch.ignored_ids.len() as u32 - ignored_start;
                let groups = collider.collision_groups();
                all_memberships |= groups.memberships;
                all_filters |= groups.filter;
                scratch.obstacles.push(ScratchObstacle {
                    id_start,
                    id_len,
                    collider: link.collider,
                    pose,
                    groups,
                    ignored_start,
                    ignored_len,
                });
            }
            let use_parallel = !force_sequential_top_down_sweeps()
                && count >= super::PARALLEL_TOP_DOWN_THRESHOLD2D;
            struct ParallelTopDownOutcome {
                self_idx: usize,
                receipt: TopDownReceipt2d,
                start_aabb: Aabb,
                end_aabb: Aabb,
                query_envelope: Aabb,
                moved: bool,
            }
            let mut speculative = if use_parallel {
                let inputs_slice = &scratch.inputs[..count];
                let obstacles_ref = scratch.obstacles.as_slice();
                let aabbs_ref = scratch.aabbs.as_slice();
                let arena_ref = scratch.id_arena.as_str();
                let ignored_ref = scratch.ignored_ids.as_slice();
                let bodies_ref = &*bodies;
                let min_chunk = (count / crate::parallel::worker_count()).max(2);
                Some(crate::parallel::try_map_indexed(
                    count,
                    min_chunk,
                    |idx| -> Result<ParallelTopDownOutcome, String> {
                        let input = &inputs_slice[idx];
                        let id = input.id.as_str();
                        let link = &links[id];
                        let collider = &colliders[link.collider];
                        let start = *bodies_ref[link.body].position();
                        let self_idx = obstacles_ref
                            .binary_search_by(|other| obstacle_id(arena_ref, other).cmp(id))
                            .unwrap();
                        let shape = collider.shape();
                        let start_aabb = shape.compute_aabb(&start);
                        let sweep_world = SweepWorld {
                            colliders,
                            obstacles: obstacles_ref,
                            aabbs: aabbs_ref,
                            arena: arena_ref,
                            ignored_ids: ignored_ref,
                            all_memberships,
                            all_filters,
                        };
                        let receipt = move_circle(
                            &sweep_world,
                            MovingCircle {
                                id,
                                self_idx,
                                groups: collider.collision_groups(),
                                shape,
                                start: &start,
                            },
                            &input.config,
                            input.desired_velocity,
                            input.intent_mode,
                            context,
                        )?;
                        let destination = Pose::from_parts(
                            Vector::from_array(receipt.end_position),
                            start.rotation,
                        );
                        let end_aabb = shape.compute_aabb(&destination);
                        let req_len = Vector::from_array(receipt.requested_translation).length();
                        let query_envelope = start_aabb
                            .merged(&end_aabb)
                            .loosened(req_len + input.config.skin_width + 0.05);
                        Ok(ParallelTopDownOutcome {
                            self_idx,
                            receipt,
                            start_aabb,
                            end_aabb,
                            query_envelope,
                            moved: destination != start,
                        })
                    },
                )?)
            } else {
                None
            };
            let mut moved_aabbs: Vec<(Aabb, Aabb)> = if use_parallel {
                Vec::with_capacity(count)
            } else {
                Vec::new()
            };
            for (input_idx, input) in scratch.inputs[..count].iter().enumerate() {
                let id = input.id.as_str();
                let link = &links[id];
                let collider = &colliders[link.collider];
                let start = *bodies[link.body].position();
                let (self_idx, receipt, start_aabb, end_aabb, moved) =
                    if let Some(ref mut results) = speculative {
                        let candidate = std::mem::replace(
                            &mut results[input_idx],
                            ParallelTopDownOutcome {
                                self_idx: 0,
                                receipt: TopDownReceipt2d {
                                    tick: 0,
                                    intent_mode: TopDownIntentMode2d::Held,
                                    start_position: [0.; 2],
                                    end_position: [0.; 2],
                                    requested_translation: [0.; 2],
                                    applied_translation: [0.; 2],
                                    blocked: false,
                                    started_overlapping: false,
                                    iteration_limit_reached: false,
                                    hits: Vec::new(),
                                    hits_truncated: false,
                                },
                                start_aabb: Aabb::new_invalid(),
                                end_aabb: Aabb::new_invalid(),
                                query_envelope: Aabb::new_invalid(),
                                moved: false,
                            },
                        );
                        let conflict = moved_aabbs.iter().any(|(sa, ea)| {
                            candidate.query_envelope.intersects(sa)
                                || candidate.query_envelope.intersects(ea)
                        });
                        if conflict {
                            let shape = collider.shape();
                            let start_aabb = shape.compute_aabb(&start);
                            let sweep_world = SweepWorld {
                                colliders,
                                obstacles: &scratch.obstacles,
                                aabbs: &scratch.aabbs,
                                arena: &scratch.id_arena,
                                ignored_ids: &scratch.ignored_ids,
                                all_memberships,
                                all_filters,
                            };
                            let receipt = move_circle(
                                &sweep_world,
                                MovingCircle {
                                    id,
                                    self_idx: candidate.self_idx,
                                    groups: collider.collision_groups(),
                                    shape,
                                    start: &start,
                                },
                                &input.config,
                                input.desired_velocity,
                                input.intent_mode,
                                context,
                            )?;
                            let dest = Pose::from_parts(
                                Vector::from_array(receipt.end_position),
                                start.rotation,
                            );
                            (
                                candidate.self_idx,
                                receipt,
                                start_aabb,
                                shape.compute_aabb(&dest),
                                dest != start,
                            )
                        } else {
                            (
                                candidate.self_idx,
                                candidate.receipt,
                                candidate.start_aabb,
                                candidate.end_aabb,
                                candidate.moved,
                            )
                        }
                    } else {
                        let self_idx = scratch
                            .obstacles
                            .binary_search_by(|other| obstacle_id(&scratch.id_arena, other).cmp(id))
                            .unwrap();
                        let sweep_world = SweepWorld {
                            colliders,
                            obstacles: &scratch.obstacles,
                            aabbs: &scratch.aabbs,
                            arena: &scratch.id_arena,
                            ignored_ids: &scratch.ignored_ids,
                            all_memberships,
                            all_filters,
                        };
                        let receipt = move_circle(
                            &sweep_world,
                            MovingCircle {
                                id,
                                self_idx,
                                groups: collider.collision_groups(),
                                shape: collider.shape(),
                                start: &start,
                            },
                            &input.config,
                            input.desired_velocity,
                            input.intent_mode,
                            context,
                        )?;
                        (
                            self_idx,
                            receipt,
                            Aabb::new_invalid(),
                            Aabb::new_invalid(),
                            false,
                        )
                    };
                let destination =
                    Pose::from_parts(Vector::from_array(receipt.end_position), start.rotation);
                if !destination.translation.is_finite()
                    || destination.translation.abs().max_element() > 100000.
                {
                    return Err("Top-down destination exceeds world XY bounds +/-100000".into());
                }
                bodies[link.body].set_next_kinematic_position(destination);
                physics.dirty_writeback_bodies.push(link.body);
                physics.contacts_synced_live = false;
                // Later UUIDs see earlier completed sweeps. No implicit platform
                // friction, support carry or movement of another body enters intent.
                scratch.obstacles[self_idx].pose = destination;
                scratch.aabbs[self_idx] = colliders[scratch.obstacles[self_idx].collider]
                    .shape()
                    .compute_aabb(&destination);
                if use_parallel && moved {
                    moved_aabbs.push((start_aabb, end_aabb));
                }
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
    scratch.clear_and_cap();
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
    let mut scratch = STEP_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, StepScratch::new()))
            .unwrap_or_else(|_| StepScratch::new())
    });
    let result = (|| -> Result<(), String> {
        scratch.complete_updates.clear();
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
                let applied_translation =
                    (end - Vector::from_array(receipt.start_position)).to_array();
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
                    scratch.complete_updates.push(CompleteUpdate {
                        id: id.to_owned(),
                        end_position,
                        applied_translation,
                        blocked,
                    });
                }
            }
        }
        for update in scratch.complete_updates.drain(..) {
            let motor = world.get_mut::<TopDownMotor2d>(&update.id).unwrap();
            let receipt = motor.receipt.as_mut().unwrap();
            receipt.end_position = update.end_position;
            receipt.applied_translation = update.applied_translation;
            receipt.blocked = update.blocked;
            super::validate_receipt(receipt)?;
        }
        Ok(())
    })();
    scratch.clear_and_cap();
    STEP_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BodyKind2d, COLLIDER2D, Collider2d, ColliderShape2d, Physics2dPlugin, RIGID_BODY2D,
        RigidBody2d, TOP_DOWN_CONTROLLER2D, TOP_DOWN_MOTOR2D,
    };
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn wave50_top_down_group_early_out_and_bounded_scratch_parity() {
        let mut entities = BTreeMap::new();
        for i in 0..8usize {
            let id = format!("f1000000-0000-4000-8000-{i:012x}");
            entities.insert(
                id,
                EntityDef {
                    label: format!("Actor {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [i as f32 * 0.1, 0., 0.],
                                scale: [0.5, 0.5, 1.],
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
                                shape: ColliderShape2d::Circle,
                                memberships: 1,
                                filter: 2,
                                ..Default::default()
                            }),
                        ),
                        (
                            TOP_DOWN_CONTROLLER2D.into(),
                            json!(TopDownController2d::default()),
                        ),
                        (
                            TOP_DOWN_MOTOR2D.into(),
                            json!(TopDownMotor2d {
                                desired_velocity: [1.5, 0.5],
                                intent_mode: TopDownIntentMode2d::Held,
                                receipt: None,
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "f1000000-0000-4000-9000-000000000000".into(),
            label: "Wave 50 top-down early-out".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        for _ in 0..10 {
            engine.step(InputState::default()).unwrap();
        }
        let hash_mid = engine.state_hash().unwrap();
        let caps_before = STEP_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.inputs.capacity(),
                s.updates.capacity(),
                s.aabbs.capacity(),
                s.obstacles.capacity(),
                s.id_arena.capacity(),
                s.complete_updates.capacity(),
            )
        });
        for _ in 0..20 {
            engine.step(InputState::default()).unwrap();
        }
        let caps_after = STEP_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.inputs.capacity(),
                s.updates.capacity(),
                s.aabbs.capacity(),
                s.obstacles.capacity(),
                s.id_arena.capacity(),
                s.complete_updates.capacity(),
            )
        });
        assert_eq!(caps_before, caps_after);
        assert!(caps_after.0 <= crate::MAX_TOP_DOWN_MOTORS2D);
        assert!(caps_after.3 <= crate::MAX_BODIES2D);
        assert!(!hash_mid.is_empty());
        // Verify checkpoint restore reproduces identical continuation.
        let cp = engine.checkpoint().unwrap();
        let mut restored = engine.restored_candidate(cp).unwrap();
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(engine.state_hash().unwrap(), restored.state_hash().unwrap());
        }
    }
}
