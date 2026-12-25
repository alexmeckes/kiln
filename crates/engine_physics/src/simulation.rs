//! Fixed-step 3D solver loop, writeback scratch buffers, contact diffing, and ray casting.
use crate::link_map;
use crate::reconcile::{RebuildBody3d, ReconcileIntent, UpdateBody3d, reconcile};
use crate::{
    BodyLink, MAX_BODIES, PhysicsSettings, PhysicsState, RayHit, RigidBody, body_controls,
    character, character_motion, finite_range, joints_backend, kinematic_commands,
    physical_local_transform, ragdoll_balance, validate_body, vehicle,
};
use engine_core::{EngineWorld, EntityHandle, TickContext, Transform};
use rapier3d::prelude::*;
use std::collections::BTreeSet;

pub(crate) const MAX_SCRATCH_CAP_3D: usize = MAX_BODIES * 2;

#[inline]
pub(crate) fn cap_vec_3d<T>(vec: &mut Vec<T>, cap: usize) {
    vec.clear();
    if vec.capacity() > cap {
        vec.shrink_to(cap);
    }
}

pub(crate) struct StepUpdate3d {
    handle: EntityHandle,
    transform: Option<Transform>,
    velocity: Option<[f32; 3]>,
}

#[derive(Default)]
pub(crate) struct SimulationScratch3d {
    pub(crate) reconcile_rebuilds: Vec<RebuildBody3d>,
    pub(crate) reconcile_updates: Vec<UpdateBody3d>,
    pub(crate) reconcile_removed: Vec<String>,
    pub(crate) step_events: Vec<(&'static str, (String, String))>,
    pub(crate) step_updates: Vec<StepUpdate3d>,
    pub(crate) current_pair_indices: Vec<(usize, usize)>,
    pub(crate) diff_to_add: Vec<(String, String)>,
    pub(crate) diff_to_remove: Vec<(String, String)>,
    pub(crate) activation_changes: Vec<(usize, bool)>,
    pub(crate) awake_candidates: Vec<RigidBodyHandle>,
    pub(crate) writeback_indices: Vec<u32>,
}

std::thread_local! {
    pub(crate) static SIMULATION_SCRATCH_3D: std::cell::RefCell<SimulationScratch3d> =
        std::cell::RefCell::new(SimulationScratch3d::default());
}

#[cfg(test)]
pub(crate) fn simulation_scratch_3d_capacities() -> [usize; 9] {
    SIMULATION_SCRATCH_3D.with(|cell| {
        let s = cell.borrow();
        [
            s.reconcile_rebuilds.capacity(),
            s.reconcile_updates.capacity(),
            s.reconcile_removed.capacity(),
            s.step_events.capacity(),
            s.step_updates.capacity(),
            s.current_pair_indices.capacity(),
            s.diff_to_add.capacity(),
            s.diff_to_remove.capacity(),
            s.activation_changes.capacity(),
        ]
    })
}

#[inline]
fn is_valid_transform_fast(t: &Transform) -> bool {
    let [tx, ty, tz] = t.translation.map(f64::from);
    let [sx, sy, sz] = t.scale.map(f64::from);
    let [rx, ry, rz, rw] = t.rotation.map(f64::from);
    let norm_sq = ((rx * rx + ry * ry) + rz * rz) + rw * rw;
    (-100_000.0..=100_000.0).contains(&tx)
        && (-100_000.0..=100_000.0).contains(&ty)
        && (-100_000.0..=100_000.0).contains(&tz)
        && (0.001..=1000.0).contains(&sx)
        && (0.001..=1000.0).contains(&sy)
        && (0.001..=1000.0).contains(&sz)
        && (norm_sq - 1.0).abs() <= 0.001
}

#[inline]
fn push_step_update_3d(
    updates: &mut Vec<StepUpdate3d>,
    count: &mut usize,
    handle: EntityHandle,
    transform: Option<Transform>,
    velocity: Option<[f32; 3]>,
) {
    if let Some(slot) = updates.get_mut(*count) {
        slot.handle = handle;
        slot.transform = transform;
        slot.velocity = velocity;
    } else {
        updates.push(StepUpdate3d {
            handle,
            transform,
            velocity,
        });
    }
    *count += 1;
}

pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    reconcile(world, ReconcileIntent::PrepareStep)?;
    let forced = body_controls::apply(world, context.dt)?;
    let mut kinematics = kinematic_commands::apply(world, context.dt)?;
    ragdoll_balance::apply(world, context)?;
    vehicle::apply(world, context)?;
    let motion = character::step(world, context)?;
    let gravity = world
        .resource::<PhysicsSettings>()
        .ok_or("Missing physics settings")?
        .gravity;
    let (mut events, mut updates, mut current_pairs, mut awake_candidates, mut writeback_indices) =
        SIMULATION_SCRATCH_3D.with(|cell| {
            cell.try_borrow_mut()
                .map(|mut s| {
                    (
                        std::mem::take(&mut s.step_events),
                        std::mem::take(&mut s.step_updates),
                        std::mem::take(&mut s.current_pair_indices),
                        std::mem::take(&mut s.awake_candidates),
                        std::mem::take(&mut s.writeback_indices),
                    )
                })
                .unwrap_or_default()
        });
    events.clear();
    let mut update_count = 0usize;
    current_pairs.clear();
    awake_candidates.clear();
    writeback_indices.clear();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics.invalidate_query_cache();
        physics.ensure_collider_index();
        physics.ensure_body_index();
        physics.world.gravity = Vector::from_array(gravity);
        physics.world.integration_parameters.dt = context.dt;
        // Capture pre-step awake bodies (so bodies that fall asleep during this step
        // still get their final zero-velocity/pose writeback) plus pre-step dirty bodies.
        awake_candidates.extend(physics.world.islands.active_bodies());
        awake_candidates.append(&mut physics.dirty_writeback_bodies);
        joints_backend::begin_step(physics);
        kinematic_commands::step_solver(physics, &kinematics, context.dt);
        body_controls::clear_transient(physics, &forced);
        kinematic_commands::finish(physics, &mut kinematics);
        // Capture post-step awake bodies (including any sleeping bodies woken by
        // collisions or joints during `step_solver`) plus any finish-mutated bodies.
        awake_candidates.extend(physics.world.islands.active_bodies());
        awake_candidates.append(&mut physics.dirty_writeback_bodies);

        let full_writeback = !physics.writeback_synced;
        if !full_writeback {
            for &body_handle in &awake_candidates {
                if let Some(link_idx) = physics.link_index_of_body(body_handle) {
                    writeback_indices.push(link_idx);
                }
            }
            writeback_indices.sort_unstable();
            writeback_indices.dedup();
        }
        let need_contact_diff =
            full_writeback || !writeback_indices.is_empty() || !physics.contacts_synced_live;
        if need_contact_diff {
            let collider_index = &physics.collider_to_entity;
            for p in physics.world.contact_pairs() {
                if !p.has_any_active_contact() {
                    continue;
                }
                if let (Some((ia, a)), Some((ib, b))) = (
                    collider_slot_from_index(collider_index, p.collider1),
                    collider_slot_from_index(collider_index, p.collider2),
                ) {
                    current_pairs.push(if a < b { (ia, ib) } else { (ib, ia) });
                }
            }
            diff_pair_set(
                &mut physics.contacts,
                &mut current_pairs,
                collider_index,
                "collision.started",
                "collision.ended",
                &mut events,
            );
            current_pairs.clear();
            for (a, _, b, _, intersects) in physics.world.intersection_pairs() {
                if !intersects {
                    continue;
                }
                if let (Some((ia, sa)), Some((ib, sb))) = (
                    collider_slot_from_index(collider_index, a),
                    collider_slot_from_index(collider_index, b),
                ) {
                    current_pairs.push(if sa < sb { (ia, ib) } else { (ib, ia) });
                }
            }
            diff_pair_set(
                &mut physics.sensors,
                &mut current_pairs,
                collider_index,
                "sensor.entered",
                "sensor.exited",
                &mut events,
            );
            physics.contacts_synced_live = true;
            physics.contacts_dirty = !events.is_empty();
        } else {
            physics.contacts_dirty = false;
        }
        let mut sync_entry = |entry: &mut link_map::LinkEntry<BodyLink>, bodies: &RigidBodySet| {
            let link = &mut entry.value;
            let body = &bodies[link.body];
            let next_translation = body.translation().to_array();
            let next_rotation = body.rotation().to_array();
            let next_velocity = body.linvel().to_array();
            let current_bits = pose_bits_3d(next_translation, next_rotation);
            let transform_changed = if link.last_body_pose_bits == Some(current_bits) {
                false
            } else {
                let pose_unchanged =
                    same_float_bits(link.last_transform.translation, next_translation)
                        && same_float_bits(link.last_transform.rotation, next_rotation);
                let changed = if pose_unchanged
                    && link.parent_matrix.is_none()
                    && same_transform_bits(&link.last_transform, &link.last_local)
                {
                    false
                } else {
                    link.last_transform.translation = next_translation;
                    link.last_transform.rotation = next_rotation;
                    let next_local = physical_local_transform(
                        &link.last_transform,
                        link.parent_matrix.as_deref().copied(),
                    );
                    let local_changed = !same_transform_bits(&link.last_local, &next_local);
                    link.last_local = next_local;
                    local_changed
                };
                link.last_body_pose_bits = Some(current_bits);
                changed
            };
            link.local_matches_world = link.parent_matrix.is_none()
                && same_transform_bits(&link.last_local, &link.last_transform);
            let body_changed = !same_float_bits(link.config.velocity, next_velocity);
            if body_changed {
                link.config.velocity = next_velocity;
            }
            if transform_changed || body_changed {
                let handle = entry
                    .handle
                    .expect("synced EntityHandle for live physics body");
                push_step_update_3d(
                    &mut updates,
                    &mut update_count,
                    handle,
                    transform_changed.then(|| link.last_local.clone()),
                    body_changed.then_some(next_velocity),
                );
            }
        };
        if full_writeback {
            let bodies = &physics.world.bodies;
            for entry in physics.links.entries_mut() {
                sync_entry(entry, bodies);
            }
            physics.writeback_synced = true;
            physics.invalidate_live_validation();
        } else {
            let bodies = &physics.world.bodies;
            for &link_idx in &writeback_indices {
                sync_entry(physics.links.get_index_mut(link_idx as usize), bodies);
            }
            physics.live_dirty_links.clear();
            physics
                .live_dirty_links
                .extend_from_slice(&writeback_indices);
            if physics
                .full_validated_once
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                physics
                    .live_validate_armed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    cap_vec_3d(&mut current_pairs, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut awake_candidates, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut writeback_indices, MAX_SCRATCH_CAP_3D);
    if let Some(plan) = kinematics {
        *world
            .resource_mut::<engine_core::kinematic_batches::KinematicBatches<3>>()
            .unwrap() = plan.batches.controls;
        *world
            .resource_mut::<engine_core::kinematic_commands::KinematicCommands<3>>()
            .unwrap() = plan.controls;
    }
    let publish_res: Result<(), String> = (|| {
        for slot in &mut updates[..update_count] {
            let handle = slot.handle;
            if let Some(transform) = slot.transform.take() {
                if let Some(current) = world.get_by_handle::<Transform>(handle) {
                    if !same_transform_bits(current, &transform) {
                        if is_valid_transform_fast(&transform) {
                            *world.get_mut_by_handle::<Transform>(handle).unwrap() = transform;
                        } else {
                            let id = world.entity_id(handle).unwrap().to_owned();
                            world.insert(&id, transform)?;
                        }
                    }
                } else {
                    let id = world.entity_id(handle).unwrap().to_owned();
                    world.insert(&id, transform)?;
                }
            }
            if let Some(velocity) = slot.velocity.take() {
                if let Some(current) = world.get_by_handle::<RigidBody>(handle) {
                    if !same_float_bits(current.velocity, velocity) {
                        let valid_vel = finite_range(velocity[0], -1000., 1000.)
                            && finite_range(velocity[1], -1000., 1000.)
                            && finite_range(velocity[2], -1000., 1000.);
                        if valid_vel && validate_body(current).is_ok() {
                            world
                                .get_mut_by_handle::<RigidBody>(handle)
                                .unwrap()
                                .velocity = velocity;
                        } else {
                            let mut next = current.clone();
                            next.velocity = velocity;
                            let id = world.entity_id(handle).unwrap().to_owned();
                            world.insert(&id, next)?;
                        }
                    }
                } else if let Some((id, config)) = world.resource::<PhysicsState>().and_then(|p| {
                    let id = world.entity_id(handle)?;
                    p.links
                        .get_by_handle_checked(handle, id)
                        .map(|l| (id.to_owned(), l.config.clone()))
                }) {
                    world.insert(&id, config)?;
                }
            }
        }
        Ok(())
    })();
    if updates.len() > MAX_SCRATCH_CAP_3D {
        updates.truncate(MAX_SCRATCH_CAP_3D);
    }
    if updates.capacity() > MAX_SCRATCH_CAP_3D {
        updates.shrink_to(MAX_SCRATCH_CAP_3D);
    }
    let finalize_res: Result<(), String> = (|| {
        publish_res?;
        vehicle::complete(world)?;
        character_motion::publish(world, motion)?;
        joints_backend::complete(world)?;
        joints_backend::publish_status(world)?;
        for (kind, (a, b)) in events.drain(..) {
            world.emit(kind, &a, Some(&b), kind);
        }
        Ok(())
    })();
    cap_vec_3d(&mut events, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.current_pair_indices = current_pairs;
            s.step_updates = updates;
            s.step_events = events;
            s.awake_candidates = awake_candidates;
            s.writeback_indices = writeback_indices;
        }
    });
    if finalize_res.is_ok() {
        crate::reconcile::stamp_reconciled(world);
    }
    finalize_res
}

#[inline]
fn pose_bits_3d(translation: [f32; 3], rotation: [f32; 4]) -> [u32; 7] {
    [
        translation[0].to_bits(),
        translation[1].to_bits(),
        translation[2].to_bits(),
        rotation[0].to_bits(),
        rotation[1].to_bits(),
        rotation[2].to_bits(),
        rotation[3].to_bits(),
    ]
}

#[inline]
fn collider_slot_from_index(
    index: &[Option<(u32, String)>],
    handle: ColliderHandle,
) -> Option<(usize, &str)> {
    let (idx, generation) = handle.into_raw_parts();
    let idx = idx as usize;
    index
        .get(idx)
        .and_then(|slot| slot.as_ref())
        .and_then(|(g, id)| (*g == generation).then_some((idx, id.as_str())))
}

#[inline]
pub(crate) fn same_float_bits<const N: usize>(left: [f32; N], right: [f32; N]) -> bool {
    left.map(f32::to_bits) == right.map(f32::to_bits)
}

#[inline]
pub(crate) fn same_transform_bits(a: &Transform, b: &Transform) -> bool {
    same_float_bits(a.translation, b.translation)
        && same_float_bits(a.rotation, b.rotation)
        && same_float_bits(a.scale, b.scale)
}

#[inline]
pub(crate) fn same_rigid_body_bits(a: &RigidBody, b: &RigidBody) -> bool {
    a.kind == b.kind
        && same_float_bits(a.velocity, b.velocity)
        && same_float_bits(
            [a.mass, a.restitution, a.friction, a.gravity_scale],
            [b.mass, b.restitution, b.friction, b.gravity_scale],
        )
}

fn diff_pair_set(
    existing: &mut BTreeSet<(String, String)>,
    current: &mut Vec<(usize, usize)>,
    collider_index: &[Option<(u32, String)>],
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, (String, String))>,
) {
    if current.is_empty() && existing.is_empty() {
        return;
    }
    let id_of = |idx: usize| collider_index[idx].as_ref().unwrap().1.as_str();
    current.sort_unstable_by(|&(a1, b1), &(a2, b2)| {
        (id_of(a1), id_of(b1)).cmp(&(id_of(a2), id_of(b2)))
    });
    current.dedup_by(|(a1, b1), (a2, b2)| id_of(*a1) == id_of(*a2) && id_of(*b1) == id_of(*b2));
    let (mut to_add, mut to_remove) = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.diff_to_add),
                    std::mem::take(&mut s.diff_to_remove),
                )
            })
            .unwrap_or_default()
    });
    to_add.clear();
    to_remove.clear();
    {
        let mut old_iter = existing.iter().peekable();
        let mut new_iter = current.iter().peekable();
        while let (Some(&old), Some(&&(ia, ib))) = (old_iter.peek(), new_iter.peek()) {
            let new_pair = (id_of(ia), id_of(ib));
            match (old.0.as_str(), old.1.as_str()).cmp(&new_pair) {
                std::cmp::Ordering::Equal => {
                    old_iter.next();
                    new_iter.next();
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old.clone());
                    old_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    to_add.push((new_pair.0.to_owned(), new_pair.1.to_owned()));
                    new_iter.next();
                }
            }
        }
        for old in old_iter {
            to_remove.push(old.clone());
        }
        for &(ia, ib) in new_iter {
            to_add.push((id_of(ia).to_owned(), id_of(ib).to_owned()));
        }
    }
    for pair in to_add.drain(..) {
        events.push((started_kind, pair.clone()));
        existing.insert(pair);
    }
    for pair in to_remove.drain(..) {
        existing.remove(&pair);
        events.push((ended_kind, pair));
    }
    cap_vec_3d(&mut to_add, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut to_remove, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.diff_to_add = to_add;
            s.diff_to_remove = to_remove;
        }
    });
}

pub fn ray_cast(
    world: &EngineWorld,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
) -> Result<Option<RayHit>, String> {
    let direction = Vector::from_array(direction);
    let origin = Vector::from_array(origin);
    if !origin.is_finite()
        || !direction.is_finite()
        || direction.length_squared() < 1e-12
        || !finite_range(max_distance, 0., 100_000.)
    {
        return Err("Invalid ray query".into());
    }
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("PhysicsPlugin is not installed")?;
    let ray = Ray::new(origin, direction.normalize());
    Ok(physics
        .world
        .query_pipeline()
        .cast_ray(&ray, max_distance, true)
        .and_then(|(handle, distance)| {
            physics.collider_entity(handle).map(|id| RayHit {
                entity_id: id.to_owned(),
                distance,
                point: (origin + ray.dir * distance).to_array(),
            })
        }))
}
