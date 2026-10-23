use crate::{
    BodyKind2d, CharacterController2d, CharacterMotor2d, CharacterPlatform2d, Collider2d,
    Physics2dSettings, RigidBody2d, TileCollider2d, TopDownController2d, TopDownMotor2d, geometry,
    state::{self, BodyLink, PhysicsState},
};
use engine_core::{EngineWorld, TickContext, Transform};
use rapier2d::prelude::*;
use std::collections::BTreeSet;

fn reconcile(world: &mut EngineWorld) -> Result<(), String> {
    crate::motion_settings::validate_world(world)?;
    crate::mass_properties::validate_world(world)?;
    crate::material::validate_world(world)?;
    crate::joints::validate_world(world)?;
    let body_ids = world.query::<RigidBody2d>();
    let characters = world.query::<CharacterController2d>();
    let top_down_ids = world.query::<TopDownController2d>();
    let tile_ids = world.query::<TileCollider2d>();
    if body_ids.len() > crate::MAX_BODIES2D
        || characters.len() > crate::MAX_CHARACTERS2D
        || top_down_ids.len() > crate::MAX_TOP_DOWN_MOTORS2D
        || tile_ids
            .iter()
            .map(|id| world.get::<TileCollider2d>(id).unwrap().cells.len())
            .sum::<usize>()
            > crate::MAX_SCENE_TILE_CELLS2D
    {
        return Err("2D physics scene capacity exceeded".into());
    }
    for id in characters
        .iter()
        .chain(tile_ids.iter())
        .chain(top_down_ids.iter())
        .chain(world.query::<TopDownMotor2d>().iter())
        .chain(world.query::<CharacterMotor2d>().iter())
        .chain(world.query::<CharacterPlatform2d>().iter())
    {
        if world.get::<RigidBody2d>(id).is_none() {
            return Err("2D controller/motor/tile/platform requires a rigid body".into());
        }
    }
    let mut desired = Vec::new();
    for id in body_ids {
        let local = world
            .get::<Transform>(&id)
            .ok_or("2D body requires transform")?
            .clone();
        let parent = geometry::parent(world, &id)?;
        let previous = world
            .resource::<PhysicsState>()
            .and_then(|s| s.links.get(&id));
        // Keep exact cached dimensions/depth when exported local values are unchanged.
        // Repeated inverse/forward hierarchy transforms would otherwise drift.
        let transform = if let Some(link) =
            previous.filter(|link| link.last_local == local && link.parent_matrix == parent)
        {
            link.world_template.clone()
        } else {
            geometry::world_transform(&local, parent)?
        };
        let config = world.get::<RigidBody2d>(&id).unwrap().clone();
        let collider = world
            .get::<Collider2d>(&id)
            .ok_or("2D body requires collider")?
            .clone();
        crate::types::validate_body(&config)?;
        crate::types::validate_collider(&collider)?;
        geometry::validate_shape(&collider, &transform)?;
        let tiles = world.get::<TileCollider2d>(&id).cloned();
        let character = world.get::<CharacterController2d>(&id).cloned();
        let motor = world.get::<CharacterMotor2d>(&id).cloned();
        let platform = world.get::<CharacterPlatform2d>(&id).cloned();
        let top_down = world.get::<TopDownController2d>(&id).cloned();
        let top_down_motor = world.get::<TopDownMotor2d>(&id).cloned();
        crate::top_down::validate_membership(
            &top_down,
            &top_down_motor,
            character.is_some() || motor.is_some() || platform.is_some() || tiles.is_some(),
        )?;
        if let Some(control) = &top_down {
            crate::top_down::validate_geometry(control, &config, &collider, &transform)?;
            crate::top_down::validate_motor(top_down_motor.as_ref().unwrap())?;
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
        if let Some(motor) = &motor {
            crate::character::validate_motor(motor)?;
        }
        if let Some(tile) = &tiles {
            crate::tiles::validate_geometry(tile, &config, &collider, &transform)?;
        }
        if let Some(control) = &character {
            crate::character::validate_geometry(control, &config, &collider, &transform)?;
        }
        if let Some(policy) = &platform {
            if tiles.is_some() || character.is_some() || motor.is_some() {
                return Err(
                    "2D character platforms cannot share an entity with tiles or characters".into(),
                );
            }
            crate::platform::validate_motion(policy, &config, &collider, &transform)?;
        }
        let generation = world.entity_generation(&id).unwrap();
        desired.push((
            id,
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
        ));
    }
    let ids: BTreeSet<_> = desired.iter().map(|(id, ..)| id.clone()).collect();
    let state = world
        .resource_mut::<PhysicsState>()
        .ok_or("2D physics plugin is not installed")?;
    let removed: Vec<_> = state
        .links
        .keys()
        .filter(|id| !ids.contains(*id))
        .cloned()
        .collect();
    for id in removed {
        let old = state.links.remove(&id).unwrap();
        state.world.remove_body(old.body);
    }
    for (
        id,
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
    ) in desired
    {
        // A new incarnation must not inherit the previous entity's contact identity.
        // Zero-time reconciliation emits no events; the next completed step observes
        // fresh starts/enters for the replacement body.
        if state
            .links
            .get(&id)
            .is_some_and(|l| l.generation != generation)
        {
            state.contacts.retain(|(a, b)| a != &id && b != &id);
            state.sensors.retain(|(a, b)| a != &id && b != &id);
        }
        let previous = state.links.get(&id);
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
                || l.tiles != tiles
                || l.platform != platform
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
            // Scale changes resize geometry without changing the physical pose.
            // Preserve Rot2 directly: roundtripping a solved quaternion through
            // Rot2 can change a bit and invalidate exact saved local poses.
            let pose = previous
                .filter(|_| !pose_changed)
                .map(|l| *state.world.bodies[l.body].position())
                .unwrap_or_else(|| geometry::pose(&transform));
            if let Some(old) = state.links.remove(&id) {
                state.world.remove_body(old.body);
                // Removing a collider drops its backend contact/intersection pairs.
                // Keep the legacy pair cache consistent at zero time as well; the
                // replacement allocation discovers fresh pairs on the next step.
                state.contacts.retain(|(a, b)| a != &id && b != &id);
                state.sensors.retain(|(a, b)| a != &id && b != &id);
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
                .collision_groups(geometry::groups(&collider))
                .active_collision_types(ActiveCollisionTypes::all());
            let (body, handle) = state.world.insert(body, shape);
            state.links.insert(
                id,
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
                },
            );
        } else {
            let link = state.links.get_mut(&id).unwrap();
            // Rapier's mutable indexing marks a body modified even when no setter
            // runs. A no-op layer reconciliation must preserve exact solver bytes.
            if pose_changed
                || link.config.velocity != config.velocity
                || link.config.angular_velocity != config.angular_velocity
            {
                let body = &mut state.world.bodies[link.body];
                if pose_changed {
                    body.set_position(geometry::pose(&transform), true);
                }
                if link.config.velocity != config.velocity {
                    body.set_linvel(Vector::from_array(config.velocity), true);
                }
                if link.config.angular_velocity != config.angular_velocity {
                    body.set_angvel(config.angular_velocity, true);
                }
            }
            link.tiles = tiles;
            link.character = character;
            link.motor = motor;
            link.platform = platform;
            link.top_down = top_down;
            link.top_down_motor = top_down_motor;
            link.config = config;
            link.collider_config = collider;
            link.last_local = local;
            link.parent_matrix = parent;
            link.world_template = transform;
        }
    }
    crate::motion_settings::reconcile(world)?;
    crate::mass_properties::reconcile(world)?;
    crate::material::reconcile(world)?;
    crate::collision_exceptions::reconcile(world)?;
    apply_activation(world);
    Ok(())
}
fn publish(world: &mut EngineWorld) -> Result<(), String> {
    let motors: std::collections::BTreeMap<_, _> = world
        .query::<CharacterMotor2d>()
        .into_iter()
        .map(|id| {
            let motor = world.get::<CharacterMotor2d>(&id).unwrap().clone();
            (id, motor)
        })
        .collect();
    let top_down_motors: std::collections::BTreeMap<_, _> = world
        .query::<TopDownMotor2d>()
        .into_iter()
        .map(|id| {
            let motor = world.get::<TopDownMotor2d>(&id).unwrap().clone();
            (id, motor)
        })
        .collect();
    let state = world.resource_mut::<PhysicsState>().unwrap();
    let mut updates = Vec::with_capacity(state.links.len());
    for (id, link) in &mut state.links {
        link.motor = motors.get(id).cloned();
        link.top_down_motor = top_down_motors.get(id).cloned();
        let body = &state.world.bodies[link.body];
        link.last_local =
            geometry::local_from_pose(body.position(), &link.world_template, link.parent_matrix);
        link.config.velocity = body.linvel().to_array();
        link.config.angular_velocity = body.angvel();
        updates.push((id.clone(), link.last_local.clone(), link.config.clone()));
    }
    // Flush teleports to collider world poses even before the first collision pass.
    state
        .world
        .bodies
        .propagate_modified_body_positions_to_colliders(&mut state.world.colliders);
    for (id, transform, body) in updates {
        world.insert(&id, transform)?;
        world.insert(&id, body)?;
    }
    Ok(())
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
    crate::joints_backend::reconcile(world)?;
    let state = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing 2D physics state")?;
    state
        .contacts
        .retain(|(a, b)| state.links.contains_key(a) && state.links.contains_key(b));
    state
        .sensors
        .retain(|(a, b)| state.links.contains_key(a) && state.links.contains_key(b));
    state
        .world
        .bodies
        .propagate_modified_body_positions_to_colliders(&mut state.world.colliders);
    crate::joints_backend::publish_status(world)
}

pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let gravity = validated_gravity(world)?;
    reconcile(world)?;
    crate::joints_backend::reconcile(world)?;
    world.resource_mut::<PhysicsState>().unwrap().world.gravity = Vector::from_array(gravity);
    publish(world)?;
    crate::joints_backend::publish_status(world)
}
pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Trusted systems may use resource_mut/get_mut. Revalidate inputs before any
    // solver mutation, not only during the completed-world consistency check.
    crate::platformer_navigation::validate_submission(world, context.tick)?;
    let gravity = validated_gravity(world)?;
    reconcile(world)?;
    crate::joints_backend::reconcile(world)?;
    let forced = crate::body_controls::apply(world, context.dt)?;
    let mut kinematics = crate::kinematic_commands::apply(world, context.dt)?;
    crate::character::step(world, context)?;
    crate::top_down::step(world, context)?;
    let mut events = Vec::new();
    {
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.world.gravity = Vector::from_array(gravity);
        state.world.integration_parameters.dt = context.dt;
        crate::joints_backend::begin_step(state);
        crate::kinematic_commands::step_solver(state, &kinematics, context.dt);
        crate::body_controls::clear_transient(state, &forced);
        crate::kinematic_commands::finish(state, &mut kinematics);
        let (contacts, sensors) = state::pairs(state);
        for pair in contacts.difference(&state.contacts) {
            events.push(("physics2d.collision.started", pair.clone()));
        }
        for pair in state.contacts.difference(&contacts) {
            events.push(("physics2d.collision.ended", pair.clone()));
        }
        for pair in sensors.difference(&state.sensors) {
            events.push(("physics2d.sensor.entered", pair.clone()));
        }
        for pair in state.sensors.difference(&sensors) {
            events.push(("physics2d.sensor.exited", pair.clone()));
        }
        state.contacts = contacts;
        state.sensors = sensors;
    }
    if let Some(plan) = kinematics {
        *world
            .resource_mut::<engine_core::kinematic_batches::KinematicBatches<2>>()
            .unwrap() = plan.batches.controls;
        *world
            .resource_mut::<engine_core::kinematic_commands::KinematicCommands<2>>()
            .unwrap() = plan.controls;
    }
    crate::joints_backend::complete(world)?;
    crate::top_down::complete(world)?;
    publish(world)?;
    crate::joints_backend::publish_status(world)?;
    for (kind, (a, b)) in events {
        world.emit(kind, &a, Some(&b), kind);
    }
    Ok(())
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
    let activity: Vec<_> = world
        .resource::<PhysicsState>()
        .unwrap()
        .links
        .keys()
        .map(|id| (id.clone(), world.is_entity_active(id)))
        .collect();
    let state = world.resource_mut::<PhysicsState>().unwrap();
    for (id, enabled) in activity {
        let link = state.links.get_mut(&id).unwrap();
        let changed = state.world.bodies[link.body].is_enabled() != enabled
            || state.world.colliders[link.collider].is_enabled() != enabled;
        if state.world.bodies[link.body].is_enabled() != enabled {
            state.world.bodies[link.body].set_enabled(enabled);
        }
        if state.world.colliders[link.collider].is_enabled() != enabled {
            state.world.colliders[link.collider].set_enabled(enabled);
        }
        if changed {
            // Collider activation changes solver mass participation. Complete
            // this update at zero delta too, so saves have one canonical state.
            state.world.bodies[link.body]
                .recompute_mass_properties_from_colliders(&state.world.colliders);
        }
        link.enabled = enabled;
    }
}
