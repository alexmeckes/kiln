//! Small shared physical fixture: slack/tension, latching, explicit repair and exact saves.
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_model::Scene;
use engine_physics2d::*;
use serde_json::{Value, json};
pub const A: &str = "e6000000-0000-4000-8000-000000000001";
pub const B: &str = "e6000000-0000-4000-8000-000000000002";
pub const JOINT: &str = "e6000000-0000-4000-8000-000000000003";
pub fn scene(breakable: bool) -> Scene {
    let mut joint = json!({"kind":"rope","body_a":A,"body_b":B,"rope":{"max_length":2.}});
    if breakable {
        joint["break_threshold"] = json!({"linear_impulse":0.1,"angular_impulse":0.1});
    }
    serde_json::from_value(json!({"schema_version":1,"id":"e6000000-0000-4000-8000-000000000000","label":"Rope proof","entities":{
        A:{"label":"Anchor","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[0.2,0.2,1.]},RIGID_BODY2D:{"kind":"fixed"},COLLIDER2D:{"shape":"circle"}}},
        B:{"label":"Bob","parent":null,"components":{"engine.transform3d@1":{"translation":[1,0,0],"rotation":[0,0,0,1],"scale":[0.2,0.2,1.]},RIGID_BODY2D:{"kind":"dynamic","gravity_scale":0,"velocity":[6,0]},COLLIDER2D:{"shape":"circle"}}},
        JOINT:{"label":"Rope","parent":null,"components":{PHYSICS_JOINT2D:joint}}
    }})).unwrap()
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    builder.add_system(
        SystemDescriptor::new("fixture.repair").before("physics2d.step"),
        |world, context| {
            if context.tick == 24 {
                let was_broken = world.get::<JointState2d>(JOINT).unwrap().broken;
                if world
                    .get::<PhysicsJoint2d>(JOINT)
                    .unwrap()
                    .break_threshold
                    .is_some()
                    && !was_broken
                {
                    return Err("Break latch cleared before explicit repair".into());
                }
                repair_joint(world, JOINT)?;
                if world.get::<JointState2d>(JOINT).unwrap().broken {
                    return Err("Repair did not clear latch".into());
                }
            }
            Ok(())
        },
    )?;
    Ok(builder)
}
pub fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for breakable in [false, true] {
        let source = scene(breakable);
        let mut engine = builder()?.build(source.clone(), 31)?;
        engine.advance(4, InputState::default())?;
        let slack = engine.world().get::<JointState2d>(JOINT).unwrap();
        if slack.position.unwrap() <= 1.2 || slack.linear_impulse != 0. {
            return Err(format!("Slack rope constrained motion: {slack:?}"));
        }
        engine.advance(12, InputState::default())?;
        let tension = engine.world().get::<JointState2d>(JOINT).unwrap().clone();
        if breakable != tension.broken {
            return Err(format!("Unexpected latch: {tension:?}"));
        }
        if !breakable && tension.position.unwrap() > 2.03 {
            return Err(format!("Rope failed distance bound: {tension:?}"));
        }
        let checkpoint = engine.checkpoint()?;
        let mut restored = builder()?.build(source, 31)?;
        restored.restore(checkpoint.clone())?;
        let mut states = Vec::new();
        for _ in 0..24 {
            engine.step(InputState::default())?;
            restored.step(InputState::default())?;
            let actual = engine.checkpoint()?;
            if actual != restored.checkpoint()? {
                return Err("Joint saved continuation mismatch".into());
            }
            states.push(engine.snapshot()?);
        }
        cases.push(json!({"breakable":breakable,"tension":tension,"checkpoint":checkpoint,"states":states}));
    }
    Ok(json!(cases))
}
