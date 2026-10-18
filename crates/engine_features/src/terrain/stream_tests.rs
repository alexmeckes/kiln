use super::*;
use engine_core::EngineBuilder;

fn world_with_child(child: bool) -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    // Isolate the restore validator: scene admission would independently reject
    // an orphan before we could exercise this boundary.
    builder
        .register_component::<TerrainChunk>(TERRAIN_CHUNK, json!({}), |_| Ok(()))
        .unwrap();
    let parent = "bd000000-0000-4000-8000-000000000001";
    let scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "bd000000-0000-4000-8000-000000000000",
        "label": "Terrain validator boundary",
        "entities": {
            parent: {"label": "Parent", "parent": null, "components": {}},
            "bd000000-0000-4000-8000-000000000002": {
                "label": "Child", "parent": child.then_some(parent), "components": {}
            }
        }
    }))
    .unwrap();
    builder.build(scene, 1).unwrap()
}

#[test]
fn absent_terrain_does_not_hide_orphan_chunks_or_their_children() {
    for child in [false, true] {
        let engine = world_with_child(child);
        assert!(validate_world(engine.world()).is_ok());
        let candidate = engine
            .edited_candidate(|world| {
                world.insert(
                    "bd000000-0000-4000-8000-000000000001",
                    TerrainChunk {
                        owner: "bd000000-0000-4000-8000-000000000003".into(),
                        coordinate: [0, 0],
                    },
                )?;
                assert_eq!(
                    validate_world(world).unwrap_err(),
                    if child {
                        "Generated terrain cannot own game entities"
                    } else {
                        "Orphan terrain chunk"
                    }
                );
                world.remove_component::<TerrainChunk>("bd000000-0000-4000-8000-000000000001")?;
                assert!(validate_world(world).is_ok());
                Ok(())
            })
            .unwrap();
        assert_eq!(engine.snapshot().unwrap(), candidate.snapshot().unwrap());
    }
}
