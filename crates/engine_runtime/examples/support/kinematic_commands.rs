//! Small dimensional kinematic pusher and crate; no game or device dependency.
#![allow(dead_code)]
use engine_core::kinematic_commands::*;
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
pub const PUSHER: &str = "bc030000-0000-4000-8000-000000000001";
pub const CRATE: &str = "bc030000-0000-4000-8000-000000000002";
pub fn builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("fixture.pause")?;
    b.add_plugin(engine_core::activation::ActivationPlugin)?;
    if D == 2 {
        b.add_plugin(engine_physics2d::Physics2dPlugin)?;
    } else {
        b.add_plugin(engine_physics::PhysicsPlugin)?;
    }
    Ok(b)
}
pub fn scene<const D: u8>() -> Scene {
    let mut entities = serde_json::Map::new();
    for (id, kind, x) in [(PUSHER, "kinematic", 0.), (CRATE, "dynamic", 1.0)] {
        let body = if D == 2 {
            json!(engine_physics2d::RigidBody2d {
                kind: if kind == "kinematic" {
                    engine_physics2d::BodyKind2d::Kinematic
                } else {
                    engine_physics2d::BodyKind2d::Dynamic
                },
                gravity_scale: 0.,
                ..Default::default()
            })
        } else {
            json!(engine_physics::RigidBody {
                kind: kind.into(),
                gravity_scale: 0.,
                restitution: 0.,
                ..Default::default()
            })
        };
        entities.insert(id.into(),json!({"label":id,"components":{
            "engine.transform3d@1":Transform{translation:[x,0.,0.],..Default::default()},
            (if D==2 {engine_physics2d::RIGID_BODY2D} else {engine_physics::RIGID_BODY}):body,
            (if D==2 {engine_physics2d::COLLIDER2D} else {engine_physics::COLLIDER}):{"shape":"box","sensor":false}
        }}));
    }
    serde_json::from_value(json!({"schema_version":1,"id":"bc030000-0000-4000-8000-000000000000","label":"Kinematic fixture","entities":entities})).unwrap()
}
pub fn command(x: f32, teleport: bool) -> KinematicCommand {
    let pose = KinematicPose {
        translation: [x, 0., 0.],
        rotation: [0., 0., 0., 1.],
    };
    if teleport {
        KinematicCommand::Teleport { pose }
    } else {
        KinematicCommand::MoveTo { pose }
    }
}
pub fn queue<const D: u8>(
    w: &mut EngineWorld,
    c: KinematicCommand,
) -> Result<KinematicCommandId, String> {
    let pin = w.entity_lifetime(PUSHER).unwrap();
    if D == 2 {
        engine_physics2d::queue_kinematic_command(w, &pin, c)
    } else {
        engine_physics::queue_kinematic_command(w, &pin, c)
    }
}
pub fn submit<const D: u8>(
    e: &Engine,
    c: KinematicCommand,
) -> Result<(Engine, KinematicCommandId), String> {
    let mut ticket = None;
    let e = e.edited_candidate(|w| {
        ticket = Some(queue::<D>(w, c)?);
        Ok(())
    })?;
    Ok((e, ticket.unwrap()))
}
fn check(ok: bool, msg: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(msg.into()) }
}
fn observation(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
fn restored<const D: u8>(e: &Engine, s: &Scene) -> Result<Engine, String> {
    builder::<D>()?.restore_checkpoint(
        s.clone(),
        serde_json::from_value(serde_json::to_value(e.checkpoint()?).unwrap()).unwrap(),
    )
}
fn record<const D: u8>(
    e: &Engine,
    s: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let o = observation(e)?;
    check(
        o == observation(&restored::<D>(e, s)?)?,
        "Static kinematic restoration changed state",
    )?;
    samples.push(json!({"label":label,"observation":o}));
    Ok(())
}
pub fn advance<const D: u8>(e: &mut Engine, s: &Scene, ticks: usize) -> Result<(), String> {
    let mut r = restored::<D>(e, s)?;
    for _ in 0..ticks {
        e.step(InputState::default())?;
        r.step(InputState::default())?;
    }
    check(
        observation(e)? == observation(&r)?,
        "Kinematic save continuation differs",
    )
}
fn outcome<const D: u8>(e: &Engine, id: KinematicCommandId) -> Option<KinematicOutcome> {
    kinematic_command_record::<D>(e.world(), id)
        .unwrap()
        .outcome
}
fn x(e: &Engine, id: &str) -> f32 {
    e.world().get::<Transform>(id).unwrap().translation[0]
}
fn trial<const D: u8>() -> Result<Value, String> {
    let source = scene::<D>();
    let mut samples = vec![];
    let e = builder::<D>()?.build(source.clone(), 7)?;
    record::<D>(&e, &source, "initial", &mut samples)?;
    let (mut e, ticket) = submit::<D>(&e, command(0.2, false))?;
    record::<D>(&e, &source, "pending move", &mut samples)?;
    advance::<D>(&mut e, &source, 1)?;
    let receipt = kinematic_command_record::<D>(e.world(), ticket).unwrap();
    check(
        receipt.outcome == Some(KinematicOutcome::Applied)
            && (x(&e, PUSHER) - 0.2).abs() < 1e-5
            && receipt.motion.as_ref().unwrap().linear[0] > 1.,
        "Kinematic target failed",
    )?;
    check(
        x(&e, CRATE) > 1.0,
        "Kinematic target did not push dynamic crate",
    )?;
    record::<D>(&e, &source, "pushed crate", &mut samples)?;
    let endpoint = e.world().get::<Transform>(PUSHER).unwrap().clone();
    advance::<D>(&mut e, &source, 3)?;
    check(
        e.world().get::<Transform>(PUSHER) == Some(&endpoint),
        "One-shot target drifted",
    )?;
    record::<D>(&e, &source, "held endpoint", &mut samples)?;
    let fresh = builder::<D>()?.build(source.clone(), 7)?;
    let (mut tele, tid) = submit::<D>(&fresh, command(3., true))?;
    advance::<D>(&mut tele, &source, 1)?;
    check(
        x(&tele, PUSHER) == 3.
            && x(&tele, CRATE) == 1.0
            && kinematic_command_record::<D>(tele.world(), tid)
                .unwrap()
                .motion
                .as_ref()
                .unwrap()
                .linear
                == [0.; 3],
        "Teleport generated travel or push",
    )?;
    record::<D>(&tele, &source, "teleport over crate", &mut samples)?;
    let (mut e, pending) = submit::<D>(&e, command(-0.2, false))?;
    e.set_player_paused(true)?;
    advance::<D>(&mut e, &source, 2)?;
    check(outcome::<D>(&e, pending).is_none(), "Pause consumed target")?;
    record::<D>(&e, &source, "paused pending", &mut samples)?;
    e.set_player_paused(false)?;
    e = e.edited_candidate(|w| w.set_entity_active(PUSHER, false))?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        outcome::<D>(&e, pending).is_none(),
        "Inactive target consumed command",
    )?;
    record::<D>(&e, &source, "inactive pending", &mut samples)?;
    e = e.edited_candidate(|w| w.set_entity_active(PUSHER, true))?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        outcome::<D>(&e, pending) == Some(KinematicOutcome::Applied),
        "Reactivated target did not move",
    )?;
    record::<D>(&e, &source, "resumed target", &mut samples)?;
    let (mut e, cancelled) = submit::<D>(&e, command(2., false))?;
    e = e.edited_candidate(|w| {
        check(
            cancel_kinematic_command::<D>(w, cancelled)?,
            "Cancel failed",
        )?;
        Ok(())
    })?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        outcome::<D>(&e, cancelled) == Some(KinematicOutcome::Cancelled),
        "Cancellation lost",
    )?;
    record::<D>(&e, &source, "cancelled", &mut samples)?;
    let (e, old) = submit::<D>(&e, command(1., false))?;
    let (mut e, new) = submit::<D>(&e, command(-1., false))?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        outcome::<D>(&e, old) == Some(KinematicOutcome::Superseded)
            && outcome::<D>(&e, new) == Some(KinematicOutcome::Applied),
        "Last valid target did not supersede",
    )?;
    record::<D>(&e, &source, "superseded", &mut samples)?;
    let (mut e, bounded) = submit::<D>(&e, command(1000., false))?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        outcome::<D>(&e, bounded) == Some(KinematicOutcome::VelocityOutOfRange)
            && (x(&e, PUSHER) + 1.).abs() < 1e-5,
        "Bound rejection moved target",
    )?;
    record::<D>(&e, &source, "velocity rejection", &mut samples)?;
    let pose = KinematicPose {
        translation: [-1., 0., 0.],
        rotation: if D == 2 {
            [0., 0., 0.38268343, 0.9238795]
        } else {
            [0.5; 4]
        },
    };
    let (mut e, rotation) = submit::<D>(&e, KinematicCommand::MoveTo { pose })?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), rotation)
            .unwrap()
            .motion
            .as_ref()
            .unwrap()
            .angular[2]
            > 1.,
        "Rotation target lost angular velocity",
    )?;
    record::<D>(&e, &source, "rotation", &mut samples)?;
    let (mut e, expired) = submit::<D>(&e, command(0., false))?;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(engine_core::EntityBatch {
            despawn: [PUSHER.into()].into(),
            ..Default::default()
        })?;
        w.spawn(PUSHER, source.entities[PUSHER].clone())
    })?;
    record::<D>(&e, &source, "replacement pending", &mut samples)?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        outcome::<D>(&e, expired) == Some(KinematicOutcome::TargetExpired) && x(&e, PUSHER) == 0.,
        "Replacement inherited old target",
    )?;
    record::<D>(&e, &source, "expired target", &mut samples)?;
    e = e.edited_candidate(|w| acknowledge_kinematic_command::<D>(w, expired))?;
    record::<D>(&e, &source, "acknowledged", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
