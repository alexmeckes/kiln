//! Scene-owned shared destination jobs and lifetime-bound subscribers.
use super::*;
use engine_core::{
    deferred_commands::EntityLifetime,
    jobs::{
        JobAdmission, JobHandle, JobInputIdentity, JobOptions, JobOutcome, JobStatus, JobStep,
        RuntimeJob,
    },
};
use engine_features::{
    NAVIGATION_DESTINATION_FIELD_JOB, NavigationDestinationField, NavigationDestinationFieldInput,
    NavigationDestinationFieldJob, NavigationRouteRequest, ValidatedNavigationDestinationField,
    navigation_destination_field_descriptor,
};
use std::sync::{Mutex, OnceLock};

#[path = "navigation_shared_validation.rs"]
mod validation;
use validation::{certify, certify_input, validate_planning};
pub(super) use validation::{route_matches, validate};

pub const NAVIGATION_SHARED_PLANNING: &str = "engine.navigation_shared_planning3d@1";
pub const MAX_NAVIGATION_SHARED_FIELDS: usize = 8;
pub const MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK: usize = 4;
const MAX_COMPLETIONS: usize = 1;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    mesh_owner: EntityLifetime,
    base_hash: String,
    hash: String,
    request: NavigationRouteRequest,
    settings: NavigationAgent,
    obstacles: Vec<NavigationObstacleSample>,
}
impl Source {
    fn key(&self) -> Result<String, String> {
        engine_core::canonical_hash(&(&self.mesh_owner, &self.base_hash, &self.hash, &self.request))
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    source: Source,
    input: NavigationDestinationFieldInput,
    handle: Option<JobHandle<NavigationDestinationFieldJob>>,
    output: Option<NavigationDestinationField>,
    #[serde(skip)]
    input_identity: Arc<Mutex<Option<JobInputIdentity>>>,
    #[serde(skip)]
    certificate: Arc<OnceLock<Arc<ValidatedNavigationDestinationField>>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    field: String,
    owner: EntityLifetime,
    revision: u64,
    settings: NavigationAgent,
    controller: CharacterController,
    request: NavigationRouteRequest,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteBinding {
    source: Source,
    owner: EntityLifetime,
    #[serde(skip)]
    route: Arc<OnceLock<NavigationRoute>>,
}
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavigationSharedWork {
    pub admissions: usize,
    pub completions: usize,
    pub extractions: usize,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Planning {
    fields: BTreeMap<String, Field>,
    members: BTreeMap<String, Member>,
    routes: BTreeMap<String, RouteBinding>,
    cursor: Option<String>,
    completion_cursor: Option<String>,
    work: NavigationSharedWork,
    submissions: u64,
    completed: u64,
    operations: u64,
    extractions: u64,
    #[serde(skip)]
    restored_fields: Arc<Mutex<BTreeMap<String, Arc<ValidatedNavigationDestinationField>>>>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NavigationSharedObservation {
    pub running_fields: usize,
    pub completed_fields: usize,
    pub subscribers: usize,
    pub published_routes: usize,
    pub field_submissions: u64,
    pub completed_field_jobs: u64,
    pub field_operations: u64,
    pub extractions: u64,
    pub work: NavigationSharedWork,
}
pub fn inspect_navigation_shared(world: &EngineWorld) -> Option<NavigationSharedObservation> {
    let p = world.resource::<Planning>()?;
    Some(NavigationSharedObservation {
        running_fields: p.fields.values().filter(|f| f.handle.is_some()).count(),
        completed_fields: p.fields.values().filter(|f| f.output.is_some()).count(),
        subscribers: p.members.len(),
        published_routes: p.routes.len(),
        field_submissions: p.submissions,
        completed_field_jobs: p.completed,
        field_operations: p.operations,
        extractions: p.extractions,
        work: p.work.clone(),
    })
}
pub struct PhysicsNavigationSharedPlugin;
impl Plugin for PhysicsNavigationSharedPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let catalog = builder.catalog();
        if !catalog["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "navigation.follow"))
        {
            return Err(
                "Install PhysicsNavigationPlugin before PhysicsNavigationSharedPlugin".into(),
            );
        }
        if catalog["resources"]
            .get("engine.navigation_planning3d@1")
            .is_some()
        {
            return Err("Shared and budgeted Navigation3D planners are mutually exclusive".into());
        }
        let mut descriptor = navigation_destination_field_descriptor();
        descriptor["follower"] = json!({"max_fields":MAX_NAVIGATION_SHARED_FIELDS,
            "new_fields_per_tick":MAX_NAVIGATION_ADMISSIONS_PER_TICK,
            "field_completions_per_tick":MAX_COMPLETIONS,
            "extractions_per_tick":MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK,
            "owner":"mesh_incarnation","fairness":"saved_uuid_and_field_cursors"});
        builder.register_job::<NavigationDestinationFieldJob>(
            NAVIGATION_DESTINATION_FIELD_JOB,
            descriptor,
        )?;
        builder.register_resource(
            NAVIGATION_SHARED_PLANNING,
            Planning::default(),
            validate_planning,
        )?;
        Ok(())
    }
}
fn bump(counter: &mut u64, amount: u64) -> Result<(), String> {
    *counter = counter
        .checked_add(amount)
        .filter(|v| *v <= engine_core::MAX_TICK)
        .ok_or("Shared Navigation3D counter exhausted")?;
    Ok(())
}
fn normalized(request: &NavigationRouteRequest) -> NavigationRouteRequest {
    let mut r = request.clone();
    r.start = r.goal;
    r.max_visited = engine_features::MAX_NAVIGATION_VISITED;
    r
}

pub(super) fn enabled(world: &EngineWorld) -> bool {
    world.resource::<Planning>().is_some()
}
pub(super) fn order_by_id<T>(world: &EngineWorld, items: &mut [T], id_of: impl Fn(&T) -> &str) {
    if let Some(cursor) = world
        .resource::<Planning>()
        .and_then(|p| p.cursor.as_deref())
    {
        let next = items.partition_point(|item| id_of(item) <= cursor);
        items.rotate_left(next);
    }
}
fn source_live(world: &EngineWorld, s: &Source) -> bool {
    world.entity_lifetime(&s.mesh_owner.entity_id).as_ref() == Some(&s.mesh_owner)
        && world
            .resource::<NavigationCache>()
            .and_then(|c| c.meshes.get(&s.mesh_owner.entity_id))
            .is_some_and(|(m, p)| {
                world.get::<NavigationMesh>(&s.mesh_owner.entity_id) == Some(m)
                    && p.bake().source_hash == s.base_hash
            })
}

fn prune(world: &mut EngineWorld, evict: bool) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    let keys: Vec<_> = p
        .fields
        .iter()
        .filter(|(key, f)| {
            !source_live(world, &f.source)
                || !p.members.values().any(|m| &m.field == *key) && (f.handle.is_some() || evict)
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in keys {
        let f = world
            .resource_mut::<Planning>()
            .unwrap()
            .fields
            .remove(&key)
            .unwrap();
        if let Some(h) = f.handle {
            world.cancel_job(&h)?;
            world.take_job_receipt(&h)?;
        }
        world
            .resource_mut::<Planning>()
            .unwrap()
            .members
            .retain(|_, m| m.field != key);
    }
    Ok(())
}
pub(super) fn release(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(p) = world.resource_mut::<Planning>() {
        p.members.remove(id);
        p.routes.remove(id);
    }
    prune(world, false)
}
pub(super) fn synchronize(world: &mut EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    let members = p.members.clone();
    let routes = p.routes.clone();
    for (id, m) in members {
        if world.entity_lifetime(&id).as_ref() != Some(&m.owner)
            || world.get::<NavigationAgent>(&id) != Some(&m.settings)
            || world.get::<CharacterController>(&id) != Some(&m.controller)
            || world.get::<NavigationAgentState>(&id).is_none_or(|s| {
                s.request.revision != m.revision || s.status != NavigationStatus::Pending
            })
        {
            world
                .resource_mut::<Planning>()
                .unwrap()
                .members
                .remove(&id);
        }
    }
    for (id, r) in routes {
        let replaced = world
            .entity_lifetime(&r.source.mesh_owner.entity_id)
            .as_ref()
            != Some(&r.source.mesh_owner);
        if replaced
            || world.entity_lifetime(&id).as_ref() != Some(&r.owner)
            || world
                .get::<NavigationAgentState>(&id)
                .is_none_or(|s| s.route.is_none())
        {
            world.resource_mut::<Planning>().unwrap().routes.remove(&id);
            if replaced && let Some(s) = world.get_mut::<NavigationAgentState>(&id) {
                s.route = None;
                s.path = None;
                s.waypoint = 0;
                s.traversal = None;
                s.status = NavigationStatus::Pending;
                s.reason = "source_changed".into();
                s.replan_count = 0;
                world
                    .resource_mut::<NavigationCache>()
                    .unwrap()
                    .routes
                    .remove(&id);
            }
        }
    }
    prune(world, false)?;
    for id in world.query::<NavigationAgentState>() {
        let s = world.get::<NavigationAgentState>(&id).unwrap();
        if s.status == NavigationStatus::Pending
            && matches!(s.reason.as_str(), "planning" | "completion_budget")
            && !world
                .resource::<Planning>()
                .unwrap()
                .members
                .contains_key(&id)
        {
            let s = world.get_mut::<NavigationAgentState>(&id).unwrap();
            s.reason = "source_changed".into();
            s.replan_count = 0;
        }
    }
    Ok(())
}
pub(super) fn begin(world: &mut EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource_mut::<Planning>() else {
        return Ok(());
    };
    p.work = NavigationSharedWork::default();
    let mut keys: Vec<_> = p.fields.keys().cloned().collect();
    if let Some(cursor) = &p.completion_cursor {
        let next = keys.partition_point(|key| key <= cursor);
        keys.rotate_left(next);
    }
    for key in keys {
        let f = &world.resource::<Planning>().unwrap().fields[&key];
        let Some(h) = &f.handle else {
            continue;
        };
        if !world.is_entity_active(&f.source.mesh_owner.entity_id) {
            continue;
        }
        if !world.job_observation(h)?.is_some_and(|o| {
            matches!(
                o.status,
                JobStatus::Completed { .. } | JobStatus::Cancelled { .. }
            )
        }) {
            continue;
        }
        certify_input(world, f)?;
        let h = h.clone();
        let f = f.clone();
        let receipt = world
            .take_job_receipt(&h)?
            .ok_or("Shared field receipt missing")?;
        match receipt.outcome {
            JobOutcome::Completed { output } => {
                let operations = output.operations;
                let mut f = f;
                f.handle = None;
                f.output = Some(output);
                certify(world, &f)?;
                let p = world.resource_mut::<Planning>().unwrap();
                p.fields.insert(key.clone(), f);
                p.work.completions += 1;
                p.completion_cursor = Some(key);
                bump(&mut p.completed, 1)?;
                bump(&mut p.operations, operations)?;
                break;
            }
            JobOutcome::Cancelled { .. } => {
                let p = world.resource_mut::<Planning>().unwrap();
                p.fields.remove(&key);
                p.members.retain(|_, m| m.field != key);
            }
        }
    }
    Ok(())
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
    let owner = world
        .entity_lifetime(id)
        .ok_or("Shared follower owner missing")?;
    let controller = world
        .get::<CharacterController>(id)
        .ok_or("Shared follower controller missing")?
        .clone();
    let source = Source {
        mesh_owner: world
            .entity_lifetime(&agent.mesh)
            .ok_or("Shared field mesh owner missing")?,
        base_hash: world.resource::<NavigationCache>().unwrap().meshes[&agent.mesh]
            .1
            .bake()
            .source_hash
            .clone(),
        hash: prepared.bake().source_hash.clone(),
        request: normalized(&request),
        settings: agent.clone(),
        obstacles: world.resource::<NavigationCache>().unwrap().carved[id]
            .obstacles
            .clone(),
    };
    let key = source.key()?;
    let member = Member {
        field: key.clone(),
        owner: owner.clone(),
        revision: state.request.revision,
        settings: agent.clone(),
        controller,
        request: request.clone(),
    };
    let previous = world.resource::<Planning>().unwrap().members.get(id);
    let changed = previous != Some(&member);
    let had_previous = previous.is_some();
    if changed {
        world.resource_mut::<Planning>().unwrap().members.remove(id);
        if had_previous {
            state.replan_count = 0;
        }
    }
    world.resource_mut::<Planning>().unwrap().routes.remove(id);
    state.route = None;
    state.path = None;
    state.waypoint = 0;
    state.traversal = None;
    state.blocked_ticks = 0;
    state.status = NavigationStatus::Pending;
    state.planned_tick = tick;
    state.reason = "planning".into();
    if !world
        .resource::<Planning>()
        .unwrap()
        .fields
        .contains_key(&key)
    {
        if *admissions == 0 {
            state.reason = "admission_budget".into();
            return Ok(());
        }
        *admissions -= 1;
        let p = world.resource_mut::<Planning>().unwrap();
        p.work.admissions += 1;
        p.cursor = Some(id.into());
        prune(world, true)?;
        if world.resource::<Planning>().unwrap().fields.len() >= MAX_NAVIGATION_SHARED_FIELDS {
            state.reason = "queue_capacity".into();
            *admissions = 0;
            return Ok(());
        }
        let (input, progress) = prepared
            .capture_destination_field(&request)
            .map_err(|e| e.to_string())?;
        let handle = match world.try_submit_job::<NavigationDestinationFieldJob>(
            &source.mesh_owner,
            input.clone(),
            progress,
            JobOptions {
                input_revision: 0,
                expires_tick: None,
            },
        )? {
            JobAdmission::Submitted(h) => h,
            JobAdmission::AtCapacity => {
                state.reason = "queue_capacity".into();
                *admissions = 0;
                return Ok(());
            }
        };
        let identity = world
            .job_input_identity(&handle)?
            .ok_or("New field input missing")?;
        let f = Field {
            source,
            input,
            handle: Some(handle),
            output: None,
            input_identity: Arc::new(Mutex::new(Some(identity))),
            certificate: Arc::default(),
        };
        let p = world.resource_mut::<Planning>().unwrap();
        p.fields.insert(key.clone(), f);
        bump(&mut p.submissions, 1)?;
    }
    world
        .resource_mut::<Planning>()
        .unwrap()
        .members
        .insert(id.into(), member);
    let f = &world.resource::<Planning>().unwrap().fields[&key];
    if f.output.is_none() || !world.is_entity_active(&f.source.mesh_owner.entity_id) {
        return Ok(());
    }
    if world.resource::<Planning>().unwrap().work.extractions
        >= MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK
    {
        state.reason = "completion_budget".into();
        return Ok(());
    }
    let proof = certify(world, f)?;
    let route = proof.route(prepared, &request)?;
    let binding = RouteBinding {
        source: f.source.clone(),
        owner,
        route: Arc::new(OnceLock::new()),
    };
    let _ = binding.route.set(route.clone());
    let p = world.resource_mut::<Planning>().unwrap();
    p.members.remove(id);
    p.routes.insert(id.into(), binding);
    p.work.extractions += 1;
    p.cursor = Some(id.into());
    bump(&mut p.extractions, 1)?;
    runtime::accept_route(state, route, tick);
    Ok(())
}
