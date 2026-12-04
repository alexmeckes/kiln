//! Rust-owned shaping and bidi. Browser paints explicit glyph paths; it never
//! chooses fonts, substitutes glyphs or repeats the shaping algorithm.
mod font;
mod shape;
pub use font::{UI_FONT, UiFont, decode_font, prepare_ui_font};
use serde::{Deserialize, Serialize};
pub use shape::measure_shaped_text;
pub(crate) use shape::measure_shaped_with_face;
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTextDirection {
    #[default]
    Auto,
    Ltr,
    Rtl,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiShaping {
    pub font: String,
    #[serde(default)]
    pub direction: UiTextDirection,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiGlyph {
    pub glyph: u16,
    /// UTF-8 byte cluster in normalized complete logical text.
    pub cluster: usize,
    pub position: [f32; 2],
    pub scale: f32,
    pub color: [f32; 4],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiShapedReport {
    pub paths: BTreeMap<u16, String>,
    pub glyphs: Vec<UiGlyph>,
    pub decorations: Vec<UiTextDecoration>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiTextDecoration {
    pub rect: [f32; 4],
    pub color: [f32; 4],
}
pub(crate) fn register(builder: &mut engine_core::EngineBuilder) -> Result<(), String> {
    font::register(builder)
}
