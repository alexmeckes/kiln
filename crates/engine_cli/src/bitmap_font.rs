//! Source-only bitmap preparation: bounded inputs and a fresh owned output folder.
use crate::{CliError, store::read_bounded};
use clap::Args;
use serde_json::{Value, json};
use std::path::PathBuf;
#[derive(Debug, Args)]
pub struct BitmapFontArgs {
    #[arg(long)]
    pub font: PathBuf,
    #[arg(long)]
    pub pixel_size: u16,
    #[arg(long)]
    pub chars: String,
    #[arg(long)]
    pub license: PathBuf,
    #[arg(long)]
    pub output: PathBuf,
}
pub fn prepare(args: BitmapFontArgs) -> Result<Value, CliError> {
    let font = read_bounded(&args.font, 2 * 1024 * 1024)?;
    let decode = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .map_err(|e| CliError::new("bitmap_font_utf8", e.to_string(), json!({})))
    };
    let license = decode(read_bounded(&args.license, 65536)?)?;
    let chars = match args.chars.as_str() {
        "latin1" => (32..=255).filter_map(char::from_u32).collect(),
        "latin-ext-a" => (32..=126)
            .chain(256..=383)
            .filter_map(char::from_u32)
            .collect(),
        "latin1+latin-ext-a" => (32..=383).filter_map(char::from_u32).collect(),
        path => decode(read_bounded(std::path::Path::new(path), 8192)?)?,
    };
    let prepared = engine_assets::bitmap_font::prepare(&font, args.pixel_size, &chars, &license)
        .map_err(|message| CliError::new("bitmap_font", message, json!({})))?;
    let mut component = prepared.component.clone();
    component["texture"] = json!("0".repeat(64));
    let font: engine_features::UiBitmapFont = serde_json::from_value(component)
        .map_err(|e| CliError::new("bitmap_font", e.to_string(), json!({})))?;
    engine_features::validate_ui_bitmap_font(&font)
        .map_err(|e| CliError::new("bitmap_font", e, json!({})))?;
    std::fs::create_dir(&args.output).map_err(|e| {
        CliError::new(
            "bitmap_font_output",
            e.to_string(),
            json!({"path":args.output}),
        )
    })?;
    std::fs::write(args.output.join("atlas.png"), &prepared.png)
        .map_err(|e| CliError::new("bitmap_font_output", e.to_string(), json!({})))?;
    std::fs::write(
        args.output.join("bitmap-font.json"),
        serde_json::to_vec_pretty(&prepared.component)
            .map_err(|e| CliError::new("bitmap_font_output", e.to_string(), json!({})))?,
    )
    .map_err(|e| CliError::new("bitmap_font_output", e.to_string(), json!({})))?;
    Ok(json!({"output":args.output,"warnings":prepared.warnings,"published":false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writes_fresh_output_only() {
        let tmp = tempfile::tempdir().unwrap();
        let license = tmp.path().join("license.txt");
        std::fs::write(&license, "Bundled Roboto fixture; see source license").unwrap();
        let chars = tmp.path().join("chars.txt");
        std::fs::write(&chars, "Ab?").unwrap();
        let output = tmp.path().join("font");
        let args = || BitmapFontArgs {
            font: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../engine_features/assets/fonts/Roboto.ttf"),
            pixel_size: 12,
            chars: chars.to_string_lossy().into_owned(),
            license: license.clone(),
            output: output.clone(),
        };
        let result = prepare(args()).unwrap();
        assert_eq!(result["published"], false);
        assert!(output.join("atlas.png").exists());
        let before = std::fs::read(output.join("atlas.png")).unwrap();
        assert!(prepare(args()).is_err());
        assert_eq!(before, std::fs::read(output.join("atlas.png")).unwrap());
    }
}
