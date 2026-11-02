//! Read-only named tile editing shared by agents and Studio. Preparation returns
//! exact guarded source/projection operations; apply/transact owns persistence.
//! `changes` compares resolved cells; `schema` owns discovery metadata.
//! Keep dispatch, observation, guard checks and validation order together here.
use crate::{
    CliError,
    authoring::{AuthoringObservation, component_change_operations},
    project::Project,
    wire_value,
};
use engine_features::{LEVEL_DERIVED_COMPONENTS, LEVEL_MAP, LevelMap, ResolvedTileCell, TileEdit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
mod changes;
mod chunks;
mod schema;

use changes::cell_changes;
pub use schema::request_schema;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TilesRequest {
    ChunkInspect {
        scene: String,
        map: String,
        #[serde(default)]
        center: Option<[i32; 2]>,
    },
    ChunkPrepare {
        scene: String,
        map: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Box<engine_features::ChunkedLevelMap>,
    },
    Inspect {
        scene: String,
        #[serde(default)]
        map: Option<String>,
    },
    Preview {
        scene: String,
        map: String,
        ticks: u32,
        document_revision: String,
        validation_catalog: String,
        #[serde(default)]
        candidate: Option<Box<LevelMap>>,
    },
    Prepare {
        scene: String,
        map: String,
        document_revision: String,
        validation_catalog: String,
        #[serde(default)]
        candidate: Option<Box<LevelMap>>,
        #[serde(default)]
        edits: Vec<TileEdit>,
    },
}
impl TilesRequest {
    fn scene(&self) -> &str {
        match self {
            Self::ChunkInspect { scene, .. }
            | Self::ChunkPrepare { scene, .. }
            | Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::Preview { scene, .. } => scene,
        }
    }
}

#[derive(Debug, Serialize)]
struct InspectedMap {
    id: String,
    label: String,
    component: LevelMap,
    summary: engine_features::LevelMapSummary,
    resolved_cells: Vec<ResolvedTileCell>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    animation_cells: Vec<engine_features::TileAnimationCell>,
}

/// Both preparation and detached preview validate one complete candidate against
/// the original observation. Preview output is never a persistable projection.
struct TilePreparation {
    map: String,
    document_revision: String,
    validation_catalog: String,
    candidate: Option<Box<LevelMap>>,
    edits: Vec<TileEdit>,
}

fn tile_error(error: engine_features::TileDiagnostic) -> CliError {
    CliError::new(
        "tiles_invalid",
        error.to_string(),
        json!({"diagnostic":error}),
    )
}
fn observed_map(scene: &engine_model::Scene, id: &str) -> Result<LevelMap, CliError> {
    let value = scene
        .entities
        .get(id)
        .and_then(|entity| entity.components.get(LEVEL_MAP))
        .ok_or_else(|| {
            CliError::new(
                "tiles_map_missing",
                "Selected entity has no authored level map",
                json!({"entity":id}),
            )
        })?;
    serde_json::from_value(value.clone()).map_err(crate::serialization_error)
}
impl Project {
    pub fn tiles(&self, request: TilesRequest) -> Result<Value, CliError> {
        // Application dispatch precedes locks, and read-only dispatch never builds.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "tiles", wire_value(&request)?)
        {
            return result;
        }
        let loaded = self.observe_authoring_scene(request.scene())?;
        let mut result = loaded.response(request.scene(), "authored_tiles_without_game_startup");
        result["limits"] = json!({
            "map_cells": engine_features::MAX_LEVEL_CELLS,
            "map_axis": 128,
            "scene_maps": engine_features::MAX_LEVEL_MAPS,
            "edits": 256,
            "preview_ticks": 600,
            "frame_animations": engine_features::MAX_TILE_ANIMATIONS,
            "animation_steps": engine_features::MAX_TILE_ANIMATION_STEPS,
            "tile_definitions": 256,
            "stamps": 64,
            "stamp_cells": 16384,
            "resolved_cells_per_map": engine_features::MAX_LEVEL_CELLS,
            "compared_cells": engine_features::MAX_LEVEL_CELLS * 2,
        });
        match request {
            TilesRequest::ChunkInspect { map, center, .. } => {
                chunks::inspect(self, &loaded, &map, center, &mut result)?
            }
            TilesRequest::ChunkPrepare {
                map,
                document_revision,
                validation_catalog,
                candidate,
                ..
            } => chunks::prepare(
                self,
                &loaded,
                &map,
                &document_revision,
                &validation_catalog,
                *candidate,
                &mut result,
            )?,
            TilesRequest::Inspect { map, .. } => {
                let ids: Vec<_> = match map {
                    Some(id) => vec![id],
                    None => loaded
                        .model
                        .entities
                        .iter()
                        .filter(|(_, entity)| entity.components.contains_key(LEVEL_MAP))
                        .map(|(id, _)| id.clone())
                        .collect(),
                };
                let maps = ids
                    .into_iter()
                    .map(|id| {
                        let component = observed_map(&loaded.model, &id)?;
                        let summary =
                            engine_features::level_map_summary(&component).map_err(tile_error)?;
                        let resolved_cells =
                            engine_features::resolve_level_map(&component).map_err(tile_error)?;
                        let animation_cells = if component.tileset.frame_animations.is_empty() {
                            Vec::new()
                        } else {
                            engine_features::sample_tile_animation(&component, 0)
                                .map_err(crate::runtime_error)?
                        };
                        Ok(InspectedMap {
                            label: loaded.model.entities[&id].label.clone(),
                            id,
                            component,
                            summary,
                            resolved_cells,
                            animation_cells,
                        })
                    })
                    .collect::<Result<Vec<_>, CliError>>()?;
                result["maps"] = json!(maps);
            }
            TilesRequest::Prepare {
                map,
                document_revision,
                validation_catalog,
                candidate,
                edits,
                ..
            } => {
                self.prepare_tiles(
                    &loaded,
                    TilePreparation {
                        map,
                        document_revision,
                        validation_catalog,
                        candidate,
                        edits,
                    },
                    None,
                    &mut result,
                )?;
            }
            TilesRequest::Preview {
                map,
                ticks,
                document_revision,
                validation_catalog,
                candidate,
                ..
            } => {
                self.prepare_tiles(
                    &loaded,
                    TilePreparation {
                        map,
                        document_revision,
                        validation_catalog,
                        candidate,
                        edits: Vec::new(),
                    },
                    Some(ticks),
                    &mut result,
                )?;
            }
        }
        Ok(result)
    }

    fn prepare_tiles(
        &self,
        loaded: &AuthoringObservation,
        request: TilePreparation,
        preview_ticks: Option<u32>,
        result: &mut Value,
    ) -> Result<(), CliError> {
        let TilePreparation {
            map,
            document_revision,
            validation_catalog,
            candidate,
            edits,
        } = request;
        if let Some(details) =
            loaded.guard_conflict(Some(&document_revision), Some(&validation_catalog))
        {
            return Err(CliError::new(
                "tiles_conflict",
                "Preparation guards no longer match the observed scene/application; inspect and reconsider the edit",
                details,
            ));
        }
        if preview_ticks.is_some_and(|ticks| ticks > 600) {
            return Err(CliError::new(
                "tiles_invalid",
                "Tile animation preview is bounded to 600 ticks",
                json!({}),
            ));
        }
        let original_entity = loaded.model.entities.get(&map).ok_or_else(|| {
            CliError::new(
                "tiles_entity_missing",
                "Map preparation requires an existing destination entity",
                json!({"entity":map}),
            )
        })?;
        // Adding source ownership must not silently convert an existing
        // independent renderer or moving body into generated fixed tiles.
        if !original_entity.components.contains_key(LEVEL_MAP) {
            let conflicts: Vec<_> = LEVEL_DERIVED_COMPONENTS
                .iter()
                .filter(|name| original_entity.components.contains_key(**name))
                .collect();
            if !conflicts.is_empty() {
                return Err(CliError::new(
                    "tiles_ownership_conflict",
                    "New map ownership requires an entity without independently authored tile or physics components; remove or relocate them explicitly first",
                    json!({"entity":map,"components":conflicts}),
                ));
            }
        }
        let source = match candidate {
            Some(value) => *value,
            None => observed_map(&loaded.model, &map)?,
        };
        let candidate = engine_features::prepare_level_map(&source, &edits).map_err(tile_error)?;
        let original = original_entity
            .components
            .contains_key(LEVEL_MAP)
            .then(|| observed_map(&loaded.model, &map))
            .transpose()?;
        let resolved_cells = engine_features::resolve_level_map(&candidate).map_err(tile_error)?;
        let changes = cell_changes(original.as_ref(), &candidate, &resolved_cells)?;
        let components = engine_features::level_map_components(&candidate).map_err(tile_error)?;
        let mut scene = loaded.model.clone();
        let entity = scene.entities.get_mut(&map).unwrap();
        let mut operations = vec![];
        let mut removed = vec![];
        for name in std::iter::once(LEVEL_MAP).chain(LEVEL_DERIVED_COMPONENTS) {
            let original = original_entity.components.get(name);
            let candidate = components.get(name);
            operations.extend(component_change_operations(
                &loaded.document_id,
                &map,
                name,
                original,
                candidate,
            )?);
            match candidate {
                Some(new) => {
                    entity.components.insert(name.into(), new.clone());
                }
                None if original.is_some() => {
                    removed.push(name);
                    entity.components.remove(name);
                }
                None => {}
            }
        }
        validate_candidate_bytes(&scene)?;
        let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
        let diagnostics = scene.validate_with_registry(&registry);
        if !diagnostics.is_empty() {
            return Err(CliError::new(
                "tiles_unsupported",
                "Selected application does not admit the complete candidate map scene",
                json!({"diagnostics":diagnostics}),
            ));
        }
        {
            let _guard = self.observation_guard()?;
            self.validate_assets(&scene)?;
        }
        result["entity"] = json!(map);
        result["candidate_component"] = json!({LEVEL_MAP:candidate});
        result["candidate_components"] = json!(components);
        result["remove_components"] = json!(removed);
        result["operations"] = json!(operations);
        result["summary"] =
            wire_value(&engine_features::level_map_summary(&candidate).map_err(tile_error)?)?;
        result["preview"] = match preview_ticks {
            Some(ticks) => wire_value(
                &engine_features::preview_tile_animation(&scene, &map, ticks)
                    .map_err(crate::runtime_error)?,
            )?,
            None => json!({"scene":scene}),
        };
        result["resolved_cells"] = wire_value(&resolved_cells)?;
        result["changes"] = wire_value(&changes)?;
        Ok(())
    }
}

// Match SceneStore's persistence encoding: compact JSON can fit while its stored
// pretty representation exceeds the same 8 MiB admission bound.
fn validate_candidate_bytes(scene: &engine_model::Scene) -> Result<(), CliError> {
    let bytes = serde_json::to_vec_pretty(scene).map_err(crate::serialization_error)?;
    if bytes.len() > engine_model::MAX_JSON_BYTES {
        return Err(CliError::new(
            "tiles_scene_capacity",
            "Prepared scene exceeds the persisted scene byte limit",
            json!({"actual_bytes":bytes.len(),"maximum_bytes":engine_model::MAX_JSON_BYTES}),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn candidate_limit_uses_persisted_pretty_bytes_not_compact_transport_size() {
        let name = "t".repeat(64);
        let source: LevelMap = serde_json::from_value(json!({
            "tileset":{"texture":"a".repeat(64),"atlas_columns":1,"atlas_rows":1,"tiles":{&name:{"frame":0}}},
            "size":[1,1],"cell_size":[1,1],"cells":[null],
            "stamps":(0..4).map(|i|(format!("stamp_{i}"),json!({"size":[128,32],"cells":vec![name.clone();4096]}))).collect::<std::collections::BTreeMap<_,_>>()
        })).unwrap();
        let mut components = engine_features::level_map_components(&source).unwrap();
        components.insert(
            "engine.transform3d@1".into(),
            json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
        );
        let mut scene = engine_legacy::sample_scene();
        scene.entities.clear();
        for index in 1..=7 {
            scene.entities.insert(
                format!("b0000000-0000-4000-8000-{index:012}"),
                engine_model::EntityDef {
                    label: "Map".into(),
                    parent: None,
                    components: components.clone(),
                },
            );
        }
        let registry = engine_runtime::application_registry().unwrap();
        assert!(scene.validate_with_registry(&registry).is_empty());
        assert!(serde_json::to_vec(&scene).unwrap().len() < engine_model::MAX_JSON_BYTES);
        assert_eq!(
            validate_candidate_bytes(&scene).unwrap_err().code,
            "tiles_scene_capacity"
        );
    }
}
