#[path = "support/retarget_demo.rs"]
mod demo;
use engine_assets::*;
fn proof() -> Result<serde_json::Value, String> {
    let (source, mut target, mut request) = demo::fixture();
    request.translation = TranslationPolicy::ScaledDelta { scale: 1.25 };
    target[2].local.translation = [4., 0., 0.];
    request.calibration = vec![
        AnatomicalCalibration {
            source_node: 1,
            source: AnatomicalAxis::Child {
                node: 2,
                pole: [1., 0., 0.],
            },
            target: AnatomicalAxis::Child {
                node: 2,
                pole: [0., 1., 0.],
            },
            scale_translation: true,
        },
        AnatomicalCalibration {
            source_node: 0,
            source: AnatomicalAxis::Explicit {
                axis: [0., 1., 0.],
                pole: [1., 0., 0.],
                length: 1.,
            },
            target: AnatomicalAxis::Explicit {
                axis: [0., 0., 1.],
                pole: [1., 0., 0.],
                length: 2.,
            },
            scale_translation: true,
        },
    ];
    let retarget = source
        .retarget(&target, &request)
        .map_err(|e| format!("{e:?}"))?;
    let image = image::RgbaImage::from_fn(16, 32, |x, y| {
        image::Rgba([
            160,
            100,
            50,
            if (2..=6 + y / 8).contains(&x) { 255 } else { 0 },
        ])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let sprite = prepare_sprite_rig(
        bytes.get_ref(),
        &SpriteRigFrame {
            pixel_rect: [0, 0, 16, 32],
            size: [1., 2.],
            anchor: [0.5, 0.5],
            flip: [true, false],
        },
        &Default::default(),
    )?;
    Ok(serde_json::json!({"retarget":retarget,"sprite":sprite}))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_animation_authoring() -> String {
    match proof() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_animation_authoring());
}
