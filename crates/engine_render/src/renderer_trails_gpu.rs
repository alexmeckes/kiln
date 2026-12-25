//! GPU pipelines for bounded, already-extruded triangle ribbons.
use super::trails::Vertex;

pub(super) struct Layouts<'a> {
    pub camera: &'a wgpu::BindGroupLayout,
    pub texture: &'a wgpu::BindGroupLayout,
    pub material: &'a wgpu::BindGroupLayout,
    pub soft: &'a wgpu::BindGroupLayout,
    pub cache: Option<&'a wgpu::PipelineCache>,
}
pub(super) struct Configuration<'a> {
    pub depth_test: bool,
    pub additive: bool,
    pub oit: Option<super::oit::Phase>,
    pub format: wgpu::TextureFormat,
    pub program: &'a str,
}
pub(super) fn pipeline(
    device: &wgpu::Device,
    layouts: Layouts<'_>,
    configuration: Configuration<'_>,
) -> wgpu::RenderPipeline {
    pipeline_samples(device, layouts, configuration, 1)
}
pub(super) fn pipeline_samples(
    device: &wgpu::Device,
    layouts: Layouts<'_>,
    configuration: Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Transparent textured ribbons"),
        source: wgpu::ShaderSource::Wgsl(
            super::program_shader::trail(configuration.program).into(),
        ),
    });
    pipeline_with_shader_samples(device, &shader, layouts, configuration, sample_count)
}

pub(super) fn pipeline_samples_cached(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: Layouts<'_>,
    configuration: Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let wgsl = super::program_shader::trail(configuration.program);
    let shader = shader_cache.get_or_compile(device, Some("Transparent textured ribbons"), &wgsl);
    pipeline_with_shader_samples(device, &shader, layouts, configuration, sample_count)
}

fn pipeline_with_shader_samples(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layouts: Layouts<'_>,
    configuration: Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let Configuration {
        depth_test,
        additive,
        oit,
        format,
        program: _,
    } = configuration;
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Ribbon camera and texture"),
        bind_group_layouts: &[
            Some(layouts.camera),
            Some(layouts.texture),
            Some(layouts.material),
            Some(layouts.soft),
        ],
        immediate_size: 0,
    });
    let attributes =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x4, 3 => Float32];
    let regular_targets = [Some(wgpu::ColorTargetState {
        format,
        blend: Some(if additive {
            // Straight-alpha source energy adds to the destination. Preserve
            // destination alpha so an additive effect cannot punch a hole.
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
        }),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let oit_targets = oit.map(super::oit::color_targets);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Ordered ribbon triangles"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("_engine_trail_vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(match oit {
                Some(super::oit::Phase::Accumulation) => "_engine_sprite_oit",
                Some(super::oit::Phase::Revealage) => "_engine_sprite_reveal",
                None => "_engine_sprite_fragment",
            }),
            compilation_options: Default::default(),
            targets: oit_targets.as_ref().unwrap_or(&regular_targets),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(false),
            depth_compare: Some(if depth_test {
                wgpu::CompareFunction::LessEqual
            } else {
                wgpu::CompareFunction::Always
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache: layouts.cache,
    })
}

pub(super) fn vertex_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Ribbon vertices"),
        size: (capacity * std::mem::size_of::<Vertex>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
