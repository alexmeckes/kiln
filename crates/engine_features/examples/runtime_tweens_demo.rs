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
                easing: SequenceEasing::SmoothStep,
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
    Ok(
        json!({"frames":frames,"checkpoint_roundtrip":true,"completed_and_released":true,"catalog":engine.catalog()}),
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
