use engine_core::{EngineBuilder, InputState, Sprite, Tilemap, Transform};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn builtin_2d_components_validate_present_and_restore_without_a_game_plugin() {
    let sprite: Sprite =
        serde_json::from_value(json!({"texture":"a".repeat(64),"size":[2,3],"layer":4})).unwrap();
    let model: engine_model::Sprite =
        serde_json::from_value(serde_json::to_value(&sprite).unwrap()).unwrap();
    model.validate().unwrap();
    let map = Tilemap {
        texture: "b".repeat(64),
        columns: 2,
        tiles: vec![Some(0), None],
        ..Default::default()
    };
    let model: engine_model::Tilemap =
        serde_json::from_value(serde_json::to_value(&map).unwrap()).unwrap();
    model.validate().unwrap();
    let id = "80000000-0000-4000-8000-000000000002";
    let scene = Scene {
        schema_version: 1,
        id: "80000000-0000-4000-8000-000000000001".into(),
        label: "2D validation".into(),
        entities: BTreeMap::from([(
            id.into(),
            EntityDef {
                label: "Sprite".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (
                        "engine.sprite@1".into(),
                        serde_json::to_value(&sprite).unwrap(),
                    ),
                ]),
            },
        )]),
    };
    let mut engine = EngineBuilder::new().build(scene, 17).unwrap();
    assert_eq!(engine.presentation()[0].sprite.as_deref(), Some(&sprite));
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(3, InputState::default()).unwrap();
    engine
        .restore(serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap())
        .unwrap();
    assert_eq!(engine.presentation()[0].sprite.as_deref(), Some(&sprite));
}

#[test]
fn camera_selection_and_global_tile_budget_are_validated_before_rendering() {
    let builder = EngineBuilder::new();
    let mut scene = Scene {
        schema_version: 1,
        id: "80000000-0000-4000-8000-000000000001".into(),
        label: "Bounded2D".into(),
        entities: BTreeMap::new(),
    };
    for index in 2..=3 {
        scene.entities.insert(
            format!("80000000-0000-4000-8000-{index:012}"),
            EntityDef {
                label: "Camera".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (
                        "engine.camera2d@1".into(),
                        json!({"height":12,"minimum_width":11}),
                    ),
                ]),
            },
        );
    }
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "camera_limit")
    );
    scene
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .insert(
            "engine.presentation@1".into(),
            json!({"active":false,"role":"camera"}),
        );
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    for index in 4..=8 {
        scene.entities.insert(
            format!("80000000-0000-4000-8000-{index:012}"),
            EntityDef {
                label: "Large map".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (
                        "engine.tilemap@1".into(),
                        serde_json::to_value(Tilemap {
                            texture: "b".repeat(64),
                            columns: 128,
                            tiles: vec![None; 16384],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );
    }
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "sprite_limit")
    );
}

#[test]
fn camera_insets_are_typed_defaulted_and_validated() {
    let value = json!({"height":8.8,"minimum_width":11,"viewport_insets":[108,12,136,12]});
    let core: engine_core::Camera2d = serde_json::from_value(value.clone()).unwrap();
    let model: engine_model::Camera2d = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(core.viewport_insets, model.viewport_insets);
    let defaulted: engine_core::Camera2d = serde_json::from_value(json!({"height":12})).unwrap();
    assert_eq!(defaulted.viewport_insets, [0.; 4]);
    let registry = EngineBuilder::new();
    let validate = |camera| {
        let scene: Scene = serde_json::from_value(json!({
            "schema_version":1,"id":"80000000-0000-4000-8000-000000000001","label":"Inset camera",
            "entities":{"80000000-0000-4000-8000-000000000002":{"label":"Camera","components":{
                "engine.transform3d@1":serde_json::to_value(Transform::default()).unwrap(),
                "engine.camera2d@1":camera
            }}}
        }))
        .unwrap();
        scene.validate_with_registry(registry.model_registry())
    };
    assert!(validate(value.clone()).is_empty());
    let mut negative = value.clone();
    negative["viewport_insets"][0] = json!(-1);
    assert!(!validate(negative).is_empty());
    let mut oversized = value;
    oversized["viewport_insets"][3] = json!(4097);
    assert!(!validate(oversized).is_empty());
}
