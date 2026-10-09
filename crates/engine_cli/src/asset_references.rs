//! Selected-application asset resolution shared by admission, inspection and export.
//! The model registry owns path traversal and declaration validation; this layer
//! adds scene addresses and CLI diagnostics, never game-specific field knowledge.
use crate::CliError;
use engine_model::{ComponentRegistry, EntityDef, ResolvedAssetReference, Scene};
use serde_json::json;

pub(crate) const MAX_SCENE_REFERENCES: usize = 10_000;

pub(crate) struct SceneAssetReference {
    pub entity_id: String,
    pub reference: ResolvedAssetReference,
}

pub(crate) fn application_registry() -> Result<ComponentRegistry, CliError> {
    engine_runtime::application_registry().map_err(crate::runtime_error)
}

pub(crate) fn entity_references(
    registry: &ComponentRegistry,
    entity_id: &str,
    entity: &EntityDef,
) -> Result<Vec<ResolvedAssetReference>, CliError> {
    registry
        .entity_asset_references(entity)
        .map_err(|mut diagnostics| {
            let prefix = format!("/entities/{}", escape(entity_id));
            for diagnostic in &mut diagnostics {
                diagnostic.path = format!("{prefix}{}", diagnostic.path);
            }
            CliError::new(
                "invalid_asset_reference",
                "Declared asset references do not satisfy the selected application contract",
                json!({"entity_id":entity_id,"diagnostics":diagnostics}),
            )
        })
}

pub(crate) fn scene_references(
    registry: &ComponentRegistry,
    scene: &Scene,
) -> Result<Vec<SceneAssetReference>, CliError> {
    let mut references = Vec::new();
    for (entity_id, entity) in &scene.entities {
        for reference in entity_references(registry, entity_id, entity)? {
            if references.len() >= MAX_SCENE_REFERENCES {
                return Err(CliError::new(
                    "asset_reference_limit",
                    "Scene asset references exceed the bounded dependency graph",
                    json!({"maximum":MAX_SCENE_REFERENCES,"scene_id":scene.id}),
                ));
            }
            references.push(SceneAssetReference {
                entity_id: entity_id.clone(),
                reference,
            });
        }
    }
    Ok(references)
}

pub(crate) fn reference_details(value: &SceneAssetReference) -> serde_json::Value {
    let reference = &value.reference;
    json!({"entity_id":value.entity_id,"component":reference.component,
        "field":reference.field,"asset_id":reference.asset_id,"expected":reference.kind,
        "path":format!("/entities/{}/components/{}{}",escape(&value.entity_id),escape(&reference.component),reference.field)})
}

fn escape(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}
