#[path = "../examples/support/controller_conformance.rs"]
mod fixture;

use engine_core::{Checkpoint, Engine, Transform};
use engine_features::{
    ANIMATION_CONTROLLER_STATE, AnimationBlendState, Joint, RootMotionState, TWO_BONE_IK,
};
use serde_json::{Value, json};

fn engine() -> Engine {
    fixture::builder()
        .unwrap()
        .build(fixture::scene(), 43)
        .unwrap()
}

fn observation(engine: &Engine) -> Value {
    engine.snapshot().unwrap().scene.entities[fixture::OWNER].components[ANIMATION_CONTROLLER_STATE]
        .clone()
}

fn resign(checkpoint: &mut Checkpoint) {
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
fn unequal_duration_sync_crosses_all_markers_without_zero_weight_suppression() {
    let mut engine = engine();
    assert!(
        observation(&engine)["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    for step in 1..=8 {
        engine.step(fixture::input(&[("speed", 0.)])).unwrap();
        let graph = engine
            .world()
            .get::<AnimationBlendState>(fixture::OWNER)
            .unwrap();
        assert_eq!(graph.clips["short"].position_ticks, step % 4);
        assert_eq!(graph.clips["long"].position_ticks, (step % 4) * 3);
        assert_eq!(graph.clips["long"].cycles, (step / 4) as u64);
        assert_eq!(graph.weights["mix"]["long"], 0.);
        let state = observation(&engine);
        let events = state["events"].as_array().unwrap();
        assert!(events.iter().all(|event| event["leaf"] == "long"));
        let markers: Vec<_> = events
            .iter()
            .filter(|event| event["kind"] == "marker")
            .map(|event| event["marker"].as_str().unwrap())
            .collect();
        match step % 4 {
            2 => assert_eq!(markers, ["footstep"]),
            0 => assert_eq!(markers, ["cycle_end", "cycle_start"]),
            _ => assert!(markers.is_empty()),
        }
        let output = engine
            .world()
            .get::<RootMotionState>(fixture::OWNER)
            .unwrap();
        assert!(output.delta[2] < 0. && output.delta[2] > -0.101);
        assert_eq!(output.delta_yaw, 0.);
        let hip = engine.world().get::<Transform>(fixture::HIP).unwrap();
        let rest = &engine.world().get::<Joint>(fixture::HIP).unwrap().rest;
        assert_eq!(
            hip, rest,
            "All authored hip motion is extracted in this fixture"
        );
    }
}

#[test]
fn interruption_captures_pre_ik_pose_and_action_offsets_never_move_the_owner() {
    let mut with_ik = engine();
    let mut plain_scene = fixture::scene();
    plain_scene
        .entities
        .get_mut(fixture::MODIFIER)
        .unwrap()
        .components
        .get_mut(TWO_BONE_IK)
        .unwrap()["weight"] = json!(0.);
    let mut without_ik = fixture::builder().unwrap().build(plain_scene, 43).unwrap();
    for engine in [&mut with_ik, &mut without_ik] {
        engine.step(fixture::input(&[("mode", 1.)])).unwrap();
        assert_eq!(
            engine
                .world()
                .get::<RootMotionState>(fixture::OWNER)
                .unwrap()
                .delta,
            [0.; 3]
        );
    }
    let expected = without_ik
        .world()
        .get::<Transform>(fixture::UPPER)
        .unwrap()
        .clone();
    assert_ne!(
        with_ik.world().get::<Transform>(fixture::UPPER),
        Some(&expected)
    );
    with_ik.step(fixture::input(&[("mode", -1.)])).unwrap();
    let state = observation(&with_ik);
    assert_eq!(state["state"], "recover");
    assert_eq!(state["fade"]["from_pose"]["upper"], json!(expected));
    assert!(
        with_ik
            .world()
            .get::<RootMotionState>(fixture::OWNER)
            .unwrap()
            .delta[2]
            < 0.
    );
}

#[test]
fn noninterruptible_fade_reports_blocking_and_one_shot_events_do_not_repeat() {
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(fixture::CONTROLLER)
        .unwrap()["transitions"][0]["interruptible"] = json!(false);
    let mut engine = fixture::builder().unwrap().build(scene, 43).unwrap();
    engine.step(fixture::input(&[("mode", 1.)])).unwrap();
    let mut finished = 0;
    for tick in 2..=6 {
        engine.step(fixture::input(&[("mode", -1.)])).unwrap();
        let state = observation(&engine);
        assert_eq!(state["state"], "action");
        assert_eq!(state["decision"]["selected"], 1);
        assert_eq!(state["decision"]["blocked_by_fade"], true);
        assert_eq!(state["decision"]["taken"], false);
        finished += engine
            .world()
            .events()
            .iter()
            .filter(|event| {
                event.kind == "animation.controller.finished" && event.tick + 1 == engine.tick()
            })
            .count();
        if tick > 3 {
            assert!(state["events"].as_array().unwrap().is_empty());
        }
        assert_eq!(
            engine
                .world()
                .get::<RootMotionState>(fixture::OWNER)
                .unwrap()
                .delta,
            [0.; 3]
        );
    }
    assert_eq!(finished, 1);
    engine.step(fixture::input(&[("mode", -1.)])).unwrap();
    assert_eq!(observation(&engine)["state"], "recover");
}

#[test]
fn paused_marker_observations_never_append_duplicate_gameplay_events() {
    let mut engine = engine();
    engine.step(fixture::input(&[("mode", 1.)])).unwrap();
    assert!(
        engine
            .world()
            .events()
            .iter()
            .any(|event| event.kind == "animation.controller.marker")
    );
    let sampled = observation(&engine);
    let history = engine.world().events().to_vec();
    for _ in 0..3 {
        engine
            .step(fixture::input(&[("mode", 1.), ("pause", 1.)]))
            .unwrap();
        assert_eq!(observation(&engine), sampled);
        // Engine events are a bounded retained history, not a per-tick queue.
        assert_eq!(engine.world().events(), history);
        assert_eq!(
            engine
                .world()
                .get::<RootMotionState>(fixture::OWNER)
                .unwrap()
                .delta,
            [0.; 3]
        );
    }
}

#[test]
fn multi_sample_yaw_motion_uses_the_interval_start_heading() {
    let mut engine = fixture::builder()
        .unwrap()
        .build(fixture::curved_scene(), 43)
        .unwrap();
    engine.step(fixture::input(&[("speed", 1.)])).unwrap();
    let output = engine
        .world()
        .get::<RootMotionState>(fixture::OWNER)
        .unwrap();
    let expected = glam::Quat::from_rotation_y(0.4).conjugate() * glam::Vec3::new(0.3, 0., -0.3);
    assert!((glam::Vec3::from_array(output.delta) - expected).length() < 1.0e-6);
    assert!(output.delta_yaw > 0.);
    assert_eq!(
        engine
            .world()
            .get::<Transform>(fixture::HIP)
            .unwrap()
            .rotation,
        [0., 0., 0., 1.]
    );
}

#[test]
fn complete_checkpoint_continuation_is_exact_at_every_tape_boundary() {
    let inputs = fixture::tape();
    let mut uninterrupted = engine();
    for input in &inputs {
        let checkpoint = uninterrupted.checkpoint().unwrap();
        let mut restored = engine();
        let roundtrip = serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap();
        restored.restore(roundtrip).unwrap();
        assert_eq!(
            restored.snapshot().unwrap(),
            uninterrupted.snapshot().unwrap()
        );
        uninterrupted.step(input.clone()).unwrap();
        restored.step(input.clone()).unwrap();
        assert_eq!(
            restored.snapshot().unwrap(),
            uninterrupted.snapshot().unwrap()
        );
        assert_eq!(
            restored.checkpoint().unwrap(),
            uninterrupted.checkpoint().unwrap()
        );
    }
}

#[test]
fn malformed_sync_event_and_transition_bindings_are_rejected_before_startup() {
    for case in [
        "graph",
        "self_sync",
        "duplicate_follower",
        "event_branch",
        "phase_leaf",
        "phase_follower",
        "condition_bound",
        "ratio",
    ] {
        let mut scene = fixture::scene();
        let components = &mut scene.entities.get_mut(fixture::OWNER).unwrap().components;
        let controller = components.get_mut(fixture::CONTROLLER).unwrap();
        match case {
            "graph" => controller["states"]["move"]["graph"] = json!("missing"),
            "self_sync" => {
                controller["states"]["move"]["sync_groups"][0]["followers"] = json!(["short"])
            }
            "duplicate_follower" => controller["states"]["move"]["sync_groups"]
                .as_array_mut()
                .unwrap()
                .push(json!({"leader":"short","followers":["long"]})),
            "event_branch" => controller["states"]["move"]["events"]["leaf"] = json!("mix"),
            "phase_leaf" => controller["transitions"][2]["sync"]["target_leaf"] = json!("missing"),
            "phase_follower" => controller["transitions"][2]["sync"]["target_leaf"] = json!("long"),
            "condition_bound" => {
                controller["transitions"][0]["conditions"][0]["value"] = json!(1e13)
            }
            "ratio" => {
                components.get_mut(engine_features::RIG).unwrap()["clips"]["long"]["duration_ticks"] =
                    json!(68)
            }
            _ => unreachable!(),
        }
        assert!(
            fixture::builder().unwrap().build(scene, 43).is_err(),
            "{case}"
        );
    }
}

#[test]
fn resigned_fade_clock_event_and_root_output_tampering_is_rejected_atomically() {
    let mut source = engine();
    source.step(fixture::input(&[("mode", 1.)])).unwrap();
    let original = source.checkpoint().unwrap();
    for case in [
        "fade_index",
        "fade_elapsed",
        "fade_missing_pose",
        "event_leaf",
        "previous_clock",
        "root_delta",
    ] {
        let mut checkpoint = original.clone();
        let components = &mut checkpoint
            .scene
            .entities
            .get_mut(fixture::OWNER)
            .unwrap()
            .components;
        let controller = components.get_mut(ANIMATION_CONTROLLER_STATE).unwrap();
        match case {
            "fade_index" => controller["fade"]["transition"] = json!(99),
            "fade_elapsed" => controller["fade"]["elapsed_ticks"] = json!(100),
            "fade_missing_pose" => {
                controller["fade"]["from_pose"]
                    .as_object_mut()
                    .unwrap()
                    .remove("upper");
            }
            "event_leaf" => {
                assert!(!controller["events"].as_array().unwrap().is_empty());
                controller["events"][0]["leaf"] = json!("unselected");
            }
            "previous_clock" => controller["previous_clips"]["action"]["position_ticks"] = json!(3),
            "root_delta" => {
                components
                    .get_mut(engine_features::ROOT_MOTION_STATE)
                    .unwrap()["delta"] = json!([1, 0, 0])
            }
            _ => unreachable!(),
        }
        resign(&mut checkpoint);
        let mut target = engine();
        let before = target.snapshot().unwrap();
        assert!(target.restore(checkpoint).is_err(), "{case}");
        assert_eq!(target.snapshot().unwrap(), before, "{case}");
    }
}
