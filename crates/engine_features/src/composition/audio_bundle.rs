//! Audio assembly shares callbacks with the full bundle. Device work remains in
//! hosts; registration never loads assets or implicitly installs physics.
use super::schema::descriptor;
use crate::*;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, EntityDef};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) const MAX_SOURCES: usize = 128;
pub(super) struct AudioSelection;

impl Plugin for AudioTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.model_registry().contains(AUDIO_SOURCE)
            || builder.model_registry().contains(AUDIO_MIXER)
        {
            return Err("Audio already provided; install either focused AudioPlugin/AudioTypesPlugin or the full feature bundle once".into());
        }
        let before = builder
            .model_registry()
            .capture_scene_validator_registrations();
        engine_audio::__audio_internal::mixer_register(builder)?;
        register_sources(builder)?;
        builder.model_registry_mut().register_scene_validator(
            "engine.audio.sources@1",
            |scene| {
                let mut diagnostics = Vec::new();
                let mut count = 0;
                for (id, entity) in &scene.entities {
                    if let Some(source) = entity.components.get(AUDIO_SOURCE) {
                        count += 1;
                        if let Some(diagnostic) =
                            source_dependency(&format!("/entities/{id}/components"), entity, source)
                        {
                            diagnostics.push(diagnostic);
                        }
                    }
                }
                if count > MAX_SOURCES {
                    diagnostics.push(Diagnostic::new(
                        "audio_capacity",
                        "/entities",
                        "At most 128 audio sources",
                    ));
                }
                diagnostics
            },
        )?;
        // The same audited built-in scene readers as the full bundle; none of
        // these authored validators executes game callbacks or physics queries.
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(
                &before,
                &runtime_validation::scene_reads(),
                &BTreeSet::new(),
            )?;
        builder.register_extension("engine.audio.composition@1", json!({
            "provides":"Audio sources, mixer cues/buses/music, listeners, occluders and rooms",
            "requires":["engine_core"],
            "runtime_plugin":"AudioPlugin",
            "optional":"Matching physics query provider for physics occlusion; hosts load declared assets and render resolved intent",
        }), AudioSelection)?;
        Ok(())
    }
}

impl Plugin for AudioPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(AudioTypesPlugin)?;
        builder.add_startup_system(SystemDescriptor::new("audio.initialize"), initialize)?;
        install_systems(builder)?;
        builder.add_reconcile_system(SystemDescriptor::new("audio.reconcile"), initialize)?;
        builder.add_named_restore_validator("features.audio", validate_world)?;
        Ok(())
    }
}

// Kept separate from mixer registration so the full bundle retains its exact
// historical registration positions, catalog and callback ordering.
pub(super) fn register_sources(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AudioSource>(
        AUDIO_SOURCE,
        descriptor(AUDIO_SOURCE),
        validate_audio,
    )?;
    builder.register_component_asset_references(
        AUDIO_SOURCE,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Audio,
            vec![AssetPathSegment::field("asset")],
        )],
    )?;
    builder.register_component::<AudioState>(
        AUDIO_STATE,
        descriptor(AUDIO_STATE),
        validate_audio_state,
    )?;
    Ok(())
}

pub(super) fn source_dependency(
    path: &str,
    entity: &EntityDef,
    source: &Value,
) -> Option<Diagnostic> {
    (source.get("spatial") == Some(&Value::Bool(true))
        && !entity.components.contains_key("engine.transform3d@1"))
    .then(|| {
        Diagnostic::new(
            "audio_dependency",
            path,
            "Spatial audio requires a transform",
        )
    })
}

pub(super) fn install_systems(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.audio")
            .reads(engine_core::system_access::ENTITIES)
            .reads(AUDIO_SOURCE)
            .writes(AUDIO_STATE),
        |w, _| w.has_component_type::<AudioSource>(),
        engine_audio::__audio_internal::audio_update_parallel,
    )?;
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.audio_mixer")
            .reads(engine_core::system_access::ENTITIES)
            .reads(AUDIO_MIXER)
            .writes(AUDIO_MIXER_STATE)
            .writes(engine_audio::AUDIO_SOURCE_CACHE),
        |w, _| w.has_component_type::<AudioMixer>(),
        engine_audio::__audio_internal::mixer_update_parallel,
    )?;
    Ok(())
}
pub(super) fn initialize(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    engine_audio::__audio_internal::audio_initialize(world, context)?;
    engine_audio::__audio_internal::mixer_initialize(world, context)
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    engine_audio::__audio_internal::audio_validate_world(world)?;
    engine_audio::__audio_internal::mixer_validate_world(world)
}
