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
        let physics = builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "physics.step"));
        let mut animation = SystemDescriptor::new("features.animation")
            .reads(ANIMATION)
            .writes(ANIMATION_STATE)
            .writes("engine.transform3d@1")
            .writes("engine.material@1");
        if physics {
            animation = animation.before("physics.step");
        }
        builder.add_system(
            SystemDescriptor::new("features.paths")
                .reads(SPATIAL_PATH)
                .reads(PATH_FOLLOWER)
                .writes(PATH_FOLLOWER_STATE)
                .writes("engine.path_cache@1"),
            paths::update,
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
        builder.add_system(animation, animation::update)?;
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
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "physics2d.step")
            })
        {
            sequencing = sequencing.before("physics2d.step");
        }
        builder.add_system(sequencing, sequence::update)?;
        builder.add_system(
            SystemDescriptor::new("features.morph_animation")
                .reads(MORPH_ANIMATION)
                .writes(MORPH_ANIMATION_STATE)
                .writes(engine_core::MORPH_WEIGHTS),
            morph_animation::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.animation_machine")
                .before("features.rig")
                .reads(ANIMATION_MACHINE)
                .reads(ANIMATION_PARAMETERS)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(ANIMATION_MACHINE_STATE)
                .writes(RIG_STATE)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes("engine.transform3d@1"),
            animation_machine::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.animation_blend")
                .writes(ANIMATION_OBSERVATIONS)
                .after("features.animation")
                .before("features.rig")
                .reads(ANIMATION_BLEND_GRAPH)
                .reads(ANIMATION_CONTROLLER)
                .reads(ANIMATION_PARAMETERS)
                .reads(RIG)
                .reads(JOINT)
                .reads(ROOT_MOTION)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(ROOT_MOTION_STATE)
                .writes("engine.transform3d@1"),
            animation_blend::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.rig")
                .writes(ANIMATION_OBSERVATIONS)
                .after("features.animation")
                .reads(RIG)
                .reads(JOINT)
                .writes(RIG_STATE)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes("engine.transform3d@1"),
            rig::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.motion_warp")
                .after("features.rig")
                .after("features.animation_blend")
                .reads(MOTION_WARP)
                .reads(ROOT_MOTION_STATE)
                .reads("engine.transform3d@1")
                .writes(MOTION_WARP_STATE),
            motion_warp::update,
        )?;
        let mut camera = SystemDescriptor::new("features.follow_camera")
            .after("features.rig")
            .reads(FOLLOW_CAMERA)
            .reads("engine.transform3d@1")
            .writes(FOLLOW_CAMERA_STATE);
        if physics {
            camera = camera.after("physics.step");
        }
        builder.add_system(camera, camera::update)?;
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
            if builder.catalog()["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|s| s["name"] == step))
            {
                constraints = constraints.after(step);
            }
        }
        builder.add_system(constraints, transform_constraints::update)?;
        builder.add_system(
            SystemDescriptor::new("features.audio")
                .reads(AUDIO_SOURCE)
                .writes(AUDIO_STATE),
            audio::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.audio_mixer")
                .reads(AUDIO_MIXER)
                .writes(AUDIO_MIXER_STATE),
            audio_mixer::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui_drag").before("features.ui"),
            ui_drag::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui_widgets")
                .before("features.ui")
                .reads(UI_WIDGET)
                .writes(UI_WIDGET_STATE),
            ui_widgets::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui_locale")
                .before("features.ui")
                .reads(UI_LOCALE)
                .writes(UI_LOCALE_STATE),
            ui_locale::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui")
                .reads(UI)
                .writes(UI_STATE),
            ui::update,
        )?;
        let mut particles = SystemDescriptor::new("features.particles")
            .after("features.rig")
            .reads(PARTICLE_EMITTER)
            .reads("engine.transform3d@1")
            .writes(PARTICLE_STATE);
        if physics {
            particles = particles.after("physics.step");
        }
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "physics2d.step"))
        {
            particles = particles.after("physics2d.step");
        }
        builder.add_system(particles, particles::update)?;
        builder.add_system(
            SystemDescriptor::new("features.gpu_particles")
                .after("features.particles")
                .reads(engine_model::gpu_particles::GPU_PARTICLE_EMITTER)
                .reads("engine.transform3d@1")
                .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE),
            gpu_particles::update,
        )?;
        // Trail history observes completed pose and movement. Reciprocal edges
        // in each physics plugin cover the opposite plugin installation order.
        let mut trails = SystemDescriptor::new("features.trails")
            .after("features.rig")
            .after("features.animation_blend")
            .after("features.sequence")
            .reads(TRAIL_EMITTER)
            .reads("engine.transform3d@1")
            .writes(TRAIL_STATE);
        for step in ["physics.step", "physics2d.step"] {
            if builder.catalog()["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|system| system["name"] == step))
            {
                trails = trails.after(step);
            }
        }
        builder.add_system(trails, trails::update)?;
        builder.add_system(
            SystemDescriptor::new("features.sprite_animation")
                .writes(ANIMATION_OBSERVATIONS)
                .reads(SPRITE_ANIMATION)
                .writes(SPRITE_ANIMATION_STATE),
            sprite_animation::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.tile_animation")
                .reads(LEVEL_MAP)
                .writes(TILE_ANIMATION_STATE),
            tile_animation::update,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("features.reconcile")
                .writes(PATH_FOLLOWER_STATE)
                .writes(TRANSFORM_CONSTRAINT_STATE)
                .writes("engine.path_cache@1")
                .writes(ANIMATION_OBSERVATIONS)
                .writes(RIG_STATE)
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
        builder.add_restore_validator(validate_world);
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
    animation::validate_world(world)?;
    morph_animation::validate_world(world)?;
    rig::validate_world(world)?;
    animation_machine::validate_world(world)?;
    animation_blend::validate_world(world)?;
    animation_controller::validate_world(world)?;
    root_motion::validate_world(world)?;
    motion_warp::validate_world(world)?;
    ik::validate_world(world)?;
    camera::validate_world(world)?;
    audio::validate_world(world)?;
    audio_mixer::validate_world(world)?;
    particles::validate_world(world)?;
    gpu_particles::validate_world(world)?;
    trails::validate_world(world)?;
    sprite_animation::validate_world(world)?;
    tile_animation::validate_world(world)?;
    behavior_animation::validate_world(world)?;
    ui_widgets::validate_world(world)?;
    ui_drag::validate_world(world)?;
    ui_popup::validate_world(world)?;
    ui_locale::validate_world(world)?;
    ui::validate_actions(world)?;
    ui_control::validate_actions(world)
}

/// Admission of a closed entity fragment must not advance or resample retained
/// clocks/poses. New entities acquire the same initial state as fresh startup;
/// their one-time sprite entry events are part of successful admission.
fn reconcile(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    paths::initialize(world)?;
    ui_widgets::initialize(world)?;
    ui_drag::initialize(world)?;
    ui_locale::initialize(world)?;
    ui::validate_actions(world)?;
    ui_control::validate_actions(world)?;
    animation::initialize(world, context)?;
    morph_animation::initialize(world, context)?;
    rig::initialize(world, context)?;
    animation_machine::initialize(world)?;
    animation_blend::initialize(world)?;
    animation_controller::initialize(world)?;
    motion_warp::initialize(world)?;
    sequence::initialize(world, context)?;
    transform_constraints::initialize(world)?;
    camera::initialize(world, context)?;
    audio::initialize(world, context)?;
    audio_mixer::initialize(world, context)?;
    particles::initialize(world, context)?;
    gpu_particles::initialize(world, context)?;
    trails::initialize(world, context)?;
    sprite_animation::initialize(world, context)?;
    tile_animation::initialize(world, context)?;
    for id in world.query::<UiElement>() {
        if world.get::<UiState>(&id).is_some() {
            continue;
        }
        let element = world.get::<UiElement>(&id).unwrap().clone();
        let resource = element
            .binding
            .as_ref()
            .map(|binding| world.resource_json(&binding.resource))
            .transpose()?;
        world.insert(
            &id,
            UiState {
                text: ui_locale::world_localization(world, &id)?.map_or_else(
                    || ui::resolve_ui_text(&element, resource.as_ref()),
                    |report| Ok(report.text),
                )?,
                visible: element.visible,
            },
        )?;
    }
    Ok(())
}
