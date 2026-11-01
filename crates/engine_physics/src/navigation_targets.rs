//! Lifetime-owned targets feed bounded point requests to the existing follower.
use super::*;
use engine_core::{TickContext, deferred_commands::EntityLifetime};
#[path = "navigation_target_runtime.rs"]
mod target_runtime;
#[path = "navigation_target_validation.rs"]
mod validation;

pub const NAVIGATION_TARGET_SETTINGS: &str = "engine.navigation_target_settings@1";
pub const NAVIGATION_TARGETS: &str = "engine.navigation_targets@1";
pub const MAX_NAVIGATION_TARGET_UPDATES: usize = 8;

/// Optional policy on the follower. Offsets are world-space from the target origin.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationTargetSettings {
    pub offset: [f32; 3],
    pub stopping_distance: f32,
    pub resume_distance: f32,
    pub movement_threshold: f32,
    pub update_interval: u32,
}
impl Default for NavigationTargetSettings {
    fn default() -> Self {
        Self {
            offset: [0.; 3],
            stopping_distance: 0.5,
            resume_distance: 0.8,
            movement_threshold: 0.25,
            update_interval: 15,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationTargetPhase {
    Following,
    Holding,
    WaitingForTargetExit,
    Lost,
    Cancelled,
}
impl NavigationTargetPhase {
    fn owns(self) -> bool {
        matches!(
            self,
            Self::Following | Self::Holding | Self::WaitingForTargetExit
        )
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetSample {
    tick: u64,
    origin: [f32; 3],
    point: [f32; 3],
    foot: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NavigationTargetObservation {
    pub request: u64,
    pub actor: EntityLifetime,
    pub target: EntityLifetime,
    pub phase: NavigationTargetPhase,
    pub sampled_point: Option<[f32; 3]>,
    pub issued_goal: Option<[f32; 3]>,
    pub last_update_tick: Option<u64>,
    pub updates: u64,
    pub waiting_for_passage: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    request: u64,
    actor: EntityLifetime,
    target: EntityLifetime,
    settings: NavigationTargetSettings,
    phase: NavigationTargetPhase,
    started_tick: u64,
    was_passage_owned: bool,
    sample: Option<TargetSample>,
    issued_goal: Option<[f32; 3]>,
    issued_revision: u64,
    last_update_tick: Option<u64>,
    updates: u64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Targets {
    serial: u64,
    actors: BTreeMap<String, Target>,
    cursor: Option<String>,
    prepared_tick: Option<u64>,
    updates_this_tick: usize,
}
fn validate_settings(s: &NavigationTargetSettings) -> Result<(), String> {
    if !finite_point(&s.offset)
        || !s.stopping_distance.is_finite()
        || !(0.01..=2.).contains(&s.stopping_distance)
        || !s.resume_distance.is_finite()
        || s.resume_distance <= s.stopping_distance
        || s.resume_distance > 10.
        || !s.movement_threshold.is_finite()
        || !(0.001..=100.).contains(&s.movement_threshold)
        || !(1..=3600).contains(&s.update_interval)
    {
        return Err("Target settings require finite world offset, stop 0.01..2m, stop < resume <= 10m, movement 0.001..100m and interval 1..3600 ticks".into());
    }
    Ok(())
}
fn live(world: &EngineWorld, owner: &EntityLifetime) -> bool {
    world.entity_lifetime(&owner.entity_id).as_ref() == Some(owner)
}
fn current<'a>(world: &'a EngineWorld, actor: &str) -> Option<&'a Target> {
    world
        .resource::<Targets>()?
        .actors
        .get(actor)
        .filter(|t| live(world, &t.actor))
}
fn passage_owned(world: &EngineWorld, actor: &str) -> Result<bool, String> {
    Ok(inspect_navigation_passage_route(world, actor)?.is_some_and(|p| p.ticket.is_some()))
}
/// Explicitly acquire the target's current incarnation. Reissue to retarget or retry.
/// Point navigation and cancellation release this mode. Call before targets.prepare.
pub fn follow_navigation_target(
    world: &mut EngineWorld,
    actor: &str,
    target: &str,
) -> Result<u64, String> {
    let state = world
        .resource::<Targets>()
        .ok_or("Install PhysicsNavigationTargetsPlugin")?;
    if state
        .actors
        .get(actor)
        .is_some_and(|t| !live(world, &t.actor))
    {
        return Err("Wait for expired follower cleanup before reusing its UUID".into());
    }
    if !state.actors.contains_key(actor) && state.actors.len() >= MAX_NAVIGATION_AGENTS {
        return Err("At most 128 retained target requests".into());
    }
    let request = state
        .serial
        .checked_add(1)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Target request serial exhausted")?;
    let actor_owner = world.entity_lifetime(actor).ok_or("Follower missing")?;
    let target_owner = world.entity_lifetime(target).ok_or("Target missing")?;
    if actor == target || !world.is_entity_active(target) {
        return Err("Target must be another active entity".into());
    }
    let settings = world
        .get::<NavigationTargetSettings>(actor)
        .cloned()
        .unwrap_or_default();
    validate_settings(&settings)?;
    let origin = world.world_transform(target)?.translation;
    if !finite_point(&origin) || !finite_point(&target_runtime::point(origin, settings.offset)) {
        return Err("Target plus offset exceeds navigation coordinates".into());
    }
    let agent = world
        .get::<NavigationAgent>(actor)
        .ok_or("Follower requires NavigationAgent")?
        .clone();
    if agent.traversal {
        return Err("Entity targets currently support walking followers".into());
    }
    if settings.stopping_distance < agent.arrival_radius {
        return Err("Target stopping distance must cover the follower arrival radius".into());
    }
    profile(world, actor, &agent)?;
    // Cancel through the existing owner, so retargeting inside a door still clears.
    let issued_revision = cancel_navigation_point(world, actor)?;
    let t = Target {
        request,
        actor: actor_owner,
        target: target_owner,
        settings,
        phase: NavigationTargetPhase::Following,
        started_tick: world.tick(),
        was_passage_owned: false,
        sample: None,
        issued_goal: None,
        issued_revision,
        last_update_tick: None,
        updates: 0,
    };
    let state = world.resource_mut::<Targets>().unwrap();
    state.serial = request;
    state.actors.insert(actor.into(), t);
    Ok(request)
}
/// Observe target intent separately from the follower's most recent point request.
pub fn inspect_navigation_target(
    world: &EngineWorld,
    actor: &str,
) -> Result<Option<NavigationTargetObservation>, String> {
    let Some(t) = current(world, actor) else {
        return Ok(None);
    };
    Ok(Some(NavigationTargetObservation {
        request: t.request,
        actor: t.actor.clone(),
        target: t.target.clone(),
        phase: t.phase,
        sampled_point: t.sample.as_ref().map(|s| s.point),
        issued_goal: t.issued_goal,
        last_update_tick: t.last_update_tick,
        updates: t.updates,
        waiting_for_passage: t.phase.owns() && passage_owned(world, actor)?,
    }))
}
pub(super) fn release_control(world: &mut EngineWorld, actor: &str) -> Result<(), String> {
    if current(world, actor).is_some_and(|t| t.phase.owns()) {
        world
            .resource_mut::<Targets>()
            .unwrap()
            .actors
            .get_mut(actor)
            .unwrap()
            .phase = NavigationTargetPhase::Cancelled;
    }
    Ok(())
}
pub(super) fn owns(world: &EngineWorld, actor: &str) -> bool {
    current(world, actor).is_some_and(|t| t.phase.owns())
}
pub(super) fn sample_request(world: &EngineWorld, actor: &str) -> Option<u64> {
    current(world, actor).map(|t| t.request)
}
pub struct PhysicsNavigationTargetsPlugin;
impl Plugin for PhysicsNavigationTargetsPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        let has_system = |name: &str| {
            b.catalog()["systems"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["name"] == name))
        };
        if !has_system("navigation.follow") {
            return Err(
                "Install PhysicsNavigationPlugin before PhysicsNavigationTargetsPlugin".into(),
            );
        }
        let passages = has_system("navigation.passage_routes.prepare");
        let behavior = has_system("features.behavior");
        b.register_component::<NavigationTargetSettings>(NAVIGATION_TARGET_SETTINGS, json!({
            "requires":[NAV_AGENT],
            "fields": {"offset":"world float3 from target origin", "stopping_distance":"0.01..2 metres", "resume_distance":"greater than stopping_distance, <=10 metres", "movement_threshold":"0.001..100 metres", "update_interval":"1..3600 simulation ticks"},
            "contract":{"control":"follow_navigation_target / inspect_navigation_target; move_navigation_to or cancel_navigation releases target mode", "lifetime":"capture only on explicit follow; target replacement never rebinds", "budget":"8 destination updates per tick, rotating actor order", "passages":"sample latest point while owned; update after clearance", "save":"restore captured target and samples without issuing commands"}
        }), validate_settings)?;
        b.register_resource(
            NAVIGATION_TARGETS,
            Targets::default(),
            validation::validate_state,
        )?;
        b.register_resource_clock_fields::<Targets>(
            NAVIGATION_TARGETS,
            engine_core::ClockFields::new(&[
                "/prepared_tick",
                "/actors/*/started_tick",
                "/actors/*/sample/tick",
                "/actors/*/last_update_tick",
            ]),
        )?;
        let mut system =
            SystemDescriptor::new("navigation.targets.prepare").before("navigation.follow");
        if passages {
            system = system.before("navigation.passage_routes.prepare");
        }
        if behavior {
            system = system.after("features.behavior");
        }
        b.add_system(system, target_runtime::prepare)?;
        b.add_restore_validator(validation::validate_world);
        Ok(())
    }
}
