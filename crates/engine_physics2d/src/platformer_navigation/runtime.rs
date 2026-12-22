use super::*;
use crate::{CharacterController2d, CharacterMotor2d, RigidBody2d};
use PlatformerLinkKind2d as Kind;
use PlatformerPhase2d as Phase;
use PlatformerReason2d as Reason;
use engine_core::{MAX_TICK, TICK_HZ, TickContext, Transform};

fn transform(world: &EngineWorld, id: &str) -> Result<Transform, String> {
    crate::geometry::world_transform(
        world
            .get::<Transform>(id)
            .ok_or("Platformer transform missing")?,
        crate::geometry::parent(world, id)?,
    )
}
type CachedGraph = (PlatformerGraph2d, BTreeMap<String, PlatformerSurface2d>);

fn resolve_cached_graph<'a>(
    world: &EngineWorld,
    graph_id: &str,
    cache: &'a mut std::collections::HashMap<String, CachedGraph>,
) -> Result<&'a CachedGraph, String> {
    if !cache.contains_key(graph_id) {
        let graph = world
            .get::<PlatformerGraph2d>(graph_id)
            .ok_or("Platformer graph missing")?
            .clone();
        graph::validate(&graph)?;
        let surfaces = surfaces::resolve_live(world, &graph)?;
        for surface in surfaces.values() {
            surfaces::validate(surface)?;
        }
        cache.insert(graph_id.to_owned(), (graph, surfaces));
    }
    Ok(&cache[graph_id])
}
fn frame_with_cache(
    world: &EngineWorld,
    id: &str,
    cache: &mut std::collections::HashMap<String, CachedGraph>,
) -> Result<PlatformerFrame2d, String> {
    let agent = world
        .get::<PlatformerAgent2d>(id)
        .ok_or("Platformer agent missing")?
        .clone();
    validate_agent(&agent)?;
    let (graph, surfaces) = resolve_cached_graph(world, &agent.graph, cache)?;
    let controller = world
        .get::<CharacterController2d>(id)
        .ok_or("Platformer controller missing")?
        .clone();
    let motor = world
        .get::<CharacterMotor2d>(id)
        .ok_or("Platformer motor missing")?
        .clone();
    let pose = transform(world, id)?;
    if agent.speed > controller.max_speed || world.get::<crate::TopDownController2d>(id).is_some() {
        return Err("Platformer speed exceeds motor or conflicts with top-down authority".into());
    }
    let value = PlatformerFrame2d {
        graph: graph.clone(),
        agent,
        surfaces: surfaces.clone(),
        foot: [
            pose.translation[0],
            pose.translation[1] - pose.scale[1] * 0.5,
        ],
        radius: pose.scale[0] * 0.5 + controller.skin_width,
        height: pose.scale[1] + 2. * controller.skin_width,
        controller,
        motor,
    };
    validate_frame_cached(&value)?;
    Ok(value)
}
fn frame(world: &EngineWorld, id: &str) -> Result<PlatformerFrame2d, String> {
    let mut cache = std::collections::HashMap::new();
    frame_with_cache(world, id, &mut cache)
}
fn validate_frame_cached(f: &PlatformerFrame2d) -> Result<(), String> {
    crate::character::validate_config(&f.controller)?;
    crate::character::validate_motor(&f.motor)?;
    if !bounded(f.radius, 0.001, 100.)
        || !bounded(f.height, 2. * f.radius, 1000.)
        || f.agent.speed > f.controller.max_speed
        || f.foot.iter().any(|v| !bounded(*v, -100000., 100000.))
        || f.agent
            .goal
            .as_ref()
            .is_some_and(|g| !f.graph.nodes.contains_key(g))
    {
        return Err("Invalid platformer sampled profile, goal or pose".into());
    }
    Ok(())
}
fn point(f: &PlatformerFrame2d, node: &str) -> [f32; 2] {
    let n = &f.graph.nodes[node];
    let s = &f.surfaces[&surfaces::key(&f.graph, n)];
    let x = s.center[0] + n.x * s.scale_x;
    [x, surfaces::foot_height(s, x, f.radius)]
}
fn validate_frame(f: &PlatformerFrame2d) -> Result<(), String> {
    graph::validate(&f.graph)?;
    validate_agent(&f.agent)?;
    crate::character::validate_config(&f.controller)?;
    crate::character::validate_motor(&f.motor)?;
    if !bounded(f.radius, 0.001, 100.)
        || !bounded(f.height, 2. * f.radius, 1000.)
        || f.agent.speed > f.controller.max_speed
        || f.foot.iter().any(|v| !bounded(*v, -100000., 100000.))
        || f.agent
            .goal
            .as_ref()
            .is_some_and(|g| !f.graph.nodes.contains_key(g))
    {
        return Err("Invalid platformer sampled profile, goal or pose".into());
    }
    let required = surfaces::required(&f.graph);
    if f.surfaces.len() != required.len() || !f.surfaces.keys().eq(required.iter()) {
        return Err("Platformer sampled supports differ from declared graph".into());
    }
    for surface in f.surfaces.values() {
        surfaces::validate(surface)?;
    }
    for n in f.graph.nodes.values() {
        let s = &f.surfaces[&surfaces::key(&f.graph, n)];
        if (n.x * s.scale_x).abs() + f.radius > s.half_width
            || (s.polygon && s.normal[1] < libm::cosf(f.controller.max_slope_angle))
        {
            return Err(
                "Platformer station lacks the actual capsule's horizontal clearance".into(),
            );
        }
    }
    for l in f.graph.links.values() {
        if let Some(c) = &l.carrier
            && f.surfaces[&f.graph.supports[*c]].half_width < f.radius
        {
            return Err("Platformer carrier narrower than actual capsule".into());
        }
    }
    Ok(())
}
fn on(f: &PlatformerFrame2d, support: &str) -> bool {
    f.motor.grounded && f.motor.support.as_deref() == Some(support)
}
fn on_node(f: &PlatformerFrame2d, node: &str) -> bool {
    let n = &f.graph.nodes[node];
    let surface = &f.surfaces[&surfaces::key(&f.graph, n)];
    on(f, &f.graph.supports[n.support])
        && (!surface.one_way || f.motor.support_tile == n.tile_cell)
        && (!surface.polygon
            || (f.foot[0] - surface.center[0]).abs() <= surface.half_width + f.radius)
        && (f.foot[1] - surfaces::foot_height(surface, f.foot[0], f.radius)).abs()
            <= f.controller.ground_snap + f.controller.skin_width + 0.05
}
fn at(f: &PlatformerFrame2d, node: &str) -> bool {
    let p = point(f, node);
    on_node(f, node)
        && (f.foot[0] - p[0]).abs() <= 0.025
        && (f.foot[1] - p[1]).abs() <= f.controller.ground_snap + f.controller.skin_width + 0.05
}
fn velocity(f: &PlatformerFrame2d, x: f32) -> f32 {
    ((x - f.foot[0]) * TICK_HZ as f32).clamp(-f.agent.speed, f.agent.speed)
}
fn docked(f: &PlatformerFrame2d, carrier: &str, node: &str) -> bool {
    let a = &f.surfaces[carrier];
    let b = &f.surfaces[&surfaces::key(&f.graph, &f.graph.nodes[node])];
    // A ride may board/alight horizontally only at a real adjacent, level dock.
    !b.polygon
        && a.normal[0].abs() <= 0.02
        && a.normal[1] >= 0.999
        && (a.center[1] - b.center[1]).abs() <= 0.04
        && (a.center[0] - b.center[0]).abs()
            <= a.half_width + b.half_width + f.controller.skin_width
}
fn validate_cursor(c: &PlatformerCursor2d, f: &PlatformerFrame2d) -> Result<(), String> {
    let reason_matches = match c.phase {
        Phase::Blocked => matches!(
            c.reason,
            Reason::Timeout
                | Reason::CarryBlocked
                | Reason::LinkCapability
                | Reason::MissedLanding
                | Reason::LostCarrier
        ),
        Phase::Unreachable => matches!(c.reason, Reason::NoSupportStation | Reason::Disconnected),
        _ => c.reason == Reason::None,
    };
    if !reason_matches {
        return Err("Platformer phase/reason mismatch".into());
    }
    if c.route.len() > MAX_PLATFORMER_NODES2D || c.edge > c.route.len() || c.elapsed > 3600 {
        return Err("Platformer route cursor exceeds bounds".into());
    }
    if let Some(start) = &c.start {
        let goal = f
            .agent
            .goal
            .as_ref()
            .ok_or("Platformer route without goal")?;
        let expected = route_platformer2d(&f.graph, start, goal, f.radius, f.height)?;
        if expected.as_ref() != Some(&c.route)
            && !(expected.is_none() && c.route.is_empty() && c.phase == Phase::Unreachable)
        {
            return Err("Platformer saved route differs from deterministic query".into());
        }
    } else if !c.route.is_empty()
        || c.edge != 0
        || !matches!(c.phase, Phase::Idle | Phase::Unreachable)
    {
        return Err("Platformer cursor has no start station".into());
    }
    if matches!(
        c.phase,
        Phase::Flight | Phase::Waiting | Phase::Boarding | Phase::Riding | Phase::Leaving
    ) {
        let l = c
            .route
            .get(c.edge)
            .and_then(|id| f.graph.links.get(id))
            .ok_or("Platformer traversal has no active link")?;
        let matches_kind = match c.phase {
            Phase::Flight => matches!(l.kind, Kind::Jump | Kind::Drop),
            Phase::Waiting | Phase::Boarding | Phase::Riding => l.kind == Kind::Ride,
            Phase::Leaving => matches!(l.kind, Kind::Walk | Kind::Ride),
            _ => false,
        };
        if !matches_kind {
            return Err("Platformer phase does not match link kind".into());
        }
    }
    Ok(())
}
/// Pure, fixed-tick decision reducer. It never writes poses or integrates gravity.
fn decide(
    f: &PlatformerFrame2d,
    before: &PlatformerCursor2d,
) -> Result<(PlatformerCursor2d, PlatformerCommand2d), String> {
    validate_frame(f)?;
    validate_cursor(before, f)?;
    let mut c = before.clone();
    let mut out = PlatformerCommand2d::default();
    if !f.agent.enabled || f.agent.goal.is_none() {
        return Ok((PlatformerCursor2d::default(), out));
    }
    if matches!(c.phase, Phase::Blocked | Phase::Unreachable) {
        return Ok((c, out));
    }
    if c.start.is_none() {
        if !f.motor.grounded {
            return Ok((c, out));
        }
        let start = f
            .graph
            .nodes
            .iter()
            .filter(|(node, _)| on_node(f, node))
            .min_by(|(a, _), (b, _)| {
                (point(f, a)[0] - f.foot[0])
                    .abs()
                    .total_cmp(&(point(f, b)[0] - f.foot[0]).abs())
                    .then_with(|| a.cmp(b))
            })
            .map(|(id, _)| id.clone());
        let Some(start) = start else {
            c.reason = Reason::NoSupportStation;
            c.phase = Phase::Unreachable;
            return Ok((c, out));
        };
        c.start = Some(start.clone());
        let Some(route) = route_platformer2d(
            &f.graph,
            &start,
            f.agent.goal.as_ref().unwrap(),
            f.radius,
            f.height,
        )?
        else {
            c.reason = Reason::Disconnected;
            c.phase = Phase::Unreachable;
            return Ok((c, out));
        };
        c.route = route;
        c.phase = Phase::Approach;
    }
    if c.edge == c.route.len() {
        let goal = f.agent.goal.as_ref().unwrap();
        c.phase = if at(f, goal) {
            Phase::Arrived
        } else {
            Phase::Approach
        };
        if c.phase != Phase::Arrived {
            c.elapsed = c.elapsed.saturating_add(1).min(900);
            if c.elapsed == 900 {
                c.reason = Reason::Timeout;
                c.phase = Phase::Blocked;
            } else {
                out.velocity = velocity(f, point(f, goal)[0]);
            }
        } else {
            c.elapsed = 0;
        }
        return Ok((c, out));
    }
    let link = &f.graph.links[&c.route[c.edge]];
    c.elapsed = c.elapsed.saturating_add(1);
    if c.elapsed > link.timeout_ticks || f.motor.carry_blocked {
        c.reason = if f.motor.carry_blocked {
            Reason::CarryBlocked
        } else {
            Reason::Timeout
        };
        c.elapsed = c.elapsed.min(3600);
        c.phase = Phase::Blocked;
        return Ok((c, out));
    }
    let entry = point(f, &link.from);
    let exit = point(f, &link.to);
    let mut finished = false;
    match c.phase {
        Phase::Approach | Phase::Arrived => {
            if !at(f, &link.from) {
                out.velocity = velocity(f, entry[0]);
            } else {
                match link.kind {
                    Kind::Walk => {
                        if at(f, &link.to) {
                            finished = true;
                        } else {
                            out.velocity = velocity(f, exit[0]);
                            c.phase = Phase::Leaving;
                        }
                    }
                    Kind::Ride => c.phase = Phase::Waiting,
                    Kind::Jump | Kind::Drop => {
                        let launch = if link.kind == Kind::Jump {
                            f.controller.jump_speed
                        } else {
                            0.
                        };
                        let d = exit[1] - entry[1];
                        let discriminant = launch * launch - 2. * f.controller.gravity * d;
                        let duration = if discriminant >= 0. {
                            (launch + discriminant.sqrt()) / f.controller.gravity
                        } else {
                            0.
                        };
                        let from_surface =
                            &f.surfaces[&surfaces::key(&f.graph, &f.graph.nodes[&link.from])];
                        let drop_allowed = link.kind != Kind::Drop
                            || (d < 0.
                                && (from_surface.one_way
                                    || (exit[0] - from_surface.center[0]).abs()
                                        > from_surface.half_width + f.radius));
                        if duration <= 0.
                            || (exit[0] - entry[0]).abs() > duration * f.agent.speed
                            || !drop_allowed
                        {
                            c.phase = Phase::Blocked;
                            c.reason = Reason::LinkCapability;
                        } else {
                            c.phase = Phase::Flight;
                            c.airborne = false;
                            out.jump = link.kind == Kind::Jump;
                            out.drop = link.kind == Kind::Drop;
                            out.velocity = velocity(f, exit[0]);
                        }
                    }
                }
            }
        }
        Phase::Flight => {
            c.airborne |= !f.motor.grounded;
            if c.airborne && f.motor.grounded {
                if at(f, &link.to) {
                    finished = true;
                } else {
                    c.phase = Phase::Blocked;
                    c.reason = Reason::MissedLanding;
                }
            } else {
                out.velocity = velocity(f, exit[0]);
            }
        }
        Phase::Waiting => {
            let carrier = &f.graph.supports[link.carrier.unwrap()];
            out.velocity = velocity(f, entry[0]);
            if docked(f, carrier, &link.from) {
                c.phase = Phase::Boarding;
                out.velocity = velocity(f, f.surfaces[carrier].center[0]);
            }
        }
        Phase::Boarding => {
            let carrier = &f.graph.supports[link.carrier.unwrap()];
            if on(f, carrier) {
                c.phase = Phase::Riding;
            } else if !docked(f, carrier, &link.from) {
                c.phase = Phase::Waiting;
                out.velocity = velocity(f, entry[0]);
            } else {
                out.velocity = velocity(f, f.surfaces[carrier].center[0]);
            }
        }
        Phase::Riding => {
            let carrier = &f.graph.supports[link.carrier.unwrap()];
            if !on(f, carrier) {
                c.phase = Phase::Blocked;
                c.reason = Reason::LostCarrier;
            } else if docked(f, carrier, &link.to) {
                c.phase = Phase::Leaving;
                out.velocity = velocity(f, exit[0]);
            } else {
                out.velocity = if f.surfaces[carrier].rotating {
                    0.
                } else {
                    velocity(f, f.surfaces[carrier].center[0])
                };
            }
        }
        Phase::Leaving => {
            if at(f, &link.to) {
                finished = true;
            } else {
                out.velocity = velocity(f, exit[0]);
            }
        }
        Phase::Idle | Phase::Blocked | Phase::Unreachable => {
            return Err("Invalid active platformer phase".into());
        }
    }
    if finished {
        c.edge += 1;
        c.elapsed = 0;
        c.airborne = false;
        c.phase = Phase::Approach;
    }
    Ok((c, out))
}

pub(super) fn validate_state(s: &PlatformerState2d) -> Result<(), String> {
    if s.admitted_tick > MAX_TICK || s.revision > MAX_TICK || s.sampled_revision > s.revision {
        return Err("Platformer request/clock bounds exceeded".into());
    }
    if let Some(sample) = &s.sample {
        if sample.tick < s.admitted_tick
            || sample.tick > MAX_TICK
            || sample.revision != s.sampled_revision
        {
            return Err("Invalid platformer sample clock/revision".into());
        }
        let (after, command) = decide(&sample.frame, &sample.before)?;
        if after != sample.after || command != sample.command || s.cursor != sample.after {
            return Err("Platformer decision replay mismatch".into());
        }
        if let Some(m) = &sample.outcome {
            crate::character::validate_motor(m)?;
            if m.desired_velocity != command.velocity || m.jump || m.drop_through {
                return Err("Platformer completed motor disagrees with submitted intent".into());
            }
        }
    } else if s.cursor != PlatformerCursor2d::default() || s.sampled_revision != 0 {
        return Err("Platformer state lacks sampled history".into());
    }
    Ok(())
}
fn stop(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(mut m) = world.get::<CharacterMotor2d>(id).cloned() {
        m.desired_velocity = 0.;
        m.jump = false;
        m.drop_through = false;
        world.insert(id, m)?;
    } else if let Some(mut b) = world.get::<RigidBody2d>(id).cloned() {
        b.velocity = [0.; 2];
        world.insert(id, b)?;
    }
    Ok(())
}
pub fn release_platformer2d(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.resource::<Ownership>().is_none() || world.label(id).is_none() {
        return Err("Platformer plugin or release entity missing".into());
    }
    stop(world, id)?;
    world.remove_component::<PlatformerAgent2d>(id)?;
    world.remove_component::<PlatformerState2d>(id)?;
    world.resource_mut::<Ownership>().unwrap().owners.remove(id);
    Ok(())
}
pub fn move_platformer2d_to(
    world: &mut EngineWorld,
    id: &str,
    goal: Option<String>,
) -> Result<u64, String> {
    let mut a = world
        .get::<PlatformerAgent2d>(id)
        .ok_or("Platformer agent missing")?
        .clone();
    a.goal = goal;
    validate_agent(&a)?;
    if a.goal.as_ref().is_some_and(|g| {
        world
            .get::<PlatformerGraph2d>(&a.graph)
            .is_none_or(|graph| !graph.nodes.contains_key(g))
    }) {
        return Err("Platformer goal node missing".into());
    }
    let mut s = world
        .get::<PlatformerState2d>(id)
        .ok_or("Platformer runtime state missing")?
        .clone();
    s.revision = s
        .revision
        .checked_add(1)
        .filter(|r| *r <= MAX_TICK)
        .ok_or("Platformer request revision exhausted")?;
    let revision = s.revision;
    world.insert(id, a)?;
    world.insert(id, s)?;
    stop(world, id)?;
    Ok(revision)
}
fn reconcile_with_frames(
    world: &mut EngineWorld,
) -> Result<Vec<(String, PlatformerFrame2d)>, String> {
    let has_agents = world.has_component_type::<PlatformerAgent2d>();
    if !has_agents
        && world
            .resource::<Ownership>()
            .ok_or("Platformer ownership missing")?
            .owners
            .is_empty()
    {
        return Ok(Vec::new());
    }
    let owners: BTreeSet<_> = if has_agents {
        world.query::<PlatformerAgent2d>().into_iter().collect()
    } else {
        BTreeSet::new()
    };
    if owners.len() > MAX_PLATFORMER_AGENTS2D {
        return Err("At most 16 platformer followers".into());
    }
    let previous = world
        .resource::<Ownership>()
        .ok_or("Platformer ownership missing")?
        .owners
        .clone();
    for id in previous.difference(&owners) {
        if world.label(id).is_some() {
            stop(world, id)?;
            world.remove_component::<PlatformerState2d>(id)?;
        }
    }
    let mut graph_cache = std::collections::HashMap::new();
    let mut frames = Vec::with_capacity(owners.len());
    for id in &owners {
        let mut f = frame_with_cache(world, id, &mut graph_cache)?;
        if world.get::<PlatformerState2d>(id).is_none() {
            if previous.contains(id) {
                return Err("Platformer state removed without releasing ownership".into());
            }
            world.insert(
                id,
                PlatformerState2d {
                    admitted_tick: world.tick(),
                    ..Default::default()
                },
            )?;
            stop(world, id)?;
            f.motor = world
                .get::<CharacterMotor2d>(id)
                .ok_or("Platformer motor missing")?
                .clone();
        }
        frames.push((id.clone(), f));
    }
    world.resource_mut::<Ownership>().unwrap().owners = owners;
    Ok(frames)
}
pub(super) fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    reconcile_with_frames(world)?;
    Ok(())
}
pub(super) fn follow(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let frames = reconcile_with_frames(world)?;
    for (id, f) in frames {
        let mut s = world.get::<PlatformerState2d>(&id).unwrap().clone();
        validate_state(&s)?;
        if s.sample
            .as_ref()
            .is_some_and(|old| old.tick >= context.tick)
        {
            return Err("Platformer sampled twice in one tick".into());
        }
        let reset = s.revision != s.sampled_revision
            || s.sample.as_ref().is_some_and(|old| {
                old.frame.graph != f.graph
                    || old.frame.agent != f.agent
                    || old.frame.controller != f.controller
                    || old.frame.radius != f.radius
                    || old.frame.height != f.height
            });
        let before = if reset {
            PlatformerCursor2d::default()
        } else {
            s.cursor.clone()
        };
        let (after, command) = decide(&f, &before)?;
        let mut motor = f.motor.clone();
        motor.desired_velocity = command.velocity;
        motor.jump = command.jump;
        motor.drop_through = command.drop;
        s.sampled_revision = s.revision;
        s.cursor = after.clone();
        s.sample = Some(PlatformerSample2d {
            tick: context.tick,
            revision: s.revision,
            frame: f,
            before,
            command,
            after,
            outcome: None,
        });
        world.insert(&id, motor)?;
        world.insert(&id, s)?;
    }
    Ok(())
}
pub(super) fn complete(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<PlatformerAgent2d>() {
        return Ok(());
    }
    for id in world.query::<PlatformerAgent2d>() {
        let outcome = world
            .get::<CharacterMotor2d>(&id)
            .ok_or("Platformer motor removed after submission")?
            .clone();
        let mut s = world
            .get::<PlatformerState2d>(&id)
            .ok_or("Platformer state removed after submission")?
            .clone();
        let sample = s
            .sample
            .as_mut()
            .ok_or("Platformer completion without submission")?;
        if sample.tick != context.tick || sample.outcome.is_some() || sample.revision != s.revision
        {
            return Err("Platformer completion identity mismatch".into());
        }
        sample.outcome = Some(outcome);
        validate_state(&s)?;
        world.insert(&id, s)?;
    }
    Ok(())
}
pub(super) fn restored(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<PlatformerAgent2d>()
        && world
            .resource::<Ownership>()
            .is_some_and(|o| o.owners.is_empty())
    {
        return Ok(());
    }
    let owners: BTreeSet<_> = world.query::<PlatformerAgent2d>().into_iter().collect();
    if world
        .resource::<Ownership>()
        .is_none_or(|o| o.owners != owners)
        || owners.len() > MAX_PLATFORMER_AGENTS2D
    {
        return Err("Platformer ownership mismatch".into());
    }
    for id in owners {
        frame(world, &id)?;
        let s = world
            .get::<PlatformerState2d>(&id)
            .ok_or("Platformer state missing on restore")?;
        validate_state(s)?;
        if s.admitted_tick > world.tick() {
            return Err("Platformer admitted in future".into());
        }
        if let Some(sample) = &s.sample {
            if sample.tick.checked_add(1) != Some(world.tick()) {
                return Err("Platformer completed sample must match world clock".into());
            }
            let mut outcome = sample.outcome.clone().ok_or("Incomplete platformer tick")?;
            let current = world.get::<CharacterMotor2d>(&id).unwrap();
            // Controls may be pending; physics outputs must still match exactly.
            outcome.desired_velocity = current.desired_velocity;
            outcome.jump = current.jump;
            outcome.drop_through = current.drop_through;
            if outcome != *current {
                return Err("Platformer motor receipt differs from physics state".into());
            }
        } else if s.admitted_tick != world.tick() {
            return Err("Platformer missing completed history".into());
        }
    }
    Ok(())
}

/// Called inside physics, after every possible pre-physics game writer and before
/// solver reconciliation. A separate scheduled guard could run too early.
pub(crate) fn validate_submission(world: &EngineWorld, tick: u64) -> Result<(), String> {
    if !world.has_component_type::<PlatformerAgent2d>() {
        return match world.resource::<Ownership>() {
            None => Ok(()),
            Some(ownership) if ownership.owners.is_empty() => Ok(()),
            Some(_) => {
                Err("Platformer membership changed after submission; use explicit release".into())
            }
        };
    }
    let agents: BTreeSet<_> = world.query::<PlatformerAgent2d>().into_iter().collect();
    let Some(ownership) = world.resource::<Ownership>() else {
        return if agents.is_empty() {
            Ok(())
        } else {
            Err("Platformer agents require PhysicsPlatformerNavigation2dPlugin".into())
        };
    };
    if ownership.owners != agents {
        return Err("Platformer membership changed after submission; use explicit release".into());
    }
    for id in agents {
        let state = world
            .get::<PlatformerState2d>(&id)
            .ok_or("Platformer state missing before physics")?;
        let sample = state
            .sample
            .as_ref()
            .ok_or("Platformer intent not submitted")?;
        if sample.tick != tick || sample.outcome.is_some() || sample.revision != state.revision {
            return Err("Platformer submission identity mismatch".into());
        }
        let mut expected = sample.frame.clone();
        expected.motor.desired_velocity = sample.command.velocity;
        expected.motor.jump = sample.command.jump;
        expected.motor.drop_through = sample.command.drop;
        if frame(world, &id)? != expected {
            return Err(
                "Platformer sampled policy, geometry or motor intent changed before physics".into(),
            );
        }
    }
    Ok(())
}
