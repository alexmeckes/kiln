//! Public engine fixture for queued rigid-body controls. No game or device code.
use engine_core::body_controls::*;
use engine_core::body_influences::*;
use engine_core::{Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform};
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
                gravity_scale: 1.,
                ..Default::default()
            })
        } else {
            json!(engine_physics::RigidBody {
                mass,
                gravity_scale: 1.,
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
    for id in [SOURCE, OTHER] {
        entities.insert(id.into(), json!({"label":"Force owner","components":{"engine.transform3d@1":Transform::default()}}));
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

pub const SOURCE: &str = "bd010000-0000-4000-8000-000000000003";
pub const OTHER: &str = "bd010000-0000-4000-8000-000000000004";
pub fn add<const D: u8>(
    w: &mut EngineWorld,
    source: &str,
    target: &str,
    value: BodyInfluence,
) -> Result<BodyInfluenceId, String> {
    let source = w.entity_lifetime(source).ok_or("Missing source")?;
    let target = w.entity_lifetime(target).ok_or("Missing target")?;
    if D == 2 {
        engine_physics2d::add_body_influence(w, &source, &target, value)
    } else {
        engine_physics::add_body_influence(w, &source, &target, value)
    }
}
fn insert<const D: u8>(
    e: &mut Engine,
    source: &str,
    target: &str,
    value: BodyInfluence,
) -> Result<BodyInfluenceId, String> {
    let mut id = None;
    *e = e.edited_candidate(|w| {
        id = Some(add::<D>(w, source, target, value)?);
        Ok(())
    })?;
    Ok(id.unwrap())
}
fn cancel<const D: u8>(e: &mut Engine, id: BodyInfluenceId) -> Result<(), String> {
    *e = e.edited_candidate(|w| {
        check(cancel_body_influence::<D>(w, id)?, "Cancellation missing")?;
        check(
            !cancel_body_influence::<D>(w, id)?,
            "Cancellation not idempotent",
        )
    })?;
    Ok(())
}
fn queue<const D: u8>(e: &mut Engine, target: &str, command: BodyCommand) -> Result<(), String> {
    *e = e.edited_candidate(|w| {
        let pin = w.entity_lifetime(target).unwrap();
        if D == 2 {
            engine_physics2d::queue_body_command(w, &pin, command)?;
        } else {
            engine_physics::queue_body_command(w, &pin, command)?;
        }
        Ok(())
    })?;
    Ok(())
}
fn motion<const D: u8>(e: &Engine, id: &str) -> Result<BodyMotion, String> {
    if D == 2 {
        engine_physics2d::body_motion(e.world(), id)
    } else {
        engine_physics::body_motion(e.world(), id)
    }
}
fn force(x: f32, z: f32) -> BodyInfluence {
    BodyInfluence::Force {
        force: [x, 0., 0.],
        torque: [0., 0., z],
    }
}
fn gravity(a: [f32; 3], priority: i32) -> BodyInfluence {
    BodyInfluence::Gravity {
        acceleration: a,
        priority,
    }
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut e = builder::<D>()?.build(scene::<D>(), 7)?;
    let mut samples = vec![];
    let zero = insert::<D>(&mut e, SOURCE, LIGHT, gravity([0.; 3], 0))?;
    let heavy_zero = insert::<D>(&mut e, SOURCE, HEAVY, gravity([0.; 3], 0))?;
    let a = insert::<D>(&mut e, SOURCE, LIGHT, force(2., 1.))?;
    let b = insert::<D>(&mut e, OTHER, LIGHT, force(3., 2.))?;
    let heavy_force = insert::<D>(&mut e, OTHER, HEAVY, force(6., 0.))?;
    queue::<D>(
        &mut e,
        LIGHT,
        BodyCommand::SetForces {
            force: [1., 0., 0.],
            torque: [0.; 3],
        },
    )?;
    record::<D>(&e, "independent contributions pending", &mut samples)?;
    step::<D>(&mut e)?;
    check(
        near(motion::<D>(&e, LIGHT)?.linear[0], 0.1)
            && near(motion::<D>(&e, HEAVY)?.linear[0], 0.05),
        "Summed force/mass oracle",
    )?;
    check(
        near(motion::<D>(&e, LIGHT)?.angular[2], 0.3),
        "Summed torque oracle",
    )?;
    let sample = body_influence_sample::<D>(e.world(), LIGHT).unwrap();
    check(
        sample.force == [6., 0., 0.] && sample.torque == [0., 0., 3.],
        "Resolved inspection",
    )?;
    record::<D>(&e, "base plus two force and torque owners", &mut samples)?;
    queue::<D>(&mut e, LIGHT, BodyCommand::ClearForces)?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT).unwrap().force == [5., 0., 0.],
        "ClearForces removed owned intent",
    )?;
    cancel::<D>(&mut e, a)?;
    record::<D>(&e, "cancellation retains previous sample", &mut samples)?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT).unwrap().force == [3., 0., 0.],
        "Cancellation affected other owner",
    )?;
    e = e.edited_candidate(|w| update_body_influence::<D>(w, b, force(4., 0.)))?;
    step::<D>(&mut e)?;
    record::<D>(&e, "updated same handle", &mut samples)?;
    cancel::<D>(&mut e, b)?;
    cancel::<D>(&mut e, heavy_force)?;
    let high = insert::<D>(&mut e, OTHER, LIGHT, gravity([6., 0., 0.], 2))?;
    let tie = insert::<D>(&mut e, SOURCE, LIGHT, gravity([0., 6., 0.], 2))?;
    e = e.edited_candidate(|w| {
        update_body_influence::<D>(w, heavy_zero, gravity([0., -6., 0.], 0))
    })?;
    let before_l = motion::<D>(&e, LIGHT)?;
    let before_h = motion::<D>(&e, HEAVY)?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT)
            .unwrap()
            .gravity_source
            == Some(high),
        "Priority tie did not select oldest",
    )?;
    check(
        near(motion::<D>(&e, LIGHT)?.linear[0] - before_l.linear[0], 0.1)
            && near(motion::<D>(&e, HEAVY)?.linear[1] - before_h.linear[1], -0.1),
        "Independent gravity direction/mass oracle",
    )?;
    record::<D>(&e, "priority tie and different body gravity", &mut samples)?;
    cancel::<D>(&mut e, high)?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT)
            .unwrap()
            .gravity_source
            == Some(tie),
        "Gravity fallback priority",
    )?;
    // Authored scale remains authoritative, including sign and zero.
    e = e.edited_candidate(|w| {
        if D == 2 {
            let mut rb = w
                .get::<engine_physics2d::RigidBody2d>(LIGHT)
                .unwrap()
                .clone();
            rb.gravity_scale = -2.;
            w.insert(LIGHT, rb)
        } else {
            let mut rb = w.get::<engine_physics::RigidBody>(LIGHT).unwrap().clone();
            rb.gravity_scale = -2.;
            w.insert(LIGHT, rb)
        }
    })?;
    let before = motion::<D>(&e, LIGHT)?;
    step::<D>(&mut e)?;
    check(
        near(motion::<D>(&e, LIGHT)?.linear[1] - before.linear[1], -0.2),
        "Gravity scale ignored",
    )?;
    record::<D>(&e, "negative authored gravity scale", &mut samples)?;
    e.set_player_paused(true)?;
    let frozen = motion::<D>(&e, LIGHT)?;
    cancel::<D>(&mut e, tie)?;
    for _ in 0..3 {
        step::<D>(&mut e)?;
    }
    check(
        motion::<D>(&e, LIGHT)? == frozen
            && body_influence_sample::<D>(e.world(), LIGHT)
                .unwrap()
                .gravity_source
                == Some(tie),
        "Paused request changed physics sample",
    )?;
    record::<D>(&e, "paused cancellation", &mut samples)?;
    e.set_player_paused(false)?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT)
            .unwrap()
            .gravity_source
            == Some(zero),
        "Resume did not apply cancellation",
    )?;
    // Source inactivity suspends rather than expires. Targets likewise retain intent.
    e = e.edited_candidate(|w| w.set_entity_active(SOURCE, false))?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT)
            .unwrap()
            .gravity_source
            .is_none()
            && body_influences::<D>(e.world()).len() == 2,
        "Inactive source semantics",
    )?;
    record::<D>(
        &e,
        "source inactive with world gravity fallback",
        &mut samples,
    )?;
    e = e.edited_candidate(|w| {
        w.set_entity_active(SOURCE, true)?;
        w.set_entity_active(LIGHT, false)
    })?;
    let frozen = motion::<D>(&e, LIGHT)?;
    step::<D>(&mut e)?;
    check(
        motion::<D>(&e, LIGHT)?.linear == frozen.linear,
        "Inactive target advanced",
    )?;
    record::<D>(&e, "inactive target retains intent", &mut samples)?;
    e = e.edited_candidate(|w| w.set_entity_active(LIGHT, true))?;
    step::<D>(&mut e)?;
    record::<D>(&e, "reactivated target", &mut samples)?;
    // Destroy/recreate the source UUID while paused; restore must keep stale history.
    e.set_player_paused(true)?;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [SOURCE.into()].into(),
            ..Default::default()
        })?;
        w.spawn(SOURCE, scene::<D>().entities[SOURCE].clone())
    })?;
    check(
        body_influences::<D>(e.world()).len() == 2,
        "Edit prematurely cleaned expired source",
    )?;
    record::<D>(&e, "expired source saved before cleanup", &mut samples)?;
    e.set_player_paused(false)?;
    step::<D>(&mut e)?;
    check(
        body_influences::<D>(e.world()).is_empty(),
        "Replaced source inherited force ownership",
    )?;
    record::<D>(&e, "expired source settled to world gravity", &mut samples)?;
    let stale = insert::<D>(&mut e, OTHER, LIGHT, force(10., 0.))?;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [LIGHT.into()].into(),
            ..Default::default()
        })?;
        w.spawn(LIGHT, scene::<D>().entities[LIGHT].clone())
    })?;
    record::<D>(
        &e,
        "replaced target before pending contribution",
        &mut samples,
    )?;
    step::<D>(&mut e)?;
    check(
        body_influences::<D>(e.world()).is_empty() && near(motion::<D>(&e, LIGHT)?.linear[0], 0.),
        "Replacement target inherited intent",
    )?;
    let fresh = insert::<D>(&mut e, OTHER, LIGHT, gravity([0.; 3], 0))?;
    check(fresh > stale, "Contribution ID recycled")?;
    e = e.edited_candidate(|w| {
        check(
            !cancel_body_influence::<D>(w, stale)?,
            "Old cancellation found new handle",
        )?;
        Ok(())
    })?;
    queue::<D>(
        &mut e,
        LIGHT,
        BodyCommand::SetVelocity {
            linear: [0.; 3],
            angular: [0.; 3],
        },
    )?;
    // Constant zero gravity may sleep; changing it wakes exactly when sampled.
    e.advance(300, InputState::default())?;
    check(
        motion::<D>(&e, LIGHT)?.sleeping,
        "Constant contribution prevented sleep",
    )?;
    record::<D>(&e, "sleeping with persistent zero gravity", &mut samples)?;
    let directional = if D == 3 { [0., 0., 6.] } else { [6., 0., 0.] };
    e = e.edited_candidate(|w| update_body_influence::<D>(w, fresh, gravity(directional, 0)))?;
    check(
        motion::<D>(&e, LIGHT)?.sleeping,
        "Pending update woke body at zero time",
    )?;
    step::<D>(&mut e)?;
    check(
        !motion::<D>(&e, LIGHT)?.sleeping
            && near(
                motion::<D>(&e, LIGHT)?.linear[if D == 3 { 2 } else { 0 }],
                0.1,
            ),
        "Changed contribution did not wake/move body",
    )?;
    record::<D>(&e, "updated gravity wakes sleeping target", &mut samples)?;
    cancel::<D>(&mut e, fresh)?;
    let before = motion::<D>(&e, LIGHT)?;
    step::<D>(&mut e)?;
    check(
        near(
            motion::<D>(&e, LIGHT)?.linear[1] - before.linear[1],
            -9.81 / 60.,
        ),
        "Final cancellation failed world gravity fallback",
    )?;
    record::<D>(&e, "last contribution removed", &mut samples)?;
    step::<D>(&mut e)?;
    check(
        body_influence_sample::<D>(e.world(), LIGHT).is_none(),
        "Fallback sample grew unbounded history",
    )?;
    record::<D>(&e, "fallback sample retired", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
