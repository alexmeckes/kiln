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

use bytemuck::Pod;
use serde::Serialize;
use std::cell::Cell;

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
/// (`VERTEX | COPY_DST`) and one lazily-created index `wgpu::Buffer` (`INDEX | COPY_DST`).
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
}
