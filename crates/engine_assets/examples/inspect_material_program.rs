//! Complete native/Wasm compiler evidence, including generated WGSL, metadata,
//! parameter packing and source-relative diagnostics. No device is created.
use engine_assets::MaterialProgram;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn inspect_material_programs() -> String {
    let identity = "fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }";
    let doc =
        |source: &str| json!({"format":"engine-material-program","version":1,"source":source});
    let mut textured = doc(
        "fn material_effect(input:MaterialInput)->MaterialOutput { var o=material_default(input); if input.uv.x>0.5 {o.base_color=sample_noise(input.uv)*vec4<f32>(param_tint(),param_opacity());} o.emission=vec3<f32>(sin(input.time_seconds)); return o; }",
    );
    textured["parameters"] = json!({"tint":{"type":"vec3","default":[0.2,0.4,0.6]},"opacity":{"type":"float","default":0.75}});
    textured["textures"] = json!({"noise":{"asset":"a".repeat(64),"role":"data"}});
    let mut fanout = "fn f0(x:f32)->f32{return sin(x);}".to_string();
    for i in 1..14 {
        fanout.push_str(&format!(
            "fn f{i}(x:f32)->f32{{return f{}(x)+f{}(x);}}",
            i - 1,
            i - 1
        ));
    }
    fanout.push_str("fn material_effect(input:MaterialInput)->MaterialOutput{var o=material_default(input);o.emission.x=f13(input.time_seconds);return o;}");
    let cases = BTreeMap::from([
        ("identity", doc(identity).to_string()),
        ("textured", textured.to_string()),
        ("unicode_error", doc("// 🦀\nfn material_effect(input:MaterialInput)->MaterialOutput { return 💥; }").to_string()),
        ("loop_error", doc("fn material_effect(input:MaterialInput)->MaterialOutput { loop { } return material_default(input); }").to_string()),
        ("fanout_error", doc(&fanout).to_string()),
        ("duplicate_error", format!(r#"{{"format":"engine-material-program","version":1,"version":1,"source":{}}}"#, json!(identity))),
    ]);
    let results: BTreeMap<_, Value> = cases.into_iter().map(|(name, source)| {
        let result = match MaterialProgram::parse(source.as_bytes()) {
            Ok(program) => json!({
                "ok":true,
                "compiled":program.compile().unwrap(),
                "parameters":program.resolve_parameters(&BTreeMap::new()).unwrap(),
                "dependencies":program.texture_dependencies(),
                "invalid_override":program.validate_parameters(&BTreeMap::from([("absent".into(),json!(1))])).unwrap_err(),
                "program":program,
            }),
            Err(diagnostics) => json!({"ok":false,"diagnostics":diagnostics}),
        };
        (name, result)
    }).collect();
    serde_json::to_string(&results).unwrap()
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("{}", inspect_material_programs());
}

#[cfg(target_arch = "wasm32")]
fn main() {}
