//! Persistent GPU `ObjectTable` + `MeshDesc` flat 100%-occupancy compute culling,
//! 4-byte `u32` `object_id` vertex-shader indirection, `multi_draw_indexed_indirect[_count]`,
//! and 64-triangle `MegaBuffer` meshlet normal-cone/frustum culling, with automatic
//! fallback to CPU `SceneBvh` / `InstanceBvhForest` / `RenderBundle` on WebGL2 and
//! constrained adapters.
use super::hi_z::{HIZ_DEPTH_EPSILON, HiZCullBinding};
use super::interner::{FastMap, ProgramId};
use super::pipelines::{COMPACT_VERTEX_ATTRIBUTES, FULL_VERTEX_ATTRIBUTES, VertexPipelinePair};
use super::program_shader;
use super::retained_scene::coalesce_dirty_ranges;
use super::{Batch, Geometry, Instance, MAX_BATCH_LODS, StaticVertex, Vertex, gpu_bounds};
use crate::mega_buffer::MeshletRange;
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use std::sync::Arc;

/// Minimum instance count in an intersecting opaque or shadow batch (or multi-LOD batch)
/// before GPU compute frustum culling / LOD selection is engaged; smaller batches stay on
/// CPU `InstanceBvhForest` / CPU LOD with zero compute overhead.
pub(super) const GPU_CULL_MIN_BATCH_INSTANCES: u32 = 512;

/// Compute workgroup width matching `@workgroup_size(64, 1, 1)` in `gpu_cull.wgsl`
/// and `meshlet_cull.wgsl`.
pub(super) const WORKGROUP_SIZE: u32 = 64;

/// Words per `MeshDesc` entry in `cull_data` (matching `MESH_DESC_STRIDE = 16u` in `gpu_cull.wgsl`).
pub(super) const MESH_DESC_WORDS: usize = 16;

/// Maximum per-view `(instance, meshlet)` tasks dispatched through `meshlet_cull.wgsl`.
/// Batches exceeding this budget automatically stay on the standard whole-mesh GPU cull path.
pub(super) const MAX_MESHLET_TASKS_PER_VIEW: u32 = 32_768;

/// Initial uniform slot capacity for a single-frustum camera view.
const CAMERA_INITIAL_UNIFORM_SLOTS: usize = 4;

/// Initial uniform slot capacity for multi-frustum shadow passes (2 cascades + 12 local faces + headroom).
const SHADOW_INITIAL_UNIFORM_SLOTS: usize = 24;

/// Hard cap on frustum dispatch groups per lane.
const MAX_DISPATCH_GROUPS: usize = 64;

/// Dynamic uniform alignment stride (512 bytes >= WebGPU's 256-byte max alignment requirement).
const UNIFORM_SLOT_STRIDE: usize = 512;

/// Minimum storage buffer binding size required for GPU culling (65,536 instances * 96 bytes).
const MIN_CULL_STORAGE_BINDING_BYTES: u64 = 65_536 * 96;

/// Vertex attribute layout for the compact 4-byte `u32` `visible_object_ids` stream at slot 1.
pub(super) const OBJECT_ID_INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 1] =
    wgpu::vertex_attr_array![2 => Uint32];

/// Indirect buffer byte offsets for all active LOD levels (`1..=4`) of one GPU-culled batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct IndirectBatchSlots {
    pub(super) lod_count: u8,
    pub(super) offsets: [u64; MAX_BATCH_LODS],
}

/// Compact meshlet draw descriptor returned for large static meshes (`>= 512` tris)
/// culled via `meshlet_cull.wgsl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MeshletDrawSlot {
    pub(super) indirect_offset: u64,
    pub(super) count_offset: u64,
    pub(super) max_draws: u32,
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
    /// Many indirect draws cost the processor about as much as one. Not on Metal, where wgpu
    /// encodes each of them by itself, nor on WebGPU, where each is a call of its own.
    pub(super) batched_indirect_draws: bool,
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
        let batched_indirect_draws = multi_draw_indirect && backend != wgpu::Backend::Metal;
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
            batched_indirect_draws,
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
    /// `(item_count, indirect_slot_count, frustum_finite, hiz_enabled)`
    pub(super) counts: [u32; 4],
    /// `(mesh_desc_base_u32, indirect_template_base_u32, item_base_u32, item_start)`
    pub(super) layout_offsets: [u32; 4],
    /// `(eye.x, eye.y, eye.z, 0.0)` for deterministic distance-based Mesh LOD selection.
    pub(super) camera_pos: [f32; 4],
    /// Previous primary view-projection matrix for conservative Hi-Z occlusion culling.
    pub(super) prev_view_proj: [[f32; 4]; 4],
    /// `(hiz_width, hiz_height, max_mip, depth_epsilon)`.
    pub(super) hiz_params: [f32; 4],
}

/// 512-byte aligned dynamic uniform slot for one frustum dispatch.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct CullUniformSlot {
    pub(super) uniforms: CullUniforms,
    pub(super) _pad: [u32; 24],
}

const _: () = assert!(std::mem::size_of::<CullUniforms>() == 416);
const _: () = assert!(std::mem::size_of::<CullUniformSlot>() == UNIFORM_SLOT_STRIDE);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(super) struct MeshletCullUniforms {
    pub(super) planes: [GpuFrustumPlane; 6],
    /// `(total_tasks, group_count, frustum_finite, hiz_enabled)`
    pub(super) counts: [u32; 4],
    /// `(tasks_base_u32, groups_base_u32, 0, 0)`
    pub(super) layout_offsets: [u32; 4],
    /// `(eye.x, eye.y, eye.z, is_perspective_f32)`
    pub(super) camera_pos: [f32; 4],
    /// `(fwd.x, fwd.y, fwd.z, 0.0)`
    pub(super) camera_forward: [f32; 4],
    /// Previous primary view-projection matrix for conservative Hi-Z occlusion culling.
    pub(super) prev_view_proj: [[f32; 4]; 4],
    /// `(hiz_width, hiz_height, max_mip, depth_epsilon)`.
    pub(super) hiz_params: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<MeshletCullUniforms>() == 432);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct CopyObjectParams {
    /// `(count, dst_base, src_base, 0)`
    params: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CopyObjectSlot {
    params: CopyObjectParams,
    _pad: [u32; 60],
}

const COPY_SLOT_STRIDE: usize = 256;
const _: () = assert!(std::mem::size_of::<CopyObjectSlot>() == COPY_SLOT_STRIDE);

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

/// 16-word (64-byte, 1 cache line) mesh/bucket descriptor packed into `cull_data`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub(super) struct MeshDesc {
    pub(super) indirect_slots: [u32; MAX_BATCH_LODS],
    pub(super) dst_bases: [u32; MAX_BATCH_LODS],
    pub(super) lod_thresholds_bits: [u32; MAX_BATCH_LODS],
    /// `(lod_count, flags, 0, 0)`
    pub(super) meta: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<MeshDesc>() == MESH_DESC_WORDS * 4);

impl MeshDesc {
    #[inline]
    pub(super) fn to_words(self) -> [u32; MESH_DESC_WORDS] {
        [
            self.indirect_slots[0],
            self.indirect_slots[1],
            self.indirect_slots[2],
            self.indirect_slots[3],
            self.dst_bases[0],
            self.dst_bases[1],
            self.dst_bases[2],
            self.dst_bases[3],
            self.lod_thresholds_bits[0],
            self.lod_thresholds_bits[1],
            self.lod_thresholds_bits[2],
            self.lod_thresholds_bits[3],
            self.meta[0],
            self.meta[1],
            self.meta[2],
            self.meta[3],
        ]
    }
}

/// Returns `true` when two multi-LOD batches share identical pipeline, bind-group, and
/// per-LOD geometry state so their LOD draws can be grouped for `multi_draw_indexed_indirect`.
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

/// Render pass kind for lazily compiled `object_id`-indirection pipelines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum IndirectPassKind {
    Color,
    ColorDepthEqual,
    DepthPrepass,
    SoftDepth,
    Outline,
    OutlineNormals,
    Shadow,
    ShadowDepthOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct IndirectPipelineKey {
    pub(super) pass: IndirectPassKind,
    pub(super) format: wgpu::TextureFormat,
    pub(super) sample_count: u32,
    pub(super) permutation: program_shader::ShaderPermutation,
    pub(super) tiled: bool,
    pub(super) bindless: bool,
    pub(super) cull_back: bool,
    pub(super) program: Option<(ProgramId, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct IndirectShaderKey {
    permutation: program_shader::ShaderPermutation,
    tiled: bool,
    bindless: bool,
    include_shadow: bool,
    program: Option<(ProgramId, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct IndirectLayoutKey {
    pass: IndirectPassKind,
    tiled: bool,
    bindless: bool,
}

const INDIRECT_GROUP3_REPLACEMENT: &str = r#"@group(3) @binding(0) var<storage, read> _engine_object_table: array<_engine_InstanceData>;
struct _engine_MorphedVertex {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
};
fn _engine_apply_morph(
    vertex_index: u32,
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
) -> _engine_MorphedVertex {
    return _engine_MorphedVertex(position, normal, tangent);
}"#;

const INDIRECT_SKIN_STUB: &str = r#"fn _engine_skin_matrix(material_z: f32, joints_color: vec4<u32>, weights: vec4<f32>) -> mat4x4<f32> {
    return mat4x4<f32>(vec4<f32>(1.0,0.0,0.0,0.0),vec4<f32>(0.0,1.0,0.0,0.0),
        vec4<f32>(0.0,0.0,1.0,0.0),vec4<f32>(0.0,0.0,0.0,1.0));
}
fn _engine_skin_normal(matrix: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    return normal;
}"#;

const INDIRECT_VERTEX_ENTRIES: &str = r#"struct _engine_IndirectVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) object_id: u32,
    @location(11) uvs: vec4<f32>,
    @location(14) tangent: vec4<f32>,
    @location(12) joints_color: vec4<u32>,
    @location(13) weights: vec4<f32>,
};
struct _engine_IndirectStaticVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) oct_nrm_tan: vec4<f32>,
    @location(2) object_id: u32,
    @location(11) uv0: vec2<f32>,
    @location(12) uv1: vec2<f32>,
    @location(13) color: vec4<f32>,
    @location(14) tangent_sign: f32,
};
@vertex fn _engine_vertex_main_indirect(
    input: _engine_IndirectVertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> _engine_VertexOutput {
    let inst = _engine_object_table[input.object_id];
    return _engine_eval_vertex_main(
        input.position,
        input.normal,
        input.uvs,
        input.tangent,
        input.joints_color,
        input.weights,
        inst,
        vertex_index,
        input.object_id,
    );
}
@vertex fn _engine_vertex_main_static_indirect(
    input: _engine_IndirectStaticVertexInput,
) -> _engine_VertexOutput {
    let inst = _engine_object_table[input.object_id];
    return _engine_eval_vertex_static(
        input.position,
        input.oct_nrm_tan,
        input.uv0,
        input.uv1,
        input.color,
        input.tangent_sign,
        inst,
        input.object_id,
    );
}"#;

const INDIRECT_SHADOW_VERTEX_ENTRIES: &str = r#"@vertex fn _engine_vertex_shadow_indirect(
    input: _engine_IndirectVertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> _engine_ShadowOutput {
    let inst = _engine_object_table[input.object_id];
    return _engine_eval_vertex_shadow(
        input.position,
        input.normal,
        input.uvs,
        input.tangent,
        input.joints_color,
        input.weights,
        inst,
        vertex_index,
    );
}
@vertex fn _engine_vertex_shadow_depth_indirect(
    input: _engine_IndirectVertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> @builtin(position) vec4<f32> {
    let inst = _engine_object_table[input.object_id];
    return _engine_eval_vertex_shadow_depth(
        input.position,
        input.normal,
        input.tangent,
        input.joints_color,
        input.weights,
        inst,
        vertex_index,
    );
}
@vertex fn _engine_vertex_shadow_static_indirect(
    input: _engine_IndirectStaticVertexInput,
) -> _engine_ShadowOutput {
    let inst = _engine_object_table[input.object_id];
    return _engine_eval_vertex_shadow_static(
        input.position,
        input.oct_nrm_tan,
        input.uv0,
        input.uv1,
        input.color,
        inst,
    );
}
@vertex fn _engine_vertex_shadow_depth_static_indirect(
    input: _engine_IndirectStaticVertexInput,
) -> @builtin(position) vec4<f32> {
    let inst = _engine_object_table[input.object_id];
    let world = _engine_affine_world(inst.model_row0, inst.model_row1, inst.model_row2, input.position);
    return _engine_camera.light_projection * world;
}"#;

fn replace_wgsl_section(source: &str, name: &str, replacement: &str) -> String {
    let start_marker = format!("// @section {name}");
    let end_marker = format!("// @end {name}");
    let start_idx = source
        .find(&start_marker)
        .unwrap_or_else(|| panic!("arena.wgsl missing section start marker: {start_marker}"));
    let after_start = start_idx + start_marker.len();
    let rel_end = source[after_start..]
        .find(&end_marker)
        .unwrap_or_else(|| panic!("arena.wgsl missing section end marker: {end_marker}"));
    let end_idx = after_start + rel_end + end_marker.len();
    let mut out = String::with_capacity(source.len() - (end_idx - start_idx) + replacement.len());
    out.push_str(&source[..start_idx]);
    out.push_str(replacement);
    out.push_str(&source[end_idx..]);
    out
}

/// Transform a composed `arena.wgsl` source into its native/WebGPU `object_id`-indirection
/// variant that reads 96-byte instances directly from `@group(3) @binding(0) _engine_object_table`
/// via the 4-byte `u32` `@location(2) object_id` vertex stream (zero instance copy!).
pub(super) fn compose_indirect_mesh_shader(base_source: &str, include_shadow: bool) -> String {
    let mut s = replace_wgsl_section(base_source, "group3_bindings", INDIRECT_GROUP3_REPLACEMENT);
    s = replace_wgsl_section(&s, "skin_helpers", INDIRECT_SKIN_STUB);
    debug_assert!(
        s.contains("// ENGINE_OBJECT_ID_VERTEX_ENTRIES"),
        "arena.wgsl must contain ENGINE_OBJECT_ID_VERTEX_ENTRIES anchor"
    );
    s = s.replacen(
        "// ENGINE_OBJECT_ID_VERTEX_ENTRIES",
        INDIRECT_VERTEX_ENTRIES,
        1,
    );
    if include_shadow && s.contains("// ENGINE_OBJECT_ID_SHADOW_VERTEX_ENTRIES") {
        s = s.replacen(
            "// ENGINE_OBJECT_ID_SHADOW_VERTEX_ENTRIES",
            INDIRECT_SHADOW_VERTEX_ENTRIES,
            1,
        );
    }
    s
}

/// Inputs required to lazily compile an `object_id`-indirection render pipeline.
pub(super) struct IndirectPipelineInputs<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) shader_cache: &'a mut crate::shader_cache::ShaderModuleCache,
    pub(super) camera_layout: &'a wgpu::BindGroupLayout,
    pub(super) shadow_layout: &'a wgpu::BindGroupLayout,
    pub(super) tiled_shadow_layout: Option<&'a wgpu::BindGroupLayout>,
    pub(super) material_layout: &'a wgpu::BindGroupLayout,
    pub(super) bindless_material_layout: Option<&'a wgpu::BindGroupLayout>,
    pub(super) bindless_capacity: u32,
    pub(super) pipeline_cache: Option<&'a wgpu::PipelineCache>,
    pub(super) program_wgsl: Option<&'a str>,
}

/// Lazy cache of `object_id`-indirection render pipelines owned by `GpuCuller`.
pub(super) struct IndirectObjectPipelines {
    object_table_layout: wgpu::BindGroupLayout,
    shaders: FastMap<IndirectShaderKey, Arc<wgpu::ShaderModule>>,
    layouts: FastMap<IndirectLayoutKey, wgpu::PipelineLayout>,
    pipelines: FastMap<IndirectPipelineKey, VertexPipelinePair>,
}

impl IndirectObjectPipelines {
    fn new(device: &wgpu::Device) -> Self {
        let object_table_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("GPU-driven ObjectTable @group(3) vertex layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        Self {
            object_table_layout,
            shaders: FastMap::default(),
            layouts: FastMap::default(),
            pipelines: FastMap::default(),
        }
    }

    #[inline]
    fn object_table_layout(&self) -> &wgpu::BindGroupLayout {
        &self.object_table_layout
    }

    fn ensure(&mut self, inputs: IndirectPipelineInputs<'_>, key: IndirectPipelineKey) {
        if self.pipelines.contains_key(&key) {
            return;
        }
        let include_shadow = matches!(
            key.pass,
            IndirectPassKind::Shadow | IndirectPassKind::ShadowDepthOnly
        );
        let shader_key = IndirectShaderKey {
            permutation: key.permutation,
            tiled: key.tiled,
            bindless: key.bindless,
            include_shadow,
            program: key.program,
        };
        let shader = if let Some(cached) = self.shaders.get(&shader_key) {
            Arc::clone(cached)
        } else {
            let base_source = if key.bindless {
                program_shader::compose_mesh(
                    "",
                    program_shader::MeshShaderOptions {
                        permutation: key.permutation,
                        tiled: key.tiled,
                        bindless_capacity: Some(inputs.bindless_capacity.max(1)),
                    },
                )
            } else {
                let default_prog;
                let prog_src = if let Some(custom) = inputs.program_wgsl {
                    custom
                } else {
                    default_prog = program_shader::default_program();
                    &default_prog
                };
                program_shader::compose_mesh(
                    prog_src,
                    program_shader::MeshShaderOptions {
                        permutation: key.permutation,
                        tiled: key.tiled,
                        bindless_capacity: None,
                    },
                )
            };
            let indirect_source = compose_indirect_mesh_shader(&base_source, include_shadow);
            let module = inputs.shader_cache.get_or_compile(
                inputs.device,
                Some("GPU-driven object_id indirect mesh shader"),
                &indirect_source,
            );
            self.shaders.insert(shader_key, Arc::clone(&module));
            module
        };

        let layout_key = IndirectLayoutKey {
            pass: key.pass,
            tiled: key.tiled,
            bindless: key.bindless,
        };
        if !self.layouts.contains_key(&layout_key) {
            let group1 = if key.tiled {
                inputs.tiled_shadow_layout.unwrap_or(inputs.shadow_layout)
            } else {
                inputs.shadow_layout
            };
            let group2 = if key.bindless {
                inputs
                    .bindless_material_layout
                    .unwrap_or(inputs.material_layout)
            } else {
                inputs.material_layout
            };
            let obj_layout = &self.object_table_layout;
            let layout = match key.pass {
                IndirectPassKind::DepthPrepass | IndirectPassKind::ShadowDepthOnly => inputs
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("GPU-driven depth-only indirect pipeline layout"),
                        bind_group_layouts: &[
                            Some(inputs.camera_layout),
                            None,
                            None,
                            Some(obj_layout),
                        ],
                        immediate_size: 0,
                    }),
                IndirectPassKind::Shadow => {
                    inputs
                        .device
                        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: Some("GPU-driven shadow indirect pipeline layout"),
                            bind_group_layouts: &[
                                Some(inputs.camera_layout),
                                None,
                                Some(inputs.material_layout),
                                Some(obj_layout),
                            ],
                            immediate_size: 0,
                        })
                }
                IndirectPassKind::Color
                | IndirectPassKind::ColorDepthEqual
                | IndirectPassKind::SoftDepth
                | IndirectPassKind::Outline
                | IndirectPassKind::OutlineNormals => {
                    inputs
                        .device
                        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: Some("GPU-driven color indirect pipeline layout"),
                            bind_group_layouts: &[
                                Some(inputs.camera_layout),
                                Some(group1),
                                Some(group2),
                                Some(obj_layout),
                            ],
                            immediate_size: 0,
                        })
                }
            };
            self.layouts.insert(layout_key, layout);
        }
        let layout = &self.layouts[&layout_key];

        let build = |compact_vertex: bool| -> wgpu::RenderPipeline {
            let (vertex_stride, vertex_attributes, vertex_entry) = match (key.pass, compact_vertex)
            {
                (IndirectPassKind::Shadow, true) => (
                    std::mem::size_of::<StaticVertex>() as u64,
                    &COMPACT_VERTEX_ATTRIBUTES,
                    "_engine_vertex_shadow_static_indirect",
                ),
                (IndirectPassKind::Shadow, false) => (
                    std::mem::size_of::<Vertex>() as u64,
                    &FULL_VERTEX_ATTRIBUTES,
                    "_engine_vertex_shadow_indirect",
                ),
                (IndirectPassKind::ShadowDepthOnly, true) => (
                    std::mem::size_of::<StaticVertex>() as u64,
                    &COMPACT_VERTEX_ATTRIBUTES,
                    "_engine_vertex_shadow_depth_static_indirect",
                ),
                (IndirectPassKind::ShadowDepthOnly, false) => (
                    std::mem::size_of::<Vertex>() as u64,
                    &FULL_VERTEX_ATTRIBUTES,
                    "_engine_vertex_shadow_depth_indirect",
                ),
                (_, true) => (
                    std::mem::size_of::<StaticVertex>() as u64,
                    &COMPACT_VERTEX_ATTRIBUTES,
                    "_engine_vertex_main_static_indirect",
                ),
                (_, false) => (
                    std::mem::size_of::<Vertex>() as u64,
                    &FULL_VERTEX_ATTRIBUTES,
                    "_engine_vertex_main_indirect",
                ),
            };
            let outline_target = Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            });
            let outline_targets = [
                outline_target.clone(),
                outline_target.clone(),
                outline_target,
            ];
            let color_targets = [Some(wgpu::ColorTargetState {
                format: key.format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })];
            let (fragment_entry, targets): (Option<&str>, &[Option<wgpu::ColorTargetState>]) =
                match key.pass {
                    IndirectPassKind::DepthPrepass | IndirectPassKind::ShadowDepthOnly => {
                        (None, &[])
                    }
                    IndirectPassKind::Shadow => (Some("_engine_fragment_shadow"), &[]),
                    IndirectPassKind::SoftDepth => {
                        (Some("_engine_fragment_soft_depth"), &color_targets)
                    }
                    IndirectPassKind::Outline => (
                        Some("_engine_fragment_outline_depth"),
                        &outline_targets[..2],
                    ),
                    IndirectPassKind::OutlineNormals => (
                        Some("_engine_fragment_outline_normal_depth"),
                        &outline_targets,
                    ),
                    IndirectPassKind::Color | IndirectPassKind::ColorDepthEqual => (
                        Some(if key.cull_back {
                            "_engine_fragment_opaque"
                        } else {
                            "_engine_fragment_main"
                        }),
                        &color_targets,
                    ),
                };
            let cull_mode = match key.pass {
                IndirectPassKind::DepthPrepass | IndirectPassKind::ShadowDepthOnly => {
                    Some(wgpu::Face::Back)
                }
                IndirectPassKind::Color | IndirectPassKind::ColorDepthEqual => {
                    key.cull_back.then_some(wgpu::Face::Back)
                }
                _ => None,
            };
            let is_shadow = matches!(
                key.pass,
                IndirectPassKind::Shadow | IndirectPassKind::ShadowDepthOnly
            );
            let depth_stencil = Some(wgpu::DepthStencilState {
                format: if is_shadow {
                    wgpu::TextureFormat::Depth32Float
                } else {
                    wgpu::TextureFormat::Depth24Plus
                },
                depth_write_enabled: Some(key.pass != IndirectPassKind::ColorDepthEqual),
                depth_compare: Some(match key.pass {
                    IndirectPassKind::DepthPrepass => wgpu::CompareFunction::Less,
                    IndirectPassKind::ColorDepthEqual => wgpu::CompareFunction::Equal,
                    _ => wgpu::CompareFunction::LessEqual,
                }),
                stencil: Default::default(),
                bias: if is_shadow {
                    wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 2.0,
                        clamp: 0.0,
                    }
                } else {
                    Default::default()
                },
            });
            inputs
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("GPU-driven object_id indirect pipeline"),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some(vertex_entry),
                        compilation_options: Default::default(),
                        buffers: &[
                            Some(wgpu::VertexBufferLayout {
                                array_stride: vertex_stride,
                                step_mode: wgpu::VertexStepMode::Vertex,
                                attributes: vertex_attributes,
                            }),
                            Some(wgpu::VertexBufferLayout {
                                array_stride: std::mem::size_of::<u32>() as u64,
                                step_mode: wgpu::VertexStepMode::Instance,
                                attributes: &OBJECT_ID_INSTANCE_ATTRIBUTES,
                            }),
                        ],
                    },
                    fragment: fragment_entry.map(|entry_point| wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(entry_point),
                        compilation_options: Default::default(),
                        targets,
                    }),
                    primitive: wgpu::PrimitiveState {
                        cull_mode,
                        ..Default::default()
                    },
                    depth_stencil,
                    multisample: wgpu::MultisampleState {
                        count: key.sample_count,
                        ..Default::default()
                    },
                    multiview_mask: None,
                    cache: inputs.pipeline_cache,
                })
        };

        let pair = VertexPipelinePair {
            full: build(false),
            compact: build(true),
        };
        self.pipelines.insert(key, pair);
    }

    #[inline]
    fn get(&self, key: IndirectPipelineKey, compact_vertex: bool) -> &wgpu::RenderPipeline {
        self.pipelines
            .get(&key)
            .expect("indirect object_id pipeline ensured before draw")
            .get(compact_vertex)
    }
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

#[derive(Clone, Copy)]
struct FrustumDispatch {
    uniform_slot: u32,
    item_count: u32,
}

#[derive(PartialEq, Eq)]
struct LastDispatchSignature {
    frustum_bits: Vec<u32>,
    dynamic_instance_gen: u64,
    dynamic_instance_data_revision: u64,
    dynamic_aabb_data_revision: u64,
    output_generation: u64,
    hiz_frame_generation: u64,
    cull_data: Vec<u32>,
    source_buf_ids: Vec<u64>,
    object_table_mode: u64,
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

/// Assign contiguous `indirect_args` slot indices in draw order across `pending`
/// so consecutive compatible GPU-culled batches (including multi-LOD chunk runs) share a
/// tightly packed indirect-args slice for `multi_draw_indexed_indirect[_count]`.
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

/// Persistent GPU unified `ObjectTable` + `ObjectBounds` used ONLY when a lane combines
/// multiple distinct source buffers (e.g., 4 immutable `InstanceSet` chunks) so all chunks
/// bind ONE `@group(3)` object table and coalesce into 1 `multi_draw_indexed_indirect` call!
/// Single-source scenes (99% of frames: retained/dynamic `instance_buffer` alone) bind
/// `instance_buffer` directly with ZERO copies.
struct UnifiedObjectTable {
    instances: Option<wgpu::Buffer>,
    bounds: Option<wgpu::Buffer>,
    capacity: usize,
    generation: u64,
    copy_uniform_buffer: wgpu::Buffer,
    copy_uniform_capacity: usize,
    /// Persistent `static_buf_id -> (base_object_id, instance_count)` slices already copied.
    static_slices: FastMap<u64, (u32, u32)>,
    next_static_offset: u32,
    /// Dynamic range `[0..dynamic_reserved)` reserved at the front when dynamic objects
    /// coexist with static `InstanceSet`s.
    dynamic_reserved: u32,
    synced_dyn_gen: u64,
    synced_dyn_inst_rev: u64,
    synced_dyn_aabb_rev: u64,
    synced_dyn_count: u32,
    copy_slots_scratch: Vec<CopyObjectSlot>,
}

impl UnifiedObjectTable {
    fn new(device: &wgpu::Device) -> Self {
        let copy_uniform_capacity = 16;
        let copy_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU ObjectTable copy params"),
            size: (copy_uniform_capacity * COPY_SLOT_STRIDE) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            instances: None,
            bounds: None,
            capacity: 0,
            generation: 0,
            copy_uniform_buffer,
            copy_uniform_capacity,
            static_slices: FastMap::default(),
            next_static_offset: 0,
            dynamic_reserved: 0,
            synced_dyn_gen: 0,
            synced_dyn_inst_rev: 0,
            synced_dyn_aabb_rev: 0,
            synced_dyn_count: 0,
            copy_slots_scratch: Vec::new(),
        }
    }

    fn invalidate(&mut self) {
        self.static_slices.clear();
        self.next_static_offset = 0;
        self.dynamic_reserved = 0;
        self.synced_dyn_gen = 0;
        self.synced_dyn_inst_rev = 0;
        self.synced_dyn_aabb_rev = 0;
        self.synced_dyn_count = 0;
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_multi_source(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        copy_layout: &wgpu::BindGroupLayout,
        copy_pipeline: &wgpu::ComputePipeline,
        batches: &[Batch],
        pending: &[PendingBatch],
        dynamic_instance_buffer: &wgpu::Buffer,
        dynamic_aabb_buffer: &wgpu::Buffer,
        dynamic_instance_gen: u64,
        dynamic_instance_rev: u64,
        dynamic_aabb_rev: u64,
        max_dynamic_end: u32,
    ) -> FastMap<u64, u32> {
        // Collect unique static sets and required element counts.
        let mut static_needed: Vec<(u64, u32, usize)> = Vec::new();
        for item in pending {
            if item.static_buf_id == 0 {
                continue;
            }
            let req = item.src_start.saturating_add(item.count);
            if let Some(entry) = static_needed
                .iter_mut()
                .find(|(id, _, _)| *id == item.static_buf_id)
            {
                entry.1 = entry.1.max(req);
            } else {
                static_needed.push((item.static_buf_id, req, item.batch_index));
            }
        }
        static_needed.sort_unstable_by_key(|&(id, _, _)| id);

        // If dynamic region grew beyond reserved prefix, reset persistent table once.
        if max_dynamic_end > self.dynamic_reserved {
            self.invalidate();
            self.dynamic_reserved = if max_dynamic_end > 0 {
                max_dynamic_end.next_power_of_two()
            } else {
                0
            };
            self.next_static_offset = self.dynamic_reserved;
        }

        // Check how much total capacity is needed across existing + newly added static sets.
        let mut extra_static = 0u32;
        for &(id, req, _) in &static_needed {
            match self.static_slices.get(&id) {
                Some(&(_, cap)) if cap >= req => {}
                _ => extra_static = extra_static.saturating_add(req),
            }
        }
        let needed_cap = self.next_static_offset.saturating_add(extra_static) as usize;
        if needed_cap > self.capacity || self.instances.is_none() {
            // Reallocate cleanly and re-populate active static sets once.
            self.invalidate();
            self.dynamic_reserved = if max_dynamic_end > 0 {
                max_dynamic_end.next_power_of_two()
            } else {
                0
            };
            self.next_static_offset = self.dynamic_reserved;
            let total_req = self.dynamic_reserved.saturating_add(
                static_needed
                    .iter()
                    .fold(0u32, |acc, &(_, req, _)| acc.saturating_add(req)),
            ) as usize;
            self.capacity = total_req.max(256).next_power_of_two();
            self.instances = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Persistent unified GPU ObjectTable instances"),
                size: (self.capacity * std::mem::size_of::<Instance>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.bounds = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Persistent unified GPU ObjectTable bounds"),
                size: (self.capacity * std::mem::size_of::<GpuAabb>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.generation = self.generation.wrapping_add(1);
        }

        let dst_inst = self.instances.as_ref().unwrap();
        let dst_bounds = self.bounds.as_ref().unwrap();

        let mut pending_copies: Vec<(u64, u32, u32, Option<usize>)> = Vec::new();
        let mut base_map: FastMap<u64, u32> = FastMap::default();
        if max_dynamic_end > 0 {
            base_map.insert(0, 0);
            let dyn_dirty = self.synced_dyn_gen != dynamic_instance_gen
                || self.synced_dyn_inst_rev != dynamic_instance_rev
                || self.synced_dyn_aabb_rev != dynamic_aabb_rev
                || self.synced_dyn_count < max_dynamic_end;
            if dyn_dirty {
                pending_copies.push((0, 0, max_dynamic_end, None));
                self.synced_dyn_gen = dynamic_instance_gen;
                self.synced_dyn_inst_rev = dynamic_instance_rev;
                self.synced_dyn_aabb_rev = dynamic_aabb_rev;
                self.synced_dyn_count = max_dynamic_end;
            }
        }
        for &(id, req, batch_idx) in &static_needed {
            if let Some(&(base, cap)) = self.static_slices.get(&id)
                && cap >= req
            {
                base_map.insert(id, base);
                continue;
            }
            let base = self.next_static_offset;
            self.next_static_offset = base.saturating_add(req);
            self.static_slices.insert(id, (base, req));
            base_map.insert(id, base);
            pending_copies.push((id, base, req, Some(batch_idx)));
        }

        if !pending_copies.is_empty() {
            if pending_copies.len() > self.copy_uniform_capacity {
                self.copy_uniform_capacity = pending_copies.len().next_power_of_two();
                self.copy_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("GPU ObjectTable copy params"),
                    size: (self.copy_uniform_capacity * COPY_SLOT_STRIDE) as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.copy_slots_scratch.clear();
            let mut copy_bgs = Vec::with_capacity(pending_copies.len());
            for (slot_idx, &(id, dst_base, count, batch_idx_opt)) in
                pending_copies.iter().enumerate()
            {
                self.copy_slots_scratch.push(CopyObjectSlot {
                    params: CopyObjectParams {
                        params: [count, dst_base, 0, 0],
                    },
                    _pad: [0; 60],
                });
                let (src_inst, src_aabb) = if id == 0 {
                    (dynamic_instance_buffer, dynamic_aabb_buffer)
                } else {
                    let b = &batches[batch_idx_opt.unwrap()];
                    (
                        b.static_instances
                            .as_ref()
                            .expect("static batch has instances"),
                        b.static_bounds.as_ref().expect("static batch has bounds"),
                    )
                };
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("GPU ObjectTable copy bind group"),
                    layout: copy_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &self.copy_uniform_buffer,
                                offset: (slot_idx * COPY_SLOT_STRIDE) as u64,
                                size: wgpu::BufferSize::new(
                                    std::mem::size_of::<CopyObjectParams>() as u64,
                                ),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: src_inst.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: src_aabb.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: dst_inst.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: dst_bounds.as_entire_binding(),
                        },
                    ],
                });
                copy_bgs.push((bg, count));
            }
            queue.write_buffer(
                &self.copy_uniform_buffer,
                0,
                bytemuck::cast_slice(&self.copy_slots_scratch),
            );
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU ObjectTable static slice admission"),
                timestamp_writes: None,
            });
            pass.set_pipeline(copy_pipeline);
            for (bg, count) in &copy_bgs {
                pass.set_bind_group(1, bg, &[]);
                pass.dispatch_workgroups(count.div_ceil(WORKGROUP_SIZE), 1, 1);
            }
        }

        base_map
    }
}

/// Independent GPU output/metadata/uniform lane so shadow culling and camera culling
/// never alias `queue.write_buffer` uploads or `visible_object_ids` output buffers within
/// one command encoder.
struct CullLane {
    label: &'static str,
    uniform_buffer: wgpu::Buffer,
    uniform_capacity: usize,
    uniform_generation: u64,

    cull_data_buffer: wgpu::Buffer,
    cull_data_capacity: usize,
    cull_data_generation: u64,

    /// Compact 4-byte `u32` `object_id` output stream (`VERTEX | STORAGE`) — 24x smaller
    /// than copying 96-byte `Instance` structs!
    visible_object_ids: wgpu::Buffer,
    visible_object_ids_capacity: usize,

    indirect_args: wgpu::Buffer,
    indirect_capacity: usize,

    /// Per-range draw counts (`INDIRECT | STORAGE | COPY_DST`) for `multi_draw_indexed_indirect_count`.
    draw_count_buffer: wgpu::Buffer,
    draw_count_capacity: usize,

    /// Bumped whenever `visible_object_ids`, `indirect_args`, or active `object_table` changes
    /// so cached `wgpu::RenderBundle`s rebuild against the new GPU buffers.
    output_generation: u64,

    compute_bind_group: Option<([u64; 7], wgpu::BindGroup)>,
    object_table_bind_group: Option<([u64; 2], wgpu::BindGroup)>,

    cull_data_scratch: Vec<u32>,
    uniform_scratch: Vec<CullUniformSlot>,
    pending_batches: Vec<PendingBatch>,
    frustum_dispatches: Vec<FrustumDispatch>,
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
    mdi_count_draw_calls: u64,
}

impl CullLane {
    fn new(device: &wgpu::Device, label: &'static str, initial_uniform_slots: usize) -> Self {
        let uniform_buffer = Self::create_uniform_buffer(device, label, initial_uniform_slots);
        let cull_data_capacity = 1024;
        let cull_data_buffer = GpuCuller::create_u32_buffer(
            device,
            "GPU cull MeshDesc and CullItem data",
            cull_data_capacity,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let visible_object_ids_capacity = 256;
        let visible_object_ids =
            GpuCuller::create_visible_object_ids_buffer(device, visible_object_ids_capacity);
        let indirect_capacity = 32;
        let indirect_args = GpuCuller::create_indirect_buffer(device, indirect_capacity);
        let draw_count_capacity = 32;
        let draw_count_buffer = GpuCuller::create_draw_count_buffer(device, draw_count_capacity);
        Self {
            label,
            uniform_buffer,
            uniform_capacity: initial_uniform_slots,
            uniform_generation: 1,
            cull_data_buffer,
            cull_data_capacity,
            cull_data_generation: 1,
            visible_object_ids,
            visible_object_ids_capacity,
            indirect_args,
            indirect_capacity,
            draw_count_buffer,
            draw_count_capacity,
            output_generation: 1,
            compute_bind_group: None,
            object_table_bind_group: None,
            cull_data_scratch: Vec::new(),
            uniform_scratch: Vec::new(),
            pending_batches: Vec::new(),
            frustum_dispatches: Vec::new(),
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
            mdi_count_draw_calls: 0,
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
        self.compute_bind_group = None;
        self.object_table_bind_group = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_dispatch(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        pipelines: DispatchPipelines<'_>,
        object_table_buf: &wgpu::Buffer,
        object_bounds_buf: &wgpu::Buffer,
        object_table_key: [u64; 2],
        bounds_gen: u64,
        dynamic_instance_gen: u64,
        dynamic_instance_data_revision: u64,
        dynamic_aabb_data_revision: u64,
        hiz_view: &wgpu::TextureView,
        hiz_view_generation: u64,
        hiz_frame_generation: u64,
        counts: DispatchCounts<'_>,
        profiler: Option<&mut crate::gpu_profiler::GpuProfiler>,
    ) {
        let (device, queue) = gpu;
        let DispatchPipelines {
            bind_group_layout,
            object_table_layout,
            reset: reset_pipeline,
            flat_cull: flat_cull_pipeline,
        } = pipelines;
        let DispatchCounts {
            total_object_ids_needed,
            indirect_slot,
            total_input_instances,
            lod_batches,
            lod_instances,
            pass_label,
        } = counts;

        let mut output_reallocated = false;
        if total_object_ids_needed > self.visible_object_ids_capacity {
            self.visible_object_ids_capacity = total_object_ids_needed.next_power_of_two();
            self.visible_object_ids = GpuCuller::create_visible_object_ids_buffer(
                device,
                self.visible_object_ids_capacity,
            );
            output_reallocated = true;
        }
        if (indirect_slot as usize) > self.indirect_capacity {
            self.indirect_capacity = (indirect_slot as usize).next_power_of_two();
            self.indirect_args = GpuCuller::create_indirect_buffer(device, self.indirect_capacity);
            output_reallocated = true;
        }
        if (indirect_slot as usize) > self.draw_count_capacity {
            self.draw_count_capacity = (indirect_slot as usize).next_power_of_two();
            self.draw_count_buffer =
                GpuCuller::create_draw_count_buffer(device, self.draw_count_capacity);
        }
        if self
            .object_table_bind_group
            .as_ref()
            .is_none_or(|(k, _)| *k != object_table_key)
        {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU-driven ObjectTable vertex @group(3)"),
                layout: object_table_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: object_table_buf.as_entire_binding(),
                }],
            });
            self.object_table_bind_group = Some((object_table_key, bg));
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
        if self.cull_data_scratch.len() > self.cull_data_capacity {
            self.cull_data_capacity = self.cull_data_scratch.len().next_power_of_two();
            self.cull_data_buffer = GpuCuller::create_u32_buffer(
                device,
                "GPU cull MeshDesc and CullItem data",
                self.cull_data_capacity,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            );
            self.cull_data_generation = self.cull_data_generation.wrapping_add(1);
        }

        self.last_view_batches = indirect_slot;
        self.last_view_input_instances = total_input_instances;
        self.last_view_lod_batches = lod_batches;
        self.last_view_lod_instances = lod_instances;
        self.indirect_draws_prepared = self
            .indirect_draws_prepared
            .saturating_add(u64::from(indirect_slot));

        let object_table_mode = object_table_key[0] ^ object_table_key[1].rotate_left(17);
        let can_skip = self.last_dispatch.as_ref().is_some_and(|prev| {
            prev.frustum_bits == self.frustum_bits_scratch
                && prev.dynamic_instance_gen == dynamic_instance_gen
                && prev.dynamic_instance_data_revision == dynamic_instance_data_revision
                && prev.dynamic_aabb_data_revision == dynamic_aabb_data_revision
                && prev.output_generation == self.output_generation
                && prev.hiz_frame_generation == hiz_frame_generation
                && prev.cull_data == self.cull_data_scratch
                && prev.source_buf_ids == self.source_ids_scratch
                && prev.object_table_mode == object_table_mode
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
        // Only upload `cull_data` when its layout changed or the buffer was reallocated!
        let cull_data_changed = self
            .last_dispatch
            .as_ref()
            .is_none_or(|prev| prev.cull_data != self.cull_data_scratch)
            || output_reallocated;
        if cull_data_changed {
            queue.write_buffer(
                &self.cull_data_buffer,
                0,
                bytemuck::cast_slice(&self.cull_data_scratch),
            );
        }

        let bg_key = [
            object_table_key[0],
            object_table_key[1],
            bounds_gen,
            self.uniform_generation,
            self.cull_data_generation,
            self.output_generation,
            hiz_view_generation,
        ];
        if self
            .compute_bind_group
            .as_ref()
            .is_none_or(|(k, _)| *k != bg_key)
        {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU flat cull bind group"),
                layout: bind_group_layout,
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
                        resource: object_table_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: object_bounds_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.cull_data_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.visible_object_ids.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: self.indirect_args.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(hiz_view),
                    },
                ],
            });
            self.compute_bind_group = Some((bg_key, bg));
        }

        {
            let bg = &self.compute_bind_group.as_ref().unwrap().1;
            let timestamp_writes = profiler
                .and_then(|p| p.begin_compute_pass(crate::gpu_profiler::PassCategory::Cull));
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(pass_label),
                timestamp_writes,
            });
            // 1. Reset indirect args from template (1 workgroup for <= 64 buckets).
            pass.set_bind_group(0, bg, &[0]);
            pass.set_pipeline(reset_pipeline);
            pass.dispatch_workgroups(indirect_slot.div_ceil(WORKGROUP_SIZE), 1, 1);

            // 2. 1 flat 100%-occupancy compute cull pass per frustum writing 4-byte object_ids!
            pass.set_pipeline(flat_cull_pipeline);
            for fd in &self.frustum_dispatches {
                let dynamic_offset = fd.uniform_slot * UNIFORM_SLOT_STRIDE as u32;
                pass.set_bind_group(0, bg, &[dynamic_offset]);
                pass.dispatch_workgroups(fd.item_count.div_ceil(WORKGROUP_SIZE), 1, 1);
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
            prev.cull_data.clear();
            prev.cull_data.extend_from_slice(&self.cull_data_scratch);
            prev.source_buf_ids.clear();
            prev.source_buf_ids
                .extend_from_slice(&self.source_ids_scratch);
            prev.object_table_mode = object_table_mode;
        } else {
            self.last_dispatch = Some(LastDispatchSignature {
                frustum_bits: self.frustum_bits_scratch.clone(),
                dynamic_instance_gen,
                dynamic_instance_data_revision,
                dynamic_aabb_data_revision,
                output_generation: self.output_generation,
                hiz_frame_generation,
                cull_data: self.cull_data_scratch.clone(),
                source_buf_ids: self.source_ids_scratch.clone(),
                object_table_mode,
            });
        }
    }
}

/// Independent GPU compute lane for 64-triangle `MegaBuffer` meshlet culling (`meshlet_cull.wgsl`).
struct MeshletCullLane {
    uniform_buffer: wgpu::Buffer,
    metadata_buffer: wgpu::Buffer,
    metadata_capacity: usize,
    metadata_generation: u64,

    indirect_args: wgpu::Buffer,
    indirect_capacity: usize,

    visible_object_ids: wgpu::Buffer,
    visible_object_ids_capacity: usize,

    draw_counts: wgpu::Buffer,
    draw_counts_capacity: usize,

    output_generation: u64,
    bind_group: Option<([u64; 6], wgpu::BindGroup)>,
    object_table_bind_group: Option<([u64; 2], wgpu::BindGroup)>,

    metadata_scratch: Vec<u32>,
    last_signature: Option<MeshletDispatchSignature>,

    dispatches: u64,
    skipped_dispatches: u64,
    last_view_batches: u32,
    last_view_tasks: u32,
}

#[derive(PartialEq, Eq)]
struct MeshletDispatchSignature {
    uniform_bits: Vec<u32>,
    metadata: Vec<u32>,
    object_table_key: [u64; 2],
    meshlet_gen: u64,
    dynamic_inst_rev: u64,
    hiz_frame_gen: u64,
    output_generation: u64,
}

impl MeshletCullLane {
    fn new(device: &wgpu::Device) -> Self {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU meshlet cull uniforms"),
            size: std::mem::size_of::<MeshletCullUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let metadata_capacity = 512;
        let metadata_buffer = GpuCuller::create_u32_buffer(
            device,
            "GPU meshlet cull tasks and groups",
            metadata_capacity,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let indirect_capacity = 256;
        let indirect_args = GpuCuller::create_indirect_buffer(device, indirect_capacity);
        let visible_object_ids_capacity = 256;
        let visible_object_ids =
            GpuCuller::create_visible_object_ids_buffer(device, visible_object_ids_capacity);
        let draw_counts_capacity = 32;
        let draw_counts = GpuCuller::create_draw_count_buffer(device, draw_counts_capacity);
        Self {
            uniform_buffer,
            metadata_buffer,
            metadata_capacity,
            metadata_generation: 1,
            indirect_args,
            indirect_capacity,
            visible_object_ids,
            visible_object_ids_capacity,
            draw_counts,
            draw_counts_capacity,
            output_generation: 1,
            bind_group: None,
            object_table_bind_group: None,
            metadata_scratch: Vec::new(),
            last_signature: None,
            dispatches: 0,
            skipped_dispatches: 0,
            last_view_batches: 0,
            last_view_tasks: 0,
        }
    }

    fn invalidate(&mut self) {
        self.last_signature = None;
        self.bind_group = None;
        self.object_table_bind_group = None;
    }
}

/// Persistent GPU compute frustum/Hi-Z/LOD/meshlet culling and `object_id`-indirection
/// subsystem owned by `SceneRenderer` on adapters supporting compute shaders +
/// `INDIRECT_FIRST_INSTANCE`.
pub(super) struct GpuCuller {
    reset_pipeline: wgpu::ComputePipeline,
    flat_cull_pipeline: wgpu::ComputePipeline,
    copy_static_pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    copy_bind_group_layout: wgpu::BindGroupLayout,

    meshlet_cull_pipeline: wgpu::ComputePipeline,
    meshlet_bind_group_layout: wgpu::BindGroupLayout,

    hiz_placeholder_view: wgpu::TextureView,

    dynamic_aabb_buffer: wgpu::Buffer,
    dynamic_aabb_capacity: usize,
    dynamic_aabb_generation: u64,
    dynamic_aabb_data_revision: u64,
    aabb_mirror: Vec<GpuAabb>,
    aabbs_synced: bool,
    dirty_aabb_indices_scratch: Vec<u32>,
    dirty_aabb_upload_bytes: u64,
    dirty_aabb_upload_ranges: u64,
    full_aabb_uploads: u64,

    unified_table: UnifiedObjectTable,

    camera: CullLane,
    /// Per-batch indirect byte offsets for the current camera view (`None` = direct or meshlet).
    batch_indirect_slots: Vec<Option<IndirectBatchSlots>>,

    meshlet: MeshletCullLane,
    /// Per-batch meshlet indirect draw slot for large static meshes (`>= 512` tris).
    batch_meshlet_slots: Vec<Option<MeshletDrawSlot>>,

    shadow: CullLane,
    /// Flat per-`(frustum_idx, batch_index)` indirect byte offsets for active shadow passes.
    shadow_indirect_slots: Vec<Option<IndirectBatchSlots>>,
    shadow_batch_stride: usize,

    indirect_pipelines: IndirectObjectPipelines,

    pub(super) enabled: bool,
    pub(super) mdi_enabled: bool,
    /// Cut large meshes into meshlets that the GPU culls one by one. Every meshlet takes up an
    /// indirect draw in every pass, seen or not, so only where such draws are batched.
    pub(super) meshlet_cull_enabled: bool,
    /// Send shadow batches of any size through the GPU to join their draws. As above.
    pub(super) join_small_shadows: bool,
}

impl GpuCuller {
    pub(super) fn new(
        device: &wgpu::Device,
        pipeline_cache: Option<&wgpu::PipelineCache>,
        batched_indirect_draws: bool,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU flat object culling, distance LOD, and ObjectTable admission"),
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
            label: Some("GPU flat cull bind group layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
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
        let copy_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("GPU ObjectTable copy bind group layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                                CopyObjectParams,
                            >()
                                as u64),
                        },
                        count: None,
                    },
                    storage_entry(1, true),
                    storage_entry(2, true),
                    storage_entry(3, false),
                    storage_entry(4, false),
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
        let cull_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU flat cull pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let copy_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU ObjectTable copy pipeline layout"),
            bind_group_layouts: &[None, Some(&copy_bind_group_layout)],
            immediate_size: 0,
        });
        let reset_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU reset indirect args"),
            layout: Some(&cull_pipeline_layout),
            module: &shader,
            entry_point: Some("reset_indirect_args"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let flat_cull_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU flat 100%-occupancy object cull"),
            layout: Some(&cull_pipeline_layout),
            module: &shader,
            entry_point: Some("flat_cull_objects"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let copy_static_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("GPU ObjectTable static object copy"),
                layout: Some(&copy_pipeline_layout),
                module: &shader,
                entry_point: Some("copy_static_objects"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });

        // 64-triangle MegaBuffer meshlet culling compute pipeline.
        let meshlet_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU 64-tri MegaBuffer meshlet normal-cone and frustum culling"),
            source: wgpu::ShaderSource::Wgsl(include_str!("meshlet_cull.wgsl").into()),
        });
        let meshlet_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("GPU meshlet cull bind group layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                                MeshletCullUniforms,
                            >()
                                as u64),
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
        let meshlet_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("GPU meshlet cull pipeline layout"),
                bind_group_layouts: &[Some(&meshlet_bind_group_layout)],
                immediate_size: 0,
            });
        let meshlet_cull_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("GPU 64-tri meshlet cull"),
                layout: Some(&meshlet_pipeline_layout),
                module: &meshlet_shader,
                entry_point: Some("cull_meshlets"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });

        let dynamic_aabb_capacity = 256;
        let dynamic_aabb_buffer = Self::create_aabb_buffer(device, dynamic_aabb_capacity);
        let unified_table = UnifiedObjectTable::new(device);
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
        let meshlet = MeshletCullLane::new(device);
        let indirect_pipelines = IndirectObjectPipelines::new(device);

        Self {
            reset_pipeline,
            flat_cull_pipeline,
            copy_static_pipeline,
            bind_group_layout,
            copy_bind_group_layout,
            meshlet_cull_pipeline,
            meshlet_bind_group_layout,
            hiz_placeholder_view,
            dynamic_aabb_buffer,
            dynamic_aabb_capacity,
            dynamic_aabb_generation: 1,
            dynamic_aabb_data_revision: 0,
            aabb_mirror: Vec::new(),
            aabbs_synced: false,
            dirty_aabb_indices_scratch: Vec::new(),
            dirty_aabb_upload_bytes: 0,
            dirty_aabb_upload_ranges: 0,
            full_aabb_uploads: 0,
            unified_table,
            camera,
            batch_indirect_slots: Vec::new(),
            meshlet,
            batch_meshlet_slots: Vec::new(),
            shadow,
            shadow_indirect_slots: Vec::new(),
            shadow_batch_stride: 0,
            indirect_pipelines,
            enabled: true,
            mdi_enabled: true,
            meshlet_cull_enabled: batched_indirect_draws,
            join_small_shadows: batched_indirect_draws,
        }
    }

    fn create_aabb_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cull persistent ObjectBounds"),
            size: (capacity.max(1) * std::mem::size_of::<GpuAabb>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn create_visible_object_ids_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cull 4-byte visible_object_ids"),
            size: (capacity.max(1) * std::mem::size_of::<u32>()) as u64,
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

    fn create_draw_count_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        #[cfg(test)]
        let extra = wgpu::BufferUsages::COPY_SRC;
        #[cfg(not(test))]
        let extra = wgpu::BufferUsages::empty();
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cull MDI draw counts"),
            size: (capacity.max(1) * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | extra,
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
        self.camera
            .output_generation
            .wrapping_mul(31)
            .wrapping_add(self.meshlet.output_generation)
    }

    #[inline]
    pub(super) fn shadow_output_generation(&self) -> u64 {
        self.shadow.output_generation
    }

    #[inline]
    pub(super) fn visible_object_ids(&self) -> &wgpu::Buffer {
        &self.camera.visible_object_ids
    }

    #[inline]
    pub(super) fn indirect_args(&self) -> &wgpu::Buffer {
        &self.camera.indirect_args
    }

    #[inline]
    pub(super) fn camera_object_table_bind_group(&self) -> &wgpu::BindGroup {
        &self
            .camera
            .object_table_bind_group
            .as_ref()
            .expect("camera object_table bind group initialized before indirect draw")
            .1
    }

    #[inline]
    pub(super) fn shadow_visible_object_ids(&self) -> &wgpu::Buffer {
        &self.shadow.visible_object_ids
    }

    #[inline]
    pub(super) fn shadow_indirect_args(&self) -> &wgpu::Buffer {
        &self.shadow.indirect_args
    }

    #[inline]
    pub(super) fn shadow_object_table_bind_group(&self) -> &wgpu::BindGroup {
        &self
            .shadow
            .object_table_bind_group
            .as_ref()
            .expect("shadow object_table bind group initialized before indirect draw")
            .1
    }

    #[inline]
    pub(super) fn meshlet_indirect_args(&self) -> &wgpu::Buffer {
        &self.meshlet.indirect_args
    }

    #[inline]
    pub(super) fn meshlet_visible_object_ids(&self) -> &wgpu::Buffer {
        &self.meshlet.visible_object_ids
    }

    #[inline]
    pub(super) fn meshlet_draw_counts(&self) -> &wgpu::Buffer {
        &self.meshlet.draw_counts
    }

    #[inline]
    pub(super) fn meshlet_object_table_bind_group(&self) -> &wgpu::BindGroup {
        &self
            .meshlet
            .object_table_bind_group
            .as_ref()
            .expect("meshlet object_table bind group initialized before meshlet draw")
            .1
    }

    #[inline]
    pub(super) fn ensure_indirect_pipeline(
        &mut self,
        inputs: IndirectPipelineInputs<'_>,
        key: IndirectPipelineKey,
    ) {
        self.indirect_pipelines.ensure(inputs, key);
    }

    #[inline]
    pub(super) fn indirect_pipeline(
        &self,
        key: IndirectPipelineKey,
        compact_vertex: bool,
    ) -> &wgpu::RenderPipeline {
        self.indirect_pipelines.get(key, compact_vertex)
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
    pub(super) fn meshlet_cull_dispatches(&self) -> u64 {
        self.meshlet.dispatches
    }

    #[inline]
    pub(super) fn meshlet_cull_skipped_dispatches(&self) -> u64 {
        self.meshlet.skipped_dispatches
    }

    #[inline]
    pub(super) fn last_view_meshlet_batches(&self) -> u32 {
        self.meshlet.last_view_batches
    }

    #[inline]
    pub(super) fn last_view_meshlet_tasks(&self) -> u32 {
        self.meshlet.last_view_tasks
    }

    #[inline]
    pub(super) fn visible_object_id_bytes_allocated(&self) -> usize {
        self.camera.visible_object_ids_capacity * std::mem::size_of::<u32>()
    }

    #[inline]
    pub(super) fn mdi_count_draw_calls(&self) -> u64 {
        self.camera.mdi_count_draw_calls
    }

    #[inline]
    pub(super) fn note_mdi_count_calls(&mut self, calls: u32) {
        self.camera.mdi_count_draw_calls = self
            .camera
            .mdi_count_draw_calls
            .saturating_add(u64::from(calls));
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
    pub(super) fn meshlet_draw_slot(&self, batch_index: usize) -> Option<MeshletDrawSlot> {
        self.batch_meshlet_slots.get(batch_index).copied().flatten()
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
        self.meshlet.invalidate();
        self.unified_table.invalidate();
    }

    /// Whether a pass took in the view's instance AABBs since the last call. A view with nothing
    /// to cull takes in none, so its dirty AABB slots are still due.
    pub(super) fn take_aabbs_synced(&mut self) -> bool {
        std::mem::take(&mut self.aabbs_synced)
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
        self.aabbs_synced = true;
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

    /// Inspect `visible_opaque` for GPU-cullable batches and large static `MegaBuffer`
    /// meshes (`>= 512` triangles), update persistent `ObjectTable` / `ObjectBounds`
    /// incrementally, and record:
    /// 1. One flat 100%-occupancy `flat_cull_objects` pass writing 4-byte `u32` `object_id`s
    ///    and atomically incrementing `DrawIndexedIndirectArgs.instance_count`.
    /// 2. One flat `cull_meshlets` pass (`meshlet_cull.wgsl`) for large static meshes
    ///    (`>= 512` tris) performing normal-cone backface + affine sphere frustum + Hi-Z culling.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_view<F, M, S, L>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        input: ViewCullInput<'_>,
        mut profiler: Option<&mut crate::gpu_profiler::GpuProfiler>,
        draw_range_for: F,
        is_mega_buffer: M,
        is_vertex_skinned: S,
        meshlet_range_for: L,
    ) where
        F: Fn(Geometry, Option<usize>) -> (u32, u32, i32),
        M: Fn(Geometry) -> bool,
        S: Fn(Geometry, Option<usize>) -> bool,
        L: Fn(Geometry) -> Option<MeshletRange>,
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
            camera_forward,
            camera_is_perspective,
            has_outline_pass,
            hiz,
            meshlet_buffer,
            meshlet_generation,
        } = input;

        self.batch_indirect_slots.clear();
        self.batch_meshlet_slots.clear();
        self.camera.last_view_batches = 0;
        self.camera.last_view_input_instances = 0;
        self.camera.last_view_lod_batches = 0;
        self.camera.last_view_lod_instances = 0;
        self.camera.last_view_mdi_calls = 0;
        self.camera.last_view_mdi_coalesced_draws = 0;
        self.meshlet.last_view_batches = 0;
        self.meshlet.last_view_tasks = 0;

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
        let mut pending_meshlet_batches: Vec<(usize, bool, MeshletRange)> = Vec::new();
        let mut total_meshlet_tasks = 0u32;
        let mut max_dynamic_end = 0usize;
        let mut total_object_ids_needed = 0usize;
        let mut lod_batches = 0u32;
        let mut lod_instances = 0u32;

        for (draw_order, &(batch_index, is_inside)) in visible_opaque.iter().enumerate() {
            let batch = &batches[batch_index];
            if batch.blended || batch.morph.is_some() || batch.world_bounds.is_none() {
                continue;
            }
            // Indirect object_id vertex path replaces @group(3) skin/morph with ObjectTable,
            // so skip any batch that still requires vertex-shader skinning (non-pre-skinned).
            if is_vertex_skinned(batch.geometry, batch.skin) {
                continue;
            }
            // Per-instance outline identity depends on `@builtin(instance_index)` matching
            // the original uncompacted instance index; keep such batches on the direct path.
            if has_outline_pass && f32::from_bits(batch.material.parameters[10]) >= 1024.0 {
                continue;
            }
            let count = batch.end.saturating_sub(batch.start);
            if count == 0 {
                continue;
            }

            let has_lod = batch.lod_chain.is_some();
            // Route large static MegaBuffer meshes (>= 512 tris) into the 64-triangle
            // meshlet normal-cone + frustum compute cull pass when dynamic-table backed
            // and within per-view task budget!
            if self.meshlet_cull_enabled
                && !has_lod
                && batch.skin.is_none()
                && batch.static_instances.is_none()
                && meshlet_buffer.is_some()
                && let Some(mrange) = meshlet_range_for(batch.geometry)
                && let Some(batch_tasks) = count.checked_mul(mrange.meshlet_count)
                && total_meshlet_tasks.saturating_add(batch_tasks) <= MAX_MESHLET_TASKS_PER_VIEW
            {
                pending_meshlet_batches.push((batch_index, is_inside, mrange));
                total_meshlet_tasks = total_meshlet_tasks.saturating_add(batch_tasks);
                continue;
            }

            let is_mega = !has_lod && is_mega_buffer(batch.geometry);
            let min_batch_instances = if is_mega {
                1
            } else {
                default_min_batch_instances
            };
            if is_inside && !has_lod && !hiz_active && !(is_mega && self.mdi_enabled) {
                continue;
            }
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
            // Each LOD level gets its own disjoint slice of 4-byte `object_id`s so
            // `flat_cull_objects` atomically writes in 1 single pass with zero prefix scan!
            total_object_ids_needed =
                total_object_ids_needed.saturating_add((count as usize) * usize::from(lod_count));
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

        let (planes, frustum_finite, frustum_bits) = pack_frustum_planes(frustum);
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

        // --- Pass A: 64-triangle MegaBuffer meshlet culling (for large static meshes >= 512 tris) ---
        if !pending_meshlet_batches.is_empty()
            && let Some(m_buf) = meshlet_buffer
        {
            self.prepare_meshlet_cull_pass(
                device,
                queue,
                encoder,
                batches,
                &pending_meshlet_batches,
                total_meshlet_tasks,
                dynamic_instance_buffer,
                dynamic_instance_gen,
                dynamic_instance_data_revision,
                m_buf,
                meshlet_generation,
                planes,
                frustum_finite,
                camera_eye,
                camera_forward,
                camera_is_perspective,
                hiz_enabled_flag,
                prev_view_proj,
                hiz_params,
                hiz_external_view,
                hiz_view_gen,
                hiz_frame_gen,
                profiler.as_deref_mut(),
            );
        }

        if self.camera.pending_batches.is_empty() {
            return;
        }

        // --- Pass B: 1 flat 100%-occupancy object cull pass writing 4-byte `object_id`s ---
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

        // Determine distinct source buffers (`static_buf_id`). Single-source binds directly
        // with ZERO copy; multi-source admits immutable static sets ONCE into `unified_table`.
        self.camera.source_ids_scratch.clear();
        for item in &self.camera.pending_batches {
            if !self.camera.source_ids_scratch.contains(&item.static_buf_id) {
                self.camera.source_ids_scratch.push(item.static_buf_id);
            }
        }
        self.camera.source_ids_scratch.sort_unstable();
        let multi_source = self.camera.source_ids_scratch.len() > 1;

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

        let source_bases: FastMap<u64, u32> = if multi_source {
            self.unified_table.sync_multi_source(
                device,
                queue,
                encoder,
                &self.copy_bind_group_layout,
                &self.copy_static_pipeline,
                batches,
                &self.camera.pending_batches,
                dynamic_instance_buffer,
                &self.dynamic_aabb_buffer,
                dyn_gen,
                dyn_rev,
                aabb_rev,
                max_dynamic_end as u32,
            )
        } else {
            FastMap::default()
        };

        // Pack MeshDescs, IndirectTemplates, and CullItems into `cull_data_scratch`.
        self.camera.cull_data_scratch.clear();
        self.camera.uniform_scratch.clear();
        self.camera.frustum_dispatches.clear();
        self.camera.frustum_bits_scratch.clear();
        self.camera
            .frustum_bits_scratch
            .extend_from_slice(&frustum_bits);
        if lod_batches > 0 {
            self.camera
                .frustum_bits_scratch
                .extend_from_slice(&camera_eye.to_array().map(f32::to_bits));
        }
        if hiz_enabled_flag != 0 {
            for col in &prev_view_proj {
                for &f in col {
                    self.camera.frustum_bits_scratch.push(f.to_bits());
                }
            }
        }

        let mesh_desc_base = 0u32;
        let mut templates = vec![DrawIndexedIndirectArgs::default(); indirect_slot as usize];
        let mut dst_cursor = 0u32;
        let mut total_input_instances = 0u32;

        for item in &self.camera.pending_batches {
            let mut dst_bases = [0u32; MAX_BATCH_LODS];
            for (lod, dst_base) in dst_bases
                .iter_mut()
                .enumerate()
                .take(item.lod_count as usize)
            {
                *dst_base = dst_cursor;
                let slot = item.indirect_slots[lod] as usize;
                templates[slot] = DrawIndexedIndirectArgs {
                    index_count: item.index_counts[lod],
                    instance_count: 0,
                    first_index: item.first_indices[lod],
                    base_vertex: item.base_vertices[lod] as i32,
                    first_instance: dst_cursor,
                };
                dst_cursor = dst_cursor.saturating_add(item.count);
            }
            let desc = MeshDesc {
                indirect_slots: item.indirect_slots,
                dst_bases,
                lod_thresholds_bits: item.lod_thresholds_bits,
                meta: [
                    u32::from(item.lod_count),
                    u32::from(item.skip_frustum),
                    0,
                    0,
                ],
            };
            self.camera
                .cull_data_scratch
                .extend_from_slice(&desc.to_words());
            total_input_instances = total_input_instances.saturating_add(item.count);
        }

        let indirect_template_base = self.camera.cull_data_scratch.len() as u32;
        for tmpl in &templates {
            let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(tmpl));
            self.camera.cull_data_scratch.extend_from_slice(words);
        }

        let item_base = self.camera.cull_data_scratch.len() as u32;
        for (mesh_idx, item) in self.camera.pending_batches.iter().enumerate() {
            let table_base = if multi_source {
                source_bases[&item.static_buf_id]
            } else {
                0
            };
            let mesh_and_flags = ((mesh_idx as u32) << 2) | u32::from(item.skip_frustum);
            for local in 0..item.count {
                self.camera.cull_data_scratch.push(
                    table_base
                        .saturating_add(item.src_start)
                        .saturating_add(local),
                );
                self.camera.cull_data_scratch.push(mesh_and_flags);
            }
        }

        self.camera.uniform_scratch.push(CullUniformSlot {
            uniforms: CullUniforms {
                planes,
                counts: [
                    total_input_instances,
                    indirect_slot,
                    frustum_finite,
                    hiz_enabled_flag,
                ],
                layout_offsets: [mesh_desc_base, indirect_template_base, item_base, 0],
                camera_pos,
                prev_view_proj,
                hiz_params,
            },
            _pad: [0; 24],
        });
        self.camera.frustum_dispatches.push(FrustumDispatch {
            uniform_slot: 0,
            item_count: total_input_instances,
        });

        let (obj_table_buf, obj_bounds_buf, obj_table_key, bounds_gen) = if multi_source {
            (
                self.unified_table.instances.as_ref().unwrap(),
                self.unified_table.bounds.as_ref().unwrap(),
                [u64::MAX, self.unified_table.generation],
                self.unified_table.generation,
            )
        } else {
            let only_id = self.camera.source_ids_scratch[0];
            if only_id == 0 {
                (
                    dynamic_instance_buffer,
                    &self.dynamic_aabb_buffer,
                    [0, dynamic_instance_gen],
                    self.dynamic_aabb_generation,
                )
            } else {
                let sample = &batches[self.camera.pending_batches[0].batch_index];
                (
                    sample
                        .static_instances
                        .as_ref()
                        .expect("static batch has instances"),
                    sample
                        .static_bounds
                        .as_ref()
                        .expect("static batch has bounds"),
                    [only_id, 1],
                    only_id,
                )
            }
        };

        self.camera.finish_dispatch(
            (device, queue),
            encoder,
            DispatchPipelines {
                bind_group_layout: &self.bind_group_layout,
                object_table_layout: self.indirect_pipelines.object_table_layout(),
                reset: &self.reset_pipeline,
                flat_cull: &self.flat_cull_pipeline,
            },
            obj_table_buf,
            obj_bounds_buf,
            obj_table_key,
            bounds_gen,
            dyn_gen,
            dyn_rev,
            aabb_rev,
            hiz_external_view.unwrap_or(&self.hiz_placeholder_view),
            hiz_view_gen,
            hiz_frame_gen,
            DispatchCounts {
                total_object_ids_needed,
                indirect_slot,
                total_input_instances,
                lod_batches,
                lod_instances,
                pass_label: "GPU flat 100%-occupancy object cull (4B object_id)",
            },
            profiler,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_meshlet_cull_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        batches: &[Batch],
        pending: &[(usize, bool, MeshletRange)],
        total_tasks: u32,
        object_table_buf: &wgpu::Buffer,
        object_table_gen: u64,
        dynamic_inst_rev: u64,
        meshlet_buf: &wgpu::Buffer,
        meshlet_gen: u64,
        planes: [GpuFrustumPlane; 6],
        frustum_finite: u32,
        camera_eye: Vec3,
        camera_forward: Vec3,
        camera_is_perspective: bool,
        hiz_enabled_flag: u32,
        prev_view_proj: [[f32; 4]; 4],
        hiz_params: [f32; 4],
        hiz_external_view: Option<&wgpu::TextureView>,
        hiz_view_gen: u64,
        hiz_frame_gen: u64,
        profiler: Option<&mut crate::gpu_profiler::GpuProfiler>,
    ) {
        let hiz_view = hiz_external_view.unwrap_or(&self.hiz_placeholder_view);
        let group_count = pending.len() as u32;
        self.batch_meshlet_slots.resize(batches.len(), None);
        self.meshlet.metadata_scratch.clear();
        let tasks_base = 0u32;

        // Pack MeshletTask (4 u32s each): [object_id, meshlet_idx, group_idx, flags]
        for (group_idx, &(batch_index, is_inside, range)) in pending.iter().enumerate() {
            let batch = &batches[batch_index];
            let flags = u32::from(batch.cull_back) | (u32::from(is_inside) << 1);
            for obj_id in batch.start..batch.end {
                for m_off in 0..range.meshlet_count {
                    self.meshlet.metadata_scratch.push(obj_id);
                    self.meshlet
                        .metadata_scratch
                        .push(range.first_meshlet.saturating_add(m_off));
                    self.meshlet.metadata_scratch.push(group_idx as u32);
                    self.meshlet.metadata_scratch.push(flags);
                }
            }
        }

        // Pack MeshletGroup (4 u32s each): [indirect_base, obj_id_base, max_draws, 0]
        let groups_base = self.meshlet.metadata_scratch.len() as u32;
        let indirect_stride = std::mem::size_of::<DrawIndexedIndirectArgs>() as u64;
        let count_stride = std::mem::size_of::<u32>() as u64;
        let mut cursor = 0u32;
        for (group_idx, &(batch_index, _, range)) in pending.iter().enumerate() {
            let batch = &batches[batch_index];
            let max_draws = batch.end.saturating_sub(batch.start) * range.meshlet_count;
            self.meshlet.metadata_scratch.push(cursor);
            self.meshlet.metadata_scratch.push(cursor);
            self.meshlet.metadata_scratch.push(max_draws);
            self.meshlet.metadata_scratch.push(0);
            self.batch_meshlet_slots[batch_index] = Some(MeshletDrawSlot {
                indirect_offset: u64::from(cursor) * indirect_stride,
                count_offset: (group_idx as u64) * count_stride,
                max_draws,
            });
            cursor = cursor.saturating_add(max_draws);
        }

        let mut output_reallocated = false;
        if (total_tasks as usize) > self.meshlet.indirect_capacity {
            self.meshlet.indirect_capacity = (total_tasks as usize).next_power_of_two();
            self.meshlet.indirect_args =
                Self::create_indirect_buffer(device, self.meshlet.indirect_capacity);
            output_reallocated = true;
        }
        if (total_tasks as usize) > self.meshlet.visible_object_ids_capacity {
            self.meshlet.visible_object_ids_capacity = (total_tasks as usize).next_power_of_two();
            self.meshlet.visible_object_ids = Self::create_visible_object_ids_buffer(
                device,
                self.meshlet.visible_object_ids_capacity,
            );
            output_reallocated = true;
        }
        if (group_count as usize) > self.meshlet.draw_counts_capacity {
            self.meshlet.draw_counts_capacity = (group_count as usize).next_power_of_two();
            self.meshlet.draw_counts =
                Self::create_draw_count_buffer(device, self.meshlet.draw_counts_capacity);
            output_reallocated = true;
        }
        let obj_key = [0, object_table_gen];
        if self
            .meshlet
            .object_table_bind_group
            .as_ref()
            .is_none_or(|(k, _)| *k != obj_key)
        {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU meshlet ObjectTable vertex @group(3)"),
                layout: self.indirect_pipelines.object_table_layout(),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: object_table_buf.as_entire_binding(),
                }],
            });
            self.meshlet.object_table_bind_group = Some((obj_key, bg));
            output_reallocated = true;
        }
        if output_reallocated {
            self.meshlet.output_generation = self.meshlet.output_generation.wrapping_add(1);
            self.meshlet.last_signature = None;
        }
        if self.meshlet.metadata_scratch.len() > self.meshlet.metadata_capacity {
            self.meshlet.metadata_capacity =
                self.meshlet.metadata_scratch.len().next_power_of_two();
            self.meshlet.metadata_buffer = Self::create_u32_buffer(
                device,
                "GPU meshlet cull tasks and groups",
                self.meshlet.metadata_capacity,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            );
            self.meshlet.metadata_generation = self.meshlet.metadata_generation.wrapping_add(1);
        }

        let uniforms = MeshletCullUniforms {
            planes,
            counts: [total_tasks, group_count, frustum_finite, hiz_enabled_flag],
            layout_offsets: [tasks_base, groups_base, 0, 0],
            camera_pos: [
                camera_eye.x,
                camera_eye.y,
                camera_eye.z,
                if camera_is_perspective { 1.0 } else { 0.0 },
            ],
            camera_forward: [camera_forward.x, camera_forward.y, camera_forward.z, 0.0],
            prev_view_proj,
            hiz_params,
        };
        let uniform_words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&uniforms));

        self.meshlet.last_view_batches = group_count;
        self.meshlet.last_view_tasks = total_tasks;

        let can_skip = self.meshlet.last_signature.as_ref().is_some_and(|prev| {
            prev.uniform_bits == uniform_words
                && prev.metadata == self.meshlet.metadata_scratch
                && prev.object_table_key == obj_key
                && prev.meshlet_gen == meshlet_gen
                && prev.dynamic_inst_rev == dynamic_inst_rev
                && prev.hiz_frame_gen == hiz_frame_gen
                && prev.output_generation == self.meshlet.output_generation
        });
        if can_skip {
            self.meshlet.skipped_dispatches = self.meshlet.skipped_dispatches.saturating_add(1);
            return;
        }

        queue.write_buffer(
            &self.meshlet.uniform_buffer,
            0,
            bytemuck::bytes_of(&uniforms),
        );
        let meta_changed = self
            .meshlet
            .last_signature
            .as_ref()
            .is_none_or(|prev| prev.metadata != self.meshlet.metadata_scratch)
            || output_reallocated;
        if meta_changed {
            queue.write_buffer(
                &self.meshlet.metadata_buffer,
                0,
                bytemuck::cast_slice(&self.meshlet.metadata_scratch),
            );
        }

        let bg_key = [
            object_table_gen,
            meshlet_gen,
            self.meshlet.metadata_generation,
            self.meshlet.output_generation,
            hiz_view_gen,
            0,
        ];
        if self
            .meshlet
            .bind_group
            .as_ref()
            .is_none_or(|(k, _)| *k != bg_key)
        {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU meshlet cull bind group"),
                layout: &self.meshlet_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.meshlet.uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: object_table_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: meshlet_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.meshlet.metadata_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.meshlet.indirect_args.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: self.meshlet.visible_object_ids.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: self.meshlet.draw_counts.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(hiz_view),
                    },
                ],
            });
            self.meshlet.bind_group = Some((bg_key, bg));
        }

        // Hardware zero-fill active indirect args (`instance_count = 0`) and draw counts on GPU!
        encoder.clear_buffer(
            &self.meshlet.indirect_args,
            0,
            Some(u64::from(total_tasks) * indirect_stride),
        );
        encoder.clear_buffer(
            &self.meshlet.draw_counts,
            0,
            Some(u64::from(group_count) * count_stride),
        );

        {
            let bg = &self.meshlet.bind_group.as_ref().unwrap().1;
            let timestamp_writes = profiler
                .and_then(|p| p.begin_compute_pass(crate::gpu_profiler::PassCategory::Cull));
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU 64-tri MegaBuffer meshlet normal-cone/frustum cull"),
                timestamp_writes,
            });
            pass.set_pipeline(&self.meshlet_cull_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.dispatch_workgroups(total_tasks.div_ceil(WORKGROUP_SIZE), 1, 1);
        }

        self.meshlet.dispatches = self.meshlet.dispatches.saturating_add(1);
        self.meshlet.last_signature = Some(MeshletDispatchSignature {
            uniform_bits: uniform_words.to_vec(),
            metadata: self.meshlet.metadata_scratch.clone(),
            object_table_key: obj_key,
            meshlet_gen,
            dynamic_inst_rev,
            hiz_frame_gen,
            output_generation: self.meshlet.output_generation,
        });
    }

    /// Inspect all active shadow frustums (directional cascades + local shadow-atlas faces)
    /// and record ONE flat compute pass populating disjoint 4-byte `visible_object_ids` slices
    /// and contiguous `DrawIndexedIndirectArgs` before any shadow render pass opens.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_shadow_passes<F, M, S>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        input: ShadowCullInput<'_>,
        profiler: Option<&mut crate::gpu_profiler::GpuProfiler>,
        draw_range_for: F,
        is_mega_buffer: M,
        is_vertex_skinned: S,
    ) where
        F: Fn(Geometry, Option<usize>) -> (u32, u32, i32),
        M: Fn(Geometry) -> bool,
        S: Fn(Geometry, Option<usize>) -> bool,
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
        let mut total_object_ids_needed = 0usize;
        let mut lod_batches = 0u32;
        let mut lod_instances = 0u32;

        for (frustum_idx, sf) in shadow_frustums.iter().enumerate() {
            for (draw_order, &(batch_index, is_inside)) in visible_shadow
                [sf.visible_start..sf.visible_end]
                .iter()
                .enumerate()
            {
                let batch = &batches[batch_index];
                if batch.blended
                    || !batch.casts_shadow
                    || batch.morph.is_some()
                    || batch.world_bounds.is_none()
                    || is_vertex_skinned(batch.geometry, batch.skin)
                {
                    continue;
                }
                let has_lod = batch.lod_chain.is_some();
                let is_mega = !has_lod
                    && batch.skin.is_none()
                    && batch.morph.is_none()
                    && is_mega_buffer(batch.geometry);
                let joined = is_mega && self.mdi_enabled && self.join_small_shadows;
                let min_batch_instances = if joined {
                    1
                } else {
                    GPU_CULL_MIN_BATCH_INSTANCES
                };
                if is_inside && !has_lod && !joined {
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
                total_object_ids_needed = total_object_ids_needed
                    .saturating_add((count as usize) * usize::from(lod_count));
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

        self.shadow.source_ids_scratch.clear();
        for item in &self.shadow.pending_batches {
            if !self.shadow.source_ids_scratch.contains(&item.static_buf_id) {
                self.shadow.source_ids_scratch.push(item.static_buf_id);
            }
        }
        self.shadow.source_ids_scratch.sort_unstable();
        let multi_source = self.shadow.source_ids_scratch.len() > 1;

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

        let source_bases: FastMap<u64, u32> = if multi_source {
            self.unified_table.sync_multi_source(
                device,
                queue,
                encoder,
                &self.copy_bind_group_layout,
                &self.copy_static_pipeline,
                batches,
                &self.shadow.pending_batches,
                dynamic_instance_buffer,
                &self.dynamic_aabb_buffer,
                dyn_gen,
                dyn_rev,
                aabb_rev,
                max_dynamic_end as u32,
            )
        } else {
            FastMap::default()
        };

        self.shadow
            .pending_batches
            .sort_by_key(|item| (item.frustum_idx, item.draw_order));

        self.shadow.cull_data_scratch.clear();
        self.shadow.uniform_scratch.clear();
        self.shadow.frustum_dispatches.clear();
        self.shadow.frustum_bits_scratch.clear();

        if lod_batches > 0 {
            self.shadow
                .frustum_bits_scratch
                .extend_from_slice(&camera_eye.to_array().map(f32::to_bits));
        }
        let camera_pos = [camera_eye.x, camera_eye.y, camera_eye.z, 0.0];

        let mesh_desc_base = 0u32;
        let mut templates = vec![DrawIndexedIndirectArgs::default(); indirect_slot as usize];
        let mut dst_cursor = 0u32;
        let mut total_input_instances = 0u32;

        for item in &self.shadow.pending_batches {
            let mut dst_bases = [0u32; MAX_BATCH_LODS];
            for (lod, dst_base) in dst_bases
                .iter_mut()
                .enumerate()
                .take(item.lod_count as usize)
            {
                *dst_base = dst_cursor;
                let slot = item.indirect_slots[lod] as usize;
                templates[slot] = DrawIndexedIndirectArgs {
                    index_count: item.index_counts[lod],
                    instance_count: 0,
                    first_index: item.first_indices[lod],
                    base_vertex: item.base_vertices[lod] as i32,
                    first_instance: dst_cursor,
                };
                dst_cursor = dst_cursor.saturating_add(item.count);
            }
            let desc = MeshDesc {
                indirect_slots: item.indirect_slots,
                dst_bases,
                lod_thresholds_bits: item.lod_thresholds_bits,
                meta: [
                    u32::from(item.lod_count),
                    u32::from(item.skip_frustum),
                    0,
                    0,
                ],
            };
            self.shadow
                .cull_data_scratch
                .extend_from_slice(&desc.to_words());
            total_input_instances = total_input_instances.saturating_add(item.count);
        }

        let indirect_template_base = self.shadow.cull_data_scratch.len() as u32;
        for tmpl in &templates {
            let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(tmpl));
            self.shadow.cull_data_scratch.extend_from_slice(words);
        }

        let item_base = self.shadow.cull_data_scratch.len() as u32;
        let mut item_cursor = 0u32;
        let mut i = 0usize;
        while i < self.shadow.pending_batches.len()
            && self.shadow.frustum_dispatches.len() < MAX_DISPATCH_GROUPS
        {
            let frustum_idx = self.shadow.pending_batches[i].frustum_idx;
            let group_start = i;
            let mut frustum_items = 0u32;
            while i < self.shadow.pending_batches.len()
                && self.shadow.pending_batches[i].frustum_idx == frustum_idx
            {
                let item = &self.shadow.pending_batches[i];
                let table_base = if multi_source {
                    source_bases[&item.static_buf_id]
                } else {
                    0
                };
                let mesh_and_flags = ((i as u32) << 2) | u32::from(item.skip_frustum);
                for local in 0..item.count {
                    self.shadow.cull_data_scratch.push(
                        table_base
                            .saturating_add(item.src_start)
                            .saturating_add(local),
                    );
                    self.shadow.cull_data_scratch.push(mesh_and_flags);
                }
                frustum_items = frustum_items.saturating_add(item.count);
                i += 1;
            }
            let _ = group_start;
            let (planes, frustum_finite, frustum_bits) =
                pack_frustum_planes(&shadow_frustums[frustum_idx].frustum);
            self.shadow
                .frustum_bits_scratch
                .extend_from_slice(&frustum_bits);
            let uniform_slot = self.shadow.uniform_scratch.len() as u32;
            self.shadow.uniform_scratch.push(CullUniformSlot {
                uniforms: CullUniforms {
                    planes,
                    counts: [frustum_items, indirect_slot, frustum_finite, 0],
                    layout_offsets: [
                        mesh_desc_base,
                        indirect_template_base,
                        item_base,
                        item_cursor,
                    ],
                    camera_pos,
                    prev_view_proj: glam::Mat4::IDENTITY.to_cols_array_2d(),
                    hiz_params: [1.0, 1.0, 0.0, HIZ_DEPTH_EPSILON],
                },
                _pad: [0; 24],
            });
            self.shadow.frustum_dispatches.push(FrustumDispatch {
                uniform_slot,
                item_count: frustum_items,
            });
            item_cursor = item_cursor.saturating_add(frustum_items);
        }

        let (obj_table_buf, obj_bounds_buf, obj_table_key, bounds_gen) = if multi_source {
            (
                self.unified_table.instances.as_ref().unwrap(),
                self.unified_table.bounds.as_ref().unwrap(),
                [u64::MAX, self.unified_table.generation],
                self.unified_table.generation,
            )
        } else {
            let only_id = self.shadow.source_ids_scratch[0];
            if only_id == 0 {
                (
                    dynamic_instance_buffer,
                    &self.dynamic_aabb_buffer,
                    [0, dynamic_instance_gen],
                    self.dynamic_aabb_generation,
                )
            } else {
                let sample = &batches[self.shadow.pending_batches[0].batch_index];
                (
                    sample
                        .static_instances
                        .as_ref()
                        .expect("static batch has instances"),
                    sample
                        .static_bounds
                        .as_ref()
                        .expect("static batch has bounds"),
                    [only_id, 1],
                    only_id,
                )
            }
        };

        self.shadow.finish_dispatch(
            (device, queue),
            encoder,
            DispatchPipelines {
                bind_group_layout: &self.bind_group_layout,
                object_table_layout: self.indirect_pipelines.object_table_layout(),
                reset: &self.reset_pipeline,
                flat_cull: &self.flat_cull_pipeline,
            },
            obj_table_buf,
            obj_bounds_buf,
            obj_table_key,
            bounds_gen,
            dyn_gen,
            dyn_rev,
            aabb_rev,
            &self.hiz_placeholder_view,
            0,
            0,
            DispatchCounts {
                total_object_ids_needed,
                indirect_slot,
                total_input_instances,
                lod_batches,
                lod_instances,
                pass_label: "GPU flat shadow object cull (4B object_id)",
            },
            profiler,
        );
    }
}

struct DispatchPipelines<'a> {
    bind_group_layout: &'a wgpu::BindGroupLayout,
    object_table_layout: &'a wgpu::BindGroupLayout,
    reset: &'a wgpu::ComputePipeline,
    flat_cull: &'a wgpu::ComputePipeline,
}

pub(super) struct DynamicInstanceSource<'a> {
    pub(super) buffer: &'a wgpu::Buffer,
    pub(super) generation: u64,
    pub(super) data_revision: u64,
    pub(super) world_bounds: &'a [(Vec3, Vec3)],
    pub(super) dirty_aabb_slots: Option<&'a [u32]>,
}

struct DispatchCounts<'a> {
    total_object_ids_needed: usize,
    indirect_slot: u32,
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
    pub(super) camera_forward: Vec3,
    pub(super) camera_is_perspective: bool,
    pub(super) has_outline_pass: bool,
    pub(super) hiz: Option<HiZCullBinding<'a>>,
    pub(super) meshlet_buffer: Option<&'a wgpu::Buffer>,
    pub(super) meshlet_generation: u64,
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
    use crate::mega_buffer::MeshletDesc;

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
        assert!(!metal.batched_indirect_draws);

        let vulkan = GpuCullCapabilities::detect(
            wgpu::Backend::Vulkan,
            &full_downlevel,
            full_features,
            &full_limits,
        );
        assert!(vulkan.supported);
        assert!(vulkan.multi_draw_indirect);
        assert!(vulkan.multi_draw_indirect_count);
        assert!(vulkan.batched_indirect_draws);

        let webgpu = GpuCullCapabilities::detect(
            wgpu::Backend::BrowserWebGpu,
            &full_downlevel,
            wgpu::Features::INDIRECT_FIRST_INSTANCE,
            &full_limits,
        );
        assert!(webgpu.supported);
        assert!(!webgpu.multi_draw_indirect);
        assert!(!webgpu.batched_indirect_draws);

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
    fn indirect_args_mesh_desc_and_uniform_buffer_packing_match_wgsl_layout() {
        assert_eq!(std::mem::size_of::<DrawIndexedIndirectArgs>(), 20);
        assert_eq!(std::mem::align_of::<DrawIndexedIndirectArgs>(), 4);
        assert_eq!(std::mem::size_of::<GpuFrustumPlane>(), 48);
        assert_eq!(std::mem::size_of::<CullUniforms>(), 416);
        assert_eq!(std::mem::size_of::<CullUniformSlot>(), 512);
        assert_eq!(std::mem::size_of::<MeshletCullUniforms>(), 432);
        assert_eq!(std::mem::size_of::<GpuAabb>(), 32);
        assert_eq!(std::mem::size_of::<MeshDesc>(), 64);
        assert_eq!(std::mem::size_of::<MeshletDesc>(), 48);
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

        let desc = MeshDesc {
            indirect_slots: [4, 5, 6, 0],
            dst_bases: [0, 100, 200, 0],
            lod_thresholds_bits: [
                20.0f32.to_bits(),
                50.0f32.to_bits(),
                f32::MAX.to_bits(),
                f32::MAX.to_bits(),
            ],
            meta: [3, 1, 0, 0],
        };
        let packed = desc.to_words();
        assert_eq!(packed.len(), MESH_DESC_WORDS);
        assert_eq!(&packed[0..4], &[4, 5, 6, 0]);
        assert_eq!(&packed[4..8], &[0, 100, 200, 0]);
        assert_eq!(f32::from_bits(packed[8]), 20.0);
        assert_eq!(f32::from_bits(packed[9]), 50.0);
        assert_eq!(&packed[12..16], &[3, 1, 0, 0]);
    }

    #[test]
    fn gpu_cull_and_meshlet_cull_wgsl_validate_with_strict_naga_caps() {
        for (name, source, expected_eps) in [
            ("gpu_cull.wgsl", include_str!("gpu_cull.wgsl"), 3usize),
            (
                "meshlet_cull.wgsl",
                include_str!("meshlet_cull.wgsl"),
                1usize,
            ),
        ] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{name} must parse: {e}"));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} must pass strict WebGPU validation: {e}"));
            assert_eq!(
                module.entry_points.len(),
                expected_eps,
                "{name} entry count"
            );
        }
    }

    #[test]
    fn composed_indirect_object_id_mesh_shaders_validate_with_strict_naga_caps() {
        let default_prog = program_shader::default_program();
        for (perm, include_shadow) in [
            (program_shader::ShaderPermutation::Monolithic, true),
            (program_shader::ShaderPermutation::PbrBasic, false),
            (program_shader::ShaderPermutation::PbrAdvanced, false),
            (program_shader::ShaderPermutation::Unlit, false),
            (program_shader::ShaderPermutation::Toon, false),
            (program_shader::ShaderPermutation::SplatmapTerrain, false),
        ] {
            let base = program_shader::compose_mesh(
                &default_prog,
                program_shader::MeshShaderOptions {
                    permutation: perm,
                    tiled: false,
                    bindless_capacity: None,
                },
            );
            let indirect = compose_indirect_mesh_shader(&base, include_shadow);
            let module = naga::front::wgsl::parse_str(&indirect)
                .unwrap_or_else(|e| panic!("indirect {perm:?} must parse: {e}"));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("indirect {perm:?} must pass strict Naga validation: {e}"));
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|ep| ep.name == "_engine_vertex_main_indirect")
            );
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|ep| ep.name == "_engine_vertex_main_static_indirect")
            );
            if include_shadow {
                assert!(
                    module
                        .entry_points
                        .iter()
                        .any(|ep| ep.name == "_engine_vertex_shadow_indirect")
                );
                assert!(
                    module
                        .entry_points
                        .iter()
                        .any(|ep| ep.name == "_engine_vertex_shadow_depth_static_indirect")
                );
            }
        }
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
