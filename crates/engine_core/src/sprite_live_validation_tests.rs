use super::*;

#[test]
fn sprite_is_withheld_and_preserves_asset_reference_diagnostics() {
    let builder = EngineBuilder::new();
    let present = BTreeSet::from(["engine.transform3d@1", "engine.sprite@1"]);
    let withheld = builder
        .model_registry()
        .runtime_validation_components(&present);
    assert!(withheld.contains("engine.sprite@1"));

    // When light2d_receiver is present, presentation2d inspects sprite.orientation,
    // so engine.sprite@1 must stay materialized in JSON.
    let lit_present = BTreeSet::from([
        "engine.transform3d@1",
        "engine.sprite@1",
        engine_model::LIGHT2D_RECEIVER,
    ]);
    let lit_withheld = builder
        .model_registry()
        .runtime_validation_components(&lit_present);
    assert!(!lit_withheld.contains("engine.sprite@1"));

    // Invalid Sprite texture on a live world must emit both invalid_component and
    // invalid_asset_id with identical paths/messages to JSON validation.
    let id = "10000000-0000-4000-8000-000000000001";
    let scene = Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000000".into(),
        label: "Sprite live".into(),
        entities: BTreeMap::from([(
            id.into(),
            EntityDef {
                label: "Actor".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        "engine.sprite@1".into(),
                        json!(Sprite {
                            texture: "a".repeat(64),
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        )]),
    };
    let mut engine = builder.clone().build(scene, 0).unwrap();
    assert!(engine.world().validate().is_ok());

    // Mutate sprite texture in place to bypass insert validation and test world.validate().
    engine.world.get_mut::<Sprite>(id).unwrap().texture = "not-a-sha".into();
    let live_err = engine.world().validate().unwrap_err();
    let json_scene = engine.world().scene().unwrap();
    let json_diags = json_scene.validate_with_registry(builder.model_registry());
    let json_err = serde_json::to_string(&json_diags).unwrap();
    assert_eq!(live_err, json_err);
    assert!(live_err.contains("invalid_asset_id"), "{live_err}");
    assert!(
        live_err.contains("/components/engine.sprite@1/texture"),
        "{live_err}"
    );

    // Mixed-entity archetype (Sprite + Material, 2 asset-ref components) falls back
    // to JSON asset_references validation with exact diagnostic parity.
    let mixed_scene = Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000000".into(),
        label: "Mixed asset refs".into(),
        entities: BTreeMap::from([(
            id.into(),
            EntityDef {
                label: "Mixed".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        "engine.sprite@1".into(),
                        json!(Sprite {
                            texture: "a".repeat(64),
                            ..Default::default()
                        }),
                    ),
                    (
                        "engine.material@1".into(),
                        json!({
                            "color": [1.0, 1.0, 1.0],
                            "roughness": 0.5,
                            "metallic": 0.0,
                            "color_texture": "b".repeat(64)
                        }),
                    ),
                ]),
            },
        )]),
    };
    let mut mixed_engine = builder.clone().build(mixed_scene, 0).unwrap();
    assert!(mixed_engine.world().validate().is_ok());
    mixed_engine.world.get_mut::<Sprite>(id).unwrap().texture = "bad-sprite-tex".into();
    let mixed_live_err = mixed_engine.world().validate().unwrap_err();
    let mixed_json_err = serde_json::to_string(
        &mixed_engine
            .world()
            .scene()
            .unwrap()
            .validate_with_registry(builder.model_registry()),
    )
    .unwrap();
    assert_eq!(mixed_live_err, mixed_json_err);
}

#[test]
fn transform_only_dirty_rows_patch_in_place_with_exact_parity() {
    const ROOT: &str = "15200000-0000-4000-8000-000000000001";
    const CHILD: &str = "15200000-0000-4000-8000-000000000002";
    const LONE: &str = "15200000-0000-4000-8000-000000000003";

    let mut builder = EngineBuilder::new();
    builder
        .register_action("mode", "Step action mode", 0., 10.)
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("move_entities"), |world, ctx| {
            let mode = ctx.input.action("mode") as u32;
            match mode {
                1 => {
                    // Transform-only edit on root + lone; child moves via parent.
                    world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 1.5;
                    world.get_mut::<Transform>(LONE).unwrap().translation[1] -= 0.75;
                }
                2 => {
                    // Non-transform edit on LONE + transform edit on ROOT.
                    world.get_mut::<Transform>(ROOT).unwrap().scale = [1.25, 1.25, 1.0];
                    world.get_mut::<Sprite>(LONE).unwrap().flip_x = true;
                }
                _ => {}
            }
            Ok(())
        })
        .unwrap();

    let scene = Scene {
        schema_version: 1,
        id: "15200000-0000-4000-8000-000000000000".into(),
        label: "Transform patch test".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                EntityDef {
                    label: "Root".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "a".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                CHILD.into(),
                EntityDef {
                    label: "Child".into(),
                    parent: Some(ROOT.into()),
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [2.0, 0.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "b".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                LONE.into(),
                EntityDef {
                    label: "Lone".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "c".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };

    let mut dirty = builder.clone().build(scene.clone(), 1).unwrap();
    let mut per_tick = builder.build(scene, 1).unwrap();
    per_tick.set_presentation_mode(PresentationMode::PerTick);

    // Step 0 closes the initial world_swapped boundary so subsequent steps run incrementally.
    dirty.step(InputState::default()).unwrap();
    per_tick.step(InputState::default()).unwrap();
    let baseline_full_passes = dirty.presentation_receipt().full_passes;

    // Step 1: transform-only on ROOT (+ propagated CHILD) and LONE -> all 3 transform-patched!
    let step1 = InputState {
        actions: BTreeMap::from([("mode".into(), 1.0)]),
        messages: Vec::new(),
    };
    dirty.step(step1.clone()).unwrap();
    per_tick.step(step1).unwrap();
    assert_eq!(
        dirty.presentation_receipt().full_passes,
        baseline_full_passes
    );
    assert_eq!(dirty.presentation.transform_patched_last_step, 3);
    assert_eq!(dirty.presentation_ref(), per_tick.presentation_ref());
    assert_eq!(
        dirty.presentation_ref(),
        dirty.world().presentation().unwrap().as_slice()
    );

    // Step 2: ROOT (+ propagated CHILD) transform-only, LONE sprite changed -> 2 patched, 1 full.
    let step2 = InputState {
        actions: BTreeMap::from([("mode".into(), 2.0)]),
        messages: Vec::new(),
    };
    dirty.step(step2.clone()).unwrap();
    per_tick.step(step2).unwrap();
    assert_eq!(
        dirty.presentation_receipt().full_passes,
        baseline_full_passes
    );
    assert_eq!(dirty.presentation.transform_patched_last_step, 2);
    assert_eq!(dirty.presentation_ref(), per_tick.presentation_ref());
}

#[test]
fn root_presentation_transform_matches_cached_world_matrix_bit_for_bit() {
    let cases: &[(&str, Option<Transform>)] = &[
        ("default", Some(Transform::default())),
        (
            "pure_translation",
            Some(Transform {
                translation: [3.5, -2.25, 0.125],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            }),
        ),
        (
            "neg_zero_translation_and_rot",
            Some(Transform {
                translation: [-0.0, -0.0, -0.0],
                rotation: [-0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            }),
        ),
        (
            "rotated_and_scaled",
            Some(Transform {
                translation: [1.5, -4.0, 2.25],
                rotation: Quat::from_rotation_z(0.75).to_array(),
                scale: [2.0, 0.5, 3.0],
            }),
        ),
        (
            "negative_scale",
            Some(Transform {
                translation: [-1.0, 2.0, -3.0],
                rotation: Quat::from_rotation_y(-1.1).to_array(),
                scale: [-1.0, 2.0, 1.0],
            }),
        ),
        ("missing_transform", None),
    ];
    let mut entities = BTreeMap::new();
    for (idx, (_, tr)) in cases.iter().enumerate() {
        let id = format!("f0000000-0000-4000-8000-{:012x}", idx + 1);
        let mut components = BTreeMap::new();
        if tr.is_some() {
            components.insert(engine_model::TRANSFORM.into(), json!(Transform::default()));
        }
        entities.insert(
            id,
            EntityDef {
                label: format!("Case {idx}"),
                parent: None,
                components,
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "f0000000-0000-4000-8000-000000000000".into(),
        label: "Root transform parity".into(),
        entities,
    };
    let mut engine = EngineBuilder::new().build(scene, 1).unwrap();
    let world = &mut engine.world;
    for (idx, (label, tr)) in cases.iter().enumerate() {
        let id = format!("f0000000-0000-4000-8000-{:012x}", idx + 1);
        if let Some(tr) = tr {
            *world.get_mut::<Transform>(&id).unwrap() = tr.clone();
        }
        let entity = world.entities[&id].entity;
        let (fast_tr, fast_mat) = world.root_presentation_transform(&id, entity).unwrap();
        let oracle_mat = world.cached_world_matrix_for(&id, entity).unwrap();
        let oracle_tr = EngineWorld::decompose_world_matrix(&id, oracle_mat).unwrap();
        let oracle_mat = oracle_mat.to_cols_array_2d();
        assert_eq!(
            fast_tr.translation.map(f32::to_bits),
            oracle_tr.translation.map(f32::to_bits),
            "translation bits mismatch for {label}"
        );
        assert_eq!(
            fast_tr.rotation.map(f32::to_bits),
            oracle_tr.rotation.map(f32::to_bits),
            "rotation bits mismatch for {label}"
        );
        assert_eq!(
            fast_tr.scale.map(f32::to_bits),
            oracle_tr.scale.map(f32::to_bits),
            "scale bits mismatch for {label}"
        );
        for col in 0..4 {
            assert_eq!(
                fast_mat[col].map(f32::to_bits),
                oracle_mat[col].map(f32::to_bits),
                "matrix col {col} bits mismatch for {label}"
            );
        }
    }
    // Non-finite pure translation must produce the exact same error as cached_world_matrix_for.
    let id = "f0000000-0000-4000-8000-000000000001";
    world.get_mut::<Transform>(id).unwrap().translation[0] = f32::NAN;
    let entity = world.entities[id].entity;
    let fast_err = world.root_presentation_transform(id, entity).unwrap_err();
    let oracle_err = world.cached_world_matrix_for(id, entity).unwrap_err();
    assert_eq!(fast_err, oracle_err);
}

#[test]
fn deep_hierarchy_exceeding_stack_chain_spills_cleanly() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(activation::ActivationPlugin).unwrap();
    let mut entities = BTreeMap::new();
    let depth = 24usize;
    for i in 0..depth {
        let id = format!("e0000000-0000-4000-8000-{:012x}", i + 1);
        let parent = (i > 0).then(|| format!("e0000000-0000-4000-8000-{:012x}", i));
        let components = BTreeMap::from([(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [1.0, 0.0, 0.0],
                ..Default::default()
            }),
        )]);
        entities.insert(
            id,
            EntityDef {
                label: format!("Node {i}"),
                parent,
                components,
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "e0000000-0000-4000-8000-000000000000".into(),
        label: "Deep chain".into(),
        entities,
    };
    let engine = builder.build(scene, 1).unwrap();
    let leaf = format!("e0000000-0000-4000-8000-{:012x}", depth);
    let mat = engine.world().world_matrix(&leaf).unwrap();
    assert_eq!(mat.w_axis.x, depth as f32);
    assert!(engine.world().is_entity_active(&leaf));
    let pres = engine.world().presentation().unwrap();
    assert_eq!(pres.last().unwrap().translation[0], depth as f32);
}

#[test]
fn render_entity_size_budget_and_json_wire_parity() {
    let size = std::mem::size_of::<RenderEntity>();
    assert!(
        size <= 640,
        "RenderEntity grew past 640-byte budget (got {size} bytes; pre-boxing baseline was 2928 bytes)"
    );
    // Minimal RenderEntity omits every None optional field on the wire.
    let minimal_json = json!({
        "id": "f0000000-0000-4000-8000-000000000001",
        "label": "Minimal",
        "kind": "box",
        "translation": [1.0, 2.0, 3.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [0.5, 0.25, 0.75],
        "role": "object",
        "active": true,
        "roughness": 0.5,
        "metallic": 0.0,
        "material_override": false
    });
    let minimal: RenderEntity = serde_json::from_value(minimal_json.clone()).unwrap();
    let minimal_out = serde_json::to_value(&minimal).unwrap();
    assert_eq!(minimal_out, minimal_json);
    assert_eq!(
        canonical_hash(&minimal).unwrap(),
        canonical_hash(&minimal_out).unwrap()
    );

    // Populated boxed optional fields serialize identically to their unboxed wire payloads.
    let hash64 = "a".repeat(64);
    let mut populated = minimal.clone();
    populated.sprite = Some(Box::new(Sprite {
        texture: hash64.clone(),
        ..Default::default()
    }));
    populated.tilemap = Some(Box::new(Tilemap {
        texture: hash64.clone(),
        columns: 2,
        tiles: vec![Some(0), None],
        ..Default::default()
    }));
    populated.camera2d = Some(Box::new(
        serde_json::from_value(json!({"height": 10.0})).unwrap(),
    ));
    populated.surface = Some(Box::new(engine_model::SurfaceDefinition {
        program: hash64.clone(),
        parameters: BTreeMap::new(),
    }));
    populated.render_pipeline = Some(Box::new(engine_model::RenderPipeline::default()));
    populated.material_features = Some(Box::new(RenderMaterialFeatures::default()));
    populated.light2d = Some(Box::new(engine_model::Light2dDefinition::default()));
    populated.light2d_environment = Some(Box::new(engine_model::Light2dEnvironment::default()));
    populated.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver::default()));
    populated.pixel_snap = Some(Box::new(engine_model::PixelSnap::default()));
    populated.debug_draw = Some(Box::new(engine_model::DebugDraw::default()));
    populated.morph_weights = Some(Box::new(MorphWeights {
        weights: vec![0.25, 0.75],
    }));

    let populated_json = serde_json::to_value(&populated).unwrap();
    assert_eq!(
        populated_json["sprite"],
        serde_json::to_value(populated.sprite.as_deref().unwrap()).unwrap()
    );
    assert_eq!(
        populated_json["tilemap"],
        serde_json::to_value(populated.tilemap.as_deref().unwrap()).unwrap()
    );
    assert_eq!(
        populated_json["render_pipeline"],
        serde_json::to_value(populated.render_pipeline.as_deref().unwrap()).unwrap()
    );
    assert_eq!(
        populated_json["material_features"],
        serde_json::to_value(populated.material_features.as_deref().unwrap()).unwrap()
    );
    let round_trip: RenderEntity = serde_json::from_value(populated_json.clone()).unwrap();
    assert_eq!(round_trip, populated);
    assert_eq!(
        canonical_hash(&populated).unwrap(),
        canonical_hash(&populated_json).unwrap()
    );
}

#[test]
fn fast_checked_component_and_resource_encoders_match_serde() {
    let mut ecs = EcsWorld::new();
    let hash64 = "c".repeat(64);
    let tilemap = Tilemap {
        texture: hash64.clone(),
        tile_size: [1.5, 2.0],
        atlas_columns: 4,
        atlas_rows: 2,
        columns: 3,
        tiles: vec![Some(0), None, Some(7)],
        tint: [1.0, 0.5, 0.25, 0.75],
        layer: -3,
        filter: "linear".into(),
    };
    let cam_default = Camera2d {
        height: 12.0,
        minimum_width: 8.0,
        viewport_insets: [1.0, 2.0, 3.0, 4.0],
        offset: [0.0, 0.0],
    };
    let cam_offset = Camera2d {
        offset: [0.25, -0.5],
        ..cam_default.clone()
    };
    let e1 = ecs.spawn((tilemap.clone(), cam_default.clone())).id();
    let e2 = ecs.spawn(cam_offset.clone()).id();
    assert_eq!(
        encode_tilemap_checked(&ecs, e1, "engine.tilemap@1")
            .unwrap()
            .unwrap(),
        serde_json::to_value(&tilemap).unwrap()
    );
    assert_eq!(
        encode_camera2d_checked(&ecs, e1, "engine.camera2d@1")
            .unwrap()
            .unwrap(),
        serde_json::to_value(&cam_default).unwrap()
    );
    assert_eq!(
        encode_camera2d_checked(&ecs, e2, "engine.camera2d@1")
            .unwrap()
            .unwrap(),
        serde_json::to_value(&cam_offset).unwrap()
    );

    let lifecycle = entity_lifecycle::EntityLifecycle {
        serial: 7,
        generations: BTreeMap::from([("00000000-0000-4000-8000-000000000001".into(), 3)]),
    };
    assert_eq!(
        encode_entity_lifecycle_checked(&lifecycle, ENTITY_LIFECYCLE).unwrap(),
        serde_json::to_value(&lifecycle).unwrap()
    );

    let prev_empty = PreviousActions::default();
    assert_eq!(
        encode_previous_actions_checked(&prev_empty, PREVIOUS_ACTIONS).unwrap(),
        serde_json::to_value(&prev_empty).unwrap()
    );
    let prev_nonempty = PreviousActions {
        actions: BTreeMap::from([("jump".into(), 1.0_f32), ("move_x".into(), -0.5_f32)]),
    };
    assert_eq!(
        encode_previous_actions_checked(&prev_nonempty, PREVIOUS_ACTIONS).unwrap(),
        serde_json::to_value(&prev_nonempty).unwrap()
    );

    let batches_empty = SpriteBatches2d::default();
    assert_eq!(
        encode_sprite_batches_checked(&batches_empty, SPRITE_BATCHES2D).unwrap(),
        serde_json::to_value(&batches_empty).unwrap()
    );
    let mut batches = SpriteBatches2d::default();
    batches.push_instance(
        &hash64,
        "nearest",
        2,
        engine_model::SpriteBlend::Alpha,
        engine_model::SpriteInstance2d::default(),
    );
    batches.push_instance(
        &hash64,
        "linear",
        -1,
        engine_model::SpriteBlend::Additive,
        engine_model::SpriteInstance2d {
            id: 42,
            position: [1.0, 2.0, 3.0],
            rotation: 0.5,
            size: [2.0, 4.0],
            anchor: [0.25, 0.75],
            uv_rect: [0.0, 0.0, 0.5, 0.5],
            tint: [1.0, 0.5, 0.25, 0.5],
            flip_x: true,
            flip_y: true,
        },
    );
    assert_eq!(
        encode_sprite_batches_checked(&batches, SPRITE_BATCHES2D).unwrap(),
        serde_json::to_value(&batches).unwrap()
    );

    let bad_prev = PreviousActions {
        actions: BTreeMap::from([("nan".into(), f32::NAN)]),
    };
    assert!(encode_previous_actions_checked(&bad_prev, PREVIOUS_ACTIONS).is_err());
}

#[test]
fn parallel_direct_live_and_projected_validation_match_sequential_at_scale() {
    let mut entities = BTreeMap::new();
    for i in 0..640usize {
        entities.insert(
            format!("c1000000-0000-4000-8000-{i:012}"),
            EntityDef {
                label: format!("Unit {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        "engine.shape@1".into(),
                        json!({"kind":"box","color":[0.25,0.5,0.75]}),
                    ),
                    (
                        "engine.presentation@1".into(),
                        json!({"active":true,"role":"unit"}),
                    ),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "c0000000-0000-4000-8000-000000000000".into(),
        label: "Parallel direct-live validation parity".into(),
        entities,
    };
    let mut engine = EngineBuilder::new().build(scene.clone(), 11).unwrap();
    engine.step(InputState::default()).unwrap();

    // Inject invalid transforms in both early and late chunks and verify exact
    // diagnostic ordering matches full scene validation.
    let world = &mut engine.world;
    world
        .get_mut::<Transform>("c1000000-0000-4000-8000-000000000012")
        .unwrap()
        .scale = [0.0, 1.0, 1.0];
    world
        .get_mut::<Transform>("c1000000-0000-4000-8000-000000000610")
        .unwrap()
        .scale = [0.0, 1.0, 1.0];

    let direct_err = world.validate().unwrap_err();
    let projected_scene = world.scene().unwrap();
    let model_diags = projected_scene.validate_with_registry(&world.registry.model);
    let model_err = serde_json::to_string(&model_diags).unwrap();
    assert_eq!(direct_err, model_err);
    assert_eq!(model_diags.len(), 2);

    // Inject an ineligible NaN transform in the last chunk: direct-live must bail
    // cleanly so scene_projection produces the exact wire-number error.
    world
        .get_mut::<Transform>("c1000000-0000-4000-8000-000000000639")
        .unwrap()
        .translation[0] = f32::NAN;
    let nan_err = world.validate().unwrap_err();
    assert!(
        nan_err.contains("finite") || nan_err.contains("NaN") || nan_err.contains("wire"),
        "unexpected NaN error: {nan_err}"
    );
}
