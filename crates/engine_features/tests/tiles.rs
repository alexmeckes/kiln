use engine_core::{EngineBuilder, Plugin};
use engine_features::*;
use engine_model::EntityDef;
use serde_json::json;
use std::collections::BTreeMap;

fn source() -> LevelMap {
    serde_json::from_value(json!({
        "tileset":{"texture":"a".repeat(64),"atlas_columns":2,"atlas_rows":1,"tiles":{
            "ground":{"frame":0,"solid":true,"tags":["ground"]},"grass":{"frame":1,"tags":["walkable"]}
        }},
        "size":[4,3],"cell_size":[1,1],"cells":[null,null,null,null,null,"ground",null,null,null,null,null,null],
        "stamps":{"corner":{"size":[2,2],"cells":["ground",null,"ground","grass"]}}
    })).unwrap()
}
#[test]
fn all_edits_share_a_source_and_derive_visuals_solids_and_semantics() {
    let original = source();
    let map = prepare_level_map(
        &original,
        &[
            TileEdit::Rectangle {
                origin: [0, 2],
                size: [4, 1],
                tile: Some("ground".into()),
            },
            TileEdit::Fill {
                cell: [0, 0],
                tile: Some("grass".into()),
            },
            TileEdit::Stamp {
                origin: [2, 0],
                stamp: "corner".into(),
                transparent: true,
            },
            TileEdit::Paint {
                cell: [0, 0],
                tile: None,
            },
        ],
    )
    .unwrap();
    assert_eq!(original.cells.iter().flatten().count(), 1);
    assert_eq!(map.cells[3].as_deref(), Some("grass")); // transparent stamp preserves destination
    let components = level_map_components(&map).unwrap();
    let visuals = components["engine.tilemap@1"]["tiles"].as_array().unwrap();
    let solids = components["engine.tile_collider2d@1"]["cells"]
        .as_array()
        .unwrap();
    for (i, tile) in map.cells.iter().enumerate() {
        let definition = tile.as_ref().map(|name| &map.tileset.tiles[name]);
        assert_eq!(visuals[i], json!(definition.map(|d| d.frame)));
        assert_eq!(solids[i], json!(definition.is_some_and(|d| d.solid)));
    }
    assert_eq!(level_map_summary(&map).unwrap().solid_cells, 7);
    let erased = prepare_level_map(
        &map,
        &[TileEdit::Rectangle {
            origin: [0, 0],
            size: map.size,
            tile: None,
        }],
    )
    .unwrap();
    let empty = level_map_components(&erased).unwrap();
    assert_eq!(empty.len(), 2);
    assert!(!empty.contains_key("engine.tile_collider2d@1"));
}
#[test]
fn stamp_erasure_flood_connectivity_and_noop_are_explicit() {
    let mut map = source();
    map.cells = vec![Some("ground".into()); 12];
    let map = prepare_level_map(
        &map,
        &[TileEdit::Stamp {
            origin: [0, 0],
            stamp: "corner".into(),
            transparent: false,
        }],
    )
    .unwrap();
    assert_eq!(map.cells[1], None);
    let map = prepare_level_map(
        &map,
        &[TileEdit::Fill {
            cell: [1, 0],
            tile: Some("grass".into()),
        }],
    )
    .unwrap();
    assert_eq!(
        map.cells
            .iter()
            .filter(|tile| tile.as_deref() == Some("grass"))
            .count(),
        2
    );
    assert_eq!(
        prepare_level_map(
            &map,
            &[TileEdit::Fill {
                cell: [1, 0],
                tile: Some("grass".into())
            }]
        )
        .unwrap(),
        map
    );
}
#[test]
fn invalid_cells_and_bounded_work_return_precise_diagnostics_without_partial_edits() {
    let source = source();
    let failed = prepare_level_map(
        &source,
        &[
            TileEdit::Paint {
                cell: [0, 0],
                tile: Some("ground".into()),
            },
            TileEdit::Paint {
                cell: [4, 2],
                tile: None,
            },
        ],
    )
    .unwrap_err();
    assert_eq!(failed.path, "/edits/1/cell");
    assert_eq!(failed.cell, Some([4, 2]));
    assert_eq!(source.cells[0], None);
    for edit in [
        TileEdit::Rectangle {
            origin: [0, 0],
            size: [u32::MAX, 2],
            tile: None,
        },
        TileEdit::Stamp {
            origin: [3, 2],
            stamp: "corner".into(),
            transparent: true,
        },
        TileEdit::Paint {
            cell: [0, 0],
            tile: Some("missing".into()),
        },
    ] {
        assert!(prepare_level_map(&source, &[edit]).is_err());
    }
    assert_eq!(
        prepare_level_map(
            &source,
            &vec![
                TileEdit::Paint {
                    cell: [0, 0],
                    tile: None
                };
                257
            ]
        )
        .unwrap_err()
        .code,
        "tiles_edit_capacity"
    );
    let mut invalid = source;
    invalid.cells[6] = Some("missing".into());
    let error = validate_level_map(&invalid).unwrap_err();
    assert_eq!(error.path, "/cells/6");
    assert_eq!(error.cell, Some([2, 1]));
}
#[test]
fn projection_drift_is_rejected_even_without_collision_or_runtime_systems() {
    let mut map = source();
    map.cells.fill(Some("grass".into()));
    let mut components = level_map_components(&map).unwrap();
    components.insert(
        "engine.transform3d@1".into(),
        json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
    );
    let id = "b0000000-0000-4000-8000-000000000001";
    let mut scene = engine_legacy::sample_scene();
    scene.entities = BTreeMap::from([(
        id.into(),
        EntityDef {
            label: "Level".into(),
            parent: None,
            components,
        },
    )]);
    let mut builder = EngineBuilder::new();
    FeaturesTypesPlugin.build(&mut builder).unwrap();
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    scene
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .get_mut("engine.tilemap@1")
        .unwrap()["tiles"][0] = json!(0);
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "tiles_projection_drift")
    );
    scene
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .remove("engine.tilemap@1");
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "tiles_projection_drift")
    );
}

fn shaped_source() -> LevelMap {
    let mut map = source();
    let mut slope = map.tileset.tiles["ground"].clone();
    slope.collision = Some(TileCollisionShape::Polygon {
        vertices: vec![[0., -1.], [1., -1.], [1., 0.]],
    });
    let mut ledge = map.tileset.tiles["ground"].clone();
    ledge.collision = Some(TileCollisionShape::OneWayTop {});
    map.tileset.tiles.insert("slope".into(), slope);
    map.tileset.tiles.insert("ledge".into(), ledge);
    map.cells.fill(None);
    for (index, name) in ["ground", "slope", "ledge", "grass"]
        .into_iter()
        .enumerate()
    {
        map.cells[index] = Some(name.into());
    }
    map
}

#[test]
fn collision_overrides_project_and_resolve_from_the_same_named_source() {
    let map = shaped_source();
    let components = level_map_components(&map).unwrap();
    let collision = &components["engine.tile_collider2d@1"];
    assert_eq!(
        collision["cells"],
        json!([
            true, true, true, false, false, false, false, false, false, false, false, false
        ])
    );
    assert!(collision["shapes"][0].is_null());
    assert_eq!(
        collision["shapes"][1],
        json!({"kind":"polygon","vertices":[[0.,-1.],[1.,-1.],[1.,0.]]})
    );
    assert_eq!(collision["shapes"][2], json!({"kind":"one_way_top"}));
    assert!(collision["shapes"][3].is_null());
    let resolved = resolve_level_map(&map).unwrap();
    assert_eq!(resolved[1].collision, map.tileset.tiles["slope"].collision);
    assert_eq!(resolved[2].collision, map.tileset.tiles["ledge"].collision);
    assert_eq!(level_map_summary(&map).unwrap().solid_cells, 3);

    let full = prepare_level_map(
        &map,
        &[TileEdit::Rectangle {
            origin: [0, 0],
            size: map.size,
            tile: Some("ground".into()),
        }],
    )
    .unwrap();
    let projection = level_map_components(&full).unwrap();
    assert!(
        projection["engine.tile_collider2d@1"]
            .get("shapes")
            .is_none(),
        "Unused special definitions must not change legacy full-box projection"
    );
    let empty = prepare_level_map(
        &full,
        &[TileEdit::Rectangle {
            origin: [0, 0],
            size: map.size,
            tile: None,
        }],
    )
    .unwrap();
    assert!(
        !level_map_components(&empty)
            .unwrap()
            .contains_key("engine.tile_collider2d@1")
    );
}

#[test]
fn invalid_dormant_collision_definitions_are_rejected_before_any_edit() {
    let original = shaped_source();
    let mut invalid = original.clone();
    invalid.cells.fill(None);
    invalid.tileset.tiles.get_mut("ledge").unwrap().solid = false;
    let error = validate_level_map(&invalid).unwrap_err();
    assert_eq!(error.code, "tiles_collision");
    assert_eq!(error.path, "/tileset/tiles/ledge/collision");
    for vertices in [
        vec![[0., 0.], [1., 0.], [1., -1.]],
        vec![[0., -1.], [1., -1.], [1.1, 0.]],
        vec![[0., -1.], [1., -1.], [0.5, -0.5], [1., 0.], [0., 0.]],
    ] {
        let mut invalid = original.clone();
        invalid.cells.fill(None);
        invalid.tileset.tiles.get_mut("slope").unwrap().collision =
            Some(TileCollisionShape::Polygon { vertices });
        let error = prepare_level_map(
            &invalid,
            &[TileEdit::Paint {
                cell: [0, 0],
                tile: Some("ground".into()),
            }],
        )
        .unwrap_err();
        assert_eq!(error.code, "tiles_collision");
        assert_eq!(error.path, "/tileset/tiles/slope/collision");
        assert!(invalid.cells.iter().all(Option::is_none));
    }
    assert!(
        serde_json::from_value::<TileCollisionShape>(json!({"kind":"one_way_top","vertices":[]}))
            .is_err()
    );
}
