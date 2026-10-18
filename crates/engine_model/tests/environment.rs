use engine_model::*;
use serde_json::json;
#[test]
fn dormant_image_lighting_references_remain_typed_and_validated() {
    let registry = builtin_registry();
    for key in [ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP] {
        let value = json!({"texture":"a".repeat(64)});
        assert!(registry.validate_component(key, &value).is_empty());
        let refs = registry.component_asset_references(key, &value).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].kind, AssetKind::Texture);
        assert_eq!(refs[0].field, "/texture");
        assert!(
            !registry
                .validate_component(key, &json!({"texture":"bad"}))
                .is_empty()
        );
    }
}
#[test]
fn image_lighting_bounds_and_generated_uv_ownership_are_checked() {
    let registry = builtin_registry();
    assert!(
        !registry
            .validate_component(
                REFLECTION_PROBE,
                &json!({"texture":"a".repeat(64),"radius":0})
            )
            .is_empty()
    );
    assert!(
        !registry
            .validate_component(
                ENVIRONMENT_LIGHTING,
                &json!({"texture":"a".repeat(64),"intensity":101})
            )
            .is_empty()
    );
    let scene:Scene=serde_json::from_value(json!({"schema_version":1,"id":"e7500000-0000-4000-8000-000000000000","label":"UV contract","entities":{"e7500000-0000-4000-8000-000000000001":{"label":"box","components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.shape@1":{"kind":"box","color":[1,1,1]},LIGHTMAP:{"texture":"a".repeat(64),"transform":{"tex_coord":1}}}}}})).unwrap();
    assert!(
        scene
            .validate_with_registry(&registry)
            .iter()
            .any(|e| e.code == "lightmap_uv")
    );
}
