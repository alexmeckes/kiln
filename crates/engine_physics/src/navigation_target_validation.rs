//! Validate saved decisions without resampling targets or issuing movement.
use super::target_runtime::point;
use super::*;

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
    for (id, target) in &state.actors {
        validate_settings(&target.settings)?;
        if id != &target.actor.entity_id
            || !canonical_id(id)
            || target.actor.entity_id == target.target.entity_id
            || target.request == 0
            || target.request > state.serial
            || !requests.insert(target.request)
            || target.issued_revision == 0
            || target.issued_revision > engine_core::MAX_TICK
            || target.updates > engine_core::MAX_TICK
            || (target.updates == 0) != target.last_update_tick.is_none()
            || target.issued_goal.is_some_and(|p| !finite_point(&p))
            || matches!(
                target.phase,
                NavigationTargetPhase::Holding
                    | NavigationTargetPhase::Lost
                    | NavigationTargetPhase::WaitingForTargetExit
            ) && target.issued_goal.is_some()
        {
            return Err("Invalid navigation target request".into());
        }
        if let Some(sample) = &target.sample
            && (!finite_point(&sample.origin)
                || !finite_point(&sample.point)
                || !finite_point(&sample.foot)
                || point(sample.origin, target.settings.offset) != sample.point)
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
    for (id, target) in &state.actors {
        world.validate_entity_lifetime_history(&target.actor)?;
        world.validate_entity_lifetime_history(&target.target)?;
        if target.started_tick > world.tick()
            || target
                .last_update_tick
                .is_some_and(|tick| tick >= world.tick() || tick < target.started_tick)
            || target.sample.as_ref().is_some_and(|sample| {
                sample.tick >= world.tick()
                    || sample.tick < target.started_tick
                    || Some(sample.tick) > state.prepared_tick
            })
        {
            return Err("Invalid target request clocks".into());
        }
        if !live(world, &target.actor) {
            continue;
        }
        if let Some(sample) = world
            .get::<NavigationAgentState>(id)
            .and_then(|n| n.sample.as_ref())
            && sample.tick >= target.started_tick
            && sample.target_request != Some(target.request)
        {
            return Err("Saved target request is absent from navigation sample".into());
        }
        if target.phase.owns() {
            let agent = world
                .get::<NavigationAgent>(id)
                .ok_or("Target follower lost navigation")?;
            if agent.traversal || agent.arrival_radius > target.settings.stopping_distance {
                return Err("Target follower requires walking and an arrival radius within stopping distance".into());
            }
            if world
                .get::<NavigationTargetSettings>(id)
                .cloned()
                .unwrap_or_default()
                != target.settings
            {
                return Err(
                    "Reissue follow_navigation_target when changing active target settings".into(),
                );
            }
            let navigation = inspect_navigation_request(world, id)?;
            if navigation.revision != target.issued_revision
                || navigation.destination != target.issued_goal
            {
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
            let target =
                current(world, &id).ok_or("Target-tagged navigation sample has no live owner")?;
            // An explicit command at this boundary may replace an older sample.
            if request != target.request && sample.tick >= target.started_tick {
                return Err("Target request differs from sampled navigation owner".into());
            }
        }
    }
    Ok(())
}
