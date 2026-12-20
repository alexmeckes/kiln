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
    cell::RefCell,
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

struct SharedSyncScratch {
    stale_members: Vec<String>,
    stale_routes: Vec<(String, bool)>,
    orphaned: Vec<String>,
    remove_fields: Vec<String>,
    publish_keys: Vec<String>,
}

impl SharedSyncScratch {
    fn new() -> Self {
        Self {
            stale_members: Vec::new(),
            stale_routes: Vec::new(),
            orphaned: Vec::new(),
            remove_fields: Vec::new(),
            publish_keys: Vec::new(),
        }
    }

    fn clear_and_cap(&mut self) {
        self.stale_members.clear();
        if self.stale_members.capacity() > MAX_NAVIGATION_AGENTS2D {
            self.stale_members.shrink_to(MAX_NAVIGATION_AGENTS2D);
        }
        self.stale_routes.clear();
        if self.stale_routes.capacity() > MAX_NAVIGATION_AGENTS2D {
            self.stale_routes.shrink_to(MAX_NAVIGATION_AGENTS2D);
        }
        self.orphaned.clear();
        if self.orphaned.capacity() > MAX_NAVIGATION_AGENTS2D {
            self.orphaned.shrink_to(MAX_NAVIGATION_AGENTS2D);
        }
        self.remove_fields.clear();
        if self.remove_fields.capacity() > MAX_NAVIGATION_SHARED_FIELDS2D {
            self.remove_fields.shrink_to(MAX_NAVIGATION_SHARED_FIELDS2D);
        }
        self.publish_keys.clear();
        if self.publish_keys.capacity() > MAX_NAVIGATION_SHARED_FIELDS2D {
            self.publish_keys.shrink_to(MAX_NAVIGATION_SHARED_FIELDS2D);
        }
    }
}

thread_local! {
    static SHARED_SYNC_SCRATCH: RefCell<SharedSyncScratch> =
        RefCell::new(SharedSyncScratch::new());
}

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
    #[serde(skip)]
    verified_key: Arc<OnceLock<String>>,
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
        let expected = if let Some(cached) = field.verified_key.get() {
            cached.as_str()
        } else {
            let computed = field_key(field)?;
            let _ = field.verified_key.set(computed);
            field.verified_key.get().unwrap().as_str()
        };
        if key != expected || field.handle.is_some() == field.completed.is_some() {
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
fn matching_with_memo<'a>(
    world: &'a EngineWorld,
    id: &str,
    state: &NavigationAgentState2d,
    m: &'a Member,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<bool, String> {
    let Some(a) = world.get::<NavigationAgent2d>(id) else {
        return Ok(false);
    };
    if world.entity_lifetime(id).as_ref() != Some(&m.owner)
        || !a.enabled
        || a.destination.is_none()
        || *a != m.settings
        || state.request.revision != m.revision
        || state.status != NavigationStatus2d::Pending
        || state.reason != NavigationReason2d::Planning
    {
        return Ok(false);
    }
    let (start, profile, controller) = runtime::geometry_ref(world, id, a)?;
    let prepared = memo.get(world, a, profile)?;
    let Some(f) = world
        .resource::<Planning>()
        .and_then(|p| p.fields.get(&m.field))
    else {
        return Ok(false);
    };
    if start != m.start
        || profile != m.profile
        || *controller != m.controller
        || a.grid != f.grid_owner.entity_id
        || prepared.source_hash() != f.input.source_hash()
        || prepared.preparation_hash() != f.input.preparation_hash()
        || a.destination != Some(f.input.goal())
    {
        return Ok(false);
    }
    if world.entity_lifetime(&f.grid_owner.entity_id).as_ref() != Some(&f.grid_owner) {
        return Ok(false);
    }
    if profile == *f.input.profile() && a.excluded_cells == *f.input.excluded_cells() {
        return Ok(true);
    }
    valid_source_with_memo(world, f, memo)
}
fn prepared_with_memo<'a>(
    world: &'a EngineWorld,
    f: &'a Field,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<Arc<PreparedNavigation2d>, String> {
    memo.get_parts(
        world,
        &f.grid_owner.entity_id,
        f.input.excluded_cells(),
        *f.input.profile(),
    )
}
fn prepared(world: &EngineWorld, f: &Field) -> Result<Arc<PreparedNavigation2d>, String> {
    cache::observed_preparation_parts(
        world,
        &f.grid_owner.entity_id,
        f.input.excluded_cells(),
        *f.input.profile(),
    )
}
fn valid_source_with_memo<'a>(
    world: &'a EngineWorld,
    f: &'a Field,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<bool, String> {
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
    let p = prepared_with_memo(world, f, memo)?;
    Ok(p.source_hash() == f.input.source_hash()
        && p.preparation_hash() == f.input.preparation_hash())
}
fn certify_with_memo<'a>(
    world: &'a EngineWorld,
    f: &'a Field,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<&'a ValidatedNavigationDestinationField2d, String> {
    if f.certificate.get().is_none() {
        let p = prepared_with_memo(world, f, memo)?;
        let proof = p.certify_destination_field(
            &f.input,
            f.completed.as_ref().ok_or("Shared field is unfinished")?,
        )?;
        let _ = f.certificate.set(Arc::new(proof));
    }
    Ok(f.certificate.get().unwrap())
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
fn certify_input_with_memo<'a>(
    world: &'a EngineWorld,
    f: &'a Field,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<(), String> {
    let Some(h) = &f.handle else {
        certify_with_memo(world, f, memo)?;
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
                .matches_prepared(prepared_with_memo(world, f, memo)?.as_ref(), f.input.goal())
        {
            return Err(
                "Shared Navigation2D captured field differs from its source/job binding".into(),
            );
        }
        *cached = Some(identity);
    }
    Ok(())
}
fn prune_into(
    world: &mut EngineWorld,
    evict_idle: bool,
    remove: &mut Vec<String>,
) -> Result<(), String> {
    remove.clear();
    {
        let Some(p) = world.resource::<Planning>() else {
            return Ok(());
        };
        let mut memo = cache::ObservedPreparationMemo::new();
        for (key, f) in &p.fields {
            let used = p.members.values().any(|m| m.field == *key);
            if !valid_source_with_memo(world, f, &mut memo)?
                || (!used && (f.handle.is_some() || evict_idle))
            {
                remove.push(key.clone());
            }
        }
    }
    for key in remove.drain(..) {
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
fn prune(world: &mut EngineWorld, evict_idle: bool) -> Result<(), String> {
    let mut remove = Vec::new();
    prune_into(world, evict_idle, &mut remove)
}
/// Reconciliation only discards invalidated bindings. It never performs search,
/// takes a successful receipt, advances fairness or extracts a route.
pub(super) fn synchronize(world: &mut EngineWorld) -> Result<(), String> {
    if world.resource::<Planning>().is_none() {
        return Ok(());
    }
    let mut scratch = SHARED_SYNC_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, SharedSyncScratch::new()))
            .unwrap_or_else(|_| SharedSyncScratch::new())
    });
    let result = synchronize_with_scratch(world, &mut scratch);
    scratch.clear_and_cap();
    SHARED_SYNC_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

fn synchronize_with_scratch(
    world: &mut EngineWorld,
    scratch: &mut SharedSyncScratch,
) -> Result<(), String> {
    scratch.stale_members.clear();
    scratch.stale_routes.clear();
    scratch.orphaned.clear();
    {
        let p = world.resource::<Planning>().unwrap();
        if !p.members.is_empty() {
            let mut memo = cache::ObservedPreparationMemo::new();
            for (id, m) in &p.members {
                let matched = match world.get::<NavigationAgentState2d>(id) {
                    Some(state) => matching_with_memo(world, id, state, m, &mut memo)?,
                    None => false,
                };
                if !matched {
                    scratch.stale_members.push(id.clone());
                }
            }
        }
        for (id, binding) in &p.routes {
            let grid_replaced = world
                .entity_lifetime(&binding.source.grid_owner.entity_id)
                .as_ref()
                != Some(&binding.source.grid_owner);
            if world.entity_lifetime(id).as_ref() != Some(&binding.owner)
                || grid_replaced
                || world
                    .get::<NavigationAgentState2d>(id)
                    .is_none_or(|s| s.route.is_none())
            {
                scratch.stale_routes.push((id.clone(), grid_replaced));
            }
        }
    }
    if !scratch.stale_members.is_empty() {
        let p = world.resource_mut::<Planning>().unwrap();
        for id in scratch.stale_members.drain(..) {
            p.members.remove(&id);
        }
    }
    for (id, grid_replaced) in scratch.stale_routes.drain(..) {
        world.resource_mut::<Planning>().unwrap().routes.remove(&id);
        if grid_replaced && let Some(mut state) = world.get::<NavigationAgentState2d>(&id).cloned()
        {
            state.route = None;
            state.waypoint = 0;
            state.status = NavigationStatus2d::Idle;
            state.reason = NavigationReason2d::SourceChanged;
            world.insert(&id, state)?;
            crate::set_top_down_velocity(world, &id, [0.; 2])?;
        }
    }
    prune_into(world, false, &mut scratch.remove_fields)?;
    if world.has_component_type::<NavigationAgentState2d>() {
        let members = &world.resource::<Planning>().unwrap().members;
        for (id, s) in world.iter::<NavigationAgentState2d>() {
            if s.status == NavigationStatus2d::Pending
                && s.reason == NavigationReason2d::Planning
                && !members.contains_key(id)
            {
                scratch.orphaned.push(id.to_owned());
            }
        }
    }
    for id in scratch.orphaned.drain(..) {
        let mut s = world.get::<NavigationAgentState2d>(&id).unwrap().clone();
        s.status = NavigationStatus2d::Idle;
        s.reason = NavigationReason2d::SourceChanged;
        s.planned_tick = None;
        world.insert(&id, s)?;
    }
    let p = world.resource::<Planning>().unwrap();
    if !p.fields.is_empty() {
        let mut memo = cache::ObservedPreparationMemo::new();
        for f in p.fields.values() {
            certify_input_with_memo(world, f, &mut memo)?;
        }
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
    let mut scratch = SHARED_SYNC_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, SharedSyncScratch::new()))
            .unwrap_or_else(|_| SharedSyncScratch::new())
    });
    let result = (|| -> Result<(), String> {
        scratch.publish_keys.clear();
        for (k, f) in &world.resource::<Planning>().unwrap().fields {
            if f.handle.is_some() {
                scratch.publish_keys.push(k.clone());
            }
        }
        for key in scratch.publish_keys.drain(..) {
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
    })();
    scratch.clear_and_cap();
    SHARED_SYNC_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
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
                verified_key: Arc::new(OnceLock::from(key.clone())),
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
    let extraction_ready = {
        let Some(p) = world.resource::<Planning>() else {
            return Ok(false);
        };
        let Some(m) = p.members.get(id) else {
            return Ok(false);
        };
        let mut memo = cache::ObservedPreparationMemo::new();
        if !matching_with_memo(world, id, state, m, &mut memo)? {
            return Err("Shared Navigation2D member changed after synchronization".into());
        }
        let f = &p.fields[&m.field];
        if f.completed.is_none() || *extractions == 0 {
            return Ok(true);
        }
        let prepared = memo.get(world, &m.settings, m.profile)?;
        let result = certify_with_memo(world, f, &mut memo)?.route(
            &prepared,
            m.start,
            m.settings.max_cost,
        )?;
        let source = route_source(f);
        let certificate = Arc::clone(&f.certificate);
        let owner = m.owner.clone();
        (result, source, certificate, owner)
    };
    let (result, source, certificate, owner) = extraction_ready;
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
            owner,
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
fn route_preparation_with_memo<'a>(
    world: &'a EngineWorld,
    source: &'a RouteSource,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<Arc<PreparedNavigation2d>, String> {
    if world.entity_lifetime(&source.grid_owner.entity_id).as_ref() != Some(&source.grid_owner) {
        return Err("Shared route grid incarnation differs".into());
    }
    let prepared = memo.get_parts(
        world,
        &source.grid_owner.entity_id,
        &source.excluded_cells,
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
fn restore_route_certificate_with_memo<'a>(
    world: &'a EngineWorld,
    binding: &'a RouteBinding,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<(), String> {
    if binding.certificate.get().is_some() {
        return Ok(());
    }
    let prepared = route_preparation_with_memo(world, &binding.source, memo)?;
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
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct RouteSourceKey<'a> {
    grid_owner_id: &'a str,
    grid_owner_generation: u64,
    source_hash: &'a str,
    preparation_hash: &'a str,
    goal_bits: [u32; 2],
    radius_bits: u32,
    skin_bits: u32,
    excluded_cells: &'a BTreeSet<GridCell>,
}
#[inline]
fn norm_f32_bits(value: f32) -> u32 {
    if value == 0. { 0 } else { value.to_bits() }
}
fn field_route_source_key(f: &Field) -> RouteSourceKey<'_> {
    let goal = f.input.goal();
    let profile = f.input.profile();
    RouteSourceKey {
        grid_owner_id: f.grid_owner.entity_id.as_str(),
        grid_owner_generation: f.grid_owner.generation,
        source_hash: f.input.source_hash(),
        preparation_hash: f.input.preparation_hash(),
        goal_bits: [norm_f32_bits(goal[0]), norm_f32_bits(goal[1])],
        radius_bits: norm_f32_bits(profile.radius),
        skin_bits: norm_f32_bits(profile.skin_width),
        excluded_cells: f.input.excluded_cells(),
    }
}
fn binding_route_source_key(source: &RouteSource) -> RouteSourceKey<'_> {
    RouteSourceKey {
        grid_owner_id: source.grid_owner.entity_id.as_str(),
        grid_owner_generation: source.grid_owner.generation,
        source_hash: source.source_hash.as_str(),
        preparation_hash: source.preparation_hash.as_str(),
        goal_bits: [norm_f32_bits(source.goal[0]), norm_f32_bits(source.goal[1])],
        radius_bits: norm_f32_bits(source.profile.radius),
        skin_bits: norm_f32_bits(source.profile.skin_width),
        excluded_cells: &source.excluded_cells,
    }
}
pub(super) fn validate_route_with_memo<'a>(
    world: &'a EngineWorld,
    id: &str,
    route: &NavigationRouteResult2d,
    memo: &mut cache::ObservedPreparationMemo<'a>,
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
    let prepared = route_preparation_with_memo(world, &binding.source, memo)?;
    restore_route_certificate_with_memo(world, binding, memo)?;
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
pub(super) fn restored_with_memo<'a>(
    world: &'a EngineWorld,
    memo: &mut cache::ObservedPreparationMemo<'a>,
) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    validate(p)?;
    for f in p.fields.values() {
        if !valid_source_with_memo(world, f, memo)? {
            return Err("Shared field grid source/incarnation changed".into());
        }
        certify_input_with_memo(world, f, memo)?;
    }
    for (id, m) in &p.members {
        let Some(state) = world.get::<NavigationAgentState2d>(id) else {
            return Err("Shared field subscriber policy/start/incarnation changed".into());
        };
        if !matching_with_memo(world, id, state, m, memo)? {
            return Err("Shared field subscriber policy/start/incarnation changed".into());
        }
    }
    if p.routes.values().any(|b| b.certificate.get().is_none()) {
        let mut certificates =
            BTreeMap::<RouteSourceKey<'a>, Arc<ValidatedNavigationDestinationField2d>>::new();
        // A retained ready/idle field already has its exact linear certificate.
        // Served routes borrow that proof; only evicted fields need rebuilding.
        for f in p.fields.values().filter(|f| f.completed.is_some()) {
            certificates.insert(
                field_route_source_key(f),
                Arc::clone(f.certificate.get().unwrap()),
            );
        }
        for b in p.routes.values() {
            let key = binding_route_source_key(&b.source);
            if b.certificate.get().is_none() {
                if let Some(proof) = certificates.get(&key) {
                    let _ = b.certificate.set(proof.clone());
                } else {
                    restore_route_certificate_with_memo(world, b, memo)?;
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
            || validate_route_with_memo(world, id, route, memo)? != Some(true)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation2d::test_fixture as fixture;
    use engine_core::{InputState, jobs::RuntimeJobsPlugin};

    #[test]
    fn wave50_shared_field_key_tamper_rejected_and_sync_scratch_bounded() {
        let mut builder = fixture::builder().unwrap();
        builder.add_plugin(RuntimeJobsPlugin::default()).unwrap();
        builder.add_plugin(PhysicsNavigationShared2dPlugin).unwrap();
        let mut engine = builder.build(fixture::scene([6.5, 4.5]), 23).unwrap();
        for _ in 0..12 {
            engine.step(InputState::default()).unwrap();
        }
        let cp = engine.checkpoint().unwrap();
        // Valid checkpoint restores cleanly and continues bit-exact.
        let mut restored = engine.restored_candidate(cp.clone()).unwrap();
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(engine.state_hash().unwrap(), restored.state_hash().unwrap());
        }
        // Tampering a field key in the saved checkpoint must still be rejected
        // because `verified_key` is skipped during serde and always recomputed on restore.
        let mut tampered = cp;
        if let Some(fields) = tampered
            .resources
            .get_mut(NAVIGATION_SHARED_PLANNING2D)
            .and_then(|v| v.get_mut("fields"))
            .and_then(|v| v.as_object_mut())
            && let Some(first_key) = fields.keys().next().cloned()
            && let Some(val) = fields.remove(&first_key)
        {
            fields.insert("0".repeat(64), val);
            assert!(engine.restored_candidate(tampered).is_err());
        }
        SHARED_SYNC_SCRATCH.with(|cell| {
            let s = cell.borrow();
            assert!(s.stale_members.capacity() <= MAX_NAVIGATION_AGENTS2D);
            assert!(s.stale_routes.capacity() <= MAX_NAVIGATION_AGENTS2D);
            assert!(s.orphaned.capacity() <= MAX_NAVIGATION_AGENTS2D);
            assert!(s.remove_fields.capacity() <= MAX_NAVIGATION_SHARED_FIELDS2D);
            assert!(s.publish_keys.capacity() <= MAX_NAVIGATION_SHARED_FIELDS2D);
        });
    }
}
