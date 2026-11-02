use engine_core::{Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor};
use engine_features::visual_preview::{PreparedVisualOverrides, VisualOverrides};
use engine_features::{FeaturesTypesPlugin, UiLayoutRequest, resolve_world_ui_layout};
use engine_model::Scene;
use serde_json::json;
use std::collections::BTreeMap;

const LABEL: &str = "41000000-0000-4000-8000-000000000001";
const BOX: &str = "41000000-0000-4000-8000-000000000002";
fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"41000000-0000-4000-8000-000000000000","label":"Visual preview fixture","entities":{
        LABEL:{"label":"Label","parent":null,"components":{
            "engine.ui@1":{"text":"Original","rect":[0,0,320,48]},
            "engine.ui_state@1":{"text":"Sampled text","visible":true},
            "engine.ui_layout@1":{"height":{"kind":"px","value":48}},
            "engine.ui_style@1":{"overrides":{"normal":{"color":[0,1,0,1]},"hover":{"color":[0,0,1,1]}}}
        }},
        BOX:{"label":"Box","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.shape@1":{"kind":"box","color":[0.5,0.5,0.5]},
            "engine.material@1":{"color":[0.5,0.5,0.5],"roughness":0.5,"metallic":0}
        }}
    }})).unwrap()
}
fn engine() -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder.build(scene(), 17).unwrap()
}
fn request() -> VisualOverrides {
    serde_json::from_value(json!({
        "ui":{LABEL:{"text":"Preview","color":[1,0,0,1],"font_size":24,"height":{"kind":"px","value":64}}},
        "materials":{BOX:{"color":[1,0,0],"roughness":0.25,"emissive":[0.5,0,0]}}
    })).unwrap()
}
fn viewport() -> UiLayoutRequest {
    UiLayoutRequest {
        device: None,
        viewport: [640., 480.],
        scroll: BTreeMap::new(),
    }
}
#[test]
fn immutable_layout_materials_and_exact_continuation() {
    let mut engine = engine();
    let original = engine.checkpoint().unwrap();
    let original_ui = resolve_world_ui_layout(engine.world(), &viewport()).unwrap();
    let preview = PreparedVisualOverrides::prepare(&engine, request()).unwrap();
    let report = preview.ui_layout(&engine, &viewport()).unwrap();
    let label = &report.elements[LABEL];
    assert_eq!(label.rect[3], 64.);
    assert_eq!(
        label.visual_preview.as_ref().unwrap().text.as_deref(),
        Some("Preview")
    );
    assert_eq!(
        label.visual.as_ref().unwrap().hover.color,
        Some([1., 0., 0., 1.])
    );
    let mut entities = engine.presentation_ref().to_vec();
    preview.apply_materials(&engine, &mut entities).unwrap();
    let projected = entities.iter().find(|e| e.id == BOX).unwrap();
    assert_eq!(projected.color, [1., 0., 0.]);
    assert_eq!(
        projected.material_features.as_ref().unwrap().emissive,
        [0.5, 0., 0.]
    );
    assert_eq!(engine.checkpoint().unwrap(), original);
    assert_eq!(
        resolve_world_ui_layout(engine.world(), &viewport()).unwrap(),
        original_ui
    );
    engine.step(InputState::default()).unwrap();
    let continued = engine.snapshot().unwrap();
    engine.restore(original).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), continued);
}
#[test]
fn rejects_unsupported_fields_targets_and_bounds_as_one_batch() {
    let engine = engine();
    let before = engine.checkpoint().unwrap();
    for value in [
        json!({"ui":{LABEL:{"action":"fire"}}}),
        json!({"materials":{BOX:{"color_texture":"changed"}}}),
        json!({"physics":{}}),
    ] {
        assert!(serde_json::from_value::<VisualOverrides>(value).is_err());
    }
    for value in [
        json!({"ui":{LABEL:{"font_size":0}}}),
        json!({"ui":{LABEL:{"text":"x".repeat(4097)}}}),
        json!({"ui":{LABEL:{"height":{"kind":"px","value":-1}}}}),
        json!({"ui":{LABEL:{"text":"valid"}},"materials":{BOX:{"roughness":2}}}),
        json!({"materials":{LABEL:{"color":[1,0,0]}}}),
        json!({"ui":{BOX:{"text":"missing UI"}}}),
        json!({"ui":{"missing":{"text":"missing entity"}}}),
    ] {
        assert!(
            PreparedVisualOverrides::prepare(&engine, serde_json::from_value(value).unwrap())
                .is_err()
        );
    }
    let mut large = VisualOverrides::default();
    for n in 0..33 {
        large.ui.insert(n.to_string(), Default::default());
    }
    assert!(PreparedVisualOverrides::prepare(&engine, large).is_err());
    assert_eq!(engine.checkpoint().unwrap(), before);
}
#[test]
fn recycled_uuid_cannot_inherit_preview() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
        .add_system(SystemDescriptor::new("test.recycle"), |world, _| {
            let original = world.scene()?.entities[BOX].clone();
            world.apply_entity_batch(EntityBatch {
                despawn: [BOX.into()].into(),
                ..Default::default()
            })?;
            world.apply_entity_batch(EntityBatch {
                spawn: BTreeMap::from([(BOX.into(), original)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    let mut engine = builder.build(scene(), 17).unwrap();
    let preview = PreparedVisualOverrides::prepare(&engine, request()).unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(
        preview
            .validate_targets(&engine)
            .unwrap_err()
            .contains("lifetime")
    );
}
#[test]
fn bound_text_requires_explicit_authoring_instead_of_preview() {
    let mut source = scene();
    source
        .entities
        .get_mut(LABEL)
        .unwrap()
        .components
        .get_mut("engine.ui@1")
        .unwrap()["binding"] =
        json!({"resource":"game.score@1","pointer":"/value","format":"{value}"});
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let engine = builder.build(source, 17).unwrap();
    assert!(PreparedVisualOverrides::prepare(&engine, request()).is_err());
}
