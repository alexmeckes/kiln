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
}

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
#[path = "renderer_gpu_shapes_tests.rs"]
mod shape_tests;
