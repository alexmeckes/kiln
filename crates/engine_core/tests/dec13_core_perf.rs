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

#[test]
fn last_step_delta_tracks_entities_resources_structural_and_events_deterministically() {
    fn scripted_step(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        match ctx.tick {
            // Tick 0: first step (post-build world_swapped)
            0 => {}
            // Tick 1: mutate one entity + sprite_batches + emit 2 events
            1 => {
                world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] += 2.0;
                world.sprite_batches_mut().unwrap().push_instance(
                    &"a".repeat(64),
                    "nearest",
                    0,
                    SpriteBlend::Alpha,
                    SpriteInstance2d::default(),
                );
                world.emit("test.a", &uuid(1), None, "one");
                world.emit("test.b", &uuid(1), None, "two");
            }
            // Tick 2: completely idle tick -> empty delta
            2 => {}
            // Tick 3: despawn entity 2 -> appears in changed_entities + entity_lifecycle touched
            3 => {
                world.despawn(&uuid(2))?;
            }
            _ => {}
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder.enable_sprite_batches().unwrap();
    builder
        .add_system(SystemDescriptor::new("scripted"), scripted_step)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: uuid(555_555),
        label: "Step delta".into(),
        entities: BTreeMap::from([
            (uuid(1), sprite_entity(0.0, None)),
            (uuid(2), sprite_entity(5.0, None)),
        ]),
    };
    let mut engine = builder.build(scene, 9).unwrap();

    // Before stepping, delta is empty at tick 0.
    let initial = engine.last_step_delta();
    assert_eq!(initial.tick, 0);
    assert!(initial.changed_entities.is_empty());
    assert!(initial.touched_resources.is_empty());
    assert_eq!(initial.event_count, 0);

    // Step 1 (ctx.tick == 0 -> tick 1): post-build world_swapped covers all live entities & resources.
    engine.step(InputState::default()).unwrap();
    let d1 = engine.last_step_delta();
    assert_eq!(d1.tick, 1);
    assert_eq!(d1.changed_entities, vec![uuid(1), uuid(2)]);
    assert_eq!(d1.event_count, 0);

    // Step 2 (ctx.tick == 1 -> tick 2): only uuid(1), sprite_batches@1, and 2 events.
    engine.step(InputState::default()).unwrap();
    let d2 = engine.last_step_delta();
    assert_eq!(d2.tick, 2);
    assert_eq!(d2.changed_entities, vec![uuid(1)]);
    assert_eq!(
        d2.touched_resources,
        vec![engine_core::SPRITE_BATCHES2D.to_owned()]
    );
    assert_eq!(d2.event_count, 2);

    // Step 3 (ctx.tick == 2 -> tick 3): idle step -> completely empty.
    engine.step(InputState::default()).unwrap();
    let d3 = engine.last_step_delta();
    assert_eq!(d3.tick, 3);
    assert!(d3.changed_entities.is_empty());
    assert!(d3.touched_resources.is_empty());
    assert_eq!(d3.event_count, 0);

    // Step 4 (ctx.tick == 3 -> tick 4): despawn uuid(2).
    engine.step(InputState::default()).unwrap();
    let d4 = engine.last_step_delta();
    assert_eq!(d4.tick, 4);
    assert_eq!(d4.changed_entities, vec![uuid(2)]);
    assert_eq!(
        d4.touched_resources,
        vec![engine_core::ENTITY_LIFECYCLE.to_owned()]
    );
    assert_eq!(d4.event_count, 0);
}

#[test]
fn flat_world_typed_query_and_periodic_validation_preserve_exact_parity() {
    use engine_core::{
        PresentationMode, ValidationPolicy,
        typed_queries::{Read, TypedQuery, Write},
    };

    fn move_and_tint(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let mut q = TypedQuery::<(Write<Transform>, Read<Sprite>)>::new();
        q.for_each(world, |_id, (tr, _sprite)| {
            tr.translation[0] += 0.25;
            Ok(())
        })?;
        // On tick 2, also mutate Sprite on entity 3 so it must take full_rebuilt while others patch.
        if ctx.tick == 2 {
            world.get_mut::<Sprite>(&uuid(3)).unwrap().tint[1] = 0.5;
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("move_and_tint"), move_and_tint)
        .unwrap();
    let mut entities = BTreeMap::new();
    for i in 1..=32 {
        entities.insert(uuid(i), sprite_entity(i as f32, None));
    }
    let scene = Scene {
        schema_version: 1,
        id: uuid(444_444),
        label: "Flat fast path".into(),
        entities,
    };
    let mut fast = builder.clone().build(scene.clone(), 11).unwrap();
    fast.set_validation_policy(ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    let mut oracle = builder.build(scene, 11).unwrap();
    oracle.set_presentation_mode(PresentationMode::PerTick);

    for tick in 0..4 {
        fast.step(InputState::default()).unwrap();
        oracle.step(InputState::default()).unwrap();
        assert_eq!(fast.presentation_ref(), oracle.presentation_ref());
        assert_eq!(fast.state_hash().unwrap(), oracle.state_hash().unwrap());
        if tick == 1 {
            // Flat world direct path: all 32 moving root sprites transform-patched, 0 hierarchy cache churn.
            let receipt = fast.presentation_receipt();
            assert_eq!(receipt.dirty_rows_last_step, 32);
            assert_eq!(receipt.transform_patched_last_step, 32);
            assert_eq!(receipt.full_rebuilt_last_step, 0);
            assert_eq!(fast.world().hierarchy_stats().matrices_recomputed, 0);
        }
        if tick == 2 {
            // Entity 3 mutated both Transform and Sprite -> 31 transform-patched, 1 full rebuilt.
            let receipt = fast.presentation_receipt();
            assert_eq!(receipt.dirty_rows_last_step, 32);
            assert_eq!(receipt.transform_patched_last_step, 31);
            assert_eq!(receipt.full_rebuilt_last_step, 1);
        }
    }
}

#[test]
fn single_pass_direct_live_preserves_projection_first_fallback_and_diagnostic_order() {
    // Entity 1 has a semantic Sprite error (bad texture), Entity 2 has an ineligible NaN Transform.
    // Single-pass validate_direct_live must bail cleanly to scene_projection so the projection-first
    // wire-number error on Entity 2 still wins (identical to the 2-pass algorithm).
    fn inject_mixed_faults(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if ctx.tick == 1 {
            world.get_mut::<Sprite>(&uuid(1)).unwrap().texture = "bad-id".into();
            world.get_mut::<Transform>(&uuid(2)).unwrap().translation[0] = f32::NAN;
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("fault"), inject_mixed_faults)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: uuid(333_333),
        label: "Fallback order".into(),
        entities: BTreeMap::from([
            (uuid(1), sprite_entity(0.0, None)),
            (uuid(2), sprite_entity(1.0, None)),
        ]),
    };
    let mut full_engine = builder.clone().build(scene.clone(), 5).unwrap();
    full_engine.step(InputState::default()).unwrap();
    let full_err = full_engine.step(InputState::default()).unwrap_err();
    // Single-pass validate_direct_live must bail cleanly on Entity 2's NaN Transform so
    // scene_projection encodes NaN -> null and emits all three diagnostics in exact order.
    let diags: Vec<serde_json::Value> = serde_json::from_str(&full_err).unwrap();
    assert_eq!(diags.len(), 3, "unexpected diagnostics: {full_err}");
    assert_eq!(diags[0]["code"], "invalid_component");
    assert!(diags[0]["path"].as_str().unwrap().contains(&uuid(1)));
    assert_eq!(diags[1]["code"], "invalid_asset_id");
    assert!(diags[1]["path"].as_str().unwrap().contains(&uuid(1)));
    assert_eq!(diags[2]["code"], "invalid_component");
    assert!(diags[2]["path"].as_str().unwrap().contains(&uuid(2)));
    assert!(
        diags[2]["message"]
            .as_str()
            .unwrap()
            .contains("invalid type: null"),
        "expected NaN->null fallback diagnostic on entity 2, got: {full_err}"
    );

    // Periodic(300) validate_changed pre-resolved validators must also catch corrupt Sprite on tick 1.
    fn inject_sprite_fault(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if ctx.tick == 1 {
            world.get_mut::<Sprite>(&uuid(1)).unwrap().texture = "bad-id".into();
        }
        Ok(())
    }
    let mut periodic_builder = EngineBuilder::new();
    periodic_builder
        .add_system(SystemDescriptor::new("sprite_fault"), inject_sprite_fault)
        .unwrap();
    let mut periodic = periodic_builder.build(scene, 5).unwrap();
    periodic
        .set_validation_policy(engine_core::ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    periodic.step(InputState::default()).unwrap();
    let periodic_err = periodic.step(InputState::default()).unwrap_err();
    assert!(
        periodic_err.contains("invalid_component") && periodic_err.contains("SHA256"),
        "expected invalid_component SHA256 error from validate_changed, got: {periodic_err}"
    );
}

#[test]
fn direct_component_hash_writers_match_snapshot_oracle_across_all_sprite_flags_and_builtins() {
    let mut entities = BTreeMap::new();
    // Entity 1: default Sprite + Transform + Presentation
    entities.insert(uuid(1), sprite_entity(1.5, None));
    // Entity 2: Sprite with EVERY optional skip_serializing_if field non-default!
    entities.insert(
        uuid(2),
        EntityDef {
            label: "Full flags sprite".into(),
            parent: Some(uuid(1)),
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.to_owned(),
                    json!({
                        "translation": [-0.0, 2.5, -3.25],
                        "rotation": [0.0, 0.0, 0.70710677, 0.70710677],
                        "scale": [2.0, 0.5, 1.25]
                    }),
                ),
                (
                    "engine.sprite@1".to_owned(),
                    json!({
                        "texture": "d".repeat(64),
                        "size": [2.5, 3.5],
                        "anchor": [0.25, 0.75],
                        "uv_rect": [0.125, 0.25, 0.875, 0.75],
                        "flip_x": true,
                        "flip_y": true,
                        "tint": [4.0, 2.0, 0.5, 0.75],
                        "layer": -42,
                        "filter": "nearest",
                        "orientation": "camera_plane",
                        "pixel_scale": true,
                        "depth": "pivot",
                        "alpha": "cutout",
                        "outline_ids": false,
                        "blend": "additive"
                    }),
                ),
                (
                    "engine.presentation@1".to_owned(),
                    json!({"active": false, "role": "hero"}),
                ),
            ]),
        },
    );
    // Entity 3: 3D Shape + Body + Transform (tests direct Shape/Body writers)
    entities.insert(
        uuid(3),
        EntityDef {
            label: "Prop".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.to_owned(),
                    json!({
                        "translation": [10.0, -5.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }),
                ),
                (
                    engine_model::SHAPE.to_owned(),
                    json!({"kind": "capsule", "color": [0.25, 0.5, 0.75]}),
                ),
                (
                    engine_model::BODY.to_owned(),
                    json!({"kind": "dynamic", "solid": true}),
                ),
            ]),
        },
    );
    let scene = Scene {
        schema_version: 1,
        id: uuid(222_222),
        label: "Direct hash writers".into(),
        entities,
    };
    let mut engine = EngineBuilder::new().build(scene, 77).unwrap();
    // Test before stepping and after stepping + mutating -0.0 into Transform.
    assert_eq!(
        engine.state_hash().unwrap(),
        engine.snapshot().unwrap().state_hash
    );
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine.state_hash().unwrap(),
        engine.snapshot().unwrap().state_hash
    );
    let cp = engine.checkpoint().unwrap();
    engine.restore(cp).unwrap();
    assert_eq!(
        engine.state_hash().unwrap(),
        engine.snapshot().unwrap().state_hash
    );
}

#[test]
fn fast_builtin_validators_catch_all_edge_faults_and_two_pointer_lifecycle_passes() {
    // 1. Dynamically spawn 32 entities so EntityLifecycle exercises the two-pointer subset check.
    fn spawn_batch_step(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if ctx.tick == 0 {
            let mut batch = BTreeMap::new();
            for i in 10..42u32 {
                batch.insert(uuid(i), sprite_entity(i as f32, None));
            }
            world.spawn_batch(batch)?;
        }
        Ok(())
    }
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("spawn_many"), spawn_batch_step)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: uuid(111_111),
        label: "Two pointer lifecycle".into(),
        entities: BTreeMap::from([(uuid(1), sprite_entity(0.0, None))]),
    };
    let mut engine = builder.build(scene, 3).unwrap();
    engine.step(InputState::default()).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.world().ids().len(), 33);
    assert!(engine.world().validate().is_ok());

    // 2. pixel_scale + linear filter on Sprite must still fault identically in Full and Periodic.
    fn corrupt_pixel_filter(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        if ctx.tick == 1 {
            let s = world.get_mut::<Sprite>(&uuid(2)).unwrap();
            s.pixel_scale = true;
            s.filter = "linear".into();
        }
        Ok(())
    }
    let mut b2 = EngineBuilder::new();
    b2.add_system(SystemDescriptor::new("bad_filter"), corrupt_pixel_filter)
        .unwrap();
    let s2 = Scene {
        schema_version: 1,
        id: uuid(111_112),
        label: "Filter fault".into(),
        entities: BTreeMap::from([
            (uuid(1), sprite_entity(0.0, None)),
            (uuid(2), sprite_entity(1.0, None)),
        ]),
    };
    let mut full = b2.clone().build(s2.clone(), 1).unwrap();
    full.step(InputState::default()).unwrap();
    let err_full = full.step(InputState::default()).unwrap_err();
    assert!(err_full.contains("pixel sprites need nearest filtering"));

    let mut periodic = b2.build(s2, 1).unwrap();
    periodic
        .set_validation_policy(engine_core::ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    periodic.step(InputState::default()).unwrap();
    let err_periodic = periodic.step(InputState::default()).unwrap_err();
    assert!(err_periodic.contains("pixel sprites need nearest filtering"));
}

#[test]
fn presentation_disabled_skips_publication_and_preserves_exact_state_hash_and_restore() {
    use engine_core::{PresentationMode, ValidationPolicy};

    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("move_all"), move_all_sprites)
        .unwrap();
    let mut entities = BTreeMap::new();
    for i in 1..=24 {
        entities.insert(uuid(i), sprite_entity(i as f32, None));
    }
    let scene = Scene {
        schema_version: 1,
        id: uuid(111_201),
        label: "Disabled presentation parity".into(),
        entities,
    };

    let mut headless_builder = builder.clone();
    headless_builder.set_presentation_mode(PresentationMode::Disabled);
    let mut headless = headless_builder.build(scene.clone(), 42).unwrap();
    headless
        .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    let mut normal = builder.build(scene, 42).unwrap();

    assert_eq!(headless.presentation_mode(), PresentationMode::Disabled);
    assert!(headless.presentation_ref().is_empty());
    assert_eq!(headless.state_hash().unwrap(), normal.state_hash().unwrap());

    headless.advance(16, InputState::default()).unwrap();
    normal.advance(16, InputState::default()).unwrap();

    assert!(headless.presentation_ref().is_empty());
    let receipt = headless.presentation_receipt();
    assert_eq!(receipt.rows, 0);
    assert_eq!(receipt.dirty_rows_last_step, 0);
    assert_eq!(receipt.transform_patched_last_step, 0);
    assert_eq!(receipt.full_rebuilt_last_step, 0);
    assert_eq!(headless.state_hash().unwrap(), normal.state_hash().unwrap());

    // Re-enabling DirtyRows must immediately rebuild the full presentation matching `normal`.
    headless.set_presentation_mode(PresentationMode::DirtyRows);
    headless.step(InputState::default()).unwrap();
    normal.step(InputState::default()).unwrap();
    assert_eq!(headless.presentation_ref(), normal.presentation_ref());
    assert_eq!(headless.state_hash().unwrap(), normal.state_hash().unwrap());
}

#[test]
fn zero_clone_advance_and_step_reusing_input_match_step_deterministically() {
    fn move_from_input(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let dx = ctx.input.action("move_x");
        let boost = if world.action_pressed(&ctx.input, "dash") {
            2.0
        } else {
            1.0
        };
        if let Some(tr) = world.get_mut::<Transform>(&uuid(1)) {
            tr.translation[0] += dx * boost;
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .register_action("move_x", "Move X", -1.0, 1.0)
        .unwrap();
    builder.register_action("dash", "Dash", 0.0, 1.0).unwrap();
    builder.enable_action_edges().unwrap();
    builder
        .add_system(SystemDescriptor::new("move_from_input"), move_from_input)
        .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: uuid(111_202),
        label: "Zero-clone advance parity".into(),
        entities: BTreeMap::from([(uuid(1), sprite_entity(0.0, None))]),
    };

    let mut via_advance = builder.clone().build(scene.clone(), 99).unwrap();
    let mut via_reuse = builder.clone().build(scene.clone(), 99).unwrap();
    let mut via_step = builder.build(scene, 99).unwrap();

    let mut held = InputState::default();
    held.actions.insert("move_x".into(), 0.75);
    held.actions.insert("dash".into(), 1.0);

    via_advance.advance(12, held.clone()).unwrap();
    let mut reuse_buf = held.clone();
    for _ in 0..12 {
        via_reuse.step_reusing_input(&mut reuse_buf).unwrap();
    }
    assert_eq!(reuse_buf.actions, held.actions);
    for _ in 0..12 {
        via_step.step(held.clone()).unwrap();
    }
    assert_eq!(
        via_advance.state_hash().unwrap(),
        via_step.state_hash().unwrap()
    );
    assert_eq!(
        via_reuse.state_hash().unwrap(),
        via_step.state_hash().unwrap()
    );

    // Transition actions back to zero and verify previous_actions clears identically.
    let mut idle = InputState::default();
    via_advance.advance(4, idle.clone()).unwrap();
    for _ in 0..4 {
        via_reuse.step_reusing_input(&mut idle).unwrap();
        via_step.step(InputState::default()).unwrap();
    }
    assert_eq!(
        via_advance.state_hash().unwrap(),
        via_step.state_hash().unwrap()
    );
    assert_eq!(
        via_reuse.state_hash().unwrap(),
        via_step.state_hash().unwrap()
    );
    assert!(
        via_reuse
            .world()
            .resource::<engine_core::PreviousActions>()
            .unwrap()
            .actions
            .is_empty()
    );
}

#[test]
#[ignore = "manual release benchmark for Engine::advance throughput"]
fn bench_engine_advance_throughput() {
    use engine_core::{PresentationMode, ValidationPolicy};
    use std::time::Instant;

    fn move_entities(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let dx = ctx.input.action("move_x") * 0.25;
        let mut q = engine_core::typed_queries::TypedQuery::<(
            engine_core::typed_queries::Write<Transform>,
        )>::new();
        q.for_each(world, |_id, (tr,)| {
            tr.translation[0] += dx;
            Ok(())
        })?;
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .register_action("move_x", "Move X", -1.0, 1.0)
        .unwrap();
    builder
        .register_action("move_y", "Move Y", -1.0, 1.0)
        .unwrap();
    builder.register_action("dash", "Dash", 0.0, 1.0).unwrap();
    builder.enable_action_edges().unwrap();
    builder
        .add_system(SystemDescriptor::new("move_entities"), move_entities)
        .unwrap();

    let mut entities = BTreeMap::new();
    for i in 1..=64 {
        entities.insert(uuid(i), sprite_entity(i as f32, None));
    }
    let scene = Scene {
        schema_version: 1,
        id: uuid(111_203),
        label: "Advance throughput bench".into(),
        entities,
    };

    let mut input = InputState::default();
    input.actions.insert("move_x".into(), 1.0);
    input.actions.insert("move_y".into(), -0.5);
    input.actions.insert("dash".into(), 1.0);

    let total_ticks: u32 = 20_000;
    let chunk: u32 = 1000;

    // Mode 1: Default DirtyRows + Full validation (baseline mode)
    let mut e_default = builder.clone().build(scene.clone(), 7).unwrap();
    let t0 = Instant::now();
    for _ in 0..(total_ticks / chunk) {
        e_default.advance(chunk, input.clone()).unwrap();
    }
    let dt_default = t0.elapsed().as_secs_f64();
    let hash_default = e_default.state_hash().unwrap();

    // Mode 2: Headless Disabled presentation + Periodic(300) validation
    let mut b_headless = builder.clone();
    b_headless.set_presentation_mode(PresentationMode::Disabled);
    let mut e_headless = b_headless.build(scene, 7).unwrap();
    e_headless
        .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    let t1 = Instant::now();
    for _ in 0..(total_ticks / chunk) {
        e_headless.advance(chunk, input.clone()).unwrap();
    }
    let dt_headless = t1.elapsed().as_secs_f64();
    let hash_headless = e_headless.state_hash().unwrap();

    assert_eq!(hash_default, hash_headless);
    println!(
        "bench_engine_advance_throughput (64 sprites, {total_ticks} ticks): default={:.0} ticks/s ({:.3}s), headless_disabled={:.0} ticks/s ({:.3}s), hash={}",
        f64::from(total_ticks) / dt_default,
        dt_default,
        f64::from(total_ticks) / dt_headless,
        dt_headless,
        hash_default
    );
}
