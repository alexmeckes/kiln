//! Existing body-query fixture with a marked box and capsule rider.
#[path = "rotation_move.rs"]
pub mod turns;
use engine_core::{
    Engine, EngineWorld, Transform, kinematic_commands::*, rotation_move::RotationMove,
};
use engine_model::Scene;
use serde_json::{Value, json};
pub use turns::{check, record, sweeps};
pub const ACTOR: &str = "bc030000-0000-4000-8000-000000000003";
pub fn scene<const D: u8>(case: &str) -> Scene {
    let mut s = sweeps::scene::<D>();
    turns::rotations::geometry::transform(
        &mut s,
        sweeps::PUSHER,
        [0.; 3],
        [2., 0.2, if D == 2 { 1. } else { 2. }],
    );
    turns::rotations::geometry::transform(&mut s, sweeps::WALL, [10., 10., 0.], [0.1; 3]);
    let rotating = case == "rotate" || case == "rotate blocked";
    let p = s.entities.get_mut(sweeps::PUSHER).unwrap();
    if D == 2 {
        p.components
            .get_mut(engine_physics2d::RIGID_BODY2D)
            .unwrap()["lock_rotation"] = json!(!rotating);
        p.components.insert(
            engine_physics2d::CHARACTER_PLATFORM2D.into(),
            json!({"rotating":rotating}),
        );
    } else {
        p.components.insert(
            engine_physics::CHARACTER_PLATFORM.into(),
            json!({"rotating":rotating}),
        );
    }
    let fast = case == "crossing" || case == "clipped crossing";
    let mut transform = Transform {
        translation: [
            if rotating { 1.2 } else { 0. },
            if fast { 1. } else { 1.02 },
            0.,
        ],
        scale: if fast {
            [0.02, 0.06, if D == 2 { 1. } else { 0.02 }]
        } else {
            [0.5, 1.8, if D == 2 { 1. } else { 0.5 }]
        },
        ..Default::default()
    };
    if D == 2 {
        transform.scale[2] = 1.;
    }
    let mut actor = s.entities[sweeps::PUSHER].clone();
    actor.components.remove(if D == 2 {
        engine_physics2d::CHARACTER_PLATFORM2D
    } else {
        engine_physics::CHARACTER_PLATFORM
    });
    actor
        .components
        .insert("engine.transform3d@1".into(), json!(transform));
    if D == 2 {
        actor
            .components
            .get_mut(engine_physics2d::RIGID_BODY2D)
            .unwrap()["lock_rotation"] = json!(true);
        actor.components.insert(
            engine_physics2d::COLLIDER2D.into(),
            json!({"shape":"capsule","sensor":false}),
        );
        actor.components.insert(
            engine_physics2d::CHARACTER_CONTROLLER2D.into(),
            json!(engine_physics2d::CharacterController2d {
                skin_width: if fast { 0.001 } else { 0.02 },
                step_height: 0.,
                ground_snap: 0.,
                ..Default::default()
            }),
        );
        actor.components.insert(
            engine_physics2d::CHARACTER_MOTOR2D.into(),
            json!(engine_physics2d::CharacterMotor2d::default()),
        );
    } else {
        actor.components.insert(
            engine_physics::COLLIDER.into(),
            json!({"shape":"capsule","sensor":false}),
        );
        actor.components.insert(
            engine_physics::CHARACTER_CONTROLLER.into(),
            json!(engine_physics::CharacterController {
                skin_width: if fast { 0.001 } else { 0.02 },
                step_height: 0.,
                ground_snap: 0.,
                ..Default::default()
            }),
        );
        actor.components.insert(
            engine_physics::CHARACTER_MOTOR.into(),
            json!(engine_physics::CharacterMotor::default()),
        );
    }
    s.entities.insert(ACTOR.into(), actor);
    match case {
        "ceiling" => turns::rotations::geometry::transform(
            &mut s,
            sweeps::WALL,
            [0., 2.05, 0.],
            [4., 0.1, if D == 2 { 1. } else { 4. }],
        ),
        "wall" => turns::rotations::geometry::transform(
            &mut s,
            sweeps::WALL,
            [1.16, 0., 0.],
            [0.2, 2., if D == 2 { 1. } else { 2. }],
        ),
        "rotate" | "rotate blocked" => {
            turns::rotations::geometry::transform(&mut s, sweeps::PUSHER, [0.; 3], [4., 0.2, 1.]);
            if case == "rotate blocked" {
                turns::rotations::geometry::transform(
                    &mut s,
                    sweeps::WALL,
                    if D == 2 {
                        [1.95, 0.17, 0.]
                    } else {
                        [2.053, 0., 0.]
                    },
                    if D == 2 {
                        [0.1, 0.1, 1.]
                    } else {
                        [0.1, 1., 4.]
                    },
                );
            }
        }
        "crossing" | "clipped crossing" => {
            turns::rotations::geometry::transform(
                &mut s,
                sweeps::PUSHER,
                [-0.06, 1., 0.],
                [0.01, 0.2, if D == 2 { 1. } else { 0.1 }],
            );
            if case == "clipped crossing" {
                turns::rotations::geometry::transform(
                    &mut s,
                    sweeps::WALL,
                    [-0.04, 1., 0.],
                    [0.01, 0.2, if D == 2 { 1. } else { 0.1 }],
                );
            }
        }
        _ => {}
    }
    s
}
pub fn request<const D: u8>(case: &str) -> RotationMove {
    RotationMove {
        displacement: match case {
            "wall" => [0.1, 0., 0.],
            "crossing" | "clipped crossing" => [0.14, 0., 0.],
            "rotate" | "rotate blocked" => [0.; 3],
            _ => [0., 0.1, 0.],
        },
        pivot: [0.; 3],
        axis: if D == 2 { [0., 0., 1.] } else { [0., 1., 0.] },
        angle: if case.starts_with("rotate") {
            if D == 2 { 0.05 } else { 0.01 }
        } else {
            0.
        },
        max_pair_tests: 65536,
        max_samples: 65536,
    }
}
pub fn queue<const D: u8>(
    w: &mut EngineWorld,
    q: RotationMove,
) -> Result<KinematicCommandId, String> {
    let pin = w.entity_lifetime(sweeps::PUSHER).unwrap();
    if D == 2 {
        engine_physics2d::queue_platform_move(w, &pin, q)
    } else {
        engine_physics::queue_platform_move(w, &pin, q)
    }
}
pub fn submit<const D: u8>(
    e: &Engine,
    q: RotationMove,
) -> Result<(Engine, KinematicCommandId), String> {
    let mut t = None;
    let e = e.edited_candidate(|w| {
        t = Some(queue::<D>(w, q)?);
        Ok(())
    })?;
    Ok((e, t.unwrap()))
}
pub fn motor<const D: u8>(e: &Engine) -> Value {
    if D == 2 {
        json!(
            e.world()
                .get::<engine_physics2d::CharacterMotor2d>(ACTOR)
                .unwrap()
        )
    } else {
        json!(
            e.world()
                .get::<engine_physics::CharacterMotor>(ACTOR)
                .unwrap()
        )
    }
}
/// The wall that clips an ordinary move is outside the chosen groups, then ignored.
fn unobstructed<const D: u8>(samples: &mut Vec<Value>) -> Result<(), String> {
    for obstacles in [
        PlatformObstacles::Groups { memberships: 2 },
        PlatformObstacles::Ignore,
    ] {
        let mut s = scene::<D>("wall");
        // The wall belongs to group 1 only.
        let wall = &mut s.entities.get_mut(sweeps::WALL).unwrap().components;
        if D == 2 {
            let collider = wall.get_mut(engine_physics2d::COLLIDER2D).unwrap();
            collider["memberships"] = json!(1);
            collider["filter"] = json!(u32::MAX);
        } else {
            wall.insert(
                engine_physics::COLLISION_GROUPS.into(),
                json!({"memberships":1,"filter":u32::MAX}),
            );
        }
        let e = sweeps::builder::<D>()?.build(s.clone(), 29)?;
        let mut t = None;
        let mut e = e.edited_candidate(|w| {
            let pin = w.entity_lifetime(sweeps::PUSHER).unwrap();
            let q = request::<D>("wall");
            t = Some(if D == 2 {
                engine_physics2d::queue_platform_move_with(w, &pin, q, obstacles)?
            } else {
                engine_physics::queue_platform_move_with(w, &pin, q, obstacles)?
            });
            Ok(())
        })?;
        record::<D>(&e, &s, &format!("{obstacles:?}: pending"), samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let r = kinematic_command_record::<D>(e.world(), t.unwrap()).unwrap();
        let path = r.motion.as_ref().and_then(|m| m.rotation.as_ref());
        check(
            path.is_some_and(|p| p.hit.is_none() && p.completed_fraction() == 1.),
            &format!("D{D} {obstacles:?}: {:?}", r.outcome),
        )?;
        record::<D>(&e, &s, &format!("{obstacles:?}: completed"), samples)?;
    }
    Ok(())
}
const NEIGHBOUR: &str = "bc030000-0000-4000-8000-000000000004";
fn tilting_scene() -> engine_model::Scene {
    let mut s = scene::<3>("lift");
    turns::rotations::geometry::transform(&mut s, sweeps::PUSHER, [0.; 3], [1.; 3]);
    let part = |center: [f32; 3], size: [f32; 3]| json!({"translation":center,"rotation":[0,0,0,1],"shape":{"kind":"box","size":size}});
    let deck = &mut s.entities.get_mut(sweeps::PUSHER).unwrap().components;
    deck.insert(
        engine_physics::COLLIDER.into(),
        json!({"shape":"compound","sensor":false}),
    );
    deck.insert(
        engine_physics::COMPOUND_COLLIDER.into(),
        json!({"parts":[
            part([0.; 3], [4., 0.2, 4.]),
            part([1.9, 0.5, 0.], [0.2, 0.8, 4.]),
        ]}),
    );
    deck.insert(
        engine_physics::CHARACTER_PLATFORM.into(),
        json!({"rotating":true,"tilting":true}),
    );
    let mut neighbour = s.entities[ACTOR].clone();
    neighbour.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0.55, 1.02, 0.],
            scale: [0.5, 1.8, 0.5],
            ..Default::default()
        }),
    );
    s.entities.insert(NEIGHBOUR.into(), neighbour);
    s
}
/// A compound deck with an offset center of mass turning about a slanted axis,
/// carrying two close riders. Every tick is a complete saved boundary.
fn tilting(samples: &mut Vec<Value>) -> Result<(), String> {
    let s = tilting_scene();
    let mut e = sweeps::builder::<3>()?.build(s.clone(), 23)?;
    sweeps::advance::<3>(&mut e, &s, 1)?;
    for i in 0..8 {
        let (next, t) = submit::<3>(
            &e,
            RotationMove {
                displacement: [0.05, 0.01, 0.02],
                pivot: [0.; 3],
                axis: [0.6, 0., 0.8],
                angle: if i < 5 { 0.012 } else { -0.012 },
                max_pair_tests: 65536,
                max_samples: 65536,
            },
        )?;
        e = next;
        record::<3>(&e, &s, &format!("tilt {i}: pending"), samples)?;
        sweeps::advance::<3>(&mut e, &s, 1)?;
        let r = kinematic_command_record::<3>(e.world(), t).unwrap();
        check(
            r.outcome == Some(KinematicOutcome::Applied),
            &format!("tilt {i}: {:?}", r.outcome),
        )?;
        for id in [ACTOR, NEIGHBOUR] {
            let m = e.world().get::<engine_physics::CharacterMotor>(id).unwrap();
            check(
                m.support.as_deref() == Some(sweeps::PUSHER) && !m.carry_blocked,
                &format!("tilt {i}: rider {id} lost the deck: {m:?}"),
            )?;
        }
        record::<3>(&e, &s, &format!("tilt {i}: completed"), samples)?;
    }
    Ok(())
}
/// One rider jumps and lands with deck momentum while its neighbour turns with it.
fn riding(samples: &mut Vec<Value>) -> Result<(), String> {
    use engine_physics::{CHARACTER_RIDE, CharacterMotor, CharacterRide};
    let mut s = tilting_scene();
    for id in [ACTOR, NEIGHBOUR] {
        s.entities
            .get_mut(id)
            .unwrap()
            .components
            .insert(CHARACTER_RIDE.into(), json!(CharacterRide::default()));
    }
    let mut e = sweeps::builder::<3>()?.build(s.clone(), 31)?;
    sweeps::advance::<3>(&mut e, &s, 1)?;
    let mut airborne = 0;
    for i in 0..60 {
        let (next, _) = submit::<3>(
            &e,
            RotationMove {
                displacement: [0.05, 0.002, 0.02],
                pivot: [0.; 3],
                axis: [0., 1., 0.],
                angle: 0.004,
                max_pair_tests: 65536,
                max_samples: 65536,
            },
        )?;
        e = next;
        if i == 2 {
            e = e.edited_candidate(|w| {
                w.get_mut::<CharacterMotor>(ACTOR).unwrap().jump = true;
                Ok(())
            })?;
        }
        sweeps::advance::<3>(&mut e, &s, 1)?;
        let motor = e.world().get::<CharacterMotor>(ACTOR).unwrap();
        airborne += u32::from(!motor.grounded);
        for id in [ACTOR, NEIGHBOUR] {
            check(
                e.world()
                    .get::<CharacterRide>(id)
                    .unwrap()
                    .attachment
                    .is_some(),
                &format!("ride {i}: {id} lost its attachment"),
            )?;
        }
        if i % 10 == 2 {
            record::<3>(&e, &s, &format!("ride {i}"), samples)?;
        }
    }
    let motor = e.world().get::<CharacterMotor>(ACTOR).unwrap();
    check(
        motor.grounded && (30..50).contains(&airborne),
        &format!("ride: airborne {airborne}, {motor:?}"),
    )
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for case in [
        "lift",
        "ceiling",
        "wall",
        "rotate",
        "rotate blocked",
        "crossing",
        "clipped crossing",
    ] {
        let s = scene::<D>(case);
        let e = sweeps::builder::<D>()?.build(s.clone(), 13)?;
        let (mut e, t) = submit::<D>(&e, request::<D>(case))?;
        record::<D>(&e, &s, &format!("{case}: pending"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let r = kinematic_command_record::<D>(e.world(), t).unwrap();
        check(
            r.outcome == Some(KinematicOutcome::Applied),
            &format!("D{D} {case}: {:?}", r.outcome),
        )?;
        let path = r.motion.as_ref().unwrap().rotation.as_ref().unwrap();
        let m = motor::<D>(&e);
        let blocked = matches!(case, "wall" | "rotate blocked" | "clipped crossing");
        check(
            path.hit.is_some() == blocked,
            &format!("D{D} {case}: wrong platform hit {:?}", path.hit),
        )?;
        match case {
            "lift" => check(
                (m["applied_carry"][1].as_f64().unwrap() - 0.1).abs() < 0.001,
                &format!("D{D} lift carry: {m}"),
            )?,
            "ceiling" => check(
                m["carry_blocked"] == true && m["blocked_platform"] == sweeps::PUSHER,
                "Ceiling failed to constrain rider",
            )?,
            "wall" => check(
                (m["requested_carry"][0].as_f64().unwrap() - path.end().translation[0] as f64)
                    .abs()
                    < 0.0001
                    && path.completed_fraction() < 0.9,
                "Rider used unclipped platform intent",
            )?,
            "rotate" | "rotate blocked" => {
                let p = e.world().get::<Transform>(ACTOR).unwrap().translation;
                let expected =
                    glam::Quat::from_array(path.end().rotation) * glam::Vec3::new(1.2, 1.02, 0.);
                let axis = if D == 2 { 1 } else { 2 };
                check(
                    m["requested_carry"][axis].as_f64().unwrap().abs() > 0.0001,
                    &format!("D{D} rotation did not carry: {m}"),
                )?;
                check(
                    (p[axis] - expected[axis]).abs() < 0.03,
                    &format!("D{D} rider mismatch {p:?} {expected:?}"),
                )?;
            }
            "crossing" => check(
                m["pushed_by"] == sweeps::PUSHER
                    && e.world().get::<Transform>(ACTOR).unwrap().translation[0] > 0.08,
                &format!("D{D} missed crossing {m}"),
            )?,
            "clipped crossing" => check(
                m["pushed_by"].is_null()
                    && e.world().get::<Transform>(ACTOR).unwrap().translation[0].abs() < 0.001,
                "Unexecuted crossing pushed character",
            )?,
            _ => {}
        }
        record::<D>(&e, &s, &format!("{case}: completed"), &mut samples)?;
        let platform = e.world().get::<Transform>(sweeps::PUSHER).unwrap().clone();
        sweeps::advance::<D>(&mut e, &s, 2)?;
        check(
            *e.world().get::<Transform>(sweeps::PUSHER).unwrap() == platform,
            "Platform did not hold",
        )?;
        record::<D>(&e, &s, &format!("{case}: held"), &mut samples)?;
    }
    // A moving lift is driven by successive bounded requests. Saves retain the
    // pending boundary and rider support midway through this multi-tick motion.
    let s = scene::<D>("lift");
    let mut e = sweeps::builder::<D>()?.build(s.clone(), 19)?;
    for i in 0..6 {
        let (next, t) = submit::<D>(&e, request::<D>("lift"))?;
        e = next;
        if i == 3 {
            e.set_player_paused(true)?;
            sweeps::advance::<D>(&mut e, &s, 2)?;
            check(
                kinematic_command_record::<D>(e.world(), t)
                    .unwrap()
                    .outcome
                    .is_none(),
                "Paused lift executed",
            )?;
            record::<D>(&e, &s, "mid-lift paused pending", &mut samples)?;
            e.set_player_paused(false)?;
        }
        sweeps::advance::<D>(&mut e, &s, 1)?;
        record::<D>(&e, &s, &format!("lift tick {i}"), &mut samples)?;
    }
    let (mut e, t) = submit::<D>(&e, request::<D>("lift"))?;
    e = e.edited_candidate(|w| {
        cancel_kinematic_command::<D>(w, t)?;
        Ok(())
    })?;
    let before = e.world().get::<Transform>(sweeps::PUSHER).unwrap().clone();
    sweeps::advance::<D>(&mut e, &s, 1)?;
    check(
        *e.world().get::<Transform>(sweeps::PUSHER).unwrap() == before,
        "Cancelled platform moved",
    )?;
    record::<D>(&e, &s, "cancelled lift", &mut samples)?;
    unobstructed::<D>(&mut samples)?;
    if D == 3 {
        tilting(&mut samples)?;
        riding(&mut samples)?;
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
