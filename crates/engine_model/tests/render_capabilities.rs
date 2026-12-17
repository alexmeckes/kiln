use engine_model::builtin_registry;
use serde_json::json;

#[test]
fn material_uv_and_occlusion_contract_rejects_ambiguous_or_unbounded_fields() {
    let registry = builtin_registry();
    let mut material = json!({"color":[1,1,1],"roughness":0.5,"metallic":0,
        "occlusion_texture":"a".repeat(64),"occlusion_strength":0.7,
        "texture_transforms":{"occlusion":{"tex_coord":1,"offset":[0.1,0.2],"scale":[2,2],"rotation":1}}});
    assert!(
        registry
            .validate_component("engine.material@1", &material)
            .is_empty()
    );
    for invalid in [
        json!({"color":{"tex_coord":2}}),
        json!({"normal":{"rotation":10001}}),
        json!({"normal":{"rotation":10000.00001}}),
        json!({"color":{"scale":[1,10000.00001]}}),
        json!({"normal":{"unknown":true}}),
    ] {
        material["texture_transforms"] = invalid;
        assert!(
            !registry
                .validate_component("engine.material@1", &material)
                .is_empty()
        );
    }
    material["texture_transforms"] = json!({});
    material["occlusion_strength"] = json!(1.1);
    assert!(
        !registry
            .validate_component("engine.material@1", &material)
            .is_empty()
    );
}

#[test]
fn local_shadow_spot_projection_rejects_degenerate_cones() {
    let registry = builtin_registry();
    let mut light = json!({"kind":"spot","color":[1,1,1],"intensity":4,"range":20,"outer_cone":0.8,"cast_shadows":true});
    assert!(
        registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
    light["outer_cone"] = json!(0);
    assert!(
        !registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
    light["cast_shadows"] = json!(false);
    assert!(
        registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
}

#[test]
fn area_emitters_have_explicit_shape_and_shadow_cost() {
    let registry = builtin_registry();
    let mut light = json!({"kind":"rect","color":[1,1,1],"intensity":4,"range":20,"area_size":[4,2],"cast_shadows":true});
    assert!(
        registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
    for size in [json!([0, 1]), json!([101, 1]), json!([1]), json!([1, 2, 3])] {
        light["area_size"] = size;
        assert!(
            !registry
                .validate_component("engine.light@1", &light)
                .is_empty()
        );
    }
}

#[test]
fn local_shadow_bias_fields_validate_bounds_and_preserve_defaults() {
    let registry = builtin_registry();
    let mut light = json!({
        "kind": "spot",
        "color": [1, 1, 1],
        "intensity": 10,
        "range": 20,
        "outer_cone": 0.7,
        "cast_shadows": true,
        "shadow_bias": 0.001,
        "shadow_normal_bias": 0.003
    });
    assert!(
        registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
    for (field, bad) in [
        ("shadow_bias", json!(-0.001)),
        ("shadow_bias", json!(0.06)),
        ("shadow_normal_bias", json!(-0.001)),
        ("shadow_normal_bias", json!(0.06)),
    ] {
        let mut invalid = light.clone();
        invalid[field] = bad;
        assert!(
            !registry
                .validate_component("engine.light@1", &invalid)
                .is_empty()
        );
    }
    light["shadow_bias"] = json!(0.0);
    light["shadow_normal_bias"] = json!(0.05);
    assert!(
        registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
}
