//! Presentation-only material factors shared by imported and authored surfaces.
use engine_core::{AlphaMode, RenderMaterialFeatures};

#[derive(Clone, Copy, Debug)]
pub(super) struct Values {
    pub opacity: f32,
    pub emissive: [f32; 3],
    pub normal_scale: f32,
    pub alpha_mode: f32,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub use_vertex_color: bool,
    pub foliage_wind: bool,
    pub terrain_splatmap: bool,
    pub occlusion_strength: f32,
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    pub sheen: f32,
    pub sheen_roughness: f32,
    pub rim: f32,
    pub shading: engine_model::MaterialShading,
    pub transforms: [engine_model::TextureTransform; 5],
}
impl Default for Values {
    fn default() -> Self {
        Self {
            opacity: 1.,
            emissive: [0.; 3],
            normal_scale: 1.,
            alpha_mode: 0.,
            alpha_cutoff: 0.5,
            double_sided: false,
            use_vertex_color: true,
            foliage_wind: false,
            terrain_splatmap: false,
            occlusion_strength: 1.,
            clearcoat: 0.,
            clearcoat_roughness: 0.,
            sheen: 0.,
            sheen_roughness: 0.,
            rim: 0.,
            shading: engine_model::MaterialShading::Pbr,
            transforms: [engine_model::TextureTransform::default(); 5],
        }
    }
}
const ZERO_BITS: u32 = 0.0f32.to_bits();
const ONE_BITS: u32 = 1.0f32.to_bits();
const HALF_BITS: u32 = 0.5f32.to_bits();

/// Precomputed bit representation of 5 identity `TextureTransform` slots (offset=0, scale=1,
/// cos(0)=1, sin(0)=0, tex_coord=0, extra=0), avoiding 10 trig calls per material on the hot path.
const DEFAULT_TRANSFORM_BITS: [u32; 40] = [
    ZERO_BITS, ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS,
    ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS,
    ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ONE_BITS,
    ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ONE_BITS, ONE_BITS,
    ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS,
];

/// Compile-time exact `Values::default().parameters(false)` bits.
pub(super) const DEFAULT_PARAMETERS: [u32; 52] = [
    ZERO_BITS, ZERO_BITS, ZERO_BITS, ONE_BITS, ZERO_BITS, HALF_BITS, ZERO_BITS, ONE_BITS, ONE_BITS,
    ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS,
    ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS,
    ZERO_BITS, ZERO_BITS, ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS,
    ZERO_BITS, ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS,
    ZERO_BITS, ONE_BITS, ONE_BITS, ONE_BITS, ZERO_BITS, ZERO_BITS, ZERO_BITS,
];

#[inline]
fn is_identity_transform(map: &engine_model::TextureTransform) -> bool {
    map.offset[0].to_bits() == ZERO_BITS
        && map.offset[1].to_bits() == ZERO_BITS
        && map.scale[0].to_bits() == ONE_BITS
        && map.scale[1].to_bits() == ONE_BITS
        && map.rotation.to_bits() == ZERO_BITS
        && map.tex_coord == 0
}

impl Values {
    pub fn authored(value: &RenderMaterialFeatures) -> Self {
        Self::authored_at(value, 0.0)
    }
    pub fn authored_at(value: &RenderMaterialFeatures, time_seconds: f32) -> Self {
        let mut transforms = value.texture_transforms.maps();
        if value.uv_scroll != [0.0, 0.0] {
            let t = f64::from(time_seconds);
            if t.is_finite() {
                let wrap = |rate: f32| -> f32 {
                    if rate == 0.0 {
                        return 0.0;
                    }
                    let wrapped = (f64::from(rate) * t).rem_euclid(1.0) as f32;
                    if wrapped >= 1.0 { 0.0 } else { wrapped }
                };
                let du = wrap(value.uv_scroll[0]);
                let dv = wrap(value.uv_scroll[1]);
                if du != 0.0 || dv != 0.0 {
                    for map in &mut transforms {
                        if du != 0.0 {
                            map.offset[0] += du;
                        }
                        if dv != 0.0 {
                            map.offset[1] += dv;
                        }
                    }
                }
            }
        }
        Self {
            opacity: value.opacity,
            emissive: value.emissive,
            normal_scale: value.normal_scale,
            alpha_mode: match value.alpha_mode {
                AlphaMode::Opaque => 0.,
                AlphaMode::Mask => 1.,
                AlphaMode::Blend => 2.,
            },
            alpha_cutoff: value.alpha_cutoff,
            double_sided: value.double_sided,
            use_vertex_color: value.use_vertex_color,
            foliage_wind: false,
            terrain_splatmap: false,
            occlusion_strength: value.occlusion_strength,
            clearcoat: value.clearcoat,
            clearcoat_roughness: value.clearcoat_roughness,
            sheen: value.sheen,
            sheen_roughness: value.sheen_roughness,
            rim: value.rim,
            shading: value.shading,
            transforms,
        }
    }
    #[cfg(feature = "gltf-3d")]
    pub fn imported(value: &engine_assets::Material) -> Self {
        Self {
            opacity: value.opacity,
            emissive: value.emissive,
            normal_scale: value.normal_scale,
            alpha_mode: match value.alpha_mode {
                engine_assets::AlphaMode::Opaque => 0.,
                engine_assets::AlphaMode::Mask => 1.,
                engine_assets::AlphaMode::Blend => 2.,
            },
            alpha_cutoff: value.alpha_cutoff,
            double_sided: value.double_sided,
            use_vertex_color: true,
            foliage_wind: false,
            terrain_splatmap: false,
            occlusion_strength: value.occlusion_strength,
            clearcoat: 0.,
            clearcoat_roughness: 0.,
            sheen: 0.,
            sheen_roughness: 0.,
            rim: 0.,
            // Shared GLB import preserves its existing PBR contract.
            shading: engine_model::MaterialShading::Pbr,
            transforms: value
                .texture_transforms
                .map(|map| engine_model::TextureTransform {
                    offset: map.offset,
                    scale: map.scale,
                    rotation: map.rotation,
                    tex_coord: map.tex_coord,
                }),
        }
    }
    #[inline]
    pub fn instance_flags(self) -> f32 {
        (if self.double_sided { 1. } else { 0. })
            + (if !self.use_vertex_color { 4. } else { 0. })
            + (if self.foliage_wind { 8. } else { 0. })
            + (if self.terrain_splatmap { 16. } else { 0. })
    }
    pub fn parameters(self, normal_map: bool) -> [u32; 52] {
        let mut bits = [0u32; 52];
        let all_default_transforms = self.transforms.iter().all(is_identity_transform);
        bits[0] = self.emissive[0].to_bits();
        bits[1] = self.emissive[1].to_bits();
        bits[2] = self.emissive[2].to_bits();
        bits[3] = self.normal_scale.to_bits();
        bits[4] = self.alpha_mode.to_bits();
        bits[5] = self.alpha_cutoff.to_bits();
        bits[6] = if normal_map { ONE_BITS } else { ZERO_BITS };
        // Existing tangents belong to UV0. A transformed/UV1 normal map
        // derives its tangent frame from the selected transformed UV instead.
        bits[7] = if all_default_transforms
            || self.transforms[1] == engine_model::TextureTransform::default()
        {
            ONE_BITS
        } else {
            ZERO_BITS
        };
        bits[8] = self.occlusion_strength.to_bits();
        bits[9] = match self.shading {
            engine_model::MaterialShading::Pbr => ZERO_BITS,
            engine_model::MaterialShading::Unlit => ONE_BITS,
            engine_model::MaterialShading::Toon => 2.0f32.to_bits(),
        };
        if all_default_transforms {
            bits[12..52].copy_from_slice(&DEFAULT_TRANSFORM_BITS);
            bits[19] = self.clearcoat.to_bits();
            bits[27] = self.clearcoat_roughness.to_bits();
            bits[35] = self.sheen.to_bits();
            bits[43] = self.sheen_roughness.to_bits();
            bits[51] = self.rim.to_bits();
            return bits;
        }
        let extras = [
            self.clearcoat,
            self.clearcoat_roughness,
            self.sheen,
            self.sheen_roughness,
            self.rim,
        ];
        for (index, (map, extra)) in self.transforms.iter().zip(extras).enumerate() {
            let start = 12 + index * 8;
            let (cos_r, sin_r) = if map.rotation.to_bits() == ZERO_BITS {
                (1.0f32, 0.0f32)
            } else {
                let (sin_r, cos_r) = map.rotation.sin_cos();
                (cos_r, sin_r)
            };
            bits[start] = map.offset[0].to_bits();
            bits[start + 1] = map.offset[1].to_bits();
            bits[start + 2] = map.scale[0].to_bits();
            bits[start + 3] = map.scale[1].to_bits();
            bits[start + 4] = cos_r.to_bits();
            bits[start + 5] = sin_r.to_bits();
            bits[start + 6] = (map.tex_coord as f32).to_bits();
            bits[start + 7] = extra.to_bits();
        }
        bits
    }
    pub fn blended(self) -> bool {
        self.alpha_mode == 2.
    }
}

/// Bound expanded primitive draws before cloning keys or allocating instance data.
/// Cached GLB parts can multiply the authored entity count substantially.
pub(super) fn admit_instances(current: usize, additional: usize) -> Result<usize, String> {
    current
        .checked_add(additional)
        .filter(|count| *count <= 50_000)
        .ok_or_else(|| "Renderer exceeds the 50,000 primitive-instance budget".into())
}
