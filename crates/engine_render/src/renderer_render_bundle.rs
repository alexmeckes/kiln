//! Cached `wgpu::RenderBundle` recording for static opaque geometry batches across
//! all backends (native Metal/Vulkan/DX12, WebGPU, and WebGL2).
use super::interner::ProgramId;
use super::{Geometry, post};
use std::hash::{Hash, Hasher};

/// Bounded LRU capacity: accommodates primary + up to 4 secondary views plus prepass/outline
/// bundles in multi-view frames without cache thrashing.
const MAX_CACHED_BUNDLES: usize = 8;

/// Render pass attachment compatibility signature for a cached opaque `wgpu::RenderBundle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum BundlePassMode {
    Color(post::Accumulation),
    SoftDepth,
    Outline { normals: bool },
}

impl BundlePassMode {
    pub(super) fn color_formats(self) -> &'static [Option<wgpu::TextureFormat>] {
        const COLOR_LDR: &[Option<wgpu::TextureFormat>] = &[Some(wgpu::TextureFormat::Rgba8Unorm)];
        const COLOR_SRGB: &[Option<wgpu::TextureFormat>] =
            &[Some(wgpu::TextureFormat::Rgba8UnormSrgb)];
        const COLOR_HDR: &[Option<wgpu::TextureFormat>] = &[Some(wgpu::TextureFormat::Rgba16Float)];
        const OUTLINE_2: &[Option<wgpu::TextureFormat>] = &[
            Some(wgpu::TextureFormat::Rgba8Unorm),
            Some(wgpu::TextureFormat::Rgba8Unorm),
        ];
        const OUTLINE_3: &[Option<wgpu::TextureFormat>] = &[
            Some(wgpu::TextureFormat::Rgba8Unorm),
            Some(wgpu::TextureFormat::Rgba8Unorm),
            Some(wgpu::TextureFormat::Rgba8Unorm),
        ];
        match self {
            Self::Color(post::Accumulation::Rgba8Unorm) | Self::SoftDepth => COLOR_LDR,
            Self::Color(post::Accumulation::Rgba8UnormSrgb) => COLOR_SRGB,
            Self::Color(post::Accumulation::Rgba16Float) => COLOR_HDR,
            Self::Outline { normals: false } => OUTLINE_2,
            Self::Outline { normals: true } => OUTLINE_3,
        }
    }

    pub(super) fn depth_stencil(self) -> Option<wgpu::RenderBundleDepthStencil> {
        Some(wgpu::RenderBundleDepthStencil {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_read_only: false,
            stencil_read_only: false,
        })
    }
}

/// Complete invalidation key covering render target format, sample count, surface resize,
/// bind-group/buffer generations, material/mesh/program epochs, and debug overlay toggles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct BundleHeader {
    pub(super) mode: BundlePassMode,
    pub(super) sample_count: u32,
    pub(super) surface_generation: u64,
    pub(super) shadow_group_generation: u64,
    pub(super) instance_buffer_generation: u64,
    pub(super) materials_generation: u64,
    pub(super) skin_pool_generation: u64,
    pub(super) morph_pool_generation: u64,
    pub(super) geometry_generation: u64,
    pub(super) programs_epoch: u64,
    pub(super) instance_set_generation: u64,
    pub(super) gpu_cull_generation: u64,
    pub(super) debug_overlay_flags: u8,
}

/// Canonical draw operation encoded inside a cached opaque `wgpu::RenderBundle`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum BundleDrawOp {
    Direct {
        program: Option<ProgramId>,
        cull_back: bool,
        material_slot: usize,
        skin: Option<usize>,
        /// `0` selects dynamic `instance_buffer`; non-zero uniquely identifies a static
        /// `InstanceSet` vertex buffer.
        static_buf_id: u64,
        geometry: Geometry,
        index_count: u32,
        first_instance: u32,
        instance_count: u32,
    },
    Indirect {
        program: Option<ProgramId>,
        cull_back: bool,
        material_slot: usize,
        skin: Option<usize>,
        geometry: Geometry,
        indirect_offset: u64,
    },
}

struct CachedBundle {
    header: BundleHeader,
    ops_hash: u64,
    ops: Vec<BundleDrawOp>,
    bundle: wgpu::RenderBundle,
    last_used: u64,
}

fn hash_ops(ops: &[BundleDrawOp]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ops.hash(&mut hasher);
    hasher.finish()
}

/// Bounded LRU cache of pre-recorded `wgpu::RenderBundle`s for opaque camera passes.
pub(super) struct OpaqueBundleCache {
    entries: Vec<CachedBundle>,
    tick: u64,
    pub(super) enabled: bool,
    pub(super) hits: u64,
    pub(super) misses: u64,
    pub(super) invalidations: u64,
}

impl Default for OpaqueBundleCache {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            tick: 0,
            enabled: true,
            hits: 0,
            misses: 0,
            invalidations: 0,
        }
    }
}

impl OpaqueBundleCache {
    /// Drop all cached bundles (for example on surface resize, asset eviction, or debug toggle).
    pub(super) fn invalidate(&mut self) {
        if !self.entries.is_empty() {
            self.entries.clear();
            self.invalidations = self.invalidations.saturating_add(1);
        }
    }

    pub(super) fn cached_count(&self) -> usize {
        self.entries.len()
    }

    /// Look up a cached `wgpu::RenderBundle` matching `(header, ops)`. Returns the slot index on
    /// hit so the caller can borrow `self.bundle(slot)` cleanly without lifetime conflicts.
    pub(super) fn find_hit(
        &mut self,
        header: &BundleHeader,
        ops: &[BundleDrawOp],
    ) -> Option<usize> {
        let ops_hash = hash_ops(ops);
        if let Some(slot) = self.entries.iter().position(|entry| {
            entry.header == *header && entry.ops_hash == ops_hash && entry.ops == ops
        }) {
            self.tick = self.tick.wrapping_add(1);
            self.entries[slot].last_used = self.tick;
            self.hits = self.hits.saturating_add(1);
            return Some(slot);
        }
        None
    }

    /// Insert a newly recorded `wgpu::RenderBundle`, reusing an evicted slot's `Vec` allocation
    /// once at capacity. Returns the slot index.
    pub(super) fn insert(
        &mut self,
        header: BundleHeader,
        ops: &[BundleDrawOp],
        bundle: wgpu::RenderBundle,
    ) -> usize {
        let ops_hash = hash_ops(ops);
        self.tick = self.tick.wrapping_add(1);
        self.misses = self.misses.saturating_add(1);
        if self.entries.len() < MAX_CACHED_BUNDLES {
            let slot = self.entries.len();
            self.entries.push(CachedBundle {
                header,
                ops_hash,
                ops: ops.to_vec(),
                bundle,
                last_used: self.tick,
            });
            slot
        } else {
            let evict_slot = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.last_used)
                .map_or(0, |(idx, _)| idx);
            let slot = &mut self.entries[evict_slot];
            slot.header = header;
            slot.ops_hash = ops_hash;
            slot.ops.clear();
            slot.ops.extend_from_slice(ops);
            slot.bundle = bundle;
            slot.last_used = self.tick;
            evict_slot
        }
    }

    #[inline]
    pub(super) fn bundle(&self, slot: usize) -> &wgpu::RenderBundle {
        &self.entries[slot].bundle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header(surface_gen: u64, mat_gen: u64, debug_flags: u8) -> BundleHeader {
        BundleHeader {
            mode: BundlePassMode::Color(post::Accumulation::Rgba8Unorm),
            sample_count: 1,
            surface_generation: surface_gen,
            shadow_group_generation: 0,
            instance_buffer_generation: 0,
            materials_generation: mat_gen,
            skin_pool_generation: 0,
            morph_pool_generation: 0,
            geometry_generation: 0,
            programs_epoch: 0,
            instance_set_generation: 0,
            gpu_cull_generation: 0,
            debug_overlay_flags: debug_flags,
        }
    }

    #[test]
    fn bundle_pass_mode_formats_match_render_passes() {
        assert_eq!(
            BundlePassMode::Color(post::Accumulation::Rgba8Unorm).color_formats(),
            &[Some(wgpu::TextureFormat::Rgba8Unorm)]
        );
        assert_eq!(
            BundlePassMode::Color(post::Accumulation::Rgba8UnormSrgb).color_formats(),
            &[Some(wgpu::TextureFormat::Rgba8UnormSrgb)]
        );
        assert_eq!(
            BundlePassMode::Color(post::Accumulation::Rgba16Float).color_formats(),
            &[Some(wgpu::TextureFormat::Rgba16Float)]
        );
        assert_eq!(BundlePassMode::SoftDepth.color_formats().len(), 1);
        assert_eq!(
            BundlePassMode::Outline { normals: false }
                .color_formats()
                .len(),
            2
        );
        assert_eq!(
            BundlePassMode::Outline { normals: true }
                .color_formats()
                .len(),
            3
        );
        assert_eq!(
            BundlePassMode::Color(post::Accumulation::Rgba8Unorm)
                .depth_stencil()
                .unwrap()
                .format,
            wgpu::TextureFormat::Depth24Plus
        );
    }

    #[test]
    fn bundle_header_and_ops_equality_detect_all_invalidation_axes() {
        let base = sample_header(1, 2, 0);
        assert_ne!(base, sample_header(2, 2, 0), "surface resize must differ");
        assert_ne!(base, sample_header(1, 3, 0), "material change must differ");
        assert_ne!(base, sample_header(1, 2, 1), "debug toggle must differ");
        let mut hdr_mode = base;
        hdr_mode.mode = BundlePassMode::Color(post::Accumulation::Rgba16Float);
        assert_ne!(base, hdr_mode, "target format must differ");
        let mut msaa = base;
        msaa.sample_count = 4;
        assert_ne!(base, msaa, "sample count must differ");

        let op_a = BundleDrawOp::Direct {
            program: None,
            cull_back: true,
            material_slot: 0,
            skin: None,
            static_buf_id: 0,
            geometry: Geometry::Cube,
            index_count: 36,
            first_instance: 0,
            instance_count: 16,
        };
        let mut op_b = op_a;
        if let BundleDrawOp::Direct {
            ref mut instance_count,
            ..
        } = op_b
        {
            *instance_count = 15;
        }
        assert!(op_a != op_b);
        assert_ne!(hash_ops(&[op_a]), hash_ops(&[op_b]));
    }
}
