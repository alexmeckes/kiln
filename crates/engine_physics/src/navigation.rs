//! Optional static-surface route following through the existing capsule controller.
//! This module owns intent, never body transforms. Game policy owns destinations.
use crate::{CharacterController, CharacterMotion, CharacterMotionReceipt, CharacterMotor};
use engine_core::system_access::ENTITIES;
use engine_core::{
    Component, EngineBuilder, EngineWorld, HelperWorld, Plugin, SystemDescriptor, Transform,
};
use engine_features::{
    NAVIGATION_MESH, NavigationBake, NavigationCorridorPath, NavigationMesh,
    NavigationPathSmoothing, NavigationQueryProfile, NavigationRoute, PreparedNavigation,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[path = "navigation_targets.rs"]
mod targets;
pub use targets::*;

#[path = "navigation_passages.rs"]
mod passages;
pub use passages::*;

#[path = "navigation_avoidance.rs"]
mod avoidance;
#[path = "navigation_obstacles.rs"]
mod obstacles;
pub use obstacles::{
    MAX_NAVIGATION_OBSTACLES, NAVIGATION_OBSTACLE, NavigationObstacle, NavigationObstacleSample,
};
#[path = "navigation_carriers.rs"]
mod carriers;
pub use carriers::{
    NAVIGATION_CARRIERS, NavigationCarrierBinding, NavigationCarrierDecision,
    NavigationCarrierFrame, NavigationCarrierPhase, NavigationCarrierSample, NavigationCarriers,
};
#[path = "navigation_budgeted.rs"]
mod budgeted;
pub use budgeted::{
    MAX_NAVIGATION_ADMISSIONS_PER_TICK, MAX_NAVIGATION_COMPLETIONS_PER_TICK,
    NavigationPlanningWork, PARALLEL_NAV_REBUILD_THRESHOLD3D, PhysicsNavigationBudgetedPlugin,
    compute_routes_batch, navigation_planning_work,
};
#[path = "navigation_shared.rs"]
mod shared;
pub use shared::{
    MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK, MAX_NAVIGATION_SHARED_FIELDS,
    NAVIGATION_SHARED_PLANNING, NavigationSharedObservation, NavigationSharedWork,
    PhysicsNavigationSharedPlugin, inspect_navigation_shared,
};
#[path = "navigation_runtime.rs"]
mod runtime;
#[path = "navigation_smoothing.rs"]
mod smoothing;

pub(super) struct PlanContext<'a> {
    pub(super) id: &'a str,
    pub(super) agent: &'a NavigationAgent,
    pub(super) prepared: &'a PreparedNavigation,
    pub(super) tick: u64,
}
pub use avoidance::{
    NavigationAvoidance, NavigationNeighbor, NavigationSteeringSample,
    PARALLEL_AVOIDANCE_THRESHOLD3D, steer_batch,
};
pub use smoothing::{PARALLEL_SMOOTHING_THRESHOLD3D, smooth_routes_batch};
pub const NAV_AGENT: &str = "engine.navigation_agent@1";
pub const NAVIGATION_AGENT_STATE: &str = "engine.navigation_agent_state@1";
pub const MAX_NAVIGATION_AGENTS: usize = 128;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationAgent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smoothing: Option<NavigationPathSmoothing>,
    pub traversal: bool,
    pub max_drop: f32,
    pub excluded_links: BTreeSet<String>,
    pub avoidance: Option<NavigationAvoidance>,
    pub mesh: String,
    /// Static-world floor point, not a body-center point or local translation.
    pub destination: Option<[f32; 3]>,
    pub speed: f32,
    pub arrival_radius: f32,
    pub projection_distance: f32,
    pub blocked_ticks: u32,
    pub replan_interval: u32,
    pub max_replans: u32,
    pub enabled: bool,
    /// Explicit temporary closures. Physical obstacles never silently edit a mesh.
    pub excluded_regions: BTreeSet<String>,
}
impl Default for NavigationAgent {
    fn default() -> Self {
        Self {
            smoothing: None,
            traversal: false,
            max_drop: 10.,
            excluded_links: BTreeSet::new(),
            avoidance: None,
            mesh: String::new(),
            destination: None,
            speed: 2.,
            arrival_radius: 0.15,
            projection_distance: 0.5,
            blocked_ticks: 30,
            replan_interval: 30,
            max_replans: 3,
            enabled: true,
            excluded_regions: BTreeSet::new(),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationStatus {
    #[default]
    Idle,
    Disabled,
    Pending,
    Following,
    Arrived,
    Unreachable,
    Blocked,
}

/// Inputs captured before a sweep, sufficient to verify the submitted intent.
/// Historical counters certify consistency, not authenticity of prior play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationSample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_request: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_passage_gates: Option<Vec<NavigationPassageGate>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passage_gate: Option<NavigationPassageGate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<NavigationCarrierSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering: Option<NavigationSteeringSample>,
    #[serde(default)]
    pub jump: bool,
    #[serde(default)]
    pub traversing: bool,
    pub tick: u64,
    pub start: [f32; 3],
    pub target: Option<[f32; 3]>,
    pub speed: f32,
    pub blocked_before: u32,
    pub requested: [f32; 3],
}
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationAgentState {
    /// Explicit control requests are separate from throttled direct policy edits.
    #[serde(default)]
    pub request: NavigationRequestState,
    #[serde(default)]
    pub admitted_tick: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obstacles: Vec<NavigationObstacleSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traversal: Option<NavigationTraversalState>,
    pub status: NavigationStatus,
    pub reason: String,
    pub route: Option<NavigationRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<NavigationCorridorPath>,
    pub waypoint: usize,
    pub planned_tick: u64,
    pub replan_count: u32,
    pub blocked_ticks: u32,
    pub last_motion: Option<CharacterMotionReceipt>,
    pub sample: Option<NavigationSample>,
    /// Last sampled policy, allowing a pending game destination change on restore.
    pub settings: Option<NavigationAgent>,
}

/// Monotonic identities distinguish a fresh same-goal request from an old outcome.
/// A request may be pending across a checkpoint until `navigation.follow` samples it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationRequestState {
    pub kind: Option<NavigationRequestKind>,
    pub revision: u64,
    pub sampled_revision: u64,
    pub submitted_tick: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationRequestKind {
    MoveTo,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationTraversalState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier_phase: Option<NavigationCarrierPhase>,
    pub link: String,
    pub started_tick: u64,
    pub timeout_ticks: u32,
    pub airborne: bool,
}

/// Derived cache is intentionally absent from snapshots/checkpoints. Restoring
/// starts with an empty cache; source geometry is validated again before use.
#[derive(Clone, Default, Serialize, Deserialize)]
struct NavigationCache {
    #[serde(skip)]
    paths: BTreeMap<String, smoothing::Certificate>,
    #[serde(skip)]
    ready_completions: BTreeSet<String>,
    #[serde(skip)]
    planning_inputs: BTreeMap<u64, budgeted::Certificate>,
    #[serde(skip)]
    carved: BTreeMap<String, NavigationCarveCache>,
    #[serde(skip)]
    meshes: BTreeMap<String, (NavigationMesh, Arc<PreparedNavigation>)>,
    #[serde(skip)]
    mesh_fingerprints: BTreeMap<String, (u64, u64)>,
    #[serde(skip)]
    routes: BTreeMap<String, (u64, u64)>,
}

#[derive(Clone)]
struct NavigationCarveCache {
    source_hash: String,
    profile: NavigationQueryProfile,
    obstacles: Vec<NavigationObstacleSample>,
    excluded_regions: BTreeSet<String>,
    excluded_links: BTreeSet<String>,
    result: PreparedNavigationWithExclusions,
}
/// Admitted geometry plus region/link policy; shared geometry is never mutable.
type PreparedNavigationWithExclusions =
    (Arc<PreparedNavigation>, BTreeSet<String>, BTreeSet<String>);
impl NavigationCarveCache {
    fn matches(
        &self,
        source: &NavigationBake,
        profile: NavigationQueryProfile,
        obstacles: &[NavigationObstacleSample],
        settings: &NavigationAgent,
    ) -> bool {
        self.source_hash == source.source_hash
            && self.profile == profile
            && self.obstacles == obstacles
            && self.excluded_regions == settings.excluded_regions
            && self.excluded_links == settings.excluded_links
    }
}

pub(crate) fn canonical_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
fn finite_point(point: &[f32; 3]) -> bool {
    point.iter().all(|v| v.is_finite() && v.abs() <= 100_000.)
}
fn validate_agent(agent: &NavigationAgent) -> Result<(), String> {
    if let Some(smoothing) = agent.smoothing {
        smoothing.validate()?;
    }
    if let Some(avoidance) = &agent.avoidance {
        avoidance.validate()?;
    }
    if !agent.max_drop.is_finite()
        || !(0. ..=100.).contains(&agent.max_drop)
        || agent.excluded_links.len() > 256
        || agent.excluded_links.iter().any(|id| !canonical_id(id))
    {
        return Err("Invalid navigation traversal bounds or excluded link IDs".into());
    }
    if !canonical_id(&agent.mesh)
        || agent.destination.as_ref().is_some_and(|p| !finite_point(p))
        || !agent.speed.is_finite()
        || !(0. ..=120.).contains(&agent.speed)
        || !agent.arrival_radius.is_finite()
        || !(0.01..=2.).contains(&agent.arrival_radius)
        || !agent.projection_distance.is_finite()
        || !(0. ..=10.).contains(&agent.projection_distance)
        || !(1..=3600).contains(&agent.blocked_ticks)
        || !(1..=3600).contains(&agent.replan_interval)
        || agent.max_replans > 32
        || agent.excluded_regions.len() > 512
        || agent.excluded_regions.iter().any(|id| !canonical_id(id))
    {
        return Err("Navigation agent requires a mesh UUID, finite world goal/speed/radii, bounded tick intervals/retries and canonical excluded region IDs".into());
    }
    Ok(())
}
fn validate_state(state: &NavigationAgentState) -> Result<(), String> {
    smoothing::validate_bounds(state)?;
    if state.request.revision > engine_core::MAX_TICK
        || state.request.sampled_revision > state.request.revision
        || (state.request.revision == 0) != state.request.submitted_tick.is_none()
        || (state.request.revision == 0) != state.request.kind.is_none()
        || state
            .request
            .submitted_tick
            .is_some_and(|tick| tick > engine_core::MAX_TICK)
        || state.admitted_tick > engine_core::MAX_TICK
        || state.reason.len() > 512
        || state.waypoint > 2561
        || state.planned_tick > engine_core::MAX_TICK
        || state.replan_count > 32
        || state.blocked_ticks > 3600
    {
        return Err("Navigation state exceeds its bounds".into());
    }
    if let Some(settings) = &state.settings {
        validate_agent(settings)?;
    }
    if let Some(route) = &state.route {
        if route.waypoints.len() > 2562
            || route.regions.len() > 2561
            || route.portals.len() > 2048
            || route.reason.len() > 512
            || state.waypoint >= route.waypoints.len().max(1)
        {
            return Err("Navigation route or cursor exceeds its bound".into());
        }
        match route.status {
            engine_features::NavigationRouteStatus::Found => {
                if route.waypoints.len() < 2
                    || route.regions.len() + 1 != route.waypoints.len()
                    || route.portals.len() + route.traversals.len() * 2 + 2 != route.waypoints.len()
                    || state.waypoint == 0
                    || !matches!(
                        state.status,
                        NavigationStatus::Following
                            | NavigationStatus::Arrived
                            | NavigationStatus::Blocked
                    )
                {
                    return Err(
                        "Navigation found route has an invalid corridor/cursor/status".into(),
                    );
                }
            }
            _ => {
                if !route.waypoints.is_empty()
                    || !route.regions.is_empty()
                    || !route.portals.is_empty()
                    || state.waypoint != 0
                    || state.status != NavigationStatus::Unreachable
                {
                    return Err("Navigation failed route has inconsistent geometry/status".into());
                }
            }
        }
    } else if state.waypoint != 0
        || !matches!(
            state.status,
            NavigationStatus::Idle | NavigationStatus::Disabled | NavigationStatus::Pending
        )
    {
        return Err("Navigation status/cursor without a route".into());
    }
    if let Some(traversal) = &state.traversal
        && (!canonical_id(&traversal.link)
            || traversal.started_tick > engine_core::MAX_TICK
            || !(1..=3600).contains(&traversal.timeout_ticks)
            || state.status != NavigationStatus::Following
            || state.waypoint == 0
            || state
                .route
                .as_ref()
                .and_then(|r| r.traversals.get(&(state.waypoint - 1)))
                != Some(&traversal.link))
    {
        return Err("Navigation traversal state is inconsistent with its route segment".into());
    }
    if let Some(sample) = &state.sample
        && (sample.traversing != state.traversal.is_some()
            || (sample.jump && !sample.traversing)
            || state
                .traversal
                .as_ref()
                .is_some_and(|t| t.started_tick > sample.tick))
    {
        return Err("Navigation traversal sample does not match its active phase".into());
    }
    if let Some(sample) = &state.sample
        && (sample.tick > engine_core::MAX_TICK
            || !finite_point(&sample.start)
            || sample.target.as_ref().is_some_and(|p| !finite_point(p))
            || !sample.speed.is_finite()
            || !(0. ..=120.).contains(&sample.speed)
            || sample.blocked_before > 3600
            || sample.requested != runtime::sampled_displacement(sample)?)
    {
        return Err("Navigation sampled intent is invalid".into());
    }
    if let Some(receipt) = &state.last_motion {
        crate::character_motion::validate_receipt(receipt)?;
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    obstacles::register(builder)?;
    carriers::register(builder)?;
    builder.register_component::<NavigationAgent>(NAV_AGENT,json!({
        "requires":[crate::CHARACTER_CONTROLLER,crate::CHARACTER_MOTOR,crate::CHARACTER_MOTION],
        "entity_references":["/mesh"],
        "scene_limit":MAX_NAVIGATION_AGENTS,
        "neighbor_sampling":"completed pre-follow frame, overlapping vertical interval and within neighbor_distance; stable UUID order",
        "description":"World-foot destinations on a static navigation surface. Physics capsule dimensions determine clearance. Owns per-tick CharacterMotion; conflicts with root-motion authority. Explicit region closures and bounded blockage retries; moving goals are throttled by replan_interval.",
        "fields":{"smoothing":"optional {lookahead:2..64 default32,max_portal_tests:1..16384 default4096}; bounded same-corridor shortcuts, preserving crossing gates and traversal anchors", "traversal":"bool, default false","max_drop":"0..100 meters","excluded_links":"up to256 existing link UUIDs","avoidance":"optional {neighbor_distance,horizon_seconds,margin}","mesh":{"type":"entity_id","requires":[NAVIGATION_MESH]},"destination":"world foot float3 or null","speed":"0..120, also <= controller max_speed","arrival_radius":"0.01..2 metres, final waypoint only","projection_distance":"0..10 metres","blocked_ticks":"1..3600 consecutive no-progress samples","replan_interval":"1..3600 ticks","max_replans":"0..32 blockage retries","enabled":"boolean","excluded_regions":"up to 512 region UUIDs"}
    }),validate_agent)?;
    builder.register_component::<NavigationAgentState>(NAVIGATION_AGENT_STATE,json!({
        "scope":"runtime","requires":[NAV_AGENT],
        "description":"Inspectable route, cursor, failure reason, sampled policy, blockage retries and exact physics receipt. Restore certifies the route under the selected planner and recomputes submitted displacement; it does not authenticate historical counters.",
        "fields":{"request":"{kind,revision,sampled_revision,submitted_tick}; explicit public controls increment revision and force one new plan, including same-goal retries","status":"idle | disabled | pending (budgeted or shared plugin) | following | arrived | unreachable | blocked","route":"NavigationRoute or null; original canonical search report", "path":"optional NavigationCorridorPath with shortened crossing points, display corner indices, geometric distance and bounded work; cold restore rederives from sampled geometry","waypoint":"next waypoint index","planned_tick":"last planning tick","replan_count":"blockage retries only","blocked_ticks":"consecutive no-progress samples","last_motion":"physics CharacterMotionReceipt or null","sample":"pre-sweep intent or null","settings":"last sampled NavigationAgent or null","reason":"bounded diagnostic text"}
    }),validate_state)?;
    builder.register_component_clock_fields::<NavigationAgentState>(
        NAVIGATION_AGENT_STATE,
        engine_core::ClockFields::new(&[
            "/admitted_tick",
            "/planned_tick",
            "/request/submitted_tick",
            "/traversal/started_tick",
            "/last_motion/tick",
            "/sample/tick",
        ]),
    )?;
    builder.model_registry_mut().register_scene_validator("engine.physics.navigation@1",|scene| {
        let mut diagnostics=Vec::new();
        let mut count=0;
        let obstacle_count=scene.entities.values().filter(|e|e.components.contains_key(NAVIGATION_OBSTACLE)).count();
        if obstacle_count>MAX_NAVIGATION_OBSTACLES { diagnostics.push(engine_model::Diagnostic::new("navigation_obstacle_capacity","/entities","At most128 navigation obstacles")); }
        for (id,entity) in &scene.entities {
            let Some(value)=entity.components.get(NAV_AGENT) else {continue}; count+=1;
            let Ok(agent)=<NavigationAgent as serde::Deserialize>::deserialize(value) else {continue};
            if !scene.entities.get(&agent.mesh).is_some_and(|e| e.components.contains_key(NAVIGATION_MESH)) {
                diagnostics.push(engine_model::Diagnostic::new("navigation_mesh_reference",format!("/entities/{id}/components/{NAV_AGENT}/mesh"),"Navigation mesh entity is missing its navigation component"));
            }
            if entity.components.contains_key(crate::CHARACTER_ROOT_MOTION) {
                diagnostics.push(engine_model::Diagnostic::new("navigation_authority",format!("/entities/{id}/components"),"Navigation and character root motion cannot own the same displacement motor"));
            }
        }
        if count>MAX_NAVIGATION_AGENTS {diagnostics.push(engine_model::Diagnostic::new("navigation_capacity","/entities",format!("At most {MAX_NAVIGATION_AGENTS} navigation agents are supported")));}
        diagnostics
    })?;
    Ok(())
}

pub struct PhysicsNavigationPlugin;
impl Plugin for PhysicsNavigationPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.has_tick_system("physics.step") {
            return Err("Install PhysicsPlugin before PhysicsNavigationPlugin".into());
        }
        builder.register_resource(
            "engine.navigation_cache@1",
            NavigationCache::default(),
            |_| Ok(()),
        )?;
        builder.add_startup_system(
            SystemDescriptor::new("navigation.initialize")
                .after("physics.initialize")
                .after("features.initialize")
                .reads(NAV_AGENT)
                .writes(NAVIGATION_AGENT_STATE),
            runtime::initialize,
        )?;
        let mut follow = SystemDescriptor::new("navigation.follow").before("physics.step");
        if builder.has_tick_system("features.behavior") {
            follow = follow.after("features.behavior");
        }
        builder.add_system(
            follow
                .reads(NAV_AGENT)
                .reads(NAVIGATION_MESH)
                .reads(NAVIGATION_OBSTACLE)
                .reads(crate::CHARACTER_CONTROLLER)
                .writes(crate::CHARACTER_MOTOR)
                .writes(NAVIGATION_AGENT_STATE)
                .writes(crate::CHARACTER_MOTION),
            runtime::follow,
        )?;
        builder.add_system(
            SystemDescriptor::new("navigation.complete")
                .after("physics.step")
                .before("features.ui")
                .reads(crate::CHARACTER_MOTION)
                .writes(NAVIGATION_AGENT_STATE),
            runtime::complete,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("navigation.reconcile")
                .after("physics.reconcile")
                .reads(NAV_AGENT)
                .reads(NAVIGATION_MESH)
                .writes(NAVIGATION_AGENT_STATE),
            runtime::reconcile_layers,
        )?;
        builder.add_restore_validator(runtime::validate_restored);
        Ok(())
    }
}
fn physical_transform(world: &EngineWorld, id: &str) -> Result<Transform, String> {
    let local = world
        .get::<Transform>(id)
        .ok_or("Navigation character has no transform")?;
    crate::observed_physical_transform(world, id, local, crate::physical_parent(world, id)?)
}
/// World position of the bottom of an agent's body.
///
/// A checked system declares reads of `engine.transform3d@1`, `engine.rigid_body@1`,
/// `engine.physics.state@1` and `$entities`.
pub fn navigation_agent_foot(world: &impl HelperWorld, id: &str) -> Result<[f32; 3], String> {
    let t = world.helper_read(
        &[
            engine_model::TRANSFORM,
            crate::RIGID_BODY,
            crate::PHYSICS_STATE,
            ENTITIES,
        ],
        |world| physical_transform(world, id),
    )?;
    Ok([
        t.translation[0],
        t.translation[1] - t.scale[1] * 0.5,
        t.translation[2],
    ])
}
fn profile(
    world: &EngineWorld,
    id: &str,
    agent: &NavigationAgent,
) -> Result<NavigationQueryProfile, String> {
    profile_and_transform(world, id, agent).map(|(p, _)| p)
}
fn profile_and_transform(
    world: &EngineWorld,
    id: &str,
    agent: &NavigationAgent,
) -> Result<(NavigationQueryProfile, Transform), String> {
    validate_agent(agent)?;
    let view = world
        .entity_view(id)
        .ok_or("Navigation requires a character controller")?;
    profile_and_transform_for_view(world, &view, agent)
}

fn profile_and_transform_for_view(
    world: &EngineWorld,
    view: &engine_core::EntityView<'_>,
    agent: &NavigationAgent,
) -> Result<(NavigationQueryProfile, Transform), String> {
    validate_agent(agent)?;
    let config = view
        .get::<CharacterController>()
        .ok_or("Navigation requires a character controller")?;
    if view.get::<CharacterMotor>().is_none()
        || view.get::<CharacterMotion>().is_none()
        || view.get::<crate::CharacterRootMotion>().is_some()
        || view.get::<crate::CharacterBalance>().is_some()
        || agent.speed > config.max_speed
    {
        return Err("Navigation requires exclusive displacement authority and speed <= controller max_speed".into());
    }
    let local = view
        .get::<Transform>()
        .ok_or("Navigation character has no transform")?;
    let parent = crate::physical_parent_for_view(world, view)?;
    let t = if let Some(previous) = world
        .resource::<crate::PhysicsState>()
        .and_then(|state| state.links.get_by_handle_checked(view.handle(), view.id()))
        .filter(|link| {
            &link.last_local == local && link.parent_matrix.as_deref() == parent.as_ref()
        }) {
        previous.last_transform.clone()
    } else {
        crate::physical_world_transform(local, parent)?
    };
    Ok((
        NavigationQueryProfile {
            radius: t.scale[0] * 0.5 + config.skin_width,
            height: t.scale[1] + 2. * config.skin_width,
            max_slope_degrees: config.max_slope_angle.to_degrees(),
        },
        t,
    ))
}

/// Submit a fresh destination, including retrying an unchanged terminal goal.
/// This releases entity-target tracking. Call before the installed policy stage:
/// `navigation.targets.prepare`, `navigation.passage_routes.prepare`, or (without
/// those layers) `navigation.follow`. Only the follower submits displacement.
/// The returned logical revision is checkpoint state. It is sampled on the next
/// follow unless an automatic passage must finish clearing before changing goals.
pub fn move_navigation_to(
    world: &mut EngineWorld,
    id: &str,
    destination: [f32; 3],
) -> Result<u64, String> {
    let revision = move_navigation_point(world, id, destination)?;
    targets::release_control(world, id)?;
    Ok(revision)
}
fn move_navigation_point(
    world: &mut EngineWorld,
    id: &str,
    destination: [f32; 3],
) -> Result<u64, String> {
    if let Some(revision) = passages::route_control(world, id, Some(destination))? {
        return Ok(revision);
    }
    if passages::owns(world, id) {
        return Err("Active passage owns navigation; use passage cancellation or retry".into());
    }
    set_navigation_destination(world, id, Some(destination))
}

/// Cancel the logical route and release entity-target tracking. Physics gravity
/// continues without teleporting the character; completed receipts stay observable.
/// An automatic passage finishes physical clearing before applying cancellation.
pub fn cancel_navigation(world: &mut EngineWorld, id: &str) -> Result<u64, String> {
    let revision = cancel_navigation_point(world, id)?;
    targets::release_control(world, id)?;
    Ok(revision)
}
fn cancel_navigation_point(world: &mut EngineWorld, id: &str) -> Result<u64, String> {
    if let Some(revision) = passages::route_control(world, id, None)? {
        return Ok(revision);
    }
    if passages::owns(world, id) {
        return Err("Use cancel_navigation_passage so an occupied passage can clear safely".into());
    }
    set_navigation_destination(world, id, None)
}

fn set_navigation_destination(
    world: &mut EngineWorld,
    id: &str,
    destination: Option<[f32; 3]>,
) -> Result<u64, String> {
    let mut agent = world
        .get::<NavigationAgent>(id)
        .ok_or("Navigation control requires a navigation agent")?
        .clone();
    agent.destination = destination;
    // Validation precedes both writes. Failed control leaves policy and identity
    // untouched; authority and controller bounds are shared with the follower.
    profile(world, id, &agent)?;
    let mut state = world
        .get::<NavigationAgentState>(id)
        .ok_or("Install PhysicsNavigationPlugin before issuing navigation controls")?
        .clone();
    validate_state(&state)?;
    let revision = state
        .request
        .revision
        .checked_add(1)
        .filter(|value| *value <= engine_core::MAX_TICK)
        .ok_or("Navigation request revision exhausted")?;
    state.request.kind = Some(if destination.is_some() {
        NavigationRequestKind::MoveTo
    } else {
        NavigationRequestKind::Cancel
    });
    state.request.revision = revision;
    state.request.submitted_tick = Some(world.tick());
    world.insert(id, agent)?;
    world.insert(id, state)?;
    Ok(revision)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationRequestObservation {
    pub kind: Option<NavigationRequestKind>,
    pub revision: u64,
    pub sampled_revision: u64,
    pub submitted_tick: Option<u64>,
    /// True until the latest request and policy have a matching completed sample.
    pub pending: bool,
    pub destination: Option<[f32; 3]>,
    pub status: NavigationStatus,
    pub reason: String,
}

/// Observe completed authoritative navigation state without stepping or planning.
/// While `pending`, `status` and `reason` describe the preceding sampled request.
pub fn inspect_navigation_request(
    world: &EngineWorld,
    id: &str,
) -> Result<NavigationRequestObservation, String> {
    let agent = world
        .get::<NavigationAgent>(id)
        .ok_or("Navigation agent missing")?;
    let state = world
        .get::<NavigationAgentState>(id)
        .ok_or("Navigation state missing; install PhysicsNavigationPlugin")?;
    let pending = state.status == NavigationStatus::Pending
        || state.request.revision != state.request.sampled_revision
        || state.sample.as_ref().is_none_or(|sample| {
            state
                .last_motion
                .as_ref()
                .is_none_or(|receipt| receipt.tick != sample.tick)
        })
        || state.settings.as_ref() != Some(agent)
        || (agent.enabled
            && agent.destination.is_some()
            && state.route.as_ref().map(|route| route.request.goal) != agent.destination);
    passages::route_observation(
        world,
        id,
        NavigationRequestObservation {
            kind: state.request.kind,
            revision: state.request.revision,
            sampled_revision: state.request.sampled_revision,
            submitted_tick: state.request.submitted_tick,
            pending,
            destination: agent.destination,
            status: state.status,
            reason: state.reason.clone(),
        },
    )
}
