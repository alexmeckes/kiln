//! Serial policy sampling, one-tick submission and completed receipt admission.
use super::*;
use crate::{TopDownIntentMode2d, TopDownMotor2d, state::PhysicsState};
use engine_core::{EntityHandle, TickContext, Transform};
use engine_features::{NavigationProfile2d, NavigationRouteStatus2d, PreparedNavigation2d};
use glam::Vec2;
use std::{borrow::Cow, cell::RefCell, sync::Arc};

const MAX_NAV2D_SCRATCH_CAP: usize = MAX_NAVIGATION_AGENTS2D;

fn cap_vec_clear<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to(max_cap);
    }
}

fn cap_vec_retain<T>(vec: &mut Vec<T>, max_cap: usize) {
    if vec.len() > max_cap {
        vec.truncate(max_cap);
    }
    if vec.capacity() > max_cap {
        vec.shrink_to(max_cap);
    }
}

struct DeferredCrowdEntry {
    idx: usize,
    state: NavigationAgentState2d,
    next: Option<[f32; 2]>,
    desired: [f32; 2],
    route_changed: bool,
    crowd_policy: Option<NavigationCrowd2d>,
    grid_id: String,
}

struct FollowScratch {
    followers: Vec<FollowerSnapshot>,
    prepared: Vec<Arc<PreparedNavigation2d>>,
    crowd_frame: Vec<crowd::CrowdFrameEntry>,
    crowd_spatial: crowd::CrowdSpatialIndex2d,
    crowd_candidates: Vec<usize>,
    invalidate_indices: Vec<usize>,
    active_indices: Vec<usize>,
    deferred: Vec<DeferredCrowdEntry>,
    eval_slots: Vec<Option<usize>>,
}

impl FollowScratch {
    fn new() -> Self {
        Self {
            followers: Vec::new(),
            prepared: Vec::new(),
            crowd_frame: Vec::new(),
            crowd_spatial: crowd::CrowdSpatialIndex2d::new(),
            crowd_candidates: Vec::new(),
            invalidate_indices: Vec::new(),
            active_indices: Vec::new(),
            deferred: Vec::new(),
            eval_slots: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        cap_vec_retain(&mut self.followers, MAX_NAV2D_SCRATCH_CAP);
        cap_vec_clear(&mut self.prepared, MAX_NAV2D_SCRATCH_CAP);
        cap_vec_retain(&mut self.crowd_frame, MAX_NAV2D_SCRATCH_CAP);
        self.crowd_spatial.clear_and_cap(MAX_NAV2D_SCRATCH_CAP);
        cap_vec_clear(&mut self.crowd_candidates, MAX_NAV2D_SCRATCH_CAP);
        cap_vec_clear(&mut self.invalidate_indices, MAX_NAV2D_SCRATCH_CAP);
        cap_vec_clear(&mut self.active_indices, MAX_NAV2D_SCRATCH_CAP);
        cap_vec_clear(&mut self.deferred, MAX_NAV2D_SCRATCH_CAP);
        cap_vec_clear(&mut self.eval_slots, MAX_NAV2D_SCRATCH_CAP);
    }
}

struct CompleteUpdate {
    id: String,
    status: NavigationStatus2d,
    reason: NavigationReason2d,
    blocked_ticks: u32,
    receipt: TopDownReceipt2d,
}

thread_local! {
    static FOLLOW_SCRATCH: RefCell<FollowScratch> = RefCell::new(FollowScratch::new());
    static COMPLETE_SCRATCH: RefCell<Vec<CompleteUpdate>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct FollowerSnapshot {
    pub handle: EntityHandle,
    pub id: String,
    pub active: bool,
    pub start: [f32; 2],
    pub profile: NavigationProfile2d,
    pub controller: TopDownController2d,
}

pub(super) fn geometry_ref_from_view<'a>(
    world: &'a EngineWorld,
    view: &engine_core::EntityView<'a>,
    agent: &NavigationAgent2d,
    physics: Option<&'a PhysicsState>,
) -> Result<([f32; 2], NavigationProfile2d, &'a TopDownController2d), String> {
    validation::agent(agent)?;
    let id = view.id();
    let controller = view
        .get::<TopDownController2d>()
        .ok_or("Navigation2D requires TopDownController2d")?;
    if view.get::<TopDownMotor2d>().is_none() || agent.speed > controller.max_speed {
        return Err(
            "Navigation2D requires a top-down motor and speed <= controller max_speed".into(),
        );
    }
    let local = view
        .get::<Transform>()
        .ok_or("Navigation2D transform missing")?;
    let parent = if view.parent().is_some() {
        crate::geometry::parent(world, id)?
    } else {
        None
    };
    let cached = physics
        .and_then(|state| state.links.get_by_handle_checked(view.handle(), id))
        .filter(|link| link.last_local == *local && link.parent_matrix == parent);
    let transform: Cow<'_, Transform> = if let Some(link) = cached {
        Cow::Borrowed(&link.world_template)
    } else {
        Cow::Owned(crate::geometry::world_transform(local, parent)?)
    };
    let start = cached
        .and_then(|link| physics?.world.bodies.get(link.body))
        .map(|body| body.translation().to_array())
        .unwrap_or([transform.translation[0], transform.translation[1]]);
    crate::top_down::validate_geometry(
        controller,
        view.get::<crate::RigidBody2d>()
            .ok_or("Navigation2D body missing")?,
        view.get::<crate::Collider2d>()
            .ok_or("Navigation2D collider missing")?,
        transform.as_ref(),
    )?;
    let profile = NavigationProfile2d {
        radius: transform.scale[0] * 0.5,
        skin_width: controller.skin_width,
    };
    engine_features::validate_navigation_profile2d(&profile)?;
    Ok((start, profile, controller))
}

pub(super) fn geometry_ref<'a>(
    world: &'a EngineWorld,
    id: &str,
    agent: &NavigationAgent2d,
) -> Result<([f32; 2], NavigationProfile2d, &'a TopDownController2d), String> {
    validation::agent(agent)?;
    let view = world
        .entity_view(id)
        .ok_or("Navigation2D requires TopDownController2d")?;
    let physics = world.resource::<PhysicsState>();
    geometry_ref_from_view(world, &view, agent, physics)
}

pub(super) fn geometry(
    world: &EngineWorld,
    id: &str,
    agent: &NavigationAgent2d,
) -> Result<([f32; 2], NavigationProfile2d, TopDownController2d), String> {
    let (start, profile, controller) = geometry_ref(world, id, agent)?;
    Ok((start, profile, controller.clone()))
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

fn plan_sync(
    state: &mut NavigationAgentState2d,
    agent: &NavigationAgent2d,
    prepared: &PreparedNavigation2d,
    start: [f32; 2],
    tick: u64,
    fresh: bool,
) -> Result<(), String> {
    if !fresh && state.planned_tick.is_some() {
        if state.replan_count >= agent.max_replans {
            state.status = NavigationStatus2d::Blocked;
            state.reason = NavigationReason2d::ReplanLimit;
            return Ok(());
        }
        state.replan_count += 1;
    }
    state.planned_tick = Some(tick);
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

#[inline]
fn same_agent_bits(a: &NavigationAgent2d, b: &NavigationAgent2d) -> bool {
    a == b
        && a.speed.to_bits() == b.speed.to_bits()
        && a.arrival_radius.to_bits() == b.arrival_radius.to_bits()
        && match (a.destination, b.destination) {
            (Some(da), Some(db)) => {
                da[0].to_bits() == db[0].to_bits() && da[1].to_bits() == db[1].to_bits()
            }
            (None, None) => true,
            _ => false,
        }
}

struct SampleWrite<'a> {
    tick: u64,
    prepared: &'a PreparedNavigation2d,
    agent: &'a NavigationAgent2d,
    profile: NavigationProfile2d,
    controller: &'a TopDownController2d,
    start: [f32; 2],
    target: Option<[f32; 2]>,
    velocity: [f32; 2],
    crowd: Option<NavigationCrowdSample2d>,
    requested_translation: [f32; 2],
}

fn write_sample_in_place(state: &mut NavigationAgentState2d, write: SampleWrite<'_>) {
    let SampleWrite {
        tick,
        prepared,
        agent,
        profile,
        controller,
        start,
        target,
        velocity,
        crowd,
        requested_translation,
    } = write;
    if let Some(sample) = state.sample.as_mut() {
        sample.tick = tick;
        sample.request_revision = state.request.revision;
        if sample.source_hash != prepared.source_hash() {
            sample.source_hash.clear();
            sample.source_hash.push_str(prepared.source_hash());
        }
        if sample.preparation_hash != prepared.preparation_hash() {
            sample.preparation_hash.clear();
            sample
                .preparation_hash
                .push_str(prepared.preparation_hash());
        }
        if !same_agent_bits(&sample.settings, agent) {
            sample.settings.clone_from(agent);
        }
        sample.profile = profile;
        sample.controller = controller.clone();
        sample.start = start;
        sample.target = target;
        sample.velocity = velocity;
        sample.requested_translation = requested_translation;
        sample.crowd = crowd;
    } else {
        state.sample = Some(NavigationSample2d {
            tick,
            request_revision: state.request.revision,
            source_hash: prepared.source_hash().into(),
            preparation_hash: prepared.preparation_hash().into(),
            settings: agent.clone(),
            profile,
            controller: controller.clone(),
            start,
            target,
            velocity,
            crowd,
            requested_translation,
        });
    }
}

fn sync_route_cache_from_state(world: &mut EngineWorld, id: &str, route_changed: bool) {
    let needs_sync = {
        let cache = world.resource::<cache::Navigation2dCache>().unwrap();
        let state_route = world
            .get::<NavigationAgentState2d>(id)
            .unwrap()
            .route
            .as_ref();
        let cached = cache.routes.get(id);
        if route_changed {
            cached != state_route
        } else {
            state_route.is_some() != cached.is_some()
        }
    };
    if !needs_sync {
        return;
    }
    let route = world
        .get::<NavigationAgentState2d>(id)
        .unwrap()
        .route
        .clone();
    let cache = world.resource_mut::<cache::Navigation2dCache>().unwrap();
    if let Some(route) = route {
        cache.routes.insert(id.to_owned(), route);
    } else {
        cache.routes.remove(id);
    }
}

pub(super) fn follow(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.tick >= engine_core::MAX_TICK {
        return Err("Navigation2D sampled intent/source/profile is invalid".into());
    }
    if !world.has_component_type::<NavigationAgent2d>()
        && !budgeted::enabled(world)
        && !shared::enabled(world)
        && world
            .resource::<ownership::Navigation2dOwnership>()
            .is_some_and(|o| o.owners.is_empty())
    {
        dynamic::sample(world, context.tick)?;
        return Ok(());
    }
    let mut scratch = FOLLOW_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, FollowScratch::new()))
            .unwrap_or_else(|_| FollowScratch::new())
    });
    let result = follow_with_scratch(world, context, &mut scratch);
    scratch.clear_and_cap();
    FOLLOW_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

fn follow_with_scratch(
    world: &mut EngineWorld,
    context: &TickContext,
    scratch: &mut FollowScratch,
) -> Result<(), String> {
    let follower_count = ownership::before_follow_into(world, &mut scratch.followers)?;
    dynamic::sample(world, context.tick)?;
    cache::refresh_with_followers_into(
        world,
        &scratch.followers[..follower_count],
        &mut scratch.prepared,
    )?;
    ownership::invalidate_changed_routes_with_followers_into(
        world,
        &scratch.followers[..follower_count],
        &scratch.prepared[..follower_count],
        &mut scratch.invalidate_indices,
    )?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)?;
    shared::publish(world)?;
    if follower_count == 0 {
        return Ok(());
    }
    let (neighbor_count, max_neighbor_dist) = crowd::capture_with_followers_into(
        world,
        &scratch.followers[..follower_count],
        &mut scratch.crowd_frame,
    )?;
    let followers = &scratch.followers[..follower_count];
    let prepared_list = &scratch.prepared[..follower_count];
    let neighbors = &scratch.crowd_frame[..neighbor_count];
    if !neighbors.is_empty() {
        scratch.crowd_spatial.build(neighbors, max_neighbor_dist);
    }
    let shared_on = shared::enabled(world);
    let budgeted_on = budgeted::enabled(world);
    if !shared_on && !budgeted_on {
        // Parallel individual A* replan batch across active followers needing a route.
        let mut replanned_mask: Vec<bool> = Vec::new();
        if followers.len() >= budgeted::PARALLEL_NAV2D_REBUILD_THRESHOLD {
            struct ReplanJob2d {
                idx: usize,
                handle: EntityHandle,
                start: [f32; 2],
                goal: [f32; 2],
                max_cost: u32,
                fresh: bool,
            }
            let mut replan_jobs: Vec<ReplanJob2d> = Vec::new();
            for (idx, (follower, prepared)) in followers.iter().zip(prepared_list).enumerate() {
                if !follower.active {
                    continue;
                }
                let handle = follower.handle;
                let agent = world.get_by_handle::<NavigationAgent2d>(handle).unwrap();
                let state = world
                    .get_by_handle::<NavigationAgentState2d>(handle)
                    .unwrap();
                validation::state(state)?;
                if !agent.enabled || agent.destination.is_none() {
                    continue;
                }
                let fresh = state.sample.is_none()
                    || state.request.revision != state.request.sampled_revision
                    || state
                        .sample
                        .as_ref()
                        .is_some_and(|sample| !sample.settings.enabled && agent.enabled);
                let matches = !fresh && route_matches(state, agent, prepared);
                let due = fresh
                    || state.planned_tick.is_none_or(|tick| {
                        context.tick.saturating_sub(tick) >= u64::from(agent.replan_interval_ticks)
                    });
                let blocked_replan = !fresh
                    && state.status == NavigationStatus2d::Following
                    && state.blocked_ticks >= agent.replan_interval_ticks
                    && due;
                if state.status != NavigationStatus2d::Pending
                    && (fresh || ((!matches || blocked_replan) && due))
                {
                    if !fresh
                        && state.planned_tick.is_some()
                        && state.replan_count >= agent.max_replans
                    {
                        continue;
                    }
                    replan_jobs.push(ReplanJob2d {
                        idx,
                        handle,
                        start: follower.start,
                        goal: agent.destination.unwrap(),
                        max_cost: agent.max_cost,
                        fresh,
                    });
                }
            }
            if replan_jobs.len() >= budgeted::PARALLEL_NAV2D_REBUILD_THRESHOLD {
                let min_chunk = (replan_jobs.len() / crate::parallel::worker_count()).max(1);
                let results =
                    crate::parallel::try_map_indexed(replan_jobs.len(), min_chunk, |k| {
                        let job = &replan_jobs[k];
                        prepared_list[job.idx].route(job.start, job.goal, job.max_cost)
                    })?;
                replanned_mask.resize(followers.len(), false);
                for (job, result) in replan_jobs.into_iter().zip(results) {
                    let state = world
                        .get_mut_by_handle::<NavigationAgentState2d>(job.handle)
                        .unwrap();
                    if job.fresh {
                        state.replan_count = 0;
                        state.blocked_ticks = 0;
                        state.waypoint = 0;
                        state.planned_tick = None;
                    } else if state.planned_tick.is_some() {
                        state.replan_count += 1;
                    }
                    state.planned_tick = Some(context.tick);
                    accept_route(state, result);
                    replanned_mask[job.idx] = true;
                }
            }
        }
        if neighbors.is_empty() {
            for (idx, (follower, prepared)) in followers.iter().zip(prepared_list).enumerate() {
                if !follower.active {
                    continue;
                }
                let already_replanned = replanned_mask.get(idx).copied().unwrap_or(false);
                let handle = follower.handle;
                let id = follower.id.as_str();
                let (
                    agent_enabled,
                    agent_destination,
                    agent_speed,
                    agent_max_cost,
                    agent_replan_interval_ticks,
                    agent_max_replans,
                    agent_clone_if_needed,
                ) = {
                    let agent = world.get_by_handle::<NavigationAgent2d>(handle).unwrap();
                    let state = world
                        .get_by_handle::<NavigationAgentState2d>(handle)
                        .unwrap();
                    validation::state(state)?;
                    let settings_match = state
                        .sample
                        .as_ref()
                        .is_some_and(|sample| same_agent_bits(&sample.settings, agent));
                    (
                        agent.enabled,
                        agent.destination,
                        agent.speed,
                        agent.max_cost,
                        agent.replan_interval_ticks,
                        agent.max_replans,
                        (!settings_match).then(|| agent.clone()),
                    )
                };
                let mut route_changed = already_replanned;
                let velocity = {
                    let state = world
                        .get_mut_by_handle::<NavigationAgentState2d>(handle)
                        .unwrap();
                    let fresh = !already_replanned
                        && (state.sample.is_none()
                            || state.request.revision != state.request.sampled_revision
                            || state
                                .sample
                                .as_ref()
                                .is_some_and(|sample| !sample.settings.enabled && agent_enabled));
                    if fresh {
                        state.replan_count = 0;
                        state.blocked_ticks = 0;
                        if state.route.is_some() {
                            state.route = None;
                            route_changed = true;
                        }
                        state.waypoint = 0;
                        state.planned_tick = None;
                    }
                    let mut next = None;
                    if !agent_enabled || agent_destination.is_none() {
                        state.status = if agent_enabled {
                            NavigationStatus2d::Idle
                        } else {
                            NavigationStatus2d::Disabled
                        };
                        state.reason = if agent_enabled {
                            NavigationReason2d::NoDestination
                        } else {
                            NavigationReason2d::Disabled
                        };
                        if state.route.is_some() {
                            state.route = None;
                            route_changed = true;
                        }
                        state.waypoint = 0;
                        state.blocked_ticks = 0;
                    } else {
                        let matches = state.route.as_ref().is_some_and(|route| {
                            route.source_hash == prepared.source_hash()
                                && route.preparation_hash == prepared.preparation_hash()
                                && Some(route.query.goal) == agent_destination
                                && route.query.max_cost == agent_max_cost
                        });
                        let due = state.planned_tick.is_none_or(|tick| {
                            context.tick.saturating_sub(tick)
                                >= u64::from(agent_replan_interval_ticks)
                        });
                        let blocked_replan = state.status == NavigationStatus2d::Following
                            && state.blocked_ticks >= agent_replan_interval_ticks
                            && due;
                        if !already_replanned
                            && state.status != NavigationStatus2d::Pending
                            && (fresh || ((!matches || blocked_replan) && due))
                        {
                            if !fresh && state.planned_tick.is_some() {
                                if state.replan_count >= agent_max_replans {
                                    state.status = NavigationStatus2d::Blocked;
                                    state.reason = NavigationReason2d::ReplanLimit;
                                } else {
                                    state.replan_count += 1;
                                    state.planned_tick = Some(context.tick);
                                    let result = prepared.route(
                                        follower.start,
                                        agent_destination
                                            .ok_or("Navigation2D plan requires destination")?,
                                        agent_max_cost,
                                    )?;
                                    accept_route(state, result);
                                    route_changed = true;
                                }
                            } else {
                                state.planned_tick = Some(context.tick);
                                let result = prepared.route(
                                    follower.start,
                                    agent_destination
                                        .ok_or("Navigation2D plan requires destination")?,
                                    agent_max_cost,
                                )?;
                                accept_route(state, result);
                                route_changed = true;
                            }
                        }
                        let matches_now = state.route.as_ref().is_some_and(|route| {
                            route.source_hash == prepared.source_hash()
                                && route.preparation_hash == prepared.preparation_hash()
                                && Some(route.query.goal) == agent_destination
                                && route.query.max_cost == agent_max_cost
                        });
                        if !matches_now {
                            if !matches!(
                                state.status,
                                NavigationStatus2d::Blocked | NavigationStatus2d::Pending
                            ) {
                                state.status = NavigationStatus2d::Idle;
                                state.reason = NavigationReason2d::SourceChanged;
                            }
                        } else if state.status == NavigationStatus2d::Following {
                            next = target(state, follower.start);
                            if let Some(point) = next
                                && !prepared.segment_clear(follower.start, point)?
                            {
                                next = None;
                                if due {
                                    if state.planned_tick.is_some() {
                                        if state.replan_count >= agent_max_replans {
                                            state.status = NavigationStatus2d::Blocked;
                                            state.reason = NavigationReason2d::ReplanLimit;
                                        } else {
                                            state.replan_count += 1;
                                            state.planned_tick = Some(context.tick);
                                            let result = prepared.route(
                                                follower.start,
                                                agent_destination.ok_or(
                                                    "Navigation2D plan requires destination",
                                                )?,
                                                agent_max_cost,
                                            )?;
                                            accept_route(state, result);
                                            route_changed = true;
                                        }
                                    } else {
                                        state.planned_tick = Some(context.tick);
                                        let result = prepared.route(
                                            follower.start,
                                            agent_destination
                                                .ok_or("Navigation2D plan requires destination")?,
                                            agent_max_cost,
                                        )?;
                                        accept_route(state, result);
                                        route_changed = true;
                                    }
                                }
                                if state.status == NavigationStatus2d::Following {
                                    next = target(state, follower.start).filter(|point| {
                                        prepared
                                            .segment_clear(follower.start, *point)
                                            .unwrap_or(false)
                                    });
                                }
                            }
                        }
                    }
                    let velocity = velocity(follower.start, next, agent_speed);
                    state.request.sampled_revision = state.request.revision;
                    let requested_translation = crate::top_down::requested_translation(
                        &follower.controller,
                        velocity,
                        context.dt,
                    );
                    if let Some(sample) = state.sample.as_mut() {
                        sample.tick = context.tick;
                        sample.request_revision = state.request.revision;
                        if sample.source_hash != prepared.source_hash() {
                            sample.source_hash.clear();
                            sample.source_hash.push_str(prepared.source_hash());
                        }
                        if sample.preparation_hash != prepared.preparation_hash() {
                            sample.preparation_hash.clear();
                            sample
                                .preparation_hash
                                .push_str(prepared.preparation_hash());
                        }
                        if let Some(agent_owned) = agent_clone_if_needed {
                            sample.settings = agent_owned;
                        }
                        sample.profile = follower.profile;
                        sample.controller = follower.controller.clone();
                        sample.start = follower.start;
                        sample.target = next;
                        sample.velocity = velocity;
                        sample.requested_translation = requested_translation;
                        sample.crowd = None;
                    } else {
                        state.sample = Some(NavigationSample2d {
                            tick: context.tick,
                            request_revision: state.request.revision,
                            source_hash: prepared.source_hash().into(),
                            preparation_hash: prepared.preparation_hash().into(),
                            settings: agent_clone_if_needed.unwrap(),
                            profile: follower.profile,
                            controller: follower.controller.clone(),
                            start: follower.start,
                            target: next,
                            velocity,
                            crowd: None,
                            requested_translation,
                        });
                    }
                    velocity
                };
                crate::submit_top_down_velocity_once(world, id, velocity)?;
                sync_route_cache_from_state(world, id, route_changed);
            }
            return Ok(());
        }
        let parallel_crowd = followers.len() >= crowd::PARALLEL_CROWD_THRESHOLD2D;
        if parallel_crowd {
            scratch.deferred.clear();
            for (idx, (follower, prepared)) in followers.iter().zip(prepared_list).enumerate() {
                if !follower.active {
                    continue;
                }
                let id = &follower.id;
                validation::state(world.get::<NavigationAgentState2d>(id).unwrap())?;
                let already_replanned = replanned_mask.get(idx).copied().unwrap_or(false);
                let mut state =
                    std::mem::take(world.get_mut::<NavigationAgentState2d>(id).unwrap());
                let mut route_changed = already_replanned;
                struct CrowdPreStep {
                    next: Option<[f32; 2]>,
                    desired: [f32; 2],
                    crowd_policy: Option<NavigationCrowd2d>,
                    grid_id: String,
                }
                let step_result: Result<CrowdPreStep, String> = (|| {
                    let agent = world.get::<NavigationAgent2d>(id).unwrap();
                    let fresh = !already_replanned
                        && (state.sample.is_none()
                            || state.request.revision != state.request.sampled_revision
                            || state
                                .sample
                                .as_ref()
                                .is_some_and(|sample| !sample.settings.enabled && agent.enabled));
                    if fresh {
                        state.replan_count = 0;
                        state.blocked_ticks = 0;
                        if state.route.is_some() {
                            state.route = None;
                            route_changed = true;
                        }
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
                        if state.route.is_some() {
                            state.route = None;
                            route_changed = true;
                        }
                        state.waypoint = 0;
                        state.blocked_ticks = 0;
                    } else {
                        let matches = route_matches(&state, agent, prepared);
                        let due = state.planned_tick.is_none_or(|tick| {
                            context.tick.saturating_sub(tick)
                                >= u64::from(agent.replan_interval_ticks)
                        });
                        let blocked_replan = state.status == NavigationStatus2d::Following
                            && state.blocked_ticks >= agent.replan_interval_ticks
                            && due;
                        if !already_replanned
                            && state.status != NavigationStatus2d::Pending
                            && (fresh || ((!matches || blocked_replan) && due))
                        {
                            plan_sync(
                                &mut state,
                                agent,
                                prepared,
                                follower.start,
                                context.tick,
                                fresh,
                            )?;
                            route_changed = true;
                        }
                        if !route_matches(&state, agent, prepared) {
                            if !matches!(
                                state.status,
                                NavigationStatus2d::Blocked | NavigationStatus2d::Pending
                            ) {
                                state.status = NavigationStatus2d::Idle;
                                state.reason = NavigationReason2d::SourceChanged;
                            }
                        } else if state.status == NavigationStatus2d::Following {
                            next = target(&mut state, follower.start);
                            if let Some(point) = next
                                && !prepared.segment_clear(follower.start, point)?
                            {
                                next = None;
                                if due {
                                    plan_sync(
                                        &mut state,
                                        agent,
                                        prepared,
                                        follower.start,
                                        context.tick,
                                        false,
                                    )?;
                                    route_changed = true;
                                }
                                if state.status == NavigationStatus2d::Following {
                                    next = target(&mut state, follower.start).filter(|point| {
                                        prepared
                                            .segment_clear(follower.start, *point)
                                            .unwrap_or(false)
                                    });
                                }
                            }
                        }
                    }
                    let desired = velocity(follower.start, next, agent.speed);
                    let crowd_policy = world.get::<NavigationCrowd2d>(id).cloned();
                    Ok(CrowdPreStep {
                        next,
                        desired,
                        crowd_policy,
                        grid_id: agent.grid.clone(),
                    })
                })();
                match step_result {
                    Ok(pre) => {
                        scratch.deferred.push(DeferredCrowdEntry {
                            idx,
                            state,
                            next: pre.next,
                            desired: pre.desired,
                            route_changed,
                            crowd_policy: pre.crowd_policy,
                            grid_id: pre.grid_id,
                        });
                    }
                    Err(err) => {
                        *world.get_mut::<NavigationAgentState2d>(id).unwrap() = state;
                        return Err(err);
                    }
                }
            }
            let mut eval_inputs = Vec::with_capacity(scratch.deferred.len());
            scratch.eval_slots.clear();
            for entry in &scratch.deferred {
                if let Some(policy) = &entry.crowd_policy {
                    scratch.eval_slots.push(Some(eval_inputs.len()));
                    let follower = &followers[entry.idx];
                    eval_inputs.push(crowd::CrowdEvalInput {
                        id: follower.id.as_str(),
                        grid_id: entry.grid_id.as_str(),
                        policy: policy.clone(),
                        start: follower.start,
                        profile: follower.profile,
                        desired: entry.desired,
                        grid: &prepared_list[entry.idx],
                    });
                } else {
                    scratch.eval_slots.push(None);
                }
            }
            let eval_result =
                crowd::sample_and_resolve_batch(&eval_inputs, neighbors, &scratch.crowd_spatial);
            let mut eval_outputs = match eval_result {
                Ok(out) => out.into_iter().map(Some).collect::<Vec<_>>(),
                Err(err) => {
                    for entry in scratch.deferred.drain(..) {
                        let id = &followers[entry.idx].id;
                        *world.get_mut::<NavigationAgentState2d>(id).unwrap() = entry.state;
                    }
                    return Err(err);
                }
            };
            for (slot, mut entry) in scratch.eval_slots.drain(..).zip(scratch.deferred.drain(..)) {
                let follower = &followers[entry.idx];
                let prepared = &prepared_list[entry.idx];
                let id = &follower.id;
                let (crowd_sample, resolved_vel) = if let Some(eval_idx) = slot {
                    let (s, v) = eval_outputs[eval_idx].take().unwrap();
                    (Some(s), v)
                } else {
                    (None, entry.desired)
                };
                entry.state.request.sampled_revision = entry.state.request.revision;
                let requested_translation = crate::top_down::requested_translation(
                    &follower.controller,
                    resolved_vel,
                    context.dt,
                );
                let agent = world.get::<NavigationAgent2d>(id).unwrap().clone();
                write_sample_in_place(
                    &mut entry.state,
                    SampleWrite {
                        tick: context.tick,
                        prepared,
                        agent: &agent,
                        profile: follower.profile,
                        controller: &follower.controller,
                        start: follower.start,
                        target: entry.next,
                        velocity: resolved_vel,
                        crowd: crowd_sample,
                        requested_translation,
                    },
                );
                *world.get_mut::<NavigationAgentState2d>(id).unwrap() = entry.state;
                crate::submit_top_down_velocity_once(world, id, resolved_vel)?;
                sync_route_cache_from_state(world, id, entry.route_changed);
            }
            return Ok(());
        }
        for (idx, (follower, prepared)) in followers.iter().zip(prepared_list).enumerate() {
            if !follower.active {
                continue;
            }
            let already_replanned = replanned_mask.get(idx).copied().unwrap_or(false);
            let id = &follower.id;
            validation::state(world.get::<NavigationAgentState2d>(id).unwrap())?;
            let mut state = std::mem::take(world.get_mut::<NavigationAgentState2d>(id).unwrap());
            let mut route_changed = already_replanned;
            let step_result: Result<[f32; 2], String> = (|| {
                let agent = world.get::<NavigationAgent2d>(id).unwrap();
                let fresh = !already_replanned
                    && (state.sample.is_none()
                        || state.request.revision != state.request.sampled_revision
                        || state
                            .sample
                            .as_ref()
                            .is_some_and(|sample| !sample.settings.enabled && agent.enabled));
                if fresh {
                    state.replan_count = 0;
                    state.blocked_ticks = 0;
                    if state.route.is_some() {
                        state.route = None;
                        route_changed = true;
                    }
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
                    if state.route.is_some() {
                        state.route = None;
                        route_changed = true;
                    }
                    state.waypoint = 0;
                    state.blocked_ticks = 0;
                } else {
                    let matches = route_matches(&state, agent, prepared);
                    let due = state.planned_tick.is_none_or(|tick| {
                        context.tick.saturating_sub(tick) >= u64::from(agent.replan_interval_ticks)
                    });
                    let blocked_replan = state.status == NavigationStatus2d::Following
                        && state.blocked_ticks >= agent.replan_interval_ticks
                        && due;
                    if !already_replanned
                        && state.status != NavigationStatus2d::Pending
                        && (fresh || ((!matches || blocked_replan) && due))
                    {
                        plan_sync(
                            &mut state,
                            agent,
                            prepared,
                            follower.start,
                            context.tick,
                            fresh,
                        )?;
                        route_changed = true;
                    }
                    if !route_matches(&state, agent, prepared) {
                        if !matches!(
                            state.status,
                            NavigationStatus2d::Blocked | NavigationStatus2d::Pending
                        ) {
                            state.status = NavigationStatus2d::Idle;
                            state.reason = NavigationReason2d::SourceChanged;
                        }
                    } else if state.status == NavigationStatus2d::Following {
                        next = target(&mut state, follower.start);
                        if let Some(point) = next
                            && !prepared.segment_clear(follower.start, point)?
                        {
                            next = None;
                            if due {
                                plan_sync(
                                    &mut state,
                                    agent,
                                    prepared,
                                    follower.start,
                                    context.tick,
                                    false,
                                )?;
                                route_changed = true;
                            }
                            if state.status == NavigationStatus2d::Following {
                                next = target(&mut state, follower.start).filter(|point| {
                                    prepared
                                        .segment_clear(follower.start, *point)
                                        .unwrap_or(false)
                                });
                            }
                        }
                    }
                }
                let desired = velocity(follower.start, next, agent.speed);
                let reusable_crowd = state.sample.as_mut().and_then(|s| s.crowd.take());
                let crowd = crowd::sample_into(
                    world,
                    &crowd::CrowdSampleInput {
                        id,
                        start: follower.start,
                        profile: follower.profile,
                        desired,
                        grid: prepared,
                        frame: neighbors,
                        spatial: &scratch.crowd_spatial,
                    },
                    &mut scratch.crowd_candidates,
                    reusable_crowd,
                )?;
                let velocity = if let Some(sample) = &crowd {
                    crowd::resolve(
                        follower.start,
                        follower.profile.radius + follower.profile.skin_width,
                        desired,
                        sample,
                    )?
                } else {
                    desired
                };
                state.request.sampled_revision = state.request.revision;
                let requested_translation = crate::top_down::requested_translation(
                    &follower.controller,
                    velocity,
                    context.dt,
                );
                write_sample_in_place(
                    &mut state,
                    SampleWrite {
                        tick: context.tick,
                        prepared,
                        agent,
                        profile: follower.profile,
                        controller: &follower.controller,
                        start: follower.start,
                        target: next,
                        velocity,
                        crowd,
                        requested_translation,
                    },
                );
                Ok(velocity)
            })();
            *world.get_mut::<NavigationAgentState2d>(id).unwrap() = state;
            let velocity = step_result?;
            crate::submit_top_down_velocity_once(world, id, velocity)?;
            sync_route_cache_from_state(world, id, route_changed);
        }
        return Ok(());
    }
    let mut admissions_remaining = MAX_NAVIGATION_ADMISSIONS_PER_TICK2D;
    let mut extractions_remaining = shared::MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK2D;
    scratch.active_indices.clear();
    for (idx, f) in followers.iter().enumerate() {
        if f.active {
            scratch.active_indices.push(idx);
        }
    }
    if let Some(cursor) =
        budgeted::admission_cursor(world).or_else(|| shared::admission_cursor(world))
    {
        let next = scratch
            .active_indices
            .partition_point(|&idx| followers[idx].id.as_str() <= cursor);
        scratch.active_indices.rotate_left(next);
    }
    let mut agent = NavigationAgent2d::default();
    for &idx in &scratch.active_indices {
        let follower = &followers[idx];
        let prepared = &prepared_list[idx];
        let id = &follower.id;
        {
            let src = world.get::<NavigationAgent2d>(id).unwrap();
            agent.grid.clear();
            agent.grid.push_str(&src.grid);
            agent.destination = src.destination;
            agent.speed = src.speed;
            agent.arrival_radius = src.arrival_radius;
            agent.enabled = src.enabled;
            if agent.excluded_cells != src.excluded_cells {
                agent.excluded_cells.clear();
                agent
                    .excluded_cells
                    .extend(src.excluded_cells.iter().copied());
            }
            agent.max_cost = src.max_cost;
            agent.blocked_timeout_ticks = src.blocked_timeout_ticks;
            agent.replan_interval_ticks = src.replan_interval_ticks;
            agent.max_replans = src.max_replans;
        }
        validation::state(world.get::<NavigationAgentState2d>(id).unwrap())?;
        let mut state = std::mem::take(world.get_mut::<NavigationAgentState2d>(id).unwrap());
        let mut route_changed = false;
        let step_result: Result<[f32; 2], String> = (|| {
            let fresh = state.sample.is_none()
                || state.request.revision != state.request.sampled_revision
                || state
                    .sample
                    .as_ref()
                    .is_some_and(|sample| !sample.settings.enabled && agent.enabled);
            if fresh {
                state.replan_count = 0;
                state.blocked_ticks = 0;
                if state.route.is_some() {
                    state.route = None;
                    route_changed = true;
                }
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
                if state.route.is_some() {
                    state.route = None;
                    route_changed = true;
                }
                state.waypoint = 0;
                state.blocked_ticks = 0;
            } else {
                let had_route = state.route.is_some();
                let planning = if shared_on {
                    shared::poll(world, id, &mut state, &mut extractions_remaining)?
                } else {
                    budgeted::poll(world, id, &mut state)?
                };
                if had_route != state.route.is_some() {
                    route_changed = true;
                }
                if !planning
                    && state.status == NavigationStatus2d::Pending
                    && matches!(
                        state.reason,
                        NavigationReason2d::QueueCapacity | NavigationReason2d::AdmissionBudget
                    )
                {
                    if state.route.is_some() {
                        route_changed = true;
                    }
                    if shared_on {
                        shared::submit(
                            world,
                            id,
                            &mut state,
                            &agent,
                            prepared,
                            follower.start,
                            &mut admissions_remaining,
                        )?;
                    } else {
                        budgeted::submit(
                            world,
                            id,
                            &mut state,
                            &agent,
                            prepared,
                            follower.start,
                            &mut admissions_remaining,
                        )?;
                    }
                }
                let matches = route_matches(&state, &agent, prepared);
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
                        id,
                        &mut state,
                        PlanRequest {
                            agent: &agent,
                            prepared,
                            start: follower.start,
                            tick: context.tick,
                            fresh,
                            admissions_remaining: &mut admissions_remaining,
                        },
                    )?;
                    route_changed = true;
                }
                if !route_matches(&state, &agent, prepared) {
                    // Old policy is never applied while a direct-edit replan is throttled.
                    if !matches!(
                        state.status,
                        NavigationStatus2d::Blocked | NavigationStatus2d::Pending
                    ) {
                        state.status = NavigationStatus2d::Idle;
                        state.reason = NavigationReason2d::SourceChanged;
                    }
                } else if state.status == NavigationStatus2d::Following {
                    next = target(&mut state, follower.start);
                    if let Some(point) = next
                        && !prepared.segment_clear(follower.start, point)?
                    {
                        next = None;
                        if due {
                            plan(
                                world,
                                id,
                                &mut state,
                                PlanRequest {
                                    agent: &agent,
                                    prepared,
                                    start: follower.start,
                                    tick: context.tick,
                                    fresh: false,
                                    admissions_remaining: &mut admissions_remaining,
                                },
                            )?;
                            route_changed = true;
                        }
                        if state.status == NavigationStatus2d::Following {
                            next = target(&mut state, follower.start).filter(|point| {
                                prepared
                                    .segment_clear(follower.start, *point)
                                    .unwrap_or(false)
                            });
                        }
                    }
                }
            }
            let desired = velocity(follower.start, next, agent.speed);
            let reusable_crowd = state.sample.as_mut().and_then(|s| s.crowd.take());
            let crowd = crowd::sample_into(
                world,
                &crowd::CrowdSampleInput {
                    id,
                    start: follower.start,
                    profile: follower.profile,
                    desired,
                    grid: prepared,
                    frame: neighbors,
                    spatial: &scratch.crowd_spatial,
                },
                &mut scratch.crowd_candidates,
                reusable_crowd,
            )?;
            let velocity = if let Some(sample) = &crowd {
                crowd::resolve(
                    follower.start,
                    follower.profile.radius + follower.profile.skin_width,
                    desired,
                    sample,
                )?
            } else {
                desired
            };
            state.request.sampled_revision = state.request.revision;
            let requested_translation =
                crate::top_down::requested_translation(&follower.controller, velocity, context.dt);
            write_sample_in_place(
                &mut state,
                SampleWrite {
                    tick: context.tick,
                    prepared,
                    agent: &agent,
                    profile: follower.profile,
                    controller: &follower.controller,
                    start: follower.start,
                    target: next,
                    velocity,
                    crowd,
                    requested_translation,
                },
            );
            validation::state(&state)?;
            Ok(velocity)
        })();
        *world.get_mut::<NavigationAgentState2d>(id).unwrap() = state;
        let velocity = step_result?;
        crate::submit_top_down_velocity_once(world, id, velocity)?;
        sync_route_cache_from_state(world, id, route_changed);
    }
    Ok(())
}

pub(super) fn complete(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<NavigationAgent2d>()
        && world
            .resource::<ownership::Navigation2dOwnership>()
            .is_some_and(|o| o.owners.is_empty())
    {
        return Ok(());
    }
    {
        let owners = &world
            .resource::<ownership::Navigation2dOwnership>()
            .unwrap()
            .owners;
        let same = world
            .iter::<NavigationAgent2d>()
            .map(|(id, _)| id)
            .eq(owners.iter().map(String::as_str));
        if !same {
            return Err(
                "Navigation2D membership changed after follow; release before physics".into(),
            );
        }
    }
    let mut updates = COMPLETE_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    let result = (|| -> Result<(), String> {
        let mut count = 0usize;
        {
            let has_activation = world.has_activation_overrides();
            let physics = world.resource::<PhysicsState>();
            let mut memo = cache::ObservedPreparationMemo::new();
            for (view, agent) in world.iter_views_with::<NavigationAgent2d>() {
                if has_activation && !view.is_active() {
                    continue;
                }
                let id = view.id();
                let state = view
                    .get::<NavigationAgentState2d>()
                    .ok_or("Navigation2D state removed after follow")?;
                let sample = state
                    .sample
                    .as_ref()
                    .ok_or("Navigation2D submission missing")?;
                let (_, profile, controller) =
                    geometry_ref_from_view(world, &view, agent, physics)?;
                let prepared = memo.get(world, agent, profile)?;
                let motor = view.get::<TopDownMotor2d>().unwrap();
                let receipt = motor
                    .receipt
                    .as_ref()
                    .ok_or("Navigation2D movement receipt missing")?;
                if sample.tick != context.tick
                    || sample.request_revision != state.request.revision
                    || sample.crowd.as_ref().map(|s| &s.policy) != view.get::<NavigationCrowd2d>()
                    || sample.crowd.as_ref().is_some_and(|s| s.owner != id)
                    || sample.settings != *agent
                    || sample.profile != profile
                    || sample.controller != *controller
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
                crate::top_down::validate_receipt(receipt)?;
                let mut status = state.status;
                let mut reason = state.reason;
                let mut blocked_ticks = state.blocked_ticks;
                if matches!(
                    status,
                    NavigationStatus2d::Following | NavigationStatus2d::Arrived
                ) {
                    if receipt.started_overlapping {
                        status = NavigationStatus2d::Blocked;
                        reason = NavigationReason2d::InitialOverlap;
                    } else if at_final_waypoint(state)
                        && agent.destination.is_some_and(|goal| {
                            (Vec2::from_array(goal) - Vec2::from_array(receipt.end_position))
                                .length()
                                <= agent.arrival_radius
                        })
                    {
                        status = NavigationStatus2d::Arrived;
                        reason = NavigationReason2d::Arrived;
                        blocked_ticks = 0;
                    } else {
                        let no_progress = sample.target.is_none_or(|target| {
                            let target = Vec2::from_array(target);
                            (target - Vec2::from_array(receipt.end_position)).length() + 1e-5
                                >= (target - Vec2::from_array(receipt.start_position)).length()
                        });
                        if no_progress {
                            blocked_ticks = (blocked_ticks + 1).min(3600);
                        } else {
                            blocked_ticks = 0;
                        }
                        if blocked_ticks >= agent.blocked_timeout_ticks {
                            status = NavigationStatus2d::Blocked;
                            reason = NavigationReason2d::CollisionTimeout;
                        }
                    }
                }
                if count < updates.len() {
                    let slot = &mut updates[count];
                    slot.id.clear();
                    slot.id.push_str(id);
                    slot.status = status;
                    slot.reason = reason;
                    slot.blocked_ticks = blocked_ticks;
                    crate::top_down::copy_receipt_into(&mut slot.receipt, receipt);
                } else {
                    updates.push(CompleteUpdate {
                        id: id.to_owned(),
                        status,
                        reason,
                        blocked_ticks,
                        receipt: receipt.clone(),
                    });
                }
                count += 1;
            }
        }
        for update in &updates[..count] {
            let state = world.get_mut::<NavigationAgentState2d>(&update.id).unwrap();
            state.status = update.status;
            state.reason = update.reason;
            state.blocked_ticks = update.blocked_ticks;
            if let Some(existing) = state.last_motion.as_mut() {
                crate::top_down::copy_receipt_into(existing, &update.receipt);
            } else {
                state.last_motion = Some(update.receipt.clone());
            }
        }
        Ok(())
    })();
    cap_vec_retain(&mut updates, MAX_NAV2D_SCRATCH_CAP);
    COMPLETE_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = updates;
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation2d::test_fixture as fixture;
    use engine_core::InputState;

    #[test]
    fn wave46_navigation2d_runtime_and_crowd_scratch_parity_and_bounded_caps() {
        let actor_b = "b1000000-0000-4000-8000-000000000002";
        let mut scene = fixture::scene([6.5, 4.5]);

        // Add crowd policy to the primary actor and spawn a second opposing crowd follower.
        let crowd_policy = serde_json::json!({
            "neighbor_distance": 6.0,
            "horizon_ticks": 30,
            "priority": 1
        });
        scene
            .entities
            .get_mut(fixture::ACTOR)
            .unwrap()
            .components
            .insert(crowd::NAVIGATION_CROWD2D.into(), crowd_policy.clone());

        let mut second = scene.entities.get(fixture::ACTOR).unwrap().clone();
        second.label = "Second Crowd Follower".into();
        second.components.insert(
            "engine.transform3d@1".into(),
            serde_json::json!({
                "translation": [6.5, 4.5, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [0.5, 0.5, 1.0]
            }),
        );
        second.components.insert(
            NAVIGATION_AGENT2D.into(),
            serde_json::json!({
                "grid": fixture::GRID,
                "destination": [1.5, 1.5],
                "speed": 3.0,
                "arrival_radius": 0.25,
                "replan_interval_ticks": 8,
                "blocked_timeout_ticks": 60,
                "max_replans": 4,
                "max_cost": 10000,
                "enabled": true
            }),
        );
        second.components.insert(
            crowd::NAVIGATION_CROWD2D.into(),
            serde_json::json!({
                "neighbor_distance": 6.0,
                "horizon_ticks": 30,
                "priority": 0
            }),
        );
        scene.entities.insert(actor_b.into(), second);

        let mut engine = fixture::builder().unwrap().build(scene, 46).unwrap();

        // Warm scratch over initial ticks, then record steady-state scratch capacities.
        for _ in 0..8 {
            engine.step(InputState::default()).unwrap();
        }
        let cp = engine.checkpoint().unwrap();
        let hash_at_8 = engine.state_hash().unwrap();

        let caps_after_warmup = FOLLOW_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.followers.capacity(),
                s.prepared.capacity(),
                s.crowd_frame.capacity(),
                s.invalidate_indices.capacity(),
                s.active_indices.capacity(),
            )
        });
        let complete_cap_warmup = COMPLETE_SCRATCH.with(|cell| cell.borrow().capacity());
        assert!(caps_after_warmup.0 <= MAX_NAV2D_SCRATCH_CAP);
        assert!(caps_after_warmup.2 <= MAX_NAV2D_SCRATCH_CAP);
        assert!(complete_cap_warmup <= MAX_NAV2D_SCRATCH_CAP);

        for _ in 0..24 {
            engine.step(InputState::default()).unwrap();
        }
        let hash_at_32 = engine.state_hash().unwrap();

        // Capacities must remain stable and bounded across steady-state ticks.
        let caps_after_steady = FOLLOW_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.followers.capacity(),
                s.prepared.capacity(),
                s.crowd_frame.capacity(),
                s.invalidate_indices.capacity(),
                s.active_indices.capacity(),
            )
        });
        let complete_cap_steady = COMPLETE_SCRATCH.with(|cell| cell.borrow().capacity());
        assert_eq!(caps_after_warmup, caps_after_steady);
        assert_eq!(complete_cap_warmup, complete_cap_steady);

        // Verify both crowd followers produced deterministic steering & checkpoint parity.
        let state_a = engine
            .world()
            .get::<NavigationAgentState2d>(fixture::ACTOR)
            .unwrap();
        let state_b = engine
            .world()
            .get::<NavigationAgentState2d>(actor_b)
            .unwrap();
        assert!(
            state_a
                .sample
                .as_ref()
                .and_then(|s| s.crowd.as_ref())
                .is_some()
        );
        assert!(
            state_b
                .sample
                .as_ref()
                .and_then(|s| s.crowd.as_ref())
                .is_some()
        );

        engine.restore(cp).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_at_8);
        for _ in 0..24 {
            engine.step(InputState::default()).unwrap();
        }
        assert_eq!(engine.state_hash().unwrap(), hash_at_32);
    }
}
