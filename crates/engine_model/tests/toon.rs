use engine_model::{MaterialFeatures, ToonShading, builtin_registry};
use serde_json::{Value, json};
fn material(toon: Value) -> Value {
    json!({"color":[1,1,1],"roughness":0.5,"metallic":0,"shading":"toon","toon":toon})
}
fn valid(value: &Value) -> bool {
    builtin_registry()
        .validate_component("engine.material@1", value)
        .is_empty()
}
#[test]
fn bounded_toon_rejects_invalid_and_narrowed_authored_numbers() {
    let good = json!({"thresholds":[0,0.5,1],"bands":[[0,0,0],[0.5,0.2,0.1],[1,1,1]]});
    assert!(valid(&material(good.clone())));
    for (field, value) in [
        ("thresholds", json!([0, 0.5, 64.000000001])),
        ("thresholds", json!([0, 0.5, 0.500000001])),
        ("thresholds", json!([0, 0.5, 0.5])),
        ("thresholds", json!([0, 0.5, -1])),
        ("thresholds", json!([0])),
        ("thresholds", json!([0.00000000001, 0.5, 1])),
        (
            "bands",
            json!([[0, 0, 0], [0.5, 1.00000000001, 0.1], [1, 1, 1]]),
        ),
        ("bands", json!([[0, 0, 0]])),
        ("light_scale", json!(16.00000000001)),
        ("ambient_scale", json!(-0.00000000001)),
        ("row", json!(256)),
        ("row_offset", json!(-1)),
        ("texture_mode", json!("screen")),
        ("palette", json!("a".repeat(64))),
        ("unknown", json!(true)),
    ] {
        let mut candidate = good.clone();
        candidate[field] = value;
        assert!(!valid(&material(candidate)), "accepted {field}");
    }
    assert!(!valid(&material(Value::Null)));
    let mut missing = material(good.clone());
    missing.as_object_mut().unwrap().remove("toon");
    assert!(!valid(&missing));
    let mut dormant = material(good);
    dormant["shading"] = json!("pbr");
    dormant["toon"]["light_scale"] = json!(17);
    assert!(!valid(&dormant));
}
#[test]
fn legacy_features_omit_toon_and_dormant_palette_is_declared() {
    assert!(
        serde_json::to_value(MaterialFeatures::default())
            .unwrap()
            .get("toon")
            .is_none()
    );
    let id = "a".repeat(64);
    let mut value = material(json!({"thresholds":[0,1],"palette":id}));
    value["shading"] = json!("unlit");
    assert!(valid(&value));
    let refs = builtin_registry()
        .component_asset_references("engine.material@1", &value)
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].asset_id, id);
    let toon: ToonShading = serde_json::from_value(value["toon"].clone()).unwrap();
    assert!(toon.validate().is_ok());
}
