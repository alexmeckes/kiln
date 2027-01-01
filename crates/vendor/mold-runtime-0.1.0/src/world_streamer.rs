//! Kiln `WorldStreamer`: lazy byte-range `MOLDPAK1` streaming, distance-based LOD selection,
//! and `< 1 µs` per-tile 2D uniform-grid terrain height/normal sampling.

use crate::error::{Result as RuntimeResult, RuntimeError, invalid};
#[cfg(feature = "fs")]
use crate::moldpack::FilePackSource;
use crate::moldpack::{
    MemoryPackSource, MoldPack, MoldPackIndex, PackAsset, PackEntryRef, PackSceneInstance,
    PackSource,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
#[cfg(feature = "fs")]
use std::path::Path;

/// Configuration for distance-based [`WorldStreamer`] camera streaming and hysteresis eviction.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct WorldStreamerConfig {
    /// Distance threshold within which assets are decoded and retained.
    pub load_radius: f32,
    /// Distance threshold beyond which cached assets are evicted (`>= load_radius`).
    pub unload_radius: f32,
}

impl Default for WorldStreamerConfig {
    fn default() -> Self {
        Self {
            load_radius: 64.0,
            unload_radius: 96.0,
        }
    }
}

const IDENTITY_MAT4: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Deterministic delta produced by [`WorldStreamer::update_camera`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamingDelta {
    /// Asset names freshly decoded and cached during this update (sorted).
    pub loaded: Vec<String>,
    /// Asset names evicted from the cache during this update (sorted).
    pub unloaded: Vec<String>,
    /// Total number of assets remaining in memory after this update.
    pub active_asset_count: usize,
}

/// Exact barycentric terrain height and normal sample at a world `(x, y)` position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainSample {
    /// Interpolated world-space Z elevation.
    pub height: f32,
    /// Unit upward-facing interpolated world-space surface normal.
    pub normal: [f32; 3],
    /// Name of the terrain tile asset that supplied this sample.
    pub tile_name: String,
}

/// Zero-allocation barycentric terrain height and normal sample borrowing the tile name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainSampleRef<'a> {
    /// Interpolated world-space Z elevation.
    pub height: f32,
    /// Unit upward-facing interpolated world-space surface normal.
    pub normal: [f32; 3],
    /// Name of the terrain tile asset that supplied this sample.
    pub tile_name: &'a str,
}

impl TerrainSampleRef<'_> {
    /// Convert into an owned [`TerrainSample`].
    pub fn to_owned(self) -> TerrainSample {
        TerrainSample {
            height: self.height,
            normal: self.normal,
            tile_name: self.tile_name.to_owned(),
        }
    }
}

/// Six inward-facing normalized clip-space frustum planes (`a*x + b*y + c*z + d >= 0` inside).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Frustum {
    /// `[left, right, bottom, top, near, far]` normalized plane equations `[a, b, c, d]`.
    pub planes: [[f32; 4]; 6],
}

impl Frustum {
    /// Extract 6 normalized inward-facing frustum planes from a column-major 4×4 `view_proj`
    /// matrix using Gribb–Hartmann extraction (`[-w, w]` clip space).
    pub fn from_view_proj(m: [f32; 16]) -> Self {
        let row = |r: usize| [m[r], m[4 + r], m[8 + r], m[12 + r]];
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);
        let normalize_plane = |p: [f32; 4]| -> [f32; 4] {
            let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            if len.is_finite() && len > 1e-12 {
                [p[0] / len, p[1] / len, p[2] / len, p[3] / len]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            }
        };
        let add4 = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
        let sub4 = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
        Self {
            planes: [
                normalize_plane(add4(r3, r0)), // left
                normalize_plane(sub4(r3, r0)), // right
                normalize_plane(add4(r3, r1)), // bottom
                normalize_plane(sub4(r3, r1)), // top
                normalize_plane(add4(r3, r2)), // near
                normalize_plane(sub4(r3, r2)), // far
            ],
        }
    }

    /// Extract 6 normalized frustum planes for `[0, w]` depth clip space (WebGPU / Vulkan / DX12).
    pub fn from_view_proj_zero_to_one(m: [f32; 16]) -> Self {
        let mut f = Self::from_view_proj(m);
        let r2 = [m[2], m[6], m[10], m[14]];
        let len = (r2[0] * r2[0] + r2[1] * r2[1] + r2[2] * r2[2]).sqrt();
        if len.is_finite() && len > 1e-12 {
            f.planes[4] = [r2[0] / len, r2[1] / len, r2[2] / len, r2[3] / len];
        }
        f
    }

    /// Zero-allocation sphere-vs-frustum intersection test.
    #[inline]
    pub fn intersects_sphere(&self, center: [f32; 3], radius: f32) -> bool {
        if center.iter().any(|c| !c.is_finite()) || !radius.is_finite() || radius < 0.0 {
            return false;
        }
        for p in &self.planes {
            let signed_dist = p[0] * center[0] + p[1] * center[1] + p[2] * center[2] + p[3];
            if signed_dist < -radius {
                return false;
            }
        }
        true
    }

    /// Zero-allocation AABB-vs-frustum intersection test (positive-vertex test).
    #[inline]
    pub fn intersects_aabb(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        for p in &self.planes {
            let px = if p[0] >= 0.0 { max[0] } else { min[0] };
            let py = if p[1] >= 0.0 { max[1] } else { min[1] };
            let pz = if p[2] >= 0.0 { max[2] } else { min[2] };
            if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
                return false;
            }
        }
        true
    }
}

/// Dirty-tracked GPU instanced draw batch grouped by `(asset_name, lod_index)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct InstanceBatch {
    pub asset_name: String,
    pub lod_index: usize,
    pub transforms: Vec<[f32; 16]>,
    /// Monotonic generation incremented only when this batch's transform buffer changes.
    pub generation: u64,
    /// `true` iff this batch changed since the previous [`WorldStreamer::build_instance_batches`] call.
    pub dirty: bool,
}

#[derive(Clone, Debug)]
struct CachedBatch {
    transforms: Vec<[f32; 16]>,
    generation: u64,
}

/// Lightweight scene-placement metadata tracked for streaming and spatial queries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamedInstance {
    pub name: String,
    pub asset_name: String,
    pub layer: String,
    pub bounds_center: [f32; 3],
    pub bounds_radius: f32,
    pub translation: [f32; 3],
    pub rotation_quat: [f32; 4],
    pub scale: [f32; 3],
    pub matrix: [f32; 16],
}

#[derive(Clone, Copy, Debug)]
struct TerrainTri {
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
    e0x: f32,
    e0y: f32,
    e1x: f32,
    e1y: f32,
    inv_det: f32,
    n0: [f32; 3],
    n1: [f32; 3],
    n2: [f32; 3],
    face_normal: [f32; 3],
}

/// Self-contained per-tile 2D CSR uniform grid for O(1) barycentric height queries without
/// rebuilding unrelated tiles when streaming or evicting chunks.
#[derive(Clone, Debug)]
struct TileHeightGrid {
    tris: Vec<TerrainTri>,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    cell_size: f32,
    inv_cell_size: f32,
    nx: usize,
    ny: usize,
    cell_offsets: Vec<u32>,
    cell_tris: Vec<u32>,
}

impl TileHeightGrid {
    fn from_triangles(tris: Vec<TerrainTri>) -> Option<Self> {
        if tris.is_empty() {
            return None;
        }

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut span_sum = 0.0_f64;

        for t in &tris {
            let tx_min = t.v0[0].min(t.v1[0]).min(t.v2[0]);
            let tx_max = t.v0[0].max(t.v1[0]).max(t.v2[0]);
            let ty_min = t.v0[1].min(t.v1[1]).min(t.v2[1]);
            let ty_max = t.v0[1].max(t.v1[1]).max(t.v2[1]);
            min_x = min_x.min(tx_min);
            max_x = max_x.max(tx_max);
            min_y = min_y.min(ty_min);
            max_y = max_y.max(ty_max);
            span_sum += f64::from((tx_max - tx_min).max(ty_max - ty_min));
        }

        if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
            return None;
        }

        const MAX_TILE_CELLS: usize = 64;
        let span_x = (max_x - min_x).max(1e-3);
        let span_y = (max_y - min_y).max(1e-3);
        let avg_tri_span = (span_sum / tris.len() as f64) as f32;
        let min_cell = span_x.max(span_y) / (MAX_TILE_CELLS as f32);
        let cell_size = (avg_tri_span * 1.25).max(min_cell).max(1e-3);
        let inv_cell_size = 1.0 / cell_size;
        let nx = ((span_x * inv_cell_size).ceil() as usize).clamp(1, MAX_TILE_CELLS);
        let ny = ((span_y * inv_cell_size).ceil() as usize).clamp(1, MAX_TILE_CELLS);
        let cell_count = nx * ny;
        let pad = cell_size * 1e-3;

        let mut counts = vec![0u32; cell_count];
        for t in &tris {
            let (cx0, cx1, cy0, cy1) = tri_cell_range(t, min_x, min_y, inv_cell_size, nx, ny, pad);
            for cy in cy0..=cy1 {
                let row = cy * nx;
                for cx in cx0..=cx1 {
                    counts[row + cx] += 1;
                }
            }
        }

        let mut cell_offsets = vec![0u32; cell_count + 1];
        let mut acc = 0u32;
        for (i, &c) in counts.iter().enumerate() {
            cell_offsets[i] = acc;
            acc = acc.saturating_add(c);
        }
        cell_offsets[cell_count] = acc;

        let mut cell_tris = vec![0u32; acc as usize];
        let mut cursor = cell_offsets[..cell_count].to_vec();
        for (tri_idx, t) in tris.iter().enumerate() {
            let (cx0, cx1, cy0, cy1) = tri_cell_range(t, min_x, min_y, inv_cell_size, nx, ny, pad);
            let idx_u32 = tri_idx as u32;
            for cy in cy0..=cy1 {
                let row = cy * nx;
                for cx in cx0..=cx1 {
                    let cell = row + cx;
                    let dst = cursor[cell] as usize;
                    cell_tris[dst] = idx_u32;
                    cursor[cell] += 1;
                }
            }
        }

        Some(Self {
            tris,
            min_x,
            min_y,
            max_x,
            max_y,
            cell_size,
            inv_cell_size,
            nx,
            ny,
            cell_offsets,
            cell_tris,
        })
    }

    #[inline]
    fn contains_xy(&self, x: f32, y: f32) -> bool {
        let eps = self.cell_size * 1e-3;
        x >= self.min_x - eps
            && x <= self.max_x + eps
            && y >= self.min_y - eps
            && y <= self.max_y + eps
    }

    #[inline]
    fn sample(&self, x: f32, y: f32) -> Option<(f32, [f32; 3])> {
        if !self.contains_xy(x, y) {
            return None;
        }
        let cx = (((x - self.min_x) * self.inv_cell_size).floor() as isize)
            .clamp(0, self.nx as isize - 1) as usize;
        let cy = (((y - self.min_y) * self.inv_cell_size).floor() as isize)
            .clamp(0, self.ny as isize - 1) as usize;
        let cell = cy * self.nx + cx;
        let start = self.cell_offsets[cell] as usize;
        let end = self.cell_offsets[cell + 1] as usize;

        const BARY_EPS: f32 = -1e-4;
        let mut best: Option<(f32, [f32; 3])> = None;

        for &tri_idx in &self.cell_tris[start..end] {
            let t = &self.tris[tri_idx as usize];
            let dx = x - t.v0[0];
            let dy = y - t.v0[1];
            let u = (dx * t.e1y - dy * t.e1x) * t.inv_det;
            let v = (t.e0x * dy - t.e0y * dx) * t.inv_det;
            let w = 1.0 - u - v;
            if u < BARY_EPS || v < BARY_EPS || w < BARY_EPS {
                continue;
            }
            let uc = u.clamp(0.0, 1.0);
            let vc = v.clamp(0.0, 1.0);
            let wc = w.clamp(0.0, 1.0);
            let inv_sum = 1.0 / (uc + vc + wc).max(1e-12);
            let b0 = wc * inv_sum;
            let b1 = uc * inv_sum;
            let b2 = vc * inv_sum;
            let z = b0 * t.v0[2] + b1 * t.v1[2] + b2 * t.v2[2];

            let better = match best {
                None => true,
                Some((best_z, _)) => z > best_z + 1e-6,
            };
            if better {
                let raw_n = [
                    b0 * t.n0[0] + b1 * t.n1[0] + b2 * t.n2[0],
                    b0 * t.n0[1] + b1 * t.n1[1] + b2 * t.n2[1],
                    b0 * t.n0[2] + b1 * t.n1[2] + b2 * t.n2[2],
                ];
                let normal = normalize_f32(raw_n)
                    .filter(|n| n[2] > 0.05)
                    .unwrap_or(t.face_normal);
                best = Some((z, normal));
            }
        }

        best
    }
}

#[inline]
fn tri_cell_range(
    t: &TerrainTri,
    min_x: f32,
    min_y: f32,
    inv_cell_size: f32,
    nx: usize,
    ny: usize,
    pad: f32,
) -> (usize, usize, usize, usize) {
    let tx_min = t.v0[0].min(t.v1[0]).min(t.v2[0]) - pad;
    let tx_max = t.v0[0].max(t.v1[0]).max(t.v2[0]) + pad;
    let ty_min = t.v0[1].min(t.v1[1]).min(t.v2[1]) - pad;
    let ty_max = t.v0[1].max(t.v1[1]).max(t.v2[1]) + pad;

    let max_cx = nx as isize - 1;
    let max_cy = ny as isize - 1;
    let cx0 = (((tx_min - min_x) * inv_cell_size).floor() as isize).clamp(0, max_cx) as usize;
    let cx1 = (((tx_max - min_x) * inv_cell_size).floor() as isize).clamp(0, max_cx) as usize;
    let cy0 = (((ty_min - min_y) * inv_cell_size).floor() as isize).clamp(0, max_cy) as usize;
    let cy1 = (((ty_max - min_y) * inv_cell_size).floor() as isize).clamp(0, max_cy) as usize;
    (cx0, cx1, cy0, cy1)
}

#[inline]
fn normalize_f32(v: [f32; 3]) -> Option<[f32; 3]> {
    let len_sq = f64::from(v[0]) * f64::from(v[0])
        + f64::from(v[1]) * f64::from(v[1])
        + f64::from(v[2]) * f64::from(v[2]);
    let len = len_sq.sqrt();
    if len > 1e-12 && len.is_finite() {
        Some([
            (f64::from(v[0]) / len) as f32,
            (f64::from(v[1]) / len) as f32,
            (f64::from(v[2]) / len) as f32,
        ])
    } else {
        None
    }
}

#[inline]
fn transform_point_mat4(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

#[inline]
fn normal_cofactor_cols(m: &[f32; 16]) -> ([[f64; 3]; 3], f64) {
    let c0 = [f64::from(m[0]), f64::from(m[1]), f64::from(m[2])];
    let c1 = [f64::from(m[4]), f64::from(m[5]), f64::from(m[6])];
    let c2 = [f64::from(m[8]), f64::from(m[9]), f64::from(m[10])];
    let cross64 = |a: [f64; 3], b: [f64; 3]| -> [f64; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let cof0 = cross64(c1, c2);
    let cof1 = cross64(c2, c0);
    let cof2 = cross64(c0, c1);
    let det = c0[0] * cof0[0] + c0[1] * cof0[1] + c0[2] * cof0[2];
    ([cof0, cof1, cof2], det)
}

#[inline]
fn transform_normal_cofactor(cof: &[[f64; 3]; 3], sign: f64, n: [f32; 3]) -> Option<[f32; 3]> {
    let nx = f64::from(n[0]);
    let ny = f64::from(n[1]);
    let nz = f64::from(n[2]);
    let out = [
        ((cof[0][0] * nx + cof[1][0] * ny + cof[2][0] * nz) * sign) as f32,
        ((cof[0][1] * nx + cof[1][1] * ny + cof[2][1] * nz) * sign) as f32,
        ((cof[0][2] * nx + cof[1][2] * ny + cof[2][2] * nz) * sign) as f32,
    ];
    normalize_f32(out)
}

#[inline]
fn dist_sq_f32(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn transformed_bounds_center_radius(
    local_bounds: ([f32; 3], [f32; 3]),
    matrix: &[f32; 16],
) -> ([f32; 3], f32) {
    let (lo, hi) = local_bounds;
    let mut w_min = [f32::INFINITY; 3];
    let mut w_max = [f32::NEG_INFINITY; 3];
    for &x in &[lo[0], hi[0]] {
        for &y in &[lo[1], hi[1]] {
            for &z in &[lo[2], hi[2]] {
                let p = transform_point_mat4(matrix, [x, y, z]);
                for k in 0..3 {
                    w_min[k] = w_min[k].min(p[k]);
                    w_max[k] = w_max[k].max(p[k]);
                }
            }
        }
    }
    let center = [
        0.5 * (w_min[0] + w_max[0]),
        0.5 * (w_min[1] + w_max[1]),
        0.5 * (w_min[2] + w_max[2]),
    ];
    let ex = 0.5 * (w_max[0] - w_min[0]);
    let ey = 0.5 * (w_max[1] - w_min[1]);
    let ez = 0.5 * (w_max[2] - w_min[2]);
    let radius = (ex * ex + ey * ey + ez * ez).sqrt();
    (center, radius)
}

fn is_terrain_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("tile_") || lower.contains("terrain") || lower.contains("heightfield")
}

fn is_terrain_layer(layer: &str) -> bool {
    let lower = layer.to_ascii_lowercase();
    lower == "terrain" || lower.contains("terrain") || lower.contains("ground")
}

fn extract_terrain_triangles(asset: &PackAsset, matrices: &[[f32; 16]]) -> Vec<TerrainTri> {
    let Some(lod0) = asset.lods.first() else {
        return Vec::new();
    };
    if lod0.positions.is_empty() || lod0.indices.len() < 3 {
        return Vec::new();
    }
    let has_normals = lod0.normals.len() == lod0.positions.len();
    let tri_count = lod0.indices.len() / 3;
    let mut out = Vec::with_capacity(tri_count * matrices.len());

    for matrix in matrices {
        let (cofactor_cols, det) = normal_cofactor_cols(matrix);
        let sign = if det < 0.0 { -1.0 } else { 1.0 };

        for tri in lod0.indices.as_chunks::<3>().0 {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= lod0.positions.len()
                || i1 >= lod0.positions.len()
                || i2 >= lod0.positions.len()
            {
                continue;
            }
            let v0 = transform_point_mat4(matrix, lod0.positions[i0]);
            let v1 = transform_point_mat4(matrix, lod0.positions[i1]);
            let v2 = transform_point_mat4(matrix, lod0.positions[i2]);

            let a = [
                f64::from(v1[0] - v0[0]),
                f64::from(v1[1] - v0[1]),
                f64::from(v1[2] - v0[2]),
            ];
            let b = [
                f64::from(v2[0] - v0[0]),
                f64::from(v2[1] - v0[1]),
                f64::from(v2[2] - v0[2]),
            ];
            let raw_fn = [
                (a[1] * b[2] - a[2] * b[1]) as f32,
                (a[2] * b[0] - a[0] * b[2]) as f32,
                (a[0] * b[1] - a[1] * b[0]) as f32,
            ];
            let Some(mut face_normal) = normalize_f32(raw_fn) else {
                continue;
            };
            if det < 0.0 {
                face_normal = [-face_normal[0], -face_normal[1], -face_normal[2]];
            }
            if face_normal[2] <= 0.1 {
                continue;
            }

            let e0x = v1[0] - v0[0];
            let e0y = v1[1] - v0[1];
            let e1x = v2[0] - v0[0];
            let e1y = v2[1] - v0[1];
            let det2d = f64::from(e0x) * f64::from(e1y) - f64::from(e0y) * f64::from(e1x);
            if det2d.abs() <= 1e-10 || !det2d.is_finite() {
                continue;
            }
            let inv_det = (1.0 / det2d) as f32;

            let (n0, n1, n2) = if has_normals {
                (
                    transform_normal_cofactor(&cofactor_cols, sign, lod0.normals[i0])
                        .unwrap_or(face_normal),
                    transform_normal_cofactor(&cofactor_cols, sign, lod0.normals[i1])
                        .unwrap_or(face_normal),
                    transform_normal_cofactor(&cofactor_cols, sign, lod0.normals[i2])
                        .unwrap_or(face_normal),
                )
            } else {
                (face_normal, face_normal, face_normal)
            };

            out.push(TerrainTri {
                v0,
                v1,
                v2,
                e0x,
                e0y,
                e1x,
                e1y,
                inv_det,
                n0,
                n1,
                n2,
                face_normal,
            });
        }
    }
    out
}

/// Lazy byte-range `MOLDPAK1` world streamer with deterministic radius-based streaming/eviction,
/// distance LOD selection, O(log N) directory lookup, and per-tile O(1) `< 1 µs` terrain height
/// sampling with zero global rebuilds.
pub struct WorldStreamer {
    source: Box<dyn PackSource>,
    index: MoldPackIndex,
    asset_index: BTreeMap<String, PackEntryRef>,
    header_flags: u32,
    instances: Vec<StreamedInstance>,
    loaded_assets: BTreeMap<String, PackAsset>,
    asset_bounds: BTreeMap<String, ([f32; 3], [f32; 3])>,
    explicit_terrain_assets: BTreeSet<String>,
    terrain_tiles: BTreeMap<String, TileHeightGrid>,
    lod_thresholds: Vec<f32>,
    batch_cache: BTreeMap<(String, usize), CachedBatch>,
    batch_generation: u64,
}

impl fmt::Debug for WorldStreamer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorldStreamer")
            .field("source_total_len", &self.source.total_len())
            .field("source_bytes_read", &self.source.bytes_read())
            .field("asset_count", &self.index.assets.len())
            .field("scene_count", &self.index.scenes.len())
            .field("instance_count", &self.instances.len())
            .field("loaded_asset_count", &self.loaded_assets.len())
            .field("terrain_tile_count", &self.terrain_tiles.len())
            .finish()
    }
}

impl WorldStreamer {
    /// Opens an indexed `MOLDPAK1` archive from any byte-range [`PackSource`] (e.g.
    /// [`FilePackSource`], [`MemoryPackSource`], or an HTTP range reader) by reading ONLY the
    /// header, directory table, and scene placement records, keeping all heavy [`PackAsset`]
    /// meshes, textures, and skins unloaded until demanded.
    pub fn from_source<S: PackSource + 'static>(mut source: S) -> RuntimeResult<Self> {
        let index = MoldPack::inspect_index_from_source(&mut source)?;
        let header_flags = index.header.flags;

        let mut asset_index = BTreeMap::new();
        for entry in &index.assets {
            asset_index.insert(entry.name.clone(), entry.clone());
        }

        let mut instances = Vec::new();
        let mut placed_assets = BTreeSet::new();

        for scene_ref in &index.scenes {
            let scene = MoldPack::load_scene_by_ref(&mut source, scene_ref)?;
            for inst in scene.instances {
                placed_assets.insert(inst.prototype.clone());
                instances.push(streamed_instance_from_pack(inst));
            }
        }

        // Synthesize deterministic origin placements for standalone unplaced assets in the index.
        for asset_ref in &index.assets {
            if !placed_assets.contains(&asset_ref.name) {
                instances.push(StreamedInstance {
                    name: asset_ref.name.clone(),
                    asset_name: asset_ref.name.clone(),
                    layer: "standalone".to_owned(),
                    bounds_center: [0.0, 0.0, 0.0],
                    bounds_radius: 1.0,
                    translation: [0.0, 0.0, 0.0],
                    rotation_quat: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    matrix: IDENTITY_MAT4,
                });
            }
        }

        Ok(Self {
            source: Box::new(source),
            index,
            asset_index,
            header_flags,
            instances,
            loaded_assets: BTreeMap::new(),
            asset_bounds: BTreeMap::new(),
            explicit_terrain_assets: BTreeSet::new(),
            terrain_tiles: BTreeMap::new(),
            lod_thresholds: vec![20.0, 50.0, 100.0],
            batch_cache: BTreeMap::new(),
            batch_generation: 0,
        })
    }

    /// Opens an indexed `MOLDPAK1` binary buffer by wrapping it in [`MemoryPackSource`] and
    /// reading ONLY the directory and scene placements until assets are demanded.
    pub fn from_moldpack_bytes(bytes: Vec<u8>) -> RuntimeResult<Self> {
        Self::from_source(MemoryPackSource::new(bytes))
    }

    /// Opens an indexed `.moldpack` file on disk using seekable [`FilePackSource`] without
    /// reading the full file into RAM.
    #[cfg(feature = "fs")]
    pub fn from_moldpack_file(path: impl AsRef<Path>) -> RuntimeResult<Self> {
        let source = FilePackSource::open(path)?;
        Self::from_source(source)
    }

    /// Lightweight `MOLDPAK1` directory index inspected at startup.
    pub fn index(&self) -> &MoldPackIndex {
        &self.index
    }

    /// Total byte length of the backing `MOLDPAK1` source.
    pub fn source_total_len(&self) -> u64 {
        self.source.total_len()
    }

    /// Cumulative bytes read from the backing [`PackSource`], if the source tracks byte counts.
    pub fn source_bytes_read(&self) -> Option<u64> {
        self.source.bytes_read()
    }

    /// Cached local-space `(min, max)` AABB bounds for `asset_name`, populated on first load and
    /// retained across evictions so subsequent distance checks stay accurate.
    pub fn asset_bounds(&self, asset_name: &str) -> Option<([f32; 3], [f32; 3])> {
        self.asset_bounds.get(asset_name).copied()
    }

    /// Number of currently indexed local per-tile terrain grids.
    pub fn terrain_tile_count(&self) -> usize {
        self.terrain_tiles.len()
    }

    fn is_terrain_asset(&self, asset_name: &str) -> bool {
        if self.explicit_terrain_assets.contains(asset_name) || is_terrain_name(asset_name) {
            return true;
        }
        self.instances
            .iter()
            .any(|inst| inst.asset_name == asset_name && is_terrain_layer(&inst.layer))
    }

    fn update_instance_bounds_for_asset(&mut self, asset_name: &str, asset: &PackAsset) {
        let Some(lod0) = asset.lods.first() else {
            return;
        };
        self.asset_bounds.insert(asset_name.to_owned(), lod0.bounds);
        for inst in &mut self.instances {
            if inst.asset_name == asset_name {
                let (center, radius) = transformed_bounds_center_radius(lod0.bounds, &inst.matrix);
                if center.iter().all(|v| v.is_finite()) && radius.is_finite() {
                    inst.bounds_center = center;
                    inst.bounds_radius = radius;
                }
            }
        }
    }

    fn index_terrain_asset_if_loaded(&mut self, asset_name: &str) {
        let Some(asset) = self.loaded_assets.get(asset_name) else {
            return;
        };
        let mut matrices: Vec<[f32; 16]> = self
            .instances
            .iter()
            .filter(|inst| inst.asset_name == asset_name)
            .map(|inst| inst.matrix)
            .collect();
        if matrices.is_empty() {
            matrices.push(IDENTITY_MAT4);
        }
        let tris = extract_terrain_triangles(asset, &matrices);
        if let Some(tile_grid) = TileHeightGrid::from_triangles(tris) {
            self.terrain_tiles.insert(asset_name.to_owned(), tile_grid);
        } else {
            self.terrain_tiles.remove(asset_name);
        }
    }

    /// Lazily streams `name` on demand from the backing [`PackSource`] using the cached O(log N)
    /// directory entry (reading ONLY that asset's byte range), caches it in deterministic
    /// `BTreeMap` storage, refreshes instance bounds, and inserts its per-tile terrain grid if it
    /// is a terrain asset.
    pub fn load_asset(&mut self, name: &str) -> Result<&PackAsset, RuntimeError> {
        if !self.loaded_assets.contains_key(name) {
            let entry = self
                .asset_index
                .get(name)
                .ok_or_else(|| invalid(format!("MOLDPAK1 asset '{name}' not found in index")))?
                .clone();
            let asset = MoldPack::load_asset_by_ref_with_flags(
                self.source.as_mut(),
                &entry,
                self.header_flags,
            )?;
            self.update_instance_bounds_for_asset(name, &asset);
            self.loaded_assets.insert(name.to_owned(), asset);
            if self.is_terrain_asset(name) {
                self.index_terrain_asset_if_loaded(name);
            }
        }
        Ok(self
            .loaded_assets
            .get(name)
            .expect("asset was just inserted"))
    }

    /// Explicitly marks `asset_name` as a terrain surface, loads it if not yet cached, and indexes
    /// its `LOD0` upward-facing triangles into its per-tile 2D heightfield grid.
    pub fn register_terrain_asset(&mut self, asset_name: &str) -> Result<(), RuntimeError> {
        self.explicit_terrain_assets.insert(asset_name.to_owned());
        if !self.loaded_assets.contains_key(asset_name) {
            self.load_asset(asset_name)?;
        } else {
            self.index_terrain_asset_if_loaded(asset_name);
        }
        Ok(())
    }

    /// Streams assets whose closest scene instance lies within `load_radius` of `camera_pos` and
    /// evicts cached assets whose closest instance exceeds `unload_radius` (hysteresis requires
    /// `unload_radius >= load_radius`). Inserts/evicts individual per-tile terrain grids with zero
    /// global rebuilds.
    pub fn update_camera(
        &mut self,
        camera_pos: [f32; 3],
        load_radius: f32,
        unload_radius: f32,
    ) -> Result<StreamingDelta, RuntimeError> {
        if camera_pos.iter().any(|v| !v.is_finite()) {
            return Err(invalid("update_camera camera_pos must be finite"));
        }
        if !load_radius.is_finite() || load_radius < 0.0 {
            return Err(invalid(
                "update_camera load_radius must be finite and nonnegative",
            ));
        }
        if !unload_radius.is_finite() || unload_radius < load_radius {
            return Err(invalid(
                "update_camera unload_radius must be finite and >= load_radius",
            ));
        }

        // Compute deterministic closest-instance squared distance per referenced asset.
        let mut min_dist_sq: BTreeMap<String, f32> = BTreeMap::new();
        for inst in &self.instances {
            let d2 = dist_sq_f32(camera_pos, inst.bounds_center);
            min_dist_sq
                .entry(inst.asset_name.clone())
                .and_modify(|cur| *cur = cur.min(d2))
                .or_insert(d2);
        }

        let load_r2 = load_radius * load_radius;
        let unload_r2 = unload_radius * unload_radius;

        let to_load: Vec<String> = min_dist_sq
            .iter()
            .filter(|(name, d2)| {
                **d2 <= load_r2
                    && !self.loaded_assets.contains_key(name.as_str())
                    && self.asset_index.contains_key(name.as_str())
            })
            .map(|(name, _)| name.clone())
            .collect();

        let to_unload: Vec<String> = self
            .loaded_assets
            .keys()
            .filter(|name| {
                min_dist_sq
                    .get(name.as_str())
                    .is_none_or(|&d2| d2 > unload_r2)
            })
            .cloned()
            .collect();

        let mut loaded = Vec::with_capacity(to_load.len());
        for name in to_load {
            let entry = self
                .asset_index
                .get(&name)
                .expect("checked in to_load filter")
                .clone();
            let asset = MoldPack::load_asset_by_ref_with_flags(
                self.source.as_mut(),
                &entry,
                self.header_flags,
            )?;
            self.update_instance_bounds_for_asset(&name, &asset);
            self.loaded_assets.insert(name.clone(), asset);
            if self.is_terrain_asset(&name) {
                self.index_terrain_asset_if_loaded(&name);
            }
            loaded.push(name);
        }

        let mut unloaded = Vec::with_capacity(to_unload.len());
        for name in to_unload {
            self.loaded_assets.remove(&name);
            self.terrain_tiles.remove(&name);
            unloaded.push(name);
        }

        Ok(StreamingDelta {
            loaded,
            unloaded,
            active_asset_count: self.loaded_assets.len(),
        })
    }

    /// Deterministically selects a LOD index for a currently loaded `asset_name` based on
    /// ascending distance `thresholds` (e.g. `[15.0, 40.0, 80.0]`), clamped to `0..asset.lods.len()`.
    pub fn select_lod(&self, asset_name: &str, distance: f32, thresholds: &[f32]) -> Option<usize> {
        let asset = self.loaded_assets.get(asset_name)?;
        if asset.lods.is_empty() || !distance.is_finite() {
            return None;
        }
        let mut lod = 0usize;
        for &t in thresholds {
            if distance >= t {
                lod += 1;
            } else {
                break;
            }
        }
        Some(lod.min(asset.lods.len() - 1))
    }

    /// Zero-allocation O(1) per-tile 2D uniform spatial grid lookup over all currently loaded
    /// terrain tiles, returning exact barycentric interpolated elevation, unit upward normal, and
    /// borrowed `&str` source tile name.
    #[inline]
    pub fn sample_terrain_ref(&self, x: f32, y: f32) -> Option<TerrainSampleRef<'_>> {
        if self.terrain_tiles.is_empty() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let mut best: Option<TerrainSampleRef<'_>> = None;
        for (tile_name, tile_grid) in &self.terrain_tiles {
            if !tile_grid.contains_xy(x, y) {
                continue;
            }
            if let Some((height, normal)) = tile_grid.sample(x, y) {
                let better = match best {
                    None => true,
                    // `BTreeMap` iterates in deterministic ascending `tile_name` order, so strict
                    // `height > cur.height + 1e-6` deterministically keeps the lowest tile name on
                    // ties without needing an extra string comparison.
                    Some(cur) => height > cur.height + 1e-6,
                };
                if better {
                    best = Some(TerrainSampleRef {
                        height,
                        normal,
                        tile_name: tile_name.as_str(),
                    });
                }
            }
        }
        best
    }

    /// O(1) per-tile 2D uniform spatial grid lookup over all currently loaded terrain tiles,
    /// returning an owned [`TerrainSample`]. Prefer [`Self::sample_terrain_ref`] in zero-allocation
    /// hot loops.
    #[inline]
    pub fn sample_terrain_height(&self, x: f32, y: f32) -> Option<TerrainSample> {
        self.sample_terrain_ref(x, y)
            .map(TerrainSampleRef::to_owned)
    }

    /// Returns a reference to a currently loaded [`PackAsset`], if cached.
    pub fn loaded_asset(&self, name: &str) -> Option<&PackAsset> {
        self.loaded_assets.get(name)
    }

    /// Returns the deterministic sorted names of all currently loaded assets.
    pub fn loaded_asset_names(&self) -> Vec<String> {
        self.loaded_assets.keys().cloned().collect()
    }

    /// Returns all scene instances whose bounding center lies within `radius` of `camera_pos`,
    /// ordered deterministically from nearest to farthest (tie-broken by instance name).
    pub fn instances_within(&self, camera_pos: [f32; 3], radius: f32) -> Vec<&StreamedInstance> {
        if camera_pos.iter().any(|v| !v.is_finite()) || !radius.is_finite() || radius < 0.0 {
            return Vec::new();
        }
        let r2 = radius * radius;
        let mut hits: Vec<(f32, &StreamedInstance)> = self
            .instances
            .iter()
            .filter_map(|inst| {
                let d2 = dist_sq_f32(camera_pos, inst.bounds_center);
                (d2 <= r2).then_some((d2, inst))
            })
            .collect();
        hits.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
        hits.into_iter().map(|(_, inst)| inst).collect()
    }

    /// Configure ascending camera-distance LOD thresholds used by [`Self::build_instance_batches`].
    pub fn set_lod_thresholds(&mut self, thresholds: Vec<f32>) {
        self.lod_thresholds = thresholds;
    }

    /// Return all scene instances whose bounding sphere intersects `frustum`, ordered
    /// deterministically by `(asset_name, name)`.
    pub fn visible_instances(&self, frustum: &Frustum) -> Vec<&StreamedInstance> {
        let mut out: Vec<&StreamedInstance> = self
            .instances
            .iter()
            .filter(|inst| frustum.intersects_sphere(inst.bounds_center, inst.bounds_radius))
            .collect();
        out.sort_by(|a, b| {
            a.asset_name
                .cmp(&b.asset_name)
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// Frustum-cull instances, assign LOD levels from `camera_pos`, group into deterministic
    /// `(asset_name, lod_index)` GPU instance batches, and track per-batch `dirty` / `generation`
    /// flags so unchanged instance buffers avoid redundant GPU re-uploads.
    pub fn build_instance_batches(
        &mut self,
        frustum: &Frustum,
        camera_pos: [f32; 3],
    ) -> Vec<InstanceBatch> {
        type BatchKey = (String, usize);
        type NamedTransform<'a> = (&'a str, [f32; 16]);
        let mut grouped: BTreeMap<BatchKey, Vec<NamedTransform<'_>>> = BTreeMap::new();
        for inst in &self.instances {
            if !frustum.intersects_sphere(inst.bounds_center, inst.bounds_radius) {
                continue;
            }
            let dist = dist_sq_f32(camera_pos, inst.bounds_center).sqrt();
            let lod_index = self
                .select_lod(&inst.asset_name, dist, &self.lod_thresholds)
                .unwrap_or(0);
            grouped
                .entry((inst.asset_name.clone(), lod_index))
                .or_default()
                .push((inst.name.as_str(), inst.matrix));
        }

        let mut next_cache = BTreeMap::new();
        let mut batches = Vec::with_capacity(grouped.len());

        for ((asset_name, lod_index), mut entries) in grouped {
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let transforms: Vec<[f32; 16]> = entries.into_iter().map(|(_, m)| m).collect();
            let key = (asset_name.clone(), lod_index);
            let (generation, dirty) = match self.batch_cache.get(&key) {
                Some(prev) if transforms_bit_equal(&prev.transforms, &transforms) => {
                    (prev.generation, false)
                }
                _ => {
                    self.batch_generation = self.batch_generation.saturating_add(1);
                    (self.batch_generation, true)
                }
            };
            next_cache.insert(
                key,
                CachedBatch {
                    transforms: transforms.clone(),
                    generation,
                },
            );
            batches.push(InstanceBatch {
                asset_name,
                lod_index,
                transforms,
                generation,
                dirty,
            });
        }

        self.batch_cache = next_cache;
        batches
    }
}

fn transforms_bit_equal(a: &[[f32; 16]], b: &[[f32; 16]]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(ma, mb)| {
            ma.iter()
                .zip(mb.iter())
                .all(|(fa, fb)| fa.to_bits() == fb.to_bits())
        })
}

fn streamed_instance_from_pack(inst: PackSceneInstance) -> StreamedInstance {
    let center = if inst.matrix[12].is_finite()
        && inst.matrix[13].is_finite()
        && inst.matrix[14].is_finite()
    {
        [inst.matrix[12], inst.matrix[13], inst.matrix[14]]
    } else {
        inst.translation
    };
    let max_scale = inst.scale[0]
        .abs()
        .max(inst.scale[1].abs())
        .max(inst.scale[2].abs())
        .max(1e-3);
    StreamedInstance {
        name: inst.name,
        asset_name: inst.prototype,
        layer: inst.layer,
        bounds_center: center,
        bounds_radius: 0.5 * max_scale,
        translation: inst.translation,
        rotation_quat: inst.rotation_quat,
        scale: inst.scale,
        matrix: inst.matrix,
    }
}

/// Open an indexed `.moldpack` file on disk via seekable [`FilePackSource`] and construct a lazy
/// [`WorldStreamer`] that reads ONLY the header, directory, and scene placements until assets
/// enter the camera radius.
#[cfg(feature = "fs")]
pub fn world_streamer_from_moldpack_file(path: impl AsRef<Path>) -> RuntimeResult<WorldStreamer> {
    WorldStreamer::from_moldpack_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moldpack::{PackMesh, PackScene, PackSubMesh, PackTexture};
    use crate::types::Material;

    fn make_tile_asset(
        name: &str,
        ox: f32,
        oy: f32,
        z_base: f32,
        payload_bytes: usize,
    ) -> PackAsset {
        let mesh = PackMesh {
            name: format!("{name}_lod0"),
            lod_level: 0,
            positions: vec![
                [ox, oy, z_base],
                [ox + 10.0, oy, z_base + 1.0],
                [ox + 10.0, oy + 10.0, z_base + 2.0],
                [ox, oy + 10.0, z_base + 1.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            tangents: vec![[1.0, 0.0, 0.0, 1.0]; 4],
            colors: vec![],
            indices: vec![0, 1, 2, 0, 2, 3],
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: 6,
            }],
            bounds: ([ox, oy, z_base], [ox + 10.0, oy + 10.0, z_base + 2.0]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        };
        let textures = if payload_bytes > 0 {
            let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
            png.resize(payload_bytes.max(8), 0xAB);
            vec![PackTexture {
                uri: format!("{name}_albedo.png"),
                png_bytes: png,
            }]
        } else {
            vec![]
        };
        PackAsset {
            name: name.to_owned(),
            materials: vec![Material::default()],
            textures,
            lods: vec![mesh],
            colliders: vec![],
            skin: None,
        }
    }

    fn make_multi_tile_pack(payload_per_asset: usize) -> MoldPack {
        let coords = [
            ("tile_0_0", 0.0_f32, 0.0_f32, 0.0_f32),
            ("tile_1_0", 10.0, 0.0, 3.0),
            ("tile_0_1", 0.0, 10.0, 6.0),
            ("tile_1_1", 10.0, 10.0, 9.0),
            ("prop_far_a", 100.0, 100.0, 0.0),
            ("prop_far_b", 200.0, 200.0, 0.0),
            ("prop_far_c", 300.0, 300.0, 0.0),
            ("prop_far_d", 400.0, 400.0, 0.0),
        ];
        let mut assets = Vec::new();
        let mut instances = Vec::new();
        for &(name, ox, oy, zb) in &coords {
            // Author mesh in local [0..10, 0..10] coordinates and place via world transform
            // so unloaded instance centers reflect true world positions (matching tiled_terrain).
            assets.push(make_tile_asset(name, 0.0, 0.0, zb, payload_per_asset));
            let layer = if name.starts_with("tile_") {
                "terrain"
            } else {
                "props"
            };
            instances.push(PackSceneInstance {
                name: name.to_owned(),
                prototype: name.to_owned(),
                layer: layer.to_owned(),
                translation: [ox, oy, 0.0],
                rotation_quat: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
                matrix: [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, ox, oy, 0.0, 1.0,
                ],
            });
        }
        MoldPack {
            assets,
            scenes: vec![PackScene {
                name: "world".to_owned(),
                bounds: ([0.0, 0.0, 0.0], [410.0, 410.0, 12.0]),
                instances,
            }],
        }
    }

    #[test]
    fn standalone_world_streamer_streams_and_samples_height() {
        let pack = MoldPack {
            assets: vec![make_tile_asset("tile_0_0", 0.0, 0.0, 0.0, 0)],
            scenes: vec![PackScene {
                name: "world".to_owned(),
                bounds: ([0.0, 0.0, 0.0], [10.0, 10.0, 2.0]),
                instances: vec![PackSceneInstance {
                    name: "tile_0_0".to_owned(),
                    prototype: "tile_0_0".to_owned(),
                    layer: "terrain".to_owned(),
                    translation: [0.0, 0.0, 0.0],
                    rotation_quat: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    matrix: IDENTITY_MAT4,
                }],
            }],
        };
        let bytes = pack.to_bytes().unwrap();
        let mut streamer = WorldStreamer::from_moldpack_bytes(bytes).unwrap();
        assert!(streamer.loaded_asset_names().is_empty());

        let cfg = WorldStreamerConfig {
            load_radius: 20.0,
            unload_radius: 30.0,
        };
        let d = streamer
            .update_camera([5.0, 5.0, 1.0], cfg.load_radius, cfg.unload_radius)
            .unwrap();
        assert_eq!(d.loaded, vec!["tile_0_0".to_owned()]);

        let sample_ref = streamer.sample_terrain_ref(5.0, 5.0).unwrap();
        assert!((sample_ref.height - 1.0).abs() < 1e-4);
        assert_eq!(sample_ref.tile_name, "tile_0_0");

        let sample = streamer.sample_terrain_height(5.0, 5.0).unwrap();
        assert_eq!(sample, sample_ref.to_owned());

        let evict = streamer
            .update_camera([200.0, 200.0, 0.0], 10.0, 20.0)
            .unwrap();
        assert_eq!(evict.unloaded, vec!["tile_0_0".to_owned()]);
        assert!(streamer.sample_terrain_ref(5.0, 5.0).is_none());
        assert!(streamer.sample_terrain_height(5.0, 5.0).is_none());
        // Cached bounds survive eviction.
        assert_eq!(
            streamer.asset_bounds("tile_0_0"),
            Some(([0.0, 0.0, 0.0], [10.0, 10.0, 2.0]))
        );
    }

    #[test]
    fn per_tile_terrain_grid_inserts_evicts_and_matches_zero_alloc_sample_ref() {
        let pack = make_multi_tile_pack(128);
        let bytes = pack.to_bytes().unwrap();
        let mut streamer = WorldStreamer::from_source(MemoryPackSource::new(bytes)).unwrap();

        // Load only two adjacent tiles individually.
        streamer.load_asset("tile_0_0").unwrap();
        streamer.load_asset("tile_1_1").unwrap();
        assert_eq!(streamer.terrain_tile_count(), 2);

        let s00 = streamer.sample_terrain_ref(5.0, 5.0).unwrap();
        assert_eq!(s00.tile_name, "tile_0_0");
        assert!((s00.height - 1.0).abs() < 1e-4);
        assert_eq!(
            streamer.sample_terrain_height(5.0, 5.0).unwrap(),
            s00.to_owned()
        );

        let s11 = streamer.sample_terrain_ref(15.0, 15.0).unwrap();
        assert_eq!(s11.tile_name, "tile_1_1");
        assert!((s11.height - 10.0).abs() < 1e-4);
        assert_eq!(
            streamer.sample_terrain_height(15.0, 15.0).unwrap(),
            s11.to_owned()
        );

        // Unloaded tile region returns None.
        assert!(streamer.sample_terrain_ref(15.0, 5.0).is_none());

        // Move camera near tile_0_0 so tile_1_1 evicts while tile_0_0 stays active.
        let delta = streamer.update_camera([2.0, 2.0, 0.0], 8.0, 12.0).unwrap();
        assert!(delta.unloaded.contains(&"tile_1_1".to_owned()));
        assert!(!delta.unloaded.contains(&"tile_0_0".to_owned()));
        assert_eq!(streamer.terrain_tile_count(), 1);
        assert!(streamer.sample_terrain_ref(15.0, 15.0).is_none());
        let s00_after = streamer.sample_terrain_ref(5.0, 5.0).unwrap();
        assert_eq!(s00_after.tile_name, "tile_0_0");
        assert!((s00_after.height - 1.0).abs() < 1e-4);
    }

    #[cfg(feature = "fs")]
    #[test]
    fn file_pack_source_streams_only_header_index_and_requested_asset_bytes() {
        use crate::moldpack::{inspect_moldpack_index, load_moldpack_asset};

        // 8 assets × 32 KiB fake PNG payload = ~260 KiB archive.
        let pack = make_multi_tile_pack(32 * 1024);
        let bytes = pack.to_bytes().unwrap();
        let total_len = bytes.len() as u64;
        assert!(total_len > 250_000);

        let tmp_path = std::env::temp_dir().join(format!(
            "mold_runtime_seek_stream_test_{}.moldpack",
            std::process::id()
        ));
        std::fs::write(&tmp_path, &bytes).unwrap();

        // 1. Inspect index alone reads ONLY header + directory (< 2% of archive).
        let mut src = FilePackSource::open(&tmp_path).unwrap();
        let idx = MoldPack::inspect_index_from_source(&mut src).unwrap();
        let index_bytes_read = src.bytes_read();
        let first_asset_offset = idx.assets[0].byte_offset;
        assert_eq!(
            index_bytes_read, first_asset_offset,
            "inspect_index_from_source must read strictly header + directory ({first_asset_offset}B), read {index_bytes_read}B"
        );
        assert!(
            index_bytes_read * 50 < total_len,
            "index read ({index_bytes_read}B) should be <2% of file ({total_len}B)"
        );

        // 2. Loading 1 single asset reads ONLY that asset's exact byte_len.
        let target_ref = idx.find_asset("tile_1_0").unwrap().clone();
        let loaded_one =
            MoldPack::load_asset_by_ref(&mut src, &target_ref, idx.extended_skin()).unwrap();
        assert_eq!(loaded_one.name, "tile_1_0");
        assert_eq!(
            src.bytes_read(),
            index_bytes_read + target_ref.byte_len,
            "loading 1 asset must read strictly index + target asset bytes"
        );
        assert!(
            src.bytes_read() * 4 < total_len,
            "reading index + 1 of 8 assets ({}) must be <25% of total file ({total_len})",
            src.bytes_read()
        );

        // 3. Top-level fs helpers match MemoryPackSource byte-for-byte.
        let disk_idx = inspect_moldpack_index(&tmp_path).unwrap();
        assert_eq!(disk_idx, idx);
        let disk_asset = load_moldpack_asset(&tmp_path, "tile_1_0").unwrap();
        assert_eq!(disk_asset, loaded_one);

        // 4. WorldStreamer::from_moldpack_file matches MemoryPackSource identically while
        //    reading only header + index + scene + streamed tile bytes from disk.
        let mut file_streamer = world_streamer_from_moldpack_file(&tmp_path).unwrap();
        let mut mem_streamer = WorldStreamer::from_source(MemoryPackSource::new(bytes)).unwrap();

        let startup_disk_bytes = file_streamer.source_bytes_read().unwrap();
        assert!(
            startup_disk_bytes * 20 < total_len,
            "WorldStreamer startup read ({startup_disk_bytes}B) must be <5% of file ({total_len}B)"
        );

        let file_asset = file_streamer.load_asset("tile_0_0").unwrap().clone();
        let mem_asset = mem_streamer.load_asset("tile_0_0").unwrap().clone();
        assert_eq!(file_asset, mem_asset);

        let file_sample = file_streamer.sample_terrain_ref(5.0, 5.0).unwrap();
        let mem_sample = mem_streamer.sample_terrain_ref(5.0, 5.0).unwrap();
        assert_eq!(file_sample, mem_sample);

        let after_one_tile_bytes = file_streamer.source_bytes_read().unwrap();
        assert!(
            after_one_tile_bytes * 4 < total_len,
            "WorldStreamer after 1 tile ({after_one_tile_bytes}B) must be <25% of file ({total_len}B)"
        );

        let _ = std::fs::remove_file(&tmp_path);
    }
}
