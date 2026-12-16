//! Fixed-tick planning, capsule intent submission and post-sweep observations.
use super::*;
use engine_core::{TICK_HZ, TickContext};
use engine_features::{NavigationRouteRequest, NavigationRouteStatus};
use glam::Vec2;

pub(super) fn displacement(start: [f32; 3], target: Option<[f32; 3]>, speed: f32) -> [f32; 3] {
    let Some(target) = target else { return [0.; 3] };
    let delta = Vec2::new(target[0] - start[0], target[2] - start[2]);
    let length = delta.length();
    if length == 0. {
        return [0.; 3];
    }
    let step = delta * ((speed / TICK_HZ as f32).min(length) / length);
    [step.x, 0., step.y]
}
pub(super) fn sampled_displacement(sample: &NavigationSample) -> Result<[f32; 3], String> {
    let preferred = displacement(sample.start, sample.target, sample.speed);
    let motion = sample.steering.as_ref().map_or(Ok(preferred), |steering| {
        avoidance::steer(preferred, steering)
    })?;
    apply_passage_gates(sample, motion)
}
fn apply_passage_gates(sample: &NavigationSample, motion: [f32; 3]) -> Result<[f32; 3], String> {
    let mut result = sample
        .passage_gate
        .as_ref()
        .map_or(Ok(motion), |gate| gate.apply(sample.start, motion))?;
    let route_gates = sample.route_passage_gates.as_deref().unwrap_or_default();
    if route_gates.len() > MAX_NAVIGATION_PASSAGES {
        return Err("Too many sampled route gates".into());
    }
    for gate in route_gates {
        result = gate.apply(sample.start, result)?;
    }
    Ok(result)
}
pub(super) fn capabilities(
    agent: &NavigationAgent,
    controller: &CharacterController,
) -> Option<engine_features::NavigationTraversalCapabilities> {
    (agent.traversal && agent.speed > 0.).then_some(
        engine_features::NavigationTraversalCapabilities {
            speed: agent.speed,
            jump_speed: controller.jump_speed,
            gravity: controller.gravity,
            max_drop: agent.max_drop,
        },
    )
}

fn no_progress(sample: &NavigationSample, receipt: &CharacterMotionReceipt, vertical: f32) -> bool {
    let intent = Vec2::new(
        receipt.requested_displacement[0],
        receipt.requested_displacement[2],
    );
    let applied = Vec2::new(
        receipt.applied_displacement[0],
        receipt.applied_displacement[2],
    );
    // A glancing wall contact or tiny numerical shortfall is not a stuck agent.
    if intent.length_squared() > 0. {
        applied.dot(intent) < intent.length_squared() * 0.1
    } else {
        // A different elevation at the same X/Z is not arrival. Gravity gets
        // time to settle; an unreachable height eventually consumes the budget.
        sample.speed > 0.
            && sample.target.is_some_and(|target| {
                (sample.start[1] + receipt.applied_displacement[1] - target[1]).abs() > vertical
            })
    }
}
fn vertical_tolerance(config: &CharacterController) -> f32 {
    config.ground_snap + config.skin_width + 0.05
}
fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    Vec2::new(a[0] - b[0], a[2] - b[2]).length()
}
fn at_point(foot: [f32; 3], target: [f32; 3], radius: f32, vertical: f32) -> bool {
    distance(foot, target) <= radius && (foot[1] - target[1]).abs() <= vertical
}
fn mesh_bakes(
    world: &mut EngineWorld,
) -> Result<BTreeMap<String, Arc<PreparedNavigation>>, String> {
    let ids = world.query::<NavigationAgent>();
    if ids.len() > MAX_NAVIGATION_AGENTS {
        return Err(format!(
            "At most {MAX_NAVIGATION_AGENTS} navigation agents are supported"
        ));
    }
    let mut meshes = BTreeMap::new();
    for id in &ids {
        let mesh_id = &world.get::<NavigationAgent>(id).unwrap().mesh;
        meshes
            .entry(mesh_id.clone())
            .or_insert_with(|| world.get::<NavigationMesh>(mesh_id).cloned());
    }
    let cache = world
        .resource_mut::<NavigationCache>()
        .ok_or("Missing navigation cache")?;
    cache.meshes.retain(|id, _| meshes.contains_key(id));
    cache.carved.retain(|id, _| ids.contains(id));
    cache.paths.retain(|id, _| ids.contains(id));
    if cache.routes.len() > MAX_NAVIGATION_AGENTS {
        cache.routes.clear();
    }
    let mut result = BTreeMap::new();
    for (id, mesh) in meshes {
        let mesh = mesh.ok_or("Navigation mesh reference is missing")?;
        if !cache
            .meshes
            .get(&id)
            .is_some_and(|(source, _)| source == &mesh)
        {
            let bake = Arc::new(PreparedNavigation::from_mesh(&mesh).map_err(|e| e.to_string())?);
            cache.meshes.insert(id.clone(), (mesh, bake));
        }
        result.insert(id.clone(), cache.meshes[&id].1.clone());
    }
    Ok(result)
}
pub(super) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<NavigationAgent>()
        && !world.has_component_type::<NavigationMesh>()
    {
        return Ok(());
    }
    mesh_bakes(world)?;
    if !world.has_component_type::<NavigationAgent>() {
        return Ok(());
    }
    for id in world.query::<NavigationAgent>() {
        profile(world, &id, world.get::<NavigationAgent>(&id).unwrap())?;
        world.insert(&id, NavigationAgentState::default())?;
    }
    Ok(())
}
pub(super) fn reconcile_layers(
    world: &mut EngineWorld,
    context: &TickContext,
) -> Result<(), String> {
    let has_agents = world.has_component_type::<NavigationAgent>();
    if !has_agents
        && !world.has_component_type::<NavigationMesh>()
        && !budgeted::enabled(world)
        && !shared::enabled(world)
    {
        return Ok(());
    }
    mesh_bakes(world)?;
    if has_agents {
        let mut uninitialized = Vec::new();
        for (id, agent) in world.iter::<NavigationAgent>() {
            profile(world, id, agent)?;
            if world.get::<NavigationAgentState>(id).is_none() {
                uninitialized.push(id.to_owned());
            }
        }
        for id in uninitialized {
            world.insert(
                &id,
                NavigationAgentState {
                    admitted_tick: context.tick,
                    // The unsampled planning clock starts at admission too, so
                    // both clocks rebase together when this scene is dormant.
                    planned_tick: context.tick,
                    ..Default::default()
                },
            )?;
        }
    }
    budgeted::synchronize(world)?;
    shared::synchronize(world)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan(
    world: &mut EngineWorld,
    id: &str,
    agent: &NavigationAgent,
    admissions: &mut usize,
    state: &mut NavigationAgentState,
    prepared: &PreparedNavigation,
    request: NavigationRouteRequest,
    tick: u64,
) -> Result<(), String> {
    if shared::enabled(world) {
        return shared::plan(world, id, state, agent, prepared, request, tick, admissions);
    }
    if budgeted::enabled(world) {
        return budgeted::plan(world, id, state, agent, prepared, request, tick, admissions);
    }
    let route = prepared.route(&request).map_err(|e| e.to_string())?;
    accept_route(state, route, tick);
    Ok(())
}
pub(super) fn accept_route(state: &mut NavigationAgentState, route: NavigationRoute, tick: u64) {
    state.status = if route.status == NavigationRouteStatus::Found {
        NavigationStatus::Following
    } else {
        NavigationStatus::Unreachable
    };
    state.reason = route.reason.clone();
    state.waypoint = if route.status == NavigationRouteStatus::Found {
        1
    } else {
        0
    };
    state.traversal = None;
    state.path = None;
    state.route = Some(route);
    state.planned_tick = tick;
    state.blocked_ticks = 0;
}
pub(super) fn follow(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let has_agents = world.has_component_type::<NavigationAgent>();
    if !has_agents
        && !world.has_component_type::<NavigationMesh>()
        && !budgeted::enabled(world)
        && !shared::enabled(world)
    {
        return Ok(());
    }
    let bakes = mesh_bakes(world)?;
    budgeted::synchronize(world)?;
    shared::synchronize(world)?;
    budgeted::begin(world)?;
    shared::begin(world)?;
    shared::synchronize(world)?;
    if !has_agents {
        return Ok(());
    }
    let mut followers = world.query_active::<NavigationAgent>();
    if followers.is_empty() {
        return Ok(());
    }
    let mut admissions = budgeted::MAX_NAVIGATION_ADMISSIONS_PER_TICK;
    let mut agent_profiles: std::collections::HashMap<String, (NavigationQueryProfile, [f32; 3])> =
        std::collections::HashMap::with_capacity(followers.len());
    let any_avoidance = followers.iter().any(|id| {
        world
            .get::<NavigationAgent>(id)
            .is_some_and(|a| a.avoidance.is_some())
    });
    let mut neighbors = BTreeMap::new();
    for id in &followers {
        let agent = world.get::<NavigationAgent>(id).unwrap();
        let dimensions = profile(world, id, agent)?;
        let foot = navigation_agent_foot(world, id)?;
        agent_profiles.insert(id.clone(), (dimensions, foot));
        if any_avoidance {
            let velocity = world
                .get::<CharacterMotion>(id)
                .and_then(|v| v.receipt.as_ref())
                .map_or([0.; 2], |r| {
                    [
                        r.applied_displacement[0] * TICK_HZ as f32,
                        r.applied_displacement[2] * TICK_HZ as f32,
                    ]
                });
            neighbors.insert(
                id.clone(),
                NavigationNeighbor {
                    entity: id.clone(),
                    foot,
                    radius: dimensions.radius,
                    height: dimensions.height,
                    velocity,
                },
            );
        }
    }
    budgeted::order(world, &mut followers);
    shared::order(world, &mut followers);
    let defer_steering =
        any_avoidance && followers.len() >= avoidance::PARALLEL_AVOIDANCE_THRESHOLD3D;
    let mut deferred_samples: Vec<(String, NavigationAgentState, NavigationSample, bool)> =
        if defer_steering {
            Vec::with_capacity(followers.len())
        } else {
            Vec::new()
        };
    let mut mesh_obstacles: std::collections::HashMap<String, Vec<NavigationObstacleSample>> =
        std::collections::HashMap::new();
    for id in followers {
        let agent = world.get::<NavigationAgent>(&id).unwrap().clone();
        let (profile, foot) = agent_profiles[&id];
        let source = &bakes[&agent.mesh];
        let obstacle_samples = if let Some(cached) = mesh_obstacles.get(&agent.mesh) {
            cached.as_slice()
        } else {
            let sampled = obstacles::sample(world, &agent.mesh)?;
            mesh_obstacles
                .entry(agent.mesh.clone())
                .or_insert(sampled)
                .as_slice()
        };
        let result = world
            .resource::<NavigationCache>()
            .and_then(|c| c.carved.get(&id))
            .filter(|c| c.matches(source.bake(), profile, obstacle_samples, &agent))
            .map(|c| c.result.clone());
        let (derived, excluded, excluded_links) = if let Some(result) = result {
            result
        } else {
            let result = obstacles::effective(
                source,
                profile,
                obstacle_samples,
                &agent.excluded_regions,
                &agent.excluded_links,
            )?;
            world
                .resource_mut::<NavigationCache>()
                .unwrap()
                .carved
                .insert(
                    id.clone(),
                    NavigationCarveCache {
                        source_hash: source.bake().source_hash.clone(),
                        profile,
                        obstacles: obstacle_samples.to_vec(),
                        excluded_regions: agent.excluded_regions.clone(),
                        excluded_links: agent.excluded_links.clone(),
                        result: result.clone(),
                    },
                );
            result
        };
        let bake = derived.bake();
        let mut state = world
            .get::<NavigationAgentState>(&id)
            .cloned()
            .unwrap_or_default();
        validate_state(&state)?;
        if let Some(route) = &state.route {
            let cache = world
                .resource::<NavigationCache>()
                .ok_or("Navigation cache missing")?;
            if !cache
                .routes
                .get(&id)
                .is_some_and(|canonical| canonical == route)
            {
                if route.source_hash == bake.source_hash
                    && !shared::route_matches(world, &id, &derived, route)?
                {
                    return Err("Live navigation route differs from its source query".into());
                }
                world
                    .resource_mut::<NavigationCache>()
                    .unwrap()
                    .routes
                    .insert(id.clone(), route.clone());
            }
        }
        if state
            .sample
            .as_ref()
            .is_some_and(|s| s.tick >= context.tick)
        {
            return Err("Navigation intent cannot be sampled twice in a tick".into());
        }
        let mut target = None;
        let mut carrier_sample = None;
        let mut jump = false;
        if !agent.enabled || agent.destination.is_none() {
            budgeted::cancel(world, &id)?;
            shared::release(world, &id)?;
            state = NavigationAgentState {
                admitted_tick: state.admitted_tick,
                request: state.request.clone(),
                status: if agent.enabled {
                    NavigationStatus::Idle
                } else {
                    NavigationStatus::Disabled
                },
                reason: if agent.enabled {
                    "No destination"
                } else {
                    "Disabled by policy"
                }
                .into(),
                ..Default::default()
            };
        } else {
            let request_pending = state.request.revision != state.request.sampled_revision;
            let route_invalidated = request_pending
                || state.route.as_ref().is_none_or(|r| {
                    r.source_hash != bake.source_hash
                        || r.request.profile != profile
                        || r.request.excluded_regions != excluded
                        || r.request.max_projection_distance != agent.projection_distance
                        || r.request.excluded_links != excluded_links
                        || r.request.traversal
                            != capabilities(&agent, world.get::<CharacterController>(&id).unwrap())
                })
                || state.settings.as_ref().is_none_or(|previous| {
                    previous.smoothing != agent.smoothing
                        || previous.mesh != agent.mesh
                        || !previous.enabled
                        || previous.arrival_radius != agent.arrival_radius
                        || previous.blocked_ticks != agent.blocked_ticks
                        || previous.max_replans != agent.max_replans
                });
            // Terminal observations belong to the policy and physical pose that
            // produced them. Replan after edited arrival/retry bounds, or when a
            // supported external movement displaces an arrived capsule.
            let displaced_arrival = state.status == NavigationStatus::Arrived
                && state
                    .route
                    .as_ref()
                    .and_then(|route| route.waypoints.last())
                    .is_none_or(|goal| {
                        !at_point(
                            foot,
                            *goal,
                            agent.arrival_radius,
                            vertical_tolerance(world.get::<CharacterController>(&id).unwrap()),
                        )
                    });
            let goal_changed = state
                .route
                .as_ref()
                .is_some_and(|r| Some(r.request.goal) != agent.destination);
            let interval_elapsed =
                context.tick.saturating_sub(state.planned_tick) >= u64::from(agent.replan_interval);
            let make_request = || -> Result<NavigationRouteRequest, String> {
                Ok(NavigationRouteRequest {
                    traversal: capabilities(&agent, world.get::<CharacterController>(&id).unwrap()),
                    excluded_links: excluded_links.clone(),
                    start: foot,
                    goal: agent
                        .destination
                        .ok_or("Cannot plan without a destination")?,
                    profile,
                    max_projection_distance: agent.projection_distance,
                    max_visited: engine_features::MAX_NAVIGATION_VISITED,
                    excluded_regions: excluded.clone(),
                })
            };
            if route_invalidated || displaced_arrival || (goal_changed && interval_elapsed) {
                if state.status != NavigationStatus::Pending {
                    state.replan_count = 0;
                }
                let request = make_request()?;
                plan(
                    world,
                    &id,
                    &agent,
                    &mut admissions,
                    &mut state,
                    &derived,
                    request,
                    context.tick,
                )?;
            } else if state.status == NavigationStatus::Following
                && state.traversal.is_none()
                && state.blocked_ticks >= agent.blocked_ticks
                && interval_elapsed
            {
                if state.replan_count < agent.max_replans {
                    state.replan_count += 1;
                    let request = make_request()?;
                    plan(
                        world,
                        &id,
                        &agent,
                        &mut admissions,
                        &mut state,
                        &derived,
                        request,
                        context.tick,
                    )?;
                } else {
                    state.status = NavigationStatus::Blocked;
                    state.reason="Physics made no progress; blockage retry budget exhausted. Change destination or region closures to request a new route.".into();
                }
            }
            smoothing::refresh(world, &id, &mut state, &derived, &agent)?;
            if state.status == NavigationStatus::Following {
                let route = state.route.as_ref().ok_or("Following without route")?;
                let points = state
                    .path
                    .as_ref()
                    .map_or(route.waypoints.as_slice(), |p| p.waypoints.as_slice());
                let config = world.get::<CharacterController>(&id).unwrap();
                let motor = world.get::<CharacterMotor>(&id).unwrap();
                let vertical = vertical_tolerance(config);
                if let Some(traversal) = &mut state.traversal
                    && traversal.carrier_phase.is_none()
                {
                    traversal.airborne |= !motor.grounded;
                    let exit = points[state.waypoint];
                    if traversal.airborne
                        && motor.grounded
                        && at_point(foot, exit, agent.arrival_radius, vertical)
                    {
                        state.traversal = None;
                        state.waypoint += 1;
                    } else if context.tick.saturating_sub(traversal.started_tick)
                        >= u64::from(traversal.timeout_ticks)
                        || (traversal.airborne
                            && motor.grounded
                            && !at_point(foot, exit, agent.arrival_radius, vertical))
                    {
                        state.traversal = None;
                        state.status = NavigationStatus::Blocked;
                        state.reason = "Traversal failed to land at its declared exit; change destination or link availability to replan".into();
                        state.replan_count = agent.max_replans;
                        state.blocked_ticks = agent.blocked_ticks;
                    }
                }
                if state.status == NavigationStatus::Following {
                    while state.traversal.is_none()
                        && state.waypoint + 1 < points.len()
                        && at_point(foot, points[state.waypoint], 0.001, vertical)
                    {
                        if let Some(link_id) = route.traversals.get(&state.waypoint) {
                            let link = &bake.links[link_id];
                            if !motor.grounded {
                                break;
                            }
                            let flight = engine_features::navigation_link_flight(
                                link,
                                &route
                                    .request
                                    .traversal
                                    .ok_or("Traversal lacks capabilities")?,
                            )
                            .ok_or("Traversal capability changed")?;
                            jump = link.kind == engine_features::NavigationLinkKind::Jump;
                            state.traversal = Some(NavigationTraversalState {
                                link: link_id.clone(),
                                started_tick: context.tick,
                                timeout_ticks: ((flight * TICK_HZ as f32).ceil() as u32 + 120)
                                    .min(3600),
                                airborne: false,
                                carrier_phase: (link.kind
                                    == engine_features::NavigationLinkKind::Ride)
                                    .then_some(NavigationCarrierPhase::Waiting),
                            });
                            state.waypoint += 1;
                            break;
                        }
                        state.waypoint += 1;
                    }
                    let mut carrier_target = None;
                    if let Some(traversal) = &mut state.traversal
                        && let Some(phase) = traversal.carrier_phase
                    {
                        let sampled = carriers::sample(
                            world,
                            &id,
                            &agent.mesh,
                            &traversal.link,
                            &bake.links[&traversal.link],
                            phase,
                        )?;
                        if sampled.decision.blocked
                            || context.tick.saturating_sub(traversal.started_tick)
                                >= u64::from(traversal.timeout_ticks)
                        {
                            state.traversal = None;
                            state.status = NavigationStatus::Blocked;
                            state.reason =
                                "Carrier traversal lost support, met an obstruction or timed out"
                                    .into();
                            state.replan_count = agent.max_replans;
                            state.blocked_ticks = agent.blocked_ticks;
                            carrier_target = Some(None);
                        } else if sampled.decision.done {
                            state.traversal = None;
                            state.waypoint += 1;
                        } else {
                            traversal.carrier_phase = Some(sampled.decision.phase);
                            carrier_target = Some(sampled.decision.target);
                        }
                        carrier_sample = Some(sampled);
                    }
                    let waypoint = points[state.waypoint];
                    if state.traversal.is_none()
                        && state.waypoint + 1 == points.len()
                        && at_point(foot, waypoint, agent.arrival_radius, vertical)
                    {
                        state.status = NavigationStatus::Arrived;
                        state.reason = "Arrived at the projected destination".into();
                        state.blocked_ticks = 0;
                    } else {
                        target = carrier_target.unwrap_or(Some(waypoint));
                    }
                }
            }
        }

        state.request.sampled_revision = state.request.revision;
        state.obstacles = obstacle_samples.to_vec();
        state.settings = Some(agent.clone());
        let steering = if state.traversal.is_none() && target.is_some() {
            agent.avoidance.as_ref().and_then(|settings| {
                state.route.as_ref().map(|route| NavigationSteeringSample {
                    owner: neighbors[&id].clone(),
                    settings: settings.clone(),
                    corridor: bake.regions[&route.regions[state.waypoint - 1]].clone(),
                    neighbors: neighbors
                        .values()
                        .filter(|n| {
                            n.entity != id
                                && avoidance::relevant_neighbor(&neighbors[&id], n, settings)
                        })
                        .cloned()
                        .collect(),
                })
            })
        } else {
            None
        };
        let route_passage_gates =
            passages::route_sample(world, &id, &agent, &state, profile.radius, context.tick)?;
        let mut sample = NavigationSample {
            target_request: targets::sample_request(world, &id),
            route_passage_gates,
            passage_gate: passages::sampled_gate(world, &id, context.tick),
            carrier: carrier_sample,
            steering,
            jump,
            traversing: state.traversal.is_some(),
            tick: context.tick,
            start: foot,
            target,
            speed: agent.speed,
            blocked_before: state.blocked_ticks,
            requested: displacement(foot, target, agent.speed),
        };
        if defer_steering {
            deferred_samples.push((id, state, sample, jump));
        } else {
            sample.requested = sampled_displacement(&sample)?;
            world
                .get_mut::<CharacterMotor>(&id)
                .ok_or("Missing navigation motor")?
                .jump = jump;
            crate::submit_character_motion(
                world,
                &id,
                crate::CharacterMotionRequest {
                    tick: context.tick,
                    displacement: sample.requested,
                    delta_yaw: 0.,
                },
            )?;
            state.sample = Some(sample);
            if let Some(route) = &state.route {
                let cache = world
                    .resource_mut::<NavigationCache>()
                    .ok_or("Navigation cache missing")?;
                if cache.routes.get(&id) != Some(route) {
                    cache.routes.insert(id.clone(), route.clone());
                }
            }
            world.insert(&id, state)?;
        }
    }
    if defer_steering {
        let mut steering_reqs: Vec<([f32; 3], &NavigationSteeringSample)> =
            Vec::with_capacity(deferred_samples.len());
        let mut steering_slots: Vec<Option<usize>> = Vec::with_capacity(deferred_samples.len());
        for (_, _, sample, _) in &deferred_samples {
            if let Some(steering) = &sample.steering {
                steering_slots.push(Some(steering_reqs.len()));
                steering_reqs.push((sample.requested, steering));
            } else {
                steering_slots.push(None);
            }
        }
        let steered = avoidance::steer_batch_refs(&steering_reqs)?;
        for (slot, (id, mut state, mut sample, jump)) in
            steering_slots.into_iter().zip(deferred_samples)
        {
            let motion = slot.map_or(sample.requested, |idx| steered[idx]);
            sample.requested = apply_passage_gates(&sample, motion)?;
            world
                .get_mut::<CharacterMotor>(&id)
                .ok_or("Missing navigation motor")?
                .jump = jump;
            crate::submit_character_motion(
                world,
                &id,
                crate::CharacterMotionRequest {
                    tick: context.tick,
                    displacement: sample.requested,
                    delta_yaw: 0.,
                },
            )?;
            state.sample = Some(sample);
            if let Some(route) = &state.route {
                let cache = world
                    .resource_mut::<NavigationCache>()
                    .ok_or("Navigation cache missing")?;
                if cache.routes.get(&id) != Some(route) {
                    cache.routes.insert(id.clone(), route.clone());
                }
            }
            world.insert(&id, state)?;
        }
    }
    Ok(())
}
pub(super) fn complete(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<NavigationAgent>() {
        return Ok(());
    }
    for id in world.query_active::<NavigationAgent>() {
        let receipt = world
            .get::<CharacterMotion>(&id)
            .and_then(|m| m.receipt.as_ref())
            .ok_or("Navigation physics receipt missing")?
            .clone();
        let vertical = vertical_tolerance(
            world
                .get::<CharacterController>(&id)
                .ok_or("Navigation controller missing")?,
        );
        let state = world
            .get_mut::<NavigationAgentState>(&id)
            .ok_or("Navigation state missing")?;
        let sample = state.sample.as_ref().ok_or("Navigation sample missing")?;
        if receipt.tick != context.tick
            || sample.tick != context.tick
            || receipt.requested_displacement != sample.requested
            || receipt.delta_yaw != 0.
        {
            return Err("Navigation intent differs from the consumed physics request".into());
        }
        let limit = state
            .settings
            .as_ref()
            .ok_or("Navigation sampled settings missing")?
            .blocked_ticks;
        state.blocked_ticks = if sample.traversing {
            0
        } else if sample.target.is_some() {
            if no_progress(sample, &receipt, vertical) {
                sample.blocked_before.saturating_add(1).min(limit)
            } else {
                0
            }
        } else {
            sample.blocked_before
        };
        state.last_motion = Some(receipt);
    }
    Ok(())
}
pub(super) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<NavigationAgent>() {
        let mut count = 0usize;
        for (id, agent) in world.iter::<NavigationAgent>() {
            count += 1;
            if count > MAX_NAVIGATION_AGENTS {
                return Err("Navigation agent capacity exceeded".into());
            }
            let current_profile = profile(world, id, agent)?;
            let mesh = world
                .get::<NavigationMesh>(&agent.mesh)
                .ok_or("Navigation mesh missing on restore")?;
            // This validator also runs after ordinary ticks. Reuse only exact
            // source/route matches from the private derived cache; restored caches
            // are empty, so a save always receives full geometric reconstruction.
            let cache = world.resource::<NavigationCache>();
            let cached_bake = cache
                .and_then(|cache| cache.meshes.get(&agent.mesh))
                .filter(|(source, _)| source == mesh)
                .map(|(_, bake)| bake);
            let prepared = if let Some(prepared) = cached_bake {
                Arc::clone(prepared)
            } else {
                Arc::new(PreparedNavigation::from_mesh(mesh).map_err(|e| e.to_string())?)
            };
            let state = world
                .get::<NavigationAgentState>(id)
                .ok_or("Navigation state missing on restore")?;
            validate_state(state)?;
            let sampled_settings = state.settings.as_ref().unwrap_or(agent);
            let (derived, expected_excluded, expected_links) = if let Some(cached) =
                cache.and_then(|c| c.carved.get(id)).filter(|c| {
                    c.matches(
                        prepared.bake(),
                        current_profile,
                        &state.obstacles,
                        sampled_settings,
                    )
                }) {
                cached.result.clone()
            } else {
                obstacles::effective(
                    &prepared,
                    current_profile,
                    &state.obstacles,
                    &sampled_settings.excluded_regions,
                    &sampled_settings.excluded_links,
                )?
            };
            let bake = derived.bake();
            if let Some(submitted) = state.request.submitted_tick
                && (submitted > world.tick()
                    || submitted < state.admitted_tick
                    || (state.request.sampled_revision < state.request.revision
                        && state
                            .sample
                            .as_ref()
                            .is_some_and(|sample| submitted < sample.tick))
                    || (state.request.sampled_revision == state.request.revision
                        && state
                            .sample
                            .as_ref()
                            .is_none_or(|sample| submitted > sample.tick)))
            {
                return Err(
                    "Navigation request identity is inconsistent with its sampled clock".into(),
                );
            }
            if state.sample.is_none() {
                if state.admitted_tick > world.tick()
                    || *state
                        != (NavigationAgentState {
                            admitted_tick: state.admitted_tick,
                            planned_tick: state.admitted_tick,
                            request: state.request.clone(),
                            ..Default::default()
                        })
                {
                    return Err("Navigation history is incomplete".into());
                }
                continue;
            }
            let sample = state.sample.as_ref().unwrap();
            let settings = state
                .settings
                .as_ref()
                .ok_or("Navigation sampled settings missing")?;
            let receipt = world
                .get::<CharacterMotion>(id)
                .and_then(|m| m.receipt.as_ref())
                .ok_or("Navigation receipt missing")?;
            let half_height = physical_transform(world, id)?.scale[1] * 0.5;
            let expected_start = [
                receipt.start_translation[0],
                receipt.start_translation[1] - half_height,
                receipt.start_translation[2],
            ];
            if state.admitted_tick > sample.tick
                || sample.tick >= world.tick()
                || receipt.tick != sample.tick
                || state.last_motion.as_ref() != Some(receipt)
                || sample.start != expected_start
                || sample.requested != receipt.requested_displacement
                || receipt.delta_yaw != 0.
                || sample.speed != settings.speed
                || state.planned_tick > sample.tick
                || state.replan_count > settings.max_replans
            {
                return Err("Navigation sample, counters or receipt are inconsistent".into());
            }
            let expected_blocked = if sample.traversing {
                0
            } else if sample.target.is_some() {
                if no_progress(
                    sample,
                    receipt,
                    vertical_tolerance(world.get::<CharacterController>(id).unwrap()),
                ) {
                    sample
                        .blocked_before
                        .saturating_add(1)
                        .min(settings.blocked_ticks)
                } else {
                    0
                }
            } else {
                sample.blocked_before
            };
            if state.blocked_ticks != expected_blocked {
                return Err("Navigation blocked counter differs from receipt".into());
            }
            if sample.steering.is_some()
                != (settings.avoidance.is_some() && sample.target.is_some() && !sample.traversing)
            {
                return Err("Navigation avoidance admission differs from sampled policy".into());
            }
            if let Some(carrier) = &sample.carrier {
                carriers::validate_sample(carrier, bake, sample.start, current_profile.radius)?;
                if let Some(traversal) = &state.traversal {
                    if traversal.link != carrier.link
                        || traversal.carrier_phase != Some(carrier.decision.phase)
                        || carrier.decision.done
                        || carrier.decision.blocked
                        || sample.target != carrier.decision.target
                    {
                        return Err("Carrier phase/intent differs from sampled decision".into());
                    }
                } else if !carrier.decision.done && state.status != NavigationStatus::Blocked {
                    return Err("Unfinished carrier traversal lost its phase".into());
                }
            } else if state
                .traversal
                .as_ref()
                .is_some_and(|t| t.carrier_phase.is_some())
            {
                return Err("Carrier traversal is missing sampled evidence".into());
            }
            if let Some(traversal) = &state.traversal {
                let route = state.route.as_ref().ok_or("Traversal without route")?;
                let link = bake
                    .links
                    .get(&traversal.link)
                    .ok_or("Traversal link missing")?;
                let flight = engine_features::navigation_link_flight(
                    link,
                    &route
                        .request
                        .traversal
                        .ok_or("Traversal capabilities missing")?,
                )
                .ok_or("Traversal no longer feasible")?;
                let timeout = ((flight * TICK_HZ as f32).ceil() as u32 + 120).min(3600);
                if (link.kind == engine_features::NavigationLinkKind::Ride)
                    != traversal.carrier_phase.is_some()
                    || traversal.timeout_ticks != timeout
                    || sample.tick.saturating_sub(traversal.started_tick) >= u64::from(timeout)
                    || sample.jump
                        != (traversal.started_tick == sample.tick
                            && link.kind == engine_features::NavigationLinkKind::Jump)
                {
                    return Err(
                        "Navigation traversal timeout or launch sample is inconsistent".into(),
                    );
                }
            }
            if let Some(steering) = &sample.steering {
                let route = state.route.as_ref().ok_or("Steering without route")?;
                if steering.owner.entity != id
                    || steering.owner.foot != sample.start
                    || steering.owner.radius != current_profile.radius
                    || steering.owner.height != current_profile.height
                    || settings.avoidance.as_ref() != Some(&steering.settings)
                    || state.waypoint == 0
                    || bake.regions.get(&route.regions[state.waypoint - 1])
                        != Some(&steering.corridor)
                {
                    return Err(
                        "Navigation steering sample differs from its corridor or owner".into(),
                    );
                }
            }
            smoothing::validate(world, id, state, &derived, settings)?;
            let points = smoothing::points(state);
            match &state.route {
                Some(route) => {
                    if !settings.enabled || settings.destination.is_none() {
                        return Err("Navigation route needs an enabled sampled destination".into());
                    }
                    if settings.mesh != agent.mesh
                        || route.request.profile != current_profile
                        || route.source_hash != bake.source_hash
                        || route.request.excluded_regions != expected_excluded
                        || route.request.max_projection_distance != settings.projection_distance
                        || route.request.excluded_links != expected_links
                        || route.request.traversal
                            != capabilities(settings, world.get::<CharacterController>(id).unwrap())
                        || (!(cached_bake.is_some()
                            && cache.and_then(|cache| cache.routes.get(id)) == Some(route))
                            && !shared::route_matches(world, id, &derived, route)?)
                    {
                        return Err(
                            "Navigation checkpoint route differs from source geometry and query"
                                .into(),
                        );
                    }
                    match state.status {
                        NavigationStatus::Following => {
                            if route.status != NavigationRouteStatus::Found
                                || (state
                                    .traversal
                                    .as_ref()
                                    .is_none_or(|t| t.carrier_phase.is_none())
                                    && sample.target != points.get(state.waypoint).copied())
                            {
                                return Err(
                                    "Navigation cursor or following intent is inconsistent".into(),
                                );
                            }
                        }
                        NavigationStatus::Arrived => {
                            if route.status != NavigationRouteStatus::Found
                                || state.waypoint + 1 != route.waypoints.len()
                                || sample.target.is_some()
                                || !at_point(
                                    sample.start,
                                    points[state.waypoint],
                                    settings.arrival_radius,
                                    world.get::<CharacterController>(id).unwrap().ground_snap
                                        + world.get::<CharacterController>(id).unwrap().skin_width
                                        + 0.05,
                                )
                            {
                                return Err("Navigation arrival is inconsistent".into());
                            }
                        }
                        NavigationStatus::Unreachable => {
                            if route.status == NavigationRouteStatus::Found
                                || sample.target.is_some()
                            {
                                return Err("Navigation unreachable status is inconsistent".into());
                            }
                        }
                        NavigationStatus::Blocked => {
                            if route.status != NavigationRouteStatus::Found
                                || sample.target.is_some()
                                || state.replan_count != settings.max_replans
                                || state.blocked_ticks < settings.blocked_ticks
                            {
                                return Err("Navigation blockage budget is inconsistent".into());
                            }
                        }
                        _ => return Err("Idle navigation cannot retain a route".into()),
                    }
                }
                None => {
                    if !matches!(
                        state.status,
                        NavigationStatus::Idle
                            | NavigationStatus::Disabled
                            | NavigationStatus::Pending
                    ) || sample.target.is_some()
                        || (state.status == NavigationStatus::Idle
                            && (!settings.enabled || settings.destination.is_some()))
                        || (state.status == NavigationStatus::Disabled && settings.enabled)
                        || (state.status == NavigationStatus::Pending
                            && (!(budgeted::enabled(world) || shared::enabled(world))
                                || !settings.enabled
                                || settings.destination.is_none()))
                    {
                        return Err("Navigation without route has inconsistent policy".into());
                    }
                }
            }
        }
    }
    if world.has_component_type::<NavigationAgentState>() {
        for (id, _) in world.iter::<NavigationAgentState>() {
            if world.get::<NavigationAgent>(id).is_none() {
                return Err("Orphaned navigation state".into());
            }
        }
    }
    budgeted::validate(world)?;
    shared::validate(world)?;
    Ok(())
}
