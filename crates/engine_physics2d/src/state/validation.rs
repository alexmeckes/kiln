//! Checkpoint and live-state validation for the 2D Rapier backend.
use super::pairs::pairs_match;
use super::{BACKEND, BodyLink, PhysicsState, body_kind};
use crate::{Collider2d, ColliderShape2d, Physics2dSettings, RigidBody2d, geometry, types::*};
use engine_core::{EngineWorld, Transform};
use rapier2d::parry::shape::Segment;
use rapier2d::prelude::*;

fn same_bits(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits()
}

fn segment_matches(a: &Segment, b: &Segment) -> bool {
    same_bits(a.a.x, b.a.x)
        && same_bits(a.a.y, b.a.y)
        && same_bits(a.b.x, b.b.x)
        && same_bits(a.b.y, b.b.y)
}

fn primitive_shape_matches(
    actual: &dyn Shape,
    config: &Collider2d,
    transform: &Transform,
) -> Option<bool> {
    let [width, height, _] = transform.scale;
    match config.shape {
        ColliderShape2d::Box => {
            let hx = width * 0.5;
            let hy = height * 0.5;
            Some(actual.as_cuboid().is_some_and(|cuboid| {
                same_bits(cuboid.half_extents.x, hx) && same_bits(cuboid.half_extents.y, hy)
            }))
        }
        ColliderShape2d::Circle => {
            let radius = width * 0.5;
            Some(
                actual
                    .as_ball()
                    .is_some_and(|ball| same_bits(ball.radius, radius)),
            )
        }
        ColliderShape2d::Capsule => {
            let expected =
                rapier2d::parry::shape::Capsule::new_y((height - width) * 0.5, width * 0.5);
            Some(actual.as_capsule().is_some_and(|capsule| {
                segment_matches(&capsule.segment, &expected.segment)
                    && same_bits(capsule.radius, expected.radius)
            }))
        }
        ColliderShape2d::Polygon | ColliderShape2d::Compound => None,
    }
}

pub(super) fn shape_matches(expected: &dyn Shape, actual: &dyn Shape) -> Option<bool> {
    if let Some(exp) = expected.as_cuboid() {
        return Some(actual.as_cuboid().is_some_and(|act| {
            same_bits(exp.half_extents.x, act.half_extents.x)
                && same_bits(exp.half_extents.y, act.half_extents.y)
        }));
    }
    if let Some(exp) = expected.as_ball() {
        return Some(
            actual
                .as_ball()
                .is_some_and(|act| same_bits(exp.radius, act.radius)),
        );
    }
    if let Some(exp) = expected.as_capsule() {
        return Some(actual.as_capsule().is_some_and(|act| {
            segment_matches(&exp.segment, &act.segment) && same_bits(exp.radius, act.radius)
        }));
    }
    if let Some(exp) = expected.as_segment() {
        return Some(
            actual
                .as_segment()
                .is_some_and(|act| segment_matches(exp, act)),
        );
    }
    None
}

fn same_integration_parameters(actual: &IntegrationParameters) -> Result<bool, String> {
    static DEFAULT_BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let expected = DEFAULT_BYTES.get_or_init(|| {
        postcard::to_allocvec(&IntegrationParameters::default())
            .expect("serializable default IntegrationParameters")
    });
    let mut actual_buf = [0u8; 256];
    match postcard::to_slice(actual, &mut actual_buf) {
        Ok(a) => Ok(a == expected.as_slice()),
        Err(_) => Ok(postcard::to_allocvec(actual).map_err(|e| e.to_string())? == *expected),
    }
}

#[derive(Default)]
struct ValidateScratch2d {
    epoch: u64,
    seen_bodies: Vec<u64>,
    seen_colliders: Vec<u64>,
}

impl ValidateScratch2d {
    fn begin(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.seen_bodies.fill(0);
            self.seen_colliders.fill(0);
            self.epoch = 1;
        }
        self.epoch
    }

    #[inline]
    fn mark(slots: &mut Vec<u64>, idx: usize, epoch: u64) -> bool {
        if idx >= slots.len() {
            slots.resize(idx + 1, 0);
        }
        if slots[idx] == epoch {
            false
        } else {
            slots[idx] = epoch;
            true
        }
    }
}

std::thread_local! {
    static VALIDATE_SCRATCH_2D: std::cell::RefCell<ValidateScratch2d> =
        std::cell::RefCell::new(ValidateScratch2d::default());
}

fn one_way_tile_exists(state: &PhysicsState, entity: &str, cell: [u32; 2]) -> bool {
    state
        .links
        .get(entity)
        .and_then(|link| link.tiles.as_ref())
        .and_then(|tiles| tiles.one_way_run(cell))
        .is_some()
}

fn validate_single_link(
    state: &PhysicsState,
    id: &String,
    link: &BodyLink,
    has_collision_exceptions: bool,
) -> Result<(), String> {
    let body = &state.world.bodies[link.body];
    let collider = &state.world.colliders[link.collider];
    crate::motion_settings::validate_backend(body, link.motion_settings.as_ref(), &link.config)?;
    validate_body(&link.config)?;
    validate_collider(&link.collider_config)?;
    let proof_mass = link.shape_proof.verify(collider, link);
    if proof_mass.is_some() {
        geometry::validate_shape_header(&link.collider_config, &link.world_template)?;
    } else {
        geometry::validate_shape(&link.collider_config, &link.world_template)?;
    }
    if let Some(matrix) = link.parent_matrix {
        geometry::validate_parent(glam::Mat4::from_cols_array_2d(&matrix))?;
    }
    if let Some(tile) = &link.tiles {
        crate::tiles::validate_geometry(
            tile,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
    }
    if link.character.is_some() != link.motor.is_some() {
        return Err("2D character state membership mismatch".into());
    }
    crate::top_down::validate_membership(
        &link.top_down,
        &link.top_down_motor,
        link.character.is_some()
            || link.motor.is_some()
            || link.platform.is_some()
            || link.tiles.is_some(),
    )?;
    if let Some(config) = &link.top_down {
        crate::top_down::validate_geometry(
            config,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
        crate::top_down::validate_motor(link.top_down_motor.as_ref().unwrap())?;
    }
    if let Some(policy) = &link.platform {
        if link.tiles.is_some() || link.character.is_some() || link.motor.is_some() {
            return Err("2D character platform state cannot contain tiles or characters".into());
        }
        crate::platform::validate_motion(
            policy,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
        let up = *body.rotation() * Vector::Y;
        if !policy.rotating && (up - Vector::Y).length_squared() > 1e-8 {
            return Err("2D platform checkpoint backend rotation must remain world-upright".into());
        }
    }
    if let Some(character) = &link.character {
        crate::character::validate_geometry(
            character,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
        crate::character::validate_motor(link.motor.as_ref().unwrap())?;
        let motor = link.motor.as_ref().unwrap();
        if let Some(pusher) = &motor.pushed_by
            && (pusher == id
                || state
                    .links
                    .get(pusher)
                    .is_none_or(|link| link.platform.is_none()))
        {
            return Err("Character push receipt requires a distinct live platform".into());
        }
        if let Some(support) = &motor.support
            && (support == id
                || !state.links.contains_key(support)
                || motor.ignored_platform.as_ref() == Some(support)
                || motor.blocked_platform.as_ref() == Some(support))
        {
            return Err(
                "2D character support must name a distinct existing physics body that is neither ignored nor blocked".into(),
            );
        }
        if let Some(cell) = motor.support_tile {
            let support = motor
                .support
                .as_ref()
                .ok_or("2D tile support requires a map UUID")?;
            if !one_way_tile_exists(state, support, cell) {
                return Err(
                    "2D tile support must name the first cell of an existing one-way run".into(),
                );
            }
        }
        if let Some(ignored) = &motor.ignored_tile
            && (ignored.entity == *id
                || !one_way_tile_exists(state, &ignored.entity, ignored.cell)
                // Ignoring one run must still allow support on a different
                // run or a solid cell of the same map.
                || (motor.support.as_ref() == Some(&ignored.entity)
                    && motor.support_tile == Some(ignored.cell)))
        {
            return Err("2D ignored tile must name a distinct map and the first cell of an existing one-way run that is not also the current support".into());
        }
        if let Some(ignored) = &motor.ignored_platform
            && (ignored == id
                || !state.links.get(ignored).is_some_and(|link| {
                    link.platform
                        .as_ref()
                        .is_some_and(|platform| platform.one_way)
                }))
        {
            return Err(
                "2D ignored platform must name a distinct existing one-way platform".into(),
            );
        }
        if let Some(blocked) = &motor.blocked_platform
            && (blocked == id
                || !state
                    .links
                    .get(blocked)
                    .is_some_and(|link| link.platform.is_some()))
        {
            return Err("2D blocked platform must name a distinct existing marked platform".into());
        }
    }
    crate::material::validate_backend(
        collider,
        link.collider_config.friction,
        link.collider_config.restitution,
        link.physics_material.as_ref(),
    )?;
    let (same_shape, expected_mass) = if let Some(expected_mass) = proof_mass {
        if let Some(settings) = &link.mass_properties {
            settings.validate()?;
        }
        (true, expected_mass)
    } else if link.tiles.is_none()
        && let Some(matches) = primitive_shape_matches(
            collider.shape(),
            &link.collider_config,
            &link.world_template,
        )
    {
        if matches {
            let expected_mass = crate::mass_properties::resolve(
                collider.shared_shape(),
                link.config.mass,
                link.mass_properties.as_ref(),
            )?;
            (true, expected_mass)
        } else {
            if let Some(settings) = &link.mass_properties {
                settings.validate()?;
            }
            (false, MassProperties::default())
        }
    } else {
        let expected = geometry::collision_shape(
            &link.collider_config,
            &link.world_template,
            link.tiles.as_ref(),
        )?
        .mass(link.config.mass)
        .build();
        let expected_mass = crate::mass_properties::resolve(
            expected.shared_shape(),
            link.config.mass,
            link.mass_properties.as_ref(),
        )?;
        let same_shape = match shape_matches(expected.shared_shape().as_ref(), collider.shape()) {
            Some(matched) => matched,
            None => {
                postcard::to_allocvec(expected.shared_shape()).map_err(|e| e.to_string())?
                    == postcard::to_allocvec(collider.shared_shape()).map_err(|e| e.to_string())?
            }
        };
        (same_shape, expected_mass)
    };
    let expected_hooks = if has_collision_exceptions {
        crate::collision_exceptions::active_hooks_for(state, id)
    } else {
        ActiveHooks::empty()
    };
    if !body.translation().is_finite()
        || body.translation().abs().max_element() > 100000.
        || !body.rotation().re.is_finite()
        || !body.rotation().im.is_finite()
        || (body.rotation().length_squared() - 1.).abs() > 0.001
        || body.linvel().to_array() != link.config.velocity
        || body.angvel() != link.config.angular_velocity
        || body.body_type()
            != body_kind(
                &link.config,
                link.character.is_some() || link.top_down.is_some(),
            )
        || body.gravity_scale() != link.config.gravity_scale
        || body.dominance_group() != 0
        || body.additional_solver_iterations() != 0
        || body.soft_ccd_prediction() != 0.
        || body.user_force() != Vector::ZERO
        || body.user_torque() != 0.
        || body.mass_properties().additional_local_mprops.is_some()
        || body.mass_properties().local_mprops
            != if link.enabled {
                expected_mass
            } else {
                MassProperties::default()
            }
        || body.is_enabled() != link.enabled
        || body.colliders() != [link.collider]
        || collider.parent() != Some(link.body)
        || collider.position_wrt_parent() != Some(&Pose::IDENTITY)
        || collider.position() != body.position()
        || !same_shape
        || collider.mass_properties() != expected_mass
        || collider.contact_skin() != 0.
        || collider.active_hooks() != expected_hooks
        || collider.active_events() != ActiveEvents::COLLISION_EVENTS
        || collider.contact_force_event_threshold() != 0.
        || collider.is_sensor() != link.collider_config.sensor
        || collider.is_enabled() != link.enabled
        || collider.collision_groups() != geometry::groups(&link.collider_config)
        || collider.solver_groups() != InteractionGroups::all()
        || collider.active_collision_types() != ActiveCollisionTypes::all()
        || link.last_local
            != geometry::local_from_pose(body.position(), &link.world_template, link.parent_matrix)
    {
        return Err(format!(
            "2D physics checkpoint backend disagrees with authored state: entity={id}, enabled={}, body_enabled={}, collider_enabled={}, mass_matches={}, pose_matches={}, local_pose_matches={}, collider_mass_matches={}, additional_mass={}",
            link.enabled,
            body.is_enabled(),
            collider.is_enabled(),
            body.mass_properties().local_mprops
                == if link.enabled {
                    expected_mass
                } else {
                    MassProperties::default()
                },
            collider.position() == body.position(),
            link.last_local
                == geometry::local_from_pose(
                    body.position(),
                    &link.world_template,
                    link.parent_matrix
                ),
            collider.mass_properties() == expected_mass,
            body.mass_properties().additional_local_mprops.is_some()
        ));
    }
    Ok(())
}

pub(crate) fn validate(state: &PhysicsState) -> Result<(), String> {
    crate::collision_exceptions::validate_applied(state)?;
    if state.backend() != BACKEND
        || state.links.len() > MAX_BODIES2D
        || state.world.bodies.len() != state.links.len()
        || state.world.colliders.len() != state.links.len()
        || state.world.multibody_joints.iter().next().is_some()
        || !state.world.soft_bodies.is_empty()
    {
        return Err("2D physics checkpoint backend/membership mismatch".into());
    }
    crate::joints_backend::validate_backend(state)?;
    if state.invalid_deserialized_pairs {
        return Err("2D physics checkpoint has invalid contact IDs".into());
    }
    let validate_pair_slice = |pairs: &[(u32, u32)]| -> Result<(), String> {
        let len = state.links.len() as u32;
        let mut prev: Option<(u32, u32)> = None;
        for &(a, b) in pairs {
            if a >= b || b >= len || prev.is_some_and(|p| p >= (a, b)) {
                return Err("2D physics checkpoint has invalid contact IDs".into());
            }
            prev = Some((a, b));
        }
        Ok(())
    };
    let has_collision_exceptions = !state.collision_exceptions.is_empty();
    if state
        .live_validate_armed
        .swap(false, std::sync::atomic::Ordering::Relaxed)
        && state
            .full_validated_once
            .load(std::sync::atomic::Ordering::Relaxed)
    {
        let entries = state.links.entries();
        for &link_idx in &state.live_dirty_links {
            let entry = entries
                .get(link_idx as usize)
                .ok_or("2D physics missing body link index")?;
            validate_single_link(state, &entry.id, &entry.value, has_collision_exceptions)?;
        }
        if state.contacts_dirty {
            validate_pair_slice(&state.contacts)?;
            validate_pair_slice(&state.sensors)?;
            if state.contacts_delta_only {
                for &(ia, ib) in &state.live_dirty_contact_pairs {
                    let c1 = entries
                        .get(ia as usize)
                        .ok_or("2D physics missing contact link index")?
                        .value
                        .collider;
                    let c2 = entries
                        .get(ib as usize)
                        .ok_or("2D physics missing contact link index")?
                        .value
                        .collider;
                    let active = state
                        .world
                        .contact_pair(c1, c2)
                        .is_some_and(|p| p.has_any_active_contact());
                    if state.contacts.binary_search(&(ia, ib)).is_ok() != active {
                        return Err(
                            "2D physics checkpoint contact cache disagrees with backend".into()
                        );
                    }
                }
                for &(ia, ib) in &state.live_dirty_sensor_pairs {
                    let c1 = entries
                        .get(ia as usize)
                        .ok_or("2D physics missing sensor link index")?
                        .value
                        .collider;
                    let c2 = entries
                        .get(ib as usize)
                        .ok_or("2D physics missing sensor link index")?
                        .value
                        .collider;
                    let active = state.world.intersection_pair(c1, c2) == Some(true);
                    if state.sensors.binary_search(&(ia, ib)).is_ok() != active {
                        return Err(
                            "2D physics checkpoint contact cache disagrees with backend".into()
                        );
                    }
                }
            } else if !pairs_match(state) {
                return Err("2D physics checkpoint contact cache disagrees with backend".into());
            }
        }
        return Ok(());
    }
    VALIDATE_SCRATCH_2D.with(|cell| -> Result<(), String> {
        let mut fallback = None;
        let mut borrow = cell.try_borrow_mut().ok();
        let scratch = match &mut borrow {
            Some(guard) => &mut **guard,
            None => fallback.insert(ValidateScratch2d::default()),
        };
        let epoch = scratch.begin();
        for link in state.links.values() {
            if state.world.bodies.get(link.body).is_none() {
                return Err("2D physics missing body handle".into());
            }
            if state.world.colliders.get(link.collider).is_none() {
                return Err("2D physics missing collider handle".into());
            }
            if !ValidateScratch2d::mark(
                &mut scratch.seen_bodies,
                link.body.into_raw_parts().0 as usize,
                epoch,
            ) || !ValidateScratch2d::mark(
                &mut scratch.seen_colliders,
                link.collider.into_raw_parts().0 as usize,
                epoch,
            ) {
                return Err("2D physics checkpoint has duplicate handles".into());
            }
        }
        Ok(())
    })?;
    for (id, link) in &state.links {
        validate_single_link(state, id, link, has_collision_exceptions)?;
    }
    validate_pair_slice(&state.contacts)?;
    validate_pair_slice(&state.sensors)?;
    if !pairs_match(state) {
        return Err("2D physics checkpoint contact cache disagrees with backend".into());
    }
    state
        .full_validated_once
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

pub(crate) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    crate::motion_settings::validate_world(world)?;
    crate::mass_properties::validate_world(world)?;
    crate::material::validate_world(world)?;
    crate::joints_backend::validate_restored(world)?;
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Missing 2D physics state")?;
    let settings = world
        .resource::<Physics2dSettings>()
        .ok_or("Missing 2D physics settings")?;
    if state.world.gravity != Vector::from_array(settings.gravity)
        || !same_integration_parameters(&state.world.integration_parameters)?
    {
        return Err("2D physics checkpoint simulation settings mismatch".into());
    }
    let has_motion = world.has_component_type::<crate::BodyMotionSettings2d>();
    let has_mass = world.has_component_type::<crate::BodyMassProperties2d>();
    let has_material = world.has_component_type::<crate::PhysicsMaterial2d>();
    let has_tiles = world.has_component_type::<crate::TileCollider2d>();
    let has_character = world.has_component_type::<crate::CharacterController2d>();
    let has_motor = world.has_component_type::<crate::CharacterMotor2d>();
    let has_platform = world.has_component_type::<crate::CharacterPlatform2d>();
    let has_top_down = world.has_component_type::<crate::TopDownController2d>();
    let has_top_down_motor = world.has_component_type::<crate::TopDownMotor2d>();
    let epoch_matches = state.reconcile_epoch_valid
        && world.presentation_epoch() == state.reconcile_presentation_epoch
        && world.presentation_reset_epoch() == state.reconcile_reset_epoch
        && state.links.is_handle_index_valid();
    let mut count = 0usize;
    for (view, body) in world.iter_views_with::<RigidBody2d>() {
        count += 1;
        let id = view.id();
        let link = if epoch_matches {
            state
                .links
                .index_by_handle_trusted(view.handle())
                .map(|i| &state.links.entries()[i].value)
                .or_else(|| state.links.get_by_handle_checked(view.handle(), id))
        } else {
            state.links.get_by_handle_checked(view.handle(), id)
        }
        .ok_or("2D physics checkpoint entity mismatch")?;
        if let Some(receipt) = link
            .top_down_motor
            .as_ref()
            .and_then(|motor| motor.receipt.as_ref())
            && (receipt.tick >= world.tick() || receipt.hits.iter().any(|hit| hit == id))
        {
            return Err("Top-down receipt clock or collision identity is inconsistent with the restored world".into());
        }
        let parent = if view.parent().is_some() {
            geometry::parent(world, id)?
        } else {
            None
        };
        if view.is_active() != link.enabled
            || view.generation() != link.generation
            || (if has_motion {
                view.get::<crate::BodyMotionSettings2d>()
            } else {
                None
            }) != link.motion_settings.as_ref()
            || (if has_mass {
                view.get::<crate::BodyMassProperties2d>()
            } else {
                None
            }) != link.mass_properties.as_ref()
            || (if has_material {
                view.get::<crate::PhysicsMaterial2d>()
            } else {
                None
            }) != link.physics_material.as_ref()
            || body != &link.config
            || view.get::<Collider2d>() != Some(&link.collider_config)
            || view.get::<Transform>() != Some(&link.last_local)
            || (if has_tiles {
                view.get::<crate::TileCollider2d>()
            } else {
                None
            }) != link.tiles.as_ref()
            || (if has_character {
                view.get::<crate::CharacterController2d>()
            } else {
                None
            }) != link.character.as_ref()
            || (if has_motor {
                view.get::<crate::CharacterMotor2d>()
            } else {
                None
            }) != link.motor.as_ref()
            || (if has_platform {
                view.get::<crate::CharacterPlatform2d>()
            } else {
                None
            }) != link.platform.as_ref()
            || (if has_top_down {
                view.get::<crate::TopDownController2d>()
            } else {
                None
            }) != link.top_down.as_ref()
            || (if has_top_down_motor {
                view.get::<crate::TopDownMotor2d>()
            } else {
                None
            }) != link.top_down_motor.as_ref()
            || parent != link.parent_matrix
        {
            return Err("2D physics checkpoint components disagree; schedule pose/config edits before physics2d.step".into());
        }
    }
    if count != state.links.len() {
        return Err("2D physics checkpoint scene membership mismatch; schedule body edits before physics2d.step".into());
    }
    Ok(())
}
