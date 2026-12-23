//! `Physics2dTypesPlugin` and `Physics2dPlugin` registration for 2D physics.
use crate::live_guards::{
    character_controller2d_runtime_eligible, character_motor2d_runtime_eligible,
    collider2d_runtime_eligible, navigation_agent2d_runtime_eligible,
    register_scene_validator_declarations, rigid_body2d_runtime_eligible,
    top_down_controller2d_runtime_eligible, top_down_motor2d_runtime_eligible,
};
use crate::{
    BODY_MASS_PROPERTIES, BODY_MOTION_SETTINGS, CHARACTER_CONTROLLER2D, CHARACTER_MOTOR2D,
    CHARACTER_PLATFORM2D, COLLIDER2D, CharacterController2d, CharacterMotor2d, Collider2d,
    JOINT_STATE2D, NAVIGATION_AGENT_STATE2D, NAVIGATION_AGENT2D, NavigationAgent2d,
    NavigationAgentState2d, PHYSICS_JOINT2D, PHYSICS_MATERIAL, PHYSICS2D_SETTINGS, PHYSICS2D_STATE,
    Physics2dSettings, RIGID_BODY2D, RigidBody2d, TILE_COLLIDER2D, TOP_DOWN_CONTROLLER2D,
    TOP_DOWN_MOTOR2D, TopDownController2d, TopDownMotor2d, audio, character, joints, lighting,
    mass_properties, material, motion_settings, navigation2d, particles, perception, platform,
    platformer_navigation, simulation, state, tiles, top_down, types,
};
use engine_core::{EngineBuilder, Plugin, SystemDescriptor};

/// Authoring schemas and cross-component ownership validation, without simulation.
pub struct Physics2dTypesPlugin;

impl Plugin for Physics2dTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        types::register(builder)?;
        builder.enable_runtime_component_validation::<RigidBody2d>(
            RIGID_BODY2D,
            rigid_body2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<RigidBody2d>(RIGID_BODY2D)?;
        builder.enable_runtime_component_hash::<RigidBody2d>(RIGID_BODY2D)?;
        builder.enable_runtime_component_validation::<Collider2d>(
            COLLIDER2D,
            collider2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<Collider2d>(COLLIDER2D)?;
        builder.enable_runtime_component_hash::<Collider2d>(COLLIDER2D)?;
        motion_settings::register(builder)?;
        mass_properties::register(builder)?;
        material::register(builder)?;
        joints::register(builder)?;
        character::register(builder)?;
        builder.enable_runtime_component_validation::<CharacterController2d>(
            CHARACTER_CONTROLLER2D,
            character_controller2d_runtime_eligible,
        )?;
        builder.enable_runtime_component_hash::<CharacterController2d>(CHARACTER_CONTROLLER2D)?;
        builder.enable_runtime_component_validation::<CharacterMotor2d>(
            CHARACTER_MOTOR2D,
            character_motor2d_runtime_eligible,
        )?;
        builder.enable_runtime_component_hash::<CharacterMotor2d>(CHARACTER_MOTOR2D)?;
        top_down::register(builder)?;
        builder.enable_runtime_component_validation::<TopDownController2d>(
            TOP_DOWN_CONTROLLER2D,
            top_down_controller2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<TopDownController2d>(TOP_DOWN_CONTROLLER2D)?;
        builder.enable_runtime_component_hash::<TopDownController2d>(TOP_DOWN_CONTROLLER2D)?;
        builder.enable_runtime_component_validation::<TopDownMotor2d>(
            TOP_DOWN_MOTOR2D,
            top_down_motor2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<TopDownMotor2d>(TOP_DOWN_MOTOR2D)?;
        builder.enable_runtime_component_hash::<TopDownMotor2d>(TOP_DOWN_MOTOR2D)?;
        navigation2d::register(builder)?;
        builder.enable_runtime_component_validation::<NavigationAgent2d>(
            NAVIGATION_AGENT2D,
            navigation_agent2d_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<NavigationAgent2d>(NAVIGATION_AGENT2D)?;
        builder.enable_runtime_component_hash::<NavigationAgent2d>(NAVIGATION_AGENT2D)?;
        builder.set_component_encode_checked::<NavigationAgentState2d>(NAVIGATION_AGENT_STATE2D)?;
        builder
            .enable_runtime_component_hash::<NavigationAgentState2d>(NAVIGATION_AGENT_STATE2D)?;
        platformer_navigation::register(builder)?;
        tiles::register(builder)?;
        platform::register(builder)?;
        lighting::register(builder)?;
        register_scene_validator_declarations(builder)?;
        Ok(())
    }
}

/// Fixed60Hz dedicated 2D solver. Install once; mutate bodies before physics2d.step.
pub struct Physics2dPlugin;

impl Plugin for Physics2dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        Physics2dTypesPlugin.build(builder)?;
        engine_core::body_controls::register_body_controls::<2>(builder)?;
        engine_core::kinematic_commands::register_kinematic_commands::<2>(builder)?;
        engine_core::kinematic_batches::register::<2>(builder)?;
        engine_core::body_influences::register_body_influences::<2>(builder)?;
        engine_core::collision_exceptions::register_collision_exceptions::<2>(builder)?;
        audio::register(builder)?;
        perception::register(builder)?;
        particles::register(builder)?;
        builder.register_resource(
            PHYSICS2D_STATE,
            state::PhysicsState::default(),
            state::validate,
        )?;
        builder.register_resource_clock_fields::<state::PhysicsState>(
            PHYSICS2D_STATE,
            engine_core::ClockFields::new(&["/links/*/top_down_motor/receipt/tick"]),
        )?;
        builder.register_resource(
            PHYSICS2D_SETTINGS,
            Physics2dSettings::default(),
            types::validate_settings,
        )?;
        let chunks = builder.catalog()["startup"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "features.chunks.initialize")
            });
        let initialize_descriptor = SystemDescriptor::new("physics2d.initialize")
            .reads(BODY_MASS_PROPERTIES)
            .reads(PHYSICS_MATERIAL)
            .reads(PHYSICS_JOINT2D)
            .writes(JOINT_STATE2D)
            .reads(COLLIDER2D)
            .reads(TILE_COLLIDER2D)
            .reads(TOP_DOWN_CONTROLLER2D)
            .writes(TOP_DOWN_MOTOR2D)
            .reads(CHARACTER_CONTROLLER2D)
            .reads(CHARACTER_PLATFORM2D)
            .writes(CHARACTER_MOTOR2D)
            .reads(PHYSICS2D_SETTINGS)
            .writes(RIGID_BODY2D)
            .writes("engine.transform3d@1")
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<2>())
            .writes(PHYSICS2D_STATE);
        builder.add_startup_system(
            if chunks {
                initialize_descriptor.after("features.chunks.initialize")
            } else {
                initialize_descriptor
            },
            simulation::initialize,
        )?;
        let mut step_descriptor = SystemDescriptor::new("physics2d.step")
            .reads(BODY_MOTION_SETTINGS)
            .reads(BODY_MASS_PROPERTIES)
            .reads(PHYSICS_MATERIAL)
            .writes(engine_core::body_controls::body_controls_name::<2>())
            .writes(engine_core::kinematic_commands::kinematic_commands_name::<2>())
            .writes(engine_core::kinematic_batches::kinematic_batches_name::<2>())
            .writes(engine_core::body_influences::body_influences_name::<2>())
            .reads(PHYSICS_JOINT2D)
            .writes(JOINT_STATE2D)
            .reads(COLLIDER2D)
            .reads(TILE_COLLIDER2D)
            .reads(TOP_DOWN_CONTROLLER2D)
            .writes(TOP_DOWN_MOTOR2D)
            .reads(CHARACTER_CONTROLLER2D)
            .reads(CHARACTER_PLATFORM2D)
            .writes(CHARACTER_MOTOR2D)
            .reads(PHYSICS2D_SETTINGS)
            .writes(RIGID_BODY2D)
            .writes("engine.transform3d@1")
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<2>())
            .writes(PHYSICS2D_STATE);
        if builder.has_tick_system("features.behavior") {
            step_descriptor = step_descriptor.after("features.behavior");
        }
        // Features can be installed first. Trail samples must observe the
        // completed physical transform regardless of plugin registration order.
        if builder.has_tick_system("features.trails") {
            step_descriptor = step_descriptor.before("features.trails");
        }
        if chunks {
            step_descriptor = step_descriptor.after("features.chunks");
        }
        if builder.has_tick_system("features.particles") {
            step_descriptor = step_descriptor.before("features.particles");
        }
        // Ordinary constraints sample completed movement, in either plugin order.
        if builder.has_tick_system("features.transform_constraints") {
            step_descriptor = step_descriptor.before("features.transform_constraints");
        }
        builder.add_system(step_descriptor, simulation::step)?;
        let reconcile_descriptor = SystemDescriptor::new("physics2d.reconcile")
            .reads(RIGID_BODY2D)
            .reads(COLLIDER2D)
            .reads(TILE_COLLIDER2D)
            .reads(PHYSICS_JOINT2D)
            .writes(JOINT_STATE2D)
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<2>())
            .writes(PHYSICS2D_STATE);
        builder.add_reconcile_system(
            if chunks {
                reconcile_descriptor.after("features.chunks.reconcile")
            } else {
                reconcile_descriptor
            },
            simulation::reconcile_layers,
        )?;
        builder.add_restore_validator(state::validate_restored);
        Ok(())
    }
}
