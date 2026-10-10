#[allow(dead_code)]
#[path = "../examples/support/navigation_advanced.rs"]
mod advanced;
#[allow(dead_code)]
#[path = "../examples/support/navigation_demo.rs"]
mod demo;

use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::{BEHAVIOR, BehaviorRegistry, BehaviorState, FeaturesPlugin};
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    register_navigation_behaviors(&mut registry).unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder.add_plugin(PhysicsNavigationPlugin).unwrap();
    builder
        .register_action("cancel", "Cancel route", 0., 1.)
        .unwrap();
    builder
}
fn move_call(destination: [f32; 3]) -> Value {
    let [x, y, z] = destination;
    json!({"capability":"navigation.move_to","arguments":{
        "x":{"kind":"literal","value":{"type":"number","value":x}},
        "y":{"kind":"literal","value":{"type":"number","value":y}},
        "z":{"kind":"literal","value":{"type":"number","value":z}}
    }})
}
fn behavior(destination: [f32; 3]) -> Value {
    json!({"initial":"moving","states":[
        {"name":"moving","enter":[move_call(destination)],"transitions":[
            {"to":"cancelling","priority":10,"trigger":{"kind":"input","action":"cancel"}},
            {"to":"arrived","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.arrived"}]},
            {"to":"blocked","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.blocked"}]},
            {"to":"failed","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.failed"}]}
        ]},
        {"name":"cancelling","enter":[{"capability":"navigation.cancel"}],"transitions":[
            {"to":"cancelled","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.cancelled"}]}
        ]},
        {"name":"cancelled"},{"name":"arrived"},{"name":"blocked"},{"name":"failed"}
    ]})
}
fn scene(blocked: bool, destination: [f32; 3]) -> engine_model::Scene {
    let mut scene = demo::scene(false, blocked, destination);
    let actor = scene.entities.get_mut(demo::ACTOR).unwrap();
    actor.components.get_mut(NAV_AGENT).unwrap()["destination"] = Value::Null;
    actor
        .components
        .insert(BEHAVIOR.into(), behavior(destination));
    scene
}
fn behavior_state(engine: &Engine, id: &str) -> String {
    engine
        .world()
        .get::<BehaviorState>(id)
        .unwrap()
        .state
        .clone()
}
fn sign(checkpoint: &mut engine_core::Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}

#[test]
fn authored_movement_starts_same_tick_and_observes_arrival_after_completed_physics() {
    let mut engine = builder().build(scene(false, [-2.9, 0., 0.]), 1).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<NavigationAgent>(demo::ACTOR)
            .unwrap()
            .destination,
        None
    );
    engine.step(InputState::default()).unwrap();
    let request = inspect_navigation_request(engine.world(), demo::ACTOR).unwrap();
    assert_eq!(request.revision, 1);
    assert_eq!(request.sampled_revision, 1);
    assert!(!request.pending);
    assert_eq!(behavior_state(&engine, demo::ACTOR), "moving");
    engine.advance(12, InputState::default()).unwrap();
    assert_eq!(behavior_state(&engine, demo::ACTOR), "arrived");
    assert_eq!(
        inspect_navigation_request(engine.world(), demo::ACTOR)
            .unwrap()
            .status,
        NavigationStatus::Arrived
    );
}

#[test]
fn blocked_and_unreachable_are_authoritative_distinct_behavior_outcomes() {
    for (blocked, goal, expected) in [
        (true, demo::GOAL, "blocked"),
        (false, demo::ISLAND, "failed"),
    ] {
        let mut engine = builder().build(scene(blocked, goal), 1).unwrap();
        engine.advance(350, InputState::default()).unwrap();
        assert_eq!(behavior_state(&engine, demo::ACTOR), expected);
        let state = engine
            .world()
            .get::<NavigationAgentState>(demo::ACTOR)
            .unwrap();
        assert!(state.route.is_some());
        assert!(!state.reason.is_empty());
        assert_eq!(
            state.last_motion.as_ref().unwrap().requested_displacement,
            [0.; 3]
        );
    }
}

#[test]
fn cancellation_submits_zero_motion_and_preserves_checkpoint_continuation() {
    let mut engine = builder().build(scene(false, demo::GOAL), 1).unwrap();
    engine.advance(20, InputState::default()).unwrap();
    let before = engine.checkpoint().unwrap();
    let cancel = InputState {
        actions: BTreeMap::from([("cancel".into(), 1.)]),
        ..Default::default()
    };
    engine.step(cancel.clone()).unwrap();
    assert_eq!(behavior_state(&engine, demo::ACTOR), "cancelling");
    let state = engine
        .world()
        .get::<NavigationAgentState>(demo::ACTOR)
        .unwrap();
    assert_eq!(state.status, NavigationStatus::Idle);
    assert_eq!(state.request.revision, 2);
    assert_eq!(
        state.last_motion.as_ref().unwrap().requested_displacement,
        [0.; 3]
    );
    engine.advance(5, InputState::default()).unwrap();
    let expected = engine.checkpoint().unwrap();
    assert_eq!(behavior_state(&engine, demo::ACTOR), "cancelled");
    engine.restore(before).unwrap();
    engine.step(cancel).unwrap();
    engine.advance(5, InputState::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), expected);
}

#[test]
fn new_same_goal_request_hides_stale_arrival_and_restores_pending_identity() {
    let mut engine = builder().build(scene(false, [-2.9, 0., 0.]), 1).unwrap();
    engine.advance(12, InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_request(engine.world(), demo::ACTOR)
            .unwrap()
            .status,
        NavigationStatus::Arrived
    );
    let mut pending = engine
        .edited_candidate(|world| {
            move_navigation_to(world, demo::ACTOR, [-2.9, 0., 0.]).map(|_| ())
        })
        .unwrap();
    let observation = inspect_navigation_request(pending.world(), demo::ACTOR).unwrap();
    assert!(observation.pending);
    assert_eq!((observation.revision, observation.sampled_revision), (2, 1));
    let checkpoint = pending.checkpoint().unwrap();
    pending.step(InputState::default()).unwrap();
    assert!(
        !inspect_navigation_request(pending.world(), demo::ACTOR)
            .unwrap()
            .pending
    );
    let expected = pending.checkpoint().unwrap();
    pending.restore(checkpoint).unwrap();
    pending.step(InputState::default()).unwrap();
    assert_eq!(pending.checkpoint().unwrap(), expected);
}

#[test]
fn retrying_same_blocked_goal_starts_a_fresh_route_budget() {
    let mut engine = builder().build(scene(true, demo::GOAL), 1).unwrap();
    engine.advance(350, InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_request(engine.world(), demo::ACTOR)
            .unwrap()
            .status,
        NavigationStatus::Blocked
    );
    engine = engine
        .edited_candidate(|world| move_navigation_to(world, demo::ACTOR, demo::GOAL).map(|_| ()))
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let state = engine
        .world()
        .get::<NavigationAgentState>(demo::ACTOR)
        .unwrap();
    assert_eq!(state.status, NavigationStatus::Following);
    assert_eq!(state.replan_count, 0);
    assert_eq!(state.request.sampled_revision, 2);
}

#[test]
fn airborne_cancel_preserves_gravity_and_replays_without_resubmitting_traversal() {
    let mut scene = advanced::scene(false);
    scene
        .entities
        .get_mut(advanced::ACTOR)
        .unwrap()
        .components
        .insert(BEHAVIOR.into(), behavior([3., 0., 0.]));
    let mut engine = builder().build(scene, 1).unwrap();
    for _ in 0..120 {
        engine.step(InputState::default()).unwrap();
        if engine
            .world()
            .get::<NavigationAgentState>(advanced::ACTOR)
            .unwrap()
            .traversal
            .as_ref()
            .is_some_and(|state| state.airborne)
        {
            break;
        }
    }
    assert!(
        !engine
            .world()
            .get::<CharacterMotor>(advanced::ACTOR)
            .unwrap()
            .grounded
    );
    engine = engine
        .edited_candidate(|world| cancel_navigation(world, advanced::ACTOR).map(|_| ()))
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    let state = engine
        .world()
        .get::<NavigationAgentState>(advanced::ACTOR)
        .unwrap();
    assert!(state.traversal.is_none());
    assert_eq!(state.status, NavigationStatus::Idle);
    assert_eq!(
        state.last_motion.as_ref().unwrap().requested_displacement,
        [0.; 3]
    );
    assert_ne!(
        state.last_motion.as_ref().unwrap().applied_displacement[1],
        0.
    );
    assert!(
        !engine
            .world()
            .get::<CharacterMotor>(advanced::ACTOR)
            .unwrap()
            .jump
    );
    engine.advance(10, InputState::default()).unwrap();
    let expected = engine.checkpoint().unwrap();
    engine.restore(saved).unwrap();
    engine.advance(11, InputState::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), expected);
}

#[test]
fn command_validation_rejects_invalid_targets_coordinates_and_displacement_authority() {
    for invalid in ["coordinates", "motor", "root_motion"] {
        let mut scene = scene(false, demo::GOAL);
        let components = &mut scene.entities.get_mut(demo::ACTOR).unwrap().components;
        match invalid {
            "coordinates" => {
                components.get_mut(BEHAVIOR).unwrap()["states"][0]["enter"][0] =
                    move_call([100_001., 0., 0.])
            }
            "motor" => {
                components.remove(CHARACTER_MOTION);
            }
            _ => {
                components.insert(CHARACTER_ROOT_MOTION.into(), json!({"rig":demo::ACTOR}));
            }
        }
        let mut registry = BehaviorRegistry::builtin();
        register_navigation_behaviors(&mut registry).unwrap();
        let diagnostics = registry.validate_scene(&scene);
        assert!(
            !diagnostics.is_empty(),
            "behavior contract accepted {invalid}"
        );
        if invalid == "root_motion" {
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.message.contains("root motion"))
            );
        }
        assert!(builder().build(scene, 1).is_err(), "accepted {invalid}");
    }
    let engine = builder().build(scene(false, demo::GOAL), 1).unwrap();
    let before = engine.checkpoint().unwrap();
    assert!(
        engine
            .edited_candidate(
                |world| move_navigation_to(world, demo::ACTOR, [f32::NAN, 0., 0.]).map(|_| ())
            )
            .is_err()
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn forged_navigation_request_clock_and_revision_are_rejected_atomically() {
    let mut engine = builder().build(scene(false, demo::GOAL), 1).unwrap();
    engine.advance(8, InputState::default()).unwrap();
    let before = engine.checkpoint().unwrap();
    for (field, value) in [
        ("sampled_revision", json!(2)),
        ("kind", Value::Null),
        ("submitted_tick", json!(999)),
        ("submitted_tick", Value::Null),
    ] {
        let mut invalid = before.clone();
        invalid
            .scene
            .entities
            .get_mut(demo::ACTOR)
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT_STATE)
            .unwrap()["request"][field] = value;
        sign(&mut invalid);
        assert!(engine.restore(invalid).is_err(), "accepted forged {field}");
        assert_eq!(engine.checkpoint().unwrap(), before);
    }
}

#[test]
fn legacy_policy_clear_does_not_masquerade_as_an_explicit_cancel_request() {
    let mut source = scene(false, demo::GOAL);
    source.entities.get_mut(demo::ACTOR).unwrap().components.get_mut(BEHAVIOR).unwrap()["states"][0]["transitions"]
        .as_array_mut().unwrap().push(json!({"to":"cancelled","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.cancelled"}]}));
    let mut engine = builder().build(source, 1).unwrap();
    engine.advance(20, InputState::default()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent>(demo::ACTOR).unwrap().clone();
            agent.destination = None;
            world.insert(demo::ACTOR, agent)
        })
        .unwrap();
    engine.advance(2, InputState::default()).unwrap();
    assert_eq!(behavior_state(&engine, demo::ACTOR), "moving");
    assert_eq!(
        inspect_navigation_request(engine.world(), demo::ACTOR)
            .unwrap()
            .status,
        NavigationStatus::Idle
    );
    engine = engine
        .edited_candidate(|world| cancel_navigation(world, demo::ACTOR).map(|_| ()))
        .unwrap();
    engine.advance(2, InputState::default()).unwrap();
    assert_eq!(behavior_state(&engine, demo::ACTOR), "cancelled");
}
