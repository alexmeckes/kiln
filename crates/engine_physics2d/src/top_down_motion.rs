//! Bounded isotropic circle sweeps backed by a persistent incremental 2D Parry BVH.
//! Collision candidates retain canonical ascending UUID order so equal-distance ties
//! and overlap receipts do not depend on backend handles or broad-phase traversal.
use super::{
    MAX_TOP_DOWN_SLIDES2D, TopDownController2d, TopDownIntentMode2d, TopDownMotor2d,
    TopDownReceipt2d,
};
use crate::{BodyKind2d, state::PhysicsState};
use engine_core::{EngineWorld, TickContext};
use rapier2d::{
    parry::{
        partitioning::{Bvh, BvhBuildStrategy},
        query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
    },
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

/// Persistent non-serialized BVH broadphase for 2D top-down swept locomotion.
///
/// Obstacles are stored in strict ascending UUID order so `obstacle_idx` is the
/// exact canonical tie-breaking rank. Only non-fixed/character obstacles are
/// checked and refitted incrementally between ticks.
pub(crate) struct TopDownQueryCache2d {
    id_arena: String,
    obstacles: Vec<ScratchObstacle>,
    aabbs: Vec<Aabb>,
    ignored_ids: Vec<(u32, u32)>,
    all_memberships: Group,
    all_filters: Group,
    bvh: Bvh,
    mutable_obstacles: Vec<(u32, RigidBodyHandle, ColliderHandle, bool)>,
    changed_leaves: Vec<u32>,
}

impl TopDownQueryCache2d {
    fn build(physics: &PhysicsState) -> Self {
        let links = &physics.links;
        let colliders = &physics.world.colliders;
        let bodies = &physics.world.bodies;
        let collision_exceptions = &physics.collision_exceptions;
        let has_exceptions = !collision_exceptions.is_empty();
        let mut obstacles = Vec::with_capacity(links.len());
        let mut aabbs = Vec::with_capacity(links.len());
        let mut id_arena = String::with_capacity(links.len().saturating_mul(36));
        let mut ignored_ids = Vec::new();
        let mut mutable_obstacles = Vec::new();
        let mut all_memberships = Group::NONE;
        let mut all_filters = Group::NONE;
        for (id, link) in links {
            let collider = &colliders[link.collider];
            if collider.is_sensor() {
                continue;
            }
            // Platformer motors resolve first. Observe their planned endpoint;
            // other moving bodies remain sampled at the reconciled starting pose.
            let is_character = link.character.is_some();
            let pose = if is_character {
                *bodies[link.body].next_position()
            } else {
                *collider.position()
            };
            let obstacle_idx = obstacles.len() as u32;
            aabbs.push(collider.shape().compute_aabb(&pose));
            let id_start = id_arena.len() as u32;
            id_arena.push_str(id);
            let id_len = id.len() as u32;
            let ignored_start = ignored_ids.len() as u32;
            if has_exceptions {
                for p in collision_exceptions {
                    if let Some(other) = p.other(id) {
                        let s = id_arena.len() as u32;
                        id_arena.push_str(&other.entity_id);
                        ignored_ids.push((s, other.entity_id.len() as u32));
                    }
                }
            }
            let ignored_len = ignored_ids.len() as u32 - ignored_start;
            let groups = collider.collision_groups();
            all_memberships |= groups.memberships;
            all_filters |= groups.filter;
            if is_character || link.config.kind != BodyKind2d::Fixed {
                mutable_obstacles.push((obstacle_idx, link.body, link.collider, is_character));
            }
            obstacles.push(ScratchObstacle {
                id_start,
                id_len,
                collider: link.collider,
                pose,
                groups,
                ignored_start,
                ignored_len,
            });
        }
        let bvh = if aabbs.len() <= 2 {
            let mut bvh = Bvh::new();
            for (idx, &aabb) in aabbs.iter().enumerate() {
                bvh.insert(aabb, idx as u32);
            }
            bvh
        } else {
            Bvh::from_iter(BvhBuildStrategy::Binned, aabbs.iter().copied().enumerate())
        };
        Self {
            id_arena,
            obstacles,
            aabbs,
            ignored_ids,
            all_memberships,
            all_filters,
            bvh,
            mutable_obstacles,
            changed_leaves: Vec::new(),
        }
    }

    fn sync_from(&mut self, physics: &PhysicsState) {
        self.changed_leaves.clear();
        let use_partial = self.bvh.leaf_count() > 2;
        let colliders = &physics.world.colliders;
        let bodies = &physics.world.bodies;
        for &(obstacle_idx, body_h, coll_h, is_character) in &self.mutable_obstacles {
            let pose = if is_character {
                *bodies[body_h].next_position()
            } else {
                *colliders[coll_h].position()
            };
            let idx = obstacle_idx as usize;
            if self.obstacles[idx].pose != pose {
                self.obstacles[idx].pose = pose;
                let aabb = colliders[coll_h].shape().compute_aabb(&pose);
                self.aabbs[idx] = aabb;
                if use_partial {
                    if self
                        .bvh
                        .update_partially_if_present(aabb, obstacle_idx, 0.0)
                        .is_some()
                    {
                        self.changed_leaves.push(obstacle_idx);
                    }
                } else {
                    self.bvh.insert(aabb, obstacle_idx);
                }
            }
        }
        if use_partial && !self.changed_leaves.is_empty() {
            self.bvh.refit_partial(&[], &self.changed_leaves);
        }
    }

    #[inline]
    fn update_obstacle_pose(&mut self, obstacle_idx: usize, destination: Pose, shape: &dyn Shape) {
        self.obstacles[obstacle_idx].pose = destination;
        let aabb = shape.compute_aabb(&destination);
        self.aabbs[obstacle_idx] = aabb;
        let leaf = obstacle_idx as u32;
        if self.bvh.leaf_count() > 2 {
            if self
                .bvh
                .update_partially_if_present(aabb, leaf, 0.0)
                .is_some()
            {
                self.bvh.refit_partial(&[], &[leaf]);
            }
        } else {
            self.bvh.insert(aabb, leaf);
        }
    }
}

struct StepScratch {
    inputs: Vec<StepInput>,
    updates: Vec<(usize, TopDownReceipt2d, bool)>,
    complete_updates: Vec<CompleteUpdate>,
}

impl StepScratch {
    fn new() -> Self {
        Self {
            inputs: Vec::new(),
            updates: Vec::new(),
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
    bvh: &'a Bvh,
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
        bvh,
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
    for leaf in bvh.intersect_aabb(&bounds) {
        let idx = leaf as usize;
        if !bounds.intersects(&aabbs[idx]) {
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
        let clamped_toi = hit.time_of_impact.clamp(0., distance);
        if nearest.as_ref().is_none_or(|old| {
            clamped_toi < old.distance || (clamped_toi == old.distance && idx < old.obstacle_idx)
        }) {
            nearest = Some(Hit {
                obstacle_idx: idx,
                distance: clamped_toi,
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
        bvh,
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
    let mut overlap_hits: Vec<usize> = Vec::new();
    for leaf in bvh.intersect_aabb(&initial_bounds) {
        let idx = leaf as usize;
        if !initial_bounds.intersects(&aabbs[idx]) {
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
            overlap_hits.push(idx);
        }
    }
    if !overlap_hits.is_empty() {
        overlap_hits.sort_unstable();
        receipt.started_overlapping = true;
        receipt.hits_truncated = overlap_hits.len() > MAX_TOP_DOWN_SLIDES2D;
        receipt.hits = overlap_hits
            .into_iter()
            .take(MAX_TOP_DOWN_SLIDES2D)
            .map(|idx| obstacle_id(arena, &obstacles[idx]).to_owned())
            .collect();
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
        {
            let physics = world.resource_mut::<PhysicsState>().unwrap();
            physics
                .world
                .bodies
                .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
            let mut cache = match physics.top_down_cache.take() {
                Some(mut cached) => {
                    cached.sync_from(physics);
                    cached
                }
                None => TopDownQueryCache2d::build(physics),
            };
            let links = &physics.links;
            let colliders = &physics.world.colliders;
            let bodies = &mut physics.world.bodies;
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
                let cache_ref = &cache;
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
                        let self_idx = cache_ref
                            .obstacles
                            .binary_search_by(|other| {
                                obstacle_id(&cache_ref.id_arena, other).cmp(id)
                            })
                            .unwrap();
                        let shape = collider.shape();
                        let start_aabb = shape.compute_aabb(&start);
                        let sweep_world = SweepWorld {
                            colliders,
                            obstacles: &cache_ref.obstacles,
                            aabbs: &cache_ref.aabbs,
                            bvh: &cache_ref.bvh,
                            arena: &cache_ref.id_arena,
                            ignored_ids: &cache_ref.ignored_ids,
                            all_memberships: cache_ref.all_memberships,
                            all_filters: cache_ref.all_filters,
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
                                obstacles: &cache.obstacles,
                                aabbs: &cache.aabbs,
                                bvh: &cache.bvh,
                                arena: &cache.id_arena,
                                ignored_ids: &cache.ignored_ids,
                                all_memberships: cache.all_memberships,
                                all_filters: cache.all_filters,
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
                        let self_idx = cache
                            .obstacles
                            .binary_search_by(|other| obstacle_id(&cache.id_arena, other).cmp(id))
                            .unwrap();
                        let sweep_world = SweepWorld {
                            colliders,
                            obstacles: &cache.obstacles,
                            aabbs: &cache.aabbs,
                            bvh: &cache.bvh,
                            arena: &cache.id_arena,
                            ignored_ids: &cache.ignored_ids,
                            all_memberships: cache.all_memberships,
                            all_filters: cache.all_filters,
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
                // Later UUIDs see earlier completed sweeps. No implicit platform
                // friction, support carry or movement of another body enters intent.
                cache.update_obstacle_pose(
                    self_idx,
                    destination,
                    colliders[cache.obstacles[self_idx].collider].shape(),
                );
                if use_parallel && moved {
                    moved_aabbs.push((start_aabb, end_aabb));
                }
                let clear_once = input.intent_mode == TopDownIntentMode2d::Once;
                scratch.updates.push((input_idx, receipt, clear_once));
            }
            physics.top_down_cache = Some(cache);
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
