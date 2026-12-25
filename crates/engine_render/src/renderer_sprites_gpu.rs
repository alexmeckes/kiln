//! GPU pipelines for ordered instanced sprites and linear-light frame presentation.
use super::sprites::Instance;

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

pub(super) fn pipeline_samples_cached(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: Layouts<'_>,
    configuration: Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let Configuration {
        depth_test,
        additive,
        oit,
        format,
        program,
    } = configuration;
    let wgsl = super::program_shader::sprite(program);
    let shader = shader_cache.get_or_compile(device, Some("Transparent atlas sprites"), &wgsl);
    pipeline_with_shader_samples(
        device,
        &shader,
        layouts,
        ShaderPipelineOptions {
            depth_test,
            additive,
            oit,
            format,
            sample_count,
        },
    )
}

pub(super) fn pipeline_samples(
    device: &wgpu::Device,
    layouts: Layouts<'_>,
    configuration: Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let Configuration {
        depth_test,
        additive,
        oit,
        format,
        program,
    } = configuration;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Transparent atlas sprites"),
        source: wgpu::ShaderSource::Wgsl(super::program_shader::sprite(program).into()),
    });
    pipeline_with_shader_samples(
        device,
        &shader,
        layouts,
        ShaderPipelineOptions {
            depth_test,
            additive,
            oit,
            format,
            sample_count,
        },
    )
}

#[derive(Clone, Copy)]
pub(super) struct ShaderPipelineOptions {
    pub depth_test: bool,
    pub additive: bool,
    pub oit: Option<super::oit::Phase>,
    pub format: wgpu::TextureFormat,
    pub sample_count: u32,
}

pub(super) fn pipeline_with_shader_samples(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layouts: Layouts<'_>,
    options: ShaderPipelineOptions,
) -> wgpu::RenderPipeline {
    let ShaderPipelineOptions {
        depth_test,
        additive,
        oit,
        format,
        sample_count,
    } = options;
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Sprite camera and atlas"),
        bind_group_layouts: &[
            Some(layouts.camera),
            Some(layouts.texture),
            Some(layouts.material),
            Some(layouts.soft),
        ],
        immediate_size: 0,
    });
    let attributes = wgpu::vertex_attr_array![
        0 => Float32x4, 1 => Float32x4, 2 => Float32x4,
        3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4,
        7 => Float32x4, 8 => Float32x4, 9 => Float32x4
    ];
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
        label: Some("Ordered alpha sprite batches"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("_engine_sprite_vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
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

/// The three draws of an opaque pixel-sprite batch (`alpha: cutout`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cutout {
    /// The lit scene pass: colour with depth write.
    Color,
    /// The outline prepass: packed depth and identity.
    Outline,
    /// The outline prepass with the crease normal target.
    OutlineNormals,
}
/// Cutout sprites write depth and no blend. The outline variants render into the
/// soft-depth target, so they cannot bind it, and they need only the atlas: their
/// layout is the camera and texture groups.
pub(super) fn cutout_pipeline(
    device: &wgpu::Device,
    layouts: Layouts<'_>,
    kind: Cutout,
    format: wgpu::TextureFormat,
    program: &str,
) -> wgpu::RenderPipeline {
    cutout_pipeline_samples(device, layouts, kind, format, program, 1)
}

pub(super) fn cutout_pipeline_samples_cached(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: Layouts<'_>,
    kind: Cutout,
    format: wgpu::TextureFormat,
    program: &str,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let wgsl = super::program_shader::sprite(program);
    let shader = shader_cache.get_or_compile(device, Some("Cutout atlas sprites"), &wgsl);
    cutout_pipeline_with_shader_samples(device, &shader, layouts, kind, format, sample_count)
}

pub(super) fn cutout_pipeline_samples(
    device: &wgpu::Device,
    layouts: Layouts<'_>,
    kind: Cutout,
    format: wgpu::TextureFormat,
    program: &str,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Cutout atlas sprites"),
        source: wgpu::ShaderSource::Wgsl(super::program_shader::sprite(program).into()),
    });
    cutout_pipeline_with_shader_samples(device, &shader, layouts, kind, format, sample_count)
}

pub(super) fn cutout_pipeline_with_shader_samples(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layouts: Layouts<'_>,
    kind: Cutout,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Cutout sprite camera and atlas"),
        bind_group_layouts: &[
            Some(layouts.camera),
            Some(layouts.texture),
            Some(layouts.material),
            Some(layouts.soft),
        ][..if kind == Cutout::Color { 4 } else { 2 }],
        immediate_size: 0,
    });
    let attributes = wgpu::vertex_attr_array![
        0 => Float32x4, 1 => Float32x4, 2 => Float32x4,
        3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4,
        7 => Float32x4, 8 => Float32x4, 9 => Float32x4
    ];
    let target = |format| {
        Some(wgpu::ColorTargetState {
            format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })
    };
    // The prepass targets are always Rgba8Unorm, whatever the scene format.
    let prepass = [wgpu::TextureFormat::Rgba8Unorm; 3].map(target);
    let color = [target(format)];
    let (entry, targets): (_, &[_]) = match kind {
        Cutout::Color => ("_engine_sprite_cutout", &color),
        Cutout::Outline => ("_engine_sprite_cutout_outline", &prepass[..2]),
        Cutout::OutlineNormals => ("_engine_sprite_cutout_outline_normal", &prepass),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Opaque cutout sprite batches"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("_engine_sprite_vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets,
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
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

pub(super) fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Sprite instances"),
        size: (capacity * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
