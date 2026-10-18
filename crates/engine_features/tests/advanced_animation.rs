#[allow(dead_code)]
#[path = "../examples/support/advanced_pose.rs"]
mod pose;
use engine_core::{InputState, Transform};
use engine_features::*;
use glam::Vec3;
use pose::*;
use serde_json::json;
#[test]
fn shared_body_targets_root_budget_and_exact_continuation() {
    for graph in [false, true] {
        let s = body_scene(graph);
        let mut e = fixture::builder().unwrap().build(s.clone(), 17).unwrap();
        let out = e.world().get::<FullBodyIkState>(fixture::IK).unwrap();
        assert!(out.errors.iter().all(|v| *v < 0.25), "{out:?}");
        assert!(Vec3::from_array(out.root_offset).length() <= 0.20001);
        assert_eq!(
            e.world()
                .get::<Transform>(fixture::RIG_ID)
                .unwrap()
                .translation,
            [2., 1., 0.]
        );
        assert_eq!(
            e.world().get::<Transform>(OTHER).unwrap().translation,
            [0., 1., 0.]
        );
        e.advance(7, InputState::default()).unwrap();
        let cp = e.checkpoint().unwrap();
        let cp = serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
        let mut restored = fixture::builder()
            .unwrap()
            .restore_checkpoint(s, cp)
            .unwrap();
        for i in 0..30 {
            let input = fixture::input(&[("target", 0.2 + i as f32 / 40.)]);
            e.step(input.clone()).unwrap();
            restored.step(input).unwrap();
            assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}
#[test]
fn shared_body_pause_pending_targets_and_no_accumulation() {
    let mut e = fixture::builder()
        .unwrap()
        .build(body_scene(false), 17)
        .unwrap();
    e.step(fixture::input(&[("pause", 1.)])).unwrap();
    let before = e
        .world()
        .get::<FullBodyIkState>(fixture::IK)
        .unwrap()
        .clone();
    e.step(fixture::input(&[("target", 0.8)])).unwrap();
    assert_eq!(
        e.world().get::<FullBodyIkState>(fixture::IK).unwrap(),
        &before
    );
    e.restore(e.checkpoint().unwrap()).unwrap();
    e.step(fixture::input(&[("sample", 1.)])).unwrap();
    let pose = e.world().get::<Transform>(fixture::UPPER).unwrap().clone();
    for _ in 0..5 {
        e.step(fixture::input(&[("sample", 1.)])).unwrap();
        assert_eq!(e.world().get::<Transform>(fixture::UPPER).unwrap(), &pose);
    }
}
#[test]
fn shared_body_rejects_conflicting_authority_and_tampered_output() {
    let mut s = body_scene(false);
    let two = fixture::scene(false).entities[fixture::IK].components[TWO_BONE_IK].clone();
    s.entities
        .get_mut(fixture::IK)
        .unwrap()
        .components
        .insert(TWO_BONE_IK.into(), two);
    assert!(fixture::builder().unwrap().build(s, 17).is_err());
    let mut e = fixture::builder()
        .unwrap()
        .build(body_scene(false), 17)
        .unwrap();
    let mut cp = e.checkpoint().unwrap();
    cp.scene
        .entities
        .get_mut(fixture::IK)
        .unwrap()
        .components
        .get_mut(FULL_BODY_IK_STATE)
        .unwrap()["errors"][0] = json!(999);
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
    assert!(e.restore(cp).is_err());
}
#[test]
fn shared_body_unreachable_and_singular_are_bounded() {
    for target in [[100., 2., 0.], [2., 1., 0.]] {
        let mut s = body_scene(false);
        s.entities
            .get_mut(fixture::TARGET)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!(target);
        let mut e = fixture::builder().unwrap().build(s, 17).unwrap();
        for _ in 0..5 {
            e.step(InputState::default()).unwrap();
        }
        let out = e.world().get::<FullBodyIkState>(fixture::IK).unwrap();
        assert!(out.errors.iter().all(|e| e.is_finite()));
        if target[0] == 100. {
            assert!(out.errors[0] > 90.);
        }
    }
}
#[test]
fn planted_local_anchor_follows_translating_rotating_surface_and_saves() {
    let mut e = surface_builder().build(surface_scene(), 17).unwrap();
    e.advance(12, InputState::default()).unwrap();
    let local = e
        .world()
        .get::<FootPlantState>(fixture::IK)
        .unwrap()
        .surface
        .as_ref()
        .unwrap()
        .anchor_local;
    assert_eq!(local, [1., 1., 0.]);
    let mut restored = surface_builder()
        .restore_checkpoint(surface_scene(), e.checkpoint().unwrap())
        .unwrap();
    for _ in 0..30 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
        let out = e.world().get::<FootPlantState>(fixture::IK).unwrap();
        let expected = e
            .world()
            .world_matrix(SURFACE)
            .unwrap()
            .transform_point3(Vec3::from_array(local))
            .to_array();
        assert_eq!(out.anchor_world, Some(expected));
        assert_eq!(out.surface.as_ref().unwrap().anchor_local, local);
    }
}
#[test]
fn paused_surface_edits_preserve_sample_and_bad_surface_is_rejected() {
    let mut e = surface_builder().build(surface_scene(), 17).unwrap();
    e.step(fixture::input(&[("pause", 1.)])).unwrap();
    let out = e
        .world()
        .get::<FootPlantState>(fixture::IK)
        .unwrap()
        .clone();
    e.advance(8, InputState::default()).unwrap();
    assert_eq!(e.world().get::<FootPlantState>(fixture::IK).unwrap(), &out);
    e.restore(e.checkpoint().unwrap()).unwrap();
    let mut s = surface_scene();
    s.entities
        .get_mut(fixture::IK)
        .unwrap()
        .components
        .get_mut(FOOT_PLANT_SURFACE)
        .unwrap()["surface"] = json!(fixture::TIP);
    assert!(surface_builder().build(s, 17).is_err());
}
#[test]
fn pose_dormancy_rebases_only_sample_clocks() {
    for body in [true, false] {
        let mut e = if body {
            fixture::builder()
                .unwrap()
                .build(body_scene(true), 17)
                .unwrap()
        } else {
            surface_builder().build(surface_scene(), 17).unwrap()
        };
        e.advance(5, InputState::default()).unwrap();
        let mut resumed = e.dormant_candidate(35).unwrap();
        let mut restored = resumed
            .restored_candidate(resumed.checkpoint().unwrap())
            .unwrap();
        for _ in 0..3 {
            resumed.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                resumed.checkpoint().unwrap(),
                restored.checkpoint().unwrap()
            );
        }
    }
}
#[test]
fn orientation_constraints_preserve_body_positional_authority() {
    for (joint, accepted) in [
        (fixture::UPPER, false),
        (fixture::MIDDLE, false),
        (fixture::TIP, true),
    ] {
        let mut s = body_scene(false);
        s.entities
            .get_mut(fixture::POLE)
            .unwrap()
            .components
            .insert(
                JOINT_CONSTRAINT.into(),
                json!(JointConstraint {
                    rig: fixture::RIG_ID.into(),
                    joint: joint.into(),
                    order: 0,
                    kind: JointConstraintKind::CopyRotation {
                        target: fixture::TARGET.into()
                    },
                    weight: 1.,
                    enabled: true
                }),
            );
        assert_eq!(fixture::builder().unwrap().build(s, 17).is_ok(), accepted);
    }
}
