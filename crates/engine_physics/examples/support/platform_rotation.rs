#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, Transform};
use engine_physics::*;
use serde_json::{Value, json};
#[path = "navigation_advanced.rs"]
pub mod navigation;
pub use navigation::{ACTOR, OBSTACLE};
pub fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e7210000-0000-4000-8000-000000000000","label":"Yaw support fixture","entities":{
        navigation::OBSTACLE:{"label":"Deck","components":{
            "engine.transform3d@1":{"translation":[0,-0.2,0],"rotation":[0,0,0,1],"scale":[4,0.4,4]},
            RIGID_BODY:RigidBody{kind:"kinematic".into(),gravity_scale:0.,..Default::default()},
            COLLIDER:{"shape":"box","sensor":false},CHARACTER_PLATFORM:{"rotating":true,"yaw_speed":0.5}
        }},
        navigation::ACTOR:{"label":"Off-center rider","components":{
            "engine.transform3d@1":{"translation":[0.7,0.92,0],"rotation":[0,0,0,1],"scale":[0.8,1.8,0.8]},
            RIGID_BODY:RigidBody{kind:"kinematic".into(),gravity_scale:0.,..Default::default()},COLLIDER:{"shape":"capsule","sensor":false},CHARACTER_CONTROLLER:CharacterController::default(),CHARACTER_MOTOR:CharacterMotor::default()
        }}
    }})).unwrap()
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b
}

pub fn run_off_center() -> Result<Value, String> {
    let mut e = builder().build(scene(), 17)?;
    e.advance(20, InputState::default())?;
    let saved = e.checkpoint()?;
    let mut restored = e.restored_candidate(saved.clone())?;
    let mut frames = Vec::new();
    for tick in 0..100 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        if e.checkpoint()? != restored.checkpoint()? {
            return Err("Yaw rider continuation diverged".into());
        }
        if tick % 20 == 0 {
            frames.push(e.snapshot()?);
        }
    }
    let p = e.world().get::<Transform>(ACTOR).unwrap().translation;
    if p[2].abs() <= 0.4
        || (glam::Vec2::new(p[0], p[2]).length() - 0.7).abs() >= 0.03
        || e.world()
            .get::<CharacterMotor>(ACTOR)
            .unwrap()
            .support
            .as_deref()
            != Some(OBSTACLE)
    {
        return Err(format!("Yaw rider did not retain radial support: {p:?}"));
    }
    Ok(json!({"kind":"off_center_yaw","saved":saved,"frames":frames,"final":e.checkpoint()?}))
}
pub fn run() -> Result<Value, String> {
    Ok(
        json!({"cases":[run_off_center()?,{"kind":"yaw_navigation","evidence":navigation::run_carrier_yaw()?}]}),
    )
}
