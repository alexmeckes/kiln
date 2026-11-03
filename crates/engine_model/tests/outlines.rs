use engine_model::{MaterialFeatures, MaterialOutline, builtin_registry};
use serde_json::{Value, json};
fn material(outline: Value) -> Value {
    json!({"color":[1,1,1],"roughness":0.5,"metallic":0,"outline":outline})
}
fn valid(value: &Value) -> bool {
    builtin_registry()
        .validate_component("engine.material@1", value)
        .is_empty()
}
#[test]
fn outline_bounds_precede_narrowing_and_unknown_fields_are_rejected() {
    for style in [
        json!({}),
        json!({"color":[0,0.5,1],"width":4}),
        json!({"strength":0.42,"crease":1}),
        json!({"strength":0,"width":2}),
        json!({"strength":null,"crease":0.25}),
        Value::Null,
    ] {
        assert!(valid(&material(style)));
    }
    for style in [
        json!({"color":[0,1.00000000001,0]}),
        json!({"color":[0,-0.00000000001,0]}),
        json!({"color":[0,0]}),
        json!({"color":null}),
        json!({"width":0}),
        json!({"width":5}),
        json!({"width":1.5}),
        json!({"width":null}),
        json!({"width":true}),
        json!({"strength":1.00000000001}),
        json!({"strength":-0.00000000001}),
        json!({"strength":"0.5"}),
        json!({"crease":1.00000000001}),
        json!({"crease":-0.5}),
        json!({"crease":null}),
        json!({"unexpected":1}),
        json!([]),
        json!(true),
    ] {
        assert!(!valid(&material(style.clone())), "accepted {style}");
    }
    let mut dormant = material(json!({"width":4}));
    dormant["alpha_mode"] = json!("blend");
    assert!(valid(&dormant));
    dormant["outline"]["width"] = json!(5);
    assert!(!valid(&dormant));
    assert!(
        MaterialOutline {
            color: [f32::NAN, 0., 0.],
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        MaterialOutline {
            width: 0,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}
#[test]
fn defaults_are_explicit_and_legacy_material_features_omit_outline() {
    let style: MaterialOutline = serde_json::from_value(json!({})).unwrap();
    assert_eq!(style, MaterialOutline::default());
    assert_eq!(
        serde_json::to_value(style).unwrap(),
        json!({"color":[0.,0.,0.],"width":1}),
        "absent strength and zero crease keep the prior serialized shape"
    );
    let folded: MaterialOutline =
        serde_json::from_value(json!({"strength":0.5,"crease":0.25})).unwrap();
    assert_eq!((folded.strength, folded.crease), (Some(0.5), 0.25));
    assert!(
        serde_json::to_value(MaterialFeatures::default())
            .unwrap()
            .get("outline")
            .is_none()
    );
    let refs = builtin_registry()
        .component_asset_references("engine.material@1", &material(json!({})))
        .unwrap();
    assert!(refs.is_empty());
    assert!(
        builtin_registry().catalog()["components"]["engine.material@1"]["fields"]["outline"]
            .is_object()
    );
}
