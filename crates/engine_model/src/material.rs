//! Bounded 3D material and local-light authoring contracts, independent of GPU APIs.
use crate::{ComponentRegistry, Diagnostic};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    #[default]
    Opaque,
    Mask,
    Blend,
}

/// Controls only the lighting equation; alpha, depth, fog and post-processing
/// retain their independent contracts.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MaterialShading {
    #[default]
    Pbr,
    Unlit,
    Toon,
}
impl MaterialShading {
    pub fn is_pbr(&self) -> bool {
        *self == Self::Pbr
    }
}
/// How the base-color path meets the palette. `RowIndex` reads the base-color
/// texture's red byte as the atlas row; it is palette-exact, unlike `Multiply`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToonTextureMode {
    #[default]
    None,
    Multiply,
    RowIndex,
}

/// Most GLB material names a toon material can map to rows.
pub const MAX_TOON_PARTS: usize = 16;
/// Longest GLB material name, in bytes, that a toon material can map.
pub const MAX_TOON_PART_NAME_BYTES: usize = 64;

/// Highlight that replaces the ramp colour where the Blinn term reaches `threshold`.
/// `color` is linear RGB, like inline bands.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToonGlint {
    pub threshold: f32,
    pub color: [f32; 3],
    pub shininess: f32,
}
impl ToonGlint {
    fn validate(&self) -> Result<(), String> {
        if !(self.threshold.is_finite() && self.threshold > 0. && self.threshold <= 64.)
            || self.color.iter().any(|v| !bounded(*v, 0., 1.))
            || !bounded(self.shininess, 1., 1024.)
        {
            return Err("Toon glint requires threshold in (0,64], linear RGB in [0,1] and shininess in [1,1024]".into());
        }
        Ok(())
    }
}
fn is_zero(value: &f32) -> bool {
    *value == 0.
}

/// Bounded stepped-light palette. Inline bands are linear RGB; atlas RGB is sRGB.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToonShading {
    pub thresholds: Vec<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<Vec<[f32; 3]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<String>,
    #[serde(default)]
    pub row: u16,
    #[serde(default)]
    pub row_offset: u16,
    #[serde(default = "toon_light_scale")]
    pub light_scale: f32,
    #[serde(default = "toon_ambient_scale")]
    pub ambient_scale: f32,
    #[serde(default)]
    pub texture_mode: ToonTextureMode,
    /// GLB material name to atlas row; the row replaces `row` for a matching primitive.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: BTreeMap<String, u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glint: Option<ToonGlint>,
    /// Fraction of each band's width, below its upper boundary, dithered on the
    /// internal 4x4 Bayer grid.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dither: f32,
}
fn toon_light_scale() -> f32 {
    0.8 / std::f32::consts::PI
}
fn toon_ambient_scale() -> f32 {
    1.
}
impl ToonShading {
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=8).contains(&self.thresholds.len())
            || self.thresholds.first() != Some(&0.)
            || self.thresholds.iter().any(|v| !bounded(*v, 0., 64.))
            || self.thresholds.windows(2).any(|v| v[0] >= v[1])
        {
            return Err("Toon thresholds require 2..8 strictly increasing finite values in [0,64], starting at zero".into());
        }
        if self.row > 255
            || self.row_offset > 255
            || !bounded(self.light_scale, 0., 16.)
            || !bounded(self.ambient_scale, 0., 16.)
        {
            return Err(
                "Toon rows require 0..255 and finite light/ambient scales in [0,16]".into(),
            );
        }
        if self.parts.len() > MAX_TOON_PARTS
            || self.parts.iter().any(|(name, row)| {
                !(1..=MAX_TOON_PART_NAME_BYTES).contains(&name.len()) || *row > 255
            })
        {
            return Err(format!(
                "Toon parts allow at most {MAX_TOON_PARTS} GLB material names of 1..{MAX_TOON_PART_NAME_BYTES} bytes mapped to rows 0..255"
            ));
        }
        if !bounded(self.dither, 0., 1.) {
            return Err("Toon dither requires a finite value in [0,1]".into());
        }
        if let Some(glint) = &self.glint {
            glint.validate()?;
        }
        if self.texture_mode == ToonTextureMode::RowIndex && self.palette.is_none() {
            return Err("Toon row_index texture mode requires a palette atlas".into());
        }
        match (&self.bands, &self.palette) {
            (Some(bands), None) if bands.len() == self.thresholds.len()
                && bands.iter().flatten().all(|v| bounded(*v, 0., 1.)) => Ok(()),
            (None, Some(id)) if asset(id) => Ok(()),
            _ => Err("Toon requires exactly one of linear RGB bands matching thresholds or a lowercase SHA256 palette texture".into()),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    #[default]
    Point,
    Spot,
    Rect,
}

/// Per-map UV transform, applied as offset + rotation * (UV * scale).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TextureTransform {
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
    pub tex_coord: u32,
}
impl Default for TextureTransform {
    fn default() -> Self {
        Self {
            offset: [0.; 2],
            scale: [1.; 2],
            rotation: 0.,
            tex_coord: 0,
        }
    }
}
impl TextureTransform {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .offset
            .iter()
            .chain(&self.scale)
            .any(|v| !v.is_finite() || v.abs() > 10000.)
            || !self.rotation.is_finite()
            || self.rotation.abs() > 10000.
            || self.tex_coord > 1
        {
            return Err("UV transform requires finite offset/scale/rotation within +/-10000 and tex_coord 0 or 1".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialTextureTransforms {
    pub color: TextureTransform,
    pub normal: TextureTransform,
    pub metallic_roughness: TextureTransform,
    pub emissive: TextureTransform,
    pub occlusion: TextureTransform,
}
impl MaterialTextureTransforms {
    pub fn maps(self) -> [TextureTransform; 5] {
        [
            self.color,
            self.normal,
            self.metallic_roughness,
            self.emissive,
            self.occlusion,
        ]
    }
}

/// Optional silhouette style. RGB is linear; width is measured in internal
/// view pixels. Blended surfaces retain the style but are not sources.
/// `strength` (the frozen toon schema's `outline.silhouette`) replaces the flat
/// `color` with a `DstColor x strength` multiplier on linear light; `crease` is the
/// additive linear level of interior crease lines (pixel mode with
/// `render_pipeline.pixel.outlines.enabled`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialOutline {
    pub color: [f32; 3],
    pub width: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
    #[serde(skip_serializing_if = "is_zero")]
    pub crease: f32,
}
impl Default for MaterialOutline {
    fn default() -> Self {
        Self {
            color: [0.; 3],
            width: 1,
            strength: None,
            crease: 0.,
        }
    }
}
impl MaterialOutline {
    pub fn validate(&self) -> Result<(), String> {
        if self.color.iter().any(|v| !bounded(*v, 0., 1.))
            || !(1..=4).contains(&self.width)
            || self.strength.is_some_and(|v| !bounded(v, 0., 1.))
            || !bounded(self.crease, 0., 1.)
        {
            return Err("Outline requires finite linear RGB in [0,1], integer width in [1,4] internal pixels, and strength and crease in [0,1]".into());
        }
        Ok(())
    }
}

/// Additional material channels. Color/emissive images are sRGB; normal and
/// metallic-roughness images are linear data. Each map selects UV0 or UV1 independently.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialFeatures {
    #[serde(skip_serializing_if = "MaterialShading::is_pbr")]
    pub shading: MaterialShading,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toon: Option<ToonShading>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<MaterialOutline>,
    pub opacity: f32,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub normal_texture: Option<String>,
    pub normal_scale: f32,
    pub metallic_roughness_texture: Option<String>,
    pub emissive: [f32; 3],
    pub emissive_texture: Option<String>,
    pub double_sided: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub use_vertex_color: bool,
    pub occlusion_texture: Option<String>,
    pub occlusion_strength: f32,
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub clearcoat: f32,
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub clearcoat_roughness: f32,
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub sheen: f32,
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub sheen_roughness: f32,
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub rim: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub translucency: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub transmission: f32,
    #[serde(default = "default_ior", skip_serializing_if = "is_default_ior")]
    pub ior: f32,
    #[serde(skip_serializing_if = "is_zero_vec2")]
    pub uv_scroll: [f32; 2],
    pub texture_transforms: MaterialTextureTransforms,
}
const DEFAULT_IOR: f32 = 1.5;
fn default_ior() -> f32 {
    DEFAULT_IOR
}
fn is_default_ior(value: &f32) -> bool {
    *value == DEFAULT_IOR
}
fn is_zero_f32(value: &f32) -> bool {
    *value == 0.
}
fn default_true() -> bool {
    true
}
fn is_true(value: &bool) -> bool {
    *value
}
fn is_zero_vec2(value: &[f32; 2]) -> bool {
    *value == [0., 0.]
}
impl Default for MaterialFeatures {
    fn default() -> Self {
        Self {
            shading: MaterialShading::Pbr,
            toon: None,
            outline: None,
            opacity: 1.,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            normal_texture: None,
            normal_scale: 1.,
            metallic_roughness_texture: None,
            emissive: [0.; 3],
            emissive_texture: None,
            double_sided: false,
            use_vertex_color: true,
            occlusion_texture: None,
            occlusion_strength: 1.,
            clearcoat: 0.,
            clearcoat_roughness: 0.,
            sheen: 0.,
            sheen_roughness: 0.,
            rim: 0.,
            translucency: 0.,
            transmission: 0.,
            ior: DEFAULT_IOR,
            uv_scroll: [0., 0.],
            texture_transforms: MaterialTextureTransforms::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightDefinition {
    pub kind: LightKind,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    #[serde(default)]
    pub inner_cone: f32,
    #[serde(default = "default_outer_cone")]
    pub outer_cone: f32,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub cast_shadows: bool,
    /// Constant depth bias for local shadow comparisons (`0..=0.05`, default `0.0003`).
    #[serde(
        default = "default_shadow_bias",
        skip_serializing_if = "is_default_shadow_bias"
    )]
    pub shadow_bias: f32,
    /// Slope-scaled depth bias for local shadow comparisons (`0..=0.05`, default `0.0012`).
    #[serde(
        default = "default_shadow_normal_bias",
        skip_serializing_if = "is_default_shadow_normal_bias"
    )]
    pub shadow_normal_bias: f32,
    /// Rectangle width/height in metres; scale does not resize the emitter.
    #[serde(default = "default_area_size")]
    pub area_size: [f32; 2],
}
pub const DEFAULT_SHADOW_BIAS: f32 = 0.0003;
pub const DEFAULT_SHADOW_NORMAL_BIAS: f32 = 0.0012;
pub fn default_shadow_bias() -> f32 {
    DEFAULT_SHADOW_BIAS
}
pub fn default_shadow_normal_bias() -> f32 {
    DEFAULT_SHADOW_NORMAL_BIAS
}
fn is_default_shadow_bias(value: &f32) -> bool {
    *value == DEFAULT_SHADOW_BIAS
}
fn is_default_shadow_normal_bias(value: &f32) -> bool {
    *value == DEFAULT_SHADOW_NORMAL_BIAS
}
pub fn default_area_size() -> [f32; 2] {
    [1., 1.]
}
pub fn default_outer_cone() -> f32 {
    std::f32::consts::FRAC_PI_4
}
pub fn enabled() -> bool {
    true
}
impl LightDefinition {
    pub fn validate(&self) -> Result<(), String> {
        if self.color.iter().any(|v| !bounded(*v, 0., 1.))
            || !bounded(self.intensity, 0., 100_000.)
            || !bounded(self.range, 0.01, 10_000.)
            || !bounded(self.inner_cone, 0., std::f32::consts::FRAC_PI_2)
            || !bounded(self.outer_cone, 0., std::f32::consts::FRAC_PI_2)
            || self.inner_cone > self.outer_cone
        {
            return Err("Light requires finite RGB[0,1], intensity[0,100000], range[0.01,10000] and 0 <= inner_cone <= outer_cone <= pi/2 radians".into());
        }
        if self.area_size.iter().any(|v| !bounded(*v, 0.01, 100.)) {
            return Err("Area size requires finite width/height in [0.01,100] metres".into());
        }
        if !bounded(self.shadow_bias, 0., 0.05) || !bounded(self.shadow_normal_bias, 0., 0.05) {
            return Err(
                "Light shadow_bias and shadow_normal_bias must be finite and in [0,0.05]".into(),
            );
        }
        if self.cast_shadows
            && self.kind == LightKind::Spot
            && !(0.01..=1.55).contains(&self.outer_cone)
        {
            return Err("Shadowed spots require outer_cone in [0.01,1.55] radians".into());
        }
        Ok(())
    }
}

fn bounded(value: f32, low: f32, high: f32) -> bool {
    value.is_finite() && (low..=high).contains(&value)
}
fn asset(value: &str) -> bool {
    crate::is_lowercase_sha256(value)
}
fn is_known_material_field(name: &str) -> bool {
    matches!(
        name,
        "shading"
            | "toon"
            | "outline"
            | "color"
            | "roughness"
            | "metallic"
            | "color_texture"
            | "normal_texture"
            | "metallic_roughness_texture"
            | "emissive_texture"
            | "emissive"
            | "normal_scale"
            | "opacity"
            | "alpha_mode"
            | "alpha_cutoff"
            | "double_sided"
            | "use_vertex_color"
            | "occlusion_texture"
            | "occlusion_strength"
            | "clearcoat"
            | "clearcoat_roughness"
            | "sheen"
            | "sheen_roughness"
            | "rim"
            | "translucency"
            | "transmission"
            | "ior"
            | "uv_scroll"
            | "texture_transforms"
    )
}
/// Validate authored numbers before f32 conversion so out-of-range values cannot
/// become valid through rounding. Field paths let authoring agents repair one value.
fn validate_material(value: &serde_json::Value, path: &str) -> Vec<Diagnostic> {
    let Some(object) = value.as_object() else {
        return vec![Diagnostic::new(
            "invalid_material",
            path,
            "Material must be an object",
        )];
    };
    let mut errors = Vec::new();
    for name in object
        .keys()
        .filter(|name| !is_known_material_field(name.as_str()))
    {
        errors.push(Diagnostic::new(
            "unknown_field",
            format!("{path}/{name}"),
            "Unknown material field",
        ));
    }
    for (name, maximum, required) in [("color", 1., true), ("emissive", 100., false)] {
        if !required && !object.contains_key(name) {
            continue;
        }
        let valid = object
            .get(name)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|channels| {
                channels.len() == 3 && channels.iter().all(|v| number_in(v, 0., maximum))
            });
        if !valid {
            errors.push(Diagnostic::new(
                "invalid_material_channel",
                format!("{path}/{name}"),
                format!("Expected three finite numbers in [0,{maximum}]"),
            ));
        }
    }
    for (name, maximum, required) in [
        ("roughness", 1., true),
        ("metallic", 1., true),
        ("opacity", 1., false),
        ("alpha_cutoff", 1., false),
        ("normal_scale", 16., false),
        ("occlusion_strength", 1., false),
        ("clearcoat", 1., false),
        ("clearcoat_roughness", 1., false),
        ("sheen", 1., false),
        ("sheen_roughness", 1., false),
        ("rim", 4., false),
        ("translucency", 1., false),
        ("transmission", 1., false),
    ] {
        if !required && !object.contains_key(name) {
            continue;
        }
        if !object.get(name).is_some_and(|v| number_in(v, 0., maximum)) {
            errors.push(Diagnostic::new(
                "invalid_material_channel",
                format!("{path}/{name}"),
                format!("Expected a finite number in [0,{maximum}]"),
            ));
        }
    }
    if let Some(value) = object.get("ior")
        && !number_in(value, 1., 2.5)
    {
        errors.push(Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/ior"),
            "Expected a finite number in [1,2.5]",
        ));
    }
    if let Some(value) = object.get("uv_scroll") {
        let valid = value
            .as_array()
            .is_some_and(|pair| pair.len() == 2 && pair.iter().all(|v| number_in(v, -100., 100.)));
        if !valid {
            errors.push(Diagnostic::new(
                "invalid_material_channel",
                format!("{path}/uv_scroll"),
                "Expected two finite numbers in [-100,100]",
            ));
        }
    }
    for name in [
        "color_texture",
        "normal_texture",
        "metallic_roughness_texture",
        "emissive_texture",
        "occlusion_texture",
    ] {
        if let Some(value) = object.get(name)
            && !value.is_null()
            && !value.as_str().is_some_and(asset)
        {
            errors.push(Diagnostic::new(
                "invalid_asset_reference",
                format!("{path}/{name}"),
                "Expected a lowercase SHA256 content ID or null",
            ));
        }
    }
    if let Some(value) = object.get("shading")
        && !matches!(value.as_str(), Some("pbr" | "unlit" | "toon"))
    {
        errors.push(Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/shading"),
            "Expected pbr, unlit or toon",
        ));
    }
    if let Some(value) = object.get("toon").filter(|v| !v.is_null()) {
        let raw_valid = value.as_object().is_some_and(|v| {
            v.get("thresholds")
                .and_then(|x| x.as_array())
                .is_some_and(|xs| {
                    xs.first().and_then(|x| x.as_f64()) == Some(0.)
                        && xs.iter().all(|x| number_in(x, 0., 64.))
                        && xs.windows(2).all(|x| x[0].as_f64() < x[1].as_f64())
                })
                && ["light_scale", "ambient_scale"]
                    .iter()
                    .all(|k| v.get(*k).is_none_or(|x| number_in(x, 0., 16.)))
                && v.get("dither").is_none_or(|x| number_in(x, 0., 1.))
                && v.get("glint").filter(|x| !x.is_null()).is_none_or(|x| {
                    x.as_object().is_some_and(|glint| {
                        glint.get("threshold").is_some_and(|x| {
                            number_in(x, 0., 64.) && x.as_f64().is_some_and(|v| v > 0.)
                        }) && glint
                            .get("shininess")
                            .is_some_and(|x| number_in(x, 1., 1024.))
                            && glint
                                .get("color")
                                .and_then(|x| x.as_array())
                                .is_some_and(|rgb| {
                                    rgb.len() == 3 && rgb.iter().all(|x| number_in(x, 0., 1.))
                                })
                    })
                })
                && v.get("bands").filter(|x| !x.is_null()).is_none_or(|x| {
                    x.as_array().is_some_and(|bands| {
                        bands.iter().all(|band| {
                            band.as_array().is_some_and(|rgb| {
                                rgb.len() == 3 && rgb.iter().all(|x| number_in(x, 0., 1.))
                            })
                        })
                    })
                })
        });
        let result = ToonShading::deserialize(value)
            .map_err(|e| e.to_string())
            .and_then(|toon| toon.validate());
        if !raw_valid || result.is_err() {
            errors.push(Diagnostic::new(
                "invalid_toon",
                format!("{path}/toon"),
                result.err().unwrap_or_else(|| {
                    "Toon authored numbers exceed bounds before f32 conversion".into()
                }),
            ));
        }
    } else if object.get("shading").and_then(|v| v.as_str()) == Some("toon") {
        errors.push(Diagnostic::new(
            "invalid_toon",
            format!("{path}/toon"),
            "Toon shading requires a toon configuration",
        ));
    }
    if let Some(value) = object.get("outline").filter(|v| !v.is_null()) {
        let raw_valid = value.as_object().is_some_and(|fields| {
            fields.get("color").is_none_or(|value| {
                value
                    .as_array()
                    .is_some_and(|rgb| rgb.len() == 3 && rgb.iter().all(|v| number_in(v, 0., 1.)))
            }) && fields
                .get("strength")
                .is_none_or(|v| v.is_null() || number_in(v, 0., 1.))
                && fields.get("crease").is_none_or(|v| number_in(v, 0., 1.))
        });
        let result = MaterialOutline::deserialize(value)
            .map_err(|e| e.to_string())
            .and_then(|outline| outline.validate());
        if !raw_valid || result.is_err() {
            errors.push(Diagnostic::new(
                "invalid_outline",
                format!("{path}/outline"),
                result.err().unwrap_or_else(|| {
                    "Outline authored RGB, strength and crease must remain in [0,1] before f32 conversion".into()
                }),
            ));
        }
    }
    if let Some(value) = object.get("alpha_mode")
        && !matches!(value.as_str(), Some("opaque" | "mask" | "blend"))
    {
        errors.push(Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/alpha_mode"),
            "Expected opaque, mask or blend",
        ));
    }
    if let Some(value) = object.get("double_sided")
        && !value.is_boolean()
    {
        errors.push(Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/double_sided"),
            "Expected a boolean",
        ));
    }
    if let Some(value) = object.get("use_vertex_color")
        && !value.is_boolean()
    {
        errors.push(Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/use_vertex_color"),
            "Expected a boolean",
        ));
    }
    if let Some(value) = object.get("texture_transforms") {
        // Retain the authored f64 bounds before serde narrows fields to f32.
        // Values just outside a limit must not round into valid GPU uniforms.
        let raw_numbers_valid = value.as_object().is_some_and(|maps| {
            maps.values().all(|map| {
                map.as_object().is_some_and(|fields| {
                    ["offset", "scale"].iter().all(|name| {
                        fields.get(*name).is_none_or(|value| {
                            value.as_array().is_some_and(|values| {
                                values.len() == 2
                                    && values.iter().all(|value| number_in(value, -10000., 10000.))
                            })
                        })
                    }) && fields
                        .get("rotation")
                        .is_none_or(|value| number_in(value, -10000., 10000.))
                })
            })
        });
        if !raw_numbers_valid {
            errors.push(Diagnostic::new(
                "invalid_texture_transform",
                format!("{path}/texture_transforms"),
                "UV offset/scale/rotation must be finite authored numbers within +/-10000",
            ));
        }
        let parsed = MaterialTextureTransforms::deserialize(value);
        let result = parsed
            .map_err(|e| e.to_string())
            .and_then(|maps| maps.maps().iter().try_for_each(TextureTransform::validate));
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "invalid_texture_transform",
                format!("{path}/texture_transforms"),
                message,
            ));
        }
    }
    errors
}
fn number_in(value: &serde_json::Value, low: f64, high: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|v| v.is_finite() && (low..=high).contains(&v))
}

pub(crate) fn register(registry: &mut ComponentRegistry) {
    static MATERIAL_SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let material = MATERIAL_SCHEMA
        .get_or_init(|| {
            let mut material = crate::parse_static_json(
                r#"{
        "description":"UV0/UV1 metallic-roughness material with independent UV transforms and ambient occlusion. Color/emissive textures are sRGB, normal/MR are linear. MR uses green roughness and blue metallic. Blended surfaces have geometric picking and no shadow casting.",
        "fields": {
            "shading":{"enum":["pbr","unlit","toon"],"default":"pbr","description":"Unlit uses linear base color plus emission, ignoring lights, shadows, lightmaps and ambient occlusion. Alpha/depth/picking, fog and post-processing remain unchanged."},
            "toon":{"type":"object_or_null","optional":true,"description":"Required for toon shading; validated even while dormant. Exactly one of bands (linear RGB) or palette (sRGB texture atlas). Atlas width equals threshold count and height is 1..256; row selection clamps row + instance palette row + row_offset to atlas height.","fields":{"thresholds":{"type":"number_array","min_length":2,"max_length":8,"minimum":0,"maximum":64,"first":0,"strictly_increasing":true},"bands":{"type":"array_or_null","description":"2..8 linear RGB triplets in [0,1], matching thresholds"},"palette":{"type":"string_or_null","format":"sha256"},"row":{"type":"integer","minimum":0,"maximum":255,"default":0},"row_offset":{"type":"integer","minimum":0,"maximum":255,"default":0},"light_scale":{"type":"number","minimum":0,"maximum":16,"default":0},"ambient_scale":{"type":"number","minimum":0,"maximum":16,"default":1},"texture_mode":{"enum":["none","multiply","row_index"],"default":"none","description":"multiply tints the ramp colour by the base color; row_index (palette atlas only) takes the row from the base-color texture's red byte per texel, replacing row and parts."},"parts":{"type":"object","optional":true,"max_properties":16,"description":"GLB material name (1..64 bytes) to atlas row 0..255 for a mesh with an authored material; replaces row on a matching primitive. Omitted when empty.","additional_properties":{"type":"integer","minimum":0,"maximum":255}},"glint":{"type":"object_or_null","optional":true,"description":"Blinn highlight light_scale*lum(sun)*max(N.H,0)^shininess*shadow; at or above threshold the linear RGB color replaces the ramp colour.","fields":{"threshold":{"type":"number","exclusive_minimum":0,"maximum":64},"color":{"type":"number_array","length":3,"minimum":0,"maximum":1},"shininess":{"type":"number","minimum":1,"maximum":1024}}},"dither":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Fraction of each band's width below its upper boundary dithered on the internal 4x4 Bayer grid; 0 disables."}}},
            "outline":{"type":"object_or_null","optional":true,"description":"Optional silhouette style; null/omitted disables. Opaque/mask sources only; blend retains dormant style. RGB is linear; width is each view's internal pixels; strength (when present) replaces color. Renderer admits at most 512 active eligible outlined entity/style owners, including offscreen sources; inactive/blend/nonmesh/outline_ids:none sources do not count.","fields":{"color":{"type":"number_array","length":3,"minimum":0,"maximum":1,"default":[0,0,0]},"width":{"type":"integer","minimum":1,"maximum":4,"default":1},"strength":{"type":"number_or_null","optional":true,"minimum":0,"maximum":1,"description":"Replaces the flat color: edge pixels are the scene linear color times strength (DstColor x Src blend; 0 black, 1 unchanged). Absent keeps the flat color."},"crease":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Additive linear level of interior crease lines on convex edges between pixels of one owner. Applies only in pixel mode with render_pipeline.pixel.outlines.enabled; 0 draws none."}}},
            "color":{"type":"number_array","length":3,"minimum":0,"maximum":1},
            "roughness":{"type":"number","minimum":0,"maximum":1},
            "metallic":{"type":"number","minimum":0,"maximum":1},
            "color_texture":{"type":"string_or_null","format":"sha256","optional":true},
            "normal_texture":{"type":"string_or_null","format":"sha256","optional":true},
            "metallic_roughness_texture":{"type":"string_or_null","format":"sha256","optional":true},
            "emissive_texture":{"type":"string_or_null","format":"sha256","optional":true},
            "emissive":{"type":"number_array","length":3,"minimum":0,"maximum":100,"default":[0,0,0]},
            "normal_scale":{"type":"number","minimum":0,"maximum":16,"default":1},
            "opacity":{"type":"number","minimum":0,"maximum":1,"default":1},
            "alpha_mode":{"enum":["opaque","mask","blend"],"default":"opaque"},
            "alpha_cutoff":{"type":"number","minimum":0,"maximum":1,"default":0.5},
            "double_sided":{"type":"boolean","default":false},
            "use_vertex_color":{"type":"boolean","default":true,"description":"Multiply mesh COLOR_0 per-vertex linear RGBA into base color (glTF default); set false to ignore baked vertex colors."},
            "occlusion_texture":{"type":"string_or_null","format":"sha256","optional":true},
            "occlusion_strength":{"type":"number","minimum":0,"maximum":1,"default":1},
            "clearcoat":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Dielectric clearcoat layer strength (F0=0.04) over PBR base layer; 0 disables."},
            "clearcoat_roughness":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Clearcoat GGX specular roughness in [0,1] (clamped to 0.04..1 in shader)."},
            "sheen":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Charlie grazing fabric/velvet sheen strength in [0,1]; 0 disables."},
            "sheen_roughness":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Charlie sheen microfacet roughness in [0,1] (clamped to 0.07..1 in shader)."},
            "rim":{"type":"number","minimum":0,"maximum":4,"default":0,"description":"Fresnel grazing silhouette rim lighting intensity in [0,4]; 0 disables."},
            "translucency":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Backlit subsurface translucency strength in [0,1] for foliage, skin, wax, and crystals; 0 disables."},
            "transmission":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"Physical glass/water refraction and light transmission in [0,1]; 0 disables."},
            "ior":{"type":"number","minimum":1,"maximum":2.5,"default":1.5,"description":"Dielectric index of refraction in [1,2.5] controlling Fresnel F0 and refracted ray angle; default 1.5 (F0=0.04)."},
            "uv_scroll":{"type":"number_array","length":2,"minimum":-100,"maximum":100,"default":[0,0],"description":"Deterministic animated UV scroll velocity [u,v] in UV cycles per second driven by presentation time; [0,0] disables."},
            "texture_transforms":{"type":"object","optional":true,"maps":["color","normal","metallic_roughness","emissive","occlusion"],"map_fields":{"offset":{"type":"number_array","length":2,"default":[0,0]},"scale":{"type":"number_array","length":2,"default":[1,1]},"rotation":{"type":"number","default":0},"tex_coord":{"enum":[0,1],"default":0}},"numeric_absolute_maximum":10000}
        }
    }"#,
            );
            material["fields"]["toon"]["fields"]["light_scale"]["default"] =
                toon_light_scale().into();
            material
        })
        .clone();
    registry
        .register_raw("engine.material@1", material, validate_material)
        .expect("unique material registration");
    static LIGHT_SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let light = LIGHT_SCHEMA
        .get_or_init(|| {
            let mut light = crate::parse_static_json(
                r#"{
        "requires":["engine.transform3d@1"],
        "description":"Point/spot/rect light with optional shadow maps. Rectangles emit along -Z using four fixed quadrature samples. Position and -Z spot axis follow the world transform; scale does not change range. At most sixteen enabled, presented local lights per scene.",
        "fields":{
            "kind":{"enum":["point","spot","rect"]},
            "color":{"type":"number_array","length":3,"minimum":0,"maximum":1},
            "intensity":{"type":"number","minimum":0,"maximum":100000},
            "range":{"type":"number","minimum":0.01,"maximum":10000},
            "inner_cone":{"type":"number","minimum":0,"maximum":0,"default":0},
            "outer_cone":{"type":"number","minimum":0,"maximum":0,"default":0},
            "area_size":{"type":"number_array","length":2,"minimum":0.01,"maximum":100,"default":[1,1]},
            "enabled":{"type":"boolean","default":true},
            "cast_shadows":{"type":"boolean","default":false,"description":"12 atlas faces per scene: point costs six, spot one, rect four. Shadowed spot outer_cone must be 0.01..1.55."},
            "shadow_bias":{"type":"number","minimum":0,"maximum":0.05,"default":0.0003,"description":"Constant depth bias for local shadow comparisons."},
            "shadow_normal_bias":{"type":"number","minimum":0,"maximum":0.05,"default":0.0012,"description":"Slope-scaled depth bias for local shadow comparisons."}
        }
    }"#,
            );
            light["fields"]["inner_cone"]["maximum"] = std::f32::consts::FRAC_PI_2.into();
            light["fields"]["outer_cone"]["maximum"] = std::f32::consts::FRAC_PI_2.into();
            light["fields"]["outer_cone"]["default"] = std::f32::consts::FRAC_PI_4.into();
            light
        })
        .clone();
    registry
        .register::<LightDefinition>("engine.light@1", light, LightDefinition::validate)
        .expect("unique light registration");
    registry
        .register_scene_validator("engine.light.capacity@1", |scene| {
            let mut active = 0usize;
            let mut shadow_faces = 0usize;
            for entity in scene.entities.values() {
                let Some(light) = entity.components.get("engine.light@1") else {
                    continue;
                };
                if light.get("enabled").and_then(|x| x.as_bool()) == Some(false) {
                    continue;
                }
                if entity
                    .components
                    .get("engine.presentation@1")
                    .is_some_and(|v| v.get("active").and_then(|x| x.as_bool()) == Some(false))
                {
                    continue;
                }
                active += 1;
                if light.get("cast_shadows").and_then(|x| x.as_bool()) == Some(true) {
                    shadow_faces += match light.get("kind").and_then(|x| x.as_str()) {
                        Some("point") => 6,
                        Some("rect") => 4,
                        _ => 1,
                    };
                }
            }
            if shadow_faces > 12 {
                vec![Diagnostic::new(
                    "shadow_capacity",
                    "/entities",
                    "Local shadow atlas supports twelve faces: point lights use six, spots one and rectangles four",
                )]
            } else if active > 16 {
                vec![Diagnostic::new(
                    "light_capacity",
                    "/entities",
                    "At most sixteen enabled presented local lights are supported",
                )]
            } else {
                Vec::new()
            }
        })
        .expect("unique light capacity validator");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wave24_light_shadow_bias_defaults_roundtrip_and_bounds() {
        let legacy: LightDefinition = serde_json::from_value(json!({
            "kind": "spot",
            "color": [1.0, 0.9, 0.8],
            "intensity": 12.0,
            "range": 18.0,
            "outer_cone": 0.6,
            "cast_shadows": true
        }))
        .unwrap();
        assert!(legacy.validate().is_ok());
        assert_eq!(legacy.shadow_bias, DEFAULT_SHADOW_BIAS);
        assert_eq!(legacy.shadow_normal_bias, DEFAULT_SHADOW_NORMAL_BIAS);
        let legacy_json = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_json.get("shadow_bias").is_none());
        assert!(legacy_json.get("shadow_normal_bias").is_none());

        let custom: LightDefinition = serde_json::from_value(json!({
            "kind": "spot",
            "color": [1.0, 1.0, 1.0],
            "intensity": 20.0,
            "range": 15.0,
            "outer_cone": 0.7,
            "cast_shadows": true,
            "shadow_bias": 0.002,
            "shadow_normal_bias": 0.004
        }))
        .unwrap();
        assert!(custom.validate().is_ok());
        assert_eq!(custom.shadow_bias, 0.002);
        assert_eq!(custom.shadow_normal_bias, 0.004);
        let roundtrip: LightDefinition =
            serde_json::from_value(serde_json::to_value(&custom).unwrap()).unwrap();
        assert_eq!(roundtrip, custom);

        for (bias, normal_bias) in [
            (-0.0001, DEFAULT_SHADOW_NORMAL_BIAS),
            (0.0501, DEFAULT_SHADOW_NORMAL_BIAS),
            (f32::NAN, DEFAULT_SHADOW_NORMAL_BIAS),
            (DEFAULT_SHADOW_BIAS, -0.001),
            (DEFAULT_SHADOW_BIAS, 0.06),
            (DEFAULT_SHADOW_BIAS, f32::INFINITY),
        ] {
            let mut bad = custom.clone();
            bad.shadow_bias = bias;
            bad.shadow_normal_bias = normal_bias;
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn wave35_material_clearcoat_defaults_roundtrip_and_bounds() {
        let legacy: MaterialFeatures = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.clearcoat, 0.0);
        assert_eq!(legacy.clearcoat_roughness, 0.0);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("clearcoat").is_none());
        assert!(serialized.get("clearcoat_roughness").is_none());

        let coated: MaterialFeatures = serde_json::from_value(json!({
            "clearcoat": 1.0,
            "clearcoat_roughness": 0.25
        }))
        .unwrap();
        assert_eq!(coated.clearcoat, 1.0);
        assert_eq!(coated.clearcoat_roughness, 0.25);
        let coated_json = serde_json::to_value(&coated).unwrap();
        assert_eq!(coated_json["clearcoat"], json!(1.0));
        assert_eq!(coated_json["clearcoat_roughness"], json!(0.25));
        let roundtrip: MaterialFeatures = serde_json::from_value(coated_json).unwrap();
        assert_eq!(roundtrip, coated);

        // Schema validator accepts valid clearcoat fields and rejects out-of-range/non-numeric.
        let valid_doc = json!({
            "color": [0.2, 0.2, 0.25],
            "roughness": 0.85,
            "metallic": 0.0,
            "clearcoat": 0.75,
            "clearcoat_roughness": 0.05
        });
        assert!(validate_material(&valid_doc, "/material").is_empty());

        for field in ["clearcoat", "clearcoat_roughness"] {
            for bad in [json!(-0.01), json!(1.01), json!("glossy")] {
                let mut doc = valid_doc.clone();
                doc[field] = bad;
                let diags = validate_material(&doc, "/material");
                assert!(
                    diags.iter().any(|d| d.path == format!("/material/{field}")),
                    "expected diagnostic on /material/{field}, got {diags:?}"
                );
            }
        }
    }

    #[test]
    fn wave36_material_sheen_defaults_roundtrip_and_bounds() {
        let legacy: MaterialFeatures = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.sheen, 0.0);
        assert_eq!(legacy.sheen_roughness, 0.0);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("sheen").is_none());
        assert!(serialized.get("sheen_roughness").is_none());

        let velvet: MaterialFeatures = serde_json::from_value(json!({
            "sheen": 1.0,
            "sheen_roughness": 0.35
        }))
        .unwrap();
        assert_eq!(velvet.sheen, 1.0);
        assert_eq!(velvet.sheen_roughness, 0.35);
        let velvet_json = serde_json::to_value(&velvet).unwrap();
        assert_eq!(velvet_json["sheen"], json!(1.0));
        assert_eq!(velvet_json["sheen_roughness"], json!(0.35_f32));
        let roundtrip: MaterialFeatures = serde_json::from_value(velvet_json).unwrap();
        assert_eq!(roundtrip, velvet);

        let valid_doc = json!({
            "color": [0.08, 0.08, 0.12],
            "roughness": 0.85,
            "metallic": 0.0,
            "sheen": 0.8,
            "sheen_roughness": 0.35
        });
        assert!(validate_material(&valid_doc, "/material").is_empty());

        for field in ["sheen", "sheen_roughness"] {
            for bad in [json!(-0.01), json!(1.01), json!("velvet")] {
                let mut doc = valid_doc.clone();
                doc[field] = bad;
                let diags = validate_material(&doc, "/material");
                assert!(
                    diags.iter().any(|d| d.path == format!("/material/{field}")),
                    "expected diagnostic on /material/{field}, got {diags:?}"
                );
            }
        }
    }

    #[test]
    fn wave37_material_rim_defaults_roundtrip_and_bounds() {
        let legacy: MaterialFeatures = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.rim, 0.0);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("rim").is_none());

        for value in [0.0f32, 1.5, 4.0] {
            let mat: MaterialFeatures = serde_json::from_value(json!({ "rim": value })).unwrap();
            assert_eq!(mat.rim, value);
            let encoded = serde_json::to_value(&mat).unwrap();
            if value == 0.0 {
                assert!(encoded.get("rim").is_none());
            } else {
                assert_eq!(encoded["rim"], json!(value));
            }
            let roundtrip: MaterialFeatures = serde_json::from_value(encoded).unwrap();
            assert_eq!(roundtrip, mat);
        }

        let valid_doc = json!({
            "color": [0.1, 0.1, 0.14],
            "roughness": 0.8,
            "metallic": 0.0,
            "rim": 2.0
        });
        assert!(validate_material(&valid_doc, "/material").is_empty());

        for bad in [json!(-0.01), json!(4.01), json!("bright")] {
            let mut doc = valid_doc.clone();
            doc["rim"] = bad;
            let diags = validate_material(&doc, "/material");
            assert!(
                diags.iter().any(|d| d.path == "/material/rim"),
                "expected diagnostic on /material/rim, got {diags:?}"
            );
        }
    }

    #[test]
    fn wave47_material_uv_scroll_defaults_roundtrip_and_bounds() {
        let legacy: MaterialFeatures = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.uv_scroll, [0.0, 0.0]);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized.get("uv_scroll").is_none(),
            "zero uv_scroll must be omitted when serialized"
        );

        for value in [[0.0f32, 0.0], [0.5, -0.25], [-100.0, 100.0]] {
            let mat: MaterialFeatures =
                serde_json::from_value(json!({ "uv_scroll": value })).unwrap();
            assert_eq!(mat.uv_scroll, value);
            let encoded = serde_json::to_value(&mat).unwrap();
            if value == [0.0, 0.0] {
                assert!(encoded.get("uv_scroll").is_none());
            } else {
                assert_eq!(encoded["uv_scroll"], json!(value));
            }
            let roundtrip: MaterialFeatures = serde_json::from_value(encoded).unwrap();
            assert_eq!(roundtrip, mat);
        }

        let valid_doc = json!({
            "color": [0.8, 0.8, 0.8],
            "roughness": 0.5,
            "metallic": 0.0,
            "uv_scroll": [0.5, -0.25]
        });
        assert!(validate_material(&valid_doc, "/material").is_empty());

        for bad in [
            json!([100.01, 0.0]),
            json!([0.0, -100.01]),
            json!([0.5]),
            json!([0.5, 0.5, 0.5]),
            json!("fast"),
            json!([0.5, null]),
        ] {
            let mut doc = valid_doc.clone();
            doc["uv_scroll"] = bad;
            let diags = validate_material(&doc, "/material");
            assert!(
                diags.iter().any(|d| d.path == "/material/uv_scroll"),
                "expected diagnostic on /material/uv_scroll, got {diags:?}"
            );
        }
    }

    #[test]
    fn material_use_vertex_color_defaults_roundtrip_and_validation() {
        let legacy: MaterialFeatures = serde_json::from_value(json!({})).unwrap();
        assert!(legacy.use_vertex_color);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized.get("use_vertex_color").is_none(),
            "default true use_vertex_color must be omitted when serialized"
        );

        let disabled: MaterialFeatures =
            serde_json::from_value(json!({ "use_vertex_color": false })).unwrap();
        assert!(!disabled.use_vertex_color);
        let encoded = serde_json::to_value(&disabled).unwrap();
        assert_eq!(encoded["use_vertex_color"], json!(false));
        let roundtrip: MaterialFeatures = serde_json::from_value(encoded).unwrap();
        assert_eq!(roundtrip, disabled);

        let valid_doc = json!({
            "color": [0.8, 0.8, 0.8],
            "roughness": 0.5,
            "metallic": 0.0,
            "use_vertex_color": false
        });
        assert!(validate_material(&valid_doc, "/material").is_empty());

        for bad in [json!(1), json!("false"), json!(null)] {
            let mut doc = valid_doc.clone();
            doc["use_vertex_color"] = bad;
            let diags = validate_material(&doc, "/material");
            assert!(
                diags.iter().any(|d| d.path == "/material/use_vertex_color"),
                "expected diagnostic on /material/use_vertex_color, got {diags:?}"
            );
        }
    }

    #[test]
    fn wave17_material_translucency_transmission_and_ior_defaults_roundtrip_and_bounds() {
        let legacy: MaterialFeatures = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.translucency, 0.0);
        assert_eq!(legacy.transmission, 0.0);
        assert_eq!(legacy.ior, DEFAULT_IOR);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("translucency").is_none());
        assert!(serialized.get("transmission").is_none());
        assert!(serialized.get("ior").is_none());

        let glass: MaterialFeatures = serde_json::from_value(json!({
            "translucency": 0.65,
            "transmission": 0.9,
            "ior": 1.333
        }))
        .unwrap();
        assert_eq!(glass.translucency, 0.65);
        assert_eq!(glass.transmission, 0.9);
        assert_eq!(glass.ior, 1.333);
        let encoded = serde_json::to_value(&glass).unwrap();
        assert_eq!(encoded["translucency"], json!(0.65_f32));
        assert_eq!(encoded["transmission"], json!(0.9_f32));
        assert_eq!(encoded["ior"], json!(1.333_f32));
        let roundtrip: MaterialFeatures = serde_json::from_value(encoded).unwrap();
        assert_eq!(roundtrip, glass);

        let valid_doc = json!({
            "color": [0.85, 0.95, 1.0],
            "roughness": 0.05,
            "metallic": 0.0,
            "translucency": 0.5,
            "transmission": 0.9,
            "ior": 1.5
        });
        assert!(validate_material(&valid_doc, "/material").is_empty());

        for field in ["translucency", "transmission"] {
            for bad in [json!(-0.01), json!(1.01), json!("thin")] {
                let mut doc = valid_doc.clone();
                doc[field] = bad;
                let diags = validate_material(&doc, "/material");
                assert!(
                    diags.iter().any(|d| d.path == format!("/material/{field}")),
                    "expected diagnostic on /material/{field}, got {diags:?}"
                );
            }
        }
        for bad in [json!(0.99), json!(2.51), json!("diamond")] {
            let mut doc = valid_doc.clone();
            doc["ior"] = bad;
            let diags = validate_material(&doc, "/material");
            assert!(
                diags.iter().any(|d| d.path == "/material/ior"),
                "expected diagnostic on /material/ior, got {diags:?}"
            );
        }
    }
}
