//! Four immutable bundled-font faces. Only unscaled scalar-glyph metrics are
//! retained; text, layout, authoring state and user-supplied fonts never enter this cache.
use super::ui_font_bytes;
use std::sync::OnceLock;
use ttf_parser::{Face, GlyphId, Tag};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GlyphMetrics {
    pub missing: bool,
    pub advance: u16,
}

pub(super) struct FontMetrics {
    face: Face<'static>,
    replacement: GlyphId,
    ascii: [GlyphMetrics; 128],
    pub units_per_em: u16,
    pub line_units: i16,
}

impl FontMetrics {
    fn parse(italic: bool, bold: bool) -> Result<Self, String> {
        let mut face = Face::parse(ui_font_bytes(italic), 0).map_err(|e| e.to_string())?;
        face.set_variation(Tag::from_bytes(b"wght"), if bold { 700. } else { 400. });
        let replacement = face
            .glyph_index('\u{fffd}')
            .ok_or("Bundled font lacks replacement glyph")?;
        let ascii =
            std::array::from_fn(|index| Self::read_glyph(&face, replacement, index as u8 as char));
        Ok(Self {
            units_per_em: face.units_per_em(),
            line_units: face.ascender() - face.descender() + face.line_gap(),
            face,
            replacement,
            ascii,
        })
    }

    fn read_glyph(face: &Face<'_>, replacement: GlyphId, character: char) -> GlyphMetrics {
        let glyph = face.glyph_index(character);
        GlyphMetrics {
            missing: glyph.is_none(),
            advance: face
                .glyph_hor_advance(glyph.unwrap_or(replacement))
                .unwrap_or(0),
        }
    }

    pub fn glyph(&self, character: char) -> GlyphMetrics {
        if character.is_ascii() {
            self.ascii[character as usize]
        } else {
            Self::read_glyph(&self.face, self.replacement, character)
        }
    }
}

pub(super) fn bundled_metrics(italic: bool, bold: bool) -> Result<&'static FontMetrics, String> {
    // The key exhausts the built-in font choices: italic bytes and weight 400/700.
    // Once published, no variation coordinates or metrics can be mutated.
    static FONTS: [OnceLock<Result<FontMetrics, String>>; 4] = [const { OnceLock::new() }; 4];
    FONTS[usize::from(italic) * 2 + usize::from(bold)]
        .get_or_init(|| FontMetrics::parse(italic, bold))
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_metrics_match_direct_font_reads_for_every_style() {
        for italic in [false, true] {
            for bold in [false, true] {
                let cached = bundled_metrics(italic, bold).unwrap();
                let mut face = Face::parse(ui_font_bytes(italic), 0).unwrap();
                face.set_variation(Tag::from_bytes(b"wght"), if bold { 700. } else { 400. });
                assert_eq!(cached.units_per_em, face.units_per_em());
                assert_eq!(
                    cached.line_units,
                    face.ascender() - face.descender() + face.line_gap()
                );
                let replacement = face.glyph_index('\u{fffd}').unwrap();
                // Exhaust ASCII and common Unicode ranges, then sparse supplementary
                // planes and deliberately missing glyphs. The non-ASCII path stays direct.
                for character in (0..=4096)
                    .chain([0x4e2d, 0x65e5, 0xfffd, 0x1f600, 0x1d11e, 0x10ffff])
                    .filter_map(char::from_u32)
                {
                    let glyph = face.glyph_index(character);
                    let expected_advance = face
                        .glyph_hor_advance(glyph.unwrap_or(replacement))
                        .unwrap_or(0);
                    let actual = cached.glyph(character);
                    assert_eq!(
                        actual.missing,
                        glyph.is_none(),
                        "{italic}/{bold}/{character:?}"
                    );
                    assert_eq!(
                        actual.advance, expected_advance,
                        "{italic}/{bold}/{character:?}"
                    );
                    for size in [6., 13.375, 20., 256.] {
                        let scale = size / f32::from(face.units_per_em());
                        assert_eq!(
                            (f32::from(actual.advance) * scale + 0.375).to_bits(),
                            (f32::from(expected_advance) * scale + 0.375).to_bits()
                        );
                    }
                }
                assert!(std::ptr::eq(cached, bundled_metrics(italic, bold).unwrap()));
            }
        }
    }
}
