//! Structural bounds plus complete-world restoration checks. Historical state
//! proves internal consistency, not authenticity of previous gameplay.
use super::*;
use crate::{TopDownIntentMode2d, TopDownMotor2d};
use engine_features::{GridMap, NavigationGrid2d, NavigationRouteStatus2d};
use engine_model::{Diagnostic, Scene};

pub(super) fn canonical_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn point(value: [f32; 2]) -> bool {
    value.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
pub(super) fn agent(value: &NavigationAgent2d) -> Result<(), String> {
    if !canonical_id(&value.grid)
        || value.destination.is_some_and(|p| !point(p))
        || !crate::types::bounded(value.speed, 0.01, 100.)
        || !crate::types::bounded(value.arrival_radius, 0.001, 1.)
        || value.excluded_cells.len() > MAX_NAVIGATION_EXCLUSIONS2D
        || value.max_cost > engine_features::MAX_NAVIGATION_COST2D
        || !(1..=3600).contains(&value.blocked_timeout_ticks)
        || !(1..=3600).contains(&value.replan_interval_ticks)
        || value.max_replans > MAX_NAVIGATION_REPLANS2D
    {
        return Err("Navigation2D requires canonical grid UUID, bounded world point/speed/arrival radius, <=256 exclusions, bounded cost and tick budgets, <=16 replans".into());
    }
    Ok(())
}
pub(super) fn state(value: &NavigationAgentState2d) -> Result<(), String> {
    let request = &value.request;
    if value.admitted_tick > engine_core::MAX_TICK
        || request.revision > engine_core::MAX_TICK
        || request.sampled_revision > request.revision
        || request
            .submitted_tick
            .is_some_and(|t| t > engine_core::MAX_TICK)
        || (request.revision == 0) != (request.kind.is_none() && request.submitted_tick.is_none())
        || (request.revision > 0 && (request.kind.is_none() || request.submitted_tick.is_none()))
        || value.replan_count > MAX_NAVIGATION_REPLANS2D
        || value.blocked_ticks > 3600
        || value
            .planned_tick
            .is_some_and(|t| t > engine_core::MAX_TICK)
        || value.waypoint >= engine_features::MAX_NAVIGATION_WAYPOINTS2D
    {
        return Err(
            "Navigation2D state has invalid request identity, clock or bounded counters".into(),
        );
    }
    if let Some(route) = &value.route {
        engine_features::validate_navigation_query2d(&route.query)?;
        if !hash(&route.source_hash)
            || !hash(&route.preparation_hash)
            || route.reason.len() > 256
            || route.query.excluded_cells.len() > MAX_NAVIGATION_EXCLUSIONS2D
            || (route.status == NavigationRouteStatus2d::Found) != route.route.is_some()
            || route.route.as_ref().is_some_and(|path| {
                path.cells.is_empty()
                    || path.cells.len() > engine_features::MAX_NAVIGATION_PATH_CELLS2D
                    || path.waypoints.is_empty()
                    || path.waypoints.len() > engine_features::MAX_NAVIGATION_WAYPOINTS2D
                    || path.waypoints.iter().any(|p| !point(*p))
                    || path.cost > route.query.max_cost
                    || value.waypoint >= path.waypoints.len()
            })
        {
            return Err("Navigation2D route shape, capacity, cursor or identity is invalid".into());
        }
    } else if value.waypoint != 0 {
        return Err("Navigation2D cursor requires a route".into());
    }
    if matches!(
        value.status,
        NavigationStatus2d::Following | NavigationStatus2d::Arrived
    ) && value
        .route
        .as_ref()
        .and_then(|route| route.route.as_ref())
        .is_none()
    {
        return Err("Navigation2D following/arrival requires a successful route".into());
    }
    let reason_matches = match value.status {
        NavigationStatus2d::Idle => matches!(
            value.reason,
            NavigationReason2d::None
                | NavigationReason2d::NoDestination
                | NavigationReason2d::SourceChanged
        ),
        NavigationStatus2d::Pending => {
            matches!(
                value.reason,
                NavigationReason2d::Planning
                    | NavigationReason2d::QueueCapacity
                    | NavigationReason2d::AdmissionBudget
            ) && value.route.is_none()
        }
        NavigationStatus2d::Disabled => value.reason == NavigationReason2d::Disabled,
        NavigationStatus2d::Following => value.reason == NavigationReason2d::Following,
        NavigationStatus2d::Arrived => value.reason == NavigationReason2d::Arrived,
        NavigationStatus2d::Unreachable => matches!(
            value.reason,
            NavigationReason2d::StartBlocked
                | NavigationReason2d::GoalBlocked
                | NavigationReason2d::Unreachable
                | NavigationReason2d::RouteLimit
        ),
        NavigationStatus2d::Blocked => matches!(
            value.reason,
            NavigationReason2d::InitialOverlap
                | NavigationReason2d::CollisionTimeout
                | NavigationReason2d::ReplanLimit
        ),
    };
    if !reason_matches
        || (value.status == NavigationStatus2d::Unreachable
            && value
                .route
                .as_ref()
                .is_none_or(|r| r.status == NavigationRouteStatus2d::Found))
    {
        return Err("Navigation2D status, reason and route outcome disagree".into());
    }
    if let Some(sample) = &value.sample {
        agent(&sample.settings)?;
        crate::top_down::validate_controller(&sample.controller)?;
        engine_features::validate_navigation_profile2d(&sample.profile)?;
        let desired = runtime::velocity(sample.start, sample.target, sample.settings.speed);
        let expected = if let Some(c) = &sample.crowd {
            crowd::resolve(
                sample.start,
                sample.profile.radius + sample.profile.skin_width,
                desired,
                c,
            )?
        } else {
            desired
        };
        if sample.tick >= engine_core::MAX_TICK
            || sample.request_revision != request.sampled_revision
            || !hash(&sample.source_hash)
            || !hash(&sample.preparation_hash)
            || !point(sample.start)
            || sample.target.is_some_and(|p| !point(p))
            || sample.profile.skin_width != sample.controller.skin_width
            || sample.settings.speed > sample.controller.max_speed
            || sample.velocity != expected
            || sample.requested_translation
                != crate::top_down::requested_translation(
                    &sample.controller,
                    sample.velocity,
                    1. / engine_core::TICK_HZ as f32,
                )
        {
            return Err("Navigation2D sampled intent/source/profile is invalid".into());
        }
    }
    if let Some(receipt) = &value.last_motion {
        crate::top_down::validate_motor(&TopDownMotor2d {
            receipt: Some(receipt.clone()),
            ..Default::default()
        })?;
    }
    Ok(())
}
pub(super) fn scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut count = 0;
    for (id, entity) in &scene.entities {
        let Some(value) = entity.components.get(NAVIGATION_AGENT2D) else {
            continue;
        };
        count += 1;
        let Ok(agent) = serde_json::from_value::<NavigationAgent2d>(value.clone()) else {
            continue;
        };
        let grid = scene.entities.get(&agent.grid);
        let map = grid
            .and_then(|e| e.components.get(engine_features::GRID_MAP))
            .and_then(|v| serde_json::from_value::<GridMap>(v.clone()).ok());
        if grid.is_none_or(|e| {
            !e.components
                .contains_key(engine_features::NAVIGATION_GRID2D)
        }) || map
            .as_ref()
            .is_none_or(|m| agent.excluded_cells.iter().any(|c| !m.contains(*c)))
        {
            errors.push(Diagnostic::new(
                "navigation2d_grid_reference",
                format!("/entities/{id}/components/{NAVIGATION_AGENT2D}/grid"),
                "Navigation2D requires an existing framed GridMap and in-bounds excluded cells",
            ));
        }
        if entity
            .components
            .get(crate::TOP_DOWN_CONTROLLER2D)
            .and_then(|v| serde_json::from_value::<TopDownController2d>(v.clone()).ok())
            .is_none_or(|controller| agent.speed > controller.max_speed)
        {
            errors.push(Diagnostic::new(
                "navigation2d_motor",
                format!("/entities/{id}/components/{NAVIGATION_AGENT2D}"),
                "Navigation2D requires top-down controller and speed within its limit",
            ));
        }
    }
    if count > MAX_NAVIGATION_AGENTS2D {
        errors.push(Diagnostic::new(
            "navigation2d_capacity",
            "/entities",
            "At most 64 Navigation2D followers",
        ));
    }
    errors
}

pub(super) fn restored(world: &EngineWorld) -> Result<(), String> {
    shared::restored(world)?;
    let ids = world.query::<NavigationAgent2d>();
    let ownership = world
        .resource::<ownership::Navigation2dOwnership>()
        .ok_or("Navigation2D ownership missing")?;
    ownership::validate(ownership)?;
    if ids.iter().cloned().collect::<BTreeSet<_>>() != ownership.owners
        || world.query::<NavigationAgentState2d>() != ids
    {
        return Err("Navigation2D follower/state/ownership membership mismatch; remove through release before physics".into());
    }
    for id in ids {
        let agent = world.get::<NavigationAgent2d>(&id).unwrap();
        let (_, profile, _) = runtime::geometry(world, &id, agent)?;
        let prepared = cache::observed_preparation(world, agent, profile)?;
        let current = world.get::<NavigationAgentState2d>(&id).unwrap();
        state(current)?;
        if current.admitted_tick > world.tick()
            || current.planned_tick.is_some_and(|t| t >= world.tick())
        {
            return Err("Navigation2D state clock exceeds the completed world".into());
        }
        let request = &current.request;
        if request.submitted_tick.is_some_and(|t| {
            t > world.tick()
                || t < current.admitted_tick
                || (request.revision > request.sampled_revision
                    && current.sample.as_ref().is_some_and(|s| t < s.tick))
                || (request.revision == request.sampled_revision
                    && current.sample.as_ref().is_none_or(|s| t > s.tick))
        }) {
            return Err("Navigation2D request clock disagrees with sampled revision".into());
        }
        if let Some(route) = &current.route {
            let cache = world.resource::<cache::Navigation2dCache>();
            if route.source_hash != prepared.source_hash()
                || route.preparation_hash != prepared.preparation_hash()
                || route.query.profile != profile
                || route.query.excluded_cells != dynamic::exclusions(world, agent)?
            {
                return Err(
                    "Navigation2D route uses a stale source or physical clearance profile".into(),
                );
            }
            if cache.and_then(|c| c.routes.get(&id)) != Some(route)
                && !match shared::validate_route(world, &id, route)? {
                    Some(valid) => valid,
                    None => {
                        prepared.route(route.query.start, route.query.goal, route.query.max_cost)?
                            == *route
                    }
                }
            {
                return Err("Navigation2D restored route differs from canonical routing".into());
            }
        }
        let Some(sample) = &current.sample else {
            // An inherited inactive follower may remain unsampled across many
            // gameplay ticks and can be re-enabled through a zero-time edit.
            if *current
                != (NavigationAgentState2d {
                    admitted_tick: current.admitted_tick,
                    request: request.clone(),
                    ..Default::default()
                })
            {
                return Err("Navigation2D state has incomplete pre-first-tick history".into());
            }
            continue;
        };
        let receipt = current
            .last_motion
            .as_ref()
            .ok_or("Navigation2D historical receipt missing")?;
        if sample.crowd.as_ref().is_some_and(|s| s.owner != id)
            || sample.tick >= world.tick()
            || sample.tick < current.admitted_tick
            || receipt.tick != sample.tick
            || receipt.intent_mode != TopDownIntentMode2d::Once
            || receipt.start_position != sample.start
            || receipt.requested_translation != sample.requested_translation
            || world
                .get::<TopDownMotor2d>(&id)
                .and_then(|m| m.receipt.as_ref())
                != Some(receipt)
        {
            return Err("Navigation2D completed sample and actual motor receipt disagree".into());
        }
        if let Some(route) = &current.route
            && route.source_hash == sample.source_hash
            && route.preparation_hash == sample.preparation_hash
            && sample.target.is_some_and(|point| {
                route
                    .route
                    .as_ref()
                    .and_then(|r| r.waypoints.get(current.waypoint))
                    != Some(&point)
            })
        {
            return Err("Navigation2D sampled target does not match its route cursor".into());
        }
        if current.status == NavigationStatus2d::Arrived
            && (!runtime::at_final_waypoint(current)
                || receipt.started_overlapping
                || sample.settings.destination.is_none_or(|goal| {
                    (glam::Vec2::from_array(goal) - glam::Vec2::from_array(receipt.end_position))
                        .length()
                        > sample.settings.arrival_radius
                }))
        {
            return Err(
                "Navigation2D arrival is not supported by its actual completed receipt".into(),
            );
        }
        // Blocked reasons remain the request's historical terminal failure while
        // subsequent stopped motor receipts continue to update. Only an active
        // Following outcome must agree with the current overlap observation.
        if current.status == NavigationStatus2d::Following && receipt.started_overlapping {
            return Err("Navigation2D following outcome contradicts its overlap receipt".into());
        }
    }
    budgeted::restored(world)?;
    // Ensure even unused authored grids retain the same bounded source validation.
    for id in world.query::<NavigationGrid2d>() {
        engine_features::validate_navigation_source2d(
            world
                .get::<GridMap>(&id)
                .ok_or("Navigation2D grid map missing")?,
            world.get::<NavigationGrid2d>(&id).unwrap(),
        )?;
    }
    Ok(())
}
