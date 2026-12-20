//! Deterministic font metrics and rich text. Rust resolves line breaks and run
//! positions; the browser paints that result using the identical bundled fonts.
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
mod font_metrics;
#[cfg(test)]
mod metrics_tests;
mod normalize;
use font_metrics::bundled_metrics;

pub const UI_TEXT: &str = "engine.ui_text@1";
pub const MAX_TEXT_SPANS: usize = 128;
pub const MAX_TEXT_LINES: usize = 256;
pub const FONT_LICENSE: &str = include_str!("../../engine_features/assets/fonts/OFL.txt");
const REGULAR: &[u8] = include_bytes!("../../engine_features/assets/fonts/Roboto.ttf");
const ITALIC: &[u8] = include_bytes!("../../engine_features/assets/fonts/Roboto-Italic.ttf");

/// Hash-bound family prevents a restored page or another runtime from silently
/// substituting different bytes under an existing FontFace name.
pub fn ui_font_family() -> &'static str {
    use sha2::{Digest, Sha256};
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let mut digest = Sha256::new();
        digest.update(REGULAR);
        digest.update(ITALIC);
        format!("EngineRoboto-{:x}", digest.finalize())
    })
}

/// Bytes used by both native measurement and the host FontFace. Hosts must not
/// substitute a system font for measured content. No network font dependency.
pub fn ui_font_bytes(italic: bool) -> &'static [u8] {
    if italic { ITALIC } else { REGULAR }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTextWrap {
    None,
    #[default]
    Word,
    Character,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTextAlign {
    #[default]
    Start,
    Center,
    End,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiTextSpan {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<crate::UiBinding>,
    pub color: Option<[f32; 4]>,
    pub font_size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiText {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitmap: Option<crate::UiBitmapText>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shaping: Option<crate::UiShaping>,
    /// Empty spans measure the live UiState text (or authored UiElement text).
    /// Explicit spans replace it (and may carry per-span `binding`s, though
    /// they cannot be combined with a top-level `UiElement.binding`).
    pub spans: Vec<UiTextSpan>,
    pub wrap: UiTextWrap,
    pub align: UiTextAlign,
    /// Align the measured block inside the padded content rectangle.
    pub vertical_align: UiTextAlign,
    pub line_height: f32,
    pub letter_spacing: f32,
    pub max_lines: usize,
}
impl Default for UiText {
    fn default() -> Self {
        Self {
            bitmap: None,
            shaping: None,
            spans: Vec::new(),
            wrap: UiTextWrap::Word,
            align: UiTextAlign::Start,
            vertical_align: UiTextAlign::Start,
            line_height: 1.2,
            letter_spacing: 0.,
            max_lines: MAX_TEXT_LINES,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiTextFragment {
    pub text: String,
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub color: [f32; 4],
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiTextReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitmap: Option<crate::UiBitmapTextReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shaped: Option<crate::UiShapedReport>,
    pub font: String,
    pub plain_text: String,
    pub size: [f32; 2],
    pub unwrapped_width: f32,
    pub line_count: usize,
    pub truncated: bool,
    pub missing_glyphs: usize,
    pub letter_spacing: f32,
    pub fragments: Vec<UiTextFragment>,
}

pub fn validate_ui_text(text: &UiText) -> Result<(), String> {
    if let Some(bitmap) = &text.bitmap
        && (uuid::Uuid::parse_str(&bitmap.font).is_err()
            || !(1..=8).contains(&bitmap.scale)
            || text.shaping.is_some()
            || text.letter_spacing.fract() != 0.
            || text
                .spans
                .iter()
                .any(|s| s.font_size.is_some() || s.bold || s.italic || s.underline))
    {
        return Err("Bitmap text requires font UUID, scale 1..8, integer spacing and color-only spans; excludes shaping".into());
    }

    if text
        .shaping
        .as_ref()
        .is_some_and(|s| uuid::Uuid::parse_str(&s.font).is_err())
    {
        return Err("Shaping requires an explicit font entity UUID".into());
    }
    if text.shaping.is_some()
        && (text.letter_spacing != 0. || text.spans.iter().any(|s| s.bold || s.italic))
    {
        return Err(
            "Shaped text uses explicit font face, no synthetic bold/italic or extra letter spacing"
                .into(),
        );
    }
    if text.spans.len() > MAX_TEXT_SPANS
        || text.spans.iter().map(|span| span.text.len()).sum::<usize>() > 8192
        || !text.line_height.is_finite()
        || !(1.0..=4.0).contains(&text.line_height)
        || !text.letter_spacing.is_finite()
        || !(0.0..=64.).contains(&text.letter_spacing)
        || !(1..=MAX_TEXT_LINES).contains(&text.max_lines)
    {
        return Err("UI text exceeds span, byte, spacing or line bounds".into());
    }
    for span in &text.spans {
        if let Some(binding) = &span.binding {
            crate::ui::validate_ui_binding(binding)?;
        }
        if span
            .font_size
            .is_some_and(|v| !v.is_finite() || !(6.0..=256.0).contains(&v))
            || span.color.is_some_and(|color| {
                color
                    .iter()
                    .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
            })
            || span
                .text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err("Invalid rich text span size, color or control character".into());
        }
    }
    Ok(())
}

struct Glyph {
    character: char,
    span: usize,
    advance: f32,
    line_height: f32,
}
struct RunStyle {
    size: f32,
    color: [f32; 4],
    bold: bool,
    italic: bool,
    underline: bool,
}

/// Measures unshaped Unicode scalar glyphs, with kerning/ligatures disabled in
/// both paths. Unsupported code points render U+FFFD and are counted explicitly.
/// Complex-script shaping/bidi are not inferred from a browser's font fallback.
pub fn measure_ui_text(
    text: &UiText,
    plain: &str,
    font_size: f32,
    color: [f32; 4],
    width: f32,
) -> Result<UiTextReport, String> {
    measure::<true>(text, plain, font_size, color, width)
        .map(|(_, report)| report.expect("Full measurement emits a report"))
}

/// Internal dimensions only. This shares all validation, line breaking and
/// floating-point operations with full measurement, but retains no paint data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiTextMetrics {
    pub size: [f32; 2],
    pub unwrapped_width: f32,
}

pub(crate) fn measure_ui_text_metrics(
    text: &UiText,
    plain: &str,
    font_size: f32,
    color: [f32; 4],
    width: f32,
) -> Result<UiTextMetrics, String> {
    measure::<false>(text, plain, font_size, color, width).map(|(metrics, _)| metrics)
}

thread_local! {
    static GLYPH_SCRATCH: std::cell::RefCell<Vec<Glyph>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn measure<const REPORT: bool>(
    text: &UiText,
    plain: &str,
    font_size: f32,
    color: [f32; 4],
    width: f32,
) -> Result<(UiTextMetrics, Option<UiTextReport>), String> {
    validate_ui_text(text)?;
    if text.shaping.is_some() {
        return Err("Shaped measurement requires its explicit font bytes; use measure_shaped_text or scene/world layout".into());
    }
    if plain.len() > 8192
        || !font_size.is_finite()
        || !(6.0..=256.0).contains(&font_size)
        || color
            .iter()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        || !width.is_finite()
        || !(0.0..=32768.).contains(&width)
    {
        return Err("Invalid text measurement input".into());
    }
    let fallback = [UiTextSpan::default()];
    let use_plain = text.spans.is_empty();
    let spans = if use_plain {
        &fallback[..]
    } else {
        &text.spans
    };
    let mut glyphs = GLYPH_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut buf| {
                buf.clear();
                std::mem::take(&mut *buf)
            })
            .unwrap_or_default()
    });
    let result = (|| -> Result<(UiTextMetrics, Option<UiTextReport>), String> {
        let mut styles = if REPORT {
            Vec::with_capacity(spans.len())
        } else {
            Vec::new()
        };
        let mut first_line_height: Option<f32> = None;
        let mut missing = 0;
        let mut plain_text = if REPORT {
            let cap = if use_plain {
                plain.len()
            } else {
                spans.iter().map(|s| s.text.len()).sum()
            };
            String::with_capacity(cap)
        } else {
            String::new()
        };
        let mut expanded_bytes = 0;
        let mut unwrapped_width: f32 = 0.;
        let mut current_unwrapped: f32 = 0.;
        for (index, span) in spans.iter().enumerate() {
            let metrics = bundled_metrics(span.italic, span.bold)?;
            let size = span.font_size.unwrap_or(font_size);
            let scale = size / f32::from(metrics.units_per_em);
            // A shared line height accommodates real ascent/descent metrics as well
            // as the authored leading. Each run retains its own glyph metrics.
            let natural = f32::from(metrics.line_units) * scale;
            let line_height = (size * text.line_height).max(natural);
            if first_line_height.is_none() {
                first_line_height = Some(line_height);
            }
            // The fallback supplies style defaults; its text stays borrowed from the caller.
            let content = if use_plain { plain } else { &span.text };
            let normalized = normalize::normalize(content);
            expanded_bytes += normalized.len();
            if REPORT {
                plain_text.push_str(&normalized);
            }
            glyphs.reserve(normalized.len());
            for character in normalized.chars() {
                if character.is_control() && character != '\n' {
                    return Err("UI text contains unsupported control characters".into());
                }
                let (character, advance) = if character == '\n' {
                    unwrapped_width = unwrapped_width.max(current_unwrapped);
                    current_unwrapped = 0.;
                    (character, 0.)
                } else {
                    let glyph = metrics.glyph(character);
                    if glyph.missing {
                        missing += 1;
                    }
                    let adv = f32::from(glyph.advance) * scale + text.letter_spacing;
                    current_unwrapped += adv;
                    (if glyph.missing { '\u{fffd}' } else { character }, adv)
                };
                glyphs.push(Glyph {
                    character,
                    span: index,
                    advance,
                    line_height,
                });
            }
            if REPORT {
                styles.push(RunStyle {
                    size,
                    color: span.color.unwrap_or(color),
                    bold: span.bold,
                    italic: span.italic,
                    underline: span.underline,
                });
            }
        }
        if expanded_bytes > 8192 {
            return Err("Expanded UI text exceeds 8192 bytes".into());
        }
        unwrapped_width = unwrapped_width.max(current_unwrapped);
        let fallback_line_height = first_line_height.unwrap_or(font_size * text.line_height);
        let mut fragments = Vec::new();
        let mut height = 0.;
        let mut max_width: f32 = 0.;
        let mut line_count = 0usize;
        let mut last_line_was_trailing_empty = false;
        let mut start = 0;
        let mut process_line = |line_start: usize, line_end: usize| {
            let line = &glyphs[line_start..line_end];
            let mut line_width = 0.0_f32;
            let empty_height = glyphs
                .get(line_start)
                .or_else(|| glyphs.last())
                .map_or(fallback_line_height, |glyph| glyph.line_height);
            let mut line_height = empty_height;
            for g in line {
                line_width += g.advance;
                line_height = line_height.max(g.line_height);
            }
            if REPORT {
                let mut x = match text.align {
                    UiTextAlign::Start => 0.,
                    UiTextAlign::Center => (width - line_width).max(0.) / 2.,
                    UiTextAlign::End => (width - line_width).max(0.),
                };
                let mut cursor = line_start;
                let single_span = spans.len() == 1;
                while cursor < line_end {
                    let span = glyphs[cursor].span;
                    let next = if single_span {
                        line_end
                    } else {
                        (cursor..line_end)
                            .find(|i| glyphs[*i].span != span)
                            .unwrap_or(line_end)
                    };
                    let run = &glyphs[cursor..next];
                    let run_width = if single_span {
                        line_width
                    } else {
                        run.iter().map(|g| g.advance).sum()
                    };
                    let style = &styles[span];
                    let mut frag_text = String::with_capacity(run.len());
                    for g in run {
                        frag_text.push(g.character);
                    }
                    fragments.push(UiTextFragment {
                        text: frag_text,
                        position: [x, height],
                        size: [run_width, line_height],
                        color: style.color,
                        font_size: style.size,
                        bold: style.bold,
                        italic: style.italic,
                        underline: style.underline,
                    });
                    x += run_width;
                    cursor = next;
                }
            }
            max_width = max_width.max(line_width);
            height += line_height;
        };
        while start < glyphs.len() && line_count < text.max_lines {
            let mut end = start;
            let mut used = 0.;
            let mut break_at = None;
            while end < glyphs.len() && glyphs[end].character != '\n' {
                let glyph = &glyphs[end];
                if text.wrap != UiTextWrap::None && end > start && used + glyph.advance > width {
                    if text.wrap == UiTextWrap::Word
                        && let Some(at) = break_at
                    {
                        end = at;
                    }
                    break;
                }
                used += glyph.advance;
                end += 1;
                if glyph.character.is_whitespace() {
                    break_at = Some(end);
                }
            }
            process_line(start, end);
            line_count += 1;
            start = if end < glyphs.len() && glyphs[end].character == '\n' {
                end + 1
            } else {
                end
            };
        }
        let trailing_newline = glyphs.last().is_some_and(|g| g.character == '\n');
        if (glyphs.is_empty() || trailing_newline) && line_count < text.max_lines {
            process_line(glyphs.len(), glyphs.len());
            line_count += 1;
            last_line_was_trailing_empty = true;
        }
        let truncated = start < glyphs.len() || (trailing_newline && !last_line_was_trailing_empty);
        let metrics = UiTextMetrics {
            size: [max_width, height],
            unwrapped_width,
        };
        let report = REPORT.then(|| UiTextReport {
            bitmap: None,
            shaped: None,
            font: ui_font_family().into(),
            plain_text,
            size: metrics.size,
            unwrapped_width,
            line_count,
            truncated,
            missing_glyphs: missing,
            letter_spacing: text.letter_spacing,
            fragments,
        });
        Ok((metrics, report))
    })();
    if glyphs.capacity() <= 4096 {
        glyphs.clear();
        GLYPH_SCRATCH.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = glyphs;
            }
        });
    }
    result
}

fn text_wire_eligible(text: &UiText) -> bool {
    const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;
    <UiText as crate::ui_source::UiComponent>::numbers_are_finite(text)
        && (text.max_lines as u64) <= SAFE_WIRE_U64
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiText>(UI_TEXT,json!({
        "requires":[crate::UI],"entity_references":["/shaping/font","/bitmap/font"],
        "description":"Measured rich text with the embedded OFL Roboto font. Empty spans use live bound text. Rust owns line breaks and positions; browser paints identical font bytes without kerning/ligatures. Optional shaping references an explicit hash-bound embedded UiFont entity; Rust emits glyph outlines with bidi/ligatures. No system-font fallback.",
        "fields":{"bitmap":"optional {font:font entity UUID,scale:integer 1..8}; color-only spans; excludes shaping","shaping":"optional {font:font entity UUID,direction:auto|ltr|rtl}; explicit face, no synthetic bold/italic/letter spacing; up to16 shaped labels/32KiB logical text per UI tree","spans":"0..128 {text,binding?:{resource,pointer,format},color?:float4,font_size?:6..256,bold?:bool,italic?:bool,underline?:bool}; <=8192 UTF-8 bytes; per-span binding resolves live resource values while keeping authored text as offline fallback; explicit spans cannot coexist with top-level UiElement.binding","wrap":"none | word | character; default word","align":"start | center | end","vertical_align":"start | center | end; default start; inside layout padding","line_height":"1..4; default 1.2","letter_spacing":"0..64 CSS pixels","max_lines":"1..256"}
    }),validate_ui_text)?;
    builder.enable_runtime_component_validation::<UiText>(UI_TEXT, text_wire_eligible)?;
    builder.enable_runtime_component_hash::<UiText>(UI_TEXT)?;
    Ok(())
}
