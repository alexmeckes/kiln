use engine_core::{InputState, Transform};
use engine_physics::*;
use rotation::navigation as fixture;
#[allow(dead_code)]
#[path = "../examples/support/platform_rotation.rs"]
mod rotation;
use rotation::{builder, scene};
#[test]
fn off_center_rider_rotates_once_and_restores_exactly() {
    let mut e = builder().build(scene(), 17).unwrap();
    e.advance(20, InputState::default()).unwrap();
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..100 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    let p = e
        .world()
        .get::<Transform>(fixture::ACTOR)
        .unwrap()
        .translation;
    assert!(p[2].abs() > 0.4, "rider {p:?}");
    assert!((glam::Vec2::new(p[0], p[2]).length() - 0.7).abs() < 0.03);
    assert_eq!(
        e.world()
            .get::<CharacterMotor>(fixture::ACTOR)
            .unwrap()
            .support
            .as_deref(),
        Some(fixture::OBSTACLE)
    );
}
#[test]
fn yaw_riding_navigation_waits_for_aligned_dock() {
    fixture::run_carrier_yaw().unwrap();
}
#[test]
fn invalid_yaw_and_zero_time_policy_updates_are_guarded() {
    let e = builder().build(scene(), 17).unwrap();
    let tick = e.world().tick();
    let before = e
        .world()
        .get::<Transform>(fixture::OBSTACLE)
        .unwrap()
        .clone();
    let edited = e
        .edited_candidate(|w| {
            w.get_mut::<CharacterPlatform>(fixture::OBSTACLE)
                .unwrap()
                .yaw_speed = -0.4;
            Ok(())
        })
        .unwrap();
    assert_eq!(edited.world().tick(), tick);
    assert_eq!(
        edited.world().get::<Transform>(fixture::OBSTACLE),
        Some(&before)
    );
    edited
        .restored_candidate(edited.checkpoint().unwrap())
        .unwrap();
    assert!(
        edited
            .edited_candidate(|w| {
                w.get_mut::<CharacterPlatform>(fixture::OBSTACLE)
                    .unwrap()
                    .yaw_speed = 2.;
                Ok(())
            })
            .is_err()
    );
}
