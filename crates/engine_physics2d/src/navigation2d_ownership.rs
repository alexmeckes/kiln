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
pub(super) fn synchronize_into(
    world: &mut EngineWorld,
    startup: bool,
    followers: &mut Vec<runtime::FollowerSnapshot>,
) -> Result<usize, String> {
    let membership_same = {
        let owners = &world.resource::<Navigation2dOwnership>().unwrap().owners;
        let mut count = 0usize;
        let mut same = true;
        let mut owners_iter = owners.iter();
        for (id, _) in world.iter::<NavigationAgent2d>() {
            count += 1;
            if owners_iter.next().map(String::as_str) != Some(id) {
                same = false;
            }
        }
        if owners_iter.next().is_some() {
            same = false;
        }
        if count > MAX_NAVIGATION_AGENTS2D {
            return Err("Navigation2D follower capacity exceeded".into());
        }
        same
    };
    let mut push_follower = |count: &mut usize,
                             handle: engine_core::EntityHandle,
                             id: &str,
                             active: bool,
                             start: [f32; 2],
                             profile: NavigationProfile2d,
                             controller: TopDownController2d| {
        if *count < followers.len() {
            let slot = &mut followers[*count];
            slot.handle = handle;
            slot.id.clear();
            slot.id.push_str(id);
            slot.active = active;
            slot.start = start;
            slot.profile = profile;
            slot.controller = controller;
        } else {
            followers.push(runtime::FollowerSnapshot {
                handle,
                id: id.to_owned(),
                active,
                start,
                profile,
                controller,
            });
        }
        *count += 1;
    };
    if membership_same {
        let mut missing_states: Vec<String> = Vec::new();
        let mut count = 0usize;
        let has_activation = world.has_activation_overrides();
        let physics = world.resource::<crate::state::PhysicsState>();
        for (view, agent) in world.iter_views_with::<NavigationAgent2d>() {
            let id = view.id();
            let (start, profile, controller) =
                runtime::geometry_ref_from_view(world, &view, agent, physics)?;
            if view.get::<NavigationAgentState2d>().is_none() {
                if !startup
                    && !budgeted::owner_replaced(world, id)
                    && !shared::owner_replaced(world, id)
                {
                    return Err(
                        "Navigation2D runtime state was removed without releasing ownership".into(),
                    );
                }
                missing_states.push(id.to_owned());
            }
            let active = !has_activation || view.is_active();
            push_follower(
                &mut count,
                view.handle(),
                id,
                active,
                start,
                profile,
                controller.clone(),
            );
        }
        for id in missing_states {
            world.insert(
                &id,
                NavigationAgentState2d {
                    admitted_tick: world.tick(),
                    ..Default::default()
                },
            )?;
        }
        return Ok(count);
    }
    let ids: BTreeSet<_> = world
        .iter::<NavigationAgent2d>()
        .map(|(id, _)| id.to_owned())
        .collect();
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
    let mut count = 0usize;
    for id in &ids {
        let (start, profile, controller) = {
            let agent = world.get::<NavigationAgent2d>(id).unwrap();
            let (start, profile, controller) = runtime::geometry_ref(world, id, agent)?;
            (start, profile, controller.clone())
        };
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
        let handle = world
            .entity_handle(id)
            .expect("live NavigationAgent2d handle");
        push_follower(
            &mut count,
            handle,
            id,
            world.is_entity_active(id),
            start,
            profile,
            controller,
        );
    }
    world
        .resource_mut::<Navigation2dOwnership>()
        .unwrap()
        .owners = ids;
    Ok(count)
}
pub(super) fn before_follow_into(
    world: &mut EngineWorld,
    followers: &mut Vec<runtime::FollowerSnapshot>,
) -> Result<usize, String> {
    synchronize_into(world, false, followers)
}
pub(super) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut followers = Vec::new();
    let count = synchronize_into(world, true, &mut followers)?;
    let mut prepared = Vec::new();
    cache::refresh_with_followers_into(world, &followers[..count], &mut prepared)?;
    invalidate_changed_routes_with_followers(world, &followers[..count], &prepared)?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)
}
pub(super) fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut followers = Vec::new();
    let count = synchronize_into(world, false, &mut followers)?;
    let mut prepared = Vec::new();
    cache::refresh_with_followers_into(world, &followers[..count], &mut prepared)?;
    invalidate_changed_routes_with_followers(world, &followers[..count], &prepared)?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)
}
pub(super) fn invalidate_changed_routes_with_followers(
    world: &mut EngineWorld,
    followers: &[runtime::FollowerSnapshot],
    prepared_list: &[std::sync::Arc<engine_features::PreparedNavigation2d>],
) -> Result<(), String> {
    let mut to_invalidate = Vec::new();
    invalidate_changed_routes_with_followers_into(
        world,
        followers,
        prepared_list,
        &mut to_invalidate,
    )
}

pub(super) fn invalidate_changed_routes_with_followers_into(
    world: &mut EngineWorld,
    followers: &[runtime::FollowerSnapshot],
    prepared_list: &[std::sync::Arc<engine_features::PreparedNavigation2d>],
    to_invalidate: &mut Vec<usize>,
) -> Result<(), String> {
    to_invalidate.clear();
    for (idx, (follower, prepared)) in followers.iter().zip(prepared_list).enumerate() {
        let agent = world.get::<NavigationAgent2d>(&follower.id).unwrap();
        let state = world.get::<NavigationAgentState2d>(&follower.id).unwrap();
        let moved_after_arrival = state.status == NavigationStatus2d::Arrived
            && agent.destination.is_some_and(|goal| {
                (glam::Vec2::from_array(goal) - glam::Vec2::from_array(follower.start)).length()
                    > agent.arrival_radius
            });
        if moved_after_arrival
            || state.route.as_ref().is_some_and(|route| {
                route.source_hash != prepared.source_hash()
                    || route.preparation_hash != prepared.preparation_hash()
            })
        {
            to_invalidate.push(idx);
        }
    }
    for &idx in to_invalidate.iter() {
        let id = &followers[idx].id;
        {
            let state = world.get_mut::<NavigationAgentState2d>(id).unwrap();
            state.route = None;
            state.waypoint = 0;
            state.status = NavigationStatus2d::Idle;
            state.reason = NavigationReason2d::SourceChanged;
            // The previous completed sample remains historical. Invalidation does
            // not sample a request, move time forward, or certify a new outcome.
            validation::state(state)?;
        }
        stop(world, id)?;
        world
            .resource_mut::<cache::Navigation2dCache>()
            .unwrap()
            .routes
            .remove(id);
    }
    Ok(())
}
