//! Opt-in destination fields shared by compatible physical XY followers.
use super::*;
use engine_core::deferred_commands::EntityLifetime;
use engine_core::jobs::{
    JobAdmission, JobHandle, JobInputIdentity, JobOptions, JobOutcome, JobStep, RuntimeJob,
};
use engine_features::{
    NAVIGATION_DESTINATION_FIELD_JOB2D, NavigationDestinationField2d,
    NavigationDestinationFieldJob2d, NavigationDestinationFieldJobInput2d, PreparedNavigation2d,
    ValidatedNavigationDestinationField2d, navigation_destination_field_job2d_descriptor,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

pub const NAVIGATION_SHARED_PLANNING2D: &str = "engine.navigation_shared_planning2d@1";
pub const MAX_NAVIGATION_SHARED_FIELDS2D: usize = 8;
pub const MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK2D: usize = 4;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    grid_owner: EntityLifetime,
    input: NavigationDestinationFieldJobInput2d,
    handle: Option<JobHandle<NavigationDestinationFieldJob2d>>,
    completed: Option<NavigationDestinationField2d>,
    // Private immutable input/output bindings share certificates across candidate
    // clones. Decoding always starts empty; no certificate is trusted from a save.
    #[serde(skip)]
    input_certificate: Arc<Mutex<Option<JobInputIdentity>>>,
    #[serde(skip)]
    certificate: Arc<OnceLock<Arc<ValidatedNavigationDestinationField2d>>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    field: String,
    owner: EntityLifetime,
    revision: u64,
    settings: NavigationAgent2d,
    profile: NavigationProfile2d,
    controller: TopDownController2d,
    start: [f32; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteSource {
    grid_owner: EntityLifetime,
    source_hash: String,
    preparation_hash: String,
    goal: [f32; 2],
    profile: NavigationProfile2d,
    excluded_cells: BTreeSet<GridCell>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteBinding {
    source: RouteSource,
    owner: EntityLifetime,
    #[serde(skip)]
    certificate: Arc<OnceLock<Arc<ValidatedNavigationDestinationField2d>>>,
    #[serde(skip)]
    validated_route: Arc<OnceLock<NavigationRouteResult2d>>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Planning {
    fields: BTreeMap<String, Field>,
    members: BTreeMap<String, Member>,
    routes: BTreeMap<String, RouteBinding>,
    cursor: Option<String>,
    field_submissions: u64,
    completed_field_jobs: u64,
    field_work_units: u64,
    extractions: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigationSharedObservation2d {
    pub running_fields: usize,
    pub completed_fields: usize,
    pub subscribers: usize,
    pub published_routes: usize,
    pub field_submissions: u64,
    pub completed_field_jobs: u64,
    pub field_work_units: u64,
    pub extractions: u64,
}
pub fn inspect_navigation_shared2d(world: &EngineWorld) -> Option<NavigationSharedObservation2d> {
    let p = world.resource::<Planning>()?;
    Some(NavigationSharedObservation2d {
        running_fields: p.fields.values().filter(|f| f.handle.is_some()).count(),
        completed_fields: p.fields.values().filter(|f| f.completed.is_some()).count(),
        subscribers: p.members.len(),
        published_routes: p.routes.len(),
        field_submissions: p.field_submissions,
        completed_field_jobs: p.completed_field_jobs,
        field_work_units: p.field_work_units,
        extractions: p.extractions,
    })
}
/// Install after the ordinary bridge and RuntimeJobsPlugin. Mutually exclusive
/// with the per-follower budgeted planner; default planning remains synchronous.
pub struct PhysicsNavigationShared2dPlugin;
impl Plugin for PhysicsNavigationShared2dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "navigation2d.follow"))
        {
            return Err(
                "Install PhysicsNavigation2dPlugin before PhysicsNavigationShared2dPlugin".into(),
            );
        }
        if builder.catalog()["resources"]
            .get("engine.navigation_planning2d@1")
            .is_some()
        {
            return Err("Shared and budgeted Navigation2D planners are mutually exclusive".into());
        }
        let mut descriptor = navigation_destination_field_job2d_descriptor();
        descriptor["physical_bridge"] = json!({"max_fields": MAX_NAVIGATION_SHARED_FIELDS2D,
            "max_new_fields_per_tick": MAX_NAVIGATION_ADMISSIONS_PER_TICK2D,
            "max_extractions_per_tick": MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK2D,
            "owner": "grid_incarnation", "fairness": "saved_follower_uuid_cursor",
            "route_contract": "reverse_field_row_major_successor"});
        builder.register_job::<NavigationDestinationFieldJob2d>(
            NAVIGATION_DESTINATION_FIELD_JOB2D,
            descriptor,
        )?;
        builder.register_resource(NAVIGATION_SHARED_PLANNING2D, Planning::default(), validate)?;
        Ok(())
    }
}
fn validate(p: &Planning) -> Result<(), String> {
    if p.fields.len() > MAX_NAVIGATION_SHARED_FIELDS2D
        || p.members.len() > MAX_NAVIGATION_AGENTS2D
        || p.routes.len() > MAX_NAVIGATION_AGENTS2D
        || p.cursor
            .as_ref()
            .is_some_and(|id| !validation::canonical_id(id))
        || [
            p.field_submissions,
            p.completed_field_jobs,
            p.field_work_units,
            p.extractions,
        ]
        .into_iter()
        .any(|n| n > engine_core::MAX_TICK)
    {
        return Err("Shared Navigation2D capacity or historical cursor is invalid".into());
    }
    for (key, field) in &p.fields {
        if key != &field_key(field)? || field.handle.is_some() == field.completed.is_some() {
            return Err("Shared Navigation2D field identity or lifecycle is invalid".into());
        }
    }
    for (id, m) in &p.members {
        if !validation::canonical_id(id)
            || m.owner.entity_id != *id
            || !p.fields.contains_key(&m.field)
            || p.routes.contains_key(id)
            || m.revision > engine_core::MAX_TICK
        {
            return Err("Shared Navigation2D subscriber identity is invalid".into());
        }
        validation::agent(&m.settings)?;
        engine_features::validate_navigation_profile2d(&m.profile)?;
        crate::top_down::validate_controller(&m.controller)?;
    }
    for (id, r) in &p.routes {
        if !validation::canonical_id(id) || r.owner.entity_id != *id {
            return Err("Shared Navigation2D route binding is invalid".into());
        }
    }
    Ok(())
}
fn bump(counter: &mut u64, amount: u64) -> Result<(), String> {
    *counter = counter
        .checked_add(amount)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Shared Navigation2D observation counter exhausted")?;
    Ok(())
}
fn field_key(f: &Field) -> Result<String, String> {
    engine_core::canonical_hash(&(
        &f.grid_owner,
        f.input.source_hash(),
        f.input.preparation_hash(),
        f.input.goal(),
    ))
}
pub(super) fn enabled(world: &EngineWorld) -> bool {
    world.resource::<Planning>().is_some()
}
pub(super) fn admission_cursor(world: &EngineWorld) -> Option<&str> {
    world
        .resource::<Planning>()
        .and_then(|p| p.cursor.as_deref())
}
pub(super) fn owner_replaced(world: &EngineWorld, id: &str) -> bool {
    world
        .resource::<Planning>()
        .and_then(|p| {
            p.members
                .get(id)
                .map(|m| &m.owner)
                .or_else(|| p.routes.get(id).map(|r| &r.owner))
        })
        .is_some_and(|o| world.entity_lifetime(id).as_ref() != Some(o))
}
pub(super) fn release(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(p) = world.resource_mut::<Planning>() {
        p.routes.remove(id);
    }
    cancel(world, id)
}
pub(super) fn cancel(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(p) = world.resource_mut::<Planning>() {
        p.members.remove(id);
    }
    prune(world, false)
}
fn matching(world: &EngineWorld, id: &str, m: &Member) -> Result<bool, String> {
    let Some(a) = world.get::<NavigationAgent2d>(id) else {
        return Ok(false);
    };
    let Some(s) = world.get::<NavigationAgentState2d>(id) else {
        return Ok(false);
    };
    if world.entity_lifetime(id).as_ref() != Some(&m.owner)
        || !a.enabled
        || a.destination.is_none()
        || *a != m.settings
        || s.request.revision != m.revision
        || s.status != NavigationStatus2d::Pending
        || s.reason != NavigationReason2d::Planning
    {
        return Ok(false);
    }
    let (start, profile, controller) = runtime::geometry(world, id, a)?;
    let prepared = cache::observed_preparation(world, a, profile)?;
    let Some(f) = world
        .resource::<Planning>()
        .and_then(|p| p.fields.get(&m.field))
    else {
        return Ok(false);
    };
    Ok(start == m.start
        && profile == m.profile
        && controller == m.controller
        && a.grid == f.grid_owner.entity_id
        && valid_source(world, f)?
        && prepared.source_hash() == f.input.source_hash()
        && prepared.preparation_hash() == f.input.preparation_hash()
        && a.destination == Some(f.input.goal()))
}
fn prepared(world: &EngineWorld, f: &Field) -> Result<Arc<PreparedNavigation2d>, String> {
    cache::observed_preparation(
        world,
        &NavigationAgent2d {
            grid: f.grid_owner.entity_id.clone(),
            excluded_cells: f.input.excluded_cells().clone(),
            ..Default::default()
        },
        *f.input.profile(),
    )
}
fn valid_source(world: &EngineWorld, f: &Field) -> Result<bool, String> {
    if world.entity_lifetime(&f.grid_owner.entity_id).as_ref() != Some(&f.grid_owner)
        || world
            .get::<engine_features::GridMap>(&f.grid_owner.entity_id)
            .is_none()
        || world
            .get::<engine_features::NavigationGrid2d>(&f.grid_owner.entity_id)
            .is_none()
    {
        return Ok(false);
    }
    let p = prepared(world, f)?;
    Ok(p.source_hash() == f.input.source_hash()
        && p.preparation_hash() == f.input.preparation_hash())
}
fn certify<'a>(
    world: &EngineWorld,
    f: &'a Field,
) -> Result<&'a ValidatedNavigationDestinationField2d, String> {
    if f.certificate.get().is_none() {
        let p = prepared(world, f)?;
        let proof = p.certify_destination_field(
            &f.input,
            f.completed.as_ref().ok_or("Shared field is unfinished")?,
        )?;
        let _ = f.certificate.set(Arc::new(proof));
    }
    Ok(f.certificate.get().unwrap())
}
fn certify_input(world: &EngineWorld, f: &Field) -> Result<(), String> {
    let Some(h) = &f.handle else {
        certify(world, f)?;
        return Ok(());
    };
    let identity = world
        .job_input_identity(h)?
        .ok_or("Shared Navigation2D job input missing")?;
    let mut cached = f
        .input_certificate
        .lock()
        .map_err(|_| "Shared input certificate lock poisoned")?;
    if cached.as_ref() != Some(&identity) {
        let observation = world
            .job_observation(h)?
            .ok_or("Shared Navigation2D job missing")?;
        if observation.owner != f.grid_owner
            || h.input_revision() != 0
            || observation.input_revision != 0
            || world.job_input(h)?.as_ref() != Some(&f.input)
            || !f
                .input
                .matches_prepared(prepared(world, f)?.as_ref(), f.input.goal())
        {
            return Err(
                "Shared Navigation2D captured field differs from its source/job binding".into(),
            );
        }
        *cached = Some(identity);
    }
    Ok(())
}
fn prune(world: &mut EngineWorld, evict_idle: bool) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    let mut remove = Vec::new();
    for (key, f) in &p.fields {
        let used = p.members.values().any(|m| m.field == *key);
        if !valid_source(world, f)? || (!used && (f.handle.is_some() || evict_idle)) {
            remove.push(key.clone());
        }
    }
    for key in remove {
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
        let p = world.resource_mut::<Planning>().unwrap();
        p.members.retain(|_, m| m.field != key);
    }
    Ok(())
}
/// Reconciliation only discards invalidated bindings. It never performs search,
/// takes a successful receipt, advances fairness or extracts a route.
pub(super) fn synchronize(world: &mut EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    let members = if p.members.is_empty() {
        BTreeMap::new()
    } else {
        p.members.clone()
    };
    let routes = if p.routes.is_empty() {
        BTreeMap::new()
    } else {
        p.routes.clone()
    };
    for (id, m) in members {
        if !matching(world, &id, &m)? {
            world
                .resource_mut::<Planning>()
                .unwrap()
                .members
                .remove(&id);
        }
    }
    for (id, binding) in routes {
        let grid_replaced = world
            .entity_lifetime(&binding.source.grid_owner.entity_id)
            .as_ref()
            != Some(&binding.source.grid_owner);
        if world.entity_lifetime(&id).as_ref() != Some(&binding.owner)
            || grid_replaced
            || world
                .get::<NavigationAgentState2d>(&id)
                .is_none_or(|s| s.route.is_none())
        {
            world.resource_mut::<Planning>().unwrap().routes.remove(&id);
            if grid_replaced
                && let Some(mut state) = world.get::<NavigationAgentState2d>(&id).cloned()
            {
                state.route = None;
                state.waypoint = 0;
                state.status = NavigationStatus2d::Idle;
                state.reason = NavigationReason2d::SourceChanged;
                world.insert(&id, state)?;
                crate::set_top_down_velocity(world, &id, [0.; 2])?;
            }
        }
    }
    prune(world, false)?;
    let orphaned: Vec<String> = {
        let members = &world.resource::<Planning>().unwrap().members;
        world
            .iter::<NavigationAgentState2d>()
            .filter(|&(id, s)| {
                s.status == NavigationStatus2d::Pending
                    && s.reason == NavigationReason2d::Planning
                    && !members.contains_key(id)
            })
            .map(|(id, _)| id.to_owned())
            .collect()
    };
    for id in orphaned {
        let mut s = world.get::<NavigationAgentState2d>(&id).unwrap().clone();
        s.status = NavigationStatus2d::Idle;
        s.reason = NavigationReason2d::SourceChanged;
        s.planned_tick = None;
        world.insert(&id, s)?;
    }
    for f in world.resource::<Planning>().unwrap().fields.values() {
        certify_input(world, f)?;
    }
    Ok(())
}
/// Observe and acknowledge each completed field once before distributing bounded
/// per-follower routes. The job belongs to the grid, never its first subscriber.
pub(super) fn publish(world: &mut EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    if p.fields.values().all(|f| f.handle.is_none()) {
        return Ok(());
    }
    let keys: Vec<_> = p.fields.keys().cloned().collect();
    for key in keys {
        let Some(h) = world.resource::<Planning>().unwrap().fields[&key]
            .handle
            .clone()
        else {
            continue;
        };
        let Some(receipt) = world.take_job_receipt(&h)? else {
            continue;
        };
        let f = world.resource::<Planning>().unwrap().fields[&key].clone();
        if receipt.owner != f.grid_owner || receipt.input_revision != 0 {
            return Err("Shared field receipt identity differs".into());
        }
        match receipt.outcome {
            JobOutcome::Completed { output } => {
                // The field has no reconstruction phase: each work unit settles
                // at most WORK cells, and its last unit finishes the frontier.
                let work = u64::from(output.settled_cells())
                    .div_ceil(engine_features::NAVIGATION_DESTINATION_FIELD_JOB_WORK2D as u64)
                    .max(1);
                let mut completed = f;
                completed.handle = None;
                completed.completed = Some(output);
                completed.certificate = Arc::default();
                certify(world, &completed)?;
                let p = world.resource_mut::<Planning>().unwrap();
                p.fields.insert(key, completed);
                bump(&mut p.completed_field_jobs, 1)?;
                bump(&mut p.field_work_units, work)?;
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
pub(super) fn submit(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState2d,
    agent: &NavigationAgent2d,
    prepared: &PreparedNavigation2d,
    start: [f32; 2],
    admissions: &mut usize,
) -> Result<(), String> {
    state.route = None;
    state.waypoint = 0;
    state.status = NavigationStatus2d::Pending;
    world.resource_mut::<Planning>().unwrap().routes.remove(id);
    let grid_owner = world
        .entity_lifetime(&agent.grid)
        .ok_or("Shared Navigation2D grid owner missing")?;
    let goal = agent
        .destination
        .ok_or("Shared Navigation2D requires destination")?;
    let key = engine_core::canonical_hash(&(
        &grid_owner,
        prepared.source_hash(),
        prepared.preparation_hash(),
        goal,
    ))?;
    if !world
        .resource::<Planning>()
        .unwrap()
        .fields
        .contains_key(&key)
    {
        if *admissions == 0 {
            state.reason = NavigationReason2d::AdmissionBudget;
            return Ok(());
        }
        *admissions -= 1;
        world.resource_mut::<Planning>().unwrap().cursor = Some(id.into());
        prune(world, true)?;
        if world.resource::<Planning>().unwrap().fields.len() >= MAX_NAVIGATION_SHARED_FIELDS2D {
            state.reason = NavigationReason2d::QueueCapacity;
            *admissions = 0;
            return Ok(());
        }
        let (input, progress) = prepared.capture_destination_field_job(goal)?;
        let admission = world.try_submit_job::<NavigationDestinationFieldJob2d>(
            &grid_owner,
            input.clone(),
            progress,
            JobOptions {
                input_revision: 0,
                expires_tick: None,
            },
        )?;
        let handle = match admission {
            JobAdmission::Submitted(h) => h,
            JobAdmission::AtCapacity => {
                state.reason = NavigationReason2d::QueueCapacity;
                *admissions = 0;
                return Ok(());
            }
        };
        let identity = world
            .job_input_identity(&handle)?
            .ok_or("New shared field input missing")?;
        let p = world.resource_mut::<Planning>().unwrap();
        bump(&mut p.field_submissions, 1)?;
        p.fields.insert(
            key.clone(),
            Field {
                grid_owner,
                input,
                handle: Some(handle),
                completed: None,
                input_certificate: Arc::new(Mutex::new(Some(identity))),
                certificate: Arc::default(),
            },
        );
    }
    let (_, profile, controller) = runtime::geometry(world, id, agent)?;
    let owner = world
        .entity_lifetime(id)
        .ok_or("Shared Navigation2D follower owner missing")?;
    world.resource_mut::<Planning>().unwrap().members.insert(
        id.into(),
        Member {
            field: key,
            owner,
            revision: state.request.revision,
            settings: agent.clone(),
            profile,
            controller,
            start,
        },
    );
    state.reason = NavigationReason2d::Planning;
    Ok(())
}
pub(super) fn poll(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState2d,
    extractions: &mut usize,
) -> Result<bool, String> {
    let Some(m) = world
        .resource::<Planning>()
        .and_then(|p| p.members.get(id))
        .cloned()
    else {
        return Ok(false);
    };
    if !matching(world, id, &m)? {
        return Err("Shared Navigation2D member changed after synchronization".into());
    }
    let f = &world.resource::<Planning>().unwrap().fields[&m.field];
    if f.completed.is_none() || *extractions == 0 {
        return Ok(true);
    }
    let prepared = cache::observed_preparation(world, &m.settings, m.profile)?;
    let result = certify(world, f)?.route(&prepared, m.start, m.settings.max_cost)?;
    let source = route_source(f);
    let certificate = Arc::clone(&f.certificate);
    let validated_route = Arc::new(OnceLock::from(result.clone()));
    *extractions -= 1;
    runtime::accept_route(state, result);
    let p = world.resource_mut::<Planning>().unwrap();
    p.members.remove(id);
    p.cursor = Some(id.into());
    bump(&mut p.extractions, 1)?;
    p.routes.insert(
        id.into(),
        RouteBinding {
            source,
            owner: m.owner,
            certificate,
            validated_route,
        },
    );
    Ok(true)
}
fn route_source(f: &Field) -> RouteSource {
    RouteSource {
        grid_owner: f.grid_owner.clone(),
        source_hash: f.input.source_hash().into(),
        preparation_hash: f.input.preparation_hash().into(),
        goal: f.input.goal(),
        profile: *f.input.profile(),
        excluded_cells: f.input.excluded_cells().clone(),
    }
}
fn route_preparation(
    world: &EngineWorld,
    source: &RouteSource,
) -> Result<Arc<PreparedNavigation2d>, String> {
    if world.entity_lifetime(&source.grid_owner.entity_id).as_ref() != Some(&source.grid_owner) {
        return Err("Shared route grid incarnation differs".into());
    }
    let prepared = cache::observed_preparation(
        world,
        &NavigationAgent2d {
            grid: source.grid_owner.entity_id.clone(),
            excluded_cells: source.excluded_cells.clone(),
            ..Default::default()
        },
        source.profile,
    )?;
    if prepared.source_hash() != source.source_hash
        || prepared.preparation_hash() != source.preparation_hash
    {
        return Err("Shared route source/preparation differs".into());
    }
    Ok(prepared)
}
/// Only already-served routes may rebuild a transient optimality certificate.
/// Unserved fields always resume their exact saved job/ready output instead.
fn restore_route_certificate(world: &EngineWorld, binding: &RouteBinding) -> Result<(), String> {
    if binding.certificate.get().is_some() {
        return Ok(());
    }
    let prepared = route_preparation(world, &binding.source)?;
    let (input, mut progress) = prepared.capture_destination_field_job(binding.source.goal)?;
    let mut completed = None;
    let max_units = engine_features::MAX_NAVIGATION_CELLS2D
        .div_ceil(engine_features::NAVIGATION_DESTINATION_FIELD_JOB_WORK2D)
        + 1;
    for _ in 0..max_units {
        match NavigationDestinationFieldJob2d::step(&input, &progress)? {
            JobStep::Continue(next) => progress = next,
            JobStep::Complete { output, .. } => {
                completed = Some(output);
                break;
            }
        }
    }
    let output =
        completed.ok_or("Shared route certificate rebuild exceeded its finite work bound")?;
    let proof = prepared.certify_destination_field(&input, &output)?;
    let _ = binding.certificate.set(Arc::new(proof));
    Ok(())
}
pub(super) fn validate_route(
    world: &EngineWorld,
    id: &str,
    route: &NavigationRouteResult2d,
) -> Result<Option<bool>, String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(None);
    };
    let Some(binding) = p.routes.get(id) else {
        return Ok(None);
    };
    if world.entity_lifetime(id).as_ref() != Some(&binding.owner) {
        return Err("Shared route follower incarnation differs".into());
    }
    let prepared = route_preparation(world, &binding.source)?;
    restore_route_certificate(world, binding)?;
    if binding.validated_route.get().is_none() {
        let expected = binding.certificate.get().unwrap().route(
            &prepared,
            route.query.start,
            route.query.max_cost,
        )?;
        let _ = binding.validated_route.set(expected);
    }
    Ok(Some(binding.validated_route.get() == Some(route)))
}
pub(super) fn restored(world: &EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    validate(p)?;
    for f in p.fields.values() {
        if !valid_source(world, f)? {
            return Err("Shared field grid source/incarnation changed".into());
        }
        certify_input(world, f)?;
    }
    for (id, m) in &p.members {
        if !matching(world, id, m)? {
            return Err("Shared field subscriber policy/start/incarnation changed".into());
        }
    }
    if p.routes.values().any(|b| b.certificate.get().is_none()) {
        let mut certificates =
            BTreeMap::<String, Arc<ValidatedNavigationDestinationField2d>>::new();
        // A retained ready/idle field already has its exact linear certificate.
        // Served routes borrow that proof; only evicted fields need rebuilding.
        for f in p.fields.values().filter(|f| f.completed.is_some()) {
            let key = engine_core::canonical_hash(&route_source(f))?;
            certificates.insert(key, Arc::clone(f.certificate.get().unwrap()));
        }
        for b in p.routes.values() {
            let key = engine_core::canonical_hash(&b.source)?;
            if b.certificate.get().is_none() {
                if let Some(proof) = certificates.get(&key) {
                    let _ = b.certificate.set(proof.clone());
                } else {
                    restore_route_certificate(world, b)?;
                }
            }
            certificates
                .entry(key)
                .or_insert_with(|| b.certificate.get().unwrap().clone());
        }
    }
    for (id, b) in &p.routes {
        let route = world
            .get::<NavigationAgentState2d>(id)
            .and_then(|s| s.route.as_ref())
            .ok_or("Shared route binding is orphaned")?;
        if world.entity_lifetime(id).as_ref() != Some(&b.owner)
            || validate_route(world, id, route)? != Some(true)
        {
            return Err("Shared route differs from its certified reverse field".into());
        }
    }
    if world.has_component_type::<NavigationAgentState2d>() {
        for (id, s) in world.iter::<NavigationAgentState2d>() {
            if s.status == NavigationStatus2d::Pending
                && s.reason == NavigationReason2d::Planning
                && !p.members.contains_key(id)
            {
                return Err("Shared Navigation2D pending subscriber has no field binding".into());
            }
        }
    }
    Ok(())
}
