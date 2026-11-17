//! Bounded atlas fonts. Metrics and wrapping are shared by every device adapter.
use crate::{UiText, UiTextAlign, UiTextReport, UiTextSpan, UiTextWrap};
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{borrow::Cow, cell::OnceCell};
pub const UI_BITMAP_FONT: &str = "engine.ui_bitmap_font@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiBitmapFont {
    pub name: String,
    pub texture: String,
    pub size: [u32; 2],
    pub line_height: u16,
    pub baseline: u16,
    pub glyphs: Vec<UiBitmapGlyph>,
    #[serde(default)]
    pub kerning: Vec<UiBitmapKerning>,
    pub fallback: String,
    pub license: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiBitmapGlyph {
    pub char: String,
    pub source: [u32; 4],
    pub offset: [i16; 2],
    pub advance: u16,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiBitmapKerning {
    pub left: String,
    pub right: String,
    pub adjust: i16,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiBitmapText {
    pub font: String,
    #[serde(default = "one")]
    pub scale: u8,
}
fn one() -> u8 {
    1
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiBitmapTextReport {
    pub font: String,
    pub texture: String,
    pub size: [u32; 2],
    pub scale: u8,
    pub glyphs: Vec<UiBitmapGlyphReport>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiBitmapGlyphReport {
    pub source: [u32; 4],
    pub position: [f32; 2],
    pub color: [f32; 4],
}
fn scalar(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| !c.is_control()) && chars.next().is_none()
}
pub fn validate_ui_bitmap_font(font: &UiBitmapFont) -> Result<(), String> {
    let fail =
        || Err("Bitmap font exceeds name, atlas, metric, glyph, kerning or license bounds".into());
    if font.name.is_empty()
        || font.name.len() > 64
        || font.name.chars().any(char::is_control)
        || font.texture.len() != 64
        || !font
            .texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || font.size.iter().any(|v| !(1..=4096).contains(v))
        || u64::from(font.size[0]) * u64::from(font.size[1]) > 4_194_304
        || !(1..=256).contains(&font.line_height)
        || font.baseline > font.line_height
        || font.glyphs.is_empty()
        || font.glyphs.len() > 1024
        || font.kerning.len() > 4096
        || font.license.is_empty()
        || font.license.len() > 65536
    {
        return fail();
    }
    let mut previous = None;
    for g in &font.glyphs {
        if !scalar(&g.char)
            || previous.is_some_and(|p: &str| p >= g.char.as_str())
            || g.advance > 256
            || g.offset.iter().any(|v| !(-256..=256).contains(v))
            || (g.source[2] == 0) != (g.source[3] == 0)
            || u64::from(g.source[0]) + u64::from(g.source[2]) > u64::from(font.size[0])
            || u64::from(g.source[1]) + u64::from(g.source[3]) > u64::from(font.size[1])
        {
            return fail();
        }
        previous = Some(g.char.as_str());
    }
    let has = |c: &str| {
        font.glyphs
            .binary_search_by(|g| g.char.as_str().cmp(c))
            .is_ok()
    };
    if !has(&font.fallback) {
        return fail();
    }
    let mut pairs = std::collections::BTreeSet::new();
    for k in &font.kerning {
        if !has(&k.left)
            || !has(&k.right)
            || !(-16..=16).contains(&k.adjust)
            || !pairs.insert((&k.left, &k.right))
        {
            return fail();
        }
    }
    Ok(())
}
/// A font decoded and validated once for one UI read. Only the report's `font`
/// label needs the canonical hash, so it is computed on first use.
pub(crate) struct PreparedBitmapFont<'a> {
    font: Cow<'a, UiBitmapFont>,
    pub(crate) hash: OnceCell<String>,
}
impl<'a> PreparedBitmapFont<'a> {
    pub(crate) fn read(source: crate::ui_source::UiSource<'a>, id: &str) -> Result<Self, String> {
        let font = match source {
            crate::ui_source::UiSource::Scene(s) => Cow::Owned(
                UiBitmapFont::deserialize(
                    s.entities
                        .get(id)
                        .and_then(|e| e.components.get(UI_BITMAP_FONT))
                        .ok_or("Bitmap font entity missing")?,
                )
                .map_err(|e| e.to_string())?,
            ),
            crate::ui_source::UiSource::World(w) => Cow::Borrowed(
                w.get::<UiBitmapFont>(id)
                    .ok_or("Bitmap font entity missing")?,
            ),
        };
        validate_ui_bitmap_font(&font)?;
        Ok(Self {
            font,
            hash: OnceCell::new(),
        })
    }
    pub(crate) fn font(&self) -> &UiBitmapFont {
        &self.font
    }
    /// `bitmap:<sha256 of the canonical component>`, hashed at most once.
    pub(crate) fn label(&self) -> Result<String, String> {
        if let Some(hash) = self.hash.get() {
            return Ok(label(hash));
        }
        let hash = font_hash(&self.font)?;
        Ok(label(self.hash.get_or_init(|| hash)))
    }
    /// Size and glyph layout only: `report.font` stays empty.
    pub(crate) fn measure_size(
        &self,
        text: &UiText,
        plain: &str,
        color: [f32; 4],
        width: f32,
    ) -> Result<UiTextReport, String> {
        crate::validate_ui_text(text)?;
        bitmap_layout(text, plain, color, width, &self.font)
    }
    pub(crate) fn measure(
        &self,
        text: &UiText,
        plain: &str,
        color: [f32; 4],
        width: f32,
    ) -> Result<UiTextReport, String> {
        let mut report = self.measure_size(text, plain, color, width)?;
        report.font = self.label()?;
        Ok(report)
    }
}
fn label(hash: &str) -> String {
    format!("bitmap:{hash}")
}
fn font_hash(font: &UiBitmapFont) -> Result<String, String> {
    engine_core::canonical_hash(&serde_json::to_value(font).map_err(|e| e.to_string())?)
}
pub fn measure_bitmap_text(
    text: &UiText,
    plain: &str,
    color: [f32; 4],
    width: f32,
    font: &UiBitmapFont,
) -> Result<UiTextReport, String> {
    crate::validate_ui_text(text)?;
    validate_ui_bitmap_font(font)?;
    let mut report = bitmap_layout(text, plain, color, width, font)?;
    report.font = label(&font_hash(font)?);
    Ok(report)
}
fn bitmap_layout(
    text: &UiText,
    plain: &str,
    color: [f32; 4],
    width: f32,
    font: &UiBitmapFont,
) -> Result<UiTextReport, String> {
    let options = text
        .bitmap
        .as_ref()
        .ok_or("Bitmap measurement requires bitmap options")?;
    if plain.len() > 8192 || !width.is_finite() || !(0.0..=32768.).contains(&width) {
        return Err("Bitmap text measurement exceeds bounds".into());
    }
    let fallback = [UiTextSpan {
        text: plain.into(),
        ..Default::default()
    }];
    let spans = if text.spans.is_empty() {
        &fallback[..]
    } else {
        &text.spans
    };
    let mut logical = String::new();
    let mut input = Vec::new();
    let mut missing = 0;
    for span in spans {
        let normalized = span
            .text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        logical.push_str(&normalized);
        for c in normalized.chars() {
            if c == '\r' {
                continue;
            }
            if c == '\n' {
                input.push((c, None, span.color.unwrap_or(color)));
                continue;
            }
            let key = c.to_string();
            let found = font.glyphs.binary_search_by(|g| g.char.cmp(&key));
            let i = found.unwrap_or_else(|_| {
                missing += 1;
                font.glyphs
                    .binary_search_by(|g| g.char.cmp(&font.fallback))
                    .unwrap()
            });
            input.push((c, Some(i), span.color.unwrap_or(color)));
        }
    }
    let scale = f32::from(options.scale);
    let pitch = (f32::from(font.line_height) * text.line_height).ceil() * scale;
    let advance = |previous: Option<usize>, i: usize| {
        let kern = previous
            .and_then(|p| {
                font.kerning
                    .iter()
                    .find(|k| k.left == font.glyphs[p].char && k.right == font.glyphs[i].char)
            })
            .map_or(0., |k| f32::from(k.adjust));
        (f32::from(font.glyphs[i].advance) + text.letter_spacing + kern) * scale
    };
    let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
    let mut x = 0.;
    let mut unwrapped: f32 = 0.;
    let mut raw: f32 = 0.;
    let mut previous = None;
    for (index, (c, g, _)) in input.iter().enumerate() {
        if *c == '\n' {
            unwrapped = unwrapped.max(raw);
            raw = 0.;
            x = 0.;
            previous = None;
            lines.push(Vec::new());
            continue;
        }
        let g = g.unwrap();
        let amount = advance(previous, g);
        raw += amount;
        if text.wrap != UiTextWrap::None && x + amount > width && !lines.last().unwrap().is_empty()
        {
            if text.wrap == UiTextWrap::Word {
                if let Some(split) = lines
                    .last()
                    .unwrap()
                    .iter()
                    .rposition(|i| input[*i].0.is_whitespace())
                {
                    let tail = lines.last_mut().unwrap().split_off(split + 1);
                    lines.push(tail);
                } else {
                    lines.push(Vec::new());
                }
            } else {
                lines.push(Vec::new());
            }
            x = 0.;
            previous = None;
            for j in lines.last().unwrap() {
                let g = input[*j].1.unwrap();
                x += advance(previous, g);
                previous = Some(g);
            }
        }
        x += advance(previous, g);
        previous = Some(g);
        lines.last_mut().unwrap().push(index);
    }
    unwrapped = unwrapped.max(raw);
    let truncated = lines.len() > text.max_lines;
    lines.truncate(text.max_lines);
    let mut glyphs = Vec::new();
    let mut fragments = Vec::new();
    let mut used: f32 = 0.;
    for (line, indices) in lines.iter().enumerate() {
        let mut previous = None;
        let mut length = 0.;
        for i in indices {
            let g = input[*i].1.unwrap();
            length += advance(previous, g);
            previous = Some(g);
        }
        used = used.max(length);
        let align = match text.align {
            UiTextAlign::Start => 0.,
            UiTextAlign::Center => ((width - length).max(0.) / 2.).floor(),
            UiTextAlign::End => (width - length).max(0.),
        };
        let mut pen = align;
        previous = None;
        for i in indices {
            let (_, g, color) = input[*i];
            let g = g.unwrap();
            let metric = &font.glyphs[g];
            let amount = advance(previous, g);
            let kern = amount - (f32::from(metric.advance) + text.letter_spacing) * scale;
            pen += kern;
            if metric.source[2] > 0 {
                glyphs.push(UiBitmapGlyphReport {
                    source: metric.source,
                    position: [
                        pen + f32::from(metric.offset[0]) * scale,
                        line as f32 * pitch
                            + f32::from(font.baseline) * scale
                            + f32::from(metric.offset[1]) * scale,
                    ],
                    color,
                });
            }
            pen += (f32::from(metric.advance) + text.letter_spacing) * scale;
            previous = Some(g);
        }
        fragments.push(crate::UiTextFragment {
            text: indices.iter().map(|i| input[*i].0).collect(),
            position: [align, line as f32 * pitch],
            size: [length, pitch],
            color,
            font_size: f32::from(font.line_height) * scale,
            bold: false,
            italic: false,
            underline: false,
        });
    }
    if glyphs.len() > 8192 {
        return Err("Bitmap text exceeds 8192 glyphs".into());
    }
    Ok(UiTextReport {
        bitmap: Some(UiBitmapTextReport {
            font: options.font.clone(),
            texture: font.texture.clone(),
            size: font.size,
            scale: options.scale,
            glyphs,
        }),
        shaped: None,
        font: String::new(),
        plain_text: logical,
        size: [used, lines.len() as f32 * pitch],
        unwrapped_width: unwrapped,
        line_count: lines.len(),
        truncated,
        missing_glyphs: missing,
        letter_spacing: text.letter_spacing,
        fragments,
    })
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiBitmapFont>(UI_BITMAP_FONT,json!({"description":"Integer-metric RGBA atlas font; glyphs sorted by Unicode scalar","fields":{"name":{"type":"string","max_length":64},"texture":{"type":"string","format":"sha256"},"size":{"type":"integer_array","length":2},"line_height":{"type":"integer","range":[1,256]},"baseline":{"type":"integer","range":[0,256]},"glyphs":{"type":"array","max_items":1024},"kerning":{"type":"array","max_items":4096},"fallback":{"type":"string"},"license":{"type":"string","max_length":65536}}}),validate_ui_bitmap_font)?;
    builder
        .register_component_asset_references(
            UI_BITMAP_FONT,
            vec![AssetReferenceDeclaration::new(
                AssetKind::Texture,
                vec![AssetPathSegment::field("texture")],
            )],
        )
        .map(|_| ())
}
