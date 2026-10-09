//! Narrow document kinds admitted by mixed content transactions. This module
//! never resolves a recipe's source bytes or publishes immutable asset blobs.
use crate::{CliError, project::Project, store::load_scene};
use engine_features::PrefabTemplate;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DocumentKind {
    Scene,
    AssetRecipe,
    Prefab,
}

pub(super) fn kind(path: &str) -> Result<DocumentKind, CliError> {
    if path.ends_with(".scene.json") || path.rsplit('/').next() == Some("scene.json") {
        Ok(DocumentKind::Scene)
    } else if path.starts_with("asset-sources/") && path.ends_with(".asset.json") {
        Ok(DocumentKind::AssetRecipe)
    } else if path.ends_with(".prefab.json") {
        Ok(DocumentKind::Prefab)
    } else {
        Err(CliError::new(
            "invalid_document_path",
            "Expected a scene, asset-sources/*.asset.json recipe, or read-only .prefab.json dependency",
            json!({"path":path}),
        ))
    }
}

pub(super) fn path(project: &Project, relative: &str) -> Result<PathBuf, CliError> {
    kind(relative)?;
    if relative.len() > 1024 {
        return Err(CliError::new(
            "transaction_limit",
            "Document path exceeds 1024 bytes",
            json!({"path":relative}),
        ));
    }
    if relative
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(CliError::new(
            "invalid_document_path",
            "Use canonical relative document paths separated by single slashes",
            json!({"path":relative}),
        ));
    }
    crate::project::confined_path(project.root(), relative, true)
}

pub(super) fn validate_bytes(relative: &str, bytes: &[u8]) -> Result<String, CliError> {
    match kind(relative)? {
        DocumentKind::Scene => Ok(load_scene(bytes.to_vec())?.document_id),
        DocumentKind::AssetRecipe => crate::asset_pipeline::validate_record_bytes(bytes),
        DocumentKind::Prefab => {
            let text = std::str::from_utf8(bytes).map_err(|error| {
                CliError::new(
                    "invalid_prefab",
                    error.to_string(),
                    json!({"path":relative}),
                )
            })?;
            let value = engine_model::parse_unique_json(text, engine_model::MAX_JSON_BYTES)
                .map_err(|error| {
                    CliError::new("invalid_prefab", error, json!({"path":relative}))
                })?;
            let template: PrefabTemplate =
                serde_json::from_value(value).map_err(crate::serialization_error)?;
            if template.entities.is_empty()
                || template.entities.len() > 4095
                || template.entities.values().any(|entity| {
                    entity
                        .components
                        .contains_key(engine_features::PREFAB_INSTANCE)
                })
            {
                return Err(CliError::new(
                    "prefab_template",
                    "Templates require 1..4095 entities and no nested prefab metadata",
                    json!({"path":relative}),
                ));
            }
            load_scene(bytes.to_vec())?;
            Ok(template.id)
        }
    }
}

pub(super) fn encode_writes(
    writes: &BTreeMap<String, Option<Value>>,
) -> Result<BTreeMap<String, Option<Vec<u8>>>, CliError> {
    writes
        .iter()
        .map(|(path, value)| {
            Ok((
                path.clone(),
                value
                    .as_ref()
                    .map(serde_json::to_vec_pretty)
                    .transpose()
                    .map_err(crate::serialization_error)?,
            ))
        })
        .collect()
}
