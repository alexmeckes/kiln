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
    // One pause authority for keyboard, player toolbar, scenarios and saves.
    builder.enable_player_controls("pause")?;
    builder.add_plugin(engine_core::activation::ActivationPlugin)?;
    // Build one discoverable capability registry before feature registration.
    // Entity arguments use behavior bindings, so prefab/world remapping stays safe.
    let mut behaviors = engine_features::BehaviorRegistry::builtin();
    engine_physics::register_navigation_behaviors(&mut behaviors)?;
    engine_physics2d::register_navigation2d_behaviors(&mut behaviors)?;
    engine_physics::register_physics_behaviors(&mut behaviors)?;
    engine_physics2d::register_physics2d_behaviors(&mut behaviors)?;
    behaviors.install(&mut builder)?;
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_features::PerceptionPlugin)?;
    builder.add_plugin(engine_physics::PhysicsNavigationPlugin)?;
    builder.add_plugin(engine_physics2d::PhysicsNavigation2dPlugin)?;
    builder.add_plugin(engine_physics::PhysicsBehaviorPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dBehaviorPlugin)?;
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
    let local_identity = engine_core::canonical_hash(&"game-local-development-v1")?;
    let local_authoring = engine_core::canonical_hash(&"game-local-authoring-v1")?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID").unwrap_or(&local_identity),
    )?;
    builder.set_authoring_identity(
        option_env!("ENGINE_PROJECT_AUTHORING_ID").unwrap_or(&local_authoring),
    )?;
    Ok(builder)
}
