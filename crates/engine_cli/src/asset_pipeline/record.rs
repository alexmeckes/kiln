use super::types::{Binding, Importer, RecipeRecord, RecipeSpec};
use crate::{CliError, project::is_asset_id};
use serde_json::json;

pub(super) fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.hyphenated().to_string() == value)
}

pub(super) fn validate_spec(spec: &RecipeSpec) -> Result<(), CliError> {
    if !uuid(&spec.id)
        || spec.label.len() > 128
        || spec.label.chars().any(char::is_control)
        || !is_asset_id(&spec.asset_id)
        || spec.bindings.is_empty()
        || spec.bindings.len() > 256
    {
        return Err(CliError::new(
            "asset_recipe_invalid",
            "Recipe identity, label or binding bounds are invalid",
            json!({"id":spec.id}),
        ));
    }
    source_path(&spec.source_path)?;
    let mut unique = std::collections::BTreeSet::new();
    for binding in &spec.bindings {
        if !unique.insert(engine_core::canonical_hash(binding).map_err(crate::runtime_error)?) {
            return Err(CliError::new(
                "asset_recipe_invalid",
                "Recipe repeats a binding",
                json!({}),
            ));
        }
        match (&spec.importer, binding) {
            (
                Importer::Copy,
                Binding::Reference {
                    entity_id,
                    component,
                    field,
                    ..
                },
            ) if uuid(entity_id)
                && !component.is_empty()
                && field.starts_with('/')
                && field.len() <= 1024 => {}
            (Importer::Character { clips, autoplay }, Binding::Character { root_id, .. })
                if uuid(root_id)
                    && !clips.is_empty()
                    && clips.len() <= 32
                    && autoplay
                        .as_ref()
                        .is_none_or(|name| clips.contains_key(name)) => {}
            _ => {
                return Err(CliError::new(
                    "asset_recipe_invalid",
                    "Importer and binding must match; characters require explicit clip selections",
                    json!({"binding":binding}),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn source_path(path: &str) -> Result<(), CliError> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.starts_with('.'))
        || [
            "assets/",
            "asset-sources/",
            "target/",
            "exports/",
            "test-results/",
            "node_modules/",
        ]
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return Err(CliError::new(
            "asset_source_path",
            "Source must be a canonical project-relative authoring file outside generated assets and engine metadata",
            json!({"path":path}),
        ));
    }
    Ok(())
}

pub(crate) fn parse(bytes: &[u8]) -> Result<RecipeRecord, CliError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| CliError::new("asset_recipe_invalid", error.to_string(), json!({})))?;
    let value = engine_model::parse_unique_json(text, engine_model::MAX_JSON_BYTES)
        .map_err(|error| CliError::new("asset_recipe_invalid", error, json!({})))?;
    let record: RecipeRecord = serde_json::from_value(value).map_err(crate::serialization_error)?;
    validate_spec(&RecipeSpec {
        id: record.id.clone(),
        label: record.label.clone(),
        source_path: record.source_path.clone(),
        asset_id: record.asset_id.clone(),
        importer: record.importer.clone(),
        bindings: record.bindings.clone(),
    })?;
    if record.format != "engine-asset-recipe"
        || record.version != 1
        || record.source_hash != record.asset_id
        || record.generated.len() != record.bindings.len()
    {
        return Err(CliError::new(
            "asset_recipe_invalid",
            "Recipe format, generated baseline or source identity is invalid",
            json!({}),
        ));
    }
    for (binding, baseline) in record.bindings.iter().zip(&record.generated) {
        match binding {
            Binding::Reference { .. } if baseline.as_str() == Some(record.asset_id.as_str()) => {}
            Binding::Character { root_id, .. }
                if baseline
                    .as_object()
                    .is_some_and(|entities| entities.contains_key(root_id)) => {}
            _ => {
                return Err(CliError::new(
                    "asset_recipe_invalid",
                    "Generated baseline does not match its binding",
                    json!({"binding":binding}),
                ));
            }
        }
    }
    Ok(record)
}

/// Default observations omit generated payloads while retaining their identity.
pub(super) fn observation(
    record: &RecipeRecord,
    include_generated: bool,
) -> Result<serde_json::Value, CliError> {
    let mut value = crate::wire_value(record)?;
    if !include_generated {
        value
            .as_object_mut()
            .expect("recipe object")
            .remove("generated");
        value["generated_hash"] =
            json!(engine_core::canonical_hash(&record.generated).map_err(crate::runtime_error)?);
        value["generated_bytes"] = json!(
            serde_json::to_vec(&record.generated)
                .map_err(crate::serialization_error)?
                .len()
        );
    }
    Ok(value)
}
