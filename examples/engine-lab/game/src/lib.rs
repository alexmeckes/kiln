//! Example controls for the development lab. Engine behavior lives in plugins.
use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use engine_features::{AnimationParameter, AnimationParameters, RootMotionState};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlledBody {}

/// Button edges are game policy. Persist the previous sample so save/load while
/// Space is held does not invent another jump.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabInputState {
    jump_held: bool,
}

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
    builder.register_resource("lab.input_state@1", LabInputState::default(), |_| Ok(()))?;
    for (name, description, minimum) in [
        ("lab.move", "Push the gold capsule left or right", -1.),
        ("lab.lift", "Apply upward thrust to the gold capsule", 0.),
        ("lab.speed", "Blend idle, walk and run poses", 0.),
        ("lab.upper", "Blend in the upper-body wave", 0.),
        ("lab.additive", "Add a chest lean over the current pose", 0.),
        ("lab.jump", "Jump the 2D character on a button press", 0.),
    ] {
        builder.register_action(name, description, minimum, 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("lab.controls")
            .before("physics2d.step")
            .before("features.animation_blend")
            .reads("lab.controlled_body@1")
            .writes("engine.rigid_body2d@1")
            .writes("engine.character_motor2d@1")
            .writes("lab.input_state@1")
            .writes("engine.animation_parameters@1"),
        controls,
    )?;
    builder.add_system(
        SystemDescriptor::new("lab.root_motion")
            .after("features.animation_blend")
            .before("features.follow_camera")
            .reads("engine.root_motion_state@1")
            .writes("engine.transform3d@1"),
        apply_root_motion,
    )?;
    Ok(builder)
}

/// The visual lab actor consumes translation once per tick in its parent frame.
/// A physical character game would convert world-space intent into its motor's
/// desired movement before physics, then use the collision-resolved transform.
fn apply_root_motion(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for id in world.query::<RootMotionState>() {
        let output = world.get::<RootMotionState>(&id).unwrap();
        if output.sampled_tick != context.tick {
            continue;
        }
        let delta = engine_features::root_motion_parent_delta(world, &id)?;
        let transform = world
            .get_mut::<Transform>(&id)
            .ok_or("Lab rig needs Transform")?;
        for (position, displacement) in transform.translation.iter_mut().zip(delta) {
            *position += displacement;
        }
    }
    Ok(())
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let jump_held = context.input.action("lab.jump") > 0.;
    let input = world.resource_mut::<LabInputState>().unwrap();
    let jump_pressed = jump_held && !input.jump_held;
    input.jump_held = jump_held;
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
        if let Some(motor) = world.get_mut::<engine_physics2d::CharacterMotor2d>(&id) {
            motor.desired_velocity = context.input.action("lab.move") * 6.;
            motor.jump = jump_pressed;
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
            parameters.values.insert(
                "additive".into(),
                AnimationParameter::Number(context.input.action("lab.additive") as f64),
            );
        }
    }
    Ok(())
}

/// Native and Wasm use the same factory and source-bound checkpoint identity.
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    let identity = option_env!("ENGINE_PROJECT_BUILD_ID")
        .ok_or("Build Engine Lab through engine build to supply its application identity")?;
    builder.set_application_identity(identity)?;
    Ok(builder)
}
