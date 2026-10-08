//! Read-only named tile editing shared by agents and Studio. Preparation returns
//! exact guarded source/projection operations; apply/transact owns persistence.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_features::{LEVEL_DERIVED_COMPONENTS, LEVEL_MAP, LevelMap, TileEdit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TilesRequest {
    Inspect {
        scene: String,
        #[serde(default)]
        map: Option<String>,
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
            Self::Inspect { scene, .. } | Self::Prepare { scene, .. } => scene,
        }
    }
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
        let loaded = {
            let _guard = self.observation_guard()?;
            SceneStore::open_for_observation(&self.scene_path(request.scene())?)?.read_scene()?
        };
        let mut result = json!({
            "path":request.scene(),"scope":"authored_tiles_without_game_startup","read_only":true,
            "document_id":loaded.document_id,"document_revision":loaded.document_revision,
            "scene_revision":loaded.model.revision(),"validation_catalog":crate::store::catalog_revision(),
            "limits":{"map_cells":engine_features::MAX_LEVEL_CELLS,"map_axis":128,"scene_maps":engine_features::MAX_LEVEL_MAPS,"edits":256,"tile_definitions":256,"stamps":64,"stamp_cells":16384}
        });
        match request {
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
                let maps = ids.into_iter().map(|id| {
                    let component = observed_map(&loaded.model, &id)?;
                    let summary = engine_features::level_map_summary(&component).map_err(tile_error)?;
                    Ok(json!({"id":id,"label":loaded.model.entities[&id].label,"component":component,"summary":summary}))
                }).collect::<Result<Vec<_>, CliError>>()?;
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
                if document_revision != loaded.document_revision
                    || validation_catalog != crate::store::catalog_revision()
                {
                    return Err(CliError::new(
                        "tiles_conflict",
                        "Preparation guards no longer match the observed scene/application; inspect and reconsider the edit",
                        json!({"expected_document_revision":document_revision,"actual_document_revision":loaded.document_revision,"expected_validation_catalog":validation_catalog,"actual_validation_catalog":crate::store::catalog_revision()}),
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
                let candidate =
                    engine_features::prepare_level_map(&source, &edits).map_err(tile_error)?;
                let components =
                    engine_features::level_map_components(&candidate).map_err(tile_error)?;
                let mut scene = loaded.model.clone();
                let entity = scene.entities.get_mut(&map).unwrap();
                let mut operations = vec![];
                let mut removed = vec![];
                for name in std::iter::once(LEVEL_MAP).chain(LEVEL_DERIVED_COMPONENTS) {
                    match (original_entity.components.get(name), components.get(name)) {
                        (Some(old), Some(new)) => {
                            if engine_core::canonical_hash(old).map_err(crate::runtime_error)?
                                != engine_core::canonical_hash(new).map_err(crate::runtime_error)?
                            {
                                operations.push(json!({"op":"component.remove","document_id":loaded.document_id,"entity_id":map,"component":name,"expected":old}));
                                operations.push(json!({"op":"component.add","document_id":loaded.document_id,"entity_id":map,"component":name,"value":new}));
                            }
                            entity.components.insert(name.into(), new.clone());
                        }
                        (None, Some(new)) => {
                            operations.push(json!({"op":"component.add","document_id":loaded.document_id,"entity_id":map,"component":name,"value":new}));
                            entity.components.insert(name.into(), new.clone());
                        }
                        (Some(old), None) => {
                            operations.push(json!({"op":"component.remove","document_id":loaded.document_id,"entity_id":map,"component":name,"expected":old}));
                            removed.push(name);
                            entity.components.remove(name);
                        }
                        (None, None) => {}
                    }
                }
                validate_candidate_bytes(&scene)?;
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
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
                result["summary"] = wire_value(
                    &engine_features::level_map_summary(&candidate).map_err(tile_error)?,
                )?;
                result["preview"] = json!({"scene":scene});
            }
        }
        Ok(result)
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

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene. All preparations pin original document_revision and validation_catalog; apply/transact writes returned operations."});
    let map = json!({"type":"string","format":"uuid","description":"Existing entity UUID; candidate may initialize a new map on that entity"});
    let cell = json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"integer","minimum":0,"maximum":127}});
    let size = json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"integer","minimum":1,"maximum":128}});
    let tile =
        json!({"type":["string","null"],"description":"Named tileset definition; null erases"});
    let edits = json!({"type":"array","maxItems":256,"items":{"oneOf":[
        {"type":"object","additionalProperties":false,"required":["op","cell","tile"],"properties":{"op":{"const":"paint"},"cell":cell,"tile":tile}},
        {"type":"object","additionalProperties":false,"required":["op","origin","size","tile"],"properties":{"op":{"const":"rectangle"},"origin":cell,"size":size,"tile":tile}},
        {"type":"object","additionalProperties":false,"required":["op","cell","tile"],"properties":{"op":{"const":"fill"},"cell":cell,"tile":tile}},
        {"type":"object","additionalProperties":false,"required":["op","origin","stamp"],"properties":{"op":{"const":"stamp"},"origin":cell,"stamp":{"type":"string"},"transparent":{"type":"boolean","default":true,"description":"Null stamp cells leave destination unchanged; false erases them"}}}
    ]}});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{"action":{"const":"inspect"},"scene":scene,"map":map}},
        {"type":"object","additionalProperties":false,"required":["action","scene","map","document_revision","validation_catalog"],"properties":{
            "action":{"const":"prepare"},"scene":scene,"map":map,"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},
            "candidate":{"type":"object","description":"Optional complete engine.level_map@1 replacement using its registered schema; source for subsequent edits"},"edits":edits
        }}
    ]})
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
        let mut scene = engine_model::sample_scene();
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
