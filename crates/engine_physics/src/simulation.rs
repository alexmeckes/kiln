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
    pub(crate) reconcile_dirty_links: Vec<(usize, EntityHandle)>,
    pub(crate) step_events: Vec<(&'static str, (String, String))>,
    pub(crate) step_updates: Vec<StepUpdate3d>,
    pub(crate) current_pair_indices: Vec<(u32, u32)>,
    pub(crate) diff_to_add: Vec<(u32, u32)>,
    pub(crate) diff_to_remove: Vec<(u32, u32)>,
    pub(crate) activation_changes: Vec<(usize, bool)>,
    pub(crate) awake_candidates: Vec<RigidBodyHandle>,
    pub(crate) writeback_indices: Vec<u32>,
    pub(crate) delta_contact_handles: Vec<(ColliderHandle, ColliderHandle)>,
    pub(crate) delta_sensor_handles: Vec<(ColliderHandle, ColliderHandle)>,
    pub(crate) pending_motion: Vec<character_motion::PendingMotion>,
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
    let mut motion = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.pending_motion))
            .unwrap_or_default()
    });
    let char_res = character::step_into(world, context, &mut motion);
    if let Err(err) = char_res {
        cap_vec_3d(&mut motion, MAX_SCRATCH_CAP_3D);
        SIMULATION_SCRATCH_3D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.pending_motion = motion;
            }
        });
        return Err(err);
    }
    let gravity = world
        .resource::<PhysicsSettings>()
        .ok_or("Missing physics settings")?
        .gravity;
    let (
        mut events,
        mut updates,
        mut current_pairs,
        mut awake_candidates,
        mut writeback_indices,
        mut delta_contacts,
        mut delta_sensors,
    ) = SIMULATION_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.step_events),
                    std::mem::take(&mut s.step_updates),
                    std::mem::take(&mut s.current_pair_indices),
                    std::mem::take(&mut s.awake_candidates),
                    std::mem::take(&mut s.writeback_indices),
                    std::mem::take(&mut s.delta_contact_handles),
                    std::mem::take(&mut s.delta_sensor_handles),
                )
            })
            .unwrap_or_default()
    });
    events.clear();
    let mut update_count = 0usize;
    current_pairs.clear();
    awake_candidates.clear();
    writeback_indices.clear();
    delta_contacts.clear();
    delta_sensors.clear();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics.ensure_collider_index();
        physics.ensure_body_index();
        physics.world.gravity = Vector::from_array(gravity);
        physics.world.integration_parameters.dt = context.dt;
        // Capture pre-step awake bodies (so bodies that fall asleep during this step
        // still get their final zero-velocity/pose writeback) plus pre-step dirty bodies.
        awake_candidates.extend(physics.world.islands.active_bodies());
        awake_candidates.append(&mut physics.dirty_writeback_bodies);
        joints_backend::begin_step(physics);
        let collector =
            kinematic_commands::StepEventCollector3d::new(delta_contacts, delta_sensors);
        kinematic_commands::step_solver(physics, &kinematics, context.dt, &collector);
        (delta_contacts, delta_sensors) = collector.into_inner();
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
        let need_full_contact_diff = !physics.contacts_synced_live
            || !physics.pending_removed_contacts.is_empty()
            || !physics.pending_removed_sensors.is_empty();
        if !need_full_contact_diff {
            if !delta_contacts.is_empty() {
                apply_delta_pairs_3d(
                    &mut physics.contacts,
                    &delta_contacts,
                    &mut current_pairs,
                    &physics.collider_to_link,
                    physics.links.entries(),
                    |c1, c2| {
                        physics
                            .world
                            .contact_pair(c1, c2)
                            .is_some_and(|p| p.has_any_active_contact())
                    },
                    "collision.started",
                    "collision.ended",
                    &mut events,
                );
            }
            if !delta_sensors.is_empty() {
                apply_delta_pairs_3d(
                    &mut physics.sensors,
                    &delta_sensors,
                    &mut current_pairs,
                    &physics.collider_to_link,
                    physics.links.entries(),
                    |c1, c2| physics.world.intersection_pair(c1, c2) == Some(true),
                    "sensor.entered",
                    "sensor.exited",
                    &mut events,
                );
            }
            physics.contacts_dirty = !events.is_empty();
        } else {
            let collider_index = &physics.collider_to_link;
            for p in physics.world.contact_pairs() {
                if !p.has_any_active_contact() {
                    continue;
                }
                if let (Some(ia), Some(ib)) = (
                    link_idx_from_collider_index(collider_index, p.collider1),
                    link_idx_from_collider_index(collider_index, p.collider2),
                ) {
                    current_pairs.push(if ia < ib { (ia, ib) } else { (ib, ia) });
                }
            }
            let pending_contacts = std::mem::take(&mut physics.pending_removed_contacts);
            diff_pair_set_full_3d(
                &mut physics.contacts,
                &mut current_pairs,
                physics.links.entries(),
                pending_contacts,
                "collision.started",
                "collision.ended",
                &mut events,
            );
            current_pairs.clear();
            for (a, _, b, _, intersects) in physics.world.intersection_pairs() {
                if !intersects {
                    continue;
                }
                if let (Some(ia), Some(ib)) = (
                    link_idx_from_collider_index(collider_index, a),
                    link_idx_from_collider_index(collider_index, b),
                ) {
                    current_pairs.push(if ia < ib { (ia, ib) } else { (ib, ia) });
                }
            }
            let pending_sensors = std::mem::take(&mut physics.pending_removed_sensors);
            diff_pair_set_full_3d(
                &mut physics.sensors,
                &mut current_pairs,
                physics.links.entries(),
                pending_sensors,
                "sensor.entered",
                "sensor.exited",
                &mut events,
            );
            physics.contacts_synced_live = true;
            physics.contacts_dirty = !events.is_empty();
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
            physics.update_query_cache_dynamic(None);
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
            if !writeback_indices.is_empty() {
                physics.update_query_cache_dynamic(Some(&writeback_indices));
            }
        }
    }
    cap_vec_3d(&mut current_pairs, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut awake_candidates, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut writeback_indices, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut delta_contacts, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut delta_sensors, MAX_SCRATCH_CAP_3D);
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
        character_motion::publish(world, &motion)?;
        joints_backend::complete(world)?;
        joints_backend::publish_status(world)?;
        for (kind, (a, b)) in events.drain(..) {
            world.emit(kind, &a, Some(&b), kind);
        }
        Ok(())
    })();
    cap_vec_3d(&mut events, MAX_SCRATCH_CAP_3D);
    cap_vec_3d(&mut motion, MAX_SCRATCH_CAP_3D);
    SIMULATION_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.current_pair_indices = current_pairs;
            s.step_updates = updates;
            s.step_events = events;
            s.awake_candidates = awake_candidates;
            s.writeback_indices = writeback_indices;
            s.delta_contact_handles = delta_contacts;
            s.delta_sensor_handles = delta_sensors;
            s.pending_motion = motion;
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
fn link_idx_from_collider_index(
    index: &[Option<(u32, u32)>],
    handle: ColliderHandle,
) -> Option<u32> {
    let (idx, generation) = handle.into_raw_parts();
    index
        .get(idx as usize)
        .and_then(|slot| *slot)
        .and_then(|(g, link_idx)| (g == generation).then_some(link_idx))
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

fn merge_pair_delta(
    existing: &mut Vec<(u32, u32)>,
    to_add: &[(u32, u32)],
    to_remove: &[(u32, u32)],
) {
    if to_add.is_empty() && to_remove.is_empty() {
        return;
    }
    if to_remove.is_empty() && to_add.len() <= 4 {
        for &pair in to_add {
            if let Err(pos) = existing.binary_search(&pair) {
                existing.insert(pos, pair);
            }
        }
        return;
    }
    if to_add.is_empty() && to_remove.len() <= 4 {
        for &pair in to_remove {
            if let Ok(pos) = existing.binary_search(&pair) {
                existing.remove(pos);
            }
        }
        return;
    }
    let mut merged = Vec::with_capacity(
        existing
            .len()
            .saturating_add(to_add.len())
            .saturating_sub(to_remove.len()),
    );
    let mut ei = 0usize;
    let mut ai = 0usize;
    let mut ri = 0usize;
    while ei < existing.len() || ai < to_add.len() {
        let next_existing = existing.get(ei).copied();
        let next_add = to_add.get(ai).copied();
        match (next_existing, next_add) {
            (Some(e), Some(a)) if a < e => {
                merged.push(a);
                ai += 1;
            }
            (Some(e), _) => {
                while ri < to_remove.len() && to_remove[ri] < e {
                    ri += 1;
                }
                if ri < to_remove.len() && to_remove[ri] == e {
                    ri += 1;
                } else {
                    merged.push(e);
                }
                ei += 1;
            }
            (None, Some(a)) => {
                merged.push(a);
                ai += 1;
            }
            (None, None) => break,
        }
    }
    *existing = merged;
}

#[allow(clippy::too_many_arguments)]
fn apply_delta_pairs_3d(
    existing: &mut Vec<(u32, u32)>,
    delta_handles: &[(ColliderHandle, ColliderHandle)],
    candidates: &mut Vec<(u32, u32)>,
    collider_index: &[Option<(u32, u32)>],
    entries: &[link_map::LinkEntry<BodyLink>],
    is_active_pair: impl Fn(ColliderHandle, ColliderHandle) -> bool,
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, (String, String))>,
) {
    candidates.clear();
    for &(h1, h2) in delta_handles {
        if let (Some(ia), Some(ib)) = (
            link_idx_from_collider_index(collider_index, h1),
            link_idx_from_collider_index(collider_index, h2),
        ) && ia != ib
        {
            candidates.push(if ia < ib { (ia, ib) } else { (ib, ia) });
        }
    }
    if candidates.is_empty() {
        return;
    }
    candidates.sort_unstable();
    candidates.dedup();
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
    for &(ia, ib) in candidates.iter() {
        let c1 = entries[ia as usize].value.collider;
        let c2 = entries[ib as usize].value.collider;
        let now_active = is_active_pair(c1, c2);
        let was_active = existing.binary_search(&(ia, ib)).is_ok();
        if now_active && !was_active {
            to_add.push((ia, ib));
        } else if !now_active && was_active {
            to_remove.push((ia, ib));
        }
    }
    if !to_add.is_empty() || !to_remove.is_empty() {
        merge_pair_delta(existing, &to_add, &to_remove);
        for &(ia, ib) in &to_add {
            events.push((
                started_kind,
                (
                    entries[ia as usize].id.clone(),
                    entries[ib as usize].id.clone(),
                ),
            ));
        }
        for &(ia, ib) in &to_remove {
            events.push((
                ended_kind,
                (
                    entries[ia as usize].id.clone(),
                    entries[ib as usize].id.clone(),
                ),
            ));
        }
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

fn diff_pair_set_full_3d(
    existing: &mut Vec<(u32, u32)>,
    current: &mut Vec<(u32, u32)>,
    entries: &[link_map::LinkEntry<BodyLink>],
    mut pending_removed: Vec<(String, String)>,
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, (String, String))>,
) {
    if current.is_empty() && existing.is_empty() && pending_removed.is_empty() {
        return;
    }
    current.sort_unstable();
    current.dedup();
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
        let mut old_i = 0usize;
        let mut new_i = 0usize;
        while old_i < existing.len() && new_i < current.len() {
            let old = existing[old_i];
            let new_pair = current[new_i];
            match old.cmp(&new_pair) {
                std::cmp::Ordering::Equal => {
                    old_i += 1;
                    new_i += 1;
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old);
                    old_i += 1;
                }
                std::cmp::Ordering::Greater => {
                    to_add.push(new_pair);
                    new_i += 1;
                }
            }
        }
        to_remove.extend_from_slice(&existing[old_i..]);
        to_add.extend_from_slice(&current[new_i..]);
    }
    if !to_add.is_empty() || !to_remove.is_empty() {
        existing.clear();
        existing.extend_from_slice(current);
    }
    for &(ia, ib) in &to_add {
        events.push((
            started_kind,
            (
                entries[ia as usize].id.clone(),
                entries[ib as usize].id.clone(),
            ),
        ));
    }
    if pending_removed.is_empty() {
        for &(ia, ib) in &to_remove {
            events.push((
                ended_kind,
                (
                    entries[ia as usize].id.clone(),
                    entries[ib as usize].id.clone(),
                ),
            ));
        }
    } else {
        for &(ia, ib) in &to_remove {
            pending_removed.push((
                entries[ia as usize].id.clone(),
                entries[ib as usize].id.clone(),
            ));
        }
        pending_removed.sort_unstable();
        pending_removed.dedup();
        for pair in pending_removed {
            events.push((ended_kind, pair));
        }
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
