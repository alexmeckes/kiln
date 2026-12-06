//! Effects follow genuine gameplay inputs and preserve the same physical game.
#[path = "../test_support/scene.rs"]
mod scene;

use engine_core::{Engine, InputState};
use engine_features::{PARTICLE_EMITTER, ParticleState};
use serde_json::json;

fn engine(effects: bool) -> Engine {
    let builder = game::build().unwrap();
    let mut scene = scene::load(&builder, "main");
    for id in [
        game::effects::PULSE,
        game::effects::DUST,
        game::effects::RELAY,
    ] {
        scene.entities.remove(id);
        if effects {
            scene.entities.insert(
                id.into(),
                serde_json::from_value(json!({
                    "label":"Effect test emitter", "parent":null,
                    "components":{
                        "engine.transform3d@1":{
                            "translation":[0,0,0], "rotation":[0,0,0,1], "scale":[1,1,1]
                        },
                        (PARTICLE_EMITTER):{"lifetime_ticks":[60,60]}
                    }
                }))
                .unwrap(),
            );
        }
    }
    builder.build(scene, 17).unwrap()
}

fn tape() -> Vec<InputState> {
    serde_json::from_str::<serde_json::Value>(include_str!("../../tests/mission.scenario.json"))
        .unwrap()["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| serde_json::from_value(value.clone()).unwrap())
        .collect()
}

#[test]
fn pulse_relay_and_resolved_movement_emit_without_changing_mission_results() {
    let mut visible = engine(true);
    let mut absent = engine(false);
    for input in tape() {
        visible.step(input.clone()).unwrap();
        absent.step(input).unwrap();
    }
    for id in [
        game::effects::PULSE,
        game::effects::DUST,
        game::effects::RELAY,
    ] {
        assert!(
            visible.world().get::<ParticleState>(id).unwrap().emitted > 0,
            "{id}"
        );
    }
    assert_eq!(
        serde_json::to_value(visible.world().resource::<game::SignalState>()).unwrap(),
        serde_json::to_value(absent.world().resource::<game::SignalState>()).unwrap()
    );
    assert_eq!(
        game::rules::position(visible.world(), game::PLAYER).unwrap(),
        game::rules::position(absent.world(), game::PLAYER).unwrap()
    );
    assert_eq!(
        visible.world().query::<game::Drone>(),
        absent.world().query::<game::Drone>()
    );
}

#[test]
fn live_impact_bursts_restore_exactly_and_idle_feet_do_not_emit_dust() {
    let mut original = engine(true);
    let mut restored = engine(true);
    for _ in 0..24 {
        original.step(InputState::default()).unwrap();
    }
    assert_eq!(
        original
            .world()
            .get::<ParticleState>(game::effects::DUST)
            .unwrap()
            .emitted,
        0
    );
    let mut original = engine(true);
    let inputs = tape();
    let saved_at = inputs
        .iter()
        .position(|input| {
            original.step(input.clone()).unwrap();
            !original
                .world()
                .get::<ParticleState>(game::effects::PULSE)
                .unwrap()
                .particles
                .is_empty()
        })
        .expect("Input-only mission produces pulse impacts");
    restored
        .restore(
            serde_json::from_str(&serde_json::to_string(&original.checkpoint().unwrap()).unwrap())
                .unwrap(),
        )
        .unwrap();
    for input in inputs.into_iter().skip(saved_at + 1).take(80) {
        original.step(input.clone()).unwrap();
        restored.step(input).unwrap();
        assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}
