use super::{MAX_POST_EFFECTS, SurfaceDefinition, bounded, is_false, is_zero_f32};
use crate::render_lut::{LutPreset, LutSettings, ToneMapping};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct BloomSettings {
    pub enabled: bool,
    pub strength: f32,
    pub threshold: f32,
    /// Screen-space kernel radius; the number of shader samples stays bounded.
    pub radius: f32,
    /// Quadratic soft-knee transition fraction around `threshold` (`0..=1`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub knee: f32,
}
impl Default for BloomSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: 0.25,
            threshold: 1.,
            radius: 2.,
            knee: 0.,
        }
    }
}
impl BloomSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.strength, 0., 4.)
            || !bounded(self.threshold, 0., 64.)
            || !bounded(self.radius, 0.5, 8.)
            || !bounded(self.knee, 0., 1.)
        {
            return Err(
                "Bloom requires strength 0..4, threshold 0..64, radius 0.5..8, and knee 0..1"
                    .into(),
            );
        }
        Ok(())
    }
}
/// Screen-space ambient occlusion driven by the view's portable packed opaque depth buffer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SsaoSettings {
    pub enabled: bool,
    /// World-space occlusion sample radius in metres (`0.05..=4.0`, default `0.5`).
    pub radius: f32,
    /// Horizon cosine bias to prevent self-occlusion on flat planes (`0.0..=0.5`, default `0.025`).
    pub bias: f32,
    /// Occlusion darkening strength (`0.0..=2.0`, default `1.0`).
    pub intensity: f32,
}
impl Default for SsaoSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 0.5,
            bias: 0.025,
            intensity: 1.0,
        }
    }
}
impl SsaoSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.radius, 0.05, 4.)
            || !bounded(self.bias, 0., 0.5)
            || !bounded(self.intensity, 0., 2.)
        {
            return Err("SSAO requires radius 0.05..4, bias 0..0.5, and intensity 0..2".into());
        }
        Ok(())
    }
}
/// Bokeh depth-of-field post-processing driven by the view's portable packed opaque depth buffer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DofSettings {
    pub enabled: bool,
    /// Camera-space focus plane distance in metres (`0.1..=10000.0`, default `8.0`).
    pub focus_distance: f32,
    /// Depth band width around `focus_distance` that remains sharp (`0.1..=10000.0`, default `4.0`).
    pub focus_range: f32,
    /// Maximum bokeh blur radius in pixels (`0.0..=16.0`, default `4.0`).
    pub max_blur: f32,
}
impl Default for DofSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            focus_distance: 8.0,
            focus_range: 4.0,
            max_blur: 4.0,
        }
    }
}
impl DofSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.focus_distance, 0.1, 10000.)
            || !bounded(self.focus_range, 0.1, 10000.)
            || !bounded(self.max_blur, 0., 16.)
        {
            return Err(
                "DoF requires focus_distance 0.1..10000, focus_range 0.1..10000, and max_blur 0..16"
                    .into(),
            );
        }
        Ok(())
    }
}
/// Depth-raymarched screen-space contact shadows driven by the view's packed opaque depth buffer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ContactShadowSettings {
    pub enabled: bool,
    /// World-space raymarch length toward the sun in metres (`0.05..=4.0`, default `0.45`).
    pub length: f32,
    /// World-space depth thickness tolerance for occluders in metres (`0.005..=1.0`, default `0.08`).
    pub thickness: f32,
    /// Contact shadow darkening intensity (`0.0..=1.0`, default `0.75`).
    pub intensity: f32,
}
impl Default for ContactShadowSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            length: 0.45,
            thickness: 0.08,
            intensity: 0.75,
        }
    }
}
impl ContactShadowSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.length, 0.05, 4.)
            || !bounded(self.thickness, 0.005, 1.)
            || !bounded(self.intensity, 0., 1.)
        {
            return Err(
                "Contact shadows require length 0.05..4, thickness 0.005..1, and intensity 0..1"
                    .into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PostProcessSettings {
    /// Ordered bounded passes reading the preceding color and original opaque depth.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<SurfaceDefinition>,
    /// None bypasses ACES only; exposure, bloom and color adjustments still apply.
    #[serde(skip_serializing_if = "ToneMapping::is_aces")]
    pub tone_mapping: ToneMapping,
    /// Multiplier of the scene environment exposure, applied during presentation.
    pub exposure: f32,
    pub bloom: BloomSettings,
    /// Depth-buffer screen-space ambient occlusion; omitted when default (`enabled: false`).
    #[serde(skip_serializing_if = "SsaoSettings::is_default")]
    pub ssao: SsaoSettings,
    /// Depth-buffer bokeh depth of field; omitted when default (`enabled: false`).
    #[serde(skip_serializing_if = "DofSettings::is_default")]
    pub dof: DofSettings,
    /// Depth-raymarched screen-space contact shadows; omitted when default (`enabled: false`).
    #[serde(skip_serializing_if = "ContactShadowSettings::is_default")]
    pub contact_shadows: ContactShadowSettings,
    pub saturation: f32,
    pub contrast: f32,
    pub tint: [f32; 3],
    pub fxaa: bool,
    /// A colour grade applied after tone mapping (`render_lut.rs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lut: Option<LutSettings>,
    /// Built-in procedural 16³ sRGB colour-grading preset (`none` omits the pass).
    #[serde(default, skip_serializing_if = "LutPreset::is_none")]
    pub lut_preset: LutPreset,
    /// Smooth radial edge darkening in `[0, 1]`; omitted when `0`.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub vignette: f32,
    /// Radial RGB channel split near screen edges in `[0, 1]`; omitted when `0`.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub chromatic_aberration: f32,
    /// Deterministic UV+time hash film grain in `[0, 1]`; omitted when `0`.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub film_grain: f32,
    /// Retro horizontal CRT scanline modulation in `[0, 1]`; omitted when `0`.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub crt_scanlines: f32,
    /// Contrast-Adaptive Sharpening (CAS-lite) strength in `[0, 1]`; omitted when `0`.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub sharpen: f32,
    /// 8-bit IGN triangular-PDF sRGB debanding; omitted when `false`.
    #[serde(skip_serializing_if = "is_false")]
    pub dither: bool,
}
impl Default for PostProcessSettings {
    fn default() -> Self {
        Self {
            effects: Vec::new(),
            tone_mapping: ToneMapping::Aces,
            exposure: 1.,
            bloom: BloomSettings::default(),
            ssao: SsaoSettings::default(),
            dof: DofSettings::default(),
            contact_shadows: ContactShadowSettings::default(),
            saturation: 1.,
            contrast: 1.,
            tint: [1.; 3],
            fxaa: false,
            lut: None,
            lut_preset: LutPreset::None,
            vignette: 0.,
            chromatic_aberration: 0.,
            film_grain: 0.,
            crt_scanlines: 0.,
            sharpen: 0.,
            dither: false,
        }
    }
}
impl PostProcessSettings {
    pub fn validate(&self) -> Result<(), String> {
        if self.effects.len() > MAX_POST_EFFECTS {
            return Err("At most four post effects are allowed".into());
        }
        for effect in &self.effects {
            effect.validate()?;
        }
        self.bloom.validate()?;
        self.ssao.validate()?;
        self.dof.validate()?;
        self.contact_shadows.validate()?;
        if !bounded(self.exposure, 0., 16.)
            || !bounded(self.saturation, 0., 4.)
            || !bounded(self.contrast, 0., 4.)
            || self.tint.iter().any(|v| !bounded(*v, 0., 4.))
            || !bounded(self.vignette, 0., 1.)
            || !bounded(self.chromatic_aberration, 0., 1.)
            || !bounded(self.film_grain, 0., 1.)
            || !bounded(self.crt_scanlines, 0., 1.)
            || !bounded(self.sharpen, 0., 1.)
        {
            return Err("Invalid postprocessing bounds: exposure 0..16; saturation/contrast/tint 0..4; vignette/chromatic_aberration/film_grain/crt_scanlines/sharpen 0..1".into());
        }
        if self.lut.is_some() && !self.lut_preset.is_none() {
            return Err(
                "Choose either an explicit post.lut texture or a built-in post.lut_preset, not both"
                    .into(),
            );
        }
        self.lut.as_ref().map_or(Ok(()), LutSettings::validate)
    }
}
