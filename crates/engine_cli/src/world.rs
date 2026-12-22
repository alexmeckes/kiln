//! Read-only world graph resolution shared by agent transports and packaging.
//!
//! The graph is authored through ordinary guarded scene operations. Resolution
//! pins all declared files under the project lock and ordered scene locks, then
//! releases them before running game code. Project transactions share this lock.
#[cfg(not(feature = "full-cli"))]
use crate::{
    CliError,
    project::Project,
    store::{LoadedSceneBytes, SceneStore, catalog_revision, json_byte_len},
};
#[cfg(feature = "full-cli")]
use crate::{
    CliError,
    project::Project,
    store::{LoadedSceneBytes, SceneStore, catalog_revision, json_byte_len},
    wire_value,
};
use engine_features::{WORLD, WorldDefinition};
use engine_model::Scene;
use engine_runtime::session::WorldBundle;
#[cfg(feature = "full-cli")]
use serde::Deserialize;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MAX_WORLD_BYTES: usize = engine_runtime::session::MAX_WORLD_BYTES;

#[cfg(feature = "full-cli")]
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorldOperation {
    #[default]
    Inspect,
    Bundle,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorldRequest {
    pub path: String,
    #[serde(default)]
    pub op: WorldOperation,
}

#[derive(Debug, Serialize)]
pub struct WorldSceneObservation {
    pub scene_id: String,
    pub path: String,
    pub document_revision: String,
    pub scene_revision: String,
    pub bytes: usize,
}

/// Immutable input to native sessions and exports. Exact document revisions are
/// evidence/authoring guards; the runtime bundle has its own semantic revision.
pub(crate) struct ResolvedWorld {
    pub bundle: WorldBundle,
    pub definition: WorldDefinition,
    pub root: LoadedSceneBytes,
    pub observations: Vec<WorldSceneObservation>,
    pub world_revision: String,
}

impl ResolvedWorld {
    pub(crate) fn report(&self, path: &str) -> Result<Value, CliError> {
        Ok(json!({
            "valid": true,
            "path": path,
            "document_id": self.root.document_id,
            "document_revision": self.root.document_revision,
            "validation_catalog": catalog_revision(),
            "world_id": self.bundle.root_scene,
            "world_revision": self.world_revision,
            "entry_scene": self.definition.entry_scene,
            "scenes": self.observations,
            "transitions": self.definition.transitions,
            "scene_layers": self.root.model.entities.values().find_map(|entity|entity.components.get(engine_features::SCENE_LAYERS)),
            "layer_identity": "SHA256(engine.scene-layer.v1:source_scene_uuid:local_entity_uuid), first16 bytes with UUID version5/variant bits",
            "composition_limits": {"loaded_layers":engine_features::MAX_LOADED_LAYERS,"persistent_entities":engine_features::MAX_PERSISTENT_ENTITIES,"world_bytes":MAX_WORLD_BYTES},
            "diagnostics": [],
            "revision_scope": "pinned_semantic_world_bundle",
            "read_scope": "cooperative_project_and_ordered_scene_locks; uncontrolled_external_writers_are_not_isolated"
        }))
    }
}

#[cfg(feature = "full-cli")]
pub fn has_world(scene: &Scene) -> bool {
    scene
        .entities
        .values()
        .any(|entity| entity.components.contains_key(WORLD))
}

pub(crate) fn definition(scene: &Scene) -> Result<WorldDefinition, CliError> {
    let mut values = scene
        .entities
        .values()
        .filter_map(|entity| entity.components.get(WORLD));
    let value = values.next().ok_or_else(|| {
        CliError::new(
            "no_world_definition",
            "The selected scene has no engine.world@1 component",
            json!({"scene_id": scene.id}),
        )
    })?;
    if values.next().is_some() {
        return Err(invalid(
            "A world root requires exactly one definition",
            json!({}),
        ));
    }
    let definition: WorldDefinition =
        serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
    engine_features::validate_world_definition(&definition)
        .map_err(|message| invalid(message, json!({"scene_id": scene.id})))?;
    Ok(definition)
}

fn invalid(message: impl Into<String>, details: Value) -> CliError {
    CliError::new("world_invalid", message, details)
}

impl Project {
    /// Discover a complete graph, or return the exact resolved bundle for a host.
    /// This has no authored writes; opening stores may recover prior decisions.
    #[cfg(feature = "full-cli")]
    pub fn world(&self, request: WorldRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch(self.root(), "world", wire_value(&request)?)
        {
            return result;
        }
        let world = self.resolve_world(&request.path)?;
        let mut report = world.report(&request.path)?;
        if matches!(request.op, WorldOperation::Bundle) {
            report["bundle"] = wire_value(&world.bundle)?;
        }
        Ok(report)
    }

    pub(crate) fn resolve_world(&self, relative: &str) -> Result<ResolvedWorld, CliError> {
        let _guard = self.authored_guard()?;
        self.resolve_world_with(relative, SceneStore::open)
    }

    pub(crate) fn observe_world(&self, relative: &str) -> Result<ResolvedWorld, CliError> {
        let _guard = self.observation_guard()?;
        self.resolve_world_with(relative, SceneStore::open_for_observation)
    }

    fn resolve_world_with(
        &self,
        relative: &str,
        open: fn(&std::path::Path) -> Result<SceneStore, CliError>,
    ) -> Result<ResolvedWorld, CliError> {
        let root_path = self.scene_path(relative)?;
        let initial = open(&root_path)?.read_scene_model()?;
        let definition = definition(&initial.model)?;
        let root_source = definition.scenes.get(&initial.document_id).ok_or_else(|| {
            invalid(
                "The world root must be a declared scene",
                json!({"path": relative}),
            )
        })?;
        if self.scene_path(&root_source.path)? != root_path {
            return Err(invalid(
                "The world root's declared path must resolve to this document",
                json!({"path": relative, "declared_path": root_source.path}),
            ));
        }
        let root_id = initial.document_id.clone();
        let root_revision = initial.document_revision.clone();
        drop(initial);

        // Resolve every path before taking a second lock. A single global path
        // order avoids A->B / B->A deadlocks between concurrent graph readers.
        // No graph reader is called from apply's already-locked validator.
        let mut paths = BTreeMap::new();
        for (id, source) in &definition.scenes {
            let path = self.scene_path(&source.path)?;
            if let Some(previous) = paths.insert(path, id.clone()) {
                return Err(invalid(
                    "Two scene identities resolve to one source file",
                    json!({"scene_id": id, "other_scene_id": previous, "path": source.path}),
                ));
            }
        }
        let stores = paths
            .iter()
            .map(|(path, id)| open(path).map(|store| (id, store)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut scenes = BTreeMap::new();
        let mut observations = Vec::new();
        let mut root = None;
        let mut total_bytes = 0usize;
        for (id, store) in &stores {
            let map_load_err = |error| {
                invalid(
                    "A declared scene could not be loaded",
                    json!({"scene_id": id, "path": definition.scenes[*id].path, "cause": error}),
                )
            };
            if **id == root_id {
                let loaded = store.read_scene_bytes().map_err(map_load_err)?;
                total_bytes = total_bytes.saturating_add(loaded.bytes.len());
                if total_bytes > MAX_WORLD_BYTES {
                    return Err(CliError::new(
                        "world_size_limit",
                        "The declared world exceeds the 64 MiB source budget",
                        json!({"maximum": MAX_WORLD_BYTES}),
                    ));
                }
                if loaded.document_id != **id {
                    return Err(invalid(
                        "Declared scene UUID differs from the source document",
                        json!({"path": definition.scenes[*id].path, "expected": id, "actual": loaded.document_id}),
                    ));
                }
                if loaded.document_revision != root_revision {
                    return Err(CliError::new(
                        "world_revision_conflict",
                        "World definition changed while its read set was being acquired; inspect again",
                        json!({"expected": root_revision, "actual": loaded.document_revision}),
                    ));
                }
                observations.push(WorldSceneObservation {
                    scene_id: (*id).clone(),
                    path: definition.scenes[*id].path.clone(),
                    document_revision: loaded.document_revision.clone(),
                    scene_revision: loaded.model.revision(),
                    bytes: loaded.bytes.len(),
                });
                scenes.insert((*id).clone(), loaded.model.clone());
                root = Some(loaded);
            } else {
                let (loaded, byte_len) = store.read_scene_model_len().map_err(map_load_err)?;
                total_bytes = total_bytes.saturating_add(byte_len);
                if total_bytes > MAX_WORLD_BYTES {
                    return Err(CliError::new(
                        "world_size_limit",
                        "The declared world exceeds the 64 MiB source budget",
                        json!({"maximum": MAX_WORLD_BYTES}),
                    ));
                }
                if loaded.document_id != **id {
                    return Err(invalid(
                        "Declared scene UUID differs from the source document",
                        json!({"path": definition.scenes[*id].path, "expected": id, "actual": loaded.document_id}),
                    ));
                }
                observations.push(WorldSceneObservation {
                    scene_id: (*id).clone(),
                    path: definition.scenes[*id].path.clone(),
                    document_revision: loaded.document_revision,
                    scene_revision: loaded.model.revision(),
                    bytes: byte_len,
                });
                scenes.insert((*id).clone(), loaded.model);
            }
        }
        drop(stores);
        observations.sort_by(|a, b| a.scene_id.cmp(&b.scene_id));
        let bundle = WorldBundle {
            format: "engine-world".into(),
            version: 1,
            root_scene: root_id,
            scenes,
        };
        bundle
            .validate()
            .map_err(|message| invalid(message, json!({"path": relative})))?;
        let serialized_bytes = json_byte_len(&bundle)?;
        if serialized_bytes > MAX_WORLD_BYTES {
            return Err(CliError::new(
                "world_size_limit",
                "The resolved world bundle exceeds 64 MiB",
                json!({"maximum": MAX_WORLD_BYTES, "bytes": serialized_bytes}),
            ));
        }
        // Asset validity is checked against the pinned scene models, not a later
        // reread of a possibly edited file. Content hashes bind asset bytes.
        #[cfg(feature = "full-cli")]
        {
            let mut asset_cache = crate::project::AssetValidationCache::new();
            for scene in bundle.scenes.values() {
                self.validate_assets_cached(scene, &mut asset_cache)
                    .map_err(|error| {
                        invalid(
                            "A declared scene references invalid assets",
                            json!({"scene_id": scene.id, "path": definition.scenes[&scene.id].path, "cause": error}),
                        )
                    })?;
            }
        }
        let world_revision = bundle.revision().map_err(crate::runtime_error)?;
        Ok(ResolvedWorld {
            bundle,
            definition,
            root: root.expect("The declared root was read under its lock"),
            observations,
            world_revision,
        })
    }
}

#[cfg(feature = "full-cli")]
pub fn request_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["path"],
        "properties": {
            "path": {"type": "string", "description": "Project-relative playable world root scene"},
            "op": {"enum": ["inspect", "bundle"], "default": "inspect"}
        },
        "description": "Read-only graph validation and pinned bundle discovery. Persist changes through guarded scene apply/undo."
    })
}
