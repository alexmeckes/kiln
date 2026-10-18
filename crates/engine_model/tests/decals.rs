use engine_model::*;
use serde_json::json;
#[test]
fn decal_source_bounds_and_typed_texture_are_complete() {
    let registry = builtin_registry();
    let source = json!({"receiver":"e7600000-0000-4000-8000-000000000001","texture":"a".repeat(64),"size":[1,1,1],"color":[1,0,0,1],"normal_cos":0.1,"offset":0.001});
    assert!(registry.validate_component(DECAL, &source).is_empty());
    let refs = registry.component_asset_references(DECAL, &source).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].kind, AssetKind::Texture);
    for (path, value) in [
        ("/size/2", json!(0)),
        ("/color/0", json!(2)),
        ("/normal_cos", json!(-1)),
        ("/offset", json!(0.1)),
        ("/receiver", json!("wrong")),
    ] {
        let mut invalid = source.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(!registry.validate_component(DECAL, &invalid).is_empty());
    }
}
