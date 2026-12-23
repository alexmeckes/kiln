//! Small 2D/3D mass-distribution fixture using the existing two-body setup.
#![allow(dead_code)]
use engine_core::body_controls::*;
use engine_core::body_mass_properties::*;
use engine_core::{Engine, EngineBuilder, EntityBatch, InputState, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
pub const LIGHT: &str = "bd010000-0000-4000-8000-000000000001";
pub const HEAVY: &str = "bd010000-0000-4000-8000-000000000002";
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
pub fn name<const D: u8>() -> &'static str {
    if D == 2 {
        engine_physics2d::BODY_MASS_PROPERTIES
    } else {
        engine_physics::BODY_MASS_PROPERTIES
    }
}
pub fn custom<const D: u8>(center: [f32; 3], inertia: f32) -> BodyMassProperties<D> {
    BodyMassProperties {
        center_of_mass: Some(center),
        inertia: Some(BodyInertia {
            principal: if D == 2 {
                [0., 0., inertia]
            } else {
                [inertia; 3]
            },
            rotation: [0., 0., 0., 1.],
        }),
    }
}
fn sample<const D: u8>(e: &Engine, id: &str) -> Result<BodyMassPropertiesSample, String> {
    if D == 2 {
        engine_physics2d::body_mass_properties(e.world(), id)
    } else {
        engine_physics::body_mass_properties(e.world(), id)
    }
}
fn motion<const D: u8>(e: &Engine, id: &str) -> Result<BodyMotion, String> {
    if D == 2 {
        engine_physics2d::body_motion(e.world(), id)
    } else {
        engine_physics::body_motion(e.world(), id)
    }
}
fn queue<const D: u8>(e: &mut Engine, id: &str, c: BodyCommand) -> Result<(), String> {
    *e = e.edited_candidate(|w| {
        let pin = w.entity_lifetime(id).unwrap();
        if D == 2 {
            engine_physics2d::queue_body_command(w, &pin, c)?;
        } else {
            engine_physics::queue_body_command(w, &pin, c)?;
        }
        Ok(())
    })?;
    Ok(())
}
fn settings<const D: u8>(e: &mut Engine, id: &str, s: BodyMassProperties<D>) -> Result<(), String> {
    *e = e.edited_candidate(|w| w.insert(id, s))?;
    Ok(())
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut e = builder::<D>()?.build(scene::<D>(), 7)?;
    let mut samples = vec![];
    check(
        near(sample::<D>(&e, LIGHT)?.inertia.principal[2], 1. / 6.),
        "Automatic box inertia",
    )?;
    record::<D>(&e, "automatic mass properties", &mut samples)?;
    settings::<D>(&mut e, LIGHT, custom([1., 0., 0.], 2.))?;
    settings::<D>(&mut e, HEAVY, custom([0.; 3], 4.))?;
    let props = sample::<D>(&e, LIGHT)?;
    check(
        props.center_of_mass == [1., 0., 0.]
            && near(props.inertia.principal[2], 2.)
            && near(props.mass, 1.),
        "Resolved custom mass inspection",
    )?;
    record::<D>(&e, "custom center and moments at zero time", &mut samples)?;
    queue::<D>(
        &mut e,
        LIGHT,
        BodyCommand::Impulse {
            impulse: [0., 2., 0.],
            point: Some(props.world_center_of_mass),
        },
    )?;
    step::<D>(&mut e)?;
    check(
        near(motion::<D>(&e, LIGHT)?.linear[1], 2.) && motion::<D>(&e, LIGHT)?.angular == [0.; 3],
        "Impulse through custom center must not spin",
    )?;
    record::<D>(&e, "impulse through center", &mut samples)?;
    queue::<D>(
        &mut e,
        LIGHT,
        BodyCommand::SetVelocity {
            linear: [0.; 3],
            angular: [0.; 3],
        },
    )?;
    let point = e.world().get::<Transform>(LIGHT).unwrap().translation;
    queue::<D>(
        &mut e,
        LIGHT,
        BodyCommand::Impulse {
            impulse: [0., 2., 0.],
            point: Some(point),
        },
    )?;
    queue::<D>(
        &mut e,
        HEAVY,
        BodyCommand::AngularImpulse {
            impulse: [0., 0., 2.],
        },
    )?;
    record::<D>(&e, "offset impulses pending", &mut samples)?;
    let center = sample::<D>(&e, LIGHT)?.world_center_of_mass;
    step::<D>(&mut e)?;
    check(
        near(motion::<D>(&e, LIGHT)?.angular[2], -1.)
            && near(motion::<D>(&e, HEAVY)?.angular[2], 0.5),
        "Offset lever arm and custom torque inertia",
    )?;
    let moved = sample::<D>(&e, LIGHT)?.world_center_of_mass;
    check(
        near(moved[0], center[0]) && near(moved[1] - center[1], 2. / 60.),
        "Rotation must preserve translating world center",
    )?;
    record::<D>(&e, "offset impulse and center trajectory", &mut samples)?;
    let velocity = motion::<D>(&e, LIGHT)?;
    let pose = e.world().get::<Transform>(LIGHT).unwrap().clone();
    settings::<D>(&mut e, LIGHT, custom([0.5, 0., 0.], 4.))?;
    check(
        motion::<D>(&e, LIGHT)? == velocity && *e.world().get::<Transform>(LIGHT).unwrap() == pose,
        "Settings edit moved body or reset velocity",
    )?;
    record::<D>(
        &e,
        "in-place distribution edit preserves pose and velocity",
        &mut samples,
    )?;
    // Collider rebuilds retain explicit physical units, not visual scale.
    e = e.edited_candidate(|w| {
        let mut t = w.get::<Transform>(LIGHT).unwrap().clone();
        t.scale = [2., 2., if D == 2 { 1. } else { 2. }];
        w.insert(LIGHT, t)
    })?;
    check(
        sample::<D>(&e, LIGHT)?.center_of_mass == [0.5, 0., 0.]
            && near(sample::<D>(&e, LIGHT)?.inertia.principal[2], 4.),
        "Collider rebuild scaled custom values",
    )?;
    record::<D>(&e, "custom settings survive collider rebuild", &mut samples)?;
    settings::<D>(
        &mut e,
        LIGHT,
        BodyMassProperties {
            center_of_mass: Some([0.5, 0., 0.]),
            inertia: None,
        },
    )?;
    check(
        near(sample::<D>(&e, LIGHT)?.inertia.principal[2], 2. / 3.),
        "Automatic inertia must use scaled shape",
    )?;
    record::<D>(&e, "independent inertia fallback", &mut samples)?;
    e = e.edited_candidate(|w| {
        if D == 2 {
            let mut b = w
                .get::<engine_physics2d::RigidBody2d>(LIGHT)
                .unwrap()
                .clone();
            b.mass = 3.;
            w.insert(LIGHT, b)
        } else {
            let mut b = w.get::<engine_physics::RigidBody>(LIGHT).unwrap().clone();
            b.mass = 3.;
            w.insert(LIGHT, b)
        }
    })?;
    check(
        near(sample::<D>(&e, LIGHT)?.inertia.principal[2], 2.)
            && near(sample::<D>(&e, LIGHT)?.mass, 3.),
        "Automatic inertia must follow mass edits",
    )?;
    record::<D>(&e, "mass edit rederives automatic inertia", &mut samples)?;
    e.set_player_paused(true)?;
    let frozen = motion::<D>(&e, LIGHT)?;
    step::<D>(&mut e)?;
    check(motion::<D>(&e, LIGHT)? == frozen, "Pause integrated body")?;
    record::<D>(&e, "paused physical state", &mut samples)?;
    e.set_player_paused(false)?;
    e = e.edited_candidate(|w| w.set_entity_active(LIGHT, false))?;
    check(
        !sample::<D>(&e, LIGHT)?.enabled && near(sample::<D>(&e, LIGHT)?.mass, 3.),
        "Inactive inspection lost configured properties",
    )?;
    step::<D>(&mut e)?;
    record::<D>(&e, "inactive saved mass properties", &mut samples)?;
    e = e.edited_candidate(|w| w.set_entity_active(LIGHT, true))?;
    step::<D>(&mut e)?;
    record::<D>(&e, "reactivated exact mass state", &mut samples)?;
    e = e.edited_candidate(|w| {
        w.remove_component::<BodyMassProperties<D>>(LIGHT)
            .map(|_| ())
    })?;
    check(
        sample::<D>(&e, LIGHT)?.center_of_mass == [0.; 3],
        "Removing component failed automatic center fallback",
    )?;
    queue::<D>(
        &mut e,
        LIGHT,
        BodyCommand::SetVelocity {
            linear: [0.; 3],
            angular: [0.; 3],
        },
    )?;
    e.advance(300, InputState::default())?;
    check(
        motion::<D>(&e, LIGHT)?.sleeping,
        "Automatic body did not sleep",
    )?;
    record::<D>(&e, "removed overrides and sleeping", &mut samples)?;
    settings::<D>(&mut e, LIGHT, BodyMassProperties::default())?;
    check(
        motion::<D>(&e, LIGHT)?.sleeping,
        "Explicit automatic defaults woke body",
    )?;
    let before = e.checkpoint()?;
    settings::<D>(&mut e, LIGHT, BodyMassProperties::default())?;
    check(
        e.checkpoint()? == before,
        "No-op edit changed solver history",
    )?;
    record::<D>(
        &e,
        "explicit automatic defaults preserve sleeping history",
        &mut samples,
    )?;
    settings::<D>(&mut e, LIGHT, custom([0.; 3], 4.))?;
    check(
        !motion::<D>(&e, LIGHT)?.sleeping,
        "Custom inertia change did not wake",
    )?;
    record::<D>(&e, "changed distribution wakes", &mut samples)?;
    let pin = sample::<D>(&e, LIGHT)?.target;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [LIGHT.into()].into(),
            ..Default::default()
        })?;
        w.spawn(LIGHT, scene::<D>().entities[LIGHT].clone())
    })?;
    check(
        sample::<D>(&e, LIGHT)?.target != pin
            && near(sample::<D>(&e, LIGHT)?.inertia.principal[2], 1. / 6.),
        "Replacement inherited old distribution",
    )?;
    record::<D>(
        &e,
        "replaced body returns to authored defaults",
        &mut samples,
    )?;
    if D == 3 {
        let q = [
            0.,
            0.,
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
        ];
        settings::<D>(
            &mut e,
            LIGHT,
            BodyMassProperties {
                center_of_mass: None,
                inertia: Some(BodyInertia {
                    principal: [2., 4., 4.],
                    rotation: q,
                }),
            },
        )?;
        queue::<D>(
            &mut e,
            LIGHT,
            BodyCommand::AngularImpulse {
                impulse: [2., 0., 0.],
            },
        )?;
        step::<D>(&mut e)?;
        check(
            near(motion::<D>(&e, LIGHT)?.angular[0], 0.5),
            "Principal frame must rotate inertia axes",
        )?;
        record::<D>(&e, "rotated principal inertia frame", &mut samples)?;
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
