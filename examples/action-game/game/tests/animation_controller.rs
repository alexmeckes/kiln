//! Input-only acceptance for Signal Run's imported character controller. These
//! tests keep mission rules authoritative and inspect ordinary checkpoint data.
#[path = "../test_support/mod.rs"]
mod support;

use engine_physics::CharacterMotor;
use game::{PLAYER, RIG};
use serde_json::Value;
use support::Harness;

const CONTROLLER: &str = "engine.animation_controller@1";
const CONTROLLER_STATE: &str = "engine.animation_controller_state@1";

fn rig_components(game: &Harness) -> Value {
    serde_json::to_value(game.engine.snapshot().unwrap()).unwrap()["scene"]["entities"][RIG]
        ["components"]
        .clone()
}

fn controller(game: &Harness) -> Value {
    let components = rig_components(game);
    assert!(
        components[CONTROLLER].is_object(),
        "Character lacks its controller"
    );
    assert!(components.get("engine.animation_machine@1").is_none());
    assert!(components.get("engine.animation_blend_graph@1").is_none());
    components[CONTROLLER_STATE].clone()
}

fn assert_state(game: &Harness, state: &str) -> Value {
    let observed = controller(game);
    assert_eq!(observed["state"], state, "Controller: {observed:#}");
    let snapshot = game.engine.snapshot().unwrap();
    assert_eq!(observed["decision"]["tick"], snapshot.tick - 1);
    assert_eq!(observed["decision"]["kind"], "tick");
    assert!(!observed["decision"]["reason"].as_str().unwrap().is_empty());
    assert!(
        observed["decision"]["matched"]
            .as_array()
            .unwrap()
            .contains(&observed["decision"]["selected"])
    );
    observed
}

fn assert_marker(game: &Harness, marker: &str, leaf: &str) {
    let selected = controller(game);
    let events = selected["events"].as_array().unwrap();
    assert!(
        events.iter().any(|event| event["kind"] == "marker"
            && event["marker"] == marker
            && event["leaf"] == leaf),
        "Missing {marker} in {events:?}"
    );
    assert!(events.iter().all(|event| event["leaf"] == leaf));
}

fn assert_gait_sync(game: &Harness, leader: &str, follower: &str) {
    let components = rig_components(game);
    let blend = &components["engine.animation_blend_state@1"];
    let clips = &components["engine.rig@1"]["clips"];
    let duration = |leaf: &str| clips[leaf]["duration_ticks"].as_u64().unwrap();
    let absolute = |leaf: &str| {
        blend["clips"][leaf]["cycles"].as_u64().unwrap() * duration(leaf)
            + blend["clips"][leaf]["position_ticks"].as_u64().unwrap()
    };
    assert_eq!(
        absolute(follower),
        absolute(leader) * duration(follower) / duration(leader)
    );
    assert!(blend["weights"]["movement"][leader].as_f64().unwrap() > 0.99);
}

fn grounded(game: &Harness) -> bool {
    game.engine
        .world()
        .get::<CharacterMotor>(PLAYER)
        .unwrap()
        .grounded
}

#[test]
fn physical_speed_selects_idle_walk_and_sprint_without_changing_mission_rules() {
    let mut game = Harness::new();
    game.idle(5);
    assert!(grounded(&game));
    assert_state(&game, "idle");
    let start = game.position();
    for _ in 0..12 {
        game.step(&[("move_x", -1.)]);
    }
    assert_state(&game, "locomotion");
    assert_gait_sync(&game, "walk", "run");
    assert!(game.position().distance(start) > 0.2);
    let walking_energy = game.state().stamina;
    let walking_clock =
        rig_components(&game)["engine.animation_blend_state@1"]["clips"]["walk"].clone();
    game.step(&[("move_x", -1.), ("sprint", 1.)]);
    let entry = assert_state(&game, "sprint");
    assert_eq!(entry["decision"]["from"], "locomotion");
    assert_eq!(entry["decision"]["taken"], true);
    assert_eq!(
        entry["previous_clips"]["run"]["position_ticks"]
            .as_u64()
            .unwrap(),
        walking_clock["position_ticks"].as_u64().unwrap() / 2
    );
    assert_eq!(
        entry["previous_clips"]["run"]["cycles"],
        walking_clock["cycles"]
    );
    for _ in 0..8 {
        game.step(&[("move_x", -1.), ("sprint", 1.)]);
    }
    assert_state(&game, "sprint");
    assert_gait_sync(&game, "run", "walk");
    assert_marker(&game, "step_left", "run");
    assert!(game.state().stamina < walking_energy);
    game.idle(30);
    assert_state(&game, "idle");
    assert_eq!(game.state().jumps, 0);
    assert_eq!(game.state().attacks, 0);
}

#[test]
fn jump_fall_and_landing_select_resolved_physics_and_pulse_interrupts_landing() {
    let mut game = Harness::new();
    game.idle(5);
    game.step(&[("jump", 1.)]);
    assert!(!grounded(&game));
    assert_state(&game, "jump");
    assert_marker(&game, "takeoff", "clip");
    assert_eq!(game.state().jumps, 1);
    let mut saw_fall = false;
    let mut landed = false;
    for _ in 0..120 {
        game.step(&[]);
        let motor = game.engine.world().get::<CharacterMotor>(PLAYER).unwrap();
        if !motor.grounded && motor.vertical_velocity < 0. {
            assert_state(&game, "fall");
            saw_fall = true;
        }
        if motor.grounded {
            assert!(assert_state(&game, "land")["fade"].is_object());
            assert_marker(&game, "landing", "clip");
            landed = true;
            break;
        }
    }
    assert!(
        saw_fall && landed,
        "Jump must descend and make ground contact"
    );
    game.step(&[("attack", 1.)]);
    let pulse = assert_state(&game, "pulse");
    assert_eq!(pulse["decision"]["from"], "land");
    assert_eq!(pulse["decision"]["taken"], true);
    assert!(pulse["fade"].is_object());
    assert_marker(&game, "pulse", "clip");
    assert_eq!(game.state().attacks, 1);
    for _ in 0..45 {
        game.step(&[("attack", 1.)]);
    }
    assert_eq!(
        game.state().attacks,
        1,
        "Controller events must not repeat game button edges"
    );
    assert_state(&game, "idle");
}

#[test]
fn interrupted_animation_and_physics_continue_from_identical_complete_checkpoint() {
    let mut original = Harness::new();
    original.idle(5);
    original.step(&[("move_x", -1.)]);
    assert!(controller(&original)["fade"].is_object());
    original.step(&[("jump", 1.)]);
    assert!(controller(&original)["fade"].is_object());
    original.step(&[("attack", 1.)]);
    let pulse = assert_state(&original, "pulse");
    assert_eq!(pulse["decision"]["from"], "jump");
    assert!(pulse["fade"].is_object());
    let checkpoint = serde_json::to_string(&original.engine.checkpoint().unwrap()).unwrap();
    let before = original.engine.snapshot().unwrap();
    let mut restored = Harness::new();
    restored
        .engine
        .restore(serde_json::from_str(&checkpoint).unwrap())
        .unwrap();
    assert_eq!(restored.engine.snapshot().unwrap(), before);
    assert_eq!(
        serde_json::to_string(&restored.engine.checkpoint().unwrap()).unwrap(),
        checkpoint
    );
    for tick in 0..120 {
        let actions = if tick < 8 {
            vec![("move_x", -0.3)]
        } else if tick == 60 {
            vec![("jump", 1.)]
        } else {
            Vec::new()
        };
        original.step(&actions);
        restored.step(&actions);
        assert_eq!(
            original.engine.snapshot().unwrap(),
            restored.engine.snapshot().unwrap(),
            "Complete state at continuation tick {tick}"
        );
        assert_eq!(
            serde_json::to_string(&original.engine.checkpoint().unwrap()).unwrap(),
            serde_json::to_string(&restored.engine.checkpoint().unwrap()).unwrap(),
            "Complete checkpoint at continuation tick {tick}"
        );
    }
    assert_eq!(original.state().attacks, 1);
    assert!(original.state().jumps >= 2);
}
