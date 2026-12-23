//! Opt-in physical passage coordination over the core FIFO reservation ledger.
use super::*;
#[path = "navigation_passage_routes.rs"]
mod routes;
pub use routes::{
    NAVIGATION_PASSAGE_ROUTE, NAVIGATION_PASSAGE_ROUTES, NavigationPassageRoute,
    NavigationPassageRouteObservation, inspect_navigation_passage_route,
};
pub(super) use routes::{
    control as route_control, observation as route_observation, sample as route_sample,
};
#[path = "navigation_passage_controls.rs"]
mod controls;
#[path = "navigation_passage_runtime.rs"]
mod runtime;
pub use controls::{
    cancel_navigation_passage, inspect_navigation_passage, request_navigation_passage,
    retire_navigation_passage, retry_navigation_passage, take_navigation_passage,
};
use controls::{finish, issue};
use engine_core::{
    TickContext,
    deferred_commands::EntityLifetime,
    reservations::{ReservationId, ReservationPoolId, ReservationStatus},
    scopes::ScopeId,
};
use runtime::{complete, occupied, pool_live, prepare, synchronize, validate_world};

pub const NAVIGATION_PASSAGE: &str = "engine.navigation_passage@1";
pub const NAVIGATION_PASSAGES: &str = "engine.navigation_passages@1";
pub const MAX_NAVIGATION_PASSAGES: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPassageEnd {
    pub entry: [f32; 3],
    pub exit: [f32; 3],
    pub waiting: Vec<[f32; 3]>,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPassage {
    pub mesh: String,
    /// World X (0) or Z (2). Side zero approaches the minimum plane.
    pub axis: u8,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub ends: [NavigationPassageEnd; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPassageGate {
    pub axis: u8,
    pub boundary: f32,
    pub direction: f32,
    pub radius: f32,
}
impl NavigationPassageGate {
    pub(super) fn apply(&self, start: [f32; 3], motion: [f32; 3]) -> Result<[f32; 3], String> {
        if !self.radius.is_finite()
            || !(0.001..=1000.).contains(&self.radius)
            || !matches!(self.axis, 0 | 2)
            || !self.boundary.is_finite()
            || self.boundary.abs() > 101001.
            || !matches!(self.direction, -1. | 1.)
        {
            return Err("Invalid sampled passage gate".into());
        }
        let axis = self.axis as usize;
        // Stop the whole displacement, preserving the candidate's convex corridor.
        // External pushes/teleports remain physics/game authority, not gate authority.
        Ok(
            if motion[axis] * self.direction > 0.
                && (start[axis] + motion[axis] - self.boundary) * self.direction > 0.
            {
                [0.; 3]
            } else {
                motion
            },
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationPassagePhase {
    Waiting,
    Approaching,
    Crossing,
    Clearing,
    Completed,
    Cancelled,
}
impl NavigationPassagePhase {
    fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPassageObservation {
    pub request: ReservationId,
    pub actor: EntityLifetime,
    pub passage: EntityLifetime,
    pub side: usize,
    pub waiting_slot: usize,
    pub phase: NavigationPassagePhase,
    pub withdrawn: bool,
    pub blocked: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pool {
    owner: EntityLifetime,
    source: NavigationPassage,
    id: ReservationPoolId,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    automatic: bool,
    observation: NavigationPassageObservation,
    pool: ReservationPoolId,
    scope: ScopeId,
    goal: Option<[f32; 3]>,
    issued_target: Option<[f32; 3]>,
    gate: Option<NavigationPassageGate>,
    sampled_tick: Option<u64>,
    sampled_gate: Option<NavigationPassageGate>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Passages {
    pools: Vec<Pool>,
    requests: BTreeMap<String, Request>,
}
fn sign(side: usize) -> f32 {
    if side == 0 { 1. } else { -1. }
}
fn boundary(source: &NavigationPassage, side: usize) -> f32 {
    if side == 0 {
        source.min[source.axis as usize]
    } else {
        source.max[source.axis as usize]
    }
}
fn outside(source: &NavigationPassage, side: usize, foot: [f32; 3], radius: f32) -> bool {
    (foot[source.axis as usize] - boundary(source, side)) * sign(side) < -radius
}
fn gate_for(source: &NavigationPassage, side: usize, radius: f32) -> NavigationPassageGate {
    let plane = boundary(source, side);
    let margin = 0.0001_f32.max(plane.abs() * f32::EPSILON * 4.);
    NavigationPassageGate {
        axis: source.axis,
        boundary: plane - sign(side) * (radius + margin),
        direction: sign(side),
        radius,
    }
}
fn validate_source(source: &NavigationPassage) -> Result<(), String> {
    if !canonical_id(&source.mesh)
        || !matches!(source.axis, 0 | 2)
        || !finite_point(&source.min)
        || !finite_point(&source.max)
        || (0..3).any(|i| source.min[i] >= source.max[i])
    {
        return Err(
            "Passage requires a mesh UUID, X/Z axis and finite nonempty world bounds".into(),
        );
    }
    for (side, end) in source.ends.iter().enumerate() {
        if end.waiting.is_empty()
            || end.waiting.len() > 32
            || [end.entry, end.exit]
                .into_iter()
                .chain(end.waiting.iter().copied())
                .any(|p| !finite_point(&p) || !outside(source, side, p, 0.))
        {
            return Err("Passage ends require entry/exit and 1..32 waiting points outside their own boundary".into());
        }
        for (i, point) in end.waiting.iter().enumerate() {
            if end.waiting[..i].contains(point) {
                return Err("Passage waiting positions must be distinct".into());
            }
        }
    }
    Ok(())
}
fn validate_state(state: &Passages) -> Result<(), String> {
    if state.pools.len() > MAX_NAVIGATION_PASSAGES
        || state.requests.len() > MAX_NAVIGATION_AGENTS
        || crate::json_exceeds_limit(state, 1024 * 1024)?
    {
        return Err("Passage state exceeds 16 pools, 128 requests or 1 MiB".into());
    }
    for (i, p) in state.pools.iter().enumerate() {
        validate_source(&p.source)?;
        if state.pools[..i]
            .iter()
            .any(|other| other.id == p.id || other.owner == p.owner)
        {
            return Err("Duplicate passage pool or owner incarnation".into());
        }
    }
    for (id, r) in &state.requests {
        let o = &r.observation;
        let p = state
            .pools
            .iter()
            .find(|p| p.id == r.pool)
            .ok_or("Passage request has no captured pool")?;
        if id != &o.actor.entity_id
            || !canonical_id(id)
            || o.passage != p.owner
            || o.side > 1
            || o.waiting_slot >= p.source.ends[o.side].waiting.len()
            || r.goal.is_some_and(|p| !finite_point(&p))
            || r.issued_target.is_some_and(|p| !finite_point(&p))
            || (o.phase == NavigationPassagePhase::Completed && o.withdrawn)
            || (o.phase == NavigationPassagePhase::Cancelled && !o.withdrawn)
            || (!o.phase.terminal() && (o.phase == NavigationPassagePhase::Clearing) != o.withdrawn)
            || (o.phase.terminal() && (r.gate.is_some() || o.blocked))
        {
            return Err("Invalid passage request state".into());
        }
        if r.sampled_tick
            .is_some_and(|tick| tick > engine_core::MAX_TICK)
            || (r.sampled_tick.is_none() && r.sampled_gate.is_some())
        {
            return Err("Invalid passage sampling clock".into());
        }
        for g in r.sampled_gate.iter().chain(r.gate.iter()) {
            g.apply([0.; 3], [0.; 3])?;
            if g != &gate_for(&p.source, o.side, g.radius) {
                return Err("Passage gate differs from captured side".into());
            }
        }
        if !o.phase.terminal()
            && state.requests.values().any(|other| {
                other.observation.request != o.request
                    && !other.observation.phase.terminal()
                    && other.pool == r.pool
                    && other.observation.side == o.side
                    && other.observation.waiting_slot == o.waiting_slot
            })
        {
            return Err("Passage waiting slot has multiple owners".into());
        }
    }
    Ok(())
}
fn live(world: &EngineWorld, owner: &EntityLifetime) -> bool {
    world.entity_lifetime(&owner.entity_id).as_ref() == Some(owner)
}
pub(super) fn owns(world: &EngineWorld, id: &str) -> bool {
    world
        .resource::<Passages>()
        .and_then(|s| s.requests.get(id))
        .is_some_and(|r| !r.observation.phase.terminal() && live(world, &r.observation.actor))
}
pub(super) fn sampled_gate(
    world: &mut EngineWorld,
    id: &str,
    tick: u64,
) -> Option<NavigationPassageGate> {
    if !owns(world, id) {
        return None;
    }
    let r = world
        .resource_mut::<Passages>()
        .unwrap()
        .requests
        .get_mut(id)
        .unwrap();
    r.sampled_tick = Some(tick);
    r.sampled_gate = r.gate.clone();
    r.gate.clone()
}

pub struct PhysicsNavigationPassagesPlugin;
impl Plugin for PhysicsNavigationPassagesPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        let catalog = b.catalog();
        if catalog["resources"]
            .get(engine_core::reservations::RESERVATIONS)
            .is_none()
            || !catalog["systems"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["name"] == "navigation.follow"))
        {
            return Err("Install OwnershipScopesPlugin, ReservationsPlugin and PhysicsNavigationPlugin before PhysicsNavigationPassagesPlugin".into());
        }
        b.register_component::<NavigationPassage>(
            NAVIGATION_PASSAGE,
            json!({
                "entity_references": ["/mesh"],
                "scene_limit": MAX_NAVIGATION_PASSAGES,
                "fields": {
                    "mesh": {"type": "entity_id", "requires": [NAVIGATION_MESH]},
                    "axis": "0 world-X or 2 world-Z",
                    "min": "world occupied AABB minimum",
                    "max": "world occupied AABB maximum",
                    "ends": "two {entry,exit,waiting:[1..32 world-foot points]}; side0 below min, side1 above max"
                },
                "contract": {
                    "capacity": 1,
                    "admission": "existing scope-owned FIFO reservations",
                    "control": "request/cancel/retry/take_navigation_passage; one actor request until acknowledged",
                    "cancel_inside": "clear exit before releasing; blocked exit retains capacity",
                    "movement": "navigation intent and sampled entry gate; physics owns transforms",
                    "restore": "validate only; never grant or restart"
                }
            }),
            validate_source,
        )?;
        b.model_registry_mut().register_scene_validator(
            "engine.physics.navigation_passages@1",
            |scene| {
                let mut diagnostics = Vec::new();
                let mut count = 0;
                for (id, entity) in &scene.entities {
                    let Some(value) = entity.components.get(NAVIGATION_PASSAGE) else {
                        continue;
                    };
                    count += 1;
                    if let Ok(passage) =
                        <NavigationPassage as serde::Deserialize>::deserialize(value)
                        && !scene
                            .entities
                            .get(&passage.mesh)
                            .is_some_and(|e| e.components.contains_key(NAVIGATION_MESH))
                    {
                        diagnostics.push(engine_model::Diagnostic::new(
                            "navigation_passage_mesh",
                            format!("/entities/{id}/components/{NAVIGATION_PASSAGE}/mesh"),
                            "Passage requires a navigation mesh entity",
                        ));
                    }
                }
                if count > MAX_NAVIGATION_PASSAGES {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "navigation_passage_capacity",
                        "/entities",
                        "At most 16 navigation passages",
                    ));
                }
                diagnostics
            },
        )?;
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "engine.physics.navigation_passages@1",
                &[],
                &[(&[NAVIGATION_PASSAGE], &[NAVIGATION_PASSAGE])],
                Some(&[NAVIGATION_PASSAGE]),
            )?;
        b.model_registry_mut()
            .declare_builtin_scene_validator_watch(
                "engine.physics.navigation_passages@1",
                &[NAVIGATION_PASSAGE],
                &[],
                false,
                false,
            )?;
        b.register_resource(NAVIGATION_PASSAGES, Passages::default(), validate_state)?;
        b.register_resource_clock_fields::<Passages>(
            NAVIGATION_PASSAGES,
            engine_core::ClockFields::new(&["/requests/*/sampled_tick"]),
        )?;
        b.add_startup_system(
            SystemDescriptor::new("navigation.passages.initialize").after("navigation.initialize"),
            synchronize,
        )?;
        b.add_reconcile_system(
            SystemDescriptor::new("navigation.passages.reconcile").after("navigation.reconcile"),
            synchronize,
        )?;
        let mut preparation =
            SystemDescriptor::new("navigation.passages.prepare").before("navigation.follow");
        if b.catalog()["systems"].as_array().is_some_and(|systems| {
            systems
                .iter()
                .any(|system| system["name"] == "features.behavior")
        }) {
            preparation = preparation.after("features.behavior");
        }
        b.add_system(preparation, prepare)?;
        b.add_system(
            SystemDescriptor::new("navigation.passages.complete").after("navigation.complete"),
            complete,
        )?;
        b.add_restore_validator(validate_world);
        routes::register(b)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entry_gates_stop_fast_crossings_and_allow_retreat_on_both_axes() {
        for axis in [0, 2] {
            for direction in [-1., 1.] {
                let gate = NavigationPassageGate {
                    axis,
                    boundary: direction * 2.,
                    direction,
                    radius: 0.4,
                };
                let mut start = [0.; 3];
                start[axis as usize] = gate.boundary - direction * 0.01;
                let mut forward = [0.; 3];
                forward[axis as usize] = direction * 100.;
                assert_eq!(gate.apply(start, forward).unwrap(), [0.; 3]);
                let retreat = forward.map(|v| -v);
                assert_eq!(gate.apply(start, retreat).unwrap(), retreat);
                let mut tangent = [0.; 3];
                tangent[2 - axis as usize] = 1.;
                assert_eq!(gate.apply(start, tangent).unwrap(), tangent);
            }
        }
    }
    #[test]
    fn guard_margin_stays_conservative_at_large_world_coordinates() {
        let dummy = NavigationPassageEnd {
            entry: [0.; 3],
            exit: [0.; 3],
            waiting: vec![],
        };
        for plane in [-99990., 0., 99990.] {
            let source = NavigationPassage {
                mesh: String::new(),
                axis: 0,
                min: [plane, 0., -1.],
                max: [plane + 1., 2., 1.],
                ends: [dummy.clone(), dummy.clone()],
            };
            for side in [0, 1] {
                let gate = gate_for(&source, side, 0.42);
                assert!(
                    (gate.boundary + sign(side) * gate.radius - boundary(&source, side))
                        * sign(side)
                        < 0.
                );
            }
        }
    }
}
