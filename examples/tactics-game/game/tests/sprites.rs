#[path = "../test_support/mod.rs"]
mod support;
use engine_core::InputState;
use engine_features::SpriteAnimationState;
use game::Unit;

#[test]
fn live_units_animate_walk_and_attack_and_restore_during_attack() {
    let mut harness = support::Harness::new();
    let mut saw_walk = false;
    let mut attack_checkpoint = None;
    for _ in 0..500 {
        harness.bot_action();
        for id in harness.engine.world().query::<Unit>() {
            let state = harness
                .engine
                .world()
                .get::<SpriteAnimationState>(&id)
                .expect("authored role templates animate every unit");
            saw_walk |= state.clip == "walk";
            if state.clip == "attack" && state.playing {
                attack_checkpoint = Some(harness.engine.checkpoint().unwrap());
            }
        }
        if saw_walk && attack_checkpoint.is_some() {
            break;
        }
    }
    assert!(saw_walk);
    let checkpoint = attack_checkpoint.expect("gameplay must trigger an attack clip");
    harness.engine.restore(checkpoint.clone()).unwrap();
    let mut restored = harness.engine.restored_candidate(checkpoint).unwrap();
    for _ in 0..30 {
        harness.engine.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(
            restored.checkpoint().unwrap(),
            harness.engine.checkpoint().unwrap()
        );
    }
}
