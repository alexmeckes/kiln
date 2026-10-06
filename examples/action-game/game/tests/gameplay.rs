#[path = "../test_support/mod.rs"]
mod support;
use engine_physics::CharacterMotor;
use game::{PLAYER, Phase};
use support::Harness;

#[test]
fn complete_mission_requires_real_traversal_and_three_relays() {
    let mut game = Harness::new();
    game.mission();
    assert_eq!(game.state().phase, Phase::Complete);
    assert!(game.state().jumps >= 1);
    assert!(game.state().kills >= 2);
}

#[test]
fn stairs_climb_from_their_low_end_and_ramp_returns_to_ground() {
    let mut game = Harness::new();
    game.idle(5);
    game.move_to([-2., 10.]);
    game.move_to([-2., -1.5]);
    game.move_to([7., -1.5]);
    assert!(
        game.position().y > 2.8,
        "The courier must stand on the terrace"
    );
    game.move_to([7., 6.5]);
    assert!(
        game.position().y < 1.0,
        "The mesh ramp must reach the ground"
    );
}

#[test]
fn jump_and_animation_crossfade_resume_from_exact_checkpoint() {
    let mut original = Harness::new();
    original.idle(5);
    assert!(
        original
            .engine
            .world()
            .get::<CharacterMotor>(PLAYER)
            .unwrap()
            .grounded
    );
    original.step(&[("jump", 1.), ("move_z", -1.)]);
    original.step(&[("move_z", -1.)]);
    let checkpoint = serde_json::to_string(&original.engine.checkpoint().unwrap()).unwrap();
    let mut restored = Harness::new();
    restored
        .engine
        .restore(serde_json::from_str(&checkpoint).unwrap())
        .unwrap();
    for _ in 0..60 {
        original.step(&[("move_z", -1.)]);
        restored.step(&[("move_z", -1.)]);
        assert_eq!(
            original.engine.snapshot().unwrap().state_hash,
            restored.engine.snapshot().unwrap().state_hash
        );
    }
    assert_eq!(original.state().jumps, 1);
}

#[test]
fn held_buttons_do_not_auto_jump_or_pulse_and_sprint_is_bounded() {
    let mut game = Harness::new();
    game.idle(5);
    for _ in 0..100 {
        game.step(&[
            ("jump", 1.),
            ("attack", 1.),
            ("sprint", 1.),
            ("move_x", 0.1),
        ]);
    }
    assert_eq!(game.state().jumps, 1);
    assert_eq!(game.state().attacks, 1);
    assert!(game.state().stamina < 100);
}

#[test]
fn defeat_and_restart_restore_authored_drone_spawns_and_mission_state() {
    let mut game = Harness::new();
    game.lose();
    assert_eq!(game.state().health, 0);
    game.button("restart");
    assert_eq!(game.state().phase, Phase::Playing);
    assert_eq!(game.state().health, 100);
    assert_eq!(game.state().relays, 0);
    assert_eq!(game.engine.world().query::<game::Drone>().len(), 4);
}
