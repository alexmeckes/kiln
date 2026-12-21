//! Rust-owned shaping and bidi. Browser paints explicit glyph paths; it never
//! chooses fonts, substitutes glyphs or repeats the shaping algorithm.
mod font;
mod shape;
pub use font::{UI_FONT, UiFont, decode_font, prepare_ui_font};
use serde::{Deserialize, Serialize};
pub use shape::measure_shaped_text;
#[cfg(feature = "text-shaping")]
pub(crate) use shape::measure_shaped_with_face;
use std::collections::BTreeMap;

#[cfg(not(feature = "text-shaping"))]
pub(crate) const TEXT_SHAPING_DISABLED_ERROR: &str =
    "Complex text shaping is disabled in this build";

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

#[cfg(all(test, not(feature = "text-shaping")))]
mod disabled_shaping_tests {
    use super::*;
    use crate::{
        UI, UI_BITMAP_FONT, UI_TEXT, UiBitmapFont, UiBitmapGlyph, UiBitmapText, UiElement,
        UiLayoutRequest, UiText, measure_ui_text, resolve_ui_layout,
    };
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    #[test]
    fn scalar_and_bitmap_text_work_while_shaped_text_returns_disabled_error() {
        let scalar = measure_ui_text(&UiText::default(), "Hello 123", 16.0, [1.0; 4], 200.0)
            .expect("bundled scalar text must work without text-shaping");
        assert_eq!(scalar.plain_text, "Hello 123");
        assert!(scalar.size[0] > 0.0 && scalar.size[1] > 0.0);
        assert!(scalar.shaped.is_none());

        let font_id = "00000000-0000-4000-8000-000000000001";
        let label_id = "00000000-0000-4000-8000-000000000002";
        let bitmap_font = UiBitmapFont {
            name: "test-bitmap".into(),
            texture: "a".repeat(64),
            size: [32, 16],
            line_height: 8,
            baseline: 7,
            glyphs: vec![
                UiBitmapGlyph {
                    char: "?".into(),
                    source: [0, 0, 6, 8],
                    offset: [0, 0],
                    advance: 6,
                },
                UiBitmapGlyph {
                    char: "A".into(),
                    source: [6, 0, 6, 8],
                    offset: [0, 0],
                    advance: 6,
                },
            ],
            kerning: Vec::new(),
            fallback: "?".into(),
            license: "CC0 test font".into(),
        };
        let bitmap_scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000000".into(),
            label: "Bitmap UI without shaping".into(),
            entities: BTreeMap::from([
                (
                    font_id.into(),
                    EntityDef {
                        label: "Font".into(),
                        parent: None,
                        components: BTreeMap::from([(UI_BITMAP_FONT.into(), json!(bitmap_font))]),
                    },
                ),
                (
                    label_id.into(),
                    EntityDef {
                        label: "Label".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                UI.into(),
                                json!(UiElement {
                                    text: "AA".into(),
                                    ..Default::default()
                                }),
                            ),
                            (
                                UI_TEXT.into(),
                                json!(UiText {
                                    bitmap: Some(UiBitmapText {
                                        font: font_id.into(),
                                        scale: 2,
                                    }),
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };
        let request = UiLayoutRequest {
            device: None,
            viewport: [320.0, 200.0],
            scroll: BTreeMap::new(),
        };
        let report = resolve_ui_layout(&bitmap_scene, &request)
            .expect("bitmap UI layout must work without text-shaping");
        let node = report
            .elements
            .get(label_id)
            .expect("label element present");
        assert!(node.text.as_ref().and_then(|t| t.bitmap.as_ref()).is_some());

        let shaped_text = UiText {
            shaping: Some(UiShaping {
                font: font_id.into(),
                direction: UiTextDirection::Auto,
            }),
            ..Default::default()
        };
        let err = measure_shaped_text(&shaped_text, "Hello", 16.0, [1.0; 4], 200.0, &[], "")
            .expect_err("measure_shaped_text must fail when text-shaping is disabled");
        assert_eq!(err, TEXT_SHAPING_DISABLED_ERROR);

        let shaped_scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000010".into(),
            label: "Shaped UI without shaping".into(),
            entities: BTreeMap::from([(
                label_id.into(),
                EntityDef {
                    label: "Shaped label".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!(UiElement {
                                text: "Hello".into(),
                                ..Default::default()
                            }),
                        ),
                        (UI_TEXT.into(), json!(shaped_text)),
                    ]),
                },
            )]),
        };
        let layout_err = resolve_ui_layout(&shaped_scene, &request)
            .expect_err("shaped UI layout must fail when text-shaping is disabled");
        assert_eq!(layout_err, TEXT_SHAPING_DISABLED_ERROR);
    }
}
