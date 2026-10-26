#[path = "../examples/support/platform_moves.rs"]
mod fixture;
#[test]
fn resolved_platform_carry_push_and_saved_continuation() {
    fixture::run().unwrap();
}
use engine_core::{
    EntityBatch, InputState, Transform, body_mass_properties::BodyMassProperties,
    kinematic_commands::*,
};
use fixture::{ACTOR, request, scene, submit, sweeps};
use serde_json::json;
fn admission<const D: u8>() {
    let s = scene::<D>("lift");
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..7 {
        let mut q = request::<D>("lift");
        match case {
            0 => q.pivot = [0.1, 0., 0.],
            1 => q.axis = [0.; 3],
            2 => q.angle = 0.2,
            3 => q.angle = f32::NAN,
            4 => q.max_samples = 0,
            5 => q.max_pair_tests = 65537,
            _ => q.axis = if D == 2 { [0., 1., 0.] } else { [0., 0., 1.] },
        }
        assert!(submit::<D>(&e, q).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
    }
    assert!(
        sweeps::submit::<D>(
            &e,
            KinematicCommand::MoveAndRotate {
                request: request::<D>("lift")
            }
        )
        .is_err()
    );
    let mut q = request::<D>("lift");
    q.displacement = [100., 0., 0.];
    let (mut too_fast, t) = submit::<D>(&e, q).unwrap();
    too_fast.step(InputState::default()).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(too_fast.world(), t)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::VelocityOutOfRange)
    );
    assert_eq!(
        too_fast
            .world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation,
        [0.; 3]
    );
    assert!(
        e.edited_candidate(|w| w.insert(
            sweeps::PUSHER,
            BodyMassProperties::<D> {
                center_of_mass: Some([0.01, 0., 0.]),
                inertia: None
            }
        ))
        .is_err()
    );
    let (mut e, t) = submit::<D>(&e, request::<D>("lift")).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome,
        Some(KinematicOutcome::Applied)
    );
    let saved = e.checkpoint().unwrap();
    for case in 0..5 {
        let mut cp = saved.clone();
        let r = &mut cp
            .resources
            .get_mut(kinematic_commands_name::<D>())
            .unwrap()["records"][0];
        match case {
            0 => r["command"]["request"]["pivot"] = json!([0.1, 0., 0.]),
            1 => r["motion"]["rotation"]["steps"] = json!(2),
            2 => r["motion"]["rotation"]["local_com"] = json!([0.1, 0., 0.]),
            3 => r["motion"]["rotation"]["segments"][0]["fraction"] = json!(0.5),
            _ => r["target"]["generation"] = json!(999999),
        }
        assert!(
            sweeps::builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), cp)
                .is_err()
        );
    }
}
#[test]
fn authority_budgets_and_forged_platform_history() {
    admission::<2>();
    admission::<3>();
}
fn coexist<const D: u8>() {
    let mut s = scene::<D>("lift");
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
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (e, t) = submit::<D>(&e, request::<D>("lift")).unwrap();
    let mut e = e
        .edited_candidate(|w| {
            let pin = w.entity_lifetime(sweeps::WALL).unwrap();
            let mut q = request::<D>("lift");
            q.displacement = [0.; 3];
            q.angle = 0.8;
            if D == 2 {
                engine_physics2d::queue_kinematic_command(
                    w,
                    &pin,
                    KinematicCommand::MoveAndRotate { request: q },
                )?;
            } else {
                engine_physics::queue_kinematic_command(
                    w,
                    &pin,
                    KinematicCommand::MoveAndRotate { request: q },
                )?;
            }
            Ok(())
        })
        .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    let r = kinematic_command_record::<D>(e.world(), t).unwrap();
    assert_eq!(r.outcome, Some(KinematicOutcome::Applied));
    assert!(
        (e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation[1]
            - 0.1)
            .abs()
            < 0.0001
    );
    assert!(
        (fixture::motor::<D>(&e)["applied_carry"][1]
            .as_f64()
            .unwrap()
            - 0.1)
            .abs()
            < 0.001
    );
    assert!((r.motion.as_ref().unwrap().linear[1] - 6.).abs() < 0.01);
}
#[test]
fn platform_motion_keeps_its_path_when_other_commands_subdivide() {
    coexist::<2>();
    coexist::<3>();
}
fn expired<const D: u8>() {
    let s = scene::<D>("lift");
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (e, t) = submit::<D>(&e, request::<D>("lift")).unwrap();
    let mut e = e
        .edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [sweeps::PUSHER.into()].into(),
                ..Default::default()
            })?;
            w.spawn(sweeps::PUSHER, s.entities[sweeps::PUSHER].clone())
        })
        .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome,
        Some(KinematicOutcome::TargetExpired)
    );
    assert_eq!(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation,
        [0.; 3]
    );
    assert_eq!(fixture::motor::<D>(&e)["applied_carry"][1], 0.);
}
#[test]
fn replacement_does_not_inherit_pending_platform_motion() {
    expired::<2>();
    expired::<3>();
}
#[test]
fn pushed_by_reference_cannot_forge_an_unmarked_source() {
    let s = scene::<3>("crossing");
    let e = sweeps::builder::<3>().unwrap().build(s, 1).unwrap();
    assert!(
        e.edited_candidate(|w| {
            w.get_mut::<engine_physics::CharacterMotor>(ACTOR)
                .unwrap()
                .pushed_by = Some(sweeps::WALL.into());
            Ok(())
        })
        .is_err()
    );
}
fn exhausted<const D: u8>() {
    let s = scene::<D>("wall");
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 4).unwrap();
    let mut q = request::<D>("wall");
    q.max_samples = 1;
    let (mut e, t) = submit::<D>(&e, q).unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome,
        Some(KinematicOutcome::QueryFailed)
    );
    assert_eq!(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation,
        [0.; 3]
    );
    assert_eq!(fixture::motor::<D>(&e)["requested_carry"][0], 0.);
}
#[test]
fn exhausted_search_does_not_publish_platform_or_carry_motion() {
    exhausted::<2>();
    exhausted::<3>();
}
