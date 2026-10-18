//! Engine diagnostic fixture, with explicit consumer and no game policy.
#[path = "root_motion_yaw_demo.rs"]
#[allow(dead_code)]
mod yaw;
use engine_features::*;
use glam::{Quat, Vec3};
use serde_json::json;
pub use yaw::{HIP, ROOT, builder, input};
pub fn scene() -> engine_model::Scene {
    let mut scene = yaw::scene();
    let joint = &mut scene.entities.get_mut(HIP).unwrap().components;
    joint.get_mut(JOINT).unwrap()["rest"]["translation"] = json!([0, 0, 0]);
    joint.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([0, 0, 0]);
    let owner = &mut scene.entities.get_mut(ROOT).unwrap().components;
    owner.insert(
        ROOT_MOTION.into(),
        json!({"source_joint":HIP,"axes":[true,true,true],"rotation":true}),
    );
    let orientations = [
        Quat::IDENTITY,
        Quat::from_rotation_x(0.6),
        Quat::from_rotation_x(0.6) * Quat::from_rotation_z(0.8),
        Quat::from_rotation_z(-0.2),
        Quat::IDENTITY,
    ];
    let points = [
        Vec3::ZERO,
        Vec3::new(0., 1., -1.),
        Vec3::new(1., 2., -1.),
        Vec3::new(1., 1., 0.),
        Vec3::ZERO,
    ];
    let rig = owner.get_mut(RIG).unwrap();
    rig["clips"]["run"] = json!({"duration_ticks":4,"looped":true,"tracks":[
        {"joint":"hip","property":"translation","keys":points.iter().enumerate().map(|(tick,v)|json!({"tick":tick,"value":v.to_array()})).collect::<Vec<_>>()},
        {"joint":"hip","property":"rotation","keys":orientations.iter().enumerate().map(|(tick,q)|json!({"tick":tick,"value":q.to_array()})).collect::<Vec<_>>()}]});
    scene
}
pub fn proof() -> Result<serde_json::Value, String> {
    let scene = scene();
    let mut engine = builder()?.build(scene, 31)?;
    for _ in 0..3 {
        engine.step(input(&[("speed", 1.)]))?;
    }
    let saved = serde_json::from_str(
        &serde_json::to_string(&engine.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let before = engine.snapshot()?;
    for _ in 0..29 {
        engine.step(input(&[("speed", 1.)]))?;
    }
    let expected = engine.snapshot()?;
    engine.restore(saved)?;
    if engine.snapshot()? != before {
        return Err("Full root-motion restore changed snapshot".into());
    }
    for _ in 0..29 {
        engine.step(input(&[("speed", 1.)]))?;
    }
    if engine.snapshot()? != expected {
        return Err("Full root-motion continuation diverged".into());
    }
    Ok(json!({"before":before,"after":expected,"checkpoint":engine.checkpoint()?}))
}
