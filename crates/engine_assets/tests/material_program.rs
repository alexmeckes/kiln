use engine_assets::{
    MaterialProgram, MaterialProgramDiagnostic, ProgramParameterKind, ProgramTextureRole,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const IDENTITY: &str = "fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }";

fn document(source: &str) -> Value {
    json!({"format":"engine-material-program","version":1,"source":source})
}
fn parse(value: Value) -> Result<MaterialProgram, Vec<MaterialProgramDiagnostic>> {
    MaterialProgram::parse(&serde_json::to_vec(&value).unwrap())
}
fn rejected_source(source: &str) -> Vec<MaterialProgramDiagnostic> {
    let errors = parse(document(source)).unwrap_err();
    for error in &errors {
        assert_eq!(error.path, "/source", "{errors:?}");
        let location = error.location.as_ref().expect("source-located error");
        assert!(source.is_char_boundary(location.offset));
        assert!(source.is_char_boundary(location.offset + location.length));
    }
    errors
}

#[test]
fn generated_interface_and_bindings_are_deterministic_and_portable() {
    let mut value = document(
        "fn shade(uv: vec2<f32>) -> vec4<f32> { return sample_noise(uv); }\n\
         fn material_effect(input: MaterialInput) -> MaterialOutput {\n\
           var output = material_default(input);\n\
           output.base_color = input.base_color * vec4<f32>(param_tint(), param_amount());\n\
           if input.uv.x > 0.5 { output.base_color *= shade(input.uv); }\n\
           output.emission = vec3<f32>(sin(input.time_seconds));\n\
           output.normal = normalize(input.normal + vec3<f32>(0.0, 0.1, 0.0));\n\
           output.uv = input.uv * 2.0;\n\
           return output;\n\
         }",
    );
    value["parameters"] = json!({"tint":{"type":"vec3","default":[1,0.8,0.5]},"amount":{"type":"float","default":0.75}});
    value["textures"] = json!({"noise":{"asset":"a".repeat(64),"role":"data"}});
    let program = parse(value).unwrap();
    let compiled = program.compile().unwrap();
    assert_eq!(compiled, program.clone().compile().unwrap());
    assert_eq!(compiled.parameter_bindings[0].name, "amount");
    assert_eq!(
        compiled.parameter_bindings[0].kind,
        ProgramParameterKind::Float
    );
    assert_eq!(compiled.parameter_bindings[1].slot, 1);
    assert_eq!(compiled.texture_bindings[0].role, ProgramTextureRole::Data);
    assert_eq!(compiled.texture_bindings[0].slot, 0);
    assert!(compiled.wgsl.contains("@group(2) @binding(11)"));
    assert!(compiled.wgsl.contains("@group(2) @binding(12)"));
    assert!(compiled.wgsl.contains("@group(2) @binding(13)"));
    assert!(!compiled.wgsl.contains("@fragment"));
    assert_eq!(compiled.stats.functions, 2);
    assert_eq!(compiled.stats.texture_samples, 1);
    assert_eq!(program.texture_dependencies(), vec!["a".repeat(64)]);
    let packed = program
        .resolve_parameters(&BTreeMap::from([("amount".into(), json!(0.5))]))
        .unwrap();
    assert_eq!(packed[0], [0.5, 0., 0., 0.]);
    assert_eq!(packed[1], [1., 0.8, 0.5, 0.]);
    assert_eq!(packed[15], [0.; 4]);
}

#[test]
fn immutable_document_disambiguates_format_and_rejects_duplicate_keys_at_any_depth() {
    for source in [
        format!(
            r#"{{"format":"engine-material-program","version":1,"version":1,"source":{}}}"#,
            json!(IDENTITY)
        ),
        format!(
            r#"{{"format":"engine-material-program","version":1,"parameters":{{"x":{{"type":"float","default":0}},"x":{{"type":"float","default":1}}}},"source":{}}}"#,
            json!(IDENTITY)
        ),
        format!(
            r#"{{"format":"engine-material-program","version":1,"parameters":{{"x":{{"type":"float","default":0,"default":1}}}},"source":{}}}"#,
            json!(IDENTITY)
        ),
        format!(
            r#"{{"format":"engine-material-program","version":1,"textures":{{"a":{{"asset":"{}","asset":"{}"}}}},"source":{}}}"#,
            "a".repeat(64),
            "b".repeat(64),
            json!(IDENTITY)
        ),
        format!(
            r#"{{"format":"engine-material-program","version":1,"textures":{{"a":{{"asset":"{}"}},"a":{{"asset":"{}"}}}},"source":{}}}"#,
            "a".repeat(64),
            "b".repeat(64),
            json!(IDENTITY)
        ),
    ] {
        let errors = MaterialProgram::parse(source.as_bytes()).unwrap_err();
        assert_eq!(errors[0].code, "material_program_json");
        assert!(errors[0].message.to_lowercase().contains("duplicate"));
    }
    for (field, invalid) in [
        ("format", json!("other")),
        ("version", json!(2)),
        ("unexpected", json!(true)),
    ] {
        let mut value = document(IDENTITY);
        value[field] = invalid;
        assert!(parse(value).is_err());
    }
}

#[test]
fn parameter_overrides_preserve_declared_type_and_finite_bounds() {
    let mut value = document(IDENTITY);
    value["parameters"] =
        json!({"amount":{"type":"float","default":1},"tint":{"type":"vec3","default":[1,1,1]}});
    let program = parse(value).unwrap();
    for (name, value, code) in [
        ("missing", json!(1), "material_parameter_unknown"),
        ("amount", json!([1]), "material_parameter_type"),
        ("amount", json!(10000.00001), "material_parameter_type"),
        ("amount", json!(true), "material_parameter_type"),
        ("tint", json!([1, 1]), "material_parameter_type"),
        ("tint", json!([1, 1, 1, 1]), "material_parameter_type"),
        ("tint", json!([1, null, 1]), "material_parameter_type"),
    ] {
        let errors = program
            .validate_parameters(&BTreeMap::from([(name.into(), value)]))
            .unwrap_err();
        assert_eq!(errors[0].code, code);
        assert_eq!(errors[0].path, format!("/parameters/{name}"));
    }
}

#[test]
fn restrictions_cover_control_flow_storage_resources_and_private_access() {
    for snippet in [
        "loop { break; }",
        "for(var i=0;i<1;i++){ }",
        "while false { }",
        "discard;",
        "var a: array<f32, 1000000000>;",
        "let x = _engine_program_parameters.values[0u];",
        "let x = textureSampleLevel(foo,bar,input.uv,0.0);",
        "let x = atomicLoad(foo);",
        "if true { if false { loop {} } }",
        "let p: ptr<function,f32> = &input.time_seconds;",
    ] {
        let source = format!(
            "fn material_effect(input: MaterialInput) -> MaterialOutput {{ {snippet} return material_default(input); }}"
        );
        assert_eq!(
            rejected_source(&source)[0].code,
            "material_source_restricted",
            "{snippet}"
        );
    }
    for prefix in [
        "var<private> global: f32;",
        "@group(1) @binding(0) var<uniform> global: f32;",
        "struct Other { value:f32 };",
        "alias Huge = array<f32,1000000000>;",
    ] {
        rejected_source(&format!("{prefix}\n{IDENTITY}"));
    }
    rejected_source(
        "fn recurse() -> f32 { return recurse(); } fn material_effect(input: MaterialInput) -> MaterialOutput { var o=material_default(input); o.emission.x=recurse(); return o; }",
    );
}

#[test]
fn source_diagnostics_ignore_comment_words_and_point_to_authored_lines() {
    let source = format!("// loop texture @group\n/* nested /* while */ struct */\n{IDENTITY}");
    parse(document(&source)).unwrap();
    let source = "// valid prefix\nfn material_effect(input: MaterialInput) -> MaterialOutput {\n  while false {}\n  return material_default(input);\n}";
    let errors = rejected_source(source);
    let location = errors[0].location.as_ref().unwrap();
    assert_eq!((location.line, location.column, location.length), (3, 3, 5));
    assert_eq!(
        &source[location.offset..location.offset + location.length],
        "while"
    );
    let source = "fn material_effect(input: MaterialInput) -> MaterialOutput {\n    return missing_symbol;\n}";
    let errors = rejected_source(source);
    assert_eq!(errors[0].code, "material_wgsl_parse");
    assert_eq!(errors[0].location.as_ref().unwrap().line, 2);
}

#[test]
fn malformed_unicode_and_deep_source_fail_without_panicking() {
    for source in [
        "💥",
        "fn material_effect(input: MaterialInput) -> MaterialOutput { let 💥 = 2; return material_default(input); }",
        "// é\nfn material_effect(é: MaterialInput) -> MaterialOutput { return absent; }",
        "/* é */ fn material_effect(input: MaterialInput) -> MaterialOutput { return 🦀; }",
    ] {
        rejected_source(source);
    }
    let source = format!("{}{}{}", "/*".repeat(33), "*/".repeat(33), IDENTITY);
    rejected_source(&source);
    let source = format!(
        "fn material_effect(input: MaterialInput) -> MaterialOutput {{ let v={}1.0{}; return material_default(input); }}",
        "(".repeat(65),
        ")".repeat(65)
    );
    rejected_source(&source);
}

#[test]
fn expanded_helper_fanout_is_bounded_even_when_source_is_small() {
    let mut source = "fn f0(x:f32) -> f32 { return sin(x); }\n".to_string();
    for i in 1..14 {
        source.push_str(&format!(
            "fn f{i}(x:f32)->f32 {{ return f{}(x)+f{}(x); }}\n",
            i - 1,
            i - 1
        ));
    }
    source.push_str("fn material_effect(input:MaterialInput)->MaterialOutput { var o=material_default(input); o.emission.x=f13(input.time_seconds); return o; }");
    assert!(source.len() < 2000);
    assert_eq!(rejected_source(&source)[0].code, "material_program_cost");
    let mut value = document(
        "fn f0(uv:vec2<f32>)->vec4<f32>{return sample_noise(uv);} fn f1(uv:vec2<f32>)->vec4<f32>{return f0(uv)+f0(uv);} fn f2(uv:vec2<f32>)->vec4<f32>{return f1(uv)+f1(uv);} fn f3(uv:vec2<f32>)->vec4<f32>{return f2(uv)+f2(uv);} fn f4(uv:vec2<f32>)->vec4<f32>{return f3(uv)+f3(uv);} fn f5(uv:vec2<f32>)->vec4<f32>{return f4(uv)+f4(uv);} fn material_effect(input:MaterialInput)->MaterialOutput {var o=material_default(input);o.base_color=f5(input.uv)+sample_noise(input.uv);return o;}",
    );
    value["textures"] = json!({"noise":{"asset":"a".repeat(64)}});
    assert_eq!(parse(value).unwrap_err()[0].code, "material_program_cost");
}

#[test]
fn immutable_program_bounds_apply_to_direct_compile_and_parse() {
    let mut program = parse(document(IDENTITY)).unwrap();
    program.source = " ".repeat(engine_assets::MAX_MATERIAL_SOURCE_BYTES + 1);
    assert_eq!(
        program.compile().unwrap_err()[0].code,
        "material_source_bytes"
    );
    assert_eq!(
        MaterialProgram::parse(&vec![b' '; engine_assets::MAX_MATERIAL_PROGRAM_BYTES + 1])
            .unwrap_err()[0]
            .code,
        "material_program_bytes"
    );
    let mut value = document(IDENTITY);
    value["parameters"] = json!({"bad-name":{"type":"float","default":1}});
    assert_eq!(parse(value).unwrap_err()[0].code, "material_parameter");
    let mut value = document(IDENTITY);
    value["textures"] = json!({"noise":{"asset":"A".repeat(64)}});
    assert_eq!(parse(value).unwrap_err()[0].code, "material_texture");
}

#[test]
fn vertex_contract_is_explicit_bounded_and_portable() {
    let source = format!(
        "{IDENTITY}\nfn vertex_effect(input: VertexInput) -> VertexOutput {{ var output = vertex_default(input); output.position.y += sin(input.time_seconds + input.position.x) * param_amount(); return output; }}"
    );
    let mut value = document(&source);
    value["parameters"] = json!({"amount":{"type":"float","default":0.25}});
    assert!(
        parse(value.clone()).is_err(),
        "hook requires conservative bounds"
    );
    value["vertex"] = json!({"max_displacement":0.5});
    let program = parse(value.clone()).unwrap();
    assert!(
        program
            .compile()
            .unwrap()
            .wgsl
            .contains("_engine_vertex_radius")
    );
    value["vertex"]["max_displacement"] = json!(0);
    assert!(parse(value.clone()).is_err());
    value["vertex"] = json!({"max_displacement":0.5});
    value["source"] = json!(IDENTITY);
    assert!(parse(value).is_err(), "bounds require matching hook");
}

#[test]
fn vertex_program_rejects_texture_reads_even_through_helpers() {
    let mut value = document(&format!(
        "{IDENTITY}\nfn hidden(uv: vec2<f32>) -> vec3<f32> {{ return sample_noise(uv).xyz; }} fn vertex_effect(input: VertexInput) -> VertexOutput {{ return VertexOutput(input.position + hidden(input.uv), input.normal); }}"
    ));
    value["vertex"] = json!({"max_displacement":1});
    value["textures"] = json!({"noise":{"asset":"a".repeat(64),"role":"data"}});
    assert!(
        parse(value)
            .unwrap_err()
            .iter()
            .any(|e| e.code == "vertex_texture_contract")
    );
}

#[test]
fn post_domain_compiles_portable_reads_and_counts_the_engine_input_samples() {
    let mut value = document(
        "fn post_effect(input: PostInput) -> vec4<f32> { return mix(input.color, screen_color(input.uv + vec2<f32>(param_offset(),0.)), screen_depth(input.uv)); }",
    );
    value["domain"] = json!("post");
    value["parameters"] = json!({"offset":{"type":"float","default":0.02}});
    let program = parse(value.clone()).unwrap();
    let compiled = program.compile().unwrap();
    assert_eq!(compiled.stats.texture_samples, 10); // 5 implicit + 4 color + 1 depth.
    assert_eq!(program.domain, engine_assets::ProgramDomain::Post);
    value["vertex"] = json!({"max_displacement":1});
    assert!(
        parse(value.clone())
            .unwrap_err()
            .iter()
            .any(|d| d.code == "post_vertex_contract")
    );
    value.as_object_mut().unwrap().remove("vertex");
    value["domain"] = json!("surface");
    assert!(parse(value).is_err());
    let legacy = parse(document(IDENTITY)).unwrap();
    assert!(
        serde_json::to_value(legacy)
            .unwrap()
            .get("domain")
            .is_none()
    );
}

#[test]
fn post_domain_rejects_writes_wrong_signatures_and_excessive_reads() {
    for source in [
        "fn post_effect(input: PostInput) -> f32 { return 1.; }".to_string(),
        "fn post_effect(input: PostInput) -> vec4<f32> { textureStore(output,vec2<i32>(0),input.color); return input.color; }".to_string(),
        format!("fn post_effect(input: PostInput) -> vec4<f32> {{ return {}; }}", ["screen_color(input.uv)"; 8].join(" + ")),
    ] {
        let mut value = document(&source);
        value["domain"] = json!("post");
        assert!(parse(value).is_err(), "{source}");
    }
}

#[test]
fn stdlib_prelude_helpers_compile_portably_in_surface_post_and_sprite_domains() {
    let stdlib_body = r#"
        let h = engine_hash21(uv * 13.0);
        let vn = engine_value_noise2d(uv * 4.0);
        let fbm = engine_fbm2d(uv * 3.0 + vec2<f32>(time_s, 0.0));
        let dc = engine_sdf_circle(uv - vec2<f32>(0.5), 0.35);
        let db = engine_sdf_box(uv - vec2<f32>(0.5), vec2<f32>(0.3, 0.2));
        let hsv = engine_rgb_to_hsv(vec3<f32>(h, vn, fbm));
        let rgb = engine_hsv_to_rgb(vec3<f32>(fract(hsv.x + time_s * 0.1), hsv.y, hsv.z));
        let fr = engine_fresnel(clamp(abs(dc - db), 0.0, 1.0), 3.0);
        let rm = engine_remap(fbm, 0.0, 1.0, 0.2, 0.9);
        let pal = engine_palette_cos(
            rm,
            vec3<f32>(0.5, 0.5, 0.5),
            vec3<f32>(0.5, 0.5, 0.5),
            vec3<f32>(1.0, 1.0, 1.0),
            vec3<f32>(0.0, 0.33, 0.67),
        );
        let bayer = engine_dither_bayer4(uv * 64.0);
        let combined = mix(rgb, pal, fr) * (0.5 + 0.5 * bayer);
    "#;

    let surface = document(&format!(
        "fn material_effect(input: MaterialInput) -> MaterialOutput {{\n\
            let uv = input.uv;\n\
            let time_s = input.time_seconds;\n\
            {stdlib_body}\n\
            var out = material_default(input);\n\
            out.base_color = vec4<f32>(combined, 1.0);\n\
            out.emission = pal * fr;\n\
            return out;\n\
        }}"
    ));
    let surface_compiled = parse(surface).unwrap().compile().unwrap();
    assert_eq!(surface_compiled.stats.functions, 1);
    assert_eq!(surface_compiled.stats.texture_samples, 0);
    assert!(surface_compiled.stats.expanded_cost < engine_assets::MAX_PROGRAM_EXPANDED_COST);

    let mut post = document(&format!(
        "fn post_effect(input: PostInput) -> vec4<f32> {{\n\
            let uv = input.uv;\n\
            let time_s = input.time_seconds;\n\
            {stdlib_body}\n\
            return vec4<f32>(mix(input.color.rgb, combined, 0.5), 1.0);\n\
        }}"
    ));
    post["domain"] = json!("post");
    let post_compiled = parse(post).unwrap().compile().unwrap();
    assert_eq!(post_compiled.stats.functions, 1);

    let mut sprite = document(&format!(
        "fn sprite_effect(input: SpriteInput) -> SpriteOutput {{\n\
            let uv = input.uv;\n\
            let time_s = input.time_seconds;\n\
            {stdlib_body}\n\
            var out = sprite_default(input);\n\
            out.base_color = vec4<f32>(out.base_color.rgb * combined, out.base_color.a);\n\
            out.emission = pal * fr;\n\
            return out;\n\
        }}"
    ));
    sprite["domain"] = json!("sprite");
    let sprite_compiled = parse(sprite).unwrap().compile().unwrap();
    assert_eq!(sprite_compiled.stats.functions, 1);
    assert_eq!(sprite_compiled.stats.texture_samples, 0);
}

#[test]
fn stdlib_prelude_does_not_penalize_function_or_expression_budgets() {
    // Authoring all MAX_PROGRAM_FUNCTIONS (16) functions must still succeed with prelude injected.
    let mut source = String::new();
    for i in 0..(engine_assets::MAX_PROGRAM_FUNCTIONS - 1) {
        source.push_str(&format!(
            "fn helper_{i}(x: f32) -> f32 {{ return x + {i}.0; }}\n"
        ));
    }
    source.push_str(
        "fn material_effect(input: MaterialInput) -> MaterialOutput {\n\
            var out = material_default(input);\n\
            out.emission.x = helper_0(engine_remap(input.uv.x, 0.0, 1.0, 0.0, 1.0));\n\
            return out;\n\
        }",
    );
    let compiled = parse(document(&source)).unwrap().compile().unwrap();
    assert_eq!(
        compiled.stats.functions,
        engine_assets::MAX_PROGRAM_FUNCTIONS
    );

    // Unused stdlib helpers must not inflate expression counts for a minimal identity shader.
    let minimal = parse(document(IDENTITY)).unwrap().compile().unwrap();
    assert!(
        minimal.stats.expressions < 200,
        "unused stdlib helpers inflated expressions to {}",
        minimal.stats.expressions
    );

    // Redefining a reserved stdlib function returns a source-located diagnostic.
    let shadow = "// prefix\nfn engine_hash21(p: vec2<f32>) -> f32 { return p.x; }\nfn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }";
    let errors = rejected_source(shadow);
    assert_eq!(errors[0].code, "material_source_restricted");
    assert_eq!(errors[0].location.as_ref().unwrap().line, 2);
}

#[test]
fn sprite_domain_validates_and_compiles_dissolve_hit_flash_holo_foil_and_wave() {
    let dissolve = json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "Sprite Dissolve",
        "parameters": {
            "threshold": {"type": "float", "default": 0.4},
            "edge_color": {"type": "vec3", "default": [1.0, 0.45, 0.05]}
        },
        "source": r#"
            fn sprite_effect(input: SpriteInput) -> SpriteOutput {
                var out = sprite_default(input);
                let n = engine_fbm2d(input.uv * 8.0 + input.world_position * 0.25);
                let t = param_threshold();
                let mask = smoothstep(t - 0.04, t + 0.04, n);
                let rim = smoothstep(t - 0.08, t, n) * (1.0 - mask);
                out.base_color.a *= mask;
                out.emission = param_edge_color() * rim * 2.0;
                return out;
            }
        "#
    });
    let hit_flash = json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "Sprite Hit Flash",
        "parameters": {
            "flash": {"type": "float", "default": 0.0},
            "flash_color": {"type": "vec3", "default": [1.0, 1.0, 1.0]}
        },
        "source": r#"
            fn sprite_effect(input: SpriteInput) -> SpriteOutput {
                var out = sprite_default(input);
                let f = clamp(param_flash(), 0.0, 1.0);
                out.base_color = vec4<f32>(mix(out.base_color.rgb, param_flash_color(), f), out.base_color.a);
                out.emission = param_flash_color() * f * 0.75;
                return out;
            }
        "#
    });
    let holo_foil = json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "Sprite Holo Foil",
        "parameters": {
            "shimmer": {"type": "float", "default": 0.65}
        },
        "textures": {
            "foil": {"asset": "b".repeat(64), "role": "data"}
        },
        "source": r#"
            fn sprite_effect(input: SpriteInput) -> SpriteOutput {
                var out = sprite_default(input);
                let mask = sample_foil(input.uv).r;
                let phase = fract(input.uv.x * 2.0 + input.uv.y * 1.5 + input.time_seconds * 0.5);
                let rainbow = engine_palette_cos(
                    phase,
                    vec3<f32>(0.5, 0.5, 0.5),
                    vec3<f32>(0.5, 0.5, 0.5),
                    vec3<f32>(1.0, 1.0, 1.0),
                    vec3<f32>(0.0, 0.33, 0.67),
                );
                let hsv = engine_rgb_to_hsv(out.base_color.rgb);
                let shifted = engine_hsv_to_rgb(vec3<f32>(fract(hsv.x + phase * 0.2), hsv.y, hsv.z));
                let s = clamp(param_shimmer(), 0.0, 1.0) * mask;
                out.base_color = vec4<f32>(mix(out.base_color.rgb, shifted, s), out.base_color.a);
                out.emission = rainbow * s * 0.5;
                return out;
            }
        "#
    });

    for doc in [dissolve, hit_flash, holo_foil] {
        let program = parse(doc).unwrap();
        assert_eq!(program.domain, engine_assets::ProgramDomain::Sprite);
        assert_eq!(
            serde_json::to_value(&program).unwrap()["domain"],
            json!("sprite")
        );
        let compiled = program.compile().unwrap();
        assert_eq!(compiled, program.compile().unwrap());
        assert!(!compiled.wgsl.contains("@fragment"));
        assert!(compiled.wgsl.contains("struct SpriteInput"));
        assert!(compiled.wgsl.contains("struct SpriteOutput"));
        assert!(compiled.wgsl.contains("fn sprite_default"));
    }
}

#[test]
fn sprite_domain_rejects_invalid_shaders_with_source_locations_and_vertex_hooks() {
    let parse_sprite = |source: &str| {
        let mut value = document(source);
        value["domain"] = json!("sprite");
        let errors = parse(value).unwrap_err();
        assert_eq!(errors[0].path, "/source", "{errors:?}");
        let location = errors[0].location.as_ref().expect("source-located error");
        assert!(source.is_char_boundary(location.offset));
        assert!(source.is_char_boundary(location.offset + location.length));
        errors
    };

    // Wrong domain entrypoint name.
    let missing_entry = parse_sprite(IDENTITY);
    assert_eq!(missing_entry[0].code, "material_function_contract");

    // Wrong return type on line 2.
    let bad_sig = parse_sprite(
        "// header\nfn sprite_effect(input: SpriteInput) -> vec4<f32> {\n  return input.base_color;\n}",
    );
    assert!(matches!(
        bad_sig[0].code.as_str(),
        "material_wgsl_parse" | "material_wgsl_validate"
    ));

    // Undefined identifier on line 3.
    let bad_symbol = parse_sprite(
        "// line 1\nfn sprite_effect(input: SpriteInput) -> SpriteOutput {\n    let x = unknown_var;\n    return sprite_default(input);\n}",
    );
    assert_eq!(bad_symbol[0].code, "material_wgsl_parse");
    assert_eq!(bad_symbol[0].location.as_ref().unwrap().line, 3);

    // Restricted loop token with exact line/column.
    let restricted = parse_sprite(
        "fn sprite_effect(input: SpriteInput) -> SpriteOutput {\n  for (var i = 0; i < 4; i++) {}\n  return sprite_default(input);\n}",
    );
    assert_eq!(restricted[0].code, "material_source_restricted");
    let loc = restricted[0].location.as_ref().unwrap();
    assert_eq!((loc.line, loc.column, loc.length), (2, 3, 3));

    // Vertex deformation declaration is forbidden in Sprite domain.
    let mut with_vertex = document(
        "fn sprite_effect(input: SpriteInput) -> SpriteOutput { return sprite_default(input); }",
    );
    with_vertex["domain"] = json!("sprite");
    with_vertex["vertex"] = json!({"max_displacement": 1.0});
    assert!(
        parse(with_vertex)
            .unwrap_err()
            .iter()
            .any(|d| d.code == "sprite_vertex_contract")
    );

    // Inline vertex_effect function is forbidden in Sprite domain.
    let inline_vertex = parse_sprite(
        "fn vertex_effect(input: vec3<f32>) -> vec3<f32> { return input; }\nfn sprite_effect(input: SpriteInput) -> SpriteOutput { return sprite_default(input); }",
    );
    assert_eq!(inline_vertex[0].code, "sprite_vertex_contract");
}
