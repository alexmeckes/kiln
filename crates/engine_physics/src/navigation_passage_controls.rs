//! Explicit admission, scoped cancellation, retry and acknowledgement.
use super::*;
/// Explicitly coordinate one passage; automatic route annotation is not implied.
/// Requests capture their passage geometry and a unique waiting slot. Queue tickets
/// are issued once, so a waiting actor never loses its FIFO place by polling.
pub fn request_navigation_passage(
    world: &mut EngineWorld,
    actor: &str,
    passage: &str,
    side: usize,
    goal: Option<[f32; 3]>,
) -> Result<ReservationId, String> {
    if routes::tracks(world, actor) || crate::navigation::targets::owns(world, actor) {
        return Err("Logical route travel owns passage admission; use move_navigation_to".into());
    }
    request(world, actor, passage, side, goal, false)
}
pub(super) fn request_for_route(
    world: &mut EngineWorld,
    actor: &str,
    passage: &str,
    side: usize,
    goal: Option<[f32; 3]>,
) -> Result<ReservationId, String> {
    request(world, actor, passage, side, goal, true)
}
fn request(
    world: &mut EngineWorld,
    actor: &str,
    passage: &str,
    side: usize,
    goal: Option<[f32; 3]>,
    automatic: bool,
) -> Result<ReservationId, String> {
    let state = world
        .resource::<Passages>()
        .ok_or("Install PhysicsNavigationPassagesPlugin")?;
    if side > 1
        || goal.is_some_and(|p| !finite_point(&p))
        || state.requests.len() >= MAX_NAVIGATION_AGENTS
        || state.requests.contains_key(actor)
    {
        return Err(
            "Invalid passage side/goal, full request table, or unacknowledged actor request".into(),
        );
    }
    let p = state
        .pools
        .iter()
        .find(|p| p.owner.entity_id == passage && pool_live(world, p))
        .cloned()
        .ok_or("Passage is unavailable; initialize/reconcile its pool first")?;
    let a = world
        .get::<NavigationAgent>(actor)
        .ok_or("Passage requires navigation")?;
    let dimensions = profile(world, actor, a)?;
    if a.mesh != p.source.mesh
        || a.traversal
        || !a.enabled
        || !world.is_entity_active(actor)
        || !outside(
            &p.source,
            side,
            navigation_agent_foot(world, actor)?,
            dimensions.radius,
        )
    {
        return Err("Passage actor must be active on its entry side, with matching mesh and walking-only navigation".into());
    }
    for (end_side, end) in p.source.ends.iter().enumerate() {
        if [end.entry, end.exit]
            .into_iter()
            .chain(end.waiting.iter().copied())
            .any(|point| {
                !outside(
                    &p.source,
                    end_side,
                    point,
                    dimensions.radius + a.arrival_radius + 0.001,
                )
            })
        {
            return Err(
                "Passage points need capsule plus arrival clearance from the boundary".into(),
            );
        }
    }
    let slot = (0..p.source.ends[side].waiting.len())
        .find(|slot| {
            !state.requests.values().any(|r| {
                r.pool == p.id
                    && r.observation.side == side
                    && r.observation.waiting_slot == *slot
                    && !r.observation.phase.terminal()
            })
        })
        .ok_or("Passage waiting positions are full")?;
    let navigation = world
        .get::<NavigationAgentState>(actor)
        .ok_or("Initialize navigation state before requesting a passage")?;
    super::super::validate_state(navigation)?;
    if navigation.request.revision == engine_core::MAX_TICK {
        return Err("Navigation request revision exhausted".into());
    }
    let mesh = world
        .get::<NavigationMesh>(&p.source.mesh)
        .ok_or("Passage mesh missing")?;
    let prepared = PreparedNavigation::from_mesh(mesh).map_err(|e| e.to_string())?;
    for point in [
        p.source.ends[side].waiting[slot],
        p.source.ends[side].entry,
        p.source.ends[1 - side].exit,
    ] {
        if prepared
            .project(&dimensions, point, 0.001, &a.excluded_regions)
            .map_err(|e| e.to_string())?
            .projection
            .is_none()
        {
            return Err("Passage staging/entry/exit point is outside the actor's eligible navigation surface".into());
        }
    }
    let actor = world
        .entity_lifetime(actor)
        .ok_or("Actor lifetime missing")?;
    let scope = world.create_scope(&actor, None)?;
    let request = match world.request_reservation(&p.id, &scope, 1) {
        Ok(id) => id,
        Err(error) => {
            world.cancel_scope(&scope)?;
            world.release_scope(&scope)?;
            return Err(error);
        }
    };
    let target = Some(p.source.ends[side].waiting[slot]);
    // All source/profile checks precede allocation. A failed navigation control is
    // a trusted-system error; ordinary project callers use edited_candidate.
    set_navigation_destination(world, &actor.entity_id, target)?;
    let r = Request {
        automatic,
        observation: NavigationPassageObservation {
            request: request.clone(),
            actor: actor.clone(),
            passage: p.owner,
            side,
            waiting_slot: slot,
            phase: NavigationPassagePhase::Waiting,
            withdrawn: false,
            blocked: false,
        },
        pool: p.id,
        scope,
        goal,
        issued_target: target,
        gate: Some(gate_for(&p.source, side, dimensions.radius)),
        sampled_tick: None,
        sampled_gate: None,
    };
    world
        .resource_mut::<Passages>()
        .unwrap()
        .requests
        .insert(actor.entity_id, r);
    Ok(request)
}
pub fn inspect_navigation_passage(
    world: &EngineWorld,
    request: &ReservationId,
) -> Result<Option<NavigationPassageObservation>, String> {
    world.reservation_observation(request)?;
    Ok(world
        .resource::<Passages>()
        .and_then(|s| {
            s.requests
                .values()
                .find(|r| &r.observation.request == request)
        })
        .map(|r| r.observation.clone()))
}
fn find(world: &EngineWorld, request: &ReservationId) -> Result<(Pool, Request), String> {
    world.reservation_observation(request)?;
    let s = world
        .resource::<Passages>()
        .ok_or("Passage plugin missing")?;
    let r = s
        .requests
        .values()
        .find(|r| &r.observation.request == request)
        .cloned()
        .ok_or("Passage request missing or retired")?;
    let p = s
        .pools
        .iter()
        .find(|p| p.id == r.pool)
        .cloned()
        .ok_or("Passage pool history missing")?;
    Ok((p, r))
}
pub(super) fn issue(
    world: &mut EngineWorld,
    r: &mut Request,
    target: Option<[f32; 3]>,
) -> Result<(), String> {
    if r.issued_target != target {
        set_navigation_destination(world, &r.observation.actor.entity_id, target)?;
        r.issued_target = target;
    }
    Ok(())
}
pub(super) fn finish(
    world: &mut EngineWorld,
    r: &mut Request,
    cancelled: bool,
) -> Result<(), String> {
    world.release_reservation(&r.observation.request)?;
    world.cancel_scope(&r.scope)?;
    world.release_scope(&r.scope)?;
    if live(world, &r.observation.actor) {
        issue(world, r, if cancelled { None } else { r.goal })?;
    }
    r.observation.withdrawn = cancelled;
    r.observation.phase = if cancelled {
        NavigationPassagePhase::Cancelled
    } else {
        NavigationPassagePhase::Completed
    };
    r.observation.blocked = false;
    r.gate = None;
    Ok(())
}
pub fn cancel_navigation_passage(
    world: &mut EngineWorld,
    request: &ReservationId,
) -> Result<bool, String> {
    let (p, mut r) = find(world, request)?;
    if r.observation.phase.terminal() || r.observation.withdrawn {
        return Ok(false);
    }
    r.observation.withdrawn = true;
    if live(world, &r.observation.actor)
        && occupied(world, &p.source, &r.observation.actor.entity_id)?
    {
        r.observation.phase = NavigationPassagePhase::Clearing;
        let exit = p.source.ends[1 - r.observation.side].exit;
        issue(world, &mut r, Some(exit))?;
    } else {
        finish(world, &mut r, true)?;
    }
    world
        .resource_mut::<Passages>()
        .unwrap()
        .requests
        .insert(r.observation.actor.entity_id.clone(), r);
    Ok(true)
}
pub fn retry_navigation_passage(
    world: &mut EngineWorld,
    request: &ReservationId,
) -> Result<(), String> {
    let (_, r) = find(world, request)?;
    if r.observation.phase.terminal() || !live(world, &r.observation.actor) {
        return Err("Only live active passage requests can retry".into());
    }
    set_navigation_destination(world, &r.observation.actor.entity_id, r.issued_target)?;
    Ok(())
}
pub fn take_navigation_passage(
    world: &mut EngineWorld,
    request: &ReservationId,
) -> Result<Option<NavigationPassageObservation>, String> {
    if world.resource::<Passages>().is_some_and(|s| {
        s.requests
            .values()
            .any(|r| &r.observation.request == request && r.automatic)
    }) {
        return Err("Logical route travel owns this receipt acknowledgement".into());
    }
    take_for_route(world, request)
}
pub(super) fn take_for_route(
    world: &mut EngineWorld,
    request: &ReservationId,
) -> Result<Option<NavigationPassageObservation>, String> {
    let Some(observation) = inspect_navigation_passage(world, request)? else {
        return Ok(None);
    };
    if !observation.phase.terminal() {
        return Err("Cannot acknowledge an active passage request".into());
    }
    world.take_reservation_receipt(request)?;
    world
        .resource_mut::<Passages>()
        .unwrap()
        .requests
        .remove(&observation.actor.entity_id);
    Ok(Some(observation))
}
/// Retire initialized pool state before editing authored geometry. Requests,
/// including terminal observations, must be acknowledged first.
pub fn retire_navigation_passage(world: &mut EngineWorld, passage: &str) -> Result<bool, String> {
    let state = world
        .resource::<Passages>()
        .ok_or("Passage plugin missing")?;
    let Some(pool) = state
        .pools
        .iter()
        .find(|p| p.owner.entity_id == passage && live(world, &p.owner))
        .cloned()
    else {
        return Ok(false);
    };
    if state.requests.values().any(|r| r.pool == pool.id) {
        return Err("Acknowledge all passage requests before retiring the pool".into());
    }
    world.remove_reservation_pool(&pool.id)?;
    world
        .resource_mut::<Passages>()
        .unwrap()
        .pools
        .retain(|p| p.id != pool.id);
    Ok(true)
}
