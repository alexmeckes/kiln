//! Existing body-query fixture extended with executed turns; no game or devices.
#![allow(dead_code)]
#[path = "rotation_sweep.rs"]
pub mod rotations;
use engine_core::{Engine, EntityBatch, Transform, kinematic_commands::*, rotation_move::*};
use engine_model::Scene;
pub use rotations::sweeps;
use serde_json::{Value, json};
pub fn request() -> RotationMove {
    RotationMove {
        displacement: [0.; 3],
        pivot: [0.; 3],
        axis: [0., 0., 1.],
        angle: std::f32::consts::FRAC_PI_2,
        max_pair_tests: 65536,
        max_samples: 65536,
    }
}
pub fn command(q: RotationMove) -> KinematicCommand {
    KinematicCommand::MoveAndRotate { request: q }
}
pub fn scene<const D: u8>() -> Scene {
    rotations::scene::<D>()
}
pub fn check(ok: bool, msg: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(msg.into()) }
}
pub fn observation(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
pub fn record<const D: u8>(
    e: &Engine,
    s: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let r = sweeps::builder::<D>()?.restore_checkpoint(
        s.clone(),
        serde_json::from_value(json!(e.checkpoint()?)).unwrap(),
    )?;
    check(
        observation(e)? == observation(&r)?,
        "Rotation static restore changed",
    )?;
    samples.push(json!({"label":label,"observation":observation(e)?}));
    Ok(())
}
pub fn receipt<const D: u8>(e: &Engine, t: KinematicCommandId) -> &RotationMoveResult {
    kinematic_command_record::<D>(e.world(), t)
        .unwrap()
        .motion
        .as_ref()
        .unwrap()
        .rotation
        .as_ref()
        .unwrap()
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for label in [
        "blocked door",
        "alternate axis",
        "free full turn",
        "negative full turn",
        "off-center hinge",
        "translate and rotate",
        "compound gap",
        "zero",
        "initial overlap",
        "sample exhaustion",
        "pair exhaustion",
        "sensor blocker",
        "inactive blocker",
        "offset compound center",
    ] {
        let mut s = scene::<D>();
        let mut q = request();
        match label {
            "free full turn" | "negative full turn" | "offset compound center" => {
                rotations::geometry::transform(&mut s, sweeps::WALL, [10., 10., 0.], [0.1; 3]);
                q.angle = if label == "negative full turn" {
                    -std::f32::consts::TAU
                } else {
                    std::f32::consts::TAU
                };
                if label == "offset compound center" {
                    rotations::geometry::compound::<D>(
                        &mut s,
                        sweeps::PUSHER,
                        vec![rotations::box_part::<D>([1.5, 0.1, 0.1], [0.75, 0., 0.])],
                    );
                }
            }
            "off-center hinge" => {
                q.pivot = [-1.5, 0., 0.];
                rotations::geometry::transform(&mut s, sweeps::WALL, [10., 10., 0.], [0.1; 3]);
            }
            "alternate axis" => {
                q.axis = if D == 2 { [0., 0., -1.] } else { [0., 1., 0.] };
                rotations::geometry::transform(
                    &mut s,
                    sweeps::WALL,
                    if D == 2 {
                        [1.5, -1.5, 0.]
                    } else {
                        [1.5, 0., -1.5]
                    },
                    [0.1; 3],
                );
            }
            "translate and rotate" => q.displacement = [0.25, -0.1, 0.],
            "compound gap" => {
                rotations::geometry::compound::<D>(
                    &mut s,
                    sweeps::PUSHER,
                    vec![
                        rotations::box_part::<D>([0.2; 3], [1., 0., 0.]),
                        rotations::box_part::<D>([0.2; 3], [3., 0., 0.]),
                    ],
                );
                rotations::geometry::transform(&mut s, sweeps::WALL, [1.414, 1.414, 0.], [0.1; 3]);
            }
            "zero" => q.angle = 0.,
            "initial overlap" => {
                rotations::geometry::transform(&mut s, sweeps::WALL, [1., 0., 0.], [0.1; 3])
            }
            "sample exhaustion" => q.max_samples = 1,
            "pair exhaustion" => q.max_pair_tests = 1,
            "sensor blocker" => {
                s.entities
                    .get_mut(sweeps::WALL)
                    .unwrap()
                    .components
                    .get_mut(if D == 2 {
                        engine_physics2d::COLLIDER2D
                    } else {
                        engine_physics::COLLIDER
                    })
                    .unwrap()["sensor"] = json!(true);
            }
            _ => {}
        }
        let mut e = sweeps::builder::<D>()?.build(s.clone(), 7)?;
        if label == "inactive blocker" {
            e = e.edited_candidate(|w| w.set_entity_active(sweeps::WALL, false))?;
        }
        let before = e.world().get::<Transform>(sweeps::PUSHER).unwrap().clone();
        let (mut e, t) = sweeps::submit::<D>(&e, command(q.clone()))?;
        record::<D>(&e, &s, &format!("pending {label}"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let r = kinematic_command_record::<D>(e.world(), t).unwrap();
        if label.ends_with("exhaustion") {
            check(
                r.outcome == Some(KinematicOutcome::QueryFailed)
                    && e.world().get::<Transform>(sweeps::PUSHER) == Some(&before),
                "Budget failure moved body",
            )?;
        } else {
            check(
                r.outcome == Some(KinematicOutcome::Applied),
                &format!("{D} {label} did not apply: {:?}", r.outcome),
            )?;
            let turn = receipt::<D>(&e, t);
            turn.validate::<D>()?;
            if ["blocked door", "translate and rotate", "alternate axis"].contains(&label) {
                check(
                    turn.hit.is_some()
                        && turn.completed_fraction() > 0.1
                        && turn.completed_fraction() < 0.6,
                    "Door passed through blocker",
                )?;
                check(turn.remaining_angle() > 0., "Turn remainder lost")?;
            } else if label == "initial overlap" {
                check(turn.completed_fraction() == 0., "Overlap moved")?;
            } else {
                check(
                    turn.hit.is_none()
                        && turn.segments.len() == turn.steps
                        && turn.completed_angle() == q.angle,
                    "Clear turn lost winding or gap",
                )?;
                if label == "off-center hinge" {
                    let p = &r.motion.as_ref().unwrap().end.translation;
                    check(
                        (p[0] + 1.5).abs() < 0.001 && (p[1] - 1.5).abs() < 0.001,
                        "Hinge lost its pivot",
                    )?;
                }
                if label.contains("full turn") || label == "offset compound center" {
                    let angular = r.motion.as_ref().unwrap().angular[2];
                    check(
                        angular.abs() > 300. && angular.signum() == q.angle.signum(),
                        "Solver lost full-turn angular motion",
                    )?;
                    check(
                        turn.segments
                            .iter()
                            .any(|s| s.end().rotation[2].abs() > 0.9),
                        "Full turn was replaced by endpoint quaternion",
                    )?;
                }
            }
        }
        record::<D>(&e, &s, label, &mut samples)?;
        let held = e.world().get::<Transform>(sweeps::PUSHER).unwrap().clone();
        sweeps::advance::<D>(&mut e, &s, 2)?;
        check(
            e.world().get::<Transform>(sweeps::PUSHER) == Some(&held),
            "Completed turn drifted",
        )?;
        record::<D>(&e, &s, &format!("held {label}"), &mut samples)?;
    }
    let s = scene::<D>();
    let fresh = sweeps::builder::<D>()?.build(s.clone(), 7)?;
    let (mut e, t) = sweeps::submit::<D>(&fresh, command(request()))?;
    e.set_player_paused(true)?;
    sweeps::advance::<D>(&mut e, &s, 2)?;
    check(
        kinematic_command_record::<D>(e.world(), t)
            .unwrap()
            .outcome
            .is_none(),
        "Pause consumed turn",
    )?;
    record::<D>(&e, &s, "paused pending", &mut samples)?;
    e.set_player_paused(false)?;
    e = e.edited_candidate(|w| w.set_entity_active(sweeps::PUSHER, false))?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), t)
            .unwrap()
            .outcome
            .is_none(),
        "Inactive consumed turn",
    )?;
    record::<D>(&e, &s, "inactive pending", &mut samples)?;
    e = e.edited_candidate(|w| w.set_entity_active(sweeps::PUSHER, true))?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(receipt::<D>(&e, t).hit.is_some(), "Resumed turn missed")?;
    record::<D>(&e, &s, "resumed", &mut samples)?;
    // Retained blockers are history; replacement cannot repin receipts on restore.
    let hit = receipt::<D>(&e, t).hit.clone();
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [sweeps::WALL.into()].into(),
            ..Default::default()
        })?;
        w.spawn(sweeps::WALL, s.entities[sweeps::WALL].clone())
    })?;
    check(
        receipt::<D>(&e, t).hit == hit,
        "Blocker replacement rewrote hit",
    )?;
    record::<D>(&e, &s, "historical replaced blocker", &mut samples)?;
    let (mut e, t) = sweeps::submit::<D>(&fresh, command(request()))?;
    e = e.edited_candidate(|w| {
        check(cancel_kinematic_command::<D>(w, t)?, "Cancel failed")?;
        Ok(())
    })?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome
            == Some(KinematicOutcome::Cancelled),
        "Cancelled turn executed",
    )?;
    record::<D>(&e, &s, "cancelled", &mut samples)?;
    let (e, old) = sweeps::submit::<D>(&fresh, command(request()))?;
    let (mut e, new) = sweeps::submit::<D>(
        &e,
        KinematicCommand::MoveTo {
            pose: KinematicPose {
                translation: [-1., 0., 0.],
                rotation: [0., 0., 0., 1.],
            },
        },
    )?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), old)
            .unwrap()
            .outcome
            == Some(KinematicOutcome::Superseded)
            && kinematic_command_record::<D>(e.world(), new)
                .unwrap()
                .outcome
                == Some(KinematicOutcome::Applied),
        "Last target did not supersede turn",
    )?;
    record::<D>(&e, &s, "superseded", &mut samples)?;
    let (mut e, t) = sweeps::submit::<D>(&fresh, command(request()))?;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [sweeps::PUSHER.into()].into(),
            ..Default::default()
        })?;
        w.spawn(sweeps::PUSHER, s.entities[sweeps::PUSHER].clone())
    })?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome
            == Some(KinematicOutcome::TargetExpired),
        "Replacement inherited turn",
    )?;
    record::<D>(&e, &s, "expired target", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
