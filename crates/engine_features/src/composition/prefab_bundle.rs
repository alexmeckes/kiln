//! Prefab links are ordinary components. Resolved entities run under their own plugins.
use crate::{
    MAX_PREFAB_SOURCES, PREFAB_COMPOSITION, PREFAB_INSTANCE, PrefabCompositionLink, PrefabLink,
    PrefabTypesPlugin, validate_prefab_composition_link, validate_prefab_link,
};
use engine_core::{EngineBuilder, Plugin};
use engine_model::{Diagnostic, EntityDef};
use serde_json::{Value, json};

pub(super) struct PrefabSelection;

impl Plugin for PrefabTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.model_registry().contains(PREFAB_INSTANCE)
            || builder.model_registry().contains(PREFAB_COMPOSITION)
        {
            return Err("Prefab metadata already provided; install the full bundle or PrefabTypesPlugin once".into());
        }
        register_types(builder)?;
        let before = builder
            .model_registry()
            .capture_scene_validator_registrations();
        builder.model_registry_mut().register_scene_validator(
            "engine.prefab.anchors@1",
            |scene| {
                let mut errors = Vec::new();
                for (id, entity) in &scene.entities {
                    if entity.components.contains_key(PREFAB_INSTANCE)
                        || entity.components.contains_key(PREFAB_COMPOSITION)
                    {
                        validate_anchor(
                            id,
                            entity,
                            &format!("/entities/{id}/components"),
                            &mut errors,
                        );
                    }
                }
                errors
            },
        )?;
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(
                &before,
                &[PREFAB_INSTANCE.to_owned(), PREFAB_COMPOSITION.to_owned()].into(),
                &Default::default(),
            )?;
        builder.register_extension(
            "engine.prefab.composition_types@1",
            json!({
                "provides":[PREFAB_INSTANCE, PREFAB_COMPOSITION],
                "requires":"Register component owners for the contents of each template",
            }),
            PrefabSelection,
        )?;
        Ok(())
    }
}

pub(super) fn register_types(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<PrefabLink>(PREFAB_INSTANCE,json!({
        "requires": ["engine.transform3d@1"],
        "description": "Persistent anchored prefab metadata; mapping/overrides use stable local template UUIDs.",
        "fields": {
            "template_id": {
                "type": "string",
                "format": "uuid"
            },
            "template_revision": {
                "type": "string",
                "format": "sha256"
            },
            "instance_id": {
                "type": "string",
                "format": "uuid"
            },
            "source": {
                "type": "string_or_null"
            },
            "entity_map": {
                "type": "object"
            },
            "overrides": {
                "type": "array",
                "max_length": 1024
            }
        }
    }),validate_prefab_link)?;
    builder.register_component::<PrefabCompositionLink>(
        PREFAB_COMPOSITION,
        json!({
            "requires":[PREFAB_INSTANCE],
            "description":"Pinned prefab source closure and named parameter intent. Local override identities stay in source space; the prefab link owns expanded entities.",
            "fields":{
                "root":{"type":"object"},
                "dependencies":{"type":"array","max_length":MAX_PREFAB_SOURCES},
                "parameters":{"type":"object"},
                "overrides":{"type":"array","max_length":1024}
            }
        }),
        validate_prefab_composition_link,
    )?;
    Ok(())
}

pub(super) fn validate_anchor(
    id: &str,
    entity: &EntityDef,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) {
    if let Some(value) = entity.components.get(PREFAB_INSTANCE)
        && value.get("instance_id").and_then(Value::as_str) != Some(id)
    {
        errors.push(Diagnostic::new(
            "prefab_anchor_identity",
            path,
            "Prefab instance_id must equal its anchor entity ID",
        ));
    }
    if let Some(value) = entity.components.get(PREFAB_COMPOSITION)
        && let Ok(composition) = <PrefabCompositionLink as serde::Deserialize>::deserialize(value)
        && entity
            .components
            .get(PREFAB_INSTANCE)
            .and_then(|link| link.get("source"))
            .and_then(Value::as_str)
            != Some(composition.root.path.as_str())
    {
        errors.push(Diagnostic::new(
            "prefab_composition_source",
            path,
            "Composition source must match its prefab instance source",
        ));
    }
}
