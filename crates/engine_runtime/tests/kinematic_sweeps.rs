#[path = "../examples/support/kinematic_sweeps.rs"]
mod fixture;
#[test]
fn swept_kinematic_geometry_filters_lifetimes_and_saves() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}

use engine_core::Transform;
use engine_core::kinematic_commands::*;
use serde_json::json;
fn rejected<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let before = e.checkpoint().unwrap();
    for (displacement, margin) in [
        ([f32::NAN, 0., 0.], 0.001),
        ([100001., 0., 0.], 0.001),
        ([1., 0., 0.], -0.1),
        ([1., 0., 0.], 1.1),
        ([1., 0., 0.], f32::INFINITY),
    ] {
        assert!(
            fixture::submit::<D>(
                &e,
                KinematicCommand::MoveAndCollide {
                    displacement,
                    margin
                }
            )
            .is_err()
        );
        assert_eq!(e.checkpoint().unwrap(), before);
    }
    let (e, valid) = fixture::submit::<D>(&e, fixture::command([8., 0., 0.])).unwrap();
    let (mut e, invalid) = fixture::submit::<D>(&e, fixture::command([1000., 0., 0.])).unwrap();
    fixture::advance::<D>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), valid)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::Applied)
    );
    assert_eq!(
        kinematic_command_record::<D>(e.world(), invalid)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::VelocityOutOfRange)
    );
    assert!((fixture::sample::<D>(&e, valid).travel[0] - 1.449).abs() < 0.002);
    let cp = e.checkpoint().unwrap();
    for bad in 0..5 {
        let mut altered = cp.clone();
        let s = &mut altered
            .resources
            .get_mut(kinematic_commands_name::<D>())
            .unwrap()["records"][0]["motion"]["sweep"];
        match bad {
            0 => s["travel"][0] = json!(0.),
            1 => s["remainder"][0] = json!(0.),
            2 => s["hit"]["normal"] = json!([0., 0., 0.]),
            3 => s["hit"]["collider"]["generation"] = json!(999999),
            _ => s["hit"]["fraction"] = json!(2.),
        }
        assert!(
            fixture::builder::<D>()
                .unwrap()
                .restore_checkpoint(source.clone(), altered)
                .is_err()
        );
    }
}
#[test]
fn invalid_sweeps_and_forged_hit_history_reject_without_partial_effects() {
    rejected::<2>();
    rejected::<3>();
}
fn mixed<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (e, old) = fixture::submit::<D>(&e, fixture::command([8., 0., 0.])).unwrap();
    let (mut e, last) = fixture::submit::<D>(
        &e,
        KinematicCommand::MoveTo {
            pose: KinematicPose {
                translation: [-1., 0., 0.],
                rotation: [0., 0., 0., 1.],
            },
        },
    )
    .unwrap();
    fixture::advance::<D>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), old)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::Superseded)
    );
    assert!(
        kinematic_command_record::<D>(e.world(), last)
            .unwrap()
            .motion
            .as_ref()
            .unwrap()
            .sweep
            .is_none()
    );
    assert_eq!(
        e.world()
            .get::<Transform>(fixture::PUSHER)
            .unwrap()
            .translation[0],
        -1.
    );
    let mut source = source;
    source
        .entities
        .get_mut(fixture::PUSHER)
        .unwrap()
        .components
        .get_mut(if D == 2 {
            engine_physics2d::COLLIDER2D
        } else {
            engine_physics::COLLIDER
        })
        .unwrap()["sensor"] = json!(true);
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (mut e, id) = fixture::submit::<D>(&e, fixture::command([8., 0., 0.])).unwrap();
    fixture::advance::<D>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), id)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::UnsupportedBody)
    );
    assert_eq!(
        e.world()
            .get::<Transform>(fixture::PUSHER)
            .unwrap()
            .translation,
        [0.; 3]
    );
}
#[test]
fn mixed_commands_supersede_atomically_and_sensor_movers_cannot_block() {
    mixed::<2>();
    mixed::<3>();
}
#[test]
fn planar_sweeps_reject_depth_displacement() {
    let e = fixture::builder::<2>()
        .unwrap()
        .build(fixture::scene::<2>(), 1)
        .unwrap();
    assert!(fixture::submit::<2>(&e, fixture::command([0., 0., 1.])).is_err());
}

fn teleport_builder<const D: u8>() -> engine_core::EngineBuilder {
    let mut b = fixture::builder::<D>().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("fixture.teleport_wall")
            .before(if D == 2 {
                "physics2d.step"
            } else {
                "physics.step"
            })
            .writes("engine.transform3d@1"),
        |world, _| {
            let mut t = world.get::<Transform>(fixture::WALL).unwrap().clone();
            t.translation[0] = 3.;
            world.insert(fixture::WALL, t)
        },
    )
    .unwrap();
    b
}
fn reconciled_pose<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = teleport_builder::<D>().build(source.clone(), 1).unwrap();
    let (mut e, ticket) = fixture::submit::<D>(&e, fixture::command([8., 0., 0.])).unwrap();
    let mut resumed = teleport_builder::<D>()
        .restore_checkpoint(source, e.checkpoint().unwrap())
        .unwrap();
    e.step(engine_core::InputState::default()).unwrap();
    resumed.step(engine_core::InputState::default()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), resumed.checkpoint().unwrap());
    assert!(
        (fixture::sample::<D>(&e, ticket).travel[0] - 2.449).abs() < 0.002,
        "Sweep used the collider's stale cached pose instead of this boundary's reconciled body pose"
    );
}
#[test]
fn same_tick_fixed_body_edits_are_visible_before_collider_cache_propagation() {
    reconciled_pose::<2>();
    reconciled_pose::<3>();
}
