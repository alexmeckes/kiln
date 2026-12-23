//! Three explicit frames: reconciled geometry, swept support carry, then player
//! motion against the platforms' end-of-tick geometry. Rapier's implicit platform
//! friction is disabled in scratch queries so only explicit carry moves riders.
use super::{
    CharacterController2d, CharacterMotor2d, TileSupport2d, controller,
    queries::{QueryScene, Support},
};
use crate::state::PhysicsState;
use engine_core::{EngineWorld, TickContext};
use rapier2d::prelude::*;
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    static FORCE_SEQUENTIAL_CHARACTER_SWEEPS_2D: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_force_sequential_character_sweeps(force: bool) {
    FORCE_SEQUENTIAL_CHARACTER_SWEEPS_2D.with(|cell| cell.set(force));
}

#[cfg(test)]
fn force_sequential_character_sweeps() -> bool {
    FORCE_SEQUENTIAL_CHARACTER_SWEEPS_2D.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn force_sequential_character_sweeps() -> bool {
    false
}

struct CharacterStepScratch {
    inputs: Vec<(String, CharacterController2d, CharacterMotor2d)>,
    updates: Vec<(String, CharacterMotor2d, bool, bool, bool)>,
}

impl CharacterStepScratch {
    fn new() -> Self {
        Self {
            inputs: Vec::new(),
            updates: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        self.inputs.clear();
        if self.inputs.capacity() > crate::MAX_CHARACTERS2D {
            self.inputs.shrink_to(crate::MAX_CHARACTERS2D);
        }
        self.updates.clear();
        if self.updates.capacity() > crate::MAX_CHARACTERS2D {
            self.updates.shrink_to(crate::MAX_CHARACTERS2D);
        }
    }
}

thread_local! {
    static CHARACTER_STEP_SCRATCH: RefCell<CharacterStepScratch> =
        RefCell::new(CharacterStepScratch::new());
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

/// Relative continuous cast catches a prescribed platform crossing an airborne
/// capsule between query frames. Stable UUID order resolves equal impact times.
struct PlatformSweep<'a> {
    id: &'a str,
    position: &'a Pose,
    velocity: Vector,
    config: &'a CharacterController2d,
    dt: f32,
}

fn swept_push(
    physics: &PhysicsState,
    sweep: PlatformSweep<'_>,
    excluded: &std::collections::BTreeSet<(u32, u32)>,
    carrier: Option<ColliderHandle>,
    has_moving_platforms: bool,
) -> Result<Option<(String, Vector)>, String> {
    if !has_moving_platforms {
        return Ok(None);
    }
    let PlatformSweep {
        id,
        position,
        velocity,
        config,
        dt,
    } = sweep;
    let shape = physics.world.colliders[physics.links[id].collider].shape();
    use rapier2d::parry::query::{NonlinearRigidMotion, cast_shapes_nonlinear};
    let character = NonlinearRigidMotion::new(*position, Vector::ZERO, velocity, 0.);
    let character_groups = physics.world.colliders[physics.links[id].collider].collision_groups();
    let max_slope_y = (glam::Quat::from_rotation_z(config.max_slope_angle) * glam::Vec3::Y).y;
    let mut nearest: Option<(f32, &str, Vector)> = None;
    let mut character_bounds: Option<(Aabb, Aabb)> = None;
    for (platform_id, link) in &physics.links {
        let Some(policy) = &link.platform else {
            continue;
        };
        let body = &physics.world.bodies[link.body];
        let collider = &physics.world.colliders[link.collider];
        if carrier == Some(link.collider)
            || excluded.contains(&link.collider.into_raw_parts())
            || !body.is_kinematic()
            || (body.linvel() == Vector::ZERO && body.angvel() == 0.)
            || !collider.collision_groups().test(character_groups)
        {
            continue;
        }
        // Bound a rotating box by its circumcircle swept along the centre
        // path. Endpoint AABBs alone would omit part of the rotating arc.
        let end_position = body.predict_position_using_velocity(dt).translation;
        let radius = glam::Vec2::new(link.world_template.scale[0], link.world_template.scale[1])
            .length()
            * 0.5;
        let min = body.position().translation.min(end_position) - Vector::splat(radius);
        let max = body.position().translation.max(end_position) + Vector::splat(radius);
        let (start_bounds, end_bounds) = *character_bounds.get_or_insert_with(|| {
            (
                shape.compute_aabb(position),
                shape.compute_aabb(&(Pose::from_translation(velocity * dt) * *position)),
            )
        });
        if start_bounds.mins.min(end_bounds.mins).cmpgt(max).any()
            || start_bounds.maxs.max(end_bounds.maxs).cmplt(min).any()
        {
            continue;
        }
        let motion =
            NonlinearRigidMotion::new(*body.position(), Vector::ZERO, body.linvel(), body.angvel());
        let Some(hit) =
            cast_shapes_nonlinear(&motion, collider.shape(), &character, shape, 0., dt, false)
                .map_err(|_| "Unsupported platform relative cast")?
        else {
            continue;
        };
        let hit_pose = motion.position_at_time(hit.time_of_impact);
        let normal = hit_pose.rotation * hit.normal1;
        if policy.one_way && normal.y < max_slope_y {
            continue;
        }
        let end = body.predict_position_using_velocity(dt);
        let point = position.translation + velocity * hit.time_of_impact;
        let carried = end * (hit_pose.inverse() * point);
        let end_normal = end.rotation * hit.normal1;
        let correction = (carried - (position.translation + velocity * dt)).dot(end_normal);
        if correction <= 0. {
            continue;
        }
        let requested = end_normal * (correction + config.skin_width);
        if nearest
            .as_ref()
            .is_none_or(|old| hit.time_of_impact < old.0)
        {
            nearest = Some((hit.time_of_impact, platform_id.as_str(), requested));
        }
    }
    Ok(nearest.map(|(_, id, push)| (id.to_owned(), push)))
}

struct Movement {
    translation: Vector,
    support: Option<Support>,
    jumped: bool,
    dropped: bool,
}

struct MoveCharacterContext<'a> {
    physics: &'a PhysicsState,
    before: &'a QueryScene,
    after: &'a QueryScene,
    dt: f32,
    has_moving_platforms: bool,
}

fn move_character(
    ctx: &MoveCharacterContext<'_>,
    id: &str,
    config: &CharacterController2d,
    motor: &mut CharacterMotor2d,
) -> Result<Movement, String> {
    let MoveCharacterContext {
        physics,
        before,
        after,
        dt,
        has_moving_platforms,
    } = *ctx;
    let link = &physics.links[id];
    let shape = physics.world.colliders[link.collider].shape();
    let start = physics.world.bodies[link.body].position();
    let mut control = controller(config, link.world_template.scale[0]);
    motor.ignored_platform = retained_ignore(physics, &motor.ignored_platform, shape, start);
    motor.ignored_tile = before.retained_tile_ignore(&motor.ignored_tile, shape, start);
    motor.blocked_platform = retained_blocked(
        physics,
        &motor.blocked_platform,
        shape,
        start,
        config.skin_width,
    );
    let old_rising = motor.vertical_velocity > 0.;
    let mut initial_excluded = before.exclusions(shape, start, config, motor);
    if !physics.collision_exceptions.is_empty() {
        initial_excluded.extend(before.exception_handles(physics, id));
    }
    let initial_filter =
        |handle: ColliderHandle, _: &Collider| !initial_excluded.contains(&handle.into_raw_parts());
    let initial_queries = before.queries(physics, id, &initial_filter);
    let unpenetrated = control.move_shape(dt, &initial_queries, shape, start, Vector::ZERO, |_| {});
    let position = Pose::from_translation(unpenetrated.translation) * *start;
    let initial_support = before.support(&initial_queries, shape, &position, config);
    let dropped = motor.drop_through
        && initial_support
            .as_ref()
            .is_some_and(|ground| ground.one_way);
    let jumped =
        !dropped && motor.jump && initial_support.is_some() && motor.vertical_velocity <= 0.;
    if dropped {
        let ground = initial_support.as_ref().unwrap();
        if let Some(cell) = ground.tile {
            motor.ignored_tile = Some(TileSupport2d {
                entity: ground.id.clone(),
                cell,
            });
        } else {
            motor.ignored_platform = Some(ground.id.clone());
        }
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
    let new_rising = motor.vertical_velocity > 0.;
    let mut excluded = if !dropped && old_rising == new_rising {
        initial_excluded
    } else {
        let mut rebuilt = before.exclusions(shape, start, config, motor);
        if !physics.collision_exceptions.is_empty() {
            rebuilt.extend(before.exception_handles(physics, id));
        }
        rebuilt
    };
    if !physics.collision_exceptions.is_empty() {
        excluded.extend(after.exception_handles(physics, id));
        excluded.extend(crate::collision_exceptions::excluded_colliders(physics, id));
    }

    // Only explicit platform components participate in the carry contract.
    // Pre-step pose edits are teleports, never inferred platform displacement.
    let carrier = initial_support
        .as_ref()
        .filter(|_| !jumped && !dropped && motor.vertical_velocity <= 0.)
        .and_then(|ground| physics.links.get(&ground.id))
        .filter(|link| link.platform.is_some());
    let velocity = Vector::new(
        motor
            .desired_velocity
            .clamp(-config.max_speed, config.max_speed),
        motor.vertical_velocity,
    );
    let support_request = carrier.map_or(Vector::ZERO, |link| {
        let body = &physics.world.bodies[link.body];
        body.predict_position_using_velocity(dt)
            * (body.position().inverse() * position.translation)
            - position.translation
    });
    let push = swept_push(
        physics,
        PlatformSweep {
            id,
            position: &position,
            velocity: velocity + support_request / dt,
            config,
            dt,
        },
        &excluded,
        carrier.map(|link| link.collider),
        has_moving_platforms,
    )?;
    motor.pushed_by = push.as_ref().map(|(id, _)| id.clone());
    let push_link = push.as_ref().map(|(id, _)| &physics.links[id]);
    let requested = support_request + push.as_ref().map_or(Vector::ZERO, |(_, push)| *push);
    let carry_filter = |handle: ColliderHandle, _: &Collider| {
        !excluded.contains(&handle.into_raw_parts())
            && carrier.is_none_or(|link| link.collider != handle)
            && push_link.is_none_or(|link| link.collider != handle)
    };
    let carry_queries = before.queries(physics, id, &carry_filter);
    let mut carry_control = control;
    carry_control.autostep = None;
    carry_control.snap_to_ground = None;
    let carry = if requested == Vector::ZERO {
        Vector::ZERO
    } else {
        let body = carrier.map(|link| &physics.world.bodies[link.body]);
        let angle = if push.is_none() {
            body.map_or(0., |body| body.angvel().abs() * dt)
        } else {
            0.
        };
        // Bound arc/chord sagitta to a quarter of the character skin. The
        // skin margin makes straight segment sweeps conservative for the arc.
        let radius = body.map_or(0., |body| {
            (position.translation - body.position().translation).length()
        });
        let max_angle = if radius > 0. {
            (2. * config.skin_width / radius).sqrt().min(0.01)
        } else {
            0.01
        };
        let segments = (angle / max_angle).ceil().max(1.) as u32;
        if segments > 32 {
            return Err("Rotating platform carry exceeds32 arc segments per tick".into());
        }
        let mut carried = Vector::ZERO;
        for segment in 1..=segments {
            let desired = if segments == 1 {
                requested
            } else {
                let body = body.unwrap();
                body.predict_position_using_velocity(dt * segment as f32 / segments as f32)
                    * (body.position().inverse() * position.translation)
                    - position.translation
            };
            let pose = Pose::from_translation(carried) * position;
            let remaining = desired - carried;
            let moved = carry_control
                .move_shape(
                    dt / segments as f32,
                    &carry_queries,
                    shape,
                    &pose,
                    remaining,
                    |_| {},
                )
                .translation;
            carried += moved;
            if (remaining - moved).length_squared() > 1e-8 {
                break;
            }
        }
        carried
    };
    motor.requested_carry = requested.to_array();
    motor.applied_carry = carry.to_array();
    motor.carry_blocked = (requested - carry).length_squared() > 1e-8;
    if motor.carry_blocked
        && ((requested.y > 0. && requested.y > carry.y)
            || push.is_some()
            || carrier.is_some_and(|link| link.platform.as_ref().unwrap().rotating))
    {
        // A prescribed lift keeps moving when its rider hits a ceiling. Do not
        // let end-pose depenetration undo the safe carry sweep, now or next tick.
        // The marked carrier passes through this rider until they separate;
        // games may use this persistent receipt to implement crush damage.
        if let Some(platform) = motor
            .pushed_by
            .as_ref()
            .or_else(|| initial_support.as_ref().map(|ground| &ground.id))
        {
            motor.blocked_platform = Some(platform.clone());
            excluded.insert(physics.links[platform].collider.into_raw_parts());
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
        after.support(&motion_queries, shape, &end, config)
    } else {
        None
    };
    if ground.is_some() || (ceiling && motor.vertical_velocity > 0.) {
        motor.vertical_velocity = 0.;
    }
    Ok(Movement {
        translation: unpenetrated.translation + carry + moved.translation,
        support: ground,
        jumped,
        dropped,
    })
}

fn same_character_motor_bits(a: &CharacterMotor2d, b: &CharacterMotor2d) -> bool {
    a == b
        && a.desired_velocity.to_bits() == b.desired_velocity.to_bits()
        && a.vertical_velocity.to_bits() == b.vertical_velocity.to_bits()
        && a.ground_normal[0].to_bits() == b.ground_normal[0].to_bits()
        && a.ground_normal[1].to_bits() == b.ground_normal[1].to_bits()
        && a.applied_velocity[0].to_bits() == b.applied_velocity[0].to_bits()
        && a.applied_velocity[1].to_bits() == b.applied_velocity[1].to_bits()
        && a.requested_carry[0].to_bits() == b.requested_carry[0].to_bits()
        && a.requested_carry[1].to_bits() == b.requested_carry[1].to_bits()
        && a.applied_carry[0].to_bits() == b.applied_carry[0].to_bits()
        && a.applied_carry[1].to_bits() == b.applied_carry[1].to_bits()
}

pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<CharacterController2d>() {
        return Ok(());
    }
    let has_activation = world.has_activation_overrides();
    let mut scratch = CHARACTER_STEP_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, CharacterStepScratch::new()))
            .unwrap_or_else(|_| CharacterStepScratch::new())
    });
    let result = (|| -> Result<(), String> {
        scratch.inputs.clear();
        scratch.updates.clear();
        for (view, config) in world.iter_views_with::<CharacterController2d>() {
            if has_activation && !view.is_active() {
                continue;
            }
            let motor = view.get::<CharacterMotor2d>().unwrap().clone();
            scratch
                .inputs
                .push((view.id().to_owned(), config.clone(), motor));
        }
        if scratch.inputs.is_empty() {
            return Ok(());
        }
        {
            let physics = world.resource_mut::<PhysicsState>().unwrap();
            physics.invalidate_query_cache();
            physics
                .world
                .bodies
                .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
            let mut has_moving_platforms = false;
            let mut has_advancing_platforms = false;
            for link in physics.links.values() {
                if link.platform.is_some() {
                    let body = &physics.world.bodies[link.body];
                    if body.is_kinematic() && (body.linvel() != Vector::ZERO || body.angvel() != 0.)
                    {
                        has_moving_platforms = true;
                    }
                    if link.enabled
                        && body.predict_position_using_velocity(context.dt)
                            != *physics.world.colliders[link.collider].position()
                    {
                        has_advancing_platforms = true;
                    }
                }
            }
            let mut before = QueryScene::new(physics, None)?;
            let mut after = if has_advancing_platforms {
                Some(QueryScene::new(physics, Some(context.dt))?)
            } else {
                None
            };
            let use_parallel = !force_sequential_character_sweeps()
                && scratch.inputs.len() >= super::PARALLEL_CHARACTER_THRESHOLD2D;
            struct ParallelCharOutcome {
                motor: CharacterMotor2d,
                movement: Movement,
                start_aabb: Aabb,
                end_aabb: Aabb,
                query_envelope: Aabb,
                moved: bool,
            }
            let mut speculative = if use_parallel {
                let inputs_ref = scratch.inputs.as_slice();
                let physics_ref = &*physics;
                let before_ref = &before;
                let after_ref = after.as_ref().unwrap_or(&before);
                let dt = context.dt;
                let min_chunk = (inputs_ref.len() / crate::parallel::worker_count()).max(2);
                Some(crate::parallel::try_map_indexed(
                    inputs_ref.len(),
                    min_chunk,
                    |idx| -> Result<ParallelCharOutcome, String> {
                        let (id, config, motor) = &inputs_ref[idx];
                        let mut motor = motor.clone();
                        let link = &physics_ref.links[id.as_str()];
                        let shape = physics_ref.world.colliders[link.collider].shape();
                        let start = *physics_ref.world.bodies[link.body].position();
                        let start_aabb = shape.compute_aabb(&start);
                        let movement = move_character(
                            &MoveCharacterContext {
                                physics: physics_ref,
                                before: before_ref,
                                after: after_ref,
                                dt,
                                has_moving_platforms,
                            },
                            id,
                            config,
                            &mut motor,
                        )?;
                        let destination = Pose::from_translation(movement.translation) * start;
                        let end_aabb = shape.compute_aabb(&destination);
                        let carry_len = Vector::from_array(motor.requested_carry).length();
                        let pad = (config.max_speed + config.max_fall_speed.max(config.jump_speed))
                            * dt
                            + carry_len
                            + config.step_height
                            + config.ground_snap
                            + config.skin_width
                            + 0.1;
                        let query_envelope = start_aabb.merged(&end_aabb).loosened(pad);
                        Ok(ParallelCharOutcome {
                            motor,
                            movement,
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
                Vec::with_capacity(scratch.inputs.len())
            } else {
                Vec::new()
            };
            for (idx, (id, config, mut motor)) in scratch.inputs.drain(..).enumerate() {
                let (movement, start_aabb, end_aabb, moved) =
                    if let Some(ref mut results) = speculative {
                        let candidate = std::mem::replace(
                            &mut results[idx],
                            ParallelCharOutcome {
                                motor: CharacterMotor2d::default(),
                                movement: Movement {
                                    translation: Vector::ZERO,
                                    support: None,
                                    jumped: false,
                                    dropped: false,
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
                            let link = &physics.links[&id];
                            let shape = physics.world.colliders[link.collider].shape();
                            let start = *physics.world.bodies[link.body].position();
                            let start_aabb = shape.compute_aabb(&start);
                            let movement = move_character(
                                &MoveCharacterContext {
                                    physics,
                                    before: &before,
                                    after: after.as_ref().unwrap_or(&before),
                                    dt: context.dt,
                                    has_moving_platforms,
                                },
                                &id,
                                &config,
                                &mut motor,
                            )?;
                            let dest = Pose::from_translation(movement.translation) * start;
                            (
                                movement,
                                start_aabb,
                                shape.compute_aabb(&dest),
                                dest != start,
                            )
                        } else {
                            motor = candidate.motor;
                            (
                                candidate.movement,
                                candidate.start_aabb,
                                candidate.end_aabb,
                                candidate.moved,
                            )
                        }
                    } else {
                        let movement = move_character(
                            &MoveCharacterContext {
                                physics,
                                before: &before,
                                after: after.as_ref().unwrap_or(&before),
                                dt: context.dt,
                                has_moving_platforms,
                            },
                            &id,
                            &config,
                            &mut motor,
                        )?;
                        (movement, Aabb::new_invalid(), Aabb::new_invalid(), false)
                    };
                let landed = !motor.grounded && movement.support.is_some();
                motor.jump = false;
                motor.drop_through = false;
                motor.grounded = movement.support.is_some();
                motor.ground_normal = movement
                    .support
                    .as_ref()
                    .map_or([0.; 2], |support| support.normal.to_array());
                motor.support_tile = movement.support.as_ref().and_then(|support| support.tile);
                motor.support = movement.support.map(|support| support.id);
                motor.applied_velocity = (movement.translation / context.dt).to_array();
                let link = &physics.links[&id];
                let body_handle = link.body;
                let collider_handle = link.collider;
                let destination = Pose::from_translation(movement.translation)
                    * *physics.world.bodies[body_handle].position();
                physics.world.bodies[body_handle].set_next_kinematic_position(destination);
                physics.mark_body_dirty(body_handle);
                // Later UUIDs see earlier resolved characters in both query frames.
                before.move_character(collider_handle, destination);
                if let Some(after_scene) = &mut after {
                    after_scene.move_character(collider_handle, destination);
                }
                if use_parallel && moved {
                    moved_aabbs.push((start_aabb, end_aabb));
                }
                scratch
                    .updates
                    .push((id, motor, movement.jumped, movement.dropped, landed));
            }
        }
        for (id, motor, jumped, dropped, landed) in scratch.updates.drain(..) {
            super::validate_motor(&motor)?;
            let unchanged = world
                .get::<CharacterMotor2d>(&id)
                .is_some_and(|existing| same_character_motor_bits(existing, &motor));
            if !unchanged {
                *world.get_mut::<CharacterMotor2d>(&id).unwrap() = motor;
            }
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
    })();
    scratch.clear_and_cap();
    CHARACTER_STEP_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}
