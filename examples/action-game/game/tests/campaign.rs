#[path = "../test_support/campaign.rs"]
mod support;
use engine_features::SessionTransition;
use engine_runtime::session::{SessionPhase, WorldSession};
use game::campaign::{CampaignRole, CampaignState, Mission, Progression};
use game::{Phase, SignalState};
use support::{CampaignHarness, bundle, input};

#[test]
fn hub_unlocks_are_game_rules_and_failed_choice_does_not_prepare_or_credit() {
    let mut game = CampaignHarness::new();
    let initial = game.session.snapshot().unwrap();
    game.button("mission_yard");
    assert_eq!(
        game.session.snapshot().unwrap().active_scene,
        initial.active_scene
    );
    assert_eq!(game.session.status().phase, SessionPhase::Active);
    let world = game.session.active().engine().world();
    assert!(world.resource::<Progression>().unwrap().clears.is_empty());
    assert!(
        world
            .resource::<SessionTransition>()
            .unwrap()
            .transition
            .is_none()
    );
    game.button("mission_district");
    assert_ne!(
        game.session.snapshot().unwrap().active_scene,
        initial.active_scene
    );
    game.step(&[("move_x", 1.)]);
    game.button("return_hub");
    assert_eq!(
        game.session.snapshot().unwrap().active_scene,
        initial.active_scene
    );
    assert!(
        game.session
            .active()
            .engine()
            .world()
            .resource::<Progression>()
            .unwrap()
            .clears
            .is_empty()
    );
}

#[test]
fn both_missions_complete_through_inputs_and_progress_survives_save_and_fresh_reentry() {
    let mut game = CampaignHarness::new();
    game.complete_campaign();
    let world = game.session.active().engine().world();
    let progression = world.resource::<Progression>().unwrap();
    assert_eq!(progression.clears.get(&Mission::District), Some(&1));
    assert_eq!(progression.clears.get(&Mission::RelayYard), Some(&1));
    assert_eq!(
        game::campaign::settings(world).unwrap().role,
        CampaignRole::Hub
    );
    assert_eq!(game.session.snapshot().unwrap().transition_sequence, 4);
    let save = serde_json::from_str(
        &serde_json::to_string(&game.session.save_game("Both sectors online").unwrap()).unwrap(),
    )
    .unwrap();
    let mut restored = WorldSession::from_builder(bundle(), 99, game::build().unwrap()).unwrap();
    restored.load_game(save).unwrap();
    assert_eq!(
        restored.snapshot().unwrap(),
        game.session.snapshot().unwrap()
    );
    for frame in [
        input(&[("mission_district", 1.)]),
        input(&[]),
        input(&[("jump", 1.)]),
        input(&[("move_z", -1.)]),
        input(&[("return_hub", 1.)]),
    ] {
        game.session.step(frame.clone()).unwrap();
        game.session.activate_pending().unwrap();
        restored.step(frame).unwrap();
        restored.activate_pending().unwrap();
        assert_eq!(
            restored.snapshot().unwrap(),
            game.session.snapshot().unwrap()
        );
    }
    game.button("mission_yard");
    let world = game.session.active().engine().world();
    let state = world.resource::<SignalState>().unwrap();
    assert_eq!(state.phase, Phase::Playing);
    assert_eq!(state.relays, 0);
    assert_eq!(state.kills, 0);
    assert_eq!(world.query::<game::Drone>().len(), 4);
    assert!(!world.resource::<CampaignState>().unwrap().credited);
    assert_eq!(world.resource::<Progression>().unwrap().clears.len(), 2);
}

#[test]
fn travel_entry_uses_authored_anchor_before_physics_and_repeated_visits_stay_bounded() {
    let mut source = bundle();
    let district = source
        .scenes
        .values_mut()
        .find(|scene| scene.label.contains("relay district"))
        .unwrap();
    district
        .entities
        .get_mut(&game::id(901))
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = serde_json::json!([1, 0.95, 12]);
    let mut game = WorldSession::from_builder(source, 17, game::build().unwrap()).unwrap();
    let hub_entities = game.active().engine().world().ids().len();
    for _ in 0..12 {
        game.step(input(&[("mission_district", 1.)])).unwrap();
        game.activate_pending().unwrap();
        let world = game.active().engine().world();
        assert_eq!(game::rules::position(world, game::PLAYER).unwrap().x, 1.);
        assert_eq!(world.resource::<SignalState>().unwrap().spawn[0], 1.);
        game.active().try_checkpoint().unwrap();
        game.step(input(&[("return_hub", 1.)])).unwrap();
        game.activate_pending().unwrap();
        assert_eq!(game.active().engine().world().ids().len(), hub_entities);
        assert_eq!(
            game.active()
                .engine()
                .world()
                .resource::<SignalState>()
                .unwrap()
                .relays,
            0
        );
        assert!(
            game.active()
                .engine()
                .world()
                .resource::<Progression>()
                .unwrap()
                .clears
                .is_empty()
        );
        game.active().try_checkpoint().unwrap();
    }
}

#[test]
fn relay_yard_extraction_requires_sentinel_clears_even_when_relays_start_online() {
    let source = bundle();
    let mut yard = source
        .scenes
        .values()
        .find(|scene| scene.label.contains("sentinel relay yard"))
        .unwrap()
        .clone();
    for entity in yard.entities.values_mut() {
        if let Some(relay) = entity.components.get_mut(game::RELAY) {
            relay["activated"] = serde_json::json!(true);
        }
    }
    let mut engine = game::build().unwrap().build(yard, 17).unwrap();
    engine.step(input(&[("interact", 1.)])).unwrap();
    let state = engine.world().resource::<SignalState>().unwrap();
    assert_eq!(state.relays, 3);
    assert_eq!(state.kills, 0);
    assert_eq!(state.phase, Phase::Playing);
    assert_eq!(engine.world().query::<game::Drone>().len(), 4);
}
