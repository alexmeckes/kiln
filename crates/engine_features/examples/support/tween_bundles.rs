//! Extend the existing UI-controls fixture; no game factory or device callbacks.
use super::{builder, id, observe, scene};
use engine_core::{
    Engine, EngineBuilder, InputState, ProfileOptions,
    scopes::OwnershipScopesPlugin,
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_features::*;
use serde_json::{Value, json};

fn configured(focused: bool, tweens: bool) -> Result<EngineBuilder, String> {
    let mut b = builder(focused)?;
    b.add_plugin(OwnershipScopesPlugin)?;
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "ui".into(),
            pause_policy: PausePolicy::Independent,
            scale: 512,
        }],
    })?;
    if focused && tweens {
        b.add_plugin(PropertyTargetsPlugin)?
            .add_plugin(TweenPlugin)?;
    }
    if tweens {
        b.add_plugin(TweenDomainsPlugin {
            domains: vec!["ui".into()],
        })?;
    }
    Ok(b)
}

fn source() -> Result<engine_model::Scene, String> {
    let mut source = scene()?;
    for index in [1, 2] {
        source
            .entities
            .get_mut(&id(index))
            .unwrap()
            .components
            .insert(UI_MOTION.into(), json!({"offset":[0,0]}));
    }
    Ok(source)
}

fn request(index: u32, clock: TweenClock) -> TweenRequest {
    TweenRequest {
        target: SequenceTarget {
            entity_id: id(index),
            property: "ui.offset".into(),
            parameter: None,
        },
        end: SequenceValue::Vec2([16., 0.]),
        duration_ticks: 4,
        easing: SequenceEasing::Linear,
        conflict: TweenConflict::Reject,
        clock,
        scope: None,
    }
}

fn offset(e: &Engine, index: u32) -> [f32; 2] {
    e.world().get::<UiMotion>(&id(index)).unwrap().offset
}

/// Every operation is also performed on a JSON-roundtripped candidate. This
/// includes controls and destruction, not just stepping an already loaded save.
fn boundary(
    e: &mut Engine,
    frames: &mut Vec<Value>,
    label: &str,
    apply: impl Fn(&mut Engine) -> Result<(), String>,
) -> Result<(), String> {
    let saved =
        serde_json::from_str(&serde_json::to_string(&e.checkpoint()?).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let mut restored = e.restored_candidate(saved)?;
    apply(e)?;
    apply(&mut restored)?;
    if e.checkpoint()? != restored.checkpoint()? {
        return Err(format!("Saved continuation differs at {label}"));
    }
    let mut frame = observe(e)?;
    frame["label"] = json!(label);
    frames.push(frame);
    Ok(())
}

fn metrics(e: &mut Engine) -> Result<Value, String> {
    let mut names = Vec::new();
    let mut validator_names = Vec::new();
    for _ in 0..4 {
        let mut ordinary = e.restored_candidate(e.checkpoint()?)?;
        // A constant host clock makes actual callback attempts observable on both targets.
        let (result, profile) = e.step_profiled_with_options(
            InputState::default(),
            &mut || 0.,
            ProfileOptions {
                restore_validators: true,
                world_validation_stages: true,
            },
        );
        result?;
        ordinary.step(InputState::default())?;
        if e.checkpoint()? != ordinary.checkpoint()? {
            return Err("Profiling changed idle state".into());
        }
        if !profile.clock_valid || profile.restore_validators.len() != e.restore_validator_count() {
            return Err("Incomplete idle restore validator profile".into());
        }
        if !profile
            .world_validation_stages
            .iter()
            .map(|s| (s.name.as_str(), s.duration_ms))
            .eq(["invariants", "projection", "model", "resources"].map(|name| (name, 0.)))
        {
            return Err("Incomplete idle world validation profile".into());
        }
        names.push(
            profile
                .systems
                .into_iter()
                .map(|row| row.name)
                .collect::<Vec<_>>(),
        );
        validator_names.push(
            profile
                .restore_validators
                .into_iter()
                .map(|row| row.name)
                .collect::<Vec<_>>(),
        );
    }
    let catalog = e.catalog();
    Ok(json!({
        "components":catalog["components"].as_object().unwrap().len(),
        "resources":catalog["resources"].as_object().unwrap().len(),
        "systems":catalog["systems"].as_array().unwrap().len(),
        "idle_callbacks":names,
        "idle_restore_validators":validator_names,
        "idle_checkpoint_bytes":serde_json::to_vec(&e.checkpoint()?).map_err(|e|e.to_string())?.len(),
    }))
}

fn variant(focused: bool) -> Result<Value, String> {
    let mut e = configured(focused, true)?.build(source()?, 17)?;
    let metrics = metrics(&mut e)?;
    let catalog = e.catalog();
    let mut frames = vec![observe(&e)?];
    boundary(&mut e, &mut frames, "start", |e| {
        *e = e.edited_candidate(|w| {
            start_tween(w, request(1, TweenClock::Gameplay))?;
            start_tween(w, request(2, TweenClock::Domain { name: "ui".into() }))?;
            Ok(())
        })?;
        Ok(())
    })?;
    boundary(&mut e, &mut frames, "advance", |e| {
        e.step(InputState::default())
    })?;
    if offset(&e, 1) != [4., 0.] || offset(&e, 2) != [2., 0.] {
        return Err("Wrong first samples".into());
    }
    boundary(&mut e, &mut frames, "pause", |e| {
        e.set_player_paused(true)?;
        e.advance(2, InputState::default())
    })?;
    if offset(&e, 1) != [4., 0.] || offset(&e, 2) != [6., 0.] {
        return Err("Gameplay/domain pause differs".into());
    }
    boundary(&mut e, &mut frames, "resume", |e| {
        e.set_player_paused(false)?;
        e.step(InputState::default())
    })?;
    boundary(&mut e, &mut frames, "complete", |e| {
        e.advance(4, InputState::default())
    })?;
    if offset(&e, 1) != [16., 0.] || offset(&e, 2) != [16., 0.] {
        return Err("Completion endpoint differs".into());
    }
    if !e.checkpoint()?.resources[RUNTIME_TWEENS]["entries"]
        .as_object()
        .unwrap()
        .is_empty()
    {
        return Err("Completed owners retained".into());
    }
    boundary(&mut e, &mut frames, "scoped cancellation", |e| {
        *e = e.edited_candidate(|w| {
            let owner = w.entity_lifetime(&id(90)).unwrap();
            let scope = w.create_scope(&owner, None)?;
            let mut r = request(1, TweenClock::Gameplay);
            r.end = SequenceValue::Vec2([32., 0.]);
            r.scope = Some(scope.clone());
            let ticket = start_tween(w, r)?;
            w.cancel_scope(&scope)?;
            if tween_observation(w, &ticket).is_some() {
                return Err("Scope did not release tween".into());
            }
            w.release_scope(&scope)?;
            Ok(())
        })?;
        e.step(InputState::default())
    })?;
    if offset(&e, 1) != [16., 0.] {
        return Err("Cancelled tween wrote target".into());
    }
    boundary(&mut e, &mut frames, "replace and cancel", |e| {
        *e = e.edited_candidate(|w| {
            let old = start_tween(w, request(1, TweenClock::Gameplay))?;
            if start_tween(w, request(1, TweenClock::Gameplay)).is_ok() {
                return Err("Competing writer admitted".into());
            }
            let mut r = request(1, TweenClock::Gameplay);
            r.conflict = TweenConflict::Replace;
            r.end = SequenceValue::Vec2([32., 0.]);
            let new = start_tween(w, r)?;
            if cancel_tween(w, &old)? || !cancel_tween(w, &new)? {
                return Err("Cancellation ticket identity differs".into());
            }
            Ok(())
        })?;
        Ok(())
    })?;
    boundary(&mut e, &mut frames, "start before destruction", |e| {
        *e = e.edited_candidate(|w| {
            start_tween(w, request(1, TweenClock::Gameplay))?;
            Ok(())
        })?;
        Ok(())
    })?;
    boundary(&mut e, &mut frames, "destroy", |e| {
        *e = e.edited_candidate(|w| {
            w.despawn(&id(1))?;
            Ok(())
        })?;
        Ok(())
    })?;
    boundary(&mut e, &mut frames, "recreate same UUID", |e| {
        let def = source()?.entities[&id(1)].clone();
        *e = e.edited_candidate(|w| w.spawn(&id(1), def))?;
        e.step(InputState::default())
    })?;
    if offset(&e, 1) != [0., 0.]
        || !e.checkpoint()?.resources[RUNTIME_TWEENS]["entries"]
            .as_object()
            .unwrap()
            .is_empty()
    {
        return Err("Expired tween wrote the new incarnation".into());
    }
    Ok(json!({"catalog":catalog,"metrics":metrics,"frames":frames}))
}

pub(super) fn run() -> Result<Value, String> {
    let mut baseline = configured(true, false)?.build(source()?, 17)?;
    let baseline = metrics(&mut baseline)?;
    let full = variant(false)?;
    let focused = variant(true)?;
    for (a, b) in full["frames"]
        .as_array()
        .unwrap()
        .iter()
        .zip(focused["frames"].as_array().unwrap())
    {
        for key in ["scene", "events", "tick", "seed", "fault"] {
            if a["snapshot"][key] != b["snapshot"][key] {
                return Err(format!("Cross-composition {key} differs"));
            }
        }
        if a["layout"] != b["layout"] {
            return Err("Cross-composition layout differs".into());
        }
        for (name, value) in b["snapshot"]["resources"].as_object().unwrap() {
            if &a["snapshot"]["resources"][name] != value {
                return Err(format!("Cross-composition resource {name} differs"));
            }
        }
    }
    Ok(json!({"passed":true,"baseline":baseline,"full":full,"focused":focused}))
}
