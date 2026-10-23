#[path = "../examples/support/kinematic_commands.rs"]
mod fixture;
#[test]
fn kinematic_targets_teleports_lifetimes_and_saves() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}

use engine_core::InputState;
use engine_core::kinematic_commands::*;
use fixture::{CRATE, PUSHER};
use serde_json::json;
fn admission<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let before = e.checkpoint().unwrap();
    for pose in [
        KinematicPose {
            translation: [f32::NAN, 0., 0.],
            rotation: [0., 0., 0., 1.],
        },
        KinematicPose {
            translation: [100001., 0., 0.],
            rotation: [0., 0., 0., 1.],
        },
        KinematicPose {
            translation: [0.; 3],
            rotation: [0.; 4],
        },
    ] {
        assert!(fixture::submit::<D>(&e, KinematicCommand::MoveTo { pose }).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
    }
    assert!(
        e.edited_candidate(|w| {
            let target = w.entity_lifetime(CRATE).unwrap();
            if D == 2 {
                engine_physics2d::queue_kinematic_command(w, &target, fixture::command(1., false))?;
            } else {
                engine_physics::queue_kinematic_command(w, &target, fixture::command(1., false))?;
            }
            Ok(())
        })
        .is_err()
    );
    let (mut e, ticket) = fixture::submit::<D>(&e, fixture::command(0.1, false)).unwrap();
    assert!(
        e.edited_candidate(|w| acknowledge_kinematic_command::<D>(w, ticket))
            .is_err()
    );
    for _ in 1..MAX_KINEMATIC_COMMANDS {
        e = fixture::submit::<D>(&e, fixture::command(0.1, false))
            .unwrap()
            .0;
    }
    let full = e.checkpoint().unwrap();
    assert!(fixture::submit::<D>(&e, fixture::command(0.1, false)).is_err());
    assert_eq!(e.checkpoint().unwrap(), full);
    let key = kinematic_commands_name::<D>();
    for mutation in 0..3 {
        let mut cp = full.clone();
        let r = &mut cp.resources.get_mut(key).unwrap()["records"][0];
        match mutation {
            0 => r["id"] = json!(0),
            1 => r["target"]["generation"] = json!(999999),
            _ => r["outcome"] = json!("applied"),
        }
        assert!(
            fixture::builder::<D>()
                .unwrap()
                .restore_checkpoint(source.clone(), cp)
                .is_err()
        );
    }
}
#[test]
fn admission_capacity_and_forged_saves_are_atomic() {
    admission::<2>();
    admission::<3>();
}
fn authority<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (e, ticket) = fixture::submit::<D>(&e, fixture::command(1., false)).unwrap();
    let mut e = e
        .edited_candidate(|w| {
            if D == 2 {
                w.get_mut::<engine_physics2d::RigidBody2d>(PUSHER)
                    .unwrap()
                    .lock_rotation = true;
                w.insert(PUSHER, engine_physics2d::CharacterPlatform2d::default())
            } else {
                w.insert(PUSHER, engine_physics::CharacterPlatform::default())
            }
        })
        .unwrap();
    assert!(fixture::submit::<D>(&e, fixture::command(1., false)).is_err());
    fixture::advance::<D>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::UnsupportedBody)
    );
}
#[test]
fn platform_handoff_rejects_pending_and_new_competing_commands() {
    authority::<2>();
    authority::<3>();
}
#[test]
fn legacy_planar_velocity_survives_until_a_command_takes_control() {
    let source = fixture::scene::<2>();
    let e = fixture::builder::<2>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let mut e = e
        .edited_candidate(|w| engine_physics2d::set_velocity(w, PUSHER, [-1., 0.], 0.))
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert!(
        e.world()
            .get::<engine_core::Transform>(PUSHER)
            .unwrap()
            .translation[0]
            < 0.
    );
    let (mut e, _) = fixture::submit::<2>(&e, fixture::command(-1., true)).unwrap();
    fixture::advance::<2>(&mut e, &source, 3).unwrap();
    assert_eq!(
        e.world()
            .get::<engine_core::Transform>(PUSHER)
            .unwrap()
            .translation[0],
        -1.
    );
    assert_eq!(
        engine_physics2d::body_motion(e.world(), PUSHER)
            .unwrap()
            .linear,
        [0.; 3]
    );
}
#[test]
fn xy_commands_reject_depth_and_out_of_plane_rotation() {
    let e = fixture::builder::<2>()
        .unwrap()
        .build(fixture::scene::<2>(), 1)
        .unwrap();
    for pose in [
        KinematicPose {
            translation: [0., 0., 1.],
            rotation: [0., 0., 0., 1.],
        },
        KinematicPose {
            translation: [0.; 3],
            rotation: [1., 0., 0., 0.],
        },
    ] {
        assert!(fixture::submit::<2>(&e, KinematicCommand::Teleport { pose }).is_err());
    }
}

fn parented<const D: u8>() {
    let mut source = fixture::scene::<D>();
    let anchor = "bc030000-0000-4000-8000-000000000003";
    source.entities.insert(anchor.into(),serde_json::from_value(json!({"label":"anchor","components":{"engine.transform3d@1":{"translation":[10.,0.,0.],"rotation":[0.,0.,0.,1.],"scale":[0.01,0.01,0.01]}}})).unwrap());
    source.entities.get_mut(PUSHER).unwrap().parent = Some(anchor.into());
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (mut e, good) = fixture::submit::<D>(&e, fixture::command(11., true)).unwrap();
    fixture::advance::<D>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), good)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::Applied)
    );
    assert!((e.world().world_matrix(PUSHER).unwrap().w_axis.x - 11.).abs() < 0.001);
    let (mut e, bad) = fixture::submit::<D>(&e, fixture::command(100000., true)).unwrap();
    fixture::advance::<D>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), bad)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::PoseOutOfRange)
    );
    assert!((e.world().world_matrix(PUSHER).unwrap().w_axis.x - 11.).abs() < 0.001);
}
#[test]
fn world_targets_convert_through_parents_and_reject_unrepresentable_local_poses() {
    parented::<2>();
    parented::<3>();
}
fn rejected_last<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (e, valid) = fixture::submit::<D>(&e, fixture::command(-0.1, false)).unwrap();
    let (mut e, invalid) = fixture::submit::<D>(&e, fixture::command(1000., false)).unwrap();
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
    assert!(
        (e.world()
            .get::<engine_core::Transform>(PUSHER)
            .unwrap()
            .translation[0]
            + 0.1)
            .abs()
            < 1e-5
    );
}
#[test]
fn rejected_later_command_preserves_earlier_valid_target() {
    rejected_last::<2>();
    rejected_last::<3>();
}

#[test]
fn planar_rotation_lock_rejects_changed_rotation_without_losing_translation() {
    let mut source = fixture::scene::<2>();
    source
        .entities
        .get_mut(PUSHER)
        .unwrap()
        .components
        .get_mut(engine_physics2d::RIGID_BODY2D)
        .unwrap()["lock_rotation"] = json!(true);
    let e = fixture::builder::<2>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (mut e, ticket) = fixture::submit::<2>(
        &e,
        KinematicCommand::MoveTo {
            pose: KinematicPose {
                translation: [-1., 0., 0.],
                rotation: [0., 0., 0.6, 0.8],
            },
        },
    )
    .unwrap();
    fixture::advance::<2>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<2>(e.world(), ticket)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::UnsupportedBody)
    );
    assert_eq!(
        e.world()
            .get::<engine_core::Transform>(PUSHER)
            .unwrap()
            .translation,
        [0.; 3]
    );
    let (mut e, ticket) = fixture::submit::<2>(&e, fixture::command(-0.1, false)).unwrap();
    fixture::advance::<2>(&mut e, &source, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<2>(e.world(), ticket)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::Applied)
    );
}
