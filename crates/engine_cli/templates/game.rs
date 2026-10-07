use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counter {
    pub value: f32,
    pub speed: f32,
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.register_component::<Counter>(
        "my_game.counter@1",
        json!({"fields":{
            "value":{"type":"number","minimum":-1000000,"maximum":1000000},
            "speed":{"type":"number","minimum":0,"maximum":100}
        }}),
        |counter| {
            if counter.value.is_finite()
                && counter.value.abs() <= 1_000_000.
                && counter.speed.is_finite()
                && counter.speed >= 0.
                && counter.speed <= 100.
            {
                Ok(())
            } else {
                Err(
                    "Counter value must be within one million and speed between zero and 100"
                        .into(),
                )
            }
        },
    )?;
    builder.register_action("advance", "Advance the custom counter", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("my_game.advance")
            .writes("my_game.counter@1")
            .writes("engine.transform3d@1"),
        advance,
    )?;
    Ok(builder)
}

fn advance(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for id in world.ids() {
        let value = if let Some(counter) = world.get_mut::<Counter>(&id) {
            counter.value += counter.speed * context.input.action("advance") * context.dt;
            Some(counter.value)
        } else {
            None
        };
        if let Some(value) = value
            && let Some(transform) = world.get_mut::<Transform>(&id)
        {
            transform.translation[0] = value;
        }
    }
    Ok(())
}

/// Build identity is shared by native and Wasm and participates in checkpoint compatibility.
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    builder.set_application_identity(env!("ENGINE_PROJECT_BUILD_ID"))?;
    Ok(builder)
}
