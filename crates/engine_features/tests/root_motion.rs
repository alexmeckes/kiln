#[path = "../examples/support/root_motion_demo.rs"]
mod demo;
use engine_core::{Engine, InputState, SystemDescriptor, Transform};
use engine_features::*;
use serde_json::{Value, json};

fn engine() -> Engine {
    demo::builder().unwrap().build(demo::scene(), 11).unwrap()
}
fn output(engine: &Engine) -> &RootMotionState {
    engine.world().get::<RootMotionState>(demo::ROOT).unwrap()
}
fn component<'a>(scene: &'a mut engine_model::Scene, name: &str) -> &'a mut Value {
    scene
        .entities
        .get_mut(demo::ROOT)
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}
fn rechecksum(checkpoint: &mut engine_core::Checkpoint) {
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
fn leaf_motion_crosses_loop_seams_without_pose_offset_or_parameter_jump() {
    let mut engine = engine();
    assert_eq!(output(&engine).delta, [0.; 3]);
    for speed in [0., 1., 0.5, 1., 1., 0., 1., 1.] {
        engine.step(demo::input(&[("speed", speed)])).unwrap();
        assert_eq!(output(&engine).delta, [speed, 0., 0.]);
        assert_eq!(
            engine
                .world()
                .get::<Transform>(demo::HIP)
                .unwrap()
                .translation[0],
            0.
        );
    }
    assert_eq!(
        engine.world().resource::<demo::Consumer>().unwrap().total,
        [5.5, 0., 0.]
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::ROOT)
            .unwrap()
            .translation,
        [5.5, 0., 0.]
    );
    assert_eq!(
        engine
            .world()
            .get::<AnimationBlendState>(demo::ROOT)
            .unwrap()
            .clips["run"]
            .cycles,
        2
    );
}

#[test]
fn unselected_axes_and_masked_descendants_keep_their_authored_pose() {
    let mut engine = engine();
    engine
        .step(demo::input(&[("speed", 1.), ("upper", 1.)]))
        .unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HIP)
            .unwrap()
            .translation,
        [0., 2., 0.]
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HAND)
            .unwrap()
            .translation,
        [3., 0., 0.]
    );
    assert_eq!(output(&engine).delta, [1., 0., 0.]);
}

#[test]
fn masked_override_and_additive_layers_combine_leaf_displacements() {
    for (mode, expected) in [("override", 1.5), ("additive", 2.)] {
        let mut scene = demo::scene();
        component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mask"] = json!(["hip"]);
        component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mode"] = json!(mode);
        component(&mut scene, RIG)["clips"]["strike"]["tracks"][0]["keys"] = json!([
            {"tick":0,"value":[200,1,0]}, {"tick":3,"value":[206,1,0]}
        ]);
        let mut engine = demo::builder().unwrap().build(scene, 11).unwrap();
        engine
            .step(demo::input(&[("speed", 1.), ("upper", 0.5)]))
            .unwrap();
        assert_eq!(output(&engine).delta, [expected, 0., 0.], "{mode}");
        assert_eq!(
            engine
                .world()
                .get::<Transform>(demo::HIP)
                .unwrap()
                .translation[0],
            0.
        );
    }
}

#[test]
fn duration_one_loops_move_once_and_nonloops_hold_without_repeated_motion() {
    for looped in [false, true] {
        let mut scene = demo::scene();
        let run = &mut component(&mut scene, RIG)["clips"]["run"];
        run["duration_ticks"] = json!(1);
        run["looped"] = json!(looped);
        run["markers"] = json!([]);
        run["tracks"] = json!([{"joint":"hip","property":"translation","keys":[
            {"tick":0,"value":[10,1,0]}, {"tick":1,"value":[13,1,0]}
        ]}]);
        let mut engine = demo::builder().unwrap().build(scene, 11).unwrap();
        for tick in 0..5 {
            engine.step(demo::input(&[("speed", 1.)])).unwrap();
            assert_eq!(
                output(&engine).delta[0],
                if looped || tick == 0 { 3. } else { 0. }
            );
        }
    }
}

#[test]
fn pause_seek_restart_reset_and_parameter_resampling_do_not_invent_motion() {
    let mut builder = demo::builder().unwrap();
    builder
        .register_action("reset", "Reset all graph clocks", 0., 1.)
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.reset").before("blend_demo.controls"),
            |world, context| {
                if context.input.action("reset") > 0. {
                    reset_blend_graph(world, demo::ROOT)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 11).unwrap();
    engine.advance(2, demo::input(&[("speed", 1.)])).unwrap();
    for actions in [
        vec![("pause", 1.), ("speed", 1.)],
        vec![("speed", 0.)],
        vec![("sample", 1.), ("speed", 0.)],
        vec![("seek", 1.), ("speed", 1.)],
        vec![("restart", 1.), ("speed", 1.)],
        vec![("reset", 1.), ("pause", 1.), ("speed", 1.)],
    ] {
        engine.step(demo::input(&actions)).unwrap();
        assert_eq!(output(&engine).delta, [0.; 3], "{actions:?}");
        assert!(!output(&engine).advanced);
        assert_eq!(output(&engine).sampled_tick, engine.world().tick() - 1);
        assert_eq!(
            engine
                .world()
                .get::<Transform>(demo::ROOT)
                .unwrap()
                .translation[0],
            2.
        );
    }
    engine
        .step(demo::input(&[("resume", 1.), ("speed", 1.)]))
        .unwrap();
    assert_eq!(output(&engine).delta, [1., 0., 0.]);
}

#[test]
fn complete_checkpoint_continuation_preserves_output_and_consumer_accounting() {
    let mut engine = engine();
    engine.advance(3, demo::input(&[("speed", 0.75)])).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let finish = |engine: &mut Engine| {
        engine
            .advance(17, demo::input(&[("speed", 0.5), ("upper", 0.75)]))
            .unwrap();
        engine
            .step(demo::input(&[("pause", 1.), ("seek", 1.)]))
            .unwrap();
        engine
            .step(demo::input(&[("resume", 1.), ("speed", 1.)]))
            .unwrap();
    };
    finish(&mut engine);
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    finish(&mut engine);
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn tampered_output_binding_clocks_and_stripped_pose_are_rejected_atomically() {
    let mut engine = engine();
    engine.advance(2, demo::input(&[("speed", 1.)])).unwrap();
    let original = engine.snapshot().unwrap();
    for case in [
        "delta",
        "axes",
        "source",
        "old_clock",
        "missing_clock",
        "future_tick",
        "missing_output",
        "pose",
        "false_discontinuity",
    ] {
        let mut checkpoint = engine.checkpoint().unwrap();
        match case {
            "delta" => component(&mut checkpoint.scene, ROOT_MOTION_STATE)["delta"][0] = json!(9),
            "axes" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["axes"] =
                    json!([false, true, false])
            }
            "source" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["source_joint"] =
                    json!(demo::HAND)
            }
            "old_clock" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["previous_clips"]["run"]["position_ticks"] =
                    json!(0)
            }
            "missing_clock" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["previous_clips"]
                    .as_object_mut()
                    .unwrap()
                    .remove("run");
            }
            "future_tick" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["sampled_tick"] =
                    json!(checkpoint.tick + 1)
            }
            "missing_output" => {
                checkpoint
                    .scene
                    .entities
                    .get_mut(demo::ROOT)
                    .unwrap()
                    .components
                    .remove(ROOT_MOTION_STATE);
            }
            "false_discontinuity" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["advanced"] = json!(false)
            }
            _ => {
                checkpoint
                    .scene
                    .entities
                    .get_mut(demo::HIP)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["translation"][0] = json!(42)
            }
        }
        rechecksum(&mut checkpoint);
        assert!(engine.restore(checkpoint).is_err(), "{case}");
        assert_eq!(engine.snapshot().unwrap(), original, "{case}");
    }
}

#[test]
fn invalid_authoring_and_standalone_playback_are_rejected() {
    for case in [
        "empty_axes",
        "invalid_uuid",
        "nested_joint",
        "owner",
        "standalone",
        "missing_joint",
    ] {
        let mut scene = demo::scene();
        match case {
            "empty_axes" => {
                component(&mut scene, ROOT_MOTION)["axes"] = json!([false, false, false])
            }
            "invalid_uuid" => component(&mut scene, ROOT_MOTION)["source_joint"] = json!("hip"),
            "nested_joint" => {
                component(&mut scene, ROOT_MOTION)["source_joint"] = json!(demo::HAND)
            }
            "owner" => component(&mut scene, ROOT_MOTION)["source_joint"] = json!(demo::ROOT),
            "standalone" => {
                scene
                    .entities
                    .get_mut(demo::ROOT)
                    .unwrap()
                    .components
                    .remove(ANIMATION_BLEND_GRAPH);
            }
            _ => {
                component(&mut scene, ROOT_MOTION)["source_joint"] =
                    json!("72000000-0000-4000-8000-000000000099")
            }
        }
        assert!(demo::builder().unwrap().build(scene, 11).is_err(), "{case}");
    }
}

#[test]
fn generic_feature_does_not_move_owner_without_game_consumer() {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut scene = demo::scene();
    component(&mut scene, ANIMATION_PARAMETERS)["values"]["speed"] = json!(1);
    let mut engine = builder.build(scene, 11).unwrap();
    engine.advance(6, InputState::default()).unwrap();
    assert_eq!(output(&engine).delta, [1., 0., 0.]);
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::ROOT)
            .unwrap()
            .translation,
        [0.; 3]
    );
}

#[test]
fn coordinate_helpers_convert_vectors_through_owner_and_parent_without_translation() {
    use engine_model::EntityDef;
    use std::collections::BTreeMap;
    let mut scene = demo::scene();
    let parent = "72000000-0000-4000-8000-000000000010";
    scene.entities.insert(
        parent.into(),
        EntityDef {
            label: "Scaled rotated parent".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [100., 200., 300.],
                    rotation: [0., 1., 0., 0.],
                    scale: [4., 5., 6.],
                }),
            )]),
        },
    );
    scene.entities.get_mut(demo::ROOT).unwrap().parent = Some(parent.into());
    *component(&mut scene, "engine.transform3d@1") = json!(Transform {
        translation: [7., 8., 9.],
        rotation: [0., 0., 1., 0.],
        scale: [2., 3., 4.],
    });
    component(&mut scene, ROOT_MOTION)["axes"] = json!([true, true, false]);
    let mut engine = demo::builder().unwrap().build(scene, 11).unwrap();
    engine.step(demo::input(&[("speed", 1.)])).unwrap();
    assert_eq!(output(&engine).delta, [1., 1., 0.]);
    let before = engine.snapshot().unwrap();
    assert_eq!(
        root_motion_parent_delta(engine.world(), demo::ROOT).unwrap(),
        [-2., -3., 0.]
    );
    assert_eq!(
        root_motion_world_delta(engine.world(), demo::ROOT).unwrap(),
        [8., -15., 0.]
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::ROOT)
            .unwrap()
            .translation,
        [5., 5., 9.]
    );
    assert_eq!(engine.snapshot().unwrap(), before);
}
