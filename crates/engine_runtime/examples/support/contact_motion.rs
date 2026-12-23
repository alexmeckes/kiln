//! Contact reversal and explicit recovery in the existing body-query fixture.
#[path = "kinematic_batches.rs"]
pub mod batches;
pub use batches::turns::{self, check, record, sweeps};
use engine_core::{
    Transform, kinematic_commands::*, rotation_move::RotationMove, rotation_sweep::*,
};
use engine_model::Scene;
use serde_json::{Value, json};
pub fn scene<const D: u8>(gap: f32) -> Scene {
    let mut s = sweeps::scene::<D>();
    turns::rotations::geometry::transform(&mut s, sweeps::PUSHER, [0.; 3], [1.; 3]);
    turns::rotations::geometry::transform(&mut s, sweeps::WALL, [1. + gap, 0., 0.], [1.; 3]);
    s
}
pub fn turn<const D: u8>(displacement: [f32; 3]) -> RotationMove {
    RotationMove {
        displacement,
        pivot: [0.; 3],
        axis: if D == 2 { [0., 0., 1.] } else { [0., 1., 0.] },
        angle: 0.,
        max_pair_tests: 65536,
        max_samples: 65536,
    }
}
pub fn recover() -> KinematicCommand {
    KinematicCommand::Recover {
        clearance: 0.001,
        max_distance: 0.5,
        max_iterations: 8,
    }
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for (label, delta, expected) in [
        ("separating", [-0.1, 0., 0.], [-0.1, 0., 0.]),
        ("tangent", [0., 0.1, 0.], [0., 0.1, 0.]),
        ("inward", [0.1, 0., 0.], [0.; 3]),
    ] {
        let s = scene::<D>(0.);
        let e = sweeps::builder::<D>()?.build(s.clone(), 1)?;
        let (mut e, t) = sweeps::submit::<D>(
            &e,
            KinematicCommand::MoveAndRotate {
                request: turn::<D>(delta),
            },
        )?;
        record::<D>(&e, &s, &format!("{label} pending"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        check(
            kinematic_command_record::<D>(e.world(), t).unwrap().outcome
                == Some(KinematicOutcome::Applied),
            label,
        )?;
        check(
            (glam::Vec3::from_array(
                e.world()
                    .get::<Transform>(sweeps::PUSHER)
                    .unwrap()
                    .translation,
            ) - glam::Vec3::from_array(expected))
            .length()
                < 0.0001,
            label,
        )?;
        record::<D>(&e, &s, label, &mut samples)?;
    }
    // Reach a wall through the actual planner, then reverse from its clipped pose.
    let s = scene::<D>(0.05);
    let e = sweeps::builder::<D>()?.build(s.clone(), 2)?;
    let (mut e, _) = sweeps::submit::<D>(
        &e,
        KinematicCommand::MoveAndRotate {
            request: turn::<D>([0.1, 0., 0.]),
        },
    )?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    let stopped = e
        .world()
        .get::<Transform>(sweeps::PUSHER)
        .unwrap()
        .translation[0];
    check(stopped > 0.04 && stopped < 0.051, "wall stop")?;
    let (mut e, _) = sweeps::submit::<D>(
        &e,
        KinematicCommand::MoveAndRotate {
            request: turn::<D>([-0.1, 0., 0.]),
        },
    )?;
    record::<D>(&e, &s, "reverse pending", &mut samples)?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation[0]
            < stopped - 0.099,
        "reverse from clipped contact",
    )?;
    record::<D>(&e, &s, "reverse completed", &mut samples)?;
    // A lift starts against a ceiling, then descends. Recover is explicit and
    // never implicitly moves a carrier or transports a rider.
    let mut s = scene::<D>(0.);
    turns::rotations::geometry::transform(&mut s, sweeps::WALL, [0., 1., 0.], [1.; 3]);
    s.entities
        .get_mut(sweeps::PUSHER)
        .unwrap()
        .components
        .insert(
            if D == 2 {
                engine_physics2d::CHARACTER_PLATFORM2D
            } else {
                engine_physics::CHARACTER_PLATFORM
            }
            .into(),
            json!({}),
        );
    if D == 2 {
        s.entities
            .get_mut(sweeps::PUSHER)
            .unwrap()
            .components
            .get_mut(engine_physics2d::RIGID_BODY2D)
            .unwrap()["lock_rotation"] = json!(true);
    }
    let e = sweeps::builder::<D>()?.build(s.clone(), 3)?;
    let (mut e, t) = sweeps::submit::<D>(
        &e,
        KinematicCommand::MovePlatform {
            request: turn::<D>([0., -0.1, 0.]),
            obstacles: PlatformObstacles::All,
        },
    )?;
    record::<D>(&e, &s, "ceiling lift pending", &mut samples)?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome
            == Some(KinematicOutcome::Applied),
        "lift admitted",
    )?;
    check(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation[1]
            < -0.099,
        "lift descends",
    )?;
    record::<D>(&e, &s, "ceiling lift descends", &mut samples)?;
    for label in ["recovery", "unresolved", "cancelled"] {
        let s = scene::<D>(-0.05);
        let e = sweeps::builder::<D>()?.build(s.clone(), 4)?;
        let command = if label == "unresolved" {
            KinematicCommand::Recover {
                clearance: 0.001,
                max_distance: 0.001,
                max_iterations: 1,
            }
        } else {
            recover()
        };
        let (mut e, t) = sweeps::submit::<D>(&e, command)?;
        if label == "cancelled" {
            e = e.edited_candidate(|w| {
                cancel_kinematic_command::<D>(w, t)?;
                Ok(())
            })?;
        }
        record::<D>(&e, &s, &format!("{label} pending"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let r = kinematic_command_record::<D>(e.world(), t).unwrap();
        let expected = match label {
            "recovery" => KinematicOutcome::Applied,
            "unresolved" => KinematicOutcome::RecoveryUnresolved,
            _ => KinematicOutcome::Cancelled,
        };
        check(r.outcome == Some(expected), label)?;
        if label == "recovery" {
            check(
                !r.recovery.as_ref().unwrap().unresolved
                    && r.motion.as_ref().unwrap().linear == [0.; 3],
                "recovery placement",
            )?;
            check(
                e.world()
                    .get::<Transform>(sweeps::PUSHER)
                    .unwrap()
                    .translation[0]
                    < -0.05,
                "recovery correction",
            )?;
        } else {
            check(
                e.world()
                    .get::<Transform>(sweeps::PUSHER)
                    .unwrap()
                    .translation
                    == [0.; 3],
                "failed/cancelled recovery has no motion",
            )?;
        }
        record::<D>(&e, &s, label, &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        record::<D>(&e, &s, &format!("{label} held"), &mut samples)?;
    }
    // Coordinated touching bodies can separate and translate together.
    for label in ["batch separating", "batch tangent"] {
        let mut s = scene::<D>(0.);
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
        let e = sweeps::builder::<D>()?.build(s.clone(), 5)?;
        let mut q = batches::request(e.world());
        q.members[0].displacement = if label == "batch separating" {
            [-0.1, 0., 0.]
        } else {
            [0., 0.1, 0.]
        };
        q.members[1].displacement = if label == "batch separating" {
            [0.1, 0., 0.]
        } else {
            [0., 0.1, 0.]
        };
        let (mut e, t) = batches::submit::<D>(&e, q)?;
        record::<D>(&e, &s, &format!("{label} pending"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let r = batches::receipt::<D>(&e, t);
        check(
            r.outcome == Some(KinematicOutcome::Applied)
                && r.result.as_ref().unwrap().completed_fraction() == 1.,
            label,
        )?;
        record::<D>(&e, &s, label, &mut samples)?;
    }
    // Convex compound starts below a horizontal face. It can turn away, but a
    // full revolution must still detect later re-entry; no whole-pair exclusion.
    let mut s = scene::<D>(0.);
    turns::rotations::geometry::compound::<D>(
        &mut s,
        sweeps::PUSHER,
        vec![
            turns::rotations::box_part::<D>([1.9, 0.1, 0.1], [-1.05, -0.05, 0.]),
            turns::rotations::box_part::<D>([0.1, 0.1, 0.1], [-0.5, -2., 0.]),
        ],
    );
    turns::rotations::geometry::transform(&mut s, sweeps::WALL, [-1., 0.05, 0.], [3., 0.1, 1.]);
    let e = sweeps::builder::<D>()?.build(s.clone(), 6)?;
    for (label, angle, blocked) in [
        ("compound away", 0.2, false),
        ("compound inward", -0.2, true),
        ("compound later reentry", std::f32::consts::TAU, true),
    ] {
        let mut q = turns::rotations::request(e.world());
        q.initial_contact = InitialContact::AllowSeparation;
        q.a.angle = angle;
        q.max_samples = 65536;
        let observation = turns::rotations::query::<D>(e.world(), &q)?;
        check(observation.hit.is_some() == blocked, label)?;
        if label == "compound later reentry" {
            check(
                observation.hit.as_ref().unwrap().fraction > 0.,
                "later reentry is not initial hit",
            )?;
        }
        let restored = sweeps::builder::<D>()?.restore_checkpoint(s.clone(), e.checkpoint()?)?;
        check(
            observation == turns::rotations::query::<D>(restored.world(), &q)?,
            "restored contact query",
        )?;
        samples.push(json!({"label":label,"query":observation,"observation":{"checkpoint":e.checkpoint()?,"snapshot":e.snapshot()?}}));
    }
    let mut q = turn::<D>([0.; 3]);
    q.axis = [0., 0., 1.];
    q.angle = 0.2;
    let (mut moved, t) = sweeps::submit::<D>(&e, KinematicCommand::MoveAndRotate { request: q })?;
    record::<D>(&moved, &s, "compound turn pending", &mut samples)?;
    sweeps::advance::<D>(&mut moved, &s, 1)?;
    let r = kinematic_command_record::<D>(moved.world(), t).unwrap();
    check(
        r.outcome == Some(KinematicOutcome::Applied)
            && r.motion
                .as_ref()
                .unwrap()
                .rotation
                .as_ref()
                .unwrap()
                .completed_fraction()
                == 1.,
        &format!("executed compound separates: {}", json!(r)),
    )?;
    record::<D>(&moved, &s, "compound turn executed", &mut samples)?;
    // Low support-work budget must fail instead of publishing partial motion.
    let s = scene::<D>(0.);
    let e = sweeps::builder::<D>()?.build(s.clone(), 7)?;
    let mut q = turn::<D>([-0.1, 0., 0.]);
    q.max_samples = 1;
    let (mut e, t) = sweeps::submit::<D>(&e, KinematicCommand::MoveAndRotate { request: q })?;
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), t).unwrap().outcome
            == Some(KinematicOutcome::QueryFailed),
        "exhausted certificate",
    )?;
    check(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation
            == [0.; 3],
        "exhausted certificate no publication",
    )?;
    record::<D>(&e, &s, "exhausted contact budget", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
