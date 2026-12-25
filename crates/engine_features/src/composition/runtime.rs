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
        builder.add_system(
            SystemDescriptor::new("features.path_transform")
                .after("features.paths")
                .before("features.animation")
                .before("features.follow_camera")
                .before("features.trails")
                .reads(PATH_FOLLOWER_STATE)
                .reads(PATH_TRANSFORM)
                .writes("engine.transform3d@1"),
            paths::transform::update,
        )?;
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
            .reads(sequence::SEQUENCE)
            .writes(sequence::SEQUENCE_STATE)
            .writes(AUDIO_MIXER_STATE)
            .writes(sequence::SEQUENCE_CUES)
            .writes(PARTICLE_STATE)
            .writes(TRAIL_STATE)
            .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE);
        let target_components = builder
            .extension::<sequence_targets::SequenceTargetRegistry>()
            .ok_or("Missing sequence target registry")?
            .descriptors()
            .into_iter()
            .map(|target| target.component)
            .collect::<std::collections::BTreeSet<_>>();
        for component in target_components {
            sequencing = sequencing.writes(component);
        }
        if builder.has_tick_system("physics2d.step") {
            sequencing = sequencing.before("physics2d.step");
        }
        builder.add_system(sequencing, sequence::update)?;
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
            .reads(TRANSFORM_CONSTRAINT)
            .writes(TRANSFORM_CONSTRAINT_STATE)
            .writes("engine.transform3d@1");
        for step in ["physics.step", "physics2d.step"] {
            if builder.has_tick_system(step) {
                constraints = constraints.after(step);
            }
        }
        builder.add_system(constraints, transform_constraints::update)?;
        super::audio_bundle::install_systems(builder)?;
        super::ui_bundle::install_systems(builder)?;
        let mut particles = SystemDescriptor::new("features.particles")
            .after("features.rig")
            .reads(PARTICLE_EMITTER)
            .reads("engine.transform3d@1")
            .writes(PARTICLE_STATE);
        if physics {
            particles = particles.after("physics.step");
        }
        if builder.has_tick_system("physics2d.step") {
            particles = particles.after("physics2d.step");
        }
        builder.add_system(
            particles,
            engine_particles::__particles_internal::particles_update,
        )?;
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
