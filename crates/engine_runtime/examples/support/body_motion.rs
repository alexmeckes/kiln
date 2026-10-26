//! Shared small body-settings fixture; no game or device runtime.
use engine_core::body_controls::{
    BodyCommand, BodyCommandOutcome, BodyMotion, body_command_record,
};
use engine_core::body_motion_settings::BodyMotionSettings;
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
pub const BODY: &str = "bd030000-0000-4000-8000-000000000001";
pub const TARGET: &str = "bd030000-0000-4000-8000-000000000002";
pub fn name<const D: u8>() -> &'static str {
    if D == 2 {
        engine_physics2d::BODY_MOTION_SETTINGS
    } else {
        engine_physics::BODY_MOTION_SETTINGS
    }
}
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
pub fn scene<const D: u8>(settings: BodyMotionSettings<D>) -> Scene {
    let body = if D == 2 {
        json!(engine_physics2d::RigidBody2d {
            gravity_scale: 0.,
            ..Default::default()
        })
    } else {
        json!(engine_physics::RigidBody {
            gravity_scale: 0.,
            restitution: 0.,
            ..Default::default()
        })
    };
    serde_json::from_value(json!({"schema_version":1,"id":"bd030000-0000-4000-8000-000000000000","label":"Body motion settings","entities":{BODY:{"label":"Body","components":{
 "engine.transform3d@1":Transform::default(),(if D==2 {engine_physics2d::RIGID_BODY2D}else{engine_physics::RIGID_BODY}):body,
 (if D==2 {engine_physics2d::COLLIDER2D}else{engine_physics::COLLIDER}):{"shape":"box","sensor":false},(name::<D>()):settings
 }}}})).unwrap()
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn motion<const D: u8>(e: &Engine) -> Result<BodyMotion, String> {
    if D == 2 {
        engine_physics2d::body_motion(e.world(), BODY)
    } else {
        engine_physics::body_motion(e.world(), BODY)
    }
}
fn queue<const D: u8>(
    e: &mut Engine,
    c: BodyCommand,
) -> Result<engine_core::body_controls::BodyCommandId, String> {
    let mut ticket = None;
    *e = e.edited_candidate(|w| {
        let pin = w.entity_lifetime(BODY).unwrap();
        ticket = Some(if D == 2 {
            engine_physics2d::queue_body_command(w, &pin, c)?
        } else {
            engine_physics::queue_body_command(w, &pin, c)?
        });
        Ok(())
    })?;
    Ok(ticket.unwrap())
}
fn observation(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
fn restore<const D: u8>(e: &Engine, source: &Scene) -> Result<Engine, String> {
    builder::<D>()?.restore_checkpoint(
        source.clone(),
        serde_json::from_value(serde_json::to_value(e.checkpoint()?).unwrap()).unwrap(),
    )
}
fn record<const D: u8>(
    e: &Engine,
    source: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let expected = observation(e)?;
    let restored = restore::<D>(e, source)?;
    check(
        observation(&restored)? == expected
            && observation(&restore::<D>(&restored, source)?)? == expected,
        "Static restore changed motion settings or solver history",
    )?;
    samples.push(json!({"label":label,"observation":expected}));
    Ok(())
}
fn step<const D: u8>(e: &mut Engine, source: &Scene) -> Result<(), String> {
    let mut r = restore::<D>(e, source)?;
    e.step(InputState::default())?;
    r.step(InputState::default())?;
    check(
        observation(e)? == observation(&r)?,
        "Saved motion-settings continuation differs",
    )
}
fn settings<const D: u8>(e: &mut Engine, s: BodyMotionSettings<D>) -> Result<(), String> {
    *e = e.edited_candidate(|w| w.insert(BODY, s))?;
    Ok(())
}
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.002
}
fn trial<const D: u8>() -> Result<Value, String> {
    let source = scene(BodyMotionSettings::<D> {
        linear_damping: 2.,
        angular_damping: 4.,
        can_sleep: false,
        ..Default::default()
    });
    let mut e = builder::<D>()?.build(source.clone(), 7)?;
    let mut samples = vec![];
    queue::<D>(
        &mut e,
        BodyCommand::SetVelocity {
            linear: [6., 0., 0.],
            angular: [0., 0., 3.],
        },
    )?;
    record::<D>(&e, &source, "damped velocity pending", &mut samples)?;
    step::<D>(&mut e, &source)?;
    let m = motion::<D>(&e)?;
    // Rapier applies rational damping per solver substep. Verify an independent
    // one-tick envelope as well as monotonic decay, rather than copying its update.
    check(
        m.linear[0] > 5.79 && m.linear[0] < 5.82 && m.angular[2] > 2.80 && m.angular[2] < 2.82,
        "Damping one-tick oracle",
    )?;
    for _ in 0..59 {
        step::<D>(&mut e, &source)?;
    }
    let m = motion::<D>(&e)?;
    check(
        m.linear[0] > 0.78 && m.linear[0] < 0.86 && m.angular[2] > 0.045 && m.angular[2] < 0.07,
        "Damping one-second oracle",
    )?;
    record::<D>(&e, &source, "linear and angular decay", &mut samples)?;
    e.set_player_paused(true)?;
    let frozen = motion::<D>(&e)?;
    for _ in 0..3 {
        step::<D>(&mut e, &source)?;
    }
    check(motion::<D>(&e)? == frozen, "Pause advanced damping")?;
    record::<D>(&e, &source, "paused damping", &mut samples)?;
    e.set_player_paused(false)?;
    let before = e.checkpoint()?;
    e = e.edited_candidate(|_| Ok(()))?;
    check(e.checkpoint()? == before, "No-op edit reset solver history")?;
    // Lock moving axes in place; unlocked axes and collider/body handles survive.
    settings::<D>(
        &mut e,
        BodyMotionSettings {
            lock_translation: [true, false, false],
            lock_rotation: [false, false, true],
            can_sleep: false,
            ..Default::default()
        },
    )?;
    check(
        motion::<D>(&e)?.linear == [0.; 3] && motion::<D>(&e)?.angular == [0.; 3],
        "Adding locks must discard locked-axis velocity",
    )?;
    record::<D>(&e, &source, "moving axes locked at zero time", &mut samples)?;
    queue::<D>(
        &mut e,
        BodyCommand::Impulse {
            impulse: [5., 2., 0.],
            point: None,
        },
    )?;
    queue::<D>(
        &mut e,
        BodyCommand::AngularImpulse {
            impulse: [0., 0., 1.],
        },
    )?;
    step::<D>(&mut e, &source)?;
    let m = motion::<D>(&e)?;
    check(
        m.linear[0] == 0. && near(m.linear[1], 2.) && m.angular == [0.; 3],
        "Locks must constrain impulses while leaving other axes free",
    )?;
    let bad = queue::<D>(
        &mut e,
        BodyCommand::SetVelocity {
            linear: [1., 0., 0.],
            angular: [0.; 3],
        },
    )?;
    step::<D>(&mut e, &source)?;
    check(
        body_command_record::<D>(e.world(), bad).unwrap().outcome
            == Some(BodyCommandOutcome::UnsupportedBody),
        "Locked velocity command must reject",
    )?;
    record::<D>(
        &e,
        &source,
        "locked impulses and rejected velocity",
        &mut samples,
    )?;
    // Clear settings restores defaults without recreating the body or reviving lost motion.
    e = e.edited_candidate(|w| {
        w.remove_component::<BodyMotionSettings<D>>(BODY)
            .map(|_| ())
    })?;
    queue::<D>(
        &mut e,
        BodyCommand::SetVelocity {
            linear: [0.; 3],
            angular: [0.; 3],
        },
    )?;
    step::<D>(&mut e, &source)?;
    e.advance(300, InputState::default())?;
    check(motion::<D>(&e)?.sleeping, "Default sleep policy failed")?;
    record::<D>(&e, &source, "component removed and sleeping", &mut samples)?;
    let asleep = e.checkpoint()?;
    e = e.edited_candidate(|_| Ok(()))?;
    check(e.checkpoint()? == asleep, "No-op edit woke sleeping body")?;
    settings::<D>(
        &mut e,
        BodyMotionSettings {
            can_sleep: false,
            ..Default::default()
        },
    )?;
    check(
        !motion::<D>(&e)?.sleeping,
        "Disabling sleep must wake immediately",
    )?;
    e.advance(300, InputState::default())?;
    check(!motion::<D>(&e)?.sleeping, "Never-sleep body slept")?;
    record::<D>(&e, &source, "never sleep after idle", &mut samples)?;
    e = e.edited_candidate(|w| w.set_entity_active(BODY, false))?;
    step::<D>(&mut e, &source)?;
    record::<D>(&e, &source, "inactive never-sleep body", &mut samples)?;
    e = e.edited_candidate(|w| w.set_entity_active(BODY, true))?;
    settings::<D>(&mut e, BodyMotionSettings::default())?;
    e.advance(300, InputState::default())?;
    check(motion::<D>(&e)?.sleeping, "Reenabling sleep failed")?;
    queue::<D>(
        &mut e,
        BodyCommand::Impulse {
            impulse: [1., 0., 0.],
            point: None,
        },
    )?;
    step::<D>(&mut e, &source)?;
    check(
        !motion::<D>(&e)?.sleeping && near(motion::<D>(&e)?.linear[0], 1.),
        "Impulse must wake restored sleep policy",
    )?;
    record::<D>(&e, &source, "sleep enabled and impulse wake", &mut samples)?;
    if D == 3 {
        settings::<D>(
            &mut e,
            BodyMotionSettings {
                lock_translation: [false, false, true],
                lock_rotation: [true, false, false],
                can_sleep: false,
                ..Default::default()
            },
        )?;
        queue::<D>(
            &mut e,
            BodyCommand::Impulse {
                impulse: [0., 2., 5.],
                point: None,
            },
        )?;
        queue::<D>(
            &mut e,
            BodyCommand::AngularImpulse {
                impulse: [1., 1., 0.],
            },
        )?;
        step::<D>(&mut e, &source)?;
        let m = motion::<D>(&e)?;
        check(
            m.linear[2] == 0. && m.angular[0].abs() < 1e-5 && m.angular[1] > 1.,
            &format!("3D orthogonal locks {m:?}"),
        )?;
        record::<D>(&e, &source, "3D orthogonal locks", &mut samples)?;
        let before = e.checkpoint()?;
        e = e.edited_candidate(|_| Ok(()))?;
        check(
            e.checkpoint()? == before,
            "No-op edit changed locked-axis roundoff history",
        )?;
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
fn ccd<const D: u8>(enabled: bool) -> Result<Value, String> {
    let mut source = scene(BodyMotionSettings::<D> {
        ccd_enabled: enabled,
        ..Default::default()
    });
    let body_key = if D == 2 {
        engine_physics2d::RIGID_BODY2D
    } else {
        engine_physics::RIGID_BODY
    };
    let mut target = source.entities[BODY].clone();
    target.components.remove(name::<D>());
    target.components.get_mut(body_key).unwrap()["kind"] = json!("kinematic");
    target.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            scale: [0.1, 4., if D == 2 { 1. } else { 4. }],
            ..Default::default()
        }),
    );
    source.entities.insert(TARGET.into(), target);
    source.entities.get_mut(BODY).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [-2., 0., 0.],
            scale: [0.1, 0.1, if D == 2 { 1. } else { 0.1 }],
            ..Default::default()
        }),
    );
    let mut e = builder::<D>()?.build(source.clone(), 11)?;
    queue::<D>(
        &mut e,
        BodyCommand::SetVelocity {
            linear: [240., 0., 0.],
            angular: [0.; 3],
        },
    )?;
    let mut samples = vec![];
    record::<D>(&e, &source, "fast crossing pending", &mut samples)?;
    step::<D>(&mut e, &source)?;
    let x = e.world().get::<Transform>(BODY).unwrap().translation[0];
    check(
        if enabled { x < 0.2 } else { x > 1. },
        &format!("CCD oracle D={D} enabled={enabled} x={x}"),
    )?;
    record::<D>(&e, &source, "fast crossing completed", &mut samples)?;
    Ok(json!({"dimension":D,"enabled":enabled,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(
        json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?],"ccd":[ccd::<2>(true)?,ccd::<2>(false)?,ccd::<3>(true)?,ccd::<3>(false)?]}),
    )
}
