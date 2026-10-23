//! Public engine fixture for queued rigid-body controls. No game or device code.
use engine_core::body_controls::*;
use engine_core::{Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
const LIGHT: &str = "bd010000-0000-4000-8000-000000000001";
const HEAVY: &str = "bd010000-0000-4000-8000-000000000002";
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
    for (id, x, mass) in [(LIGHT, 0., 1.), (HEAVY, 20., 2.)] {
        let body = if D == 2 {
            json!(engine_physics2d::RigidBody2d {
                mass,
                gravity_scale: 0.,
                ..Default::default()
            })
        } else {
            json!(engine_physics::RigidBody {
                mass,
                gravity_scale: 0.,
                restitution: 0.,
                ..Default::default()
            })
        };
        entities.insert(id.into(),json!({"label":id,"components":{
            "engine.transform3d@1":Transform {translation:[x,0.,0.],..Default::default()},
            (if D==2 {engine_physics2d::RIGID_BODY2D} else {engine_physics::RIGID_BODY}):body,
            (if D==2 {engine_physics2d::COLLIDER2D} else {engine_physics::COLLIDER}):{"shape":"box","sensor":false}
        }}));
    }
    serde_json::from_value(json!({"schema_version":1,"id":"bd010000-0000-4000-8000-000000000000","label":"Body control fixture","entities":entities})).unwrap()
}
fn check(ok: bool, text: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(text.into()) }
}
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.002
}
fn observe(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}
fn restore<const D: u8>(run: &Engine) -> Result<Engine, String> {
    builder::<D>()?.restore_checkpoint(
        scene::<D>(),
        serde_json::from_value(serde_json::to_value(run.checkpoint()?).unwrap()).unwrap(),
    )
}
fn record<const D: u8>(run: &Engine, label: &str, samples: &mut Vec<Value>) -> Result<(), String> {
    let expected = observe(run)?;
    let restored = restore::<D>(run)?;
    check(
        observe(&restored)? == expected && observe(&restore::<D>(&restored)?)? == expected,
        "Static JSON restore changed control state",
    )?;
    samples.push(json!({"label":label,"observation":expected}));
    Ok(())
}
fn step<const D: u8>(run: &mut Engine) -> Result<(), String> {
    let mut resumed = restore::<D>(run)?;
    run.step(InputState::default())?;
    resumed.step(InputState::default())?;
    check(
        observe(run)? == observe(&resumed)?,
        "Saved body-control continuation differs",
    )
}
fn enqueue<const D: u8>(
    w: &mut EngineWorld,
    id: &str,
    command: BodyCommand,
) -> Result<BodyCommandId, String> {
    let target = w.entity_lifetime(id).ok_or("Missing target")?;
    if D == 2 {
        engine_physics2d::queue_body_command(w, &target, command)
    } else {
        engine_physics::queue_body_command(w, &target, command)
    }
}
fn queue<const D: u8>(
    run: &mut Engine,
    id: &str,
    command: BodyCommand,
) -> Result<BodyCommandId, String> {
    let mut ticket = None;
    *run = run.edited_candidate(|w| {
        ticket = Some(enqueue::<D>(w, id, command)?);
        Ok(())
    })?;
    Ok(ticket.unwrap())
}
fn motion<const D: u8>(run: &Engine, id: &str) -> Result<BodyMotion, String> {
    if D == 2 {
        engine_physics2d::body_motion(run.world(), id)
    } else {
        engine_physics::body_motion(run.world(), id)
    }
}
fn zero() -> BodyCommand {
    BodyCommand::SetVelocity {
        linear: [0.; 3],
        angular: [0.; 3],
    }
}
fn impulse(x: f32) -> BodyCommand {
    BodyCommand::Impulse {
        impulse: [x, 0., 0.],
        point: None,
    }
}
fn outcome<const D: u8>(run: &Engine, id: BodyCommandId) -> Option<BodyCommandOutcome> {
    body_command_record::<D>(run.world(), id).unwrap().outcome
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut run = builder::<D>()?.build(scene::<D>(), 57)?;
    let mut samples = vec![];
    let first = queue::<D>(&mut run, LIGHT, impulse(2.))?;
    queue::<D>(&mut run, HEAVY, impulse(2.))?;
    check(
        motion::<D>(&run, LIGHT)?.linear == [0.; 3],
        "Queued impulse applied immediately",
    )?;
    record::<D>(&run, "center impulses pending", &mut samples)?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], 2.)
            && near(motion::<D>(&run, HEAVY)?.linear[0], 1.),
        "Impulse must respect actual mass",
    )?;
    check(
        motion::<D>(&run, LIGHT)?.angular == [0.; 3]
            && outcome::<D>(&run, first) == Some(BodyCommandOutcome::Applied),
        "Center impulse must not spin",
    )?;
    record::<D>(&run, "center impulses applied", &mut samples)?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], 2.),
        "One-shot impulse repeated",
    )?;
    queue::<D>(&mut run, LIGHT, zero())?;
    let p = run.world().get::<Transform>(LIGHT).unwrap().translation;
    queue::<D>(
        &mut run,
        LIGHT,
        BodyCommand::Impulse {
            impulse: [2., 0., 0.],
            point: Some([p[0], p[1] + 1., 0.]),
        },
    )?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], 2.)
            && near(motion::<D>(&run, LIGHT)?.angular[2], -12.),
        "Off-center impulse/inertia oracle",
    )?;
    record::<D>(&run, "off-center spin", &mut samples)?;
    queue::<D>(&mut run, LIGHT, zero())?;
    queue::<D>(
        &mut run,
        LIGHT,
        BodyCommand::AngularImpulse {
            impulse: [0., 0., 1.],
        },
    )?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.angular[2], 6.)
            && motion::<D>(&run, LIGHT)?.linear == [0.; 3],
        "Angular impulse oracle",
    )?;
    record::<D>(&run, "angular impulse", &mut samples)?;
    queue::<D>(&mut run, LIGHT, zero())?;
    queue::<D>(
        &mut run,
        LIGHT,
        BodyCommand::SetForces {
            force: [6., 0., 0.],
            torque: [0., 0., 1.],
        },
    )?;
    record::<D>(&run, "force replacement pending", &mut samples)?;
    for _ in 0..6 {
        step::<D>(&mut run)?;
    }
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], 0.6)
            && near(motion::<D>(&run, LIGHT)?.angular[2], 0.6),
        "Constant force must integrate once each tick without accumulating",
    )?;
    record::<D>(&run, "six force ticks", &mut samples)?;
    // Replacing with the same value must not double a persistent force.
    queue::<D>(
        &mut run,
        LIGHT,
        BodyCommand::SetForces {
            force: [6., 0., 0.],
            torque: [0., 0., 1.],
        },
    )?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], 0.7),
        "Force replacement accumulated",
    )?;
    run.set_player_paused(true)?;
    let pending = queue::<D>(&mut run, LIGHT, impulse(1.))?;
    let frozen = motion::<D>(&run, LIGHT)?;
    for _ in 0..3 {
        step::<D>(&mut run)?;
    }
    check(
        motion::<D>(&run, LIGHT)? == frozen && outcome::<D>(&run, pending).is_none(),
        "Paused commands/forces advanced",
    )?;
    record::<D>(&run, "paused with force and impulse", &mut samples)?;
    run.set_player_paused(false)?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], 1.8),
        "Resume double-applied or lost intent",
    )?;
    queue::<D>(&mut run, LIGHT, BodyCommand::ClearForces)?;
    step::<D>(&mut run)?;
    check(
        body_forces::<D>(run.world(), LIGHT).is_none(),
        "Clear retained binding",
    )?;
    let cleared = motion::<D>(&run, LIGHT)?;
    for _ in 0..4 {
        step::<D>(&mut run)?;
    }
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], cleared.linear[0])
            && near(motion::<D>(&run, LIGHT)?.angular[2], cleared.angular[2]),
        "Clear left backend force active",
    )?;
    record::<D>(&run, "cleared forces", &mut samples)?;
    let cancelled = queue::<D>(&mut run, LIGHT, impulse(4.))?;
    run = run.edited_candidate(|w| {
        check(
            cancel_body_command::<D>(w, cancelled)?,
            "First cancellation should succeed",
        )?;
        check(
            !cancel_body_command::<D>(w, cancelled)?,
            "Cancellation must be idempotent",
        )
    })?;
    step::<D>(&mut run)?;
    check(
        near(motion::<D>(&run, LIGHT)?.linear[0], cleared.linear[0]),
        "Cancelled command applied",
    )?;
    record::<D>(&run, "cancelled command", &mut samples)?;
    run = run.edited_candidate(|w| w.set_entity_active(LIGHT, false))?;
    let inactive = queue::<D>(&mut run, LIGHT, impulse(1.))?;
    step::<D>(&mut run)?;
    check(
        outcome::<D>(&run, inactive).is_none(),
        "Inactive target consumed command",
    )?;
    record::<D>(&run, "inactive pending command", &mut samples)?;
    run = run.edited_candidate(|w| w.set_entity_active(LIGHT, true))?;
    step::<D>(&mut run)?;
    check(
        outcome::<D>(&run, inactive) == Some(BodyCommandOutcome::Applied),
        "Reactivated target did not consume command",
    )?;
    queue::<D>(
        &mut run,
        LIGHT,
        BodyCommand::SetForces {
            force: [6., 0., 0.],
            torque: [0.; 3],
        },
    )?;
    step::<D>(&mut run)?;
    let old = queue::<D>(&mut run, LIGHT, impulse(3.))?;
    let old_pin = run.world().entity_lifetime(LIGHT).unwrap();
    run = run.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [LIGHT.into()].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    record::<D>(
        &run,
        "destroyed target retains pending history",
        &mut samples,
    )?;
    run = run.edited_candidate(|w| w.spawn(LIGHT, scene::<D>().entities[LIGHT].clone()))?;
    check(
        run.world().entity_lifetime(LIGHT).unwrap() != old_pin,
        "Replacement reused incarnation",
    )?;
    step::<D>(&mut run)?;
    check(
        outcome::<D>(&run, old) == Some(BodyCommandOutcome::TargetExpired)
            && motion::<D>(&run, LIGHT)?.linear == [0.; 3]
            && body_forces::<D>(run.world(), LIGHT).is_none(),
        "Old intent affected replacement body",
    )?;
    record::<D>(&run, "replacement expires old intent", &mut samples)?;
    run = run.edited_candidate(|w| acknowledge_body_command::<D>(w, old))?;
    check(
        body_command_record::<D>(run.world(), old).is_none(),
        "Acknowledgement retained receipt",
    )?;
    record::<D>(&run, "expired receipt acknowledged", &mut samples)?;
    let huge = queue::<D>(&mut run, LIGHT, impulse(100000.))?;
    step::<D>(&mut run)?;
    check(
        outcome::<D>(&run, huge) == Some(BodyCommandOutcome::VelocityOutOfRange)
            && motion::<D>(&run, LIGHT)?.linear == [0.; 3],
        "Excessive impulse partially changed body",
    )?;
    record::<D>(&run, "unsafe velocity rejected", &mut samples)?;
    if D == 3 {
        queue::<D>(
            &mut run,
            LIGHT,
            BodyCommand::Impulse {
                impulse: [0., 0., 2.],
                point: Some([0., 1., 0.]),
            },
        )?;
        step::<D>(&mut run)?;
        let m = motion::<D>(&run, LIGHT)?;
        check(
            near(m.linear[2], 2.)
                && near(m.angular[0], 12.)
                && near(m.angular[1], 0.)
                && near(m.angular[2], 0.),
            "3D Z impulse must create X spin around the real center",
        )?;
        record::<D>(&run, "3D orthogonal impulse", &mut samples)?;
        queue::<D>(&mut run, LIGHT, zero())?;
        queue::<D>(
            &mut run,
            LIGHT,
            BodyCommand::SetForces {
                force: [0., 0., 6.],
                torque: [1., 0., 0.],
            },
        )?;
        for _ in 0..6 {
            step::<D>(&mut run)?;
        }
        let m = motion::<D>(&run, LIGHT)?;
        check(
            near(m.linear[2], 0.6) && near(m.angular[0], 0.6),
            "3D orthogonal force/torque oracle",
        )?;
        record::<D>(&run, "3D orthogonal forces", &mut samples)?;
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
fn sleeping<const D: u8>() -> Result<Value, String> {
    let mut run = builder::<D>()?.build(scene::<D>(), 59)?;
    run.advance(600, InputState::default())?;
    check(
        motion::<D>(&run, LIGHT)?.sleeping,
        "Fixture failed to sleep",
    )?;
    let mut samples = vec![];
    let wake = queue::<D>(&mut run, LIGHT, BodyCommand::Wake)?;
    record::<D>(&run, "sleeping wake pending", &mut samples)?;
    step::<D>(&mut run)?;
    check(
        !motion::<D>(&run, LIGHT)?.sleeping
            && outcome::<D>(&run, wake) == Some(BodyCommandOutcome::Applied),
        "Explicit wake failed",
    )?;
    record::<D>(&run, "explicitly awake", &mut samples)?;
    run.advance(600, InputState::default())?;
    check(
        motion::<D>(&run, LIGHT)?.sleeping,
        "Body failed to sleep again",
    )?;
    queue::<D>(&mut run, LIGHT, impulse(1.))?;
    step::<D>(&mut run)?;
    check(
        !motion::<D>(&run, LIGHT)?.sleeping && near(motion::<D>(&run, LIGHT)?.linear[0], 1.),
        "Impulse did not wake sleeping body",
    )?;
    record::<D>(&run, "impulse wakes body", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(
        json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?],"sleeping":[sleeping::<2>()?,sleeping::<3>()?],"assertions":["mass and centered/off-center/angular impulse oracles","3D orthogonal force and torque","persistent force and torque integrate once per tick","force replacement and clear","pause and activation","cancellation and receipt acknowledgement","incarnation-safe destruction and replacement","bounded velocity rejection","sleeping-body wake","static JSON saves and exact continued solver state"]}),
    )
}
