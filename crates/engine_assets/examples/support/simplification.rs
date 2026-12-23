#![allow(dead_code)]
#[path = "../../tests/support/mod.rs"]
pub mod support;
use engine_assets::simplify::{SimplifyOptions, prepare};
use serde_json::{Value, json};
pub fn grid() -> Vec<u8> {
    let mut f = support::Fixture::new();
    f.document["nodes"] = json!([{"mesh":0}]);
    f.document["scenes"] = json!([{"nodes":[0]}]);
    f.document.as_object_mut().unwrap().remove("skins");
    let vertices: Vec<f32> = (0..9)
        .flat_map(|z| (0..9).flat_map(move |x| [x as f32, 0., z as f32]))
        .collect();
    let p = f.floats(&vertices, 81, "VEC3");
    f.document["accessors"][p]["min"] = json!([0, 0, 0]);
    f.document["accessors"][p]["max"] = json!([8, 0, 8]);
    let n = f.floats(&[0., 1., 0.].repeat(81), 81, "VEC3");
    let indices: Vec<u32> = (0..8)
        .flat_map(|z| {
            (0..8).flat_map(move |x| {
                let i = z * 9 + x;
                [i, i + 9, i + 1, i + 1, i + 9, i + 10]
            })
        })
        .collect();
    let a = f.accessor(
        indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
        indices.len(),
        "SCALAR",
        5125,
    );
    f.document["meshes"][0]["primitives"][0] =
        json!({"attributes":{"POSITION":p,"NORMAL":n},"indices":a,"mode":4});
    f.bytes()
}
pub fn run() -> Value {
    let source = grid();
    let prepared = prepare(
        &source,
        0,
        0,
        &SimplifyOptions {
            target_triangles: 64,
            max_error: 2.,
        },
    )
    .unwrap();
    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        let mut text = String::new();
        for b in bytes {
            write!(&mut text, "{b:02x}").unwrap();
        }
        text
    }
    json!({"source_hex":hex(&source),"simplified_hex":hex(&prepared.glb),"report":prepared.report})
}
