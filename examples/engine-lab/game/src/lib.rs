//! Example controls for the development lab. Engine behavior lives in plugins.
use engine_core::{Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{AnimationParameter, AnimationParameters};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlledBody {}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.register_component::<ControlledBody>(
        "lab.controlled_body@1",
        json!({"requires":["engine.rigid_body2d@1"], "fields":{}}),
        |_| Ok(()),
    )?;
    for (name, description, minimum) in [
        ("lab.move", "Push the gold capsule left or right", -1.),
        ("lab.lift", "Apply upward thrust to the gold capsule", 0.),
        ("lab.speed", "Blend idle, walk and run poses", 0.),
        ("lab.upper", "Blend in the upper-body wave", 0.),
    ] {
        builder.register_action(name, description, minimum, 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("lab.controls")
            .before("physics2d.step")
            .before("features.animation_blend")
            .reads("lab.controlled_body@1")
            .writes("engine.rigid_body2d@1")
            .writes("engine.animation_parameters@1"),
        controls,
    )?;
    Ok(builder)
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for id in world.ids() {
        if world.get::<ControlledBody>(&id).is_some() {
            engine_physics2d::apply_impulse(
                world,
                &id,
                [
                    context.input.action("lab.move") * 12. * context.dt,
                    context.input.action("lab.lift") * 24. * context.dt,
                ],
            )?;
        }
        if let Some(parameters) = world.get_mut::<AnimationParameters>(&id) {
            parameters.values.insert(
                "speed".into(),
                AnimationParameter::Number(context.input.action("lab.speed") as f64),
            );
            parameters.values.insert(
                "upper".into(),
                AnimationParameter::Number(context.input.action("lab.upper") as f64),
            );
        }
    }
    Ok(())
}

/// Native and Wasm use the same factory and source-bound checkpoint identity.
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    builder.set_application_identity(env!("ENGINE_PROJECT_BUILD_ID"))?;
    Ok(builder)
}
