//! GPU-generated instance data. All buffers are transient, bounded and reusable.
use super::*;
use engine_model::gpu_particles::*;
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Input {
    model: [[f32; 4]; 4],
    view_projection: [[f32; 4]; 4],
    right: [f32; 4],
    up: [f32; 4],
    parameters: [u32; 4],
    extent_size: [f32; 4],
    velocity_min: [f32; 4],
    velocity_max: [f32; 4],
    acceleration: [f32; 4],
    color: [f32; 4],
    /// Mode (0 loop, 1 burst), live particles, live bursts, unused.
    burst: [u32; 4],
    /// Per live burst: first instance, count, serial, age in ticks.
    burst_range: [[u32; 4]; MAX_GPU_PARTICLE_BURSTS],
    /// Per live burst: world origin.
    burst_origin: [[f32; 4]; MAX_GPU_PARTICLE_BURSTS],
}
/// Prefix table for the live bursts, oldest first. Burst `n` owns instances
/// `first..first + count`, so instances `0..live` are exactly the live particles.
fn burst_table(
    state: &GpuParticleState,
) -> (
    [[u32; 4]; MAX_GPU_PARTICLE_BURSTS],
    [[f32; 4]; MAX_GPU_PARTICLE_BURSTS],
) {
    let mut range = [[0; 4]; MAX_GPU_PARTICLE_BURSTS];
    let mut origin = [[0.; 4]; MAX_GPU_PARTICLE_BURSTS];
    let mut first = 0;
    for (slot, burst) in state.bursts.iter().enumerate() {
        range[slot] = [first, burst.count, burst.serial, burst.age];
        origin[slot] = Vec3::from_array(burst.origin).extend(0.).to_array();
        first += burst.count;
    }
    (range, origin)
}
#[derive(Clone)]
struct Owner {
    capacity: u32,
    output: wgpu::Buffer,
    input: wgpu::Buffer,
    compute_group: wgpu::BindGroup,
    render_group: wgpu::BindGroup,
}
#[derive(Clone)]
pub(super) struct Cache {
    compute: wgpu::ComputePipeline,
    compute_layout: wgpu::BindGroupLayout,
    uniform_layout: wgpu::BindGroupLayout,
    ldr: [wgpu::RenderPipeline; 2],
    hdr: Option<[wgpu::RenderPipeline; 2]>,
    owners: BTreeMap<String, Owner>,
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
}
fn population(entities: &[RenderEntity]) -> BTreeMap<String, u32> {
    entities
        .iter()
        .filter_map(|e| {
            e.gpu_particle_emitter
                .as_ref()
                .map(|source| (e.id.clone(), source.count))
        })
        .collect()
}
fn population_key(sources: &BTreeMap<String, u32>) -> String {
    serde_json::to_string(sources).expect("bounded GPU populations serialize")
}
const MAX_INPUT_OUTPUT_BYTES: u64 = MAX_GPU_PARTICLES as u64 * 32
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
        visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn render_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    additive: bool,
) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0=>Float32x4,1=>Float32x4];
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
                array_stride: 32,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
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
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
impl Cache {
    fn new(device: &wgpu::Device, hdr: bool) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU particle compute and billboard shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu_particles.wgsl").into()),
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
            cache: None,
        });
        let render_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU particles render"),
            bind_group_layouts: &[Some(&uniform_layout)],
            immediate_size: 0,
        });
        let make = |format| {
            [
                render_pipeline(device, &render_layout, &shader, format, false),
                render_pipeline(device, &render_layout, &shader, format, true),
            ]
        };
        Self {
            compute,
            compute_layout,
            uniform_layout,
            ldr: make(wgpu::TextureFormat::Rgba8Unorm),
            hdr: hdr.then(|| make(wgpu::TextureFormat::Rgba16Float)),
            owners: BTreeMap::new(),
        }
    }
    fn owner(&self, device: &wgpu::Device, capacity: u32) -> Owner {
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU particle compute output instances"),
            size: u64::from(capacity) * 32,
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
        }
    }
}
pub(super) fn validate(entities: &[RenderEntity], supported: bool) -> Result<(), String> {
    let mut owners = 0;
    let mut particles = 0u64;
    let mut ids = BTreeSet::new();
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
        if state.source_hash != engine_features::gpu_particles::gpu_particle_source_hash(source)? {
            return Err("GPU particle source pin does not match saved emitter".into());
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
/// One active emitter prepared for this frame; `live` is the compute size and
/// the draw instance count.
struct Draw<'a> {
    entity: &'a RenderEntity,
    source: &'a GpuParticleEmitter,
    state: &'a GpuParticleState,
    owner: &'a Owner,
    live: u32,
}
impl SceneRenderer {
    pub(super) fn gpu_particle_resource_receipts(&self) -> serde_json::Value {
        let state = self.gpu_particles.borrow();
        serde_json::json!({
            "prepared_populations":state.prepared.len(),
            "retained_input_output_bytes":state.prepared.values().map(|entry|entry.bytes).sum::<u64>(),
            "pending_input_output_bytes":state.pending_bytes,
            "pending_admissions":state.pending_admissions,
            "max_pending_admissions":2,
            "max_retained_pending_input_output_bytes":MAX_INPUT_OUTPUT_BYTES*2,
            "input_bytes_per_emitter":std::mem::size_of::<Input>(),
            "active_population":state.active_key,
        })
    }
    pub(super) fn gpu_particles_ready(&self, entities: &[RenderEntity]) -> bool {
        if validate(entities, self.gpu_particles_supported).is_err() {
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
            .map(|count| u64::from(*count) * 32 + std::mem::size_of::<Input>() as u64)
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
                "Active and pending GPU particles exceed 4 MiB plus bounded input buffers",
            ));
        }
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.pending_bytes += reserved;
        state.pending_admissions += 1;
        let allocation = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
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
                        .unwrap_or_else(|| Cache::new(&self.device, self.scene_hdr.is_some())),
                )
            };
            if let Some(cache) = &mut cache {
                let pending: Vec<_> = sources
                    .iter()
                    .filter(|(id, count)| {
                        cache
                            .owners
                            .get(*id)
                            .is_none_or(|owner| owner.capacity != **count)
                    })
                    .map(|(id, count)| (id.clone(), cache.owner(&self.device, *count)))
                    .collect();
                cache.owners.retain(|id, _| sources.contains_key(id));
                cache.owners.extend(pending);
            }
            Prepared { cache, bytes }
        };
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
        validate(entities, self.gpu_particles_supported).map_err(error)?;
        if !self.gpu_particles_ready(entities) {
            return Err(error(
                "GPU particle population is not prepared; await prepare_scene_render_pipeline before drawing new owners/counts",
            ));
        }
        self.gpu_particles_population = population_key(&population(entities));
        Ok(())
    }
    pub(super) fn finish_gpu_particles(&mut self) {
        self.gpu_particles.borrow_mut().active_key = self.gpu_particles_population.clone();
    }
    pub(super) fn encode_gpu_particles(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entities: &[RenderEntity],
        target: &post::Target,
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
        let camera_frame =
            Mat4::look_at_rh(self.camera.eye(), self.camera.target, Vec3::Y).inverse();
        let right = camera_frame.x_axis.truncate();
        let up = camera_frame.y_axis.truncate();
        let mut draws = Vec::new();
        for e in entities.iter().filter(|e| e.active) {
            let Some(source) = &e.gpu_particle_emitter else {
                continue;
            };
            let state = e
                .gpu_particle_state
                .as_ref()
                .ok_or_else(|| error("GPU particle state missing"))?;
            let owner = &cache.owners[&e.id];
            // Loop mode simulates the whole population; burst mode only the live bursts.
            let burst = source.mode == GpuParticleMode::Burst;
            let live = if burst { state.live() } else { source.count };
            let (burst_range, burst_origin) = burst_table(state);
            let input = Input {
                model: entity_matrix(e).to_cols_array_2d(),
                view_projection: self.view_projection.to_cols_array_2d(),
                right: right.extend(0.).to_array(),
                up: up.extend(0.).to_array(),
                parameters: [
                    source.count,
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
                velocity_min: Vec3::from_array(source.velocity_min).extend(0.).to_array(),
                velocity_max: Vec3::from_array(source.velocity_max).extend(0.).to_array(),
                acceleration: Vec3::from_array(source.acceleration).extend(0.).to_array(),
                color: source.color,
                burst: [u32::from(burst), live, state.bursts.len() as u32, 0],
                burst_range,
                burst_origin,
            };
            self.queue
                .write_buffer(&owner.input, 0, bytemuck::bytes_of(&input));
            draws.push(Draw {
                entity: e,
                source,
                state,
                owner,
                live,
            });
        }
        if draws.is_empty() {
            return Ok(());
        }
        // A burst emitter with nothing alive costs no compute or draw.
        if draws.iter().any(|draw| draw.live > 0) {
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("GPU particle simulation"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&cache.compute);
                for draw in draws.iter().filter(|draw| draw.live > 0) {
                    pass.set_bind_group(0, &draw.owner.compute_group, &[]);
                    pass.dispatch_workgroups(draw.live.div_ceil(64), 1, 1);
                }
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Compute-driven GPU particle billboards"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.scene,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            for draw in draws.iter().filter(|draw| draw.live > 0) {
                let pipelines = if self.active_hdr {
                    cache.hdr.as_ref().unwrap_or(&cache.ldr)
                } else {
                    &cache.ldr
                };
                pass.set_pipeline(&pipelines[usize::from(draw.source.additive)]);
                pass.set_bind_group(0, &draw.owner.render_group, &[]);
                pass.set_vertex_buffer(0, draw.owner.output.slice(..));
                pass.draw(0..6, 0..draw.live);
            }
        }
        self.gpu_particle_receipts = draws
            .iter()
            .map(|draw| {
                serde_json::json!({
                    "entity":draw.entity.id,
                    "mode":draw.source.mode,
                    "particles":draw.source.count,
                    "live":draw.live,
                    "bursts":draw.state.bursts.len(),
                    "instances":draw.live,
                    "phase_tick":draw.state.phase_tick,
                    "workgroups":draw.live.div_ceil(64),
                    "output_bytes":u64::from(draw.live)*32,
                })
            })
            .collect();
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn burst(age: u32, count: u32, serial: u32, origin: [f32; 3]) -> GpuParticleBurstRecord {
        GpuParticleBurstRecord {
            age,
            count,
            serial,
            origin,
        }
    }

    #[test]
    fn gpu_particle_burst_prefix_table_packs_live_bursts_oldest_first() {
        let state = GpuParticleState {
            source_hash: String::new(),
            phase_tick: 0,
            bursts: vec![
                burst(30, 100, 4, [1., 2., 3.]),
                burst(12, 40, 5, [-1., 0., 0.5]),
                burst(0, 7, 9, [0., 0., 0.]),
            ],
            next_serial: 10,
        };
        let (range, origin) = burst_table(&state);
        assert_eq!(
            range[..3],
            [[0, 100, 4, 30], [100, 40, 5, 12], [140, 7, 9, 0]]
        );
        assert_eq!(origin[..2], [[1., 2., 3., 0.], [-1., 0., 0.5, 0.]]);
        assert!(range[3..].iter().all(|entry| *entry == [0; 4]));
        assert_eq!(state.live(), 147);
        assert_eq!(
            burst_table(&GpuParticleState {
                bursts: vec![],
                ..state
            })
            .0,
            [[0; 4]; 16]
        );
    }

    #[test]
    fn gpu_particle_uniform_matches_the_wgsl_input_layout() {
        let module = naga::front::wgsl::parse_str(include_str!("gpu_particles.wgsl")).unwrap();
        let span = module
            .types
            .iter()
            .find_map(|(_, ty)| match (&ty.name, &ty.inner) {
                (Some(name), naga::TypeInner::Struct { span, .. }) if name == "Input" => {
                    Some(*span)
                }
                _ => None,
            })
            .expect("Input struct");
        assert_eq!(span as usize, std::mem::size_of::<Input>());
    }
}
