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
    pub translucency: f32,
    pub transmission: f32,
    pub ior: f32,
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
            translucency: 0.,
            transmission: 0.,
            ior: DEFAULT_IOR,
            shading: engine_model::MaterialShading::Pbr,
            transforms: [engine_model::TextureTransform::default(); 5],
        }
    }
}
const ZERO_BITS: u32 = 0.0f32.to_bits();
const ONE_BITS: u32 = 1.0f32.to_bits();
const HALF_BITS: u32 = 0.5f32.to_bits();
const DEFAULT_IOR: f32 = 1.5;
const PACK_SCALE: f32 = 65535.0;

/// Pack a 1-bit `tex_coord` (`0` or `1`) together with a `[0, 1]` scalar (`translucency` or
/// `transmission`) into an exact integer `f32` (`(q << 1) | tc`), keeping `0.0` / `1.0` bit-exact
/// when `value == 0.0`.
#[inline]
fn pack_tex_coord_and_unit(tex_coord: u32, value: f32) -> f32 {
    let tc = tex_coord & 1;
    let clamped = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let q = (clamped * PACK_SCALE).round() as u32;
    ((q << 1) | tc) as f32
}

/// Pack a 1-bit `tex_coord` (`0` or `1`) together with dielectric IOR in `[1.0, 2.5]` into an
/// exact integer `f32`, using code `0` as the sentinel for default `1.5` so default parameters
/// remain bit-identical (`0.0` / `1.0`).
#[inline]
fn pack_tex_coord_and_ior(tex_coord: u32, ior: f32) -> f32 {
    let tc = tex_coord & 1;
    if !ior.is_finite() || ior == DEFAULT_IOR {
        return tc as f32;
    }
    let t = ((ior.clamp(1.0, 2.5) - 1.0) / 1.5).clamp(0.0, 1.0);
    let q = (t * PACK_SCALE).round() as u32 + 1;
    ((q << 1) | tc) as f32
}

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
            translucency: value.translucency,
            transmission: value.transmission,
            ior: value.ior,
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
            translucency: 0.,
            transmission: 0.,
            ior: DEFAULT_IOR,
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
            bits[18] = pack_tex_coord_and_unit(0, self.translucency).to_bits();
            bits[26] = pack_tex_coord_and_unit(0, self.transmission).to_bits();
            bits[34] = pack_tex_coord_and_ior(0, self.ior).to_bits();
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
            let packed_z = match index {
                0 => pack_tex_coord_and_unit(map.tex_coord, self.translucency),
                1 => pack_tex_coord_and_unit(map.tex_coord, self.transmission),
                2 => pack_tex_coord_and_ior(map.tex_coord, self.ior),
                _ => map.tex_coord as f32,
            };
            bits[start + 6] = packed_z.to_bits();
            bits[start + 7] = extra.to_bits();
        }
        bits
    }
    pub fn blended(self) -> bool {
        self.alpha_mode == 2.
    }
}

/// Pack the 5-bit absent/white-fallback texture skip mask (`bit 0 = skip base_color`,
/// `bit 1 = skip normal`, `bit 2 = skip metallic_roughness`, `bit 3 = skip emissive`,
/// `bit 4 = skip occlusion`) alongside `tex_coord_3` into `params[42]`
/// (`_engine_surface.transforms[3].rotation_set.z`). Default `0.0` skips nothing,
/// preserving compatibility with direct `arena.wgsl` unit tests while skipping white
/// fallback fetches on all admitted scene materials.
#[inline]
pub(super) fn encode_texture_skip_mask(params: &mut [u32; 52], present: [bool; 5]) {
    let mut skip_mask = 0u32;
    for (i, &has_map) in present.iter().enumerate() {
        if !has_map {
            skip_mask |= 1u32 << i;
        }
    }
    let tc = (f32::from_bits(params[42]).abs().round() as u32) & 1u32;
    params[42] = (((skip_mask << 1) | tc) as f32).to_bits();
}

/// Bound expanded primitive draws before cloning keys or allocating instance data.
/// Cached GLB parts can multiply the authored entity count substantially.
pub(super) fn admit_instances(current: usize, additional: usize) -> Result<usize, String> {
    current
        .checked_add(additional)
        .filter(|count| *count <= 50_000)
        .ok_or_else(|| "Renderer exceeds the 50,000 primitive-instance budget".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave17_translucency_transmission_ior_pack_cleanly_and_keep_defaults_bit_exact() {
        let default = Values::default().parameters(false);
        assert_eq!(default, DEFAULT_PARAMETERS);
        assert_eq!(default[18], ZERO_BITS);
        assert_eq!(default[26], ZERO_BITS);
        assert_eq!(default[34], ZERO_BITS);

        let mut custom = RenderMaterialFeatures {
            translucency: 0.75,
            transmission: 0.9,
            ior: 1.333,
            ..Default::default()
        };
        custom.texture_transforms.color.tex_coord = 1;
        custom.texture_transforms.normal.tex_coord = 0;
        custom.texture_transforms.metallic_roughness.tex_coord = 1;
        let params = Values::authored(&custom).parameters(false);
        assert_ne!(params[18], default[18]);
        assert_ne!(params[26], default[26]);
        assert_ne!(params[34], default[34]);

        // Unpack using exact WGSL formula and verify both tex_coord and PBR scalar precision.
        let p0 = f32::from_bits(params[18]).round() as u32;
        assert_eq!(p0 & 1, 1);
        let translucency = (p0 >> 1) as f32 / PACK_SCALE;
        assert!((translucency - 0.75).abs() < 1e-4);

        let p1 = f32::from_bits(params[26]).round() as u32;
        assert_eq!(p1 & 1, 0);
        let transmission = (p1 >> 1) as f32 / PACK_SCALE;
        assert!((transmission - 0.9).abs() < 1e-4);

        let p2 = f32::from_bits(params[34]).round() as u32;
        assert_eq!(p2 & 1, 1);
        let ior_code = p2 >> 1;
        assert!(ior_code > 0);
        let ior = 1.0 + (ior_code - 1) as f32 * (1.5 / PACK_SCALE);
        assert!((ior - 1.333).abs() < 1e-4);

        // Distinct values must never collide in parameter keys.
        let other = RenderMaterialFeatures {
            ior: 1.52,
            ..custom
        };
        assert_ne!(Values::authored(&other).parameters(false), params);
    }
}
