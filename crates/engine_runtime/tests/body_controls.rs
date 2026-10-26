#[path = "../examples/support/body_controls.rs"]
mod fixture;
#[test]
fn forces_impulses_lifetimes_and_saved_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}

use engine_core::body_controls::*;
use engine_core::{Engine, InputState};
const BODY: &str = "bd010000-0000-4000-8000-000000000001";
fn force() -> BodyCommand {
    BodyCommand::SetForces {
        force: [6., 0., 0.],
        torque: [0.; 3],
    }
}
fn queue<const D: u8>(e: &Engine, c: BodyCommand) -> (Engine, BodyCommandId) {
    let mut id = None;
    let next = e
        .edited_candidate(|w| {
            let pin = w.entity_lifetime(BODY).unwrap();
            id = Some(if D == 2 {
                engine_physics2d::queue_body_command(w, &pin, c)?
            } else {
                engine_physics::queue_body_command(w, &pin, c)?
            });
            Ok(())
        })
        .unwrap();
    (next, id.unwrap())
}
fn unsupported<const D: u8>() {
    let source = fixture::scene::<D>();
    let e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let (mut e, _) = queue::<D>(&e, force());
    e.step(InputState::default()).unwrap();
    assert!(body_forces::<D>(e.world(), BODY).is_some());
    let (e, id) = queue::<D>(&e, BodyCommand::Wake);
    let mut e = e
        .edited_candidate(|w| {
            if D == 2 {
                let body = w.get_mut::<engine_physics2d::RigidBody2d>(BODY).unwrap();
                body.kind = engine_physics2d::BodyKind2d::Fixed;
                body.velocity = [0.; 2];
                body.angular_velocity = 0.;
            } else {
                let body = w.get_mut::<engine_physics::RigidBody>(BODY).unwrap();
                body.kind = "fixed".into();
                body.velocity = [0.; 3];
            }
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    assert!(
        body_forces::<D>(e.world(), BODY).is_some(),
        "Zero-time edits must preserve intent history"
    );
    let mut restored = fixture::builder::<D>()
        .unwrap()
        .restore_checkpoint(source, saved)
        .unwrap();
    e.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(
        body_command_record::<D>(e.world(), id).unwrap().outcome,
        Some(BodyCommandOutcome::UnsupportedBody)
    );
    assert!(body_forces::<D>(e.world(), BODY).is_none());
    assert!(
        e.edited_candidate(|w| {
            let pin = w.entity_lifetime(BODY).unwrap();
            if D == 2 {
                engine_physics2d::queue_body_command(w, &pin, force())?;
            } else {
                engine_physics::queue_body_command(w, &pin, force())?;
            }
            Ok(())
        })
        .is_err()
    );
}
#[test]
fn changed_body_authority_expires_force_and_rejects_pending_commands() {
    unsupported::<2>();
    unsupported::<3>();
}
#[test]
fn locked_planar_rotation_rejects_velocity_atomically() {
    let mut source = fixture::scene::<2>();
    source
        .entities
        .get_mut(BODY)
        .unwrap()
        .components
        .get_mut(engine_physics2d::RIGID_BODY2D)
        .unwrap()["lock_rotation"] = true.into();
    let e = fixture::builder::<2>().unwrap().build(source, 1).unwrap();
    let (mut e, id) = queue::<2>(
        &e,
        BodyCommand::SetVelocity {
            linear: [4., 0., 0.],
            angular: [0., 0., 1.],
        },
    );
    e.step(InputState::default()).unwrap();
    assert_eq!(
        body_command_record::<2>(e.world(), id).unwrap().outcome,
        Some(BodyCommandOutcome::UnsupportedBody)
    );
    let motion = engine_physics2d::body_motion(e.world(), BODY).unwrap();
    assert_eq!(motion.linear, [0.; 3]);
    assert_eq!(motion.angular, [0.; 3]);
}
