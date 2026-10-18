use super::*;
use crate::recipes::*;
use engine_core::{EngineWorld, TickContext, Transform};
fn source(w: &EngineWorld) -> Option<(String, ObjectiveGameFlow2d)> {
    let id = w.query::<ObjectiveGameFlow2d>().into_iter().next()?;
    Some((id.clone(), w.get::<ObjectiveGameFlow2d>(&id)?.clone()))
}
fn hash(s: &ObjectiveGameFlow2d) -> Result<String, String> {
    engine_core::canonical_hash(&(GAME_FLOW_RECIPE, s))
}
fn progress(
    w: &EngineWorld,
    s: &ObjectiveGameFlow2d,
) -> Result<BTreeMap<String, ObjectiveProgress>, String> {
    let mut result: BTreeMap<String, ObjectiveProgress> = BTreeMap::new();
    // Topological evaluation is bounded by 32 objectives, independent of map order.
    for _ in 0..s.objectives.len() {
        for (name, o) in &s.objectives {
            if result.contains_key(name) || o.prerequisites.iter().any(|p| !result.contains_key(p))
            {
                continue;
            }
            let unlocked = o.prerequisites.iter().all(|p| result[p].complete);
            let mut count = 0;
            for id in &o.targets {
                if w.get::<InteractionProgress>(id)
                    .ok_or("Objective interaction progress missing")?
                    .hold
                    .is_complete()
                {
                    count += 1;
                }
            }
            if !unlocked && count > 0 {
                return Err("Locked objective has completed interaction sources".into());
            }
            result.insert(
                name.clone(),
                ObjectiveProgress {
                    count,
                    unlocked,
                    complete: unlocked && count >= o.required_count,
                },
            );
        }
    }
    if result.len() != s.objectives.len() {
        return Err("Objective prerequisite cycle or missing name".into());
    }
    Ok(result)
}
fn hud(s: &ObjectiveGameFlow2d, state: &GameFlowState) -> String {
    match state.phase {
        RunPhase::Won => s.won_text.clone(),
        RunPhase::Failed => s.failed_text.clone(),
        RunPhase::Playing => {
            let completed = state.objectives.values().filter(|p| p.complete).count();
            let next = s.objectives.iter().find(|(name, _)| {
                let p = &state.objectives[*name];
                p.unlocked && !p.complete
            });
            let summary = format!("Objectives: {}/{}", completed, s.objectives.len());
            next.map_or(summary.clone(), |(name, o)| {
                format!(
                    "{summary}\n{}: {}/{}",
                    o.label, state.objectives[name].count, o.required_count
                )
            })
        }
    }
}
pub(super) fn initialize(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let Some((_, s)) = source(w) else {
        return Ok(());
    };
    if w.resource::<GameFlowState>()
        .unwrap()
        .source_hash
        .is_empty()
    {
        let mut state = GameFlowState {
            source_hash: hash(&s)?,
            objectives: progress(w, &s)?,
            ..Default::default()
        };
        state.hud = hud(&s, &state);
        *w.resource_mut::<GameFlowState>().unwrap() = state;
    }
    validate_world(w)
}
pub(super) fn validate_world(w: &EngineWorld) -> Result<(), String> {
    let state = w
        .resource::<GameFlowState>()
        .ok_or("Game flow state missing")?;
    let Some((_, s)) = source(w) else {
        if state != &GameFlowState::default() {
            return Err("Saved game flow state has no owner".into());
        }
        return Ok(());
    };
    if state.source_hash != hash(&s)? || state.objectives != progress(w, &s)? {
        return Err("Game flow source/counts changed; start a fresh runtime".into());
    }
    let won = s
        .win_objectives
        .iter()
        .all(|n| state.objectives[n].complete);
    let expected = if state.failure_observed {
        RunPhase::Failed
    } else if won {
        RunPhase::Won
    } else {
        RunPhase::Playing
    };
    if state.phase != expected
        || state.hud != hud(&s, state)
        || (state.failure_observed && s.failure.is_none())
    {
        return Err("Game flow phase/HUD/failure observation inconsistent".into());
    }
    Ok(())
}
pub(in crate::recipes) fn blocks_controls(w: &EngineWorld) -> bool {
    w.resource::<GameFlowState>().is_some_and(|s| {
        !s.source_hash.is_empty() && (s.phase != RunPhase::Playing || s.input_blocked)
    })
}
pub(in crate::recipes) fn target_enabled(w: &EngineWorld, id: &str) -> bool {
    if blocks_controls(w) {
        return false;
    }
    let Some((_, s)) = source(w) else { return true };
    let state = w.resource::<GameFlowState>().unwrap();
    s.objectives
        .iter()
        .find(|(_, o)| o.targets.iter().any(|t| t == id))
        .is_none_or(|(name, _)| state.objectives[name].unlocked && !state.objectives[name].complete)
}
pub(super) fn controls(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    let Some((id, s)) = source(w) else {
        return Ok(());
    };
    validate_world(w)?;
    let held = c.input.action(RESTART_RUN) > 0.;
    let previous = w.resource::<GameFlowState>().unwrap().clone();
    let restart = held && !previous.restart_held;
    if restart {
        let restarts = previous
            .restarts
            .checked_add(1)
            .filter(|n| *n <= engine_core::MAX_TICK)
            .ok_or("Restart count exhausted")?;
        let registry = w
            .extension::<BehaviorRegistry>()
            .cloned()
            .ok_or("Behavior registry missing")?;
        // Run before physical authority. A failed trusted reset quarantines all
        // partial writes; never save/retry a failed reset callback.
        registry.execute_bound_command(w, &id, &s.reset, c)?;
        let actor = w
            .get::<ControllableCharacter2d>(&id)
            .ok_or("Character missing after reset")?
            .clone();
        let pose = w
            .get_mut::<Transform>(&id)
            .ok_or("Character pose missing")?;
        pose.translation[0] = actor.spawn[0];
        pose.translation[1] = actor.spawn[1];
        engine_features::sprite_set_clip(w, &actor.visual, &actor.idle_clip, true)?;
        *w.resource_mut::<CharacterState>().unwrap() = CharacterState::default();
        for target in w.query::<InteractionProgress>() {
            w.get_mut::<InteractionProgress>(&target)
                .unwrap()
                .hold
                .reset()?;
        }
        *w.resource_mut::<InteractionState>().unwrap() = InteractionState::default();
        let mut state = GameFlowState {
            source_hash: hash(&s)?,
            objectives: progress(w, &s)?,
            restarts,
            restart_held: held,
            input_blocked: true,
            ..Default::default()
        };
        state.hud = hud(&s, &state);
        *w.resource_mut::<GameFlowState>().unwrap() = state;
    } else {
        let neutral = [MOVE_X, MOVE_Y, RESPAWN, INTERACT, RESTART_RUN]
            .iter()
            .all(|a| c.input.action(a) == 0.);
        let state = w.resource_mut::<GameFlowState>().unwrap();
        state.restart_held = held;
        if neutral {
            state.input_blocked = false;
        }
    }
    Ok(())
}
pub(super) fn update(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    let Some((id, s)) = source(w) else {
        return Ok(());
    };
    let mut state = w.resource::<GameFlowState>().unwrap().clone();
    if state.phase == RunPhase::Playing {
        state.objectives = progress(w, &s)?;
        // Preserve the sampled failure observation; restore never reruns a condition.
        // Restart's neutral barrier also prevents immediate failure on its reset tick.
        if !state.input_blocked {
            state.failure_observed = match &s.failure {
                Some(call) => w
                    .extension::<BehaviorRegistry>()
                    .ok_or("Behavior registry missing")?
                    .evaluate_bound_condition(w, &id, call, c)?,
                None => false,
            };
        }
        state.phase = if state.failure_observed {
            RunPhase::Failed
        } else if s
            .win_objectives
            .iter()
            .all(|n| state.objectives[n].complete)
        {
            RunPhase::Won
        } else {
            RunPhase::Playing
        };
        state.hud = hud(&s, &state);
        *w.resource_mut::<GameFlowState>().unwrap() = state;
    }
    validate_world(w)
}
