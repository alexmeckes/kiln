use crate::{
    BodyKind2d, BodyMassProperties2d, BodyMotionSettings2d, CharacterController2d,
    CharacterMotor2d, CharacterPlatform2d, Collider2d, Physics2dSettings, PhysicsJoint2d,
    PhysicsMaterial2d, RigidBody2d, TileCollider2d, TopDownController2d, TopDownMotor2d, geometry,
    state::{self, BodyLink, PhysicsState, ReconcilePlan},
};
use engine_core::{EngineWorld, EntityHandle, TickContext, Transform};
use rapier2d::prelude::*;
use std::borrow::Cow;

struct RebuildBody {
    id: String,
    handle: EntityHandle,
    generation: u64,
    local: Transform,
    parent: Option<[[f32; 4]; 4]>,
    transform: Transform,
    config: RigidBody2d,
    collider: Collider2d,
    tiles: Option<TileCollider2d>,
    character: Option<CharacterController2d>,
    motor: Option<CharacterMotor2d>,
    platform: Option<CharacterPlatform2d>,
    top_down: Option<TopDownController2d>,
    top_down_motor: Option<TopDownMotor2d>,
    pose_changed: bool,
    incarnation_changed: bool,
}

struct UpdateBody {
    handle: EntityHandle,
    link_idx: usize,
    pose: Option<Pose>,
    velocity: Option<[f32; 2]>,
    angular_velocity: Option<f32>,
    config: Option<RigidBody2d>,
    collider_config: Option<Collider2d>,
    last_local: Option<Transform>,
    parent_matrix: Option<Option<[[f32; 4]; 4]>>,
    world_template: Option<Transform>,
    character: Option<Option<CharacterController2d>>,
    motor: Option<Option<CharacterMotor2d>>,
    top_down: Option<Option<TopDownController2d>>,
    top_down_motor: Option<Option<TopDownMotor2d>>,
}

fn same_collider(a: &Collider2d, b: &Collider2d) -> bool {
    a == b
        && same_float_bits(a.friction, b.friction)
        && same_float_bits(a.restitution, b.restitution)
}

const MAX_SCRATCH_CAP_2D: usize = crate::MAX_BODIES2D * 2;

#[inline]
fn cap_vec_2d<T>(vec: &mut Vec<T>, cap: usize) {
    vec.clear();
    if vec.capacity() > cap {
        vec.shrink_to(cap);
    }
}

struct PublishUpdate2d {
    handle: EntityHandle,
    transform: Option<Transform>,
    velocity: Option<([f32; 2], f32)>,
}

#[inline]
fn is_valid_transform_fast_2d(t: &Transform) -> bool {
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
fn push_publish_update_2d(
    updates: &mut Vec<PublishUpdate2d>,
    count: &mut usize,
    handle: EntityHandle,
    transform: Option<Transform>,
    velocity: Option<([f32; 2], f32)>,
) {
    if let Some(slot) = updates.get_mut(*count) {
        slot.handle = handle;
        slot.transform = transform;
        slot.velocity = velocity;
    } else {
        updates.push(PublishUpdate2d {
            handle,
            transform,
            velocity,
        });
    }
    *count += 1;
}

#[derive(Default)]
struct SimulationScratch2d {
    reconcile_rebuilds: Vec<RebuildBody>,
    reconcile_updates: Vec<UpdateBody>,
    reconcile_removed: Vec<String>,
    reconcile_dirty_links: Vec<(usize, EntityHandle)>,
    motor_updates: Vec<(usize, Option<CharacterMotor2d>)>,
    top_down_motor_updates: Vec<(usize, Option<TopDownMotor2d>)>,
    publish_updates: Vec<PublishUpdate2d>,
    step_events: Vec<(&'static str, (String, String))>,
    activation_changes: Vec<(usize, bool)>,
    awake_candidates: Vec<RigidBodyHandle>,
    writeback_indices: Vec<u32>,
    delta_contact_handles: Vec<(ColliderHandle, ColliderHandle)>,
    delta_sensor_handles: Vec<(ColliderHandle, ColliderHandle)>,
}

std::thread_local! {
    static SIMULATION_SCRATCH_2D: std::cell::RefCell<SimulationScratch2d> =
        std::cell::RefCell::new(SimulationScratch2d::default());
}

#[cfg(test)]
pub(crate) fn simulation_scratch_2d_capacities() -> [usize; 8] {
    SIMULATION_SCRATCH_2D.with(|cell| {
        let s = cell.borrow();
        [
            s.reconcile_rebuilds.capacity(),
            s.reconcile_updates.capacity(),
            s.reconcile_removed.capacity(),
            s.motor_updates.capacity(),
            s.top_down_motor_updates.capacity(),
            s.publish_updates.capacity(),
            s.step_events.capacity(),
            s.activation_changes.capacity(),
        ]
    })
}

#[cfg(test)]
thread_local! {
    static FORCE_FULL_RECONCILE_2D: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FULL_RECONCILE_CALLS_2D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FAST_SKIP_RECONCILE_CALLS_2D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INCREMENTAL_RECONCILE_CALLS_2D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INCREMENTAL_RECONCILE_BODIES_2D: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn set_force_full_reconcile(force: bool) {
    FORCE_FULL_RECONCILE_2D.with(|c| c.set(force));
}

#[cfg(test)]
pub(crate) fn reset_reconcile_counters() {
    FULL_RECONCILE_CALLS_2D.with(|c| c.set(0));
    FAST_SKIP_RECONCILE_CALLS_2D.with(|c| c.set(0));
    INCREMENTAL_RECONCILE_CALLS_2D.with(|c| c.set(0));
    INCREMENTAL_RECONCILE_BODIES_2D.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn reconcile_counters() -> (usize, usize) {
    (
        FULL_RECONCILE_CALLS_2D.with(std::cell::Cell::get),
        FAST_SKIP_RECONCILE_CALLS_2D.with(std::cell::Cell::get),
    )
}

#[cfg(test)]
pub(crate) fn incremental_reconcile_counters() -> (usize, usize) {
    (
        INCREMENTAL_RECONCILE_CALLS_2D.with(std::cell::Cell::get),
        INCREMENTAL_RECONCILE_BODIES_2D.with(std::cell::Cell::get),
    )
}

fn stamp_reconciled(world: &EngineWorld) {
    if let Some(state) = world.resource::<PhysicsState>() {
        state.stamp_reconciled(world);
    }
}

/// Apply collected removals, rebuilds, and in-place updates onto 2D `PhysicsState`.
/// Returns `(structural_change, legacy_material_dirty)`.
fn apply_reconcile_changes_2d(
    world: &mut EngineWorld,
    removed: &mut Vec<String>,
    rebuilds: &mut Vec<RebuildBody>,
    updates: &mut Vec<UpdateBody>,
) -> Result<(bool, bool), String> {
    if removed.is_empty() && rebuilds.is_empty() && updates.is_empty() {
        if world.resource::<PhysicsState>().is_none() {
            return Err("2D physics plugin is not installed".into());
        }
        return Ok((false, false));
    }
    let mut legacy_material_dirty = false;
    let state = world
        .resource_mut::<PhysicsState>()
        .ok_or("2D physics plugin is not installed")?;
    let structural_change = !removed.is_empty() || !rebuilds.is_empty();
    let static_pose_changed = !structural_change
        && updates.iter().any(|u| {
            u.pose.is_some()
                && state.links.entries()[u.link_idx].value.config.kind == BodyKind2d::Fixed
        });
    if structural_change || static_pose_changed {
        state.invalidate_query_cache();
        state.invalidate_character_cache();
        state.invalidate_top_down_cache();
    }
    if structural_change {
        state.invalidate_body_index();
        state.material_links_valid = false;
        state.motor_counts_valid = false;
    }
    let saved_pairs =
        if structural_change && (!state.contacts.is_empty() || !state.sensors.is_empty()) {
            Some(state.snapshot_contact_ids())
        } else {
            None
        };
    let mut rebuilt_dropped = Vec::new();
    for id in removed.drain(..) {
        let old = state.links.remove(&id).unwrap();
        state.world.remove_body(old.body);
    }
    for RebuildBody {
        id,
        handle: entity_handle,
        generation,
        local,
        parent,
        transform,
        config,
        collider,
        tiles,
        character,
        motor,
        platform,
        top_down,
        top_down_motor,
        pose_changed,
        incarnation_changed,
    } in rebuilds.drain(..)
    {
        if parent.is_some() {
            state.has_parented_links = true;
        }
        let pose = state
            .links
            .get(&id)
            .filter(|_| !pose_changed)
            .map(|l| *state.world.bodies[l.body].position())
            .unwrap_or_else(|| geometry::pose(&transform));
        if let Some(old) = state.links.remove(&id) {
            state.world.remove_body(old.body);
            rebuilt_dropped.push(id.clone());
        } else if incarnation_changed {
            rebuilt_dropped.push(id.clone());
        }
        let body = RigidBodyBuilder::new(state::body_kind(
            &config,
            character.is_some() || top_down.is_some(),
        ))
        .pose(pose)
        .linvel(Vector::from_array(config.velocity))
        .angvel(config.angular_velocity)
        .locked_axes(state::locked_axes(&config))
        .gravity_scale(config.gravity_scale)
        .ccd_enabled(true);
        let shape = geometry::collision_shape(&collider, &transform, tiles.as_ref())?
            .mass(config.mass)
            .friction(collider.friction)
            .restitution(collider.restitution)
            .sensor(collider.sensor)
            .active_events(ActiveEvents::COLLISION_EVENTS)
            .collision_groups(geometry::groups(&collider))
            .active_collision_types(ActiveCollisionTypes::all());
        let (body, handle) = state.world.insert(body, shape);
        let inserted = &state.world.colliders[handle];
        let shape_proof = state::TransientShapeProof::new(
            inserted.shared_shape().clone(),
            inserted.mass_properties(),
            &config,
            &collider,
            &transform,
            tiles.is_some(),
            None,
        );
        if motor.is_some() || top_down_motor.is_some() {
            state.no_motor_links = false;
        }
        state.links.insert_with_handle(
            id,
            Some(entity_handle),
            BodyLink {
                enabled: true,
                generation,
                body,
                collider: handle,
                config,
                motion_settings: None,
                mass_properties: None,
                physics_material: None,
                collider_config: collider,
                world_template: transform,
                last_local: local,
                parent_matrix: parent,
                tiles,
                character,
                motor,
                platform,
                top_down,
                top_down_motor,
                shape_proof,
                last_body_pose_bits: None,
            },
        );
    }
    if let Some((saved_contacts, saved_sensors)) = saved_pairs {
        state.restore_contact_ids(saved_contacts, saved_sensors, &|id| {
            rebuilt_dropped.iter().any(|r| r == id)
        });
    }
    for UpdateBody {
        handle,
        link_idx,
        pose,
        velocity,
        angular_velocity,
        config,
        collider_config,
        last_local,
        parent_matrix,
        world_template,
        character,
        motor,
        top_down,
        top_down_motor,
    } in updates.drain(..)
    {
        if parent_matrix.as_ref().is_some_and(Option::is_some) {
            state.has_parented_links = true;
        }
        if motor.as_ref().is_some_and(Option::is_some)
            || top_down_motor.as_ref().is_some_and(Option::is_some)
        {
            state.no_motor_links = false;
        }
        if motor.is_some() || top_down_motor.is_some() {
            state.motor_counts_valid = false;
        }
        let link = if !structural_change {
            &mut state.links.get_index_mut(link_idx).value
        } else {
            state
                .links
                .get_by_handle_scan_mut(handle)
                .expect("reconciled 2D physics link by handle")
        };
        if pose.is_some() || velocity.is_some() || angular_velocity.is_some() {
            let body = &mut state.world.bodies[link.body];
            if let Some(pose) = pose {
                body.set_position(pose, true);
                link.last_body_pose_bits = None;
            }
            if let Some(velocity) = velocity {
                body.set_linvel(Vector::from_array(velocity), true);
            }
            if let Some(angular_velocity) = angular_velocity {
                body.set_angvel(angular_velocity, true);
            }
        }
        if let Some(character) = character {
            link.character = character;
        }
        if let Some(motor) = motor {
            link.motor = motor;
        }
        if let Some(top_down) = top_down {
            link.top_down = top_down;
        }
        if let Some(top_down_motor) = top_down_motor {
            link.top_down_motor = top_down_motor;
        }
        if let Some(config) = config {
            link.config = config;
        }
        if let Some(ref next_collider) = collider_config
            && (next_collider.friction != link.collider_config.friction
                || next_collider.restitution != link.collider_config.restitution)
        {
            legacy_material_dirty = true;
        }
        if let Some(collider_config) = collider_config {
            link.collider_config = collider_config;
        }
        if let Some(last_local) = last_local {
            link.last_local = last_local;
            link.last_body_pose_bits = None;
        }
        if let Some(parent_matrix) = parent_matrix {
            link.parent_matrix = parent_matrix;
            link.last_body_pose_bits = None;
        }
        if let Some(world_template) = world_template {
            link.world_template = world_template;
            link.last_body_pose_bits = None;
        }
        let updated_body = link.body;
        state.mark_body_dirty(updated_body);
    }
    Ok((structural_change, legacy_material_dirty))
}

/// O(k) incremental 2D reconciliation over the `k <= 512` dirty handles logged since
/// `since_epoch`. Returns `Ok(true)` when reconciliation completed incrementally, or
/// `Ok(false)` to fall back seamlessly to full O(N) reconciliation.
fn try_reconcile_incremental_2d(world: &mut EngineWorld, since_epoch: u64) -> Result<bool, String> {
    let has_tiles = world.has_component_type::<TileCollider2d>();
    let has_character = world.has_component_type::<CharacterController2d>();
    let has_motor = world.has_component_type::<CharacterMotor2d>();
    let has_platform = world.has_component_type::<CharacterPlatform2d>();
    let has_top_down = world.has_component_type::<TopDownController2d>();
    let has_top_down_motor = world.has_component_type::<TopDownMotor2d>();
    let has_motion_settings = world.has_component_type::<BodyMotionSettings2d>();
    let has_mass_properties = world.has_component_type::<BodyMassProperties2d>();
    let has_physics_material = world.has_component_type::<PhysicsMaterial2d>();
    let has_joints = world.has_component_type::<PhysicsJoint2d>();
    let has_activation = world.has_activation_overrides();

    let (mut dirty_links, mut rebuilds, mut updates, mut removed) =
        SIMULATION_SCRATCH_2D.with(|cell| {
            cell.try_borrow_mut()
                .map(|mut s| {
                    (
                        std::mem::take(&mut s.reconcile_dirty_links),
                        std::mem::take(&mut s.reconcile_rebuilds),
                        std::mem::take(&mut s.reconcile_updates),
                        std::mem::take(&mut s.reconcile_removed),
                    )
                })
                .unwrap_or_default()
        });
    dirty_links.clear();
    rebuilds.clear();
    updates.clear();
    removed.clear();

    let mut need_motion_settings = false;
    let mut need_mass_properties = false;
    let mut need_material = false;
    let mut need_joints = false;
    let mut need_activation = false;

    let collect_res: Result<bool, String> = (|| {
        let Some(dirty_entries) = world.physics2d_dirty_handles_since(since_epoch) else {
            return Ok(false);
        };
        let Some(prev_state) = world.resource::<PhysicsState>() else {
            return Ok(false);
        };
        for &(_, handle) in dirty_entries {
            if let Some(link_idx) = prev_state.links.index_by_handle_trusted(handle) {
                if prev_state.links.entries()[link_idx].handle != Some(handle) {
                    return Ok(false);
                }
                dirty_links.push((link_idx, handle));
            } else {
                if prev_state.has_parented_links {
                    return Ok(false);
                }
                let Some(view) = world.entity_view_by_handle(handle) else {
                    return Ok(false);
                };
                if view.get::<RigidBody2d>().is_some()
                    || view.get::<Collider2d>().is_some()
                    || (has_tiles && view.get::<TileCollider2d>().is_some())
                    || (has_character && view.get::<CharacterController2d>().is_some())
                    || (has_motor && view.get::<CharacterMotor2d>().is_some())
                    || (has_platform && view.get::<CharacterPlatform2d>().is_some())
                    || (has_top_down && view.get::<TopDownController2d>().is_some())
                    || (has_top_down_motor && view.get::<TopDownMotor2d>().is_some())
                    || (has_joints && view.get::<PhysicsJoint2d>().is_some())
                    || (has_motion_settings && view.get::<BodyMotionSettings2d>().is_some())
                    || (has_mass_properties && view.get::<BodyMassProperties2d>().is_some())
                    || (has_physics_material && view.get::<PhysicsMaterial2d>().is_some())
                {
                    return Ok(false);
                }
            }
        }
        // Sort by ascending `link_idx` (UUID order) for bit-exact Rapier parity vs full reconcile.
        dirty_links.sort_unstable_by_key(|&(idx, _)| idx);
        dirty_links.dedup_by_key(|(idx, _)| *idx);

        let has_any_optional = has_tiles
            || has_character
            || has_motor
            || has_platform
            || has_top_down
            || has_top_down_motor;

        for &(link_idx, handle) in &dirty_links {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return Ok(false);
            };
            let Some(config) = view.get::<RigidBody2d>() else {
                return Ok(false);
            };
            let id = view.id();
            let entry = &prev_state.links.entries()[link_idx];
            if entry.id != id {
                return Ok(false);
            }
            let prev = &entry.value;
            let local = view
                .get::<Transform>()
                .ok_or("2D body requires transform")?;
            let collider = view
                .get::<Collider2d>()
                .ok_or("2D body requires collider")?;

            if has_motion_settings && view.get::<BodyMotionSettings2d>().is_some() {
                need_motion_settings = true;
            }
            if has_mass_properties && view.get::<BodyMassProperties2d>().is_some() {
                need_mass_properties = true;
            }
            if has_physics_material && view.get::<PhysicsMaterial2d>().is_some() {
                need_material = true;
            }
            if has_joints && view.get::<PhysicsJoint2d>().is_some() {
                need_joints = true;
            }
            if has_activation && view.get::<engine_core::activation::Activation>().is_some() {
                need_activation = true;
            }

            if prev.parent_matrix.is_none()
                && prev.shape_proof.is_valid()
                && prev.tiles.is_none()
                && prev.character.is_none()
                && prev.motor.is_none()
                && prev.platform.is_none()
                && prev.top_down.is_none()
                && prev.top_down_motor.is_none()
                && (!has_any_optional
                    || ((!has_tiles || view.get::<TileCollider2d>().is_none())
                        && (!has_character || view.get::<CharacterController2d>().is_none())
                        && (!has_motor || view.get::<CharacterMotor2d>().is_none())
                        && (!has_platform || view.get::<CharacterPlatform2d>().is_none())
                        && (!has_top_down || view.get::<TopDownController2d>().is_none())
                        && (!has_top_down_motor || view.get::<TopDownMotor2d>().is_none())))
                && same_transform(&prev.last_local, local)
                && same_rigid_body(&prev.config, config)
                && same_collider(&prev.collider_config, collider)
            {
                continue;
            }

            let parent = if prev.parent_matrix.is_none() {
                None
            } else if view.parent().is_some() {
                geometry::parent(world, id)?
            } else {
                None
            };
            let transform = if prev.last_local == *local && prev.parent_matrix == parent {
                Cow::Borrowed(&prev.world_template)
            } else {
                Cow::Owned(geometry::world_transform(local, parent)?)
            };
            if !same_rigid_body(&prev.config, config) {
                crate::types::validate_body(config)?;
            }
            if !same_collider(&prev.collider_config, collider) {
                crate::types::validate_collider(collider)?;
            }
            let unchanged_geometry = prev.collider_config.shape == collider.shape
                && prev.collider_config.vertices == collider.vertices
                && prev.collider_config.parts == collider.parts
                && prev.world_template.scale == transform.scale;
            if unchanged_geometry {
                if !prev.shape_proof.is_valid() {
                    geometry::validate_shape_header(collider, &transform)?;
                }
            } else {
                geometry::validate_shape(collider, &transform)?;
            }
            let tiles = if has_tiles {
                view.get::<TileCollider2d>()
            } else {
                None
            };
            let character = if has_character {
                view.get::<CharacterController2d>()
            } else {
                None
            };
            let motor = if has_motor {
                view.get::<CharacterMotor2d>()
            } else {
                None
            };
            let platform = if has_platform {
                view.get::<CharacterPlatform2d>()
            } else {
                None
            };
            let top_down = if has_top_down {
                view.get::<TopDownController2d>()
            } else {
                None
            };
            let top_down_motor = if has_top_down_motor {
                view.get::<TopDownMotor2d>()
            } else {
                None
            };
            crate::top_down::validate_membership_flags(
                top_down.is_some(),
                top_down_motor.is_some(),
                character.is_some() || motor.is_some() || platform.is_some() || tiles.is_some(),
            )?;
            if let Some(control) = top_down {
                crate::top_down::validate_geometry(control, config, collider, &transform)?;
                crate::top_down::validate_motor(top_down_motor.unwrap())?;
                if prev.top_down.is_some() && prev.config.velocity != config.velocity {
                    return Err(
                        "Use TopDownMotor2d intent instead of editing top-down rigid-body velocity"
                            .into(),
                    );
                }
            }
            if character.is_some() != motor.is_some() {
                return Err("2D character controller and motor require each other".into());
            }
            if let Some(motor) = motor {
                crate::character::validate_motor(motor)?;
            }
            if let Some(tile) = tiles {
                crate::tiles::validate_geometry(tile, config, collider, &transform)?;
                // Tile cell counts can change in-place; fall back to verify scene-wide cell cap.
                if prev
                    .tiles
                    .as_ref()
                    .is_none_or(|old| old.cells.len() != tile.cells.len())
                {
                    return Ok(false);
                }
            }
            if let Some(control) = character {
                crate::character::validate_geometry(control, config, collider, &transform)?;
            }
            if let Some(policy) = platform {
                if tiles.is_some() || character.is_some() || motor.is_some() {
                    return Err(
                        "2D character platforms cannot share an entity with tiles or characters"
                            .into(),
                    );
                }
                crate::platform::validate_motion(policy, config, collider, &transform)?;
            }
            let generation = prev.generation;
            let rebuild = prev.config.kind != config.kind
                || prev.config.mass != config.mass
                || prev.config.gravity_scale != config.gravity_scale
                || prev.config.lock_rotation != config.lock_rotation
                || prev.collider_config.shape != collider.shape
                || prev.collider_config.vertices != collider.vertices
                || prev.collider_config.parts != collider.parts
                || prev.collider_config.sensor != collider.sensor
                || prev.collider_config.memberships != collider.memberships
                || prev.collider_config.filter != collider.filter
                || prev.tiles.as_ref() != tiles
                || prev.platform.as_ref() != platform
                || prev.character.is_some() != character.is_some()
                || prev.top_down.is_some() != top_down.is_some()
                || prev.world_template.scale != transform.scale;
            let pose_changed = prev.last_local.translation != local.translation
                || prev.last_local.rotation != local.rotation
                || prev.parent_matrix != parent;
            if rebuild {
                rebuilds.push(RebuildBody {
                    id: id.to_owned(),
                    handle,
                    generation,
                    local: local.clone(),
                    parent,
                    transform: transform.into_owned(),
                    config: config.clone(),
                    collider: collider.clone(),
                    tiles: tiles.cloned(),
                    character: character.cloned(),
                    motor: motor.cloned(),
                    platform: platform.cloned(),
                    top_down: top_down.cloned(),
                    top_down_motor: top_down_motor.cloned(),
                    pose_changed,
                    incarnation_changed: false,
                });
            } else {
                let vel_changed = prev.config.velocity != config.velocity;
                let angvel_changed = prev.config.angular_velocity != config.angular_velocity;
                let config_changed = !same_rigid_body(&prev.config, config);
                let collider_changed = !same_collider(&prev.collider_config, collider);
                let local_changed = !same_transform(&prev.last_local, local);
                let parent_changed = prev.parent_matrix != parent;
                let template_changed = !same_transform(&prev.world_template, &transform);
                let character_changed = prev.character.as_ref() != character;
                let motor_changed = prev.motor.as_ref() != motor;
                let top_down_changed = prev.top_down.as_ref() != top_down;
                let top_down_motor_changed = prev.top_down_motor.as_ref() != top_down_motor;
                if pose_changed
                    || vel_changed
                    || angvel_changed
                    || config_changed
                    || collider_changed
                    || local_changed
                    || parent_changed
                    || template_changed
                    || character_changed
                    || motor_changed
                    || top_down_changed
                    || top_down_motor_changed
                {
                    updates.push(UpdateBody {
                        handle,
                        link_idx,
                        pose: pose_changed.then(|| geometry::pose(&transform)),
                        velocity: vel_changed.then_some(config.velocity),
                        angular_velocity: angvel_changed.then_some(config.angular_velocity),
                        config: config_changed.then(|| config.clone()),
                        collider_config: collider_changed.then(|| collider.clone()),
                        last_local: local_changed.then(|| local.clone()),
                        parent_matrix: parent_changed.then_some(parent),
                        world_template: template_changed.then(|| transform.into_owned()),
                        character: character_changed.then(|| character.cloned()),
                        motor: motor_changed.then(|| motor.cloned()),
                        top_down: top_down_changed.then(|| top_down.cloned()),
                        top_down_motor: top_down_motor_changed.then(|| top_down_motor.cloned()),
                    });
                }
            }
        }
        Ok(true)
    })();

    let scanned_bodies = dirty_links.len();
    match collect_res {
        Ok(true) => {}
        Ok(false) => {
            cap_vec_2d(&mut dirty_links, MAX_SCRATCH_CAP_2D);
            cap_vec_2d(&mut rebuilds, MAX_SCRATCH_CAP_2D);
            cap_vec_2d(&mut updates, MAX_SCRATCH_CAP_2D);
            cap_vec_2d(&mut removed, MAX_SCRATCH_CAP_2D);
            SIMULATION_SCRATCH_2D.with(|cell| {
                if let Ok(mut s) = cell.try_borrow_mut() {
                    s.reconcile_dirty_links = dirty_links;
                    s.reconcile_rebuilds = rebuilds;
                    s.reconcile_updates = updates;
                    s.reconcile_removed = removed;
                }
            });
            return Ok(false);
        }
        Err(err) => {
            cap_vec_2d(&mut dirty_links, MAX_SCRATCH_CAP_2D);
            cap_vec_2d(&mut rebuilds, MAX_SCRATCH_CAP_2D);
            cap_vec_2d(&mut updates, MAX_SCRATCH_CAP_2D);
            cap_vec_2d(&mut removed, MAX_SCRATCH_CAP_2D);
            SIMULATION_SCRATCH_2D.with(|cell| {
                if let Ok(mut s) = cell.try_borrow_mut() {
                    s.reconcile_dirty_links = dirty_links;
                    s.reconcile_rebuilds = rebuilds;
                    s.reconcile_updates = updates;
                    s.reconcile_removed = removed;
                }
            });
            return Err(err);
        }
    }

    let validate_res: Result<(), String> = (|| {
        if need_motion_settings {
            crate::motion_settings::validate_world(world)?;
        }
        if need_mass_properties {
            crate::mass_properties::validate_world(world)?;
        }
        if need_material {
            crate::material::validate_world(world)?;
        }
        if need_joints {
            crate::joints::validate_world(world)?;
        }
        Ok(())
    })();
    if let Err(err) = validate_res {
        cap_vec_2d(&mut dirty_links, MAX_SCRATCH_CAP_2D);
        cap_vec_2d(&mut rebuilds, MAX_SCRATCH_CAP_2D);
        cap_vec_2d(&mut updates, MAX_SCRATCH_CAP_2D);
        cap_vec_2d(&mut removed, MAX_SCRATCH_CAP_2D);
        SIMULATION_SCRATCH_2D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.reconcile_dirty_links = dirty_links;
                s.reconcile_rebuilds = rebuilds;
                s.reconcile_updates = updates;
                s.reconcile_removed = removed;
            }
        });
        return Err(err);
    }

    let apply_res = apply_reconcile_changes_2d(world, &mut removed, &mut rebuilds, &mut updates);
    cap_vec_2d(&mut dirty_links, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut rebuilds, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut updates, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut removed, MAX_SCRATCH_CAP_2D);
    SIMULATION_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.reconcile_dirty_links = dirty_links;
            s.reconcile_rebuilds = rebuilds;
            s.reconcile_updates = updates;
            s.reconcile_removed = removed;
        }
    });
    let (structural_change, legacy_material_dirty) = apply_res?;
    if structural_change {
        state::sync_physics_handles(world);
        if has_motion_settings {
            need_motion_settings = true;
        }
        if has_mass_properties {
            need_mass_properties = true;
        }
        if has_physics_material {
            need_material = true;
        }
        if has_joints {
            need_joints = true;
        }
        if has_activation {
            need_activation = true;
        }
    }
    if need_motion_settings {
        crate::motion_settings::reconcile(world)?;
    }
    if need_mass_properties {
        crate::mass_properties::reconcile(world)?;
    }
    if need_material || legacy_material_dirty {
        crate::material::reconcile(world, legacy_material_dirty)?;
    }
    if structural_change {
        crate::collision_exceptions::reconcile(world)?;
    }
    if world
        .resource::<PhysicsState>()
        .is_some_and(|s| !s.is_collider_index_valid())
        && let Some(state) = world.resource_mut::<PhysicsState>()
    {
        state.ensure_collider_index();
    }
    if need_activation {
        apply_activation(world);
    }
    if need_joints {
        crate::joints_backend::reconcile_validated(world)?;
        state::sync_physics_handles(world);
    }
    stamp_reconciled(world);
    #[cfg(test)]
    {
        INCREMENTAL_RECONCILE_CALLS_2D.with(|c| c.set(c.get() + 1));
        INCREMENTAL_RECONCILE_BODIES_2D.with(|c| c.set(c.get() + scanned_bodies));
    }
    let _ = scanned_bodies;
    Ok(true)
}

fn reconcile(world: &mut EngineWorld) -> Result<(), String> {
    crate::motion_settings::validate_world(world)?;
    crate::mass_properties::validate_world(world)?;
    crate::material::validate_world(world)?;
    crate::joints::validate_world(world)?;
    let has_tiles = world.has_component_type::<TileCollider2d>();
    let has_character = world.has_component_type::<CharacterController2d>();
    let has_motor = world.has_component_type::<CharacterMotor2d>();
    let has_platform = world.has_component_type::<CharacterPlatform2d>();
    let has_top_down = world.has_component_type::<TopDownController2d>();
    let has_top_down_motor = world.has_component_type::<TopDownMotor2d>();
    if !world.has_component_type::<RigidBody2d>()
        && !has_tiles
        && !has_character
        && !has_motor
        && !has_platform
        && !has_top_down
        && !has_top_down_motor
        && world
            .resource::<PhysicsState>()
            .is_some_and(|s| s.links.is_empty())
    {
        let p_epoch = world.presentation_epoch();
        let r_epoch = world.presentation_reset_epoch();
        let needs_epoch_update = world.resource::<PhysicsState>().is_some_and(|s| {
            !s.reconcile_epoch_valid
                || s.reconcile_presentation_epoch != p_epoch
                || s.reconcile_reset_epoch != r_epoch
                || !s.is_collider_index_valid()
        });
        if needs_epoch_update && let Some(state) = world.resource_mut::<PhysicsState>() {
            state.ensure_collider_index();
            state.reconcile_presentation_epoch = p_epoch;
            state.reconcile_reset_epoch = r_epoch;
            state.reconcile_epoch_valid = true;
        }
        return Ok(());
    }
    let character_count = if has_character {
        world.iter::<CharacterController2d>().count()
    } else {
        0
    };
    let top_down_count = if has_top_down {
        world.iter::<TopDownController2d>().count()
    } else {
        0
    };
    let tile_cell_count: usize = if has_tiles {
        world
            .iter::<TileCollider2d>()
            .map(|(_, tile)| tile.cells.len())
            .sum()
    } else {
        0
    };
    if character_count > crate::MAX_CHARACTERS2D
        || top_down_count > crate::MAX_TOP_DOWN_MOTORS2D
        || tile_cell_count > crate::MAX_SCENE_TILE_CELLS2D
    {
        return Err("2D physics scene capacity exceeded".into());
    }
    let has_orphan = (has_character
        && world
            .iter_views_with::<CharacterController2d>()
            .any(|(v, _)| v.get::<RigidBody2d>().is_none()))
        || (has_tiles
            && world
                .iter_views_with::<TileCollider2d>()
                .any(|(v, _)| v.get::<RigidBody2d>().is_none()))
        || (has_top_down
            && world
                .iter_views_with::<TopDownController2d>()
                .any(|(v, _)| v.get::<RigidBody2d>().is_none()))
        || (has_top_down_motor
            && world
                .iter_views_with::<TopDownMotor2d>()
                .any(|(v, _)| v.get::<RigidBody2d>().is_none()))
        || (has_motor
            && world
                .iter_views_with::<CharacterMotor2d>()
                .any(|(v, _)| v.get::<RigidBody2d>().is_none()))
        || (has_platform
            && world
                .iter_views_with::<CharacterPlatform2d>()
                .any(|(v, _)| v.get::<RigidBody2d>().is_none()));
    if has_orphan {
        return Err("2D controller/motor/tile/platform requires a rigid body".into());
    }
    state::sync_physics_handles(world);
    let (mut rebuilds, mut updates, mut removed) = SIMULATION_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.reconcile_rebuilds),
                    std::mem::take(&mut s.reconcile_updates),
                    std::mem::take(&mut s.reconcile_removed),
                )
            })
            .unwrap_or_default()
    });
    rebuilds.clear();
    updates.clear();
    removed.clear();
    let mut handles_drifted = false;
    let mut any_parented = false;
    let collect_res: Result<(), String> = (|| {
        let prev_state = world.resource::<PhysicsState>();
        let epoch_matches = prev_state.is_some_and(|s| {
            s.reconcile_epoch_valid
                && world.presentation_epoch() == s.reconcile_presentation_epoch
                && world.presentation_reset_epoch() == s.reconcile_reset_epoch
                && s.links.is_handle_index_valid()
        });
        let has_any_optional = has_tiles
            || has_character
            || has_motor
            || has_platform
            || has_top_down
            || has_top_down_motor;
        let mut body_count = 0usize;
        let mut matched_links = 0usize;
        for (view, config) in world.iter_views_with::<RigidBody2d>() {
            body_count += 1;
            if body_count > crate::MAX_BODIES2D {
                return Err("2D physics scene capacity exceeded".into());
            }
            let handle = view.handle();
            let id = view.id();
            let local = view
                .get::<Transform>()
                .ok_or("2D body requires transform")?;
            let (previous_idx, trusted_hit) = if epoch_matches {
                let s = prev_state.unwrap();
                if let Some(i) = s.links.index_by_handle_trusted(handle) {
                    (Some(i), true)
                } else {
                    (s.links.index_by_handle_checked(handle, id), false)
                }
            } else {
                (
                    prev_state.and_then(|s| s.links.index_by_handle_checked(handle, id)),
                    false,
                )
            };
            let previous = previous_idx.map(|i| {
                let entry = &prev_state.unwrap().links.entries()[i];
                if !trusted_hit && entry.handle != Some(handle) {
                    handles_drifted = true;
                }
                &entry.value
            });
            if previous.is_some() {
                matched_links += 1;
            }
            let collider = view
                .get::<Collider2d>()
                .ok_or("2D body requires collider")?;
            // Fast path for static / sleeping unchanged primitive bodies: when topology
            // epoch matches and all authored components are bit-identical to the already
            // validated BodyLink, skip generation lookup, parent resolution, shape
            // re-validation, and redundant rebuild/update comparisons.
            if trusted_hit
                && let Some(link) = previous
                && link.parent_matrix.is_none()
                && link.shape_proof.is_valid()
                && link.tiles.is_none()
                && link.character.is_none()
                && link.motor.is_none()
                && link.platform.is_none()
                && link.top_down.is_none()
                && link.top_down_motor.is_none()
                && (!has_any_optional
                    || ((!has_tiles || view.get::<TileCollider2d>().is_none())
                        && (!has_character || view.get::<CharacterController2d>().is_none())
                        && (!has_motor || view.get::<CharacterMotor2d>().is_none())
                        && (!has_platform || view.get::<CharacterPlatform2d>().is_none())
                        && (!has_top_down || view.get::<TopDownController2d>().is_none())
                        && (!has_top_down_motor || view.get::<TopDownMotor2d>().is_none())))
                && same_transform(&link.last_local, local)
                && same_rigid_body(&link.config, config)
                && same_collider(&link.collider_config, collider)
            {
                continue;
            }
            let parent = if trusted_hit && previous.is_some_and(|l| l.parent_matrix.is_none()) {
                None
            } else if view.parent().is_some() {
                geometry::parent(world, id)?
            } else {
                None
            };
            if parent.is_some() {
                any_parented = true;
            }
            // Keep exact cached dimensions/depth when exported local values are unchanged.
            // Repeated inverse/forward hierarchy transforms would otherwise drift.
            let transform = if let Some(link) =
                previous.filter(|link| link.last_local == *local && link.parent_matrix == parent)
            {
                Cow::Borrowed(&link.world_template)
            } else {
                Cow::Owned(geometry::world_transform(local, parent)?)
            };
            if previous.is_none_or(|l| !same_rigid_body(&l.config, config)) {
                crate::types::validate_body(config)?;
            }
            if previous.is_none_or(|l| !same_collider(&l.collider_config, collider)) {
                crate::types::validate_collider(collider)?;
            }
            let unchanged_geometry = previous.is_some_and(|l| {
                l.collider_config.shape == collider.shape
                    && l.collider_config.vertices == collider.vertices
                    && l.collider_config.parts == collider.parts
                    && l.world_template.scale == transform.scale
            });
            if unchanged_geometry {
                if previous.is_none_or(|l| !l.shape_proof.is_valid()) {
                    geometry::validate_shape_header(collider, &transform)?;
                }
            } else {
                geometry::validate_shape(collider, &transform)?;
            }
            let tiles = if has_tiles {
                view.get::<TileCollider2d>()
            } else {
                None
            };
            let character = if has_character {
                view.get::<CharacterController2d>()
            } else {
                None
            };
            let motor = if has_motor {
                view.get::<CharacterMotor2d>()
            } else {
                None
            };
            let platform = if has_platform {
                view.get::<CharacterPlatform2d>()
            } else {
                None
            };
            let top_down = if has_top_down {
                view.get::<TopDownController2d>()
            } else {
                None
            };
            let top_down_motor = if has_top_down_motor {
                view.get::<TopDownMotor2d>()
            } else {
                None
            };
            crate::top_down::validate_membership_flags(
                top_down.is_some(),
                top_down_motor.is_some(),
                character.is_some() || motor.is_some() || platform.is_some() || tiles.is_some(),
            )?;
            if let Some(control) = top_down {
                crate::top_down::validate_geometry(control, config, collider, &transform)?;
                crate::top_down::validate_motor(top_down_motor.unwrap())?;
                if previous.is_some_and(|link| {
                    link.top_down.is_some() && link.config.velocity != config.velocity
                }) {
                    return Err(
                        "Use TopDownMotor2d intent instead of editing top-down rigid-body velocity"
                            .into(),
                    );
                }
            }
            if character.is_some() != motor.is_some() {
                return Err("2D character controller and motor require each other".into());
            }
            if let Some(motor) = motor {
                crate::character::validate_motor(motor)?;
            }
            if let Some(tile) = tiles {
                crate::tiles::validate_geometry(tile, config, collider, &transform)?;
            }
            if let Some(control) = character {
                crate::character::validate_geometry(control, config, collider, &transform)?;
            }
            if let Some(policy) = platform {
                if tiles.is_some() || character.is_some() || motor.is_some() {
                    return Err(
                        "2D character platforms cannot share an entity with tiles or characters"
                            .into(),
                    );
                }
                crate::platform::validate_motion(policy, config, collider, &transform)?;
            }
            let generation = if trusted_hit {
                previous.unwrap().generation
            } else {
                view.generation()
            };
            let incarnation_changed = previous.is_some_and(|l| l.generation != generation);
            let rebuild = previous.is_none_or(|l| {
                l.generation != generation
                    || l.config.kind != config.kind
                    || l.config.mass != config.mass
                    || l.config.gravity_scale != config.gravity_scale
                    || l.config.lock_rotation != config.lock_rotation
                    || l.collider_config.shape != collider.shape
                    || l.collider_config.vertices != collider.vertices
                    || l.collider_config.parts != collider.parts
                    || l.collider_config.sensor != collider.sensor
                    || l.collider_config.memberships != collider.memberships
                    || l.collider_config.filter != collider.filter
                    || l.tiles.as_ref() != tiles
                    || l.platform.as_ref() != platform
                    || l.character.is_some() != character.is_some()
                    || l.top_down.is_some() != top_down.is_some()
                    || l.world_template.scale != transform.scale
            });
            let pose_changed = previous.is_none_or(|l| {
                l.generation != generation
                    || l.last_local.translation != local.translation
                    || l.last_local.rotation != local.rotation
                    || l.parent_matrix != parent
            });
            if rebuild {
                rebuilds.push(RebuildBody {
                    id: id.to_owned(),
                    handle,
                    generation,
                    local: local.clone(),
                    parent,
                    transform: transform.into_owned(),
                    config: config.clone(),
                    collider: collider.clone(),
                    tiles: tiles.cloned(),
                    character: character.cloned(),
                    motor: motor.cloned(),
                    platform: platform.cloned(),
                    top_down: top_down.cloned(),
                    top_down_motor: top_down_motor.cloned(),
                    pose_changed,
                    incarnation_changed,
                });
            } else {
                let prev = previous.unwrap();
                let link_idx = previous_idx.unwrap();
                let vel_changed = prev.config.velocity != config.velocity;
                let angvel_changed = prev.config.angular_velocity != config.angular_velocity;
                let config_changed = !same_rigid_body(&prev.config, config);
                let collider_changed = !same_collider(&prev.collider_config, collider);
                let local_changed = !same_transform(&prev.last_local, local);
                let parent_changed = prev.parent_matrix != parent;
                let template_changed = !same_transform(&prev.world_template, &transform);
                let character_changed = prev.character.as_ref() != character;
                let motor_changed = prev.motor.as_ref() != motor;
                let top_down_changed = prev.top_down.as_ref() != top_down;
                let top_down_motor_changed = prev.top_down_motor.as_ref() != top_down_motor;
                if pose_changed
                    || vel_changed
                    || angvel_changed
                    || config_changed
                    || collider_changed
                    || local_changed
                    || parent_changed
                    || template_changed
                    || character_changed
                    || motor_changed
                    || top_down_changed
                    || top_down_motor_changed
                {
                    updates.push(UpdateBody {
                        handle,
                        link_idx,
                        pose: pose_changed.then(|| geometry::pose(&transform)),
                        velocity: vel_changed.then_some(config.velocity),
                        angular_velocity: angvel_changed.then_some(config.angular_velocity),
                        config: config_changed.then(|| config.clone()),
                        collider_config: collider_changed.then(|| collider.clone()),
                        last_local: local_changed.then(|| local.clone()),
                        parent_matrix: parent_changed.then_some(parent),
                        world_template: template_changed.then(|| transform.into_owned()),
                        character: character_changed.then(|| character.cloned()),
                        motor: motor_changed.then(|| motor.cloned()),
                        top_down: top_down_changed.then(|| top_down.cloned()),
                        top_down_motor: top_down_motor_changed.then(|| top_down_motor.cloned()),
                    });
                }
            }
        }
        if let Some(state) = prev_state
            && matched_links < state.links.len()
        {
            removed.extend(
                state
                    .links
                    .entries()
                    .iter()
                    .filter(|entry| {
                        let live_by_handle = entry.handle.is_some_and(|h| {
                            world.entity_id(h) == Some(entry.id.as_str())
                                && world.get_by_handle::<RigidBody2d>(h).is_some()
                        });
                        !live_by_handle && world.get::<RigidBody2d>(&entry.id).is_none()
                    })
                    .map(|entry| entry.id.clone()),
            );
        }
        Ok(())
    })();
    if let Err(err) = collect_res {
        cap_vec_2d(&mut rebuilds, MAX_SCRATCH_CAP_2D);
        cap_vec_2d(&mut updates, MAX_SCRATCH_CAP_2D);
        cap_vec_2d(&mut removed, MAX_SCRATCH_CAP_2D);
        SIMULATION_SCRATCH_2D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.reconcile_rebuilds = rebuilds;
                s.reconcile_updates = updates;
                s.reconcile_removed = removed;
            }
        });
        return Err(err);
    }
    if handles_drifted {
        if let Some(state) = world.resource_mut::<PhysicsState>() {
            state.links.invalidate_handles();
            state.joints.invalidate_handles();
        }
        state::sync_physics_handles(world);
    }
    let apply_res = apply_reconcile_changes_2d(world, &mut removed, &mut rebuilds, &mut updates);
    cap_vec_2d(&mut rebuilds, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut updates, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut removed, MAX_SCRATCH_CAP_2D);
    SIMULATION_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.reconcile_rebuilds = rebuilds;
            s.reconcile_updates = updates;
            s.reconcile_removed = removed;
        }
    });
    let (_, legacy_material_dirty) = apply_res?;
    if world
        .resource::<PhysicsState>()
        .is_some_and(|s| s.has_parented_links != any_parented)
        && let Some(state) = world.resource_mut::<PhysicsState>()
    {
        state.has_parented_links = any_parented;
    }
    state::sync_physics_handles(world);
    crate::motion_settings::reconcile(world)?;
    crate::mass_properties::reconcile(world)?;
    crate::material::reconcile(world, legacy_material_dirty)?;
    crate::collision_exceptions::reconcile(world)?;
    if world
        .resource::<PhysicsState>()
        .is_some_and(|s| !s.is_collider_index_valid())
        && let Some(state) = world.resource_mut::<PhysicsState>()
    {
        state.ensure_collider_index();
    }
    apply_activation(world);
    let p_epoch = world.presentation_epoch();
    let r_epoch = world.presentation_reset_epoch();
    let needs_epoch_update = world.resource::<PhysicsState>().is_some_and(|s| {
        !s.reconcile_epoch_valid
            || s.reconcile_presentation_epoch != p_epoch
            || s.reconcile_reset_epoch != r_epoch
    });
    if needs_epoch_update && let Some(state) = world.resource_mut::<PhysicsState>() {
        state.reconcile_presentation_epoch = p_epoch;
        state.reconcile_reset_epoch = r_epoch;
        state.reconcile_epoch_valid = true;
    }
    Ok(())
}
fn same_float_bits(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits()
}

fn same_transform(a: &Transform, b: &Transform) -> bool {
    a.translation
        .iter()
        .zip(b.translation)
        .all(|(x, y)| same_float_bits(*x, y))
        && a.rotation
            .iter()
            .zip(b.rotation)
            .all(|(x, y)| same_float_bits(*x, y))
        && a.scale
            .iter()
            .zip(b.scale)
            .all(|(x, y)| same_float_bits(*x, y))
}

fn same_rigid_body(a: &RigidBody2d, b: &RigidBody2d) -> bool {
    a.kind == b.kind
        && same_float_bits(a.mass, b.mass)
        && same_float_bits(a.velocity[0], b.velocity[0])
        && same_float_bits(a.velocity[1], b.velocity[1])
        && same_float_bits(a.angular_velocity, b.angular_velocity)
        && same_float_bits(a.gravity_scale, b.gravity_scale)
        && a.lock_rotation == b.lock_rotation
}

fn pose_bits(pose: &Pose) -> [u32; 4] {
    [
        pose.translation.x.to_bits(),
        pose.translation.y.to_bits(),
        pose.rotation.re.to_bits(),
        pose.rotation.im.to_bits(),
    ]
}

fn publish(world: &mut EngineWorld, writeback_indices: Option<&[u32]>) -> Result<(), String> {
    let (mut motor_updates, mut top_down_motor_updates, mut updates) =
        SIMULATION_SCRATCH_2D.with(|cell| {
            cell.try_borrow_mut()
                .map(|mut s| {
                    (
                        std::mem::take(&mut s.motor_updates),
                        std::mem::take(&mut s.top_down_motor_updates),
                        std::mem::take(&mut s.publish_updates),
                    )
                })
                .unwrap_or_default()
        });
    motor_updates.clear();
    top_down_motor_updates.clear();
    let mut update_count = 0usize;
    let mut any_motor_links = false;
    let mut seen_motor = 0usize;
    let mut seen_top_down = 0usize;
    {
        let has_motor = world.has_component_type::<CharacterMotor2d>();
        let has_top_down_motor = world.has_component_type::<TopDownMotor2d>();
        let state = world.resource::<PhysicsState>().unwrap();
        if has_motor || has_top_down_motor || !state.no_motor_links {
            let mut seen_existing_motor = 0usize;
            if has_motor {
                for (handle, motor) in world.iter_handles::<CharacterMotor2d>() {
                    any_motor_links = true;
                    seen_motor += 1;
                    let idx = state.links.index_by_handle_trusted(handle).or_else(|| {
                        let id = world.entity_id(handle)?;
                        state.links.index_by_handle_checked(handle, id)
                    });
                    if let Some(idx) = idx {
                        let link = &state.links.entries()[idx].value;
                        if link.motor.is_some() {
                            seen_existing_motor += 1;
                        }
                        if link.motor.as_ref() != Some(motor) {
                            motor_updates.push((idx, Some(motor.clone())));
                        }
                    }
                }
            }
            let mut seen_existing_top_down = 0usize;
            if has_top_down_motor {
                for (handle, motor) in world.iter_handles::<TopDownMotor2d>() {
                    any_motor_links = true;
                    seen_top_down += 1;
                    let idx = state.links.index_by_handle_trusted(handle).or_else(|| {
                        let id = world.entity_id(handle)?;
                        state.links.index_by_handle_checked(handle, id)
                    });
                    if let Some(idx) = idx {
                        let link = &state.links.entries()[idx].value;
                        if link.top_down_motor.is_some() {
                            seen_existing_top_down += 1;
                        }
                        if link.top_down_motor.as_ref() != Some(motor) {
                            top_down_motor_updates.push((idx, Some(motor.clone())));
                        }
                    }
                }
            }
            // Only scan all links for removed motors when cached motor counts are
            // uninitialized or disagree with the active motor components.
            if !state.motor_counts_valid
                || seen_existing_motor != state.motor_link_count
                || seen_existing_top_down != state.top_down_motor_link_count
            {
                for (idx, entry) in state.links.entries().iter().enumerate() {
                    let link = &entry.value;
                    if link.motor.is_some()
                        && entry
                            .handle
                            .and_then(|h| world.get_by_handle::<CharacterMotor2d>(h))
                            .or_else(|| world.get::<CharacterMotor2d>(&entry.id))
                            .is_none()
                    {
                        motor_updates.push((idx, None));
                    }
                    if link.top_down_motor.is_some()
                        && entry
                            .handle
                            .and_then(|h| world.get_by_handle::<TopDownMotor2d>(h))
                            .or_else(|| world.get::<TopDownMotor2d>(&entry.id))
                            .is_none()
                    {
                        top_down_motor_updates.push((idx, None));
                    }
                }
            }
        }
    }
    {
        let state = world.resource_mut::<PhysicsState>().unwrap();
        let mut dirty_motor_links: Vec<u32> = Vec::new();
        for (idx, motor) in motor_updates.drain(..) {
            state.links.get_index_mut(idx).value.motor = motor;
            dirty_motor_links.push(idx as u32);
        }
        for (idx, motor) in top_down_motor_updates.drain(..) {
            state.links.get_index_mut(idx).value.top_down_motor = motor;
            dirty_motor_links.push(idx as u32);
        }
        state.no_motor_links = !any_motor_links;
        state.motor_link_count = seen_motor;
        state.top_down_motor_link_count = seen_top_down;
        state.motor_counts_valid = true;
        let mut sync_entry = |entry: &mut crate::link_map::LinkEntry<BodyLink>,
                              bodies: &RigidBodySet| {
            let link = &mut entry.value;
            let body = &bodies[link.body];
            let current_pose = body.position();
            let current_bits = pose_bits(current_pose);
            let transform_changed = if link.last_body_pose_bits == Some(current_bits) {
                false
            } else {
                let next_local = geometry::local_from_pose(
                    current_pose,
                    &link.world_template,
                    link.parent_matrix,
                );
                link.last_body_pose_bits = Some(current_bits);
                let changed = !same_transform(&link.last_local, &next_local);
                if changed {
                    link.last_local = next_local;
                }
                changed
            };
            let next_velocity = body.linvel().to_array();
            let next_angular_velocity = body.angvel();
            let body_changed = !same_float_bits(link.config.velocity[0], next_velocity[0])
                || !same_float_bits(link.config.velocity[1], next_velocity[1])
                || !same_float_bits(link.config.angular_velocity, next_angular_velocity);
            if body_changed {
                link.config.velocity = next_velocity;
                link.config.angular_velocity = next_angular_velocity;
            }
            if transform_changed || body_changed {
                let handle = entry
                    .handle
                    .expect("synced EntityHandle for live 2D physics body");
                push_publish_update_2d(
                    &mut updates,
                    &mut update_count,
                    handle,
                    transform_changed.then(|| link.last_local.clone()),
                    body_changed.then_some((next_velocity, next_angular_velocity)),
                );
            }
        };
        if let Some(indices) = writeback_indices {
            let bodies = &state.world.bodies;
            for &link_idx in indices {
                sync_entry(state.links.get_index_mut(link_idx as usize), bodies);
            }
            state.live_dirty_links.clear();
            state.live_dirty_links.extend_from_slice(indices);
            if !dirty_motor_links.is_empty() {
                state.live_dirty_links.extend_from_slice(&dirty_motor_links);
                state.live_dirty_links.sort_unstable();
                state.live_dirty_links.dedup();
            }
            if state
                .full_validated_once
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                state
                    .live_validate_armed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        } else {
            let bodies = &state.world.bodies;
            for entry in state.links.entries_mut() {
                sync_entry(entry, bodies);
            }
            state.writeback_synced = true;
            state.invalidate_live_validation();
        }
        // Flush teleports to collider world poses even before the first collision pass.
        state
            .world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut state.world.colliders);
        if let Some(indices) = writeback_indices {
            if !indices.is_empty() {
                state.update_query_cache_dynamic(Some(indices));
            }
        } else {
            state.update_query_cache_dynamic(None);
        }
    }
    let result: Result<(), String> = (|| {
        for slot in &mut updates[..update_count] {
            let handle = slot.handle;
            if let Some(transform) = slot.transform.take() {
                if let Some(current) = world.get_by_handle::<Transform>(handle) {
                    if !same_transform(current, &transform) {
                        if is_valid_transform_fast_2d(&transform) {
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
            if let Some((velocity, angular_velocity)) = slot.velocity.take() {
                if let Some(current) = world.get_by_handle::<RigidBody2d>(handle) {
                    let vel_differs = !same_float_bits(current.velocity[0], velocity[0])
                        || !same_float_bits(current.velocity[1], velocity[1])
                        || !same_float_bits(current.angular_velocity, angular_velocity);
                    if vel_differs {
                        let valid_vel = crate::types::bounded(velocity[0], -1000., 1000.)
                            && crate::types::bounded(velocity[1], -1000., 1000.)
                            && crate::types::bounded(angular_velocity, -1000., 1000.)
                            && (!current.lock_rotation || angular_velocity == 0.)
                            && (current.kind != BodyKind2d::Fixed
                                || (velocity == [0.; 2] && angular_velocity == 0.));
                        if valid_vel && crate::types::validate_body(current).is_ok() {
                            let body = world.get_mut_by_handle::<RigidBody2d>(handle).unwrap();
                            body.velocity = velocity;
                            body.angular_velocity = angular_velocity;
                        } else {
                            let mut next = current.clone();
                            next.velocity = velocity;
                            next.angular_velocity = angular_velocity;
                            let id = world.entity_id(handle).unwrap().to_owned();
                            world.insert(&id, next)?;
                        }
                    }
                } else if let Some((id, body)) = world.resource::<PhysicsState>().and_then(|s| {
                    let id = world.entity_id(handle)?;
                    s.links
                        .get_by_handle_checked(handle, id)
                        .map(|l| (id.to_owned(), l.config.clone()))
                }) {
                    world.insert(&id, body)?;
                }
            }
        }
        Ok(())
    })();
    cap_vec_2d(&mut motor_updates, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut top_down_motor_updates, MAX_SCRATCH_CAP_2D);
    if updates.len() > MAX_SCRATCH_CAP_2D {
        updates.truncate(MAX_SCRATCH_CAP_2D);
    }
    if updates.capacity() > MAX_SCRATCH_CAP_2D {
        updates.shrink_to(MAX_SCRATCH_CAP_2D);
    }
    SIMULATION_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.motor_updates = motor_updates;
            s.top_down_motor_updates = top_down_motor_updates;
            s.publish_updates = updates;
        }
    });
    if result.is_ok() {
        stamp_reconciled(world);
    }
    result
}
fn validated_gravity(world: &EngineWorld) -> Result<[f32; 2], String> {
    let settings = world
        .resource::<Physics2dSettings>()
        .ok_or("Missing 2D settings")?;
    crate::types::validate_settings(settings)?;
    Ok(settings.gravity)
}

/// Scene composition changes collider membership without advancing the solver.
/// Preserve surviving body poses and published receipts; no startup/tick callbacks.
pub(crate) fn reconcile_layers(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    reconcile(world)?;
    crate::joints_backend::reconcile_validated(world)?;
    state::sync_physics_handles(world);
    let state = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing 2D physics state")?;
    state.invalidate_live_validation();
    state.contacts_synced_live = false;
    state.writeback_synced = false;
    state.pending_removed_contacts.clear();
    state.pending_removed_sensors.clear();
    state
        .world
        .bodies
        .propagate_modified_body_positions_to_colliders(&mut state.world.colliders);
    state.invalidate_query_cache();
    state.invalidate_character_cache();
    state.invalidate_top_down_cache();
    crate::joints_backend::publish_status(world)?;
    stamp_reconciled(world);
    Ok(())
}

pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let gravity = validated_gravity(world)?;
    reconcile(world)?;
    crate::joints_backend::reconcile_validated(world)?;
    state::sync_physics_handles(world);
    {
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.world.gravity = Vector::from_array(gravity);
        state.pending_removed_contacts.clear();
        state.pending_removed_sensors.clear();
    }
    publish(world, None)?;
    crate::joints_backend::publish_status(world)?;
    stamp_reconciled(world);
    Ok(())
}
pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Trusted systems may use resource_mut/get_mut. Revalidate inputs before any
    // solver mutation, not only during the completed-world consistency check.
    crate::platformer_navigation::validate_submission(world, context.tick)?;
    let gravity = validated_gravity(world)?;
    #[cfg(test)]
    let force_full = FORCE_FULL_RECONCILE_2D.with(std::cell::Cell::get);
    #[cfg(not(test))]
    let force_full = false;
    let plan = if force_full {
        ReconcilePlan::Full
    } else {
        world
            .resource::<PhysicsState>()
            .map_or(ReconcilePlan::Full, |s| s.reconcile_plan(world))
    };
    let mut reconciled = false;
    match plan {
        ReconcilePlan::Skip => {
            crate::motion_settings::reconcile(world)?;
            #[cfg(test)]
            FAST_SKIP_RECONCILE_CALLS_2D.with(|c| c.set(c.get() + 1));
            reconciled = true;
        }
        ReconcilePlan::Incremental { since_epoch } => {
            if try_reconcile_incremental_2d(world, since_epoch)? {
                reconciled = true;
            }
        }
        ReconcilePlan::Full => {}
    }
    if !reconciled {
        #[cfg(test)]
        FULL_RECONCILE_CALLS_2D.with(|c| c.set(c.get() + 1));
        reconcile(world)?;
        crate::joints_backend::reconcile_validated(world)?;
        state::sync_physics_handles(world);
    }
    let forced = crate::body_controls::apply(world, context.dt)?;
    let mut kinematics = crate::kinematic_commands::apply(world, context.dt)?;
    crate::character::step(world, context)?;
    crate::top_down::step(world, context)?;
    let (
        mut events,
        mut awake_candidates,
        mut writeback_indices,
        mut delta_contacts,
        mut delta_sensors,
    ) = SIMULATION_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.step_events),
                    std::mem::take(&mut s.awake_candidates),
                    std::mem::take(&mut s.writeback_indices),
                    std::mem::take(&mut s.delta_contact_handles),
                    std::mem::take(&mut s.delta_sensor_handles),
                )
            })
            .unwrap_or_default()
    });
    events.clear();
    awake_candidates.clear();
    writeback_indices.clear();
    delta_contacts.clear();
    delta_sensors.clear();
    let full_writeback;
    {
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.ensure_collider_index();
        state.ensure_body_index();
        state.world.gravity = Vector::from_array(gravity);
        state.world.integration_parameters.dt = context.dt;
        awake_candidates.extend(state.world.islands.active_bodies());
        awake_candidates.append(&mut state.dirty_writeback_bodies);
        crate::joints_backend::begin_step(state);
        let collector =
            crate::kinematic_commands::StepEventCollector2d::new(delta_contacts, delta_sensors);
        crate::kinematic_commands::step_solver(state, &kinematics, context.dt, &collector);
        (delta_contacts, delta_sensors) = collector.into_inner();
        crate::body_controls::clear_transient(state, &forced);
        crate::kinematic_commands::finish(state, &mut kinematics);
        awake_candidates.extend(state.world.islands.active_bodies());
        awake_candidates.append(&mut state.dirty_writeback_bodies);
        full_writeback = !state.writeback_synced;
        if !full_writeback {
            for &body_handle in &awake_candidates {
                if let Some(link_idx) = state.link_index_of_body(body_handle) {
                    writeback_indices.push(link_idx);
                }
            }
            writeback_indices.sort_unstable();
            writeback_indices.dedup();
        }
        let need_full_contact_diff = !state.contacts_synced_live
            || !state.pending_removed_contacts.is_empty()
            || !state.pending_removed_sensors.is_empty();
        if !need_full_contact_diff {
            state::apply_delta_pairs(state, &delta_contacts, &delta_sensors, &mut events);
            state.contacts_dirty = !events.is_empty();
            state.contacts_delta_only = true;
        } else {
            state::diff_pairs(state, &mut events);
            state.contacts_synced_live = true;
            state.contacts_dirty = !events.is_empty();
            state.contacts_delta_only = false;
            state.live_dirty_contact_pairs.clear();
            state.live_dirty_sensor_pairs.clear();
        }
    }
    if let Some(plan) = kinematics {
        *world
            .resource_mut::<engine_core::kinematic_batches::KinematicBatches<2>>()
            .unwrap() = plan.batches.controls;
        *world
            .resource_mut::<engine_core::kinematic_commands::KinematicCommands<2>>()
            .unwrap() = plan.controls;
    }
    let result: Result<(), String> = (|| {
        crate::joints_backend::complete(world)?;
        crate::top_down::complete(world)?;
        publish(
            world,
            (!full_writeback).then_some(writeback_indices.as_slice()),
        )?;
        crate::joints_backend::publish_status(world)?;
        for (kind, (a, b)) in events.drain(..) {
            world.emit(kind, &a, Some(&b), kind);
        }
        Ok(())
    })();
    cap_vec_2d(&mut events, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut awake_candidates, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut writeback_indices, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut delta_contacts, MAX_SCRATCH_CAP_2D);
    cap_vec_2d(&mut delta_sensors, MAX_SCRATCH_CAP_2D);
    SIMULATION_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.step_events = events;
            s.awake_candidates = awake_candidates;
            s.writeback_indices = writeback_indices;
            s.delta_contact_handles = delta_contacts;
            s.delta_sensor_handles = delta_sensors;
        }
    });
    if result.is_ok() {
        stamp_reconciled(world);
    }
    result
}
/// Set world-space motion before `physics2d.step`. Fixed bodies reject motion.
pub fn set_velocity(
    world: &mut EngineWorld,
    id: &str,
    velocity: [f32; 2],
    angular_velocity: f32,
) -> Result<(), String> {
    if world.get::<CharacterController2d>(id).is_some() {
        return Err("Use CharacterMotor2d to control character velocity".into());
    }
    if world.get::<TopDownController2d>(id).is_some() {
        return Err("Use TopDownMotor2d to control top-down velocity".into());
    }
    let mut body = world
        .get::<RigidBody2d>(id)
        .ok_or("Unknown2D body")?
        .clone();
    body.velocity = velocity;
    body.angular_velocity = angular_velocity;
    world.insert(id, body)
}
/// Apply a world-space impulse at the center of mass before `physics2d.step`.
/// This explicit velocity edit preserves authored mass semantics and is checkpointed
/// with the body component; it creates no hidden command queue.
pub fn apply_impulse(world: &mut EngineWorld, id: &str, impulse: [f32; 2]) -> Result<(), String> {
    if !impulse
        .iter()
        .all(|v| crate::types::bounded(*v, -100000., 100000.))
    {
        return Err("2D impulse must be finite within +/-100000".into());
    }
    let mut body = world
        .get::<RigidBody2d>(id)
        .ok_or("Unknown2D body")?
        .clone();
    if body.kind != BodyKind2d::Dynamic {
        return Err("2D impulses require a dynamic body".into());
    }
    for (velocity, impulse) in body.velocity.iter_mut().zip(impulse) {
        *velocity += impulse / body.mass;
    }
    world.insert(id, body)
}

/// Apply a world-space impulse at a world-space point before `physics2d.step`.
/// Uses the current authored mass, collider geometry and pose, including edits
/// made earlier in this tick. A locked rotation retains zero angular velocity.
/// Both velocities are committed together through ordinary component validation;
/// there is no hidden command queue or partially applied invalid impulse.
pub fn apply_impulse_at_point(
    world: &mut EngineWorld,
    id: &str,
    impulse: [f32; 2],
    point: [f32; 2],
) -> Result<(), String> {
    if !impulse
        .iter()
        .chain(&point)
        .all(|value| crate::types::bounded(*value, -100000., 100000.))
    {
        return Err("2D impulse and world point must be finite within +/-100000".into());
    }
    let mut body = world
        .get::<RigidBody2d>(id)
        .ok_or("Unknown 2D body")?
        .clone();
    crate::types::validate_body(&body)?;
    if body.kind != BodyKind2d::Dynamic {
        return Err("2D impulses require a dynamic body".into());
    }
    let collider = world
        .get::<Collider2d>(id)
        .ok_or("2D body requires collider")?;
    crate::types::validate_collider(collider)?;
    let local = world
        .get::<Transform>(id)
        .ok_or("2D body requires transform")?;
    let parent = geometry::parent(world, id)?;
    let previous = world
        .resource::<PhysicsState>()
        .and_then(|state| state.links.get(id));
    let unchanged_pose =
        previous.filter(|link| link.last_local == *local && link.parent_matrix == parent);
    let transform = if let Some(link) = unchanged_pose {
        link.world_template.clone()
    } else {
        geometry::world_transform(local, parent)?
    };
    geometry::validate_shape(collider, &transform)?;
    let shape = geometry::collision_shape(collider, &transform, None)?.build();
    let mass = crate::mass_properties::resolve(
        shape.shared_shape(),
        body.mass,
        world.get::<crate::BodyMassProperties2d>(id),
    )?;
    let pose = unchanged_pose
        .and_then(|link| {
            world
                .resource::<PhysicsState>()?
                .world
                .bodies
                .get(link.body)
        })
        .map(|backend| *backend.position())
        .unwrap_or_else(|| geometry::pose(&transform));
    let lever = Vector::from_array(point) - pose * mass.local_com;
    if !body.lock_rotation {
        body.angular_velocity +=
            (lever.x * impulse[1] - lever.y * impulse[0]) * mass.inv_principal_inertia;
    }
    for (velocity, impulse) in body.velocity.iter_mut().zip(impulse) {
        *velocity += impulse / body.mass;
    }
    world.insert(id, body)
}

fn apply_activation(world: &mut EngineWorld) {
    let has_activation = world.has_activation_overrides();
    if !has_activation && world.resource::<PhysicsState>().unwrap().all_links_enabled {
        return;
    }
    let mut all_enabled = true;
    let mut changed = SIMULATION_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.activation_changes))
            .unwrap_or_default()
    });
    changed.clear();
    {
        let state = world.resource::<PhysicsState>().unwrap();
        for (idx, entry) in state.links.entries().iter().enumerate() {
            let link = &entry.value;
            let enabled = !has_activation
                || entry.handle.map_or_else(
                    || world.is_entity_active(&entry.id),
                    |h| {
                        world
                            .entity_view_by_handle(h)
                            .is_some_and(|v| v.is_active())
                    },
                );
            if !enabled {
                all_enabled = false;
            }
            if link.enabled != enabled
                || state.world.bodies[link.body].is_enabled() != enabled
                || state.world.colliders[link.collider].is_enabled() != enabled
            {
                changed.push((idx, enabled));
            }
        }
    }
    if changed.is_empty() {
        cap_vec_2d(&mut changed, MAX_SCRATCH_CAP_2D);
        SIMULATION_SCRATCH_2D.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                s.activation_changes = changed;
            }
        });
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.all_links_enabled = all_enabled;
        return;
    }
    let state = world.resource_mut::<PhysicsState>().unwrap();
    state.invalidate_query_cache();
    state.invalidate_character_cache();
    state.invalidate_top_down_cache();
    state.invalidate_live_validation();
    state.contacts_synced_live = false;
    for (idx, enabled) in changed.drain(..) {
        let link = &mut state.links.get_index_mut(idx).value;
        let body_handle = link.body;
        let solver_changed = state.world.bodies[body_handle].is_enabled() != enabled
            || state.world.colliders[link.collider].is_enabled() != enabled;
        if state.world.bodies[body_handle].is_enabled() != enabled {
            state.world.bodies[body_handle].set_enabled(enabled);
        }
        if state.world.colliders[link.collider].is_enabled() != enabled {
            state.world.colliders[link.collider].set_enabled(enabled);
        }
        if solver_changed {
            // Collider activation changes solver mass participation. Complete
            // this update at zero delta too, so saves have one canonical state.
            state.world.bodies[body_handle]
                .recompute_mass_properties_from_colliders(&state.world.colliders);
        }
        link.enabled = enabled;
        state.mark_body_dirty(body_handle);
    }
    state.all_links_enabled = all_enabled;
    cap_vec_2d(&mut changed, MAX_SCRATCH_CAP_2D);
    SIMULATION_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.activation_changes = changed;
        }
    });
}
