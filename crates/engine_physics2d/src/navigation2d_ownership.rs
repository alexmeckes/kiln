//! Serializable ownership is separate from both follower components. Removing
//! agent and state together cannot hide a previously submitted motor command.
use super::*;
use engine_core::TickContext;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Navigation2dOwnership {
    pub owners: BTreeSet<String>,
}
pub(super) fn validate(value: &Navigation2dOwnership) -> Result<(), String> {
    if value.owners.len() > MAX_NAVIGATION_AGENTS2D
        || !value.owners.iter().all(|id| validation::canonical_id(id))
    {
        return Err("Navigation2D ownership requires at most 64 canonical entity UUIDs".into());
    }
    Ok(())
}
fn stop(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.get::<crate::TopDownMotor2d>(id).is_some() {
        crate::set_top_down_velocity(world, id, [0.; 2])?;
    } else if let Some(mut body) = world.get::<crate::RigidBody2d>(id).cloned() {
        // Removing the motor returns a kinematic body to velocity authority. Clear
        // the previous solver-derived velocity before physics adopts that mode.
        body.velocity = [0.; 2];
        world.insert(id, body)?;
    }
    Ok(())
}
/// Release exclusive navigation ownership before physics. Remove/update behavior
/// bindings which require the agent in the same complete edit. A later control
/// system may then submit manual motor intent in this tick.
pub fn release_navigation2d(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.label(id).is_none() {
        return Err("Navigation2D release entity missing".into());
    }
    if world.resource::<Navigation2dOwnership>().is_none() {
        return Err("PhysicsNavigation2dPlugin is required for release".into());
    }
    budgeted::cancel(world, id)?;
    shared::release(world, id)?;
    stop(world, id)?;
    world.remove_component::<NavigationAgentState2d>(id)?;
    world.remove_component::<NavigationAgent2d>(id)?;
    world
        .resource_mut::<Navigation2dOwnership>()
        .unwrap()
        .owners
        .remove(id);
    world
        .resource_mut::<cache::Navigation2dCache>()
        .unwrap()
        .routes
        .remove(id);
    Ok(())
}
/// Called before follower and reconciliation physics. Startup reconstructs a fresh
/// scene-scoped ledger; persistent components retain their continuous-clock state.
fn synchronize(world: &mut EngineWorld, startup: bool) -> Result<(), String> {
    let ids: BTreeSet<_> = world.query::<NavigationAgent2d>().into_iter().collect();
    if ids.len() > MAX_NAVIGATION_AGENTS2D {
        return Err("Navigation2D follower capacity exceeded".into());
    }
    let old = world
        .resource::<Navigation2dOwnership>()
        .unwrap()
        .owners
        .clone();
    for id in old.difference(&ids) {
        if world.label(id).is_some() {
            stop(world, id)?;
            world.remove_component::<NavigationAgentState2d>(id)?;
        }
    }
    for id in &ids {
        let agent = world.get::<NavigationAgent2d>(id).unwrap();
        runtime::geometry(world, id, agent)?;
        if world.get::<NavigationAgentState2d>(id).is_none() {
            if old.contains(id)
                && !startup
                && !budgeted::owner_replaced(world, id)
                && !shared::owner_replaced(world, id)
            {
                return Err(
                    "Navigation2D runtime state was removed without releasing ownership".into(),
                );
            }
            world.insert(
                id,
                NavigationAgentState2d {
                    admitted_tick: world.tick(),
                    ..Default::default()
                },
            )?;
        }
        if !old.contains(id) {
            stop(world, id)?;
        }
    }
    world
        .resource_mut::<Navigation2dOwnership>()
        .unwrap()
        .owners = ids;
    Ok(())
}
pub(super) fn before_follow(world: &mut EngineWorld) -> Result<(), String> {
    synchronize(world, false)
}
pub(super) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    synchronize(world, true)?;
    cache::refresh(world)?;
    invalidate_changed_routes(world)?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)
}
pub(super) fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    synchronize(world, false)?;
    cache::refresh(world)?;
    invalidate_changed_routes(world)?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)
}
pub(super) fn invalidate_changed_routes(world: &mut EngineWorld) -> Result<(), String> {
    for id in world.query::<NavigationAgent2d>() {
        let agent = world.get::<NavigationAgent2d>(&id).unwrap();
        let (position, profile, _) = runtime::geometry(world, &id, agent)?;
        let prepared = cache::observed_preparation(world, agent, profile)?;
        let state = world.get::<NavigationAgentState2d>(&id).unwrap();
        let moved_after_arrival = state.status == NavigationStatus2d::Arrived
            && agent.destination.is_some_and(|goal| {
                (glam::Vec2::from_array(goal) - glam::Vec2::from_array(position)).length()
                    > agent.arrival_radius
            });
        if moved_after_arrival
            || state.route.as_ref().is_some_and(|route| {
                route.source_hash != prepared.source_hash()
                    || route.preparation_hash != prepared.preparation_hash()
            })
        {
            let mut state = state.clone();
            state.route = None;
            state.waypoint = 0;
            state.status = NavigationStatus2d::Idle;
            state.reason = NavigationReason2d::SourceChanged;
            // The previous completed sample remains historical. Invalidation does
            // not sample a request, move time forward, or certify a new outcome.
            world.insert(&id, state)?;
            stop(world, &id)?;
            world
                .resource_mut::<cache::Navigation2dCache>()
                .unwrap()
                .routes
                .remove(&id);
        }
    }
    Ok(())
}
