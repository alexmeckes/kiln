//! An independently defined extension: no engine source changes or arena types.
use engine_core::{
    Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform,
};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Velocity {
    pub per_second: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MotionStats {
    pub steps: u64,
    pub total_x: f32,
}

pub struct MotionPlugin;
impl Plugin for MotionPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_action(
            "motion.boost",
            "Increase linear motion by up to 100 percent",
            0.,
            1.,
        )?;
        builder.register_component::<Velocity>("demo.velocity@1",json!({"description":"Linear velocity supplied by an independent Rust plugin.","requires":["engine.transform3d@1"],"fields":{"per_second":{"type":"number_array","length":3,"minimum":-100,"maximum":100,"units":"meters/second"}}}),|v|if v.per_second.iter().all(|n|n.is_finite()&&n.abs()<=100.){Ok(())}else{Err("Velocity must be finite and within100m/s".into())})?;
        builder.register_resource(
            "demo.motion_stats@1",
            MotionStats {
                steps: 0,
                total_x: 0.,
            },
            |v| {
                if v.total_x.is_finite() && v.steps <= engine_core::MAX_TICK {
                    Ok(())
                } else {
                    Err("Invalid motion statistics".into())
                }
            },
        )?;
        builder.add_system(
            SystemDescriptor::new("z_motion.integrate")
                .reads("demo.velocity@1")
                .writes("engine.transform3d@1"),
            integrate,
        )?;
        builder.add_system(
            SystemDescriptor::new("a_motion.measure")
                .after("z_motion.integrate")
                .reads("engine.transform3d@1")
                .writes("demo.motion_stats@1"),
            measure,
        )?;
        Ok(())
    }
}
fn integrate(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for id in world.query::<Velocity>() {
        let velocity = world.get::<Velocity>(&id).unwrap().per_second;
        let transform = world
            .get_mut::<Transform>(&id)
            .ok_or("Velocity requires a transform")?;
        for (axis, speed) in velocity.into_iter().enumerate() {
            transform.translation[axis] +=
                speed * context.dt * (1. + context.input.action("motion.boost"));
        }
    }
    Ok(())
}
fn measure(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let total_x = world
        .query::<Velocity>()
        .iter()
        .map(|id| world.get::<Transform>(id).unwrap().translation[0])
        .sum();
    let stats = world
        .resource_mut::<MotionStats>()
        .ok_or("Statistics not registered")?;
    stats.steps += 1;
    stats.total_x = total_x;
    Ok(())
}

pub fn scene(builder: &EngineBuilder) -> Result<Scene, String> {
    let source = json!({"schema_version":1,"id":"f0000000-0000-4000-8000-000000000001","label":"Independent motion plugin","entities":{"f0000000-0000-4000-8000-000000000002":{"label":"Moving box","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0.5,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.shape@1":{"kind":"box","color":[0.2,0.8,1]},"demo.velocity@1":{"per_second":[2,0,0]}}}}});
    Scene::from_json_with_registry(&source.to_string(), builder.model_registry())
        .map_err(|errors| serde_json::to_string(&errors).unwrap())
}
