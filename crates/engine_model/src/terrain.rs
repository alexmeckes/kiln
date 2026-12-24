//! Bounded authored heightfields shared by render generation and fixed collision.
use crate::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry, Diagnostic,
    TRANSFORM,
};
mod expansion;
pub use expansion::*;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

pub const TERRAIN: &str = "engine.terrain@1";
pub const MAX_TERRAINS: usize = 16;
/// Samples along one axis of one terrain.
pub const MAX_TERRAIN_AXIS: usize = 129;
/// Every admitted owner may use its full resolution.
pub const MAX_TERRAIN_SAMPLES: usize = MAX_TERRAINS * MAX_TERRAIN_AXIS * MAX_TERRAIN_AXIS;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainLayer {
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<TerrainTexture>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainDefinition {
    /// Columns (+X), rows (+Z). Each axis has a power-of-two cell count.
    pub samples: [u32; 2],
    /// Local XZ extent; the grid is centered at the owner's origin.
    pub size: [f32; 2],
    /// Row-major heights in local metres, with no hidden height scaling.
    pub heights: Vec<f32>,
    pub layers: Vec<TerrainLayer>,
    /// Empty selects layer 0. Otherwise one normalized four-lane weight per sample.
    #[serde(default)]
    pub weights: Vec<[f32; 4]>,
    /// World camera distances for step2 and step4; empty uses full resolution.
    #[serde(default)]
    pub lod_distances: Vec<f32>,
    /// Fraction of each LOD interval used for a continuous geometric transition.
    #[serde(default)]
    pub lod_transition: f32,
    /// Empty means no holes; otherwise one removed-cell flag per XZ cell.
    #[serde(default)]
    pub holes: Vec<bool>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub weights: [f32; 4],
    pub target_height: f32,
    pub target_normal: [f32; 3],
}
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainMesh {
    pub vertices: Vec<TerrainVertex>,
    pub indices: Vec<u32>,
}
fn range(v: f32, min: f32, max: f32) -> bool {
    v.is_finite() && (min..=max).contains(&v)
}
impl TerrainDefinition {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .samples
            .iter()
            .any(|n| !(3..=MAX_TERRAIN_AXIS as u32).contains(n) || !(n - 1).is_power_of_two())
            || self.size.iter().any(|v| !range(*v, 0.1, 1000.))
            || self.heights.len() != self.samples[0] as usize * self.samples[1] as usize
            || self.heights.iter().any(|v| !range(*v, -1000., 1000.))
        {
            return Err("Terrain needs 3..129 samples/axis, power-of-two cell counts, size 0.1..1000, and one finite height [-1000,1000] per sample".into());
        }
        if !(1..=4).contains(&self.layers.len())
            || self.layers.iter().any(|l| {
                l.color.iter().any(|v| !range(*v, 0., 1.))
                    || !range(l.roughness, 0.04, 1.)
                    || !range(l.metallic, 0., 1.)
                    || l.texture.as_ref().is_some_and(|t| t.validate().is_err())
            })
        {
            return Err(
                "Terrain needs 1..4 linear RGB PBR layers (roughness 0.04..1, metallic 0..1)"
                    .into(),
            );
        }
        if !self.weights.is_empty()
            && (self.weights.len() != self.heights.len()
                || self.weights.iter().any(|w| {
                    w.iter().any(|v| !range(*v, 0., 1.))
                        || (w.iter().sum::<f32>() - 1.).abs() > 1e-5
                        || w[self.layers.len()..].iter().any(|v| *v != 0.)
                }))
        {
            return Err("Terrain weights must be empty or one normalized four-lane sample; unused layers have zero weight".into());
        }
        if self.lod_distances.len() > 2
            || self
                .lod_distances
                .iter()
                .any(|v| !range(*v, 0.01, 1_000_000.))
            || self.lod_distances.windows(2).any(|w| w[0] >= w[1])
            || self
                .samples
                .iter()
                .any(|n| n - 1 < 1 << self.lod_distances.len())
        {
            return Err("Terrain LOD needs up to 2 increasing positive distances and enough cells for each tier".into());
        }
        if !range(self.lod_transition, 0., 0.5)
            || (!self.holes.is_empty()
                && self.holes.len() != ((self.samples[0] - 1) * (self.samples[1] - 1)) as usize)
        {
            return Err(
                "Terrain transition fraction must be 0..0.5 and holes empty or one flag per cell"
                    .into(),
            );
        }
        Ok(())
    }
    pub fn source_hash(&self) -> Result<String, String> {
        struct HashWriter<'a>(&'a mut Sha256);
        impl std::io::Write for HashWriter<'_> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.update(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        self.validate()?;
        let mut hasher = Sha256::new();
        serde_json::to_writer(&mut HashWriter(&mut hasher), self).map_err(|e| e.to_string())?;
        Ok(format!("{:x}", hasher.finalize()))
    }
    pub fn tier(&self, distance: f32) -> usize {
        if self.holes.iter().any(|v| *v) {
            return 0;
        }
        self.lod_distances
            .iter()
            .take_while(|d| distance >= **d)
            .count()
    }
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let lo = self.heights.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = self
            .heights
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        (
            [-self.size[0] * 0.5, lo, -self.size[1] * 0.5],
            [self.size[0] * 0.5, hi, self.size[1] * 0.5],
        )
    }
    pub fn mesh(&self, tier: usize) -> Result<TerrainMesh, String> {
        self.validate()?;
        if tier > self.lod_distances.len() {
            return Err("Terrain tier is not authored".into());
        }
        let [nx, nz] = self.samples.map(|v| v as usize);
        let index = |x: usize, z: usize| (z * nx + x) as u32;
        let height = |x: usize, z: usize| self.heights[z * nx + x];
        let mut vertices = Vec::with_capacity(nx * nz);
        for z in 0..nz {
            for x in 0..nx {
                let xl = x.saturating_sub(1);
                let xr = (x + 1).min(nx - 1);
                let zl = z.saturating_sub(1);
                let zr = (z + 1).min(nz - 1);
                let dx = (height(xr, z) - height(xl, z))
                    / ((xr - xl) as f32 * self.size[0] / (nx - 1) as f32);
                let dz = (height(x, zr) - height(x, zl))
                    / ((zr - zl) as f32 * self.size[1] / (nz - 1) as f32);
                let normal = Vec3::new(-dx, 1., -dz).normalize().to_array();
                let weights = self
                    .weights
                    .get(z * nx + x)
                    .copied()
                    .unwrap_or([1., 0., 0., 0.]);
                let mut color = Vec3::ZERO;
                let mut roughness = 0.;
                let mut metallic = 0.;
                // Normalize the admitted tolerance so neutral attributes stay neutral.
                let sum = weights.iter().sum::<f32>();
                for (layer, w) in self.layers.iter().zip(weights) {
                    color += Vec3::from_array(layer.color) * (w / sum);
                    roughness += layer.roughness * (w / sum);
                    metallic += layer.metallic * (w / sum);
                }
                let uv = [x as f32 / (nx - 1) as f32, z as f32 / (nz - 1) as f32];
                vertices.push(TerrainVertex {
                    position: [
                        (uv[0] - 0.5) * self.size[0],
                        height(x, z),
                        (uv[1] - 0.5) * self.size[1],
                    ],
                    normal,
                    uv,
                    color: color.to_array(),
                    roughness,
                    metallic,
                    weights: weights.map(|w| w / sum),
                    target_height: height(x, z),
                    target_normal: normal,
                });
            }
        }
        let step = if self.holes.iter().any(|v| *v) {
            1
        } else {
            1 << tier
        };
        let mut indices = Vec::new();
        for z in (0..nz - 1).step_by(step) {
            for x in (0..nx - 1).step_by(step) {
                if step == 1 {
                    if self.holes.get(z * (nx - 1) + x).copied().unwrap_or(false) {
                        continue;
                    }
                    // Exact Parry heightfield diagonal and upward winding.
                    indices.extend([
                        index(x, z),
                        index(x, z + 1),
                        index(x + 1, z),
                        index(x, z + 1),
                        index(x + 1, z + 1),
                        index(x + 1, z),
                    ]);
                } else {
                    // Every tier retains every boundary sample. Interior edges only
                    // connect coarse corners; each coarse cell fans from a source sample.
                    let center = index(x + step / 2, z + step / 2);
                    let mut ring = vec![index(x, z)];
                    for d in (1..=step).filter(|d| x == 0 || *d == step) {
                        ring.push(index(x, z + d));
                    }
                    for d in (1..=step).filter(|d| z + step == nz - 1 || *d == step) {
                        ring.push(index(x + d, z + step));
                    }
                    for d in (1..=step).filter(|d| x + step == nx - 1 || *d == step) {
                        ring.push(index(x + step, z + step - d));
                    }
                    for d in (1..step).filter(|_| z == 0) {
                        ring.push(index(x + step - d, z));
                    }
                    for i in 0..ring.len() {
                        indices.extend([center, ring[i], ring[(i + 1) % ring.len()]]);
                    }
                }
            }
        }
        Ok(TerrainMesh { vertices, indices })
    }
}
pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<TerrainDefinition>(TERRAIN,json!({"requires":[TRANSFORM],"description":"Bounded centered XZ heightfield; rows advance+Z. Shared render/fixed collision source. Up to 4 PBR vertex blends and 3 edge-preserving distance tiers.","fields":{"samples":{"type":"uint2","min":3,"max":MAX_TERRAIN_AXIS,"cell_count":"power_of_two"},"size":{"type":"float2","minimum":0.1,"maximum":1000},"heights":{"type":"array","items":"number","minimum":-1000,"maximum":1000,"length":"samples.x*samples.y"},"layers":{"type":"array","min_length":1,"max_length":4,"items":{"color":"linear_rgb","roughness":"0.04..1","metallic":"0..1","texture":{"optional":true,"asset":"SHA256 texture","meters_per_repeat":"0.001..10000","projection":"xz|triplanar"}}},"weights":{"type":"array","items":"normalized_float4","default":[]},"holes":{"type":"array","items":"boolean","length":"empty or (samples.x-1)*(samples.y-1)","default":[]},"lod_transition":{"type":"number","minimum":0,"maximum":0.5,"default":0},"lod_distances":{"type":"array","items":"increasing_positive_world_distance","max_length":2,"default":[]}},"scene_budget":{"terrains":MAX_TERRAINS,"samples":MAX_TERRAIN_SAMPLES}}),TerrainDefinition::validate).expect("terrain contract");
    registry
        .register_component_asset_references(
            TERRAIN,
            vec![AssetReferenceDeclaration::new(
                AssetKind::Texture,
                [
                    AssetPathSegment::field("layers"),
                    AssetPathSegment::array_items(4),
                    AssetPathSegment::optional_field("texture"),
                    AssetPathSegment::field("asset"),
                ],
            )],
        )
        .expect("terrain layer textures");
    registry
        .register_scene_validator("engine.terrain.ownership@1", |scene| {
            let mut errors = Vec::new();
            let mut count = 0;
            let mut samples = 0;
            for (id, entity) in &scene.entities {
                if let Some(value) = entity.components.get(TERRAIN) {
                    count += 1;
                    if let Ok(source) = TerrainDefinition::deserialize(value) {
                        samples += source.heights.len();
                        if source.layers.iter().any(|l|l.texture.is_some()) && entity.components.contains_key("engine.surface@1") {
                            errors.push(Diagnostic::new("terrain_surface",format!("/entities/{id}/components/{TERRAIN}"),"Textured terrain owns its fragment texture slots and cannot share a custom surface program"));
                        }
                    }
                    if entity
                        .components
                        .get("engine.material@1")
                        .and_then(|v| v.get("texture_transforms"))
                        .and_then(|v| v.as_object())
                        .is_some_and(|maps| {
                            maps.values()
                                .any(|v| v.get("tex_coord").and_then(|v| v.as_u64()) == Some(1))
                        })
                    {
                        errors.push(Diagnostic::new(
                            "terrain_uv",
                            format!("/entities/{id}/components/{TERRAIN}"),
                            "Terrain material maps must select UV0",
                        ));
                    }
                    for key in [
                        "engine.mesh@1",
                        "engine.shape@1",
                        "engine.skin@1",
                        "engine.morph_weights@1",
                        "engine.lod@1",
                        "engine.sprite@1",
                        "engine.tilemap@1",
                    ] {
                        if entity.components.contains_key(key) {
                            errors.push(Diagnostic::new(
                                "terrain_owner",
                                format!("/entities/{id}/components/{TERRAIN}"),
                                format!("Terrain cannot share geometry ownership with {key}"),
                            ));
                        }
                    }
                }
            }
            if count > MAX_TERRAINS || samples > MAX_TERRAIN_SAMPLES {
                errors.push(Diagnostic::new(
                    "terrain_capacity",
                    "/entities",
                    format!("Terrain exceeds {MAX_TERRAINS} owners or {MAX_TERRAIN_SAMPLES} samples"),
                ));
            }
            errors
        })
        .expect("terrain scene contract");
}
