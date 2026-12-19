//! Tone mapping choice and LUT grading (`render_pipeline.post.tone_mapping` and
//! `post.lut`, see `docs/pixel-presentation.md`, "Tone, palette exactness and LUTs").
//! Every number is bounded here, so the renderer only reads validated values. The
//! textures a LUT names are ordinary admitted `texture` assets: the renderer checks
//! their dimensions (`size² × size` pixels) when it admits them.
use serde::{Deserialize, Serialize};

/// The two supported cube edge lengths: a 16³ or a 32³ cube stored as an `N² × N` strip.
pub const LUT_SIZES: [u32; 2] = [16, 32];
/// `blend` is quantized to this many steps for `dither` (a 4×4 Bayer pattern has 16 cells).
pub const LUT_DITHER_STEPS: u32 = 16;

/// How scene radiance becomes display colour (`post.tone_mapping`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToneMapping {
    /// The filmic curve every document used before this field existed.
    #[default]
    Aces,
    /// `clamp(color · exposure · tint)`, with saturation and contrast in their usual
    /// order: no curve, so an unlit sRGB colour reaches the display unchanged.
    None,
    /// Cinema-grade AgX (inset -> log2 -> 6th-order contrast sigmoid -> outset),
    /// smoothly desaturating bright HDR highlights without hue skew.
    Agx,
    /// Simple monotonic Reinhard compression `c / (1 + c)`.
    Reinhard,
}
impl ToneMapping {
    pub fn is_aces(&self) -> bool {
        *self == Self::Aces
    }
}

/// How a LUT reads its cube (`post.lut.filter`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LutFilter {
    /// The grid point nearest to each channel: `round(v · (N − 1))`.
    #[default]
    Nearest,
    /// Trilinear interpolation between the eight surrounding grid points.
    Linear,
}

/// How two LUTs combine (`post.lut.blend_mode`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LutBlendMode {
    /// Each internal pixel takes LUT A or LUT B by a 4×4 Bayer threshold, so a palette
    /// that both LUTs map into is preserved.
    #[default]
    Dither,
    /// Interpolates the two results; not palette-exact.
    Mix,
}

/// Built-in procedural 16³ sRGB color-grading LUT presets (`post.lut_preset`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LutPreset {
    #[default]
    None,
    /// Warm golden highlights with subtle teal-tinted shadows and gentle filmic contrast.
    CinematicWarm,
    /// Desaturated cool shadows, crisp slate midtones, and punchy deep blacks.
    CoolNoir,
    /// Rich arcade saturation boost with clean luminance-preserving contrast.
    VibrantArcade,
    /// Sun-drenched amber highlights and warm rose-gold midtones.
    GoldenHour,
    /// Clean airy daylight lift with subtle sky-cool shadows and crisp whites.
    CrispDaylight,
}

impl LutPreset {
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::CinematicWarm => "cinematic_warm",
            Self::CoolNoir => "cool_noir",
            Self::VibrantArcade => "vibrant_arcade",
            Self::GoldenHour => "golden_hour",
            Self::CrispDaylight => "crisp_daylight",
        }
    }
}

/// A colour grade: an N²×N strip applied to the display image (`post.lut`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LutSettings {
    /// Lowercase sha256 of the strip's PNG (a `texture` asset).
    pub texture: String,
    /// Cube edge length: 16 or 32.
    pub size: u32,
    #[serde(default)]
    pub filter: LutFilter,
    /// A second strip to crossfade to; it is a declared reference even while `blend` is 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_to: Option<String>,
    /// 0 is `texture`, 1 is `blend_to`.
    #[serde(default)]
    pub blend: f32,
    #[serde(default)]
    pub blend_mode: LutBlendMode,
}

fn asset_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl LutSettings {
    /// The strip's pixel dimensions `[size², size]` for a cube of edge `size`.
    pub fn strip_dimensions(size: u32) -> [u32; 2] {
        [size * size, size]
    }

    /// Every texture the grade can read, `texture` first.
    pub fn texture_ids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.texture.as_str()).chain(self.blend_to.as_deref())
    }

    pub fn validate(&self) -> Result<(), String> {
        if !LUT_SIZES.contains(&self.size) {
            return Err(format!(
                "post.lut.size requires 16 or 32, got {}",
                self.size
            ));
        }
        for id in self.texture_ids() {
            if !asset_id(id) {
                return Err(
                    "post.lut.texture and blend_to require lowercase SHA256 texture asset IDs"
                        .into(),
                );
            }
        }
        if !self.blend.is_finite() || !(0. ..=1.).contains(&self.blend) {
            return Err("post.lut.blend requires a finite number within 0..1".into());
        }
        if self.blend > 0. && self.blend_to.is_none() {
            return Err("post.lut.blend above 0 requires blend_to".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn lut(edit: impl FnOnce(&mut serde_json::Value)) -> Result<LutSettings, String> {
        let mut value = json!({"texture": A, "size": 16});
        edit(&mut value);
        let lut: LutSettings = serde_json::from_value(value).map_err(|e| e.to_string())?;
        lut.validate()?;
        Ok(lut)
    }

    #[test]
    fn defaults_are_nearest_dither_and_no_blend() {
        let lut = lut(|_| {}).unwrap();
        assert_eq!(lut.filter, LutFilter::Nearest);
        assert_eq!(lut.blend_mode, LutBlendMode::Dither);
        assert_eq!((lut.blend, lut.blend_to), (0., None));
        assert_eq!(LutSettings::strip_dimensions(32), [1024, 32]);
        assert_eq!(ToneMapping::default(), ToneMapping::Aces);
        for (raw, expected) in [
            ("aces", ToneMapping::Aces),
            ("none", ToneMapping::None),
            ("agx", ToneMapping::Agx),
            ("reinhard", ToneMapping::Reinhard),
        ] {
            let parsed: ToneMapping = serde_json::from_value(json!(raw)).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(serde_json::to_value(parsed).unwrap(), json!(raw));
        }
        assert!(serde_json::from_value::<ToneMapping>(json!("filmic")).is_err());
    }

    #[test]
    fn bounds_reject_what_the_renderer_could_not_read() {
        for size in [0, 8, 15, 17, 24, 64] {
            assert!(lut(|v| v["size"] = json!(size)).is_err(), "size {size}");
        }
        assert!(lut(|v| v["size"] = json!(32)).is_ok());
        assert!(
            lut(|v| {
                v.as_object_mut().unwrap().remove("texture");
            })
            .is_err()
        );
        assert!(lut(|v| v["texture"] = json!("ABC")).is_err());
        assert!(lut(|v| v["blend_to"] = json!("not-a-hash")).is_err());
        for blend in [-0.01, 1.01, 2.0] {
            assert!(
                lut(|v| {
                    v["blend_to"] = json!(B);
                    v["blend"] = json!(blend);
                })
                .is_err(),
                "blend {blend}"
            );
        }
        // A blend needs something to blend to; a dormant `blend_to` at 0 is fine.
        assert!(lut(|v| v["blend"] = json!(0.5)).is_err());
        assert!(lut(|v| v["blend_to"] = json!(B)).is_ok());
        assert!(lut(|v| v["filter"] = json!("cubic")).is_err());
        assert!(lut(|v| v["blend_mode"] = json!("add")).is_err());
        assert!(lut(|v| v["extra"] = json!(1)).is_err());
    }

    #[test]
    fn texture_ids_list_both_strips() {
        let lut = lut(|v| v["blend_to"] = json!(B)).unwrap();
        assert_eq!(lut.texture_ids().collect::<Vec<_>>(), [A, B]);
    }
}
