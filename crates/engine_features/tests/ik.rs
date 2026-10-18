#[path = "../examples/support/ik_demo.rs"]
mod demo;
use demo::*;
use engine_core::{InputState, Transform};
use engine_features::*;
use serde_json::json;
fn make(graph: bool) -> engine_core::Engine {
    builder().unwrap().build(scene(graph), 17).unwrap()
}
fn poses(run: &engine_core::Engine) -> Vec<Transform> {
    [UPPER, MIDDLE, TIP]
        .map(|id| run.world().get::<Transform>(id).unwrap().clone())
        .to_vec()
}
fn output(run: &engine_core::Engine) -> &TwoBoneIkState {
    run.world().get::<TwoBoneIkState>(IK).unwrap()
}
#[test]
fn reachable_target_preserves_lengths_and_tip_local_orientation() {
    for graph in [false, true] {
        let mut run = make(graph);
        for _ in 0..90 {
            let state = output(&run);
            assert!(state.error < 0.00001, "{state:?}");
            assert!(!state.clamped);
            assert_eq!(
                run.world().get::<Transform>(MIDDLE).unwrap().translation,
                [1., 0., 0.]
            );
            assert_eq!(
                run.world().get::<Transform>(TIP).unwrap().translation,
                [1., 0., 0.]
            );
            assert_eq!(
                run.world().get::<Transform>(TIP).unwrap().rotation,
                [0., 0., 0., 1.]
            );
            run.step(InputState::default()).unwrap();
        }
    }
}
#[test]
fn repeated_explicit_samples_do_not_accumulate_and_pause_retains_pending_targets() {
    for graph in [false, true] {
        let mut run = make(graph);
        run.step(input(&[("pause", 1.)])).unwrap();
        let before = poses(&run);
        let old = output(&run).clone();
        run.step(input(&[
            ("target", 0.5),
            ("weight", 0.25),
            ("move_owner", 1.),
        ]))
        .unwrap();
        assert_eq!(poses(&run), before);
        assert_eq!(output(&run), &old);
        let saved = run.checkpoint().unwrap();
        run.restore(saved.clone()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), saved);
        run.step(input(&[("sample", 1.)])).unwrap();
        let changed = poses(&run);
        assert_ne!(before, changed);
        for _ in 0..20 {
            run.step(input(&[("sample", 1.)])).unwrap();
            assert_eq!(poses(&run), changed);
        }
    }
}
#[test]
fn zero_weight_and_disabled_are_exact_base_pose() {
    for graph in [false, true] {
        for disabled in [false, true] {
            let mut s = scene(graph);
            s.entities
                .get_mut(IK)
                .unwrap()
                .components
                .get_mut(TWO_BONE_IK)
                .unwrap()[if disabled { "enabled" } else { "weight" }] =
                if disabled { json!(false) } else { json!(0) };
            let mut baseline = s.clone();
            baseline.entities.remove(IK);
            let mut a = builder().unwrap().build(s, 17).unwrap();
            let mut b = builder().unwrap().build(baseline, 17).unwrap();
            // Empty inputs do not access the absent modifier in fixture controls.
            for _ in 0..30 {
                assert_eq!(poses(&a), poses(&b));
                a.step(InputState::default()).unwrap();
                b.step(InputState::default()).unwrap();
            }
        }
    }
}
#[test]
fn unreachable_and_singular_targets_are_finite_repeatable_and_observed() {
    for target in [[10., 1., 0.], [2., 1., 0.], [3., 1., 0.]] {
        let mut s = scene(false);
        s.entities
            .get_mut(TARGET)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!(target);
        s.entities
            .get_mut(POLE)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([4., 1., 0.]);
        let mut run = builder().unwrap().build(s, 17).unwrap();
        let initial = poses(&run);
        assert!(output(&run).singular);
        assert!(output(&run).error.is_finite());
        if target[0] != 3. {
            assert!(output(&run).clamped);
        }
        for _ in 0..20 {
            run.step(InputState::default()).unwrap();
            assert_eq!(poses(&run), initial);
        }
    }
}
#[test]
fn crossfade_uses_unmodified_current_base_not_previous_ik() {
    let mut run = make(false);
    run.advance(7, InputState::default()).unwrap();
    run.step(input(&[("fade", 1.)])).unwrap();
    let blend = run
        .world()
        .get::<RigState>(RIG_ID)
        .unwrap()
        .blend
        .as_ref()
        .unwrap();
    assert_eq!(blend.from_pose["upper"].rotation, [0., 0., 0., 1.]);
    run.advance(4, InputState::default()).unwrap();
    run.step(input(&[("restart", 1.)])).unwrap();
    let before = poses(&run);
    run.step(input(&[("pause", 1.)])).unwrap();
    run.step(input(&[("sample", 1.)])).unwrap();
    assert_eq!(before, poses(&run));
}
#[test]
fn checkpoint_continuation_and_resigned_pose_output_tamper_are_exact() {
    for graph in [false, true] {
        let mut run = make(graph);
        run.advance(13, InputState::default()).unwrap();
        let cp = run.checkpoint().unwrap();
        let parsed = serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
        let mut copy = builder()
            .unwrap()
            .restore_checkpoint(scene(graph), parsed)
            .unwrap();
        for tick in 0..30 {
            let i = input(&[("target", 0.6 + tick as f32 / 100.)]);
            run.step(i.clone()).unwrap();
            copy.step(i).unwrap();
            assert_eq!(run.checkpoint().unwrap(), copy.checkpoint().unwrap());
        }
        let before = run.checkpoint().unwrap();
        for mutation in 0..3 {
            let mut cp = before.clone();
            if mutation == 0 {
                cp.scene
                    .entities
                    .get_mut(MIDDLE)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["rotation"] = json!([0, 0, 0, 1]);
            } else {
                cp.scene
                    .entities
                    .get_mut(IK)
                    .unwrap()
                    .components
                    .get_mut(TWO_BONE_IK_STATE)
                    .unwrap()[if mutation == 1 { "error" } else { "tip_in_rig" }] = if mutation == 1
                {
                    json!(10)
                } else {
                    json!([0, 0, 0])
                };
            }
            cp.checksum = engine_core::canonical_hash(&(
                cp.format,
                &cp.engine,
                &cp.catalog_hash,
                &cp.scene_revision,
                cp.tick,
                cp.seed,
                &cp.scene,
                &cp.resources,
                &cp.events,
            ))
            .unwrap();
            assert!(run.restore(cp).is_err());
            assert_eq!(run.checkpoint().unwrap(), before);
        }
    }
}
#[test]
fn invalid_bindings_scales_feedback_and_zero_lengths_are_rejected() {
    for kind in 0..5 {
        let mut s = scene(false);
        match kind {
            0 => {
                s.entities
                    .get_mut(IK)
                    .unwrap()
                    .components
                    .get_mut(TWO_BONE_IK)
                    .unwrap()["middle_joint"] = json!(TIP)
            }
            1 => s.entities.get_mut(TARGET).unwrap().parent = Some(TIP.into()),
            2 => {
                s.entities
                    .get_mut(RIG_ID)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["scale"] = json!([2, 1, 1])
            }
            3 => {
                s.entities
                    .get_mut(MIDDLE)
                    .unwrap()
                    .components
                    .get_mut(JOINT)
                    .unwrap()["rest"]["translation"] = json!([0, 0, 0])
            }
            _ => {
                let duplicate = s.entities[IK].clone();
                s.entities
                    .insert("79000000-0000-4000-8000-000000000099".into(), duplicate);
            }
        }
        assert!(builder().unwrap().build(s, 17).is_err(), "case{kind}");
    }
}
#[test]
fn invalid_live_edits_return_errors_before_any_joint_writes() {
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("invalid.ik").before("features.rig"),
        |world, _| {
            world.get_mut::<TwoBoneIk>(IK).unwrap().weight = f32::NAN;
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(scene(false), 17).unwrap();
    let before = poses(&run);
    assert!(run.step(InputState::default()).is_err());
    assert_eq!(poses(&run), before);
}

#[test]
fn independent_arms_share_an_unmoved_joint_ancestor() {
    const TORSO: &str = "79000000-0000-4000-8000-000000000020";
    const A: &str = "79000000-0000-4000-8000-000000000021";
    const B: &str = "79000000-0000-4000-8000-000000000022";
    const C: &str = "79000000-0000-4000-8000-000000000023";
    const MODIFIER: &str = "79000000-0000-4000-8000-000000000024";
    let mut source = scene(true);
    let mut torso = source.entities[UPPER].clone();
    torso.components.get_mut(JOINT).unwrap()["name"] = json!("torso");
    source.entities.insert(TORSO.into(), torso);
    source.entities.get_mut(UPPER).unwrap().parent = Some(TORSO.into());
    for (source_id, new_id, parent, name) in [
        (UPPER, A, TORSO, "other_upper"),
        (MIDDLE, B, A, "other_middle"),
        (TIP, C, B, "other_tip"),
    ] {
        let mut entity = source.entities[source_id].clone();
        entity.parent = Some(parent.into());
        entity.components.get_mut(JOINT).unwrap()["name"] = json!(name);
        source.entities.insert(new_id.into(), entity);
    }
    let mut modifier = source.entities[IK].clone();
    let d = modifier.components.get_mut(TWO_BONE_IK).unwrap();
    d["root_joint"] = json!(A);
    d["middle_joint"] = json!(B);
    d["tip_joint"] = json!(C);
    source.entities.insert(MODIFIER.into(), modifier);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.advance(30, InputState::default()).unwrap();
    assert!(output(&run).error < 0.00001);
    assert!(run.world().get::<TwoBoneIkState>(MODIFIER).unwrap().error < 0.00001);
    assert_eq!(
        run.world().get::<Transform>(TORSO).unwrap(),
        &Transform::default()
    );
}

#[test]
fn sampled_zero_bone_and_late_invalid_definition_do_not_partially_write_pose() {
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("invalid.bone").before("features.rig"),
        |world, _| {
            let rig = world.get_mut::<Rig>(RIG_ID).unwrap();
            rig.clips.get_mut("idle").unwrap().tracks.push(JointTrack {
                joint: "middle".into(),
                property: AnimationProperty::Translation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: vec![0., 0., 0.],
                    },
                    Keyframe {
                        tick: 60,
                        value: vec![0., 0., 0.],
                    },
                ],
            });
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(scene(false), 17).unwrap();
    let before = poses(&run);
    assert!(run.step(InputState::default()).is_err());
    assert_eq!(poses(&run), before);
}

#[test]
fn graph_root_motion_is_extracted_before_ik_and_still_validated() {
    let mut source = scene(true);
    source.entities.get_mut(RIG_ID).unwrap().components.insert(
        ROOT_MOTION.into(),
        json!(RootMotion {
            rotation: false,
            source_joint: UPPER.into(),
            axes: [true, false, false],
            yaw: false,
        }),
    );
    source.entities.get_mut(RIG_ID).unwrap().components.get_mut(RIG).unwrap()["clips"]["sway"]["tracks"].as_array_mut().unwrap().push(json!({"joint":"upper","property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":60,"value":[2,0,0]}]}));
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.step(InputState::default()).unwrap();
    assert!(run.world().get::<RootMotionState>(RIG_ID).unwrap().delta[0] > 0.03);
    assert_eq!(
        run.world().get::<Transform>(UPPER).unwrap().translation,
        [0.; 3]
    );
    assert!(output(&run).error < 0.00001);
    let checkpoint = run.checkpoint().unwrap();
    run.restore(checkpoint).unwrap();
}

#[test]
fn near_antiparallel_long_bones_do_not_snap_to_exact_half_turn() {
    let mut source = scene(false);
    for id in [MIDDLE, TIP] {
        source
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .get_mut(JOINT)
            .unwrap()["rest"]["translation"] = json!([1000., 0., 0.]);
        source
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([1000., 0., 0.]);
    }
    source
        .entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([-1997.999, 2., 0.]);
    let run = builder().unwrap().build(source, 17).unwrap();
    assert!(output(&run).error < 0.005, "{:?}", output(&run));
    assert!(
        output(&run).tip_in_rig[1] > 0.995,
        "Must retain near-PI offset"
    );
}

#[test]
fn invalid_mutable_fade_clock_returns_error_without_overflow_or_joint_writes() {
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("invalid.fade").before("features.rig"),
        |world, _| {
            world.get_mut::<RigState>(RIG_ID).unwrap().blend = Some(RigBlend {
                duration_ticks: 10,
                elapsed_ticks: u32::MAX,
                from_pose: std::collections::BTreeMap::new(),
            });
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(scene(false), 17).unwrap();
    let before = poses(&run);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run.step(InputState::default())
    }));
    assert!(result.is_ok());
    assert!(result.unwrap().is_err());
    assert_eq!(poses(&run), before);
}

#[test]
fn rejected_legacy_playback_samples_preserve_playback_pose_and_ik_output() {
    let mut source = scene(false);
    let rig = source
        .entities
        .get_mut(RIG_ID)
        .unwrap()
        .components
        .get_mut(RIG)
        .unwrap();
    rig["clips"]["invalid_scale"] = json!({
        "duration_ticks":60,"tracks":[{"joint":"upper","property":"scale",
            "keys":[{"tick":0,"value":[1,2,1]},{"tick":60,"value":[1,2,1]}]}]
    });
    rig["clips"]["idle"]["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "joint":"upper","property":"scale",
            "keys":[{"tick":0,"value":[1,1,1]},{"tick":60,"value":[1,2,1]}]
        }));
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("rejected.control").before("features.rig"),
        |world, _| {
            pause_rig(world, RIG_ID)?;
            let before_state = world.get::<RigState>(RIG_ID).unwrap().clone();
            let before_output = world.get::<TwoBoneIkState>(IK).unwrap().clone();
            let before_poses =
                [UPPER, MIDDLE, TIP].map(|id| world.get::<Transform>(id).unwrap().clone());
            for operation in 0..3 {
                let result = match operation {
                    0 => play_rig(world, RIG_ID, "invalid_scale", 0),
                    1 => restart_rig(world, RIG_ID, "invalid_scale", 0),
                    _ => seek_rig(world, RIG_ID, 60),
                };
                assert!(result.unwrap_err().contains("uniform scale"));
                assert_eq!(world.get::<RigState>(RIG_ID), Some(&before_state));
                assert_eq!(world.get::<TwoBoneIkState>(IK), Some(&before_output));
                assert_eq!(
                    [UPPER, MIDDLE, TIP].map(|id| world.get::<Transform>(id).unwrap().clone()),
                    before_poses
                );
            }
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(source, 17).unwrap();
    run.step(InputState::default()).unwrap();
    run.checkpoint().unwrap();
}

#[test]
fn live_clip_clock_beyond_duration_is_rejected_before_wrap_or_clamp() {
    for looped in [true, false] {
        let mut source = scene(false);
        source
            .entities
            .get_mut(RIG_ID)
            .unwrap()
            .components
            .get_mut(RIG)
            .unwrap()["clips"]["idle"]["looped"] = json!(looped);
        let mut b = builder().unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("invalid.clip_clock").before("features.rig"),
            |world, _| {
                let duration = world.get::<Rig>(RIG_ID).unwrap().clips["idle"].duration_ticks;
                world.get_mut::<RigState>(RIG_ID).unwrap().position_ticks = duration + 1;
                Ok(())
            },
        )
        .unwrap();
        let mut run = b.build(source, 17).unwrap();
        let before_poses = poses(&run);
        let before_output = output(&run).clone();
        let error = run.step(InputState::default()).unwrap_err();
        assert!(error.contains("Rig state exceeds clip duration"), "{error}");
        assert_eq!(poses(&run), before_poses);
        assert_eq!(output(&run), &before_output);
        let state = run.world().get::<RigState>(RIG_ID).unwrap();
        assert_eq!(state.position_ticks, 61);
        assert_eq!(state.cycles, 0);
        assert!(state.playing);
    }
}
