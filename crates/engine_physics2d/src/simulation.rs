use crate::{
    BodyKind2d, Collider2d, Physics2dSettings, RigidBody2d, geometry,
    state::{self, BodyLink, PhysicsState},
};
use engine_core::{EngineWorld, TickContext, Transform};
use rapier2d::prelude::*;
use std::collections::BTreeSet;

fn reconcile(world: &mut EngineWorld) -> Result<(), String> {
    let mut desired = Vec::new();
    for id in world.query::<RigidBody2d>() {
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
        geometry::validate_shape(&collider, &transform)?;
        desired.push((id, local, parent, transform, config, collider));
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
    for (id, local, parent, transform, config, collider) in desired {
        let previous = state.links.get(&id);
        let rebuild = previous.is_none_or(|l| {
            l.config.kind != config.kind
                || l.config.mass != config.mass
                || l.config.gravity_scale != config.gravity_scale
                || l.config.lock_rotation != config.lock_rotation
                || l.collider_config != collider
                || l.world_template.scale != transform.scale
        });
        let pose_changed =
            previous.is_none_or(|l| l.last_local != local || l.parent_matrix != parent);
        if rebuild {
            // Preserve the exact solver pose when only material/mass/filter changes.
            let pose = previous
                .filter(|_| !pose_changed)
                .map(|l| *state.world.bodies[l.body].position())
                .unwrap_or_else(|| geometry::pose(&transform));
            if let Some(old) = state.links.remove(&id) {
                state.world.remove_body(old.body);
            }
            let body = RigidBodyBuilder::new(state::body_kind(&config))
                .pose(pose)
                .linvel(Vector::from_array(config.velocity))
                .angvel(config.angular_velocity)
                .locked_axes(state::locked_axes(&config))
                .gravity_scale(config.gravity_scale)
                .ccd_enabled(true);
            let shape = geometry::shape(&collider, &transform)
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
                    body,
                    collider: handle,
                    config,
                    collider_config: collider,
                    world_template: transform,
                    last_local: local,
                    parent_matrix: parent,
                },
            );
        } else {
            let link = state.links.get_mut(&id).unwrap();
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
            link.config = config;
            link.last_local = local;
            link.parent_matrix = parent;
            link.world_template = transform;
        }
    }
    Ok(())
}
fn publish(world: &mut EngineWorld) -> Result<(), String> {
    let state = world.resource_mut::<PhysicsState>().unwrap();
    let mut updates = Vec::with_capacity(state.links.len());
    for (id, link) in &mut state.links {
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
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    reconcile(world)?;
    let gravity = world
        .resource::<Physics2dSettings>()
        .ok_or("Missing2D settings")?
        .gravity;
    world.resource_mut::<PhysicsState>().unwrap().world.gravity = Vector::from_array(gravity);
    publish(world)
}
pub(crate) fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    reconcile(world)?;
    let gravity = world
        .resource::<Physics2dSettings>()
        .ok_or("Missing2D settings")?
        .gravity;
    let mut events = Vec::new();
    {
        let state = world.resource_mut::<PhysicsState>().unwrap();
        state.world.gravity = Vector::from_array(gravity);
        state.world.integration_parameters.dt = context.dt;
        state.world.step();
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
    publish(world)?;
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
