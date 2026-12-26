//! Shared static geometry mega-buffer with deterministic coalescing free-list
//! sub-allocation.
//!
//! Packs static (non-skinned, non-morphed) mesh vertex and index payloads into
//! one shared `wgpu::Buffer` (`VERTEX | COPY_DST`) and one shared `wgpu::Buffer`
//! (`INDEX | COPY_DST`) so consecutive static mesh draws across opaque, Z-prepass,
//! outline, shadow, and transparent passes reuse the same bound vertex/index buffers
//! and vary only `draw_indexed(index_offset..index_offset + index_count, vertex_offset, ..)`.
//!
//! GPU backing buffers are allocated lazily on first static mesh admission so
//! headless, 2D, and empty scenes pay zero VRAM until static geometry is uploaded.
//! Oversized meshes, full pools, or adapters lacking `BASE_VERTEX` support (such as
//! WebGL2) fall back cleanly to per-mesh vertex/index buffers.
#![forbid(unsafe_code)]

use bytemuck::{Pod, Zeroable};
use serde::Serialize;
use std::cell::Cell;
use std::collections::HashMap;

/// Maximum triangles packed into one GPU-cullable static meshlet.
pub const MESHLET_MAX_TRIANGLES: usize = 64;

/// Minimum triangle count before a static mesh admitted into `GeometryMegaBuffer`
/// is partitioned into 64-triangle meshlets for GPU normal-cone + frustum culling.
pub const MESHLET_MIN_TRIANGLES: usize = 512;

/// Default vertex stride in bytes matching compact `renderer::containers::StaticVertex` (40 bytes).
/// Boosts 64 MiB mega-buffer capacity from ~762K to ~1.67M static vertices (2.2x).
pub const DEFAULT_VERTEX_STRIDE: usize = 40;

/// Default shared vertex buffer capacity on desktop adapters (64 MiB).
pub const DEFAULT_VERTEX_CAPACITY_BYTES: usize = 64 * 1024 * 1024;

/// Default shared index buffer capacity on desktop adapters (16 MiB).
pub const DEFAULT_INDEX_CAPACITY_BYTES: usize = 16 * 1024 * 1024;

/// One contiguous free element span inside a [`RangeAllocator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreeRange {
    pub offset: u32,
    pub len: u32,
}

impl FreeRange {
    #[inline]
    pub const fn end(self) -> u32 {
        self.offset + self.len
    }
}

/// Deterministic first-fit coalescing free-list sub-allocator over element indices `0..capacity`.
///
/// Maintains `free_list` strictly sorted by `offset`, non-overlapping, and maximally coalesced
/// (`free_list[i].end() < free_list[i + 1].offset`).
#[derive(Clone, Debug)]
pub struct RangeAllocator {
    capacity: u32,
    used: u32,
    free_list: Vec<FreeRange>,
}

impl RangeAllocator {
    /// Create an empty allocator managing `0..capacity` elements.
    pub fn new(capacity: u32) -> Self {
        let free_list = if capacity > 0 {
            vec![FreeRange {
                offset: 0,
                len: capacity,
            }]
        } else {
            Vec::new()
        };
        Self {
            capacity,
            used: 0,
            free_list,
        }
    }

    /// Total element capacity managed by this allocator.
    #[inline]
    pub const fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Currently allocated element count.
    #[inline]
    pub const fn used(&self) -> u32 {
        self.used
    }

    /// Number of coalesced free ranges currently tracked.
    #[inline]
    pub fn free_blocks(&self) -> usize {
        self.free_list.len()
    }

    /// Inspect the sorted coalesced free ranges.
    #[inline]
    pub fn free_ranges(&self) -> &[FreeRange] {
        &self.free_list
    }

    /// Deterministically allocate `count` contiguous elements using first-fit order.
    /// Returns `None` if `count == 0` or no free block is large enough.
    pub fn allocate(&mut self, count: u32) -> Option<u32> {
        if count == 0 || count > self.capacity.saturating_sub(self.used) {
            return None;
        }
        let idx = self.free_list.iter().position(|range| range.len >= count)?;
        let offset = self.free_list[idx].offset;
        if self.free_list[idx].len == count {
            self.free_list.remove(idx);
        } else {
            self.free_list[idx].offset += count;
            self.free_list[idx].len -= count;
        }
        self.used += count;
        Some(offset)
    }

    /// Return `[offset, offset + len)` to the free list, coalescing with adjacent left
    /// and/or right free blocks deterministically.
    ///
    /// Returns `false` (and leaves state unchanged) if the range is empty, out of bounds,
    /// or overlaps an existing free block.
    pub fn free(&mut self, offset: u32, len: u32) -> bool {
        let Some(end) = offset.checked_add(len) else {
            return false;
        };
        if len == 0 || end > self.capacity || len > self.used {
            return false;
        }
        let pos = match self.free_list.binary_search_by_key(&offset, |r| r.offset) {
            Ok(_) => return false,
            Err(pos) => pos,
        };
        if pos > 0 && self.free_list[pos - 1].end() > offset {
            return false;
        }
        if pos < self.free_list.len() && end > self.free_list[pos].offset {
            return false;
        }
        let merge_left = pos > 0 && self.free_list[pos - 1].end() == offset;
        let merge_right = pos < self.free_list.len() && end == self.free_list[pos].offset;
        match (merge_left, merge_right) {
            (true, true) => {
                let right_len = self.free_list[pos].len;
                self.free_list[pos - 1].len += len + right_len;
                self.free_list.remove(pos);
            }
            (true, false) => {
                self.free_list[pos - 1].len += len;
            }
            (false, true) => {
                self.free_list[pos].offset = offset;
                self.free_list[pos].len += len;
            }
            (false, false) => {
                self.free_list.insert(pos, FreeRange { offset, len });
            }
        }
        self.used -= len;
        true
    }

    /// Reset the allocator back to one single empty range covering `0..capacity`.
    pub fn clear(&mut self) {
        self.used = 0;
        self.free_list.clear();
        if self.capacity > 0 {
            self.free_list.push(FreeRange {
                offset: 0,
                len: self.capacity,
            });
        }
    }
}

/// Sub-allocated vertex and index slice inside a [`GeometryMegaBuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MegaMeshAllocation {
    /// Base vertex index passed directly to `draw_indexed(..., base_vertex, ...)`.
    pub vertex_offset: i32,
    /// Number of vertices reserved at `vertex_offset`.
    pub vertex_count: u32,
    /// First index passed to `draw_indexed(index_offset..index_offset + index_count, ...)`.
    pub index_offset: u32,
    /// Number of `u32` indices reserved at `index_offset`.
    pub index_count: u32,
}

impl MegaMeshAllocation {
    /// Exact byte offset of this allocation's vertex range in the shared vertex buffer.
    #[inline]
    pub const fn vertex_byte_offset(self, vertex_stride: usize) -> u64 {
        (self.vertex_offset as u64) * (vertex_stride as u64)
    }

    /// Exact byte offset of this allocation's index range in the shared `u32` index buffer.
    #[inline]
    pub const fn index_byte_offset(self) -> u64 {
        (self.index_offset as u64) * (std::mem::size_of::<u32>() as u64)
    }
}

/// Compact 48-byte GPU meshlet descriptor matching `MeshletDesc` in `meshlet_cull.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct MeshletDesc {
    /// Local-space bounding sphere: `[center.x, center.y, center.z, radius]`.
    pub center_radius: [f32; 4],
    /// Local-space normal cone: `[axis.x, axis.y, axis.z, sin_half_angle_cutoff]`.
    /// A `cutoff >= 1.0` marks the meshlet as non-backface-cullable (e.g., wide cone
    /// or degenerate triangle).
    pub cone_axis_cutoff: [f32; 4],
    /// Absolute `u32` index offset inside `GeometryMegaBuffer`'s shared index buffer.
    pub index_offset: u32,
    /// Number of `u32` indices in this meshlet (`<= 64 * 3 = 192`, multiple of 3).
    pub index_count: u32,
    /// Base vertex offset (`i32`) inside `GeometryMegaBuffer`'s shared vertex buffer.
    pub vertex_offset: i32,
    pub _pad: u32,
}

const _: () = assert!(std::mem::size_of::<MeshletDesc>() == 48);

/// Contiguous slice of [`MeshletDesc`] entries allocated for one large static mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshletRange {
    pub first_meshlet: u32,
    pub meshlet_count: u32,
}

#[inline]
fn expand_bits_10(v: u32) -> u32 {
    let mut x = v & 0x3ff;
    x = (x | (x << 16)) & 0x0300_00ff;
    x = (x | (x << 8)) & 0x0300_f00f;
    x = (x | (x << 4)) & 0x030c_30c3;
    x = (x | (x << 2)) & 0x0924_9249;
    x
}

#[inline]
fn morton3d_10(x: u32, y: u32, z: u32) -> u32 {
    expand_bits_10(x) | (expand_bits_10(y) << 1) | (expand_bits_10(z) << 2)
}

#[inline]
fn dominant_normal_bucket(n: [f32; 3]) -> u8 {
    let ax = n[0].abs();
    let ay = n[1].abs();
    let az = n[2].abs();
    if ax >= ay && ax >= az {
        if n[0] >= 0.0 { 0 } else { 1 }
    } else if ay >= az {
        if n[1] >= 0.0 { 2 } else { 3 }
    } else if n[2] >= 0.0 {
        4
    } else {
        5
    }
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn dist_sq3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = sub3(a, b);
    dot3(d, d)
}

/// Partition an indexed static mesh into spatially and normal-coherent 64-triangle meshlets,
/// returning `(meshlets, reordered_indices)` with exact triangle winding preserved.
///
/// Each [`MeshletDesc`] carries an enclosing local-space bounding sphere `(center, radius)`
/// and a conservative normal cone `(axis, cutoff)` where `cutoff = sin(half_angle) + 0.01`
/// (or `1.0` when the cone spans nearly a hemisphere or contains degenerate triangles).
pub fn build_meshlets(
    positions: &[[f32; 3]],
    indices: &[u32],
    alloc: MegaMeshAllocation,
) -> (Vec<MeshletDesc>, Vec<u32>) {
    let tri_count = indices.len() / 3;
    if tri_count == 0 || positions.is_empty() {
        return (Vec::new(), indices.to_vec());
    }

    // Compute overall AABB of referenced vertices for Morton quantization.
    let mut bmin = [f32::INFINITY; 3];
    let mut bmax = [f32::NEG_INFINITY; 3];
    for &idx in &indices[..tri_count * 3] {
        if let Some(&p) = positions.get(idx as usize) {
            for c in 0..3 {
                if p[c].is_finite() {
                    bmin[c] = bmin[c].min(p[c]);
                    bmax[c] = bmax[c].max(p[c]);
                }
            }
        }
    }
    let inv_extent = [
        if bmax[0] > bmin[0] {
            1023.0 / (bmax[0] - bmin[0])
        } else {
            0.0
        },
        if bmax[1] > bmin[1] {
            1023.0 / (bmax[1] - bmin[1])
        } else {
            0.0
        },
        if bmax[2] > bmin[2] {
            1023.0 / (bmax[2] - bmin[2])
        } else {
            0.0
        },
    ];

    // Sort triangles by (dominant face-normal bucket, 3D centroid Morton code, original index)
    // so each 64-triangle meshlet is both spatially compact AND tight in normal direction!
    let mut tri_keys: Vec<(u64, u32)> = Vec::with_capacity(tri_count);
    for tri in 0..tri_count {
        let base = tri * 3;
        let i0 = indices[base] as usize;
        let i1 = indices[base + 1] as usize;
        let i2 = indices[base + 2] as usize;
        let (bucket, morton) = match (positions.get(i0), positions.get(i1), positions.get(i2)) {
            (Some(&p0), Some(&p1), Some(&p2)) => {
                let raw_n = cross3(sub3(p1, p0), sub3(p2, p0));
                let len_sq = dot3(raw_n, raw_n);
                let bucket = if len_sq.is_finite() && len_sq > 1e-24 {
                    dominant_normal_bucket(raw_n)
                } else {
                    6u8
                };
                let cx = (p0[0] + p1[0] + p2[0]) * (1.0 / 3.0);
                let cy = (p0[1] + p1[1] + p2[1]) * (1.0 / 3.0);
                let cz = (p0[2] + p1[2] + p2[2]) * (1.0 / 3.0);
                let qx = ((cx - bmin[0]) * inv_extent[0]).clamp(0.0, 1023.0) as u32;
                let qy = ((cy - bmin[1]) * inv_extent[1]).clamp(0.0, 1023.0) as u32;
                let qz = ((cz - bmin[2]) * inv_extent[2]).clamp(0.0, 1023.0) as u32;
                (bucket, morton3d_10(qx, qy, qz))
            }
            _ => (6u8, 0u32),
        };
        let key = (u64::from(bucket) << 32) | u64::from(morton);
        tri_keys.push((key, tri as u32));
    }
    tri_keys.sort_unstable_by_key(|&(key, tri)| (key, tri));

    let meshlet_count = tri_count.div_ceil(MESHLET_MAX_TRIANGLES);
    let mut meshlets = Vec::with_capacity(meshlet_count);
    let mut reordered = Vec::with_capacity(indices.len());
    let mut chunk_normals: Vec<[f32; 3]> = Vec::with_capacity(MESHLET_MAX_TRIANGLES);

    for chunk in tri_keys.chunks(MESHLET_MAX_TRIANGLES) {
        let local_idx_start = reordered.len() as u32;
        let mut cmin = [f32::INFINITY; 3];
        let mut cmax = [f32::NEG_INFINITY; 3];
        let mut any_invalid = false;
        let mut sum_n = [0.0f32; 3];
        chunk_normals.clear();

        for &(_, tri_idx) in chunk {
            let base = tri_idx as usize * 3;
            let i0 = indices[base];
            let i1 = indices[base + 1];
            let i2 = indices[base + 2];
            reordered.push(i0);
            reordered.push(i1);
            reordered.push(i2);

            let (Some(&p0), Some(&p1), Some(&p2)) = (
                positions.get(i0 as usize),
                positions.get(i1 as usize),
                positions.get(i2 as usize),
            ) else {
                any_invalid = true;
                continue;
            };
            for p in [p0, p1, p2] {
                for c in 0..3 {
                    if p[c].is_finite() {
                        cmin[c] = cmin[c].min(p[c]);
                        cmax[c] = cmax[c].max(p[c]);
                    } else {
                        any_invalid = true;
                    }
                }
            }
            let raw_n = cross3(sub3(p1, p0), sub3(p2, p0));
            let len_sq = dot3(raw_n, raw_n);
            if len_sq.is_finite() && len_sq > 1e-24 {
                let inv_len = 1.0 / len_sq.sqrt();
                let n = [raw_n[0] * inv_len, raw_n[1] * inv_len, raw_n[2] * inv_len];
                sum_n[0] += n[0];
                sum_n[1] += n[1];
                sum_n[2] += n[2];
                chunk_normals.push(n);
            } else {
                // Degenerate triangle: keep conservative cone cutoff.
                any_invalid = true;
            }
        }

        // Enclosing local-space bounding sphere centered at chunk AABB midpoint.
        let (center, radius) = if cmin[0].is_finite() && cmax[0].is_finite() {
            let center = [
                (cmin[0] + cmax[0]) * 0.5,
                (cmin[1] + cmax[1]) * 0.5,
                (cmin[2] + cmax[2]) * 0.5,
            ];
            let mut max_r2 = 0.0f32;
            for &idx in &reordered[local_idx_start as usize..] {
                if let Some(&p) = positions.get(idx as usize) {
                    max_r2 = max_r2.max(dist_sq3(p, center));
                }
            }
            (center, max_r2.sqrt())
        } else {
            ([0.0; 3], f32::MAX)
        };

        // Conservative normal cone: axis = normalize(sum_n), cutoff = sin(alpha) + 0.01.
        let cone_axis_cutoff = if !any_invalid && !chunk_normals.is_empty() {
            let sum_len_sq = dot3(sum_n, sum_n);
            if sum_len_sq.is_finite() && sum_len_sq > 1e-12 {
                let inv_len = 1.0 / sum_len_sq.sqrt();
                let axis = [sum_n[0] * inv_len, sum_n[1] * inv_len, sum_n[2] * inv_len];
                let mut min_dot = 1.0f32;
                for &n in &chunk_normals {
                    min_dot = min_dot.min(dot3(axis, n));
                }
                if min_dot > 0.05 {
                    let sin_alpha = (1.0 - min_dot * min_dot).max(0.0).sqrt();
                    let cutoff = (sin_alpha + 0.01).min(1.0);
                    [axis[0], axis[1], axis[2], cutoff]
                } else {
                    [0.0, 0.0, 0.0, 1.0]
                }
            } else {
                [0.0, 0.0, 0.0, 1.0]
            }
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };

        meshlets.push(MeshletDesc {
            center_radius: [center[0], center[1], center[2], radius],
            cone_axis_cutoff,
            index_offset: alloc.index_offset + local_idx_start,
            index_count: (chunk.len() * 3) as u32,
            vertex_offset: alloc.vertex_offset,
            _pad: 0,
        });
    }

    // Preserve any trailing non-triangle indices verbatim (defensive).
    if indices.len() > tri_count * 3 {
        reordered.extend_from_slice(&indices[tri_count * 3..]);
    }

    (meshlets, reordered)
}

/// Telemetry snapshot reported by `SceneRenderer::mega_buffer_stats` and
/// `SceneRenderer::capabilities_json()["mega_buffer"]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MegaBufferStats {
    pub supported: bool,
    pub enabled: bool,
    pub gpu_allocated: bool,
    pub allocations: usize,
    pub vertex_bytes_used: usize,
    pub index_bytes_used: usize,
    pub vertex_capacity_bytes: usize,
    pub index_capacity_bytes: usize,
    pub free_vertex_blocks: usize,
    pub free_index_blocks: usize,
    pub shared_buffer_draws: u64,
}

/// Shared static geometry mega-buffer managing one lazily-created vertex `wgpu::Buffer`
/// (`VERTEX | COPY_DST`), one lazily-created index `wgpu::Buffer` (`INDEX | COPY_DST`),
/// and a lazily-created persistent GPU `MeshletDesc` storage buffer for large static
/// meshes (`>= 512` triangles).
pub struct GeometryMegaBuffer {
    supported: bool,
    enabled: bool,
    vertex_stride: usize,
    vertex_alloc: RangeAllocator,
    index_alloc: RangeAllocator,
    allocations: usize,
    vertex_buffer: Option<wgpu::Buffer>,
    index_buffer: Option<wgpu::Buffer>,
    shared_buffer_draws: Cell<u64>,
    meshlet_buffer: Option<wgpu::Buffer>,
    meshlet_capacity: u32,
    meshlet_generation: u64,
    meshlet_alloc: RangeAllocator,
    meshlet_mirror: Vec<MeshletDesc>,
    meshlet_ranges: HashMap<MegaMeshAllocation, MeshletRange>,
}

impl GeometryMegaBuffer {
    /// Construct a mega-buffer with default desktop capacities (32 MiB vertex / 16 MiB index)
    /// and lazy GPU buffer creation.
    pub fn new(supported: bool, enabled: bool) -> Self {
        Self::with_capacity(
            supported,
            enabled,
            DEFAULT_VERTEX_CAPACITY_BYTES,
            DEFAULT_INDEX_CAPACITY_BYTES,
            DEFAULT_VERTEX_STRIDE,
        )
    }

    /// Construct a mega-buffer with explicit byte capacities and vertex stride.
    ///
    /// GPU buffers are NOT created here; they are allocated lazily on the first successful
    /// allocation when `supported && enabled`.
    pub fn with_capacity(
        supported: bool,
        enabled: bool,
        vertex_capacity_bytes: usize,
        index_capacity_bytes: usize,
        vertex_stride: usize,
    ) -> Self {
        let valid_stride =
            vertex_stride > 0 && (vertex_stride as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let effective_supported = supported && valid_stride;
        let vertex_capacity = if effective_supported {
            (vertex_capacity_bytes / vertex_stride).min(i32::MAX as usize) as u32
        } else {
            0
        };
        let index_capacity = if effective_supported {
            (index_capacity_bytes / std::mem::size_of::<u32>()).min(u32::MAX as usize) as u32
        } else {
            0
        };
        let effective_supported = effective_supported && vertex_capacity > 0 && index_capacity > 0;
        Self {
            supported: effective_supported,
            enabled: effective_supported && enabled,
            vertex_stride: if valid_stride {
                vertex_stride
            } else {
                DEFAULT_VERTEX_STRIDE
            },
            vertex_alloc: RangeAllocator::new(vertex_capacity),
            index_alloc: RangeAllocator::new(index_capacity),
            allocations: 0,
            vertex_buffer: None,
            index_buffer: None,
            shared_buffer_draws: Cell::new(0),
            meshlet_buffer: None,
            meshlet_capacity: 0,
            meshlet_generation: 0,
            meshlet_alloc: RangeAllocator::new(0),
            meshlet_mirror: Vec::new(),
            meshlet_ranges: HashMap::new(),
        }
    }

    /// Whether the active GPU adapter supports non-zero `base_vertex` mega-buffer draws.
    #[inline]
    pub const fn is_supported(&self) -> bool {
        self.supported
    }

    /// Whether newly admitted static meshes are currently routed into the mega-buffer.
    #[inline]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Enable or disable admission of future static meshes into the mega-buffer.
    /// Existing allocations remain valid until freed; unsupported adapters remain disabled.
    /// Returns `true` if the effective enabled state changed.
    #[inline]
    pub fn set_enabled(&mut self, enabled: bool) -> bool {
        let next = self.supported && enabled;
        let changed = self.enabled != next;
        self.enabled = next;
        changed
    }

    /// Configured vertex stride in bytes.
    #[inline]
    pub const fn vertex_stride(&self) -> usize {
        self.vertex_stride
    }

    /// Exact capacity of the shared vertex buffer in bytes.
    #[inline]
    pub const fn vertex_capacity_bytes(&self) -> usize {
        self.vertex_alloc.capacity() as usize * self.vertex_stride
    }

    /// Exact capacity of the shared `u32` index buffer in bytes.
    #[inline]
    pub const fn index_capacity_bytes(&self) -> usize {
        self.index_alloc.capacity() as usize * std::mem::size_of::<u32>()
    }

    /// Borrow both lazily-created GPU buffers once at least one allocation has occurred.
    #[inline]
    pub fn buffers(&self) -> Option<(&wgpu::Buffer, &wgpu::Buffer)> {
        Some((self.vertex_buffer.as_ref()?, self.index_buffer.as_ref()?))
    }

    /// Borrow the shared vertex buffer if it has been lazily created.
    #[inline]
    pub fn vertex_buffer(&self) -> Option<&wgpu::Buffer> {
        self.vertex_buffer.as_ref()
    }

    /// Borrow the shared index buffer if it has been lazily created.
    #[inline]
    pub fn index_buffer(&self) -> Option<&wgpu::Buffer> {
        self.index_buffer.as_ref()
    }

    /// Borrow the persistent GPU `MeshletDesc` storage buffer if any large static mesh
    /// (`>= 512` tris) has been clustered into 64-triangle meshlets.
    #[inline]
    pub fn meshlet_buffer(&self) -> Option<&wgpu::Buffer> {
        self.meshlet_buffer.as_ref()
    }

    /// Monotonic generation bumped whenever the GPU `MeshletDesc` storage buffer is
    /// created or reallocated.
    #[inline]
    pub const fn meshlet_generation(&self) -> u64 {
        self.meshlet_generation
    }

    /// Look up the resident [`MeshletRange`] for an allocated static mesh, if any.
    #[inline]
    pub fn meshlet_range(&self, alloc: MegaMeshAllocation) -> Option<MeshletRange> {
        self.meshlet_ranges.get(&alloc).copied()
    }

    /// Total number of active 64-triangle meshlets resident in the mega-buffer.
    #[inline]
    pub const fn meshlet_count(&self) -> u32 {
        self.meshlet_alloc.used()
    }

    /// Number of large static meshes currently clustered into 64-triangle meshlets.
    #[inline]
    pub fn meshlet_mesh_count(&self) -> usize {
        self.meshlet_ranges.len()
    }

    /// Ensure a large static mesh (`>= 512` triangles) admitted into the mega-buffer has
    /// spatially and normal-coherent 64-triangle meshlets built and uploaded to GPU.
    ///
    /// Rewrites the mesh's index slice in the shared index buffer with the clustered
    /// triangle order (preserving exact triangle set and winding) and appends its
    /// [`MeshletDesc`] slice to the persistent GPU `meshlet_buffer`. Returns `None` for
    /// small meshes (`< 512` tris) or when the mega-buffer is disabled/uninitialized.
    pub fn ensure_meshlets(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        alloc: MegaMeshAllocation,
        positions: &[[f32; 3]],
        indices: &[u32],
    ) -> Option<MeshletRange> {
        if let Some(&existing) = self.meshlet_ranges.get(&alloc) {
            return Some(existing);
        }
        if !self.supported
            || !self.enabled
            || self.index_buffer.is_none()
            || indices.len() / 3 < MESHLET_MIN_TRIANGLES
            || indices.len() != alloc.index_count as usize
        {
            return None;
        }
        let (meshlets, reordered_indices) = build_meshlets(positions, indices, alloc);
        if meshlets.is_empty() {
            return None;
        }
        let needed = u32::try_from(meshlets.len()).ok()?;
        let first_meshlet = if let Some(offset) = self.meshlet_alloc.allocate(needed) {
            offset
        } else {
            // Grow meshlet pool capacity lazily with power-of-two sizing.
            let old_cap = self.meshlet_capacity;
            let new_cap = (old_cap.saturating_add(needed)).next_power_of_two().max(64);
            let mut next_alloc = RangeAllocator::new(new_cap);
            // Re-reserve existing active ranges (preserving their exact offsets so
            // existing `MeshletRange` handles remain valid without invalidating callers).
            let mut sorted_ranges: Vec<MeshletRange> =
                self.meshlet_ranges.values().copied().collect();
            sorted_ranges.sort_unstable_by_key(|r| r.first_meshlet);
            // Build fresh free-list around existing ranges + new tail.
            let mut free_list = Vec::new();
            let mut cursor = 0u32;
            let mut used = 0u32;
            for r in sorted_ranges {
                if r.first_meshlet > cursor {
                    free_list.push(FreeRange {
                        offset: cursor,
                        len: r.first_meshlet - cursor,
                    });
                }
                cursor = r.first_meshlet.saturating_add(r.meshlet_count);
                used = used.saturating_add(r.meshlet_count);
            }
            if cursor < new_cap {
                free_list.push(FreeRange {
                    offset: cursor,
                    len: new_cap - cursor,
                });
            }
            next_alloc.used = used;
            next_alloc.free_list = free_list;
            let offset = next_alloc.allocate(needed)?;
            self.meshlet_alloc = next_alloc;
            self.meshlet_capacity = new_cap;
            self.meshlet_mirror
                .resize(new_cap as usize, MeshletDesc::default());
            self.meshlet_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GeometryMegaBuffer 64-tri MeshletDesc storage"),
                size: (new_cap as u64) * (std::mem::size_of::<MeshletDesc>() as u64),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.meshlet_generation = self.meshlet_generation.wrapping_add(1);
            if old_cap > 0 {
                queue.write_buffer(
                    self.meshlet_buffer.as_ref().unwrap(),
                    0,
                    bytemuck::cast_slice(&self.meshlet_mirror[..old_cap as usize]),
                );
            }
            offset
        };

        // Upload clustered index order to the shared index buffer (exact same triangles & winding).
        self.write_index_bytes(queue, alloc, 0, bytemuck::cast_slice(&reordered_indices));

        let start = first_meshlet as usize;
        let end = start + meshlets.len();
        if self.meshlet_mirror.len() < end {
            self.meshlet_mirror.resize(end, MeshletDesc::default());
        }
        self.meshlet_mirror[start..end].copy_from_slice(&meshlets);
        let byte_offset = (first_meshlet as u64) * (std::mem::size_of::<MeshletDesc>() as u64);
        queue.write_buffer(
            self.meshlet_buffer
                .as_ref()
                .expect("meshlet buffer initialized"),
            byte_offset,
            bytemuck::cast_slice(&meshlets),
        );

        let range = MeshletRange {
            first_meshlet,
            meshlet_count: needed,
        };
        self.meshlet_ranges.insert(alloc, range);
        Some(range)
    }

    /// Sub-allocate vertex and index slices, upload both immediately, and build 64-triangle
    /// meshlets automatically if the mesh has `>= MESHLET_MIN_TRIANGLES` triangles.
    pub fn allocate_and_upload_with_meshlets<V: Pod>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[V],
        positions: &[[f32; 3]],
        indices: &[u32],
    ) -> Option<(MegaMeshAllocation, Option<MeshletRange>)> {
        let alloc = self.allocate_and_upload(device, queue, vertices, indices)?;
        let meshlets = self.ensure_meshlets(device, queue, alloc, positions, indices);
        Some((alloc, meshlets))
    }

    fn ensure_buffers(&mut self, device: &wgpu::Device) {
        if self.vertex_buffer.is_none() {
            let v_size = self.vertex_capacity_bytes() as u64;
            let i_size = self.index_capacity_bytes() as u64;
            self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Shared static geometry mega-buffer vertices"),
                size: v_size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.index_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Shared static geometry mega-buffer indices"),
                size: i_size,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
    }

    /// Reserve contiguous vertex and index ranges in the mega-buffer and lazily create the
    /// shared GPU buffers on first use. Returns `None` without mutating allocator state if
    /// disabled, unsupported, empty, oversized, or out of space.
    pub fn allocate(
        &mut self,
        device: &wgpu::Device,
        vertex_count: u32,
        index_count: u32,
    ) -> Option<MegaMeshAllocation> {
        if !self.enabled || !self.supported || vertex_count == 0 || index_count == 0 {
            return None;
        }
        let v_offset = self.vertex_alloc.allocate(vertex_count)?;
        let Ok(vertex_offset) = i32::try_from(v_offset) else {
            self.vertex_alloc.free(v_offset, vertex_count);
            return None;
        };
        let Some(index_offset) = self.index_alloc.allocate(index_count) else {
            self.vertex_alloc.free(v_offset, vertex_count);
            return None;
        };
        self.ensure_buffers(device);
        self.allocations += 1;
        Some(MegaMeshAllocation {
            vertex_offset,
            vertex_count,
            index_offset,
            index_count,
        })
    }

    /// Write a 4-byte aligned vertex payload slice into an existing allocation at relative
    /// byte offset `relative_byte_offset` (used for byte-budgeted incremental uploads).
    pub fn write_vertex_bytes(
        &self,
        queue: &wgpu::Queue,
        alloc: MegaMeshAllocation,
        relative_byte_offset: usize,
        data: &[u8],
    ) {
        if data.is_empty() {
            return;
        }
        let max_bytes = alloc.vertex_count as usize * self.vertex_stride;
        debug_assert!(relative_byte_offset + data.len() <= max_bytes);
        debug_assert!((relative_byte_offset as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
        debug_assert!((data.len() as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
        let vb = self
            .vertex_buffer
            .as_ref()
            .expect("mega-buffer vertex buffer initialized before upload");
        let dst = alloc.vertex_byte_offset(self.vertex_stride) + relative_byte_offset as u64;
        queue.write_buffer(vb, dst, data);
    }

    /// Write a 4-byte aligned `u32` index payload slice into an existing allocation at relative
    /// byte offset `relative_byte_offset` (used for byte-budgeted incremental uploads).
    pub fn write_index_bytes(
        &self,
        queue: &wgpu::Queue,
        alloc: MegaMeshAllocation,
        relative_byte_offset: usize,
        data: &[u8],
    ) {
        if data.is_empty() {
            return;
        }
        let max_bytes = alloc.index_count as usize * std::mem::size_of::<u32>();
        debug_assert!(relative_byte_offset + data.len() <= max_bytes);
        debug_assert!((relative_byte_offset as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
        debug_assert!((data.len() as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
        let ib = self
            .index_buffer
            .as_ref()
            .expect("mega-buffer index buffer initialized before upload");
        let dst = alloc.index_byte_offset() + relative_byte_offset as u64;
        queue.write_buffer(ib, dst, data);
    }

    /// Sub-allocate vertex and index slices and upload both immediately via `queue.write_buffer`
    /// at exact byte offsets. Returns `None` cleanly on disabled/unsupported/oversized/full pools.
    pub fn allocate_and_upload<V: Pod>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[V],
        indices: &[u32],
    ) -> Option<MegaMeshAllocation> {
        if std::mem::size_of::<V>() != self.vertex_stride {
            return None;
        }
        let vertex_count = u32::try_from(vertices.len()).ok()?;
        let index_count = u32::try_from(indices.len()).ok()?;
        let alloc = self.allocate(device, vertex_count, index_count)?;
        self.write_vertex_bytes(queue, alloc, 0, bytemuck::cast_slice(vertices));
        self.write_index_bytes(queue, alloc, 0, bytemuck::cast_slice(indices));
        Some(alloc)
    }

    /// Free a previously allocated mesh range, deterministically coalescing adjacent free blocks.
    pub fn free(&mut self, alloc: MegaMeshAllocation) -> bool {
        let Ok(v_offset) = u32::try_from(alloc.vertex_offset) else {
            return false;
        };
        let v_ok = self.vertex_alloc.free(v_offset, alloc.vertex_count);
        let i_ok = self.index_alloc.free(alloc.index_offset, alloc.index_count);
        debug_assert!(v_ok && i_ok, "invalid or double free in GeometryMegaBuffer");
        if v_ok && i_ok {
            self.allocations = self.allocations.saturating_sub(1);
            if let Some(range) = self.meshlet_ranges.remove(&alloc) {
                let freed = self
                    .meshlet_alloc
                    .free(range.first_meshlet, range.meshlet_count);
                debug_assert!(freed, "meshlet range free must succeed");
            }
            true
        } else {
            false
        }
    }

    /// Record draw calls executed against the shared mega-buffer.
    #[inline]
    pub fn record_shared_draws(&self, count: u64) {
        if count > 0 {
            self.shared_buffer_draws
                .set(self.shared_buffer_draws.get().saturating_add(count));
        }
    }

    /// Snapshot current mega-buffer telemetry.
    pub fn stats(&self) -> MegaBufferStats {
        MegaBufferStats {
            supported: self.supported,
            enabled: self.enabled,
            gpu_allocated: self.vertex_buffer.is_some() && self.index_buffer.is_some(),
            allocations: self.allocations,
            vertex_bytes_used: self.vertex_alloc.used() as usize * self.vertex_stride,
            index_bytes_used: self.index_alloc.used() as usize * std::mem::size_of::<u32>(),
            vertex_capacity_bytes: self.vertex_capacity_bytes(),
            index_capacity_bytes: self.index_capacity_bytes(),
            free_vertex_blocks: self.vertex_alloc.free_blocks(),
            free_index_blocks: self.index_alloc.free_blocks(),
            shared_buffer_draws: self.shared_buffer_draws.get(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;

    #[repr(C)]
    #[derive(Clone, Copy, Pod, Zeroable)]
    struct DummyVertex([u8; DEFAULT_VERTEX_STRIDE]);

    #[test]
    fn range_allocator_deterministic_offsets_and_full_fallback() {
        let mut alloc = RangeAllocator::new(100);
        assert_eq!(alloc.capacity(), 100);
        assert_eq!(alloc.used(), 0);
        assert_eq!(alloc.free_blocks(), 1);
        assert_eq!(alloc.allocate(0), None);
        assert_eq!(alloc.allocate(101), None);

        assert_eq!(alloc.allocate(30), Some(0));
        assert_eq!(alloc.allocate(45), Some(30));
        assert_eq!(alloc.allocate(25), Some(75));
        assert_eq!(alloc.used(), 100);
        assert_eq!(alloc.free_blocks(), 0);
        assert_eq!(alloc.allocate(1), None);

        // State remains completely intact after failed allocations.
        assert_eq!(alloc.used(), 100);
        assert!(alloc.free(30, 45));
        assert_eq!(alloc.free_blocks(), 1);
        assert_eq!(alloc.allocate(46), None);
        assert_eq!(alloc.allocate(45), Some(30));
        assert_eq!(alloc.used(), 100);
        assert_eq!(alloc.free_blocks(), 0);
    }

    #[test]
    fn range_allocator_coalesces_left_right_and_middle_merges() {
        let mut alloc = RangeAllocator::new(100);
        let a = alloc.allocate(10).unwrap(); // 0..10
        let b = alloc.allocate(20).unwrap(); // 10..30
        let c = alloc.allocate(15).unwrap(); // 30..45
        let d = alloc.allocate(25).unwrap(); // 45..70
        assert_eq!((a, b, c, d), (0, 10, 30, 45));
        // Tail free block is 70..100.
        assert_eq!(
            alloc.free_ranges(),
            &[FreeRange {
                offset: 70,
                len: 30
            }]
        );

        // Isolated free in the middle: creates a second block [10..30].
        assert!(alloc.free(b, 20));
        assert_eq!(
            alloc.free_ranges(),
            &[
                FreeRange {
                    offset: 10,
                    len: 20
                },
                FreeRange {
                    offset: 70,
                    len: 30
                },
            ]
        );

        // Right-merge: freeing a (0..10) merges with right neighbor [10..30] -> [0..30].
        assert!(alloc.free(a, 10));
        assert_eq!(
            alloc.free_ranges(),
            &[
                FreeRange { offset: 0, len: 30 },
                FreeRange {
                    offset: 70,
                    len: 30
                },
            ]
        );

        // Left-merge into tail: freeing d (45..70) right-merges into [70..100] -> [45..100].
        assert!(alloc.free(d, 25));
        assert_eq!(
            alloc.free_ranges(),
            &[
                FreeRange { offset: 0, len: 30 },
                FreeRange {
                    offset: 45,
                    len: 55
                },
            ]
        );

        // Middle-merge: freeing c (30..45) bridges [0..30] and [45..100] into [0..100].
        assert!(alloc.free(c, 15));
        assert_eq!(alloc.used(), 0);
        assert_eq!(alloc.free_blocks(), 1);
        assert_eq!(
            alloc.free_ranges(),
            &[FreeRange {
                offset: 0,
                len: 100
            }]
        );

        // Left-only merge test: allocate 3 blocks, free first, then free second.
        let x = alloc.allocate(20).unwrap(); // 0..20
        let y = alloc.allocate(30).unwrap(); // 20..50
        let z = alloc.allocate(10).unwrap(); // 50..60
        assert!(alloc.free(x, 20));
        assert!(alloc.free(y, 30)); // left-merges with [0..20] -> [0..50]
        assert_eq!(
            alloc.free_ranges(),
            &[
                FreeRange { offset: 0, len: 50 },
                FreeRange {
                    offset: 60,
                    len: 40
                },
            ]
        );
        // Reuse coalesced hole deterministically at offset 0.
        assert_eq!(alloc.allocate(50), Some(0));
        assert!(alloc.free(0, 50));
        assert!(alloc.free(z, 10));
        assert_eq!(alloc.used(), 0);
        assert_eq!(alloc.free_blocks(), 1);
    }

    #[test]
    fn range_allocator_rejects_invalid_and_double_frees() {
        let mut alloc = RangeAllocator::new(64);
        let a = alloc.allocate(16).unwrap();
        assert!(!alloc.free(a, 0));
        assert!(!alloc.free(60, 8)); // out of bounds
        assert!(!alloc.free(16, 8)); // already free
        assert!(alloc.free(a, 16));
        assert!(!alloc.free(a, 16)); // double free
        assert_eq!(alloc.used(), 0);
        assert_eq!(alloc.free_blocks(), 1);
    }

    #[test]
    fn mega_buffer_stats_disabled_and_lazy_defaults() {
        let disabled = GeometryMegaBuffer::new(false, true);
        let stats = disabled.stats();
        assert!(!stats.supported);
        assert!(!stats.enabled);
        assert!(!stats.gpu_allocated);
        assert_eq!(stats.allocations, 0);
        assert_eq!(stats.vertex_capacity_bytes, 0);
        assert_eq!(stats.index_capacity_bytes, 0);

        let mut supported = GeometryMegaBuffer::new(true, true);
        let stats = supported.stats();
        assert!(stats.supported);
        assert!(stats.enabled);
        assert!(!stats.gpu_allocated);
        assert_eq!(stats.allocations, 0);
        assert_eq!(
            stats.vertex_capacity_bytes,
            (DEFAULT_VERTEX_CAPACITY_BYTES / DEFAULT_VERTEX_STRIDE) * DEFAULT_VERTEX_STRIDE
        );
        assert_eq!(stats.index_capacity_bytes, DEFAULT_INDEX_CAPACITY_BYTES);
        assert_eq!(stats.free_vertex_blocks, 1);
        assert_eq!(stats.free_index_blocks, 1);
        assert_eq!(stats.shared_buffer_draws, 0);

        assert!(supported.set_enabled(false));
        assert!(!supported.is_enabled());
        assert!(!supported.set_enabled(false));
        assert!(supported.set_enabled(true));
        assert!(supported.is_enabled());
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
    #[test]
    fn mega_buffer_gpu_allocate_upload_free_reuse_and_fallback() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            }))
        })
        .expect("wgpu adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("wgpu device");

        // Tight capacity: 10 vertices (880 bytes) and 12 indices (48 bytes).
        let mut mega = GeometryMegaBuffer::with_capacity(
            true,
            true,
            10 * DEFAULT_VERTEX_STRIDE,
            12 * std::mem::size_of::<u32>(),
            DEFAULT_VERTEX_STRIDE,
        );
        assert!(
            !mega.stats().gpu_allocated,
            "buffers must be lazily allocated"
        );

        let v4 = vec![DummyVertex([1u8; DEFAULT_VERTEX_STRIDE]); 4];
        let i6 = vec![0u32, 1, 2, 2, 3, 0];
        let a = mega
            .allocate_and_upload(&device, &queue, &v4, &i6)
            .expect("first mesh fits");
        assert_eq!(
            a,
            MegaMeshAllocation {
                vertex_offset: 0,
                vertex_count: 4,
                index_offset: 0,
                index_count: 6,
            }
        );
        assert!(mega.stats().gpu_allocated);
        assert!(mega.buffers().is_some());

        // Second mesh fits cleanly after first.
        let v3 = vec![DummyVertex([2u8; DEFAULT_VERTEX_STRIDE]); 3];
        let i3 = vec![0u32, 1, 2];
        let b = mega
            .allocate_and_upload(&device, &queue, &v3, &i3)
            .expect("second mesh fits");
        assert_eq!(
            b,
            MegaMeshAllocation {
                vertex_offset: 4,
                vertex_count: 3,
                index_offset: 6,
                index_count: 3,
            }
        );

        // Oversized mesh returns None AND rolls back vertex allocation when index fails!
        let v2 = vec![DummyVertex([3u8; DEFAULT_VERTEX_STRIDE]); 2];
        let i6_too_big = vec![0u32; 6]; // only 3 indices remain
        assert_eq!(
            mega.allocate_and_upload(&device, &queue, &v2, &i6_too_big),
            None
        );
        let stats = mega.stats();
        assert_eq!(stats.allocations, 2);
        assert_eq!(stats.vertex_bytes_used, 7 * DEFAULT_VERTEX_STRIDE);
        assert_eq!(stats.index_bytes_used, 9 * 4);

        // Disabled mega-buffer returns None cleanly.
        mega.set_enabled(false);
        assert_eq!(mega.allocate_and_upload(&device, &queue, &v2, &i3), None);
        mega.set_enabled(true);

        // Free first mesh and reallocate into exact freed hole at offset 0.
        assert!(mega.free(a));
        let c = mega
            .allocate_and_upload(&device, &queue, &v4, &i6)
            .expect("reuses freed slot");
        assert_eq!(c, a);

        // Free both and verify zero leaks and single coalesced free block.
        assert!(mega.free(b));
        assert!(mega.free(c));
        let final_stats = mega.stats();
        assert_eq!(final_stats.allocations, 0);
        assert_eq!(final_stats.vertex_bytes_used, 0);
        assert_eq!(final_stats.index_bytes_used, 0);
        assert_eq!(final_stats.free_vertex_blocks, 1);
        assert_eq!(final_stats.free_index_blocks, 1);
    }

    fn make_uv_sphere(stacks: usize, slices: usize) -> (Vec<[f32; 3]>, Vec<u32>) {
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        for stack in 0..=stacks {
            let v = stack as f32 / stacks as f32;
            let phi = v * std::f32::consts::PI;
            let (sin_p, cos_p) = (phi.sin(), phi.cos());
            for slice in 0..=slices {
                let u = slice as f32 / slices as f32;
                let theta = u * std::f32::consts::TAU;
                let (sin_t, cos_t) = (theta.sin(), theta.cos());
                positions.push([sin_p * cos_t, cos_p, sin_p * sin_t]);
            }
        }
        let stride = slices + 1;
        for stack in 0..stacks {
            for slice in 0..slices {
                let a = (stack * stride + slice) as u32;
                let b = ((stack + 1) * stride + slice) as u32;
                let c = ((stack + 1) * stride + slice + 1) as u32;
                let d = (stack * stride + slice + 1) as u32;
                // Outward-facing CCW winding.
                if stack > 0 {
                    indices.extend_from_slice(&[a, d, b]);
                }
                if stack + 1 < stacks {
                    indices.extend_from_slice(&[b, d, c]);
                }
            }
        }
        (positions, indices)
    }

    #[test]
    fn meshlet_builder_partitions_large_sphere_into_64_tri_clusters_with_valid_cones() {
        let (positions, indices) = make_uv_sphere(24, 32);
        let tri_count = indices.len() / 3;
        assert!(tri_count >= MESHLET_MIN_TRIANGLES);
        let alloc = MegaMeshAllocation {
            vertex_offset: 128,
            vertex_count: positions.len() as u32,
            index_offset: 1024,
            index_count: indices.len() as u32,
        };
        let (meshlets, reordered) = build_meshlets(&positions, &indices, alloc);
        assert_eq!(reordered.len(), indices.len());
        assert_eq!(meshlets.len(), tri_count.div_ceil(MESHLET_MAX_TRIANGLES));

        let mut total_indices = 0u32;
        let mut cullable_cones = 0usize;
        let mut backfacing_from_plus_z = 0usize;
        let eye = [0.0f32, 0.0, 4.0];

        for m in &meshlets {
            assert_eq!(m.vertex_offset, alloc.vertex_offset);
            assert!(m.index_count > 0 && m.index_count <= (MESHLET_MAX_TRIANGLES * 3) as u32);
            assert_eq!(m.index_count % 3, 0);
            assert_eq!(m.index_offset, alloc.index_offset + total_indices);
            total_indices += m.index_count;

            // Every vertex referenced by this meshlet must lie strictly inside its bounding sphere.
            let local_start = (m.index_offset - alloc.index_offset) as usize;
            let local_end = local_start + m.index_count as usize;
            let center = [m.center_radius[0], m.center_radius[1], m.center_radius[2]];
            let radius = m.center_radius[3];
            assert!(radius.is_finite() && radius >= 0.0);
            for &vi in &reordered[local_start..local_end] {
                let d = dist_sq3(positions[vi as usize], center).sqrt();
                assert!(
                    d <= radius + 1e-4,
                    "vertex distance {d} exceeded meshlet bounding sphere radius {radius}"
                );
            }

            if m.cone_axis_cutoff[3] < 0.999 {
                cullable_cones += 1;
                let axis = [
                    m.cone_axis_cutoff[0],
                    m.cone_axis_cutoff[1],
                    m.cone_axis_cutoff[2],
                ];
                let to_center = sub3(center, eye);
                let dist = dot3(to_center, to_center).sqrt();
                if dist > radius && dot3(to_center, axis) >= dist * m.cone_axis_cutoff[3] + radius {
                    backfacing_from_plus_z += 1;
                    // Verify EVERY triangle in this culled meshlet is genuinely backfacing from `eye`!
                    for tri in reordered[local_start..local_end].as_chunks::<3>().0 {
                        let p0 = positions[tri[0] as usize];
                        let p1 = positions[tri[1] as usize];
                        let p2 = positions[tri[2] as usize];
                        let n = cross3(sub3(p1, p0), sub3(p2, p0));
                        for p in [p0, p1, p2] {
                            assert!(
                                dot3(sub3(p, eye), n) > -1e-4,
                                "normal-cone culled meshlet must never contain a frontfacing triangle"
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(total_indices, alloc.index_count);
        assert!(
            cullable_cones * 2 >= meshlets.len(),
            "expected majority of sphere meshlets to have tight normal cones, got {cullable_cones}/{}",
            meshlets.len()
        );
        assert!(
            backfacing_from_plus_z > 0,
            "expected normal-cone test to cull backfacing meshlets on closed sphere"
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
    #[test]
    fn mega_buffer_meshlet_gpu_allocation_and_free_lifecycle() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            }))
        })
        .expect("wgpu adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("wgpu device");

        let mut mega = GeometryMegaBuffer::new(true, true);
        let (positions, indices) = make_uv_sphere(20, 28);
        let verts = vec![DummyVertex([0u8; DEFAULT_VERTEX_STRIDE]); positions.len()];

        // Small mesh (< 512 tris) must NOT allocate meshlets.
        let small_pos = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let small_verts = vec![DummyVertex([1u8; DEFAULT_VERTEX_STRIDE]); 3];
        let small_idx = vec![0u32, 1, 2];
        let (small_alloc, small_meshlets) = mega
            .allocate_and_upload_with_meshlets(
                &device,
                &queue,
                &small_verts,
                &small_pos,
                &small_idx,
            )
            .expect("small mesh allocates");
        assert_eq!(small_meshlets, None);
        assert!(mega.meshlet_buffer().is_none());

        // Large mesh (>= 512 tris) builds 64-tri meshlets and allocates GPU meshlet buffer.
        let (large_alloc, large_meshlets) = mega
            .allocate_and_upload_with_meshlets(&device, &queue, &verts, &positions, &indices)
            .expect("large mesh allocates");
        let range = large_meshlets.expect("large mesh must build 64-tri meshlets");
        assert!(range.meshlet_count >= 16);
        assert!(mega.meshlet_buffer().is_some());
        assert_eq!(mega.meshlet_count(), range.meshlet_count);
        assert_eq!(mega.meshlet_mesh_count(), 1);

        // Freeing releases both geometry AND meshlet slots cleanly.
        assert!(mega.free(large_alloc));
        assert_eq!(mega.meshlet_count(), 0);
        assert_eq!(mega.meshlet_mesh_count(), 0);
        assert!(mega.free(small_alloc));
    }
}
