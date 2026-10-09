//! Read-only named tile editing shared by agents and Studio. Preparation returns
//! exact guarded source/projection operations; apply/transact owns persistence.
use crate::{CliError, authoring::component_change_operations, project::Project, wire_value};
use engine_features::{LEVEL_DERIVED_COMPONENTS, LEVEL_MAP, LevelMap, ResolvedTileCell, TileEdit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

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

#[derive(Debug, Serialize)]
struct InspectedMap {
    id: String,
    label: String,
    component: LevelMap,
    summary: engine_features::LevelMapSummary,
    resolved_cells: Vec<ResolvedTileCell>,
}

/// Coordinates, rather than flat indices, preserve the meaning of changes when
/// a replacement changes map width. Missing rows describe removed/added bounds.
#[derive(Debug, Serialize)]
struct TileCellChange {
    cell: [u32; 2],
    before: Option<ResolvedTileCell>,
    after: Option<ResolvedTileCell>,
    source_changed: bool,
    visual_changed: bool,
    solid_changed: bool,
    resolution_changed: bool,
}

#[derive(Debug, Default, Serialize)]
struct TileChanges {
    compared_cells: usize,
    changed_cells: usize,
    source_cells: usize,
    visual_cells: usize,
    solid_cells: usize,
    resolution_cells: usize,
    cells: Vec<TileCellChange>,
}

fn cell_definition<'a>(
    map: Option<&'a LevelMap>,
    cell: Option<&ResolvedTileCell>,
) -> Option<&'a engine_features::TileDefinition> {
    map?.tileset.tiles.get(cell?.tile.as_ref()?)
}

fn same_cell_presentation(before: &LevelMap, after: &LevelMap) -> bool {
    before.tileset.texture == after.tileset.texture
        && before.tileset.atlas_columns == after.tileset.atlas_columns
        && before.tileset.atlas_rows == after.tileset.atlas_rows
        && before.cell_size == after.cell_size
        && before.tint == after.tint
        && before.layer == after.layer
        && before.filter == after.filter
}

fn cell_changes(
    original: Option<&LevelMap>,
    candidate: &LevelMap,
    resolved: &[ResolvedTileCell],
) -> Result<TileChanges, CliError> {
    let before = original
        .map(engine_features::resolve_level_map)
        .transpose()
        .map_err(tile_error)?
        .unwrap_or_default();
    // The union contains at most two bounded maps (8192 cells). Sorting Y then X
    // gives the same row-major order even when either rectangle changes shape.
    let mut coordinates =
        BTreeMap::<(u32, u32), (Option<ResolvedTileCell>, Option<ResolvedTileCell>)>::new();
    for cell in before {
        let coordinate = (cell.cell[1], cell.cell[0]);
        coordinates.entry(coordinate).or_default().0 = Some(cell);
    }
    for cell in resolved {
        coordinates
            .entry((cell.cell[1], cell.cell[0]))
            .or_default()
            .1 = Some(cell.clone());
    }
    let same_presentation = original.is_some_and(|map| same_cell_presentation(map, candidate));
    let same_geometry = original.is_some_and(|map| map.cell_size == candidate.cell_size);
    let mut changes = TileChanges {
        compared_cells: coordinates.len(),
        ..Default::default()
    };
    for ((y, x), (before, after)) in coordinates {
        let old = before.as_ref();
        let new = after.as_ref();
        let source_changed = old.map(|cell| &cell.tile) != new.map(|cell| &cell.tile)
            || cell_definition(original, old) != cell_definition(Some(candidate), new);
        let old_frame = old.and_then(|cell| cell.frame);
        let new_frame = new.and_then(|cell| cell.frame);
        let visual_changed = old_frame != new_frame
            || ((old_frame.is_some() || new_frame.is_some()) && !same_presentation);
        let old_solid = old.is_some_and(|cell| cell.solid);
        let new_solid = new.is_some_and(|cell| cell.solid);
        let solid_changed = old_solid != new_solid || ((old_solid || new_solid) && !same_geometry);
        let resolution_changed = old.and_then(|cell| cell.terrain.as_ref())
            != new.and_then(|cell| cell.terrain.as_ref());
        if !(source_changed || visual_changed || solid_changed || resolution_changed) {
            continue;
        }
        changes.source_cells += usize::from(source_changed);
        changes.visual_cells += usize::from(visual_changed);
        changes.solid_cells += usize::from(solid_changed);
        changes.resolution_cells += usize::from(resolution_changed);
        changes.cells.push(TileCellChange {
            cell: [x, y],
            before,
            after,
            source_changed,
            visual_changed,
            solid_changed,
            resolution_changed,
        });
    }
    changes.changed_cells = changes.cells.len();
    Ok(changes)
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
            "tile_definitions": 256,
            "stamps": 64,
            "stamp_cells": 16384,
            "resolved_cells_per_map": engine_features::MAX_LEVEL_CELLS,
            "compared_cells": engine_features::MAX_LEVEL_CELLS * 2,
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
                let maps = ids
                    .into_iter()
                    .map(|id| {
                        let component = observed_map(&loaded.model, &id)?;
                        let summary =
                            engine_features::level_map_summary(&component).map_err(tile_error)?;
                        let resolved_cells =
                            engine_features::resolve_level_map(&component).map_err(tile_error)?;
                        Ok(InspectedMap {
                            label: loaded.model.entities[&id].label.clone(),
                            id,
                            component,
                            summary,
                            resolved_cells,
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
                if let Some(details) =
                    loaded.guard_conflict(Some(&document_revision), Some(&validation_catalog))
                {
                    return Err(CliError::new(
                        "tiles_conflict",
                        "Preparation guards no longer match the observed scene/application; inspect and reconsider the edit",
                        details,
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
                let original = original_entity
                    .components
                    .contains_key(LEVEL_MAP)
                    .then(|| observed_map(&loaded.model, &map))
                    .transpose()?;
                let resolved_cells =
                    engine_features::resolve_level_map(&candidate).map_err(tile_error)?;
                let changes = cell_changes(original.as_ref(), &candidate, &resolved_cells)?;
                let components =
                    engine_features::level_map_components(&candidate).map_err(tile_error)?;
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
                result["resolved_cells"] = wire_value(&resolved_cells)?;
                result["changes"] = wire_value(&changes)?;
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
    let terrain = terrain_schema();
    json!({"description":"Read-only named tile preparation. Terrain cells retain semantic tile names; the shared resolver selects frames from complete cardinal/blob rules and recomputes affected neighbors. Persist all returned operations with the original guards.",
        "x-response":response_schema(),"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{"action":{"const":"inspect"},"scene":scene,"map":map}},
        {"type":"object","additionalProperties":false,"required":["action","scene","map","document_revision","validation_catalog"],"properties":{
            "action":{"const":"prepare"},"scene":scene,"map":map,"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},
            "candidate":{"type":"object","description":"Optional complete engine.level_map@1 replacement using its registered schema; source for subsequent edits. Tile definitions may add terrain while retaining their required manual frame, solid flag and tags.","properties":{
                "tileset":{"type":"object","properties":{"tiles":{"type":"object","additionalProperties":{"type":"object","properties":{"terrain":{"oneOf":[{"type":"null"},terrain]}}}}}}
            }},"edits":edits
        }}
    ]})
}

fn terrain_schema() -> Value {
    use engine_features::TerrainMode;
    let rules: Vec<_> = [TerrainMode::Cardinal, TerrainMode::Blob].into_iter().map(|mode| {
        let masks = engine_features::legal_terrain_masks(mode);
        let keys: Vec<_> = masks.iter().map(u8::to_string).collect();
        let frames: BTreeMap<_, _> = keys.iter().map(|key| (key, json!({"type":"integer","minimum":0,"maximum":65535}))).collect();
        json!({"type":"object","additionalProperties":false,"required":["group","mode","frames"],"properties":{
            "group":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9_.-]+$","description":"Adjacent terrain definitions with the same group connect, including different tile names or modes"},
            "mode":{"const":mode},
            "frames":{"type":"object","additionalProperties":false,"required":keys,"properties":frames,
                "description":"Complete exact decimal-mask lookup (16 cardinal or 47 gated blob masks), each frame inside the selected atlas; duplicate or aliased keys are rejected"}
        }})
    }).collect();
    json!({"description":"Bits N=1,E=2,S=4,W=8; blob adds NE=16,SE=32,SW=64,NW=128 only when both adjacent cardinal neighbors connect. Empty/outside cells do not connect. Terrain rules select the frame instead of the definition's manual frame.","oneOf":rules})
}

fn response_schema() -> Value {
    let resolved_cell = json!({"type":"object","description":"One in-bounds cell, including empty cells; terrain explains the exact shared resolver result",
    "required":["cell","tile","frame","solid"],"properties":{
        "cell":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"integer","minimum":0,"maximum":127}},
        "tile":{"type":["string","null"]},"frame":{"type":["integer","null"],"minimum":0,"maximum":65535},"solid":{"type":"boolean"},
        "terrain":{"type":"object","required":["group","mode","mask"],"properties":{"group":{"type":"string"},"mode":{"enum":["cardinal","blob"]},"mask":{"type":"integer","minimum":0,"maximum":255}}}
    }});
    let resolved_cells = json!({"type":"array","maxItems":4096,"items":resolved_cell,
        "description":"Complete row-major list, ordered by Y then X; source bounds guarantee completeness without truncation"});
    let endpoint = json!({"oneOf":[{"type":"null"},resolved_cell],"description":"Null only for coordinates outside that map's bounds; an empty in-bounds cell still has a resolved row"});
    json!({"description":"Additional fields in ordinary guarded tile responses. Inspection admits at most 16 maps and 16384 total cells; preparation compares at most 8192 coordinates from two bounded maps.",
        "inspect":{"maps":{"resolved_cells":resolved_cells}},
        "prepare":{"resolved_cells":resolved_cells,"changes":{"type":"object","properties":{
            "compared_cells":{"type":"integer","maximum":8192},"changed_cells":{"type":"integer","maximum":8192},
            "source_cells":{"type":"integer","maximum":8192},"visual_cells":{"type":"integer","maximum":8192},
            "solid_cells":{"type":"integer","maximum":8192},"resolution_cells":{"type":"integer","maximum":8192},
            "cells":{"type":"array","maxItems":8192,"description":"Only changed coordinates, row-major, including neighbors recomputed by the shared terrain resolver", "items":{"type":"object","properties":{
                "cell":resolved_cell["properties"]["cell"],"before":endpoint,"after":endpoint,
                "source_changed":{"type":"boolean","description":"Selected tile, its definition, or map bounds changed"},
                "visual_changed":{"type":"boolean","description":"Resolved frame or occupied-cell texture, atlas, geometry, tint, layer or filter changed"},
                "solid_changed":{"type":"boolean","description":"Solid occupancy or solid-cell geometry changed"},
                "resolution_changed":{"type":"boolean","description":"Terrain group, mode or neighbor mask changed, even if the selected frame stayed the same"}
            }}}
        }}}
    })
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
