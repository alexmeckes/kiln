use super::super::CharacterState;
use super::*;
use engine_core::{EngineWorld, TickContext};
use engine_features::HoldOutcome;
fn source_hash(source: &InteractionTarget2d) -> Result<String, String> {
    engine_core::canonical_hash(&(INTERACTION_RECIPE, source))
}
pub(super) fn initialize(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in w.query::<InteractionTarget2d>() {
        let source = w.get::<InteractionTarget2d>(&id).unwrap();
        if w.get::<InteractionProgress>(&id).is_none() {
            w.insert(
                &id,
                InteractionProgress {
                    source_hash: source_hash(source)?,
                    hold: HoldInteraction::new(source.hold)?,
                },
            )?;
        }
    }
    validate_world(w)
}
pub(super) fn validate_world(w: &EngineWorld) -> Result<(), String> {
    for id in w.query::<InteractionTarget2d>() {
        let source = w.get::<InteractionTarget2d>(&id).unwrap();
        let state = w
            .get::<InteractionProgress>(&id)
            .ok_or("Interaction progress missing")?;
        state.hold.validate()?;
        if state.source_hash != source_hash(source)? || state.hold.config() != source.hold {
            return Err("Interaction progress source changed; start a fresh runtime rather than repinning saved progress".into());
        }
    }
    let state = w
        .resource::<InteractionState>()
        .ok_or("Interaction state missing")?;
    if let Some(selected) = &state.selected {
        let owner = w
            .query::<Interactor2d>()
            .into_iter()
            .next()
            .ok_or("Selected interaction has no owner")?;
        if !w
            .get::<Interactor2d>(&owner)
            .unwrap()
            .targets
            .contains(selected)
        {
            return Err("Selected target is outside the interactor's bindings".into());
        }
        let progress = w
            .get::<InteractionProgress>(selected)
            .ok_or("Selected target progress missing")?;
        if progress.hold.progress_percent()? != state.progress_percent {
            return Err("Interaction HUD progress disagrees with selected target".into());
        }
    } else if state.progress_percent != 0 || state.status != InteractionStatus::None {
        return Err("Unselected interaction cannot report target progress/status".into());
    }
    Ok(())
}
pub(super) fn update(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    let Some(owner) = w.query::<Interactor2d>().into_iter().next() else {
        return Ok(());
    };
    if super::super::game_flow::blocks_controls(w) {
        return Ok(());
    }
    let source = w.get::<Interactor2d>(&owner).unwrap().clone();
    let registry = w
        .extension::<BehaviorRegistry>()
        .cloned()
        .ok_or("Behavior capabilities missing")?;
    let position = w.world_matrix(&owner)?.w_axis;
    let previous = w
        .resource::<InteractionState>()
        .ok_or("Interaction state missing")?
        .clone();
    let held = c.input.action(INTERACT) > 0.;
    let respawns = w
        .resource::<CharacterState>()
        .ok_or("Character state missing")?
        .respawns;
    let interrupted = respawns != previous.respawns;
    // Sample every condition and position before invoking any completion command.
    // These are completed-physics observations, never the lossy event ring.
    let mut candidates = Vec::new();
    for id in &source.targets {
        let target = w
            .get::<InteractionTarget2d>(id)
            .ok_or("Interaction target missing")?;
        let point = w.world_matrix(id)?.w_axis;
        let dx = f64::from(position.x) - f64::from(point.x);
        let dy = f64::from(position.y) - f64::from(point.y);
        let distance = dx * dx + dy * dy;
        if distance > f64::from(target.radius).powi(2) {
            continue;
        }
        let allowed = super::super::game_flow::target_enabled(w, id)
            && match &target.eligibility {
                Some(call) => registry.evaluate_bound_condition(w, id, call, c)?,
                None => true,
            };
        let complete = w
            .get::<InteractionProgress>(id)
            .ok_or("Interaction progress missing")?
            .hold
            .is_complete();
        candidates.push((
            !allowed || complete,
            distance,
            id.clone(),
            allowed,
            complete,
        ));
    }
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let selected = candidates.first().map(|v| v.2.clone());
    let mut must_release = held
        && (previous.must_release
            || (previous.held && previous.selected != selected)
            || interrupted);
    let mut completed = None;
    for id in &source.targets {
        let eligible = !interrupted
            && selected.as_ref() == Some(id)
            && candidates.first().is_some_and(|v| v.3);
        let progress = w
            .get_mut::<InteractionProgress>(id)
            .ok_or("Interaction progress missing")?;
        if progress.hold.step(eligible, held && !must_release)? == HoldOutcome::Completed {
            completed = Some(id.clone());
            must_release = true;
        }
    }
    if let Some(id) = completed {
        let call = w
            .get::<InteractionTarget2d>(&id)
            .unwrap()
            .completion
            .clone();
        // The counter and effect share this tick. On error the engine quarantines
        // the entire runtime; it cannot checkpoint and later replay this call.
        registry.execute_bound_command(w, &id, &call, c)?;
    }
    let mut state = InteractionState {
        selected: selected.clone(),
        held,
        must_release,
        respawns,
        ..Default::default()
    };
    if let Some(id) = selected {
        let t = w
            .get::<InteractionTarget2d>(&id)
            .ok_or("Command removed its interaction target")?;
        let progress = &w
            .get::<InteractionProgress>(&id)
            .ok_or("Command removed progress")?
            .hold;
        state.progress_percent = progress.progress_percent()?;
        state.status = if progress.is_complete() {
            InteractionStatus::Complete
        } else if interrupted || !candidates[0].3 {
            InteractionStatus::Unavailable
        } else if must_release {
            InteractionStatus::Release
        } else if held {
            InteractionStatus::Charging
        } else {
            InteractionStatus::Ready
        };
        state.prompt = match state.status {
            InteractionStatus::Complete => format!("{} — Complete", t.prompt),
            InteractionStatus::Unavailable => t.unavailable_prompt.clone(),
            InteractionStatus::Release => "Release Interact before switching targets".into(),
            _ => format!("{} ({}%)", t.prompt, state.progress_percent),
        };
    }
    *w.resource_mut::<InteractionState>().unwrap() = state;
    Ok(())
}
