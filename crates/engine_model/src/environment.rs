//! Static image lighting and explicit baked irradiance; no simulation authority.
use crate::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry, Diagnostic,
    TRANSFORM, TextureTransform,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const ENVIRONMENT_LIGHTING: &str = "engine.environment_lighting@1";
pub const REFLECTION_PROBE: &str = "engine.reflection_probe@1";
pub const LIGHTMAP: &str = "engine.lightmap@1";
pub const VOLUMETRIC_FOG: &str = "engine.volumetric_fog@1";
pub const SSR: &str = "engine.ssr@1";
pub const WATER_SURFACE: &str = "engine.water_surface@1";
pub const GRASS_SCATTER: &str = "engine.grass_scatter@1";
pub const MAX_REFLECTION_PROBES: usize = 8;
fn one() -> f32 {
    1.
}
fn enabled() -> bool {
    true
}
fn radius() -> f32 {
    10.
}
fn bounded(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}
fn bounded_rgb(color: [f32; 3], min: f32, max: f32) -> bool {
    color.iter().all(|&v| bounded(v, min, max))
}

/// Opt-in volumetric fog & directional god-rays configuration.
/// Disabled by default (`enabled: false`) so existing scenes and golden images stay identical.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct VolumetricFogConfig {
    pub enabled: bool,
    /// Base volumetric extinction density (`0..=2`, default `0.025`).
    pub density: f32,
    /// Directional sun scattering intensity multiplier (`0..=10`, default `1.0`).
    pub scattering: f32,
    /// Henyey-Greenstein phase asymmetry `g` (`-0.95..=0.95`, default `0.72`).
    pub anisotropy: f32,
    /// Exponential vertical falloff rate above `base_height` (`0..=4`, default `0.15`).
    pub height_falloff: f32,
    /// World-space Y reference altitude (`-10000..=10000`, default `0.0`).
    pub base_height: f32,
    /// Maximum raymarch distance in world meters (`1..=2000`, default `120.0`).
    pub max_distance: f32,
    /// Raymarch step count (`8..=64`, default `32`).
    pub steps: u32,
    /// Linear ambient fog scattering color (`0..=4`, default `[0.85, 0.90, 0.98]`).
    pub color: [f32; 3],
    /// Linear directional sun god-ray tint (`0..=4`, default `[1.0, 0.92, 0.78]`).
    pub sun_tint: [f32; 3],
    /// Temporal reprojection blend factor (`0..=0.95`, default `0.75`).
    pub temporal_blend: f32,
    /// Enable edge-preserving bilateral blur on the half-res scattering buffer (default `true`).
    pub bilateral_blur: bool,
}

impl Default for VolumetricFogConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            density: 0.025,
            scattering: 1.0,
            anisotropy: 0.72,
            height_falloff: 0.15,
            base_height: 0.0,
            max_distance: 120.0,
            steps: 32,
            color: [0.85, 0.90, 0.98],
            sun_tint: [1.0, 0.92, 0.78],
            temporal_blend: 0.75,
            bilateral_blur: true,
        }
    }
}

impl VolumetricFogConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.density > 0.0
    }

    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.density, 0.0, 2.0)
            || !bounded(self.scattering, 0.0, 10.0)
            || !bounded(self.anisotropy, -0.95, 0.95)
            || !bounded(self.height_falloff, 0.0, 4.0)
            || !bounded(self.base_height, -10000.0, 10000.0)
            || !bounded(self.max_distance, 1.0, 2000.0)
            || !(8..=64).contains(&self.steps)
            || !bounded_rgb(self.color, 0.0, 4.0)
            || !bounded_rgb(self.sun_tint, 0.0, 4.0)
            || !bounded(self.temporal_blend, 0.0, 0.95)
        {
            return Err(
                "Volumetric fog requires density 0..2, scattering 0..10, anisotropy -0.95..0.95, height_falloff 0..4, base_height -10000..10000, max_distance 1..2000, steps 8..64, linear RGB 0..4, temporal_blend 0..0.95"
                    .into(),
            );
        }
        Ok(())
    }
}

/// Opt-in Hi-Z Screen-Space Reflections (SSR) configuration.
/// Disabled by default (`enabled: false`); zero-cost IBL fallback on WebGL2.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SsrConfig {
    pub enabled: bool,
    /// Maximum reflection trace distance in world meters (`0.5..=500`, default `50.0`).
    pub max_distance: f32,
    /// Maximum hierarchical raymarch steps (`8..=128`, default `48`).
    pub max_steps: u32,
    /// Depth thickness rejection tolerance in view-space meters (`0.005..=20`, default `0.35`).
    pub thickness: f32,
    /// Maximum surface roughness receiving SSR (`0.01..=1.0`, default `0.55`).
    pub max_roughness: f32,
    /// Overall SSR reflection blend intensity (`0..=4`, default `1.0`).
    pub intensity: f32,
    /// Screen-edge vignette fade width (`0.01..=0.5`, default `0.12`).
    pub edge_fade: f32,
    /// Base screen-space pixel stride for coarse-to-fine traversal (`0.25..=8`, default `1.0`).
    pub stride: f32,
    /// Seamless sky/IBL fallback reflection intensity on ray miss (`0..=4`, default `1.0`).
    pub ibl_fallback_intensity: f32,
    /// Composite SSR directly over reflective scene surfaces (`default: true`).
    pub composite_scene: bool,
    /// Base surface roughness assumed for fullscreen depth-reconstructed scene SSR (`0.0..=1.0`, default `0.12`).
    pub surface_roughness: f32,
}

impl Default for SsrConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_distance: 50.0,
            max_steps: 48,
            thickness: 0.35,
            max_roughness: 0.55,
            intensity: 1.0,
            edge_fade: 0.12,
            stride: 1.0,
            ibl_fallback_intensity: 1.0,
            composite_scene: true,
            surface_roughness: 0.12,
        }
    }
}

impl SsrConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.intensity > 0.0
    }

    pub fn validate(&self) -> Result<(), String> {
        if !bounded(self.max_distance, 0.5, 500.0)
            || !(8..=128).contains(&self.max_steps)
            || !bounded(self.thickness, 0.005, 20.0)
            || !bounded(self.max_roughness, 0.01, 1.0)
            || !bounded(self.intensity, 0.0, 4.0)
            || !bounded(self.edge_fade, 0.01, 0.5)
            || !bounded(self.stride, 0.25, 8.0)
            || !bounded(self.ibl_fallback_intensity, 0.0, 4.0)
            || !bounded(self.surface_roughness, 0.0, 1.0)
        {
            return Err(
                "SSR config requires max_distance 0.5..500, max_steps 8..128, thickness 0.005..20, max_roughness 0.01..1, intensity 0..4, edge_fade 0.01..0.5, stride 0.25..8, ibl_fallback_intensity 0..4, surface_roughness 0..1"
                    .into(),
            );
        }
        Ok(())
    }
}

/// Opt-in procedural animated water surface configuration (multi-octave Gerstner waves,
/// Schlick Fresnel sky/IBL + SSR reflections, Beer-Lambert depth absorption, shoreline foam).
/// Disabled by default (`enabled: false`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct WaterSurfaceConfig {
    pub enabled: bool,
    /// World-space center of the water plane (`-10000..=10000`, default `[0, 0, 0]`).
    pub center: [f32; 3],
    /// World-space `[width_x, depth_z]` dimensions (`0.1..=20000`, default `[64, 64]`).
    pub size: [f32; 2],
    /// Grid subdivisions per axis (`2..=256`, default `64`).
    pub subdivisions: u32,
    /// Primary Gerstner wave height amplitude in meters (`0..=10`, default `0.18`).
    pub wave_amplitude: f32,
    /// Primary wave spatial frequency (`0.01..=20`, default `0.35`).
    pub wave_frequency: f32,
    /// Wave animation speed multiplier (`0..=20`, default `1.2`).
    pub wave_speed: f32,
    /// Gerstner wave steepness (`0..=1`, default `0.55`).
    pub wave_steepness: f32,
    /// Primary wind/wave propagation direction XZ (default `[0.8, 0.6]`).
    pub wind_direction: [f32; 2],
    /// Linear RGB color in shallow water (`0..=4`, default `[0.08, 0.48, 0.52]`).
    pub shallow_color: [f32; 3],
    /// Linear RGB color in deep water (`0..=4`, default `[0.01, 0.08, 0.16]`).
    pub deep_color: [f32; 3],
    /// Beer-Lambert per-channel extinction coefficients (`0..=20`, default `[0.42, 0.14, 0.07]`).
    pub absorption: [f32; 3],
    /// Linear RGB foam color (`0..=4`, default `[0.92, 0.96, 1.0]`).
    pub foam_color: [f32; 3],
    /// Shoreline contact foam depth range in meters (`0..=20`, default `0.65`).
    pub foam_depth: f32,
    /// Shoreline and crest foam intensity (`0..=4`, default `0.85`).
    pub foam_intensity: f32,
    /// Schlick Fresnel F0 bias (`0..=1`, default `0.02`).
    pub fresnel_bias: f32,
    /// Reflection radiance multiplier (`0..=4`, default `1.0`).
    pub reflection_strength: f32,
    /// Blend weight of SSR over sky/IBL reflection when SSR hits (`0..=1`, default `0.85`).
    pub ssr_blend: f32,
    /// Micro-facet roughness for sun specular glint (`0.01..=1`, default `0.08`).
    pub roughness: f32,
}

impl Default for WaterSurfaceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            center: [0.0, 0.0, 0.0],
            size: [64.0, 64.0],
            subdivisions: 64,
            wave_amplitude: 0.18,
            wave_frequency: 0.35,
            wave_speed: 1.2,
            wave_steepness: 0.55,
            wind_direction: [0.8, 0.6],
            shallow_color: [0.08, 0.48, 0.52],
            deep_color: [0.01, 0.08, 0.16],
            absorption: [0.42, 0.14, 0.07],
            foam_color: [0.92, 0.96, 1.0],
            foam_depth: 0.65,
            foam_intensity: 0.85,
            fresnel_bias: 0.02,
            reflection_strength: 1.0,
            ssr_blend: 0.85,
            roughness: 0.08,
        }
    }
}

impl WaterSurfaceConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.size[0] > 0.0 && self.size[1] > 0.0
    }

    pub fn validate(&self) -> Result<(), String> {
        let wind_sq = self.wind_direction[0] * self.wind_direction[0]
            + self.wind_direction[1] * self.wind_direction[1];
        if !self.center.iter().all(|&v| bounded(v, -10000.0, 10000.0))
            || !self.size.iter().all(|&v| bounded(v, 0.1, 20000.0))
            || !(2..=256).contains(&self.subdivisions)
            || !bounded(self.wave_amplitude, 0.0, 10.0)
            || !bounded(self.wave_frequency, 0.01, 20.0)
            || !bounded(self.wave_speed, 0.0, 20.0)
            || !bounded(self.wave_steepness, 0.0, 1.0)
            || !wind_sq.is_finite()
            || wind_sq <= 1e-8
            || !bounded_rgb(self.shallow_color, 0.0, 4.0)
            || !bounded_rgb(self.deep_color, 0.0, 4.0)
            || !bounded_rgb(self.absorption, 0.0, 20.0)
            || !bounded_rgb(self.foam_color, 0.0, 4.0)
            || !bounded(self.foam_depth, 0.0, 20.0)
            || !bounded(self.foam_intensity, 0.0, 4.0)
            || !bounded(self.fresnel_bias, 0.0, 1.0)
            || !bounded(self.reflection_strength, 0.0, 4.0)
            || !bounded(self.ssr_blend, 0.0, 1.0)
            || !bounded(self.roughness, 0.01, 1.0)
        {
            return Err(
                "Water surface config contains out-of-range or non-finite parameters".into(),
            );
        }
        Ok(())
    }
}

/// Opt-in procedural GPU-instanced wind-animated grass & foliage field configuration.
/// Generates thousands of deterministic grass blades with zero external 3D mesh assets.
/// Disabled by default (`enabled: false`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GrassScatterConfig {
    pub enabled: bool,
    /// World-space minimum corner of the grass patch (`-10000..=10000`, default `[-16, 0, -16]`).
    pub bounds_min: [f32; 3],
    /// World-space maximum corner of the grass patch (`-10000..=10000`, default `[16, 0, 16]`).
    pub bounds_max: [f32; 3],
    /// Target grass blade density per square meter (`0.1..=256`, default `18.0`).
    pub density: f32,
    /// Hard cap on GPU-instanced blade count (`1..=262144`, default `16384`).
    pub max_blades: u32,
    /// Nominal grass blade height in meters (`0.02..=10`, default `0.55`).
    pub blade_height: f32,
    /// Nominal grass blade base width in meters (`0.005..=2`, default `0.07`).
    pub blade_width: f32,
    /// Per-blade deterministic height variation fraction (`0..=0.95`, default `0.35`).
    pub height_variation: f32,
    /// Linear RGB color at the blade root (`0..=4`, default `[0.06, 0.16, 0.04]`).
    pub base_color: [f32; 3],
    /// Linear RGB color at the blade tip (`0..=4`, default `[0.24, 0.48, 0.11]`).
    pub tip_color: [f32; 3],
    /// Directional sun subsurface/translucency tip glow (`0..=4`, default `0.65`).
    pub translucency: f32,
    /// Wind bend strength (`0..=5`, default `0.35`).
    pub wind_strength: f32,
    /// Wind wave oscillation speed (`0..=20`, default `1.8`).
    pub wind_speed: f32,
    /// Wind travel direction XZ (default `[0.85, 0.52]`).
    pub wind_direction: [f32; 2],
    /// Distance where smooth LOD thinning begins (`0.5..=2000`, default `24.0`).
    pub fade_start: f32,
    /// Distance where blades fully thin out (`1..=4000`, default `60.0`).
    pub fade_end: f32,
    /// Deterministic placement hash seed (default `1337`).
    pub seed: u32,
    /// Sample directional shadow map on grass blades (default `true`).
    pub receive_shadows: bool,
}

impl Default for GrassScatterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bounds_min: [-16.0, 0.0, -16.0],
            bounds_max: [16.0, 0.0, 16.0],
            density: 18.0,
            max_blades: 16_384,
            blade_height: 0.55,
            blade_width: 0.07,
            height_variation: 0.35,
            base_color: [0.06, 0.16, 0.04],
            tip_color: [0.24, 0.48, 0.11],
            translucency: 0.65,
            wind_strength: 0.35,
            wind_speed: 1.8,
            wind_direction: [0.85, 0.52],
            fade_start: 24.0,
            fade_end: 60.0,
            seed: 1337,
            receive_shadows: true,
        }
    }
}

impl GrassScatterConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.resolved_blade_count() > 0
    }

    /// Deterministically compute the active GPU instance count from patch area, density, and cap.
    pub fn resolved_blade_count(&self) -> u32 {
        let width = (self.bounds_max[0] - self.bounds_min[0]).max(0.0);
        let depth = (self.bounds_max[2] - self.bounds_min[2]).max(0.0);
        let area = width * depth;
        if !area.is_finite() || area <= 0.0 || !self.density.is_finite() || self.density <= 0.0 {
            return 0;
        }
        let target = (area * self.density).clamp(0.0, self.max_blades as f32);
        (target as u32).min(self.max_blades).min(262_144)
    }

    pub fn validate(&self) -> Result<(), String> {
        let wind_sq = self.wind_direction[0] * self.wind_direction[0]
            + self.wind_direction[1] * self.wind_direction[1];
        if !self
            .bounds_min
            .iter()
            .all(|&v| bounded(v, -10000.0, 10000.0))
            || !self
                .bounds_max
                .iter()
                .all(|&v| bounded(v, -10000.0, 10000.0))
            || self.bounds_max[0] <= self.bounds_min[0]
            || self.bounds_max[2] <= self.bounds_min[2]
            || self.bounds_max[1] < self.bounds_min[1]
            || !bounded(self.density, 0.1, 256.0)
            || !(1..=262_144).contains(&self.max_blades)
            || !bounded(self.blade_height, 0.02, 10.0)
            || !bounded(self.blade_width, 0.005, 2.0)
            || !bounded(self.height_variation, 0.0, 0.95)
            || !bounded_rgb(self.base_color, 0.0, 4.0)
            || !bounded_rgb(self.tip_color, 0.0, 4.0)
            || !bounded(self.translucency, 0.0, 4.0)
            || !bounded(self.wind_strength, 0.0, 5.0)
            || !bounded(self.wind_speed, 0.0, 20.0)
            || !wind_sq.is_finite()
            || wind_sq <= 1e-8
            || !bounded(self.fade_start, 0.5, 2000.0)
            || !bounded(self.fade_end, 1.0, 4000.0)
            || self.fade_end <= self.fade_start
        {
            return Err(
                "Grass scatter config requires valid non-empty XZ bounds, density 0.1..256, max_blades 1..262144, positive blade dimensions, fade_end > fade_start, and finite non-zero wind_direction"
                    .into(),
            );
        }
        Ok(())
    }
}

/// Optional aggregate visual environment features (all disabled by default).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct VisualEnvironmentConfig {
    #[serde(skip_serializing_if = "VolumetricFogConfig::is_default")]
    pub volumetric_fog: VolumetricFogConfig,
    #[serde(skip_serializing_if = "SsrConfig::is_default")]
    pub ssr: SsrConfig,
    #[serde(skip_serializing_if = "WaterSurfaceConfig::is_default")]
    pub water: WaterSurfaceConfig,
    #[serde(skip_serializing_if = "GrassScatterConfig::is_default")]
    pub grass: GrassScatterConfig,
}

impl VisualEnvironmentConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        self.volumetric_fog.validate()?;
        self.ssr.validate()?;
        self.water.validate()?;
        self.grass.validate()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentLighting {
    pub texture: String,
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReflectionProbe {
    pub texture: String,
    #[serde(default = "radius")]
    pub radius: f32,
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default)]
    pub priority: i16,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Lightmap {
    pub texture: String,
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default)]
    pub transform: TextureTransform,
}
fn image(texture: &str, intensity: f32, rotation: f32) -> Result<(), String> {
    if texture.len() != 64
        || !texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !intensity.is_finite()
        || !(0. ..=100.).contains(&intensity)
        || !rotation.is_finite()
        || rotation.abs() > 1000.
    {
        return Err("Image lighting requires a lowercase SHA256 texture, intensity0..100 and finite yaw within +/-1000 radians".into());
    }
    Ok(())
}
impl EnvironmentLighting {
    pub fn validate(&self) -> Result<(), String> {
        image(&self.texture, self.intensity, self.rotation)
    }
}
impl ReflectionProbe {
    pub fn validate(&self) -> Result<(), String> {
        image(&self.texture, self.intensity, self.rotation)?;
        if !self.radius.is_finite() || !(0.001..=100_000.).contains(&self.radius) {
            return Err("Reflection probe radius requires0.001..100000 world metres".into());
        }
        Ok(())
    }
}
impl Lightmap {
    pub fn validate(&self) -> Result<(), String> {
        image(&self.texture, self.intensity, 0.)?;
        self.transform.validate()
    }
}
pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<EnvironmentLighting>(ENVIRONMENT_LIGHTING,json!({"description":"One active static equirectangular PNG/JPEG environment. Image-derived diffuse SH and bounded importance-sampled reflections; explicit intensity and world-Y yaw. No scene capture or HDR-file import.","fields":{"texture":{"type":"string","format":"sha256"},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"rotation":{"type":"number","minimum":-1000,"maximum":1000,"default":0},"enabled":{"type":"boolean","default":true}}}),EnvironmentLighting::validate).expect("environment contract");
    registry.register::<ReflectionProbe>(REFLECTION_PROBE,json!({"requires":[TRANSFORM],"description":"Static spherical image probe. Select per geometry owner origin by descending priority, ascending squared distance, then UUID. Radius is in world metres; transform scale does not enlarge it. No live capture, parallax correction or cross-probe blend.","fields":{"texture":{"type":"string","format":"sha256"},"radius":{"type":"number","minimum":0.001,"maximum":100000,"default":10},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"rotation":{"type":"number","minimum":-1000,"maximum":1000,"default":0},"priority":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},"enabled":{"type":"boolean","default":true}},"max_active":MAX_REFLECTION_PROBES}),ReflectionProbe::validate).expect("probe contract");
    registry.register::<Lightmap>(LIGHTMAP,json!({"requires":[TRANSFORM],"description":"Explicit baked diffuse irradiance image on one geometry owner. sRGB decoding, intensity and UV0/UV1 transform. Replaces dynamic ambient/diffuse IBL for that owner, retaining direct lights and specular IBL. No automatic baking.","fields":{"texture":{"type":"string","format":"sha256"},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"transform":{"type":"texture_transform","tex_coord":[0,1]}}}),Lightmap::validate).expect("lightmap contract");
    registry.register::<VolumetricFogConfig>(VOLUMETRIC_FOG,json!({"description":"Opt-in volumetric fog and directional god-rays scattering pass (off by default).","fields":{"enabled":{"type":"boolean","default":false},"density":{"type":"number","minimum":0,"maximum":2,"default":0.025},"scattering":{"type":"number","minimum":0,"maximum":10,"default":1.0},"anisotropy":{"type":"number","minimum":-0.95,"maximum":0.95,"default":0.72},"height_falloff":{"type":"number","minimum":0,"maximum":4,"default":0.15},"base_height":{"type":"number","minimum":-10000,"maximum":10000,"default":0},"max_distance":{"type":"number","minimum":1,"maximum":2000,"default":120},"steps":{"type":"integer","minimum":8,"maximum":64,"default":32},"temporal_blend":{"type":"number","minimum":0,"maximum":0.95,"default":0.75},"bilateral_blur":{"type":"boolean","default":true}}}),VolumetricFogConfig::validate).expect("volumetric fog contract");
    registry.register::<SsrConfig>(SSR,json!({"description":"Opt-in Hi-Z screen-space reflections compute pass with IBL fallback (off by default).","fields":{"enabled":{"type":"boolean","default":false},"max_distance":{"type":"number","minimum":0.5,"maximum":500,"default":50},"max_steps":{"type":"integer","minimum":8,"maximum":128,"default":48},"thickness":{"type":"number","minimum":0.005,"maximum":20,"default":0.35},"max_roughness":{"type":"number","minimum":0.01,"maximum":1,"default":0.55},"intensity":{"type":"number","minimum":0,"maximum":4,"default":1.0},"edge_fade":{"type":"number","minimum":0.01,"maximum":0.5,"default":0.12},"stride":{"type":"number","minimum":0.25,"maximum":8,"default":1.0},"ibl_fallback_intensity":{"type":"number","minimum":0,"maximum":4,"default":1.0},"composite_scene":{"type":"boolean","default":true},"surface_roughness":{"type":"number","minimum":0,"maximum":1,"default":0.12}}}),SsrConfig::validate).expect("ssr contract");
    registry.register::<WaterSurfaceConfig>(WATER_SURFACE,json!({"description":"Opt-in procedural Gerstner-wave water surface with Fresnel reflection, Beer-Lambert absorption, and shoreline foam (off by default).","fields":{"enabled":{"type":"boolean","default":false},"subdivisions":{"type":"integer","minimum":2,"maximum":256,"default":64},"wave_amplitude":{"type":"number","minimum":0,"maximum":10,"default":0.18},"wave_frequency":{"type":"number","minimum":0.01,"maximum":20,"default":0.35},"wave_speed":{"type":"number","minimum":0,"maximum":20,"default":1.2},"wave_steepness":{"type":"number","minimum":0,"maximum":1,"default":0.55},"foam_depth":{"type":"number","minimum":0,"maximum":20,"default":0.65},"foam_intensity":{"type":"number","minimum":0,"maximum":4,"default":0.85},"fresnel_bias":{"type":"number","minimum":0,"maximum":1,"default":0.02},"reflection_strength":{"type":"number","minimum":0,"maximum":4,"default":1.0},"ssr_blend":{"type":"number","minimum":0,"maximum":1,"default":0.85},"roughness":{"type":"number","minimum":0.01,"maximum":1,"default":0.08}}}),WaterSurfaceConfig::validate).expect("water surface contract");
    registry.register::<GrassScatterConfig>(GRASS_SCATTER,json!({"description":"Opt-in procedural GPU-instanced wind-animated grass and foliage field (off by default).","fields":{"enabled":{"type":"boolean","default":false},"density":{"type":"number","minimum":0.1,"maximum":256,"default":18},"max_blades":{"type":"integer","minimum":1,"maximum":262144,"default":16384},"blade_height":{"type":"number","minimum":0.02,"maximum":10,"default":0.55},"blade_width":{"type":"number","minimum":0.005,"maximum":2,"default":0.07},"height_variation":{"type":"number","minimum":0,"maximum":0.95,"default":0.35},"translucency":{"type":"number","minimum":0,"maximum":4,"default":0.65},"wind_strength":{"type":"number","minimum":0,"maximum":5,"default":0.35},"wind_speed":{"type":"number","minimum":0,"maximum":20,"default":1.8},"fade_start":{"type":"number","minimum":0.5,"maximum":2000,"default":24},"fade_end":{"type":"number","minimum":1,"maximum":4000,"default":60},"seed":{"type":"integer","minimum":0,"default":1337},"receive_shadows":{"type":"boolean","default":true}}}),GrassScatterConfig::validate).expect("grass scatter contract");
    for name in [ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP] {
        registry
            .register_component_asset_references(
                name,
                vec![AssetReferenceDeclaration {
                    kind: AssetKind::Texture,
                    path: vec![AssetPathSegment::field("texture")],
                }],
            )
            .expect("image lighting asset dependency");
    }
    registry.register_scene_validator("engine.environment.ownership@1",|scene|{
        let mut errors=vec![];let mut envs=0;let mut probes=0;
        for (id,e) in &scene.entities {
            let active=e.components.get("engine.presentation@1").and_then(|v|v.get("active")).and_then(|v|v.as_bool()).unwrap_or(true);
            if active {envs+=usize::from(e.components.get(ENVIRONMENT_LIGHTING).and_then(|v|EnvironmentLighting::deserialize(v).ok()).is_some_and(|v|v.enabled));probes+=usize::from(e.components.get(REFLECTION_PROBE).and_then(|v|ReflectionProbe::deserialize(v).ok()).is_some_and(|v|v.enabled));}
            if let Some(lightmap)=e.components.get(LIGHTMAP).and_then(|v|Lightmap::deserialize(v).ok()) {
                if !["engine.mesh@1","engine.shape@1",crate::TERRAIN].iter().any(|k|e.components.contains_key(*k)) {errors.push(Diagnostic::new("lightmap_owner",format!("/entities/{id}/components/{LIGHTMAP}"),"Lightmap needs a mesh, primitive or terrain on the same owner"));}
                if lightmap.transform.tex_coord==1 && !e.components.contains_key("engine.mesh@1") {errors.push(Diagnostic::new("lightmap_uv",format!("/entities/{id}/components/{LIGHTMAP}"),"Generated geometry has UV0 only"));}
            }
        }
        if envs>1 || probes>MAX_REFLECTION_PROBES {errors.push(Diagnostic::new("environment_capacity","/entities","At most one active environment and eight active reflection probes are supported"));}errors
    }).expect("image lighting scene contract");
}

#[cfg(test)]
mod visual_config_tests {
    use super::*;

    #[test]
    fn visual_configs_default_disabled_and_deserialize_from_empty_json() {
        let fog: VolumetricFogConfig = serde_json::from_str("{}").unwrap();
        assert!(!fog.enabled);
        assert!(!fog.is_active());
        assert!(fog.is_default());
        assert!(fog.validate().is_ok());

        let ssr: SsrConfig = serde_json::from_str("{}").unwrap();
        assert!(!ssr.enabled);
        assert!(!ssr.is_active());
        assert!(ssr.is_default());
        assert!(ssr.validate().is_ok());

        let water: WaterSurfaceConfig = serde_json::from_str("{}").unwrap();
        assert!(!water.enabled);
        assert!(!water.is_active());
        assert!(water.is_default());
        assert!(water.validate().is_ok());

        let grass: GrassScatterConfig = serde_json::from_str("{}").unwrap();
        assert!(!grass.enabled);
        assert!(!grass.is_active());
        assert!(grass.is_default());
        assert!(grass.validate().is_ok());
        assert!(grass.resolved_blade_count() > 0);

        let visual: VisualEnvironmentConfig = serde_json::from_str("{}").unwrap();
        assert!(visual.is_default());
        assert_eq!(serde_json::to_string(&visual).unwrap(), "{}");
        assert!(visual.validate().is_ok());
    }

    #[test]
    fn visual_configs_reject_invalid_bounds() {
        assert!(
            VolumetricFogConfig {
                anisotropy: 1.5,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumetricFogConfig {
                steps: 4,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            SsrConfig {
                max_steps: 200,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            WaterSurfaceConfig {
                wind_direction: [0.0, 0.0],
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            GrassScatterConfig {
                fade_start: 40.0,
                fade_end: 20.0,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
}
