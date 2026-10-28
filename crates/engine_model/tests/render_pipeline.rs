use engine_model::{HdrMode, RenderPipeline, SurfaceDefinition, ToneMapping, builtin_registry};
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

#[test]
fn authored_environment_is_bounded_and_roundtrips() {
    let source = json!({"environment":{"light_direction":[0,1,0],"light_color":[12,4,1],"ambient":[0.5,0.3,0.2],"clear_color":[1,0,0],"fog_color":[0.4,0.5,0.6],"fog_density":0.2,"exposure":2,"shadows":false}});
    assert!(valid(&source));
    let pipeline = RenderPipeline::parse_value(source).unwrap();
    assert_eq!(
        pipeline,
        RenderPipeline::parse_value(serde_json::to_value(&pipeline).unwrap()).unwrap()
    );
    for environment in [
        json!({"light_direction":[0,0,0]}),
        json!({"light_direction":[0.00099999999999,0,0]}),
        json!({"clear_color":[1.000000001,0,0]}),
        json!({"ambient":[101,0,0]}),
        json!({"exposure":0}),
        json!({"fog_density":1.000000001}),
        json!({"shadows":1}),
        json!({"unknown":true}),
    ] {
        assert!(!valid(&json!({"environment":environment})), "{environment}");
    }
    assert!(valid(&json!({"environment":{}})));
    let endpoint = RenderPipeline::parse_value(
        json!({"environment":{"exposure":0.01,"light_direction":[0.001,0,0]}}),
    )
    .unwrap();
    assert_eq!(
        endpoint,
        RenderPipeline::parse_value(serde_json::to_value(&endpoint).unwrap()).unwrap()
    );
}

#[test]
fn curved_primitives_admit_only_registered_kinds() {
    let registry = builtin_registry();
    for kind in ["capsule", "cylinder", "ring"] {
        assert!(
            registry
                .validate_component("engine.shape@1", &json!({"kind":kind,"color":[1,0,0]}))
                .is_empty()
        );
    }
    assert!(
        !registry
            .validate_component(
                "engine.shape@1",
                &json!({"kind":"torus_typo","color":[1,0,0]})
            )
            .is_empty()
    );
}

fn pixel_block() -> Value {
    json!({"pixel_world_size":0.0260417,"min_internal":[240,480],"max_internal":[420,760]})
}
fn pixel_view(id: &str) -> Value {
    json!({"id":id,"size":[96,96],"pixel_rect":[8,8,96,96],"camera":{"projection":"orthographic"}})
}

#[test]
fn pixel_block_roundtrips_and_pipelines_without_it_serialize_unchanged() {
    let plain = RenderPipeline::parse_value(json!({"views":[view("minimap")]})).unwrap();
    let encoded = serde_json::to_value(&plain).unwrap();
    assert!(encoded.get("pixel").is_none());
    assert_eq!(
        encoded["views"][0]["rect"],
        json!([0.7f32, 0.0f32, 0.3f32, 0.3f32])
    );
    assert!(encoded["views"][0].get("pixel_rect").is_none());

    let source =
        json!({"hdr":"off","pixel":pixel_block(),"views":[pixel_view("mirror"),view("minimap")]});
    assert!(valid(&source));
    let pipeline = RenderPipeline::parse_value(source).unwrap();
    assert!(pipeline.pixel.is_some());
    assert_eq!(pipeline.views[0].pixel_rect, Some([8, 8, 96, 96]));
    assert!(pipeline.views[0].rect.is_none());
    assert_eq!(
        RenderPipeline::parse_value(serde_json::to_value(&pipeline).unwrap()).unwrap(),
        pipeline
    );
}

#[test]
fn pixel_mode_rejects_fxaa_and_unknown_or_out_of_range_blocks() {
    assert!(valid(&json!({"pixel":pixel_block(),"post":{"fxaa":false}})));
    assert!(!valid(&json!({"pixel":pixel_block(),"post":{"fxaa":true}})));
    assert!(
        valid(&json!({"post":{"fxaa":true}})),
        "fxaa without pixel is unchanged"
    );
    for edit in [
        json!({"extra":1}),
        json!({"pixel_world_size":0}),
        json!({"pixel_world_size":101}),
        json!({"min_internal":[63,480]}),
        json!({"max_internal":[420,1025]}),
        json!({"max_internal":[239,760]}),
        json!({"backdrop":[0,0,1.5]}),
        json!({"overscan":5}),
        json!({"overscan":0}),
        json!({"snap_camera":false}),
        json!({"fallback":"stretch"}),
        json!({"outlines":{"depth_threshold":100.5}}),
        json!({"outlines":{"normal_threshold":2.5}}),
        json!({"outlines":{"kernel":"diamond"}}),
    ] {
        let mut block = pixel_block();
        for (key, value) in edit.as_object().unwrap() {
            block[key] = value.clone();
        }
        assert!(!valid(&json!({"pixel":block})), "{edit}");
        assert!(
            RenderPipeline::parse_value(json!({"pixel":block})).is_err(),
            "{edit}"
        );
    }
    assert!(valid(
        &json!({"pixel":{"pixel_world_size":0.0001,"min_internal":[64,64],"max_internal":[1024,1024],"overscan":0,"subpixel_compensation":false}})
    ));
}

#[test]
fn pixel_rect_views_are_bounded_exclusive_and_need_the_pixel_block() {
    let with = |view: Value| json!({"pixel":pixel_block(),"views":[view]});
    assert!(valid(&with(pixel_view("mirror"))));
    assert!(
        !valid(&json!({"views":[pixel_view("mirror")]})),
        "pixel_rect without pixel"
    );
    // Exactly one of rect and pixel_rect.
    let mut both = pixel_view("mirror");
    both["rect"] = json!([0, 0, 0.5, 0.5]);
    assert!(!valid(&with(both)));
    let mut neither = pixel_view("mirror");
    neither.as_object_mut().unwrap().remove("pixel_rect");
    assert!(!valid(&with(neither)));
    // A rect view still draws over the surface in pixel mode.
    assert!(valid(&with(view("minimap"))));
    for rect in [
        json!([8, 8, 96, 95]),
        json!([8, 8, 95, 96]),
        json!([145, 8, 96, 96]),
        json!([8, 385, 96, 96]),
        json!([8, 8, 96]),
        json!([8, 8, 96, -1]),
        json!([8.5, 8, 96, 96]),
    ] {
        let mut candidate = pixel_view("mirror");
        candidate["pixel_rect"] = rect.clone();
        assert!(!valid(&with(candidate)), "{rect}");
    }
    let mut at_limit = pixel_view("mirror");
    at_limit["pixel_rect"] = json!([144, 384, 96, 96]);
    assert!(valid(&with(at_limit)));
}

fn lut_block() -> Value {
    json!({"texture":"a".repeat(64),"size":16,"filter":"nearest","blend_to":"b".repeat(64),"blend":0.5,"blend_mode":"dither"})
}

#[test]
fn lut_tone_mapping_defaults_to_aces_and_documents_without_it_serialize_unchanged() {
    let plain = RenderPipeline::parse_value(json!({})).unwrap();
    assert_eq!(plain.post.tone_mapping, ToneMapping::Aces);
    assert!(plain.post.lut.is_none());
    let encoded = serde_json::to_value(&plain).unwrap();
    assert!(encoded["post"].get("tone_mapping").is_none());
    assert!(encoded["post"].get("lut").is_none());

    let source = json!({"hdr":"off","post":{"tone_mapping":"none","lut":lut_block()}});
    assert!(valid(&source));
    let pipeline = RenderPipeline::parse_value(source).unwrap();
    assert_eq!(pipeline.post.tone_mapping, ToneMapping::None);
    assert_eq!(pipeline.post.lut.as_ref().unwrap().blend, 0.5);
    assert_eq!(
        RenderPipeline::parse_value(serde_json::to_value(&pipeline).unwrap()).unwrap(),
        pipeline
    );
    assert!(!valid(&json!({"post":{"tone_mapping":"reinhard"}})));
}

#[test]
fn lut_bounds_are_rejected_at_authoring() {
    for edit in [
        json!({"size":24}),
        json!({"size":null}),
        json!({"texture":"not-a-hash"}),
        json!({"blend":1.5}),
        json!({"blend":-0.5}),
        json!({"blend_mode":"add"}),
        json!({"filter":"cubic"}),
        json!({"extra":1}),
    ] {
        let mut lut = lut_block();
        lut.as_object_mut()
            .unwrap()
            .extend(edit.as_object().unwrap().clone());
        assert!(!valid(&json!({"post":{"lut":lut}})), "{edit}");
    }
    let mut missing = lut_block();
    missing.as_object_mut().unwrap().remove("texture");
    assert!(!valid(&json!({"post":{"lut":missing}})));
    // A blend toward nothing is an authoring error; a dormant blend_to at 0 is not.
    let mut alone = lut_block();
    alone.as_object_mut().unwrap().remove("blend_to");
    assert!(!valid(&json!({"post":{"lut":alone}})));
    alone["blend"] = json!(0);
    assert!(valid(&json!({"post":{"lut":alone}})));
}

#[test]
fn lut_textures_are_declared_references_even_while_dormant() {
    let registry = builtin_registry();
    let references = |value: Value| {
        registry
            .component_asset_references("engine.render_pipeline@1", &value)
            .unwrap()
            .into_iter()
            .map(|reference| (reference.field, reference.asset_id, reference.kind.as_str()))
            .collect::<Vec<_>>()
    };
    // Blend 0 and the night strip is still a dependency, so export includes it.
    let mut dormant = lut_block();
    dormant["blend"] = json!(0);
    assert_eq!(
        references(json!({"post":{"lut":dormant}})),
        [
            ("/post/lut/blend_to".to_string(), "b".repeat(64), "texture"),
            ("/post/lut/texture".to_string(), "a".repeat(64), "texture"),
        ]
    );
    let mut single = lut_block();
    single.as_object_mut().unwrap().remove("blend_to");
    single["blend"] = json!(0);
    assert_eq!(
        references(json!({"post":{"lut":single}})),
        [("/post/lut/texture".to_string(), "a".repeat(64), "texture")]
    );
    assert!(references(json!({})).is_empty());
    assert!(references(json!({"post":{"exposure":2}})).is_empty());
}
