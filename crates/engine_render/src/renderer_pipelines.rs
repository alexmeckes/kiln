//! Shared GPU buffer, texture view, render pipeline, and error construction helpers.
use super::*;

pub(super) fn instance_buffer(device: &wgpu::Device, count: usize, storage: bool) -> wgpu::Buffer {
    let mut usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
    if storage {
        usage |= wgpu::BufferUsages::STORAGE;
    }
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Scene instance transforms and materials"),
        size: (count * std::mem::size_of::<Instance>()) as u64,
        usage,
        mapped_at_creation: false,
    })
}
pub(super) fn shadow_depth_texture_and_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    sampled: bool,
    copyable: bool,
    label: &str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    if sampled {
        usage |= wgpu::TextureUsages::TEXTURE_BINDING;
    }
    if copyable {
        usage |= wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}
#[cold]
#[inline(never)]
pub(super) fn missing_asset_error(kind: &str, id: &str, state: &str) -> RenderError {
    error(format!("{kind} {id} {state}"))
}

#[cold]
#[inline(never)]
pub(super) fn texture_not_loaded_error(id: &str) -> RenderError {
    missing_asset_error(
        "Texture asset",
        id,
        "is not loaded. Import PNG/JPEG bytes before drawing.",
    )
}

#[cold]
#[inline(never)]
pub(super) fn diagnostics_error(
    diagnostics: Vec<engine_assets::MaterialProgramDiagnostic>,
) -> RenderError {
    error(serde_json::to_string(&diagnostics).unwrap_or_default())
}

#[cold]
#[inline(never)]
pub(super) fn unsupported_srgb_accumulation_error(name: &str) -> RenderError {
    error(format!(
        "{name} are not available with an rgba8unorm_srgb scene (pixel mode, hdr off, tone_mapping none); use hdr auto or tone_mapping aces"
    ))
}

#[cold]
#[inline(never)]
pub(super) fn missing_uv_error(id: &str, primitive: usize, tex_coord: u32) -> RenderError {
    error(format!(
        "Mesh {id} primitive {primitive} is missing UV{tex_coord} for a mapped material"
    ))
}

pub(super) fn sha256_matches_hex(bytes: &[u8], hex: &str) -> bool {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hex = hex.as_bytes();
    if hex.len() != 64 {
        return false;
    }
    let digest = Sha256::digest(bytes);
    for (i, &byte) in digest.iter().enumerate() {
        if hex[i * 2] != HEX[(byte >> 4) as usize] || hex[i * 2 + 1] != HEX[(byte & 0x0f) as usize]
        {
            return false;
        }
    }
    true
}

pub(super) fn mesh(
    device: &wgpu::Device,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    color: [f32; 3],
    roughness: f32,
    metallic: f32,
) -> Mesh {
    Mesh {
        vertices: Some(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Mesh vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
        ),
        indices: Some(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Mesh indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
        ),
        mega_alloc: None,
        compact_vertices: false,
        count: indices.len() as u32,
        local_bounds: skin::bounds(vertices.iter().map(|v| Vec3::from_array(v.position))).unwrap(),
        cpu_positions: vertices.iter().map(|v| v.position).collect(),
        cpu_vertices: Vec::new(),
        morph_targets: Vec::new(),
        morph_weights: Vec::new(),
        gpu_morph: None,
        node: None,
        source_world: Mat4::IDENTITY,
        triangles: indices,
        color,
        roughness,
        metallic,
        color_texture: None,
        normal_texture: None,
        metallic_roughness_texture: None,
        emissive_texture: None,
        occlusion_texture: None,
        has_uv1: false,
        features: material::Values::default(),
        material_name: None,
        has_uv: true,
    }
}
/// Pair of render pipelines sharing one shader module and layout: `full` binds the 88B
/// `Vertex` stream (skinned, morphed, terrain, built-in primitives), while `compact` binds
/// the 40B `StaticVertex` stream (static imported meshes & `GeometryMegaBuffer`).
#[derive(Clone)]
pub(super) struct VertexPipelinePair {
    pub(super) full: wgpu::RenderPipeline,
    pub(super) compact: wgpu::RenderPipeline,
}

impl VertexPipelinePair {
    #[inline]
    pub(super) fn get(&self, compact: bool) -> &wgpu::RenderPipeline {
        if compact { &self.compact } else { &self.full }
    }
}

pub(super) fn geometry_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
    blended: bool,
    cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    geometry_pipeline_kind(
        device, shader, layout, format, shadow, blended, false, cache,
    )
}
#[allow(clippy::too_many_arguments)]
pub(super) fn geometry_pipeline_kind(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
    blended: bool,
    soft: bool,
    cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    geometry_pipeline_mode(
        device,
        shader,
        layout,
        format,
        if shadow {
            GeometryPass::Shadow
        } else if soft {
            GeometryPass::Soft
        } else if blended {
            GeometryPass::Blend
        } else {
            GeometryPass::Opaque
        },
        cache,
    )
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum GeometryPass {
    Opaque,
    OpaqueCulled,
    OpaqueEqual,
    Blend,
    Shadow,
    Soft,
    Outline,
    OutlineNormals,
    Oit(oit::Phase),
}
pub(super) fn geometry_pipeline_mode(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    mode: GeometryPass,
    cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    geometry_pipeline_mode_samples(device, shader, layout, format, mode, 1, cache)
}
pub(super) const FULL_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,11=>Float32x4,12=>Uint32x4,13=>Float32x4,14=>Float32x4];
pub(super) const COMPACT_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![0=>Float32x3,11=>Float32x2,1=>Snorm16x4,12=>Float16x2,13=>Unorm8x4,14=>Float32];
pub(super) const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4,5=>Float32x4,9=>Float32x4,10=>Float32x4];

pub(super) fn geometry_pipeline_mode_samples(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    mode: GeometryPass,
    sample_count: u32,
    cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    VertexPipelinePair {
        full: geometry_pipeline_variant(
            device,
            shader,
            layout,
            format,
            mode,
            sample_count,
            false,
            cache,
        ),
        compact: geometry_pipeline_variant(
            device,
            shader,
            layout,
            format,
            mode,
            sample_count,
            true,
            cache,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn geometry_pipeline_variant(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    mode: GeometryPass,
    sample_count: u32,
    compact_vertex: bool,
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let shadow = mode == GeometryPass::Shadow;
    let blended = mode == GeometryPass::Blend || matches!(mode, GeometryPass::Oit(_));
    let soft = mode == GeometryPass::Soft;
    // Packed depth, identity and, for crease lines, the octahedral normal.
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
    let targets = [Some(wgpu::ColorTargetState {
        format,
        blend: blended.then_some(wgpu::BlendState::ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let oit_targets = if let GeometryPass::Oit(phase) = mode {
        Some(oit::color_targets(phase))
    } else {
        None
    };
    // 6 vertex + 6 instance attributes = 12 total, leaving generous headroom under
    // WebGL2/ANGLE's 16-attribute limit (including gl_InstanceID).
    let (vertex_stride, vertex_attributes, vertex_entry) = if compact_vertex {
        (
            std::mem::size_of::<StaticVertex>() as u64,
            &COMPACT_VERTEX_ATTRIBUTES,
            if shadow {
                "_engine_vertex_shadow_static"
            } else {
                "_engine_vertex_main_static"
            },
        )
    } else {
        (
            std::mem::size_of::<Vertex>() as u64,
            &FULL_VERTEX_ATTRIBUTES,
            if shadow {
                "_engine_vertex_shadow"
            } else {
                "_engine_vertex_main"
            },
        )
    };
    let instance_attributes = INSTANCE_ATTRIBUTES;
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow {
            "Shadow caster pipeline"
        } else {
            "GGX scene pipeline"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex_entry),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: vertex_stride,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: vertex_attributes,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attributes,
                }),
            ],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(if shadow {
                "_engine_fragment_shadow"
            } else if matches!(mode, GeometryPass::OpaqueCulled | GeometryPass::OpaqueEqual) {
                "_engine_fragment_opaque"
            } else if mode == GeometryPass::Oit(oit::Phase::Accumulation) {
                "_engine_fragment_oit"
            } else if mode == GeometryPass::Oit(oit::Phase::Revealage) {
                "_engine_fragment_reveal"
            } else if mode == GeometryPass::Outline {
                "_engine_fragment_outline_depth"
            } else if mode == GeometryPass::OutlineNormals {
                "_engine_fragment_outline_normal_depth"
            } else if soft {
                "_engine_fragment_soft_depth"
            } else {
                "_engine_fragment_main"
            }),
            compilation_options: Default::default(),
            targets: if mode == GeometryPass::Outline {
                &outline_targets[..2]
            } else if mode == GeometryPass::OutlineNormals {
                &outline_targets
            } else if shadow {
                &[]
            } else if let Some(targets) = &oit_targets {
                targets
            } else {
                &targets
            },
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: matches!(mode, GeometryPass::OpaqueCulled | GeometryPass::OpaqueEqual)
                .then_some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: if shadow {
                wgpu::TextureFormat::Depth32Float
            } else {
                wgpu::TextureFormat::Depth24Plus
            },
            depth_write_enabled: Some(!blended && mode != GeometryPass::OpaqueEqual),
            depth_compare: Some(if mode == GeometryPass::OpaqueEqual {
                wgpu::CompareFunction::Equal
            } else {
                wgpu::CompareFunction::LessEqual
            }),
            stencil: Default::default(),
            bias: if shadow {
                wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.,
                    clamp: 0.,
                }
            } else {
                Default::default()
            },
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache,
    })
}
/// Hardware Z-only opaque shadow caster pipeline pair (`fragment: None`, `cull_mode: Back`).
/// Uses pipeline layout `[camera_layout, None, None, skin_layout]` with NO `@group(2)` material bind group.
pub(super) fn shadow_depth_only_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    let build = |compact_vertex: bool| {
        let (vertex_stride, vertex_attributes, entry_point) = if compact_vertex {
            (
                std::mem::size_of::<StaticVertex>() as u64,
                &COMPACT_VERTEX_ATTRIBUTES,
                "_engine_vertex_shadow_depth_static",
            )
        } else {
            (
                std::mem::size_of::<Vertex>() as u64,
                &FULL_VERTEX_ATTRIBUTES,
                "_engine_vertex_shadow_depth",
            )
        };
        let instance_attributes = INSTANCE_ATTRIBUTES;
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Shadow caster depth-only opaque pipeline"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: vertex_stride,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: vertex_attributes,
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Instance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &instance_attributes,
                    }),
                ],
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.,
                    clamp: 0.,
                },
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache,
        })
    };
    VertexPipelinePair {
        full: build(false),
        compact: build(true),
    }
}
pub(super) fn line_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    line_pipeline_samples(device, shader, layout, format, overlay, 1, cache)
}
pub(super) fn line_pipeline_samples(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
    sample_count: u32,
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if overlay {
            "Selection and transform axes"
        } else {
            "World grid"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("_engine_vertex_line"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("_engine_fragment_line"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(false),
            depth_compare: Some(if overlay {
                wgpu::CompareFunction::Always
            } else {
                // Equal quantized depth belongs to the opaque scene surface, not the editor grid.
                wgpu::CompareFunction::Less
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache,
    })
}

/// Color-pass scene pipelines compiled for 4x hardware MSAA on demand (zero startup cost when msaa == 1).
pub(super) struct MsaaScenePipelines {
    pub(super) opaque: VertexPipelinePair,
    pub(super) opaque_culled: VertexPipelinePair,
    pub(super) blend: VertexPipelinePair,
    pub(super) grid: wgpu::RenderPipeline,
    pub(super) particles: wgpu::RenderPipeline,
    pub(super) additive_particles: wgpu::RenderPipeline,
    pub(super) sprites: wgpu::RenderPipeline,
    pub(super) additive_sprites: wgpu::RenderPipeline,
    pub(super) sprites_cutout: wgpu::RenderPipeline,
    pub(super) trails: wgpu::RenderPipeline,
    pub(super) additive_trails: wgpu::RenderPipeline,
    pub(super) trails_xy: wgpu::RenderPipeline,
    pub(super) additive_trails_xy: wgpu::RenderPipeline,
}

impl MsaaScenePipelines {
    /// Number of pipelines compiled in one MSAA scene set.
    pub(super) const PIPELINES: u32 = 13;
}

pub(super) struct MsaaScenePipelineInputs<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) camera_layout: &'a wgpu::BindGroupLayout,
    pub(super) shadow_layout: &'a wgpu::BindGroupLayout,
    pub(super) material_layout: &'a wgpu::BindGroupLayout,
    pub(super) skin_layout: &'a wgpu::BindGroupLayout,
    pub(super) texture_layout: &'a wgpu::BindGroupLayout,
    pub(super) soft_layout: &'a wgpu::BindGroupLayout,
    pub(super) pipeline_cache: Option<&'a wgpu::PipelineCache>,
}

pub(super) fn build_msaa_scene_pipelines(
    inputs: &MsaaScenePipelineInputs<'_>,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> MsaaScenePipelines {
    let device = inputs.device;
    let cache = inputs.pipeline_cache;
    let default_program = program_shader::default_program();
    let mesh_wgsl = program_shader::mesh(&default_program);
    let shader =
        shader_cache.get_or_compile(device, Some("MSAA scene PBR and editor grid"), &mesh_wgsl);
    let material_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("MSAA scene material pipeline"),
        bind_group_layouts: &[
            Some(inputs.camera_layout),
            Some(inputs.shadow_layout),
            Some(inputs.material_layout),
            Some(inputs.skin_layout),
        ],
        immediate_size: 0,
    });
    let simple_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("MSAA editor grid pipeline"),
        bind_group_layouts: &[Some(inputs.camera_layout)],
        immediate_size: 0,
    });
    let sprite_layouts = sprites_gpu::Layouts {
        camera: inputs.camera_layout,
        texture: inputs.texture_layout,
        material: inputs.material_layout,
        soft: inputs.soft_layout,
        cache,
    };
    let trail_layouts = trails_gpu::Layouts {
        camera: inputs.camera_layout,
        texture: inputs.texture_layout,
        material: inputs.material_layout,
        soft: inputs.soft_layout,
        cache,
    };
    let particles = sprites_gpu::pipeline_samples_cached(
        device,
        shader_cache,
        sprites_gpu::Layouts {
            camera: sprite_layouts.camera,
            texture: sprite_layouts.texture,
            material: sprite_layouts.material,
            soft: sprite_layouts.soft,
            cache,
        },
        sprites_gpu::Configuration {
            oit: None,
            depth_test: true,
            additive: false,
            format,
            program: &default_program,
        },
        sample_count,
    );
    let additive_particles = sprites_gpu::pipeline_samples_cached(
        device,
        shader_cache,
        sprites_gpu::Layouts {
            camera: sprite_layouts.camera,
            texture: sprite_layouts.texture,
            material: sprite_layouts.material,
            soft: sprite_layouts.soft,
            cache,
        },
        sprites_gpu::Configuration {
            oit: None,
            depth_test: true,
            additive: true,
            format,
            program: &default_program,
        },
        sample_count,
    );
    let sprites = sprites_gpu::pipeline_samples_cached(
        device,
        shader_cache,
        sprites_gpu::Layouts {
            camera: sprite_layouts.camera,
            texture: sprite_layouts.texture,
            material: sprite_layouts.material,
            soft: sprite_layouts.soft,
            cache,
        },
        sprites_gpu::Configuration {
            oit: None,
            depth_test: false,
            additive: false,
            format,
            program: &default_program,
        },
        sample_count,
    );
    let additive_sprites = sprites_gpu::pipeline_samples_cached(
        device,
        shader_cache,
        sprites_gpu::Layouts {
            camera: sprite_layouts.camera,
            texture: sprite_layouts.texture,
            material: sprite_layouts.material,
            soft: sprite_layouts.soft,
            cache,
        },
        sprites_gpu::Configuration {
            oit: None,
            depth_test: false,
            additive: true,
            format,
            program: &default_program,
        },
        sample_count,
    );
    let sprites_cutout = sprites_gpu::cutout_pipeline_samples_cached(
        device,
        shader_cache,
        sprite_layouts,
        sprites_gpu::Cutout::Color,
        format,
        &default_program,
        sample_count,
    );
    let mut make_trails = |depth_test, additive| {
        trails_gpu::pipeline_samples_cached(
            device,
            shader_cache,
            trails_gpu::Layouts {
                camera: trail_layouts.camera,
                texture: trail_layouts.texture,
                material: trail_layouts.material,
                soft: trail_layouts.soft,
                cache,
            },
            trails_gpu::Configuration {
                oit: None,
                depth_test,
                additive,
                format,
                program: &default_program,
            },
            sample_count,
        )
    };
    MsaaScenePipelines {
        opaque: geometry_pipeline_mode_samples(
            device,
            &shader,
            &material_pipeline_layout,
            format,
            GeometryPass::Opaque,
            sample_count,
            cache,
        ),
        opaque_culled: geometry_pipeline_mode_samples(
            device,
            &shader,
            &material_pipeline_layout,
            format,
            GeometryPass::OpaqueCulled,
            sample_count,
            cache,
        ),
        blend: geometry_pipeline_mode_samples(
            device,
            &shader,
            &material_pipeline_layout,
            format,
            GeometryPass::Blend,
            sample_count,
            cache,
        ),
        grid: line_pipeline_samples(
            device,
            &shader,
            &simple_layout,
            format,
            false,
            sample_count,
            cache,
        ),
        particles,
        additive_particles,
        sprites,
        additive_sprites,
        sprites_cutout,
        trails: make_trails(true, false),
        additive_trails: make_trails(true, true),
        trails_xy: make_trails(false, false),
        additive_trails_xy: make_trails(false, true),
    }
}
/// currently scissored shadow cascade or local shadow-atlas tile, allowing
/// `LoadOp::Load` passes to clear only dirty tiles while preserving clean ones
/// across Metal, Vulkan, DX12, WebGPU, and WebGL2.
pub(super) const SHADOW_CLEAR_SHADER: &str = r#"
@vertex fn vs_shadow_clear(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let points = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4<f32>(points[index], 1.0, 1.0);
}
@fragment fn fs_shadow_clear() {}
"#;

pub(super) fn shadow_clear_pipeline(
    device: &wgpu::Device,
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Shadow tile depth clear shader"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_CLEAR_SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Shadow tile depth clear layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Shadow tile depth clear pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_shadow_clear"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_shadow_clear"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache,
    })
}

pub(super) struct SpecializedMeshPipelineVariant {
    pub(super) format: wgpu::TextureFormat,
    pub(super) sample_count: u32,
    pub(super) permutation: program_shader::ShaderPermutation,
    pub(super) tiled: bool,
    pub(super) opaque: VertexPipelinePair,
    pub(super) opaque_culled: VertexPipelinePair,
    pub(super) opaque_equal: Option<VertexPipelinePair>,
}

/// Lazily compiled specialized native/WebGPU mesh pipelines composed from the single shared
/// `arena.wgsl` source (`PbrBasic`, `PbrAdvanced`, `SplatmapTerrain`, `Toon`, `Unlit`),
/// eliminating Voronoi/FBM3 splatmap, clearcoat/sheen/transmission, and toon VGPR pressure
/// from basic opaque PBR draws. WebGL2 (`backend == Gl`) keeps the monolithic pipeline.
#[derive(Default)]
pub(super) struct SpecializedMeshPipelines {
    shaders: Vec<(
        (program_shader::ShaderPermutation, bool),
        std::sync::Arc<wgpu::ShaderModule>,
    )>,
    standard_layout: Option<wgpu::PipelineLayout>,
    tiled_layout: Option<wgpu::PipelineLayout>,
    variants: Vec<SpecializedMeshPipelineVariant>,
}

pub(super) struct SpecializedMeshPipelineInputs<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) shader_cache: &'a mut crate::shader_cache::ShaderModuleCache,
    pub(super) camera_layout: &'a wgpu::BindGroupLayout,
    pub(super) shadow_layout: &'a wgpu::BindGroupLayout,
    pub(super) tiled_shadow_layout: Option<&'a wgpu::BindGroupLayout>,
    pub(super) material_layout: &'a wgpu::BindGroupLayout,
    pub(super) skin_layout: &'a wgpu::BindGroupLayout,
    pub(super) pipeline_cache: Option<&'a wgpu::PipelineCache>,
}

impl SpecializedMeshPipelines {
    #[allow(clippy::too_many_arguments)]
    fn build_pipeline(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        format: wgpu::TextureFormat,
        sample_count: u32,
        cull_back: bool,
        depth_equal: bool,
        cache: Option<&wgpu::PipelineCache>,
    ) -> VertexPipelinePair {
        let mode = if depth_equal && cull_back {
            GeometryPass::OpaqueEqual
        } else if cull_back {
            GeometryPass::OpaqueCulled
        } else {
            GeometryPass::Opaque
        };
        geometry_pipeline_mode_samples(device, shader, layout, format, mode, sample_count, cache)
    }

    fn shader_for(
        &mut self,
        device: &wgpu::Device,
        shader_cache: &mut crate::shader_cache::ShaderModuleCache,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
    ) -> std::sync::Arc<wgpu::ShaderModule> {
        if let Some((_, module)) = self
            .shaders
            .iter()
            .find(|((p, t), _)| *p == permutation && *t == tiled)
        {
            return std::sync::Arc::clone(module);
        }
        let default_program = program_shader::default_program();
        let source = program_shader::compose_mesh(
            &default_program,
            program_shader::MeshShaderOptions {
                permutation,
                tiled,
                bindless_capacity: None,
            },
        );
        let label = match (permutation, tiled) {
            (program_shader::ShaderPermutation::PbrBasic, false) => "Specialized PBR basic mesh",
            (program_shader::ShaderPermutation::PbrBasic, true) => {
                "Specialized PBR basic tiled mesh"
            }
            (program_shader::ShaderPermutation::PbrAdvanced, false) => {
                "Specialized PBR advanced mesh"
            }
            (program_shader::ShaderPermutation::PbrAdvanced, true) => {
                "Specialized PBR advanced tiled mesh"
            }
            (program_shader::ShaderPermutation::SplatmapTerrain, false) => {
                "Specialized splatmap/terrain mesh"
            }
            (program_shader::ShaderPermutation::SplatmapTerrain, true) => {
                "Specialized splatmap/terrain tiled mesh"
            }
            (program_shader::ShaderPermutation::Toon, false) => "Specialized toon mesh",
            (program_shader::ShaderPermutation::Toon, true) => "Specialized toon tiled mesh",
            (program_shader::ShaderPermutation::Unlit, false) => "Specialized unlit mesh",
            (program_shader::ShaderPermutation::Unlit, true) => "Specialized unlit tiled mesh",
            (program_shader::ShaderPermutation::Monolithic, false) => "Monolithic mesh",
            (program_shader::ShaderPermutation::Monolithic, true) => "Monolithic tiled mesh",
        };
        let module = shader_cache.get_or_compile(device, Some(label), &source);
        self.shaders
            .push(((permutation, tiled), std::sync::Arc::clone(&module)));
        module
    }

    pub(super) fn ensure(
        &mut self,
        inputs: SpecializedMeshPipelineInputs<'_>,
        format: wgpu::TextureFormat,
        sample_count: u32,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
        need_equal: bool,
    ) {
        let shadow_layout = if tiled {
            let Some(tiled_layout) = inputs.tiled_shadow_layout else {
                return;
            };
            tiled_layout
        } else {
            inputs.shadow_layout
        };
        if let Some(idx) = self.variants.iter().position(|v| {
            v.format == format
                && v.sample_count == sample_count
                && v.permutation == permutation
                && v.tiled == tiled
        }) {
            if need_equal && self.variants[idx].opaque_equal.is_none() {
                let shader =
                    self.shader_for(inputs.device, inputs.shader_cache, permutation, tiled);
                let layout = if tiled {
                    self.tiled_layout
                        .as_ref()
                        .expect("specialized tiled layout")
                } else {
                    self.standard_layout
                        .as_ref()
                        .expect("specialized standard layout")
                };
                self.variants[idx].opaque_equal = Some(Self::build_pipeline(
                    inputs.device,
                    &shader,
                    layout,
                    format,
                    sample_count,
                    true,
                    true,
                    inputs.pipeline_cache,
                ));
            }
            return;
        }
        let shader = self.shader_for(inputs.device, inputs.shader_cache, permutation, tiled);
        let layout = if tiled {
            self.tiled_layout.get_or_insert_with(|| {
                inputs
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Specialized tiled mesh pipeline layout"),
                        bind_group_layouts: &[
                            Some(inputs.camera_layout),
                            Some(shadow_layout),
                            Some(inputs.material_layout),
                            Some(inputs.skin_layout),
                        ],
                        immediate_size: 0,
                    })
            })
        } else {
            self.standard_layout.get_or_insert_with(|| {
                inputs
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Specialized mesh pipeline layout"),
                        bind_group_layouts: &[
                            Some(inputs.camera_layout),
                            Some(shadow_layout),
                            Some(inputs.material_layout),
                            Some(inputs.skin_layout),
                        ],
                        immediate_size: 0,
                    })
            })
        };
        let opaque = Self::build_pipeline(
            inputs.device,
            &shader,
            layout,
            format,
            sample_count,
            false,
            false,
            inputs.pipeline_cache,
        );
        let opaque_culled = Self::build_pipeline(
            inputs.device,
            &shader,
            layout,
            format,
            sample_count,
            true,
            false,
            inputs.pipeline_cache,
        );
        let opaque_equal = need_equal.then(|| {
            Self::build_pipeline(
                inputs.device,
                &shader,
                layout,
                format,
                sample_count,
                true,
                true,
                inputs.pipeline_cache,
            )
        });
        self.variants.push(SpecializedMeshPipelineVariant {
            format,
            sample_count,
            permutation,
            tiled,
            opaque,
            opaque_culled,
            opaque_equal,
        });
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn get(
        &self,
        format: wgpu::TextureFormat,
        sample_count: u32,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
        cull_back: bool,
        depth_equal: bool,
        compact_vertex: bool,
    ) -> Option<&wgpu::RenderPipeline> {
        let variant = self.variants.iter().find(|v| {
            v.format == format
                && v.sample_count == sample_count
                && v.permutation == permutation
                && v.tiled == tiled
        })?;
        if depth_equal && cull_back {
            variant.opaque_equal.as_ref().map(|p| p.get(compact_vertex))
        } else if cull_back {
            Some(variant.opaque_culled.get(compact_vertex))
        } else {
            Some(variant.opaque.get(compact_vertex))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) struct BindlessMaterialPipelineVariant {
    pub(super) format: wgpu::TextureFormat,
    pub(super) sample_count: u32,
    pub(super) permutation: program_shader::ShaderPermutation,
    pub(super) tiled: bool,
    pub(super) opaque: VertexPipelinePair,
    pub(super) opaque_culled: VertexPipelinePair,
    pub(super) opaque_equal: Option<VertexPipelinePair>,
}

/// Lazily compiled native-only bindless PBR pipelines composed from the single shared
/// `arena.wgsl` lighting/material source (`PbrBasic` / `PbrAdvanced` × standard / Tiled Forward+).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(super) struct BindlessMaterialPipelines {
    shaders: Vec<(
        (program_shader::ShaderPermutation, bool),
        std::sync::Arc<wgpu::ShaderModule>,
    )>,
    standard_layout: Option<wgpu::PipelineLayout>,
    tiled_layout: Option<wgpu::PipelineLayout>,
    variants: Vec<BindlessMaterialPipelineVariant>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) struct BindlessMaterialPipelineInputs<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) shader_cache: &'a mut crate::shader_cache::ShaderModuleCache,
    pub(super) camera_layout: &'a wgpu::BindGroupLayout,
    pub(super) shadow_layout: &'a wgpu::BindGroupLayout,
    pub(super) tiled_shadow_layout: Option<&'a wgpu::BindGroupLayout>,
    pub(super) bindless_material_layout: &'a wgpu::BindGroupLayout,
    pub(super) skin_layout: &'a wgpu::BindGroupLayout,
    pub(super) pipeline_cache: Option<&'a wgpu::PipelineCache>,
    pub(super) capacity: u32,
}

#[cfg(not(target_arch = "wasm32"))]
impl BindlessMaterialPipelines {
    #[allow(clippy::too_many_arguments)]
    fn build_pipeline(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        format: wgpu::TextureFormat,
        sample_count: u32,
        cull_back: bool,
        depth_equal: bool,
        cache: Option<&wgpu::PipelineCache>,
    ) -> VertexPipelinePair {
        let build = |compact_vertex: bool| {
            let (vertex_stride, vertex_attributes, entry_point) = if compact_vertex {
                (
                    std::mem::size_of::<StaticVertex>() as u64,
                    &COMPACT_VERTEX_ATTRIBUTES,
                    "_engine_vertex_main_static",
                )
            } else {
                (
                    std::mem::size_of::<Vertex>() as u64,
                    &FULL_VERTEX_ATTRIBUTES,
                    "_engine_vertex_main",
                )
            };
            let instance_attributes = INSTANCE_ATTRIBUTES;
            let label = match (cull_back, depth_equal) {
                (true, true) => "Bindless PBR opaque equal-depth pipeline",
                (true, false) => "Bindless PBR opaque backface-culled pipeline",
                (false, _) => "Bindless PBR opaque pipeline",
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    buffers: &[
                        Some(wgpu::VertexBufferLayout {
                            array_stride: vertex_stride,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: vertex_attributes,
                        }),
                        Some(wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<Instance>() as u64,
                            step_mode: wgpu::VertexStepMode::Instance,
                            attributes: &instance_attributes,
                        }),
                    ],
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(if cull_back {
                        "_engine_fragment_opaque"
                    } else {
                        "_engine_fragment_main"
                    }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    cull_mode: cull_back.then_some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth24Plus,
                    depth_write_enabled: Some(!depth_equal),
                    depth_compare: Some(if depth_equal {
                        wgpu::CompareFunction::Equal
                    } else {
                        wgpu::CompareFunction::LessEqual
                    }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: sample_count,
                    ..Default::default()
                },
                multiview_mask: None,
                cache,
            })
        };
        VertexPipelinePair {
            full: build(false),
            compact: build(true),
        }
    }

    fn shader_for(
        &mut self,
        device: &wgpu::Device,
        shader_cache: &mut crate::shader_cache::ShaderModuleCache,
        capacity: u32,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
    ) -> std::sync::Arc<wgpu::ShaderModule> {
        if let Some((_, module)) = self
            .shaders
            .iter()
            .find(|((p, t), _)| *p == permutation && *t == tiled)
        {
            return std::sync::Arc::clone(module);
        }
        let source = program_shader::mesh_bindless(capacity, permutation, tiled);
        let label = match (permutation, tiled) {
            (program_shader::ShaderPermutation::PbrAdvanced, true) => {
                "Native bindless PBR advanced tiled"
            }
            (program_shader::ShaderPermutation::PbrAdvanced, false) => {
                "Native bindless PBR advanced"
            }
            (_, true) => "Native bindless PBR basic tiled",
            (_, false) => "Native bindless PBR basic",
        };
        let module = shader_cache.get_or_compile(device, Some(label), &source);
        self.shaders
            .push(((permutation, tiled), std::sync::Arc::clone(&module)));
        module
    }

    pub(super) fn ensure(
        &mut self,
        inputs: BindlessMaterialPipelineInputs<'_>,
        format: wgpu::TextureFormat,
        sample_count: u32,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
        need_equal: bool,
    ) -> bool {
        let shadow_layout = if tiled {
            let Some(tiled_layout) = inputs.tiled_shadow_layout else {
                return false;
            };
            tiled_layout
        } else {
            inputs.shadow_layout
        };
        if let Some(idx) = self.variants.iter().position(|v| {
            v.format == format
                && v.sample_count == sample_count
                && v.permutation == permutation
                && v.tiled == tiled
        }) {
            if need_equal && self.variants[idx].opaque_equal.is_none() {
                let shader = self.shader_for(
                    inputs.device,
                    inputs.shader_cache,
                    inputs.capacity,
                    permutation,
                    tiled,
                );
                let layout = if tiled {
                    self.tiled_layout.as_ref().expect("bindless tiled layout")
                } else {
                    self.standard_layout
                        .as_ref()
                        .expect("bindless standard layout")
                };
                self.variants[idx].opaque_equal = Some(Self::build_pipeline(
                    inputs.device,
                    &shader,
                    layout,
                    format,
                    sample_count,
                    true,
                    true,
                    inputs.pipeline_cache,
                ));
            }
            return true;
        }
        let shader = self.shader_for(
            inputs.device,
            inputs.shader_cache,
            inputs.capacity,
            permutation,
            tiled,
        );
        let layout = if tiled {
            self.tiled_layout.get_or_insert_with(|| {
                inputs
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Native bindless PBR tiled pipeline layout"),
                        bind_group_layouts: &[
                            Some(inputs.camera_layout),
                            Some(shadow_layout),
                            Some(inputs.bindless_material_layout),
                            Some(inputs.skin_layout),
                        ],
                        immediate_size: 0,
                    })
            })
        } else {
            self.standard_layout.get_or_insert_with(|| {
                inputs
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Native bindless PBR pipeline layout"),
                        bind_group_layouts: &[
                            Some(inputs.camera_layout),
                            Some(shadow_layout),
                            Some(inputs.bindless_material_layout),
                            Some(inputs.skin_layout),
                        ],
                        immediate_size: 0,
                    })
            })
        };
        let opaque = Self::build_pipeline(
            inputs.device,
            &shader,
            layout,
            format,
            sample_count,
            false,
            false,
            inputs.pipeline_cache,
        );
        let opaque_culled = Self::build_pipeline(
            inputs.device,
            &shader,
            layout,
            format,
            sample_count,
            true,
            false,
            inputs.pipeline_cache,
        );
        let opaque_equal = need_equal.then(|| {
            Self::build_pipeline(
                inputs.device,
                &shader,
                layout,
                format,
                sample_count,
                true,
                true,
                inputs.pipeline_cache,
            )
        });
        self.variants.push(BindlessMaterialPipelineVariant {
            format,
            sample_count,
            permutation,
            tiled,
            opaque,
            opaque_culled,
            opaque_equal,
        });
        true
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn get(
        &self,
        format: wgpu::TextureFormat,
        sample_count: u32,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
        cull_back: bool,
        depth_equal: bool,
        compact_vertex: bool,
    ) -> &wgpu::RenderPipeline {
        let variant = self
            .variants
            .iter()
            .find(|v| {
                v.format == format
                    && v.sample_count == sample_count
                    && v.permutation == permutation
                    && v.tiled == tiled
            })
            .expect("bindless material pipeline variant initialized before drawing");
        if depth_equal && cull_back {
            variant
                .opaque_equal
                .as_ref()
                .expect("bindless equal-depth pipeline initialized before drawing")
                .get(compact_vertex)
        } else if cull_back {
            variant.opaque_culled.get(compact_vertex)
        } else {
            variant.opaque.get(compact_vertex)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn overlay_signature(width: u32, height: u32, rgba: &[u8]) -> (u32, u32, u64, u64) {
    // Two independent 64-bit mixing lanes over 8-byte chunks: fast single-pass
    // change detection for skipping redundant full-frame UI texture uploads.
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(width) ^ (u64::from(height) << 32);
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4 ^ (rgba.len() as u64);
    let (chunks, remainder) = rgba.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        h1 = (h1 ^ word).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2.rotate_left(13) ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    for &byte in remainder {
        h1 = (h1 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2.rotate_left(7) ^ u64::from(byte)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    (width, height, h1, h2)
}
