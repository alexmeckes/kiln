//! GPU compute frustum culling, distance-based Mesh LOD selection, and
//! `DrawIndexedIndirectArgs` compaction for large instanced opaque and shadow-caster
//! batches, with automatic fallback to CPU `SceneBvh` / `InstanceBvhForest` / CPU LOD
//! on adapters lacking compute or indirect-first-instance support (such as WebGL2).
use super::hi_z::{HIZ_DEPTH_EPSILON, HiZCullBinding};
use super::interner::FastMap;
use super::retained_scene::coalesce_dirty_ranges;
use super::{Batch, Geometry, Instance, MAX_BATCH_LODS, gpu_bounds};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;

/// Minimum instance count in an intersecting opaque or shadow batch (or multi-LOD batch)
/// before GPU compute frustum culling / LOD selection is engaged; smaller batches stay on
/// CPU `InstanceBvhForest` / CPU LOD with zero compute overhead.
pub(super) const GPU_CULL_MIN_BATCH_INSTANCES: u32 = 512;

/// Compute workgroup width matching `@workgroup_size(64)` in `gpu_cull.wgsl`.
pub(super) const WORKGROUP_SIZE: u32 = 64;

/// Words per `BatchDesc` entry in `metadata` (matching `BATCH_DESC_STRIDE = 28u` in `gpu_cull.wgsl`).
pub(super) const BATCH_DESC_WORDS: usize = 28;

/// Initial uniform slot capacity for a single-frustum camera view (1 dynamic + up to 32 static sets).
const CAMERA_INITIAL_UNIFORM_SLOTS: usize = 33;

/// Initial uniform slot capacity for multi-frustum shadow passes (2 cascades + 12 local faces + headroom).
const SHADOW_INITIAL_UNIFORM_SLOTS: usize = 64;

/// Hard cap on total `(frustum, source_buffer)` dispatch groups per lane to bound uniform buffer size.
const MAX_DISPATCH_GROUPS: usize = 512;

/// Dynamic uniform alignment stride (512 bytes >= WebGPU's 256-byte max alignment requirement).
const UNIFORM_SLOT_STRIDE: usize = 512;

/// Minimum storage buffer binding size required for GPU culling (65,536 instances * 96 bytes).
const MIN_CULL_STORAGE_BINDING_BYTES: u64 = 65_536 * 96;

/// Indirect buffer byte offsets for all active LOD levels (`1..=4`) of one GPU-culled batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct IndirectBatchSlots {
    pub(super) lod_count: u8,
    pub(super) offsets: [u64; MAX_BATCH_LODS],
}

/// One active shadow frustum (directional cascade or local shadow face) submitted to
/// `GpuCuller::prepare_shadow_passes`.
#[derive(Clone, Copy)]
pub(super) struct ShadowCullFrustum {
    pub(super) frustum: gpu_bounds::FrustumPlanes,
    pub(super) visible_start: usize,
    pub(super) visible_end: usize,
}

/// Adapter/device capability report for GPU compute frustum culling and MDI coalescing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GpuCullCapabilities {
    pub(super) compute_shaders: bool,
    pub(super) indirect_execution: bool,
    pub(super) indirect_first_instance: bool,
    pub(super) multi_draw_indirect: bool,
    pub(super) multi_draw_indirect_count: bool,
    pub(super) storage_buffers_ok: bool,
    pub(super) workgroup_limits_ok: bool,
    pub(super) supported: bool,
}

impl GpuCullCapabilities {
    pub(super) fn detect(
        backend: wgpu::Backend,
        downlevel: &wgpu::DownlevelCapabilities,
        adapter_features: wgpu::Features,
        device_limits: &wgpu::Limits,
    ) -> Self {
        let compute_shaders = backend != wgpu::Backend::Gl
            && downlevel
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS);
        let indirect_execution = backend != wgpu::Backend::Gl
            && downlevel
                .flags
                .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let indirect_first_instance =
            adapter_features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        // Native Metal/Vulkan/DX12 support `multi_draw_indexed_indirect` whenever
        // `INDIRECT_EXECUTION` + `INDIRECT_FIRST_INSTANCE` are available; WebGPU emulates
        // MDI in JS and WebGL2 lacks indirect execution, so both fall back cleanly.
        let multi_draw_indirect = matches!(
            backend,
            wgpu::Backend::Metal | wgpu::Backend::Vulkan | wgpu::Backend::Dx12
        ) && indirect_execution
            && indirect_first_instance;
        let multi_draw_indirect_count = multi_draw_indirect
            && adapter_features.contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT);
        let storage_buffers_ok = device_limits.max_storage_buffers_per_shader_stage >= 6
            && device_limits.max_storage_buffer_binding_size >= MIN_CULL_STORAGE_BINDING_BYTES
            && device_limits.min_uniform_buffer_offset_alignment <= UNIFORM_SLOT_STRIDE as u32;
        let workgroup_limits_ok = device_limits.max_compute_invocations_per_workgroup
            >= WORKGROUP_SIZE
            && device_limits.max_compute_workgroup_size_x >= WORKGROUP_SIZE
            && device_limits.max_compute_workgroups_per_dimension >= 2048;
        let supported = compute_shaders
            && indirect_execution
            && indirect_first_instance
            && storage_buffers_ok
            && workgroup_limits_ok;
        Self {
            compute_shaders,
            indirect_execution,
            indirect_first_instance,
            multi_draw_indirect,
            multi_draw_indirect_count,
            storage_buffers_ok,
            workgroup_limits_ok,
            supported,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(super) struct GpuFrustumPlane {
    pub(super) plane: [f32; 4],
    pub(super) abs_plane: [f32; 4],
    pub(super) abs_sum: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(super) struct CullUniforms {
    pub(super) planes: [GpuFrustumPlane; 6],
    /// `(batch_count, total_wgs, frustum_finite, wg_desc_base_u32)`
    pub(super) counts: [u32; 4],
    /// `(wg_totals_base_u32, wg_offsets_base_u32, batch_desc_base_u32, hiz_enabled)`
    pub(super) scratch_layout: [u32; 4],
    /// `(eye.x, eye.y, eye.z, 0.0)` for deterministic distance-based Mesh LOD selection.
    pub(super) camera_pos: [f32; 4],
    /// Previous primary view-projection matrix for conservative Hi-Z occlusion culling.
    pub(super) prev_view_proj: [[f32; 4]; 4],
    /// `(hiz_width, hiz_height, max_mip, depth_epsilon)`.
    pub(super) hiz_params: [f32; 4],
}

/// 512-byte aligned dynamic uniform slot for one source-buffer dispatch group.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct CullUniformSlot {
    pub(super) uniforms: CullUniforms,
    pub(super) _pad: [u32; 24],
}

const _: () = assert!(std::mem::size_of::<CullUniforms>() == 416);
const _: () = assert!(std::mem::size_of::<CullUniformSlot>() == UNIFORM_SLOT_STRIDE);

/// Packed 32-byte world AABB for GPU frustum tests.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(super) struct GpuAabb {
    pub(super) min: [f32; 4],
    pub(super) max: [f32; 4],
}

impl GpuAabb {
    #[inline]
    pub(super) fn from_bounds(min: Vec3, max: Vec3) -> Self {
        Self {
            min: [min.x, min.y, min.z, 0.0],
            max: [max.x, max.y, max.z, 0.0],
        }
    }
}

const _: () = assert!(std::mem::size_of::<GpuAabb>() == 32);

/// WebGPU `DrawIndexedIndirectArgs` layout (20 bytes, 4-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub(super) struct DrawIndexedIndirectArgs {
    pub(super) index_count: u32,
    pub(super) instance_count: u32,
    pub(super) first_index: u32,
    pub(super) base_vertex: i32,
    pub(super) first_instance: u32,
}

const _: () = assert!(std::mem::size_of::<DrawIndexedIndirectArgs>() == 20);
const _: () = assert!(std::mem::size_of::<Instance>() == 96);

/// 28-word (`112`-byte) batch descriptor packed into the metadata storage buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatchDesc {
    pub(super) src_start: u32,
    pub(super) count: u32,
    pub(super) dst_start: u32,
    pub(super) wg_start: u32,
    pub(super) wg_count: u32,
    pub(super) scratch_start: u32,
    pub(super) lod_count: u32,
    pub(super) flags: u32,
    pub(super) indirect_slots: [u32; MAX_BATCH_LODS],
    pub(super) index_counts: [u32; MAX_BATCH_LODS],
    pub(super) lod_thresholds_bits: [u32; MAX_BATCH_LODS],
    pub(super) first_indices: [u32; MAX_BATCH_LODS],
    pub(super) base_vertices: [u32; MAX_BATCH_LODS],
}

impl BatchDesc {
    #[inline]
    pub(super) fn to_words(self) -> [u32; BATCH_DESC_WORDS] {
        [
            self.src_start,
            self.count,
            self.dst_start,
            self.wg_start,
            self.wg_count,
            self.scratch_start,
            self.lod_count,
            self.flags,
            self.indirect_slots[0],
            self.indirect_slots[1],
            self.indirect_slots[2],
            self.indirect_slots[3],
            self.index_counts[0],
            self.index_counts[1],
            self.index_counts[2],
            self.index_counts[3],
            self.lod_thresholds_bits[0],
            self.lod_thresholds_bits[1],
            self.lod_thresholds_bits[2],
            self.lod_thresholds_bits[3],
            self.first_indices[0],
            self.first_indices[1],
            self.first_indices[2],
            self.first_indices[3],
            self.base_vertices[0],
            self.base_vertices[1],
            self.base_vertices[2],
            self.base_vertices[3],
        ]
    }
}

/// Returns `true` when two multi-LOD batches share identical pipeline, bind-group, and
/// per-LOD geometry state so their LOD draws can be grouped for `multi_draw_indexed_indirect`.
/// In shadow passes (`is_shadow == true`), depth-only opaque shadow batches omit `@group(2)`
/// materials and can therefore coalesce across different `material_slot`s.
#[inline]
pub(super) fn lod_batches_mdi_compatible(a: &Batch, b: &Batch, is_shadow: bool) -> bool {
    let (Some(la), Some(lb)) = (a.lod_chain, b.lod_chain) else {
        return false;
    };
    if la.count != lb.count
        || a.skin != b.skin
        || la.geometries[..la.count as usize] != lb.geometries[..lb.count as usize]
    {
        return false;
    }
    if is_shadow {
        let da = super::view_pass::is_depth_only_shadow_batch(a);
        let db = super::view_pass::is_depth_only_shadow_batch(b);
        if da != db {
            return false;
        }
        if da {
            return true;
        }
    } else if a.cull_back != b.cull_back {
        return false;
    }
    a.material.program == b.material.program && a.material_slot == b.material_slot
}

#[derive(Clone, Copy)]
struct PendingBatch {
    frustum_idx: usize,
    draw_order: usize,
    batch_index: usize,
    src_start: u32,
    count: u32,
    static_buf_id: u64,
    lod_count: u8,
    skip_frustum: bool,
    indirect_slots: [u32; MAX_BATCH_LODS],
    index_counts: [u32; MAX_BATCH_LODS],
    lod_thresholds_bits: [u32; MAX_BATCH_LODS],
    first_indices: [u32; MAX_BATCH_LODS],
    base_vertices: [u32; MAX_BATCH_LODS],
}

struct DispatchGroup {
    static_buf_id: u64,
    uniform_slot: u32,
    batch_count: u32,
    total_wgs: u32,
}

#[derive(PartialEq, Eq)]
struct LastDispatchSignature {
    frustum_bits: Vec<u32>,
    dynamic_instance_gen: u64,
    dynamic_instance_data_revision: u64,
    dynamic_aabb_data_revision: u64,
    output_generation: u64,
    hiz_frame_generation: u64,
    metadata: Vec<u32>,
    source_buf_ids: Vec<u64>,
}

fn pack_frustum_planes(
    frustum: &gpu_bounds::FrustumPlanes,
) -> ([GpuFrustumPlane; 6], u32, [u32; 73]) {
    let raw = frustum.gpu_planes();
    let finite = u32::from(raw.0);
    let mut planes = [GpuFrustumPlane::default(); 6];
    let mut bits = [0u32; 73];
    bits[72] = finite;
    for (i, (plane, abs_plane, abs_sum)) in raw.1.iter().enumerate() {
        planes[i] = GpuFrustumPlane {
            plane: *plane,
            abs_plane: [abs_plane[0], abs_plane[1], abs_plane[2], 0.0],
            abs_sum: *abs_sum,
        };
        let base = i * 12;
        for c in 0..4 {
            bits[base + c] = plane[c].to_bits();
            bits[base + 4 + c] = planes[i].abs_plane[c].to_bits();
            bits[base + 8 + c] = abs_sum[c].to_bits();
        }
    }
    (planes, finite, bits)
}

/// Assign contiguous `indirect_args` slot indices in draw order across `pending[start..end]`
/// so consecutive compatible GPU-culled batches (including multi-LOD chunk runs) share a
/// tightly packed indirect-args slice for `multi_draw_indexed_indirect`.
fn assign_contiguous_indirect_slots(
    pending: &mut [PendingBatch],
    batches: &[Batch],
    ignore_cull_back: bool,
    indirect_slot: &mut u32,
) {
    let mut k = 0usize;
    while k < pending.len() {
        if pending[k].lod_count <= 1 {
            pending[k].indirect_slots[0] = *indirect_slot;
            *indirect_slot = indirect_slot.saturating_add(1);
            k += 1;
            continue;
        }
        let lod_count = pending[k].lod_count as usize;
        let first_batch = &batches[pending[k].batch_index];
        let mut run_end = k + 1;
        while run_end < pending.len()
            && pending[run_end].frustum_idx == pending[k].frustum_idx
            && pending[run_end].draw_order == pending[run_end - 1].draw_order + 1
            && lod_batches_mdi_compatible(
                first_batch,
                &batches[pending[run_end].batch_index],
                ignore_cull_back,
            )
        {
            run_end += 1;
        }
        // Assign LOD-major contiguous slots: LOD 0 across all chunks, then LOD 1, etc.
        for lod in 0..lod_count {
            for item in &mut pending[k..run_end] {
                item.indirect_slots[lod] = *indirect_slot;
                *indirect_slot = indirect_slot.saturating_add(1);
            }
        }
        k = run_end;
    }
}

/// Independent GPU output/metadata/uniform lane so shadow culling and camera culling
/// never alias `queue.write_buffer` uploads or compacted output buffers within one command encoder.
struct CullLane {
    label: &'static str,
    uniform_buffer: wgpu::Buffer,
    uniform_capacity: usize,
    uniform_generation: u64,

    metadata_buffer: wgpu::Buffer,
    metadata_capacity: usize,
    metadata_generation: u64,

    compacted_instances: wgpu::Buffer,
    compacted_capacity: usize,

    indirect_args: wgpu::Buffer,
    indirect_capacity: usize,

    scratch_buffer: wgpu::Buffer,
    scratch_capacity: usize,
    scratch_generation: u64,

    /// Bumped whenever `compacted_instances` or `indirect_args` is reallocated so cached
    /// `wgpu::RenderBundle`s rebuild against the new GPU buffers.
    output_generation: u64,

    dynamic_bind_group: Option<([u64; 7], wgpu::BindGroup)>,
    static_bind_groups: FastMap<u64, ([u64; 5], wgpu::BindGroup)>,

    metadata_scratch: Vec<u32>,
    uniform_scratch: Vec<CullUniformSlot>,
    pending_batches: Vec<PendingBatch>,
    dispatch_groups: Vec<DispatchGroup>,
    source_ids_scratch: Vec<u64>,
    frustum_bits_scratch: Vec<u32>,

    last_dispatch: Option<LastDispatchSignature>,

    dispatches: u64,
    skipped_dispatches: u64,
    indirect_draws_prepared: u64,
    last_view_batches: u32,
    last_view_input_instances: u32,
    last_view_lod_batches: u32,
    last_view_lod_instances: u32,
    mdi_draw_calls: u64,
    mdi_coalesced_draws: u64,
    last_view_mdi_calls: u32,
    last_view_mdi_coalesced_draws: u32,
}

impl CullLane {
    fn new(device: &wgpu::Device, label: &'static str, initial_uniform_slots: usize) -> Self {
        let uniform_buffer = Self::create_uniform_buffer(device, label, initial_uniform_slots);
        let metadata_capacity = 512;
        let metadata_buffer = GpuCuller::create_u32_buffer(
            device,
            "GPU cull metadata",
            metadata_capacity,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let compacted_capacity = 256;
        let compacted_instances = GpuCuller::create_compacted_buffer(device, compacted_capacity);
        let indirect_capacity = 32;
        let indirect_args = GpuCuller::create_indirect_buffer(device, indirect_capacity);
        let scratch_capacity = 1024;
        let scratch_buffer = GpuCuller::create_u32_buffer(
            device,
            "GPU cull scan scratch",
            scratch_capacity,
            wgpu::BufferUsages::STORAGE,
        );
        Self {
            label,
            uniform_buffer,
            uniform_capacity: initial_uniform_slots,
            uniform_generation: 1,
            metadata_buffer,
            metadata_capacity,
            metadata_generation: 1,
            compacted_instances,
            compacted_capacity,
            indirect_args,
            indirect_capacity,
            scratch_buffer,
            scratch_capacity,
            scratch_generation: 1,
            output_generation: 1,
            dynamic_bind_group: None,
            static_bind_groups: FastMap::default(),
            metadata_scratch: Vec::new(),
            uniform_scratch: Vec::new(),
            pending_batches: Vec::new(),
            dispatch_groups: Vec::new(),
            source_ids_scratch: Vec::new(),
            frustum_bits_scratch: Vec::new(),
            last_dispatch: None,
            dispatches: 0,
            skipped_dispatches: 0,
            indirect_draws_prepared: 0,
            last_view_batches: 0,
            last_view_input_instances: 0,
            last_view_lod_batches: 0,
            last_view_lod_instances: 0,
            mdi_draw_calls: 0,
            mdi_coalesced_draws: 0,
            last_view_mdi_calls: 0,
            last_view_mdi_coalesced_draws: 0,
        }
    }

    fn create_uniform_buffer(
        device: &wgpu::Device,
        label: &str,
        slot_capacity: usize,
    ) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (slot_capacity.max(1) * UNIFORM_SLOT_STRIDE) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn invalidate(&mut self) {
        self.last_dispatch = None;
        self.static_bind_groups.clear();
    }

    fn create_bind_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        label: &str,
        src_instances: &wgpu::Buffer,
        src_aabbs: &wgpu::Buffer,
        hiz_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform_buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<CullUniforms>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: src_instances.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: src_aabbs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.metadata_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.compacted_instances.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.indirect_args.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.scratch_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(hiz_view),
                },
            ],
        })
    }

    fn finish_dispatch(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        pipelines: DispatchPipelines<'_>,
        batches: &[Batch],
        dynamic: DispatchDynamicBuffers<'_>,
        counts: DispatchCounts<'_>,
    ) {
        let (device, queue) = gpu;
        let DispatchPipelines {
            bind_group_layout,
            cull: cull_pipeline,
            scan: scan_pipeline,
            scatter: scatter_pipeline,
        } = pipelines;
        let DispatchDynamicBuffers {
            instance_buffer: dynamic_instance_buffer,
            aabb_buffer: dynamic_aabb_buffer,
            aabb_generation: dynamic_aabb_generation,
            instance_gen: dynamic_instance_gen,
            instance_data_revision: dynamic_instance_data_revision,
            aabb_data_revision: dynamic_aabb_data_revision,
            hiz_view,
            hiz_view_generation,
            hiz_frame_generation,
        } = dynamic;
        let DispatchCounts {
            total_compacted_needed,
            indirect_slot,
            max_group_scratch_needed,
            total_input_instances,
            lod_batches,
            lod_instances,
            pass_label,
        } = counts;
        // Grow GPU buffers lazily with power-of-two sizing.
        let mut output_reallocated = false;
        if total_compacted_needed > self.compacted_capacity {
            self.compacted_capacity = total_compacted_needed.next_power_of_two();
            self.compacted_instances =
                GpuCuller::create_compacted_buffer(device, self.compacted_capacity);
            output_reallocated = true;
        }
        if (indirect_slot as usize) > self.indirect_capacity {
            self.indirect_capacity = (indirect_slot as usize).next_power_of_two();
            self.indirect_args = GpuCuller::create_indirect_buffer(device, self.indirect_capacity);
            output_reallocated = true;
        }
        if output_reallocated {
            self.output_generation = self.output_generation.wrapping_add(1);
            self.last_dispatch = None;
        }
        if self.uniform_scratch.len() > self.uniform_capacity {
            self.uniform_capacity = self.uniform_scratch.len().next_power_of_two();
            self.uniform_buffer =
                Self::create_uniform_buffer(device, self.label, self.uniform_capacity);
            self.uniform_generation = self.uniform_generation.wrapping_add(1);
        }
        if self.metadata_scratch.len() > self.metadata_capacity {
            self.metadata_capacity = self.metadata_scratch.len().next_power_of_two();
            self.metadata_buffer = GpuCuller::create_u32_buffer(
                device,
                "GPU cull metadata",
                self.metadata_capacity,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            );
            self.metadata_generation = self.metadata_generation.wrapping_add(1);
        }
        if max_group_scratch_needed > self.scratch_capacity {
            self.scratch_capacity = max_group_scratch_needed.next_power_of_two();
            self.scratch_buffer = GpuCuller::create_u32_buffer(
                device,
                "GPU cull scan scratch",
                self.scratch_capacity,
                wgpu::BufferUsages::STORAGE,
            );
            self.scratch_generation = self.scratch_generation.wrapping_add(1);
        }

        self.last_view_batches = indirect_slot;
        self.last_view_input_instances = total_input_instances;
        self.last_view_lod_batches = lod_batches;
        self.last_view_lod_instances = lod_instances;
        self.indirect_draws_prepared = self
            .indirect_draws_prepared
            .saturating_add(u64::from(indirect_slot));

        // If frustum(s), LOD camera position (when active), source buffers, dynamic instances/AABBs,
        // and batch layout are byte-identical to the last dispatched pass on this lane,
        // `compacted_instances` and `indirect_args` are already valid.
        let can_skip = self.last_dispatch.as_ref().is_some_and(|prev| {
            prev.frustum_bits == self.frustum_bits_scratch
                && prev.dynamic_instance_gen == dynamic_instance_gen
                && prev.dynamic_instance_data_revision == dynamic_instance_data_revision
                && prev.dynamic_aabb_data_revision == dynamic_aabb_data_revision
                && prev.output_generation == self.output_generation
                && prev.hiz_frame_generation == hiz_frame_generation
                && prev.metadata == self.metadata_scratch
                && prev.source_buf_ids == self.source_ids_scratch
        });
        if can_skip {
            self.skipped_dispatches = self.skipped_dispatches.saturating_add(1);
            return;
        }

        queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::cast_slice(&self.uniform_scratch),
        );
        queue.write_buffer(
            &self.metadata_buffer,
            0,
            bytemuck::cast_slice(&self.metadata_scratch),
        );

        let shared_gens = [
            self.uniform_generation,
            self.metadata_generation,
            self.output_generation,
            self.scratch_generation,
            hiz_view_generation,
        ];
        for group in &self.dispatch_groups {
            if group.static_buf_id == 0 {
                let key = [
                    dynamic_instance_gen,
                    dynamic_aabb_generation,
                    shared_gens[0],
                    shared_gens[1],
                    shared_gens[2],
                    shared_gens[3],
                    shared_gens[4],
                ];
                if self
                    .dynamic_bind_group
                    .as_ref()
                    .is_none_or(|(cached, _)| *cached != key)
                {
                    let bg = self.create_bind_group(
                        device,
                        bind_group_layout,
                        "GPU cull dynamic bind group",
                        dynamic_instance_buffer,
                        dynamic_aabb_buffer,
                        hiz_view,
                    );
                    self.dynamic_bind_group = Some((key, bg));
                }
            } else {
                let needs_create = self
                    .static_bind_groups
                    .get(&group.static_buf_id)
                    .is_none_or(|(cached, _)| *cached != shared_gens);
                if needs_create {
                    let sample_batch = self
                        .pending_batches
                        .iter()
                        .find(|b| b.static_buf_id == group.static_buf_id)
                        .expect("static group has pending batch");
                    let batch = &batches[sample_batch.batch_index];
                    let src_buf = batch
                        .static_instances
                        .as_ref()
                        .expect("static group has instance buffer");
                    let bounds_buf = batch
                        .static_bounds
                        .as_ref()
                        .expect("static group has bounds buffer");
                    let bg = self.create_bind_group(
                        device,
                        bind_group_layout,
                        "GPU cull static instance-set bind group",
                        src_buf,
                        bounds_buf,
                        hiz_view,
                    );
                    if self.static_bind_groups.len() >= 64 {
                        self.static_bind_groups.clear();
                    }
                    self.static_bind_groups
                        .insert(group.static_buf_id, (shared_gens, bg));
                }
            }
        }

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(pass_label),
                timestamp_writes: None,
            });
            for group in &self.dispatch_groups {
                let bg = if group.static_buf_id == 0 {
                    &self.dynamic_bind_group.as_ref().unwrap().1
                } else {
                    &self.static_bind_groups[&group.static_buf_id].1
                };
                let dynamic_offset = group.uniform_slot * UNIFORM_SLOT_STRIDE as u32;
                pass.set_bind_group(0, bg, &[dynamic_offset]);
                pass.set_pipeline(cull_pipeline);
                pass.dispatch_workgroups(group.total_wgs, 1, 1);
                pass.set_pipeline(scan_pipeline);
                pass.dispatch_workgroups(group.batch_count, 1, 1);
                pass.set_pipeline(scatter_pipeline);
                pass.dispatch_workgroups(group.total_wgs, 1, 1);
            }
        }

        self.dispatches = self.dispatches.saturating_add(1);
        if let Some(prev) = &mut self.last_dispatch {
            prev.frustum_bits.clear();
            prev.frustum_bits
                .extend_from_slice(&self.frustum_bits_scratch);
            prev.dynamic_instance_gen = dynamic_instance_gen;
            prev.dynamic_instance_data_revision = dynamic_instance_data_revision;
            prev.dynamic_aabb_data_revision = dynamic_aabb_data_revision;
            prev.output_generation = self.output_generation;
            prev.hiz_frame_generation = hiz_frame_generation;
            prev.metadata.clear();
            prev.metadata.extend_from_slice(&self.metadata_scratch);
            prev.source_buf_ids.clear();
            prev.source_buf_ids
                .extend_from_slice(&self.source_ids_scratch);
        } else {
            self.last_dispatch = Some(LastDispatchSignature {
                frustum_bits: self.frustum_bits_scratch.clone(),
                dynamic_instance_gen,
                dynamic_instance_data_revision,
                dynamic_aabb_data_revision,
                output_generation: self.output_generation,
                hiz_frame_generation,
                metadata: self.metadata_scratch.clone(),
                source_buf_ids: self.source_ids_scratch.clone(),
            });
        }
    }
}

/// Persistent GPU compute frustum-culling and distance-based Mesh LOD subsystem owned by
/// `SceneRenderer` on adapters supporting compute shaders + `INDIRECT_FIRST_INSTANCE`.
/// Shares compiled compute pipelines and dynamic AABB staging across an independent camera
/// lane and multi-frustum shadow lane.
pub(super) struct GpuCuller {
    cull_pipeline: wgpu::ComputePipeline,
    scan_pipeline: wgpu::ComputePipeline,
    scatter_pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    hiz_placeholder_view: wgpu::TextureView,

    dynamic_aabb_buffer: wgpu::Buffer,
    dynamic_aabb_capacity: usize,
    dynamic_aabb_generation: u64,
    dynamic_aabb_data_revision: u64,
    aabb_mirror: Vec<GpuAabb>,
    dirty_aabb_indices_scratch: Vec<u32>,
    dirty_aabb_upload_bytes: u64,
    dirty_aabb_upload_ranges: u64,
    full_aabb_uploads: u64,

    camera: CullLane,
    /// Per-batch indirect byte offsets for the current camera view (`None` = direct draw).
    batch_indirect_slots: Vec<Option<IndirectBatchSlots>>,

    shadow: CullLane,
    /// Flat per-`(frustum_idx, batch_index)` indirect byte offsets for active shadow passes.
    shadow_indirect_slots: Vec<Option<IndirectBatchSlots>>,
    shadow_batch_stride: usize,

    pub(super) enabled: bool,
    pub(super) mdi_enabled: bool,
}

impl GpuCuller {
    pub(super) fn new(device: &wgpu::Device, pipeline_cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU frustum culling, distance LOD, and indirect compaction"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu_cull.wgsl").into()),
        });
        let storage_entry = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU frustum cull bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<CullUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(4, false),
                storage_entry(5, false),
                storage_entry(6, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let hiz_placeholder_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("GPU cull Hi-Z 1x1 placeholder"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU frustum cull pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let make_pipeline = |label, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            })
        };
        let cull_pipeline = make_pipeline("GPU cull and local scan", "cull_and_local_scan");
        let scan_pipeline = make_pipeline("GPU scan batch workgroups", "scan_batch_workgroups");
        let scatter_pipeline = make_pipeline("GPU scatter visible instances", "scatter_instances");

        let dynamic_aabb_capacity = 256;
        let dynamic_aabb_buffer = Self::create_aabb_buffer(device, dynamic_aabb_capacity);
        let camera = CullLane::new(
            device,
            "GPU cull camera frustum uniforms",
            CAMERA_INITIAL_UNIFORM_SLOTS,
        );
        let shadow = CullLane::new(
            device,
            "GPU cull shadow frustum uniforms",
            SHADOW_INITIAL_UNIFORM_SLOTS,
        );

        Self {
            cull_pipeline,
            scan_pipeline,
            scatter_pipeline,
            bind_group_layout,
            hiz_placeholder_view,
            dynamic_aabb_buffer,
            dynamic_aabb_capacity,
            dynamic_aabb_generation: 1,
            dynamic_aabb_data_revision: 0,
            aabb_mirror: Vec::new(),
            dirty_aabb_indices_scratch: Vec::new(),
            dirty_aabb_upload_bytes: 0,
            dirty_aabb_upload_ranges: 0,
            full_aabb_uploads: 0,
            camera,
            batch_indirect_slots: Vec::new(),
            shadow,
            shadow_indirect_slots: Vec::new(),
            shadow_batch_stride: 0,
            enabled: true,
            mdi_enabled: true,
        }
    }

    fn create_aabb_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cull dynamic instance AABBs"),
            size: (capacity.max(1) * std::mem::size_of::<GpuAabb>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn create_compacted_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cull compacted instances"),
            size: (capacity.max(1) * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    }

    fn create_indirect_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cull DrawIndexedIndirectArgs"),
            size: (capacity.max(1) * std::mem::size_of::<DrawIndexedIndirectArgs>()) as u64,
            usage: wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn create_u32_buffer(
        device: &wgpu::Device,
        label: &str,
        capacity: usize,
        usage: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (capacity.max(1) * std::mem::size_of::<u32>()) as u64,
            usage,
            mapped_at_creation: false,
        })
    }

    #[inline]
    pub(super) fn output_generation(&self) -> u64 {
        self.camera.output_generation
    }

    #[inline]
    pub(super) fn shadow_output_generation(&self) -> u64 {
        self.shadow.output_generation
    }

    #[inline]
    pub(super) fn compacted_instances(&self) -> &wgpu::Buffer {
        &self.camera.compacted_instances
    }

    #[inline]
    pub(super) fn indirect_args(&self) -> &wgpu::Buffer {
        &self.camera.indirect_args
    }

    #[inline]
    pub(super) fn shadow_compacted_instances(&self) -> &wgpu::Buffer {
        &self.shadow.compacted_instances
    }

    #[inline]
    pub(super) fn shadow_indirect_args(&self) -> &wgpu::Buffer {
        &self.shadow.indirect_args
    }

    #[inline]
    pub(super) fn dispatches(&self) -> u64 {
        self.camera.dispatches
    }

    #[inline]
    pub(super) fn skipped_dispatches(&self) -> u64 {
        self.camera.skipped_dispatches
    }

    #[inline]
    pub(super) fn indirect_draws_prepared(&self) -> u64 {
        self.camera.indirect_draws_prepared
    }

    #[inline]
    pub(super) fn last_view_gpu_culled_batches(&self) -> u32 {
        self.camera.last_view_batches
    }

    #[inline]
    pub(super) fn last_view_gpu_culled_input_instances(&self) -> u32 {
        self.camera.last_view_input_instances
    }

    #[inline]
    pub(super) fn last_view_lod_batches(&self) -> u32 {
        self.camera.last_view_lod_batches
    }

    #[inline]
    pub(super) fn last_view_lod_instances(&self) -> u32 {
        self.camera.last_view_lod_instances
    }

    #[inline]
    pub(super) fn mdi_draw_calls(&self) -> u64 {
        self.camera.mdi_draw_calls
    }

    #[inline]
    pub(super) fn mdi_coalesced_draws(&self) -> u64 {
        self.camera.mdi_coalesced_draws
    }

    #[inline]
    pub(super) fn last_view_mdi_calls(&self) -> u32 {
        self.camera.last_view_mdi_calls
    }

    #[inline]
    pub(super) fn last_view_mdi_coalesced_draws(&self) -> u32 {
        self.camera.last_view_mdi_coalesced_draws
    }

    #[inline]
    pub(super) fn shadow_dispatches(&self) -> u64 {
        self.shadow.dispatches
    }

    #[inline]
    pub(super) fn shadow_skipped_dispatches(&self) -> u64 {
        self.shadow.skipped_dispatches
    }

    #[inline]
    pub(super) fn shadow_indirect_draws_prepared(&self) -> u64 {
        self.shadow.indirect_draws_prepared
    }

    #[inline]
    pub(super) fn last_view_shadow_gpu_culled_batches(&self) -> u32 {
        self.shadow.last_view_batches
    }

    #[inline]
    pub(super) fn last_view_shadow_gpu_culled_input_instances(&self) -> u32 {
        self.shadow.last_view_input_instances
    }

    #[inline]
    pub(super) fn shadow_mdi_draw_calls(&self) -> u64 {
        self.shadow.mdi_draw_calls
    }

    #[inline]
    pub(super) fn shadow_mdi_coalesced_draws(&self) -> u64 {
        self.shadow.mdi_coalesced_draws
    }

    #[inline]
    pub(super) fn note_camera_mdi(&mut self, mdi_calls: u32, coalesced_draws: u32) {
        self.camera.last_view_mdi_calls = mdi_calls;
        self.camera.last_view_mdi_coalesced_draws = coalesced_draws;
        self.camera.mdi_draw_calls = self
            .camera
            .mdi_draw_calls
            .saturating_add(u64::from(mdi_calls));
        self.camera.mdi_coalesced_draws = self
            .camera
            .mdi_coalesced_draws
            .saturating_add(u64::from(coalesced_draws));
    }

    #[inline]
    pub(super) fn reset_shadow_mdi_view(&mut self) {
        self.shadow.last_view_mdi_calls = 0;
        self.shadow.last_view_mdi_coalesced_draws = 0;
    }

    #[inline]
    pub(super) fn note_shadow_mdi(&mut self, mdi_calls: u32, coalesced_draws: u32) {
        self.shadow.last_view_mdi_calls = self.shadow.last_view_mdi_calls.saturating_add(mdi_calls);
        self.shadow.last_view_mdi_coalesced_draws = self
            .shadow
            .last_view_mdi_coalesced_draws
            .saturating_add(coalesced_draws);
        self.shadow.mdi_draw_calls = self
            .shadow
            .mdi_draw_calls
            .saturating_add(u64::from(mdi_calls));
        self.shadow.mdi_coalesced_draws = self
            .shadow
            .mdi_coalesced_draws
            .saturating_add(u64::from(coalesced_draws));
    }

    #[inline]
    pub(super) fn indirect_slots(&self, batch_index: usize) -> Option<IndirectBatchSlots> {
        self.batch_indirect_slots
            .get(batch_index)
            .copied()
            .flatten()
    }

    #[inline]
    pub(super) fn shadow_indirect_slots(
        &self,
        frustum_idx: usize,
        batch_index: usize,
    ) -> Option<IndirectBatchSlots> {
        if self.shadow_batch_stride == 0 || batch_index >= self.shadow_batch_stride {
            return None;
        }
        self.shadow_indirect_slots
            .get(frustum_idx.saturating_mul(self.shadow_batch_stride) + batch_index)
            .copied()
            .flatten()
    }

    #[inline]
    pub(super) fn dirty_aabb_upload_bytes(&self) -> u64 {
        self.dirty_aabb_upload_bytes
    }

    #[inline]
    pub(super) fn dirty_aabb_upload_ranges(&self) -> u64 {
        self.dirty_aabb_upload_ranges
    }

    #[inline]
    pub(super) fn full_aabb_uploads(&self) -> u64 {
        self.full_aabb_uploads
    }

    pub(super) fn invalidate_cached_dispatch(&mut self) {
        self.camera.invalidate();
        self.shadow.invalidate();
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_dynamic_aabbs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instance_world_bounds: &[(Vec3, Vec3)],
        dirty_aabb_slots: Option<&[u32]>,
        max_dynamic_end: usize,
        batches: &[Batch],
        pending_batches: &[PendingBatch],
    ) {
        let upload_len = instance_world_bounds.len().max(max_dynamic_end);
        if upload_len == 0 {
            return;
        }
        let mut resized = false;
        if upload_len > self.dynamic_aabb_capacity {
            self.dynamic_aabb_capacity = upload_len.next_power_of_two();
            self.dynamic_aabb_buffer = Self::create_aabb_buffer(device, self.dynamic_aabb_capacity);
            self.dynamic_aabb_generation = self.dynamic_aabb_generation.wrapping_add(1);
            resized = true;
        }

        let stride = std::mem::size_of::<GpuAabb>() as u64;
        if resized || self.aabb_mirror.len() != upload_len {
            self.aabb_mirror.clear();
            self.aabb_mirror.reserve(upload_len);
            self.aabb_mirror.extend(
                instance_world_bounds
                    .iter()
                    .map(|&(min, max)| GpuAabb::from_bounds(min, max)),
            );
            if self.aabb_mirror.len() < upload_len {
                self.aabb_mirror.resize(upload_len, GpuAabb::default());
            }
            for item in pending_batches {
                if item.static_buf_id == 0
                    && item.count == 1
                    && let Some((bmin, bmax)) = batches[item.batch_index].world_bounds
                {
                    let idx = item.src_start as usize;
                    if idx < self.aabb_mirror.len() {
                        self.aabb_mirror[idx] = GpuAabb::from_bounds(bmin, bmax);
                    }
                }
            }
            queue.write_buffer(
                &self.dynamic_aabb_buffer,
                0,
                bytemuck::cast_slice(&self.aabb_mirror),
            );
            self.full_aabb_uploads = self.full_aabb_uploads.saturating_add(1);
            self.dynamic_aabb_data_revision = self.dynamic_aabb_data_revision.wrapping_add(1);
            return;
        }

        // Incremental dirty-range upload: never re-hash or re-upload unchanged static AABBs!
        self.dirty_aabb_indices_scratch.clear();
        if let Some(dirty_slots) = dirty_aabb_slots {
            // O(K) exact retained fast path: update ONLY the dirty indices reported by RetainedScene.
            for &raw_idx in dirty_slots {
                let idx = raw_idx as usize;
                if idx < self.aabb_mirror.len() {
                    let next = instance_world_bounds
                        .get(idx)
                        .map_or_else(GpuAabb::default, |&(min, max)| {
                            GpuAabb::from_bounds(min, max)
                        });
                    if bytemuck::bytes_of(&self.aabb_mirror[idx]) != bytemuck::bytes_of(&next) {
                        self.aabb_mirror[idx] = next;
                        self.dirty_aabb_indices_scratch.push(raw_idx);
                    }
                }
            }
        } else {
            // Diff-based fallback: scan for changed slots and upload ONLY coalesced dirty ranges.
            let bounds_len = instance_world_bounds.len().min(self.aabb_mirror.len());
            for (idx, &(min, max)) in instance_world_bounds[..bounds_len].iter().enumerate() {
                let next = GpuAabb::from_bounds(min, max);
                if bytemuck::bytes_of(&self.aabb_mirror[idx]) != bytemuck::bytes_of(&next) {
                    self.aabb_mirror[idx] = next;
                    self.dirty_aabb_indices_scratch.push(idx as u32);
                }
            }
            let zero = GpuAabb::default();
            for idx in bounds_len..self.aabb_mirror.len() {
                if bytemuck::bytes_of(&self.aabb_mirror[idx]) != bytemuck::bytes_of(&zero) {
                    self.aabb_mirror[idx] = zero;
                    self.dirty_aabb_indices_scratch.push(idx as u32);
                }
            }
        }
        // Mirror single-instance dynamic batch AABBs when Hi-Z or mega-buffer routes them.
        for item in pending_batches {
            if item.static_buf_id == 0
                && item.count == 1
                && let Some((bmin, bmax)) = batches[item.batch_index].world_bounds
            {
                let idx = item.src_start as usize;
                if idx < self.aabb_mirror.len() {
                    let next = GpuAabb::from_bounds(bmin, bmax);
                    if bytemuck::bytes_of(&self.aabb_mirror[idx]) != bytemuck::bytes_of(&next) {
                        self.aabb_mirror[idx] = next;
                        self.dirty_aabb_indices_scratch.push(idx as u32);
                    }
                }
            }
        }
        if self.dirty_aabb_indices_scratch.is_empty() {
            return;
        }
        let ranges = coalesce_dirty_ranges(&mut self.dirty_aabb_indices_scratch, 16);
        for (start, end) in ranges {
            let slice = &self.aabb_mirror[start as usize..end as usize];
            let byte_offset = u64::from(start) * stride;
            let bytes = bytemuck::cast_slice(slice);
            queue.write_buffer(&self.dynamic_aabb_buffer, byte_offset, bytes);
            self.dirty_aabb_upload_bytes = self
                .dirty_aabb_upload_bytes
                .saturating_add(bytes.len() as u64);
            self.dirty_aabb_upload_ranges = self.dirty_aabb_upload_ranges.saturating_add(1);
        }
        self.dynamic_aabb_data_revision = self.dynamic_aabb_data_revision.wrapping_add(1);
    }

    /// Inspect `visible_opaque` for large intersecting opaque batches and multi-LOD instanced
    /// batches eligible for GPU compute frustum culling & distance LOD selection, upload
    /// changed metadata/AABBs, and record one compute pass that deterministically compacts
    /// visible instances and populates contiguous `DrawIndexedIndirectArgs`.
    pub(super) fn prepare_view<F, M>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        input: ViewCullInput<'_>,
        draw_range_for: F,
        is_mega_buffer: M,
    ) where
        F: Fn(Geometry, Option<usize>) -> (u32, u32, i32),
        M: Fn(Geometry) -> bool,
    {
        let ViewCullInput {
            batches,
            visible_opaque,
            dynamic:
                DynamicInstanceSource {
                    buffer: dynamic_instance_buffer,
                    generation: dynamic_instance_gen,
                    data_revision: dynamic_instance_data_revision,
                    world_bounds: instance_world_bounds,
                    dirty_aabb_slots,
                },
            frustum,
            camera_eye,
            has_outline_pass,
            hiz,
        } = input;
        self.batch_indirect_slots.clear();
        self.camera.last_view_batches = 0;
        self.camera.last_view_input_instances = 0;
        self.camera.last_view_lod_batches = 0;
        self.camera.last_view_lod_instances = 0;
        self.camera.last_view_mdi_calls = 0;
        self.camera.last_view_mdi_coalesced_draws = 0;
        if !self.enabled {
            return;
        }
        let Some(frustum) = frustum else {
            return;
        };

        let hiz_active = hiz.is_some();
        let default_min_batch_instances = if hiz_active {
            1
        } else {
            GPU_CULL_MIN_BATCH_INSTANCES
        };

        self.camera.pending_batches.clear();
        let mut max_dynamic_end = 0usize;
        let mut total_compacted_needed = 0usize;
        let mut lod_batches = 0u32;
        let mut lod_instances = 0u32;

        for (draw_order, &(batch_index, is_inside)) in visible_opaque.iter().enumerate() {
            let batch = &batches[batch_index];
            let has_lod = batch.lod_chain.is_some();
            let is_mega = !has_lod && is_mega_buffer(batch.geometry);
            let min_batch_instances = if is_mega {
                1
            } else {
                default_min_batch_instances
            };
            if is_inside && !has_lod && !hiz_active && !(is_mega && self.mdi_enabled) {
                continue;
            }
            if batch.blended || batch.morph.is_some() || batch.world_bounds.is_none() {
                continue;
            }
            let count = batch.end.saturating_sub(batch.start);
            if count < min_batch_instances {
                continue;
            }
            // Per-instance outline identity depends on `@builtin(instance_index)` matching
            // the original uncompacted instance index; keep such batches on the direct path.
            if has_outline_pass && f32::from_bits(batch.material.parameters[10]) >= 1024.0 {
                continue;
            }
            if batch.static_instances.is_some() {
                if batch.static_bounds.is_none() || batch.static_buffer_id == 0 {
                    continue;
                }
            } else {
                if count > 1 && (batch.end as usize) > instance_world_bounds.len() {
                    continue;
                }
                max_dynamic_end = max_dynamic_end.max(batch.end as usize);
            }
            let (lod_count, index_counts, lod_thresholds_bits, first_indices, base_vertices) =
                if let Some(chain) = batch.lod_chain {
                    let mut counts = [0u32; MAX_BATCH_LODS];
                    let mut firsts = [0u32; MAX_BATCH_LODS];
                    let mut bases = [0u32; MAX_BATCH_LODS];
                    let mut valid = true;
                    for (slot_idx, geom) in chain
                        .geometries
                        .iter()
                        .take(chain.count as usize)
                        .enumerate()
                    {
                        let (idx_count, first_index, base_vertex) =
                            draw_range_for(*geom, batch.skin);
                        if idx_count == 0 {
                            valid = false;
                            break;
                        }
                        counts[slot_idx] = idx_count;
                        firsts[slot_idx] = first_index;
                        bases[slot_idx] = base_vertex as u32;
                    }
                    if !valid {
                        continue;
                    }
                    lod_batches = lod_batches.saturating_add(1);
                    lod_instances = lod_instances.saturating_add(count);
                    (
                        chain.count,
                        counts,
                        chain.thresholds.map(f32::to_bits),
                        firsts,
                        bases,
                    )
                } else {
                    let (idx_count, first_index, base_vertex) =
                        draw_range_for(batch.geometry, batch.skin);
                    if idx_count == 0 {
                        continue;
                    }
                    (
                        1u8,
                        [idx_count, 0, 0, 0],
                        [f32::MAX.to_bits(); MAX_BATCH_LODS],
                        [first_index, 0, 0, 0],
                        [base_vertex as u32, 0, 0, 0],
                    )
                };
            total_compacted_needed = total_compacted_needed.saturating_add(count as usize);
            self.camera.pending_batches.push(PendingBatch {
                frustum_idx: 0,
                draw_order,
                batch_index,
                src_start: batch.start,
                count,
                static_buf_id: batch.static_buffer_id,
                lod_count,
                skip_frustum: is_inside,
                indirect_slots: [0; MAX_BATCH_LODS],
                index_counts,
                lod_thresholds_bits,
                first_indices,
                base_vertices,
            });
        }

        if self.camera.pending_batches.is_empty() {
            return;
        }

        // Assign contiguous indirect slots in draw order before grouping compute dispatches by source buffer.
        let mut indirect_slot = 0u32;
        assign_contiguous_indirect_slots(
            &mut self.camera.pending_batches,
            batches,
            false,
            &mut indirect_slot,
        );

        self.batch_indirect_slots.resize(batches.len(), None);
        let stride = std::mem::size_of::<DrawIndexedIndirectArgs>() as u64;
        for item in &self.camera.pending_batches {
            self.batch_indirect_slots[item.batch_index] = Some(IndirectBatchSlots {
                lod_count: item.lod_count,
                offsets: item.indirect_slots.map(|s| u64::from(s) * stride),
            });
        }

        self.camera
            .pending_batches
            .sort_by_key(|item| (item.static_buf_id, item.draw_order));

        self.camera.metadata_scratch.clear();
        self.camera.uniform_scratch.clear();
        self.camera.dispatch_groups.clear();
        self.camera.source_ids_scratch.clear();
        self.camera.frustum_bits_scratch.clear();

        let (planes, frustum_finite, frustum_bits) = pack_frustum_planes(frustum);
        self.camera
            .frustum_bits_scratch
            .extend_from_slice(&frustum_bits);
        if lod_batches > 0 {
            self.camera
                .frustum_bits_scratch
                .extend_from_slice(&camera_eye.to_array().map(f32::to_bits));
        }
        let camera_pos = [camera_eye.x, camera_eye.y, camera_eye.z, 0.0];
        let (
            hiz_enabled_flag,
            prev_view_proj,
            hiz_params,
            hiz_external_view,
            hiz_view_gen,
            hiz_frame_gen,
        ) = if let Some(binding) = hiz {
            let prev_cols = binding.prev_view_proj.to_cols_array_2d();
            for col in &prev_cols {
                for &f in col {
                    self.camera.frustum_bits_scratch.push(f.to_bits());
                }
            }
            (
                1u32,
                prev_cols,
                [
                    binding.size[0] as f32,
                    binding.size[1] as f32,
                    binding.mip_count.saturating_sub(1) as f32,
                    HIZ_DEPTH_EPSILON,
                ],
                Some(binding.pyramid_view),
                binding.view_generation,
                binding.frame_generation,
            )
        } else {
            (
                0u32,
                glam::Mat4::IDENTITY.to_cols_array_2d(),
                [1.0, 1.0, 0.0, HIZ_DEPTH_EPSILON],
                None,
                0u64,
                0u64,
            )
        };
        let mut dst_cursor = 0u32;
        let mut max_group_scratch_needed = 0usize;
        let mut total_input_instances = 0u32;

        let mut i = 0usize;
        while i < self.camera.pending_batches.len()
            && self.camera.dispatch_groups.len() < MAX_DISPATCH_GROUPS
        {
            let static_buf_id = self.camera.pending_batches[i].static_buf_id;
            let group_start = i;
            while i < self.camera.pending_batches.len()
                && self.camera.pending_batches[i].static_buf_id == static_buf_id
            {
                i += 1;
            }
            let group_slice = &self.camera.pending_batches[group_start..i];
            let batch_desc_base = self.camera.metadata_scratch.len() as u32;
            let batch_count = group_slice.len() as u32;
            let mut wg_cursor = 0u32;
            let mut scratch_cursor = 0u32;

            for item in group_slice {
                let wg_count = item.count.div_ceil(WORKGROUP_SIZE);
                let desc = BatchDesc {
                    src_start: item.src_start,
                    count: item.count,
                    dst_start: dst_cursor,
                    wg_start: wg_cursor,
                    wg_count,
                    scratch_start: scratch_cursor,
                    lod_count: u32::from(item.lod_count),
                    flags: u32::from(item.skip_frustum),
                    indirect_slots: item.indirect_slots,
                    index_counts: item.index_counts,
                    lod_thresholds_bits: item.lod_thresholds_bits,
                    first_indices: item.first_indices,
                    base_vertices: item.base_vertices,
                };
                self.camera
                    .metadata_scratch
                    .extend_from_slice(&desc.to_words());
                dst_cursor = dst_cursor.saturating_add(item.count);
                wg_cursor = wg_cursor.saturating_add(wg_count);
                scratch_cursor = scratch_cursor.saturating_add(item.count);
                total_input_instances = total_input_instances.saturating_add(item.count);
            }

            let wg_desc_base = self.camera.metadata_scratch.len() as u32;
            for (local_batch, item) in group_slice.iter().enumerate() {
                let wg_count = item.count.div_ceil(WORKGROUP_SIZE);
                for local_wg in 0..wg_count {
                    self.camera.metadata_scratch.push(local_batch as u32);
                    self.camera.metadata_scratch.push(local_wg);
                }
            }

            let wg_lod_words = wg_cursor.saturating_mul(MAX_BATCH_LODS as u32);
            let wg_totals_base = scratch_cursor;
            let wg_offsets_base = wg_totals_base.saturating_add(wg_lod_words);
            let group_scratch_end = wg_offsets_base.saturating_add(wg_lod_words) as usize;
            max_group_scratch_needed = max_group_scratch_needed.max(group_scratch_end);

            let uniform_slot = self.camera.uniform_scratch.len() as u32;
            self.camera.uniform_scratch.push(CullUniformSlot {
                uniforms: CullUniforms {
                    planes,
                    counts: [batch_count, wg_cursor, frustum_finite, wg_desc_base],
                    scratch_layout: [
                        wg_totals_base,
                        wg_offsets_base,
                        batch_desc_base,
                        hiz_enabled_flag,
                    ],
                    camera_pos,
                    prev_view_proj,
                    hiz_params,
                },
                _pad: [0; 24],
            });
            self.camera.dispatch_groups.push(DispatchGroup {
                static_buf_id,
                uniform_slot,
                batch_count,
                total_wgs: wg_cursor,
            });
            self.camera.source_ids_scratch.push(static_buf_id);
        }

        let (dyn_gen, dyn_rev, aabb_rev) = if max_dynamic_end > 0 {
            let pending = std::mem::take(&mut self.camera.pending_batches);
            self.sync_dynamic_aabbs(
                device,
                queue,
                instance_world_bounds,
                dirty_aabb_slots,
                max_dynamic_end,
                batches,
                &pending,
            );
            self.camera.pending_batches = pending;
            (
                dynamic_instance_gen,
                dynamic_instance_data_revision,
                self.dynamic_aabb_data_revision,
            )
        } else {
            (0, 0, 0)
        };

        self.camera.finish_dispatch(
            (device, queue),
            encoder,
            DispatchPipelines {
                bind_group_layout: &self.bind_group_layout,
                cull: &self.cull_pipeline,
                scan: &self.scan_pipeline,
                scatter: &self.scatter_pipeline,
            },
            batches,
            DispatchDynamicBuffers {
                instance_buffer: dynamic_instance_buffer,
                aabb_buffer: &self.dynamic_aabb_buffer,
                aabb_generation: self.dynamic_aabb_generation,
                instance_gen: dyn_gen,
                instance_data_revision: dyn_rev,
                aabb_data_revision: aabb_rev,
                hiz_view: hiz_external_view.unwrap_or(&self.hiz_placeholder_view),
                hiz_view_generation: hiz_view_gen,
                hiz_frame_generation: hiz_frame_gen,
            },
            DispatchCounts {
                total_compacted_needed,
                indirect_slot,
                max_group_scratch_needed,
                total_input_instances,
                lod_batches,
                lod_instances,
                pass_label: "GPU frustum culling, distance LOD, and indirect compaction",
            },
        );
    }

    /// Inspect all active shadow frustums (directional cascades + local shadow-atlas faces)
    /// for mega-buffer batches (threshold=1 when MDI is active), large intersecting
    /// shadow-caster batches (`>= 512` instances), and multi-LOD caster batches and record
    /// ONE unified compute pass populating disjoint compacted slices and contiguous
    /// `DrawIndexedIndirectArgs` before any shadow render pass opens.
    pub(super) fn prepare_shadow_passes<F, M>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        input: ShadowCullInput<'_>,
        draw_range_for: F,
        is_mega_buffer: M,
    ) where
        F: Fn(Geometry, Option<usize>) -> (u32, u32, i32),
        M: Fn(Geometry) -> bool,
    {
        let ShadowCullInput {
            batches,
            shadow_frustums,
            visible_shadow,
            dynamic:
                DynamicInstanceSource {
                    buffer: dynamic_instance_buffer,
                    generation: dynamic_instance_gen,
                    data_revision: dynamic_instance_data_revision,
                    world_bounds: instance_world_bounds,
                    dirty_aabb_slots,
                },
            camera_eye,
        } = input;
        self.shadow_indirect_slots.clear();
        self.shadow_batch_stride = 0;
        self.shadow.last_view_batches = 0;
        self.shadow.last_view_input_instances = 0;
        self.shadow.last_view_lod_batches = 0;
        self.shadow.last_view_lod_instances = 0;
        self.reset_shadow_mdi_view();
        if !self.enabled || shadow_frustums.is_empty() || batches.is_empty() {
            return;
        }

        self.shadow.pending_batches.clear();
        let mut max_dynamic_end = 0usize;
        let mut total_compacted_needed = 0usize;
        let mut lod_batches = 0u32;
        let mut lod_instances = 0u32;

        for (frustum_idx, sf) in shadow_frustums.iter().enumerate() {
            for (draw_order, &(batch_index, is_inside)) in visible_shadow
                [sf.visible_start..sf.visible_end]
                .iter()
                .enumerate()
            {
                let batch = &batches[batch_index];
                let has_lod = batch.lod_chain.is_some();
                let is_mega = !has_lod
                    && batch.skin.is_none()
                    && batch.morph.is_none()
                    && is_mega_buffer(batch.geometry);
                let min_batch_instances = if is_mega && self.mdi_enabled {
                    1
                } else {
                    GPU_CULL_MIN_BATCH_INSTANCES
                };
                if is_inside && !has_lod && !(is_mega && self.mdi_enabled) {
                    continue;
                }
                if batch.blended || !batch.casts_shadow || batch.world_bounds.is_none() {
                    continue;
                }
                let count = batch.end.saturating_sub(batch.start);
                if count < min_batch_instances {
                    continue;
                }
                if batch.static_instances.is_some() {
                    if batch.static_bounds.is_none() || batch.static_buffer_id == 0 {
                        continue;
                    }
                } else {
                    if count > 1 && (batch.end as usize) > instance_world_bounds.len() {
                        continue;
                    }
                    max_dynamic_end = max_dynamic_end.max(batch.end as usize);
                }
                let (lod_count, index_counts, lod_thresholds_bits, first_indices, base_vertices) =
                    if let Some(chain) = batch.lod_chain {
                        let mut counts = [0u32; MAX_BATCH_LODS];
                        let mut firsts = [0u32; MAX_BATCH_LODS];
                        let mut bases = [0u32; MAX_BATCH_LODS];
                        let mut valid = true;
                        for (slot_idx, geom) in chain
                            .geometries
                            .iter()
                            .take(chain.count as usize)
                            .enumerate()
                        {
                            let (idx_count, first_index, base_vertex) =
                                draw_range_for(*geom, batch.skin);
                            if idx_count == 0 {
                                valid = false;
                                break;
                            }
                            counts[slot_idx] = idx_count;
                            firsts[slot_idx] = first_index;
                            bases[slot_idx] = base_vertex as u32;
                        }
                        if !valid {
                            continue;
                        }
                        lod_batches = lod_batches.saturating_add(1);
                        lod_instances = lod_instances.saturating_add(count);
                        (
                            chain.count,
                            counts,
                            chain.thresholds.map(f32::to_bits),
                            firsts,
                            bases,
                        )
                    } else {
                        let (idx_count, first_index, base_vertex) =
                            draw_range_for(batch.geometry, batch.skin);
                        if idx_count == 0 {
                            continue;
                        }
                        (
                            1u8,
                            [idx_count, 0, 0, 0],
                            [f32::MAX.to_bits(); MAX_BATCH_LODS],
                            [first_index, 0, 0, 0],
                            [base_vertex as u32, 0, 0, 0],
                        )
                    };
                total_compacted_needed = total_compacted_needed.saturating_add(count as usize);
                self.shadow.pending_batches.push(PendingBatch {
                    frustum_idx,
                    draw_order,
                    batch_index,
                    src_start: batch.start,
                    count,
                    static_buf_id: batch.static_buffer_id,
                    lod_count,
                    skip_frustum: is_inside,
                    indirect_slots: [0; MAX_BATCH_LODS],
                    index_counts,
                    lod_thresholds_bits,
                    first_indices,
                    base_vertices,
                });
            }
        }

        if self.shadow.pending_batches.is_empty() {
            return;
        }

        let mut indirect_slot = 0u32;
        assign_contiguous_indirect_slots(
            &mut self.shadow.pending_batches,
            batches,
            true,
            &mut indirect_slot,
        );

        self.shadow_batch_stride = batches.len();
        self.shadow_indirect_slots
            .resize(shadow_frustums.len().saturating_mul(batches.len()), None);
        let stride = std::mem::size_of::<DrawIndexedIndirectArgs>() as u64;
        for item in &self.shadow.pending_batches {
            let flat_idx = item.frustum_idx * self.shadow_batch_stride + item.batch_index;
            self.shadow_indirect_slots[flat_idx] = Some(IndirectBatchSlots {
                lod_count: item.lod_count,
                offsets: item.indirect_slots.map(|s| u64::from(s) * stride),
            });
        }

        self.shadow
            .pending_batches
            .sort_by_key(|item| (item.frustum_idx, item.static_buf_id, item.draw_order));

        self.shadow.metadata_scratch.clear();
        self.shadow.uniform_scratch.clear();
        self.shadow.dispatch_groups.clear();
        self.shadow.source_ids_scratch.clear();
        self.shadow.frustum_bits_scratch.clear();

        if lod_batches > 0 {
            self.shadow
                .frustum_bits_scratch
                .extend_from_slice(&camera_eye.to_array().map(f32::to_bits));
        }
        let camera_pos = [camera_eye.x, camera_eye.y, camera_eye.z, 0.0];
        let mut dst_cursor = 0u32;
        let mut max_group_scratch_needed = 0usize;
        let mut total_input_instances = 0u32;

        let mut i = 0usize;
        while i < self.shadow.pending_batches.len()
            && self.shadow.dispatch_groups.len() < MAX_DISPATCH_GROUPS
        {
            let frustum_idx = self.shadow.pending_batches[i].frustum_idx;
            let static_buf_id = self.shadow.pending_batches[i].static_buf_id;
            let group_start = i;
            while i < self.shadow.pending_batches.len()
                && self.shadow.pending_batches[i].frustum_idx == frustum_idx
                && self.shadow.pending_batches[i].static_buf_id == static_buf_id
            {
                i += 1;
            }
            let (planes, frustum_finite, frustum_bits) =
                pack_frustum_planes(&shadow_frustums[frustum_idx].frustum);
            self.shadow
                .frustum_bits_scratch
                .extend_from_slice(&frustum_bits);
            let group_slice = &self.shadow.pending_batches[group_start..i];
            let batch_desc_base = self.shadow.metadata_scratch.len() as u32;
            let batch_count = group_slice.len() as u32;
            let mut wg_cursor = 0u32;
            let mut scratch_cursor = 0u32;

            for item in group_slice {
                let wg_count = item.count.div_ceil(WORKGROUP_SIZE);
                let desc = BatchDesc {
                    src_start: item.src_start,
                    count: item.count,
                    dst_start: dst_cursor,
                    wg_start: wg_cursor,
                    wg_count,
                    scratch_start: scratch_cursor,
                    lod_count: u32::from(item.lod_count),
                    flags: u32::from(item.skip_frustum),
                    indirect_slots: item.indirect_slots,
                    index_counts: item.index_counts,
                    lod_thresholds_bits: item.lod_thresholds_bits,
                    first_indices: item.first_indices,
                    base_vertices: item.base_vertices,
                };
                self.shadow
                    .metadata_scratch
                    .extend_from_slice(&desc.to_words());
                dst_cursor = dst_cursor.saturating_add(item.count);
                wg_cursor = wg_cursor.saturating_add(wg_count);
                scratch_cursor = scratch_cursor.saturating_add(item.count);
                total_input_instances = total_input_instances.saturating_add(item.count);
            }

            let wg_desc_base = self.shadow.metadata_scratch.len() as u32;
            for (local_batch, item) in group_slice.iter().enumerate() {
                let wg_count = item.count.div_ceil(WORKGROUP_SIZE);
                for local_wg in 0..wg_count {
                    self.shadow.metadata_scratch.push(local_batch as u32);
                    self.shadow.metadata_scratch.push(local_wg);
                }
            }

            let wg_lod_words = wg_cursor.saturating_mul(MAX_BATCH_LODS as u32);
            let wg_totals_base = scratch_cursor;
            let wg_offsets_base = wg_totals_base.saturating_add(wg_lod_words);
            let group_scratch_end = wg_offsets_base.saturating_add(wg_lod_words) as usize;
            max_group_scratch_needed = max_group_scratch_needed.max(group_scratch_end);

            let uniform_slot = self.shadow.uniform_scratch.len() as u32;
            self.shadow.uniform_scratch.push(CullUniformSlot {
                uniforms: CullUniforms {
                    planes,
                    counts: [batch_count, wg_cursor, frustum_finite, wg_desc_base],
                    scratch_layout: [wg_totals_base, wg_offsets_base, batch_desc_base, 0],
                    camera_pos,
                    prev_view_proj: glam::Mat4::IDENTITY.to_cols_array_2d(),
                    hiz_params: [1.0, 1.0, 0.0, HIZ_DEPTH_EPSILON],
                },
                _pad: [0; 24],
            });
            self.shadow.dispatch_groups.push(DispatchGroup {
                static_buf_id,
                uniform_slot,
                batch_count,
                total_wgs: wg_cursor,
            });
            self.shadow.source_ids_scratch.push(static_buf_id);
        }

        let (dyn_gen, dyn_rev, aabb_rev) = if max_dynamic_end > 0 {
            let pending = std::mem::take(&mut self.shadow.pending_batches);
            self.sync_dynamic_aabbs(
                device,
                queue,
                instance_world_bounds,
                dirty_aabb_slots,
                max_dynamic_end,
                batches,
                &pending,
            );
            self.shadow.pending_batches = pending;
            (
                dynamic_instance_gen,
                dynamic_instance_data_revision,
                self.dynamic_aabb_data_revision,
            )
        } else {
            (0, 0, 0)
        };

        self.shadow.finish_dispatch(
            (device, queue),
            encoder,
            DispatchPipelines {
                bind_group_layout: &self.bind_group_layout,
                cull: &self.cull_pipeline,
                scan: &self.scan_pipeline,
                scatter: &self.scatter_pipeline,
            },
            batches,
            DispatchDynamicBuffers {
                instance_buffer: dynamic_instance_buffer,
                aabb_buffer: &self.dynamic_aabb_buffer,
                aabb_generation: self.dynamic_aabb_generation,
                instance_gen: dyn_gen,
                instance_data_revision: dyn_rev,
                aabb_data_revision: aabb_rev,
                hiz_view: &self.hiz_placeholder_view,
                hiz_view_generation: 0,
                hiz_frame_generation: 0,
            },
            DispatchCounts {
                total_compacted_needed,
                indirect_slot,
                max_group_scratch_needed,
                total_input_instances,
                lod_batches,
                lod_instances,
                pass_label: "GPU shadow frustum culling, distance LOD, and indirect compaction",
            },
        );
    }
}

struct DispatchPipelines<'a> {
    bind_group_layout: &'a wgpu::BindGroupLayout,
    cull: &'a wgpu::ComputePipeline,
    scan: &'a wgpu::ComputePipeline,
    scatter: &'a wgpu::ComputePipeline,
}

pub(super) struct DynamicInstanceSource<'a> {
    pub(super) buffer: &'a wgpu::Buffer,
    pub(super) generation: u64,
    pub(super) data_revision: u64,
    pub(super) world_bounds: &'a [(Vec3, Vec3)],
    pub(super) dirty_aabb_slots: Option<&'a [u32]>,
}

struct DispatchDynamicBuffers<'a> {
    instance_buffer: &'a wgpu::Buffer,
    aabb_buffer: &'a wgpu::Buffer,
    aabb_generation: u64,
    instance_gen: u64,
    instance_data_revision: u64,
    aabb_data_revision: u64,
    hiz_view: &'a wgpu::TextureView,
    hiz_view_generation: u64,
    hiz_frame_generation: u64,
}

struct DispatchCounts<'a> {
    total_compacted_needed: usize,
    indirect_slot: u32,
    max_group_scratch_needed: usize,
    total_input_instances: u32,
    lod_batches: u32,
    lod_instances: u32,
    pass_label: &'a str,
}

pub(super) struct ViewCullInput<'a> {
    pub(super) batches: &'a [Batch],
    pub(super) visible_opaque: &'a [(usize, bool)],
    pub(super) dynamic: DynamicInstanceSource<'a>,
    pub(super) frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) camera_eye: Vec3,
    pub(super) has_outline_pass: bool,
    pub(super) hiz: Option<HiZCullBinding<'a>>,
}

pub(super) struct ShadowCullInput<'a> {
    pub(super) batches: &'a [Batch],
    pub(super) shadow_frustums: &'a [ShadowCullFrustum],
    pub(super) visible_shadow: &'a [(usize, bool)],
    pub(super) dynamic: DynamicInstanceSource<'a>,
    pub(super) camera_eye: Vec3,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_cull_capability_detection_enables_native_and_rejects_webgl2_and_missing_features() {
        let full_downlevel = wgpu::DownlevelCapabilities::default();
        let full_limits = wgpu::Limits::defaults();
        let full_features =
            wgpu::Features::INDIRECT_FIRST_INSTANCE | wgpu::Features::MULTI_DRAW_INDIRECT_COUNT;

        let metal = GpuCullCapabilities::detect(
            wgpu::Backend::Metal,
            &full_downlevel,
            wgpu::Features::INDIRECT_FIRST_INSTANCE,
            &full_limits,
        );
        assert!(metal.supported);
        assert!(metal.compute_shaders);
        assert!(metal.indirect_execution);
        assert!(metal.indirect_first_instance);
        assert!(metal.multi_draw_indirect);
        assert!(!metal.multi_draw_indirect_count);

        let vulkan = GpuCullCapabilities::detect(
            wgpu::Backend::Vulkan,
            &full_downlevel,
            full_features,
            &full_limits,
        );
        assert!(vulkan.supported);
        assert!(vulkan.multi_draw_indirect);
        assert!(vulkan.multi_draw_indirect_count);

        let webgpu = GpuCullCapabilities::detect(
            wgpu::Backend::BrowserWebGpu,
            &full_downlevel,
            wgpu::Features::INDIRECT_FIRST_INSTANCE,
            &full_limits,
        );
        assert!(webgpu.supported);
        assert!(!webgpu.multi_draw_indirect);

        // WebGL2 / GL backend must always fall back to CPU BVH / CPU LOD.
        let webgl = GpuCullCapabilities::detect(
            wgpu::Backend::Gl,
            &full_downlevel,
            full_features,
            &full_limits,
        );
        assert!(!webgl.supported);
        assert!(!webgl.compute_shaders);
        assert!(!webgl.indirect_execution);
        assert!(!webgl.multi_draw_indirect);

        // Missing INDIRECT_FIRST_INSTANCE must fall back cleanly.
        let no_first_inst = GpuCullCapabilities::detect(
            wgpu::Backend::Vulkan,
            &full_downlevel,
            wgpu::Features::empty(),
            &full_limits,
        );
        assert!(!no_first_inst.supported);
        assert!(!no_first_inst.indirect_first_instance);
        assert!(!no_first_inst.multi_draw_indirect);

        // Downlevel WebGL2 limits (storage buffers = 0) must fall back cleanly.
        let downlevel_limits = wgpu::Limits::downlevel_webgl2_defaults();
        let constrained = GpuCullCapabilities::detect(
            wgpu::Backend::Vulkan,
            &full_downlevel,
            full_features,
            &downlevel_limits,
        );
        assert!(!constrained.supported);
        assert!(!constrained.storage_buffers_ok);
    }

    #[test]
    fn indirect_args_and_uniform_buffer_packing_match_wgsl_layout() {
        assert_eq!(std::mem::size_of::<DrawIndexedIndirectArgs>(), 20);
        assert_eq!(std::mem::align_of::<DrawIndexedIndirectArgs>(), 4);
        assert_eq!(std::mem::size_of::<GpuFrustumPlane>(), 48);
        assert_eq!(std::mem::size_of::<CullUniforms>(), 416);
        assert_eq!(std::mem::size_of::<CullUniformSlot>(), 512);
        assert_eq!(std::mem::size_of::<GpuAabb>(), 32);
        assert_eq!(std::mem::size_of::<Instance>(), 96);

        let args = DrawIndexedIndirectArgs {
            index_count: 36,
            instance_count: 1024,
            first_index: 0,
            base_vertex: 0,
            first_instance: 512,
        };
        let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&args));
        assert_eq!(words, &[36, 1024, 0, 0, 512]);

        let desc = BatchDesc {
            src_start: 100,
            count: 8192,
            dst_start: 0,
            wg_start: 0,
            wg_count: 128,
            scratch_start: 0,
            lod_count: 3,
            flags: 1,
            indirect_slots: [4, 5, 6, 0],
            index_counts: [360, 120, 36, 0],
            lod_thresholds_bits: [
                20.0f32.to_bits(),
                50.0f32.to_bits(),
                f32::MAX.to_bits(),
                f32::MAX.to_bits(),
            ],
            first_indices: [12, 48, 96, 0],
            base_vertices: [4, 20, 40, 0],
        };
        let packed = desc.to_words();
        assert_eq!(packed.len(), BATCH_DESC_WORDS);
        assert_eq!(&packed[..8], &[100, 8192, 0, 0, 128, 0, 3, 1]);
        assert_eq!(&packed[8..12], &[4, 5, 6, 0]);
        assert_eq!(&packed[12..16], &[360, 120, 36, 0]);
        assert_eq!(f32::from_bits(packed[16]), 20.0);
        assert_eq!(f32::from_bits(packed[17]), 50.0);
        assert_eq!(&packed[20..24], &[12, 48, 96, 0]);
        assert_eq!(&packed[24..28], &[4, 20, 40, 0]);
    }

    #[test]
    fn gpu_cull_wgsl_validates_with_strict_naga_caps() {
        let source = include_str!("gpu_cull.wgsl");
        let module = naga::front::wgsl::parse_str(source).expect("gpu_cull.wgsl must parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("gpu_cull.wgsl must pass strict WebGPU validation");
        assert_eq!(module.entry_points.len(), 3);
    }

    #[test]
    fn pack_frustum_planes_preserves_finite_and_non_finite_flags() {
        let valid = gpu_bounds::FrustumPlanes::new(glam::Mat4::IDENTITY);
        let (_, finite, bits) = pack_frustum_planes(&valid);
        assert_eq!(finite, 1);
        assert_eq!(bits[72], 1);

        let invalid = gpu_bounds::FrustumPlanes::new(glam::Mat4::from_scale(Vec3::splat(f32::NAN)));
        let (_, finite_bad, bits_bad) = pack_frustum_planes(&invalid);
        assert_eq!(finite_bad, 0);
        assert_eq!(bits_bad[72], 0);
    }
}
