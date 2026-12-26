//! Assemble the default schedule and complete-world validation in original order.
use crate::*;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};

impl Plugin for FeaturesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(FeaturesTypesPlugin)?;
        runtime_tweens::install(builder)?;
        chunked_tiles::install(builder)?;
        terrain::stream::install(builder)?;
        background::install(builder)?;
        builder.add_startup_system(
            SystemDescriptor::new("features.initialize")
                .writes(ANIMATION_OBSERVATIONS)
                .writes(PATH_FOLLOWER_STATE)
                .writes(TRANSFORM_CONSTRAINT_STATE)
                .writes("engine.path_cache@1")
                .writes(ANIMATION_STATE)
                .writes(PARTICLE_STATE)
                .writes(TRAIL_STATE)
                .writes(SPRITE_ANIMATION_STATE)
                .writes(TILE_ANIMATION_STATE)
                .writes(AUDIO_STATE)
                .writes(AUDIO_MIXER_STATE)
                .writes(RIG_STATE)
                .reads(ANIMATION_LOD)
                .reads(ANIMATION_LOD_FOCUS)
                .writes(ANIMATION_LOD_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(ROOT_MOTION_STATE)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOLLOW_CAMERA_STATE),
            initialize,
        )?;
        let physics = builder.has_tick_system("physics.step");
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.paths")
                .reads(engine_core::system_access::ENTITIES)
                .reads(SPATIAL_PATH)
                .reads(PATH_FOLLOWER)
                .writes(PATH_FOLLOWER_STATE)
                .writes("engine.path_cache@1"),
            paths::is_active,
            paths::update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.path_transform")
                .after("features.paths")
                .before("features.animation")
                .before("features.follow_camera")
                .before("features.trails")
                .reads(engine_core::system_access::ENTITIES)
                .reads(PATH_FOLLOWER_STATE)
                .reads(PATH_FOLLOWER)
                .reads(SPATIAL_PATH)
                .reads("engine.path_cache@1")
                .reads(PATH_TRANSFORM)
                .reads("engine.body@1")
                .reads(RIG)
                .reads(JOINT)
                .reads(ANIMATION)
                .reads(sequence::SEQUENCE)
                .writes("engine.transform3d@1"),
            |w, ctx| ctx.dt > 0. && w.has_component_type::<PathTransform>(),
            paths::transform::update_parallel,
        )?;
        for name in paths::transform::EXTRA_PHYSICAL {
            builder.add_optional_system_read("features.path_transform", *name)?;
        }
        super::animation_bundle::install_system(builder, physics)?;
        let mut sequencing = SystemDescriptor::new("features.sequence")
            .before("features.animation")
            .before("features.follow_camera")
            .before("features.audio")
            .before("features.audio_mixer")
            .before("features.particles")
            .before("features.trails")
            .before("features.gpu_particles")
            .before("features.ui")
            .reads(engine_core::system_access::ENTITIES)
            .reads(sequence::SEQUENCE)
            .reads(AUDIO_MIXER)
            .reads(PARTICLE_EMITTER)
            .reads(engine_model::gpu_particles::GPU_PARTICLE_EMITTER)
            .reads(TRAIL_EMITTER)
            .writes(sequence::SEQUENCE_STATE)
            .writes(AUDIO_MIXER_STATE)
            .writes(sequence::SEQUENCE_CUES)
            .writes(PARTICLE_STATE)
            .writes(TRAIL_STATE)
            .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE);
        let target_registry = builder
            .extension::<sequence_targets::SequenceTargetRegistry>()
            .ok_or("Missing sequence target registry")?
            .clone();
        let target_components = target_registry
            .descriptors()
            .into_iter()
            .map(|target| target.component)
            .collect::<std::collections::BTreeSet<_>>();
        if builder.has_tick_system("physics2d.step") {
            sequencing = sequencing.before("physics2d.step");
        }
        builder.add_parallel_write_system_when(
            sequencing,
            |w, _| w.has_component_type::<sequence::Sequence>(),
            sequence::update_parallel,
        )?;
        for component in &target_components {
            builder.add_optional_system_write("features.sequence", component)?;
        }
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.morph_animation")
                .reads(MORPH_ANIMATION)
                .writes(MORPH_ANIMATION_STATE)
                .writes(engine_core::MORPH_WEIGHTS),
            |w, _| w.has_component_type::<MorphAnimation>(),
            engine_animation::__animation_internal::morph_animation_update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.animation_machine")
                .before("features.rig")
                .reads(engine_core::system_access::ENTITIES)
                .reads(ANIMATION_MACHINE)
                .reads(ANIMATION_PARAMETERS)
                .reads(RIG)
                .reads(JOINT)
                .reads(ANIMATION_BLEND_GRAPH)
                .reads(ANIMATION_CONTROLLER)
                .reads(ANIMATION_LOD_STATE)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .reads(FOOT_PLANT)
                .reads(FOOT_PLANT_SURFACE)
                .reads(JOINT_CONSTRAINT)
                .writes(ANIMATION_MACHINE_STATE)
                .writes(RIG_STATE)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOOT_PLANT_STATE)
                .writes(JOINT_CONSTRAINT_STATE)
                .writes("engine.transform3d@1"),
            |w, _| w.has_component_type::<AnimationMachine>(),
            engine_animation::__animation_internal::animation_machine_update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.animation_blend")
                .writes(ANIMATION_OBSERVATIONS)
                .after("features.animation")
                .before("features.rig")
                .reads(engine_core::system_access::ENTITIES)
                .reads(ANIMATION_BLEND_GRAPH)
                .reads(ANIMATION_CONTROLLER)
                .reads(ANIMATION_PARAMETERS)
                .reads(ANIMATION_MACHINE)
                .reads(ANIMATION_MACHINE_STATE)
                .reads(RIG)
                .reads(RIG_STATE)
                .reads(ANIMATION_LOD_STATE)
                .reads(JOINT)
                .reads(ROOT_MOTION)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .reads(FOOT_PLANT)
                .reads(FOOT_PLANT_SURFACE)
                .reads(JOINT_CONSTRAINT)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOOT_PLANT_STATE)
                .writes(JOINT_CONSTRAINT_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(ROOT_MOTION_STATE)
                .writes("engine.transform3d@1"),
            |w, _| {
                w.has_component_type::<AnimationBlendGraph>()
                    || w.has_component_type::<AnimationController>()
            },
            engine_animation::__animation_internal::animation_blend_update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.rig")
                .writes(ANIMATION_OBSERVATIONS)
                .after("features.animation")
                .reads(engine_core::system_access::ENTITIES)
                .reads(RIG)
                .reads(JOINT)
                .reads(ANIMATION_LOD)
                .reads(ANIMATION_LOD_FOCUS)
                .reads(ANIMATION_BLEND_GRAPH)
                .reads(ANIMATION_CONTROLLER)
                .writes(RIG_STATE)
                .writes(ANIMATION_LOD_STATE)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .reads(FOOT_PLANT)
                .reads(FOOT_PLANT_SURFACE)
                .reads(JOINT_CONSTRAINT)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOOT_PLANT_STATE)
                .writes(JOINT_CONSTRAINT_STATE)
                .writes("engine.transform3d@1"),
            |w, _| w.has_component_type::<Rig>(),
            engine_animation::__animation_internal::rig_update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.motion_warp")
                .after("features.rig")
                .after("features.animation_blend")
                .reads(engine_core::system_access::ENTITIES)
                .reads(MOTION_WARP)
                .reads(ROOT_MOTION_STATE)
                .reads("engine.transform3d@1")
                .reads(JOINT)
                .writes(MOTION_WARP_STATE),
            |w, _| w.has_component_type::<MotionWarp>(),
            engine_animation::__animation_internal::motion_warp_update_parallel,
        )?;
        let mut camera = SystemDescriptor::new("features.follow_camera")
            .after("features.rig")
            .reads(engine_core::system_access::ENTITIES)
            .reads(FOLLOW_CAMERA)
            .reads("engine.transform3d@1")
            .writes(FOLLOW_CAMERA_STATE);
        if physics {
            camera = camera.after("physics.step");
        }
        builder.add_parallel_write_system_when(
            camera,
            |w, _| w.has_component_type::<FollowCamera>(),
            camera::update_parallel,
        )?;
        let mut constraints = SystemDescriptor::new("features.transform_constraints")
            .after("features.animation")
            .after("features.animation_blend")
            .after("features.rig")
            .after("features.sequence")
            .after("features.tweens")
            .after("features.path_transform")
            .before("features.follow_camera")
            .before("features.trails")
            .before("features.particles")
            .reads(engine_core::system_access::ENTITIES)
            .reads(TRANSFORM_CONSTRAINT)
            .reads("engine.body@1")
            .reads(RIG)
            .reads(JOINT)
            .reads(PATH_TRANSFORM)
            .reads(ANIMATION)
            .reads(sequence::SEQUENCE)
            .reads(runtime_tweens::RUNTIME_TWEENS)
            .reads(UI_LAYOUT)
            .writes(TRANSFORM_CONSTRAINT_STATE)
            .writes("engine.transform3d@1");
        for step in ["physics.step", "physics2d.step"] {
            if builder.has_tick_system(step) {
                constraints = constraints.after(step);
            }
        }
        if target_registry.all_builtin_ownership() {
            builder.add_parallel_write_system_when(
                constraints,
                |w, ctx| ctx.dt > 0. && w.has_component_type::<TransformConstraint>(),
                transform_constraints::update_parallel,
            )?;
            for component in &target_components {
                builder.add_optional_system_read("features.transform_constraints", component)?;
            }
            for name in transform_constraints::EXTRA_PHYSICAL {
                builder.add_optional_system_read("features.transform_constraints", *name)?;
            }
        } else {
            builder.add_system(constraints, transform_constraints::update)?;
        }
        super::audio_bundle::install_systems(builder)?;
        super::ui_bundle::install_systems(builder)?;
        let mut particles = SystemDescriptor::new("features.particles")
            .after("features.rig")
            .reads(engine_core::system_access::ENTITIES)
            .reads(PARTICLE_EMITTER)
            .reads("engine.transform3d@1")
            .writes(PARTICLE_STATE);
        if physics {
            particles = particles.after("physics.step");
        }
        if builder.has_tick_system("physics2d.step") {
            particles = particles.after("physics2d.step");
        }
        builder.add_parallel_write_system_when(
            particles,
            engine_particles::__particles_internal::particles_is_active,
            engine_particles::__particles_internal::particles_update_parallel,
        )?;
        builder.add_optional_system_read("features.particles", "engine.physics.state@1")?;
        builder.add_optional_system_read("features.particles", "engine.physics2d.state@1")?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.gpu_particles")
                .after("features.particles")
                .reads(engine_core::system_access::ENTITIES)
                .reads(engine_model::gpu_particles::GPU_PARTICLE_EMITTER)
                .reads("engine.transform3d@1")
                .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE),
            |w, _| {
                w.has_component_type::<gpu_particles::GpuParticleEmitter>()
                    || w.has_component_type::<gpu_particles::GpuParticleState>()
            },
            engine_particles::__particles_internal::gpu_particles_update_parallel,
        )?;
        // Trail history observes completed pose and movement. Reciprocal edges
        // in each physics plugin cover the opposite plugin installation order.
        let mut trails = SystemDescriptor::new("features.trails")
            .after("features.rig")
            .after("features.animation_blend")
            .after("features.sequence")
            .reads(engine_core::system_access::ENTITIES)
            .reads(TRAIL_EMITTER)
            .reads("engine.transform3d@1")
            .reads(PARTICLE_EMITTER)
            .writes(TRAIL_STATE);
        for step in ["physics.step", "physics2d.step"] {
            if builder.has_tick_system(step) {
                trails = trails.after(step);
            }
        }
        builder.add_parallel_write_system_when(
            trails,
            |w, _| w.has_component_type::<TrailEmitter>() || w.has_component_type::<TrailState>(),
            engine_particles::__particles_internal::trails_update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.sprite_animation")
                .reads(engine_core::system_access::ENTITIES)
                .writes(ANIMATION_OBSERVATIONS)
                .reads(SPRITE_ANIMATION)
                .writes(SPRITE_ANIMATION_STATE),
            |w, _| w.has_component_type::<SpriteAnimation>(),
            engine_animation::__animation_internal::sprite_animation_update_parallel,
        )?;
        builder.add_parallel_write_system_when(
            SystemDescriptor::new("features.tile_animation")
                .reads(LEVEL_MAP)
                .writes(TILE_ANIMATION_STATE),
            |w, _| {
                w.has_component_type::<LevelMap>() || w.has_component_type::<TileAnimationState>()
            },
            tile_animation::update_parallel,
        )?;
        camera_shake2d::install(builder)?;
        camera_shake3d::install(builder)?;
        builder.add_reconcile_system(
            SystemDescriptor::new("features.reconcile")
                .writes(PATH_FOLLOWER_STATE)
                .writes(TRANSFORM_CONSTRAINT_STATE)
                .writes("engine.path_cache@1")
                .writes(ANIMATION_OBSERVATIONS)
                .reads(ANIMATION_LOD)
                .reads(ANIMATION_LOD_FOCUS)
                .writes(RIG_STATE)
                .writes(ANIMATION_LOD_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(MORPH_ANIMATION_STATE)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOOT_PLANT_STATE)
                .writes(JOINT_CONSTRAINT_STATE)
                .writes(SPRITE_ANIMATION_STATE)
                .writes(TILE_ANIMATION_STATE)
                .writes(PARTICLE_STATE)
                .writes(TRAIL_STATE)
                .writes(AUDIO_STATE)
                .writes(AUDIO_MIXER_STATE)
                .writes(UI_STATE),
            reconcile,
        )?;
        builder.add_plugin(behavior::BehaviorPlugin)?;
        builder.add_named_restore_validator("features.combined", validate_world)?;
        Ok(())
    }
}
fn initialize(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    reconcile(world, context)
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    paths::validate_world(world)?;
    transform_constraints::validate_world(world)?;
    chunked_tiles::validate_world(world)?;
    terrain::stream::validate_world(world)?;
    sequence::validate_world(world)?;
    runtime_tweens::validate_world(world)?;
    engine_animation::__animation_internal::animation_validate_world(world)?;
    engine_animation::__animation_internal::morph_animation_validate_world(world)?;
    engine_animation::__animation_internal::rig_validate_world(world)?;
    engine_animation::__animation_internal::animation_lod_validate_world(world)?;
    engine_animation::__animation_internal::animation_machine_validate_world(world)?;
    engine_animation::__animation_internal::animation_blend_validate_world(world)?;
    engine_animation::__animation_internal::animation_controller_validate_world(world)?;
    engine_animation::__animation_internal::root_motion_validate_world(world)?;
    engine_animation::__animation_internal::motion_warp_validate_world(world)?;
    engine_animation::__animation_internal::ik_validate_world(world)?;
    camera::validate_world(world)?;
    super::audio_bundle::validate_world(world)?;
    engine_particles::__particles_internal::particles_validate_world(world)?;
    engine_particles::__particles_internal::gpu_particles_validate_world(world)?;
    engine_particles::__particles_internal::trails_validate_world(world)?;
    engine_animation::__animation_internal::sprite_animation_validate_world(world)?;
    tile_animation::validate_world(world)?;
    behavior_animation::validate_world(world)?;
    super::ui_bundle::validate_controls(world)?;
    engine_ui::__ui_internal::ui_validate_actions(world)?;
    engine_ui::__ui_internal::ui_focus_validate_actions(world)?;
    input::validate_actions(world)?;
    engine_ui::__ui_internal::ui_control_validate_actions(world)
}

/// Admission of a closed entity fragment must not advance or resample retained
/// clocks/poses. New entities acquire the same initial state as fresh startup;
/// their one-time sprite entry events are part of successful admission.
fn reconcile(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    paths::initialize(world)?;
    super::ui_bundle::initialize_controls(world)?;
    engine_ui::__ui_internal::ui_validate_actions(world)?;
    engine_ui::__ui_internal::ui_focus_validate_actions(world)?;
    input::validate_actions(world)?;
    engine_ui::__ui_internal::ui_control_validate_actions(world)?;
    engine_animation::__animation_internal::animation_initialize(world, context)?;
    engine_animation::__animation_internal::morph_animation_initialize(world, context)?;
    engine_animation::__animation_internal::rig_initialize(world, context)?;
    engine_animation::__animation_internal::animation_machine_initialize(world)?;
    engine_animation::__animation_internal::animation_blend_initialize(world)?;
    engine_animation::__animation_internal::animation_controller_initialize(world)?;
    engine_animation::__animation_internal::motion_warp_initialize(world)?;
    sequence::initialize(world, context)?;
    transform_constraints::initialize(world)?;
    camera::initialize(world, context)?;
    super::audio_bundle::initialize(world, context)?;
    engine_particles::__particles_internal::particles_initialize(world, context)?;
    engine_particles::__particles_internal::gpu_particles_initialize(world, context)?;
    engine_particles::__particles_internal::trails_initialize(world, context)?;
    engine_animation::__animation_internal::sprite_animation_initialize(world, context)?;
    tile_animation::initialize(world, context)?;
    super::ui_bundle::initialize_elements(world)?;
    Ok(())
}

#[cfg(test)]
mod trusted_barrier_tests {
    use super::*;
    use engine_core::{InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn features_plugin_minimizes_trusted_barriers_and_preserves_64_tick_parallel_parity() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let catalog = builder.catalog();
        let tick_systems = catalog["system_access"]["tick"]["systems"]
            .as_array()
            .expect("tick system access list");
        let trusted_names: Vec<&str> = tick_systems
            .iter()
            .filter(|entry| entry["mode"] == "trusted")
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert!(
            trusted_names.is_empty(),
            "Expected 0 Trusted barriers in FeaturesPlugin, got {trusted_names:?}"
        );
        for migrated in [
            "features.behavior",
            "features.path_transform",
            "features.tweens",
            "features.sequence",
            "features.transform_constraints",
            "features.ui",
            "features.chunks",
            "features.particles",
        ] {
            assert!(
                !trusted_names.contains(&migrated),
                "Expected {migrated} to be migrated off Trusted, got trusted={trusted_names:?}"
            );
        }

        // Verify opt-in PerceptionPlugin and RulesPlugin are also migrated off Trusted.
        let mut opt_builder = EngineBuilder::new();
        opt_builder.add_plugin(FeaturesPlugin).unwrap();
        opt_builder.add_plugin(PerceptionPlugin).unwrap();
        opt_builder.add_plugin(RulesPlugin).unwrap();
        let opt_catalog = opt_builder.catalog();
        let opt_trusted: Vec<&str> = opt_catalog["system_access"]["tick"]["systems"]
            .as_array()
            .expect("opt-in tick system access list")
            .iter()
            .filter(|entry| entry["mode"] == "trusted")
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        for migrated in ["features.perception", "features.rules"] {
            assert!(
                !opt_trusted.contains(&migrated),
                "Expected {migrated} to be migrated off Trusted, got trusted={opt_trusted:?}"
            );
        }

        let summary = builder.tick_stage_plan().unwrap().summary();
        assert!(
            summary.parallel_waves >= 6,
            "Expected >= 6 parallel waves, got {summary:?}"
        );
        assert!(
            summary.parallel_systems >= 17,
            "Expected >= 17 systems in parallel waves, got {summary:?}"
        );
        assert!(
            summary.max_wave_width >= 6,
            "Expected max_wave_width >= 6, got {summary:?}"
        );

        const SCENE_ID: &str = "c1000000-0000-4000-8000-000000000000";
        const PATH_ID: &str = "c1000000-0000-4000-8000-000000000001";
        const FOLLOWER_ID: &str = "c1000000-0000-4000-8000-000000000002";
        const CONSTRAINED_ID: &str = "c1000000-0000-4000-8000-000000000003";
        const SEQ_ID: &str = "c1000000-0000-4000-8000-000000000004";
        const SHAPE_ID: &str = "c1000000-0000-4000-8000-000000000005";
        const SHAKE_ID: &str = "c1000000-0000-4000-8000-000000000006";

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Migrated barriers 64-tick parity".into(),
            entities: BTreeMap::from([
                (
                    PATH_ID.into(),
                    EntityDef {
                        label: "Path".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                SPATIAL_PATH.into(),
                                json!({
                                    "points": [
                                        { "position": [0.0, 0.0, 0.0] },
                                        { "position": [4.0, 0.0, 0.0] },
                                        { "position": [4.0, 0.0, 4.0] }
                                    ],
                                    "closed": true
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    FOLLOWER_ID.into(),
                    EntityDef {
                        label: "Follower".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                PATH_FOLLOWER.into(),
                                json!({
                                    "path": PATH_ID,
                                    "speed": 1.5,
                                    "mode": "loop",
                                    "autoplay": true
                                }),
                            ),
                            (PATH_TRANSFORM.into(), json!({})),
                        ]),
                    },
                ),
                (
                    CONSTRAINED_ID.into(),
                    EntityDef {
                        label: "Constrained".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [0.0, 2.0, 0.0],
                                    ..Transform::default()
                                }),
                            ),
                            (
                                TRANSFORM_CONSTRAINT.into(),
                                json!({
                                    "target": FOLLOWER_ID,
                                    "enabled": true,
                                    "weight": 1.0,
                                    "position": {
                                        "offset": [0.0, 2.0, 0.0],
                                        "damping": { "response_seconds": 0.2, "max_speed": 25.0 }
                                    }
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    SHAPE_ID.into(),
                    EntityDef {
                        label: "AnimatedShape".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                "engine.shape@1".into(),
                                json!({
                                    "kind": "box",
                                    "color": [0.1, 0.2, 0.9]
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    SEQ_ID.into(),
                    EntityDef {
                        label: "Sequence".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                sequence::SEQUENCE.into(),
                                json!({
                                    "duration_ticks": 20,
                                    "looped": true,
                                    "autoplay": true,
                                    "tracks": [{
                                        "target": { "entity_id": SHAPE_ID, "property": "shape.color" },
                                        "keys": [
                                            { "tick": 0, "value": { "type": "vec3", "value": [0.1, 0.2, 0.9] } },
                                            { "tick": 10, "value": { "type": "vec3", "value": [0.9, 0.2, 0.1] } },
                                            { "tick": 20, "value": { "type": "vec3", "value": [0.1, 0.2, 0.9] } }
                                        ]
                                    }],
                                    "cues": [{
                                        "tick": 5,
                                        "action": { "kind": "marker", "name": "beat" }
                                    }]
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    SHAKE_ID.into(),
                    EntityDef {
                        label: "Shake3D".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                CAMERA_SHAKE3D.into(),
                                json!({
                                    "trauma": 0.9,
                                    "decay": 0.2,
                                    "max_offset": [0.2, 0.2, 0.2],
                                    "max_angle": 0.02,
                                    "frequency": 15.0,
                                    "seed": 3,
                                    "active": true
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        let build = |parallel: bool| {
            let mut b = EngineBuilder::new().with_parallel_systems(parallel);
            b.add_plugin(FeaturesPlugin).unwrap();
            b.build(scene.clone(), 42).unwrap()
        };
        let mut seq = build(false);
        let mut par = build(true);

        let tween = TweenRequest {
            target: SequenceTarget {
                entity_id: SHAPE_ID.into(),
                property: "transform.translation".into(),
                parameter: None,
            },
            end: SequenceValue::Vec3([2.0, 1.0, 0.5]),
            duration_ticks: 30,
            easing: SequenceEasing::EaseOut,
            conflict: Default::default(),
            clock: Default::default(),
            scope: None,
        };
        seq = seq
            .edited_candidate(|w| {
                start_tween(w, tween.clone())?;
                Ok(())
            })
            .unwrap();
        par = par
            .edited_candidate(|w| {
                start_tween(w, tween)?;
                Ok(())
            })
            .unwrap();

        for tick in 0..64 {
            seq.step(InputState::default()).unwrap();
            par.step(InputState::default()).unwrap();
            assert_eq!(
                seq.state_hash().unwrap(),
                par.state_hash().unwrap(),
                "canonical state_hash diverged at tick {tick}"
            );
        }
        assert_eq!(seq.checkpoint().unwrap(), par.checkpoint().unwrap());
    }
}
