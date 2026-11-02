//! Sample before route admission; a held passage completes before target updates.
use super::*;
pub(super) fn point(origin: [f32; 3], offset: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| origin[i] + offset[i])
}
fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}
fn within(
    world: &EngineWorld,
    id: &str,
    sample: &TargetSample,
    radius: f32,
) -> Result<bool, String> {
    let controller = world
        .get::<CharacterController>(id)
        .ok_or("Target follower lost controller")?;
    let planar =
        (sample.foot[0] - sample.point[0]).powi(2) + (sample.foot[2] - sample.point[2]).powi(2);
    Ok(planar <= radius * radius
        && (sample.foot[1] - sample.point[1]).abs()
            <= controller.ground_snap + controller.skin_width + 0.05)
}
fn at_final_region(world: &EngineWorld, id: &str) -> bool {
    world.get::<NavigationAgentState>(id).is_some_and(|s| {
        s.route.as_ref().is_some_and(|r| {
            r.status == engine_features::NavigationRouteStatus::Found
                && s.waypoint >= r.waypoints.len().saturating_sub(1)
        }) && matches!(
            s.status,
            NavigationStatus::Following | NavigationStatus::Arrived
        )
    })
}
// Reserved interiors are transit space. A follower waits outside until its
// target leaves, instead of repeatedly crossing to chase a point inside a door.
struct BoundInterior {
    mesh: String,
    min: [f32; 3],
    max: [f32; 3],
}
fn target_in_passage(interiors: &[BoundInterior], mesh: &str, point: [f32; 3]) -> bool {
    interiors
        .iter()
        .any(|p| p.mesh == mesh && (0..3).all(|i| point[i] >= p.min[i] && point[i] <= p.max[i]))
}
fn stop(
    world: &mut EngineWorld,
    id: &str,
    t: &mut Target,
    phase: NavigationTargetPhase,
) -> Result<(), String> {
    t.issued_revision = cancel_navigation_point(world, id)?;
    t.issued_goal = None;
    t.phase = phase;
    Ok(())
}
pub(super) fn prepare(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Sample the at-most-16 reserved interiors once, not once per follower.
    let interiors: Vec<_> = world
        .query::<NavigationPassageRoute>()
        .iter()
        .filter(|id| world.is_entity_active(id))
        .filter_map(|id| world.get::<NavigationPassage>(id))
        .map(|p| BoundInterior {
            mesh: p.mesh.clone(),
            min: p.min,
            max: p.max,
        })
        .collect();
    let state = world.resource::<Targets>().unwrap();
    let mut ids: Vec<_> = state.actors.keys().cloned().collect();
    if let Some(cursor) = &state.cursor {
        let start = ids.partition_point(|id| id <= cursor);
        let len = ids.len();
        if len > 0 {
            ids.rotate_left(start % len);
        }
    }
    let mut updates = 0;
    let mut cursor = state.cursor.clone();
    for id in ids {
        let mut t = world.resource::<Targets>().unwrap().actors[&id].clone();
        if !live(world, &t.actor) {
            world.resource_mut::<Targets>().unwrap().actors.remove(&id);
            continue;
        }
        if !t.phase.owns() {
            continue;
        }
        // Target loss is a latched outcome, including same-UUID replacement. It
        // bypasses search budgets so a queued actor cannot keep chasing stale data.
        if !live(world, &t.target)
            || !world.is_entity_active(&t.target.entity_id)
            || world.get::<Transform>(&t.target.entity_id).is_none()
        {
            stop(world, &id, &mut t, NavigationTargetPhase::Lost)?;
        } else {
            let origin = world.world_transform(&t.target.entity_id)?.translation;
            let sample = TargetSample {
                tick: context.tick,
                origin,
                point: point(origin, t.settings.offset),
                foot: navigation_agent_foot(world, &id)?,
            };
            if !finite_point(&sample.point) {
                return Err("Target offset exceeds navigation coordinate bounds".into());
            }
            t.sample = Some(sample.clone());
            let agent = world
                .get::<NavigationAgent>(&id)
                .ok_or("Target follower lost NavigationAgent")?;
            let owned = passage_owned(world, &id)?;
            let in_passage = target_in_passage(&interiors, &agent.mesh, sample.point);
            if world.is_entity_active(&id) && agent.enabled && !owned {
                if t.was_passage_owned
                    && t.issued_goal.is_some()
                    && t.issued_goal != Some(sample.point)
                {
                    // Withdraw an obsolete continuation even when the next update
                    // must wait for its interval or the scene-wide update budget.
                    stop(world, &id, &mut t, NavigationTargetPhase::Following)?;
                }
                if in_passage {
                    if t.issued_goal.is_some() {
                        stop(
                            world,
                            &id,
                            &mut t,
                            NavigationTargetPhase::WaitingForTargetExit,
                        )?;
                    } else {
                        t.phase = NavigationTargetPhase::WaitingForTargetExit;
                    }
                    t.was_passage_owned = false;
                    world
                        .resource_mut::<Targets>()
                        .unwrap()
                        .actors
                        .insert(id, t);
                    continue;
                }
                if t.phase == NavigationTargetPhase::WaitingForTargetExit {
                    t.phase = NavigationTargetPhase::Following;
                }
                let navigation = inspect_navigation_request(world, &id)?;
                let holding = t.phase == NavigationTargetPhase::Holding;
                if !holding
                    && !navigation.pending
                    && at_final_region(world, &id)
                    && within(world, &id, &sample, t.settings.stopping_distance)?
                {
                    stop(world, &id, &mut t, NavigationTargetPhase::Holding)?;
                } else {
                    let outside_resume = !within(world, &id, &sample, t.settings.resume_distance)?;
                    let moved = t.issued_goal.is_none_or(|goal| {
                        distance_squared(goal, sample.point)
                            >= t.settings.movement_threshold.powi(2)
                    });
                    // A sub-threshold shift may leave the old goal arrived but
                    // outside the requested stopping range. Permit one catch-up.
                    let catch_up = navigation.status == NavigationStatus::Arrived
                        && !within(world, &id, &sample, t.settings.stopping_distance)?
                        && t.issued_goal != Some(sample.point);
                    let due = t.last_update_tick.is_none_or(|last| {
                        context.tick.saturating_sub(last) >= u64::from(t.settings.update_interval)
                    });
                    // A just-cleared passage has submitted its old continuation,
                    // but follow has not sampled it yet. Replace that stale point
                    // before it can select the same door in the reverse direction.
                    // Only an actual asynchronous search delays target updates.
                    let planning_pending = world
                        .get::<NavigationAgentState>(&id)
                        .is_some_and(|state| state.status == NavigationStatus::Pending);
                    if updates < MAX_NAVIGATION_TARGET_UPDATES
                        && due
                        && !planning_pending
                        && if holding {
                            outside_resume
                        } else {
                            moved || catch_up
                        }
                    {
                        t.issued_revision = move_navigation_point(world, &id, sample.point)?;
                        t.issued_goal = Some(sample.point);
                        t.last_update_tick = Some(context.tick);
                        t.updates = t
                            .updates
                            .checked_add(1)
                            .filter(|n| *n <= engine_core::MAX_TICK)
                            .ok_or("Target update counter exhausted")?;
                        t.phase = NavigationTargetPhase::Following;
                        updates += 1;
                        cursor = Some(id.clone());
                    }
                }
            }
        }
        t.was_passage_owned = passage_owned(world, &id)?;
        world
            .resource_mut::<Targets>()
            .unwrap()
            .actors
            .insert(id, t);
    }
    let state = world.resource_mut::<Targets>().unwrap();
    state.prepared_tick = Some(context.tick);
    state.updates_this_tick = updates;
    state.cursor = cursor;
    Ok(())
}
pub(super) fn validate_state(state: &Targets) -> Result<(), String> {
    if state.serial > engine_core::MAX_TICK
        || state.actors.len() > MAX_NAVIGATION_AGENTS
        || state.updates_this_tick > MAX_NAVIGATION_TARGET_UPDATES
        || state.cursor.as_ref().is_some_and(|id| !canonical_id(id))
        || serde_json::to_vec(state).map_err(|e| e.to_string())?.len() > 512 * 1024
    {
        return Err("Invalid bounded navigation target state".into());
    }
    let mut requests = BTreeSet::new();
    for (id, t) in &state.actors {
        validate_settings(&t.settings)?;
        if id != &t.actor.entity_id
            || !canonical_id(id)
            || t.actor.entity_id == t.target.entity_id
            || t.request == 0
            || t.request > state.serial
            || !requests.insert(t.request)
            || t.issued_revision == 0
            || t.issued_revision > engine_core::MAX_TICK
            || t.updates > engine_core::MAX_TICK
            || (t.updates == 0) != t.last_update_tick.is_none()
            || t.issued_goal.is_some_and(|p| !finite_point(&p))
            || matches!(
                t.phase,
                NavigationTargetPhase::Holding
                    | NavigationTargetPhase::Lost
                    | NavigationTargetPhase::WaitingForTargetExit
            ) && t.issued_goal.is_some()
        {
            return Err("Invalid navigation target request".into());
        }
        if let Some(s) = &t.sample
            && (!finite_point(&s.origin)
                || !finite_point(&s.point)
                || !finite_point(&s.foot)
                || point(s.origin, t.settings.offset) != s.point)
        {
            return Err("Invalid saved target sample".into());
        }
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let state = world.resource::<Targets>().ok_or("Target state missing")?;
    validate_state(state)?;
    if state.prepared_tick.is_some_and(|tick| tick >= world.tick()) {
        return Err("Target preparation clock is ahead of world".into());
    }
    for (id, t) in &state.actors {
        world.validate_entity_lifetime_history(&t.actor)?;
        world.validate_entity_lifetime_history(&t.target)?;
        if t.started_tick > world.tick()
            || t.last_update_tick
                .is_some_and(|tick| tick >= world.tick() || tick < t.started_tick)
            || t.sample.as_ref().is_some_and(|s| {
                s.tick >= world.tick()
                    || s.tick < t.started_tick
                    || Some(s.tick) > state.prepared_tick
            })
        {
            return Err("Invalid target request clocks".into());
        }
        if !live(world, &t.actor) {
            continue;
        }
        if let Some(sample) = world
            .get::<NavigationAgentState>(id)
            .and_then(|n| n.sample.as_ref())
            && sample.tick >= t.started_tick
            && sample.target_request != Some(t.request)
        {
            return Err("Saved target request is absent from navigation sample".into());
        }
        if t.phase.owns() {
            let agent = world
                .get::<NavigationAgent>(id)
                .ok_or("Target follower lost navigation")?;
            if agent.traversal || agent.arrival_radius > t.settings.stopping_distance {
                return Err("Target follower requires walking and an arrival radius within stopping distance".into());
            }
            if world
                .get::<NavigationTargetSettings>(id)
                .cloned()
                .unwrap_or_default()
                != t.settings
            {
                return Err(
                    "Reissue follow_navigation_target when changing active target settings".into(),
                );
            }
            let navigation = inspect_navigation_request(world, id)?;
            if navigation.revision != t.issued_revision || navigation.destination != t.issued_goal {
                return Err("Target ownership disagrees with its navigation request".into());
            }
        }
    }
    for id in world.query::<NavigationAgentState>() {
        if let Some(sample) = world
            .get::<NavigationAgentState>(&id)
            .and_then(|n| n.sample.as_ref())
            && let Some(request) = sample.target_request
        {
            let t =
                current(world, &id).ok_or("Target-tagged navigation sample has no live owner")?;
            // An explicit command at this boundary may replace an older sample.
            if request != t.request && sample.tick >= t.started_tick {
                return Err("Target request differs from sampled navigation owner".into());
            }
        }
    }
    Ok(())
}
