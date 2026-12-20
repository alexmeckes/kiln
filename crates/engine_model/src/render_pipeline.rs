//! Portable render configuration. These authored values describe presentation;
//! they never select a simulation camera or change entity activity/physics.
use crate::pixel_mode::{PIXEL_WORLD_SIZE_RANGE, PixelSettings, validate_pixel_rect};
use crate::render_lut::{LutPreset, LutSettings, ToneMapping};
use crate::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry, Diagnostic,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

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
        {
            return Err("Environment requires nonzero direction in -1..1, linear light/ambient 0..100, fog and sRGB clear RGB 0..1, exposure 0.01..20, fog density 0..1, ibl_specular 0..4, hemisphere_ambient 0..1, specular_aa 0..1, and contact_shadow 0..1".into());
        }
        self.fog.validate()?;
        self.sky.validate()?;
        if let Some(shadow) = &self.shadow {
            shadow.validate()?;
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RenderPipeline {
    pub hdr: HdrMode,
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
            if self.post.fxaa {
                return Err("Pixel mode requires post.fxaa false".into());
            }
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

fn validate_authored_numbers(value: &Value) -> Result<(), String> {
    if let Some(environment) = value.get("environment").filter(|v| !v.is_null()) {
        for (field, path, low, high) in [
            ("light_direction", "/environment/light_direction", -1., 1.),
            ("light_color", "/environment/light_color", 0., 100.),
            ("ambient", "/environment/ambient", 0., 100.),
            ("fog_color", "/environment/fog_color", 0., 1.),
            ("clear_color", "/environment/clear_color", 0., 1.),
        ] {
            if let Some(numbers) = environment.get(field).and_then(Value::as_array) {
                for number in numbers {
                    authored_number(Some(number), low, high, path)?;
                }
            }
        }
        if let Some(direction) = environment.get("light_direction").and_then(Value::as_array)
            && direction.len() == 3
            && direction.iter().all(Value::is_number)
            && direction
                .iter()
                .map(|value| value.as_f64().unwrap().powi(2))
                .sum::<f64>()
                < 0.000001
        {
            return Err("/environment/light_direction must have length at least 0.001".into());
        }
        authored_number(
            environment.get("exposure"),
            0.01,
            20.,
            "/environment/exposure",
        )?;
        authored_number(
            environment.get("fog_density"),
            0.,
            1.,
            "/environment/fog_density",
        )?;
        authored_number(
            environment.get("ibl_specular"),
            0.,
            4.,
            "/environment/ibl_specular",
        )?;
        authored_number(
            environment.get("hemisphere_ambient"),
            0.,
            1.,
            "/environment/hemisphere_ambient",
        )?;
        authored_number(
            environment.get("specular_aa"),
            0.,
            1.,
            "/environment/specular_aa",
        )?;
        authored_number(
            environment.get("contact_shadow"),
            0.,
            1.,
            "/environment/contact_shadow",
        )?;
        if let Some(fog) = environment.get("fog") {
            authored_number(
                fog.get("height_falloff"),
                0.,
                2.,
                "/environment/fog/height_falloff",
            )?;
            authored_number(
                fog.get("base_height"),
                -10000.,
                10000.,
                "/environment/fog/base_height",
            )?;
            authored_number(
                fog.get("sun_scatter"),
                0.,
                2.,
                "/environment/fog/sun_scatter",
            )?;
            authored_number(
                fog.get("start_distance"),
                0.,
                10000.,
                "/environment/fog/start_distance",
            )?;
        }
        if let Some(sky) = environment.get("sky") {
            for (field, path) in [
                ("zenith_color", "/environment/sky/zenith_color"),
                ("horizon_color", "/environment/sky/horizon_color"),
                ("ground_color", "/environment/sky/ground_color"),
            ] {
                if let Some(numbers) = sky.get(field).and_then(Value::as_array) {
                    for number in numbers {
                        authored_number(Some(number), 0., 1., path)?;
                    }
                }
            }
            authored_number(
                sky.get("sun_disc_size"),
                0.,
                15.,
                "/environment/sky/sun_disc_size",
            )?;
            authored_number(
                sky.get("sun_disc_intensity"),
                0.,
                20.,
                "/environment/sky/sun_disc_intensity",
            )?;
            authored_number(
                sky.get("cloud_coverage"),
                0.,
                1.,
                "/environment/sky/cloud_coverage",
            )?;
            authored_number(
                sky.get("cloud_density"),
                0.,
                2.,
                "/environment/sky/cloud_density",
            )?;
            authored_number(
                sky.get("cloud_speed"),
                0.,
                2.,
                "/environment/sky/cloud_speed",
            )?;
            authored_number(
                sky.get("star_intensity"),
                0.,
                4.,
                "/environment/sky/star_intensity",
            )?;
        }
        if let Some(shadow) = environment.get("shadow") {
            authored_number(
                shadow.get("pcf_radius"),
                0.,
                4.,
                "/environment/shadow/pcf_radius",
            )?;
            authored_number(
                shadow.get("cascades"),
                1.,
                2.,
                "/environment/shadow/cascades",
            )?;
            authored_number(
                shadow.get("cascade_split"),
                0.1,
                0.9,
                "/environment/shadow/cascade_split",
            )?;
            authored_number(
                shadow.get("cascade_blend"),
                0.,
                0.5,
                "/environment/shadow/cascade_blend",
            )?;
            if let Some(bounds) = shadow.get("bounds") {
                if let Some(center) = bounds.get("center").and_then(Value::as_array) {
                    for number in center {
                        authored_number(
                            Some(number),
                            -crate::SHADOW_CENTER_LIMIT,
                            crate::SHADOW_CENTER_LIMIT,
                            "/environment/shadow/bounds/center",
                        )?;
                    }
                }
                authored_number(
                    bounds.get("radius"),
                    crate::SHADOW_RADIUS_RANGE.0,
                    crate::SHADOW_RADIUS_RANGE.1,
                    "/environment/shadow/bounds/radius",
                )?;
            }
        }
    }
    if let Some(post) = value.get("post") {
        authored_number(post.get("exposure"), 0., 16., "/post/exposure")?;
        authored_number(post.get("saturation"), 0., 4., "/post/saturation")?;
        authored_number(post.get("contrast"), 0., 4., "/post/contrast")?;
        authored_number(post.get("vignette"), 0., 1., "/post/vignette")?;
        authored_number(
            post.get("chromatic_aberration"),
            0.,
            1.,
            "/post/chromatic_aberration",
        )?;
        authored_number(post.get("film_grain"), 0., 1., "/post/film_grain")?;
        authored_number(post.get("crt_scanlines"), 0., 1., "/post/crt_scanlines")?;
        authored_number(post.get("sharpen"), 0., 1., "/post/sharpen")?;
        if let Some(bloom) = post.get("bloom") {
            authored_number(bloom.get("strength"), 0., 4., "/post/bloom/strength")?;
            authored_number(bloom.get("threshold"), 0., 64., "/post/bloom/threshold")?;
            authored_number(bloom.get("radius"), 0.5, 8., "/post/bloom/radius")?;
            authored_number(bloom.get("knee"), 0., 1., "/post/bloom/knee")?;
        }
        if let Some(ssao) = post.get("ssao") {
            authored_number(ssao.get("radius"), 0.05, 4., "/post/ssao/radius")?;
            authored_number(ssao.get("bias"), 0., 0.5, "/post/ssao/bias")?;
            authored_number(ssao.get("intensity"), 0., 2., "/post/ssao/intensity")?;
        }
        if let Some(lut) = post.get("lut") {
            authored_number(lut.get("blend"), 0., 1., "/post/lut/blend")?;
        }
        if let Some(tint) = post.get("tint").and_then(Value::as_array) {
            for number in tint {
                authored_number(Some(number), 0., 4., "/post/tint")?;
            }
        }
    }
    if let Some(pixel) = value.get("pixel").filter(|v| !v.is_null()) {
        authored_number(
            pixel.get("pixel_world_size"),
            PIXEL_WORLD_SIZE_RANGE.0,
            PIXEL_WORLD_SIZE_RANGE.1,
            "/pixel/pixel_world_size",
        )?;
        if let Some(backdrop) = pixel.get("backdrop").and_then(Value::as_array) {
            for number in backdrop {
                authored_number(Some(number), 0., 1., "/pixel/backdrop")?;
            }
        }
        if let Some(outlines) = pixel.get("outlines") {
            for (field, path, high) in [
                ("depth_threshold", "/pixel/outlines/depth_threshold", 100.),
                ("depth_slope", "/pixel/outlines/depth_slope", 1.),
                ("normal_threshold", "/pixel/outlines/normal_threshold", 2.),
            ] {
                authored_number(outlines.get(field), 0., high, path)?;
            }
        }
    }
    if let Some(views) = value.get("views").and_then(Value::as_array) {
        for (index, view) in views.iter().enumerate() {
            authored_number_lazy(view.get("opacity"), 0., 1., || {
                format!("/views/{index}/opacity")
            })?;
            if let Some(rect) = view.get("rect").and_then(Value::as_array) {
                for number in rect {
                    authored_number_lazy(Some(number), 0., 1., || format!("/views/{index}/rect"))?;
                }
                if rect.len() == 4
                    && (rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() > 1.
                        || rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() > 1.)
                {
                    return Err(format!(
                        "/views/{index}/rect exceeds the normalized view bounds"
                    ));
                }
            }
            if let Some(camera) = view.get("camera") {
                for (field, low, high) in [
                    ("yaw", -100000., 100000.),
                    ("pitch", -1.54, 1.54),
                    ("distance", 0.1, 1800.),
                    ("ortho_height", 0.1, 4000.),
                    ("fov_y", 0.1, 2.5),
                    ("near", 0.001, 10.),
                    ("far", 0.001, 100000.),
                ] {
                    authored_number_lazy(camera.get(field), low, high, || {
                        format!("/views/{index}/camera/{field}")
                    })?;
                }
                if let Some(target) = camera.get("target").and_then(Value::as_array) {
                    for number in target {
                        authored_number_lazy(Some(number), -100000., 100000., || {
                            format!("/views/{index}/camera/target")
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn authored_number_lazy(
    value: Option<&Value>,
    low: f64,
    high: f64,
    path: impl FnOnce() -> String,
) -> Result<(), String> {
    if value.is_some_and(|value| {
        !value
            .as_f64()
            .is_some_and(|number| number.is_finite() && (low..=high).contains(&number))
    }) {
        return Err(format!(
            "{} requires a finite authored number within {low}..{high}",
            path()
        ));
    }
    Ok(())
}

fn authored_number(value: Option<&Value>, low: f64, high: f64, path: &str) -> Result<(), String> {
    if value.is_some_and(|value| {
        !value
            .as_f64()
            .is_some_and(|number| number.is_finite() && (low..=high).contains(&number))
    }) {
        return Err(format!(
            "{path} requires a finite authored number within {low}..{high}"
        ));
    }
    Ok(())
}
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
fn is_zero_f32(value: &f32) -> bool {
    *value == 0.
}
fn is_false(value: &bool) -> bool {
    !*value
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
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ViewProjection {
    #[default]
    #[serde(rename = "perspective")]
    Perspective,
    #[serde(rename = "orthographic")]
    Orthographic,
    #[serde(rename = "2d")]
    Flat2d,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RenderViewCamera {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub ortho_height: f32,
    pub projection: ViewProjection,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}
impl Default for RenderViewCamera {
    fn default() -> Self {
        Self {
            target: [0.; 3],
            yaw: 0.62,
            pitch: 0.65,
            distance: 28.,
            ortho_height: 22.,
            projection: ViewProjection::Perspective,
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.05,
            far: 4000.,
        }
    }
}
impl RenderViewCamera {
    pub fn validate(&self) -> Result<(), String> {
        if self.target.iter().any(|v| !bounded(*v, -100000., 100000.))
            || !bounded(self.yaw, -100000., 100000.)
            || !bounded(self.pitch, -1.54, 1.54)
            || !bounded(self.distance, 0.1, 1800.)
            || !bounded(self.ortho_height, 0.1, 4000.)
            || !bounded(self.fov_y, 0.1, 2.5)
            || !bounded(self.near, 0.001, 10.)
            || !bounded(self.far, 0.001, 100000.)
            || self.far <= self.near
        {
            return Err("Secondary camera values exceed portable camera bounds".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderView {
    pub id: String,
    pub size: [u32; 2],
    #[serde(default)]
    pub camera: RenderViewCamera,
    /// Top-left normalized composition rectangle [x,y,width,height], drawn over the
    /// composed surface. Exactly one of `rect` and `pixel_rect` is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<[f32; 4]>,
    /// Integer rectangle [x,y,width,height] in internal pixels from the top left of the
    /// visible internal image (pixel mode only): composited before upscaling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_rect: Option<[u32; 4]>,
    #[serde(default)]
    pub order: i32,
    #[serde(default = "one")]
    pub opacity: f32,
}
fn one() -> f32 {
    1.
}
fn bounded(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}
impl RenderView {
    pub fn validate(&self) -> Result<(), String> {
        let rect_ok = self.rect.is_none_or(|rect| {
            rect.iter().all(|v| bounded(*v, 0., 1.))
                && rect[2] > 0.
                && rect[3] > 0.
                && rect[0] + rect[2] <= 1.
                && rect[1] + rect[3] <= 1.
        });
        if !parameter_name(&self.id)
            || self.id == "primary"
            || self.size.iter().any(|n| !(16..=2048).contains(n))
            || !rect_ok
            || !(-1024..=1024).contains(&self.order)
            || !bounded(self.opacity, 0., 1.)
        {
            return Err("View needs a unique ASCII name other than primary, dimensions 16..2048, an in-bounds normalized xywh rectangle, order +/-1024 and opacity 0..1".into());
        }
        if self.rect.is_some() == self.pixel_rect.is_some() {
            return Err(format!(
                "View {} needs exactly one of rect and pixel_rect",
                self.id
            ));
        }
        self.camera.validate()
    }
}

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<SurfaceDefinition>("engine.surface@1", json!({
        "description":"Portable authored material asset with typed scalar/vec2/vec3/vec4 overrides. Optional bounded vertex hooks support static meshes/primitives; fragments also support sprites/tiles, CPU particle quads and standalone/attached trails through the emitter owner. Effect geometry rejects vertex hooks, mesh particles and compute particles. Program-specific names and types validate with the immutable asset. Simulation and collision remain unchanged.",
        "fields":{"program":{"type":"string","format":"sha256","asset_kind":"material_program"},"parameters":{"type":"object","default":{},"max_properties":16,"values":"finite scalar or vec2/vec3/vec4 within +/-10000; names 1..32 ASCII identifiers"}}
    }), SurfaceDefinition::validate).expect("unique surface contract");
    registry.set_borrowed_validator("engine.surface@1", |value, path| {
        validate_surface_value(value)
            .err()
            .map(|message| Diagnostic::new("invalid_component", path, message))
            .into_iter()
            .collect()
    });
    registry.register_raw("engine.render_pipeline@1", json!({
        "description":"Read-only rendering configuration: primary scene plus up to four explicit offscreen camera views. Targets compose by (order,id); engine.view_texture@1 can sample their output as base color in the primary view. Consumers are excluded from all secondary views; no recursive feedback. Adapter HDR fallback is observable, never a simulation change.",
        "fields":{"resolution":{"description":"Optional primary world target policy; UI and secondary view composition remain full-surface. Omission preserves legacy rendering.","size":"optional integer [width,height], each 16..4096; requires scale 1","scale":"0.125..1 default 1; multiplies surface dimensions when size is absent","filter":"linear (default) or nearest","fit":"stretch (default), contain or integer; contain/integer require size; integer falls back to contain below 1x","backdrop":"sRGB float3 0..1 default [0,0,0]; letterbox fill","overscan":"integer 0..4 default 0; extra internal texels on each side, excluded from visible dimensions and included in target budgets","subpixel_compensation":"bool default false; requires snap_camera and overscan >=1; compensate the supported primary camera residual during composition without changing simulation","snap_camera":"bool default false; snap primary orthographic/2d presentation camera in its view plane to internal-pixel world steps; perspective unsupported and unchanged, reported by viewport mapping; does not snap objects"},"environment":"optional {light_direction:nonzero float3 -1..1,light_color:linear float3 0..100,ambient:linear float3 0..100,fog_color:linear float3 0..1,clear_color:sRGB float3 0..1,exposure:0.01..20,fog_density:0..1,fog:optional {height_falloff:0..2 default 0,base_height:-10000..10000 default 0,sun_scatter:0..2 default 0 directional Mie-like forward sun in-scattering,start_distance:0..10000 default 0 camera distance before exponential fog begins},sky:optional {enabled:bool default false,zenith_color:linear float3 0..1 default [0.12,0.3,0.68],horizon_color:linear float3 0..1 default [0.58,0.76,0.94],ground_color:linear float3 0..1 default [0.18,0.16,0.14],sun_disc_size:0..15 default 1.5,sun_disc_intensity:0..20 default 4,cloud_coverage:0..1 default 0,cloud_density:0..2 default 0.75,cloud_speed:0..2 default 0,star_intensity:0..4 default 0} procedural 3D sky dome synced with ibl_specular,ibl_specular:0..4 default 0 analytic sky/ground hemisphere Fresnel specular reflection,hemisphere_ambient:0..1 default 0 sky-to-ground hemisphere diffuse GI bounce blend,specular_aa:0..1 default 0 Kaplanyan/Toksvig geometric specular anti-aliasing,contact_shadow:0..1 default 0 near-ground ambient contact shadow attenuation,shadows:bool,shadow:optional {bounds:{center:float3 within +-10000 metres,radius:0.1..1000 metres},map_size:512|1024|2048 part of the allocation key,snap:bool default true,pcf_radius:0..4 default 1 soft PCF filter radius,cascades:1|2 default 1 directional shadow cascade count,cascade_split:0.1..0.9 default 0.35 near-cascade radius fraction,cascade_blend:0..0.5 default 0.1 smooth cascade transition band} a fixed light-space box centred on bounds.center whose light-space translation snaps to shadow texels (2*radius/map_size); absent keeps the per-frame scene refit and the 2048 map}; defaults match host environment","transparency":{"enum":["sorted","weighted"],"default":"sorted","description":"Weighted OIT requires float blending, bounds transparent triangles to4096 and radiance to64; additive effects follow resolve."},"hdr":{"enum":["off","auto","required"],"default":"auto"},"post":{"effects":"ordered array, at most4 {program:material_program SHA-256 with domain post, parameters:typed overrides}; preceding linear color and original normalized opaque depth, before tone/UI; omission preserves rendering","tone_mapping":"aces|agx|reinhard|none default aces; agx smoothly desaturates bright HDR highlights; reinhard applies c/(1+c); none is clamp(color*exposure*tint) with saturation and contrast in the usual order, no curve","exposure":"0..16 default1","bloom":"{enabled:false,strength:0..4 default0.25,threshold:0..64 default1,radius:0.5..8 default2,knee:0..1 default0 soft-knee transition}","ssao":"{enabled:false,radius:0.05..4 default0.5,bias:0..0.5 default0.025,intensity:0..2 default1}; portable packed-depth horizon SSAO","saturation":"0..4 default1","contrast":"0..4 default1","tint":"float3 0..4 default[1,1,1]","fxaa":"bool defaultfalse","vignette":"0..1 default0; smooth radial edge darkening","chromatic_aberration":"0..1 default0; radial RGB edge channel split","film_grain":"0..1 default0; deterministic UV+time luma grain","crt_scanlines":"0..1 default0; horizontal scanline modulation","sharpen":"0..1 default0; 5-tap Contrast-Adaptive Sharpening (CAS-lite)","dither":"bool defaultfalse; 8-bit IGN triangular-PDF sRGB debanding","lut_preset":"none|cinematic_warm|cool_noir|vibrant_arcade|golden_hour|crisp_daylight default none; built-in procedural 16^3 sRGB colour-grading LUT preset (mutually exclusive with post.lut)","lut":"optional {texture:sha256 texture asset of an N*N by N PNG strip,size:16|32,filter:nearest|linear default nearest,blend_to:optional sha256 texture of a second strip,blend:0..1 default0 and needs blend_to,blend_mode:dither|mix default dither}; the strip texel for sRGB channel indices (r,g,b) is x=b*N+r,y=g with row0 at the top; applied after tone mapping on each view's display image; dither picks one strip per internal pixel by a 4x4 Bayer threshold with blend quantized to 1/16, so a palette both strips map into is preserved; mix interpolates; both textures are declared references even while dormant"},"views":"up to4 {id:ASCII identifier,size:[16..2048,16..2048],camera:{target,yaw,pitch,distance,ortho_height,projection,fov_y,near,far},rect:normalized xywh drawn over the composed surface,pixel_rect:[x,y,w,h] integer internal pixels composited before upscaling (needs pixel, w and h equal size, inside min_internal), exactly one of rect and pixel_rect,order:+/-1024 default0,opacity:0..1 default1}","pixel":"optional pixel mode {pixel_world_size:0.0001..100 metres per internal pixel required,min_internal:[64..1024,64..1024] required,max_internal:[64..1024,64..1024] required and at least min_internal,fallback:letterbox|sharp_bilinear default letterbox,backdrop:sRGB float3 0..1 default[0,0,0],overscan:integer 0..4 default1,snap_camera:bool defaulttrue,subpixel_compensation:bool defaulttrue and requires snap_camera and overscan>=1,outlines:{enabled:false,depth_threshold:0..100 default0.6,depth_slope:0..1 default0.0067,normal_threshold:0..2 default0.6,kernel:cross|square default cross}}; integer scale k, internal size and origin are device state reported by the renderer, not saved. Requires post.fxaa false"},
        "limits":{"additional_view_pixels":MAX_RENDER_VIEW_PIXELS,"additional_views":MAX_RENDER_VIEWS,"feedback":false}
    }), |value, path| {
        RenderPipeline::parse_value_ref(value).err().map(|message| Diagnostic::new("invalid_render_pipeline",path,message)).into_iter().collect()
    }).expect("unique render pipeline contract");
    // A LUT used only at night is still a dependency: validation and export list both strips.
    let lut = |field| {
        [
            AssetPathSegment::optional_field("post"),
            AssetPathSegment::optional_field("lut"),
            field,
        ]
    };
    registry
        .register_component_asset_references(
            "engine.render_pipeline@1",
            vec![
                AssetReferenceDeclaration::new(
                    AssetKind::MaterialProgram,
                    [
                        AssetPathSegment::optional_field("post"),
                        AssetPathSegment::optional_field("effects"),
                        AssetPathSegment::array_items(MAX_POST_EFFECTS as u32),
                        AssetPathSegment::field("program"),
                    ],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    lut(AssetPathSegment::field("texture")),
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    lut(AssetPathSegment::optional_field("blend_to")),
                ),
            ],
        )
        .expect("render pipeline asset references");
}

#[cfg(test)]
mod game_feel_postfx_tests {
    use super::*;

    #[test]
    fn post_game_feel_defaults_roundtrip_and_bounds() {
        let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.vignette, 0.0);
        assert_eq!(legacy.chromatic_aberration, 0.0);
        assert_eq!(legacy.film_grain, 0.0);
        assert_eq!(legacy.crt_scanlines, 0.0);
        assert!(legacy.validate().is_ok());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("vignette").is_none());
        assert!(serialized.get("chromatic_aberration").is_none());
        assert!(serialized.get("film_grain").is_none());
        assert!(serialized.get("crt_scanlines").is_none());

        let configured = RenderPipeline::parse_value(json!({
            "post": {
                "vignette": 0.65,
                "chromatic_aberration": 0.4,
                "film_grain": 0.25,
                "crt_scanlines": 0.8
            }
        }))
        .unwrap();
        assert_eq!(configured.post.vignette, 0.65);
        assert_eq!(configured.post.chromatic_aberration, 0.4);
        assert_eq!(configured.post.film_grain, 0.25);
        assert_eq!(configured.post.crt_scanlines, 0.8);
        let roundtrip: RenderPipeline =
            serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
        assert_eq!(roundtrip, configured);

        for field in [
            "vignette",
            "chromatic_aberration",
            "film_grain",
            "crt_scanlines",
        ] {
            for bad in [json!(-0.01), json!(1.01), json!("high")] {
                let err = RenderPipeline::parse_value(json!({"post": {field: bad}})).unwrap_err();
                assert!(
                    err.contains(&format!("/post/{field}")),
                    "expected path /post/{field} in error: {err}"
                );
            }
        }
        for bad in [
            PostProcessSettings {
                vignette: f32::NAN,
                ..Default::default()
            },
            PostProcessSettings {
                chromatic_aberration: 1.5,
                ..Default::default()
            },
            PostProcessSettings {
                film_grain: -0.1,
                ..Default::default()
            },
            PostProcessSettings {
                crt_scanlines: f32::INFINITY,
                ..Default::default()
            },
        ] {
            assert!(bad.validate().is_err(), "expected invalid post: {bad:?}");
        }
    }

    #[test]
    fn wave21_3d_fx_defaults_roundtrip_and_bounds() {
        // Legacy JSON omits ssao, fog, ibl_specular, and pcf_radius identically.
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        assert!(!legacy.post.ssao.enabled);
        assert_eq!(legacy.post.ssao.radius, 0.5);
        assert_eq!(legacy.post.ssao.bias, 0.025);
        assert_eq!(legacy.post.ssao.intensity, 1.0);
        let env = legacy.environment.as_ref().unwrap();
        assert_eq!(env.fog.height_falloff, 0.0);
        assert_eq!(env.fog.base_height, 0.0);
        assert_eq!(env.ibl_specular, 0.0);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized["post"].get("ssao").is_none());
        assert!(serialized["environment"].get("fog").is_none());
        assert!(serialized["environment"].get("ibl_specular").is_none());

        // Configured Wave 21 3D visuals round-trip cleanly.
        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "fog_density": 0.08,
                "fog": { "height_falloff": 0.45, "base_height": 1.25 },
                "ibl_specular": 1.5,
                "shadow": {
                    "bounds": { "center": [0, 0, 0], "radius": 12 },
                    "map_size": 1024,
                    "pcf_radius": 2.25
                }
            },
            "post": {
                "ssao": { "enabled": true, "radius": 0.8, "bias": 0.04, "intensity": 1.4 }
            }
        }))
        .unwrap();
        let cfg_env = configured.environment.as_ref().unwrap();
        assert_eq!(cfg_env.fog.height_falloff, 0.45);
        assert_eq!(cfg_env.fog.base_height, 1.25);
        assert_eq!(cfg_env.ibl_specular, 1.5);
        assert_eq!(cfg_env.shadow.unwrap().pcf_radius, 2.25);
        assert!(configured.post.ssao.enabled);
        assert_eq!(configured.post.ssao.radius, 0.8);
        assert_eq!(configured.post.ssao.bias, 0.04);
        assert_eq!(configured.post.ssao.intensity, 1.4);
        let roundtrip: RenderPipeline =
            serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
        assert_eq!(roundtrip, configured);

        // Bounds rejection for all authored pointers.
        for (doc, expected_path) in [
            (
                json!({"post": {"ssao": {"radius": 0.01}}}),
                "/post/ssao/radius",
            ),
            (
                json!({"post": {"ssao": {"radius": 4.5}}}),
                "/post/ssao/radius",
            ),
            (
                json!({"post": {"ssao": {"bias": -0.01}}}),
                "/post/ssao/bias",
            ),
            (json!({"post": {"ssao": {"bias": 0.6}}}), "/post/ssao/bias"),
            (
                json!({"post": {"ssao": {"intensity": -0.1}}}),
                "/post/ssao/intensity",
            ),
            (
                json!({"post": {"ssao": {"intensity": 2.5}}}),
                "/post/ssao/intensity",
            ),
            (
                json!({"environment": {"fog": {"height_falloff": -0.1}}}),
                "/environment/fog/height_falloff",
            ),
            (
                json!({"environment": {"fog": {"height_falloff": 2.5}}}),
                "/environment/fog/height_falloff",
            ),
            (
                json!({"environment": {"fog": {"base_height": 20000.0}}}),
                "/environment/fog/base_height",
            ),
            (
                json!({"environment": {"ibl_specular": -0.1}}),
                "/environment/ibl_specular",
            ),
            (
                json!({"environment": {"ibl_specular": 4.5}}),
                "/environment/ibl_specular",
            ),
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "pcf_radius": 5.0}}}),
                "/environment/shadow/pcf_radius",
            ),
        ] {
            let err = RenderPipeline::parse_value(doc).unwrap_err();
            assert!(
                err.contains(expected_path),
                "expected {expected_path} in error: {err}"
            );
        }
    }

    #[test]
    fn wave22_sky_settings_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let env = legacy.environment.as_ref().unwrap();
        assert!(!env.sky.enabled);
        assert_eq!(env.sky.zenith_color, [0.12, 0.30, 0.68]);
        assert_eq!(env.sky.horizon_color, [0.58, 0.76, 0.94]);
        assert_eq!(env.sky.ground_color, [0.18, 0.16, 0.14]);
        assert_eq!(env.sky.sun_disc_size, 1.5);
        assert_eq!(env.sky.sun_disc_intensity, 4.0);
        assert!(
            serde_json::to_value(&legacy).unwrap()["environment"]
                .get("sky")
                .is_none()
        );

        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "sky": {
                    "enabled": true,
                    "zenith_color": [0.05, 0.15, 0.45],
                    "horizon_color": [0.95, 0.55, 0.25],
                    "ground_color": [0.12, 0.1, 0.08],
                    "sun_disc_size": 3.0,
                    "sun_disc_intensity": 8.5
                }
            }
        }))
        .unwrap();
        let sky = configured.environment.as_ref().unwrap().sky;
        assert!(sky.enabled);
        assert_eq!(sky.zenith_color, [0.05, 0.15, 0.45]);
        assert_eq!(sky.horizon_color, [0.95, 0.55, 0.25]);
        assert_eq!(sky.ground_color, [0.12, 0.1, 0.08]);
        assert_eq!(sky.sun_disc_size, 3.0);
        assert_eq!(sky.sun_disc_intensity, 8.5);
        let roundtrip: RenderPipeline =
            serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
        assert_eq!(roundtrip, configured);

        for (doc, expected_path) in [
            (
                json!({"environment": {"sky": {"zenith_color": [1.2, 0.0, 0.0]}}}),
                "/environment/sky/zenith_color",
            ),
            (
                json!({"environment": {"sky": {"horizon_color": [-0.1, 0.5, 0.5]}}}),
                "/environment/sky/horizon_color",
            ),
            (
                json!({"environment": {"sky": {"ground_color": [0.2, 1.5, 0.2]}}}),
                "/environment/sky/ground_color",
            ),
            (
                json!({"environment": {"sky": {"sun_disc_size": -0.1}}}),
                "/environment/sky/sun_disc_size",
            ),
            (
                json!({"environment": {"sky": {"sun_disc_size": 16.0}}}),
                "/environment/sky/sun_disc_size",
            ),
            (
                json!({"environment": {"sky": {"sun_disc_intensity": -0.5}}}),
                "/environment/sky/sun_disc_intensity",
            ),
            (
                json!({"environment": {"sky": {"sun_disc_intensity": 25.0}}}),
                "/environment/sky/sun_disc_intensity",
            ),
        ] {
            let err = RenderPipeline::parse_value(doc).unwrap_err();
            assert!(
                err.contains(expected_path),
                "expected {expected_path} in error: {err}"
            );
        }
        assert!(
            SkySettings {
                sun_disc_size: f32::NAN,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn wave23_shadow_cascade_settings_defaults_roundtrip_and_bounds() {
        let base = RenderPipeline::parse_value(json!({
            "environment": {
                "shadow": {
                    "bounds": {"center": [0, 0, 0], "radius": 24},
                    "map_size": 1024
                }
            }
        }))
        .unwrap();
        let shadow = base.environment.as_ref().unwrap().shadow.unwrap();
        assert_eq!(shadow.cascades, 1);
        assert_eq!(shadow.cascade_split, 0.35);
        assert_eq!(shadow.cascade_blend, 0.1);
        let serialized = serde_json::to_value(&base).unwrap();
        let shadow_json = &serialized["environment"]["shadow"];
        assert!(shadow_json.get("cascades").is_none());
        assert!(shadow_json.get("cascade_split").is_none());
        assert!(shadow_json.get("cascade_blend").is_none());

        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "shadow": {
                    "bounds": {"center": [2, 0, -4], "radius": 32},
                    "map_size": 1024,
                    "cascades": 2,
                    "cascade_split": 0.45,
                    "cascade_blend": 0.2
                }
            }
        }))
        .unwrap();
        let cfg_shadow = configured.environment.as_ref().unwrap().shadow.unwrap();
        assert_eq!(cfg_shadow.cascades, 2);
        assert_eq!(cfg_shadow.cascade_split, 0.45);
        assert_eq!(cfg_shadow.cascade_blend, 0.2);
        let roundtrip: RenderPipeline =
            serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
        assert_eq!(roundtrip, configured);

        for (doc, expected_path) in [
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascades": 0}}}),
                "/environment/shadow/cascades",
            ),
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascades": 3}}}),
                "/environment/shadow/cascades",
            ),
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_split": 0.05}}}),
                "/environment/shadow/cascade_split",
            ),
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_split": 0.95}}}),
                "/environment/shadow/cascade_split",
            ),
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_blend": -0.05}}}),
                "/environment/shadow/cascade_blend",
            ),
            (
                json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_blend": 0.55}}}),
                "/environment/shadow/cascade_blend",
            ),
        ] {
            let err = RenderPipeline::parse_value(doc).unwrap_err();
            assert!(
                err.contains(expected_path),
                "expected {expected_path} in error: {err}"
            );
        }
    }

    #[test]
    fn wave26_agx_and_reinhard_tone_mapping_roundtrip_and_default_omission() {
        assert!(RenderPipeline::parse_value(json!({"post": {"tone_mapping": "filmic"}})).is_err());
        for (raw, mode) in [
            ("agx", ToneMapping::Agx),
            ("reinhard", ToneMapping::Reinhard),
            ("none", ToneMapping::None),
        ] {
            let parsed =
                RenderPipeline::parse_value(json!({"post": {"tone_mapping": raw}})).unwrap();
            assert_eq!(parsed.post.tone_mapping, mode);
            let serialized = serde_json::to_value(&parsed).unwrap();
            assert_eq!(serialized["post"]["tone_mapping"], json!(raw));
            let rt: RenderPipeline = serde_json::from_value(serialized).unwrap();
            assert_eq!(rt, parsed);
        }
        let default_pipe =
            RenderPipeline::parse_value(json!({"post": {"tone_mapping": "aces"}})).unwrap();
        assert_eq!(default_pipe.post.tone_mapping, ToneMapping::Aces);
        assert!(
            serde_json::to_value(&default_pipe).unwrap()["post"]
                .get("tone_mapping")
                .is_none()
        );
    }

    #[test]
    fn wave30_fog_sun_scatter_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let env = legacy.environment.as_ref().unwrap();
        assert_eq!(env.fog.sun_scatter, 0.0);
        assert!(env.fog.is_default());
        assert!(
            serde_json::to_value(&legacy).unwrap()["environment"]
                .get("fog")
                .is_none()
        );

        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "fog_density": 0.05,
                "fog": {
                    "height_falloff": 0.25,
                    "base_height": 1.0,
                    "sun_scatter": 1.35
                }
            }
        }))
        .unwrap();
        let fog = configured.environment.as_ref().unwrap().fog;
        assert_eq!(fog.sun_scatter, 1.35);
        assert!(!fog.is_default());
        let roundtrip: RenderPipeline =
            serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
        assert_eq!(roundtrip, configured);

        let only_scatter = RenderPipeline::parse_value(json!({
            "environment": {
                "fog": { "sun_scatter": 0.75 }
            }
        }))
        .unwrap();
        let only_scatter_json = serde_json::to_value(&only_scatter).unwrap();
        assert_eq!(
            only_scatter_json["environment"]["fog"]["sun_scatter"],
            json!(0.75)
        );
        assert!(
            only_scatter_json["environment"]["fog"]
                .get("height_falloff")
                .is_none()
        );

        for bad in [
            json!({"environment": {"fog": {"sun_scatter": -0.05}}}),
            json!({"environment": {"fog": {"sun_scatter": 2.05}}}),
        ] {
            let err = RenderPipeline::parse_value(bad).unwrap_err();
            assert!(
                err.contains("/environment/fog/sun_scatter"),
                "expected /environment/fog/sun_scatter in error: {err}"
            );
        }
        assert!(
            FogSettings {
                sun_scatter: f32::NAN,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn wave32_post_sharpen_defaults_roundtrip_and_bounds() {
        let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.sharpen, 0.0);
        assert!(legacy.validate().is_ok());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized.get("sharpen").is_none(),
            "zero sharpen must be omitted when serialized"
        );

        for value in [0.0f32, 0.5, 1.0] {
            let parsed = RenderPipeline::parse_value(json!({
                "post": { "sharpen": value }
            }))
            .unwrap();
            assert_eq!(parsed.post.sharpen, value);
            let serialized = serde_json::to_value(&parsed).unwrap();
            if value == 0.0 {
                assert!(serialized["post"].get("sharpen").is_none());
            } else {
                assert_eq!(serialized["post"]["sharpen"], json!(value));
            }
            let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
            assert_eq!(roundtrip, parsed);
        }

        for bad in [json!(-0.1), json!(1.1), json!("crisp")] {
            let err =
                RenderPipeline::parse_value(json!({ "post": { "sharpen": bad } })).unwrap_err();
            assert!(
                err.contains("/post/sharpen"),
                "expected /post/sharpen in error: {err}"
            );
        }
        for bad in [-0.1, 1.1, f32::NAN, f32::INFINITY] {
            let err = PostProcessSettings {
                sharpen: bad,
                ..Default::default()
            }
            .validate()
            .unwrap_err();
            assert!(
                err.contains("sharpen 0..1"),
                "expected sharpen 0..1 in validate error: {err}"
            );
        }
    }

    #[test]
    fn wave33_post_dither_defaults_and_roundtrip() {
        let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
        assert!(!legacy.dither);
        assert!(legacy.validate().is_ok());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized.get("dither").is_none(),
            "dither=false must be omitted when serialized"
        );

        let off = RenderPipeline::parse_value(json!({
            "post": { "dither": false }
        }))
        .unwrap();
        assert!(!off.post.dither);
        assert!(
            serde_json::to_value(&off).unwrap()["post"]
                .get("dither")
                .is_none()
        );

        let on = RenderPipeline::parse_value(json!({
            "post": { "dither": true }
        }))
        .unwrap();
        assert!(on.post.dither);
        let on_json = serde_json::to_value(&on).unwrap();
        assert_eq!(on_json["post"]["dither"], json!(true));
        let roundtrip: RenderPipeline = serde_json::from_value(on_json).unwrap();
        assert_eq!(roundtrip, on);
    }

    #[test]
    fn wave34_bloom_knee_defaults_roundtrip_and_bounds() {
        let legacy: BloomSettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.knee, 0.0);
        assert!(legacy.validate().is_ok());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized.get("knee").is_none(),
            "zero bloom.knee must be omitted when serialized"
        );

        for value in [0.0f32, 0.5, 1.0] {
            let parsed = RenderPipeline::parse_value(json!({
                "post": {
                    "bloom": { "enabled": true, "knee": value }
                }
            }))
            .unwrap();
            assert_eq!(parsed.post.bloom.knee, value);
            let serialized = serde_json::to_value(&parsed).unwrap();
            if value == 0.0 {
                assert!(serialized["post"]["bloom"].get("knee").is_none());
            } else {
                assert_eq!(serialized["post"]["bloom"]["knee"], json!(value));
            }
            let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
            assert_eq!(roundtrip, parsed);
        }

        for bad in [json!(-0.1), json!(1.1), json!("soft")] {
            let err = RenderPipeline::parse_value(json!({
                "post": { "bloom": { "knee": bad } }
            }))
            .unwrap_err();
            assert!(
                err.contains("/post/bloom/knee"),
                "expected /post/bloom/knee in error: {err}"
            );
        }
        for bad in [-0.1, 1.1, f32::NAN, f32::INFINITY] {
            let err = BloomSettings {
                knee: bad,
                ..Default::default()
            }
            .validate()
            .unwrap_err();
            assert!(
                err.contains("knee 0..1"),
                "expected knee 0..1 in BloomSettings::validate error: {err}"
            );
        }
    }

    #[test]
    fn wave39_sky_cloud_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let legacy_sky = legacy.environment.as_ref().unwrap().sky;
        assert_eq!(legacy_sky.cloud_coverage, 0.0);
        assert_eq!(legacy_sky.cloud_density, 0.75);
        assert_eq!(legacy_sky.cloud_speed, 0.0);
        assert!(legacy_sky.is_default());
        assert!(
            serde_json::to_value(&legacy).unwrap()["environment"]
                .get("sky")
                .is_none()
        );

        let coverage_only = RenderPipeline::parse_value(json!({
            "environment": {
                "sky": {
                    "enabled": true,
                    "cloud_coverage": 0.45
                }
            }
        }))
        .unwrap();
        let cov_sky = coverage_only.environment.as_ref().unwrap().sky;
        assert_eq!(cov_sky.cloud_coverage, 0.45);
        assert_eq!(cov_sky.cloud_density, 0.75);
        assert_eq!(cov_sky.cloud_speed, 0.0);
        let cov_json = serde_json::to_value(&coverage_only).unwrap();
        let cov_sky_json = &cov_json["environment"]["sky"];
        assert_eq!(cov_sky_json["cloud_coverage"], json!(0.45f32));
        assert!(
            cov_sky_json.get("cloud_density").is_none(),
            "default cloud_density (0.75) must be omitted when serialized"
        );
        assert!(
            cov_sky_json.get("cloud_speed").is_none(),
            "zero cloud_speed must be omitted when serialized"
        );

        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "sky": {
                    "enabled": true,
                    "cloud_coverage": 0.65,
                    "cloud_density": 1.25,
                    "cloud_speed": 0.5
                }
            }
        }))
        .unwrap();
        let sky = configured.environment.as_ref().unwrap().sky;
        assert_eq!(sky.cloud_coverage, 0.65);
        assert_eq!(sky.cloud_density, 1.25);
        assert_eq!(sky.cloud_speed, 0.5);
        let roundtrip: RenderPipeline =
            serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
        assert_eq!(roundtrip, configured);

        for (doc, expected_path) in [
            (
                json!({"environment": {"sky": {"cloud_coverage": -0.05}}}),
                "/environment/sky/cloud_coverage",
            ),
            (
                json!({"environment": {"sky": {"cloud_coverage": 1.05}}}),
                "/environment/sky/cloud_coverage",
            ),
            (
                json!({"environment": {"sky": {"cloud_coverage": "overcast"}}}),
                "/environment/sky/cloud_coverage",
            ),
            (
                json!({"environment": {"sky": {"cloud_density": -0.05}}}),
                "/environment/sky/cloud_density",
            ),
            (
                json!({"environment": {"sky": {"cloud_density": 2.05}}}),
                "/environment/sky/cloud_density",
            ),
            (
                json!({"environment": {"sky": {"cloud_speed": -0.05}}}),
                "/environment/sky/cloud_speed",
            ),
            (
                json!({"environment": {"sky": {"cloud_speed": 2.05}}}),
                "/environment/sky/cloud_speed",
            ),
        ] {
            let err = RenderPipeline::parse_value(doc).unwrap_err();
            assert!(
                err.contains(expected_path),
                "expected {expected_path} in error: {err}"
            );
        }

        for bad in [
            SkySettings {
                cloud_coverage: f32::NAN,
                ..Default::default()
            },
            SkySettings {
                cloud_density: f32::INFINITY,
                ..Default::default()
            },
            SkySettings {
                cloud_speed: -0.1,
                ..Default::default()
            },
        ] {
            assert!(bad.validate().is_err(), "expected invalid sky: {bad:?}");
        }
    }

    #[test]
    fn wave40_sky_star_intensity_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let legacy_sky = legacy.environment.as_ref().unwrap().sky;
        assert_eq!(legacy_sky.star_intensity, 0.0);
        assert!(legacy_sky.is_default());
        assert!(
            serde_json::to_value(&legacy).unwrap()["environment"]
                .get("sky")
                .is_none()
        );

        let zero_stars = RenderPipeline::parse_value(json!({
            "environment": {
                "sky": {
                    "enabled": true,
                    "star_intensity": 0.0
                }
            }
        }))
        .unwrap();
        assert_eq!(
            zero_stars.environment.as_ref().unwrap().sky.star_intensity,
            0.0
        );
        assert!(
            serde_json::to_value(&zero_stars).unwrap()["environment"]["sky"]
                .get("star_intensity")
                .is_none(),
            "zero star_intensity must be omitted when serialized"
        );

        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "sky": {
                    "enabled": true,
                    "star_intensity": 2.25
                }
            }
        }))
        .unwrap();
        let sky = configured.environment.as_ref().unwrap().sky;
        assert_eq!(sky.star_intensity, 2.25);
        assert!(!sky.is_default());
        let serialized = serde_json::to_value(&configured).unwrap();
        assert_eq!(
            serialized["environment"]["sky"]["star_intensity"],
            json!(2.25f32)
        );
        let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip, configured);

        for bad in [json!(-0.05), json!(4.05), json!("bright")] {
            let err = RenderPipeline::parse_value(json!({
                "environment": { "sky": { "star_intensity": bad } }
            }))
            .unwrap_err();
            assert!(
                err.contains("/environment/sky/star_intensity"),
                "expected /environment/sky/star_intensity in error: {err}"
            );
        }

        for bad in [-0.1, 4.1, f32::NAN, f32::INFINITY] {
            let err = SkySettings {
                star_intensity: bad,
                ..Default::default()
            }
            .validate()
            .unwrap_err();
            assert!(
                err.contains("star_intensity 0..4"),
                "expected star_intensity 0..4 in SkySettings::validate error: {err}"
            );
        }
    }

    #[test]
    fn wave41_fog_start_distance_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let legacy_fog = legacy.environment.as_ref().unwrap().fog;
        assert_eq!(legacy_fog.start_distance, 0.0);
        assert!(legacy_fog.is_default());
        assert!(
            serde_json::to_value(&legacy).unwrap()["environment"]
                .get("fog")
                .is_none()
        );

        let zero_start = RenderPipeline::parse_value(json!({
            "environment": { "fog": { "start_distance": 0.0 } }
        }))
        .unwrap();
        assert_eq!(
            zero_start.environment.as_ref().unwrap().fog.start_distance,
            0.0
        );
        assert!(
            serde_json::to_value(&zero_start).unwrap()["environment"]
                .get("fog")
                .is_none(),
            "zero start_distance must omit default fog block when serialized"
        );

        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "fog_density": 0.06,
                "fog": { "start_distance": 15.5 }
            }
        }))
        .unwrap();
        let fog = configured.environment.as_ref().unwrap().fog;
        assert_eq!(fog.start_distance, 15.5);
        assert!(!fog.is_default());
        let serialized = serde_json::to_value(&configured).unwrap();
        assert_eq!(
            serialized["environment"]["fog"]["start_distance"],
            json!(15.5f32)
        );
        let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip, configured);

        for bad in [json!(-0.1), json!(10000.5), json!("near")] {
            let err = RenderPipeline::parse_value(json!({
                "environment": { "fog": { "start_distance": bad } }
            }))
            .unwrap_err();
            assert!(
                err.contains("/environment/fog/start_distance"),
                "expected /environment/fog/start_distance in error: {err}"
            );
        }

        for bad in [-1.0, 10001.0, f32::NAN, f32::INFINITY] {
            let err = FogSettings {
                start_distance: bad,
                ..Default::default()
            }
            .validate()
            .unwrap_err();
            assert!(
                err.contains("start_distance 0..10000"),
                "expected start_distance 0..10000 in FogSettings::validate error: {err}"
            );
        }
    }

    #[test]
    fn wave43_lut_preset_defaults_roundtrip_and_mutual_exclusion() {
        let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.lut_preset, LutPreset::None);
        assert!(legacy.lut_preset.is_none());
        assert!(legacy.validate().is_ok());
        assert!(
            serde_json::to_value(&legacy)
                .unwrap()
                .get("lut_preset")
                .is_none(),
            "LutPreset::None must be omitted when serialized"
        );

        for (raw, expected) in [
            ("none", LutPreset::None),
            ("cinematic_warm", LutPreset::CinematicWarm),
            ("cool_noir", LutPreset::CoolNoir),
            ("vibrant_arcade", LutPreset::VibrantArcade),
            ("golden_hour", LutPreset::GoldenHour),
            ("crisp_daylight", LutPreset::CrispDaylight),
        ] {
            assert_eq!(expected.as_str(), raw);
            let parsed = RenderPipeline::parse_value(json!({
                "post": { "lut_preset": raw }
            }))
            .unwrap();
            assert_eq!(parsed.post.lut_preset, expected);
            let serialized = serde_json::to_value(&parsed).unwrap();
            if expected.is_none() {
                assert!(serialized["post"].get("lut_preset").is_none());
            } else {
                assert_eq!(serialized["post"]["lut_preset"], json!(raw));
            }
            let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
            assert_eq!(roundtrip, parsed);
        }

        assert!(RenderPipeline::parse_value(json!({"post": {"lut_preset": "sepia"}})).is_err());

        // Explicit post.lut with default lut_preset="none" is valid.
        let tex = "a".repeat(64);
        let explicit_only = RenderPipeline::parse_value(json!({
            "post": {
                "lut": { "texture": tex, "size": 16 },
                "lut_preset": "none"
            }
        }));
        assert!(explicit_only.is_ok());

        // Specifying both explicit post.lut and a non-none post.lut_preset is rejected.
        let conflict = RenderPipeline::parse_value(json!({
            "post": {
                "lut": { "texture": "a".repeat(64), "size": 16 },
                "lut_preset": "cinematic_warm"
            }
        }))
        .unwrap_err();
        assert!(
            conflict.contains("post.lut") && conflict.contains("post.lut_preset"),
            "expected unambiguous conflict error, got: {conflict}"
        );
    }

    #[test]
    fn wave45_hemisphere_ambient_and_specular_aa_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let env = legacy.environment.as_ref().unwrap();
        assert_eq!(env.hemisphere_ambient, 0.0);
        assert_eq!(env.specular_aa, 0.0);
        assert!(env.validate().is_ok());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized["environment"]
                .get("hemisphere_ambient")
                .is_none(),
            "zero hemisphere_ambient must be omitted when serialized"
        );
        assert!(
            serialized["environment"].get("specular_aa").is_none(),
            "zero specular_aa must be omitted when serialized"
        );

        // Explicit 0.0 serializes identically to omitted defaults.
        let explicit_zero = RenderPipeline::parse_value(json!({
            "environment": {
                "hemisphere_ambient": 0.0,
                "specular_aa": 0.0
            }
        }))
        .unwrap();
        assert_eq!(explicit_zero, legacy);
        assert_eq!(serde_json::to_value(&explicit_zero).unwrap(), serialized);

        // Non-zero values roundtrip cleanly.
        let configured = RenderPipeline::parse_value(json!({
            "environment": {
                "hemisphere_ambient": 0.85,
                "specular_aa": 0.6
            }
        }))
        .unwrap();
        let cfg_env = configured.environment.as_ref().unwrap();
        assert_eq!(cfg_env.hemisphere_ambient, 0.85);
        assert_eq!(cfg_env.specular_aa, 0.6);
        let cfg_json = serde_json::to_value(&configured).unwrap();
        assert_eq!(
            cfg_json["environment"]["hemisphere_ambient"],
            json!(0.85_f32)
        );
        assert_eq!(cfg_json["environment"]["specular_aa"], json!(0.6_f32));
        let roundtrip: RenderPipeline = serde_json::from_value(cfg_json).unwrap();
        assert_eq!(roundtrip, configured);

        // Range and type validation via authored JSON pointers.
        for (field, path) in [
            ("hemisphere_ambient", "/environment/hemisphere_ambient"),
            ("specular_aa", "/environment/specular_aa"),
        ] {
            for bad in [json!(-0.01), json!(1.01), json!("full")] {
                let err = RenderPipeline::parse_value(json!({
                    "environment": { field: bad }
                }))
                .unwrap_err();
                assert!(
                    err.contains(path),
                    "expected {path} in parse_value error, got: {err}"
                );
            }
        }

        // Direct Rust struct validation rejects NaN, Inf, negative, and > 1.
        for bad in [
            EnvironmentSettings {
                hemisphere_ambient: f32::NAN,
                ..Default::default()
            },
            EnvironmentSettings {
                hemisphere_ambient: -0.05,
                ..Default::default()
            },
            EnvironmentSettings {
                hemisphere_ambient: 1.1,
                ..Default::default()
            },
            EnvironmentSettings {
                specular_aa: f32::INFINITY,
                ..Default::default()
            },
            EnvironmentSettings {
                specular_aa: -0.1,
                ..Default::default()
            },
            EnvironmentSettings {
                specular_aa: 1.5,
                ..Default::default()
            },
        ] {
            let err = bad.validate().unwrap_err();
            assert!(
                err.contains("hemisphere_ambient 0..1") && err.contains("specular_aa 0..1"),
                "expected bounds message in validate error, got: {err}"
            );
        }
    }

    #[test]
    fn wave48_contact_shadow_defaults_roundtrip_and_bounds() {
        let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
        let env = legacy.environment.as_ref().unwrap();
        assert_eq!(env.contact_shadow, 0.0);
        assert!(env.validate().is_ok());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(
            serialized["environment"].get("contact_shadow").is_none(),
            "zero contact_shadow must be omitted when serialized"
        );

        let explicit_zero = RenderPipeline::parse_value(json!({
            "environment": { "contact_shadow": 0.0 }
        }))
        .unwrap();
        assert_eq!(explicit_zero, legacy);
        assert_eq!(serde_json::to_value(&explicit_zero).unwrap(), serialized);

        let configured = RenderPipeline::parse_value(json!({
            "environment": { "contact_shadow": 0.75 }
        }))
        .unwrap();
        assert_eq!(
            configured.environment.as_ref().unwrap().contact_shadow,
            0.75
        );
        let cfg_json = serde_json::to_value(&configured).unwrap();
        assert_eq!(cfg_json["environment"]["contact_shadow"], json!(0.75_f32));
        let roundtrip: RenderPipeline = serde_json::from_value(cfg_json).unwrap();
        assert_eq!(roundtrip, configured);

        for bad in [json!(-0.01), json!(1.01), json!("strong")] {
            let err = RenderPipeline::parse_value(json!({
                "environment": { "contact_shadow": bad }
            }))
            .unwrap_err();
            assert!(
                err.contains("/environment/contact_shadow"),
                "expected /environment/contact_shadow in error, got: {err}"
            );
        }

        for bad in [f32::NAN, f32::INFINITY, -0.05, 1.25] {
            let err = EnvironmentSettings {
                contact_shadow: bad,
                ..Default::default()
            }
            .validate()
            .unwrap_err();
            assert!(
                err.contains("contact_shadow 0..1"),
                "expected contact_shadow 0..1 in validate error, got: {err}"
            );
        }
    }
}
