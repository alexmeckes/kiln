#[allow(dead_code)]
#[path = "../examples/support/advanced_animation.rs"]
mod fixture;
use engine_core::{InputState, Transform};
use engine_features::*;
use fixture::motion;
#[test]
fn physical_warp_reaches_unblocked_endpoint_and_window_finishes() {
    let mut s = fixture::scene(false, false);
    s.entities
        .get_mut(fixture::TARGET)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = serde_json::json!([3., 0., 0.]);
    let mut e = fixture::builder().unwrap().build(s, 23).unwrap();
    e.advance(40, motion::input(1., 0., 0.)).unwrap();
    let p = e
        .world()
        .get::<Transform>(motion::BODY)
        .unwrap()
        .translation;
    assert!((p[0] - 3.).abs() < 1e-4, "{p:?}");
    assert_eq!(
        e.world()
            .get::<MotionWarpState>(motion::RIG_OWNER)
            .unwrap()
            .progress
            .as_ref()
            .unwrap()
            .elapsed,
        40
    );
    e.step(motion::input(1., 0., 0.)).unwrap();
    let raw = e.world().get::<RootMotionState>(motion::RIG_OWNER).unwrap();
    let warped = e.world().get::<MotionWarpState>(motion::RIG_OWNER).unwrap();
    assert_eq!(warped.local_delta, raw.delta);
    assert_eq!(warped.translation_correction, [0.; 3]);
}
#[test]
fn physical_caps_pause_block_and_save_continue() {
    fixture::conformance().unwrap();
}
#[test]
fn changed_config_requires_generation_and_tampered_receipt_rejected() {
    let mut e = fixture::builder()
        .unwrap()
        .build(fixture::scene(false, false), 23)
        .unwrap();
    e.advance(4, motion::input(1., 0., 0.)).unwrap();
    for field in ["local_delta", "translation_correction"] {
        let mut cp = e.checkpoint().unwrap();
        cp.scene
            .entities
            .get_mut(motion::RIG_OWNER)
            .unwrap()
            .components
            .get_mut(MOTION_WARP_STATE)
            .unwrap()[field] = serde_json::json!([2., 0., 0.]);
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
    let mut b = fixture::builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("bad.edit").before("features.motion_warp"),
        |w, _| {
            w.get_mut::<MotionWarp>(motion::RIG_OWNER)
                .unwrap()
                .duration_ticks = 10;
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(fixture::scene(false, false), 23).unwrap();
    assert!(e.step(InputState::default()).is_err());
}
#[test]
fn yaw_correction_and_dormant_progress_are_preserved() {
    let mut s = fixture::scene(false, false);
    s.entities
        .get_mut(fixture::TARGET)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = serde_json::json!(glam::Quat::from_rotation_y(0.6).to_array());
    let mut e = fixture::builder().unwrap().build(s, 23).unwrap();
    e.advance(10, motion::input(1., 0., 0.)).unwrap();
    let old = e
        .world()
        .get::<MotionWarpState>(motion::RIG_OWNER)
        .unwrap()
        .clone();
    let mut resumed = e.dormant_candidate(60).unwrap();
    let current = resumed
        .world()
        .get::<MotionWarpState>(motion::RIG_OWNER)
        .unwrap();
    assert_eq!(current.progress, old.progress);
    assert_eq!(current.sampled_tick, old.sampled_tick + 50);
    assert_eq!(current.source.sampled_tick, old.source.sampled_tick + 50);
    let mut restored = resumed
        .restored_candidate(resumed.checkpoint().unwrap())
        .unwrap();
    for _ in 0..30 {
        resumed.step(motion::input(1., 0., 0.)).unwrap();
        restored.step(motion::input(1., 0., 0.)).unwrap();
        assert_eq!(
            resumed.checkpoint().unwrap(),
            restored.checkpoint().unwrap()
        );
    }
    let t = resumed.world().get::<Transform>(motion::BODY).unwrap();
    let forward = glam::Quat::from_array(t.rotation) * glam::Vec3::Z;
    assert!((forward.x.atan2(forward.z) - 0.6).abs() < 1e-4, "{t:?}");
}
