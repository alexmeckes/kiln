#[path = "../test_support/mod.rs"]
mod support;
use game::{Phase, Team, Unit};
use support::Harness;

#[test]
fn movement_is_bounded_and_spends_exactly_one_action() {
    let mut game = Harness::new();
    game.click([1, 3]);
    assert_eq!(game::cell(game.engine.world(), &game::id(100)), [1, 3]);
    assert_eq!(
        game.engine.world().get::<Unit>(&game::id(100)).unwrap().ap,
        1
    );
    game.click([2, 1]); // Machinery blocks this cell.
    assert_eq!(game::cell(game.engine.world(), &game::id(100)), [1, 3]);
    assert_eq!(game.state().moves, 1);
    game.click([9, 7]); // Outside the remaining movement budget.
    assert_eq!(game.state().moves, 1);
}

#[test]
fn real_inputs_clear_every_mission_with_bounded_ai_and_progression() {
    let mut game = Harness::new();
    game.campaign();
    assert_eq!(game.state().missions_completed, 3);
    assert_eq!(game.state().level, 2);
    assert_eq!(game.state().kills, 12);
    assert!(game.state().attacks >= 12);
    assert!(game::units(game.engine.world(), Team::Enemy).is_empty());
    assert!(!game::units(game.engine.world(), Team::Player).is_empty());
    game.button("end_turn");
    assert_eq!(game.state().level, 0);
    assert_eq!(game.state().phase, Phase::Player);
    assert_eq!(game.state().missions_completed, 0);
}

#[test]
fn passive_loss_and_restart_restore_squad_and_terrain() {
    let mut game = Harness::new();
    game.lose();
    assert!(game::units(game.engine.world(), Team::Player).is_empty());
    game.button("restart");
    assert_eq!(game.state().phase, Phase::Player);
    assert_eq!(game.state().turn, 1);
    assert_eq!(game::units(game.engine.world(), Team::Player).len(), 2);
    assert_eq!(
        game.engine.world().get::<Unit>(&game::id(100)).unwrap().hp,
        9
    );
}

#[test]
fn checkpoint_preserves_mid_motion_and_mid_enemy_continuation() {
    let mut original = Harness::new();
    original.click([1, 3]);
    let checkpoint = original.engine.checkpoint().unwrap();
    assert!(!original.state().motions.is_empty());
    let mut restored = Harness::new();
    restored
        .engine
        .restore(serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap())
        .unwrap();
    for input in [
        engine_core::InputState {
            actions: [("end_turn".into(), 1.)].into(),
         messages: Vec::new(),},
        engine_core::InputState::default(),
    ] {
        original.step(input.clone());
        restored.step(input);
    }
    original.idle(25);
    restored.idle(25);
    assert_eq!(
        original.engine.snapshot().unwrap(),
        restored.engine.snapshot().unwrap()
    );
    let checkpoint = original.engine.checkpoint().unwrap();
    assert_eq!(original.state().phase, Phase::Enemy);
    restored.engine.restore(checkpoint).unwrap();
    original.idle(80);
    restored.idle(80);
    assert_eq!(
        original.engine.snapshot().unwrap(),
        restored.engine.snapshot().unwrap()
    );
}

#[test]
fn keyboard_pointer_and_outside_board_inputs_respect_selection() {
    let mut keyboard = Harness::new();
    keyboard.button("cursor_up");
    keyboard.button("confirm");
    let mut pointer = Harness::new();
    pointer.click([1, 5]);
    assert_eq!(
        game::cell(keyboard.engine.world(), &game::id(100)),
        game::cell(pointer.engine.world(), &game::id(100))
    );
    pointer.step(engine_core::InputState {
        actions: [
            ("pointer_x".into(), 0.75),
            ("pointer_y".into(), 0.75),
            ("pointer_press".into(), 1.),
        ]
        .into(),
     messages: Vec::new(),});
    assert_eq!(pointer.state().moves, 1);
    pointer.button("next_unit");
    assert_eq!(pointer.state().selected, Some(game::id(101)));
}

#[test]
fn invalid_authored_campaign_is_rejected_before_startup() {
    let builder = game::build().unwrap();
    let mut scene = game::scene(&builder).unwrap();
    scene
        .entities
        .get_mut(game::CONTROLLER)
        .unwrap()
        .components
        .get_mut(game::CAMPAIGN)
        .unwrap()["levels"][0]["enemies"][0]["cell"] = serde_json::json!([2, 1]);
    assert!(builder.build(scene, 17).is_err());
}

#[test]
fn ranged_combat_obeys_cover_range_health_and_action_points() {
    let mut game = Harness::new();
    game.click([2, 6]);
    game.click([8, 2]); // Beyond the Scout's range.
    assert_eq!(game.state().attacks, 0);
    game.click([4, 6]);
    game.click([7, 6]);
    assert_eq!(
        game.engine.world().get::<Unit>(&game::id(202)).unwrap().hp,
        1
    );
    assert_eq!(
        game.engine.world().get::<Unit>(&game::id(101)).unwrap().ap,
        0
    );
    game.click([7, 6]);
    assert_eq!(game.state().attacks, 1);
}
