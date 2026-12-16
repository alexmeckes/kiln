//! Optional continuous XY navigation. Routes own intent; physics owns displacement.
//! The ownership ledger outlives removed follower components until safe hand-off.
use crate::{TopDownController2d, TopDownReceipt2d};
use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor};
use engine_features::{GridCell, NavigationProfile2d, NavigationRouteResult2d};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

#[path = "behavior_navigation2d.rs"]
mod behavior;
#[path = "navigation2d_crowd.rs"]
mod crowd;
pub use crowd::{
    NAVIGATION_CROWD2D, NavigationCrowd2d, NavigationCrowdSample2d, NavigationNeighbor2d,
    PARALLEL_CROWD_THRESHOLD2D, resolve_crowd_batch2d,
};
#[path = "navigation2d_dynamic.rs"]
mod dynamic;
pub use dynamic::{
    NAVIGATION_CARVING2D, NAVIGATION_OBSTACLE2D, NavigationCarvedGrid2d, NavigationCarving2d,
    NavigationObstacle2d, NavigationObstacleSample2d,
};
#[path = "navigation2d_budgeted.rs"]
mod budgeted;
pub use budgeted::{
    MAX_NAVIGATION_ADMISSIONS_PER_TICK2D, PARALLEL_NAV2D_REBUILD_THRESHOLD,
    PhysicsNavigationBudgeted2dPlugin, compute_routes_batch2d,
};
#[path = "navigation2d_shared.rs"]
mod shared;
pub use shared::{
    MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK2D, MAX_NAVIGATION_SHARED_FIELDS2D,
    NAVIGATION_SHARED_PLANNING2D, NavigationSharedObservation2d, PhysicsNavigationShared2dPlugin,
    inspect_navigation_shared2d,
};
#[path = "navigation2d_cache.rs"]
mod cache;
#[path = "navigation2d_live_validation.rs"]
mod live_validation;
#[path = "navigation2d_ownership.rs"]
mod ownership;
#[path = "navigation2d_runtime.rs"]
mod runtime;
#[cfg(test)]
#[path = "../examples/support/navigation2d.rs"]
#[allow(dead_code)]
mod test_fixture;
#[path = "navigation2d_validation.rs"]
mod validation;
pub use behavior::register_navigation2d_behaviors;
pub use ownership::release_navigation2d;

pub const NAVIGATION_AGENT2D: &str = "engine.navigation_agent2d@1";
pub const NAVIGATION_AGENT_STATE2D: &str = "engine.navigation_agent_state2d@1";
pub const NAVIGATION_OWNERSHIP2D: &str = "engine.navigation_ownership2d@1";
pub const MAX_NAVIGATION_AGENTS2D: usize = 64;
pub const MAX_NAVIGATION_EXCLUSIONS2D: usize = 256;
pub const MAX_NAVIGATION_REPLANS2D: u32 = 16;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationAgent2d {
    /// Live ownership reference. The grid frame is explicit world XY.
    pub grid: String,
    pub destination: Option<[f32; 2]>,
    pub speed: f32,
    pub arrival_radius: f32,
    pub enabled: bool,
    /// Temporary explicit closures; static blocked regions belong in GridMap costs.
    pub excluded_cells: BTreeSet<GridCell>,
    pub max_cost: u32,
    pub blocked_timeout_ticks: u32,
    pub replan_interval_ticks: u32,
    pub max_replans: u32,
}
impl Default for NavigationAgent2d {
    fn default() -> Self {
        Self {
            grid: String::new(),
            destination: None,
            speed: 2.,
            arrival_radius: 0.05,
            enabled: true,
            excluded_cells: BTreeSet::new(),
            max_cost: 16_384_000,
            blocked_timeout_ticks: 120,
            replan_interval_ticks: 30,
            max_replans: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationStatus2d {
    #[default]
    Idle,
    Disabled,
    Following,
    Pending,
    Arrived,
    Unreachable,
    Blocked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationReason2d {
    #[default]
    None,
    Disabled,
    NoDestination,
    Following,
    Arrived,
    StartBlocked,
    GoalBlocked,
    Unreachable,
    RouteLimit,
    CollisionTimeout,
    InitialOverlap,
    ReplanLimit,
    SourceChanged,
    Planning,
    QueueCapacity,
    AdmissionBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationRequestKind2d {
    MoveTo,
    Cancel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationRequestState2d {
    pub kind: Option<NavigationRequestKind2d>,
    pub revision: u64,
    pub sampled_revision: u64,
    pub submitted_tick: Option<u64>,
}

/// Historical intent, sufficient to compare the actual physical receipt. Grid UUIDs
/// in this sample are provenance, not declared live entity ownership references.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationSample2d {
    pub tick: u64,
    pub request_revision: u64,
    pub source_hash: String,
    pub preparation_hash: String,
    pub settings: NavigationAgent2d,
    pub profile: NavigationProfile2d,
    pub controller: TopDownController2d,
    pub start: [f32; 2],
    pub target: Option<[f32; 2]>,
    pub velocity: [f32; 2],
    pub requested_translation: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crowd: Option<NavigationCrowdSample2d>,
}

#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationAgentState2d {
    pub admitted_tick: u64,
    pub request: NavigationRequestState2d,
    pub status: NavigationStatus2d,
    pub reason: NavigationReason2d,
    pub route: Option<NavigationRouteResult2d>,
    pub waypoint: usize,
    pub planned_tick: Option<u64>,
    pub replan_count: u32,
    pub blocked_ticks: u32,
    pub sample: Option<NavigationSample2d>,
    pub last_motion: Option<TopDownReceipt2d>,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    dynamic::register(builder)?;
    crowd::register(builder)?;
    builder.register_component::<NavigationAgent2d>(NAVIGATION_AGENT2D, json!({
        "requires":[crate::TOP_DOWN_CONTROLLER2D,crate::TOP_DOWN_MOTOR2D],
        "entity_references":["/grid"],
        "description":"World XY route follower through the circle motor. Actual composed radius plus skin determines conservative clearance. Owns motor intent until explicit release. No platformer routing or implicit dynamic carving.",
        "fields":{
            "grid":{"type":"entity_id","requires":[engine_features::GRID_MAP,engine_features::NAVIGATION_GRID2D]},
            "destination":"bounded world XY float2 or null", "speed":"0.01..100 m/s, also <= controller max_speed",
            "arrival_radius":"0.001..1 world meters, final destination only", "enabled":"boolean",
            "excluded_cells":"at most 256 distinct existing [column,row] cells; static closures belong in GridMap costs",
            "max_cost":"0..16384000 integer entered-cell budget", "blocked_timeout_ticks":"1..3600",
            "replan_interval_ticks":"1..3600", "max_replans":"0..16 automatic retries per explicit request"
        }
    }), validation::agent)?;
    builder.register_component::<NavigationAgentState2d>(NAVIGATION_AGENT_STATE2D, json!({
        "scope":"runtime", "requires":[NAVIGATION_AGENT2D],
        "description":"Typed request identity, route, cursor, bounded retries, sampled source/geometry/policy and completed motor receipt. Historical grid/hit identities do not declare live ownership. Restore recomputes retained routes and submitted intent.",
        "fields":{
            "request":"kind/revision/sampled_revision/submitted_tick", "status":"idle|disabled|pending|following|arrived|unreachable|blocked",
            "reason":"typed NavigationReason2d", "route":"NavigationRouteResult2d or null",
            "waypoint":"next waypoint index", "planned_tick":"planning clock or null", "replan_count":"0..16",
            "blocked_ticks":"0..3600", "sample":"NavigationSample2d or null", "last_motion":"TopDownReceipt2d or null"
        }
    }), validation::state)?;
    builder.register_component_clock_fields::<NavigationAgentState2d>(
        NAVIGATION_AGENT_STATE2D,
        engine_core::ClockFields::new(&[
            "/admitted_tick",
            "/request/submitted_tick",
            "/planned_tick",
            "/sample/tick",
            "/last_motion/tick",
        ]),
    )?;
    builder.enable_runtime_component_validation::<NavigationAgentState2d>(
        NAVIGATION_AGENT_STATE2D,
        live_validation::eligible,
    )?;
    builder
        .model_registry_mut()
        .register_context_scene_validator(
            "engine.physics2d.navigation@1",
            validation::validate_scene,
        )?;
    Ok(())
}

/// Install after Physics2dPlugin and register matching behavior capabilities before
/// FeaturesPlugin. The pure NavigationGrid2d schema belongs to engine_features.
pub struct PhysicsNavigation2dPlugin;
impl Plugin for PhysicsNavigation2dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| systems.iter().any(|s| s["name"] == "physics2d.step"))
        {
            return Err("Install Physics2dPlugin before PhysicsNavigation2dPlugin".into());
        }
        dynamic::install(builder)?;
        builder.register_resource(
            NAVIGATION_OWNERSHIP2D,
            ownership::Navigation2dOwnership::default(),
            ownership::validate,
        )?;
        builder.register_resource(
            "engine.navigation_cache2d@1",
            cache::Navigation2dCache::default(),
            |_| Ok(()),
        )?;
        builder.add_startup_system(
            SystemDescriptor::new("navigation2d.initialize")
                .before("physics2d.initialize")
                .reads(NAVIGATION_AGENT2D)
                .writes(NAVIGATION_AGENT_STATE2D)
                .writes(NAVIGATION_OWNERSHIP2D)
                .writes(crate::TOP_DOWN_MOTOR2D),
            ownership::initialize,
        )?;
        let mut follow = SystemDescriptor::new("navigation2d.follow").before("physics2d.step");
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| systems.iter().any(|s| s["name"] == "features.behavior"))
        {
            follow = follow.after("features.behavior");
        }
        builder.add_system(
            follow
                .reads(NAVIGATION_AGENT2D)
                .reads(engine_features::GRID_MAP)
                .reads(engine_features::NAVIGATION_GRID2D)
                .writes(NAVIGATION_AGENT_STATE2D)
                .writes(crate::TOP_DOWN_MOTOR2D)
                .writes(NAVIGATION_OWNERSHIP2D),
            runtime::follow,
        )?;
        builder.add_system(
            SystemDescriptor::new("navigation2d.complete")
                .after("physics2d.step")
                .reads(crate::TOP_DOWN_MOTOR2D)
                .writes(NAVIGATION_AGENT_STATE2D),
            runtime::complete,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("navigation2d.reconcile")
                .before("physics2d.reconcile")
                .reads(NAVIGATION_AGENT2D)
                .writes(NAVIGATION_AGENT_STATE2D)
                .writes(crate::TOP_DOWN_MOTOR2D)
                .writes(NAVIGATION_OWNERSHIP2D),
            ownership::reconcile,
        )?;
        builder.add_restore_validator(validation::restored);
        Ok(())
    }
}

pub fn move_navigation2d_to(
    world: &mut EngineWorld,
    id: &str,
    destination: [f32; 2],
) -> Result<u64, String> {
    set_destination(world, id, Some(destination))
}
pub fn cancel_navigation2d(world: &mut EngineWorld, id: &str) -> Result<u64, String> {
    set_destination(world, id, None)
}
fn set_destination(
    world: &mut EngineWorld,
    id: &str,
    destination: Option<[f32; 2]>,
) -> Result<u64, String> {
    let mut agent = world
        .get::<NavigationAgent2d>(id)
        .ok_or("Navigation2D agent missing")?
        .clone();
    agent.destination = destination;
    runtime::geometry(world, id, &agent)?;
    let mut state = world
        .get::<NavigationAgentState2d>(id)
        .ok_or("Install PhysicsNavigation2dPlugin before issuing controls")?
        .clone();
    validation::state(&state)?;
    let revision = state
        .request
        .revision
        .checked_add(1)
        .filter(|r| *r <= engine_core::MAX_TICK)
        .ok_or("Navigation2D request revision exhausted")?;
    state.request.kind = Some(if destination.is_some() {
        NavigationRequestKind2d::MoveTo
    } else {
        NavigationRequestKind2d::Cancel
    });
    state.request.revision = revision;
    state.request.submitted_tick = Some(world.tick());
    budgeted::cancel(world, id)?;
    shared::cancel(world, id)?;
    if state.status == NavigationStatus2d::Pending {
        state.status = NavigationStatus2d::Idle;
        state.reason = NavigationReason2d::SourceChanged;
        state.planned_tick = None;
    }
    world.insert(id, agent)?;
    world.insert(id, state)?;
    // A queued old one-tick request must not survive cancellation before follow.
    if destination.is_none() {
        crate::set_top_down_velocity(world, id, [0.; 2])?;
    }
    Ok(revision)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationRequestObservation2d {
    pub kind: Option<NavigationRequestKind2d>,
    pub revision: u64,
    pub sampled_revision: u64,
    pub submitted_tick: Option<u64>,
    pub pending: bool,
    pub destination: Option<[f32; 2]>,
    pub status: NavigationStatus2d,
    pub reason: NavigationReason2d,
}
pub fn inspect_navigation2d_request(
    world: &EngineWorld,
    id: &str,
) -> Result<NavigationRequestObservation2d, String> {
    let agent = world
        .get::<NavigationAgent2d>(id)
        .ok_or("Navigation2D agent missing")?;
    let state = world
        .get::<NavigationAgentState2d>(id)
        .ok_or("Navigation2D state missing")?;
    let (_, profile, controller) = runtime::geometry_ref(world, id, agent)?;
    let prepared = cache::observed_preparation(world, agent, profile)?;
    let pending = state.status == NavigationStatus2d::Pending
        || state.reason == NavigationReason2d::SourceChanged
        || state.request.revision != state.request.sampled_revision
        || state.sample.as_ref().is_none_or(|sample| {
            sample.crowd.as_ref().map(|s| &s.policy) != world.get::<NavigationCrowd2d>(id)
                || sample.settings != *agent
                || sample.profile != profile
                || sample.controller != *controller
                || sample.source_hash != prepared.source_hash()
                || sample.preparation_hash != prepared.preparation_hash()
                || state
                    .last_motion
                    .as_ref()
                    .is_none_or(|r| r.tick != sample.tick)
        });
    Ok(NavigationRequestObservation2d {
        kind: state.request.kind,
        revision: state.request.revision,
        sampled_revision: state.request.sampled_revision,
        submitted_tick: state.request.submitted_tick,
        pending,
        destination: agent.destination,
        status: state.status,
        reason: state.reason,
    })
}
