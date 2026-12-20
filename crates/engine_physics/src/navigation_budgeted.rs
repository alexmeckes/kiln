//! Scene-local bridge from captured jobs to the existing physical follower.
use super::*;
use engine_core::{
    deferred_commands::EntityLifetime,
    jobs::{JobAdmission, JobHandle, JobInputIdentity, JobOptions, JobOutcome, JobStatus},
};
use engine_features::{
    NAVIGATION_ROUTE_JOB, NavigationRouteJob, NavigationRouteRequest,
    navigation_route_job_descriptor,
};
use std::cell::RefCell;

pub const MAX_NAVIGATION_ADMISSIONS_PER_TICK: usize = 2;
pub const MAX_NAVIGATION_COMPLETIONS_PER_TICK: usize = 1;
/// Minimum dirty route rebuild batch size before computing 3D A*/funnel routes in parallel.
pub const PARALLEL_NAV_REBUILD_THRESHOLD3D: usize = 4;
const MAX_BUDGETED_ORDER_SCRATCH_CAP: usize = MAX_NAVIGATION_AGENTS * 4;

struct BudgetedScratch3d {
    stale: Vec<String>,
    orphaned: Vec<String>,
    ready_ids: Vec<String>,
    order: Vec<usize>,
}

impl BudgetedScratch3d {
    fn new() -> Self {
        Self {
            stale: Vec::new(),
            orphaned: Vec::new(),
            ready_ids: Vec::new(),
            order: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        self.stale.clear();
        self.orphaned.clear();
        self.ready_ids.clear();
        self.order.clear();
        if self.stale.capacity() > MAX_NAVIGATION_AGENTS {
            self.stale.shrink_to(MAX_NAVIGATION_AGENTS);
        }
        if self.orphaned.capacity() > MAX_NAVIGATION_AGENTS {
            self.orphaned.shrink_to(MAX_NAVIGATION_AGENTS);
        }
        if self.ready_ids.capacity() > MAX_NAVIGATION_AGENTS {
            self.ready_ids.shrink_to(MAX_NAVIGATION_AGENTS);
        }
        if self.order.capacity() > MAX_BUDGETED_ORDER_SCRATCH_CAP {
            self.order.shrink_to(MAX_BUDGETED_ORDER_SCRATCH_CAP);
        }
    }
}

thread_local! {
    static BUDGETED_SCRATCH_3D: RefCell<BudgetedScratch3d> =
        RefCell::new(BudgetedScratch3d::new());
}
const RESOURCE: &str = "engine.navigation_planning3d@1";
const PLANNING: &str = "planning";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    owner: EntityLifetime,
    handle: JobHandle<NavigationRouteJob>,
    settings: NavigationAgent,
    controller: CharacterController,
    request: NavigationRouteRequest,
    source_hash: String,
    base_source_hash: String,
}
#[derive(Clone)]
pub(super) struct Certificate {
    identity: JobInputIdentity,
    capture: Capture,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPlanningWork {
    pub admissions: usize,
    pub completions: usize,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Planning {
    requests: BTreeMap<String, Capture>,
    admission_cursor: Option<String>,
    completion_cursor: Option<String>,
    work: NavigationPlanningWork,
}
pub struct PhysicsNavigationBudgetedPlugin;
impl Plugin for PhysicsNavigationBudgetedPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.catalog()["resources"]
            .get(shared::NAVIGATION_SHARED_PLANNING)
            .is_some()
        {
            return Err("Shared and budgeted Navigation3D planners are mutually exclusive".into());
        }
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "navigation.follow"))
        {
            return Err(
                "Install PhysicsNavigationPlugin before PhysicsNavigationBudgetedPlugin".into(),
            );
        }
        let mut descriptor = navigation_route_job_descriptor();
        descriptor["follower"] = json!({"admissions_per_tick":MAX_NAVIGATION_ADMISSIONS_PER_TICK,
            "canonical_completions_per_tick":MAX_NAVIGATION_COMPLETIONS_PER_TICK,
            "capacity_rejection":"stop_admissions_until_next_tick",
            "fairness":"saved_independent_admission_and_completion_uuid_cursors",
            "pending_intent":"zero", "result_validation":"one_canonical_query_per_accepted_completion"});
        builder.register_job::<NavigationRouteJob>(NAVIGATION_ROUTE_JOB, descriptor)?;
        builder.register_resource(RESOURCE, Planning::default(), |p| {
            if p.requests.len() > MAX_NAVIGATION_AGENTS
                || p.work.admissions > MAX_NAVIGATION_ADMISSIONS_PER_TICK
                || p.work.completions > MAX_NAVIGATION_COMPLETIONS_PER_TICK
                || [&p.admission_cursor, &p.completion_cursor]
                    .iter()
                    .any(|v| v.as_ref().is_some_and(|s| !canonical_id(s)))
            {
                return Err("Invalid Navigation3D planner bounds".into());
            }
            for (id, c) in &p.requests {
                if !canonical_id(id) || c.owner.entity_id != *id {
                    return Err("Invalid Navigation3D planner owner".into());
                }
                validate_agent(&c.settings)?;
            }
            Ok(())
        })?;
        Ok(())
    }
}
pub fn navigation_planning_work(world: &EngineWorld) -> Option<NavigationPlanningWork> {
    world.resource::<Planning>().map(|p| p.work.clone())
}
pub(super) fn enabled(world: &EngineWorld) -> bool {
    world.resource::<Planning>().is_some()
}
pub(super) fn begin(world: &mut EngineWorld) -> Result<(), String> {
    if world.resource::<Planning>().is_none() {
        return Ok(());
    }
    let mut scratch = BUDGETED_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, BudgetedScratch3d::new()))
            .unwrap_or_else(|_| BudgetedScratch3d::new())
    });
    scratch.ready_ids.clear();
    let result = (|| -> Result<(), String> {
        let planning = world.resource::<Planning>().unwrap();
        for (id, capture) in &planning.requests {
            if world.is_entity_active(id)
                && world
                    .job_observation(&capture.handle)?
                    .is_some_and(|o| matches!(o.status, JobStatus::Completed { .. }))
            {
                scratch.ready_ids.push(id.clone());
            }
        }
        let cache = world.resource_mut::<NavigationCache>().unwrap();
        cache.ready_completions.clear();
        for id in scratch.ready_ids.drain(..) {
            cache.ready_completions.insert(id);
        }
        world.resource_mut::<Planning>().unwrap().work = NavigationPlanningWork::default();
        Ok(())
    })();
    scratch.clear_and_cap();
    BUDGETED_SCRATCH_3D.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}
pub(super) fn order_by_id<T>(world: &EngineWorld, items: &mut [T], id_of: impl Fn(&T) -> &str) {
    if let Some(cursor) = world
        .resource::<Planning>()
        .and_then(|p| p.admission_cursor.as_deref())
    {
        let next = items.partition_point(|item| id_of(item) <= cursor);
        items.rotate_left(next);
    }
}
pub(super) fn cancel(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(c) = world
        .resource_mut::<Planning>()
        .and_then(|p| p.requests.remove(id))
    {
        world
            .resource_mut::<NavigationCache>()
            .unwrap()
            .planning_inputs
            .remove(&c.handle.ticket());
        world
            .resource_mut::<NavigationCache>()
            .unwrap()
            .ready_completions
            .remove(id);
        world.cancel_job(&c.handle)?;
        world.take_job_receipt(&c.handle)?;
    }
    Ok(())
}
fn prepared(
    world: &EngineWorld,
    c: &Capture,
    state: &NavigationAgentState,
) -> Result<PreparedNavigationWithExclusions, String> {
    let mesh = world
        .get::<NavigationMesh>(&c.settings.mesh)
        .ok_or("Navigation3D captured mesh missing")?;
    let cached = world.resource::<NavigationCache>();
    let source = if let Some((_, p)) = cached
        .and_then(|cache| cache.meshes.get(&c.settings.mesh))
        .filter(|(m, _)| m == mesh)
    {
        p.clone()
    } else {
        Arc::new(PreparedNavigation::from_mesh(mesh).map_err(|e| e.to_string())?)
    };
    if let Some(carved) = cached
        .and_then(|cache| cache.carved.get(&c.owner.entity_id))
        .filter(|v| {
            v.matches(
                source.bake(),
                c.request.profile,
                &state.obstacles,
                &c.settings,
            )
        })
    {
        return Ok(carved.result.clone());
    }
    obstacles::effective(
        &source,
        c.request.profile,
        &state.obstacles,
        &c.settings.excluded_regions,
        &c.settings.excluded_links,
    )
}
fn certify(world: &EngineWorld, c: &Capture) -> Result<JobInputIdentity, String> {
    let identity = world
        .job_input_identity(&c.handle)?
        .ok_or("Navigation3D captured job missing")?;
    if world
        .resource::<NavigationCache>()
        .and_then(|v| v.planning_inputs.get(&c.handle.ticket()))
        .is_some_and(|v| v.identity == identity && v.capture == *c)
    {
        return Ok(identity);
    }
    let observed = world
        .job_observation(&c.handle)?
        .ok_or("Navigation3D job missing")?;
    if observed.owner != c.owner || observed.input_revision != c.handle.input_revision() {
        return Err("Navigation3D job owner/revision mismatch".into());
    }
    let state = world
        .get::<NavigationAgentState>(&c.owner.entity_id)
        .ok_or("Navigation3D captured state missing")?;
    let mesh = world
        .get::<NavigationMesh>(&c.settings.mesh)
        .ok_or("Navigation3D captured mesh missing")?;
    let base_hash = world
        .resource::<NavigationCache>()
        .and_then(|cache| cache.meshes.get(&c.settings.mesh))
        .filter(|(source, _)| source == mesh)
        .map(|(_, prepared)| prepared.bake().source_hash.clone())
        .map(Ok)
        .unwrap_or_else(|| {
            PreparedNavigation::from_mesh(mesh)
                .map(|p| p.bake().source_hash.clone())
                .map_err(|e| e.to_string())
        })?;
    if base_hash != c.base_source_hash {
        return Err("Navigation3D captured base geometry differs".into());
    }
    let (prepared, excluded, excluded_links) = prepared(world, c, state)?;
    if c.request.excluded_regions != excluded || c.request.excluded_links != excluded_links {
        return Err("Navigation3D captured exclusions differ from sampled geometry".into());
    }
    let (expected, _) = prepared
        .capture_route_job(&c.request)
        .map_err(|e| e.to_string())?;
    if prepared.bake().source_hash != c.source_hash
        || world.job_input(&c.handle)?.as_ref() != Some(&expected)
    {
        return Err("Navigation3D captured job differs from admitted geometry".into());
    }
    Ok(identity)
}
/// Reconciliation cancels obsolete jobs but never steps, submits or publishes.
pub(super) fn synchronize(world: &mut EngineWorld) -> Result<(), String> {
    if world.resource::<Planning>().is_none() {
        return Ok(());
    }
    let mut scratch = BUDGETED_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, BudgetedScratch3d::new()))
            .unwrap_or_else(|_| BudgetedScratch3d::new())
    });
    scratch.stale.clear();
    scratch.orphaned.clear();
    let result = (|| -> Result<(), String> {
        let p = world.resource::<Planning>().unwrap();
        if !p.requests.is_empty() {
            let cache = world.resource::<NavigationCache>();
            for (id, c) in &p.requests {
                let valid = world.entity_lifetime(id).as_ref() == Some(&c.owner)
                    && world.get::<NavigationAgent>(id) == Some(&c.settings)
                    && world.get::<CharacterController>(id) == Some(&c.controller)
                    && cache
                        .and_then(|cache| cache.meshes.get(&c.settings.mesh))
                        .is_some_and(|(_, p)| p.bake().source_hash == c.base_source_hash)
                    && world
                        .get::<NavigationAgentState>(id)
                        .is_some_and(|s| s.request.revision == c.handle.input_revision());
                // Current source/policy edits are resolved at the next follow boundary;
                // zero-time edits still discard a clearly replaced producer immediately.
                if !valid {
                    scratch.stale.push(id.clone());
                }
            }
            for id in scratch.stale.drain(..) {
                cancel(world, &id)?;
                if let Some(s) = world.get_mut::<NavigationAgentState>(&id)
                    && s.status == NavigationStatus::Pending
                {
                    s.reason = "source_changed".into();
                    s.replan_count = 0;
                }
            }
        }
        if world.has_component_type::<NavigationAgentState>() {
            let requests = &world.resource::<Planning>().unwrap().requests;
            for (id, state) in world.iter::<NavigationAgentState>() {
                if state.status == NavigationStatus::Pending
                    && matches!(state.reason.as_str(), PLANNING | "completion_budget")
                    && !requests.contains_key(id)
                {
                    scratch.orphaned.push(id.to_owned());
                }
            }
            for id in scratch.orphaned.drain(..) {
                world.get_mut::<NavigationAgentState>(&id).unwrap().reason =
                    "source_changed".into();
            }
        }
        Ok(())
    })();
    scratch.clear_and_cap();
    BUDGETED_SCRATCH_3D.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}
/// Certify and admit at most one completion across all followers. The separate
/// saved cursor prevents UUID order from starving an already completed request.
fn completion_turn(world: &EngineWorld, id: &str) -> bool {
    let planning = world.resource::<Planning>().unwrap();
    if planning.work.completions >= MAX_NAVIGATION_COMPLETIONS_PER_TICK {
        return false;
    }
    let ready = &world
        .resource::<NavigationCache>()
        .unwrap()
        .ready_completions;
    let next = planning
        .completion_cursor
        .as_ref()
        .and_then(|cursor| ready.iter().find(|owner| *owner > cursor))
        .or_else(|| ready.first());
    next.is_some_and(|owner| owner == id)
}
#[allow(clippy::too_many_arguments)]
pub(super) fn plan(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState,
    agent: &NavigationAgent,
    prepared: &PreparedNavigation,
    request: NavigationRouteRequest,
    tick: u64,
    admissions: &mut usize,
) -> Result<(), String> {
    if let Some(c) = world
        .resource::<Planning>()
        .and_then(|p| p.requests.get(id))
        .cloned()
    {
        if world.entity_lifetime(id).as_ref() == Some(&c.owner)
            && c.settings == *agent
            && world.get::<CharacterController>(id) == Some(&c.controller)
            && state.request.revision == c.handle.input_revision()
            && c.request == request
            && c.source_hash == prepared.bake().source_hash
        {
            let identity = certify(world, &c)?;
            world
                .resource_mut::<NavigationCache>()
                .unwrap()
                .planning_inputs
                .insert(
                    c.handle.ticket(),
                    Certificate {
                        identity,
                        capture: c.clone(),
                    },
                );
            let observation = world
                .job_observation(&c.handle)?
                .ok_or("Navigation3D job missing")?;
            if matches!(observation.status, JobStatus::Completed { .. }) {
                if !completion_turn(world, id) {
                    state.reason = "completion_budget".into();
                    return Ok(());
                }
                let input = world
                    .job_input(&c.handle)?
                    .ok_or("Navigation3D job input missing")?;
                let receipt = world
                    .take_job_receipt(&c.handle)?
                    .ok_or("Navigation3D completion missing")?;
                if let JobOutcome::Completed { output } = receipt.outcome {
                    let route = input.report(&output)?;
                    if prepared.route(&request).map_err(|e| e.to_string())? != route {
                        return Err("Navigation3D completed route is not canonical".into());
                    }
                    world.resource_mut::<Planning>().unwrap().work.completions += 1;
                    world.resource_mut::<Planning>().unwrap().completion_cursor = Some(id.into());
                    world
                        .resource_mut::<Planning>()
                        .unwrap()
                        .requests
                        .remove(id);
                    world
                        .resource_mut::<NavigationCache>()
                        .unwrap()
                        .planning_inputs
                        .remove(&c.handle.ticket());
                    runtime::accept_route(state, route, tick);
                    return Ok(());
                }
            } else if !matches!(observation.status, JobStatus::Cancelled { .. }) {
                state.reason = PLANNING.into();
                return Ok(());
            }
        }
        cancel(world, id)?;
        state.replan_count = 0;
    }
    state.route = None;
    state.path = None;
    state.waypoint = 0;
    state.traversal = None;
    state.blocked_ticks = 0;
    state.status = NavigationStatus::Pending;
    state.planned_tick = tick;
    if *admissions == 0 {
        state.reason = "admission_budget".into();
        return Ok(());
    }
    *admissions -= 1;
    let p = world.resource_mut::<Planning>().unwrap();
    p.work.admissions += 1;
    p.admission_cursor = Some(id.into());
    let (input, progress) = prepared
        .capture_route_job(&request)
        .map_err(|e| e.to_string())?;
    let owner = world
        .entity_lifetime(id)
        .ok_or("Navigation3D owner missing")?;
    let handle = match world.try_submit_job::<NavigationRouteJob>(
        &owner,
        input,
        progress,
        JobOptions {
            input_revision: state.request.revision,
            expires_tick: None,
        },
    )? {
        JobAdmission::Submitted(handle) => handle,
        JobAdmission::AtCapacity => {
            *admissions = 0;
            state.reason = "queue_capacity".into();
            return Ok(());
        }
    };
    let c = Capture {
        owner,
        handle,
        settings: agent.clone(),
        controller: world.get::<CharacterController>(id).unwrap().clone(),
        request,
        source_hash: prepared.bake().source_hash.clone(),
        base_source_hash: world.resource::<NavigationCache>().unwrap().meshes[&agent.mesh]
            .1
            .bake()
            .source_hash
            .clone(),
    };
    let identity = world.job_input_identity(&c.handle)?.unwrap();
    world
        .resource_mut::<NavigationCache>()
        .unwrap()
        .planning_inputs
        .insert(
            c.handle.ticket(),
            Certificate {
                identity,
                capture: c.clone(),
            },
        );
    world
        .resource_mut::<Planning>()
        .unwrap()
        .requests
        .insert(id.into(), c);
    state.reason = PLANNING.into();
    Ok(())
}
pub(super) fn validate(world: &EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        if !shared::enabled(world)
            && world.query::<NavigationAgentState>().iter().any(|id| {
                world.get::<NavigationAgentState>(id).unwrap().status == NavigationStatus::Pending
            })
        {
            return Err("Pending navigation requires budgeted plugin".into());
        }
        return Ok(());
    };
    for (id, c) in &p.requests {
        let state = world
            .get::<NavigationAgentState>(id)
            .ok_or("Orphaned Navigation3D job")?;
        // Sampled starts are pre-physics positions. Gravity or external movement
        // may displace the pending capsule; the next follow cancels that capture.
        if world.entity_lifetime(id).as_ref() != Some(&c.owner)
            || state.status != NavigationStatus::Pending
            || state.request.revision != c.handle.input_revision()
            || state.settings.as_ref() != Some(&c.settings)
            || state
                .sample
                .as_ref()
                .is_none_or(|s| s.start != c.request.start)
        {
            return Err("Navigation3D saved producer binding differs".into());
        }
        if Some(c.request.goal) != c.settings.destination
            || c.request.profile != profile(world, id, &c.settings)?
            || c.request.max_projection_distance != c.settings.projection_distance
            || c.request.max_visited != engine_features::MAX_NAVIGATION_VISITED
            || world.get::<CharacterController>(id) != Some(&c.controller)
            || c.request.traversal != runtime::capabilities(&c.settings, &c.controller)
        {
            return Err("Navigation3D captured request differs from producer policy".into());
        }
        certify(world, c)?;
    }
    for id in world.query::<NavigationAgentState>() {
        let state = world.get::<NavigationAgentState>(&id).unwrap();
        if state.status == NavigationStatus::Pending
            && matches!(state.reason.as_str(), PLANNING | "completion_budget")
            && !p.requests.contains_key(&id)
        {
            return Err("Navigation3D pending job missing".into());
        }
    }
    Ok(())
}

/// Computes multi-agent 3D routes against one immutable prepared navigation mesh.
/// Fans out across the persistent worker pool when `dirty_requests.len() >= 4` and always
/// returns results in deterministic ascending agent-ID order (breaking ties by original index).
pub fn compute_routes_batch(
    prepared: &PreparedNavigation,
    dirty_requests: &[(String, NavigationRouteRequest)],
) -> Result<Vec<(String, NavigationRoute)>, String> {
    if dirty_requests.is_empty() {
        return Ok(Vec::new());
    }
    let mut scratch = BUDGETED_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, BudgetedScratch3d::new()))
            .unwrap_or_else(|_| BudgetedScratch3d::new())
    });
    scratch.order.clear();
    scratch.order.extend(0..dirty_requests.len());
    scratch.order.sort_by(|&a, &b| {
        dirty_requests[a]
            .0
            .cmp(&dirty_requests[b].0)
            .then(a.cmp(&b))
    });

    let result = if scratch.order.len() < PARALLEL_NAV_REBUILD_THRESHOLD3D {
        scratch
            .order
            .iter()
            .map(|&idx| {
                let (id, req) = &dirty_requests[idx];
                let route = prepared.route(req).map_err(|e| e.to_string())?;
                Ok((id.clone(), route))
            })
            .collect()
    } else {
        let min_chunk = (scratch.order.len() / crate::parallel::worker_count()).max(1);
        let order = &scratch.order;
        crate::parallel::try_map_indexed(order.len(), min_chunk, |pos| {
            let (id, req) = &dirty_requests[order[pos]];
            let route = prepared.route(req).map_err(|e| e.to_string())?;
            Ok((id.clone(), route))
        })
    };
    scratch.clear_and_cap();
    BUDGETED_SCRATCH_3D.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::{
        NavigationClearance, NavigationMesh, NavigationPortal, NavigationQueryProfile,
        NavigationRegion,
    };

    #[test]
    fn parallel_compute_routes_batch_matches_sequential_in_ascending_agent_order() {
        const R1: &str = "a0000000-0000-4000-8000-000000000001";
        const R2: &str = "a0000000-0000-4000-8000-000000000002";
        const P1: &str = "a0000000-0000-4000-8000-000000000011";
        let mesh = NavigationMesh {
            regions: BTreeMap::from([
                (
                    R1.into(),
                    NavigationRegion {
                        vertices: vec![[0., 0., 0.], [0., 0., 4.], [4., 0., 4.], [4., 0., 0.]],
                        clearance: NavigationClearance {
                            radius: 0.5,
                            height: 2.,
                        },
                    },
                ),
                (
                    R2.into(),
                    NavigationRegion {
                        vertices: vec![[4., 0., 0.], [4., 0., 4.], [8., 0., 4.], [8., 0., 0.]],
                        clearance: NavigationClearance {
                            radius: 0.5,
                            height: 2.,
                        },
                    },
                ),
            ]),
            portals: BTreeMap::from([(
                P1.into(),
                NavigationPortal {
                    from: R1.into(),
                    to: R2.into(),
                    endpoints: [[4., 0., 0.], [4., 0., 4.]],
                    bidirectional: true,
                },
            )]),
            links: BTreeMap::new(),
        };
        let prepared = PreparedNavigation::from_mesh(&mesh).unwrap();

        let mut dirty = Vec::new();
        for i in (0..8usize).rev() {
            let z = 0.5 + (i as f32) * 0.4;
            dirty.push((
                format!("agent-{i:02}"),
                NavigationRouteRequest {
                    start: [0.5, 0., z],
                    goal: [7.5, 0., 3.5 - (i as f32) * 0.3],
                    profile: NavigationQueryProfile {
                        radius: 0.4,
                        height: 1.8,
                        max_slope_degrees: 45.,
                    },
                    max_projection_distance: 2.,
                    max_visited: engine_features::MAX_NAVIGATION_VISITED,
                    excluded_regions: BTreeSet::new(),
                    excluded_links: BTreeSet::new(),
                    traversal: None,
                },
            ));
        }

        let par = compute_routes_batch(&prepared, &dirty).unwrap();
        assert_eq!(par.len(), 8);
        for pair in par.windows(2) {
            assert!(pair[0].0 <= pair[1].0);
        }
        let mut sorted = dirty;
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        for ((par_id, par_route), (seq_id, req)) in par.iter().zip(&sorted) {
            assert_eq!(par_id, seq_id);
            let seq_route = prepared.route(req).unwrap();
            assert_eq!(*par_route, seq_route);
        }

        // Repeated calls reuse `BudgetedScratch3d::order` with zero capacity growth & bounded cap.
        let cap_after_first = BUDGETED_SCRATCH_3D.with(|cell| cell.borrow().order.capacity());
        assert!(cap_after_first <= MAX_BUDGETED_ORDER_SCRATCH_CAP);
        for _ in 0..16 {
            let repeated = compute_routes_batch(&prepared, &sorted).unwrap();
            assert_eq!(repeated, par);
        }
        let cap_after_many = BUDGETED_SCRATCH_3D.with(|cell| cell.borrow().order.capacity());
        assert_eq!(cap_after_first, cap_after_many);
    }
}
