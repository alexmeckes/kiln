//! Read-only transaction admission for executable change plans. Candidate bytes
//! use the same encoder, validation and receipt bounds as eventual publication.
use super::{DocumentGuard, TransactionRequest, document, journal, validation};
use crate::{CliError, project::Project, query::ProjectObservation};
use engine_model::Scene;
use engine_runtime::session::WorldBundle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Complete pinned source maps, including unchanged prefab and recipe reads.
/// Absence remains explicit so creation and deletion retain their original basis.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreparedChangeOverlay {
    #[serde(with = "source_documents")]
    pub before: BTreeMap<String, Option<Vec<u8>>>,
    #[serde(with = "source_documents")]
    pub after: BTreeMap<String, Option<Vec<u8>>>,
    pub validated_worlds: Value,
}

/// Authored documents are UTF-8 JSON. Strings preserve their exact bytes without
/// expanding each byte into a JSON integer. Old plans used byte arrays; retain
/// their reader so recorded candidates and request receipts stay usable.
mod source_documents {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(
        documents: &BTreeMap<String, Option<Vec<u8>>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let text = documents
            .iter()
            .map(|(path, bytes)| {
                bytes
                    .as_deref()
                    .map(std::str::from_utf8)
                    .transpose()
                    .map(|source| (path, source))
                    .map_err(serde::ser::Error::custom)
            })
            .collect::<Result<BTreeMap<_, _>, S::Error>>()?;
        text.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, Option<Vec<u8>>>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Source {
            Text(String),
            LegacyBytes(Vec<u8>),
        }
        let sources = BTreeMap::<String, Option<Source>>::deserialize(deserializer)?;
        Ok(sources
            .into_iter()
            .map(|(path, source)| {
                (
                    path,
                    source.map(|source| match source {
                        Source::Text(text) => text.into_bytes(),
                        Source::LegacyBytes(bytes) => bytes,
                    }),
                )
            })
            .collect())
    }
}

impl Project {
    /// Call only after application dispatch. This refuses pending recovery and
    /// releases every source lock before the caller starts any game code.
    pub(crate) fn prepare_change_overlay(
        &self,
        validation_catalog: &str,
        read_set: &BTreeMap<String, DocumentGuard>,
        writes: &BTreeMap<String, Option<Scene>>,
        world_roots: &[String],
        observation: &ProjectObservation,
    ) -> Result<PreparedChangeOverlay, CliError> {
        let _guard = self.observation_guard()?;
        // This check includes nonmatching inventory documents and detects newly
        // authored paths; an explicit absent guard may additionally create a scene.
        journal::validate_query_read_set(self, Some(observation), read_set)?;
        for path in writes.keys() {
            validation::scene_path(self, path)?;
        }
        let values = writes
            .iter()
            .map(|(path, scene)| {
                Ok((
                    path.clone(),
                    scene.as_ref().map(crate::wire_value).transpose()?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, CliError>>()?;
        // Reserve the largest legal enclosing transaction metadata, including
        // the original observation. A ready plan must fit its publish request.
        super::validate_request_size(&TransactionRequest::ApplyContent {
            request_id: "\"".repeat(256),
            validation_catalog: validation_catalog.into(),
            read_set: read_set.clone(),
            writes: values.clone(),
            world_roots: world_roots.to_vec(),
            request_context_digest: Some("0".repeat(64)),
            query_observation: Some(observation.clone()),
        })?;
        let documents = validation::stage_observation(
            self,
            validation_catalog,
            read_set,
            document::encode_writes(&values)?,
        )?;
        let validated_worlds = validation::validate_overlay(self, &documents, world_roots)?;
        journal::validate_import_receipt(validation_catalog, &documents, &validated_worlds)?;
        let mut before = BTreeMap::new();
        let mut after = BTreeMap::new();
        for document in documents {
            before.insert(document.path.clone(), document.before);
            after.insert(document.path, document.after);
        }
        Ok(PreparedChangeOverlay {
            before,
            after,
            validated_worlds,
        })
    }
}

/// Parse a runnable scene from pinned sources without consulting current files.
pub(crate) fn pinned_scene(
    documents: &BTreeMap<String, Option<Vec<u8>>>,
    path: &str,
) -> Result<Scene, CliError> {
    if document::kind(path)? != document::DocumentKind::Scene {
        return Err(CliError::new(
            "invalid_scene_path",
            "Evaluation requires a scene document",
            json!({"path":path}),
        ));
    }
    let bytes = documents
        .get(path)
        .and_then(Option::as_ref)
        .ok_or_else(|| {
            CliError::new(
                "change_scene_absent",
                "Evaluation scene is absent from the pinned source map",
                json!({"path":path}),
            )
        })?;
    // Pinned documents passed transaction admission already. Reparse structure
    // only: plugin validators must run inside the experiment's bounded worker,
    // never in its coordinator before the deadline begins.
    let invalid =
        |message: String| CliError::new("change_source_invalid", message, json!({"path":path}));
    let source = std::str::from_utf8(bytes).map_err(|error| invalid(error.to_string()))?;
    let value =
        engine_model::parse_unique_json(source, engine_model::MAX_JSON_BYTES).map_err(invalid)?;
    serde_json::from_value(value).map_err(crate::serialization_error)
}

/// Assemble exactly the world members pinned by the plan. No missing dependency
/// falls back to the filesystem, even if that path happens to exist now.
pub(crate) fn pinned_world(
    documents: &BTreeMap<String, Option<Vec<u8>>>,
    path: &str,
) -> Result<WorldBundle, CliError> {
    let root = pinned_scene(documents, path)?;
    let definition = crate::world::definition(&root)?;
    let mut scenes = BTreeMap::new();
    for entry in definition.scenes.values() {
        scenes.insert(entry.path.clone(), pinned_scene(documents, &entry.path)?);
    }
    // Include the requested root so the shared check can reject a declaration
    // that tries to replace it with another path or omit its identity.
    scenes.insert(path.into(), root);
    validation::world_bundle(path, &scenes)
}

#[cfg(test)]
#[path = "candidate_tests.rs"]
mod tests;
