//! Bounded atlas fonts. Metrics and wrapping are shared by every device adapter.
use crate::{UiText, UiTextAlign, UiTextReport, UiTextSpan, UiTextWrap};
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
pub const UI_BITMAP_FONT: &str = "engine.ui_bitmap_font@1";

thread_local! {
    static KERNING_PAIR_SCRATCH: RefCell<HashSet<(char, char)>> = RefCell::new(HashSet::new());
}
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
    if !font.kerning.is_empty() {
        let ok = KERNING_PAIR_SCRATCH.with(|cell| {
            let mut slot = cell.try_borrow_mut().ok();
            let mut local = HashSet::new();
            let pairs: &mut HashSet<(char, char)> = match slot.as_deref_mut() {
                Some(buf) => {
                    buf.clear();
                    buf
                }
                None => &mut local,
            };
            let mut valid = true;
            for k in &font.kerning {
                if !has(&k.left)
                    || !has(&k.right)
                    || !(-16..=16).contains(&k.adjust)
                    || !pairs.insert((
                        k.left.chars().next().unwrap(),
                        k.right.chars().next().unwrap(),
                    ))
                {
                    valid = false;
                    break;
                }
            }
            if let Some(buf) = slot.as_deref_mut() {
                buf.clear();
                if buf.capacity() > 8_192 {
                    buf.shrink_to_fit();
                }
            }
            valid
        });
        if !ok {
            return fail();
        }
    }
    Ok(())
}
/// A font decoded and validated once for one UI read. Only the report's `font`
/// label needs the canonical hash, so it is computed on first use.
pub(crate) struct PreparedBitmapFont<'a> {
    font: crate::ui_source::UiRef<'a, UiBitmapFont>,
    pub(crate) hash: OnceCell<String>,
}
impl<'a> PreparedBitmapFont<'a> {
    pub(crate) fn read<'scene: 'a>(
        source: impl Into<crate::ui_source::UiReadSource<'a, 'scene>>,
        id: &str,
    ) -> Result<Self, String> {
        let font = source
            .into()
            .cached_component::<UiBitmapFont>(id, UI_BITMAP_FONT)?
            .ok_or("Bitmap font entity missing")?;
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
/// Distinct fonts whose canonical hash is remembered per thread.
const FONT_HASH_MEMO: usize = 8;
thread_local! {
    static FONT_HASHES: RefCell<Vec<(UiBitmapFont, String)>> = const { RefCell::new(Vec::new()) };
}
#[cfg(test)]
thread_local! {
    static FONT_HASH_RUNS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// Keyed by the whole font value, so an edited font can never return an old hash.
fn font_hash(font: &UiBitmapFont) -> Result<String, String> {
    FONT_HASHES.with(|cell| {
        let mut memo = cell.borrow_mut();
        if let Some(i) = memo.iter().position(|(known, _)| known == font) {
            memo[..=i].rotate_right(1);
            return Ok(memo[0].1.clone());
        }
        #[cfg(test)]
        FONT_HASH_RUNS.set(FONT_HASH_RUNS.get() + 1);
        let hash = engine_core::canonical_hash(font)?;
        memo.truncate(FONT_HASH_MEMO - 1);
        memo.insert(0, (font.clone(), hash.clone()));
        Ok(hash)
    })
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
    let use_plain = text.spans.is_empty();
    let fallback = [UiTextSpan::default()];
    let spans = if use_plain {
        &fallback[..]
    } else {
        &text.spans
    };
    let est_len = if use_plain {
        plain.len()
    } else {
        spans.iter().map(|s| s.text.len()).sum()
    };
    let mut logical = String::with_capacity(est_len);
    let mut input = Vec::with_capacity(est_len);
    let mut missing = 0;
    let fallback_idx = font
        .glyphs
        .binary_search_by(|g| g.char.cmp(&font.fallback))
        .unwrap();
    let mut char_buf = [0u8; 4];
    for span in spans {
        let raw_text = if use_plain { plain } else { span.text.as_str() };
        let normalized: Cow<'_, str> = if raw_text.contains(['\r', '\t']) {
            let mut out = String::with_capacity(raw_text.len());
            let mut chars = raw_text.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '\r' => {
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                        out.push('\n');
                    }
                    '\t' => out.push_str("    "),
                    _ => out.push(c),
                }
            }
            Cow::Owned(out)
        } else {
            Cow::Borrowed(raw_text)
        };
        logical.push_str(&normalized);
        let span_color = span.color.unwrap_or(color);
        for c in normalized.chars() {
            if c == '\r' {
                continue;
            }
            if c == '\n' {
                input.push((c, None, span_color));
                continue;
            }
            let key = c.encode_utf8(&mut char_buf);
            let i = font
                .glyphs
                .binary_search_by(|g| g.char.as_str().cmp(key))
                .unwrap_or_else(|_| {
                    missing += 1;
                    fallback_idx
                });
            input.push((c, Some(i), span_color));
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
fn validate_live_bitmap_font(
    font: &UiBitmapFont,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    Some(
        validate_ui_bitmap_font(font)
            .err()
            .map(|error| {
                vec![engine_model::Diagnostic::new(
                    "invalid_component",
                    path,
                    error,
                )]
            })
            .unwrap_or_default(),
    )
}

fn validate_live_bitmap_font_assets(
    font: &UiBitmapFont,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_required_field_asset_ref("/texture", &font.texture, visits, references)
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiBitmapFont>(UI_BITMAP_FONT,json!({"description":"Integer-metric RGBA atlas font; glyphs sorted by Unicode scalar","fields":{"name":{"type":"string","max_length":64},"texture":{"type":"string","format":"sha256"},"size":{"type":"integer_array","length":2},"line_height":{"type":"integer","range":[1,256]},"baseline":{"type":"integer","range":[0,256]},"glyphs":{"type":"array","max_items":1024},"kerning":{"type":"array","max_items":4096},"fallback":{"type":"string"},"license":{"type":"string","max_length":65536}}}),validate_ui_bitmap_font)?;
    builder.register_component_asset_references(
        UI_BITMAP_FONT,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![AssetPathSegment::field("texture")],
        )],
    )?;
    builder
        .model_registry_mut()
        .replace_live_component_validator::<UiBitmapFont>(
            UI_BITMAP_FONT,
            validate_live_bitmap_font,
            Some(validate_live_bitmap_font_assets),
        )?;
    builder.enable_runtime_component_validation::<UiBitmapFont>(UI_BITMAP_FONT, |_| true)?;
    builder.enable_runtime_component_hash::<UiBitmapFont>(UI_BITMAP_FONT)?;
    builder
        .model_registry_mut()
        .cache_component_decode::<UiBitmapFont>(UI_BITMAP_FONT)?;
    Ok(())
}

#[cfg(test)]
mod wave50_tests {
    use super::*;

    fn sample_font() -> UiBitmapFont {
        UiBitmapFont {
            name: "test_bitmap".into(),
            texture: "a".repeat(64),
            size: [64, 64],
            line_height: 16,
            baseline: 12,
            glyphs: vec![
                UiBitmapGlyph {
                    char: " ".into(),
                    source: [0, 0, 0, 0],
                    offset: [0, 0],
                    advance: 4,
                },
                UiBitmapGlyph {
                    char: "?".into(),
                    source: [0, 0, 8, 12],
                    offset: [0, 0],
                    advance: 8,
                },
                UiBitmapGlyph {
                    char: "A".into(),
                    source: [8, 0, 8, 12],
                    offset: [0, 0],
                    advance: 8,
                },
                UiBitmapGlyph {
                    char: "V".into(),
                    source: [16, 0, 8, 12],
                    offset: [0, 0],
                    advance: 8,
                },
            ],
            kerning: vec![UiBitmapKerning {
                left: "A".into(),
                right: "V".into(),
                adjust: -2,
            }],
            fallback: "?".into(),
            license: "MIT".into(),
        }
    }

    #[test]
    fn wave50_bitmap_font_validation_hash_and_text_measure_fast_paths() {
        let font = sample_font();
        // Repeated validation exercises pooled kerning scratch without false duplicate errors.
        validate_ui_bitmap_font(&font).unwrap();
        validate_ui_bitmap_font(&font).unwrap();

        let mut dup = font.clone();
        dup.kerning.push(UiBitmapKerning {
            left: "A".into(),
            right: "V".into(),
            adjust: -1,
        });
        assert!(validate_ui_bitmap_font(&dup).is_err());
        // Valid font still passes right after a failed validation.
        validate_ui_bitmap_font(&font).unwrap();

        // Streaming font_hash matches serde_json::to_value canonical hash bit-for-bit.
        let streamed = font_hash(&font).unwrap();
        let via_value = engine_core::canonical_hash(&serde_json::to_value(&font).unwrap()).unwrap();
        assert_eq!(streamed, via_value);

        // Fast-path plain text (no \r or \t) + normalized path (\r\n, \t, missing glyph Z).
        let text = UiText {
            bitmap: Some(UiBitmapText {
                font: "e9520000-0000-4000-8000-000000000001".into(),
                scale: 1,
            }),
            line_height: 1.0,
            ..UiText::default()
        };
        let white = [1.0, 1.0, 1.0, 1.0];
        let plain = measure_bitmap_text(&text, "AV", white, 200.0, &font).unwrap();
        assert_eq!(plain.plain_text, "AV");
        assert_eq!(plain.size[0], 14.0); // 8 + 8 - 2 kerning
        assert_eq!(plain.missing_glyphs, 0);

        let normalized = measure_bitmap_text(&text, "A\tV\r\nZ", white, 200.0, &font).unwrap();
        assert_eq!(normalized.plain_text, "A    V\nZ");
        assert_eq!(normalized.line_count, 2);
        assert_eq!(normalized.missing_glyphs, 1);
    }

    #[test]
    fn font_hash_is_computed_once_per_distinct_content() {
        const FONTS: [&str; 2] = [
            "e9530000-0000-4000-8000-000000000001",
            "e9530000-0000-4000-8000-000000000002",
        ];
        let mut font = sample_font();
        let text = UiText {
            bitmap: Some(UiBitmapText {
                font: FONTS[0].into(),
                scale: 1,
            }),
            ..UiText::default()
        };
        let label_of = |font: &UiBitmapFont| {
            measure_bitmap_text(&text, "AV", [1.; 4], 200., font)
                .unwrap()
                .font
        };
        let fresh = |font: &UiBitmapFont| label(&engine_core::canonical_hash(font).unwrap());
        FONT_HASH_RUNS.set(0);
        for _ in 0..3 {
            assert_eq!(label_of(&font), fresh(&font));
        }
        assert_eq!(label_of(&font.clone()), fresh(&font));
        assert_eq!(FONT_HASH_RUNS.get(), 1);

        // Two font entities of equal content, through the prepared-font callers.
        let mut entities = serde_json::Map::new();
        for (i, id) in FONTS.iter().enumerate() {
            entities.insert(
                (*id).into(),
                json!({"label":"Font","parent":null,"components":{UI_BITMAP_FONT:font}}),
            );
            entities.insert(
                format!("e9530000-0000-4000-8000-00000000001{i}"),
                json!({"label":"Text","parent":null,"components":{
                    crate::UI:{"kind":"text","text":"AV"},
                    crate::UI_TEXT:{"bitmap":{"font":id},"wrap":"none"}
                }}),
            );
        }
        let mut builder = EngineBuilder::new();
        builder
            .register_component::<crate::UiElement>(
                crate::UI,
                json!({"type":"object"}),
                crate::validate_ui,
            )
            .unwrap();
        crate::ui_text::register(&mut builder).unwrap();
        register(&mut builder).unwrap();
        let engine = builder
            .build(
                serde_json::from_value(json!({"schema_version":1,"id":"e9530000-0000-4000-8000-000000000000","label":"Equal fonts","entities":entities}))
                    .unwrap(),
                1,
            )
            .unwrap();
        let request = crate::UiLayoutRequest {
            device: None,
            viewport: [640., 480.],
            scroll: Default::default(),
        };
        for _ in 0..2 {
            let report = crate::resolve_world_ui_layout(engine.world(), &request).unwrap();
            let labels = report
                .elements
                .values()
                .filter_map(|e| e.text.as_ref())
                .map(|t| t.font.clone())
                .collect::<Vec<_>>();
            assert_eq!(labels, [fresh(&font), fresh(&font)]);
        }
        assert_eq!(FONT_HASH_RUNS.get(), 1);

        let first = font.clone();
        font.glyphs[2].advance += 1;
        assert_eq!(label_of(&font), fresh(&font));
        assert_eq!(FONT_HASH_RUNS.get(), 2);
        font.license.push('!');
        assert_eq!(label_of(&font), fresh(&font));
        assert_eq!(FONT_HASH_RUNS.get(), 3);
        assert_eq!(label_of(&first), fresh(&first));
        assert_eq!(FONT_HASH_RUNS.get(), 3);

        for i in 0..20 {
            font.name = format!("font {i}");
            assert_eq!(label_of(&font), fresh(&font));
        }
        assert!(FONT_HASHES.with(|memo| memo.borrow().len()) <= FONT_HASH_MEMO);
    }
}
