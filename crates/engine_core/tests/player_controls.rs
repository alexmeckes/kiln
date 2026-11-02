use engine_core::{EngineBuilder, EngineWorld, InputState, PlayerPause, SystemDescriptor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Game {
    paused: bool,
    steps: i32,
}
fn scene() -> engine_model::Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    scene
}
fn input(actions: &[(&str, f32)]) -> InputState {
    InputState {
        actions: actions.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        ..Default::default()
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause").unwrap();
    b.register_action("move", "Move", 0., 1.).unwrap();
    b.register_resource("test.game@1", Game::default(), |_| Ok(()))
        .unwrap();
    b.add_system(SystemDescriptor::new("game"), |w, _| {
        w.resource_mut::<Game>().unwrap().steps += 1;
        Ok(())
    })
    .unwrap();
    b
}
#[test]
fn pause_freezes_all_systems_clock_and_resumes_once_after_checkpoint() {
    let b = builder();
    let mut e = b.build(scene(), 17).unwrap();
    e.step(input(&[])).unwrap();
    e.step(input(&[("pause", 1.), ("move", 1.)])).unwrap();
    assert_eq!(e.tick(), 1);
    assert!(e.world().resource::<PlayerPause>().unwrap().paused);
    // Held pause is not retriggered, including after a checkpoint roundtrip.
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&e.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = e.restored_candidate(checkpoint).unwrap();
    for target in [&mut e, &mut restored] {
        target
            .advance(120, input(&[("pause", 1.), ("move", 1.)]))
            .unwrap();
        assert_eq!(target.tick(), 1);
        assert_eq!(target.world().resource::<Game>().unwrap().steps, 1);
        target.step(input(&[])).unwrap();
        let before = target.snapshot().unwrap().state_hash;
        target.advance(120, input(&[("move", 1.)])).unwrap();
        assert_eq!(target.snapshot().unwrap().state_hash, before);
        target.step(input(&[("pause", 1.)])).unwrap();
        target.advance(5, input(&[])).unwrap();
        assert_eq!(target.tick(), 7);
    }
    assert_eq!(
        e.snapshot().unwrap().state_hash,
        restored.snapshot().unwrap().state_hash
    );
    e.set_player_paused(true).unwrap();
    let saved = e.checkpoint().unwrap();
    restored.restore(saved).unwrap();
    restored.set_player_paused(false).unwrap();
    assert_eq!(restored.tick(), 7);
    restored.step(input(&[])).unwrap();
    assert_eq!(restored.tick(), 8);
}
#[test]
fn existing_game_adapter_is_atomic_and_controls_only_one_pause_flag() {
    fn read(w: &EngineWorld) -> bool {
        w.resource::<Game>().unwrap().paused
    }
    fn write(w: &mut EngineWorld, p: bool) -> Result<(), String> {
        let g = w.resource_mut::<Game>().unwrap();
        g.paused = p;
        g.steps = -1;
        Ok(())
    }
    let mut b = EngineBuilder::new();
    b.register_action("pause", "Pause", 0., 1.).unwrap();
    b.register_resource("test.game@1", Game::default(), |g| {
        if g.steps < 0 {
            Err("invalid step count".into())
        } else {
            Ok(())
        }
    })
    .unwrap();
    b.register_player_controls("pause", read, write).unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    let before = e.snapshot().unwrap().state_hash;
    assert!(e.set_player_paused(true).is_err());
    assert_eq!(e.snapshot().unwrap().state_hash, before);
    assert!(e.step(input(&[("pause", 1.)])).is_err());
    assert_eq!(e.snapshot().unwrap().state_hash, before);
    assert!(!e.player_controls().unwrap().paused);
}
#[test]
fn unregistered_games_keep_legacy_input_semantics() {
    let mut b = EngineBuilder::new();
    b.register_action("pause", "Game action", 0., 1.).unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    assert!(e.player_controls().is_none());
    assert!(e.set_player_paused(true).is_err());
    e.step(InputState {
        actions: BTreeMap::from([("pause".into(), 1.)]),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(e.tick(), 1);
}
