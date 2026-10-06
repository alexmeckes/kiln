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
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let path = std::env::args().nth(1).expect("Pass a GLB file path");
    if path == "--cubic-fixture" {
        println!("{}", inspect_cubic_fixture());
        return;
    }
    let bytes = std::fs::read(path).expect("Readable GLB fixture");
    println!("{}", inspect_character(&bytes));
}

#[cfg(target_arch = "wasm32")]
fn main() {}
