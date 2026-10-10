//! Identical native/Wasm parser evidence. Hash includes every decoded byte,
//! vertex, matrix and baked sample, not only the human-readable inspection.
use engine_assets::CharacterAsset;
use sha2::{Digest, Sha256};
#[path = "../tests/support/mod.rs"]
mod support;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn inspect_character(bytes: &[u8]) -> String {
    match CharacterAsset::parse(bytes) {
        Ok(asset) => {
            let encoded = serde_json::to_vec(&asset).expect("validated finite character data");
            let digest = format!("{:x}", Sha256::digest(&encoded));
            serde_json::json!({
                "ok": true,
                "asset_sha256": digest,
                "inspection": asset.inspect(),
                "nodes": asset.nodes,
                "skins": asset.skins,
                "clips": asset.clips,
                "comparison": "SHA-256 of complete serde-encoded parsed asset, including all decoded pixels, vertices, matrices and baked samples"
            }).to_string()
        }
        Err(errors) => serde_json::json!({"ok":false,"diagnostics":errors}).to_string(),
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn inspect_cubic_fixture() -> String {
    let mut fixture = support::Fixture::new();
    fixture.animation(
        "CUBICSPLINE",
        "translation",
        &[0., 1.],
        &[
            0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., 3., 0., 0., 0., 0.,
        ],
    );
    inspect_character(&fixture.bytes())
}
/// Exercise weight resampling and the shared deformation path, including normal
/// and tangent normalization, without depending on a third-party source model.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn inspect_morph_fixture() -> String {
    use serde_json::json;
    let mut results = Vec::new();
    for interpolation in ["STEP", "LINEAR", "CUBICSPLINE"] {
        let mut fixture = support::Fixture::new();
        let tangents = fixture.floats(&[1., 0., 0., 1., 1., 0., 0., 1., 1., 0., 0., 1.], 3, "VEC4");
        fixture.document["meshes"][0]["primitives"][0]["attributes"]["TANGENT"] = json!(tangents);
        let position = fixture.floats(&[0.1, 0., 1., 0., 0.2, 2., 0.3, 0., 3.], 3, "VEC3");
        let direction = fixture.floats(&[0.2, 0.3, 0., 0.1, 0.2, 0.3, 0.3, 0.1, 0.2], 3, "VEC3");
        fixture.document["meshes"][0]["primitives"][0]["targets"] = json!([
            {"POSITION":position,"NORMAL":direction,"TANGENT":direction},
            {"POSITION":direction}
        ]);
        fixture.document["meshes"][0]["weights"] = json!([0.2, 0.5]);
        let input = fixture.floats(&[0., 1.], 2, "SCALAR");
        let values = if interpolation == "CUBICSPLINE" {
            vec![0., 0., 0., 0.25, 1., 0.5, 1., -0.5, 1., 0.75, 0., 0.]
        } else {
            vec![0., 0.25, 1., 0.75]
        };
        let output = fixture.floats(&values, values.len(), "SCALAR");
        fixture.document["animations"] = json!([{
            "name":"Morph","channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],
            "samplers":[{"input":input,"output":output,"interpolation":interpolation}]
        }]);
        let bytes = fixture.bytes();
        let asset = match CharacterAsset::parse(&bytes) {
            Ok(asset) => asset,
            Err(diagnostics) => return json!({"ok":false,"diagnostics":diagnostics}).to_string(),
        };
        let samples = asset.clips[0].morph_tracks[0]
            .samples
            .iter()
            .map(|weights| asset.primitives[0].morphed_vertices(weights))
            .collect::<Result<Vec<_>, _>>();
        match samples {
            Ok(samples) => results.push(json!({
                "interpolation":interpolation,
                "asset":serde_json::from_str::<serde_json::Value>(&inspect_character(&bytes)).unwrap(),
                "deformed_samples":samples
            })),
            Err(error) => return json!({"ok":false,"error":error}).to_string(),
        }
    }
    json!({"ok":true,"results":results}).to_string()
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let path = std::env::args().nth(1).expect("Pass a GLB file path");
    if path == "--cubic-fixture" {
        println!("{}", inspect_cubic_fixture());
        return;
    }
    if path == "--morph-fixture" {
        println!("{}", inspect_morph_fixture());
        return;
    }
    let bytes = std::fs::read(path).expect("Readable GLB fixture");
    println!("{}", inspect_character(&bytes));
}

#[cfg(target_arch = "wasm32")]
fn main() {}
