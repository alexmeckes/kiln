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

fn atlas(extra: Value) -> Value {
    let mut toon = json!({"thresholds":[0,0.5,1],"palette":"a".repeat(64)});
    for (key, value) in extra.as_object().unwrap() {
        toon[key] = value.clone();
    }
    material(toon)
}
#[test]
fn folded_fields_validate_their_bounds_before_narrowing() {
    let good = json!({
        "parts": {"body": 1, "trim": 255}, "texture_mode": "row_index", "dither": 0.5,
        "glint": {"threshold": 0.75, "color": [1, 0.9, 0.5], "shininess": 87}
    });
    assert!(valid(&atlas(good.clone())));
    let many: serde_json::Map<String, Value> =
        (0..16).map(|i| (format!("p{i}"), json!(i))).collect();
    assert!(valid(&atlas(json!({"parts": many}))));
    let mut too_many = many;
    too_many.insert("extra".into(), json!(0));
    for (field, value) in [
        ("parts", Value::Object(too_many)),
        ("parts", json!({"": 1})),
        ("parts", json!({"n".repeat(65): 1})),
        ("parts", json!({"body": 256})),
        ("parts", json!({"body": -1})),
        ("parts", json!({"body": 1.5})),
        ("dither", json!(1.00000000001)),
        ("dither", json!(-0.00000000001)),
        (
            "glint",
            json!({"threshold": 0, "color": [1, 1, 1], "shininess": 8}),
        ),
        (
            "glint",
            json!({"threshold": 64.000000001, "color": [1, 1, 1], "shininess": 8}),
        ),
        (
            "glint",
            json!({"threshold": 1, "color": [1, 1, 1.00000000001], "shininess": 8}),
        ),
        (
            "glint",
            json!({"threshold": 1, "color": [1, 1, 1], "shininess": 0.99999999}),
        ),
        (
            "glint",
            json!({"threshold": 1, "color": [1, 1, 1], "shininess": 1024.00001}),
        ),
        (
            "glint",
            json!({"threshold": 1, "color": [1, 1], "shininess": 8}),
        ),
        (
            "glint",
            json!({"threshold": 1, "color": [1, 1, 1], "shininess": 8, "mode": 1}),
        ),
    ] {
        let mut candidate = good.clone();
        candidate[field] = value;
        assert!(!valid(&atlas(candidate)), "accepted {field}");
    }
    // Row-indexed textures need an atlas; inline bands have a single row.
    let inline = json!({"thresholds":[0,1],"bands":[[0,0,0],[1,1,1]],"texture_mode":"row_index"});
    assert!(!valid(&material(inline)));
}
#[test]
fn documents_without_folded_fields_serialize_byte_identically() {
    let old = json!({
        "thresholds":[0.0,0.5,1.0], "palette":"a".repeat(64), "row":2, "row_offset":1,
        "light_scale":0.25, "ambient_scale":1.0, "texture_mode":"multiply"
    });
    let toon: ToonShading = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(serde_json::to_value(&toon).unwrap(), old);
    let id = "a".repeat(64);
    assert_eq!(
        serde_json::to_string(&toon).unwrap(),
        format!(
            r#"{{"thresholds":[0.0,0.5,1.0],"palette":"{id}","row":2,"row_offset":1,"light_scale":0.25,"ambient_scale":1.0,"texture_mode":"multiply"}}"#
        )
    );
}
