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
pub(super) fn texture_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    sampled: bool,
    label: &str,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if sampled {
                    wgpu::TextureUsages::TEXTURE_BINDING
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
        })
        .create_view(&Default::default())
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
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mesh vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mesh indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        }),
        count: indices.len() as u32,
        local_bounds: skin::bounds(vertices.iter().map(|v| Vec3::from_array(v.position))).unwrap(),
        cpu_vertices: vertices,
        morph_targets: Vec::new(),
        morph_weights: Vec::new(),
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
pub(super) fn geometry_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
    blended: bool,
) -> wgpu::RenderPipeline {
    geometry_pipeline_kind(device, shader, layout, format, shadow, blended, false)
}
pub(super) fn geometry_pipeline_kind(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
    blended: bool,
    soft: bool,
) -> wgpu::RenderPipeline {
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
    )
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum GeometryPass {
    Opaque,
    OpaqueCulled,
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
    // Pack uv+uv1 into Float32x4 and joints+color (Unorm16x4) into Uint32x4 so total
    // attributes stay at 15 (locations 0..=14), leaving a slot for ANGLE's gl_InstanceID
    // within WebGL2's 16-attribute limit.
    let vertex_attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,11=>Float32x4,12=>Uint32x4,13=>Float32x4,14=>Float32x4];
    let instance_attributes = wgpu::vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4,5=>Float32x4,6=>Float32x4,7=>Float32x4,8=>Float32x4,9=>Float32x4,10=>Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow {
            "Shadow caster pipeline"
        } else {
            "GGX scene pipeline"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(if shadow {
                "_engine_vertex_shadow"
            } else {
                "_engine_vertex_main"
            }),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attributes,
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
            } else if mode == GeometryPass::OpaqueCulled {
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
            cull_mode: (mode == GeometryPass::OpaqueCulled).then_some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: if shadow {
                wgpu::TextureFormat::Depth32Float
            } else {
                wgpu::TextureFormat::Depth24Plus
            },
            depth_write_enabled: Some(!blended),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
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
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
pub(super) fn line_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
) -> wgpu::RenderPipeline {
    line_pipeline_fn(device, shader, layout, format, overlay)
}
pub(super) fn line_pipeline_fn(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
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
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Minimal fullscreen-triangle shader that writes exact `1.0` depth into the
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

pub(super) fn shadow_clear_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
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
        cache: None,
    })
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
