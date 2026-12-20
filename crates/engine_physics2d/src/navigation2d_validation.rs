//! Structural bounds plus complete-world restoration checks. Historical state
//! proves internal consistency, not authenticity of previous gameplay.
use super::*;
use crate::{TopDownIntentMode2d, TopDownMotor2d};
use engine_features::{GridMap, NavigationGrid2d, NavigationRouteStatus2d};
use engine_model::{Diagnostic, Scene, ValidationContext};
use std::borrow::Cow;

#[inline]
fn is_lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

#[inline]
pub(super) fn canonical_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36
        || bytes[8] != b'-'
        || bytes[13] != b'-'
        || bytes[18] != b'-'
        || bytes[23] != b'-'
    {
        return false;
    }
    bytes[..8].iter().all(|&b| is_lower_hex(b))
        && bytes[9..13].iter().all(|&b| is_lower_hex(b))
        && bytes[14..18].iter().all(|&b| is_lower_hex(b))
        && bytes[19..23].iter().all(|&b| is_lower_hex(b))
        && bytes[24..].iter().all(|&b| is_lower_hex(b))
}

#[inline]
fn hash(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 64 && bytes.iter().all(|&b| is_lower_hex(b))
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
        crate::top_down::validate_receipt(receipt)?;
    }
    Ok(())
}
struct ValidatedGridCosts;

impl<'de> serde::Deserialize<'de> for ValidatedGridCosts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Seq;
        impl<'de> serde::de::Visitor<'de> for Seq {
            type Value = ValidatedGridCosts;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a sequence of u16 costs")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<u16>()?.is_some() {}
                Ok(ValidatedGridCosts)
            }
        }
        deserializer.deserialize_seq(Seq)
    }
}

/// Validates the exact `GridMap` JSON schema (`width`, `height`, `costs: Vec<u16>`,
/// `deny_unknown_fields`) without allocating the `costs` vector.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ValidatedGridMapBounds {
    width: u16,
    height: u16,
    #[serde(rename = "costs")]
    _costs: ValidatedGridCosts,
}

fn resolve_grid_bounds(
    scene: &Scene,
    context: Option<&ValidationContext<'_>>,
    grid_id: &str,
) -> Option<(u16, u16)> {
    let grid = scene.entities.get(grid_id)?;
    if !grid
        .components
        .contains_key(engine_features::NAVIGATION_GRID2D)
    {
        return None;
    }
    if let Some(live) =
        context.and_then(|ctx| ctx.runtime_component::<GridMap>(grid_id, engine_features::GRID_MAP))
    {
        return Some((live.width, live.height));
    }
    let value = grid.components.get(engine_features::GRID_MAP)?;
    let bounds = ValidatedGridMapBounds::deserialize(value).ok()?;
    Some((bounds.width, bounds.height))
}

fn is_pre_first_tick_default(current: &NavigationAgentState2d) -> bool {
    let NavigationAgentState2d {
        admitted_tick: _,
        request: _,
        status,
        reason,
        route,
        waypoint,
        planned_tick,
        replan_count,
        blocked_ticks,
        sample,
        last_motion,
    } = current;
    *status == NavigationStatus2d::Idle
        && *reason == NavigationReason2d::None
        && route.is_none()
        && *waypoint == 0
        && planned_tick.is_none()
        && *replan_count == 0
        && *blocked_ticks == 0
        && sample.is_none()
        && last_motion.is_none()
}

pub(super) fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    if !context.has_component(NAVIGATION_AGENT2D) {
        return Vec::new();
    }
    scene_inner(context.scene(), Some(context))
}

#[cfg(test)]
pub(super) fn scene(scene: &Scene) -> Vec<Diagnostic> {
    scene_inner(scene, None)
}

fn scene_inner(scene: &Scene, context: Option<&ValidationContext<'_>>) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut count = 0;
    // Followers often share a grid. Reuse only its built-in typed decode in
    // this immutable scene observation, including failed/missing decodes. Every
    // follower's reference, exclusion and motor checks still run in UUID order;
    // registered component/source validators retain their independent callbacks.
    let mut last_grid: Option<(String, Option<(u16, u16)>)> = None;
    let mut maps = std::collections::BTreeMap::<String, Option<(u16, u16)>>::new();
    for (id, entity) in &scene.entities {
        let Some(value) = entity.components.get(NAVIGATION_AGENT2D) else {
            continue;
        };
        count += 1;
        let agent = if let Some(live) = context
            .and_then(|ctx| ctx.runtime_component::<NavigationAgent2d>(id, NAVIGATION_AGENT2D))
        {
            Cow::Borrowed(live)
        } else {
            let Ok(agent) = NavigationAgent2d::deserialize(value) else {
                continue;
            };
            Cow::Owned(agent)
        };
        let bounds = match &last_grid {
            Some((cached_id, cached_bounds)) if cached_id == &agent.grid => *cached_bounds,
            None => {
                let resolved = resolve_grid_bounds(scene, context, &agent.grid);
                last_grid = Some((agent.grid.clone(), resolved));
                resolved
            }
            Some(_) => {
                if let Some(&cached_bounds) = maps.get(&agent.grid) {
                    cached_bounds
                } else {
                    let resolved = resolve_grid_bounds(scene, context, &agent.grid);
                    maps.insert(agent.grid.clone(), resolved);
                    resolved
                }
            }
        };
        if bounds.is_none_or(|(width, height)| {
            agent
                .excluded_cells
                .iter()
                .any(|c| c[0] >= width || c[1] >= height)
        }) {
            errors.push(Diagnostic::new(
                "navigation2d_grid_reference",
                format!("/entities/{id}/components/{NAVIGATION_AGENT2D}/grid"),
                "Navigation2D requires an existing framed GridMap and in-bounds excluded cells",
            ));
        }
        let controller_ok = if let Some(live) = context.and_then(|ctx| {
            ctx.runtime_component::<TopDownController2d>(id, crate::TOP_DOWN_CONTROLLER2D)
        }) {
            agent.speed <= live.max_speed
        } else {
            entity
                .components
                .get(crate::TOP_DOWN_CONTROLLER2D)
                .and_then(|v| TopDownController2d::deserialize(v).ok())
                .is_some_and(|controller| agent.speed <= controller.max_speed)
        };
        if !controller_ok {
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
    let mut memo = cache::ObservedPreparationMemo::new();
    shared::restored_with_memo(world, &mut memo)?;
    let ownership = world
        .resource::<ownership::Navigation2dOwnership>()
        .ok_or("Navigation2D ownership missing")?;
    ownership::validate(ownership)?;
    if !world.has_component_type::<NavigationAgent2d>() {
        if !ownership.owners.is_empty() || world.has_component_type::<NavigationAgentState2d>() {
            return Err("Navigation2D follower/state/ownership membership mismatch; remove through release before physics".into());
        }
    } else {
        let agents_match_owners = world
            .iter::<NavigationAgent2d>()
            .map(|(id, _)| id)
            .eq(ownership.owners.iter().map(String::as_str));
        let states_match_agents = world
            .iter::<NavigationAgentState2d>()
            .map(|(id, _)| id)
            .eq(world.iter::<NavigationAgent2d>().map(|(id, _)| id));
        if !agents_match_owners || !states_match_agents {
            return Err("Navigation2D follower/state/ownership membership mismatch; remove through release before physics".into());
        }
        let cache = world.resource::<cache::Navigation2dCache>();
        let physics = world.resource::<crate::state::PhysicsState>();
        for (view, agent) in world.iter_views_with::<NavigationAgent2d>() {
            let id = view.id();
            let (_, profile, _) = runtime::geometry_ref_from_view(world, &view, agent, physics)?;
            let prepared = memo.get(world, agent, profile)?;
            let current = view.get::<NavigationAgentState2d>().unwrap();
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
                if route.source_hash != prepared.source_hash()
                    || route.preparation_hash != prepared.preparation_hash()
                    || route.query.profile != profile
                    || route.query.excluded_cells != *dynamic::exclusions_cow(world, agent)
                {
                    return Err(
                        "Navigation2D route uses a stale source or physical clearance profile"
                            .into(),
                    );
                }
                if cache.and_then(|c| c.routes.get(id)) != Some(route)
                    && !match shared::validate_route_with_memo(world, id, route, &mut memo)? {
                        Some(valid) => valid,
                        None => {
                            prepared.route(
                                route.query.start,
                                route.query.goal,
                                route.query.max_cost,
                            )? == *route
                        }
                    }
                {
                    return Err("Navigation2D restored route differs from canonical routing".into());
                }
            }
            let Some(sample) = &current.sample else {
                // An inherited inactive follower may remain unsampled across many
                // gameplay ticks and can be re-enabled through a zero-time edit.
                if !is_pre_first_tick_default(current) {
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
                || view
                    .get::<TopDownMotor2d>()
                    .and_then(|m| m.receipt.as_ref())
                    != Some(receipt)
            {
                return Err(
                    "Navigation2D completed sample and actual motor receipt disagree".into(),
                );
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
                        (glam::Vec2::from_array(goal)
                            - glam::Vec2::from_array(receipt.end_position))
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
                return Err(
                    "Navigation2D following outcome contradicts its overlap receipt".into(),
                );
            }
        }
    }
    budgeted::restored_with_memo(world, &mut memo)?;
    // Ensure even unused authored grids retain the same bounded source validation.
    if world.has_component_type::<NavigationGrid2d>() {
        for (view, frame) in world.iter_views_with::<NavigationGrid2d>() {
            engine_features::validate_navigation_source2d(
                view.get::<GridMap>()
                    .ok_or("Navigation2D grid map missing")?,
                frame,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod scene_validation_tests {
    use super::*;
    use engine_model::EntityDef;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    // Preserve the original per-follower decoding loop as an independent oracle.
    // Compare complete diagnostics, including their text and original ordering.
    fn reference(scene: &Scene) -> Vec<Diagnostic> {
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

    fn id(index: usize) -> String {
        format!("d5f00000-0000-4000-8000-{index:012x}")
    }

    fn grid(width: u16) -> EntityDef {
        EntityDef {
            label: "Differential grid".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_features::GRID_MAP.into(),
                    json!(GridMap {
                        width,
                        height: 2,
                        costs: vec![1; usize::from(width) * 2],
                    }),
                ),
                (
                    engine_features::NAVIGATION_GRID2D.into(),
                    json!(NavigationGrid2d {
                        origin: [0.; 2],
                        cell_size: [1.; 2],
                    }),
                ),
            ]),
        }
    }

    fn follower(grid: &str) -> EntityDef {
        EntityDef {
            label: "Differential follower".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    NAVIGATION_AGENT2D.into(),
                    json!(NavigationAgent2d {
                        grid: grid.into(),
                        speed: 1.,
                        ..Default::default()
                    }),
                ),
                (
                    crate::TOP_DOWN_CONTROLLER2D.into(),
                    json!(TopDownController2d::default()),
                ),
            ]),
        }
    }

    fn fixture(count: usize) -> Scene {
        let grid_id = id(0);
        let mut entities = BTreeMap::from([(grid_id.clone(), grid(4))]);
        for index in 1..=count {
            entities.insert(id(index), follower(&grid_id));
        }
        Scene {
            schema_version: 1,
            id: id(1000),
            label: "Navigation scene validation differential".into(),
            entities,
        }
    }

    fn check(source: &Scene) -> Vec<Diagnostic> {
        let actual = scene(source);
        assert_eq!(actual, reference(source));
        actual
    }

    fn codes(errors: &[Diagnostic]) -> Vec<&str> {
        errors.iter().map(|error| error.code.as_str()).collect()
    }

    #[test]
    #[ignore = "Native release diagnostic; run alone with --ignored --nocapture --test-threads=1"]
    fn scene_validation_benchmark() {
        use std::{hint::black_box, time::Instant};

        const CALLS: usize = 100;
        const SAMPLES: usize = 7;
        if cfg!(debug_assertions) {
            panic!("Run the ignored scene validation benchmark with --release");
        }

        fn measure(
            source: &Scene,
            validate: fn(&Scene) -> Vec<Diagnostic>,
            expected: &[Diagnostic],
        ) -> f64 {
            // Retain each complete result for comparison after stopping the
            // clock. Both arms include the same bounded result-vector writes.
            let mut results = Vec::with_capacity(CALLS);
            let started = Instant::now();
            for _ in 0..CALLS {
                results.push(black_box(validate(black_box(source))));
            }
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
            for result in results {
                assert_eq!(result, expected, "A measured call changed diagnostics");
            }
            elapsed_ms
        }

        fn median(values: impl Iterator<Item = f64>) -> f64 {
            let mut values: Vec<_> = values.collect();
            values.sort_by(f64::total_cmp);
            values[values.len() / 2]
        }

        let mut trials = Vec::new();
        for count in [8, 32, 64] {
            let mut source = fixture(count);
            source.entities.get_mut(&id(0)).unwrap().components.insert(
                engine_features::GRID_MAP.into(),
                json!(GridMap {
                    width: 8,
                    height: 66,
                    costs: vec![1; 8 * 66],
                }),
            );
            let expected = check(&source);
            assert!(expected.is_empty());

            // One complete warmup pair is excluded from retained samples.
            measure(&source, reference, &expected);
            measure(&source, scene, &expected);
            let mut samples = Vec::with_capacity(SAMPLES);
            let mut reference_times = Vec::with_capacity(SAMPLES);
            let mut candidate_times = Vec::with_capacity(SAMPLES);
            for sample in 0..SAMPLES {
                let order = if sample % 2 == 0 {
                    ["reference", "candidate"]
                } else {
                    ["candidate", "reference"]
                };
                let mut reference_ms = 0.;
                let mut candidate_ms = 0.;
                for arm in order {
                    if arm == "reference" {
                        reference_ms = measure(&source, reference, &expected);
                    } else {
                        candidate_ms = measure(&source, scene, &expected);
                    }
                }
                reference_times.push(reference_ms / CALLS as f64);
                candidate_times.push(candidate_ms / CALLS as f64);
                samples.push(json!({
                    "sample":sample,"order":order,"calls_per_arm":CALLS,
                    "reference_batch_ms":reference_ms,"candidate_batch_ms":candidate_ms,
                    "reference_ms_per_call":reference_ms/CALLS as f64,
                    "candidate_ms_per_call":candidate_ms/CALLS as f64,
                }));
            }
            trials.push(json!({
                "actors":count,"grid":[8,66],"warmup_pairs":1,"samples":samples,
                "reference_median_ms_per_call":median(reference_times.into_iter()),
                "candidate_median_ms_per_call":median(candidate_times.into_iter()),
                "complete_diagnostics_equal":true,
            }));
        }
        println!(
            "NAVIGATION2D_SCENE_BENCHMARK {}",
            json!({
                "passed":true,"profile":"release","trials":trials,
                "scope":"Same-process native release navigation scene-validator calls only. One warmup pair, then seven alternating-order pairs of 100 calls per arm, on 8/32/64 followers sharing one 8x66 grid. Every complete diagnostic result equals the preserved original loop; comparisons and report serialization are outside timing. Elapsed time includes preemption and unrelated host load. No full-engine tick, allocation, save, renderer or device speedup claim.",
            })
        );
    }

    #[test]
    fn shared_grid_retains_each_followers_exclusion_and_speed_checks() {
        let mut source = fixture(3);
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT2D)
            .unwrap()["excluded_cells"] = json!([[4, 0]]);
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT2D)
            .unwrap()["speed"] = json!(100.);
        let errors = check(&source);
        assert_eq!(
            codes(&errors),
            ["navigation2d_grid_reference", "navigation2d_motor"]
        );
        assert!(errors.iter().all(|error| error.path.contains(&id(2))));
    }

    #[test]
    fn malformed_agents_maps_and_controllers_preserve_diagnostics() {
        for value in [
            Value::Null,
            json!([true]),
            json!({"unknown": true}),
            json!({"speed": "fast"}),
        ] {
            let mut source = fixture(2);
            source
                .entities
                .get_mut(&id(1))
                .unwrap()
                .components
                .insert(NAVIGATION_AGENT2D.into(), value);
            // Malformed agents are counted but their cross-component checks skip.
            assert!(check(&source).is_empty());
        }
        for value in [
            Value::Null,
            json!({}),
            json!({"width": 4, "height": 2, "costs": ["bad"]}),
            json!({"width": 4, "height": 2, "costs": [-1]}),
        ] {
            let mut source = fixture(2);
            source
                .entities
                .get_mut(&id(0))
                .unwrap()
                .components
                .insert(engine_features::GRID_MAP.into(), value);
            assert_eq!(
                codes(&check(&source)),
                ["navigation2d_grid_reference", "navigation2d_grid_reference"]
            );
        }
        for value in [Value::Null, json!([true]), json!({"unknown": true})] {
            let mut source = fixture(2);
            source
                .entities
                .get_mut(&id(1))
                .unwrap()
                .components
                .insert(crate::TOP_DOWN_CONTROLLER2D.into(), value);
            assert_eq!(codes(&check(&source)), ["navigation2d_motor"]);
        }
        // Serde's defaulted structs also accept an empty positional sequence.
        // Keep that existing decode behavior separate from malformed sequences.
        let mut source = fixture(1);
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .insert(NAVIGATION_AGENT2D.into(), json!([]));
        assert_eq!(codes(&check(&source)), ["navigation2d_grid_reference"]);
        source.entities.insert(id(1), follower(&id(0)));
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .insert(crate::TOP_DOWN_CONTROLLER2D.into(), json!([]));
        assert!(check(&source).is_empty());
    }

    #[test]
    fn repeated_missing_grid_and_missing_map_each_report_per_follower() {
        for remove_entity in [true, false] {
            let mut source = fixture(3);
            if remove_entity {
                source.entities.remove(&id(0));
            } else {
                source
                    .entities
                    .get_mut(&id(0))
                    .unwrap()
                    .components
                    .remove(engine_features::GRID_MAP);
            }
            assert_eq!(codes(&check(&source)), ["navigation2d_grid_reference"; 3]);
        }
    }

    #[test]
    fn grid_payload_semantics_remain_owned_by_the_registered_grid_validator() {
        let mut source = fixture(2);
        for value in [
            json!({"width": 0, "height": 0, "costs": []}),
            json!({"width": 4, "height": 2, "costs": []}),
            json!({"width": 4, "height": 2, "costs": [65000]}),
        ] {
            source
                .entities
                .get_mut(&id(0))
                .unwrap()
                .components
                .insert(engine_features::GRID_MAP.into(), value);
            // Cross-component reference checks require a decode, not a second
            // invocation of the map's independent semantic validator.
            assert!(check(&source).is_empty());
        }
    }

    #[test]
    fn frame_check_retains_presence_semantics_without_validating_frame_payload() {
        let mut source = fixture(2);
        for value in [Value::Null, json!({"unknown": true}), json!("invalid")] {
            source
                .entities
                .get_mut(&id(0))
                .unwrap()
                .components
                .insert(engine_features::NAVIGATION_GRID2D.into(), value);
            // The frame's own registered validator owns its payload diagnostics.
            assert!(check(&source).is_empty());
        }
        source
            .entities
            .get_mut(&id(0))
            .unwrap()
            .components
            .remove(engine_features::NAVIGATION_GRID2D);
        assert_eq!(codes(&check(&source)), ["navigation2d_grid_reference"; 2]);
    }

    #[test]
    fn distinct_grid_sources_and_later_invocations_are_independent() {
        let mut source = fixture(2);
        source.entities.insert(id(100), grid(1));
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT2D)
            .unwrap()["excluded_cells"] = json!([[3, 0]]);
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT2D)
            .unwrap()["grid"] = json!(id(100));
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT2D)
            .unwrap()["excluded_cells"] = json!([[3, 0]]);
        let errors = check(&source);
        assert_eq!(codes(&errors), ["navigation2d_grid_reference"]);
        assert!(errors[0].path.contains(&id(2)));
        source.entities.insert(id(100), grid(4));
        assert!(check(&source).is_empty());
        source.entities.insert(id(0), grid(1));
        let errors = check(&source);
        assert_eq!(codes(&errors), ["navigation2d_grid_reference"]);
        assert!(errors[0].path.contains(&id(1)));
    }

    #[test]
    fn malformed_followers_count_toward_capacity_and_errors_keep_uuid_order() {
        let mut source = fixture(MAX_NAVIGATION_AGENTS2D + 1);
        source.entities.remove(&id(0));
        source
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .remove(crate::TOP_DOWN_CONTROLLER2D);
        source
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .insert(NAVIGATION_AGENT2D.into(), Value::Null);
        let errors = check(&source);
        assert_eq!(errors.len(), MAX_NAVIGATION_AGENTS2D + 2);
        assert_eq!(
            codes(&errors[..3]),
            [
                "navigation2d_grid_reference",
                "navigation2d_motor",
                "navigation2d_grid_reference",
            ]
        );
        assert!(errors[0].path.contains(&id(1)));
        assert!(errors[1].path.contains(&id(1)));
        assert!(errors[2].path.contains(&id(3)));
        assert_eq!(errors.last().unwrap().code, "navigation2d_capacity");
    }
}
