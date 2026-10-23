#[path = "../examples/support/kinematic_batches.rs"]
mod fixture;
#[test]
fn coordinated_motion_and_save_continuation() {
    fixture::run().unwrap();
}
use engine_core::{InputState, Transform, kinematic_batches::*, kinematic_commands::*};
use fixture::{request, scene, submit, sweeps};
use serde_json::json;
fn admission<const D: u8>() {
    let s = scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..9 {
        let mut q = request(e.world());
        match case {
            0 => {
                q.members.pop();
            }
            1 => q.members[1] = q.members[0].clone(),
            2 => q.members[0].angle = f32::NAN,
            3 => q.members[0].axis = [0.; 3],
            4 => q.members[0].target.generation += 1,
            5 => q.max_samples = 0,
            6 => q.max_pair_tests = 65537,
            7 => q.members[0].pivot = [1001., 0., 0.],
            _ => q.members[0].angle = 7.,
        }
        assert!(submit::<D>(&e, q).is_err(), "case {case}");
        assert_eq!(e.checkpoint().unwrap(), before);
    }
    let mut reversed = request(e.world());
    reversed.members.reverse();
    let (pending, t) = submit::<D>(&e, reversed).unwrap();
    assert_eq!(
        fixture::receipt::<D>(&pending, t).request,
        request(e.world())
    );
    assert!(submit::<D>(&pending, request(e.world())).is_err());
    let cmd = KinematicCommand::MoveTo {
        pose: KinematicPose {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
        },
    };
    assert!(sweeps::submit::<D>(&pending, cmd.clone()).is_err());
    let (single, _) = sweeps::submit::<D>(&e, cmd.clone()).unwrap();
    assert!(submit::<D>(&single, request(e.world())).is_err());
    // Restore checks the cross-resource reservation invariant too.
    let mut cp = single.checkpoint().unwrap();
    cp.resources.insert(
        kinematic_batches_name::<D>().into(),
        pending.checkpoint().unwrap().resources[kinematic_batches_name::<D>()].clone(),
    );
    assert!(
        sweeps::builder::<D>()
            .unwrap()
            .restore_checkpoint(s.clone(), cp)
            .is_err()
    );
    let cancelled = pending
        .edited_candidate(|w| {
            assert!(cancel_kinematic_batch::<D>(w, t)?);
            assert!(!cancel_kinematic_batch::<D>(w, t)?);
            Ok(())
        })
        .unwrap();
    assert!(sweeps::submit::<D>(&cancelled, cmd).is_ok());
    assert!(
        pending
            .edited_candidate(|w| acknowledge_kinematic_batch::<D>(w, t))
            .is_err()
    );
    let mut e = pending;
    e.step(InputState::default()).unwrap();
    let saved = e.checkpoint().unwrap();
    for case in 0..16 {
        let mut cp = saved.clone();
        let r = &mut cp.resources.get_mut(kinematic_batches_name::<D>()).unwrap()["records"][0];
        match case {
            0 => r["result"]["members"][0]["segments"] = json!([]),
            1 => r["result"]["members"][0]["segments"][0]["fraction"] = json!(0.1),
            2 => r["result"]["members"][1]["segments"][0]["fraction"] = json!(0.1),
            3 => r["result"]["hit"] = json!(null),
            4 => r["result"]["steps"] = json!(33),
            5 => r["result"]["steps"] = json!(0),
            6 => r["result"]["samples"] = json!(65537),
            7 => r["result"]["pair_tests"] = json!(0),
            8 => r["result"]["members"][0]["local_com"] = json!([10., 0., 0.]),
            9 => r["result"]["members"][0]["end"]["translation"] = json!([99., 0., 0.]),
            10 => r["request"]["members"][0]["target"]["generation"] = json!(999999),
            11 => r["result"]["hit"]["request"]["b"]["displacement"] = json!([0., 0., 0.]),
            12 => r["outcome"] = json!("cancelled"),
            13 => r["result"]["members"] = json!([]),
            14 => r["result"]["members"][0]["linear"] = json!([1000000000., 0., 0.]),
            _ => {
                r["result"]["members"][0]["segments"][0]["path"]["from"]["translation"] =
                    json!([99., 0., 0.])
            }
        }
        assert!(
            sweeps::builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), cp)
                .is_err(),
            "accepted forged batch case {case} dimension {D}"
        );
    }
}
#[test]
fn admission_conflicts_and_forged_history() {
    admission::<2>();
    admission::<3>();
}
fn preflight<const D: u8>() {
    let s = scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let mut q = request(e.world());
    q.members[0].displacement = [0., 5000., 0.];
    q.members[1].displacement = [0., 1., 0.];
    let (mut e, t) = submit::<D>(&e, q).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        fixture::receipt::<D>(&e, t).outcome,
        Some(KinematicOutcome::VelocityOutOfRange)
    );
    for id in [sweeps::PUSHER, sweeps::WALL] {
        assert_eq!(
            e.world().get::<Transform>(id).unwrap().translation,
            if id == sweeps::PUSHER {
                [-2., 0., 0.]
            } else {
                [2., 0., 0.]
            }
        );
    }
}
#[test]
fn all_members_preflight_before_any_movement() {
    preflight::<2>();
    preflight::<3>();
}
#[test]
fn locked_planar_member_rejects_whole_batch() {
    let mut s = scene::<2>();
    s.entities
        .get_mut(sweeps::WALL)
        .unwrap()
        .components
        .get_mut(engine_physics2d::RIGID_BODY2D)
        .unwrap()["lock_rotation"] = json!(true);
    let e = sweeps::builder::<2>().unwrap().build(s.clone(), 1).unwrap();
    let mut q = request(e.world());
    q.members[0].displacement = [0., 1., 0.];
    q.members[1].displacement = [0.; 3];
    q.members[1].angle = 0.2;
    let (mut e, t) = submit::<2>(&e, q).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        fixture::receipt::<2>(&e, t).outcome,
        Some(KinematicOutcome::UnsupportedBody)
    );
    assert_eq!(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation,
        [-2., 0., 0.]
    );
}
fn coexist<const D: u8>() {
    let mut s = scene::<D>();
    s.entities
        .insert(fixture::THIRD.into(), s.entities[sweeps::PUSHER].clone());
    fixture::turns::rotations::geometry::transform(&mut s, fixture::THIRD, [20., 0., 0.], [0.5; 3]);
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let mut q = request(e.world());
    for m in &mut q.members {
        m.displacement = [0., 1., 0.];
        m.angle = 0.5;
    }
    let (e, t) = submit::<D>(&e, q).unwrap();
    let mut e = e
        .edited_candidate(|w| {
            let pin = w.entity_lifetime(fixture::THIRD).unwrap();
            let cmd = KinematicCommand::MoveTo {
                pose: KinematicPose {
                    translation: [20., 1., 0.],
                    rotation: [0., 0., 0., 1.],
                },
            };
            if D == 2 {
                engine_physics2d::queue_kinematic_command(w, &pin, cmd)?;
            } else {
                engine_physics::queue_kinematic_command(w, &pin, cmd)?;
            }
            Ok(())
        })
        .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(
        fixture::receipt::<D>(&e, t).outcome,
        Some(KinematicOutcome::Applied)
    );
    assert!(
        (e.world()
            .get::<Transform>(fixture::THIRD)
            .unwrap()
            .translation[1]
            - 1.)
            .abs()
            < 0.0001
    );
    let m = e
        .world()
        .resource::<KinematicCommands<D>>()
        .unwrap()
        .records[0]
        .motion
        .as_ref()
        .unwrap();
    assert!(
        (m.linear[1] - 60.).abs() < 0.01,
        "unrelated target reached endpoint too soon"
    );
}
#[test]
fn unrelated_targets_keep_full_tick_trajectory() {
    coexist::<2>();
    coexist::<3>();
}
