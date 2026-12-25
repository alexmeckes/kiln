//! GPU pre-skinning compute pass for compute-capable desktop adapters.
//!
//! Deforms rigged mesh vertices once per frame in a single compute pass (`skin_compute.wgsl`)
//! into a transient deformed vertex buffer (`VERTEX | STORAGE | COPY_SRC`), writing out
//! rigid-identity joint/weight lanes so shadow cascades, Z-prepass, outline prepass, and main
//! color passes can draw the pre-skinned slice directly without re-evaluating skeletal
//! matrix blends in every vertex shader invocation.
//!
//! Gracefully reports `supported: false` on `wasm32` / WebGL2 or adapters lacking compute
//! shaders or at least 3 storage buffers per shader stage, allocating zero GPU resources.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use serde::Serialize;
use std::cell::Cell;
use std::num::NonZeroU64;

/// Embedded WGSL source for the GPU pre-skinning compute shader.
pub const SKIN_COMPUTE_WGSL: &str = include_str!("skin_compute.wgsl");

/// Compute workgroup width (`@workgroup_size(64, 1, 1)`).
pub const SKIN_WORKGROUP_SIZE: u32 = 64;

/// Exact byte stride of one packed `Vertex` / `GpuSkinVertex` / WGSL `SkinVertex`.
pub const SKIN_VERTEX_STRIDE: usize = 88;

/// Hard upper bound on deformed vertices buffered per frame (matches `renderer_skin`).
pub const MAX_DEFORMED_VERTICES: usize = 2_000_000;

/// Minimum storage buffers per shader stage required by `skin_compute.wgsl`
/// (`src_vertices`, `dst_vertices`, `joint_palette`).
pub const MIN_STORAGE_BUFFERS: u32 = 3;

const INITIAL_VERTEX_CAPACITY: usize = 4_096;
const INITIAL_PALETTE_MATRICES: usize = 256;
const INITIAL_DISPATCH_CAPACITY: usize = 64;
const MATRIX_BYTES: usize = std::mem::size_of::<[[f32; 4]; 4]>();
const HEADER_BYTES: usize = std::mem::size_of::<SkinDispatchHeader>();

/// 88-byte mesh vertex layout matching `renderer::Vertex` and WGSL `SkinVertex` byte-for-byte.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuSkinVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub uv1: [f32; 2],
    pub joints: [u16; 4],
    pub color: [u16; 4],
    pub weights: [f32; 4],
    pub tangent: [f32; 4],
}

const _: () = assert!(cfg!(target_endian = "little"));
const _: () = assert!(std::mem::size_of::<GpuSkinVertex>() == SKIN_VERTEX_STRIDE);
const _: () = assert!(std::mem::size_of::<GpuSkinVertex>() == 88);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, position) == 0);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, normal) == 12);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, uv) == 24);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, uv1) == 32);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, joints) == 40);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, color) == 48);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, weights) == 56);
const _: () = assert!(std::mem::offset_of!(GpuSkinVertex, tangent) == 72);

/// Uniform dispatch header read by `skin_compute.wgsl` at `@group(0) @binding(3)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct SkinDispatchHeader {
    pub src_vertex_offset: u32,
    pub dst_vertex_offset: u32,
    pub vertex_count: u32,
    pub palette_offset: u32,
}

const _: () = assert!(std::mem::size_of::<SkinDispatchHeader>() == 16);
const _: () = assert!(MATRIX_BYTES == 64);

/// Slice of [`GpuPreSkinner::deformed_buffer`] populated by one enqueued pre-skinning dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreSkinnedSlice {
    /// First deformed vertex index in `deformed_buffer()`.
    pub vertex_offset: u32,
    /// Number of deformed vertices written for this mesh slice.
    pub vertex_count: u32,
    /// Byte offset (`vertex_offset * SKIN_VERTEX_STRIDE`) into `deformed_buffer()`.
    pub byte_offset: u64,
    /// Byte length (`vertex_count * SKIN_VERTEX_STRIDE`) of the deformed slice.
    pub byte_size: u64,
    /// Index of this mesh's dispatch within the current frame's compute pass.
    pub dispatch_index: u32,
}

/// Telemetry snapshot reported by [`GpuPreSkinner::stats`] and
/// `SceneRenderer::capabilities_json()["gpu_pre_skinning"]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GpuPreSkinningStats {
    pub supported: bool,
    pub enabled: bool,
    pub dispatches: u64,
    pub vertices_skinned: u64,
    pub reused_pass_draws: u64,
    pub buffer_bytes: usize,
}

/// Detect whether the active target, backend, downlevel capabilities, and device limits
/// support GPU pre-skinning compute passes (`false` on `wasm32` / WebGL2).
pub fn detect_supported(
    backend: wgpu::Backend,
    downlevel: &wgpu::DownlevelCapabilities,
    limits: &wgpu::Limits,
) -> bool {
    if cfg!(target_arch = "wasm32") {
        return false;
    }
    backend != wgpu::Backend::Gl
        && downlevel
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        && limits.max_storage_buffers_per_shader_stage >= MIN_STORAGE_BUFFERS
        && limits.max_compute_invocations_per_workgroup >= SKIN_WORKGROUP_SIZE
        && limits.max_compute_workgroup_size_x >= SKIN_WORKGROUP_SIZE
        && limits.max_compute_workgroups_per_dimension >= 64
        && limits.max_storage_buffer_binding_size >= (SKIN_VERTEX_STRIDE as u64) * 64
}

#[inline]
fn max_vertices_for_limits(limits: &wgpu::Limits) -> usize {
    let by_binding = (limits.max_storage_buffer_binding_size as usize) / SKIN_VERTEX_STRIDE;
    let by_buffer = (limits.max_buffer_size as usize) / SKIN_VERTEX_STRIDE;
    MAX_DEFORMED_VERTICES.min(by_binding).min(by_buffer)
}

#[inline]
fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

struct SkinComputePipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    uniform_stride: usize,
}

impl SkinComputePipeline {
    fn new(device: &wgpu::Device, pipeline_cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU pre-skinning compute shader"),
            source: wgpu::ShaderSource::Wgsl(SKIN_COMPUTE_WGSL.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU pre-skinning bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(SKIN_VERTEX_STRIDE as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(SKIN_VERTEX_STRIDE as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(MATRIX_BYTES as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(HEADER_BYTES as u64),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU pre-skinning pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU pre-skinning compute pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("skin_vertices"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let uniform_stride = align_up(
            HEADER_BYTES,
            (device.limits().min_uniform_buffer_offset_alignment as usize)
                .max(16)
                .next_power_of_two(),
        );
        Self {
            bind_group_layout,
            pipeline,
            uniform_stride,
        }
    }
}

struct PendingDispatch {
    src_buffer: wgpu::Buffer,
    header: SkinDispatchHeader,
}

/// Persistent GPU pre-skinning compute pass controller.
///
/// Allocates its compute pipeline and transient buffers lazily on the first non-empty
/// [`Self::record_pass`] call so scenes without animated meshes or WebGL2 adapters incur
/// zero GPU memory overhead.
pub struct GpuPreSkinner {
    supported: bool,
    enabled: bool,
    max_vertices: usize,
    pipeline: Option<SkinComputePipeline>,
    pipeline_cache: Option<wgpu::PipelineCache>,
    deformed_buffer: Option<wgpu::Buffer>,
    deformed_capacity: usize,
    deformed_buffer_generation: u64,
    palette_buffer: Option<wgpu::Buffer>,
    palette_capacity: usize,
    dispatch_buffer: Option<wgpu::Buffer>,
    dispatch_capacity: usize,
    dispatch_staging: Vec<u8>,
    pending_dispatches: Vec<PendingDispatch>,
    staged_palettes: Vec<[[f32; 4]; 4]>,
    next_vertex_offset: u32,
    dispatches: u64,
    vertices_skinned: u64,
    reused_pass_draws: Cell<u64>,
}

impl GpuPreSkinner {
    /// Construct a new pre-skinner with explicit support flag (auto-enabled when supported).
    pub fn new(supported: bool) -> Self {
        Self::with_max_vertices(supported, MAX_DEFORMED_VERTICES)
    }

    /// Construct a new pre-skinner from adapter/device capabilities (auto-enabled on
    /// native compute-capable adapters, gracefully disabled on `wasm32`/WebGL2).
    pub fn from_limits(
        backend: wgpu::Backend,
        downlevel: &wgpu::DownlevelCapabilities,
        limits: &wgpu::Limits,
    ) -> Self {
        let supported = detect_supported(backend, downlevel, limits);
        let max_vertices = if supported {
            max_vertices_for_limits(limits)
        } else {
            0
        };
        Self::with_max_vertices(supported, max_vertices)
    }

    fn with_max_vertices(supported: bool, max_vertices: usize) -> Self {
        Self {
            supported,
            enabled: supported,
            max_vertices: max_vertices.min(MAX_DEFORMED_VERTICES),
            pipeline: None,
            pipeline_cache: None,
            deformed_buffer: None,
            deformed_capacity: 0,
            deformed_buffer_generation: 0,
            palette_buffer: None,
            palette_capacity: 0,
            dispatch_buffer: None,
            dispatch_capacity: 0,
            dispatch_staging: Vec::new(),
            pending_dispatches: Vec::new(),
            staged_palettes: Vec::new(),
            next_vertex_offset: 0,
            dispatches: 0,
            vertices_skinned: 0,
            reused_pass_draws: Cell::new(0),
        }
    }

    /// Whether the active adapter/device supports GPU pre-skinning compute dispatches.
    #[inline]
    pub fn is_supported(&self) -> bool {
        self.supported
    }

    /// Whether GPU pre-skinning is currently both supported and enabled.
    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.supported && self.enabled
    }

    /// Attach or clear an optional `wgpu::PipelineCache` for lazy compute pipeline creation.
    pub fn set_pipeline_cache(&mut self, cache: Option<wgpu::PipelineCache>) {
        self.pipeline_cache = cache;
    }

    /// Enable or disable GPU pre-skinning. Always remains `false` when unsupported.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = self.supported && enabled;
        if !self.enabled {
            self.begin_frame();
        }
    }

    /// Reset per-frame staging queues before enqueuing skinned meshes for a new frame.
    pub fn begin_frame(&mut self) {
        self.pending_dispatches.clear();
        self.staged_palettes.clear();
        self.next_vertex_offset = 0;
    }

    /// Number of meshes currently queued for the next [`Self::record_pass`] call.
    #[inline]
    pub fn pending_dispatch_count(&self) -> usize {
        self.pending_dispatches.len()
    }

    /// Enqueue one skinned mesh primitive for deformation in the current frame's compute pass.
    ///
    /// `src_buffer` must include `wgpu::BufferUsages::STORAGE` and contain packed 88-byte
    /// `Vertex` / `GpuSkinVertex` elements. Returns `None` if disabled/unsupported, inputs
    /// are empty/out-of-bounds, or the frame would exceed [`MAX_DEFORMED_VERTICES`].
    pub fn enqueue_mesh(
        &mut self,
        src_buffer: &wgpu::Buffer,
        src_vertex_offset: u32,
        vertex_count: u32,
        palette: &[[[f32; 4]; 4]],
    ) -> Option<PreSkinnedSlice> {
        if !self.is_enabled()
            || vertex_count == 0
            || palette.is_empty()
            || palette.len() > engine_assets::MAX_JOINTS
        {
            return None;
        }
        let end_src_vertices = u64::from(src_vertex_offset).checked_add(u64::from(vertex_count))?;
        let required_src_bytes = end_src_vertices.checked_mul(SKIN_VERTEX_STRIDE as u64)?;
        if src_buffer.size() < required_src_bytes {
            return None;
        }
        let dst_vertex_offset = self.next_vertex_offset;
        let next_offset = dst_vertex_offset.checked_add(vertex_count)?;
        if next_offset as usize > self.max_vertices {
            return None;
        }
        let palette_offset = u32::try_from(self.staged_palettes.len()).ok()?;
        let dispatch_index = u32::try_from(self.pending_dispatches.len()).ok()?;

        self.staged_palettes.extend_from_slice(palette);
        self.next_vertex_offset = next_offset;
        self.pending_dispatches.push(PendingDispatch {
            src_buffer: src_buffer.clone(),
            header: SkinDispatchHeader {
                src_vertex_offset,
                dst_vertex_offset,
                vertex_count,
                palette_offset,
            },
        });

        Some(PreSkinnedSlice {
            vertex_offset: dst_vertex_offset,
            vertex_count,
            byte_offset: u64::from(dst_vertex_offset) * SKIN_VERTEX_STRIDE as u64,
            byte_size: u64::from(vertex_count) * SKIN_VERTEX_STRIDE as u64,
            dispatch_index,
        })
    }

    /// Record that downstream render passes (shadow cascades, Z-prepass, color pass, etc.)
    /// reused a pre-skinned vertex slice without re-running vertex-shader skinning.
    #[inline]
    pub fn record_reused_pass_draw(&self) {
        self.reused_pass_draws
            .set(self.reused_pass_draws.get().saturating_add(1));
    }

    /// Record `count` downstream pass draws reusing pre-skinned vertex slices.
    #[inline]
    pub fn record_reused_pass_draws(&self, count: u64) {
        if count > 0 {
            self.reused_pass_draws
                .set(self.reused_pass_draws.get().saturating_add(count));
        }
    }

    /// Upload staged palettes and dispatch headers, and record a single compute pass
    /// dispatching all queued skinned meshes into [`Self::deformed_buffer`].
    ///
    /// Returns the number of compute dispatches recorded.
    pub fn record_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) -> u32 {
        if !self.is_enabled() || self.pending_dispatches.is_empty() {
            return 0;
        }
        let required_vertices = self.next_vertex_offset as usize;
        let required_palettes = self.staged_palettes.len();
        let dispatch_count = self.pending_dispatches.len();
        if required_vertices == 0 || required_palettes == 0 {
            self.pending_dispatches.clear();
            return 0;
        }

        let device_max_vertices = max_vertices_for_limits(&device.limits());
        self.max_vertices = self.max_vertices.min(device_max_vertices);
        if required_vertices > self.max_vertices {
            self.pending_dispatches.clear();
            return 0;
        }

        let pipeline_cache = self.pipeline_cache.as_ref();
        let pipeline = self
            .pipeline
            .get_or_insert_with(|| SkinComputePipeline::new(device, pipeline_cache));
        let uniform_stride = pipeline.uniform_stride;

        if self.deformed_buffer.is_none() || required_vertices > self.deformed_capacity {
            let grown = required_vertices
                .max(INITIAL_VERTEX_CAPACITY)
                .next_power_of_two()
                .min(self.max_vertices);
            let capacity = grown.max(required_vertices);
            self.deformed_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU pre-skinning deformed vertices"),
                size: (capacity * SKIN_VERTEX_STRIDE) as u64,
                usage: wgpu::BufferUsages::VERTEX
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }));
            self.deformed_capacity = capacity;
            self.deformed_buffer_generation =
                self.deformed_buffer_generation.wrapping_add(1).max(1);
        }

        if self.palette_buffer.is_none() || required_palettes > self.palette_capacity {
            let capacity = required_palettes
                .max(INITIAL_PALETTE_MATRICES)
                .next_power_of_two();
            self.palette_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU pre-skinning joint palettes"),
                size: (capacity * MATRIX_BYTES) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.palette_capacity = capacity;
        }

        if self.dispatch_buffer.is_none() || dispatch_count > self.dispatch_capacity {
            let capacity = dispatch_count
                .max(INITIAL_DISPATCH_CAPACITY)
                .next_power_of_two();
            self.dispatch_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU pre-skinning dispatch headers"),
                size: (capacity * uniform_stride) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.dispatch_capacity = capacity;
        }

        let deformed_buffer = self
            .deformed_buffer
            .as_ref()
            .expect("deformed buffer allocated");
        let palette_buffer = self
            .palette_buffer
            .as_ref()
            .expect("palette buffer allocated");
        let dispatch_buffer = self
            .dispatch_buffer
            .as_ref()
            .expect("dispatch buffer allocated");

        queue.write_buffer(
            palette_buffer,
            0,
            bytemuck::cast_slice(&self.staged_palettes),
        );

        let total_dispatch_bytes = dispatch_count * uniform_stride;
        if self.dispatch_staging.len() < total_dispatch_bytes {
            self.dispatch_staging.resize(total_dispatch_bytes, 0);
        }
        for (i, dispatch) in self.pending_dispatches.iter().enumerate() {
            let start = i * uniform_stride;
            self.dispatch_staging[start..start + HEADER_BYTES]
                .copy_from_slice(bytemuck::bytes_of(&dispatch.header));
        }
        queue.write_buffer(
            dispatch_buffer,
            0,
            &self.dispatch_staging[..total_dispatch_bytes],
        );

        let header_binding_size = NonZeroU64::new(HEADER_BYTES as u64);
        let bind_groups: Vec<wgpu::BindGroup> = self
            .pending_dispatches
            .iter()
            .map(|dispatch| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("GPU pre-skinning dispatch bind group"),
                    layout: &pipeline.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: dispatch.src_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: deformed_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: palette_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: dispatch_buffer,
                                offset: 0,
                                size: header_binding_size,
                            }),
                        },
                    ],
                })
            })
            .collect();

        let mut total_vertices = 0u64;
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU pre-skinning compute pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline.pipeline);
            for (i, dispatch) in self.pending_dispatches.iter().enumerate() {
                let dynamic_offset = (i * uniform_stride) as u32;
                pass.set_bind_group(0, &bind_groups[i], &[dynamic_offset]);
                let workgroups = dispatch.header.vertex_count.div_ceil(SKIN_WORKGROUP_SIZE);
                pass.dispatch_workgroups(workgroups, 1, 1);
                total_vertices =
                    total_vertices.saturating_add(u64::from(dispatch.header.vertex_count));
            }
        }

        self.dispatches = self.dispatches.saturating_add(dispatch_count as u64);
        self.vertices_skinned = self.vertices_skinned.saturating_add(total_vertices);
        self.pending_dispatches.clear();
        dispatch_count as u32
    }

    /// Transient deformed vertex buffer populated by [`Self::record_pass`], if allocated.
    #[inline]
    pub fn deformed_buffer(&self) -> Option<&wgpu::Buffer> {
        self.deformed_buffer.as_ref()
    }

    /// Monotonic generation bumped whenever [`Self::deformed_buffer`] is allocated or resized.
    #[inline]
    pub fn deformed_buffer_generation(&self) -> u64 {
        self.deformed_buffer_generation
    }

    /// Total GPU buffer bytes currently allocated by this pre-skinner.
    #[inline]
    pub fn buffer_bytes(&self) -> usize {
        let deformed = self
            .deformed_buffer
            .as_ref()
            .map_or(0, |b| b.size() as usize);
        let palette = self
            .palette_buffer
            .as_ref()
            .map_or(0, |b| b.size() as usize);
        let dispatch = self
            .dispatch_buffer
            .as_ref()
            .map_or(0, |b| b.size() as usize);
        deformed.saturating_add(palette).saturating_add(dispatch)
    }

    /// Snapshot of support, enable state, cumulative dispatches/vertices/reuses, and GPU bytes.
    #[inline]
    pub fn stats(&self) -> GpuPreSkinningStats {
        GpuPreSkinningStats {
            supported: self.supported,
            enabled: self.is_enabled(),
            dispatches: self.dispatches,
            vertices_skinned: self.vertices_skinned,
            reused_pass_draws: self.reused_pass_draws.get(),
            buffer_bytes: self.buffer_bytes(),
        }
    }
}

/// CPU reference implementation of `skin_compute.wgsl` operating on [`GpuSkinVertex`].
pub fn deform_vertices_cpu(vertices: &[GpuSkinVertex], palette: &[Mat4]) -> Vec<GpuSkinVertex> {
    let mut out = Vec::with_capacity(vertices.len());
    for v in vertices {
        let m = |joint: u16| -> Mat4 {
            if palette.is_empty() {
                Mat4::IDENTITY
            } else {
                palette[usize::from(joint & 0xff).min(palette.len() - 1)]
            }
        };
        let skin = m(v.joints[0]) * v.weights[0]
            + m(v.joints[1]) * v.weights[1]
            + m(v.joints[2]) * v.weights[2]
            + m(v.joints[3]) * v.weights[3];

        let pos = skin.transform_point3(Vec3::from_array(v.position));

        let a = skin.x_axis.truncate();
        let b = skin.y_axis.truncate();
        let c = skin.z_axis.truncate();
        let c0 = b.cross(c);
        let det = a.dot(c0);
        let raw_normal = Vec3::from_array(v.normal);
        let normal = if det.is_finite() && det.abs() >= 1e-12 {
            let c1 = c.cross(a);
            let c2 = a.cross(b);
            let transformed = (c0 * raw_normal.x + c1 * raw_normal.y + c2 * raw_normal.z) / det;
            let len_sq = transformed.length_squared();
            if len_sq.is_finite() && len_sq > 1e-24 {
                transformed / len_sq.sqrt()
            } else {
                raw_normal
            }
        } else {
            raw_normal
        };

        let raw_tan = Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
        let skinned_tan = a * raw_tan.x + b * raw_tan.y + c * raw_tan.z;
        let tan_len_sq = skinned_tan.length_squared();
        let tan_xyz = if tan_len_sq.is_finite() && tan_len_sq > 1e-24 {
            skinned_tan / tan_len_sq.sqrt()
        } else {
            raw_tan
        };

        out.push(GpuSkinVertex {
            position: pos.to_array(),
            normal: normal.to_array(),
            uv: v.uv,
            uv1: v.uv1,
            joints: [0; 4],
            color: v.color,
            weights: [0.0; 4],
            tangent: [tan_xyz.x, tan_xyz.y, tan_xyz.z, v.tangent[3]],
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skin_compute_wgsl_validates_and_matches_rust_vertex_layout_byte_for_byte() {
        let module = naga::front::wgsl::parse_str(SKIN_COMPUTE_WGSL)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(SKIN_COMPUTE_WGSL)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("skin_compute.wgsl must pass strict naga validation");

        assert_eq!(module.entry_points.len(), 1);
        assert_eq!(module.entry_points[0].name, "skin_vertices");
        assert_eq!(
            module.entry_points[0].workgroup_size,
            [SKIN_WORKGROUP_SIZE, 1, 1]
        );

        // Verify WGSL storage layout of SkinVertex and SkinDispatchHeader matches Rust structs.
        let mut layouter = naga::proc::Layouter::default();
        layouter
            .update(module.to_ctx())
            .expect("naga layouter update");

        let mut found_vertex = false;
        let mut found_header = false;
        for (handle, ty) in module.types.iter() {
            if ty.name.as_deref() == Some("SkinVertex") {
                found_vertex = true;
                let layout = layouter[handle];
                assert_eq!(layout.size as usize, SKIN_VERTEX_STRIDE);
                assert_eq!(layout.size as usize, std::mem::size_of::<GpuSkinVertex>());
                assert_eq!(layout.alignment, naga::proc::Alignment::FOUR);
                if let naga::TypeInner::Struct { members, span } = &ty.inner {
                    assert_eq!(*span as usize, SKIN_VERTEX_STRIDE);
                    let offset_of = |name: &str| -> usize {
                        members
                            .iter()
                            .find(|m| m.name.as_deref() == Some(name))
                            .unwrap_or_else(|| panic!("missing WGSL member {name}"))
                            .offset as usize
                    };
                    assert_eq!(
                        offset_of("pos_x"),
                        std::mem::offset_of!(GpuSkinVertex, position)
                    );
                    assert_eq!(
                        offset_of("nrm_x"),
                        std::mem::offset_of!(GpuSkinVertex, normal)
                    );
                    assert_eq!(offset_of("uv_x"), std::mem::offset_of!(GpuSkinVertex, uv));
                    assert_eq!(offset_of("uv1_x"), std::mem::offset_of!(GpuSkinVertex, uv1));
                    assert_eq!(
                        offset_of("joints_01"),
                        std::mem::offset_of!(GpuSkinVertex, joints)
                    );
                    assert_eq!(
                        offset_of("color_rg"),
                        std::mem::offset_of!(GpuSkinVertex, color)
                    );
                    assert_eq!(
                        offset_of("weight_0"),
                        std::mem::offset_of!(GpuSkinVertex, weights)
                    );
                    assert_eq!(
                        offset_of("tan_x"),
                        std::mem::offset_of!(GpuSkinVertex, tangent)
                    );
                } else {
                    panic!("SkinVertex must be a struct");
                }
            } else if ty.name.as_deref() == Some("SkinDispatchHeader") {
                found_header = true;
                let layout = layouter[handle];
                assert_eq!(
                    layout.size as usize,
                    std::mem::size_of::<SkinDispatchHeader>()
                );
            }
        }
        assert!(found_vertex, "SkinVertex struct not found in WGSL");
        assert!(found_header, "SkinDispatchHeader struct not found in WGSL");
    }

    #[test]
    fn gpu_pre_skinner_detect_supported_rejects_webgl2_and_low_storage_limits() {
        let mut downlevel = wgpu::DownlevelCapabilities::default();
        downlevel.flags |= wgpu::DownlevelFlags::COMPUTE_SHADERS;

        let mut full_limits = wgpu::Limits::defaults();
        full_limits.max_storage_buffers_per_shader_stage = 8;

        assert!(!detect_supported(
            wgpu::Backend::Gl,
            &downlevel,
            &full_limits
        ));
        if cfg!(not(target_arch = "wasm32")) {
            assert!(detect_supported(
                wgpu::Backend::Metal,
                &downlevel,
                &full_limits
            ));
            assert!(detect_supported(
                wgpu::Backend::Vulkan,
                &downlevel,
                &full_limits
            ));
        }

        let mut two_storage = full_limits.clone();
        two_storage.max_storage_buffers_per_shader_stage = 2;
        assert!(!detect_supported(
            wgpu::Backend::Vulkan,
            &downlevel,
            &two_storage
        ));

        let no_compute = wgpu::DownlevelCapabilities {
            flags: wgpu::DownlevelFlags::empty(),
            ..Default::default()
        };
        assert!(!detect_supported(
            wgpu::Backend::Vulkan,
            &no_compute,
            &full_limits
        ));

        // Unsupported skinner stays disabled and allocates zero bytes.
        let mut unsupported = GpuPreSkinner::new(false);
        assert!(!unsupported.is_supported());
        assert!(!unsupported.is_enabled());
        unsupported.set_enabled(true);
        assert!(!unsupported.is_enabled());
        let stats = unsupported.stats();
        assert_eq!(
            stats,
            GpuPreSkinningStats {
                supported: false,
                enabled: false,
                dispatches: 0,
                vertices_skinned: 0,
                reused_pass_draws: 0,
                buffer_bytes: 0,
            }
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
    #[test]
    fn gpu_pre_skinning_compute_readback_matches_cpu_skin_deform_vertices() {
        use wgpu::util::DeviceExt;

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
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
        .expect("native GPU adapter required");

        let info = adapter.get_info();
        let downlevel = adapter.get_downlevel_capabilities();
        let limits = wgpu::Limits::defaults()
            .using_resolution(adapter.limits())
            .using_alignment(adapter.limits());
        assert!(
            detect_supported(info.backend, &downlevel, &limits),
            "native test adapter must support GPU pre-skinning compute"
        );

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("GPU pre-skinning readback test device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits.clone(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .expect("native GPU device creation failed");

        let validation_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);

        // Build a non-trivial 6-bone palette with rotations, translations, non-uniform scale,
        // shear, reflection, and one singular (zero) joint to test the abs(det) < 1e-12 guard.
        let shear = Mat4::from_cols_array(&[
            1.0, 0.0, 0.0, 0.0, // col 0
            0.35, 1.0, 0.0, 0.0, // col 1
            0.0, -0.2, 1.0, 0.0, // col 2
            0.25, -0.5, 0.75, 1.0, // col 3
        ]);
        let palette_a: Vec<Mat4> = vec![
            Mat4::from_translation(Vec3::new(1.2, -0.4, 0.8))
                * Mat4::from_rotation_y(0.65)
                * Mat4::from_scale(Vec3::new(1.5, 0.7, 1.2)),
            Mat4::from_translation(Vec3::new(-0.5, 1.8, -0.3))
                * Mat4::from_rotation_x(-0.82)
                * Mat4::from_rotation_z(0.41)
                * Mat4::from_scale(Vec3::new(0.8, 1.9, 0.6)),
            shear * Mat4::from_rotation_y(-1.15),
            Mat4::from_translation(Vec3::new(0.3, 0.2, -2.1))
                * Mat4::from_rotation_z(1.23)
                * Mat4::from_scale(Vec3::new(1.1, 1.3, 0.9)),
            // Negative determinant (reflection along X) to verify signed cofactor division.
            Mat4::from_translation(Vec3::new(-1.0, 0.5, 0.25))
                * Mat4::from_scale(Vec3::new(-1.2, 0.9, 1.4))
                * Mat4::from_rotation_y(0.5),
            // Singular matrix (det == 0) to verify normal fallback guard.
            Mat4::ZERO,
        ];
        let palette_b: Vec<Mat4> = vec![
            Mat4::from_translation(Vec3::new(3.0, -1.5, 2.0))
                * Mat4::from_rotation_z(-0.7)
                * Mat4::from_scale(Vec3::new(2.0, 0.5, 1.0)),
            Mat4::from_translation(Vec3::new(-2.0, 0.75, 1.25))
                * Mat4::from_rotation_x(0.95)
                * Mat4::from_scale(Vec3::new(0.6, 1.4, 1.8)),
        ];

        // Rigged mesh A (72 vertices > 1 workgroup of 64) + mesh B (19 vertices), packed into
        // one source buffer to also verify non-zero src_vertex_offset & dst_vertex_offset.
        let mut mesh_a_vertices = Vec::with_capacity(72);
        for i in 0..72usize {
            let fi = i as f32;
            let n = Vec3::new(
                (fi * 0.37).sin(),
                (fi * 0.53).cos() + 0.25,
                (fi * 0.21).sin() - 0.15,
            )
            .normalize();
            let t = Vec3::new(-n.z, 0.15, n.x).normalize();
            let (joints, weights) = if i == 71 {
                // Singular joint test vertex
                ([5, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
            } else if i % 7 == 0 {
                // Reflection bone test vertex
                ([4, 1, 0, 0], [0.85, 0.15, 0.0, 0.0])
            } else {
                (
                    [
                        (i % 4) as u16,
                        ((i + 1) % 4) as u16,
                        ((i + 2) % 4) as u16,
                        ((i + 3) % 4) as u16,
                    ],
                    [0.42, 0.28, 0.19, 0.11],
                )
            };
            mesh_a_vertices.push(GpuSkinVertex {
                position: [
                    (i % 9) as f32 * 0.35 - 1.4,
                    (i / 9) as f32 * 0.25 - 0.8,
                    ((i * 5) % 11) as f32 * 0.2 - 1.0,
                ],
                normal: n.to_array(),
                uv: [fi * 0.013, 1.0 - fi * 0.011],
                uv1: [0.25 + fi * 0.005, 0.75 - fi * 0.004],
                joints,
                color: [
                    ((i * 911) % 65535) as u16,
                    ((i * 1777) % 65535) as u16,
                    ((i * 3511) % 65535) as u16,
                    u16::MAX - (i as u16 * 100),
                ],
                weights,
                tangent: [t.x, t.y, t.z, if i % 2 == 0 { 1.0 } else { -1.0 }],
            });
        }

        let mut mesh_b_vertices = Vec::with_capacity(19);
        for i in 0..19usize {
            let fi = i as f32;
            let n = Vec3::new(0.3, 0.8 + fi * 0.02, -0.4).normalize();
            let t = Vec3::new(0.8, -0.2, 0.5).normalize();
            mesh_b_vertices.push(GpuSkinVertex {
                position: [fi * 0.2 - 1.5, fi * 0.1, -0.5 + fi * 0.05],
                normal: n.to_array(),
                uv: [0.1 + fi * 0.03, 0.9 - fi * 0.02],
                uv1: [0.5, 0.25 + fi * 0.01],
                joints: [0, 1, 0, 0],
                color: [1000 + i as u16 * 100, 20000, 45000, 65535],
                weights: [0.65, 0.35, 0.0, 0.0],
                tangent: [t.x, t.y, t.z, if i % 3 == 0 { -1.0 } else { 1.0 }],
            });
        }

        let mut combined_src = Vec::with_capacity(mesh_a_vertices.len() + mesh_b_vertices.len());
        combined_src.extend_from_slice(&mesh_a_vertices);
        combined_src.extend_from_slice(&mesh_b_vertices);

        // Upload packed morph vertices: their high joint bytes must not reach the palette.
        let packed_src =
            crate::renderer::with_morph_vertex_indices(bytemuck::cast_slice(&combined_src));
        let src_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("GPU pre-skinning test source vertices"),
            contents: bytemuck::cast_slice(&packed_src),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
        });

        let raw_palette_a: Vec<[[f32; 4]; 4]> =
            palette_a.iter().map(Mat4::to_cols_array_2d).collect();
        let raw_palette_b: Vec<[[f32; 4]; 4]> =
            palette_b.iter().map(Mat4::to_cols_array_2d).collect();

        let mut skinner = GpuPreSkinner::from_limits(info.backend, &downlevel, &limits);
        assert!(skinner.is_supported());
        assert!(skinner.is_enabled());
        assert_eq!(skinner.stats().buffer_bytes, 0);

        skinner.begin_frame();
        let slice_a = skinner
            .enqueue_mesh(&src_buffer, 0, mesh_a_vertices.len() as u32, &raw_palette_a)
            .expect("mesh A enqueue");
        let slice_b = skinner
            .enqueue_mesh(
                &src_buffer,
                mesh_a_vertices.len() as u32,
                mesh_b_vertices.len() as u32,
                &raw_palette_b,
            )
            .expect("mesh B enqueue");

        assert_eq!(slice_a.vertex_offset, 0);
        assert_eq!(slice_a.vertex_count, mesh_a_vertices.len() as u32);
        assert_eq!(slice_b.vertex_offset, mesh_a_vertices.len() as u32);
        assert_eq!(slice_b.vertex_count, mesh_b_vertices.len() as u32);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("GPU pre-skinning readback test encoder"),
        });
        let recorded = skinner.record_pass(&device, &queue, &mut encoder);
        assert_eq!(recorded, 2);

        // Simulate shadow + Z-prepass + color pass reuse telemetry.
        skinner.record_reused_pass_draws(6);

        let deformed_buf = skinner
            .deformed_buffer()
            .expect("deformed vertex buffer must exist after record_pass");
        let total_bytes = (combined_src.len() * SKIN_VERTEX_STRIDE) as u64;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU pre-skinning readback staging"),
            size: total_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(deformed_buf, 0, &readback, 0, total_bytes);
        queue.submit([encoder.finish()]);

        let map_slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        map_slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().expect("readback buffer map failed");
        let mapped = map_slice.get_mapped_range().unwrap();
        let gpu_vertices: Vec<GpuSkinVertex> = bytemuck::cast_slice(&mapped).to_vec();
        drop(mapped);
        readback.unmap();

        let oom_err = pollster::block_on(oom_scope.pop());
        let validation_err = pollster::block_on(validation_scope.pop());
        assert!(
            validation_err.is_none(),
            "unexpected wgpu validation error: {validation_err:?}"
        );
        assert!(oom_err.is_none(), "unexpected wgpu OOM error: {oom_err:?}");

        // Compare GPU output against both CPU `skin::deform_vertices` (via renderer::Vertex)
        // and `deform_vertices_cpu` within 1e-4.
        let renderer_mesh_a: Vec<crate::renderer::Vertex> =
            bytemuck::cast_slice(&mesh_a_vertices).to_vec();
        let renderer_mesh_b: Vec<crate::renderer::Vertex> =
            bytemuck::cast_slice(&mesh_b_vertices).to_vec();
        let expected_a_renderer =
            crate::renderer::skin::deform_vertices(&renderer_mesh_a, &palette_a);
        let expected_b_renderer =
            crate::renderer::skin::deform_vertices(&renderer_mesh_b, &palette_b);
        let mut expected_all: Vec<GpuSkinVertex> =
            bytemuck::cast_slice(&expected_a_renderer).to_vec();
        expected_all.extend_from_slice(bytemuck::cast_slice(&expected_b_renderer));

        let cpu_ref_a = deform_vertices_cpu(&mesh_a_vertices, &palette_a);
        assert_eq!(
            bytemuck::cast_slice::<GpuSkinVertex, u8>(&cpu_ref_a),
            bytemuck::cast_slice::<crate::renderer::Vertex, u8>(&expected_a_renderer),
            "deform_vertices_cpu and renderer::skin::deform_vertices must match bit-for-bit"
        );

        assert_eq!(gpu_vertices.len(), expected_all.len());
        let eps = 1e-4f32;
        for (idx, (gpu, cpu)) in gpu_vertices.iter().zip(&expected_all).enumerate() {
            for axis in 0..3 {
                assert!(
                    (gpu.position[axis] - cpu.position[axis]).abs() <= eps,
                    "vertex {idx} position[{axis}] mismatch: gpu={} cpu={}",
                    gpu.position[axis],
                    cpu.position[axis]
                );
                assert!(
                    (gpu.normal[axis] - cpu.normal[axis]).abs() <= eps,
                    "vertex {idx} normal[{axis}] mismatch: gpu={} cpu={}",
                    gpu.normal[axis],
                    cpu.normal[axis]
                );
                assert!(
                    (gpu.tangent[axis] - cpu.tangent[axis]).abs() <= eps,
                    "vertex {idx} tangent[{axis}] mismatch: gpu={} cpu={}",
                    gpu.tangent[axis],
                    cpu.tangent[axis]
                );
            }
            assert_eq!(gpu.tangent[3], cpu.tangent[3], "vertex {idx} tangent.w");
            assert_eq!(gpu.uv, cpu.uv, "vertex {idx} uv");
            assert_eq!(gpu.uv1, cpu.uv1, "vertex {idx} uv1");
            assert_eq!(gpu.color, cpu.color, "vertex {idx} color");
            assert_eq!(gpu.joints, [0; 4], "vertex {idx} joints must be zeroed");
            assert_eq!(gpu.weights, [0.0; 4], "vertex {idx} weights must be zeroed");
        }

        let stats = skinner.stats();
        assert!(stats.supported);
        assert!(stats.enabled);
        assert_eq!(stats.dispatches, 2);
        assert_eq!(stats.vertices_skinned, combined_src.len() as u64);
        assert_eq!(stats.reused_pass_draws, 6);
        assert!(stats.buffer_bytes > 0);
    }
}
