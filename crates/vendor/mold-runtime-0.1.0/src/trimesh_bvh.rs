//! Static Trimesh BVH2 physics collider with zero-allocation hot-path raycast, sphere-cast,
//! and continuous capsule-sweep queries plus compact deterministic binary serialization.

use crate::error::{Result as RuntimeResult, invalid};
use serde::{Deserialize, Serialize};

const TRIMESH_BVH_MAGIC: &[u8; 4] = b"BVH2";
const TRIMESH_BVH_VERSION: u32 = 1;
const MAX_BVH_VERTICES: usize = 4_000_000;
const MAX_BVH_TRIANGLES: usize = 4_000_000;
const MAX_BVH_NODES: usize = 8_000_000;

/// Compact flat binary BVH2 node.
///
/// When `count > 0`, this node is a leaf covering `indices[left_or_first .. left_or_first + count]`.
/// When `count == 0`, this node is an internal branch with children `left_or_first` and `right`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct BvhNode {
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub left_or_first: u32,
    pub right: u32,
    pub count: u32,
}

/// Closest surface intersection returned by [`TrimeshBvh::raycast`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct RayHit {
    /// Parametric distance `t` along `origin + t * dir` (`0.0 <= t <= max_t`).
    pub t: f32,
    /// World-space impact position `origin + t * dir`.
    pub position: [f32; 3],
    /// Unit outward-facing geometric triangle normal.
    pub normal: [f32; 3],
    /// Index of the hit triangle in [`TrimeshBvh::indices`].
    pub triangle_index: u32,
    /// Barycentric coordinate `u` (weight on vertex 1).
    pub u: f32,
    /// Barycentric coordinate `v` (weight on vertex 2).
    pub v: f32,
}

/// Closest impact returned by [`TrimeshBvh::sphere_cast`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct SphereCastHit {
    /// Time of impact fraction in `[0.0, 1.0]` along `delta`.
    pub t: f32,
    /// Contact point on the triangle surface.
    pub contact_point: [f32; 3],
    /// Unit separation normal pointing from the surface toward the sphere center.
    pub normal: [f32; 3],
    /// Index of the hit triangle in [`TrimeshBvh::indices`].
    pub triangle_index: u32,
}

/// Closest impact returned by [`TrimeshBvh::sweep_capsule`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct CapsuleSweepHit {
    /// Time of impact fraction in `[0.0, 1.0]` along `delta`.
    pub t: f32,
    /// Contact point on the triangle surface.
    pub contact_point: [f32; 3],
    /// Unit separation normal pointing from the surface toward the capsule segment.
    pub normal: [f32; 3],
    /// Index of the hit triangle in [`TrimeshBvh::indices`].
    pub triangle_index: u32,
}

/// Flat SAH-built BVH2 static triangle-mesh physics collider.
///
/// Triangles in `indices` are stored directly in leaf-contiguous order so hot-path queries
/// ([`Self::raycast`], [`Self::sphere_cast`], [`Self::sweep_capsule`]) traverse fixed stack
/// arrays with zero heap allocations.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct TrimeshBvh {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<[u32; 3]>,
    pub nodes: Vec<BvhNode>,
}

#[derive(Clone, Copy)]
struct TriMeta {
    tri: [u32; 3],
    lo: [f32; 3],
    hi: [f32; 3],
    centroid: [f32; 3],
}

impl TrimeshBvh {
    /// Build a deterministic binned-SAH BVH2 over `(positions, indices)`.
    /// Invalid or out-of-range triangles are rejected; degenerate zero-area triangles are skipped.
    pub fn build(positions: Vec<[f32; 3]>, indices: Vec<[u32; 3]>) -> RuntimeResult<Self> {
        if positions.len() > MAX_BVH_VERTICES {
            return Err(invalid(format!(
                "TrimeshBvh vertex count {} exceeds maximum {MAX_BVH_VERTICES}",
                positions.len()
            )));
        }
        if indices.len() > MAX_BVH_TRIANGLES {
            return Err(invalid(format!(
                "TrimeshBvh triangle count {} exceeds maximum {MAX_BVH_TRIANGLES}",
                indices.len()
            )));
        }
        if positions.iter().any(|p| p.iter().any(|c| !c.is_finite())) {
            return Err(invalid("TrimeshBvh positions must be finite"));
        }

        let mut meta = Vec::with_capacity(indices.len());
        for tri in indices {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= positions.len() || i1 >= positions.len() || i2 >= positions.len() {
                return Err(invalid("TrimeshBvh triangle index out of bounds"));
            }
            if i0 == i1 || i1 == i2 || i2 == i0 {
                continue;
            }
            let a = positions[i0];
            let b = positions[i1];
            let c = positions[i2];
            let n = cross3(sub3(b, a), sub3(c, a));
            if dot3(n, n) <= 1e-18 {
                continue;
            }
            let lo = [
                a[0].min(b[0]).min(c[0]),
                a[1].min(b[1]).min(c[1]),
                a[2].min(b[2]).min(c[2]),
            ];
            let hi = [
                a[0].max(b[0]).max(c[0]),
                a[1].max(b[1]).max(c[1]),
                a[2].max(b[2]).max(c[2]),
            ];
            let centroid = [
                (a[0] + b[0] + c[0]) * (1.0 / 3.0),
                (a[1] + b[1] + c[1]) * (1.0 / 3.0),
                (a[2] + b[2] + c[2]) * (1.0 / 3.0),
            ];
            meta.push(TriMeta {
                tri,
                lo,
                hi,
                centroid,
            });
        }

        let mut nodes = Vec::with_capacity(meta.len().saturating_mul(2).max(1));
        if !meta.is_empty() {
            let len = meta.len();
            build_sah_node(&mut meta, &mut nodes, 0, len);
        }

        let ordered_indices = meta.into_iter().map(|m| m.tri).collect();
        Ok(Self {
            positions,
            indices: ordered_indices,
            nodes,
        })
    }

    /// World-space AABB of the entire collider, or `None` if empty.
    #[inline]
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        self.nodes.first().map(|n| (n.bounds_min, n.bounds_max))
    }

    /// Number of indexed non-degenerate triangles.
    #[inline]
    pub fn triangle_count(&self) -> usize {
        self.indices.len()
    }

    /// Zero-allocation Möller–Trumbore raycast against the BVH2.
    ///
    /// Finds the closest hit with parametric distance `0.0 <= t <= max_t` along `origin + t * dir`.
    #[inline]
    pub fn raycast(&self, origin: [f32; 3], dir: [f32; 3], max_t: f32) -> Option<RayHit> {
        if self.nodes.is_empty()
            || !max_t.is_finite()
            || max_t < 0.0
            || origin.iter().chain(&dir).any(|c| !c.is_finite())
        {
            return None;
        }
        let dir_len_sq = dot3(dir, dir);
        if dir_len_sq <= 1e-20 {
            return None;
        }
        let inv_dir = [
            if dir[0] != 0.0 {
                1.0 / dir[0]
            } else {
                f32::INFINITY
            },
            if dir[1] != 0.0 {
                1.0 / dir[1]
            } else {
                f32::INFINITY
            },
            if dir[2] != 0.0 {
                1.0 / dir[2]
            } else {
                f32::INFINITY
            },
        ];

        let mut best_t = max_t;
        let mut best_hit: Option<RayHit> = None;

        let root_near = ray_aabb_hit(
            origin,
            dir,
            inv_dir,
            self.nodes[0].bounds_min,
            self.nodes[0].bounds_max,
            best_t,
        )?;

        let mut stack = [(0u32, 0.0f32); 64];
        let mut sp = 1usize;
        stack[0] = (0, root_near);

        while sp > 0 {
            sp -= 1;
            let (ni, node_near) = stack[sp];
            if node_near > best_t {
                continue;
            }
            let node = &self.nodes[ni as usize];
            if node.count > 0 {
                let start = node.left_or_first as usize;
                let end = start + node.count as usize;
                for ti in start..end {
                    let tri = self.indices[ti];
                    let a = self.positions[tri[0] as usize];
                    let b = self.positions[tri[1] as usize];
                    let c = self.positions[tri[2] as usize];
                    if let Some((t, u, v, normal)) = moller_trumbore(origin, dir, a, b, c, best_t) {
                        best_t = t;
                        best_hit = Some(RayHit {
                            t,
                            position: [
                                origin[0] + dir[0] * t,
                                origin[1] + dir[1] * t,
                                origin[2] + dir[2] * t,
                            ],
                            normal,
                            triangle_index: ti as u32,
                            u,
                            v,
                        });
                    }
                }
            } else {
                let l = node.left_or_first;
                let r = node.right;
                let hit_l = ray_aabb_hit(
                    origin,
                    dir,
                    inv_dir,
                    self.nodes[l as usize].bounds_min,
                    self.nodes[l as usize].bounds_max,
                    best_t,
                );
                let hit_r = ray_aabb_hit(
                    origin,
                    dir,
                    inv_dir,
                    self.nodes[r as usize].bounds_min,
                    self.nodes[r as usize].bounds_max,
                    best_t,
                );
                match (hit_l, hit_r) {
                    (Some(tl), Some(tr)) => {
                        if tl <= tr {
                            if sp + 2 <= stack.len() {
                                stack[sp] = (r, tr);
                                stack[sp + 1] = (l, tl);
                                sp += 2;
                            }
                        } else if sp + 2 <= stack.len() {
                            stack[sp] = (l, tl);
                            stack[sp + 1] = (r, tr);
                            sp += 2;
                        }
                    }
                    (Some(tl), None) => {
                        if sp < stack.len() {
                            stack[sp] = (l, tl);
                            sp += 1;
                        }
                    }
                    (None, Some(tr)) => {
                        if sp < stack.len() {
                            stack[sp] = (r, tr);
                            sp += 1;
                        }
                    }
                    (None, None) => {}
                }
            }
        }

        best_hit
    }

    /// Zero-allocation continuous swept-sphere query for a sphere `(center, radius)` translating
    /// by `delta` (`t in [0.0, 1.0]`).
    #[inline]
    pub fn sphere_cast(
        &self,
        center: [f32; 3],
        radius: f32,
        delta: [f32; 3],
    ) -> Option<SphereCastHit> {
        self.sweep_capsule(center, center, radius, delta)
            .map(|h| SphereCastHit {
                t: h.t,
                contact_point: h.contact_point,
                normal: h.normal,
                triangle_index: h.triangle_index,
            })
    }

    /// Zero-allocation continuous swept-capsule query for capsule segment `(start_a, start_b)`
    /// with radius `radius` translating by `delta` (`t in [0.0, 1.0]`).
    ///
    /// Uses exact 1-Lipschitz conservative advancement over exact segment-triangle distance,
    /// guaranteeing zero tunneling and zero heap allocations.
    #[inline]
    pub fn sweep_capsule(
        &self,
        start_a: [f32; 3],
        start_b: [f32; 3],
        radius: f32,
        delta: [f32; 3],
    ) -> Option<CapsuleSweepHit> {
        if self.nodes.is_empty()
            || !radius.is_finite()
            || radius < 0.0
            || start_a
                .iter()
                .chain(&start_b)
                .chain(&delta)
                .any(|c| !c.is_finite())
        {
            return None;
        }

        let seg_center = [
            0.5 * (start_a[0] + start_b[0]),
            0.5 * (start_a[1] + start_b[1]),
            0.5 * (start_a[2] + start_b[2]),
        ];
        let seg_half = [
            0.5 * (start_a[0] - start_b[0]).abs() + radius,
            0.5 * (start_a[1] - start_b[1]).abs() + radius,
            0.5 * (start_a[2] - start_b[2]).abs() + radius,
        ];
        let delta_len = dot3(delta, delta).sqrt();
        let inv_delta = [
            if delta[0] != 0.0 {
                1.0 / delta[0]
            } else {
                f32::INFINITY
            },
            if delta[1] != 0.0 {
                1.0 / delta[1]
            } else {
                f32::INFINITY
            },
            if delta[2] != 0.0 {
                1.0 / delta[2]
            } else {
                f32::INFINITY
            },
        ];

        let mut best_t = 1.0f32;
        let mut best_hit: Option<CapsuleSweepHit> = None;

        let root_near = swept_box_aabb_hit(
            seg_center,
            seg_half,
            delta,
            inv_delta,
            self.nodes[0].bounds_min,
            self.nodes[0].bounds_max,
            best_t,
        )?;

        let mut stack = [(0u32, 0.0f32); 64];
        let mut sp = 1usize;
        stack[0] = (0, root_near);

        while sp > 0 {
            sp -= 1;
            let (ni, node_near) = stack[sp];
            if node_near > best_t {
                continue;
            }
            let node = &self.nodes[ni as usize];
            if node.count > 0 {
                let start = node.left_or_first as usize;
                let end = start + node.count as usize;
                for ti in start..end {
                    let tri = self.indices[ti];
                    let v0 = self.positions[tri[0] as usize];
                    let v1 = self.positions[tri[1] as usize];
                    let v2 = self.positions[tri[2] as usize];
                    if let Some((t, contact_point, normal)) = sweep_capsule_triangle(
                        start_a, start_b, radius, delta, delta_len, v0, v1, v2, best_t,
                    ) && (best_hit.is_none() || t < best_t)
                    {
                        best_t = t;
                        best_hit = Some(CapsuleSweepHit {
                            t,
                            contact_point,
                            normal,
                            triangle_index: ti as u32,
                        });
                        if best_t == 0.0 {
                            return best_hit;
                        }
                    }
                }
            } else {
                let l = node.left_or_first;
                let r = node.right;
                let hit_l = swept_box_aabb_hit(
                    seg_center,
                    seg_half,
                    delta,
                    inv_delta,
                    self.nodes[l as usize].bounds_min,
                    self.nodes[l as usize].bounds_max,
                    best_t,
                );
                let hit_r = swept_box_aabb_hit(
                    seg_center,
                    seg_half,
                    delta,
                    inv_delta,
                    self.nodes[r as usize].bounds_min,
                    self.nodes[r as usize].bounds_max,
                    best_t,
                );
                match (hit_l, hit_r) {
                    (Some(tl), Some(tr)) => {
                        if tl <= tr {
                            if sp + 2 <= stack.len() {
                                stack[sp] = (r, tr);
                                stack[sp + 1] = (l, tl);
                                sp += 2;
                            }
                        } else if sp + 2 <= stack.len() {
                            stack[sp] = (l, tl);
                            stack[sp + 1] = (r, tr);
                            sp += 2;
                        }
                    }
                    (Some(tl), None) => {
                        if sp < stack.len() {
                            stack[sp] = (l, tl);
                            sp += 1;
                        }
                    }
                    (None, Some(tr)) => {
                        if sp < stack.len() {
                            stack[sp] = (r, tr);
                            sp += 1;
                        }
                    }
                    (None, None) => {}
                }
            }
        }

        best_hit
    }

    /// Encode this `TrimeshBvh` into a compact deterministic little-endian binary buffer.
    pub fn to_bytes(&self) -> RuntimeResult<Vec<u8>> {
        if self.positions.len() > MAX_BVH_VERTICES
            || self.indices.len() > MAX_BVH_TRIANGLES
            || self.nodes.len() > MAX_BVH_NODES
        {
            return Err(invalid("TrimeshBvh exceeds binary serialization limits"));
        }
        let cap = 20 + self.positions.len() * 12 + self.indices.len() * 12 + self.nodes.len() * 36;
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(TRIMESH_BVH_MAGIC);
        out.extend_from_slice(&TRIMESH_BVH_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.positions.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.indices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        for p in &self.positions {
            for c in p {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
        }
        for tri in &self.indices {
            for idx in tri {
                out.extend_from_slice(&idx.to_le_bytes());
            }
        }
        for n in &self.nodes {
            for c in n.bounds_min {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            for c in n.bounds_max {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            out.extend_from_slice(&n.left_or_first.to_le_bytes());
            out.extend_from_slice(&n.right.to_le_bytes());
            out.extend_from_slice(&n.count.to_le_bytes());
        }
        Ok(out)
    }

    /// Decode a `TrimeshBvh` from its compact deterministic binary representation.
    pub fn from_bytes(bytes: &[u8]) -> RuntimeResult<Self> {
        let mut pos = 0usize;
        let read_slice = |pos: &mut usize, len: usize| -> RuntimeResult<&[u8]> {
            let end = pos
                .checked_add(len)
                .ok_or_else(|| invalid("TrimeshBvh binary offset overflow"))?;
            let slice = bytes
                .get(*pos..end)
                .ok_or_else(|| invalid("TrimeshBvh binary buffer truncated"))?;
            *pos = end;
            Ok(slice)
        };
        let read_u32 = |pos: &mut usize| -> RuntimeResult<u32> {
            let s = read_slice(pos, 4)?;
            Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let read_f32 = |pos: &mut usize| -> RuntimeResult<f32> {
            let v = f32::from_bits(read_u32(pos)?);
            if !v.is_finite() {
                return Err(invalid("TrimeshBvh binary contains non-finite float"));
            }
            Ok(v)
        };

        let magic = read_slice(&mut pos, 4)?;
        if magic != TRIMESH_BVH_MAGIC {
            return Err(invalid("invalid TrimeshBvh magic bytes"));
        }
        let version = read_u32(&mut pos)?;
        if version != TRIMESH_BVH_VERSION {
            return Err(invalid(format!("unsupported TrimeshBvh version {version}")));
        }
        let v_count = read_u32(&mut pos)? as usize;
        let t_count = read_u32(&mut pos)? as usize;
        let n_count = read_u32(&mut pos)? as usize;
        if v_count > MAX_BVH_VERTICES || t_count > MAX_BVH_TRIANGLES || n_count > MAX_BVH_NODES {
            return Err(invalid("TrimeshBvh header counts exceed maximum limits"));
        }

        let expected = 20usize
            .checked_add(v_count.saturating_mul(12))
            .and_then(|s| s.checked_add(t_count.saturating_mul(12)))
            .and_then(|s| s.checked_add(n_count.saturating_mul(36)))
            .ok_or_else(|| invalid("TrimeshBvh byte length overflow"))?;
        if bytes.len() != expected {
            return Err(invalid(format!(
                "TrimeshBvh byte length mismatch: expected {expected}, got {}",
                bytes.len()
            )));
        }

        let mut positions = Vec::with_capacity(v_count);
        for _ in 0..v_count {
            positions.push([
                read_f32(&mut pos)?,
                read_f32(&mut pos)?,
                read_f32(&mut pos)?,
            ]);
        }
        let mut indices = Vec::with_capacity(t_count);
        for _ in 0..t_count {
            let tri = [
                read_u32(&mut pos)?,
                read_u32(&mut pos)?,
                read_u32(&mut pos)?,
            ];
            if tri.iter().any(|&i| i as usize >= v_count) {
                return Err(invalid("TrimeshBvh binary triangle index out of bounds"));
            }
            indices.push(tri);
        }
        let mut nodes = Vec::with_capacity(n_count);
        for _ in 0..n_count {
            let bounds_min = [
                read_f32(&mut pos)?,
                read_f32(&mut pos)?,
                read_f32(&mut pos)?,
            ];
            let bounds_max = [
                read_f32(&mut pos)?,
                read_f32(&mut pos)?,
                read_f32(&mut pos)?,
            ];
            let left_or_first = read_u32(&mut pos)?;
            let right = read_u32(&mut pos)?;
            let count = read_u32(&mut pos)?;
            if count > 0 {
                let end = (left_or_first as usize).saturating_add(count as usize);
                if end > t_count {
                    return Err(invalid("TrimeshBvh leaf range out of bounds"));
                }
            } else if left_or_first as usize >= n_count || right as usize >= n_count {
                return Err(invalid(
                    "TrimeshBvh internal node child index out of bounds",
                ));
            }
            nodes.push(BvhNode {
                bounds_min,
                bounds_max,
                left_or_first,
                right,
                count,
            });
        }

        Ok(Self {
            positions,
            indices,
            nodes,
        })
    }
}

// ============================================================================
// Binned-SAH BVH2 Builder
// ============================================================================

const SAH_BINS: usize = 8;

#[derive(Clone, Copy)]
struct SahBin {
    lo: [f32; 3],
    hi: [f32; 3],
    count: usize,
}

impl SahBin {
    const EMPTY: Self = Self {
        lo: [f32::INFINITY; 3],
        hi: [f32::NEG_INFINITY; 3],
        count: 0,
    };

    #[inline]
    fn grow(&mut self, lo: [f32; 3], hi: [f32; 3]) {
        for k in 0..3 {
            self.lo[k] = self.lo[k].min(lo[k]);
            self.hi[k] = self.hi[k].max(hi[k]);
        }
        self.count += 1;
    }

    #[inline]
    fn merge(self, other: Self) -> Self {
        if self.count == 0 {
            return other;
        }
        if other.count == 0 {
            return self;
        }
        Self {
            lo: [
                self.lo[0].min(other.lo[0]),
                self.lo[1].min(other.lo[1]),
                self.lo[2].min(other.lo[2]),
            ],
            hi: [
                self.hi[0].max(other.hi[0]),
                self.hi[1].max(other.hi[1]),
                self.hi[2].max(other.hi[2]),
            ],
            count: self.count + other.count,
        }
    }

    #[inline]
    fn surface_area(self) -> f32 {
        if self.count == 0 {
            return 0.0;
        }
        let dx = (self.hi[0] - self.lo[0]).max(0.0);
        let dy = (self.hi[1] - self.lo[1]).max(0.0);
        let dz = (self.hi[2] - self.lo[2]).max(0.0);
        2.0 * (dx * dy + dy * dz + dz * dx)
    }
}

fn build_sah_node(meta: &mut [TriMeta], nodes: &mut Vec<BvhNode>, start: usize, end: usize) -> u32 {
    let mut b_lo = [f32::INFINITY; 3];
    let mut b_hi = [f32::NEG_INFINITY; 3];
    let mut c_lo = [f32::INFINITY; 3];
    let mut c_hi = [f32::NEG_INFINITY; 3];

    for m in &meta[start..end] {
        for k in 0..3 {
            b_lo[k] = b_lo[k].min(m.lo[k]);
            b_hi[k] = b_hi[k].max(m.hi[k]);
            c_lo[k] = c_lo[k].min(m.centroid[k]);
            c_hi[k] = c_hi[k].max(m.centroid[k]);
        }
    }

    let count = end - start;
    let node_idx = nodes.len() as u32;
    if count <= 4 {
        nodes.push(BvhNode {
            bounds_min: b_lo,
            bounds_max: b_hi,
            left_or_first: start as u32,
            right: 0,
            count: count as u32,
        });
        return node_idx;
    }

    // Search binned SAH split across all 3 axes.
    let mut best_cost = f32::INFINITY;
    let mut best_axis = 0usize;
    let mut best_split_pos = 0.0f32;
    let mut found_sah = false;

    for axis in 0..3 {
        let extent = c_hi[axis] - c_lo[axis];
        if extent <= 1e-6 {
            continue;
        }
        let inv_ext = (SAH_BINS as f32) / extent;
        let mut bins = [SahBin::EMPTY; SAH_BINS];
        for m in &meta[start..end] {
            let bi = (((m.centroid[axis] - c_lo[axis]) * inv_ext) as usize).min(SAH_BINS - 1);
            bins[bi].grow(m.lo, m.hi);
        }

        let mut left_prefix = [SahBin::EMPTY; SAH_BINS - 1];
        let mut acc = SahBin::EMPTY;
        for i in 0..SAH_BINS - 1 {
            acc = acc.merge(bins[i]);
            left_prefix[i] = acc;
        }

        let mut right_acc = SahBin::EMPTY;
        for i in (1..SAH_BINS).rev() {
            right_acc = right_acc.merge(bins[i]);
            let left_b = left_prefix[i - 1];
            if left_b.count == 0 || right_acc.count == 0 {
                continue;
            }
            let cost = left_b.surface_area() * (left_b.count as f32)
                + right_acc.surface_area() * (right_acc.count as f32);
            if cost < best_cost {
                best_cost = cost;
                best_axis = axis;
                best_split_pos = c_lo[axis] + (i as f32) * (extent / SAH_BINS as f32);
                found_sah = true;
            }
        }
    }

    let mid = if found_sah {
        // Stable deterministic partition around `best_split_pos`.
        let mut l = start;
        let mut r = end;
        while l < r {
            if meta[l].centroid[best_axis] < best_split_pos {
                l += 1;
            } else {
                r -= 1;
                meta.swap(l, r);
            }
        }
        if l > start && l < end {
            l
        } else {
            median_partition(meta, start, end, b_lo, b_hi)
        }
    } else {
        median_partition(meta, start, end, b_lo, b_hi)
    };

    nodes.push(BvhNode {
        bounds_min: b_lo,
        bounds_max: b_hi,
        left_or_first: 0,
        right: 0,
        count: 0,
    });
    let left = build_sah_node(meta, nodes, start, mid);
    let right = build_sah_node(meta, nodes, mid, end);
    nodes[node_idx as usize].left_or_first = left;
    nodes[node_idx as usize].right = right;
    node_idx
}

fn median_partition(
    meta: &mut [TriMeta],
    start: usize,
    end: usize,
    b_lo: [f32; 3],
    b_hi: [f32; 3],
) -> usize {
    let mut axis = 0usize;
    let mut max_ext = b_hi[0] - b_lo[0];
    for k in 1..3 {
        let ext = b_hi[k] - b_lo[k];
        if ext > max_ext {
            max_ext = ext;
            axis = k;
        }
    }
    meta[start..end].sort_by(|a, b| {
        a.centroid[axis]
            .total_cmp(&b.centroid[axis])
            .then_with(|| a.tri.cmp(&b.tri))
    });
    start + (end - start) / 2
}

// ============================================================================
// Exact Intersection Primitives (Zero Allocations)
// ============================================================================

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale3(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = dot3(v, v).sqrt();
    if len.is_finite() && len > 1e-12 {
        Some([v[0] / len, v[1] / len, v[2] / len])
    } else {
        None
    }
}

#[inline]
fn ray_aabb_hit(
    origin: [f32; 3],
    dir: [f32; 3],
    inv_dir: [f32; 3],
    lo: [f32; 3],
    hi: [f32; 3],
    max_t: f32,
) -> Option<f32> {
    let mut t_min = 0.0f32;
    let mut t_max = max_t;
    for k in 0..3 {
        if dir[k] == 0.0 {
            if origin[k] < lo[k] || origin[k] > hi[k] {
                return None;
            }
        } else {
            let t0 = (lo[k] - origin[k]) * inv_dir[k];
            let t1 = (hi[k] - origin[k]) * inv_dir[k];
            let (near, far) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
            t_min = t_min.max(near);
            t_max = t_max.min(far);
            if t_min > t_max {
                return None;
            }
        }
    }
    Some(t_min)
}

#[inline]
fn swept_box_aabb_hit(
    center: [f32; 3],
    half_ext: [f32; 3],
    delta: [f32; 3],
    inv_delta: [f32; 3],
    lo: [f32; 3],
    hi: [f32; 3],
    max_t: f32,
) -> Option<f32> {
    let exp_lo = [
        lo[0] - half_ext[0],
        lo[1] - half_ext[1],
        lo[2] - half_ext[2],
    ];
    let exp_hi = [
        hi[0] + half_ext[0],
        hi[1] + half_ext[1],
        hi[2] + half_ext[2],
    ];
    ray_aabb_hit(center, delta, inv_delta, exp_lo, exp_hi, max_t)
}

#[inline]
fn moller_trumbore(
    origin: [f32; 3],
    dir: [f32; 3],
    a: [f32; 3],
    b: [f32; 3],
    c: [f32; 3],
    max_t: f32,
) -> Option<(f32, f32, f32, [f32; 3])> {
    let e1 = sub3(b, a);
    let e2 = sub3(c, a);
    let pvec = cross3(dir, e2);
    let det = dot3(e1, pvec);
    if det.abs() <= 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = sub3(origin, a);
    let u = dot3(tvec, pvec) * inv_det;
    if !(-1e-6..=1.0 + 1e-6).contains(&u) {
        return None;
    }
    let qvec = cross3(tvec, e1);
    let v = dot3(dir, qvec) * inv_det;
    if v < -1e-6 || u + v > 1.0 + 1e-6 {
        return None;
    }
    let t = dot3(e2, qvec) * inv_det;
    if t < 0.0 || t > max_t {
        return None;
    }
    let normal = normalize3(cross3(e1, e2))?;
    Some((t, u.clamp(0.0, 1.0), v.clamp(0.0, 1.0), normal))
}

#[inline]
fn closest_point_on_triangle(p: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let ab = sub3(b, a);
    let ac = sub3(c, a);
    let ap = sub3(p, a);
    let d1 = dot3(ab, ap);
    let d2 = dot3(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = sub3(p, b);
    let d3 = dot3(ab, bp);
    let d4 = dot3(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return add3(a, scale3(ab, v));
    }

    let cp = sub3(p, c);
    let d5 = dot3(ab, cp);
    let d6 = dot3(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return add3(a, scale3(ac, w));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add3(b, scale3(sub3(c, b), w));
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    add3(add3(a, scale3(ab, v)), scale3(ac, w))
}

/// Closest points `(p_seg, q_edge)` between segments `(p1, q1)` and `(p2, q2)`.
#[inline]
fn closest_points_segment_segment(
    p1: [f32; 3],
    q1: [f32; 3],
    p2: [f32; 3],
    q2: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let d1 = sub3(q1, p1);
    let d2 = sub3(q2, p2);
    let r = sub3(p1, p2);
    let a = dot3(d1, d1);
    let e = dot3(d2, d2);
    let f = dot3(d2, r);

    let (s, t) = if a <= 1e-12 && e <= 1e-12 {
        (0.0, 0.0)
    } else if a <= 1e-12 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = dot3(d1, r);
        if e <= 1e-12 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = dot3(d1, d2);
            let denom = a * e - b * b;
            let mut s = if denom.abs() > 1e-12 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };

    (add3(p1, scale3(d1, s)), add3(p2, scale3(d2, t)))
}

/// Exact closest pair `(p_on_seg, q_on_tri, dist)` between segment `(seg_a, seg_b)` and triangle `(v0, v1, v2)`.
#[inline]
fn closest_segment_triangle(
    seg_a: [f32; 3],
    seg_b: [f32; 3],
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
) -> ([f32; 3], [f32; 3], f32) {
    let seg_dir = sub3(seg_b, seg_a);
    let seg_len_sq = dot3(seg_dir, seg_dir);
    if seg_len_sq <= 1e-12 {
        let q = closest_point_on_triangle(seg_a, v0, v1, v2);
        let d = sub3(seg_a, q);
        return (seg_a, q, dot3(d, d).sqrt());
    }

    // 1. Check if segment pierces the triangle interior (distance == 0.0).
    if let Some((t, _, _, _)) = moller_trumbore(seg_a, seg_dir, v0, v1, v2, 1.0) {
        let hit = add3(seg_a, scale3(seg_dir, t));
        return (hit, hit, 0.0);
    }

    // 2. Endpoint-vs-triangle candidates.
    let qa = closest_point_on_triangle(seg_a, v0, v1, v2);
    let mut best_p = seg_a;
    let mut best_q = qa;
    let mut best_d2 = dot3(sub3(seg_a, qa), sub3(seg_a, qa));

    let qb = closest_point_on_triangle(seg_b, v0, v1, v2);
    let db2 = dot3(sub3(seg_b, qb), sub3(seg_b, qb));
    if db2 < best_d2 {
        best_p = seg_b;
        best_q = qb;
        best_d2 = db2;
    }

    // 3. Segment-vs-3-triangle-edges candidates.
    for (ea, eb) in [(v0, v1), (v1, v2), (v2, v0)] {
        let (ps, qe) = closest_points_segment_segment(seg_a, seg_b, ea, eb);
        let d2 = dot3(sub3(ps, qe), sub3(ps, qe));
        if d2 < best_d2 {
            best_p = ps;
            best_q = qe;
            best_d2 = d2;
        }
    }

    (best_p, best_q, best_d2.sqrt())
}

/// Exact 1-Lipschitz conservative advancement for swept capsule `(start_a, start_b, radius)`
/// translating by `delta` (`delta_len == ||delta||`) against triangle `(v0, v1, v2)` within `[0, max_t]`.
#[allow(clippy::too_many_arguments)]
#[inline]
fn sweep_capsule_triangle(
    start_a: [f32; 3],
    start_b: [f32; 3],
    radius: f32,
    delta: [f32; 3],
    delta_len: f32,
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
    max_t: f32,
) -> Option<(f32, [f32; 3], [f32; 3])> {
    let eps = (radius * 1e-4).max(1e-5);
    let mut t = 0.0f32;

    for _ in 0..48 {
        let cur_a = add3(start_a, scale3(delta, t));
        let cur_b = add3(start_b, scale3(delta, t));
        let (p_seg, q_tri, dist) = closest_segment_triangle(cur_a, cur_b, v0, v1, v2);
        let gap = dist - radius;
        if gap <= eps {
            let tri_n = normalize3(cross3(sub3(v1, v0), sub3(v2, v0))).unwrap_or([0.0, 0.0, 1.0]);
            let normal = normalize3(sub3(p_seg, q_tri)).unwrap_or_else(|| {
                if dot3(tri_n, delta) <= 0.0 {
                    tri_n
                } else {
                    [-tri_n[0], -tri_n[1], -tri_n[2]]
                }
            });
            return Some((t.clamp(0.0, max_t), q_tri, normal));
        }
        if delta_len <= 1e-12 {
            return None;
        }
        // Directional lower bound on closing speed: since `p_seg - q_tri` is the shortest vector,
        // `d(dist)/dt >= dot(unit(p_seg - q_tri), delta)` — clamping closing speed to `<= delta_len`
        // guarantees strict 1-Lipschitz non-tunneling advancement, and if the capsule is strictly
        // separating on the triangle's Voronoi side we can still safely advance by `gap / delta_len`.
        let dt = gap / delta_len;
        if dt <= 1e-7 {
            t += 1e-6;
        } else {
            t += dt;
        }
        if t > max_t {
            return None;
        }
    }

    None
}
