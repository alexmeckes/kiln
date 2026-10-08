//! Optional static-surface route following through the existing capsule controller.
//! This module owns intent, never body transforms. Game policy owns destinations.
use crate::{CharacterController, CharacterMotion, CharacterMotionReceipt, CharacterMotor};
use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, Transform};
use engine_features::{
    NAVIGATION_MESH, NavigationBake, NavigationMesh, NavigationQueryProfile, NavigationRoute,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[path = "navigation_runtime.rs"]
mod runtime;
pub const NAV_AGENT: &str = "engine.navigation_agent@1";
pub const NAVIGATION_AGENT_STATE: &str = "engine.navigation_agent_state@1";
pub const MAX_NAVIGATION_AGENTS: usize = 64;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationAgent {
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
    pub status: NavigationStatus,
    pub reason: String,
    pub route: Option<NavigationRoute>,
    pub waypoint: usize,
    pub planned_tick: u64,
    pub replan_count: u32,
    pub blocked_ticks: u32,
    pub last_motion: Option<CharacterMotionReceipt>,
    pub sample: Option<NavigationSample>,
    /// Last sampled policy, allowing a pending game destination change on restore.
    pub settings: Option<NavigationAgent>,
}

/// Derived cache is intentionally absent from snapshots/checkpoints. Restoring
/// starts with an empty cache; source geometry is validated again before use.
#[derive(Clone, Default, Serialize, Deserialize)]
struct NavigationCache {
    #[serde(skip)]
    meshes: BTreeMap<String, (NavigationMesh, NavigationBake)>,
    #[serde(skip)]
    routes: BTreeMap<String, NavigationRoute>,
}

fn canonical_id(id: &str) -> bool {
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
    if state.reason.len() > 512
        || state.waypoint > 2049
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
        if route.waypoints.len() > 2050
            || route.regions.len() > 2049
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
                    || route.portals.len() + 2 != route.waypoints.len()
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
            NavigationStatus::Idle | NavigationStatus::Disabled
        )
    {
        return Err("Navigation status/cursor without a route".into());
    }
    if let Some(sample) = &state.sample
        && (sample.tick > engine_core::MAX_TICK
            || !finite_point(&sample.start)
            || sample.target.as_ref().is_some_and(|p| !finite_point(p))
            || !sample.speed.is_finite()
            || !(0. ..=120.).contains(&sample.speed)
            || sample.blocked_before > 3600
            || sample.requested != runtime::displacement(sample.start, sample.target, sample.speed))
    {
        return Err("Navigation sampled intent is invalid".into());
    }
    if let Some(receipt) = &state.last_motion {
        crate::character_motion::validate_receipt(receipt)?;
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<NavigationAgent>(NAV_AGENT,json!({
        "requires":[crate::CHARACTER_CONTROLLER,crate::CHARACTER_MOTOR,crate::CHARACTER_MOTION],
        "entity_references":["/mesh"],
        "description":"World-foot destinations on a static navigation surface. Physics capsule dimensions determine clearance. Owns per-tick CharacterMotion; conflicts with root-motion authority. Explicit region closures and bounded blockage retries; moving goals are throttled by replan_interval.",
        "fields":{"mesh":{"type":"entity_id","requires":[NAVIGATION_MESH]},"destination":"world foot float3 or null","speed":"0..120, also <= controller max_speed","arrival_radius":"0.01..2 metres, final waypoint only","projection_distance":"0..10 metres","blocked_ticks":"1..3600 consecutive no-progress samples","replan_interval":"1..3600 ticks","max_replans":"0..32 blockage retries","enabled":"boolean","excluded_regions":"up to 512 region UUIDs"}
    }),validate_agent)?;
    builder.register_component::<NavigationAgentState>(NAVIGATION_AGENT_STATE,json!({
        "scope":"runtime","requires":[NAV_AGENT],
        "description":"Inspectable route, cursor, failure reason, sampled policy, blockage retries and exact physics receipt. Restore recomputes route and submitted displacement; it does not authenticate historical counters.",
        "fields":{"status":"idle | disabled | following | arrived | unreachable | blocked","route":"NavigationRoute or null","waypoint":"next waypoint index","planned_tick":"last planning tick","replan_count":"blockage retries only","blocked_ticks":"consecutive no-progress samples","last_motion":"physics CharacterMotionReceipt or null","sample":"pre-sweep intent or null","settings":"last sampled NavigationAgent or null","reason":"bounded diagnostic text"}
    }),validate_state)?;
    builder.model_registry_mut().register_scene_validator("engine.physics.navigation@1",|scene| {
        let mut diagnostics=Vec::new();
        let mut count=0;
        for (id,entity) in &scene.entities {
            let Some(value)=entity.components.get(NAV_AGENT) else {continue}; count+=1;
            let Ok(agent)=serde_json::from_value::<NavigationAgent>(value.clone()) else {continue};
            if !scene.entities.get(&agent.mesh).is_some_and(|e| e.components.contains_key(NAVIGATION_MESH)) {
                diagnostics.push(engine_model::Diagnostic::new("navigation_mesh_reference",format!("/entities/{id}/components/{NAV_AGENT}/mesh"),"Navigation mesh entity is missing its navigation component"));
            }
            if entity.components.contains_key(crate::CHARACTER_ROOT_MOTION) {
                diagnostics.push(engine_model::Diagnostic::new("navigation_authority",format!("/entities/{id}/components"),"Navigation and character root motion cannot own the same displacement motor"));
            }
        }
        if count>MAX_NAVIGATION_AGENTS {diagnostics.push(engine_model::Diagnostic::new("navigation_capacity","/entities","At most 64 navigation agents are supported"));}
        diagnostics
    })?;
    Ok(())
}

pub struct PhysicsNavigationPlugin;
impl Plugin for PhysicsNavigationPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "physics.step"))
        {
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
        builder.add_system(
            SystemDescriptor::new("navigation.follow")
                .before("physics.step")
                .reads(NAV_AGENT)
                .reads(NAVIGATION_MESH)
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
pub fn navigation_agent_foot(world: &EngineWorld, id: &str) -> Result<[f32; 3], String> {
    let t = physical_transform(world, id)?;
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
    validate_agent(agent)?;
    let config = world
        .get::<CharacterController>(id)
        .ok_or("Navigation requires a character controller")?;
    if world.get::<CharacterMotor>(id).is_none()
        || world.get::<CharacterMotion>(id).is_none()
        || world.get::<crate::CharacterRootMotion>(id).is_some()
        || agent.speed > config.max_speed
    {
        return Err("Navigation requires exclusive displacement authority and speed <= controller max_speed".into());
    }
    let t = physical_transform(world, id)?;
    Ok(NavigationQueryProfile {
        radius: t.scale[0] * 0.5 + config.skin_width,
        height: t.scale[1] + 2. * config.skin_width,
        max_slope_degrees: config.max_slope_angle.to_degrees(),
    })
}
