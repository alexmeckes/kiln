use base64::{Engine as _, engine::general_purpose::STANDARD};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, OnceLock};
pub const UI_FONT: &str = "engine.ui_font@1";
const FONT_DECODE_CACHE_CAPACITY: usize = 4;

struct CachedFont {
    sha256: String,
    data_base64: String,
    bytes: Arc<Vec<u8>>,
}

static FONT_DECODE_CACHE: OnceLock<Mutex<Vec<CachedFont>>> = OnceLock::new();

/// A portable immutable font packet, shared by explicit entity references.
/// Scene transactions/exports carry the bytes and attribution together.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiFont {
    pub sha256: String,
    pub data_base64: String,
    pub license: String,
}
pub fn prepare_ui_font(bytes: &[u8], license: &str) -> Result<UiFont, String> {
    let font = UiFont {
        sha256: format!("{:x}", Sha256::digest(bytes)),
        data_base64: STANDARD.encode(bytes),
        license: license.into(),
    };
    decode_font(&font)?;
    Ok(font)
}
pub fn decode_font(font: &UiFont) -> Result<Arc<Vec<u8>>, String> {
    if font.data_base64.len() > 2_796_204
        || font.license.trim().is_empty()
        || font.license.len() > 32768
    {
        return Err(
            "Font requires <=2MiB bytes and a nonempty <=32KiB license/provenance notice".into(),
        );
    }
    let cache = FONT_DECODE_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    {
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries
            .iter()
            .position(|entry| entry.sha256 == font.sha256 && entry.data_base64 == font.data_base64)
        {
            let last = entries.len() - 1;
            if pos != last {
                let entry = entries.remove(pos);
                entries.push(entry);
            }
            return Ok(Arc::clone(&entries[last].bytes));
        }
    }
    let bytes = STANDARD
        .decode(&font.data_base64)
        .map_err(|_| "Invalid font base64")?;
    if bytes.len() > 2 * 1024 * 1024 || format!("{:x}", Sha256::digest(&bytes)) != font.sha256 {
        return Err("Font content hash does not match immutable bytes".into());
    }
    let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| e.to_string())?;
    if face.number_of_glyphs() > 8192
        || (face.tables().glyf.is_none() && face.tables().cff.is_none())
    {
        return Err(
            "Font requires TrueType/CFF outlines and <=8192 glyphs; no bitmap/color-only fonts"
                .into(),
        );
    }
    if face.units_per_em() == 0 {
        return Err("Font units per em missing".into());
    }
    let bytes = Arc::new(bytes);
    let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = entries
        .iter()
        .position(|entry| entry.sha256 == font.sha256 && entry.data_base64 == font.data_base64)
    {
        let last = entries.len() - 1;
        if pos != last {
            let entry = entries.remove(pos);
            entries.push(entry);
        }
        return Ok(Arc::clone(&entries[last].bytes));
    }
    if entries.len() == FONT_DECODE_CACHE_CAPACITY {
        entries.remove(0);
    }
    entries.push(CachedFont {
        sha256: font.sha256.clone(),
        data_base64: font.data_base64.clone(),
        bytes: Arc::clone(&bytes),
    });
    Ok(bytes)
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiFont>(UI_FONT,json!({"description":"Shared immutable embedded OpenType font packet. Prepare from bytes and attribution, then guarded apply; exported with scene. No runtime network/system font fallback.","fields":{"sha256":"SHA256 of decoded bytes","data_base64":"canonical base64, <=2MiB decoded TTF/OTF with outlines, index0","license":"required attribution/provenance <=32KiB"}}),|font|decode_font(font).map(|_|()))?;
    builder.enable_runtime_component_validation::<UiFont>(UI_FONT, |_| true)?;
    builder.enable_runtime_component_hash::<UiFont>(UI_FONT)?;
    let registry = builder.model_registry_mut();
    registry.register_scene_validator("engine.ui_fonts.scene@1", |scene| {
        let fonts: Vec<_> = scene
            .entities
            .values()
            .filter_map(|e| e.components.get(UI_FONT))
            .collect();
        let encoded: usize = fonts
            .iter()
            .filter_map(|f| f["data_base64"].as_str())
            .map(str::len)
            .sum();
        if fonts.len() > 4 || encoded > 5_592_408 {
            vec![engine_model::Diagnostic::new(
                "ui_font_capacity",
                "/entities",
                "At most four fonts and 4MiB total decoded font bytes",
            )]
        } else {
            vec![]
        }
    })?;
    registry.declare_builtin_scene_validator_watch(
        "engine.ui_fonts.scene@1",
        &[UI_FONT],
        &[],
        false,
        false,
    )?;
    Ok(())
}
