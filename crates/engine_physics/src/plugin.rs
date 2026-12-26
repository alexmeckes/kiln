//! `PhysicsTypesPlugin` and `PhysicsPlugin` registration for 3D physics.
use crate::live_guards::register_scene_validator_declarations;
use crate::reconcile::{initialize, reconcile_layers};
use crate::simulation::step;
use crate::state::{validate_restored_world, validate_state};
use crate::types::{
    collider_runtime_eligible, rigid_body_runtime_eligible, validate_body, validate_collider,
    validate_settings,
};
use crate::{
    BODY_MASS_PROPERTIES, BODY_MOTION_SETTINGS, CHARACTER_CONTROLLER, CHARACTER_MOTION,
    CHARACTER_MOTOR, CHARACTER_RIDE, COLLIDER, COLLISION_GROUPS, COMPOUND_COLLIDER,
    CONVEX_COLLIDER, Collider, JOINT_STATE, PHYSICS_JOINT, PHYSICS_MATERIAL, PHYSICS_SETTINGS,
    PHYSICS_STATE, PhysicsSettings, PhysicsState, RIGID_BODY, RigidBody, TRIMESH_COLLIDER, audio,
    character, character_frame, character_motion, character_push, character_ride, geometry,
    grounding, joints, mass_properties, material, motion_settings, navigation, particles,
    perception, platform, vehicle,
};
use engine_core::{EngineBuilder, Plugin, SystemDescriptor};
use serde_json::json;

pub struct PhysicsTypesPlugin;

impl Plugin for PhysicsTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        motion_settings::register(builder)?;
        mass_properties::register(builder)?;
        material::register(builder)?;
        builder.register_component::<RigidBody>(
            RIGID_BODY,
            json!({
                "requires": ["engine.transform3d@1", COLLIDER],
                "fields": {
                    "kind": {
                        "type": "string",
                        "enum": ["dynamic", "fixed", "kinematic"]
                    },
                    "mass": {
                        "type": "number",
                        "minimum": 0.001,
                        "maximum": 100000
                    },
                    "restitution": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 1
                    },
                    "friction": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 10
                    },
                    "velocity": {
                        "type": "number_array",
                        "length": 3,
                        "minimum": -1000,
                        "maximum": 1000
                    },
                    "gravity_scale": {
                        "type": "number",
                        "minimum": -10,
                        "maximum": 10
                    }
                }
            }),
            validate_body,
        )?;
        builder.register_component::<Collider>(
            COLLIDER,
            json!({
                "description": "Completed solver contacts include ordinary kinematic/fixed and kinematic/kinematic pairs, including sensors. Pair IDs are ordered by UUID.",
                "requires": ["engine.transform3d@1", RIGID_BODY],
                "fields": {
                    "shape": {
                        "type": "string",
                        "enum": ["box", "sphere", "capsule", "trimesh", "heightfield", "convex_hull", "compound"]
                    },
                    "sensor": {
                        "type": "boolean"
                    }
                }
            }),
            validate_collider,
        )?;
        builder.enable_runtime_component_validation::<RigidBody>(
            RIGID_BODY,
            rigid_body_runtime_eligible,
        )?;
        builder.enable_runtime_component_hash::<RigidBody>(RIGID_BODY)?;
        builder
            .enable_runtime_component_validation::<Collider>(COLLIDER, collider_runtime_eligible)?;
        builder.enable_runtime_component_hash::<Collider>(COLLIDER)?;
        geometry::register(builder)?;
        character::register(builder)?;
        character_frame::register(builder)?;
        character_push::register(builder)?;
        character_ride::register(builder)?;
        platform::register(builder)?;
        vehicle::register(builder)?;
        character_motion::register(builder)?;
        grounding::register_types(builder)?;
        navigation::register(builder)?;
        joints::register(builder)?;
        register_scene_validator_declarations(builder)?;
        Ok(())
    }
}

pub struct PhysicsPlugin;

impl Plugin for PhysicsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        PhysicsTypesPlugin.build(builder)?;
        engine_core::body_controls::register_body_controls::<3>(builder)?;
        engine_core::kinematic_commands::register_kinematic_commands::<3>(builder)?;
        engine_core::kinematic_batches::register::<3>(builder)?;
        engine_core::body_influences::register_body_influences::<3>(builder)?;
        engine_core::collision_exceptions::register_collision_exceptions::<3>(builder)?;
        audio::register(builder)?;
        perception::register(builder)?;
        particles::register(builder)?;
        builder.register_resource(PHYSICS_STATE, PhysicsState::default(), validate_state)?;
        builder.register_resource_fast_merkle_hash::<PhysicsState>(
            PHYSICS_STATE,
            PhysicsState::fast_merkle_hash,
        )?;
        builder.register_resource_clock_fields::<PhysicsState>(
            PHYSICS_STATE,
            engine_core::ClockFields::new(&["/links/*/motion_receipt/tick"]),
        )?;
        builder.register_resource(
            PHYSICS_SETTINGS,
            PhysicsSettings::default(),
            validate_settings,
        )?;
        builder.add_startup_system(
            SystemDescriptor::new("physics.initialize")
                .reads(BODY_MASS_PROPERTIES)
                .reads(PHYSICS_MATERIAL)
                .reads(RIGID_BODY)
                .reads(COLLIDER)
                .reads(TRIMESH_COLLIDER)
                .reads(CONVEX_COLLIDER)
                .reads(COMPOUND_COLLIDER)
                .reads(COLLISION_GROUPS)
                .reads(CHARACTER_CONTROLLER)
                .reads(CHARACTER_MOTOR)
                .reads(CHARACTER_MOTION)
                .reads(PHYSICS_JOINT)
                .writes(JOINT_STATE)
                .writes(engine_core::collision_exceptions::collision_exceptions_name::<3>())
                .writes(PHYSICS_STATE),
            initialize,
        )?;
        let mut step_descriptor = SystemDescriptor::new("physics.step")
            .reads(BODY_MOTION_SETTINGS)
            .reads(BODY_MASS_PROPERTIES)
            .reads(PHYSICS_MATERIAL)
            .writes(engine_core::body_controls::body_controls_name::<3>())
            .writes(engine_core::kinematic_commands::kinematic_commands_name::<3>())
            .writes(engine_core::kinematic_batches::kinematic_batches_name::<3>())
            .writes(engine_core::body_influences::body_influences_name::<3>())
            .reads(PHYSICS_SETTINGS)
            .reads(COLLIDER)
            .reads(TRIMESH_COLLIDER)
            .reads(CONVEX_COLLIDER)
            .reads(COMPOUND_COLLIDER)
            .reads(COLLISION_GROUPS)
            .reads(CHARACTER_CONTROLLER)
            .reads(PHYSICS_JOINT)
            .writes(JOINT_STATE)
            .writes(CHARACTER_MOTOR)
            .writes(CHARACTER_MOTION)
            .writes(CHARACTER_RIDE)
            .writes(RIGID_BODY)
            .writes("engine.transform3d@1")
            .writes(engine_core::collision_exceptions::collision_exceptions_name::<3>())
            .writes(PHYSICS_STATE);
        if builder.has_tick_system("features.behavior") {
            step_descriptor = step_descriptor.after("features.behavior");
        }
        // Features can be installed first. Trail samples must observe the
        // completed physical transform regardless of plugin registration order.
        if builder.has_tick_system("features.trails") {
            step_descriptor = step_descriptor.before("features.trails");
        }
        if builder.has_tick_system("features.particles") {
            step_descriptor = step_descriptor.before("features.particles");
        }
        // Ordinary constraints sample completed movement, in either plugin order.
        if builder.has_tick_system("features.transform_constraints") {
            step_descriptor = step_descriptor.before("features.transform_constraints");
        }
        builder.add_system(step_descriptor, step)?;
        builder.add_reconcile_system(
            SystemDescriptor::new("physics.reconcile")
                .reads(RIGID_BODY)
                .reads(COLLIDER)
                .reads(TRIMESH_COLLIDER)
                .reads(CONVEX_COLLIDER)
                .reads(COMPOUND_COLLIDER)
                .reads(COLLISION_GROUPS)
                .reads(PHYSICS_JOINT)
                .writes(JOINT_STATE)
                .writes(engine_core::collision_exceptions::collision_exceptions_name::<3>())
                .writes(PHYSICS_STATE),
            reconcile_layers,
        )?;
        builder.add_restore_validator(validate_restored_world);
        Ok(())
    }
}
