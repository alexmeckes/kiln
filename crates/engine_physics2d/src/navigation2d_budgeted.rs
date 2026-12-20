//! Opt-in captured route computations. This scene ledger survives follower removal
//! so cleanup can acknowledge every job without relying on a component handle.
use super::*;
use engine_core::deferred_commands::EntityLifetime;
use engine_core::jobs::{JobAdmission, JobHandle, JobInputIdentity, JobOptions, JobOutcome};
use engine_features::{
    NAVIGATION_ROUTE_JOB2D, NavigationRouteJob2d, PreparedNavigation2d,
    navigation_route_job2d_descriptor,
};
use std::{cell::RefCell, collections::BTreeMap};

struct BudgetedSyncScratch {
    stale: Vec<String>,
    orphaned: Vec<String>,
    to_cache: Vec<(u64, PlanningInputCertificate)>,
}

impl BudgetedSyncScratch {
    fn new() -> Self {
        Self {
            stale: Vec::new(),
            orphaned: Vec::new(),
            to_cache: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        self.stale.clear();
        self.orphaned.clear();
        self.to_cache.clear();
        if self.stale.capacity() > MAX_NAVIGATION_AGENTS2D {
            self.stale.shrink_to(MAX_NAVIGATION_AGENTS2D);
        }
        if self.orphaned.capacity() > MAX_NAVIGATION_AGENTS2D {
            self.orphaned.shrink_to(MAX_NAVIGATION_AGENTS2D);
        }
        if self.to_cache.capacity() > MAX_NAVIGATION_AGENTS2D {
            self.to_cache.shrink_to(MAX_NAVIGATION_AGENTS2D);
        }
    }
}

thread_local! {
    static BUDGETED_SYNC_SCRATCH: RefCell<BudgetedSyncScratch> =
        RefCell::new(BudgetedSyncScratch::new());
}

/// Shared capture/admission attempts per follow boundary, including backpressure.
pub const MAX_NAVIGATION_ADMISSIONS_PER_TICK2D: usize = 4;
/// Minimum dirty route rebuild batch size before computing 2D A*/funnel routes in parallel.
pub const PARALLEL_NAV2D_REBUILD_THRESHOLD: usize = 4;

const RESOURCE: &str = "engine.navigation_planning2d@1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Captured {
    handle: JobHandle<NavigationRouteJob2d>,
    owner: EntityLifetime,
    settings: NavigationAgent2d,
    profile: NavigationProfile2d,
    controller: TopDownController2d,
    start: [f32; 2],
    source_hash: String,
    preparation_hash: String,
}
/// A trusted cache hit certifies this exact producer binding as well as the
/// immutable core input. Replacing only the scene ledger must not borrow another
/// owner's previously certified ticket/input pair.
#[derive(Clone)]
pub(super) struct PlanningInputCertificate {
    identity: JobInputIdentity,
    captured: Captured,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Planning {
    requests: BTreeMap<String, Captured>,
    /// Historical admission provenance, not a live entity reference. A deleted
    /// owner still provides a lexical continuation point for the next boundary.
    #[serde(default)]
    admission_cursor: Option<String>,
}

/// Install after `RuntimeJobsPlugin` and `PhysicsNavigation2dPlugin`. The shared
/// runtime-job quota bounds all route searches together; regular followers keep
/// their existing motor/physics authority and otherwise synchronous behavior.
pub struct PhysicsNavigationBudgeted2dPlugin;
impl Plugin for PhysicsNavigationBudgeted2dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| systems.iter().any(|s| s["name"] == "navigation2d.follow"))
        {
            return Err(
                "Install PhysicsNavigation2dPlugin before PhysicsNavigationBudgeted2dPlugin".into(),
            );
        }
        if builder.catalog()["resources"]
            .get(shared::NAVIGATION_SHARED_PLANNING2D)
            .is_some()
        {
            return Err("Shared and budgeted Navigation2D planners are mutually exclusive".into());
        }
        let mut descriptor = navigation_route_job2d_descriptor();
        descriptor["follower_admission"] = json!({
            "max_capture_attempts_per_follow_boundary": MAX_NAVIGATION_ADMISSIONS_PER_TICK2D,
            "capacity_rejections_spend_attempt": true,
            "stop_captures_after_first_capacity_rejection": true,
            "existing_jobs_polled_after_capacity_rejection": true,
            "pending_admission_intent": "zero",
            "fairness": "saved_uuid_cursor_after_last_capture_attempt_including_capacity_rejections"
        });
        builder.register_job::<NavigationRouteJob2d>(NAVIGATION_ROUTE_JOB2D, descriptor)?;
        builder.register_resource(RESOURCE, Planning::default(), |value| {
            if value
                .admission_cursor
                .as_ref()
                .is_some_and(|id| !validation::canonical_id(id))
            {
                return Err(
                    "Navigation2D admission cursor requires a canonical historical UUID".into(),
                );
            }
            if value.requests.len() > MAX_NAVIGATION_AGENTS2D {
                return Err("Navigation2D planning ledger capacity exceeded".into());
            }
            for (id, captured) in &value.requests {
                if !validation::canonical_id(id) || captured.owner.entity_id != *id {
                    return Err("Navigation2D planning owner identity is invalid".into());
                }
                validation::agent(&captured.settings)?;
                engine_features::validate_navigation_profile2d(&captured.profile)?;
                crate::top_down::validate_controller(&captured.controller)?;
            }
            Ok(())
        })?;
        Ok(())
    }
}

pub(super) fn enabled(world: &EngineWorld) -> bool {
    world.resource::<Planning>().is_some()
}
pub(super) fn admission_cursor(world: &EngineWorld) -> Option<&str> {
    world
        .resource::<Planning>()
        .and_then(|p| p.admission_cursor.as_deref())
}
pub(super) fn owner_replaced(world: &EngineWorld, id: &str) -> bool {
    world
        .resource::<Planning>()
        .and_then(|p| p.requests.get(id))
        .is_some_and(|captured| world.entity_lifetime(id).as_ref() != Some(&captured.owner))
}
pub(super) fn cancel(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let captured = world
        .resource_mut::<Planning>()
        .and_then(|p| p.requests.remove(id));
    if let Some(captured) = captured {
        if let Some(cache) = world.resource_mut::<cache::Navigation2dCache>() {
            cache.planning_inputs.remove(&captured.handle.ticket());
        }
        world.cancel_job(&captured.handle)?;
        world.take_job_receipt(&captured.handle)?;
    }
    Ok(())
}
fn matches_with_memo<'a>(
    world: &'a EngineWorld,
    id: &str,
    state: &NavigationAgentState2d,
    captured: &Captured,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<bool, String> {
    let Some(agent) = world.get::<NavigationAgent2d>(id) else {
        return Ok(false);
    };
    if world.entity_lifetime(id).as_ref() != Some(&captured.owner)
        || !agent.enabled
        || agent.destination.is_none()
        || *agent != captured.settings
        || state.request.revision != captured.handle.input_revision()
        || state.status != NavigationStatus2d::Pending
        || state.reason != NavigationReason2d::Planning
    {
        return Ok(false);
    }
    let (start, profile, controller) = runtime::geometry_ref(world, id, agent)?;
    let prepared = memo.get(world, agent, profile)?;
    Ok(start == captured.start
        && profile == captured.profile
        && *controller == captured.controller
        && prepared.source_hash() == captured.source_hash
        && prepared.preparation_hash() == captured.preparation_hash)
}
/// Zero-time cleanup never submits, consumes successful output or runs search.
pub(super) fn synchronize(world: &mut EngineWorld) -> Result<(), String> {
    if world.resource::<Planning>().is_none() {
        return Ok(());
    }
    let mut scratch = BUDGETED_SYNC_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, BudgetedSyncScratch::new()))
            .unwrap_or_else(|_| BudgetedSyncScratch::new())
    });
    let result = synchronize_with_scratch(world, &mut scratch);
    scratch.clear_and_cap();
    BUDGETED_SYNC_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

fn synchronize_with_scratch(
    world: &mut EngineWorld,
    scratch: &mut BudgetedSyncScratch,
) -> Result<(), String> {
    scratch.stale.clear();
    scratch.orphaned.clear();
    scratch.to_cache.clear();
    let Some(planning) = world.resource::<Planning>() else {
        return Ok(());
    };
    if !planning.requests.is_empty() {
        let mut memo = cache::ObservedPreparationMemo::new();
        for (id, captured) in &planning.requests {
            let matched = match world.get::<NavigationAgentState2d>(id) {
                Some(state) => matches_with_memo(world, id, state, captured, &mut memo)?,
                None => false,
            };
            if !matched {
                scratch.stale.push(id.clone());
            }
        }
        for id in scratch.stale.drain(..) {
            cancel(world, &id)?;
            if let Some(mut state) = world.get::<NavigationAgentState2d>(&id).cloned()
                && state.status == NavigationStatus2d::Pending
            {
                state.status = NavigationStatus2d::Idle;
                state.reason = NavigationReason2d::SourceChanged;
                state.planned_tick = None;
                world.insert(&id, state)?;
            }
        }
    }
    // Entity-only persistent travel does not carry scene-local jobs. A fresh
    // destination ledger restarts planning at its next real gameplay tick.
    if world.has_component_type::<NavigationAgentState2d>() {
        let requests = &world.resource::<Planning>().unwrap().requests;
        for (id, state) in world.iter::<NavigationAgentState2d>() {
            if state.status == NavigationStatus2d::Pending
                && state.reason == NavigationReason2d::Planning
                && !requests.contains_key(id)
            {
                scratch.orphaned.push(id.to_owned());
            }
        }
    }
    for id in scratch.orphaned.drain(..) {
        let mut state = world.get::<NavigationAgentState2d>(&id).unwrap().clone();
        state.status = NavigationStatus2d::Idle;
        state.reason = NavigationReason2d::SourceChanged;
        state.planned_tick = None;
        world.insert(&id, state)?;
    }
    // Cache only a validated immutable core input identity. Restored or replaced
    // queues get fresh identities even when their saved handles are unchanged.
    let planning = world.resource::<Planning>().unwrap();
    if !planning.requests.is_empty() {
        let mut memo = cache::ObservedPreparationMemo::new();
        for captured in planning.requests.values() {
            let identity = certify_input_with_memo(world, captured, &mut memo)?;
            let ticket = captured.handle.ticket();
            let already_cached = world
                .resource::<cache::Navigation2dCache>()
                .and_then(|c| c.planning_inputs.get(&ticket))
                .is_some_and(|cert| cert.identity == identity && cert.captured == *captured);
            if !already_cached {
                scratch.to_cache.push((
                    ticket,
                    PlanningInputCertificate {
                        identity,
                        captured: captured.clone(),
                    },
                ));
            }
        }
        if !scratch.to_cache.is_empty() {
            let cache = world.resource_mut::<cache::Navigation2dCache>().unwrap();
            for (ticket, cert) in scratch.to_cache.drain(..) {
                cache.planning_inputs.insert(ticket, cert);
            }
        }
    }
    Ok(())
}

pub(super) fn submit(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState2d,
    agent: &NavigationAgent2d,
    prepared: &PreparedNavigation2d,
    start: [f32; 2],
    admissions_remaining: &mut usize,
) -> Result<(), String> {
    state.route = None;
    state.waypoint = 0;
    state.status = NavigationStatus2d::Pending;
    if *admissions_remaining == 0 {
        state.reason = NavigationReason2d::AdmissionBudget;
        return Ok(());
    }
    *admissions_remaining -= 1;
    world.resource_mut::<Planning>().unwrap().admission_cursor = Some(id.into());
    let (input, progress) = prepared.capture_route_job(
        start,
        agent
            .destination
            .ok_or("Navigation2D planning requires destination")?,
        agent.max_cost,
    )?;
    let owner = world
        .entity_lifetime(id)
        .ok_or("Navigation2D planning owner missing")?;
    // The core typed admission API supplies deterministic queue backpressure.
    let admission = world.try_submit_job::<NavigationRouteJob2d>(
        &owner,
        input,
        progress,
        JobOptions {
            input_revision: state.request.revision,
            expires_tick: None,
        },
    )?;
    let handle = match admission {
        JobAdmission::Submitted(handle) => handle,
        JobAdmission::AtCapacity => {
            // Avoid rebuilding more full-grid payloads against the same full
            // queue. Existing jobs still reach poll later in this follow pass.
            *admissions_remaining = 0;
            state.reason = NavigationReason2d::QueueCapacity;
            return Ok(());
        }
    };
    let identity = world
        .job_input_identity(&handle)?
        .ok_or("Navigation2D newly submitted job input missing")?;
    let (_, profile, controller) = runtime::geometry(world, id, agent)?;
    let captured = Captured {
        handle,
        owner,
        settings: agent.clone(),
        profile,
        controller,
        start,
        source_hash: prepared.source_hash().into(),
        preparation_hash: prepared.preparation_hash().into(),
    };
    world
        .resource_mut::<cache::Navigation2dCache>()
        .unwrap()
        .planning_inputs
        .insert(
            captured.handle.ticket(),
            PlanningInputCertificate {
                identity,
                captured: captured.clone(),
            },
        );
    world
        .resource_mut::<Planning>()
        .unwrap()
        .requests
        .insert(id.into(), captured);
    state.reason = NavigationReason2d::Planning;
    Ok(())
}

/// Returns true while the existing request still owns the planner, including the
/// publication tick. A newly completed route cannot launch another search here.
pub(super) fn poll(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState2d,
) -> Result<bool, String> {
    let handle = {
        let Some(captured) = world
            .resource::<Planning>()
            .and_then(|p| p.requests.get(id))
        else {
            return Ok(false);
        };
        let mut memo = cache::ObservedPreparationMemo::new();
        if !matches_with_memo(world, id, state, captured, &mut memo)? {
            return Err("Navigation2D captured request changed after synchronization".into());
        }
        captured.handle.clone()
    };
    let Some(receipt) = world.take_job_receipt(&handle)? else {
        return Ok(true);
    };
    let captured = world
        .resource_mut::<Planning>()
        .unwrap()
        .requests
        .remove(id)
        .unwrap();
    if receipt.owner != captured.owner || receipt.input_revision != captured.handle.input_revision()
    {
        return Err("Navigation2D captured job identity differs".into());
    }
    world
        .resource_mut::<cache::Navigation2dCache>()
        .unwrap()
        .planning_inputs
        .remove(&captured.handle.ticket());
    match receipt.outcome {
        JobOutcome::Completed { output } => {
            if output.source_hash != captured.source_hash
                || output.preparation_hash != captured.preparation_hash
                || output.query.start != captured.start
                || Some(output.query.goal) != captured.settings.destination
                || output.query.profile != captured.profile
                || output.query.max_cost != captured.settings.max_cost
            {
                return Err(
                    "Navigation2D completed job does not match captured source/query".into(),
                );
            }
            // Restored progress is bounded history, not an optimality proof.
            // Certify the published route once before the ordinary route cache
            // can make subsequent complete-world validations constant-time.
            let prepared =
                cache::observed_preparation(world, &captured.settings, captured.profile)?;
            if prepared.route(output.query.start, output.query.goal, output.query.max_cost)?
                != output
            {
                return Err("Navigation2D completed job differs from canonical routing".into());
            }
            runtime::accept_route(state, output);
        }
        JobOutcome::Cancelled { .. } => {
            state.status = NavigationStatus2d::Idle;
            state.reason = NavigationReason2d::SourceChanged;
            state.planned_tick = None;
        }
    }
    Ok(true)
}

pub(super) fn restored_with_memo<'a>(
    world: &'a EngineWorld,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<(), String> {
    let Some(planning) = world.resource::<Planning>() else {
        if shared::enabled(world) || !world.has_component_type::<NavigationAgentState2d>() {
            return Ok(());
        }
        if world
            .iter::<NavigationAgentState2d>()
            .any(|(_, state)| state.status == NavigationStatus2d::Pending)
        {
            return Err("Navigation2D pending state requires budgeted planning plugin".into());
        }
        return Ok(());
    };
    for (id, captured) in &planning.requests {
        let Some(state) = world.get::<NavigationAgentState2d>(id) else {
            return Err(
                "Navigation2D captured planning source/policy/start/lifetime is stale".into(),
            );
        };
        if !matches_with_memo(world, id, state, captured, memo)? {
            return Err(
                "Navigation2D captured planning source/policy/start/lifetime is stale".into(),
            );
        }
        certify_input_with_memo(world, captured, memo)?;
    }
    if world.has_component_type::<NavigationAgentState2d>() {
        for (id, state) in world.iter::<NavigationAgentState2d>() {
            if state.status == NavigationStatus2d::Pending
                && state.reason == NavigationReason2d::Planning
                && !planning.requests.contains_key(id)
            {
                return Err("Navigation2D pending state has no scene-local job".into());
            }
        }
    }
    Ok(())
}

fn certify_input_with_memo<'a>(
    world: &'a EngineWorld,
    captured: &'a Captured,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<JobInputIdentity, String> {
    let identity = world
        .job_input_identity(&captured.handle)?
        .ok_or("Navigation2D saved planning input identity missing")?;
    if world
        .resource::<cache::Navigation2dCache>()
        .and_then(|c| c.planning_inputs.get(&captured.handle.ticket()))
        .is_none_or(|certificate| {
            certificate.identity != identity || certificate.captured != *captured
        })
    {
        let observation = world
            .job_observation(&captured.handle)?
            .ok_or("Navigation2D saved planning job missing")?;
        if observation.owner != captured.owner
            || observation.input_revision != captured.handle.input_revision()
        {
            return Err("Navigation2D saved planning job identity differs".into());
        }
        let input = world
            .job_input(&captured.handle)?
            .ok_or("Navigation2D saved planning input missing")?;
        let prepared = memo.get(world, &captured.settings, captured.profile)?;
        let (expected, _) = prepared.capture_route_job(
            captured.start,
            captured.settings.destination.unwrap(),
            captured.settings.max_cost,
        )?;
        if input != expected {
            return Err(
                "Navigation2D saved captured input differs from admitted preparation".into(),
            );
        }
    }
    Ok(identity)
}

/// Computes multi-agent 2D routes against one immutable `PreparedNavigation2d` grid.
/// Fans out across the persistent worker pool when `dirty_requests.len() >= 4` and always
/// returns results in deterministic ascending agent-ID order (breaking ties by original index).
pub fn compute_routes_batch2d(
    prepared: &PreparedNavigation2d,
    dirty_requests: &[(String, [f32; 2], [f32; 2], u32)],
) -> Result<Vec<(String, NavigationRouteResult2d)>, String> {
    if dirty_requests.is_empty() {
        return Ok(Vec::new());
    }
    let mut order: Vec<usize> = (0..dirty_requests.len()).collect();
    order.sort_by(|&a, &b| {
        dirty_requests[a]
            .0
            .cmp(&dirty_requests[b].0)
            .then(a.cmp(&b))
    });

    if order.len() < PARALLEL_NAV2D_REBUILD_THRESHOLD {
        return order
            .into_iter()
            .map(|idx| {
                let (id, start, goal, max_cost) = &dirty_requests[idx];
                let route = prepared.route(*start, *goal, *max_cost)?;
                Ok((id.clone(), route))
            })
            .collect();
    }
    let min_chunk = (order.len() / crate::parallel::worker_count()).max(1);
    crate::parallel::try_map_indexed(order.len(), min_chunk, |pos| {
        let (id, start, goal, max_cost) = &dirty_requests[order[pos]];
        let route = prepared.route(*start, *goal, *max_cost)?;
        Ok((id.clone(), route))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::{
        GridMap, NavigationGrid2d, NavigationProfile2d, prepare_navigation_grid2d,
    };

    #[test]
    fn parallel_compute_routes_batch2d_matches_sequential_in_ascending_agent_order() {
        let mut costs = vec![10u16; 16 * 16];
        for y in 4..=7usize {
            costs[y * 16 + 7] = 0;
        }
        let map = GridMap {
            width: 16,
            height: 16,
            costs,
        };
        let frame = NavigationGrid2d {
            origin: [0.0, 0.0],
            cell_size: [1.0, 1.0],
        };
        let profile = NavigationProfile2d {
            radius: 0.35,
            skin_width: 0.02,
        };
        let prepared = prepare_navigation_grid2d(&map, &frame, &profile, &BTreeSet::new()).unwrap();

        let mut dirty = Vec::new();
        for i in (0..8usize).rev() {
            let y = 1.5 + (i as f32) * 1.5;
            dirty.push((
                format!("agent2d-{i:02}"),
                [1.5, y],
                [13.5, 14.5 - (i as f32) * 1.5],
                16_384_000,
            ));
        }

        let par = compute_routes_batch2d(&prepared, &dirty).unwrap();
        assert_eq!(par.len(), 8);
        for pair in par.windows(2) {
            assert!(pair[0].0 <= pair[1].0);
        }
        let mut sorted = dirty;
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        for ((par_id, par_route), (seq_id, start, goal, max_cost)) in par.iter().zip(&sorted) {
            assert_eq!(par_id, seq_id);
            let seq_route = prepared.route(*start, *goal, *max_cost).unwrap();
            assert_eq!(*par_route, seq_route);
        }
    }
}
