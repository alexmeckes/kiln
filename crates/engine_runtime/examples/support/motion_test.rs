//! Reuse the pusher/wall fixture to test hypothetical queries without a game.
#![allow(dead_code)]
#[path = "kinematic_sweeps.rs"]
pub mod sweeps;
use engine_core::kinematic_commands::*;
use engine_core::motion_test::{MotionTest, MotionTestResult};
use engine_core::{Engine, EngineWorld, Transform, deferred_commands::EntityLifetime};
use engine_model::Scene;
use serde_json::{Value, json};
pub fn query<const D: u8>(
    world: &EngineWorld,
    target: &EntityLifetime,
    request: &MotionTest,
) -> Result<MotionTestResult, String> {
    if D == 2 {
        engine_physics2d::test_motion(world, target, request)
    } else {
        engine_physics::test_motion(world, target, request)
    }
}
pub fn request() -> MotionTest {
    MotionTest {
        from: KinematicPose {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
        },
        displacement: [8., 0., 0.],
        margin: 0.001,
    }
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn record<const D: u8>(
    e: &Engine,
    scene: &Scene,
    label: &str,
    request: &MotionTest,
    samples: &mut Vec<Value>,
) -> Result<MotionTestResult, String> {
    let before = e.checkpoint()?;
    let snapshot = e.snapshot()?;
    let target = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let result = query::<D>(e.world(), &target, request)?;
    let repeated = query::<D>(e.world(), &target, request)?;
    let retained: MotionTestResult =
        serde_json::from_value(json!(result)).map_err(|e| e.to_string())?;
    check(retained == result, "Serialized observation changed")?;
    check(
        result == repeated && before == e.checkpoint()? && snapshot == e.snapshot()?,
        "Repeated query changed state or result",
    )?;
    let restored = sweeps::builder::<D>()?.restore_checkpoint(
        scene.clone(),
        serde_json::from_value(json!(before)).unwrap(),
    )?;
    check(
        query::<D>(restored.world(), &target, request)? == result
            && restored.checkpoint()? == before,
        "Restored query differs",
    )?;
    samples.push(json!({"label":label,"request":request,"result":result,"observation":{"checkpoint":before,"snapshot":snapshot}}));
    Ok(result)
}
fn trial<const D: u8>() -> Result<Value, String> {
    let source = sweeps::scene::<D>();
    let e = sweeps::builder::<D>()?.build(source.clone(), 3)?;
    let mut samples = vec![];
    let original = record::<D>(&e, &source, "current pose", &request(), &mut samples)?;
    check(
        original.hit.is_some() && (original.travel[0] - 1.449).abs() < 0.002,
        "Missing blocker",
    )?;
    let mut alternate = request();
    alternate.from.translation = [0., 10., 0.];
    let clear = record::<D>(&e, &source, "hypothetical origin", &alternate, &mut samples)?;
    check(
        clear.hit.is_none() && clear.travel == alternate.displacement,
        "Hypothetical origin ignored",
    )?;
    alternate.from = original.end.clone();
    alternate.displacement = [0., 2., 0.];
    let follow = record::<D>(
        &e,
        &source,
        "chained hypothetical pose",
        &alternate,
        &mut samples,
    )?;
    check(
        follow.hit.is_none() && follow.travel[1] == 2.,
        "Chained query failed",
    )?;
    let (e, _) = sweeps::submit::<D>(&e, sweeps::command([-1., 0., 0.]))?;
    check(
        record::<D>(
            &e,
            &source,
            "pending command unconsumed",
            &request(),
            &mut samples,
        )? == original,
        "Query consumed queued movement",
    )?;
    let mut e = e;
    e.set_player_paused(true)?;
    check(
        record::<D>(&e, &source, "paused observation", &request(), &mut samples)? == original,
        "Pause changed the geometric query",
    )?;
    let e = e.edited_candidate(|w| w.set_entity_active(sweeps::PUSHER, false))?;
    check(
        record::<D>(
            &e,
            &source,
            "inactive source geometry",
            &request(),
            &mut samples,
        )? == original,
        "Inactive source geometry unavailable",
    )?;
    let e = e.edited_candidate(|w| {
        w.apply_entity_batch(engine_core::EntityBatch {
            despawn: [sweeps::WALL.into()].into(),
            ..Default::default()
        })?;
        w.spawn(sweeps::WALL, source.entities[sweeps::WALL].clone())
    })?;
    let replaced = record::<D>(&e, &source, "replaced blocker", &request(), &mut samples)?;
    check(
        replaced.hit.as_ref().unwrap().collider != original.hit.as_ref().unwrap().collider,
        "Hit repinned old blocker",
    )?;
    for kind in ["fixed", "dynamic"] {
        let mut source = source.clone();
        source
            .entities
            .get_mut(sweeps::PUSHER)
            .unwrap()
            .components
            .get_mut(if D == 2 {
                engine_physics2d::RIGID_BODY2D
            } else {
                engine_physics::RIGID_BODY
            })
            .unwrap()["kind"] = json!(kind);
        let e = sweeps::builder::<D>()?.build(source.clone(), 3)?;
        let result = record::<D>(&e, &source, kind, &request(), &mut samples)?;
        check(
            result.travel == original.travel,
            "Query depended on movement authority",
        )?;
        check(
            sweeps::submit::<D>(&e, sweeps::command([1., 0., 0.])).is_err(),
            "Query granted movement authority",
        )?;
    }
    // A hypothetical orientation must change the cast, with original scale retained.
    let mut source = source.clone();
    source
        .entities
        .get_mut(sweeps::PUSHER)
        .unwrap()
        .components
        .insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                scale: [2.; 3],
                ..Default::default()
            }),
        );
    let e = sweeps::builder::<D>()?.build(source.clone(), 3)?;
    let mut rotated = request();
    rotated.from.rotation = [0., 0., 0.38268343, 0.9238795];
    let result = record::<D>(
        &e,
        &source,
        "hypothetical orientation with admitted scale",
        &rotated,
        &mut samples,
    )?;
    check(
        result.travel[0] > 0.4 && result.travel[0] < 0.7,
        "Hypothetical rotation or admitted scale ignored",
    )?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
