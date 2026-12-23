//! Route-to-passage handoff. Logical requests outlive internal staging requests.
use super::*;
#[path = "navigation_passage_route_runtime.rs"]
mod runtime;
pub(in crate::navigation) use runtime::sample;
use runtime::{complete, validate_world};

pub const NAVIGATION_PASSAGE_ROUTE: &str = "engine.navigation_passage_route@1";
pub const NAVIGATION_PASSAGE_ROUTES: &str = "engine.navigation_passage_routes@1";

/// Attach to a passage. Each portal joins the shared interior to its own side.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPassageRoute {
    pub portals: [String; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundSource {
    owner: EntityLifetime,
    source: NavigationPassage,
    binding: NavigationPassageRoute,
    outside: [String; 2],
    inside: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    bound: BoundSource,
    side: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Active {
    selection: Selection,
    ticket: ReservationId,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Guard {
    owner: EntityLifetime,
    portal: String,
    side: usize,
    gate: NavigationPassageGate,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trip {
    actor: EntityLifetime,
    goal: Option<[f32; 3]>,
    request: NavigationRequestState,
    pending: Option<Selection>,
    active: Option<Active>,
    /// A changed logical request waits for physical clearing before it is sampled.
    deferred: bool,
    stopped: Option<String>,
    admissions: u64,
    completed: u64,
    sample_tick: Option<u64>,
    guards: Vec<Guard>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Routes {
    trips: BTreeMap<String, Trip>,
    // Derived topology is rebuilt on cold restore, never checkpoint authority.
    #[serde(skip)]
    cache: BTreeMap<String, (Arc<NavigationMesh>, BoundSource)>,
    #[serde(skip)]
    portals: BTreeMap<String, BTreeMap<String, (String, usize)>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NavigationPassageRouteObservation {
    pub goal: Option<[f32; 3]>,
    pub request: NavigationRequestState,
    pub passage: Option<EntityLifetime>,
    pub ticket: Option<ReservationId>,
    pub phase: Option<NavigationPassagePhase>,
    pub waiting_for_capacity: bool,
    pub deferred: bool,
    pub stopped: Option<String>,
    pub admissions: u64,
    pub completed: u64,
}
fn validate_binding(b: &NavigationPassageRoute) -> Result<(), String> {
    if b.portals[0] == b.portals[1] || b.portals.iter().any(|p| !canonical_id(p)) {
        return Err("Route passage requires two distinct portal UUIDs".into());
    }
    Ok(())
}
fn resolve(
    owner: EntityLifetime,
    source: NavigationPassage,
    binding: NavigationPassageRoute,
    mesh: &NavigationMesh,
) -> Result<BoundSource, String> {
    validate_source(&source)?;
    validate_binding(&binding)?;
    let a = mesh
        .portals
        .get(&binding.portals[0])
        .ok_or("First passage portal missing")?;
    let b = mesh
        .portals
        .get(&binding.portals[1])
        .ok_or("Second passage portal missing")?;
    let common: Vec<_> = [&a.from, &a.to]
        .into_iter()
        .filter(|r| *r == &b.from || *r == &b.to)
        .collect();
    if common.len() != 1 || !a.bidirectional || !b.bidirectional {
        return Err("Passage portals require one shared interior and bidirectional travel".into());
    }
    let inside = common[0].clone();
    let outside = [a, b].map(|p| {
        if p.from == inside {
            p.to.clone()
        } else {
            p.from.clone()
        }
    });
    if outside[0] == outside[1]
        || mesh
            .portals
            .iter()
            .any(|(id, p)| (p.from == inside || p.to == inside) && !binding.portals.contains(id))
    {
        return Err(
            "Passage interior requires exactly two entrances and distinct outside regions".into(),
        );
    }
    let prepared = PreparedNavigation::from_mesh(mesh).map_err(|e| e.to_string())?;
    for (side, portal) in [a, b].into_iter().enumerate() {
        let axis = source.axis as usize;
        let plane = boundary(&source, side);
        if portal.endpoints.iter().any(|p| {
            p[axis] != plane
                || (0..3).any(|i| p[i] < source.min[i] - 0.001 || p[i] > source.max[i] + 0.001)
        }) || mesh.regions[&outside[side]]
            .vertices
            .iter()
            .any(|p| (p[axis] - plane) * sign(side) > 0.001)
        {
            return Err(
                "Passage portal and outside region must align with their entry boundary".into(),
            );
        }
        let end = &source.ends[side];
        for point in [end.entry, end.exit]
            .into_iter()
            .chain(end.waiting.iter().copied())
        {
            let p = prepared
                .project(
                    &NavigationQueryProfile {
                        radius: 0.001,
                        height: 0.002,
                        max_slope_degrees: 89.,
                    },
                    point,
                    0.001,
                    &BTreeSet::new(),
                )
                .map_err(|e| e.to_string())?;
            if p.projection.is_none_or(|p| p.region != outside[side]) {
                return Err(
                    "Passage entry/exit/waiting points must lie on their outside region".into(),
                );
            }
        }
    }
    if mesh.regions[&inside]
        .vertices
        .iter()
        .any(|p| (0..3).any(|i| p[i] < source.min[i] - 0.001 || p[i] > source.max[i] + 0.001))
    {
        return Err("Passage interior must fit within its occupancy bounds".into());
    }
    Ok(BoundSource {
        owner,
        source,
        binding,
        outside,
        inside,
    })
}
fn source_live(world: &EngineWorld, s: &Selection) -> bool {
    live(world, &s.bound.owner)
        && world.is_entity_active(&s.bound.owner.entity_id)
        && world.get::<NavigationPassage>(&s.bound.owner.entity_id) == Some(&s.bound.source)
        && world.get::<NavigationPassageRoute>(&s.bound.owner.entity_id) == Some(&s.bound.binding)
}
fn trip<'a>(world: &'a EngineWorld, id: &str) -> Option<&'a Trip> {
    world
        .resource::<Routes>()?
        .trips
        .get(id)
        .filter(|t| live(world, &t.actor))
}
pub(super) fn tracks(world: &EngineWorld, id: &str) -> bool {
    world.resource::<Routes>().is_some_and(|r| {
        r.trips.contains_key(id)
            || world.get::<NavigationAgent>(id).is_some_and(|a| {
                world.query::<NavigationPassageRoute>().iter().any(|p| {
                    world
                        .get::<NavigationPassage>(p)
                        .is_some_and(|p| p.mesh == a.mesh)
                })
            })
    })
}
fn fresh(world: &EngineWorld, id: &str) -> Result<Trip, String> {
    let state = world
        .get::<NavigationAgentState>(id)
        .ok_or("Initialize navigation before control")?;
    Ok(Trip {
        actor: world.entity_lifetime(id).ok_or("Actor missing")?,
        goal: world
            .get::<NavigationAgent>(id)
            .ok_or("Navigation agent missing")?
            .destination,
        request: state.request.clone(),
        pending: None,
        active: None,
        deferred: false,
        stopped: None,
        admissions: 0,
        completed: 0,
        sample_tick: None,
        guards: Vec::new(),
    })
}
/// Logical controls retain their identity while physical staging requests change.
pub(in crate::navigation) fn control(
    world: &mut EngineWorld,
    id: &str,
    goal: Option<[f32; 3]>,
) -> Result<Option<u64>, String> {
    let Some(routes) = world.resource::<Routes>() else {
        return Ok(None);
    };
    let Some(agent) = world.get::<NavigationAgent>(id) else {
        return Ok(None);
    };
    if !routes.trips.contains_key(id)
        && !world.query::<NavigationPassageRoute>().iter().any(|p| {
            world
                .get::<NavigationPassage>(p)
                .is_some_and(|p| p.mesh == agent.mesh)
        })
    {
        return Ok(None);
    }
    if routes.trips.get(id).is_some_and(|t| !live(world, &t.actor)) {
        return Err("Wait for old passage actor cleanup before reusing its ID".into());
    }
    if owns(world, id) && trip(world, id).is_none_or(|t| t.active.is_none()) {
        return Err("Explicit passage control still owns this actor".into());
    }
    let mut policy = agent.clone();
    policy.destination = goal;
    profile(world, id, &policy)?;
    let mut t = trip(world, id)
        .cloned()
        .map(Ok)
        .unwrap_or_else(|| fresh(world, id))?;
    let revision = t
        .request
        .revision
        .checked_add(1)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Logical navigation revision exhausted")?;
    if let Some(a) = &t.active {
        if goal == t.goal
            && goal.is_some()
            && !t.deferred
            && inspect_navigation_passage(world, &a.ticket)?.is_some_and(|o| !o.phase.terminal())
        {
            retry_navigation_passage(world, &a.ticket)?;
        } else {
            cancel_navigation_passage(world, &a.ticket)?;
            t.deferred = true;
        }
    } else {
        set_navigation_destination(world, id, goal)?;
        t.pending = None;
    }
    t.goal = goal;
    t.stopped = None;
    t.request.kind = Some(if goal.is_some() {
        NavigationRequestKind::MoveTo
    } else {
        NavigationRequestKind::Cancel
    });
    t.request.revision = revision;
    t.request.submitted_tick = Some(world.tick());
    world
        .resource_mut::<Routes>()
        .unwrap()
        .trips
        .insert(id.into(), t);
    Ok(Some(revision))
}
pub fn inspect_navigation_passage_route(
    world: &EngineWorld,
    id: &str,
) -> Result<Option<NavigationPassageRouteObservation>, String> {
    let Some(t) = trip(world, id) else {
        return Ok(None);
    };
    let observation = t
        .active
        .as_ref()
        .map(|a| inspect_navigation_passage(world, &a.ticket))
        .transpose()?
        .flatten();
    Ok(Some(NavigationPassageRouteObservation {
        goal: t.goal,
        request: t.request.clone(),
        passage: t
            .active
            .as_ref()
            .map(|a| a.selection.bound.owner.clone())
            .or_else(|| t.pending.as_ref().map(|s| s.bound.owner.clone())),
        ticket: t.active.as_ref().map(|a| a.ticket.clone()),
        phase: observation.map(|o| o.phase),
        waiting_for_capacity: t.pending.is_some(),
        deferred: t.deferred,
        stopped: t.stopped.clone(),
        admissions: t.admissions,
        completed: t.completed,
    }))
}
pub(in crate::navigation) fn observation(
    world: &EngineWorld,
    id: &str,
    mut o: NavigationRequestObservation,
) -> Result<NavigationRequestObservation, String> {
    let Some(t) = trip(world, id) else {
        return Ok(o);
    };
    o.kind = t.request.kind;
    o.revision = t.request.revision;
    o.sampled_revision = t.request.sampled_revision;
    o.submitted_tick = t.request.submitted_tick;
    o.destination = t.goal;
    o.pending = t.deferred || t.request.sampled_revision != t.request.revision || o.pending;
    if let Some(reason) = &t.stopped {
        o.status = NavigationStatus::Blocked;
        o.reason = reason.clone();
        o.pending = false;
    } else if let Some(a) = &t.active {
        let p = inspect_navigation_passage(world, &a.ticket)?
            .ok_or("Automatic passage receipt missing")?;
        o.status = if p.blocked {
            NavigationStatus::Blocked
        } else {
            NavigationStatus::Following
        };
        o.reason = format!(
            "Passage {:?}{}",
            p.phase,
            if t.deferred {
                "; deferred logical request"
            } else {
                ""
            }
        );
    } else if t.pending.is_some() {
        o.status = NavigationStatus::Pending;
        o.reason = "Waiting for passage admission capacity".into();
        o.pending = true;
    }
    Ok(o)
}
fn validate_state(r: &Routes) -> Result<(), String> {
    if r.trips.len() > MAX_NAVIGATION_AGENTS || crate::json_exceeds_limit(r, 2 * 1024 * 1024)? {
        return Err("Route passage state exceeds 128 actors or 2 MiB".into());
    }
    for (id, t) in &r.trips {
        if id != &t.actor.entity_id
            || !canonical_id(id)
            || t.goal.is_some_and(|p| !finite_point(&p))
            || (t.request.kind == Some(NavigationRequestKind::Cancel) && t.goal.is_some())
            || (t.request.kind == Some(NavigationRequestKind::MoveTo) && t.goal.is_none())
            || t.request.sampled_revision > t.request.revision
            || t.request.revision > engine_core::MAX_TICK
            || t.admissions > engine_core::MAX_TICK
            || t.completed > t.admissions
            || t.guards.len() > MAX_NAVIGATION_PASSAGES
            || (t.active.is_some() && t.pending.is_some())
            || (t.deferred && t.active.is_none())
            || t.stopped.as_ref().is_some_and(|s| s.len() > 1024)
            || t.sample_tick.is_none() && !t.guards.is_empty()
        {
            return Err("Invalid logical passage state".into());
        }
        for s in t
            .pending
            .iter()
            .chain(t.active.iter().map(|a| &a.selection))
        {
            if s.side > 1 {
                return Err("Invalid passage side".into());
            }
            validate_source(&s.bound.source)?;
            validate_binding(&s.bound.binding)?;
        }
        for g in &t.guards {
            if g.side > 1 || !canonical_id(&g.portal) {
                return Err("Invalid route gate".into());
            }
            g.gate.apply([0.; 3], [0.; 3])?;
        }
    }
    Ok(())
}
/// Resolve authored geometry without allocating a live owner or reservation.
fn authored_binding(
    scene: &engine_model::Scene,
    id: &str,
    value: &serde_json::Value,
) -> Result<BoundSource, String> {
    let entity = &scene.entities[id];
    let binding = serde::Deserialize::deserialize(value).map_err(|error| error.to_string())?;
    let source: NavigationPassage = serde_json::from_value(
        entity
            .components
            .get(NAVIGATION_PASSAGE)
            .ok_or("Binding requires passage component")?
            .clone(),
    )
    .map_err(|error| error.to_string())?;
    let mesh: NavigationMesh = serde_json::from_value(
        scene
            .entities
            .get(&source.mesh)
            .and_then(|entity| entity.components.get(NAVIGATION_MESH))
            .ok_or("Binding mesh missing")?
            .clone(),
    )
    .map_err(|error| error.to_string())?;
    // Only geometry is checked here. The synthetic incarnation is never saved or
    // published; runtime admission captures the real owner from EngineWorld.
    resolve(
        EntityLifetime {
            entity_id: id.into(),
            generation: 1,
        },
        source,
        binding,
        &mesh,
    )
}

fn validate_scene(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut portals = BTreeSet::new();
    for (id, entity) in &scene.entities {
        let Some(value) = entity.components.get(NAVIGATION_PASSAGE_ROUTE) else {
            continue;
        };
        let error = match authored_binding(scene, id, value) {
            Err(error) => Some(error),
            Ok(bound) => {
                if bound
                    .binding
                    .portals
                    .iter()
                    .any(|portal| !portals.insert((bound.source.mesh.clone(), portal.clone())))
                {
                    Some("A portal cannot belong to two passages".into())
                } else {
                    None
                }
            }
        };
        if let Some(error) = error {
            diagnostics.push(engine_model::Diagnostic::new(
                "navigation_passage_route",
                format!("/entities/{id}/components/{NAVIGATION_PASSAGE_ROUTE}"),
                error,
            ));
        }
    }
    let meshes: BTreeSet<_> = portals.iter().map(|(mesh, _)| mesh.clone()).collect();
    for (id, entity) in &scene.entities {
        let traversal = entity
            .components
            .get(NAV_AGENT)
            .and_then(|value| <NavigationAgent as serde::Deserialize>::deserialize(value).ok())
            .is_some_and(|agent| meshes.contains(&agent.mesh) && agent.traversal);
        let carving = entity
            .components
            .get(NAVIGATION_OBSTACLE)
            .and_then(|value| <NavigationObstacle as serde::Deserialize>::deserialize(value).ok())
            .is_some_and(|obstacle| {
                meshes.contains(&obstacle.mesh) && obstacle.enabled && obstacle.carve
            });
        if traversal || carving {
            diagnostics.push(engine_model::Diagnostic::new(
                "navigation_passage_route_topology",
                format!("/entities/{id}/components"),
                "Route bindings require walking and stable portals; use whole-region closure instead of carving",
            ));
        }
    }
    diagnostics
}

pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<NavigationPassageRoute>(
        NAVIGATION_PASSAGE_ROUTE,
        json!({
            "requires": [NAVIGATION_PASSAGE],
            "fields": {"portals": "two distinct portal UUIDs on this passage mesh; side0 minimum, side1 maximum"},
            "contract": {
                "control": "move_navigation_to / cancel_navigation; logical goal and identity survive staging",
                "bounds": "walking X/Z, stable bidirectional two-portal interior; no carving",
                "save": "restore validates without reacquiring tickets"
            }
        }),
        validate_binding,
    )?;
    b.model_registry_mut()
        .register_scene_validator("engine.physics.navigation_passage_routes@1", validate_scene)?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_reads(
            "engine.physics.navigation_passage_routes@1",
            &[],
            &[(
                &[NAVIGATION_PASSAGE_ROUTE],
                &[
                    NAVIGATION_PASSAGE_ROUTE,
                    NAVIGATION_PASSAGE,
                    NAVIGATION_MESH,
                    NAV_AGENT,
                    NAVIGATION_OBSTACLE,
                ],
            )],
            Some(&[NAVIGATION_PASSAGE_ROUTE]),
        )?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.physics.navigation_passage_routes@1",
            &[
                NAVIGATION_PASSAGE_ROUTE,
                NAVIGATION_PASSAGE,
                NAVIGATION_MESH,
                NAV_AGENT,
                NAVIGATION_OBSTACLE,
            ],
            &[],
            false,
            false,
        )?;
    b.register_resource(NAVIGATION_PASSAGE_ROUTES, Routes::default(), validate_state)?;
    b.register_resource_clock_fields::<Routes>(
        NAVIGATION_PASSAGE_ROUTES,
        engine_core::ClockFields::new(&["/trips/*/sample_tick", "/trips/*/request/submitted_tick"]),
    )?;
    b.add_startup_system(
        SystemDescriptor::new("navigation.passage_routes.initialize")
            .after("navigation.passages.initialize"),
        runtime::refresh,
    )?;
    b.add_reconcile_system(
        SystemDescriptor::new("navigation.passage_routes.reconcile")
            .after("navigation.passages.reconcile"),
        runtime::refresh,
    )?;
    let mut prepare = SystemDescriptor::new("navigation.passage_routes.prepare")
        .before("navigation.passages.prepare");
    if b.catalog()["systems"]
        .as_array()
        .is_some_and(|s| s.iter().any(|s| s["name"] == "features.behavior"))
    {
        prepare = prepare.after("features.behavior");
    }
    if b.catalog()["systems"].as_array().is_some_and(|systems| {
        systems
            .iter()
            .any(|system| system["name"] == "navigation.targets.prepare")
    }) {
        prepare = prepare.after("navigation.targets.prepare");
    }
    b.add_system(prepare, runtime::prepare)?;
    b.add_system(
        SystemDescriptor::new("navigation.passage_routes.complete")
            .after("navigation.passages.complete"),
        complete,
    )?;
    b.add_restore_validator(validate_world);
    Ok(())
}
