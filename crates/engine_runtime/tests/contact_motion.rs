#[path = "../examples/support/contact_motion.rs"]
mod fixture;
#[test]
fn contact_reversal_recovery_and_saved_continuation() {
    fixture::run().unwrap();
}
use engine_core::{EntityBatch, InputState, Transform, kinematic_commands::*};
use fixture::{recover, scene, sweeps, turn};
use serde_json::json;
fn history<const D: u8>() {
    let s = scene::<D>(-0.05);
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let before = e.checkpoint().unwrap();
    for command in [
        KinematicCommand::Recover {
            clearance: -1.,
            max_distance: 0.5,
            max_iterations: 8,
        },
        KinematicCommand::Recover {
            clearance: 0.,
            max_distance: 11.,
            max_iterations: 8,
        },
        KinematicCommand::Recover {
            clearance: 0.,
            max_distance: 1.,
            max_iterations: 0,
        },
    ] {
        assert!(sweeps::submit::<D>(&e, command).is_err());
        assert_eq!(before, e.checkpoint().unwrap());
    }
    let (mut e, t) = sweeps::submit::<D>(&e, recover()).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome,
        Some(KinematicOutcome::Applied)
    );
    let saved = e.checkpoint().unwrap();
    for case in 0..6 {
        let mut cp = saved.clone();
        let r = &mut cp
            .resources
            .get_mut(kinematic_commands_name::<D>())
            .unwrap()["records"][0];
        match case {
            0 => r["recovery"]["correction"] = json!([2., 0., 0.]),
            1 => r["recovery"]["distance_used"] = json!(10.),
            2 => r["recovery"]["initial_contacts"][0]["collider"]["generation"] = json!(999999),
            3 => r["recovery"]["unresolved"] = json!(true),
            4 => r["recovery"]["target"]["generation"] = json!(999999),
            _ => r["motion"]["linear"] = json!([1., 0., 0.]),
        }
        assert!(
            sweeps::builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), cp)
                .is_err(),
            "forged recovery {D}/{case}"
        );
    }
}
#[test]
fn recovery_bounds_and_forged_history_reject() {
    history::<2>();
    history::<3>();
}
fn expiry<const D: u8>() {
    let s = scene::<D>(-0.05);
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (e, t) = sweeps::submit::<D>(&e, recover()).unwrap();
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
}
#[test]
fn replacement_cannot_inherit_recovery() {
    expiry::<2>();
    expiry::<3>();
}
fn supersession<const D: u8>() {
    let s = scene::<D>(0.05);
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (e, a) = sweeps::submit::<D>(&e, recover()).unwrap();
    let (mut e, b) = sweeps::submit::<D>(
        &e,
        KinematicCommand::MoveAndRotate {
            request: turn::<D>([-0.1, 0., 0.]),
        },
    )
    .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), a).unwrap().outcome,
        Some(KinematicOutcome::Superseded)
    );
    assert_eq!(
        kinematic_command_record::<D>(e.world(), b).unwrap().outcome,
        Some(KinematicOutcome::Applied)
    );
}
#[test]
fn superseded_recovery_is_history_not_published_motion() {
    supersession::<2>();
    supersession::<3>();
}
