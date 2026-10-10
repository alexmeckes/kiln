use engine_core::{EngineBuilder, InputState, Plugin, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const BLOB_MASKS: [u8; 47] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 19, 23, 27, 31, 38, 39, 46, 47, 55, 63,
    76, 77, 78, 79, 95, 110, 111, 127, 137, 139, 141, 143, 155, 159, 175, 191, 205, 207, 223, 239,
    255,
];
const NEIGHBORS: [(usize, u8); 8] = [
    (1, 1),
    (5, 2),
    (7, 4),
    (3, 8),
    (2, 16),
    (8, 32),
    (6, 64),
    (0, 128),
];

fn definition(mode: TerrainMode) -> TileDefinition {
    let masks: Vec<u8> = match mode {
        TerrainMode::Cardinal => (0..16).collect(),
        TerrainMode::Blob => BLOB_MASKS.to_vec(),
    };
    TileDefinition {
        frame: 200,
        solid: false,
        collision: None,
        tags: vec!["walkable".into()],
        terrain: Some(TerrainRule {
            group: "ground".into(),
            mode,
            frames: masks
                .into_iter()
                .map(|mask| (mask, u32::from(mask)))
                .collect(),
        }),
    }
}

fn map(mode: TerrainMode) -> LevelMap {
    LevelMap {
        tileset: Tileset {
            texture: "a".repeat(64),
            atlas_columns: 16,
            atlas_rows: 16,
            tiles: BTreeMap::from([
                ("grass".into(), definition(mode)),
                (
                    "manual".into(),
                    TileDefinition {
                        frame: 201,
                        solid: true,
                        collision: None,
                        tags: vec!["obstacle".into()],
                        terrain: None,
                    },
                ),
            ]),
            frame_animations: Vec::new(),
        },
        size: [3, 3],
        cell_size: [1., 1.],
        cells: vec![None; 9],
        stamps: BTreeMap::new(),
        layer: 0,
        tint: [1.; 4],
        filter: "nearest".into(),
        animation_autoplay: true,
    }
}

fn center(map: &LevelMap) -> ResolvedTileCell {
    resolve_level_map(map).unwrap().remove(4)
}

fn assert_projection_agrees(map: &LevelMap) {
    let resolved = resolve_level_map(map).unwrap();
    let components = level_map_components(map).unwrap();
    assert_eq!(
        components["engine.tilemap@1"]["tiles"],
        json!(resolved.iter().map(|cell| cell.frame).collect::<Vec<_>>())
    );
    if let Some(collision) = components.get("engine.tile_collider2d@1") {
        assert_eq!(
            collision["cells"],
            json!(resolved.iter().map(|cell| cell.solid).collect::<Vec<_>>())
        );
    } else {
        assert!(resolved.iter().all(|cell| !cell.solid));
    }
    assert_eq!(
        serde_json::from_value::<LevelMap>(components[LEVEL_MAP].clone()).unwrap(),
        *map
    );
}

#[test]
fn all_cardinal_masks_resolve_and_ignore_diagonals() {
    assert_eq!(
        legal_terrain_masks(TerrainMode::Cardinal),
        (0..16).collect::<Vec<_>>()
    );
    for mask in 0u8..16 {
        let mut map = map(TerrainMode::Cardinal);
        map.cells[4] = Some("grass".into());
        for (index, bit) in NEIGHBORS {
            if bit >= 16 || mask & bit != 0 {
                map.cells[index] = Some("grass".into());
            }
        }
        let row = center(&map);
        assert_eq!(row.terrain.unwrap().mask, mask);
        assert_eq!(row.frame, Some(u32::from(mask)));
        assert_projection_agrees(&map);
    }
}

#[test]
fn all_256_neighborhoods_collapse_to_the_exact_47_blob_masks() {
    assert_eq!(legal_terrain_masks(TerrainMode::Blob), BLOB_MASKS);
    let mut observed = BTreeSet::new();
    for raw in 0u8..=255 {
        let mut map = map(TerrainMode::Blob);
        map.cells[4] = Some("grass".into());
        for (index, bit) in NEIGHBORS {
            if raw & bit != 0 {
                map.cells[index] = Some("grass".into());
            }
        }
        // Independent boolean definition: each corner needs itself and both
        // incident cardinal neighbors, with the documented asymmetric bit order.
        let connected = |bit| raw & bit != 0;
        let mut expected = raw & 15;
        if connected(16) && connected(1) && connected(2) {
            expected |= 16;
        }
        if connected(32) && connected(2) && connected(4) {
            expected |= 32;
        }
        if connected(64) && connected(4) && connected(8) {
            expected |= 64;
        }
        if connected(128) && connected(8) && connected(1) {
            expected |= 128;
        }
        let row = center(&map);
        assert_eq!(
            row.terrain.unwrap().mask,
            expected,
            "raw neighborhood {raw}"
        );
        assert_eq!(row.frame, Some(u32::from(expected)));
        observed.insert(expected);
        assert_projection_agrees(&map);
    }
    assert_eq!(observed.into_iter().collect::<Vec<_>>(), BLOB_MASKS);
}

#[test]
fn groups_connect_across_names_and_modes_but_manual_empty_and_borders_disconnect() {
    let mut map = map(TerrainMode::Blob);
    map.tileset
        .tiles
        .insert("alternate".into(), definition(TerrainMode::Cardinal));
    let mut other = definition(TerrainMode::Blob);
    other.terrain.as_mut().unwrap().group = "water".into();
    map.tileset.tiles.insert("water".into(), other);
    map.cells = vec![
        Some("alternate".into()),
        Some("alternate".into()),
        Some("grass".into()),
        Some("alternate".into()),
        Some("grass".into()),
        Some("manual".into()),
        Some("grass".into()),
        Some("water".into()),
        None,
    ];
    let rows = resolve_level_map(&map).unwrap();
    assert_eq!(rows[4].terrain.as_ref().unwrap().mask, 137); // N, W, NW
    assert_eq!(rows[0].terrain.as_ref().unwrap().mask, 6); // E,S; outside N/W disconnected
    assert_eq!(rows[5].frame, Some(201));
    assert!(rows[5].solid && rows[5].terrain.is_none());
    assert_eq!(
        rows[8],
        ResolvedTileCell {
            cell: [2, 2],
            tile: None,
            frame: None,
            solid: false,
            collision: None,
            terrain: None
        }
    );
    let summary = level_map_terrain_summary(&map).unwrap();
    assert_eq!(summary.terrain_definitions, 3);
    assert_eq!(
        (
            summary.terrain_cells,
            summary.manual_cells,
            summary.empty_cells
        ),
        (7, 1, 1)
    );
    assert_eq!((summary.cardinal_cells, summary.blob_cells), (3, 4));
    assert_eq!(
        summary.groups,
        BTreeMap::from([("ground".into(), 6), ("water".into(), 1)])
    );
    assert_projection_agrees(&map);
}

#[test]
fn painting_erasing_filling_and_stamps_recompute_neighbors_without_changing_semantics() {
    let mut source = map(TerrainMode::Blob);
    source.cells.fill(Some("grass".into()));
    source.stamps.insert(
        "erase_corner".into(),
        RoomStamp {
            size: [1, 1],
            cells: vec![None],
        },
    );
    let edited = prepare_level_map(
        &source,
        &[TileEdit::Paint {
            cell: [1, 0],
            tile: None,
        }],
    )
    .unwrap();
    assert_eq!(center(&source).terrain.unwrap().mask, 255);
    assert_eq!(center(&edited).terrain.unwrap().mask, 110); // E/S/W + SE/SW
    assert_eq!(edited.cells[4], source.cells[4]);
    let stamped = prepare_level_map(
        &source,
        &[TileEdit::Stamp {
            origin: [0, 0],
            stamp: "erase_corner".into(),
            transparent: false,
        }],
    )
    .unwrap();
    assert_eq!(center(&stamped).terrain.unwrap().mask, 127); // NW corner lost outside stamp
    let transparent = prepare_level_map(
        &source,
        &[TileEdit::Stamp {
            origin: [0, 0],
            stamp: "erase_corner".into(),
            transparent: true,
        }],
    )
    .unwrap();
    assert_eq!(transparent, source);
    let filled = prepare_level_map(
        &source,
        &[TileEdit::Fill {
            cell: [0, 0],
            tile: Some("manual".into()),
        }],
    )
    .unwrap();
    assert!(
        resolve_level_map(&filled)
            .unwrap()
            .iter()
            .all(|row| row.frame == Some(201) && row.terrain.is_none() && row.solid)
    );
    let restored = prepare_level_map(
        &filled,
        &[TileEdit::Rectangle {
            origin: [0, 0],
            size: [3, 3],
            tile: Some("grass".into()),
        }],
    )
    .unwrap();
    assert_eq!(restored, source);
    for map in [&edited, &stamped, &filled, &restored] {
        assert_projection_agrees(map);
    }
    assert_eq!(
        level_map_summary(&source).unwrap().tags["walkable"].len(),
        9
    );
    assert_eq!(
        level_map_summary(&filled).unwrap().tags["obstacle"].len(),
        9
    );
}

#[test]
fn rules_change_only_visual_frames_and_manual_wire_format_stays_compatible() {
    let mut source = map(TerrainMode::Cardinal);
    source.cells.fill(Some("grass".into()));
    let mut changed = source.clone();
    for frame in changed
        .tileset
        .tiles
        .get_mut("grass")
        .unwrap()
        .terrain
        .as_mut()
        .unwrap()
        .frames
        .values_mut()
    {
        *frame = 255 - *frame;
    }
    assert_eq!(source.cells, changed.cells);
    assert_eq!(
        level_map_summary(&source).unwrap(),
        level_map_summary(&changed).unwrap()
    );
    assert_ne!(
        level_map_components(&source).unwrap()["engine.tilemap@1"],
        level_map_components(&changed).unwrap()["engine.tilemap@1"]
    );
    let manual = serde_json::to_value(&source.tileset.tiles["manual"]).unwrap();
    assert!(manual.get("terrain").is_none());
    assert_eq!(
        serde_json::from_value::<TileDefinition>(manual.clone()).unwrap(),
        source.tileset.tiles["manual"]
    );
    assert_eq!(
        serde_json::to_value(serde_json::from_value::<TileDefinition>(manual.clone()).unwrap())
            .unwrap(),
        manual
    );
}

#[test]
fn incomplete_impossible_out_of_atlas_and_dormant_rules_are_rejected() {
    let mut source = map(TerrainMode::Blob);
    // No terrain cells are used: invalid definitions must still fail admission.
    source.cells.fill(Some("manual".into()));
    for mutation in [
        "missing",
        "extra",
        "frame",
        "group",
        "empty",
        "unknown_mode",
    ] {
        let mut value = serde_json::to_value(&source).unwrap();
        let rule = &mut value["tileset"]["tiles"]["grass"]["terrain"];
        match mutation {
            "missing" => {
                rule["frames"].as_object_mut().unwrap().remove("255");
            }
            "extra" => {
                rule["frames"]["16"] = json!(0);
            }
            "frame" => {
                rule["frames"]["255"] = json!(256);
            }
            "group" => {
                rule["group"] = json!("invalid/group");
            }
            "empty" => {
                rule["frames"] = json!({});
            }
            _ => {
                rule["mode"] = json!("automatic");
            }
        }
        if let Ok(map) = serde_json::from_value::<LevelMap>(value) {
            let error = resolve_level_map(&map).unwrap_err();
            assert!(error.path.starts_with("/tileset/tiles/grass/terrain/"));
            assert!(level_map_components(&map).is_err());
            assert!(prepare_level_map(&map, &[]).is_err());
        } else {
            assert_eq!(mutation, "unknown_mode");
        }
    }
}

#[test]
fn mask_keys_are_unique_canonical_decimal_and_mode_is_required() {
    for frames in [
        r#"{"1":0,"01":1}"#,
        r#"{"1":0,"1":1}"#,
        r#"{"+1":0}"#,
        r#"{"-1":0}"#,
        r#"{"256":0}"#,
        r#"{"1.0":0}"#,
        r#"{" 1":0}"#,
    ] {
        let raw = format!(r#"{{"group":"ground","mode":"cardinal","frames":{frames}}}"#);
        assert!(
            serde_json::from_str::<TerrainRule>(&raw).is_err(),
            "accepted {raw}"
        );
    }
    assert!(serde_json::from_value::<TerrainRule>(json!({"group":"ground","frames":{}})).is_err());
    assert!(serde_json::from_value::<TerrainRule>(json!({"mode":"cardinal","frames":{}})).is_err());
    let valid = definition(TerrainMode::Blob).terrain.unwrap();
    assert_eq!(
        serde_json::from_str::<TerrainRule>(&serde_json::to_string(&valid).unwrap()).unwrap(),
        valid
    );
}

fn scene(map: &LevelMap) -> Scene {
    let mut components = level_map_components(map).unwrap();
    components.insert("engine.transform3d@1".into(), json!(Transform::default()));
    Scene {
        schema_version: 1,
        id: "b4000000-0000-4000-8000-000000000000".into(),
        label: "Terrain".into(),
        entities: BTreeMap::from([(
            "b4000000-0000-4000-8000-000000000001".into(),
            EntityDef {
                label: "Map".into(),
                parent: None,
                components,
            },
        )]),
    }
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    FeaturesTypesPlugin.build(&mut builder).unwrap();
    builder
}

#[test]
fn terrain_projection_drift_is_rejected_and_checkpoint_roundtrips_exactly() {
    let mut source = map(TerrainMode::Blob);
    source.cells.fill(Some("grass".into()));
    let original = scene(&source);
    let mut drift = original.clone();
    let id = "b4000000-0000-4000-8000-000000000001";
    drift
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .get_mut("engine.tilemap@1")
        .unwrap()["tiles"][4] = json!(200);
    assert!(
        drift
            .validate_with_registry(builder().model_registry())
            .iter()
            .any(|error| error.code == "tiles_projection_drift")
    );
    let mut run = builder().build(original.clone(), 17).unwrap();
    run.advance(3, InputState::default()).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = builder().restore_checkpoint(original, checkpoint).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    run.advance(3, InputState::default()).unwrap();
    restored.advance(3, InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let saved: Value = serde_json::to_value(run.checkpoint().unwrap()).unwrap();
    assert_eq!(
        saved["scene"]["entities"][id]["components"][LEVEL_MAP]["cells"],
        json!(source.cells)
    );
}

#[test]
fn largest_map_has_bounded_complete_rows_and_count_only_summary() {
    let mut source = map(TerrainMode::Blob);
    source.size = [64, 64];
    source.cells = vec![Some("grass".into()); 4096];
    let resolved = resolve_level_map(&source).unwrap();
    assert_eq!(resolved.len(), MAX_LEVEL_CELLS);
    assert_eq!(resolved[4095].cell, [63, 63]);
    let summary = level_map_terrain_summary(&source).unwrap();
    assert_eq!(summary.terrain_cells, 4096);
    assert_eq!(summary.groups, BTreeMap::from([("ground".into(), 4096)]));
    assert!(serde_json::to_vec(&summary).unwrap().len() < 512);
    source
        .tileset
        .tiles
        .extend((0..255).map(|index| (format!("extra{index}"), definition(TerrainMode::Cardinal))));
    assert!(validate_level_map(&source).is_err()); //257 definitions, even dormant
}
