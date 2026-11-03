use engine_core::{EngineBuilder, InputState, Material, Transform};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "85000000-0000-4000-8000-000000000001".into(),
        label: "Material and light contracts".into(),
        entities: BTreeMap::new(),
    }
}
fn entity(value: serde_json::Value) -> EntityDef {
    EntityDef {
        label: "Fixture".into(),
        parent: None,
        components: serde_json::from_value(value).unwrap(),
    }
}

#[test]
fn legacy_material_serialization_stays_exact_and_extended_channels_restore() {
    let legacy = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
    let material: Material = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&material).unwrap(),
        json!({"color":[1.0,1.0,1.0],"roughness":0.5,"metallic":0.0})
    );
    assert!(material.features().is_none());
    let material = json!({"color":[1,1,1],"roughness":0.5,"metallic":0,
        "normal_texture":"a".repeat(64),"metallic_roughness_texture":"b".repeat(64),
        "emissive_texture":"c".repeat(64),"emissive":[2,0,1],"normal_scale":0.7,
        "opacity":0.4,"alpha_mode":"blend","double_sided":true,"shading":"unlit"});
    let mut authored = scene();
    let id = "85000000-0000-4000-8000-000000000002";
    authored.entities.insert(id.into(),entity(json!({"engine.transform3d@1":Transform::default(),"engine.material@1":material,
        "engine.light@1":{"kind":"spot","color":[1,0.5,0.2],"intensity":80,"range":12,"inner_cone":0.2,"outer_cone":0.6}})));
    let mut engine = EngineBuilder::new().build(authored, 17).unwrap();
    let presentation = engine.presentation();
    assert_eq!(
        presentation[0].material_features.as_ref().unwrap().shading,
        engine_model::MaterialShading::Unlit
    );
    assert_eq!(
        presentation[0].material_features.as_ref().unwrap().emissive,
        [2., 0., 1.]
    );
    assert_eq!(presentation[0].light.as_ref().unwrap().range, 12.);
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(3, InputState::default()).unwrap();
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.presentation(), presentation);
}

#[test]
fn shading_is_explicit_bounded_and_default_preserves_legacy_bytes() {
    let registry = engine_model::builtin_registry();
    let legacy = json!({"color":[0.1,0.2,0.3],"roughness":0.5,"metallic":0});
    let plain: Material = serde_json::from_value(legacy.clone()).unwrap();
    let mut explicit = legacy.clone();
    explicit["shading"] = json!("pbr");
    let lit: Material = serde_json::from_value(explicit.clone()).unwrap();
    assert_eq!(plain, lit);
    assert_eq!(
        serde_json::to_vec(&plain).unwrap(),
        serde_json::to_vec(&lit).unwrap()
    );
    assert!(lit.features().is_none());
    explicit["shading"] = json!("unlit");
    assert!(
        registry
            .validate_component("engine.material@1", &explicit)
            .is_empty()
    );
    let unlit: Material = serde_json::from_value(explicit.clone()).unwrap();
    assert_eq!(
        unlit.features().unwrap().shading,
        engine_model::MaterialShading::Unlit
    );
    for value in [
        json!("unknown"),
        json!(null),
        json!(true),
        json!(1),
        json!({}),
    ] {
        explicit["shading"] = value;
        let errors = registry.validate_component("engine.material@1", &explicit);
        assert!(errors.iter().any(|error| error.path.ends_with("/shading")));
        assert!(serde_json::from_value::<Material>(explicit.clone()).is_err());
    }
}

#[test]
fn schemas_reject_bad_channels_unknown_fields_and_light_overflow() {
    let registry = engine_model::builtin_registry();
    let base = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
    for (field, value) in [
        ("roughness", json!(1.00000001)),
        ("opacity", json!(-0.1)),
        ("normal_scale", json!(17)),
        ("normal_texture", json!("not-a-hash")),
        ("emissive", json!([101, 0, 0])),
        ("alpha_mode", json!("unknown")),
        ("typo", json!(true)),
    ] {
        let mut changed = base.clone();
        changed[field] = value;
        assert!(
            !registry
                .validate_component("engine.material@1", &changed)
                .is_empty(),
            "Accepted {field}"
        );
    }
    let mut authored = scene();
    for i in 2..19 {
        authored.entities.insert(format!("85000000-0000-4000-8000-{i:012}"),entity(json!({"engine.transform3d@1":Transform::default(),"engine.light@1":{"kind":"point","color":[1,1,1],"intensity":20,"range":4}})));
    }
    assert!(
        authored
            .validate_with_registry(&registry)
            .iter()
            .any(|d| d.code == "light_capacity")
    );
    authored
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut("engine.light@1")
        .unwrap()["enabled"] = json!(false);
    assert!(authored.validate_with_registry(&registry).is_empty());
    let light = json!({"kind":"spot","color":[1,1,1],"intensity":20,"range":4,"inner_cone":0.8,"outer_cone":0.3});
    assert!(
        !registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
}

#[test]
fn outline_style_projects_and_restores_without_changing_default_material_bytes() {
    let source = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
    let plain: Material = serde_json::from_value(source.clone()).unwrap();
    let mut disabled = source.clone();
    disabled["outline"] = serde_json::Value::Null;
    let disabled: Material = serde_json::from_value(disabled).unwrap();
    assert_eq!(
        serde_json::to_vec(&plain).unwrap(),
        serde_json::to_vec(&disabled).unwrap()
    );
    assert!(plain.features().is_none());
    let mut styled = source;
    styled["outline"] = json!({"color":[0.25,0.5,0.75],"width":3});
    // A blended material retains its authored style even though it cannot be
    // an outline source. Render eligibility never deletes checkpoint data.
    styled["alpha_mode"] = json!("blend");
    let material: Material = serde_json::from_value(styled.clone()).unwrap();
    assert_eq!(material.features().unwrap().outline, material.outline);
    let mut authored = scene();
    authored.entities.insert(
        "85000000-0000-4000-8000-000000000021".into(),
        entity(json!({"engine.transform3d@1":Transform::default(),"engine.material@1":styled})),
    );
    let mut engine = EngineBuilder::new().build(authored, 21).unwrap();
    let presentation = engine.presentation();
    assert_eq!(
        presentation[0].material_features.as_ref().unwrap().outline,
        Some(engine_model::MaterialOutline {
            color: [0.25, 0.5, 0.75],
            width: 3,
            ..Default::default()
        })
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(5, InputState::default()).unwrap();
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.presentation(), presentation);
}
