#[cfg(feature = "text-shaping")]
mod enabled {
    use super::super::*;
    use crate::{UiText, UiTextAlign, UiTextReport, UiTextSpan, UiTextWrap, validate_ui_text};
    use rustybuzz::{Direction, UnicodeBuffer};
    use std::fmt::Write;
    use std::ops::Range;
    use ttf_parser::OutlineBuilder;
    use unicode_bidi::{BidiInfo, Level, ParagraphInfo};
    use unicode_script::{Script, UnicodeScript};
    use unicode_segmentation::UnicodeSegmentation;
    struct Style {
        range: Range<usize>,
        size: f32,
        color: [f32; 4],
        underline: bool,
    }
    struct Placed {
        id: u16,
        cluster: usize,
        x: f32,
        y: f32,
        advance: f32,
        style: usize,
    }
    struct Outline {
        path: String,
        commands: usize,
        overflow: bool,
    }
    impl Outline {
        fn push(&mut self, text: std::fmt::Arguments<'_>) {
            self.commands += 1;
            if self.commands > 2048 || self.path.len() > 65536 {
                self.overflow = true;
                return;
            }
            self.path.write_fmt(text).unwrap();
        }
    }
    impl OutlineBuilder for Outline {
        fn move_to(&mut self, x: f32, y: f32) {
            self.push(format_args!("M{x} {y}"));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.push(format_args!("L{x} {y}"));
        }
        fn quad_to(&mut self, x: f32, y: f32, a: f32, b: f32) {
            self.push(format_args!("Q{x} {y} {a} {b}"));
        }
        fn curve_to(&mut self, x: f32, y: f32, a: f32, b: f32, c: f32, d: f32) {
            self.push(format_args!("C{x} {y} {a} {b} {c} {d}"));
        }
        fn close(&mut self) {
            self.push(format_args!("Z"));
        }
    }
    fn logical_script(text: &str) -> Script {
        text.chars()
            .map(|c| c.script())
            .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
            .unwrap_or(Script::Common)
    }
    fn shape_line(
        face: &rustybuzz::Face<'_>,
        text: &str,
        bidi: &BidiInfo<'_>,
        para: &ParagraphInfo,
        range: Range<usize>,
        styles: &[Style],
    ) -> Result<Vec<Placed>, String> {
        let mut out = Vec::new();
        if range.is_empty() {
            return Ok(out);
        }
        let (levels, runs) = bidi.visual_runs(para, range);
        for run in runs {
            let rtl = levels[run.start].is_rtl();
            let mut pieces = Vec::new();
            for (i, style) in styles.iter().enumerate() {
                let start = style.range.start.max(run.start);
                let end = style.range.end.min(run.end);
                if start >= end {
                    continue;
                }
                let mut piece_start = start;
                let mut script = logical_script(&text[start..end]);
                for (offset, c) in text[start..end].char_indices() {
                    let next = c.script();
                    if !matches!(next, Script::Common | Script::Inherited | Script::Unknown)
                        && next != script
                    {
                        if start + offset > piece_start {
                            pieces.push((i, piece_start..start + offset, script));
                        }
                        piece_start = start + offset;
                        script = next;
                    }
                }
                pieces.push((i, piece_start..end, script));
            }
            if rtl {
                pieces.reverse();
            }
            for (style, part, script) in pieces {
                let mut buffer = UnicodeBuffer::new();
                buffer.push_str(&text[part.clone()]);
                buffer.set_direction(if rtl {
                    Direction::RightToLeft
                } else {
                    Direction::LeftToRight
                });
                if let Ok(script) = script.short_name().parse::<rustybuzz::Script>() {
                    buffer.set_script(script);
                }
                buffer.guess_segment_properties();
                let shaped = rustybuzz::shape(face, &[], buffer);
                if out.len() + shaped.len() > 8192 {
                    return Err("Shaped text exceeds8192 glyphs".into());
                }
                let scale = styles[style].size / face.units_per_em() as f32;
                for (info, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                    out.push(Placed {
                        id: info.glyph_id as u16,
                        cluster: part.start + info.cluster as usize,
                        x: p.x_offset as f32 * scale,
                        y: p.y_offset as f32 * scale,
                        advance: p.x_advance as f32 * scale,
                        style,
                    });
                }
            }
        }
        Ok(out)
    }
    fn validate_shaping_inputs<'a>(
        text: &'a UiText,
        plain: &str,
        font_size: f32,
        color: [f32; 4],
        width: f32,
    ) -> Result<&'a UiShaping, String> {
        validate_ui_text(text)?;
        let shaping = text.shaping.as_ref().ok_or("Shaping options absent")?;
        if plain.len() > 8192
            || !font_size.is_finite()
            || !(6. ..=256.).contains(&font_size)
            || !width.is_finite()
            || !(0. ..=32768.).contains(&width)
            || color
                .iter()
                .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
        {
            return Err("Invalid shaped measurement input".into());
        }
        Ok(shaping)
    }
    /// Exact shaping and outline observation; does not mutate a font or runtime.
    /// Wrapping retains shaped clusters; explicit rich span boundaries break shaping.
    pub fn measure_shaped_text(
        text: &UiText,
        plain: &str,
        font_size: f32,
        color: [f32; 4],
        width: f32,
        font_bytes: &[u8],
        font_hash: &str,
    ) -> Result<UiTextReport, String> {
        let shaping = validate_shaping_inputs(text, plain, font_size, color, width)?;
        use sha2::{Digest, Sha256};
        if font_bytes.len() > 2 * 1024 * 1024
            || format!("{:x}", Sha256::digest(font_bytes)) != font_hash
        {
            return Err("Shaping font bytes/hash mismatch".into());
        }
        let face = rustybuzz::Face::from_slice(font_bytes, 0).ok_or("Invalid shaping font")?;
        measure_shaped_with_face_validated(
            ShapedMeasureInput {
                text,
                shaping,
                plain,
                font_size,
                color,
                width,
            },
            &face,
            font_hash,
        )
    }
    /// Internal fast path for callers that already verified `font_bytes` against
    /// `font_hash` via `decode_font` and parsed a `rustybuzz::Face`.
    pub(crate) fn measure_shaped_with_face(
        text: &UiText,
        plain: &str,
        font_size: f32,
        color: [f32; 4],
        width: f32,
        face: &rustybuzz::Face<'_>,
        font_hash: &str,
    ) -> Result<UiTextReport, String> {
        let shaping = validate_shaping_inputs(text, plain, font_size, color, width)?;
        measure_shaped_with_face_validated(
            ShapedMeasureInput {
                text,
                shaping,
                plain,
                font_size,
                color,
                width,
            },
            face,
            font_hash,
        )
    }
    #[derive(Clone, Copy)]
    struct ShapedMeasureInput<'a> {
        text: &'a UiText,
        shaping: &'a UiShaping,
        plain: &'a str,
        font_size: f32,
        color: [f32; 4],
        width: f32,
    }
    fn measure_shaped_with_face_validated(
        input: ShapedMeasureInput<'_>,
        face: &rustybuzz::Face<'_>,
        font_hash: &str,
    ) -> Result<UiTextReport, String> {
        let ShapedMeasureInput {
            text,
            shaping,
            plain,
            font_size,
            color,
            width,
        } = input;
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
        let mut styles = Vec::new();
        for span in spans {
            let start = logical.len();
            logical.push_str(
                &span
                    .text
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace('\t', "    "),
            );
            styles.push(Style {
                range: start..logical.len(),
                size: span.font_size.unwrap_or(font_size),
                color: span.color.unwrap_or(color),
                underline: span.underline,
            });
        }
        if logical.len() > 8192 || logical.chars().any(|c| c.is_control() && c != '\n') {
            return Err("Shaped text exceeds byte bound or contains unsupported controls".into());
        }
        let bidi = BidiInfo::new(
            &logical,
            match shaping.direction {
                UiTextDirection::Auto => None,
                UiTextDirection::Ltr => Some(Level::ltr()),
                UiTextDirection::Rtl => Some(Level::rtl()),
            },
        );
        let mut lines = Vec::new();
        let mut unwrapped: f32 = 0.;
        let mut truncated = false;
        for para in &bidi.paragraphs {
            let start = para.range.start;
            let end = if logical[para.range.clone()].ends_with('\n') {
                para.range.end - 1
            } else {
                para.range.end
            };
            let initial = shape_line(face, &logical, &bidi, para, start..end, &styles)?;
            unwrapped = unwrapped.max(initial.iter().map(|g| g.advance).sum());
            if text.wrap == UiTextWrap::None {
                if lines.len() == text.max_lines {
                    truncated = true;
                    break;
                }
                lines.push((initial, para.level.is_rtl()));
                continue;
            }
            // HarfBuzz clusters protect ligatures and combining sequences; Unicode
            // grapheme boundaries additionally protect zero-glyph controls/marks.
            let graphemes: std::collections::BTreeSet<_> = logical[start..end]
                .grapheme_indices(true)
                .map(|(i, _)| start + i)
                .chain([end])
                .collect();
            let boundaries: std::collections::BTreeSet<_> = initial
                .iter()
                .map(|g| g.cluster)
                .filter(|i| graphemes.contains(i))
                .chain([start, end])
                .collect();
            let boundaries: Vec<_> = boundaries.into_iter().collect();
            // Accumulate glyph advances into boundary buckets in a single forward pass
            // so each bucket sums glyphs in the exact original left-to-right order.
            let mut bucket_advances = vec![0.0_f32; boundaries.len().saturating_sub(1)];
            if !bucket_advances.is_empty() {
                let mut cur = 0usize;
                for g in &initial {
                    if !(boundaries[cur] <= g.cluster && g.cluster < boundaries[cur + 1]) {
                        if cur + 1 < bucket_advances.len()
                            && boundaries[cur + 1] <= g.cluster
                            && g.cluster < boundaries[cur + 2]
                        {
                            cur += 1;
                        } else {
                            let idx = boundaries.partition_point(|&b| b <= g.cluster);
                            if idx == 0 || idx >= boundaries.len() {
                                continue;
                            }
                            cur = idx - 1;
                        }
                    }
                    bucket_advances[cur] += g.advance;
                }
            }
            let mut initial = Some(initial);
            let mut at = start;
            let mut at_idx = 0usize;
            loop {
                if lines.len() == text.max_lines {
                    truncated = true;
                    break;
                }
                let mut finish = end;
                while at_idx < boundaries.len() && boundaries[at_idx] < at {
                    at_idx += 1;
                }
                let mut used = 0.;
                let mut word = None;
                for (bi, &advance) in bucket_advances.iter().enumerate().skip(at_idx) {
                    let b0 = boundaries[bi];
                    let b1 = boundaries[bi + 1];
                    if b0 > at && used + advance > width {
                        finish = if text.wrap == UiTextWrap::Word {
                            word.unwrap_or(b0)
                        } else {
                            b0
                        };
                        break;
                    }
                    used += advance;
                    if logical[b0..b1].chars().all(char::is_whitespace) {
                        word = Some(b1);
                    }
                }
                let mut glyphs = if at == start && finish == end {
                    initial.take().unwrap()
                } else {
                    shape_line(face, &logical, &bidi, para, at..finish, &styles)?
                };
                // Context changes at a line edge can change advances. Shrink only at
                // safe original cluster boundaries, then shape the final line again.
                while glyphs.iter().map(|g| g.advance).sum::<f32>() > width {
                    let Some(previous) = boundaries
                        .iter()
                        .rev()
                        .copied()
                        .find(|b| *b < finish && *b > at)
                    else {
                        break;
                    };
                    finish = previous;
                    glyphs = shape_line(face, &logical, &bidi, para, at..finish, &styles)?;
                }
                lines.push((glyphs, para.level.is_rtl()));
                if finish == end {
                    break;
                }
                at = finish;
            }
            if truncated {
                break;
            }
        }
        if logical.is_empty() || logical.ends_with('\n') {
            if lines.len() < text.max_lines {
                lines.push((Vec::new(), shaping.direction == UiTextDirection::Rtl));
            } else {
                truncated = true;
            }
        }
        let mut shaped = UiShapedReport {
            paths: BTreeMap::new(),
            glyphs: Vec::new(),
            decorations: Vec::new(),
        };
        let mut height = 0.;
        let mut max_width: f32 = 0.;
        let mut missing = 0;
        let mut path_bytes = 0;
        for (glyphs, rtl) in &lines {
            let size = glyphs
                .iter()
                .map(|g| styles[g.style].size)
                .fold(font_size, f32::max);
            let scale = size / face.units_per_em() as f32;
            let ascent = face.ascender() as f32 * scale;
            let natural =
                (face.ascender() as f32 - face.descender() as f32 + face.line_gap() as f32) * scale;
            let line_height = (size * text.line_height).max(natural);
            let baseline = height + ascent + (line_height - natural) * 0.5;
            let line_width: f32 = glyphs.iter().map(|g| g.advance).sum();
            let align = match (text.align, rtl) {
                (UiTextAlign::Start, true) | (UiTextAlign::End, false) => 1.,
                (UiTextAlign::Center, _) => 0.5,
                _ => 0.,
            };
            let mut x = (width - line_width).max(0.) * align;
            for g in glyphs {
                if g.id == 0 {
                    missing += 1;
                }
                if let std::collections::btree_map::Entry::Vacant(entry) = shaped.paths.entry(g.id)
                {
                    let mut outline = Outline {
                        path: String::new(),
                        commands: 0,
                        overflow: false,
                    };
                    face.outline_glyph(ttf_parser::GlyphId(g.id), &mut outline);
                    path_bytes += outline.path.len();
                    if outline.overflow || path_bytes > 4 * 1024 * 1024 {
                        return Err("Font outline exceeds command/path budget".into());
                    }
                    entry.insert(outline.path);
                }
                let style = &styles[g.style];
                if shaped.glyphs.len() == 8192 {
                    return Err("Shaped report exceeds8192 glyphs".into());
                }
                shaped.glyphs.push(UiGlyph {
                    glyph: g.id,
                    cluster: g.cluster,
                    position: [x + g.x, baseline - g.y],
                    scale: style.size / face.units_per_em() as f32,
                    color: style.color,
                });
                if style.underline {
                    shaped.decorations.push(UiTextDecoration {
                        rect: [x, baseline + style.size * 0.1, g.advance, style.size / 16.],
                        color: style.color,
                    });
                }
                x += g.advance;
            }
            height += line_height;
            max_width = max_width.max(line_width);
        }
        Ok(UiTextReport {
            bitmap: None,
            font: format!("EngineOutline-{font_hash}"),
            plain_text: logical,
            size: [max_width, height],
            unwrapped_width: unwrapped,
            line_count: lines.len(),
            truncated,
            missing_glyphs: missing,
            letter_spacing: 0.,
            fragments: Vec::new(),
            shaped: Some(shaped),
        })
    }
}

#[cfg(feature = "text-shaping")]
pub use enabled::measure_shaped_text;
#[cfg(feature = "text-shaping")]
pub(crate) use enabled::measure_shaped_with_face;

#[cfg(not(feature = "text-shaping"))]
pub fn measure_shaped_text(
    _text: &crate::UiText,
    _plain: &str,
    _font_size: f32,
    _color: [f32; 4],
    _width: f32,
    _font_bytes: &[u8],
    _font_hash: &str,
) -> Result<crate::UiTextReport, String> {
    Err(super::TEXT_SHAPING_DISABLED_ERROR.into())
}
