//! Cached `wgpu::RenderBundle` recording for static opaque geometry and shadow-caster
//! batches across all backends (native Metal/Vulkan/DX12, WebGPU, and WebGL2).
use super::interner::ProgramId;
use super::{Geometry, post};
use std::hash::{Hash, Hasher};

/// Bounded LRU capacity: accommodates primary + up to 4 secondary views, prepass/outline
/// bundles, partitioned static + dynamic directional shadow cascades, and up to 12 local
/// shadow-atlas faces without cache thrashing in shadowed multi-view frames.
const MAX_CACHED_BUNDLES: usize = 48;

/// Identifies which light/camera bind group 0 is encoded inside a cached shadow `RenderBundle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ShadowBundleSlot {
    DirectionalCascade0,
    DirectionalCascade1,
    LocalFace(u8),
}

/// Render pass attachment compatibility signature for a cached opaque/shadow `wgpu::RenderBundle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum BundlePassMode {
    Color(post::Accumulation),
    ColorDepthEqual(post::Accumulation),
    DepthPrepass,
    SoftDepth,
    Outline { normals: bool },
    Shadow(ShadowBundleSlot),
}

impl BundlePassMode {
    #[inline]
    pub(super) fn is_shadow(self) -> bool {
        matches!(self, Self::Shadow(_))
    }

    pub(super) fn color_formats(self) -> &'static [Option<wgpu::TextureFormat>] {
        const SHADOW_DEPTH_ONLY: &[Option<wgpu::TextureFormat>] = &[];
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
            Self::Color(post::Accumulation::Rgba8Unorm)
            | Self::ColorDepthEqual(post::Accumulation::Rgba8Unorm)
            | Self::SoftDepth => COLOR_LDR,
            Self::Color(post::Accumulation::Rgba8UnormSrgb)
            | Self::ColorDepthEqual(post::Accumulation::Rgba8UnormSrgb) => COLOR_SRGB,
            Self::Color(post::Accumulation::Rgba16Float)
            | Self::ColorDepthEqual(post::Accumulation::Rgba16Float) => COLOR_HDR,
            Self::Outline { normals: false } => OUTLINE_2,
            Self::Outline { normals: true } => OUTLINE_3,
            Self::DepthPrepass | Self::Shadow(_) => SHADOW_DEPTH_ONLY,
        }
    }

    pub(super) fn depth_stencil(self) -> Option<wgpu::RenderBundleDepthStencil> {
        let format = if self.is_shadow() {
            wgpu::TextureFormat::Depth32Float
        } else {
            wgpu::TextureFormat::Depth24Plus
        };
        Some(wgpu::RenderBundleDepthStencil {
            format,
            depth_read_only: false,
            // A pass without stencil operations is stencil read-only. Browsers reject a
            // bundle that disagrees, even when the format has no stencil.
            stencil_read_only: !format.has_stencil_aspect(),
        })
    }
}

/// Complete invalidation key covering render target format, sample count, surface resize,
/// bind-group/buffer generations, material/mesh/program epochs, light projections, and debug toggles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct BundleHeader {
    pub(super) mode: BundlePassMode,
    pub(super) sample_count: u32,
    pub(super) surface_generation: u64,
    pub(super) shadow_group_generation: u64,
    pub(super) tiled_lighting_generation: u64,
    pub(super) instance_buffer_generation: u64,
    pub(super) materials_generation: u64,
    pub(super) bindless_generation: u64,
    pub(super) skin_pool_generation: u64,
    pub(super) gpu_pre_skin_buffer_generation: u64,
    pub(super) morph_pool_generation: u64,
    pub(super) geometry_generation: u64,
    pub(super) programs_epoch: u64,
    pub(super) instance_set_generation: u64,
    pub(super) gpu_cull_generation: u64,
    pub(super) light_projection_hash: u64,
    pub(super) camera_slot: u8,
    pub(super) debug_overlay_flags: u8,
}

/// Deterministic FNV-1a hash over the exact IEEE-754 bit patterns of a 4x4 matrix.
#[inline]
pub(super) fn hash_mat4(m: glam::Mat4) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for f in m.to_cols_array() {
        h = (h ^ u64::from(f.to_bits())).wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// Canonical draw operation encoded inside a cached opaque `wgpu::RenderBundle`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum BundleDrawOp {
    Direct {
        program: Option<ProgramId>,
        permutation: super::program_shader::ShaderPermutation,
        cull_back: bool,
        bindless: bool,
        material_slot: usize,
        skin: Option<usize>,
        pre_skinned_vertex_offset: Option<u32>,
        morph: Option<crate::morph_gpu::GpuMorphBinding>,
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
        permutation: super::program_shader::ShaderPermutation,
        cull_back: bool,
        bindless: bool,
        material_slot: usize,
        skin: Option<usize>,
        pre_skinned_vertex_offset: Option<u32>,
        geometry: Geometry,
        indirect_offset: u64,
        /// Number of contiguous `DrawIndexedIndirectArgs` entries coalesced into this draw
        /// (`1` for single indirect draw, `> 1` for `multi_draw_indexed_indirect` coalescing).
        draw_count: u32,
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
    let mut hasher = super::interner::FastHasher::default();
    ops.hash(&mut hasher);
    hasher.finish()
}

/// Bounded LRU cache of pre-recorded `wgpu::RenderBundle`s for opaque camera and shadow passes.
pub(super) struct OpaqueBundleCache {
    entries: Vec<CachedBundle>,
    tick: u64,
    pub(super) enabled: bool,
    pub(super) hits: u64,
    pub(super) misses: u64,
    pub(super) invalidations: u64,
    pub(super) shadow_hits: u64,
    pub(super) shadow_misses: u64,
    pub(super) shadow_invalidations: u64,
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
            shadow_hits: 0,
            shadow_misses: 0,
            shadow_invalidations: 0,
        }
    }
}

impl OpaqueBundleCache {
    /// Drop all cached bundles (for example on surface resize, shadow-target resize,
    /// asset eviction, or debug toggle).
    pub(super) fn invalidate(&mut self) {
        if !self.entries.is_empty() {
            let has_camera = self.entries.iter().any(|e| !e.header.mode.is_shadow());
            let has_shadow = self.entries.iter().any(|e| e.header.mode.is_shadow());
            self.entries.clear();
            if has_camera {
                self.invalidations = self.invalidations.saturating_add(1);
            }
            if has_shadow {
                self.shadow_invalidations = self.shadow_invalidations.saturating_add(1);
            }
        }
    }

    pub(super) fn cached_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| !e.header.mode.is_shadow())
            .count()
    }

    pub(super) fn shadow_cached_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.header.mode.is_shadow())
            .count()
    }

    /// Look up a cached `wgpu::RenderBundle` matching `(header, ops)`. Returns `Ok(slot)` on hit
    /// or `Err(ops_hash)` on miss so the subsequent `insert_with_hash` avoids hashing `ops` twice.
    pub(super) fn find_hit_or_hash(
        &mut self,
        header: &BundleHeader,
        ops: &[BundleDrawOp],
    ) -> Result<usize, u64> {
        let ops_hash = hash_ops(ops);
        if let Some(slot) = self.entries.iter().position(|entry| {
            entry.header == *header && entry.ops_hash == ops_hash && entry.ops == ops
        }) {
            self.tick = self.tick.wrapping_add(1);
            self.entries[slot].last_used = self.tick;
            if header.mode.is_shadow() {
                self.shadow_hits = self.shadow_hits.saturating_add(1);
            } else {
                self.hits = self.hits.saturating_add(1);
            }
            return Ok(slot);
        }
        Err(ops_hash)
    }

    /// Insert a newly recorded `wgpu::RenderBundle` using the precomputed `ops_hash`,
    /// reusing an evicted slot's `Vec` allocation once at capacity. Returns the slot index.
    pub(super) fn insert_with_hash(
        &mut self,
        header: BundleHeader,
        ops: &[BundleDrawOp],
        ops_hash: u64,
        bundle: wgpu::RenderBundle,
    ) -> usize {
        self.tick = self.tick.wrapping_add(1);
        if header.mode.is_shadow() {
            self.shadow_misses = self.shadow_misses.saturating_add(1);
        } else {
            self.misses = self.misses.saturating_add(1);
        }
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
            tiled_lighting_generation: 0,
            instance_buffer_generation: 0,
            materials_generation: mat_gen,
            bindless_generation: 0,
            skin_pool_generation: 0,
            gpu_pre_skin_buffer_generation: 0,
            morph_pool_generation: 0,
            geometry_generation: 0,
            programs_epoch: 0,
            instance_set_generation: 0,
            gpu_cull_generation: 0,
            light_projection_hash: 0,
            camera_slot: 0,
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
        assert!(
            BundlePassMode::Shadow(ShadowBundleSlot::DirectionalCascade0)
                .color_formats()
                .is_empty()
        );
        assert_eq!(
            BundlePassMode::Shadow(ShadowBundleSlot::DirectionalCascade0)
                .depth_stencil()
                .unwrap()
                .format,
            wgpu::TextureFormat::Depth32Float
        );
        assert_eq!(
            BundlePassMode::Shadow(ShadowBundleSlot::LocalFace(3))
                .depth_stencil()
                .unwrap()
                .format,
            wgpu::TextureFormat::Depth32Float
        );
        // Every pass that executes bundles sets `stencil_ops: None`.
        for mode in [
            BundlePassMode::Color(post::Accumulation::Rgba16Float),
            BundlePassMode::ColorDepthEqual(post::Accumulation::Rgba16Float),
            BundlePassMode::DepthPrepass,
            BundlePassMode::SoftDepth,
            BundlePassMode::Outline { normals: true },
            BundlePassMode::Shadow(ShadowBundleSlot::DirectionalCascade0),
        ] {
            let depth = mode.depth_stencil().unwrap();
            assert!(
                depth.stencil_read_only && !depth.depth_read_only,
                "{mode:?}"
            );
        }
        assert!(BundlePassMode::Shadow(ShadowBundleSlot::DirectionalCascade1).is_shadow());
        assert!(!BundlePassMode::Color(post::Accumulation::Rgba8Unorm).is_shadow());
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

        // Shadow slots and light projections must never alias each other.
        let mut shadow_c0 = base;
        shadow_c0.mode = BundlePassMode::Shadow(ShadowBundleSlot::DirectionalCascade0);
        shadow_c0.light_projection_hash = hash_mat4(glam::Mat4::IDENTITY);
        let mut shadow_c1 = shadow_c0;
        shadow_c1.mode = BundlePassMode::Shadow(ShadowBundleSlot::DirectionalCascade1);
        assert_ne!(shadow_c0, shadow_c1, "cascade 0 vs 1 must differ");
        let mut shadow_face = shadow_c0;
        shadow_face.mode = BundlePassMode::Shadow(ShadowBundleSlot::LocalFace(0));
        assert_ne!(
            shadow_c0, shadow_face,
            "directional vs local face must differ"
        );
        let mut shadow_rot = shadow_c0;
        shadow_rot.light_projection_hash = hash_mat4(glam::Mat4::from_translation(glam::Vec3::X));
        assert_ne!(
            shadow_c0, shadow_rot,
            "changed light projection hash must invalidate shadow bundle"
        );
        let mut shadow_target = shadow_c0;
        shadow_target.shadow_group_generation = 1;
        assert_ne!(
            shadow_c0, shadow_target,
            "shadow target reallocation must invalidate shadow bundle"
        );

        let mut pre_skin_buf = base;
        pre_skin_buf.gpu_pre_skin_buffer_generation = 1;
        assert_ne!(
            base, pre_skin_buf,
            "GPU pre-skin deformed buffer reallocation must invalidate bundle"
        );

        let op_a = BundleDrawOp::Direct {
            program: None,
            permutation: crate::renderer::program_shader::ShaderPermutation::PbrBasic,
            cull_back: true,
            bindless: false,
            material_slot: 0,
            skin: None,
            pre_skinned_vertex_offset: None,
            morph: None,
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

        let mut op_c = op_a;
        if let BundleDrawOp::Direct {
            ref mut pre_skinned_vertex_offset,
            ..
        } = op_c
        {
            *pre_skinned_vertex_offset = Some(64);
        }
        assert!(op_a != op_c);
        assert_ne!(hash_ops(&[op_a]), hash_ops(&[op_c]));
    }
}
