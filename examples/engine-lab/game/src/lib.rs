//! Example controls for the development lab. Engine behavior lives in plugins.
pub mod audio;
pub mod mechanics_course;
pub mod platform_course;
pub mod sprite_course;
use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use engine_features::{AnimationParameter, AnimationParameters, RootMotionState};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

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

/// The lab maps logical input to a visible target around an authored home point.
/// IK itself remains a reusable pose modifier in engine_features.
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IkTarget {
    origin: [f32; 3],
}

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectionalActor {}

/// Consumption belongs to the game, separate from the engine's read-only intent.
#[derive(Component, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MotionConsumption {
    last_consumed_tick: Option<u64>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocomotionReadout {
    motion: String,
    weights: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CollisionReadout {
    motion: String,
    support: String,
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.add_plugin(engine_physics::PhysicsRootMotionPlugin)?;
    sprite_course::register(&mut builder)?;
    platform_course::register(&mut builder)?;
    mechanics_course::register(&mut builder)?;
    audio::register(&mut builder)?;
    builder.register_component::<ControlledBody>(
        "lab.controlled_body@1",
        json!({"requires":["engine.rigid_body2d@1"], "fields":{}}),
        |_| Ok(()),
    )?;
    builder.register_resource("lab.input_state@1", LabInputState::default(), |_| Ok(()))?;
    builder.register_resource(
        "lab.collision_readout@1",
        CollisionReadout::default(),
        |value| {
            if value.motion.len() > 512 || value.support.len() > 512 {
                Err("Collision readout exceeds 512 bytes per field".into())
            } else {
                Ok(())
            }
        },
    )?;
    builder.register_component::<DirectionalActor>(
        "lab.directional_actor@1",
        json!({"requires":["engine.root_motion@1"], "fields":{}}),
        |_| Ok(()),
    )?;
    builder.register_component::<MotionConsumption>(
        "lab.motion_consumption@1",
        json!({
            "scope":"runtime", "requires":["engine.root_motion@1"],
            "fields":{"last_consumed_tick":{"type":"integer_or_null","maximum":engine_core::MAX_TICK}}
        }),
        |state| {
            if state.last_consumed_tick.is_some_and(|tick| tick > engine_core::MAX_TICK) {
                Err("Invalid consumed root-motion tick".into())
            } else {
                Ok(())
            }
        },
    )?;
    builder.register_resource(
        "lab.locomotion_readout@1",
        LocomotionReadout::default(),
        |value| {
            if value.motion.len() > 512 || value.weights.len() > 512 {
                Err("Lab locomotion readout exceeds 512 bytes per field".into())
            } else {
                Ok(())
            }
        },
    )?;
    builder.register_component::<IkTarget>(
        "lab.ik_target@1",
        json!({"requires":["engine.transform3d@1"], "fields":{"origin":{"type":"number_array","length":3,"minimum":-100,"maximum":100}}}),
        |target| {
            if target.origin.iter().all(|value| value.is_finite() && value.abs() <= 100.) {
                Ok(())
            } else {
                Err("Lab IK target origin must be finite within +/-100".into())
            }
        },
    )?;
    for (name, description, minimum) in [
        ("lab.move", "Push the gold capsule left or right", -1.),
        ("lab.lift", "Apply upward thrust to the gold capsule", 0.),
        ("lab.speed", "Blend idle, walk and run poses", 0.),
        ("lab.upper", "Blend in the upper-body wave", 0.),
        ("lab.additive", "Add a chest lean over the current pose", 0.),
        (
            "lab.jump",
            "Jump the controlled character on a button press",
            0.,
        ),
        ("lab.target_x", "Move the IK target horizontally", -1.),
        ("lab.target_y", "Move the IK target vertically", -1.),
        ("lab.target_z", "Move the IK target in depth", -1.),
        ("lab.ik_bypass", "Hold to compare the pose before IK", 0.),
        ("lab.strafe", "Blend left and right locomotion", -1.),
        ("lab.forward", "Blend forward and backward locomotion", -1.),
        (
            "lab.turn",
            "Extract a left or right turn from animation",
            -1.,
        ),
    ] {
        builder.register_action(name, description, minimum, 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("lab.controls")
            .before("physics2d.step")
            .before("physics.step")
            .before("features.animation_blend")
            .reads("lab.controlled_body@1")
            .reads("lab.ik_target@1")
            .reads("lab.directional_actor@1")
            .writes("engine.rigid_body2d@1")
            .writes("engine.character_motor2d@1")
            .writes("engine.character_motor@1")
            .writes("lab.input_state@1")
            .writes("engine.transform3d@1")
            .writes("engine.two_bone_ik@1")
            .writes("engine.animation_parameters@1"),
        controls,
    )?;
    builder.add_system(
        SystemDescriptor::new("lab.root_motion")
            .after("features.animation_blend")
            .before("features.follow_camera")
            .before("features.ui")
            .reads("engine.root_motion_state@1")
            .reads("engine.animation_blend_state@1")
            .reads(engine_physics::CHARACTER_ROOT_MOTION)
            .writes("lab.motion_consumption@1")
            .writes("lab.locomotion_readout@1")
            .writes("engine.transform3d@1"),
        apply_root_motion,
    )?;
    builder.add_system(
        SystemDescriptor::new("lab.collision_readout")
            .after("physics.step")
            .before("features.follow_camera")
            .before("features.ui")
            .reads(engine_physics::CHARACTER_MOTION)
            .reads(engine_physics::CHARACTER_MOTOR)
            .writes("lab.collision_readout@1"),
        update_collision_readout,
    )?;
    Ok(builder)
}

/// Visual lab actors consume translation and yaw once per tick in their parent frame.
/// A physical character game would convert world-space intent into its motor's
/// desired movement before physics, then use the collision-resolved transform.
fn apply_root_motion(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Bound rigs inherit the resolved capsule pose. A second direct consumer
    // would bypass collision and double the animation's travel and turn.
    let physical_rigs: BTreeSet<_> = world
        .query::<engine_physics::CharacterRootMotion>()
        .into_iter()
        .map(|id| {
            world
                .get::<engine_physics::CharacterRootMotion>(&id)
                .unwrap()
                .rig
                .clone()
        })
        .collect();
    for id in world.query::<RootMotionState>() {
        if physical_rigs.contains(&id) {
            continue;
        }
        let output = world.get::<RootMotionState>(&id).unwrap();
        if output.sampled_tick != context.tick {
            continue;
        }
        let delta = output.delta;
        let yaw = output.delta_yaw;
        let last = world
            .get::<MotionConsumption>(&id)
            .and_then(|state| state.last_consumed_tick);
        let proposed = engine_features::root_motion_parent_transform(world, &id, last)?;
        *world
            .get_mut::<Transform>(&id)
            .ok_or("Lab rig needs Transform")? = proposed.clone();
        world.insert(
            &id,
            MotionConsumption {
                last_consumed_tick: Some(context.tick),
            },
        )?;
        if world.get::<DirectionalActor>(&id).is_some() {
            update_locomotion_readout(world, &id, &proposed, delta, yaw)?;
        }
    }
    Ok(())
}

fn update_collision_readout(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<engine_physics::CharacterRootMotion>() {
        let motion = world
            .get::<engine_physics::CharacterMotion>(&id)
            .ok_or("Missing displacement motor")?;
        let receipt = motion
            .receipt
            .as_ref()
            .ok_or("Missing completed character movement")?;
        let motor = world
            .get::<engine_physics::CharacterMotor>(&id)
            .ok_or("Missing character motor")?;
        let motion_text = format!(
            "Requested X {:+.3} Z {:+.3} | actual X {:+.3} Z {:+.3} | shortfall {}",
            receipt.requested_displacement[0],
            receipt.requested_displacement[2],
            receipt.applied_displacement[0],
            receipt.applied_displacement[2],
            receipt.blocked,
        );
        let support_text = format!(
            "Position [{:+.2}, {:+.2}, {:+.2}] | grounded {} | vertical {:+.2} m/s | turn {:+.3} rad/tick",
            receipt.end_translation[0],
            receipt.end_translation[1],
            receipt.end_translation[2],
            motor.grounded,
            motor.vertical_velocity,
            receipt.delta_yaw,
        );
        let readout = world
            .resource_mut::<CollisionReadout>()
            .ok_or("Missing collision readout")?;
        readout.motion = motion_text;
        readout.support = support_text;
    }
    Ok(())
}

fn update_locomotion_readout(
    world: &mut EngineWorld,
    id: &str,
    pose: &Transform,
    delta: [f32; 3],
    yaw: f32,
) -> Result<(), String> {
    let graph = world
        .get::<engine_features::AnimationBlendState>(id)
        .ok_or("Directional actor needs sampled blend state")?;
    let weights = graph
        .weights
        .get("direction")
        .ok_or("Directional actor needs direction weights")?;
    let weight = |name: &str| weights.get(name).copied().unwrap_or(0.);
    let weight_text = format!(
        "Weights: idle {:.2}  forward {:.2}  back {:.2}  left {:.2}  right {:.2}",
        weight("idle"),
        weight("forward"),
        weight("back"),
        weight("left"),
        weight("right"),
    );
    let readout = world
        .resource_mut::<LocomotionReadout>()
        .ok_or("Missing locomotion readout")?;
    readout.weights = weight_text;
    readout.motion = format!(
        "Position X {:+.2} Z {:+.2}  |  local delta [{:+.3}, {:+.3}]  turn {:+.3} rad/tick",
        pose.translation[0], pose.translation[2], delta[0], delta[2], yaw,
    );
    Ok(())
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let jump_held = context.input.action("lab.jump") > 0.;
    let input = world.resource_mut::<LabInputState>().unwrap();
    let jump_pressed = jump_held && !input.jump_held;
    input.jump_held = jump_held;
    for id in world.ids() {
        if let Some(target) = world.get::<IkTarget>(&id) {
            let [x, y, z] = target.origin;
            world
                .get_mut::<Transform>(&id)
                .ok_or("Lab target needs Transform")?
                .translation = [
                x + context.input.action("lab.target_x"),
                y + context.input.action("lab.target_y") * 0.5,
                z + context.input.action("lab.target_z") * 0.75,
            ];
        }
        if let Some(ik) = world.get_mut::<engine_features::TwoBoneIk>(&id) {
            ik.weight = 1. - context.input.action("lab.ik_bypass");
        }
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
        if let Some(motor) = world.get_mut::<engine_physics::CharacterMotor>(&id) {
            // Animation supplies X/Z; button edges remain explicit game policy.
            motor.jump = jump_pressed;
        }
        let directional = world.get::<DirectionalActor>(&id).is_some();
        if let Some(parameters) = world.get_mut::<AnimationParameters>(&id) {
            if directional {
                for name in ["strafe", "forward", "turn"] {
                    parameters.values.insert(
                        name.into(),
                        AnimationParameter::Number(
                            context.input.action(&format!("lab.{name}")) as f64
                        ),
                    );
                }
            }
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
    if let Some(identity) = option_env!("ENGINE_PROJECT_AUTHORING_ID") {
        builder.set_authoring_identity(identity)?;
    }
    Ok(builder)
}
