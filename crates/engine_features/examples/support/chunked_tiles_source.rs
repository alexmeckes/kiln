#![allow(dead_code)]
use engine_core::{EngineBuilder, Plugin, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
pub const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
pub fn source() -> ChunkedLevelMap {
    ChunkedLevelMap {
        chunk_assets: BTreeMap::new(),
        tileset: Tileset {
            texture: "a".repeat(64),
            atlas_columns: 16,
            atlas_rows: 1,
            tiles: BTreeMap::from([(
                "ground".into(),
                TileDefinition {
                    frame: 0,
                    solid: false,
                    collision: None,
                    tags: vec!["terrain".into()],
                    terrain: Some(TerrainRule {
                        group: "land".into(),
                        mode: TerrainMode::Cardinal,
                        frames: (0..16).map(|n| (n, n as u32)).collect(),
                    }),
                },
            )]),
            frame_animations: vec![],
        },
        chunk_size: [2, 2],
        cell_size: [1., 1.],
        chunks: (-1..=1)
            .map(|x| (format!("{x},0"), vec![Some("ground".into()); 4]))
            .collect(),
        origin: [0., 0.],
        initial_center: [0, 0],
        focus: None,
        load_radius: 0,
        keep_radius: 1,
        max_resident: 1,
        layer: 0,
        tint: [1.; 4],
        filter: "nearest".into(),
        animation_autoplay: true,
    }
}
pub fn scene(source: ChunkedLevelMap) -> Scene {
    Scene {
        schema_version: 1,
        id: "e5000000-0000-4000-8000-000000000000".into(),
        label: "Chunk geometry fixture".into(),
        entities: BTreeMap::from([(
            OWNER.into(),
            EntityDef {
                label: "Chunk source".into(),
                parent: None,
                components: BTreeMap::from([
                    (CHUNKED_LEVEL_MAP.into(), json!(source)),
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                ]),
            },
        )]),
    }
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    FeaturesPlugin.build(&mut b).unwrap();
    b
}
