use engine_core::{
    Camera2d, Component, EngineBuilder, EngineWorld, InputState, Presentation,
    PresentationModifierScope, RenderEntity, Sprite, SpriteBatches2d, SpriteBlend,
    SpriteInstance2d, SystemDescriptor, TickContext, Tilemap, Transform,
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const MARKER: &str = "test.anim_marker@1";

#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct AnimMarker {
    tint_r: f32,
}

fn uuid(n: u32) -> String {
    format!("a0000000-0000-4000-8000-{n:012x}")
}

fn sprite_entity(x: f32, marker: Option<f32>) -> EntityDef {
    let mut components = BTreeMap::from([
        (
            engine_model::TRANSFORM.to_owned(),
            json!({"translation": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}),
        ),
        (
            "engine.sprite@1".to_owned(),
            json!({"texture": "a".repeat(64)}),
        ),
        (
            "engine.presentation@1".to_owned(),
            json!({"active": true, "role": "object"}),
        ),
    ]);
    if let Some(r) = marker {
        components.insert(MARKER.to_owned(), json!({"tint_r": r}));
    }
    EntityDef {
        label: "Sprite".into(),
        parent: None,
        components,
    }
}

fn apply_marker(world: &EngineWorld, rows: &mut [RenderEntity]) -> Result<(), String> {
    for row in rows {
        if let Some(marker) = world.get::<AnimMarker>(&row.id)
            && let Some(sprite) = &mut row.sprite
        {
            sprite.tint[0] = marker.tint_r;
        }
    }
    Ok(())
}

fn move_all_sprites(world: &mut EngineWorld, _ctx: &TickContext) -> Result<(), String> {
    let ids: Vec<String> = world.ids().into_iter().collect();
    for id in ids {
        if let Some(tr) = world.get_mut::<Transform>(&id) {
            tr.translation[0] += 0.5;
        }
    }
    Ok(())
}

#[test]
fn gated_presentation_modifiers_skip_absent_and_partition_mixed_worlds() {
    let build_with_entities = |entities: BTreeMap<String, EntityDef>| {
        let mut builder = EngineBuilder::new();
        builder
            .register_component::<AnimMarker>(
                MARKER,
                json!({"fields": {"tint_r": {"type": "number"}}}),
                |m| {
                    if m.tint_r.is_finite() && (0.0..=16.0).contains(&m.tint_r) {
                        Ok(())
                    } else {
                        Err("invalid marker".into())
                    }
                },
            )
            .unwrap();
        builder
            .add_scoped_presentation_modifier_when_present(
                "test.marker_row_local@1",
                PresentationModifierScope::RowLocal,
                MARKER,
                apply_marker,
            )
            .unwrap();
        builder
            .add_scoped_presentation_modifier_when_present(
                "test.marker_rows@1",
                PresentationModifierScope::Rows {
                    reads: vec![MARKER.into()],
                },
                MARKER,
                apply_marker,
            )
            .unwrap();
        builder
            .add_system(SystemDescriptor::new("move_all"), move_all_sprites)
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: uuid(999_999),
            label: "Gated presentation".into(),
            entities,
        };
        builder.build(scene, 7).unwrap()
    };

    // Case 1: Zero entities carry MARKER -> modifiers skipped, all 20 moving sprites use TransformPatch.
    let mut absent_entities = BTreeMap::new();
    for i in 1..=20 {
        absent_entities.insert(uuid(i), sprite_entity(i as f32, None));
    }
    let mut engine = build_with_entities(absent_entities);
    // First step after build clears the initial `world_swapped` boundary; second step runs DirtyRows.
    engine.step(InputState::default()).unwrap();
    engine.step(InputState::default()).unwrap();
    let receipt = engine.presentation_receipt();
    assert_eq!(receipt.dirty_rows_last_step, 20);
    assert_eq!(receipt.transform_patched_last_step, 20);
    assert_eq!(receipt.full_rebuilt_last_step, 0);
    assert_eq!(receipt.modifiers_run_last_step, 0);
    assert_eq!(
        engine.presentation_ref(),
        engine.world().presentation().unwrap().as_slice()
    );

    // Case 2: Mixed world — 3 entities carry MARKER, 25 do not.
    // All 25 unmarked sprites stay on TransformPatch while the 3 marked sprites run modifiers.
    let mut mixed_entities = BTreeMap::new();
    for i in 1..=28 {
        let marker = (i <= 3).then_some(2.0 + i as f32);
        mixed_entities.insert(uuid(i), sprite_entity(i as f32, marker));
    }
    let mut mixed = build_with_entities(mixed_entities);
    mixed.step(InputState::default()).unwrap();
    mixed.step(InputState::default()).unwrap();
    let receipt = mixed.presentation_receipt();
    assert_eq!(receipt.dirty_rows_last_step, 28);
    assert_eq!(receipt.transform_patched_last_step, 25);
    assert_eq!(receipt.full_rebuilt_last_step, 0);
    assert_eq!(receipt.modifiers_run_last_step, 2);
    assert_eq!(
        mixed.presentation_ref(),
        mixed.world().presentation().unwrap().as_slice()
    );
    let marked_row = mixed
        .presentation_ref()
        .iter()
        .find(|r| r.id == uuid(2))
        .unwrap();
    assert_eq!(marked_row.sprite.as_ref().unwrap().tint[0], 4.0);
}

#[test]
fn direct_live_sprite_validation_catches_bad_texture_and_conflicts() {
    // 64 valid sprites + transforms + presentation validate cleanly via direct-live path.
    let mut valid_entities = BTreeMap::new();
    for i in 1..=64 {
        valid_entities.insert(uuid(i), sprite_entity(i as f32, None));
    }
    let valid_scene = Scene {
        schema_version: 1,
        id: uuid(888_888),
        label: "Direct live sprites".into(),
        entities: valid_entities,
    };
    let mut valid_engine = EngineBuilder::new().build(valid_scene, 1).unwrap();
    valid_engine.step(InputState::default()).unwrap();
    assert!(valid_engine.world().validate().is_ok());

    fn corrupt_sprite_texture(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if ctx.tick == 0 {
            let id = uuid(1);
            world.get_mut::<Sprite>(&id).unwrap().texture = "not-a-sha256".into();
        }
        Ok(())
    }
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("corrupt"), corrupt_sprite_texture)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: uuid(777_777),
        label: "Corrupt sprite".into(),
        entities: BTreeMap::from([(uuid(1), sprite_entity(0.0, None))]),
    };
    let mut engine = builder.build(scene, 1).unwrap();
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(err.contains("invalid_asset_id") || err.contains("64-character"));

    // Conflicting Sprite + Shape on same entity must still trigger presentation2d scene validator.
    let mut bad_entity = sprite_entity(0.0, None);
    bad_entity.components.insert(
        engine_model::SHAPE.to_owned(),
        json!({"kind": "box", "color": [1.0, 1.0, 1.0]}),
    );
    let conflict_scene = Scene {
        schema_version: 1,
        id: uuid(777_778),
        label: "Conflict".into(),
        entities: BTreeMap::from([(uuid(1), bad_entity)]),
    };
    let conflict_err = EngineBuilder::new().build(conflict_scene, 1).err().unwrap();
    assert!(conflict_err.contains("conflicting_presentation"));
}

#[test]
fn streaming_state_hash_matches_snapshot_oracle_across_resources_components_and_events() {
    fn tick_world(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if let Some(tr) = world.get_mut::<Transform>(&uuid(1)) {
            tr.translation[0] += 1.25;
        }
        if let Some(batches) = world.sprite_batches_mut() {
            batches.clear_instances();
            for i in 0..32u32 {
                batches.push_instance(
                    &"b".repeat(64),
                    "linear",
                    1,
                    SpriteBlend::Additive,
                    SpriteInstance2d {
                        id: i + 1,
                        position: [i as f32 + ctx.tick as f32, -2.5, 0.25],
                        rotation: 0.5,
                        tint: [3.0, 1.5, 0.5, 0.9],
                        ..Default::default()
                    },
                );
            }
        }
        world.emit("test.ping", &uuid(1), None, "hello");
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .register_action("fire", "Fire action", 0.0, 1.0)
        .unwrap();
    builder.enable_action_edges().unwrap();
    builder.enable_sprite_batches().unwrap();
    builder
        .add_plugin(TimePlugin {
            domains: vec![TimeDomain {
                name: "gameplay".into(),
                pause_policy: PausePolicy::FollowPlayer,
                scale: 1024,
            }],
        })
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("tick_world"), tick_world)
        .unwrap();

    let mut cam_entity = EntityDef {
        label: "Camera".into(),
        parent: None,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.to_owned(),
                json!({"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}),
            ),
            (
                "engine.camera2d@1".to_owned(),
                json!({"height": 12.0, "offset": [1.5, -0.5]}),
            ),
            (
                "engine.presentation@1".to_owned(),
                json!({"active": true, "role": "camera"}),
            ),
        ]),
    };
    let tile_entity = EntityDef {
        label: "Tiles".into(),
        parent: None,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.to_owned(),
                json!({"translation": [0.0, 0.0, -1.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}),
            ),
            (
                "engine.tilemap@1".to_owned(),
                json!({
                    "texture": "c".repeat(64),
                    "columns": 2,
                    "tile_size": [1.0, 1.0],
                    "atlas_columns": 2,
                    "atlas_rows": 2,
                    "tiles": [0, null, 1, 2],
                    "tint": [2.0, 1.0, 1.0, 1.0]
                }),
            ),
        ]),
    };
    let _ = &mut cam_entity;
    let scene = Scene {
        schema_version: 1,
        id: uuid(666_666),
        label: "Hash parity".into(),
        entities: BTreeMap::from([
            (uuid(1), sprite_entity(0.0, None)),
            (uuid(2), cam_entity),
            (uuid(3), tile_entity),
        ]),
    };
    let mut engine = builder.build(scene, 42).unwrap();

    for tick in 0..4 {
        let mut input = InputState::default();
        input
            .actions
            .insert("fire".into(), if tick % 2 == 0 { 1.0 } else { 0.0 });
        engine.step(input).unwrap();
        let streamed = engine.state_hash().unwrap();
        let oracle = engine.snapshot().unwrap().state_hash;
        assert_eq!(streamed, oracle, "digest mismatch on tick {tick}");
    }

    // Verify checked_components_batch matches single component_json reads.
    let e1 = uuid(1);
    let e2 = uuid(2);
    let e3 = uuid(3);
    let requests = [
        (e1.as_str(), engine_model::TRANSFORM),
        (e1.as_str(), "engine.sprite@1"),
        (e1.as_str(), "engine.camera2d@1"),
        (e2.as_str(), "engine.camera2d@1"),
        (e2.as_str(), "engine.presentation@1"),
        (e3.as_str(), "engine.tilemap@1"),
    ];
    let batch = engine.world().checked_components_batch(&requests).unwrap();
    for ((id, comp), got) in requests.iter().zip(batch.iter()) {
        assert_eq!(got, &engine.world().component_json(id, comp).unwrap());
    }
    assert!(batch[2].is_none());
    assert!(
        engine
            .world()
            .checked_components_batch(&[("missing-id", engine_model::TRANSFORM)])
            .is_err()
    );
    assert!(
        engine
            .world()
            .checked_components_batch(&[(e1.as_str(), "unknown.comp@1")])
            .is_err()
    );
    let _ = (
        std::any::type_name::<Camera2d>(),
        std::any::type_name::<Tilemap>(),
        std::any::type_name::<Presentation>(),
        std::any::type_name::<SpriteBatches2d>(),
    );
}
