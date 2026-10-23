//! Serial policy sampling, one-tick submission and completed receipt admission.
use super::*;
use crate::{TopDownIntentMode2d, TopDownMotor2d, state::PhysicsState};
use engine_core::{TickContext, Transform};
use engine_features::{NavigationProfile2d, NavigationRouteStatus2d, PreparedNavigation2d};
use glam::Vec2;

pub(super) fn geometry(
    world: &EngineWorld,
    id: &str,
    agent: &NavigationAgent2d,
) -> Result<([f32; 2], NavigationProfile2d, TopDownController2d), String> {
    validation::agent(agent)?;
    let controller = world
        .get::<TopDownController2d>(id)
        .ok_or("Navigation2D requires TopDownController2d")?
        .clone();
    if world.get::<TopDownMotor2d>(id).is_none() || agent.speed > controller.max_speed {
        return Err(
            "Navigation2D requires a top-down motor and speed <= controller max_speed".into(),
        );
    }
    let local = world
        .get::<Transform>(id)
        .ok_or("Navigation2D transform missing")?;
    let parent = crate::geometry::parent(world, id)?;
    let physics = world.resource::<PhysicsState>();
    let cached = physics
        .and_then(|state| state.links.get(id))
        .filter(|link| link.last_local == *local && link.parent_matrix == parent);
    let transform = if let Some(link) = cached {
        link.world_template.clone()
    } else {
        crate::geometry::world_transform(local, parent)?
    };
    let start = cached
        .and_then(|link| physics?.world.bodies.get(link.body))
        .map(|body| body.translation().to_array())
        .unwrap_or([transform.translation[0], transform.translation[1]]);
    crate::top_down::validate_geometry(
        &controller,
        world
            .get::<crate::RigidBody2d>(id)
            .ok_or("Navigation2D body missing")?,
        world
            .get::<crate::Collider2d>(id)
            .ok_or("Navigation2D collider missing")?,
        &transform,
    )?;
    let profile = NavigationProfile2d {
        radius: transform.scale[0] * 0.5,
        skin_width: controller.skin_width,
    };
    engine_features::validate_navigation_profile2d(&profile)?;
    Ok((start, profile, controller))
}
fn route_matches(
    state: &NavigationAgentState2d,
    agent: &NavigationAgent2d,
    prepared: &PreparedNavigation2d,
) -> bool {
    state.route.as_ref().is_some_and(|route| {
        route.source_hash == prepared.source_hash()
            && route.preparation_hash == prepared.preparation_hash()
            && Some(route.query.goal) == agent.destination
            && route.query.max_cost == agent.max_cost
    })
}
struct PlanRequest<'a> {
    agent: &'a NavigationAgent2d,
    prepared: &'a PreparedNavigation2d,
    start: [f32; 2],
    tick: u64,
    fresh: bool,
    admissions_remaining: &'a mut usize,
}
fn plan(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState2d,
    request: PlanRequest<'_>,
) -> Result<(), String> {
    let PlanRequest {
        agent,
        prepared,
        start,
        tick,
        fresh,
        admissions_remaining,
    } = request;
    if !fresh && state.planned_tick.is_some() {
        if state.replan_count >= agent.max_replans {
            state.status = NavigationStatus2d::Blocked;
            state.reason = NavigationReason2d::ReplanLimit;
            return Ok(());
        }
        state.replan_count += 1;
    }
    state.planned_tick = Some(tick);
    if shared::enabled(world) {
        return shared::submit(
            world,
            id,
            state,
            agent,
            prepared,
            start,
            admissions_remaining,
        );
    }
    if budgeted::enabled(world) {
        return budgeted::submit(
            world,
            id,
            state,
            agent,
            prepared,
            start,
            admissions_remaining,
        );
    }
    let result = prepared.route(
        start,
        agent
            .destination
            .ok_or("Navigation2D plan requires destination")?,
        agent.max_cost,
    )?;
    accept_route(state, result);
    Ok(())
}
pub(super) fn accept_route(state: &mut NavigationAgentState2d, result: NavigationRouteResult2d) {
    state.status = if result.status == NavigationRouteStatus2d::Found {
        NavigationStatus2d::Following
    } else {
        NavigationStatus2d::Unreachable
    };
    state.reason = match result.status {
        NavigationRouteStatus2d::Found => NavigationReason2d::Following,
        NavigationRouteStatus2d::StartBlocked => NavigationReason2d::StartBlocked,
        NavigationRouteStatus2d::GoalBlocked => NavigationReason2d::GoalBlocked,
        NavigationRouteStatus2d::Unreachable => NavigationReason2d::Unreachable,
        NavigationRouteStatus2d::RouteLimit => NavigationReason2d::RouteLimit,
    };
    state.route = Some(result);
    state.waypoint = 0;
}
fn target(state: &mut NavigationAgentState2d, start: [f32; 2]) -> Option<[f32; 2]> {
    let points = &state.route.as_ref()?.route.as_ref()?.waypoints;
    while state.waypoint + 1 < points.len()
        && (Vec2::from_array(points[state.waypoint]) - Vec2::from_array(start)).length_squared()
            <= 1e-8
    {
        state.waypoint += 1;
    }
    points.get(state.waypoint).copied()
}
pub(super) fn velocity(start: [f32; 2], target: Option<[f32; 2]>, speed: f32) -> [f32; 2] {
    let Some(target) = target else { return [0.; 2] };
    let delta = Vec2::from_array(target) - Vec2::from_array(start);
    let distance = delta.length();
    if distance == 0. {
        return [0.; 2];
    }
    (delta / distance * speed.min(distance * engine_core::TICK_HZ as f32)).to_array()
}

pub(super) fn at_final_waypoint(state: &NavigationAgentState2d) -> bool {
    state
        .route
        .as_ref()
        .and_then(|result| result.route.as_ref())
        .is_some_and(|route| state.waypoint + 1 == route.waypoints.len())
}

pub(super) fn follow(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    ownership::before_follow(world)?;
    dynamic::sample(world, context.tick)?;
    cache::refresh(world)?;
    ownership::invalidate_changed_routes(world)?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)?;
    shared::publish(world)?;
    let neighbors = crowd::capture(world)?;
    let mut admissions_remaining = MAX_NAVIGATION_ADMISSIONS_PER_TICK2D;
    let mut extractions_remaining = shared::MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK2D;
    let mut ids = world.query_active::<NavigationAgent2d>();
    budgeted::order_followers(world, &mut ids);
    shared::order_followers(world, &mut ids);
    for id in ids {
        let agent = world.get::<NavigationAgent2d>(&id).unwrap().clone();
        let (start, profile, controller) = geometry(world, &id, &agent)?;
        let prepared = cache::observed_preparation(world, &agent, profile)?;
        let mut state = world.get::<NavigationAgentState2d>(&id).unwrap().clone();
        validation::state(&state)?;
        let fresh = state.sample.is_none()
            || state.request.revision != state.request.sampled_revision
            || state
                .sample
                .as_ref()
                .is_some_and(|sample| !sample.settings.enabled && agent.enabled);
        if fresh {
            state.replan_count = 0;
            state.blocked_ticks = 0;
            state.route = None;
            state.waypoint = 0;
            state.planned_tick = None;
        }
        let mut next = None;
        if !agent.enabled || agent.destination.is_none() {
            state.status = if agent.enabled {
                NavigationStatus2d::Idle
            } else {
                NavigationStatus2d::Disabled
            };
            state.reason = if agent.enabled {
                NavigationReason2d::NoDestination
            } else {
                NavigationReason2d::Disabled
            };
            state.route = None;
            state.waypoint = 0;
            state.blocked_ticks = 0;
        } else {
            let planning = if shared::enabled(world) {
                shared::poll(world, &id, &mut state, &mut extractions_remaining)?
            } else {
                budgeted::poll(world, &id, &mut state)?
            };
            if !planning
                && state.status == NavigationStatus2d::Pending
                && matches!(
                    state.reason,
                    NavigationReason2d::QueueCapacity | NavigationReason2d::AdmissionBudget
                )
            {
                if shared::enabled(world) {
                    shared::submit(
                        world,
                        &id,
                        &mut state,
                        &agent,
                        &prepared,
                        start,
                        &mut admissions_remaining,
                    )?;
                } else {
                    budgeted::submit(
                        world,
                        &id,
                        &mut state,
                        &agent,
                        &prepared,
                        start,
                        &mut admissions_remaining,
                    )?;
                }
            }
            let matches = route_matches(&state, &agent, &prepared);
            let due = state.planned_tick.is_none_or(|tick| {
                context.tick.saturating_sub(tick) >= u64::from(agent.replan_interval_ticks)
            });
            let blocked_replan = state.status == NavigationStatus2d::Following
                && state.blocked_ticks >= agent.replan_interval_ticks
                && due;
            if !planning
                && state.status != NavigationStatus2d::Pending
                && (fresh || ((!matches || blocked_replan) && due))
            {
                plan(
                    world,
                    &id,
                    &mut state,
                    PlanRequest {
                        agent: &agent,
                        prepared: &prepared,
                        start,
                        tick: context.tick,
                        fresh,
                        admissions_remaining: &mut admissions_remaining,
                    },
                )?;
            }
            if !route_matches(&state, &agent, &prepared) {
                // Old policy is never applied while a direct-edit replan is throttled.
                if !matches!(
                    state.status,
                    NavigationStatus2d::Blocked | NavigationStatus2d::Pending
                ) {
                    state.status = NavigationStatus2d::Idle;
                    state.reason = NavigationReason2d::SourceChanged;
                }
            } else if state.status == NavigationStatus2d::Following {
                next = target(&mut state, start);
                if let Some(point) = next
                    && !prepared.segment_clear(start, point)?
                {
                    next = None;
                    if due {
                        plan(
                            world,
                            &id,
                            &mut state,
                            PlanRequest {
                                agent: &agent,
                                prepared: &prepared,
                                start,
                                tick: context.tick,
                                fresh: false,
                                admissions_remaining: &mut admissions_remaining,
                            },
                        )?;
                    }
                    if state.status == NavigationStatus2d::Following {
                        next = target(&mut state, start)
                            .filter(|point| prepared.segment_clear(start, *point).unwrap_or(false));
                    }
                }
            }
        }
        let desired = velocity(start, next, agent.speed);
        let crowd = crowd::sample(world, &id, start, profile, desired, &prepared, &neighbors)?;
        let velocity = if let Some(sample) = &crowd {
            crowd::resolve(start, profile.radius + profile.skin_width, desired, sample)?
        } else {
            desired
        };
        state.request.sampled_revision = state.request.revision;
        state.sample = Some(NavigationSample2d {
            tick: context.tick,
            request_revision: state.request.revision,
            source_hash: prepared.source_hash().into(),
            preparation_hash: prepared.preparation_hash().into(),
            settings: agent,
            profile,
            controller: controller.clone(),
            start,
            target: next,
            velocity,
            crowd,
            requested_translation: crate::top_down::requested_translation(
                &controller,
                velocity,
                context.dt,
            ),
        });
        crate::submit_top_down_velocity_once(world, &id, velocity)?;
        if let Some(route) = &state.route {
            world
                .resource_mut::<cache::Navigation2dCache>()
                .unwrap()
                .routes
                .insert(id.clone(), route.clone());
        } else {
            world
                .resource_mut::<cache::Navigation2dCache>()
                .unwrap()
                .routes
                .remove(&id);
        }
        world.insert(&id, state)?;
    }
    Ok(())
}

pub(super) fn complete(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let ids = world.query_active::<NavigationAgent2d>();
    if world
        .query::<NavigationAgent2d>()
        .into_iter()
        .collect::<BTreeSet<_>>()
        != world
            .resource::<ownership::Navigation2dOwnership>()
            .unwrap()
            .owners
    {
        return Err("Navigation2D membership changed after follow; release before physics".into());
    }
    for id in ids {
        let agent = world.get::<NavigationAgent2d>(&id).unwrap();
        let mut state = world
            .get::<NavigationAgentState2d>(&id)
            .ok_or("Navigation2D state removed after follow")?
            .clone();
        let sample = state
            .sample
            .as_ref()
            .ok_or("Navigation2D submission missing")?;
        let (_, profile, controller) = geometry(world, &id, agent)?;
        let prepared = cache::observed_preparation(world, agent, profile)?;
        let motor = world.get::<TopDownMotor2d>(&id).unwrap();
        let receipt = motor
            .receipt
            .as_ref()
            .ok_or("Navigation2D movement receipt missing")?;
        if sample.tick != context.tick
            || sample.request_revision != state.request.revision
            || sample.crowd.as_ref().map(|s| &s.policy) != world.get::<NavigationCrowd2d>(&id)
            || sample.crowd.as_ref().is_some_and(|s| s.owner != id)
            || sample.settings != *agent
            || sample.profile != profile
            || sample.controller != controller
            || sample.source_hash != prepared.source_hash()
            || sample.preparation_hash != prepared.preparation_hash()
            || receipt.tick != sample.tick
            || receipt.intent_mode != TopDownIntentMode2d::Once
            || receipt.start_position != sample.start
            || receipt.requested_translation != sample.requested_translation
            || motor.desired_velocity != [0.; 2]
            || motor.intent_mode != TopDownIntentMode2d::Held
        {
            return Err("Navigation2D intent/source/authority changed between follow and completed physics receipt".into());
        }
        if matches!(
            state.status,
            NavigationStatus2d::Following | NavigationStatus2d::Arrived
        ) {
            if receipt.started_overlapping {
                state.status = NavigationStatus2d::Blocked;
                state.reason = NavigationReason2d::InitialOverlap;
            } else if at_final_waypoint(&state)
                && agent.destination.is_some_and(|goal| {
                    (Vec2::from_array(goal) - Vec2::from_array(receipt.end_position)).length()
                        <= agent.arrival_radius
                })
            {
                state.status = NavigationStatus2d::Arrived;
                state.reason = NavigationReason2d::Arrived;
                state.blocked_ticks = 0;
            } else {
                let no_progress = sample.target.is_none_or(|target| {
                    let target = Vec2::from_array(target);
                    (target - Vec2::from_array(receipt.end_position)).length() + 1e-5
                        >= (target - Vec2::from_array(receipt.start_position)).length()
                });
                if no_progress {
                    state.blocked_ticks = (state.blocked_ticks + 1).min(3600);
                } else {
                    state.blocked_ticks = 0;
                }
                if state.blocked_ticks >= agent.blocked_timeout_ticks {
                    state.status = NavigationStatus2d::Blocked;
                    state.reason = NavigationReason2d::CollisionTimeout;
                }
            }
        }
        state.last_motion = Some(receipt.clone());
        world.insert(&id, state)?;
    }
    Ok(())
}
