//! Shared boundaries for read-only authoring operations. Feature modules retain
//! their own request policies and validation order; this module owns only the
//! observed source identity, host trait, and guarded component-change representation.

use engine_cli_core::{CliError, runtime_error};
use engine_cli_sim::store::{SceneStore, catalog_revision};
use engine_model::Scene;
use serde_json::{Value, json};
use std::any::Any;
use std::path::{Path, PathBuf};

/// Host operations required by scene/content authoring modules.
/// Implemented by `engine_cli::project::Project`.
pub trait AuthoringHost {
    fn root(&self) -> &Path;
    fn scene_path(&self, relative: &str) -> Result<PathBuf, CliError>;
    fn observation_guard(&self) -> Result<Box<dyn Any>, CliError>;
    fn authored_guard(&self) -> Result<Box<dyn Any>, CliError>;
    fn dispatch_read_only(&self, operation: &str, args: Value) -> Option<Result<Value, CliError>>;
    fn dispatch(&self, operation: &str, args: Value) -> Option<Result<Value, CliError>>;
    fn asset_bytes(&self, asset_id: &str) -> Result<Vec<u8>, CliError>;
    fn validate_assets(&self, scene: &Scene) -> Result<(), CliError>;
    fn validate_assets_with(
        &self,
        scene: &Scene,
        read: &dyn Fn(&str) -> Result<Vec<u8>, CliError>,
    ) -> Result<(), CliError>;

    /// Call only after dispatching to the selected application. The project and
    /// scene locks are released before this returns, so no caller can retain a
    /// source lock while running an isolated preview's runtime callbacks.
    fn observe_authoring_scene(&self, scene: &str) -> Result<AuthoringObservation, CliError> {
        let loaded = {
            let _guard = self.observation_guard()?;
            SceneStore::open_for_observation(&self.scene_path(scene)?)?.read_scene_model()?
        };
        Ok(AuthoringObservation {
            model: loaded.model,
            document_id: loaded.document_id,
            document_revision: loaded.document_revision,
            validation_catalog: catalog_revision(),
        })
    }

    /// Keep the authored JSON for source inspection. Feature queries only need
    /// the typed model and its guards and can drop the original value immediately.
    fn observe_authoring_document(
        &self,
        scene: &str,
    ) -> Result<(AuthoringObservation, Value), CliError> {
        let loaded = {
            let _guard = self.observation_guard()?;
            SceneStore::open_for_observation(&self.scene_path(scene)?)?.read_scene()?
        };
        let observation = AuthoringObservation {
            model: loaded.model,
            document_id: loaded.document_id,
            document_revision: loaded.document_revision,
            validation_catalog: catalog_revision(),
        };
        Ok((observation, loaded.value))
    }
}

pub struct AuthoringObservation {
    pub model: Scene,
    pub document_id: String,
    pub document_revision: String,
    pub validation_catalog: String,
}

impl AuthoringObservation {
    pub fn response(&self, path: &str, scope: &str) -> Value {
        json!({
            "path": path,
            "scope": scope,
            "read_only": true,
            "document_id": self.document_id,
            "document_revision": self.document_revision,
            "scene_revision": self.model.revision(),
            "validation_catalog": self.validation_catalog,
        })
    }

    /// Compare only supplied guards; each operation decides whether omission is
    /// allowed. In particular, effect previews without candidates retain their
    /// legacy optional-guard policy. Never substitute a newer guard on conflict.
    pub fn guard_conflict(
        &self,
        document_revision: Option<&str>,
        validation_catalog: Option<&str>,
    ) -> Option<Value> {
        let document_changed =
            document_revision.is_some_and(|expected| expected != self.document_revision);
        let catalog_changed =
            validation_catalog.is_some_and(|expected| expected != self.validation_catalog);
        (document_changed || catalog_changed).then(|| {
            json!({
                "expected_document_revision": document_revision,
                "actual_document_revision": self.document_revision,
                "expected_validation_catalog": validation_catalog,
                "actual_validation_catalog": self.validation_catalog,
            })
        })
    }
}

/// Return exact remove/add operations for a component change. Semantic equality
/// avoids publishing edits caused only by JSON number spelling. Removal carries
/// the original value and precedes addition so ordinary apply/undo guards remain
/// authoritative; this helper never writes a scene or refreshes an observation.
pub fn component_change_operations(
    document_id: &str,
    entity_id: &str,
    component: &str,
    original: Option<&Value>,
    candidate: Option<&Value>,
) -> Result<Vec<Value>, CliError> {
    let semantic_hash = |value: &Value| engine_core::canonical_hash(value).map_err(runtime_error);
    if original.map(semantic_hash).transpose()? == candidate.map(semantic_hash).transpose()? {
        return Ok(Vec::new());
    }
    let mut operations = Vec::new();
    if let Some(original) = original {
        operations.push(json!({
            "op": "component.remove",
            "document_id": document_id,
            "entity_id": entity_id,
            "component": component,
            "expected": original,
        }));
    }
    if let Some(candidate) = candidate {
        operations.push(json!({
            "op": "component.add",
            "document_id": document_id,
            "entity_id": entity_id,
            "component": component,
            "value": candidate,
        }));
    }
    Ok(operations)
}
