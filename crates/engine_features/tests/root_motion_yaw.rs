#[path = "../examples/support/root_motion_yaw_demo.rs"]
mod demo;
use engine_core::{Engine, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::Scene;
use glam::{Quat, Vec3};
use serde_json::{Value, json};
use std::f32::consts::{FRAC_PI_2, PI};

fn component<'a>(scene: &'a mut Scene, name: &str) -> &'a mut Value {
    scene
        .entities
        .get_mut(demo::ROOT)
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}
fn output(engine: &Engine) -> &RootMotionState {
    engine.world().get::<RootMotionState>(demo::ROOT).unwrap()
}
fn close(actual: [f32; 3], expected: [f32; 3]) {
    assert!(
        (Vec3::from_array(actual) - Vec3::from_array(expected)).length() < 2.0e-5,
        "{actual:?} != {expected:?}"
    );
}
fn rotation_close(actual: [f32; 4], expected: Quat) {
    assert!(
        Quat::from_array(actual).dot(expected).abs() > 1. - 1.0e-5,
        "{actual:?} != {expected:?}"
    );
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
fn curved_translation_is_not_turned_twice_and_closed_loops_do_not_drift() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 31).unwrap();
    let expected = [[0., 0., -1.], [-1., 0., -1.], [-1., 0., 0.], [0.; 3]];
    for tick in 0..80 {
        engine.step(demo::input(&[("speed", 1.)])).unwrap();
        close(output(&engine).delta, [0., 0., -1.]);
        assert!((output(&engine).delta_yaw - FRAC_PI_2).abs() < 1.0e-6);
        close(
            engine
                .world()
                .get::<Transform>(demo::ROOT)
                .unwrap()
                .translation,
            expected[tick % 4],
        );
        rotation_close(
            engine.world().get::<Transform>(demo::HIP).unwrap().rotation,
            Quat::IDENTITY,
        );
    }
}

#[test]
fn initial_clip_heading_owner_rotation_and_scale_use_the_old_owner_frame() {
    let mut scene = demo::scene();
    let initial = Quat::from_rotation_y(0.7);
    for track in component(&mut scene, RIG)["clips"]["run"]["tracks"]
        .as_array_mut()
        .unwrap()
    {
        let rotation = track["property"] == "rotation";
        for key in track["keys"].as_array_mut().unwrap() {
            if rotation {
                let q: [f32; 4] = serde_json::from_value(key["value"].clone()).unwrap();
                key["value"] = json!((initial * Quat::from_array(q)).to_array());
            } else {
                let p: [f32; 3] = serde_json::from_value(key["value"].clone()).unwrap();
                key["value"] = json!((initial * Vec3::from_array(p)).to_array());
            }
        }
    }
    let owner = Transform {
        translation: [3., 4., 5.],
        rotation: Quat::from_rotation_y(-0.3).to_array(),
        scale: [2.; 3],
    };
    *component(&mut scene, "engine.transform3d@1") = json!(owner);
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    for tick in 0..8 {
        engine.step(demo::input(&[("speed", 1.)])).unwrap();
        let local = [[0., 0., -1.], [-1., 0., -1.], [-1., 0., 0.], [0.; 3]][tick % 4];
        close(
            engine
                .world()
                .get::<Transform>(demo::ROOT)
                .unwrap()
                .translation,
            (Vec3::from_array(owner.translation)
                + Quat::from_array(owner.rotation) * (Vec3::from_array(local) * 2.))
                .to_array(),
        );
    }
}

#[test]
fn visual_yaw_is_removed_but_rest_orientation_pitch_and_roll_remain() {
    let mut scene = demo::scene();
    let rest = Quat::from_rotation_z(0.4);
    let pitch = Quat::from_rotation_x(0.3);
    scene
        .entities
        .get_mut(demo::HIP)
        .unwrap()
        .components
        .get_mut(JOINT)
        .unwrap()["rest"]["rotation"] = json!(rest.to_array());
    for key in component(&mut scene, RIG)["clips"]["run"]["tracks"][1]["keys"]
        .as_array_mut()
        .unwrap()
    {
        let q: [f32; 4] = serde_json::from_value(key["value"].clone()).unwrap();
        key["value"] = json!((Quat::from_array(q) * pitch * rest).to_array());
    }
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    for _ in 0..8 {
        engine.step(demo::input(&[("speed", 1.)])).unwrap();
        rotation_close(
            engine.world().get::<Transform>(demo::HIP).unwrap().rotation,
            pitch * rest,
        );
    }
}

#[test]
fn antipodal_rotation_keys_and_exact_negative_pi_tie_have_stable_output() {
    let mut scene = demo::scene();
    for key in component(&mut scene, RIG)["clips"]["run"]["tracks"][1]["keys"]
        .as_array_mut()
        .unwrap()
    {
        let q: [f32; 4] = serde_json::from_value(key["value"].clone()).unwrap();
        key["value"] = json!(q.map(|v| -v));
    }
    let mut left = demo::builder().unwrap().build(demo::scene(), 31).unwrap();
    let mut right = demo::builder().unwrap().build(scene, 31).unwrap();
    for _ in 0..8 {
        left.step(demo::input(&[("speed", 1.)])).unwrap();
        right.step(demo::input(&[("speed", 1.)])).unwrap();
        assert_eq!(output(&left), output(&right));
        assert_eq!(
            left.world().get::<Transform>(demo::ROOT),
            right.world().get::<Transform>(demo::ROOT)
        );
    }
    let mut scene = demo::scene();
    component(&mut scene, RIG)["clips"]["run"] = json!({
        "duration_ticks":1, "looped":true, "tracks":[
            {"joint":"hip", "property":"rotation", "keys":[
                {"tick":0,"value":[0,0,0,1]}, {"tick":1,"value":[0,-1,0,0]}
            ]}
        ]
    });
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    for _ in 0..3 {
        engine.step(demo::input(&[("speed", 1.)])).unwrap();
        assert_eq!(output(&engine).delta_yaw, PI);
    }
}

#[test]
fn paused_controls_parameter_jumps_and_exact_checkpoint_continuation() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 31).unwrap();
    engine.advance(3, demo::input(&[("speed", 0.6)])).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let finish = |engine: &mut Engine| {
        engine.step(demo::input(&[("pause", 1.)])).unwrap();
        let stationary = engine.world().get::<Transform>(demo::ROOT).unwrap().clone();
        for name in ["sample", "seek", "restart", "sample"] {
            engine
                .step(demo::input(&[(name, 1.), ("speed", 1.)]))
                .unwrap();
            assert_eq!(output(engine).delta_yaw, 0.);
            assert_eq!(output(engine).delta, [0.; 3]);
            assert_eq!(
                engine.world().get::<Transform>(demo::ROOT).unwrap(),
                &stationary
            );
        }
        engine
            .advance(15, demo::input(&[("resume", 1.), ("speed", 0.4)]))
            .unwrap();
    };
    finish(&mut engine);
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    finish(&mut engine);
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn invalid_pivots_axes_and_singular_live_twists_return_errors_without_consumption() {
    for case in ["one_axis", "pivot", "singular"] {
        let mut scene = demo::scene();
        match case {
            "one_axis" => component(&mut scene, ROOT_MOTION)["axes"] = json!([true, false, false]),
            "pivot" => {
                scene
                    .entities
                    .get_mut(demo::HIP)
                    .unwrap()
                    .components
                    .get_mut(JOINT)
                    .unwrap()["rest"]["translation"][0] = json!(1)
            }
            _ => {
                component(&mut scene, ANIMATION_PARAMETERS)["values"]["speed"] = json!(1);
                component(&mut scene, RIG)["clips"]["run"]["tracks"][1]["keys"][0]["value"] =
                    json!([1, 0, 0, 0]);
            }
        }
        assert!(demo::builder().unwrap().build(scene, 31).is_err(), "{case}");
    }
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.bad_live_twist").before("features.animation_blend"),
            |world, _| {
                let rig = world.get_mut::<Rig>(demo::ROOT).unwrap();
                rig.clips.get_mut("run").unwrap().tracks[1].keys[1].value = vec![1., 0., 0., 0.];
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 31).unwrap();
    let before = engine.world().get::<Transform>(demo::ROOT).unwrap().clone();
    assert!(
        engine
            .step(demo::input(&[("speed", 1.)]))
            .unwrap_err()
            .contains("singular")
    );
    assert_eq!(
        engine.world().get::<Transform>(demo::ROOT).unwrap(),
        &before
    );
    assert_eq!(
        engine
            .world()
            .resource::<demo::Consumption>()
            .unwrap()
            .last_tick,
        None
    );
}

#[test]
fn paired_negative_owner_scales_are_not_admitted_as_positive_uniform_yaw_frames() {
    let mut scene = demo::scene();
    component(&mut scene, "engine.transform3d@1")["scale"] = json!([-1, -1, 1]);
    assert!(demo::builder().unwrap().build(scene, 31).is_err());
    let mut builder = demo::builder().unwrap();
    // The model rejects authored negatives. A trusted earlier system can still
    // create them before the end-of-tick validator runs.
    builder
        .add_system(
            SystemDescriptor::new("test.negative_scale")
                .after("features.animation_blend")
                .before("yaw_demo.consume"),
            |world, _| {
                world.get_mut::<Transform>(demo::ROOT).unwrap().scale = [-1., -1., 1.];
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 31).unwrap();
    let mut before = engine.world().get::<Transform>(demo::ROOT).unwrap().clone();
    before.scale = [-1., -1., 1.];
    assert!(
        engine
            .step(demo::input(&[("speed", 1.)]))
            .unwrap_err()
            .contains("positive")
    );
    assert_eq!(
        engine.world().get::<Transform>(demo::ROOT).unwrap(),
        &before
    );
    assert_eq!(
        engine
            .world()
            .resource::<demo::Consumption>()
            .unwrap()
            .last_tick,
        None
    );
}

#[test]
fn yaw_binding_delta_and_visual_pose_checkpoint_tampering_is_atomic() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 31).unwrap();
    engine.advance(2, demo::input(&[("speed", 1.)])).unwrap();
    let before = engine.snapshot().unwrap();
    for case in ["yaw", "delta_yaw", "pose", "pivot"] {
        let mut checkpoint = engine.checkpoint().unwrap();
        match case {
            "yaw" => component(&mut checkpoint.scene, ROOT_MOTION_STATE)["yaw"] = json!(false),
            "delta_yaw" => {
                component(&mut checkpoint.scene, ROOT_MOTION_STATE)["delta_yaw"] = json!(0)
            }
            "pose" => {
                checkpoint
                    .scene
                    .entities
                    .get_mut(demo::HIP)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["rotation"] = json!(Quat::from_rotation_y(0.1).to_array())
            }
            _ => {
                checkpoint
                    .scene
                    .entities
                    .get_mut(demo::HIP)
                    .unwrap()
                    .components
                    .get_mut(JOINT)
                    .unwrap()["rest"]["translation"][2] = json!(0.5)
            }
        }
        rechecksum(&mut checkpoint);
        assert!(engine.restore(checkpoint).is_err(), "{case}");
        assert_eq!(engine.snapshot().unwrap(), before);
    }
}

#[test]
fn consumer_helper_rejects_reuse_stale_and_nonuniform_frame_without_writes() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.consumption_guard").after("yaw_demo.consume"),
            |world, context| {
                let before = world.get::<Transform>(demo::ROOT).unwrap().clone();
                for tick in [context.tick, context.tick + 1] {
                    assert!(root_motion_parent_transform(world, demo::ROOT, Some(tick)).is_err());
                }
                assert_eq!(world.get::<Transform>(demo::ROOT).unwrap(), &before);
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 31).unwrap();
    engine.step(demo::input(&[("speed", 1.)])).unwrap();
    let before = engine.snapshot().unwrap();
    assert!(root_motion_parent_transform(engine.world(), demo::ROOT, None).is_err());
    assert_eq!(engine.snapshot().unwrap(), before);
    let mut scene = demo::scene();
    component(&mut scene, "engine.transform3d@1")["scale"] = json!([1, 2, 1]);
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    assert!(
        engine
            .step(InputState::default())
            .unwrap_err()
            .contains("uniform")
    );
    assert_eq!(
        engine
            .world()
            .resource::<demo::Consumption>()
            .unwrap()
            .last_tick,
        None
    );
}

#[test]
fn default_translation_only_wire_shape_has_no_yaw_fields() {
    let definition: RootMotion =
        serde_json::from_value(json!({"source_joint":demo::HIP,"axes":[true,false,false]}))
            .unwrap();
    assert!(!definition.yaw);
    assert_eq!(
        serde_json::to_value(definition).unwrap(),
        json!({"source_joint":demo::HIP,"axes":[true,false,false]})
    );
    let mut scene = demo::scene();
    component(&mut scene, ROOT_MOTION)["yaw"] = json!(false);
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    engine.step(InputState::default()).unwrap();
    let output = serde_json::to_value(output(&engine)).unwrap();
    assert!(output.get("yaw").is_none() && output.get("delta_yaw").is_none());
}

#[test]
fn yaw_only_endpoint_hold_and_masked_layer_algebra_are_explicit() {
    for (mode, weight, expected) in [
        ("override", 0.5, FRAC_PI_2 * 0.75),
        ("additive", 0.5, FRAC_PI_2 * 1.25),
    ] {
        let mut scene = demo::scene();
        component(&mut scene, ROOT_MOTION)["axes"] = json!([false, false, false]);
        let half_turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4).to_array();
        component(&mut scene, RIG)["clips"]["strike"] = json!({
            "duration_ticks":1, "looped":false, "tracks":[
                {"joint":"hip", "property":"rotation", "keys":[
                    {"tick":0,"value":[0,0,0,1]}, {"tick":1,"value":half_turn}
                ]}
            ]
        });
        component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mode"] = json!(mode);
        component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mask"] = json!(["hip"]);
        let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
        engine
            .step(demo::input(&[("speed", 1.), ("upper", weight)]))
            .unwrap();
        assert!(
            (output(&engine).delta_yaw - expected).abs() < 1.0e-6,
            "{mode}"
        );
        assert_eq!(output(&engine).delta, [0.; 3]);
        assert_eq!(
            engine
                .world()
                .get::<Transform>(demo::ROOT)
                .unwrap()
                .translation,
            [0.; 3]
        );
        engine
            .step(demo::input(&[("speed", 1.), ("upper", weight)]))
            .unwrap();
        let expected = if mode == "override" {
            FRAC_PI_2 * 0.5
        } else {
            FRAC_PI_2
        };
        assert!(
            (output(&engine).delta_yaw - expected).abs() < 1.0e-6,
            "held {mode}"
        );
    }
}

#[test]
fn zero_output_preserves_owner_bits_and_weight_changes_do_not_extract_pose_jumps() {
    let mut scene = demo::scene();
    let owner = Transform {
        translation: [1.25, -4., 9.5],
        rotation: Quat::from_rotation_z(0.25).to_array(),
        scale: [1.5; 3],
    };
    *component(&mut scene, "engine.transform3d@1") = json!(owner);
    component(&mut scene, RIG)["clips"]["run"]["tracks"] = json!([
        {"joint":"hip", "property":"rotation", "keys":[{"tick":0,"value":Quat::from_rotation_y(1.25).to_array()}]},
        {"joint":"hip", "property":"translation", "keys":[{"tick":0,"value":[50,1,-20]}]}
    ]);
    let mut engine = demo::builder().unwrap().build(scene, 31).unwrap();
    for speed in [0., 1., 0.4, 1., 0.] {
        engine.step(demo::input(&[("speed", speed)])).unwrap();
        assert_eq!(output(&engine).delta, [0.; 3]);
        assert_eq!(output(&engine).delta_yaw, 0.);
        assert_eq!(engine.world().get::<Transform>(demo::ROOT).unwrap(), &owner);
    }
}
