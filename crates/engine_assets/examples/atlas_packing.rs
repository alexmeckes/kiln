use engine_assets::atlas::*;
use image::{ImageEncoder, Rgba, RgbaImage};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_atlas_packing() -> String {
    let mut inputs = BTreeMap::new();
    for (name, width, height, color, pivot) in [
        ("idle", 16, 24, [80, 220, 150, 255], [0.5, 0.]),
        ("step", 24, 24, [80, 150, 230, 255], [0.5, 0.]),
        ("spark", 12, 12, [245, 180, 60, 255], [0.5, 0.5]),
    ] {
        let mut image = RgbaImage::new(width, height);
        for y in 3..height - 3 {
            for x in 3..width - 3 {
                image.put_pixel(x, y, Rgba(color));
            }
        }
        let mut bytes = vec![];
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                image.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        inputs.insert(name.into(), AtlasInput { bytes, pivot });
    }
    let packed = pack(
        inputs,
        &AtlasOptions {
            pixels_per_unit: 16.,
            ..Default::default()
        },
    )
    .unwrap();
    serde_json::json!({"width":packed.width,"height":packed.height,"frames":packed.frames,"png":packed.png,"asset_id":format!("{:x}",Sha256::digest(&packed.png))}).to_string()
}
fn main() {
    println!("{}", run_atlas_packing());
}
