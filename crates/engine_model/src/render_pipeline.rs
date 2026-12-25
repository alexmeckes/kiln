//! Portable render configuration. These authored values describe presentation;
//! they never select a simulation camera or change entity activity/physics.
mod authored_validation;
mod post_process;
mod registration;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_environment;
mod views;

use crate::pixel_mode::{PixelSettings, validate_pixel_rect};
use authored_validation::validate_authored_numbers;
pub use post_process::{
    BloomSettings, ContactShadowSettings, DofSettings, PostProcessSettings, SsaoSettings,
};
pub(crate) use registration::register;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
pub use views::{RenderView, RenderViewCamera, ViewProjection};

pub const MAX_RENDER_VIEWS: usize = 4;
pub const MAX_RENDER_VIEW_PIXELS: u64 = 4_194_304;
pub const MAX_SURFACE_PARAMETERS: usize = 16;
pub const MAX_POST_EFFECTS: usize = 4;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDefinition {
    pub program: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
}
impl SurfaceDefinition {
    pub fn validate(&self) -> Result<(), String> {
        validate_surface_fields(
            &self.program,
            self.parameters.len(),
            self.parameters
                .iter()
                .map(|(name, value)| (name.as_str(), value)),
        )
    }
}

fn validate_surface_fields<'a>(
    program: &str,
    count: usize,
    parameters: impl IntoIterator<Item = (&'a str, &'a Value)>,
) -> Result<(), String> {
    if program.len() != 64
        || !program
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Surface program requires a lowercase SHA256 material-program asset ID".into());
    }
    if count > MAX_SURFACE_PARAMETERS {
        return Err("A surface allows at most 16 parameter overrides".into());
    }
    for (name, value) in parameters {
        if !parameter_name(name) || !parameter_value(value) {
            return Err(format!(
                "Parameter {name} requires an ASCII identifier and finite scalar or vec2/3/4 within +/-10000"
            ));
        }
    }
    Ok(())
}

/// The ordinary JSON shape needs no owned strings, maps or cloned parameter
/// arrays to validate. Keep serde as the authority for malformed object shapes
/// so unknown fields, missing fields and type errors retain their exact messages.
fn validate_surface_value(value: &Value) -> Result<(), String> {
    if let Some(object) = value.as_object() {
        let mut program: Option<&str> = None;
        let mut parameters: Option<&serde_json::Map<String, Value>> = None;
        let mut known_shape = true;
        for (key, val) in object {
            match key.as_str() {
                "program" => match val.as_str() {
                    Some(s) => program = Some(s),
                    None => {
                        known_shape = false;
                        break;
                    }
                },
                "parameters" => match val.as_object() {
                    Some(map) => parameters = Some(map),
                    None => {
                        known_shape = false;
                        break;
                    }
                },
                _ => {
                    known_shape = false;
                    break;
                }
            }
        }
        if known_shape && let Some(program) = program {
            return validate_surface_fields(
                program,
                parameters.map_or(0, serde_json::Map::len),
                parameters
                    .into_iter()
                    .flat_map(|map| map.iter().map(|(key, value)| (key.as_str(), value))),
            );
        }
    }
    SurfaceDefinition::deserialize(value)
        .map_err(|error| error.to_string())?
        .validate()
}
fn parameter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn parameter_value(value: &Value) -> bool {
    let scalar = |v: &Value| {
        v.as_f64()
            .is_some_and(|f| f.is_finite() && f.abs() <= 10000.)
    };
    scalar(value)
        || value
            .as_array()
            .is_some_and(|a| (2..=4).contains(&a.len()) && a.iter().all(scalar))
}

fn is_zero_f32(value: &f32) -> bool {
    *value == 0.
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn default_msaa() -> u32 {
    1
}
fn is_msaa_off(value: &u32) -> bool {
    *value == 1
}
fn bounded(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HdrMode {
    Off,
    #[default]
    Auto,
    Required,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransparencyMode {
    #[default]
    Sorted,
    Weighted,
}
/// Optional height-based exponential fog modulation and sun-aligned aerial-perspective
/// in-scattering. Zero values preserve uniform distance fog identically.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FogSettings {
    /// Exponential vertical falloff rate above `base_height` (`0..=2`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub height_falloff: f32,
    /// World-space Y reference altitude for height fog (`-10000..=10000`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub base_height: f32,
    /// Directional Mie-like forward sun in-scattering into fog (`0..=2`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub sun_scatter: f32,
    /// Camera-space distance before exponential fog begins (`0..=10000`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub start_distance: f32,
}
impl FogSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.height_falloff, 0., 2.)
            || !bounded(self.base_height, -10000., 10000.)
            || !bounded(self.sun_scatter, 0., 2.)
            || !bounded(self.start_distance, 0., 10000.)
        {
            return Err(
                "Fog settings require height_falloff 0..2, base_height -10000..10000, sun_scatter 0..2, and start_distance 0..10000"
                    .into(),
            );
        }
        Ok(())
    }
}
const DEFAULT_CLOUD_DENSITY: f32 = 0.75;
fn is_default_cloud_density(value: &f32) -> bool {
    *value == DEFAULT_CLOUD_DENSITY
}
/// Procedural 3D sky dome rendered at far depth (`z = 1.0`) and synced with analytic IBL specular.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkySettings {
    pub enabled: bool,
    /// Linear RGB color at the top zenith (`[0, 1]`, default `[0.12, 0.30, 0.68]`).
    pub zenith_color: [f32; 3],
    /// Linear RGB color at the horizon band (`[0, 1]`, default `[0.58, 0.76, 0.94]`).
    pub horizon_color: [f32; 3],
    /// Linear RGB color for the lower ground hemisphere (`[0, 1]`, default `[0.18, 0.16, 0.14]`).
    pub ground_color: [f32; 3],
    /// Sun disc angular radius in degrees (`0..=15`, default `1.5`).
    pub sun_disc_size: f32,
    /// Sun disc radiance multiplier (`0..=20`, default `4.0`; HDR values `> 1` bloom cleanly).
    pub sun_disc_intensity: f32,
    /// Procedural upper-hemisphere cloud coverage (`0..=1`, default `0`; `0` disables clouds).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub cloud_coverage: f32,
    /// Procedural cloud opacity/density multiplier (`0..=2`, default `0.75`).
    #[serde(skip_serializing_if = "is_default_cloud_density")]
    pub cloud_density: f32,
    /// Procedural cloud horizontal drift speed driven by presentation time (`0..=2`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub cloud_speed: f32,
    /// Procedural upper-hemisphere starfield intensity (`0..=4`, default `0`; `0` disables stars).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub star_intensity: f32,
}
impl Default for SkySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            zenith_color: [0.12, 0.30, 0.68],
            horizon_color: [0.58, 0.76, 0.94],
            ground_color: [0.18, 0.16, 0.14],
            sun_disc_size: 1.5,
            sun_disc_intensity: 4.0,
            cloud_coverage: 0.0,
            cloud_density: DEFAULT_CLOUD_DENSITY,
            cloud_speed: 0.0,
            star_intensity: 0.0,
        }
    }
}
impl SkySettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.zenith_color.iter().any(|v| !bounded(*v, 0., 1.))
            || self.horizon_color.iter().any(|v| !bounded(*v, 0., 1.))
            || self.ground_color.iter().any(|v| !bounded(*v, 0., 1.))
            || !bounded(self.sun_disc_size, 0., 15.)
            || !bounded(self.sun_disc_intensity, 0., 20.)
            || !bounded(self.cloud_coverage, 0., 1.)
            || !bounded(self.cloud_density, 0., 2.)
            || !bounded(self.cloud_speed, 0., 2.)
            || !bounded(self.star_intensity, 0., 4.)
        {
            return Err("Sky settings require linear zenith/horizon/ground RGB in 0..1, sun_disc_size 0..15, sun_disc_intensity 0..20, cloud_coverage 0..1, cloud_density 0..2, cloud_speed 0..2, and star_intensity 0..4".into());
        }
        Ok(())
    }
}
/// Scene-wide presentation lighting. Clear color uses sRGB; lighting/fog use linear RGB.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentSettings {
    pub light_direction: [f64; 3],
    pub light_color: [f64; 3],
    pub ambient: [f64; 3],
    pub fog_color: [f64; 3],
    pub clear_color: [f64; 3],
    pub exposure: f64,
    pub fog_density: f64,
    /// Height-based exponential fog modulation; omitted when default (all zero).
    #[serde(skip_serializing_if = "FogSettings::is_default")]
    pub fog: FogSettings,
    /// Procedural 3D sky dome; omitted when default (`enabled: false`).
    #[serde(skip_serializing_if = "SkySettings::is_default")]
    pub sky: SkySettings,
    /// Analytic sky/ground hemisphere IBL specular reflection intensity (`0..=4`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub ibl_specular: f32,
    /// Sky-to-ground hemisphere diffuse ambient GI bounce blend (`0..=1`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub hemisphere_ambient: f32,
    /// Screen-space geometric specular anti-aliasing strength (`0..=1`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub specular_aa: f32,
    /// Near-ground ambient contact shadow attenuation strength (`0..=1`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub contact_shadow: f32,
    /// Stylized Fresnel ambient silhouette edge glow strength on non-splatmap PBR meshes (`0..=1`, default `0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub edge_glow: f32,
    pub shadows: bool,
    /// Authored stable shadow box; absent keeps the per-frame scene refit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<crate::ShadowSettings>,
}
impl Default for EnvironmentSettings {
    fn default() -> Self {
        Self {
            light_direction: [-0.5, 0.8, 0.35],
            light_color: [4.8, 4.5, 4.1],
            ambient: [0.25, 0.3, 0.38],
            fog_color: [0.08, 0.12, 0.18],
            clear_color: [0.04, 0.055, 0.08],
            exposure: 1.,
            fog_density: 0.003,
            fog: FogSettings::default(),
            sky: SkySettings::default(),
            ibl_specular: 0.,
            hemisphere_ambient: 0.,
            specular_aa: 0.,
            contact_shadow: 0.,
            edge_glow: 0.,
            shadows: true,
            shadow: None,
        }
    }
}
impl EnvironmentSettings {
    pub fn validate(&self) -> Result<(), String> {
        let bounded_f64 = |v: &[f64], low: f64, high: f64| {
            v.iter().all(|x| x.is_finite() && (low..=high).contains(x))
        };
        if !bounded_f64(&self.light_direction, -1., 1.)
            || self.light_direction.iter().map(|x| x * x).sum::<f64>() < 0.000001
            || !bounded_f64(&self.light_color, 0., 100.)
            || !bounded_f64(&self.ambient, 0., 100.)
            || !bounded_f64(&self.fog_color, 0., 1.)
            || !bounded_f64(&self.clear_color, 0., 1.)
            || !bounded_f64(&[self.exposure], 0.01, 20.)
            || !bounded_f64(&[self.fog_density], 0., 1.)
            || !bounded(self.ibl_specular, 0., 4.)
            || !bounded(self.hemisphere_ambient, 0., 1.)
            || !bounded(self.specular_aa, 0., 1.)
            || !bounded(self.contact_shadow, 0., 1.)
            || !bounded(self.edge_glow, 0., 1.)
        {
            return Err("Environment requires nonzero direction in -1..1, linear light/ambient 0..100, fog and sRGB clear RGB 0..1, exposure 0.01..20, fog density 0..1, ibl_specular 0..4, hemisphere_ambient 0..1, specular_aa 0..1, contact_shadow 0..1, and edge_glow 0..1".into());
        }
        self.fog.validate()?;
        self.sky.validate()?;
        if let Some(shadow) = &self.shadow {
            shadow.validate()?;
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RenderPipeline {
    pub hdr: HdrMode,
    /// Opt-in hardware multisample anti-aliasing sample count (`1` = off, `4` = 4x MSAA).
    #[serde(default = "default_msaa", skip_serializing_if = "is_msaa_off")]
    pub msaa: u32,
    /// Primary world resolution; omitted preserves full-surface rendering.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<crate::RenderResolution>,
    /// None preserves the host/editor environment.
    pub environment: Option<EnvironmentSettings>,
    pub transparency: TransparencyMode,
    pub post: PostProcessSettings,
    /// Pixel presentation (docs/pixel-presentation.md); absent means pixel mode off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel: Option<PixelSettings>,
    /// Additional fixed-resolution targets, composited over the primary view.
    pub views: Vec<RenderView>,
}
impl Default for RenderPipeline {
    fn default() -> Self {
        Self {
            hdr: HdrMode::default(),
            msaa: default_msaa(),
            resolution: None,
            environment: None,
            transparency: TransparencyMode::default(),
            post: PostProcessSettings::default(),
            pixel: None,
            views: Vec::new(),
        }
    }
}
impl RenderPipeline {
    /// Validate authored numeric bounds before narrowing JSON numbers to f32.
    /// Renderer configuration and scene admission share this decoder.
    pub fn parse_value(value: Value) -> Result<Self, String> {
        Self::parse_value_ref(&value)
    }

    pub(crate) fn parse_value_ref(value: &Value) -> Result<Self, String> {
        validate_authored_numbers(value)?;
        let config = Self::deserialize(value).map_err(|error| error.to_string())?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.post.validate()?;
        if self.msaa != 1 && self.msaa != 4 {
            return Err("Render pipeline msaa must be 1 or 4".into());
        }
        if self.pixel.is_some() && self.resolution.is_some() {
            return Err("Choose either pixel mode or independent resolution, not both".into());
        }
        if let Some(resolution) = &self.resolution {
            resolution.validate()?;
        }
        if let Some(environment) = &self.environment {
            environment.validate()?;
        }
        if let Some(pixel) = &self.pixel {
            pixel.validate()?;
            if self.msaa != 1 {
                return Err("Pixel mode requires msaa 1".into());
            }
            if self.post.fxaa {
                return Err("Pixel mode requires post.fxaa false".into());
            }
        }
        if self.transparency == TransparencyMode::Weighted && self.msaa != 1 {
            return Err("Weighted transparency requires msaa 1".into());
        }
        if self.hdr == HdrMode::Off && self.post.bloom.enabled {
            return Err("Bloom requires hdr auto or required; auto fallback must be reported by the renderer".into());
        }
        if self.views.len() > MAX_RENDER_VIEWS {
            return Err("At most four additional render views are supported".into());
        }
        let mut names = BTreeSet::new();
        let mut pixels = 0u64;
        for view in &self.views {
            view.validate()?;
            if let Some(rect) = view.pixel_rect {
                let pixel = self
                    .pixel
                    .as_ref()
                    .ok_or("pixel_rect requires the pixel block")?;
                validate_pixel_rect(rect, view.size, pixel.min_internal)
                    .map_err(|message| format!("View {}: {message}", view.id))?;
            }
            if !names.insert(&view.id) {
                return Err(format!("Duplicate render view {}", view.id));
            }
            pixels += u64::from(view.size[0]) * u64::from(view.size[1]);
        }
        if pixels > MAX_RENDER_VIEW_PIXELS {
            return Err("Additional render targets exceed 4194304 total pixels".into());
        }
        Ok(())
    }
}
