#[path = "../examples/support/rotation_move.rs"]
mod fixture;
#[test]
fn collision_aware_turns_and_save_continuation() {
    fixture::run().unwrap();
}
use engine_core::{InputState, Transform, kinematic_commands::*};
use fixture::{command, request, scene, sweeps};
use serde_json::json;
fn admission<const D: u8>() {
    let s = scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..10 {
        let mut q = request();
        match case {
            0 => q.angle = f32::NAN,
            1 => q.angle = 7.,
            2 => q.axis = [0.; 3],
            3 => q.pivot = [1001., 0., 0.],
            4 => q.displacement = [100001., 0., 0.],
            5 => q.max_samples = 0,
            6 => q.max_pair_tests = 0,
            7 => q.max_samples = 65537,
            8 => q.max_pair_tests = 65537,
            _ => q.axis = [0., 0., 2.],
        }
        assert!(sweeps::submit::<D>(&e, command(q)).is_err());
        assert_eq!(before, e.checkpoint().unwrap());
    }
    let (mut e, t) = sweeps::submit::<D>(&e, command(request())).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome,
        Some(KinematicOutcome::Applied)
    );
    let saved = e.checkpoint().unwrap();
    for case in 0..12 {
        let mut cp = saved.clone();
        let r = &mut cp
            .resources
            .get_mut(kinematic_commands_name::<D>())
            .unwrap()["records"][0]["motion"]["rotation"];
        match case {
            0 => r["segments"] = json!([]),
            1 => r["path"]["body"]["generation"] = json!(999999),
            2 => r["segments"][0]["fraction"] = json!(0.5),
            3 => r["hit"]["request"]["b"]["body"]["generation"] = json!(999999),
            4 => r["pair_tests"] = json!(0),
            5 => r["samples"] = json!(65537),
            6 => r["local_com"] = json!([9., 0., 0.]),
            7 => r["segments"][0]["path"]["angle"] = json!(0.9),
            8 => r["hit"] = json!(null),
            9 => r["steps"] = json!(33),
            10 => r["steps"] = json!(0),
            _ => r["steps"] = json!(1),
        }
        assert!(
            sweeps::builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), cp)
                .is_err(),
            "accepted corruption {case} dimension {D}"
        );
    }
}
#[test]
fn admission_and_corrupted_history_reject_without_publication() {
    admission::<2>();
    admission::<3>();
}
#[test]
fn xy_lock_rejects_full_turn_even_with_matching_end_orientation() {
    let mut s = scene::<2>();
    s.entities
        .get_mut(sweeps::PUSHER)
        .unwrap()
        .components
        .get_mut(engine_physics2d::RIGID_BODY2D)
        .unwrap()["lock_rotation"] = json!(true);
    let e = sweeps::builder::<2>().unwrap().build(s.clone(), 1).unwrap();
    let mut q = request();
    q.angle = std::f32::consts::TAU;
    let (mut e, t) = sweeps::submit::<2>(&e, command(q)).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        kinematic_command_record::<2>(e.world(), t).unwrap().outcome,
        Some(KinematicOutcome::UnsupportedBody)
    );
    assert_eq!(
        e.world().get::<Transform>(sweeps::PUSHER).unwrap().rotation,
        [0., 0., 0., 1.]
    );
}
fn simultaneous<const D: u8>() {
    let mut s = scene::<D>();
    fixture::rotations::geometry::transform(&mut s, sweeps::WALL, [10., 0., 0.], [0.1; 3]);
    s.entities
        .get_mut(sweeps::WALL)
        .unwrap()
        .components
        .get_mut(if D == 2 {
            engine_physics2d::RIGID_BODY2D
        } else {
            engine_physics::RIGID_BODY
        })
        .unwrap()["kind"] = json!("kinematic");
    let mut q = request();
    q.angle = std::f32::consts::TAU;
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (e, turn) = sweeps::submit::<D>(&e, command(q)).unwrap();
    let mut other = None;
    let mut e = e
        .edited_candidate(|w| {
            let pin = w.entity_lifetime(sweeps::WALL).unwrap();
            let c = KinematicCommand::MoveTo {
                pose: KinematicPose {
                    translation: [11., 0., 0.],
                    rotation: [0., 0., 0., 1.],
                },
            };
            other = Some(if D == 2 {
                engine_physics2d::queue_kinematic_command(w, &pin, c)?
            } else {
                engine_physics::queue_kinematic_command(w, &pin, c)?
            });
            Ok(())
        })
        .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(fixture::receipt::<D>(&e, turn).completed_fraction(), 1.);
    let other = kinematic_command_record::<D>(e.world(), other.unwrap())
        .unwrap()
        .motion
        .as_ref()
        .unwrap();
    assert_eq!(other.end.translation, [11., 0., 0.]);
    // Incorrect subdivision reaches the endpoint in the first slice and reports
    // zero final velocity. The original trajectory must occupy the full tick.
    assert!(other.linear[0] > 50. && other.linear[0] < 70.);
}
#[test]
fn other_kinematic_targets_keep_their_full_tick_trajectory() {
    simultaneous::<2>();
    simultaneous::<3>();
}

#[test]
fn small_turns_do_not_pay_for_a_full_revolution() {
    fn small<const D: u8>() {
        let s = scene::<D>();
        for angle in [0., 0.01] {
            let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
            let mut q = request();
            q.angle = angle;
            let (mut e, t) = sweeps::submit::<D>(&e, command(q)).unwrap();
            sweeps::advance::<D>(&mut e, &s, 1).unwrap();
            let turn = fixture::receipt::<D>(&e, t);
            assert_eq!(turn.steps, 1);
            assert_eq!(turn.segments.len(), 1);
            assert_eq!(turn.completed_angle(), angle);
            let motion = kinematic_command_record::<D>(e.world(), t)
                .unwrap()
                .motion
                .as_ref()
                .unwrap();
            assert!((motion.angular[2] - angle * 60.).abs() < 0.001);
        }
    }
    small::<2>();
    small::<3>();
}
