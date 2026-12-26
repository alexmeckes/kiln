//! Composition of the authored keyframe player for independent applications.
use super::schema::descriptor;
use crate::{
    ANIMATION, ANIMATION_LOD, ANIMATION_LOD_STATE, ANIMATION_STATE, AnimationClip, AnimationPlugin,
    AnimationProperty, AnimationState, AnimationTypesPlugin, SKELETON_POSE, validate_animation,
    validate_animation_state,
};
use engine_core::{EngineBuilder, Plugin, SystemDescriptor};
use engine_model::{Diagnostic, EntityDef, ValidationContext};
use serde_json::json;

pub(super) struct AnimationSelection;

impl Plugin for AnimationTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.model_registry().contains(ANIMATION)
            || builder.model_registry().contains(ANIMATION_STATE)
            || builder.model_registry().contains(ANIMATION_LOD)
        {
            return Err("Animation clips already provided; install the full bundle or focused animation once".into());
        }
        register_types(builder)?;
        engine_animation::__animation_internal::animation_lod_register(builder)?;
        engine_animation::__animation_internal::skeleton_pose_register(builder)?;
        builder
            .model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "engine.animation_lod.scene@1",
                &[],
                &[],
                Some(&[ANIMATION_LOD]),
            )?;
        let before = builder
            .model_registry()
            .capture_scene_validator_registrations();
        builder
            .model_registry_mut()
            .register_context_scene_validator("engine.animation.targets@1", |context| {
                let mut diagnostics = Vec::new();
                for (id, entity) in &context.scene().entities {
                    if entity.components.contains_key(ANIMATION) {
                        validate_targets(
                            context,
                            id,
                            entity,
                            &format!("/entities/{id}/components"),
                            &mut diagnostics,
                        );
                    }
                }
                diagnostics
            })?;
        // Only clip payloads are decoded. Target keys are inspected for presence.
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(
                &before,
                &[ANIMATION.to_owned()].into(),
                &Default::default(),
            )?;
        builder.register_extension(
            "engine.animation.composition@1",
            json!({
                "provides":[ANIMATION, ANIMATION_STATE, ANIMATION_LOD, ANIMATION_LOD_STATE, SKELETON_POSE],
                "runtime_plugin":"AnimationPlugin",
            }),
            AnimationSelection,
        )?;
        Ok(())
    }
}

impl Plugin for AnimationPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(AnimationTypesPlugin)?;
        builder.add_startup_system(
            SystemDescriptor::new("animation.initialize"),
            engine_animation::__animation_internal::animation_initialize,
        )?;
        let physics = builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "physics.step")
            });
        install_system(builder, physics)?;
        builder.add_reconcile_system(
            SystemDescriptor::new("animation.reconcile"),
            engine_animation::__animation_internal::animation_initialize,
        )?;
        builder.add_restore_validator(
            engine_animation::__animation_internal::animation_validate_world,
        );
        builder.add_restore_validator(
            engine_animation::__animation_internal::animation_lod_validate_world,
        );
        builder.add_restore_validator(
            engine_animation::__animation_internal::skeleton_pose_validate_world,
        );
        Ok(())
    }
}

pub(super) fn register_types(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AnimationClip>(
        ANIMATION,
        descriptor(ANIMATION),
        validate_animation,
    )?;
    builder
        .model_registry_mut()
        .cache_component_decode::<AnimationClip>(ANIMATION)?;
    builder.register_component::<AnimationState>(
        ANIMATION_STATE,
        descriptor(ANIMATION_STATE),
        validate_animation_state,
    )?;
    Ok(())
}

pub(super) fn install_system(builder: &mut EngineBuilder, physics: bool) -> Result<(), String> {
    let mut animation = SystemDescriptor::new("features.animation")
        .reads(engine_core::system_access::ENTITIES)
        .reads(ANIMATION)
        .writes(ANIMATION_STATE)
        .writes("engine.transform3d@1")
        .writes("engine.material@1")
        .writes("engine.shape@1");
    if physics {
        animation = animation.before("physics.step");
    }
    builder.add_parallel_write_system_when(
        animation,
        |w, _| w.has_component_type::<AnimationClip>(),
        engine_animation::__animation_internal::animation_update_parallel,
    )?;
    Ok(())
}

pub(super) fn validate_targets(
    context: &ValidationContext<'_>,
    id: &str,
    entity: &EntityDef,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) {
    // Keep malformed clip diagnostics with component validation. A decoded clip
    // still participates in target checks if its own semantic validation failed.
    if entity.components.contains_key(ANIMATION)
        && let Ok(Some(clip)) = context.decode::<AnimationClip>(id, ANIMATION)
    {
        for track in &clip.tracks {
            let valid = match track.property {
                AnimationProperty::Translation
                | AnimationProperty::Rotation
                | AnimationProperty::Scale => {
                    entity.components.contains_key("engine.transform3d@1")
                }
                AnimationProperty::Color => {
                    entity.components.contains_key("engine.material@1")
                        || entity.components.contains_key("engine.shape@1")
                }
                AnimationProperty::Roughness | AnimationProperty::Metallic => {
                    entity.components.contains_key("engine.material@1")
                }
            };
            if !valid {
                errors.push(Diagnostic::new(
                    "animation_dependency",
                    path,
                    format!(
                        "Animation property {:?} lacks its target component",
                        track.property
                    ),
                ));
            }
        }
    }
}
