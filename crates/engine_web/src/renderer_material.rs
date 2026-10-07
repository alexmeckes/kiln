//! Presentation-only material factors shared by imported and authored surfaces.
use engine_runtime::{AlphaMode, RenderMaterialFeatures};

#[derive(Clone, Copy, Debug)]
pub(super) struct Values {
    pub opacity: f32,
    pub emissive: [f32; 3],
    pub normal_scale: f32,
    pub alpha_mode: f32,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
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
        }
    }
}
impl Values {
    pub fn authored(value: &RenderMaterialFeatures) -> Self {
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
        }
    }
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
        }
    }
    pub fn parameters(self, normal_map: bool) -> [u32; 8] {
        [
            self.emissive[0],
            self.emissive[1],
            self.emissive[2],
            self.normal_scale,
            self.alpha_mode,
            self.alpha_cutoff,
            if normal_map { 1. } else { 0. },
            0.,
        ]
        .map(f32::to_bits)
    }
    pub fn blended(self) -> bool {
        self.alpha_mode == 2.
    }
}

/// Sorting is per primitive instance, far-to-near in camera view depth. Equal
/// depths retain the deterministic entity/primitive traversal order. This is not
/// order-independent transparency for intersecting or concave triangles.
pub(super) fn sort_transparent<T>(draws: &mut [(f32, T)]) {
    draws.sort_by(|left, right| right.0.total_cmp(&left.0));
}

/// Bound expanded primitive draws before cloning keys or allocating instance data.
/// Cached GLB parts can multiply the authored entity count substantially.
pub(super) fn admit_instances(current: usize, additional: usize) -> Result<usize, String> {
    current
        .checked_add(additional)
        .filter(|count| *count <= 50_000)
        .ok_or_else(|| "Renderer exceeds the 50,000 primitive-instance budget".into())
}
