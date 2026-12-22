//! Freeze binding lookup before follow; release/acknowledge only after physics.
use super::*;
pub(super) fn refresh(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<NavigationPassageRoute>() {
        let state = world.resource::<Routes>().unwrap();
        if state.cache.is_empty() && state.portals.is_empty() {
            return Ok(());
        }
        let state = world.resource_mut::<Routes>().unwrap();
        state.cache.clear();
        state.portals.clear();
        return Ok(());
    }
    let mut cache = BTreeMap::new();
    let mut portals: BTreeMap<String, BTreeMap<String, (String, usize)>> = BTreeMap::new();
    for id in world.query::<NavigationPassageRoute>() {
        let owner = world.entity_lifetime(&id).ok_or("Binding owner missing")?;
        let source = world
            .get::<NavigationPassage>(&id)
            .ok_or("Route binding requires a passage")?
            .clone();
        let binding = world.get::<NavigationPassageRoute>(&id).unwrap().clone();
        let mesh = world
            .get::<NavigationMesh>(&source.mesh)
            .ok_or("Binding mesh missing")?;
        let old = world.resource::<Routes>().unwrap().cache.get(&id);
        let (mesh_cache, bound) = if let Some((old_mesh, old)) = old.filter(|(m, b)| {
            m.as_ref() == mesh && b.owner == owner && b.source == source && b.binding == binding
        }) {
            (old_mesh.clone(), old.clone())
        } else {
            (
                Arc::new(mesh.clone()),
                resolve(owner, source, binding, mesh)?,
            )
        };
        for side in 0..2 {
            if portals
                .entry(bound.source.mesh.clone())
                .or_default()
                .insert(bound.binding.portals[side].clone(), (id.clone(), side))
                .is_some()
            {
                return Err("A portal cannot belong to two passages".into());
            }
        }
        cache.insert(id, (mesh_cache, bound));
    }
    let state = world.resource_mut::<Routes>().unwrap();
    state.cache = cache;
    state.portals = portals;
    Ok(())
}
pub(super) fn prepare(world: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    refresh(world, c)?;
    if world.resource::<Routes>().unwrap().trips.is_empty() {
        return Ok(());
    }
    let trips = world.resource::<Routes>().unwrap().trips.clone();
    for (id, mut t) in trips {
        if !live(world, &t.actor) {
            continue;
        }
        if let Some(a) = &t.active {
            if !source_live(world, &a.selection) {
                cancel_navigation_passage(world, &a.ticket)?;
            }
        } else if let Some(s) = t.pending.clone() {
            if !source_live(world, &s) {
                t.pending = None;
                t.stopped =
                    Some("Selected passage is unavailable; submit a new move request".into());
                set_navigation_destination(world, &id, None)?;
            } else {
                let agent = world
                    .get::<NavigationAgent>(&id)
                    .ok_or("Trip actor lost navigation")?;
                let nav = world
                    .get::<NavigationAgentState>(&id)
                    .ok_or("Trip actor lost state")?;
                if nav.request.revision != nav.request.sampled_revision
                    || nav.settings.as_ref() != Some(agent)
                    || nav.obstacles != obstacles::sample(world, &agent.mesh)?
                {
                    // Let the accepted planner replace a stale pending corridor first.
                    continue;
                }
                let p = world.resource::<Passages>().unwrap();
                let pool = p.pools.iter().find(|p| p.owner == s.bound.owner);
                let occupied_slots = pool.map_or(usize::MAX, |pool| {
                    p.requests
                        .values()
                        .filter(|r| {
                            r.pool == pool.id
                                && r.observation.side == s.side
                                && !r.observation.phase.terminal()
                        })
                        .count()
                });
                if occupied_slots < s.bound.source.ends[s.side].waiting.len()
                    && p.requests.len() < MAX_NAVIGATION_AGENTS
                {
                    match controls::request_for_route(
                        world,
                        &id,
                        &s.bound.owner.entity_id,
                        s.side,
                        t.goal,
                    ) {
                        Ok(ticket) => {
                            t.active = Some(Active {
                                selection: s,
                                ticket,
                            });
                            t.pending = None;
                            t.admissions = t
                                .admissions
                                .checked_add(1)
                                .filter(|n| *n <= engine_core::MAX_TICK)
                                .ok_or("Passage admission counter exhausted")?;
                        }
                        Err(error) => {
                            t.pending = None;
                            t.stopped = Some(error.chars().take(1024).collect());
                            set_navigation_destination(world, &id, None)?;
                        }
                    }
                }
            }
        }
        world.resource_mut::<Routes>().unwrap().trips.insert(id, t);
    }
    Ok(())
}
pub(super) fn complete(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if world.resource::<Routes>().unwrap().trips.is_empty() {
        return Ok(());
    }
    let trips = world.resource::<Routes>().unwrap().trips.clone();
    for (id, mut t) in trips {
        if let Some(a) = t.active.clone() {
            let o = inspect_navigation_passage(world, &a.ticket)?
                .ok_or("Automatic passage receipt missing")?;
            if o.phase.terminal() {
                controls::take_for_route(world, &a.ticket)?;
                t.active = None;
                if live(world, &t.actor) {
                    if t.deferred {
                        set_navigation_destination(world, &id, t.goal)?;
                        t.deferred = false;
                    } else if o.phase == NavigationPassagePhase::Completed {
                        t.completed += 1;
                        // Explicit passage completion already submitted the original goal.
                    } else {
                        t.stopped = Some(
                            "Passage was cancelled externally; submit a new move request".into(),
                        );
                        set_navigation_destination(world, &id, None)?;
                    }
                }
            }
        }
        if !live(world, &t.actor) && t.active.is_none() {
            world.resource_mut::<Routes>().unwrap().trips.remove(&id);
        } else {
            world.resource_mut::<Routes>().unwrap().trips.insert(id, t);
        }
    }
    Ok(())
}
/// Runs after route planning and cursor advancement, before physical submission.
/// The gate protects the very first planned tick; admission is next boundary.
pub(in crate::navigation) fn sample(
    world: &mut EngineWorld,
    id: &str,
    agent: &NavigationAgent,
    state: &NavigationAgentState,
    radius: f32,
    tick: u64,
) -> Result<Option<Vec<NavigationPassageGate>>, String> {
    let Some(routes) = world.resource::<Routes>() else {
        return Ok(None);
    };
    if routes.trips.get(id).is_some_and(|t| !live(world, &t.actor)) {
        return Ok(None);
    }
    let relevant = routes
        .cache
        .values()
        .any(|(_, b)| b.source.mesh == agent.mesh);
    if !relevant && !routes.trips.contains_key(id) {
        return Ok(None);
    }
    // Explicit users keep their separate control contract; their own passage gate
    // remains active. Automatic ownership starts only through normal navigation.
    if owns(world, id) && trip(world, id).is_none_or(|t| t.active.is_none()) {
        return Ok(None);
    }
    if agent.traversal {
        return Err("Route passage bindings support walking-only followers".into());
    }
    let mut t = trip(world, id)
        .cloned()
        .map(Ok)
        .unwrap_or_else(|| fresh(world, id))?;
    let mut guards = Vec::new();
    let mut selection = None;
    if let Some(route) = state
        .route
        .as_ref()
        .filter(|r| r.status == engine_features::NavigationRouteStatus::Found)
    {
        let routes = world.resource::<Routes>().unwrap();
        for (index, portal) in route
            .portals
            .iter()
            .enumerate()
            .skip(state.waypoint.saturating_sub(1))
        {
            let Some((passage, side)) = routes.portals.get(&agent.mesh).and_then(|p| p.get(portal))
            else {
                continue;
            };
            let bound = &routes.cache[passage].1;
            if route.regions[index] != bound.outside[*side] {
                continue;
            }
            if t.active
                .as_ref()
                .is_some_and(|a| a.selection.bound.owner == bound.owner)
            {
                continue;
            }
            if guards.iter().any(|g: &Guard| g.owner == bound.owner) {
                continue;
            }
            guards.push(Guard {
                owner: bound.owner.clone(),
                portal: portal.clone(),
                side: *side,
                gate: gate_for(&bound.source, *side, radius),
            });
            if selection.is_none() {
                selection = Some(Selection {
                    bound: bound.clone(),
                    side: *side,
                });
            }
        }
    }
    if t.active.is_none() && t.stopped.is_none() {
        // Fresh requests invalidate pending selections; subsequent samples track
        // the actual accepted corridor, including dynamic closure replanning.
        t.pending = selection;
    }
    if !t.deferred {
        t.request.sampled_revision = t.request.revision;
    }
    t.guards = guards;
    t.sample_tick = Some(tick);
    let result = t.guards.iter().map(|g| g.gate.clone()).collect();
    world
        .resource_mut::<Routes>()
        .unwrap()
        .trips
        .insert(id.into(), t);
    Ok(Some(result))
}
fn validate_bound(world: &EngineWorld, b: &BoundSource) -> Result<(), String> {
    world.validate_entity_lifetime_history(&b.owner)?;
    let mesh = world
        .get::<NavigationMesh>(&b.source.mesh)
        .ok_or("Captured binding mesh missing")?;
    if world
        .resource::<Routes>()
        .unwrap()
        .cache
        .values()
        .any(|(m, c)| m.as_ref() == mesh && c == b)
    {
        return Ok(());
    }
    if resolve(b.owner.clone(), b.source.clone(), b.binding.clone(), mesh)? != *b {
        return Err("Captured binding topology mismatch".into());
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let routes = world
        .resource::<Routes>()
        .ok_or("Route passage state missing")?;
    validate_state(routes)?;
    // Validate authored wiring even when nobody is moving.
    let mut occupied = BTreeSet::new();
    if world.has_component_type::<NavigationPassageRoute>() {
        for (view, binding) in world.iter_views_with::<NavigationPassageRoute>() {
            let id = view.id();
            let source = view
                .get::<NavigationPassage>()
                .ok_or("Binding requires passage component")?;
            let mesh = world
                .get::<NavigationMesh>(&source.mesh)
                .ok_or("Binding mesh missing")?;
            let owner = world.entity_lifetime(id).unwrap();
            if !routes.cache.get(id).is_some_and(|(m, b)| {
                m.as_ref() == mesh
                    && b.source == *source
                    && b.binding == *binding
                    && b.owner == owner
            }) {
                resolve(owner, source.clone(), binding.clone(), mesh)?;
            }
            for p in &binding.portals {
                if !occupied.insert((source.mesh.clone(), p.clone())) {
                    return Err("Duplicate passage portal binding".into());
                }
            }
        }
    }
    if !occupied.is_empty() {
        let bound_meshes: BTreeSet<_> = occupied.iter().map(|(mesh, _)| mesh.as_str()).collect();
        if world.has_component_type::<NavigationAgent>() {
            for (view, a) in world.iter_views_with::<NavigationAgent>() {
                if bound_meshes.contains(a.mesh.as_str())
                    && (a.traversal
                        || view
                            .get::<NavigationAgentState>()
                            .is_some_and(|s| s.obstacles.iter().any(|o| o.carve)))
                {
                    return Err("Route passage bindings require walking and stable portal topology; carving/traversal is unsupported".into());
                }
            }
        }
        if world.has_component_type::<NavigationObstacle>() {
            for (_, o) in world.iter::<NavigationObstacle>() {
                if bound_meshes.contains(o.mesh.as_str()) && o.enabled && o.carve {
                    return Err("Carving cannot change a route-bound mesh's portal topology".into());
                }
            }
        }
    }
    for (id, p) in &world.resource::<Passages>().unwrap().requests {
        if p.automatic
            && !routes.trips.get(id).is_some_and(|t| {
                t.active
                    .as_ref()
                    .is_some_and(|a| a.ticket == p.observation.request)
            })
        {
            return Err("Automatic passage receipt has no logical owner".into());
        }
    }
    if world.has_component_type::<NavigationAgentState>() {
        for (id, state) in world.iter::<NavigationAgentState>() {
            if let Some(sample) = state.sample.as_ref()
                && sample.route_passage_gates.is_some()
                && !routes
                    .trips
                    .get(id)
                    .is_some_and(|t| live(world, &t.actor) && t.sample_tick == Some(sample.tick))
            {
                return Err("Managed navigation sample has no logical trip".into());
            }
        }
    }
    for (id, t) in &routes.trips {
        world.validate_entity_lifetime_history(&t.actor)?;
        if t.sample_tick.is_some_and(|tick| tick >= world.tick())
            || t.request
                .submitted_tick
                .is_some_and(|tick| tick > world.tick())
        {
            return Err("Route passage clock is ahead of world".into());
        }
        if t.request.revision == 0
            && (t.request.kind.is_some() || t.request.submitted_tick.is_some())
            || t.request.revision > 0
                && (t.request.kind.is_none() || t.request.submitted_tick.is_none())
        {
            return Err("Logical request identity is incomplete".into());
        }
        for s in t
            .pending
            .iter()
            .chain(t.active.iter().map(|a| &a.selection))
        {
            validate_bound(world, &s.bound)?;
            if live(world, &s.bound.owner)
                && (world
                    .get::<NavigationPassage>(&s.bound.owner.entity_id)
                    .is_some_and(|p| p != &s.bound.source)
                    || world
                        .get::<NavigationPassageRoute>(&s.bound.owner.entity_id)
                        .is_some_and(|b| b != &s.bound.binding))
            {
                return Err(
                    "Finish or cancel bound passage travel before editing its captured wiring"
                        .into(),
                );
            }
        }
        if let Some(a) = &t.active {
            let p = world
                .resource::<Passages>()
                .unwrap()
                .requests
                .get(id)
                .ok_or("Automatic ticket has no passage request")?;
            if !p.automatic
                || p.observation.request != a.ticket
                || p.observation.actor != t.actor
                || p.observation.passage != a.selection.bound.owner
                || p.observation.side != a.selection.side
                || (!t.deferred && p.goal != t.goal)
            {
                return Err("Logical trip and passage ticket disagree".into());
            }
        }
        if !live(world, &t.actor) {
            continue;
        }
        let nav = world
            .get::<NavigationAgentState>(id)
            .ok_or("Trip actor lost navigation state")?;
        let agent = world
            .get::<NavigationAgent>(id)
            .ok_or("Trip actor lost navigation")?;
        if agent.traversal {
            return Err("Route passage actor must remain walking-only".into());
        }
        if t.active.is_none()
            && agent.destination != if t.stopped.is_some() { None } else { t.goal }
        {
            return Err("Use normal navigation controls to change a route-managed goal".into());
        }
        let sampled = nav.sample.as_ref();
        if t.sample_tick.is_some() && sampled.map(|s| s.tick) != t.sample_tick {
            return Err("Route passage sample clock differs from navigation".into());
        }
        if let Some(sample) = sampled.filter(|s| Some(s.tick) == t.sample_tick) {
            if sample.route_passage_gates
                != Some(t.guards.iter().map(|g| g.gate.clone()).collect::<Vec<_>>())
            {
                return Err("Saved route gates differ from navigation intent".into());
            }
            for g in &t.guards {
                world.validate_entity_lifetime_history(&g.owner)?;
                let route = nav.route.as_ref().ok_or("Route gate without corridor")?;
                let mesh = world
                    .get::<NavigationMesh>(&agent.mesh)
                    .ok_or("Route gate mesh missing")?;
                let portal = mesh
                    .portals
                    .get(&g.portal)
                    .ok_or("Route gate portal missing")?;
                let index = route
                    .portals
                    .iter()
                    .position(|p| p == &g.portal)
                    .ok_or("Route gate is absent from corridor")?;
                let axis = g.gate.axis as usize;
                let plane = portal.endpoints[0][axis];
                let margin = 0.0001_f32.max(plane.abs() * f32::EPSILON * 4.);
                if g.gate.radius != route.request.profile.radius
                    || g.gate.direction != sign(g.side)
                    || g.gate.boundary != plane - sign(g.side) * (g.gate.radius + margin)
                    || (portal.endpoints[1][axis] - plane).abs() > 0.001
                    || mesh.regions[&route.regions[index]]
                        .vertices
                        .iter()
                        .any(|p| (p[axis] - plane) * sign(g.side) > 0.001)
                {
                    return Err("Route gate does not protect its recorded portal entry".into());
                }
            }
        }
        if let Some(s) = &t.pending
            && !t.guards.iter().any(|g| {
                g.owner == s.bound.owner
                    && g.side == s.side
                    && g.portal == s.bound.binding.portals[s.side]
            })
        {
            return Err("Pending passage selection has no sampled entry gate".into());
        }
    }
    Ok(())
}
