use engine_model::{HdrMode, RenderPipeline, SurfaceDefinition, builtin_registry};
use serde_json::{Value, json};

#[test]
fn borrowed_surface_validation_preserves_typed_admission_and_diagnostics() {
    let mut registry = builtin_registry();
    // The allocation-free default path must not remove the existing typed
    // registration or its opt-in validation-context compatibility.
    registry
        .share_identical_component_decode::<SurfaceDefinition>("engine.surface@1")
        .unwrap();
    let mut cases = vec![
        json!({"program":"a".repeat(64)}),
        json!({"program":"a".repeat(64),"parameters":{}}),
        json!({"program":"a".repeat(64),"parameters":{"tint":[1.,0.5,0.],"boost":2}}),
        json!({"program":"a".repeat(64),"parameters":{"boost":-0.0}}),
        json!({"program":"a".repeat(64),"parameters":{"invalid_name!":1}}),
        json!({"program":"a".repeat(64),"parameters":{"boost":10001}}),
        json!({"program":"a".repeat(64),"parameters":{"boost":[1]}}),
        json!({"program":"a".repeat(64),"parameters":{"boost":true}}),
        json!({"program":"a".repeat(64),"parameters":null}),
        json!({"program":"a".repeat(64),"parameters":[]}),
        json!({"program":"a".repeat(64),"extra":0}),
        json!({"program":"A".repeat(64)}),
        json!({"program":3}),
        json!({}),
        json!(null),
        json!([]),
    ];
    cases.push(json!({"program":"a".repeat(64),"parameters":(0..17).map(|i| (format!("p{i}"),json!(1))).collect::<serde_json::Map<_,_>>()}));
    for source in cases {
        let expected = serde_json::from_value::<SurfaceDefinition>(source.clone())
            .map_err(|error| error.to_string())
            .and_then(|surface| surface.validate())
            .err();
        let actual = registry.validate_component("engine.surface@1", &source);
        assert_eq!(
            actual.first().map(|diagnostic| diagnostic.message.clone()),
            expected,
            "{source}"
        );
        // The registry may additionally report the independent typed asset
        // reference error; surface structural/semantic diagnostics come first.
    }
}

fn view(name: &str) -> Value {
    json!({"id":name,"size":[512,512],"rect":[0.7,0.0,0.3,0.3],"camera":{"projection":"2d"}})
}
fn valid(value: &Value) -> bool {
    builtin_registry()
        .validate_component("engine.render_pipeline@1", value)
        .is_empty()
}

#[test]
fn pipeline_defaults_and_explicit_secondary_views_roundtrip() {
    let pipeline: RenderPipeline = serde_json::from_value(json!({})).unwrap();
    assert_eq!(pipeline.hdr, HdrMode::Auto);
    assert_eq!(pipeline.post.exposure, 1.);
    assert!(!pipeline.post.bloom.enabled);
    assert!(pipeline.views.is_empty());
    pipeline.validate().unwrap();
    let source = json!({"hdr":"required","post":{"bloom":{"enabled":true},"fxaa":true},"views":[view("minimap"),view("security")]});
    assert!(valid(&source));
    let pipeline: RenderPipeline = serde_json::from_value(source).unwrap();
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&pipeline).unwrap()).unwrap();
    assert_eq!(pipeline, roundtrip);
}

#[test]
fn views_require_unique_names_bounded_targets_and_valid_camera_rectangles() {
    assert!(!valid(&json!({"views":[view("same"),view("same")]})));
    assert!(!valid(
        &json!({"views":[view("a"),view("b"),view("c"),view("d"),view("e")]})
    ));
    let mut large = view("large");
    large["size"] = json!([2048, 2048]);
    assert!(valid(&json!({"views":[large.clone()]})));
    assert!(!valid(&json!({"views":[large,view("extra")]})));
    for (field, bad) in [
        ("id", json!("primary")),
        ("id", json!("bad/name")),
        ("size", json!([15, 512])),
        ("size", json!([512, 2049])),
        ("rect", json!([0.8, 0, 0.3, 0.3])),
        ("rect", json!([0, 0, 0, 1])),
        ("opacity", json!(1.1)),
        ("order", json!(1025)),
        ("camera", json!({"far":0.05,"near":0.05})),
        ("camera", json!({"projection":"perspective","pitch":2})),
        ("camera", json!({"unsupported":true})),
    ] {
        let mut candidate = view("view");
        candidate[field] = bad;
        assert!(!valid(&json!({"views":[candidate]})), "{field}");
    }
}

#[test]
fn postprocess_rejects_impossible_or_unbounded_configurations() {
    for invalid in [
        json!({"hdr":"off","post":{"bloom":{"enabled":true}}}),
        json!({"post":{"exposure":17}}),
        json!({"post":{"tint":[1,-1,1]}}),
        json!({"post":{"bloom":{"radius":0}}}),
        json!({"post":{"unknown":1}}),
        json!({"unsupported":true}),
    ] {
        assert!(!valid(&invalid));
    }
    let mut pipeline = RenderPipeline::default();
    pipeline.post.exposure = f32::NAN;
    assert!(pipeline.validate().is_err());
    for value in [
        json!({"post":{"exposure":16.00000001}}),
        json!({"post":{"tint":[4.00000001,1,1]}}),
        json!({"views":[{"id":"test","size":[16,16],"rect":[0,0,1.00000001,1]}]}),
        json!({"views":[{"id":"test","size":[16,16],"rect":[0,0,1,1],"camera":{"pitch":1.54000001}}]}),
    ] {
        assert!(!valid(&value));
        assert!(RenderPipeline::parse_value(value).is_err());
    }
}

#[test]
fn surface_parameters_are_typed_shape_bounded_and_program_is_immutable_identity() {
    let source = json!({"program":"a".repeat(64),"parameters":{"scalar":1,"uv":[1,2],"tint":[1,0,0],"color":[1,1,1,1]}});
    let surface: SurfaceDefinition = serde_json::from_value(source.clone()).unwrap();
    surface.validate().unwrap();
    let registry = builtin_registry();
    for (field, value) in [
        ("program", json!("shader.wgsl")),
        ("parameters", json!({"value":[1]})),
        ("parameters", json!({"value":true})),
        ("parameters", json!({"value":10000.00001})),
        ("parameters", json!({"bad-name":1})),
        ("parameters", json!({"value":{"nested":1}})),
    ] {
        let mut candidate = source.clone();
        candidate[field] = value;
        assert!(
            !registry
                .validate_component("engine.surface@1", &candidate)
                .is_empty()
        );
    }
}

#[test]
fn weighted_transparency_is_explicit_and_survives_roundtrip() {
    assert!(valid(&json!({"transparency":"weighted","hdr":"off"})));
    assert!(!valid(&json!({"transparency":"magic"})));
    let source = RenderPipeline::parse_value(json!({"transparency":"weighted"})).unwrap();
    assert_eq!(
        source.transparency,
        engine_model::TransparencyMode::Weighted
    );
    assert_eq!(
        RenderPipeline::parse_value(serde_json::to_value(&source).unwrap()).unwrap(),
        source
    );
}
