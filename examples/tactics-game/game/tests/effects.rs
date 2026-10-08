#[path = "../test_support/mod.rs"]
mod support;
use engine_features::{PARTICLE_EMITTER, ParticleState};
use game::{Phase, Unit};
use serde_json::json;
use support::Harness;

fn harness(effects: bool, small_campaign: bool) -> Harness {
    let builder = game::build().unwrap();
    let mut scene = game::scene(&builder).unwrap();
    for id in [game::effects::IMPACT, game::effects::RESTORATION] {
        scene.entities.remove(id);
        if effects {
            scene.entities.insert(
                id.into(),
                serde_json::from_value(json!({
                    "label":"XY effect test emitter", "parent":null,
                    "components":{
                        "engine.transform3d@1":{
                            "translation":[0,0,0], "rotation":[0,0,0,1], "scale":[1,1,1]
                        },
                        (PARTICLE_EMITTER):{"dimension":"xy", "velocity_min":[-1,0,0],
                            "velocity_max":[1,2,0], "lifetime_ticks":[60,60]}
                    }
                }))
                .unwrap(),
            );
        }
    }
    if small_campaign {
        let level = json!({
            "name":"Effects combat fixture", "briefing":"Use real attacks and mission travel.",
            "rows":vec!["..........";8],
            "players":[{"role":"scout","cell":[1,6]}],
            "enemies":[{"role":"drone","cell":[2,6]}]
        });
        scene
            .entities
            .get_mut(game::CONTROLLER)
            .unwrap()
            .components
            .get_mut(game::CAMPAIGN)
            .unwrap()["levels"] = json!([level.clone(), level]);
    }
    Harness {
        engine: builder.build(scene, 17).unwrap(),
        tape: vec![],
    }
}

#[test]
fn tactical_impact_restores_while_particles_are_alive() {
    let mut original = harness(true, false);
    original.click([2, 6]);
    original.click([4, 6]);
    original.click([7, 6]);
    assert_eq!(original.state().attacks, 1);
    assert_eq!(
        original
            .engine
            .world()
            .get::<ParticleState>(game::effects::IMPACT)
            .unwrap()
            .emitted,
        18
    );
    let mut restored = harness(true, false);
    restored
        .engine
        .restore(
            serde_json::from_str(
                &serde_json::to_string(&original.engine.checkpoint().unwrap()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    original.idle(30);
    restored.idle(30);
    assert_eq!(
        original.engine.snapshot().unwrap(),
        restored.engine.snapshot().unwrap()
    );
}

#[test]
fn healing_feedback_only_marks_existing_between_mission_restoration() {
    let mut game = harness(true, true);
    assert_eq!(
        game.engine
            .world()
            .get::<ParticleState>(game::effects::RESTORATION)
            .unwrap()
            .emitted,
        0
    );
    game.button("end_turn");
    for _ in 0..150 {
        if game.state().phase == Phase::Player {
            break;
        }
        game.idle(1);
    }
    assert!(game.engine.world().get::<Unit>(&game::id(100)).unwrap().hp < 7);
    game.click([2, 6]);
    game.click([2, 6]);
    assert_eq!(game.state().phase, Phase::Victory);
    game.button("next_mission");
    assert_eq!(game.state().level, 1);
    assert_eq!(
        game.engine.world().get::<Unit>(&game::id(100)).unwrap().hp,
        7
    );
    assert_eq!(
        game.engine
            .world()
            .get::<ParticleState>(game::effects::RESTORATION)
            .unwrap()
            .emitted,
        32
    );
}

#[test]
fn effects_absence_cannot_change_combat_outcomes() {
    let mut visible = harness(true, false);
    let mut absent = harness(false, false);
    visible.campaign();
    absent.campaign();
    assert_eq!(visible.state(), absent.state());
    assert!(
        visible
            .engine
            .world()
            .get::<ParticleState>(game::effects::RESTORATION)
            .unwrap()
            .emitted
            > 0
    );
    for id in visible.engine.world().query::<Unit>() {
        assert_eq!(
            visible.engine.world().get::<Unit>(&id),
            absent.engine.world().get::<Unit>(&id)
        );
    }
}
