//! Weighted blended transparency uses immutable per-view targets. It never reads
//! simulation state. Float blending is required and failure is explicit at admission.
use super::{GeometryPass, geometry_pipeline_mode, post, sprites_gpu, trails_gpu};
pub(super) fn resolve_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("OIT resolve textures"),
        entries: &[0, 1].map(|binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }),
    })
}

#[derive(Clone)]
pub(super) struct Targets {
    pub accumulation: wgpu::TextureView,
    pub revealage: wgpu::TextureView,
    /// Pre-built OIT resolve bind group cached with the target textures (zero per-frame creation).
    pub resolve_group: wgpu::BindGroup,
}
impl Targets {
    pub fn new(
        device: &wgpu::Device,
        resolve_layout: &wgpu::BindGroupLayout,
        size: [u32; 2],
    ) -> Self {
        let accumulation = post::texture(
            device,
            size,
            wgpu::TextureFormat::Rgba16Float,
            "Weighted accumulation",
        );
        let revealage = post::texture(
            device,
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            "Weighted revealage",
        );
        let resolve_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("OIT resolve inputs"),
            layout: resolve_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&accumulation),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&revealage),
                },
            ],
        });
        Self {
            accumulation,
            revealage,
            resolve_group,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
    Accumulation,
    Revealage,
}
#[derive(Clone)]
pub(super) struct Pair {
    pub accumulation: wgpu::RenderPipeline,
    pub revealage: wgpu::RenderPipeline,
}
impl Pair {
    pub fn get(&self, phase: Phase) -> &wgpu::RenderPipeline {
        match phase {
            Phase::Accumulation => &self.accumulation,
            Phase::Revealage => &self.revealage,
        }
    }
}
#[derive(Clone)]
pub(super) struct MeshPair {
    pub accumulation: super::pipelines::VertexPipelinePair,
    pub revealage: super::pipelines::VertexPipelinePair,
}
impl MeshPair {
    pub fn get(&self, phase: Phase, compact_vertex: bool) -> &wgpu::RenderPipeline {
        match phase {
            Phase::Accumulation => self.accumulation.get(compact_vertex),
            Phase::Revealage => self.revealage.get(compact_vertex),
        }
    }
}
pub(super) fn color_targets(phase: Phase) -> [Option<wgpu::ColorTargetState>; 1] {
    let (format, src_factor, dst_factor) = match phase {
        Phase::Accumulation => (
            wgpu::TextureFormat::Rgba16Float,
            wgpu::BlendFactor::One,
            wgpu::BlendFactor::One,
        ),
        Phase::Revealage => (
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::BlendFactor::Zero,
            wgpu::BlendFactor::OneMinusSrcAlpha,
        ),
    };
    let component = wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation: wgpu::BlendOperation::Add,
    };
    [Some(wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState {
            color: component,
            alpha: component,
        }),
        write_mask: wgpu::ColorWrites::ALL,
    })]
}
pub(super) struct Pipelines {
    pub mesh: MeshPair,
    pub particles: Pair,
    pub trails: Pair,
    ldr: wgpu::RenderPipeline,
    hdr: wgpu::RenderPipeline,
}
impl Pipelines {
    /// Number of pipelines in one set.
    pub const PIPELINES: u32 = 8;

    pub fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        mesh_layout: &wgpu::PipelineLayout,
        sprite_layout: sprites_gpu::Layouts<'_>,
        trail_layout: trails_gpu::Layouts<'_>,
        resolve_layout: &wgpu::BindGroupLayout,
        program: &str,
    ) -> Self {
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("OIT resolve"),
            bind_group_layouts: &[Some(resolve_layout)],
            immediate_size: 0,
        });
        let resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("OIT resolve"),
            source: wgpu::ShaderSource::Wgsl(include_str!("oit-resolve.wgsl").into()),
        });
        let pipeline = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("OIT resolve"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &resolve_shader,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &resolve_shader,
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: sprite_layout.cache,
            })
        };
        let mesh = |phase| {
            geometry_pipeline_mode(
                device,
                shader,
                mesh_layout,
                wgpu::TextureFormat::Rgba16Float,
                GeometryPass::Oit(phase),
                sprite_layout.cache,
            )
        };
        let particles = |phase| {
            sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: sprite_layout.camera,
                    texture: sprite_layout.texture,
                    material: sprite_layout.material,
                    soft: sprite_layout.soft,
                    cache: sprite_layout.cache,
                },
                sprites_gpu::Configuration {
                    depth_test: true,
                    additive: false,
                    oit: Some(phase),
                    format: wgpu::TextureFormat::Rgba16Float,
                    program,
                },
            )
        };
        let trails = |phase| {
            trails_gpu::pipeline(
                device,
                trails_gpu::Layouts {
                    camera: trail_layout.camera,
                    texture: trail_layout.texture,
                    material: trail_layout.material,
                    soft: trail_layout.soft,
                    cache: trail_layout.cache,
                },
                trails_gpu::Configuration {
                    depth_test: true,
                    additive: false,
                    oit: Some(phase),
                    format: wgpu::TextureFormat::Rgba16Float,
                    program,
                },
            )
        };
        Self {
            mesh: MeshPair {
                accumulation: mesh(Phase::Accumulation),
                revealage: mesh(Phase::Revealage),
            },
            particles: Pair {
                accumulation: particles(Phase::Accumulation),
                revealage: particles(Phase::Revealage),
            },
            trails: Pair {
                accumulation: trails(Phase::Accumulation),
                revealage: trails(Phase::Revealage),
            },
            ldr: pipeline(wgpu::TextureFormat::Rgba8Unorm),
            hdr: pipeline(wgpu::TextureFormat::Rgba16Float),
        }
    }
    pub fn resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &post::Target,
        hdr: bool,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let targets = target.oit.as_ref().expect("admitted weighted target");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Weighted transparency resolve"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.scene,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes,
            ..Default::default()
        });
        pass.set_pipeline(if hdr { &self.hdr } else { &self.ldr });
        pass.set_bind_group(0, &targets.resolve_group, &[]);
        pass.draw(0..3, 0..1);
    }
}
