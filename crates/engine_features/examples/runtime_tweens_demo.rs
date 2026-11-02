//! Engine-only deterministic native/Node-Wasm fixture; no example-game policy.
use engine_core::{
    EngineBuilder, InputState,
    scopes::OwnershipScopesPlugin,
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_features::*;
use serde_json::{Value, json};
const TARGET: &str = "a5200000-0000-4000-8000-000000000002";
fn run() -> Result<Value, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("pause")?;
    builder.add_plugin(OwnershipScopesPlugin)?;
    builder.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "ui".into(),
            pause_policy: PausePolicy::Independent,
            scale: 512,
        }],
    })?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(TweenDomainsPlugin {
        domains: vec!["ui".into()],
    })?;
    let scene=serde_json::from_value(json!({"schema_version":1,"id":"a5200000-0000-4000-8000-000000000000","label":"Runtime tween fixture","entities":{
        TARGET:{"label":"Unowned visual anchor","components":{"engine.transform3d@1":{"translation":[2,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}
    }})).map_err(|e|e.to_string())?;
    let mut engine = builder.build(scene, 7)?;
    let mut id = None;
    engine = engine.edited_candidate(|w| {
        id = Some(start_tween(
            w,
            TweenRequest {
                target: SequenceTarget {
                    entity_id: TARGET.into(),
                    property: "transform.translation".into(),
                    parameter: None,
                },
                end: SequenceValue::Vec3([10., 0., 0.]),
                duration_ticks: 4,
                easing: SequenceEasing::BackOut { overshoot: 1.70158 },
                conflict: TweenConflict::Reject,
                clock: TweenClock::Domain { name: "ui".into() },
                scope: None,
            },
        )?);
        Ok(())
    })?;
    engine.set_player_paused(true)?;
    let mut frames = vec![json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?})];
    for _ in 0..3 {
        engine.step(InputState::default())?;
        frames.push(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
    }
    let checkpoint = serde_json::from_str(
        &serde_json::to_string(&engine.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut restored = engine.restored_candidate(checkpoint)?;
    for _ in 0..6 {
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        if engine.checkpoint()? != restored.checkpoint()? {
            return Err("Tween checkpoint continuation diverged".into());
        }
        frames.push(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
    }
    if tween_observation(engine.world(), id.as_ref().unwrap()).is_some() {
        return Err("Completed tween retained ownership".into());
    }
    let mut spring_id = None;
    engine = engine.edited_candidate(|w| {
        spring_id = Some(start_tween(
            w,
            TweenRequest {
                target: SequenceTarget {
                    entity_id: TARGET.into(),
                    property: "transform.translation".into(),
                    parameter: None,
                },
                end: SequenceValue::Vec3([-2., 0., 0.]),
                duration_ticks: 8,
                easing: SequenceEasing::Spring {
                    oscillations: 2,
                    damping: 2,
                },
                conflict: TweenConflict::Reject,
                clock: TweenClock::Domain { name: "ui".into() },
                scope: None,
            },
        )?);
        Ok(())
    })?;
    engine.advance(6, InputState::default())?;
    let spring_checkpoint = engine.checkpoint()?;
    let mut spring_restored = engine.restored_candidate(spring_checkpoint.clone())?;
    let mut spring_frames =
        vec![json!({"snapshot":engine.snapshot()?,"checkpoint":spring_checkpoint})];
    for _ in 0..12 {
        engine.step(InputState::default())?;
        spring_restored.step(InputState::default())?;
        if engine.checkpoint() != spring_restored.checkpoint() {
            return Err("Spring mid-overshoot checkpoint diverged".into());
        }
        spring_frames
            .push(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
    }
    if tween_observation(engine.world(), spring_id.as_ref().unwrap()).is_some() {
        return Err("Completed spring retained ownership".into());
    }
    let easing_bits = [
        ("back_in", SequenceEasing::BackIn { overshoot: 1.70158 }),
        ("back_out", SequenceEasing::BackOut { overshoot: 1.70158 }),
        (
            "back_in_out",
            SequenceEasing::BackInOut { overshoot: 1.70158 },
        ),
        (
            "spring",
            SequenceEasing::Spring {
                oscillations: 2,
                damping: 3,
            },
        ),
    ]
    .into_iter()
    .map(|(name, curve)| {
        (
            name,
            (0..=64)
                .map(|k| curve.sample(k as f32 / 64.).to_bits())
                .collect::<Vec<_>>(),
        )
    })
    .collect::<std::collections::BTreeMap<_, _>>();
    Ok(
        json!({"frames":frames,"spring_frames":spring_frames,"easing_bits":easing_bits,"overshoot_checkpoint_roundtrip":true,"checkpoint_roundtrip":true,"completed_and_released":true,"catalog":engine.catalog()}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_runtime_tweens_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_runtime_tweens_demo());
}
