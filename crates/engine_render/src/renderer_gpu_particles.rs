//! GPU-generated instance data. All buffers are transient, bounded and reusable.
use super::*;
use engine_model::gpu_particles::*;
use engine_model::{ParticleShape, ParticleVelocityShape};
use gpu_particles_shader::shader;
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BirthBatch {
    model: [[f32; 4]; 4],
    range: [u32; 4],  // draw start, count, age ticks, low serial
    serial: [u32; 4], // high serial, padding
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Input {
    model: [[f32; 4]; 4],
    view_projection: [[f32; 4]; 4],
    right: [f32; 4],
    up: [f32; 4],
    parameters: [u32; 4],
    extent_size: [f32; 4],
    billboard: [f32; 4], // zero disables; aspect, aligned, stretch seconds, max length
    shape: [f32; 4],     // kind (box/disk/sphere), inner radius, outer radius
    cone: [f32; 4],      // axis, half angle
    speed: [f32; 4],     // kind (box/cone), min/max speed
    velocity_min: [f32; 4],
    velocity_max: [f32; 4],
    acceleration: [f32; 4],
    color: [f32; 4],
    curves: [u32; 4],
    atlas: [u32; 4],
    size_keys: [[f32; 4]; MAX_GPU_PARTICLE_CURVE_KEYS],
    rotation_keys: [[f32; 4]; MAX_GPU_PARTICLE_CURVE_KEYS],
    color_keys: [[[f32; 4]; 2]; MAX_GPU_PARTICLE_CURVE_KEYS],
    emission: [u32; 4],
    batches: [BirthBatch; MAX_GPU_PARTICLE_BATCHES],
}
// Values are validated before upload. Keep uniform encoding shared with GPU tests.
fn shape_input(shape: &ParticleShape) -> [f32; 4] {
    match *shape {
        ParticleShape::Box => [0.; 4],
        ParticleShape::Disk {
            inner_radius,
            outer_radius,
        } => [1., inner_radius, outer_radius, 0.],
        ParticleShape::Sphere {
            inner_radius,
            outer_radius,
        } => [2., inner_radius, outer_radius, 0.],
    }
}
fn cone_input(shape: &ParticleVelocityShape) -> [f32; 4] {
    match *shape {
        ParticleVelocityShape::Box => [0.; 4],
        ParticleVelocityShape::Cone {
            axis,
            half_angle_radians,
            ..
        } => [axis[0], axis[1], axis[2], half_angle_radians],
    }
}
fn speed_input(shape: &ParticleVelocityShape) -> [f32; 4] {
    match *shape {
        ParticleVelocityShape::Box => [0.; 4],
        ParticleVelocityShape::Cone { speed, .. } => [1., speed[0], speed[1], 0.],
    }
}
#[derive(Clone)]
struct Owner {
    capacity: u32,
    output: wgpu::Buffer,
    input: wgpu::Buffer,
    compute_group: wgpu::BindGroup,
    render_group: wgpu::BindGroup,
    last_input: Rc<RefCell<Option<Box<Input>>>>,
}
#[derive(Clone)]
pub(super) struct Cache {
    compute: wgpu::ComputePipeline,
    compute_layout: wgpu::BindGroupLayout,
    uniform_layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    render_layout: wgpu::PipelineLayout,
    ldr: [wgpu::RenderPipeline; 2],
    hdr: Option<[wgpu::RenderPipeline; 2]>,
    msaa_ldr: Option<[wgpu::RenderPipeline; 2]>,
    msaa_hdr: Option<[wgpu::RenderPipeline; 2]>,
    weighted: Option<oit::Pair>,
    owners: BTreeMap<String, Owner>,
}
#[derive(Clone, Copy)]
pub(super) struct GpuParticleDrawMode {
    pub weighted: Option<oit::Phase>,
    pub additive_only: bool,
    pub sample_count: u32,
}
#[derive(Clone)]
struct Prepared {
    cache: Option<Cache>,
    bytes: u64,
}
#[derive(Default)]
pub(super) struct State {
    prepared: BTreeMap<String, Prepared>,
    active_key: String,
    generation: u64,
    pending_bytes: u64,
    pending_admissions: usize,
    allocated_owner_buffers: u64,
    world_particles: WorldParticlesRuntime,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AutoOffloadBatchUniform {
    model: [[f32; 4]; 4],
    range: [u32; 4], // draw_start, count, age_ticks, first_serial
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AutoOffloadInput {
    model: [[f32; 4]; 4],
    right: [f32; 4],
    up: [f32; 4],
    parameters: [u32; 4], // total_span, seed, batch_count, space_is_local
    lifetime: [u32; 4],   // life_min, life_max, 0, 0
    position_min: [f32; 4],
    position_max: [f32; 4],
    velocity_min: [f32; 4],
    velocity_max: [f32; 4],
    acceleration: [f32; 4],
    rotation_angvel: [f32; 4], // rot_min, rot_max, angvel_min, angvel_max
    billboard: [f32; 4],       // aspect (0 disables), velocity_aligned, stretch_seconds, max_length
    shape: [f32; 4],           // kind, inner, outer, 0
    cone: [f32; 4],            // axis.xyz, half_angle
    speed: [f32; 4],           // kind, min_speed, max_speed, 0
    curves: [u32; 4],          // size_count, color_count, textured, 0
    atlas: [u32; 4],           // columns, rows, frame_ticks, looped
    size_keys: [[f32; 4]; MAX_GPU_PARTICLE_CURVE_KEYS],
    color_keys: [[[f32; 4]; 2]; MAX_GPU_PARTICLE_CURVE_KEYS],
    batches: [AutoOffloadBatchUniform; MAX_GPU_PARTICLE_BATCHES],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CompactViewUniform {
    view_projection: [[f32; 4]; 4],
    right_soft: [f32; 4],
    up_flags: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CompactPipelineKey {
    format: wgpu::TextureFormat,
    sample_count: u32,
    additive: bool,
    depth_test: bool,
    oit_phase: Option<u8>,
}

struct CompactViewSlot {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
    last: Option<CompactViewUniform>,
}

struct CompactRenderCache {
    shader: wgpu::ShaderModule,
    view_layout: wgpu::BindGroupLayout,
    render_layout: wgpu::PipelineLayout,
    pipelines: std::collections::HashMap<CompactPipelineKey, wgpu::RenderPipeline>,
    view_slots: Vec<CompactViewSlot>,
    billboard_buffer: Option<wgpu::Buffer>,
    billboard_capacity: usize,
    billboard_upload: UploadCache<particles::CompactParticleGpu>,
    xy_buffer: Option<wgpu::Buffer>,
    xy_capacity: usize,
    xy_upload: UploadCache<particles::CompactParticleGpu>,
}

impl CompactRenderCache {
    fn new(
        device: &wgpu::Device,
        texture_layout: &wgpu::BindGroupLayout,
        soft_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Compact 48-byte particle billboard/XY shader"),
            source: wgpu::ShaderSource::Wgsl(
                gpu_particles_shader::compact_particle_render_shader().into(),
            ),
        });
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Compact particle view uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let render_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Compact particle render layout"),
            bind_group_layouts: &[Some(&view_layout), Some(texture_layout), Some(soft_layout)],
            immediate_size: 0,
        });
        Self {
            shader,
            view_layout,
            render_layout,
            pipelines: std::collections::HashMap::new(),
            view_slots: Vec::new(),
            billboard_buffer: None,
            billboard_capacity: 0,
            billboard_upload: UploadCache::default(),
            xy_buffer: None,
            xy_capacity: 0,
            xy_upload: UploadCache::default(),
        }
    }

    fn ensure_pipeline(
        &mut self,
        device: &wgpu::Device,
        key: CompactPipelineKey,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) {
        if self.pipelines.contains_key(&key) {
            return;
        }
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x2,
            3 => Unorm16x4
        ];
        let oit_phase = match key.oit_phase {
            Some(0) => Some(oit::Phase::Accumulation),
            Some(1) => Some(oit::Phase::Revealage),
            _ => None,
        };
        let blend = if key.additive {
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }
        } else {
            wgpu::BlendState::ALPHA_BLENDING
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Compact 48-byte particle render pipeline"),
            layout: Some(&self.render_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<particles::CompactParticleGpu>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(match oit_phase {
                    Some(oit::Phase::Accumulation) => "accumulation",
                    Some(oit::Phase::Revealage) => "revealage",
                    None => "fragment",
                }),
                compilation_options: Default::default(),
                targets: &oit_phase.map_or(
                    [Some(wgpu::ColorTargetState {
                        format: key.format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    oit::color_targets,
                ),
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(false),
                depth_compare: Some(if key.depth_test {
                    wgpu::CompareFunction::LessEqual
                } else {
                    wgpu::CompareFunction::Always
                }),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: key.sample_count,
                ..Default::default()
            },
            multiview_mask: None,
            cache: pipeline_cache,
        });
        self.pipelines.insert(key, pipeline);
    }

    fn write_view_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot_idx: usize,
        uniform: CompactViewUniform,
    ) {
        while self.view_slots.len() <= slot_idx {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Compact particle view uniform"),
                size: std::mem::size_of::<CompactViewUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Compact particle view bind group"),
                layout: &self.view_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.view_slots.push(CompactViewSlot {
                buffer,
                group,
                last: None,
            });
        }
        let slot = &mut self.view_slots[slot_idx];
        let bytes = bytemuck::bytes_of(&uniform);
        let unchanged = slot
            .last
            .as_ref()
            .is_some_and(|prev| bytemuck::bytes_of(prev) == bytes);
        if !unchanged {
            queue.write_buffer(&slot.buffer, 0, bytes);
            slot.last = Some(uniform);
        }
    }
}

struct AutoOffloadOwner {
    capacity: u32,
    output: wgpu::Buffer,
    input: wgpu::Buffer,
    compute_group: wgpu::BindGroup,
    last_input: Option<Box<AutoOffloadInput>>,
}

struct AutoOffloadComputeCache {
    compute: wgpu::ComputePipeline,
    compute_layout: wgpu::BindGroupLayout,
    owners: BTreeMap<String, AutoOffloadOwner>,
}

impl AutoOffloadComputeCache {
    fn new(device: &wgpu::Device, pipeline_cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Auto-offload CPU particle compute shader"),
            source: wgpu::ShaderSource::Wgsl(
                gpu_particles_shader::auto_offload_compute_shader().into(),
            ),
        });
        let compute_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Auto-offload particle compute bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Auto-offload particle compute pipeline layout"),
            bind_group_layouts: &[Some(&compute_layout)],
            immediate_size: 0,
        });
        let compute = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Auto-offload CPU particle simulation"),
            layout: Some(&layout),
            module: &shader,
            entry_point: Some("simulate_auto_cpu"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        Self {
            compute,
            compute_layout,
            owners: BTreeMap::new(),
        }
    }

    fn ensure_owner(
        &mut self,
        device: &wgpu::Device,
        id: &str,
        required: u32,
    ) -> &mut AutoOffloadOwner {
        let needed_cap = required
            .max(64)
            .next_power_of_two()
            .min(MAX_GPU_PARTICLES_PER_EMITTER);
        let recreate = self
            .owners
            .get(id)
            .is_none_or(|owner| owner.capacity < required);
        if recreate {
            let output = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Auto-offload compact particle output"),
                size: u64::from(needed_cap) * 48,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
            let input = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Auto-offload particle emitter input"),
                size: std::mem::size_of::<AutoOffloadInput>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let compute_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Auto-offload particle compute bind group"),
                layout: &self.compute_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: input.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: output.as_entire_binding(),
                    },
                ],
            });
            self.owners.insert(
                id.to_owned(),
                AutoOffloadOwner {
                    capacity: needed_cap,
                    output,
                    input,
                    compute_group,
                    last_input: None,
                },
            );
        }
        self.owners.get_mut(id).expect("owner just ensured")
    }
}

#[derive(Clone)]
struct PreparedAutoDraw {
    emitter: String,
    texture: Option<String>,
    additive: bool,
    view_slot: usize,
    span: u32,
}

#[derive(Default)]
struct WorldParticlesRuntime {
    active: bool,
    frame_scratch: engine_features::ParticleFrameScratch,
    compact_frame: particles::CompactFrameBuffer,
    auto_compute: Option<AutoOffloadComputeCache>,
    compact_render: Option<CompactRenderCache>,
    prepared_auto_draws: Vec<PreparedAutoDraw>,
    billboard_view_slots: Vec<usize>,
    xy_view_slot: Option<usize>,
    // Telemetry reported in `capabilities_json()`.
    auto_offloaded_gpu_emitters: usize,
    auto_offloaded_gpu_particles: u32,
    auto_offload_fallback_emitters: usize,
    auto_offload_dispatches: u64,
    compact_cpu_particle_count: usize,
    compact_cpu_batch_count: usize,
    compact_cpu_capacity: usize,
}

thread_local! {
    static WORLD_PARTICLES_SOFT_DEPTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn set_world_particles_soft_depth(active: bool) -> bool {
    WORLD_PARTICLES_SOFT_DEPTH.with(|cell| cell.replace(active))
}

pub(super) fn world_particles_need_soft_depth() -> bool {
    WORLD_PARTICLES_SOFT_DEPTH.with(std::cell::Cell::get)
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AutoAndCompactTelemetry {
    pub auto_offloaded_gpu_emitters: usize,
    pub auto_offloaded_gpu_particles: u32,
    pub auto_offload_fallback_emitters: usize,
    pub auto_offload_dispatches: u64,
    pub compact_cpu_particle_count: usize,
    pub compact_cpu_batch_count: usize,
    pub compact_cpu_capacity: usize,
}
fn population(entities: &[RenderEntity]) -> BTreeMap<&str, u32> {
    entities
        .iter()
        .filter_map(|e| {
            e.gpu_particle_emitter
                .as_ref()
                .map(|source| (e.id.as_str(), source.count))
        })
        .collect()
}
fn population_key(sources: &BTreeMap<&str, u32>) -> String {
    serde_json::to_string(sources).expect("bounded GPU populations serialize")
}
const MAX_INPUT_OUTPUT_BYTES: u64 = MAX_GPU_PARTICLES as u64 * 48
    + MAX_GPU_PARTICLE_EMITTERS as u64 * std::mem::size_of::<Input>() as u64;
#[cfg(not(target_arch = "wasm32"))]
async fn admitted(value: Admission) -> Result<(), RenderError> {
    value.await.map(|_| ())
}
#[cfg(target_arch = "wasm32")]
async fn admitted(value: Admission) -> Result<(), RenderError> {
    wasm_bindgen_futures::JsFuture::from(value)
        .await
        .map(|_| ())
}
fn uniform_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::COMPUTE
            | wgpu::ShaderStages::VERTEX
            | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
#[allow(clippy::too_many_arguments)]
fn render_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    additive: bool,
    weighted: Option<oit::Phase>,
    sample_count: u32,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4];
    let blend = if additive {
        wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }
    } else {
        wgpu::BlendState::ALPHA_BLENDING
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("GPU particle billboard pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 48,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(match weighted {
                Some(oit::Phase::Accumulation) => "accumulation",
                Some(oit::Phase::Revealage) => "revealage",
                None => "fragment",
            }),
            compilation_options: Default::default(),
            targets: &weighted.map_or(
                [Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                oit::color_targets,
            ),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache: pipeline_cache,
    })
}
impl Cache {
    fn new(
        device: &wgpu::Device,
        texture_layout: &wgpu::BindGroupLayout,
        soft_layout: &wgpu::BindGroupLayout,
        hdr: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU particle compute and billboard shader"),
            source: wgpu::ShaderSource::Wgsl(shader().into()),
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU particle render input"),
            entries: &[uniform_entry()],
        });
        let compute_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU particle compute input/output"),
            entries: &[
                uniform_entry(),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let compute_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("GPU particles compute"),
                bind_group_layouts: &[Some(&compute_layout)],
                immediate_size: 0,
            });
        let compute = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU particles analytical ballistic simulation"),
            layout: Some(&compute_pipeline_layout),
            module: &shader,
            entry_point: Some("simulate"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let render_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU particles render"),
            bind_group_layouts: &[
                Some(&uniform_layout),
                Some(texture_layout),
                Some(soft_layout),
            ],
            immediate_size: 0,
        });
        let make = |format| {
            [
                render_pipeline(
                    device,
                    &render_layout,
                    &shader,
                    format,
                    false,
                    None,
                    1,
                    pipeline_cache,
                ),
                render_pipeline(
                    device,
                    &render_layout,
                    &shader,
                    format,
                    true,
                    None,
                    1,
                    pipeline_cache,
                ),
            ]
        };
        let ldr = make(wgpu::TextureFormat::Rgba8Unorm);
        let hdr_pipelines = hdr.then(|| make(wgpu::TextureFormat::Rgba16Float));
        let weighted = hdr.then(|| oit::Pair {
            accumulation: render_pipeline(
                device,
                &render_layout,
                &shader,
                wgpu::TextureFormat::Rgba16Float,
                false,
                Some(oit::Phase::Accumulation),
                1,
                pipeline_cache,
            ),
            revealage: render_pipeline(
                device,
                &render_layout,
                &shader,
                wgpu::TextureFormat::Rgba8Unorm,
                false,
                Some(oit::Phase::Revealage),
                1,
                pipeline_cache,
            ),
        });
        Self {
            compute,
            compute_layout,
            uniform_layout,
            shader,
            render_layout,
            ldr,
            hdr: hdr_pipelines,
            msaa_ldr: None,
            msaa_hdr: None,
            weighted,
            owners: BTreeMap::new(),
        }
    }
    fn ensure_msaa(
        &mut self,
        device: &wgpu::Device,
        hdr: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> u32 {
        let use_hdr = hdr && self.hdr.is_some();
        let slot = if use_hdr {
            &mut self.msaa_hdr
        } else {
            &mut self.msaa_ldr
        };
        if slot.is_some() {
            return 0;
        }
        let format = if use_hdr {
            wgpu::TextureFormat::Rgba16Float
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        *slot = Some([
            render_pipeline(
                device,
                &self.render_layout,
                &self.shader,
                format,
                false,
                None,
                4,
                pipeline_cache,
            ),
            render_pipeline(
                device,
                &self.render_layout,
                &self.shader,
                format,
                true,
                None,
                4,
                pipeline_cache,
            ),
        ]);
        2
    }
    fn owner(&self, device: &wgpu::Device, capacity: u32) -> Owner {
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU particle compute output instances"),
            size: u64::from(capacity) * 48,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let input = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Saved GPU particle inputs"),
            size: std::mem::size_of::<Input>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compute_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU particle compute bindings"),
            layout: &self.compute_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: input.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let render_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU particle render bindings"),
            layout: &self.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: input.as_entire_binding(),
            }],
        });
        Owner {
            capacity,
            output,
            input,
            compute_group,
            render_group,
            last_input: Rc::new(RefCell::new(None)),
        }
    }
}
pub(super) fn validate(entities: &[RenderEntity], supported: bool) -> Result<(), String> {
    let mut owners = 0;
    let mut particles = 0u64;
    let mut ids: interner::FastSet<&str> = interner::FastSet::default();
    for e in entities {
        let Some(source) = &e.gpu_particle_emitter else {
            if e.gpu_particle_state.is_some() {
                return Err("GPU particle state has no emitter".into());
            }
            continue;
        };
        if !supported {
            return Err("GPU particles require compute shaders and storage buffers; WebGL2 is unsupported (no CPU fallback)".into());
        }
        source.validate()?;
        if !ids.insert(e.id.as_str()) {
            return Err("GPU particle owner IDs must be unique".into());
        }
        owners += 1;
        particles += u64::from(source.count);
        let state = e
            .gpu_particle_state
            .as_ref()
            .ok_or("GPU particle saved state missing")?;
        if state.phase_tick >= source.lifetime_ticks
            || state.source_hash
                != engine_features::gpu_particles::gpu_particle_source_hash(source)?
        {
            return Err("GPU particle source pin/phase does not match saved emitter".into());
        }
        state.validate_for(source)?;
        let model = entity_matrix(e);
        if !model.is_finite() || model.to_cols_array().iter().any(|v| v.abs() > 1_000_000.) {
            return Err("GPU particle transform exceeds finite frame bounds".into());
        }
    }
    if owners > MAX_GPU_PARTICLE_EMITTERS || particles > u64::from(MAX_GPU_PARTICLES) {
        return Err("GPU particle scene exceeds bounded population".into());
    }
    Ok(())
}
impl SceneRenderer {
    pub(super) fn validate_gpu_particle_textures(
        &self,
        entities: &[RenderEntity],
    ) -> Result<(), RenderError> {
        for texture in entities
            .iter()
            .filter_map(|e| e.gpu_particle_emitter.as_ref())
            .filter_map(|s| s.texture.as_ref())
        {
            let image = self.textures.get(&texture.asset).ok_or_else(|| {
                error(format!(
                    "GPU particle texture {} is not loaded",
                    texture.asset
                ))
            })?;
            if !image.size[0].is_multiple_of(texture.columns)
                || !image.size[1].is_multiple_of(texture.rows)
            {
                return Err(error(
                    "GPU particle atlas dimensions must divide the imported image exactly",
                ));
            }
        }
        Ok(())
    }
    pub(super) fn gpu_particle_resource_receipts(&self) -> serde_json::Value {
        let state = self.gpu_particles.borrow();
        serde_json::json!({
            "prepared_populations":state.prepared.len(),
            "allocated_owner_buffers":state.allocated_owner_buffers,
            "input_bytes_per_emitter":std::mem::size_of::<Input>(),
            "retained_input_output_bytes":state.prepared.values().map(|entry|entry.bytes).sum::<u64>(),
            "pending_input_output_bytes":state.pending_bytes,
            "pending_admissions":state.pending_admissions,
            "max_pending_admissions":2,
            "max_retained_pending_input_output_bytes":MAX_INPUT_OUTPUT_BYTES*2,
            "active_population":state.active_key,
        })
    }
    pub(super) fn gpu_particles_ready(&self, entities: &[RenderEntity]) -> bool {
        if validate(entities, self.gpu_particles_supported).is_err()
            || self.validate_gpu_particle_textures(entities).is_err()
        {
            return false;
        }
        let sources = population(entities);
        sources.is_empty()
            || self
                .gpu_particles
                .borrow()
                .prepared
                .contains_key(&population_key(&sources))
    }
    pub(super) fn stage_gpu_particles(
        &mut self,
        entities: &[RenderEntity],
        targets: Admission,
    ) -> Result<Admission, RenderError> {
        validate(entities, self.gpu_particles_supported).map_err(error)?;
        let sources = population(entities);
        let key = population_key(&sources);
        let bytes: u64 = sources
            .values()
            .map(|count| u64::from(*count) * 48 + std::mem::size_of::<Input>() as u64)
            .sum();
        let mut state = self.gpu_particles.borrow_mut();
        if state.pending_admissions >= 2 {
            return Err(error("At most two GPU particle admissions may be pending"));
        }
        let active_key = state.active_key.clone();
        state
            .prepared
            .retain(|existing, _| *existing == active_key || *existing == key);
        let reused = state.prepared.get(&key).cloned();
        let reserved = if reused.is_some() { 0 } else { bytes };
        let retained: u64 = state.prepared.values().map(|entry| entry.bytes).sum();
        if retained + state.pending_bytes + reserved > MAX_INPUT_OUTPUT_BYTES * 2 {
            return Err(error(
                "Active and pending GPU particles exceed 6 MiB plus bounded input buffers",
            ));
        }
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.pending_bytes += reserved;
        state.pending_admissions += 1;
        let allocation = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut allocated_owner_buffers = 0;
        let candidate = if let Some(reused) = reused {
            reused
        } else {
            let mut cache = if sources.is_empty() {
                None
            } else {
                Some(
                    state
                        .prepared
                        .get(&active_key)
                        .and_then(|entry| entry.cache.clone())
                        .unwrap_or_else(|| {
                            Cache::new(
                                &self.device,
                                &self.texture_layout,
                                &self.soft_layout,
                                self.scene_hdr.is_some(),
                                self.pipeline_cache.as_ref(),
                            )
                        }),
                )
            };
            if let Some(cache) = &mut cache {
                let pending: Vec<_> = sources
                    .iter()
                    .filter(|(id, count)| {
                        cache
                            .owners
                            .get(**id)
                            .is_none_or(|owner| owner.capacity != **count)
                    })
                    .map(|(id, count)| ((*id).to_owned(), cache.owner(&self.device, *count)))
                    .collect();
                allocated_owner_buffers = pending.len() as u64 * 2;
                cache
                    .owners
                    .retain(|id, _| sources.contains_key(id.as_str()));
                cache.owners.extend(pending);
            }
            Prepared { cache, bytes }
        };
        state.allocated_owner_buffers += allocated_owner_buffers;
        let checked = scope.pop();
        let allocated = allocation.pop();
        drop(state);
        let state = self.gpu_particles.clone();
        let cancelled = state.clone();
        let mut reservation = platform::Reservation::new(move || {
            let mut state = cancelled.borrow_mut();
            state.pending_bytes -= reserved;
            state.pending_admissions -= 1;
        });
        Ok(platform::admission(async move {
            let target_result = admitted(targets).await;
            let failure = checked.await;
            let allocation_failure = allocated.await;
            let mut state = state.borrow_mut();
            state.pending_bytes -= reserved;
            state.pending_admissions -= 1;
            reservation.disarm();
            target_result?;
            if let Some(failure) = failure.or(allocation_failure) {
                return Err(error(format!(
                    "GPU particle candidate admission failed: {failure}"
                )));
            }
            if state.generation != generation {
                return Err(error("GPU particle candidate preparation was superseded"));
            }
            let active_key = state.active_key.clone();
            state
                .prepared
                .retain(|existing, _| *existing == active_key || *existing == key);
            state.prepared.insert(key, candidate);
            Ok(None)
        }))
    }
    pub(super) fn prepare_gpu_particles(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<(), RenderError> {
        if !entities
            .iter()
            .any(|e| e.gpu_particle_emitter.is_some() || e.gpu_particle_state.is_some())
        {
            if self.gpu_particles_population != "{}" {
                self.gpu_particles_population.clear();
                self.gpu_particles_population.push_str("{}");
            }
            return Ok(());
        }
        validate(entities, self.gpu_particles_supported).map_err(error)?;
        let sources = population(entities);
        if sources.is_empty() {
            if self.gpu_particles_population != "{}" {
                self.gpu_particles_population.clear();
                self.gpu_particles_population.push_str("{}");
            }
            return Ok(());
        }
        let key = population_key(&sources);
        if self.validate_gpu_particle_textures(entities).is_err()
            || !self.gpu_particles.borrow().prepared.contains_key(&key)
        {
            return Err(error(
                "GPU particle population is not prepared; await prepare_scene_render_pipeline before drawing new owners/counts",
            ));
        }
        self.gpu_particles_population = key;
        Ok(())
    }
    pub(super) fn finish_gpu_particles(&mut self) {
        let mut state = self.gpu_particles.borrow_mut();
        if state.active_key != self.gpu_particles_population {
            state.active_key.clear();
            state.active_key.push_str(&self.gpu_particles_population);
        }
    }
    pub(super) fn compute_gpu_particles(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entities: &[RenderEntity],
        visible: &[&str],
    ) -> Result<(), RenderError> {
        self.gpu_particle_receipts.clear();
        let cache_state = self.gpu_particles.borrow();
        let Some(cache) = cache_state
            .prepared
            .get(&self.gpu_particles_population)
            .and_then(|entry| entry.cache.as_ref())
        else {
            return Ok(());
        };
        let camera_frame = Mat4::look_at_rh(
            self.effective_camera().eye(),
            self.effective_camera().target,
            Vec3::Y,
        )
        .inverse();
        let right = camera_frame.x_axis.truncate();
        let up = camera_frame.y_axis.truncate();
        let mut draws: [Option<(&Owner, u32)>; MAX_GPU_PARTICLE_EMITTERS] =
            [None; MAX_GPU_PARTICLE_EMITTERS];
        let mut draw_count = 0usize;
        for e in entities.iter().filter(|e| e.active) {
            let Some(source) = &e.gpu_particle_emitter else {
                continue;
            };
            let state = e
                .gpu_particle_state
                .as_ref()
                .ok_or_else(|| error("GPU particle state missing"))?;
            let owner = &cache.owners[&e.id];
            let live_count = state
                .stream
                .as_ref()
                .map_or(source.count, |s| s.live_count());
            let shown = visible.binary_search(&e.id.as_str()).is_ok();
            self.gpu_particle_receipts.push(serde_json::json!({
                "entity":e.id,"capacity":source.count,"particles":live_count,
                "phase_tick":state.phase_tick,"workgroups":if shown {live_count.div_ceil(64)} else {0},
                "output_bytes":u64::from(source.count)*48,"finite":source.emission.is_some(),
                "culled":!shown,"reason":if live_count==0 {"empty"} else if shown {"visible"} else {"outside_view"}
            }));
            if !shown {
                continue;
            }
            let entity_cols = entity_matrix(e).to_cols_array_2d();
            let mut batches = [BirthBatch::zeroed(); MAX_GPU_PARTICLE_BATCHES];
            if let Some(stream) = &state.stream {
                let mut start = 0;
                for (slot, batch) in batches.iter_mut().zip(&stream.batches) {
                    *slot = BirthBatch {
                        model: batch.birth_frame.unwrap_or(entity_cols),
                        range: [
                            start,
                            batch.count,
                            batch.age_ticks,
                            batch.first_serial as u32,
                        ],
                        serial: [(batch.first_serial >> 32) as u32, 0, 0, 0],
                    };
                    start += batch.count;
                }
            }
            let input = Input {
                model: entity_cols,
                emission: [
                    u32::from(state.stream.is_some()),
                    state.stream.as_ref().map_or(0, |s| s.batches.len() as u32),
                    0,
                    0,
                ],
                batches,
                view_projection: self.view_projection.to_cols_array_2d(),
                right: right.extend(source.soft_distance).to_array(),
                up: up.extend(0.).to_array(),
                parameters: [
                    live_count,
                    state.phase_tick,
                    source.lifetime_ticks,
                    source.seed,
                ],
                extent_size: [
                    source.position_extent[0],
                    source.position_extent[1],
                    source.position_extent[2],
                    source.size,
                ],
                billboard: source.billboard.as_ref().map_or([0.; 4], |s| {
                    [
                        s.aspect_ratio,
                        f32::from(s.velocity_aligned),
                        s.stretch_seconds,
                        s.max_length,
                    ]
                }),
                shape: shape_input(&source.shape),
                cone: cone_input(&source.velocity_shape),
                speed: speed_input(&source.velocity_shape),
                velocity_min: Vec3::from_array(source.velocity_min).extend(0.).to_array(),
                velocity_max: Vec3::from_array(source.velocity_max).extend(0.).to_array(),
                acceleration: Vec3::from_array(source.acceleration).extend(0.).to_array(),
                color: source.color,
                curves: [
                    source.size_curve.len() as u32,
                    source.color_curve.len() as u32,
                    source.rotation_curve.len() as u32,
                    u32::from(source.texture.is_some()),
                ],
                atlas: source.texture.as_ref().map_or([1, 1, 1, 0], |t| {
                    [t.columns, t.rows, t.frame_ticks, u32::from(t.looped)]
                }),
                size_keys: std::array::from_fn(|i| {
                    source
                        .size_curve
                        .get(i)
                        .map_or([0.; 4], |k| [k.time, k.value, 0., 0.])
                }),
                rotation_keys: std::array::from_fn(|i| {
                    source
                        .rotation_curve
                        .get(i)
                        .map_or([0.; 4], |k| [k.time, k.value, 0., 0.])
                }),
                color_keys: std::array::from_fn(|i| {
                    source
                        .color_curve
                        .get(i)
                        .map_or([[0.; 4]; 2], |k| [[k.time, 0., 0., 0.], k.value])
                }),
            };
            let input_bytes = bytemuck::bytes_of(&input);
            let mut last = owner.last_input.borrow_mut();
            let unchanged = last
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == input_bytes);
            if !unchanged {
                self.queue.write_buffer(&owner.input, 0, input_bytes);
                if let Some(cached) = last.as_deref_mut() {
                    *cached = input;
                } else {
                    *last = Some(Box::new(input));
                }
                draws[draw_count] = Some((owner, live_count));
                draw_count += 1;
            }
        }
        if draw_count == 0 {
            return Ok(());
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU particle simulation"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&cache.compute);
            for (owner, live_count) in draws[..draw_count].iter().flatten() {
                pass.set_bind_group(0, &owner.compute_group, &[]);
                if *live_count > 0 {
                    pass.dispatch_workgroups(live_count.div_ceil(64), 1, 1);
                }
            }
        }
        Ok(())
    }
    pub(super) fn ensure_gpu_particles_msaa(&mut self, hdr: bool) -> u32 {
        let mut state = self.gpu_particles.borrow_mut();
        let mut compiled = 0u32;
        for entry in state.prepared.values_mut() {
            if let Some(cache) = &mut entry.cache {
                compiled += cache.ensure_msaa(&self.device, hdr, self.pipeline_cache.as_ref());
            }
        }
        compiled
    }
    // Compute output is shared by accumulation/revealage; no second dispatch or
    // per-pass upload. Each view finishes its draws before another view updates inputs.
    pub(super) fn draw_gpu_particles(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        entities: &[RenderEntity],
        visible: &[&str],
        soft: &wgpu::BindGroup,
        mode: GpuParticleDrawMode,
    ) {
        let GpuParticleDrawMode {
            weighted,
            additive_only,
            sample_count,
        } = mode;
        if visible.is_empty() {
            return;
        }
        let state = self.gpu_particles.borrow();
        let Some(cache) = state
            .prepared
            .get(&self.gpu_particles_population)
            .and_then(|p| p.cache.as_ref())
        else {
            return;
        };
        for e in entities
            .iter()
            .filter(|e| visible.binary_search(&e.id.as_str()).is_ok())
        {
            let Some(source) = &e.gpu_particle_emitter else {
                continue;
            };
            if weighted.is_some() && source.additive || additive_only && !source.additive {
                continue;
            }
            let owner = &cache.owners[&e.id];
            let live = e
                .gpu_particle_state
                .as_ref()
                .unwrap()
                .stream
                .as_ref()
                .map_or(source.count, |s| s.live_count());
            if live == 0 {
                continue;
            }
            let pipelines = if sample_count == 4 {
                if self.active_hdr {
                    cache
                        .msaa_hdr
                        .as_ref()
                        .or(cache.msaa_ldr.as_ref())
                        .expect("MSAA GPU particle pipelines prepared before drawing")
                } else {
                    cache
                        .msaa_ldr
                        .as_ref()
                        .expect("MSAA GPU particle pipelines prepared before drawing")
                }
            } else if self.active_hdr {
                cache.hdr.as_ref().unwrap_or(&cache.ldr)
            } else {
                &cache.ldr
            };
            pass.set_pipeline(match weighted {
                Some(phase) => cache
                    .weighted
                    .as_ref()
                    .expect("admitted weighted particle pipeline")
                    .get(phase),
                None => &pipelines[usize::from(source.additive)],
            });
            pass.set_bind_group(0, &owner.render_group, &[]);
            let texture = source.texture.as_ref().map_or(&self.white_sprite, |t| {
                &self.textures.get(&t.asset).unwrap().sprite_nearest
            });
            pass.set_bind_group(1, texture, &[]);
            pass.set_bind_group(2, soft, &[]);
            pass.set_vertex_buffer(0, owner.output.slice(..));
            pass.draw(0..6, 0..live);
        }
    }

    pub(super) fn auto_and_compact_particle_telemetry(&self) -> AutoAndCompactTelemetry {
        let state = self.gpu_particles.borrow();
        let wp = &state.world_particles;
        AutoAndCompactTelemetry {
            auto_offloaded_gpu_emitters: wp.auto_offloaded_gpu_emitters,
            auto_offloaded_gpu_particles: wp.auto_offloaded_gpu_particles,
            auto_offload_fallback_emitters: wp.auto_offload_fallback_emitters,
            auto_offload_dispatches: wp.auto_offload_dispatches,
            compact_cpu_particle_count: wp.compact_cpu_particle_count,
            compact_cpu_batch_count: wp.compact_cpu_batch_count,
            compact_cpu_capacity: wp.compact_cpu_capacity,
        }
    }

    pub(super) fn has_active_world_particles(&self) -> bool {
        let state = self.gpu_particles.borrow();
        let wp = &state.world_particles;
        wp.active && (!wp.prepared_auto_draws.is_empty() || !wp.compact_frame.is_empty())
    }

    /// Partition `world`'s CPU `ParticleEmitter`s into auto-offloaded GPU compute
    /// emitters (native/WebGPU), direct 48-byte compact CPU instances (WebGL2/colliding/XY),
    /// and legacy fallback instances (mesh particles or custom fragment surface programs).
    pub(super) fn prepare_world_particles_for_frame(
        &mut self,
        entities: &[RenderEntity],
        world: &engine_core::EngineWorld,
    ) -> Result<(Vec<engine_features::ParticleRenderInstance>, bool), RenderError> {
        let mut hidden: Vec<&str> = entities
            .iter()
            .filter(|e| !e.active)
            .map(|e| e.id.as_str())
            .collect();
        hidden.sort_unstable();
        hidden.dedup();
        let mut surfaces: Vec<&str> = entities
            .iter()
            .filter(|e| e.surface.is_some())
            .map(|e| e.id.as_str())
            .collect();
        surfaces.sort_unstable();
        surfaces.dedup();

        // Reserve GPU emitter/particle headroom for explicit `GpuParticleEmitter`s first.
        let mut explicit_emitters = 0usize;
        let mut explicit_particles = 0u32;
        for e in entities {
            if let Some(src) = &e.gpu_particle_emitter {
                explicit_emitters += 1;
                explicit_particles = explicit_particles.saturating_add(src.count);
            }
        }
        let remaining_emitters = MAX_GPU_PARTICLE_EMITTERS.saturating_sub(explicit_emitters);
        let remaining_particles = MAX_GPU_PARTICLES.saturating_sub(explicit_particles);

        let cam = self.effective_camera();
        let eye = cam.eye();
        let forward = (cam.target - eye).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        let up = right.cross(forward).normalize();
        let camera_basis = engine_features::CompactCameraBasis {
            eye: eye.to_array(),
            forward: forward.to_array(),
            right: right.to_array(),
            up: up.to_array(),
        };

        let mut state = self.gpu_particles.borrow_mut();
        let wp = &mut state.world_particles;
        wp.active = false;
        wp.prepared_auto_draws.clear();
        wp.billboard_view_slots.clear();
        wp.xy_view_slot = None;

        engine_features::extract_particle_frame_with_scratch(
            world,
            self.gpu_particles_supported,
            remaining_emitters,
            remaining_particles,
            camera_basis,
            &hidden,
            &surfaces,
            &mut wp.frame_scratch,
        )
        .map_err(error)?;

        // Validate loaded textures for both auto-offloaded and compact CPU emitters up front.
        for emitter in &wp.frame_scratch.gpu_auto_emitters {
            if let Some(tex) = &emitter.source.texture {
                let image = self.textures.get(&tex.asset).ok_or_else(|| {
                    error(format!("Particle texture {} is not loaded", tex.asset))
                })?;
                if !image.size[0].is_multiple_of(tex.columns)
                    || !image.size[1].is_multiple_of(tex.rows)
                {
                    return Err(error(
                        "Auto-offloaded GPU particle atlas dimensions must divide the imported image",
                    ));
                }
            }
        }
        for batch in wp
            .frame_scratch
            .compact_billboard_emitters
            .iter()
            .chain(wp.frame_scratch.compact_xy_emitters.iter())
        {
            if let Some(tex) = &batch.texture
                && !self.textures.contains_key(tex)
            {
                return Err(error(format!("Particle texture {tex} is not loaded")));
            }
        }

        wp.auto_offloaded_gpu_emitters = wp.frame_scratch.gpu_auto_emitters.len();
        wp.auto_offloaded_gpu_particles = wp
            .frame_scratch
            .gpu_auto_emitters
            .iter()
            .map(|e| e.live_count)
            .sum();
        wp.auto_offload_fallback_emitters = wp.frame_scratch.fallback_emitter_count;
        wp.compact_cpu_particle_count =
            wp.frame_scratch.compact_billboards.len() + wp.frame_scratch.compact_xy.len();
        wp.compact_cpu_batch_count = 0;

        let has_soft_depth = wp.frame_scratch.any_soft_distance();
        let legacy = std::mem::take(&mut wp.frame_scratch.legacy_fallback);
        wp.active = !wp.frame_scratch.gpu_auto_emitters.is_empty()
            || !wp.frame_scratch.compact_billboards.is_empty()
            || !wp.frame_scratch.compact_xy.is_empty();
        Ok((legacy, has_soft_depth))
    }

    pub(super) fn finish_world_particles_frame(&mut self) {
        let mut state = self.gpu_particles.borrow_mut();
        let wp = &mut state.world_particles;
        wp.active = false;
        wp.prepared_auto_draws.clear();
        wp.billboard_view_slots.clear();
        wp.xy_view_slot = None;
    }

    /// Per-view preparation and GPU compute dispatch for auto-offloaded CPU
    /// `ParticleEmitter`s and direct 48-byte compact CPU particle instances.
    /// Must run before the view's render pass begins.
    pub(super) fn dispatch_world_particles_for_view(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        sample_count: u32,
        weighted: bool,
    ) {
        let mut state = self.gpu_particles.borrow_mut();
        let wp = &mut state.world_particles;
        if !wp.active {
            return;
        }
        let cam = self.effective_camera();
        let eye = cam.eye();
        let forward = (cam.target - eye).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        let up = right.cross(forward).normalize();
        let view_projection = self.view_projection;
        let view_frustum = view_projection
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite())
            .then(|| gpu_bounds::FrustumPlanes::new(view_projection));

        // 1. Assemble frustum-culled, sorted 48-byte compact CPU particle instances.
        particles::assemble_compact_frame(
            &wp.frame_scratch,
            &cam,
            view_frustum.as_ref(),
            &mut wp.compact_frame,
        );

        let has_auto =
            self.gpu_particles_supported && !wp.frame_scratch.gpu_auto_emitters.is_empty();
        let has_compact = !wp.compact_frame.is_empty();
        if !has_auto && !has_compact {
            wp.prepared_auto_draws.clear();
            wp.billboard_view_slots.clear();
            wp.xy_view_slot = None;
            wp.compact_cpu_batch_count = 0;
            return;
        }

        // 2. Lazily initialize the WebGL2-compatible 48-byte compact render cache.
        let render_cache = wp.compact_render.get_or_insert_with(|| {
            CompactRenderCache::new(&self.device, &self.texture_layout, &self.soft_layout)
        });
        let format = self.active_accumulation.format();
        let mut next_view_slot = 0usize;

        // 3. Upload 48-byte compact CPU billboard & XY vertex buffers + view uniforms.
        wp.billboard_view_slots.clear();
        if !wp.compact_frame.billboard_instances.is_empty() {
            let needed = wp.compact_frame.billboard_instances.len();
            let mut resized = false;
            if needed > render_cache.billboard_capacity || render_cache.billboard_buffer.is_none() {
                let cap = needed.max(64).next_power_of_two();
                render_cache.billboard_buffer =
                    Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Compact 48B CPU billboard particle instances"),
                        size: (cap * std::mem::size_of::<particles::CompactParticleGpu>()) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
                render_cache.billboard_capacity = cap;
                resized = true;
            }
            if let Some(buf) = &render_cache.billboard_buffer {
                render_cache.billboard_upload.write_if_changed(
                    &self.queue,
                    buf,
                    &wp.compact_frame.billboard_instances,
                    resized,
                );
            }
            for batch in &wp.compact_frame.billboard_batches {
                let slot = next_view_slot;
                next_view_slot += 1;
                render_cache.write_view_slot(
                    &self.device,
                    &self.queue,
                    slot,
                    CompactViewUniform {
                        view_projection: view_projection.to_cols_array_2d(),
                        right_soft: right.extend(batch.soft_distance).to_array(),
                        up_flags: up.extend(0.0).to_array(),
                    },
                );
                wp.billboard_view_slots.push(slot);
                if weighted && !batch.additive {
                    render_cache.ensure_pipeline(
                        &self.device,
                        CompactPipelineKey {
                            format: wgpu::TextureFormat::Rgba16Float,
                            sample_count: 1,
                            additive: false,
                            depth_test: true,
                            oit_phase: Some(0),
                        },
                        self.pipeline_cache.as_ref(),
                    );
                    render_cache.ensure_pipeline(
                        &self.device,
                        CompactPipelineKey {
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            sample_count: 1,
                            additive: false,
                            depth_test: true,
                            oit_phase: Some(1),
                        },
                        self.pipeline_cache.as_ref(),
                    );
                } else {
                    render_cache.ensure_pipeline(
                        &self.device,
                        CompactPipelineKey {
                            format,
                            sample_count,
                            additive: batch.additive,
                            depth_test: true,
                            oit_phase: None,
                        },
                        self.pipeline_cache.as_ref(),
                    );
                }
            }
        }

        wp.xy_view_slot = None;
        if !wp.compact_frame.xy_instances.is_empty() {
            let needed = wp.compact_frame.xy_instances.len();
            let mut resized = false;
            if needed > render_cache.xy_capacity || render_cache.xy_buffer.is_none() {
                let cap = needed.max(64).next_power_of_two();
                render_cache.xy_buffer = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Compact 48B CPU XY particle instances"),
                    size: (cap * std::mem::size_of::<particles::CompactParticleGpu>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
                render_cache.xy_capacity = cap;
                resized = true;
            }
            if let Some(buf) = &render_cache.xy_buffer {
                render_cache.xy_upload.write_if_changed(
                    &self.queue,
                    buf,
                    &wp.compact_frame.xy_instances,
                    resized,
                );
            }
            let slot = next_view_slot;
            next_view_slot += 1;
            render_cache.write_view_slot(
                &self.device,
                &self.queue,
                slot,
                CompactViewUniform {
                    view_projection: view_projection.to_cols_array_2d(),
                    right_soft: [1.0, 0.0, 0.0, 0.0],
                    up_flags: [0.0, 1.0, 0.0, 0.0],
                },
            );
            wp.xy_view_slot = Some(slot);
            for batch in &wp.compact_frame.xy_batches {
                render_cache.ensure_pipeline(
                    &self.device,
                    CompactPipelineKey {
                        format,
                        sample_count,
                        additive: batch.additive,
                        depth_test: false,
                        oit_phase: None,
                    },
                    self.pipeline_cache.as_ref(),
                );
            }
        }
        wp.compact_cpu_batch_count =
            wp.compact_frame.billboard_batches.len() + wp.compact_frame.xy_batches.len();
        wp.compact_cpu_capacity = render_cache.billboard_capacity + render_cache.xy_capacity;

        // 4. Auto-offload GPU compute simulation for eligible non-colliding standard emitters.
        wp.prepared_auto_draws.clear();
        if !has_auto {
            return;
        }
        let compute_cache = wp.auto_compute.get_or_insert_with(|| {
            AutoOffloadComputeCache::new(&self.device, self.pipeline_cache.as_ref())
        });
        let mut dispatch_list: Vec<(String, u32)> = Vec::new();
        for emitter in &wp.frame_scratch.gpu_auto_emitters {
            if !gpu_bounds::auto_offload_visible(emitter, view_projection) {
                continue;
            }
            let src = &emitter.source;
            let owner =
                compute_cache.ensure_owner(&self.device, &emitter.emitter, emitter.total_span);
            let mut batches = [AutoOffloadBatchUniform::zeroed(); MAX_GPU_PARTICLE_BATCHES];
            let mut draw_start = 0u32;
            for (dst, batch) in batches.iter_mut().zip(&emitter.batches) {
                *dst = AutoOffloadBatchUniform {
                    model: batch.birth_frame,
                    range: [draw_start, batch.count, batch.age_ticks, batch.first_serial],
                };
                draw_start += batch.count;
            }
            let input = AutoOffloadInput {
                model: emitter.world_matrix,
                right: right.extend(0.0).to_array(),
                up: up.extend(0.0).to_array(),
                parameters: [
                    emitter.total_span,
                    src.seed,
                    emitter.batches.len() as u32,
                    u32::from(src.space == engine_features::ParticleSpace::Local),
                ],
                lifetime: [src.lifetime_ticks[0], src.lifetime_ticks[1], 0, 0],
                position_min: Vec3::from_array(src.position_min).extend(0.0).to_array(),
                position_max: Vec3::from_array(src.position_max).extend(0.0).to_array(),
                velocity_min: Vec3::from_array(src.velocity_min).extend(0.0).to_array(),
                velocity_max: Vec3::from_array(src.velocity_max).extend(0.0).to_array(),
                acceleration: Vec3::from_array(src.acceleration).extend(0.0).to_array(),
                rotation_angvel: [
                    src.rotation[0],
                    src.rotation[1],
                    src.angular_velocity[0],
                    src.angular_velocity[1],
                ],
                billboard: src.billboard.as_ref().map_or([0.0; 4], |b| {
                    [
                        b.aspect_ratio,
                        f32::from(b.velocity_aligned),
                        b.stretch_seconds,
                        b.max_length,
                    ]
                }),
                shape: shape_input(&src.shape),
                cone: cone_input(&src.velocity_shape),
                speed: speed_input(&src.velocity_shape),
                curves: [
                    src.size.len() as u32,
                    src.color.len() as u32,
                    u32::from(src.texture.is_some()),
                    0,
                ],
                atlas: src.texture.as_ref().map_or([1, 1, 1, 0], |t| {
                    [t.columns, t.rows, t.frame_ticks, u32::from(t.looped)]
                }),
                size_keys: std::array::from_fn(|i| {
                    src.size
                        .get(i)
                        .map_or([0.0; 4], |k| [k.time, k.value, 0.0, 0.0])
                }),
                color_keys: std::array::from_fn(|i| {
                    src.color
                        .get(i)
                        .map_or([[0.0; 4]; 2], |k| [[k.time, 0.0, 0.0, 0.0], k.value])
                }),
                batches,
            };
            let input_bytes = bytemuck::bytes_of(&input);
            let unchanged = owner
                .last_input
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == input_bytes);
            if !unchanged {
                self.queue.write_buffer(&owner.input, 0, input_bytes);
                if let Some(cached) = owner.last_input.as_deref_mut() {
                    *cached = input;
                } else {
                    owner.last_input = Some(Box::new(input));
                }
                dispatch_list.push((emitter.emitter.clone(), emitter.total_span));
            }
            let view_slot = next_view_slot;
            next_view_slot += 1;
            render_cache.write_view_slot(
                &self.device,
                &self.queue,
                view_slot,
                CompactViewUniform {
                    view_projection: view_projection.to_cols_array_2d(),
                    right_soft: right.extend(src.soft_distance).to_array(),
                    up_flags: up.extend(0.0).to_array(),
                },
            );
            let additive = src.blend == engine_features::ParticleBlend::Additive;
            if weighted && !additive {
                render_cache.ensure_pipeline(
                    &self.device,
                    CompactPipelineKey {
                        format: wgpu::TextureFormat::Rgba16Float,
                        sample_count: 1,
                        additive: false,
                        depth_test: true,
                        oit_phase: Some(0),
                    },
                    self.pipeline_cache.as_ref(),
                );
                render_cache.ensure_pipeline(
                    &self.device,
                    CompactPipelineKey {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        sample_count: 1,
                        additive: false,
                        depth_test: true,
                        oit_phase: Some(1),
                    },
                    self.pipeline_cache.as_ref(),
                );
            } else {
                render_cache.ensure_pipeline(
                    &self.device,
                    CompactPipelineKey {
                        format,
                        sample_count,
                        additive,
                        depth_test: true,
                        oit_phase: None,
                    },
                    self.pipeline_cache.as_ref(),
                );
            }
            wp.prepared_auto_draws.push(PreparedAutoDraw {
                emitter: emitter.emitter.clone(),
                texture: src.texture.as_ref().map(|t| t.asset.clone()),
                additive,
                view_slot,
                span: emitter.total_span,
            });
        }
        if !dispatch_list.is_empty() {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Auto-offload CPU particle simulation"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&compute_cache.compute);
            for (id, span) in &dispatch_list {
                if let Some(owner) = compute_cache.owners.get(id)
                    && *span > 0
                {
                    pass.set_bind_group(0, &owner.compute_group, &[]);
                    pass.dispatch_workgroups(span.div_ceil(64), 1, 1);
                    wp.auto_offload_dispatches = wp.auto_offload_dispatches.saturating_add(1);
                }
            }
        }
    }

    pub(super) fn draw_world_particles_in_pass(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        soft: &wgpu::BindGroup,
        mode: GpuParticleDrawMode,
    ) {
        let state = self.gpu_particles.borrow();
        let wp = &state.world_particles;
        if !wp.active {
            return;
        }
        let Some(render_cache) = wp.compact_render.as_ref() else {
            return;
        };
        let oit_phase_key = mode.weighted.map(|p| match p {
            oit::Phase::Accumulation => 0u8,
            oit::Phase::Revealage => 1u8,
        });
        let format = match mode.weighted {
            Some(oit::Phase::Accumulation) => wgpu::TextureFormat::Rgba16Float,
            Some(oit::Phase::Revealage) => wgpu::TextureFormat::Rgba8Unorm,
            None => self.active_accumulation.format(),
        };
        let sample_count = if mode.weighted.is_some() {
            1
        } else {
            mode.sample_count
        };

        // 1. Direct 48-byte compact CPU billboard particles.
        if let Some(buf) = &render_cache.billboard_buffer {
            let mut bound_vbuf = false;
            for (batch, &slot) in wp
                .compact_frame
                .billboard_batches
                .iter()
                .zip(&wp.billboard_view_slots)
            {
                if (mode.weighted.is_some() && batch.additive)
                    || (mode.additive_only && !batch.additive)
                {
                    continue;
                }
                let key = CompactPipelineKey {
                    format,
                    sample_count,
                    additive: if mode.weighted.is_some() {
                        false
                    } else {
                        batch.additive
                    },
                    depth_test: true,
                    oit_phase: oit_phase_key,
                };
                let Some(pipeline) = render_cache.pipelines.get(&key) else {
                    continue;
                };
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &render_cache.view_slots[slot].group, &[]);
                let texture = batch.texture.as_deref().map_or(&self.white_sprite, |id| {
                    &self.textures.get(id).unwrap().sprite_linear
                });
                pass.set_bind_group(1, texture, &[]);
                pass.set_bind_group(2, soft, &[]);
                if !bound_vbuf {
                    pass.set_vertex_buffer(0, buf.slice(..));
                    bound_vbuf = true;
                }
                pass.draw(0..6, batch.start..batch.end);
            }
        }

        // 2. Auto-offloaded GPU compute billboard particles.
        if let Some(compute_cache) = &wp.auto_compute {
            for draw in &wp.prepared_auto_draws {
                if (mode.weighted.is_some() && draw.additive)
                    || (mode.additive_only && !draw.additive)
                    || draw.span == 0
                {
                    continue;
                }
                let Some(owner) = compute_cache.owners.get(&draw.emitter) else {
                    continue;
                };
                let key = CompactPipelineKey {
                    format,
                    sample_count,
                    additive: if mode.weighted.is_some() {
                        false
                    } else {
                        draw.additive
                    },
                    depth_test: true,
                    oit_phase: oit_phase_key,
                };
                let Some(pipeline) = render_cache.pipelines.get(&key) else {
                    continue;
                };
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &render_cache.view_slots[draw.view_slot].group, &[]);
                let texture = draw.texture.as_deref().map_or(&self.white_sprite, |id| {
                    &self.textures.get(id).unwrap().sprite_linear
                });
                pass.set_bind_group(1, texture, &[]);
                pass.set_bind_group(2, soft, &[]);
                pass.set_vertex_buffer(0, owner.output.slice(..));
                pass.draw(0..6, 0..draw.span);
            }
        }

        // 3. Direct 48-byte compact CPU XY particles (only in the non-OIT sorted/XY pass).
        if mode.weighted.is_none()
            && let (Some(buf), Some(slot)) = (&render_cache.xy_buffer, wp.xy_view_slot)
        {
            let mut bound_vbuf = false;
            for batch in &wp.compact_frame.xy_batches {
                let key = CompactPipelineKey {
                    format,
                    sample_count,
                    additive: batch.additive,
                    depth_test: false,
                    oit_phase: None,
                };
                let Some(pipeline) = render_cache.pipelines.get(&key) else {
                    continue;
                };
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &render_cache.view_slots[slot].group, &[]);
                let texture = batch.texture.as_deref().map_or(&self.white_sprite, |id| {
                    &self.textures.get(id).unwrap().sprite_linear
                });
                pass.set_bind_group(1, texture, &[]);
                pass.set_bind_group(2, soft, &[]);
                if !bound_vbuf {
                    pass.set_vertex_buffer(0, buf.slice(..));
                    bound_vbuf = true;
                }
                pass.draw(0..6, batch.start..batch.end);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn set_gpu_particles_supported_for_test(&mut self, supported: bool) {
        self.gpu_particles_supported = supported;
    }
}

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
#[path = "renderer_gpu_shapes_tests.rs"]
mod shape_tests;

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod auto_offload_tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_features::{
        PARTICLE_EMITTER, ParticleBillboard, ParticleBlend, ParticleCollision,
        ParticleCollisionHit, ParticleCollisionResponse, ParticleColorKey, ParticleDimension,
        ParticleEmitter, ParticleQuery3d, ParticleSizeKey, ParticleSpace, ParticleState,
        ParticleTexture, ParticlesPlugin,
    };
    use engine_model::{EntityDef, Scene};
    use std::time::Duration;
    use wgpu::util::DeviceExt;

    fn build_particle_scene(
        emitters: Vec<(&str, Transform, ParticleEmitter)>,
    ) -> engine_core::Engine {
        let mut entities = BTreeMap::new();
        for (id, tf, emitter) in emitters {
            entities.insert(
                id.into(),
                EntityDef {
                    label: id.into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            serde_json::to_value(tf).unwrap(),
                        ),
                        (
                            PARTICLE_EMITTER.into(),
                            serde_json::to_value(&emitter).unwrap(),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "a5b00000-0000-4000-8000-000000000000".into(),
            label: "Auto Offload Particle Scene".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ParticlesPlugin).unwrap();
        builder
            .register_extension(
                "test.auto_offload_col3d@1",
                serde_json::json!({}),
                ParticleQuery3d {
                    cast: |_, query| {
                        Ok(Some(ParticleCollisionHit {
                            distance: query.distance * 0.5,
                            normal: [0.0, 1.0, 0.0],
                        }))
                    },
                },
            )
            .unwrap();
        builder.build(scene, 7).unwrap()
    }

    fn render_entities_for(ids: &[&str]) -> Vec<RenderEntity> {
        ids.iter()
            .map(|id| RenderEntity {
                id: (*id).into(),
                label: (*id).into(),
                kind: "empty".into(),
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
                color: [1.0; 3],
                role: "effect".into(),
                active: true,
                mesh_id: None,
                procedural_mesh: None,
                instance_set: None,
                instance_burst: None,
                vat_crowd: None,
                gpu_particle_emitter: None,
                gpu_particle_state: None,
                terrain: None,
                environment_lighting: None,
                reflection_probe: None,
                lightmap: None,
                debug_draw: None,
                decal: None,
                mesh_node: None,
                skin: None,
                sprite_skin: None,
                morph_weights: None,
                roughness: 0.5,
                metallic: 0.0,
                material_override: false,
                color_texture: None,
                material_features: None,
                surface: None,
                render_pipeline: None,
                view_texture: None,
                light: None,
                light2d: None,
                light2d_environment: None,
                light2d_receiver: None,
                light2d_occluder: None,
                lod: None,
                mesh_lod: None,
                pixel_snap: None,
                dither_fade: None,
                world_matrix: None,
                sprite: None,
                tilemap: None,
                camera2d: None,
            })
            .collect()
    }

    #[test]
    fn auto_offload_activates_on_native_gpu_and_matches_webgl2_compact_fallback() {
        const ID: &str = "a5b00000-0000-4000-8000-000000000001";
        let emitter = ParticleEmitter {
            capacity: 256,
            seed: 42,
            autoplay: true,
            burst: 128,
            rate_per_second: 0,
            lifetime_ticks: [40, 60],
            space: ParticleSpace::World,
            dimension: ParticleDimension::Billboard,
            position_min: [-0.8, -0.8, -0.2],
            position_max: [0.8, 0.8, 0.2],
            velocity_min: [-0.2, -0.2, 0.0],
            velocity_max: [0.2, 0.2, 0.0],
            acceleration: [0.0, 0.0, 0.0],
            size: vec![
                ParticleSizeKey {
                    time: 0.0,
                    value: 0.45,
                },
                ParticleSizeKey {
                    time: 1.0,
                    value: 0.45,
                },
            ],
            color: vec![
                ParticleColorKey {
                    time: 0.0,
                    value: [1.0, 0.35, 0.1, 1.0],
                },
                ParticleColorKey {
                    time: 1.0,
                    value: [1.0, 0.35, 0.1, 1.0],
                },
            ],
            ..Default::default()
        };
        let mut engine = build_particle_scene(vec![(ID, Transform::default(), emitter)]);
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
        }
        let hash_before = engine.state_hash().unwrap();

        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
            .expect("native GPU required");
        renderer.clear_color = [0.0, 0.0, 0.0];
        renderer.set_grid(false);
        renderer.camera.target = Vec3::ZERO;
        renderer.camera.distance = 4.0;
        renderer.camera.yaw = 0.0;
        renderer.camera.pitch = 0.0;
        renderer.update_camera();
        let entities = render_entities_for(&[ID]);
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

        // 1. Native GPU path: auto-offload MUST activate.
        renderer
            .draw_entities_with_world_particles(&entities, engine.world(), &[])
            .unwrap();
        let caps_gpu: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert_eq!(caps_gpu["gpu_particles"]["auto_offloaded_gpu_emitters"], 1);
        assert_eq!(
            caps_gpu["gpu_particles"]["auto_offloaded_gpu_particles"],
            128
        );
        assert_eq!(caps_gpu["particles"]["auto_offloaded_gpu_emitters"], 1);
        assert_eq!(caps_gpu["particles"]["compact_instance_stride"], 48);
        assert_eq!(caps_gpu["particles"]["compact_cpu_particle_count"], 0);
        assert!(
            caps_gpu["gpu_particles"]["auto_offload_dispatches"]
                .as_u64()
                .unwrap()
                >= 1
        );
        let gpu_capture = renderer.capture_rgba().unwrap();
        let gpu_lit_pixels = gpu_capture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 20)
            .count();
        assert!(
            gpu_lit_pixels > 50,
            "auto-offloaded GPU particles must render visible pixels, got {gpu_lit_pixels}"
        );

        // 2. WebGL2 fallback path (`gpu_particles_supported = false`): 48B compact CPU path activates.
        renderer.set_gpu_particles_supported_for_test(false);
        renderer
            .draw_entities_with_world_particles(&entities, engine.world(), &[])
            .unwrap();
        let caps_gl: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert_eq!(caps_gl["gpu_particles"]["auto_offloaded_gpu_emitters"], 0);
        assert_eq!(caps_gl["particles"]["auto_offloaded_gpu_emitters"], 0);
        assert_eq!(caps_gl["particles"]["compact_cpu_particle_count"], 128);
        assert_eq!(caps_gl["particles"]["compact_cpu_batch_count"], 1);
        let gl_capture = renderer.capture_rgba().unwrap();
        let gl_lit_pixels = gl_capture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 20)
            .count();
        assert!(
            gl_lit_pixels > 50,
            "compact 48B CPU fallback must render visible pixels, got {gl_lit_pixels}"
        );

        // Visual parity between native GPU auto-offload and compact 48B CPU fallback.
        let max_channel_diff = gpu_capture
            .rgba
            .iter()
            .zip(gl_capture.rgba.iter())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(
            max_channel_diff <= 2,
            "GPU auto-offload and compact 48B CPU path must achieve visual parity; max diff = {max_channel_diff}"
        );

        // Deterministic CPU simulation state hash is completely untouched by rendering.
        assert_eq!(engine.state_hash().unwrap(), hash_before);
    }

    #[test]
    fn auto_offload_partitions_mixed_eligible_colliding_xy_and_large_curve_emitters() {
        const ELIGIBLE: &str = "a5b00000-0000-4000-8000-000000000010";
        const COLLIDING: &str = "a5b00000-0000-4000-8000-000000000011";
        const XY: &str = "a5b00000-0000-4000-8000-000000000012";
        const LARGE_CURVE: &str = "a5b00000-0000-4000-8000-000000000013";

        let eligible = ParticleEmitter {
            capacity: 128,
            seed: 1,
            autoplay: true,
            burst: 64,
            lifetime_ticks: [30, 60],
            ..Default::default()
        };
        let colliding = ParticleEmitter {
            capacity: 64,
            seed: 2,
            autoplay: true,
            burst: 24,
            lifetime_ticks: [30, 60],
            collision: Some(ParticleCollision {
                dimension: engine_features::PerceptionDimension::Xyz,
                response: ParticleCollisionResponse::Bounce,
                restitution: 0.5,
                friction: 0.1,
                max_hits: 10,
                memberships: u32::MAX,
                filter: u32::MAX,
            }),
            ..Default::default()
        };
        let xy = ParticleEmitter {
            capacity: 64,
            seed: 3,
            autoplay: true,
            burst: 16,
            dimension: ParticleDimension::Xy,
            lifetime_ticks: [30, 60],
            ..Default::default()
        };
        let large_curve = ParticleEmitter {
            capacity: 64,
            seed: 4,
            autoplay: true,
            burst: 20,
            lifetime_ticks: [30, 60],
            size: (0..10)
                .map(|i| ParticleSizeKey {
                    time: i as f32 / 9.0,
                    value: 0.25,
                })
                .collect(),
            ..Default::default()
        };

        let mut engine = build_particle_scene(vec![
            (ELIGIBLE, Transform::default(), eligible),
            (COLLIDING, Transform::default(), colliding),
            (XY, Transform::default(), xy),
            (LARGE_CURVE, Transform::default(), large_curve),
        ]);
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }

        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
            .expect("native GPU required");
        let entities = render_entities_for(&[ELIGIBLE, COLLIDING, XY, LARGE_CURVE]);
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer
            .draw_entities_with_world_particles(&entities, engine.world(), &[])
            .unwrap();

        let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert_eq!(caps["gpu_particles"]["auto_offloaded_gpu_emitters"], 1);
        assert_eq!(caps["gpu_particles"]["auto_offloaded_gpu_particles"], 64);
        assert_eq!(caps["gpu_particles"]["auto_offload_fallback_emitters"], 3);
        assert_eq!(
            caps["particles"]["compact_cpu_particle_count"],
            24 + 16 + 20
        );
        assert!(
            caps["particles"]["compact_cpu_batch_count"]
                .as_u64()
                .unwrap()
                >= 2
        );
    }

    #[test]
    fn auto_offload_compute_readback_matches_cpu_compact_kinematics() {
        const ID: &str = "a5b00000-0000-4000-8000-000000000020";
        let emitter = ParticleEmitter {
            capacity: 256,
            seed: 1337,
            autoplay: true,
            burst: 128,
            rate_per_second: 0,
            lifetime_ticks: [2, 6],
            space: ParticleSpace::World,
            dimension: ParticleDimension::Billboard,
            shape: ParticleShape::Disk {
                inner_radius: 0.25,
                outer_radius: 1.0,
            },
            velocity_shape: ParticleVelocityShape::Cone {
                axis: [0.0, 1.0, 0.0],
                half_angle_radians: 0.5,
                speed: [1.0, 3.0],
            },
            acceleration: [0.3, -9.8, -0.2],
            rotation: [-0.8, 0.8],
            angular_velocity: [-1.5, 1.5],
            billboard: Some(ParticleBillboard {
                aspect_ratio: 0.5,
                velocity_aligned: true,
                stretch_seconds: 0.15,
                max_length: 2.5,
            }),
            texture: Some(ParticleTexture {
                asset: "a".repeat(64),
                columns: 4,
                rows: 2,
                frame_ticks: 1,
                looped: true,
            }),
            blend: ParticleBlend::Additive,
            ..Default::default()
        };
        let tf = Transform {
            translation: [1.5, 0.5, -2.0],
            rotation: [0.0, 0.38268343, 0.0, 0.9238795],
            scale: [1.2, 0.8, 1.0],
        };
        let mut engine = build_particle_scene(vec![(ID, tf, emitter.clone())]);
        // Step 4 ticks so variable-lifetime [2, 6] particles have mixed live + expired slots!
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
        }
        let state = engine.world().get::<ParticleState>(ID).unwrap();
        assert!(state.particles.len() < 128 && !state.particles.is_empty());

        let cam = engine_features::CompactCameraBasis {
            eye: [0.0, 0.0, 5.0],
            forward: [0.0, 0.0, -1.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
        };
        let mut cpu_instances = Vec::new();
        let mut cpu_keys = Vec::new();
        let mut cpu_culled = 0;
        engine_features::emit_compact_emitter_particles(
            &emitter,
            state,
            None,
            cam,
            0,
            &mut cpu_instances,
            &mut cpu_keys,
            &mut cpu_culled,
        )
        .unwrap();

        let offloaded = engine_features::try_extract_auto_offload_emitter(
            ID,
            &emitter,
            state,
            Mat4::IDENTITY.to_cols_array_2d(),
            MAX_GPU_PARTICLES_PER_EMITTER,
        )
        .unwrap()
        .expect("emitter must be eligible");

        let renderer = pollster::block_on(SceneRenderer::create_native_offscreen([32, 32]))
            .expect("native GPU required");
        let cache = AutoOffloadComputeCache::new(&renderer.device, None);
        let mut batches = [AutoOffloadBatchUniform::zeroed(); MAX_GPU_PARTICLE_BATCHES];
        let mut draw_start = 0u32;
        for (dst, b) in batches.iter_mut().zip(&offloaded.batches) {
            *dst = AutoOffloadBatchUniform {
                model: b.birth_frame,
                range: [draw_start, b.count, b.age_ticks, b.first_serial],
            };
            draw_start += b.count;
        }
        let input = AutoOffloadInput {
            model: offloaded.world_matrix,
            right: [cam.right[0], cam.right[1], cam.right[2], 0.0],
            up: [cam.up[0], cam.up[1], cam.up[2], 0.0],
            parameters: [
                offloaded.total_span,
                emitter.seed,
                offloaded.batches.len() as u32,
                0,
            ],
            lifetime: [emitter.lifetime_ticks[0], emitter.lifetime_ticks[1], 0, 0],
            position_min: Vec3::from_array(emitter.position_min)
                .extend(0.0)
                .to_array(),
            position_max: Vec3::from_array(emitter.position_max)
                .extend(0.0)
                .to_array(),
            velocity_min: Vec3::from_array(emitter.velocity_min)
                .extend(0.0)
                .to_array(),
            velocity_max: Vec3::from_array(emitter.velocity_max)
                .extend(0.0)
                .to_array(),
            acceleration: Vec3::from_array(emitter.acceleration)
                .extend(0.0)
                .to_array(),
            rotation_angvel: [
                emitter.rotation[0],
                emitter.rotation[1],
                emitter.angular_velocity[0],
                emitter.angular_velocity[1],
            ],
            billboard: emitter.billboard.as_ref().map_or([0.0; 4], |b| {
                [
                    b.aspect_ratio,
                    f32::from(b.velocity_aligned),
                    b.stretch_seconds,
                    b.max_length,
                ]
            }),
            shape: shape_input(&emitter.shape),
            cone: cone_input(&emitter.velocity_shape),
            speed: speed_input(&emitter.velocity_shape),
            curves: [
                emitter.size.len() as u32,
                emitter.color.len() as u32,
                u32::from(emitter.texture.is_some()),
                0,
            ],
            atlas: emitter.texture.as_ref().map_or([1, 1, 1, 0], |t| {
                [t.columns, t.rows, t.frame_ticks, u32::from(t.looped)]
            }),
            size_keys: std::array::from_fn(|i| {
                emitter
                    .size
                    .get(i)
                    .map_or([0.0; 4], |k| [k.time, k.value, 0.0, 0.0])
            }),
            color_keys: std::array::from_fn(|i| {
                emitter
                    .color
                    .get(i)
                    .map_or([[0.0; 4]; 2], |k| [[k.time, 0.0, 0.0, 0.0], k.value])
            }),
            batches,
        };
        let bytes = u64::from(offloaded.total_span) * 48;
        let input_buf = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&input),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let output_buf = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &cache.compute_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: input_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: output_buf.as_entire_binding(),
                    },
                ],
            });
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&cache.compute);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(offloaded.total_span.div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output_buf, 0, &readback, 0, bytes);
        let sub = renderer.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        renderer
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(sub),
                timeout: Some(Duration::from_secs(10)),
            })
            .unwrap();
        rx.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        let mapped = readback.slice(..).get_mapped_range().unwrap();
        let gpu_out: &[particles::CompactParticleGpu] = bytemuck::cast_slice(&mapped);

        // Filter non-zero live GPU slots and verify exact count + tight parity vs CPU compact output.
        let live_gpu: Vec<_> = gpu_out
            .iter()
            .copied()
            .filter(|p| p.position_width[3] > 0.0)
            .collect();
        assert_eq!(live_gpu.len(), cpu_instances.len());
        for (idx, (g, c)) in live_gpu.iter().zip(cpu_instances.iter()).enumerate() {
            for k in 0..4 {
                assert!(
                    (g.position_width[k] - c.position_width[k]).abs() < 1e-4,
                    "position_width[{k}] mismatch at {idx}: gpu={} cpu={}",
                    g.position_width[k],
                    c.position_width[k]
                );
                assert!(
                    (g.color[k] - c.color[k]).abs() < 1e-4,
                    "color[{k}] mismatch at {idx}"
                );
            }
            assert!(
                (g.height_angle[0] - c.height_angle[0]).abs() < 1e-4,
                "height mismatch at {idx}: gpu={} cpu={}",
                g.height_angle[0],
                c.height_angle[0]
            );
            assert!(
                (g.height_angle[1] - c.height_angle[1]).abs() < 1e-3,
                "angle mismatch at {idx}: gpu={} cpu={}",
                g.height_angle[1],
                c.height_angle[1]
            );
            assert_eq!(g.uv_rect_packed, c.uv_rect_packed, "uv mismatch at {idx}");
        }
        drop(mapped);
        readback.unmap();
    }
}
