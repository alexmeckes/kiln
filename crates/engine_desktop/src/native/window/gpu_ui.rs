//! GPU-native instanced quad + cached `R8Unorm` glyph atlas UI renderer for `engine_desktop`.
//!
//! Uses `wgpu` directly with `#![forbid(unsafe_code)]`, uploading only compact 96-byte
//! [`GpuUiQuad`] instance buffers and incremental dirty glyph atlas sub-rects — zero full-frame
//! RGBA8 texture uploads on standard HUD/panel/box/text/border/scroll UIs.
#![forbid(unsafe_code)]

use crate::Result;
use engine_desktop_ui::{
    GPU_UI_ATLAS_DEFAULT_SIZE, GPU_UI_ATLAS_MAX_SIZE, GPU_UI_FLAG_LINEAR_FILTER, GPU_UI_MAX_QUADS,
    GPU_UI_QUAD_BYTES, GpuAtlasUpload, GpuUiDrawListView, GpuUiQuad, GpuUiTextureEntry,
    pack_gpu_ui_quads_le,
};
use engine_render::SceneRenderer;
use std::collections::BTreeMap;
use std::sync::Arc;

const INITIAL_INSTANCE_CAPACITY: usize = 256;

/// WGSL shader source for the GPU-native instanced UI quad + glyph atlas pass.
pub const GPU_UI_WGSL: &str = include_str!("gpu_ui.wgsl");

/// Per-frame GPU upload statistics returned by [`GpuUiRenderer::upload_frame`] and
/// [`GpuUiRenderer::render_offscreen`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GpuUiUploadStats {
    pub quads: u64,
    pub atlas_uploads: u64,
    pub bytes_uploaded: u64,
}

struct OffscreenTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: [u32; 2],
}

struct CachedExternalTexture {
    ptr_key: usize,
    size: [u32; 2],
    _texture: wgpu::Texture,
    bind_group_nearest: wgpu::BindGroup,
    bind_group_linear: wgpu::BindGroup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuadDrawBatch {
    start: u32,
    end: u32,
    atlas_page: u32,
    linear: bool,
}

/// Instanced `wgpu` UI renderer backed by a cached `R8Unorm` glyph coverage atlas,
/// cached external RGBA8 UI textures (icons, portraits, nine-slice frames, bitmap font atlases),
/// and a dynamically grown vertex-instance buffer.
pub struct GpuUiRenderer {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    target_format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    atlas_texture: wgpu::Texture,
    atlas_size: [u32; 2],
    atlas_sampler: wgpu::Sampler,
    linear_sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    external_textures: BTreeMap<String, CachedExternalTexture>,
    active_texture_ids: Vec<String>,
    draw_batches: Vec<QuadDrawBatch>,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    quad_count: u32,
    last_viewport: [u32; 2],
    last_paint_key: Option<[u8; 32]>,
    quad_staging: Vec<u8>,
    atlas_staging: Vec<u8>,
    combined_quads: Vec<GpuUiQuad>,
    combined_textures: Vec<GpuUiTextureEntry>,
    offscreen: Option<OffscreenTarget>,
    /// The paint resident in the scene renderer's overlay canvas.
    presented: Option<([u8; 32], [u32; 2])>,
}

impl GpuUiRenderer {
    /// Construct a GPU UI renderer on an existing `wgpu::Device` + `wgpu::Queue`.
    pub fn new(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        target_format: wgpu::TextureFormat,
        atlas_size: [u32; 2],
    ) -> Self {
        Self::new_with_cache(device, queue, target_format, atlas_size, None)
    }

    pub fn new_with_cache(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        target_format: wgpu::TextureFormat,
        atlas_size: [u32; 2],
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let atlas_size = [
            atlas_size[0].clamp(64, GPU_UI_ATLAS_MAX_SIZE),
            atlas_size[1].clamp(64, GPU_UI_ATLAS_MAX_SIZE),
        ];

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Desktop GPU UI Instanced Shader"),
            source: wgpu::ShaderSource::Wgsl(GPU_UI_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Desktop GPU UI Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Desktop GPU UI Pipeline Layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let instance_attributes: [wgpu::VertexAttribute; 7] = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 16,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 32,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 48,
                shader_location: 3,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 64,
                shader_location: 4,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 80,
                shader_location: 5,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32x2,
                offset: 88,
                shader_location: 6,
            },
        ];

        let fragment_entry = if target_format.is_srgb() {
            "fs_srgb"
        } else {
            "fs_encoded"
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Desktop GPU UI Instanced Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: GPU_UI_QUAD_BYTES as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fragment_entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: pipeline_cache,
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Desktop GPU UI Viewport Uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Desktop GPU UI Glyph Atlas Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Desktop GPU UI Linear Texture Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let (atlas_texture, bind_group) = Self::create_atlas_resources(
            &device,
            &bind_group_layout,
            &uniform_buffer,
            &atlas_sampler,
            atlas_size,
        );

        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Desktop GPU UI Quad Instances"),
            size: (INITIAL_INSTANCE_CAPACITY * GPU_UI_QUAD_BYTES) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            device,
            queue,
            target_format,
            pipeline,
            bind_group_layout,
            uniform_buffer,
            atlas_texture,
            atlas_size,
            atlas_sampler,
            linear_sampler,
            bind_group,
            external_textures: BTreeMap::new(),
            active_texture_ids: Vec::new(),
            draw_batches: Vec::new(),
            instance_buffer,
            instance_capacity: INITIAL_INSTANCE_CAPACITY,
            quad_count: 0,
            last_viewport: [0, 0],
            last_paint_key: None,
            quad_staging: Vec::with_capacity(INITIAL_INSTANCE_CAPACITY * GPU_UI_QUAD_BYTES),
            atlas_staging: Vec::new(),
            combined_quads: Vec::new(),
            combined_textures: Vec::new(),
            offscreen: None,
            presented: None,
        }
    }

    /// A UI renderer on `renderer`'s own device, so its pixels can reach that renderer's surface.
    pub fn for_renderer(renderer: &SceneRenderer) -> Self {
        let (device, queue) = renderer.gpu_handles();
        Self::new_with_cache(
            Arc::new(device),
            Arc::new(queue),
            wgpu::TextureFormat::Rgba8Unorm,
            [GPU_UI_ATLAS_DEFAULT_SIZE, GPU_UI_ATLAS_DEFAULT_SIZE],
            renderer.pipeline_cache(),
        )
    }

    /// Paint `draw_list` into `renderer`'s overlay, which its next frame composites over the
    /// scene. An unchanged list reuses the resident pixels. Requires [`Self::for_renderer`].
    pub fn present(
        &mut self,
        renderer: &mut SceneRenderer,
        draw_list: &GpuUiDrawListView<'_>,
    ) -> Result<GpuUiUploadStats> {
        self.present_with_overlay(renderer, draw_list, &[], &[])
    }

    /// Paint `draw_list` plus optional host overlay quads/textures (such as the F3 performance
    /// HUD) into `renderer`'s overlay in a single GPU pass with zero CPU RGBA rasterization.
    pub fn present_with_overlay(
        &mut self,
        renderer: &mut SceneRenderer,
        draw_list: &GpuUiDrawListView<'_>,
        overlay_quads: &[GpuUiQuad],
        overlay_textures: &[GpuUiTextureEntry],
    ) -> Result<GpuUiUploadStats> {
        self.present_with_overlay_layers(renderer, draw_list, &[overlay_quads], overlay_textures)
    }

    /// Paint `draw_list` plus one or more host overlay quad layers (such as the F3 performance
    /// HUD and the F4 live entity inspector + 3-axis gizmo overlay) into `renderer`'s overlay
    /// in a single GPU pass with zero CPU RGBA rasterization.
    pub fn present_with_overlay_layers(
        &mut self,
        renderer: &mut SceneRenderer,
        draw_list: &GpuUiDrawListView<'_>,
        overlay_layers: &[&[GpuUiQuad]],
        overlay_textures: &[GpuUiTextureEntry],
    ) -> Result<GpuUiUploadStats> {
        let size = [draw_list.width, draw_list.height];
        let (canvas, fresh) = renderer.ui_overlay_canvas(size)?;
        renderer.set_ui_overlay_nearest(draw_list.bitmap_text);
        let overlay_quad_count: usize = overlay_layers.iter().map(|layer| layer.len()).sum();
        let stats = if overlay_quad_count == 0 {
            let stats = self.upload_frame_with_textures(
                size,
                draw_list.quads,
                draw_list.textures,
                draw_list.atlas_uploads,
                draw_list.atlas_reset,
                draw_list.atlas_size,
                Some(draw_list.paint_key),
            );
            let paint = Some((draw_list.paint_key, size));
            if fresh || self.presented != paint {
                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Desktop GPU UI Encoder"),
                        });
                self.encode_pass(&mut encoder, &canvas, Some(wgpu::Color::TRANSPARENT));
                self.queue.submit([encoder.finish()]);
                self.presented = paint;
            }
            stats
        } else {
            let base_tex_count = draw_list.textures.len() as u32;
            self.combined_textures.clear();
            self.combined_textures.extend_from_slice(draw_list.textures);
            self.combined_textures.extend_from_slice(overlay_textures);

            self.combined_quads.clear();
            self.combined_quads
                .reserve(draw_list.quads.len().saturating_add(overlay_quad_count));
            self.combined_quads.extend_from_slice(draw_list.quads);
            for layer in overlay_layers {
                for &quad in *layer {
                    let mut q = quad;
                    if q.atlas_page > 0 {
                        q.atlas_page = q.atlas_page.saturating_add(base_tex_count);
                    }
                    self.combined_quads.push(q);
                }
            }
            let quads = std::mem::take(&mut self.combined_quads);
            let textures = std::mem::take(&mut self.combined_textures);
            let stats = self.upload_frame_with_textures(
                size,
                &quads,
                &textures,
                draw_list.atlas_uploads,
                draw_list.atlas_reset,
                draw_list.atlas_size,
                None,
            );
            self.combined_quads = quads;
            self.combined_textures = textures;
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Desktop GPU UI Overlay Encoder"),
                });
            self.encode_pass(&mut encoder, &canvas, Some(wgpu::Color::TRANSPARENT));
            self.queue.submit([encoder.finish()]);
            // Mark presented as `None` so turning off the overlay cleanly repaints the base UI.
            self.presented = None;
            stats
        };
        renderer.record_ui_overlay_canvas(stats.bytes_uploaded as usize);
        Ok(stats)
    }

    /// Create a standalone headless `wgpu` instance/adapter/device for offscreen UI rendering,
    /// tests and benchmarks. Its pixels cannot reach a window: see [`Self::for_renderer`].
    pub fn create_headless(
        target_format: wgpu::TextureFormat,
        atlas_size: [u32; 2],
    ) -> Result<Self> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                ..Default::default()
            }))
        })
        .map_err(|err| format!("GPU UI adapter unavailable: {err}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Desktop GPU UI Device"),
            required_features: wgpu::Features::empty(),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|err| format!("GPU UI device creation failed: {err}"))?;
        Ok(Self::new(
            Arc::new(device),
            Arc::new(queue),
            target_format,
            atlas_size,
        ))
    }

    pub fn default_headless() -> Result<Self> {
        Self::create_headless(
            wgpu::TextureFormat::Rgba8UnormSrgb,
            [GPU_UI_ATLAS_DEFAULT_SIZE, GPU_UI_ATLAS_DEFAULT_SIZE],
        )
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

    pub fn atlas_size(&self) -> [u32; 2] {
        self.atlas_size
    }

    pub fn quad_count(&self) -> u32 {
        self.quad_count
    }

    pub fn invalidate(&mut self) {
        self.last_paint_key = None;
        self.last_viewport = [0, 0];
        self.quad_count = 0;
        self.draw_batches.clear();
        self.active_texture_ids.clear();
        self.presented = None;
    }

    fn sync_external_textures(&mut self, textures: &[GpuUiTextureEntry]) -> u64 {
        let mut uploaded = 0u64;
        self.active_texture_ids.clear();
        self.active_texture_ids.reserve(textures.len());
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        for entry in textures {
            self.active_texture_ids.push(entry.id.clone());
            let w = entry.image.width;
            let h = entry.image.height;
            let expected_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if w == 0 || h == 0 || entry.image.rgba.len() != expected_len {
                continue;
            }
            let ptr_key = Arc::as_ptr(&entry.image) as usize;
            let cache_hit = self
                .external_textures
                .get(&entry.id)
                .is_some_and(|cached| cached.ptr_key == ptr_key && cached.size == [w, h]);
            if cache_hit {
                continue;
            }
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Desktop GPU UI External RGBA8 Texture"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let unpadded_bpr = w * 4;
            let padded_bpr = unpadded_bpr.div_ceil(align) * align;
            if padded_bpr == unpadded_bpr {
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &entry.image.rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(unpadded_bpr),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            } else {
                let total = (padded_bpr as usize) * (h as usize);
                self.atlas_staging.clear();
                self.atlas_staging.resize(total, 0);
                let row_bytes = unpadded_bpr as usize;
                for row in 0..h as usize {
                    let src = row * row_bytes;
                    let dst = row * (padded_bpr as usize);
                    self.atlas_staging[dst..dst + row_bytes]
                        .copy_from_slice(&entry.image.rgba[src..src + row_bytes]);
                }
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &self.atlas_staging,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_bpr),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
            uploaded = uploaded.saturating_add(entry.image.rgba.len() as u64);
            let view = texture.create_view(&Default::default());
            let bind_group_nearest = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Desktop GPU UI External Texture Bind Group (Nearest)"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.atlas_sampler),
                    },
                ],
            });
            let bind_group_linear = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Desktop GPU UI External Texture Bind Group (Linear)"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                ],
            });
            self.external_textures.insert(
                entry.id.clone(),
                CachedExternalTexture {
                    ptr_key,
                    size: [w, h],
                    _texture: texture,
                    bind_group_nearest,
                    bind_group_linear,
                },
            );
        }
        if self.external_textures.len() > 256 {
            let active: std::collections::BTreeSet<&str> =
                self.active_texture_ids.iter().map(String::as_str).collect();
            self.external_textures
                .retain(|id, _| active.contains(id.as_str()));
        }
        uploaded
    }

    fn rebuild_draw_batches(&mut self, quads: &[GpuUiQuad]) {
        self.draw_batches.clear();
        let mut idx = 0usize;
        while idx < quads.len() {
            let page = quads[idx].atlas_page;
            let linear = page > 0 && (quads[idx].flags & GPU_UI_FLAG_LINEAR_FILTER) != 0;
            let start = idx as u32;
            idx += 1;
            while idx < quads.len() {
                let next_page = quads[idx].atlas_page;
                let next_linear =
                    next_page > 0 && (quads[idx].flags & GPU_UI_FLAG_LINEAR_FILTER) != 0;
                if next_page != page || next_linear != linear {
                    break;
                }
                idx += 1;
            }
            self.draw_batches.push(QuadDrawBatch {
                start,
                end: idx as u32,
                atlas_page: page,
                linear,
            });
        }
    }

    fn create_atlas_resources(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buffer: &wgpu::Buffer,
        sampler: &wgpu::Sampler,
        size: [u32; 2],
    ) -> (wgpu::Texture, wgpu::BindGroup) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Desktop GPU UI Glyph Atlas R8"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Desktop GPU UI Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        (texture, bind_group)
    }

    fn ensure_atlas(&mut self, requested_size: [u32; 2], atlas_reset: bool) {
        let size = [
            requested_size[0].clamp(64, GPU_UI_ATLAS_MAX_SIZE),
            requested_size[1].clamp(64, GPU_UI_ATLAS_MAX_SIZE),
        ];
        if atlas_reset || self.atlas_size != size {
            let (texture, bind_group) = Self::create_atlas_resources(
                &self.device,
                &self.bind_group_layout,
                &self.uniform_buffer,
                &self.atlas_sampler,
                size,
            );
            self.atlas_texture = texture;
            self.bind_group = bind_group;
            self.atlas_size = size;
        }
    }

    fn ensure_instance_capacity(&mut self, required: usize) {
        if required <= self.instance_capacity {
            return;
        }
        let next_cap = required
            .next_power_of_two()
            .clamp(INITIAL_INSTANCE_CAPACITY, GPU_UI_MAX_QUADS);
        self.instance_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Desktop GPU UI Quad Instances"),
            size: (next_cap * GPU_UI_QUAD_BYTES) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.instance_capacity = next_cap;
    }

    fn upload_atlas_subrect(&mut self, upload: &GpuAtlasUpload) -> u64 {
        if upload.width == 0
            || upload.height == 0
            || upload.x.saturating_add(upload.width) > self.atlas_size[0]
            || upload.y.saturating_add(upload.height) > self.atlas_size[1]
            || upload.alpha_bytes.len() != (upload.width as usize) * (upload.height as usize)
        {
            return 0;
        }
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = upload.width.div_ceil(align) * align;
        let total = (padded_bpr as usize) * (upload.height as usize);
        self.atlas_staging.clear();
        self.atlas_staging.resize(total, 0);
        let row_w = upload.width as usize;
        for row in 0..upload.height as usize {
            let src_start = row * row_w;
            let dst_start = row * (padded_bpr as usize);
            self.atlas_staging[dst_start..dst_start + row_w]
                .copy_from_slice(&upload.alpha_bytes[src_start..src_start + row_w]);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: upload.x,
                    y: upload.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &self.atlas_staging,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(upload.height),
            },
            wgpu::Extent3d {
                width: upload.width,
                height: upload.height,
                depth_or_array_layers: 1,
            },
        );
        upload.alpha_bytes.len() as u64
    }

    /// Upload incremental glyph atlas sub-rects and compact [`GpuUiQuad`] instance bytes.
    /// Skips redundant instance uploads when `paint_key`, `viewport`, and `atlas_uploads` match.
    pub fn upload_frame(
        &mut self,
        viewport: [u32; 2],
        quads: &[GpuUiQuad],
        atlas_uploads: &[GpuAtlasUpload],
        atlas_reset: bool,
        atlas_size: [u32; 2],
        paint_key: Option<[u8; 32]>,
    ) -> GpuUiUploadStats {
        self.upload_frame_with_textures(
            viewport,
            quads,
            &[],
            atlas_uploads,
            atlas_reset,
            atlas_size,
            paint_key,
        )
    }

    /// Upload incremental glyph atlas sub-rects, any newly referenced external RGBA8 UI textures,
    /// and compact [`GpuUiQuad`] instance bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_frame_with_textures(
        &mut self,
        viewport: [u32; 2],
        quads: &[GpuUiQuad],
        textures: &[GpuUiTextureEntry],
        atlas_uploads: &[GpuAtlasUpload],
        atlas_reset: bool,
        atlas_size: [u32; 2],
        paint_key: Option<[u8; 32]>,
    ) -> GpuUiUploadStats {
        let mut stats = GpuUiUploadStats::default();
        if viewport[0] == 0 || viewport[1] == 0 {
            self.quad_count = 0;
            self.draw_batches.clear();
            return stats;
        }
        self.ensure_atlas(atlas_size, atlas_reset);

        let tex_bytes = self.sync_external_textures(textures);
        if tex_bytes > 0 {
            stats.bytes_uploaded = stats.bytes_uploaded.saturating_add(tex_bytes);
        }

        for upload in atlas_uploads {
            let uploaded = self.upload_atlas_subrect(upload);
            if uploaded > 0 {
                stats.atlas_uploads = stats.atlas_uploads.saturating_add(1);
                stats.bytes_uploaded = stats.bytes_uploaded.saturating_add(uploaded);
            }
        }

        if self.last_viewport != viewport {
            let uniform_floats = [
                viewport[0] as f32,
                viewport[1] as f32,
                1.0 / viewport[0] as f32,
                1.0 / viewport[1] as f32,
            ];
            let mut uniform_bytes = [0u8; 16];
            for (i, v) in uniform_floats.into_iter().enumerate() {
                uniform_bytes[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
            }
            self.queue
                .write_buffer(&self.uniform_buffer, 0, &uniform_bytes);
            self.last_viewport = viewport;
            stats.bytes_uploaded = stats.bytes_uploaded.saturating_add(16);
        }

        let clamped_count = quads.len().min(GPU_UI_MAX_QUADS);
        let unchanged = paint_key.is_some()
            && self.last_paint_key == paint_key
            && !atlas_reset
            && atlas_uploads.is_empty()
            && tex_bytes == 0
            && self.quad_count == clamped_count as u32;
        if unchanged {
            stats.quads = clamped_count as u64;
            return stats;
        }

        self.quad_count = clamped_count as u32;
        stats.quads = clamped_count as u64;
        self.rebuild_draw_batches(&quads[..clamped_count]);
        if clamped_count > 0 {
            self.ensure_instance_capacity(clamped_count);
            pack_gpu_ui_quads_le(&quads[..clamped_count], &mut self.quad_staging);
            self.queue
                .write_buffer(&self.instance_buffer, 0, &self.quad_staging);
            stats.bytes_uploaded = stats
                .bytes_uploaded
                .saturating_add(self.quad_staging.len() as u64);
        }
        self.last_paint_key = paint_key;
        stats
    }

    /// Encode the instanced GPU UI render pass into `target_view`, batching contiguous quads
    /// by texture binding while preserving exact Z-order.
    pub fn encode_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear: Option<wgpu::Color>,
    ) {
        if self.quad_count == 0 && clear.is_none() {
            return;
        }
        let load = match clear {
            Some(color) => wgpu::LoadOp::Clear(color),
            None => wgpu::LoadOp::Load,
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Desktop GPU UI Instanced Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        if self.quad_count > 0 {
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
            if self.draw_batches.is_empty() {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.draw(0..6, 0..self.quad_count);
            } else {
                for batch in &self.draw_batches {
                    let bind_group = if batch.atlas_page == 0 {
                        &self.bind_group
                    } else if let Some(tex_id) =
                        self.active_texture_ids.get((batch.atlas_page - 1) as usize)
                        && let Some(cached) = self.external_textures.get(tex_id)
                    {
                        if batch.linear {
                            &cached.bind_group_linear
                        } else {
                            &cached.bind_group_nearest
                        }
                    } else {
                        &self.bind_group
                    };
                    pass.set_bind_group(0, bind_group, &[]);
                    pass.draw(0..6, batch.start..batch.end);
                }
            }
        }
    }

    fn ensure_offscreen_target(&mut self, size: [u32; 2]) -> Result<()> {
        if size[0] == 0 || size[1] == 0 {
            return Err("GPU UI offscreen target requires non-zero dimensions".into());
        }
        if self.offscreen.as_ref().is_some_and(|t| t.size == size) {
            return Ok(());
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Desktop GPU UI Offscreen Target"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        self.offscreen = Some(OffscreenTarget {
            texture,
            view,
            size,
        });
        Ok(())
    }

    /// Upload and execute the instanced UI pass into the managed offscreen render target.
    pub fn render_offscreen(
        &mut self,
        viewport: [u32; 2],
        quads: &[GpuUiQuad],
        atlas_uploads: &[GpuAtlasUpload],
        atlas_reset: bool,
        atlas_size: [u32; 2],
        paint_key: Option<[u8; 32]>,
    ) -> Result<GpuUiUploadStats> {
        self.ensure_offscreen_target(viewport)?;
        let stats = self.upload_frame(
            viewport,
            quads,
            atlas_uploads,
            atlas_reset,
            atlas_size,
            paint_key,
        );
        let target = self.offscreen.as_ref().expect("offscreen target");
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Desktop GPU UI Encoder"),
            });
        self.encode_pass(&mut encoder, &target.view, Some(wgpu::Color::TRANSPARENT));
        self.queue.submit([encoder.finish()]);
        Ok(stats)
    }

    /// Render the GPU UI draw list into the offscreen target and read back RGBA8 pixels for
    /// headless GPU verification tests.
    pub fn render_offscreen_and_readback_rgba(
        &mut self,
        viewport: [u32; 2],
        quads: &[GpuUiQuad],
        atlas_uploads: &[GpuAtlasUpload],
        atlas_reset: bool,
        atlas_size: [u32; 2],
        paint_key: Option<[u8; 32]>,
    ) -> Result<(Vec<u8>, GpuUiUploadStats)> {
        self.render_offscreen_with_textures_and_readback_rgba(
            viewport,
            quads,
            &[],
            atlas_uploads,
            atlas_reset,
            atlas_size,
            paint_key,
        )
    }

    /// Render the GPU UI draw list (including external RGBA8 UI textures / bitmap font atlases)
    /// into the offscreen target and read back RGBA8 pixels for headless GPU verification tests.
    #[allow(clippy::too_many_arguments)]
    pub fn render_offscreen_with_textures_and_readback_rgba(
        &mut self,
        viewport: [u32; 2],
        quads: &[GpuUiQuad],
        textures: &[GpuUiTextureEntry],
        atlas_uploads: &[GpuAtlasUpload],
        atlas_reset: bool,
        atlas_size: [u32; 2],
        paint_key: Option<[u8; 32]>,
    ) -> Result<(Vec<u8>, GpuUiUploadStats)> {
        self.ensure_offscreen_target(viewport)?;
        let stats = self.upload_frame_with_textures(
            viewport,
            quads,
            textures,
            atlas_uploads,
            atlas_reset,
            atlas_size,
            paint_key,
        );
        let [w, h] = viewport;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded_bpr = w * 4;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let readback_size = u64::from(padded_bpr) * u64::from(h);
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Desktop GPU UI Readback Buffer"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let target = self.offscreen.as_ref().expect("offscreen target");
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Desktop GPU UI Readback Encoder"),
            });
        self.encode_pass(&mut encoder, &target.view, Some(wgpu::Color::TRANSPARENT));
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| "GPU UI readback channel closed".to_owned())?
            .map_err(|err| format!("GPU UI readback map failed: {err}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|err| format!("GPU UI readback range failed: {err}"))?;
        let mut rgba = Vec::with_capacity((unpadded_bpr as usize) * (h as usize));
        for row in 0..h as usize {
            let start = row * (padded_bpr as usize);
            rgba.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
        }
        drop(mapped);
        readback.unmap();
        Ok((rgba, stats))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::ui_upload::DesktopUiUpload;
    use engine_core::EngineBuilder;
    use engine_desktop_ui::{NativeUi, NativeUiImages};
    use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_MASK, UI_PROGRESS, UI_TEXT};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn headless_wgpu_gpu_ui_shader_compilation_sdf_clipping_and_glyph_atlas_rendering() {
        let mut gpu = GpuUiRenderer::create_headless(wgpu::TextureFormat::Rgba8Unorm, [256, 256])
            .expect("headless wgpu GPU UI renderer");

        let viewport = [128u32, 128u32];
        // 1) Solid scissor-clipped quad: rect [10, 10, 40, 40] clipped to [10, 10, 25, 30].
        let clipped_quad = GpuUiQuad::solid(
            [10., 10., 40., 40.],
            [10., 10., 25., 30.],
            [1.0, 0.0, 0.0, 1.0],
        );
        // 2) Bordered sharp box at [60, 10, 30, 30] with 4px blue border & green fill.
        let bordered_quad = GpuUiQuad::rounded_box(
            [60., 10., 30., 30.],
            [0., 0., 128., 128.],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            0.0,
            4.0,
        );
        // 3) Rounded SDF box at [10, 60, 40, 40] with 12px corner radius.
        let rounded_quad = GpuUiQuad::rounded_box(
            [10., 60., 40., 40.],
            [0., 0., 128., 128.],
            [1.0, 1.0, 0.0, 1.0],
            [0.0; 4],
            12.0,
            0.0,
        );
        // 4) Glyph atlas quad sampling an 8x8 uploaded alpha mask at (2, 2).
        let glyph_upload = GpuAtlasUpload {
            x: 2,
            y: 2,
            width: 8,
            height: 8,
            alpha_bytes: vec![255u8; 64],
        };
        let glyph_uv = [2.0 / 256.0, 2.0 / 256.0, 10.0 / 256.0, 10.0 / 256.0];
        let glyph_quad = GpuUiQuad::glyph(
            [70., 70., 8., 8.],
            [0., 0., 128., 128.],
            [1.0, 1.0, 1.0, 1.0],
            glyph_uv,
            false,
        );

        let quads = [clipped_quad, bordered_quad, rounded_quad, glyph_quad];
        let (rgba, stats) = gpu
            .render_offscreen_and_readback_rgba(
                viewport,
                &quads,
                &[glyph_upload],
                false,
                [256, 256],
                Some([1u8; 32]),
            )
            .expect("headless GPU UI render & readback");

        assert_eq!(stats.quads, 4);
        assert_eq!(stats.atlas_uploads, 1);
        assert_eq!(rgba.len(), (viewport[0] * viewport[1] * 4) as usize);

        let px = |x: u32, y: u32| -> [u8; 4] {
            let off = ((y * viewport[0] + x) * 4) as usize;
            [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]]
        };

        // Scissor clip check: inside clip is red, outside clip is transparent.
        assert_eq!(px(15, 15), [255, 0, 0, 255]);
        assert_eq!(px(35, 15), [0, 0, 0, 0]);
        assert_eq!(px(15, 40), [0, 0, 0, 0]);

        // Bordered box check: edge is blue, interior is green.
        assert_eq!(px(61, 11), [0, 0, 255, 255]);
        assert_eq!(px(75, 25), [0, 255, 0, 255]);

        // Rounded box SDF check: corner exterior (10, 60) is transparent, center (30, 80) is yellow.
        assert_eq!(px(10, 60), [0, 0, 0, 0]);
        assert_eq!(px(30, 80), [255, 255, 0, 255]);

        // Glyph atlas quad check: sampled texels render opaque white.
        assert_eq!(px(74, 74), [255, 255, 255, 255]);

        // Second frame with identical paint key uploads 0 bytes!
        let stats_cached = gpu
            .render_offscreen(viewport, &quads, &[], false, [256, 256], Some([1u8; 32]))
            .expect("cached steady-state GPU UI frame");
        assert_eq!(stats_cached.atlas_uploads, 0);
        assert_eq!(stats_cached.bytes_uploaded, 0);

        // Moving glyph quad to [80, 70] without re-uploading atlas renders cleanly with 0 atlas uploads!
        let moved_glyph = GpuUiQuad::glyph(
            [80., 70., 8., 8.],
            [0., 0., 128., 128.],
            [1.0, 1.0, 1.0, 1.0],
            glyph_uv,
            false,
        );
        let (rgba2, stats2) = gpu
            .render_offscreen_and_readback_rgba(
                viewport,
                &[moved_glyph],
                &[],
                false,
                [256, 256],
                Some([2u8; 32]),
            )
            .expect("moved glyph readback");
        assert_eq!(stats2.atlas_uploads, 0);
        assert_eq!(stats2.bytes_uploaded, GPU_UI_QUAD_BYTES as u64);
        let off_moved = ((74 * viewport[0] + 84) * 4) as usize;
        assert_eq!(&rgba2[off_moved..off_moved + 4], &[255, 255, 255, 255]);
    }

    fn ui_engine(scene: serde_json::Value) -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        // The actions the example projects register.
        for action in ["dash", "move_x", "move_y", "move_z"] {
            builder.register_action(action, "Test", -1., 1.).unwrap();
        }
        builder
            .build(serde_json::from_value(scene).unwrap(), 1)
            .unwrap()
    }

    /// Rounded and bordered panels, a masked progress bar, translucent stacking and text.
    fn hud_scene(label: &str, font_size: f32) -> serde_json::Value {
        let id = |n: u32| format!("f5500000-0000-4000-8000-{n:012x}");
        json!({"schema_version": 1, "id": id(0), "label": "HUD", "entities": {
            id(1): {"label": "Header", "parent": null, "components": {
                UI: {"kind": "panel", "text": label, "rect": [12, 10, 300, 44],
                    "background": [0.06, 0.1, 0.16, 0.6], "color": [1.0, 0.8, 0.3, 1.0],
                    "font_size": font_size},
                UI_TEXT: {}}},
            id(2): {"label": "Health", "parent": null, "components": {
                UI: {"kind": "panel", "text": "", "rect": [20, 70, 200, 28],
                    "background": [0.5, 0.06, 0.08, 0.9]},
                UI_MASK: {"kind": "rounded_rect", "radius": 12.0},
                UI_PROGRESS: {"value": 78.0, "min": 0.0, "max": 100.0,
                    "color": [0.2, 0.85, 0.35, 1.0]}}},
            id(3): {"label": "Overlapping", "parent": null, "components": {
                UI: {"kind": "panel", "text": "", "rect": [150, 40, 120, 90],
                    "background": [0.1, 0.3, 0.9, 0.5]}}}
        }})
    }

    struct Screen {
        renderer: SceneRenderer,
        gpu: GpuUiRenderer,
        upload: DesktopUiUpload,
        size: [u32; 2],
        world_key: u64,
    }

    impl Screen {
        fn new(size: [u32; 2], surface: [u32; 2]) -> Self {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen(surface)).unwrap();
            renderer.set_grid(false);
            renderer.set_gizmos(false);
            let gpu = GpuUiRenderer::for_renderer(&renderer);
            Self {
                renderer,
                gpu,
                upload: DesktopUiUpload::default(),
                size,
                world_key: 1,
            }
        }

        fn frame(&mut self) -> Vec<u8> {
            pollster::block_on(self.renderer.prepare_scene_render_pipeline(&[]).unwrap()).unwrap();
            self.renderer
                .draw_entities_with_trails(&[], &[], &[])
                .unwrap();
            self.renderer.capture_rgba().unwrap().rgba
        }

        /// What the window shows when the UI is drawn on the GPU; `None` when it is ineligible.
        fn gpu(&mut self, ui: &mut NativeUi, engine: &engine_core::Engine) -> Option<Vec<u8>> {
            let list = ui
                .emit_gpu_draw_list_cached(
                    engine.world(),
                    self.size[0],
                    self.size[1],
                    &NativeUiImages::new(),
                    &BTreeMap::new(),
                    Some(self.world_key),
                )
                .unwrap();
            if !list.eligible {
                return None;
            }
            self.gpu.present(&mut self.renderer, &list).unwrap();
            Some(self.frame())
        }

        fn cpu(&mut self, ui: &mut NativeUi, engine: &engine_core::Engine) -> Vec<u8> {
            self.upload.invalidate();
            let images = NativeUiImages::new();
            let (frame, _) = ui
                .render_with_projected_images_cached_dirty(
                    engine.world(),
                    self.size,
                    &images,
                    &BTreeMap::new(),
                    self.world_key,
                    None,
                )
                .unwrap();
            self.renderer
                .set_ui_overlay(frame.width, frame.height, &frame.rgba)
                .unwrap();
            self.frame()
        }
    }

    /// Pixels differing by more than `tolerance` in any channel, and the largest difference.
    fn difference(a: &[u8], b: &[u8], tolerance: u8) -> (usize, u8) {
        assert_eq!(a.len(), b.len());
        let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
        a.iter().zip(b).fold((0, 0), |(count, most), (a, b)| {
            let d = (0..4).map(|i| a[i].abs_diff(b[i])).max().unwrap();
            (count + usize::from(d > tolerance), most.max(d))
        })
    }

    /// Pixels of `a` outside the colours `b` has within one pixel. The two rasters smooth edges
    /// differently, so an edge pixel may take any shade between its neighbours.
    fn misplaced(a: &[u8], b: &[u8], width: usize) -> usize {
        let height = a.len() / 4 / width;
        let mut count = 0;
        for y in 0..height {
            for x in 0..width {
                let outside = (0..3).any(|channel| {
                    let (mut low, mut high) = (255, 0);
                    for ny in y.saturating_sub(1)..(y + 2).min(height) {
                        for nx in x.saturating_sub(1)..(x + 2).min(width) {
                            let value = b[(ny * width + nx) * 4 + channel];
                            low = low.min(value);
                            high = high.max(value);
                        }
                    }
                    let value = a[(y * width + x) * 4 + channel];
                    value.saturating_add(24) < low || value > high.saturating_add(24)
                });
                count += usize::from(outside);
            }
        }
        count
    }

    #[test]
    fn gpu_ui_reaches_the_scene_surface_and_matches_the_cpu_raster() {
        let example = |name: &str| {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
            serde_json::from_slice(&std::fs::read(root.join(name)).unwrap()).unwrap()
        };
        for (name, scene) in [
            ("hud", hud_scene("SCORE 1234", 22.)),
            ("ui", example("ui.scene.json")),
            ("focus", example("ui-focus.scene.json")),
            ("drag", example("ui-drag.scene.json")),
            ("intrinsic", example("ui-intrinsic.scene.json")),
        ] {
            let engine = ui_engine(scene);
            for scale in [1, 2] {
                let size = [640, 360];
                let mut screen = Screen::new(size, size.map(|side| side * scale));
                let empty = screen.frame();
                let Some(gpu) = screen.gpu(&mut NativeUi::new(), &engine) else {
                    panic!("{name} is drawn by the CPU raster");
                };
                let cpu = screen.cpu(&mut NativeUi::new(), &engine);
                let (shown, _) = difference(&gpu, &empty, 8);
                let (expected, _) = difference(&cpu, &empty, 8);
                let (_, most) = difference(&gpu, &cpu, 24);
                let wrong = misplaced(&gpu, &cpu, (size[0] * scale) as usize);
                eprintln!("{name} x{scale}: gpu {shown} cpu {expected} differ {wrong} max {most}");
                if let Ok(dir) = std::env::var("GPU_UI_DUMP") {
                    for (kind, rgba) in [("gpu", &gpu), ("cpu", &cpu)] {
                        std::fs::write(format!("{dir}/{name}_{scale}_{kind}.rgba"), rgba).unwrap();
                    }
                }
                assert!(expected > 1000, "{name}: the CPU raster shows a UI");
                assert!(
                    shown * 100 > expected * 98,
                    "{name}: the GPU UI is on screen"
                );
                assert!(
                    wrong * 200 < expected,
                    "{name} x{scale}: {wrong} of {expected} pixels differ"
                );
            }
        }
    }

    #[test]
    fn switching_between_gpu_and_cpu_ui_never_shows_stale_pixels() {
        let size = [320, 180];
        let first = ui_engine(hud_scene("FIRST", 22.));
        let second = ui_engine(hud_scene("SECOND", 22.));
        let mut screen = Screen::new(size, size);
        let expected = screen.cpu(&mut NativeUi::new(), &second);
        let expected_gpu = screen.gpu(&mut NativeUi::new(), &second).unwrap();

        // CPU, then GPU with new content, then the CPU again at the same world key.
        let mut ui = NativeUi::new();
        screen.gpu.invalidate();
        screen.cpu(&mut ui, &first);
        screen.world_key = 2;
        assert_eq!(screen.gpu(&mut ui, &second).unwrap(), expected_gpu);
        assert_eq!(screen.gpu(&mut ui, &second).unwrap(), expected_gpu);
        assert_eq!(screen.cpu(&mut ui, &second), expected);
        assert_eq!(screen.gpu(&mut ui, &second).unwrap(), expected_gpu);
        // A cleared overlay is repainted although the draw list did not change.
        screen.renderer.clear_ui_overlay();
        assert_eq!(screen.gpu(&mut ui, &second).unwrap(), expected_gpu);
    }

    #[test]
    fn bench_4k_cpu_raster_upload_vs_gpu_native_instanced_ui() {
        use std::time::Instant;

        let id = |n: u32| format!("f5400000-0000-4000-8000-{n:012x}");
        let mut entities = serde_json::Map::new();
        entities.insert(
            id(1),
            json!({
                "label": "HudHeader",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "KILN 4K HUD  SCORE: 123456  WAVE: 12  HP: 98%",
                        "rect": [40, 32, 920, 64],
                        "background": [0.06, 0.1, 0.16, 0.9],
                        "font_size": 24.0
                    },
                    UI_TEXT: {}
                }
            }),
        );
        entities.insert(
            id(2),
            json!({
                "label": "HealthBar",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "",
                        "rect": [40, 112, 640, 28],
                        "background": [0.15, 0.06, 0.08, 0.9]
                    },
                    UI_MASK: { "kind": "rounded_rect", "radius": 6.0 },
                    UI_PROGRESS: {
                        "value": 78.0,
                        "min": 0.0,
                        "max": 100.0,
                        "color": [0.2, 0.85, 0.35, 1.0]
                    }
                }
            }),
        );
        // Full-height scrolling inventory/combat log list spanning a large portion of 4K viewport.
        entities.insert(
            id(3),
            json!({
                "label": "ScrollFeed",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "",
                        "rect": [40, 160, 1600, 1800],
                        "background": [0.04, 0.07, 0.11, 0.85]
                    },
                    UI_LAYOUT: {
                        "direction": "column",
                        "width": {"kind": "px", "value": 1600.0},
                        "height": {"kind": "px", "value": 1800.0},
                        "padding": [16.0, 16.0, 16.0, 16.0],
                        "gap": 10.0,
                        "overflow": "scroll",
                        "align": "stretch"
                    }
                }
            }),
        );
        for row in 0u32..40 {
            entities.insert(
                id(100 + row),
                json!({
                    "label": format!("Row{row}"),
                    "parent": null,
                    "components": {
                        UI: {
                            "kind": "panel",
                            "text": format!("Entry #{row:02} — Sector Alpha Relay Status: ACTIVE [99.4%]"),
                            "rect": [0, 0, 1560, 56],
                            "background": [0.09, 0.13, 0.2, 0.92],
                            "font_size": 20.0
                        },
                        UI_LAYOUT: {
                            "parent": id(3),
                            "order": row as i32,
                            "height": {"kind": "px", "value": 56.0},
                            "padding": [10.0, 16.0, 10.0, 16.0]
                        },
                        UI_TEXT: {}
                    }
                }),
            );
        }

        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let engine = builder
            .build(
                serde_json::from_value(json!({
                    "schema_version": 1,
                    "id": id(0),
                    "label": "4K Scrolling UI Benchmark",
                    "entities": entities
                }))
                .unwrap(),
                1,
            )
            .unwrap();

        let width = 3840u32;
        let height = 2160u32;
        let images = NativeUiImages::new();
        let projections = BTreeMap::new();
        let iters = 12u32;

        // --- Baseline: CPU rasterization + dirty-rect/full RGBA8 upload on 4K scrolling ---
        let mut cpu_ui = NativeUi::new();
        let mut cpu_upload = DesktopUiUpload::default();
        let mut cpu_gpu_shadow = Vec::new();
        // Warm initial frame
        let (f0, _) = cpu_ui
            .render_with_projected_images_cached_dirty(
                engine.world(),
                [width, height],
                &images,
                &projections,
                1,
                None,
            )
            .unwrap();
        cpu_gpu_shadow.extend_from_slice(&f0.rgba);
        let mut prev_key = Some(f0.paint_key);
        cpu_ui.pointer_move([500., 500.]);
        let mut cpu_bytes_uploaded = 0u64;
        let t_cpu = Instant::now();
        for i in 0..iters {
            let dy = if i % 2 == 0 { 32.0 } else { -16.0 };
            assert!(cpu_ui.scroll([0., dy]));
            let (frame, dirty) = cpu_ui
                .render_with_projected_images_cached_dirty(
                    engine.world(),
                    [width, height],
                    &images,
                    &projections,
                    1,
                    prev_key,
                )
                .unwrap();
            let uploaded = if let Some(rects) = dirty {
                let mut sum = 0u64;
                for r in rects {
                    let bytes = u64::from(r[2]) * u64::from(r[3]) * 4;
                    sum += bytes;
                }
                sum
            } else {
                cpu_gpu_shadow.copy_from_slice(&frame.rgba);
                frame.rgba.len() as u64
            };
            cpu_bytes_uploaded += uploaded;
            prev_key = Some(frame.paint_key);
        }
        let cpu_ms = t_cpu.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);
        let cpu_bytes_per_frame = cpu_bytes_uploaded / u64::from(iters);

        // --- GPU-Native: Instanced Quad Emitter + Cached Glyph Atlas + wgpu Render Pass ---
        let mut gpu_ui = NativeUi::new();
        let mut gpu_renderer = GpuUiRenderer::default_headless().expect("headless wgpu");
        // Warm initial frame (populates glyph atlas once)
        let dl0 = gpu_ui
            .emit_gpu_draw_list_cached(
                engine.world(),
                width,
                height,
                &images,
                &projections,
                Some(1),
            )
            .unwrap();
        assert!(dl0.eligible);
        let _ = gpu_renderer
            .render_offscreen(
                [dl0.width, dl0.height],
                dl0.quads,
                dl0.atlas_uploads,
                dl0.atlas_reset,
                dl0.atlas_size,
                Some(dl0.paint_key),
            )
            .unwrap();
        gpu_ui.pointer_move([500., 500.]);

        let mut gpu_bytes_uploaded = 0u64;
        let mut gpu_atlas_uploads = 0u64;
        let mut total_quads = 0u64;
        let t_gpu = Instant::now();
        for i in 0..iters {
            let dy = if i % 2 == 0 { 32.0 } else { -16.0 };
            assert!(gpu_ui.scroll([0., dy]));
            let dl = gpu_ui
                .emit_gpu_draw_list_cached(
                    engine.world(),
                    width,
                    height,
                    &images,
                    &projections,
                    Some(1),
                )
                .unwrap();
            assert!(dl.eligible);
            let stats = gpu_renderer.upload_frame(
                [dl.width, dl.height],
                dl.quads,
                dl.atlas_uploads,
                dl.atlas_reset,
                dl.atlas_size,
                Some(dl.paint_key),
            );
            cpu_upload.record_gpu_ui_frame(
                stats.quads,
                stats.atlas_uploads,
                stats.bytes_uploaded,
                !dl.changed,
            );
            gpu_bytes_uploaded += stats.bytes_uploaded;
            gpu_atlas_uploads += stats.atlas_uploads;
            total_quads += stats.quads;
        }
        let gpu_prep_ms = t_gpu.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);
        let gpu_bytes_per_frame = gpu_bytes_uploaded / u64::from(iters);
        let avg_quads = total_quads / u64::from(iters);

        let telemetry = cpu_upload.telemetry();
        assert_eq!(telemetry.full_uploads, 0);
        assert_eq!(telemetry.cpu_fallback_frames, 0);
        assert_eq!(telemetry.gpu_ui_quads, total_quads);
        assert_eq!(telemetry.gpu_ui_bytes_uploaded, gpu_bytes_uploaded);
        assert!(
            gpu_bytes_per_frame < cpu_bytes_per_frame / 20,
            "GPU UI bytes/frame ({gpu_bytes_per_frame} B) should be >20x smaller than CPU ({cpu_bytes_per_frame} B)"
        );

        eprintln!(
            "[4K scrolling UI bench 3840x2160] CPU raster+upload: {cpu_ms:.3} ms/frame, {cpu_bytes_per_frame} B/frame | GPU-native instanced ({avg_quads} quads, {gpu_atlas_uploads} atlas uploads): {gpu_prep_ms:.3} ms/frame, {gpu_bytes_per_frame} B/frame ({:.1}x smaller upload, {:.1}x faster CPU)",
            cpu_bytes_per_frame as f64 / gpu_bytes_per_frame.max(1) as f64,
            cpu_ms / gpu_prep_ms.max(0.0001),
        );
    }

    #[test]
    fn gpu_ui_renders_hud_icons_bitmap_fonts_and_f3_perf_overlay_with_pixel_parity() {
        use crate::native::window::hud::{
            PerfHudStats, PerfOverlay, PreparedPerfHud, perf_hud_font_texture,
        };
        use engine_features::{UI_BITMAP_FONT, UI_IMAGE};

        let id = |n: u32| format!("f5800000-0000-4000-8000-{n:012x}");
        let icon_tex = "c".repeat(64);
        let font_tex = "d".repeat(64);
        let font_entity = id(90);

        // 4x4 distinct colored quadrants icon texture.
        let mut icon_rgba = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let off = (y * 4 + x) * 4;
                let px = match (x < 2, y < 2) {
                    (true, true) => [255, 40, 40, 255],
                    (false, true) => [40, 255, 40, 255],
                    (true, false) => [40, 80, 255, 255],
                    (false, false) => [255, 220, 40, 255],
                };
                icon_rgba[off..off + 4].copy_from_slice(&px);
            }
        }
        // 16x8 bitmap font atlas: glyph 'A' is a solid 4x6 white block at (0,0).
        let mut font_rgba = vec![0u8; 16 * 8 * 4];
        for y in 0..6usize {
            for x in 0..4usize {
                let off = (y * 16 + x) * 4;
                font_rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }

        let mut images = NativeUiImages::new();
        images.insert(
            icon_tex.clone(),
            Arc::new(crate::native_ui::NativeUiImage {
                width: 4,
                height: 4,
                rgba: icon_rgba,
            }),
        );
        images.insert(
            font_tex.clone(),
            Arc::new(crate::native_ui::NativeUiImage {
                width: 16,
                height: 8,
                rgba: font_rgba,
            }),
        );

        let engine = ui_engine(json!({
            "schema_version": 1,
            "id": id(0),
            "label": "GPU Textured + Bitmap + Perf HUD Parity",
            "entities": {
                font_entity.clone(): {
                    "label": "Font",
                    "parent": null,
                    "components": {
                        UI_BITMAP_FONT: {
                            "name": "Pixel",
                            "texture": font_tex,
                            "size": [16, 8],
                            "line_height": 6,
                            "baseline": 5,
                            "glyphs": [
                                {"char": " ", "source": [0, 0, 0, 0], "advance": 3, "offset": [0, 0]},
                                {"char": "A", "source": [0, 0, 4, 6], "advance": 5, "offset": [0, -5]}
                            ],
                            "kerning": [],
                            "fallback": " ",
                            "license": "Fixture authored for engine tests"
                        }
                    }
                },
                id(1): {
                    "label": "Portrait",
                    "parent": null,
                    "components": {
                        UI: {
                            "kind": "panel",
                            "text": "",
                            "rect": [180, 20, 40, 40],
                            "background": [0.0, 0.0, 0.0, 0.0]
                        },
                        UI_IMAGE: {
                            "texture": icon_tex,
                            "size": [4, 4],
                            "source": [0, 0, 4, 4]
                        }
                    }
                },
                id(2): {
                    "label": "BitmapLabel",
                    "parent": null,
                    "components": {
                        UI: {
                            "kind": "panel",
                            "text": "AA",
                            "rect": [180, 72, 64, 24],
                            "background": [0.0, 0.0, 0.0, 0.0],
                            "color": [0.2, 0.9, 1.0, 1.0]
                        },
                        UI_TEXT: {
                            "bitmap": { "font": font_entity, "scale": 2 }
                        }
                    }
                }
            }
        }));

        let size = [320u32, 180u32];
        let mut ui_gpu = NativeUi::new();
        let draw_list = ui_gpu
            .emit_gpu_draw_list_cached(
                engine.world(),
                size[0],
                size[1],
                &images,
                &BTreeMap::new(),
                Some(1),
            )
            .unwrap();
        assert!(draw_list.eligible);
        assert!(draw_list.bitmap_text);
        assert_eq!(draw_list.textures.len(), 2);

        // Render textured HUD icons + bitmap font via GPU offscreen and compare pixel-for-pixel
        // against CPU rasterization.
        let mut gpu = GpuUiRenderer::create_headless(wgpu::TextureFormat::Rgba8Unorm, [256, 256])
            .expect("headless GPU UI renderer");
        let (gpu_rgba, stats1) = gpu
            .render_offscreen_with_textures_and_readback_rgba(
                size,
                draw_list.quads,
                draw_list.textures,
                draw_list.atlas_uploads,
                draw_list.atlas_reset,
                draw_list.atlas_size,
                Some(draw_list.paint_key),
            )
            .unwrap();
        assert!(stats1.bytes_uploaded > 0);

        let mut ui_cpu = NativeUi::new();
        let cpu_frame = ui_cpu
            .render_with_images(engine.world(), size[0], size[1], &images)
            .unwrap();
        let (diff_px, max_diff) = difference(&gpu_rgba, &cpu_frame.rgba, 4);
        assert_eq!(
            diff_px, 0,
            "GPU textured icon + bitmap font output must match CPU raster (max_diff={max_diff})"
        );

        // Second frame with identical paint key uploads 0 bytes (cached external textures!).
        let stats_cached = gpu.upload_frame_with_textures(
            size,
            draw_list.quads,
            draw_list.textures,
            &[],
            false,
            draw_list.atlas_size,
            Some(draw_list.paint_key),
        );
        assert_eq!(stats_cached.bytes_uploaded, 0);

        // Now render with live F3 PerfOverlay quads on top via `present_with_overlay` on a real
        // SceneRenderer — zero CPU fallback, zero wgpu validation errors, visible perf HUD!
        let mut screen = Screen::new(size, size);
        let mut perf = PerfOverlay {
            enabled: true,
            ..Default::default()
        };
        for sample in [8.0, 12.5, 22.0, 40.0, 10.0] {
            perf.record_frame_ms(sample);
        }
        let mut hud = PreparedPerfHud::default();
        assert!(hud.prepare_into(size, &perf, 42, PerfHudStats::default()));
        let mut hud_quads = Vec::new();
        hud.emit_gpu_quads(size, &perf, 1, &mut hud_quads);
        assert!(!hud_quads.is_empty());

        let base_only = {
            screen
                .gpu
                .present(&mut screen.renderer, &draw_list)
                .unwrap();
            screen.frame()
        };
        let overlay_stats = screen
            .gpu
            .present_with_overlay(
                &mut screen.renderer,
                &draw_list,
                &hud_quads,
                std::slice::from_ref(perf_hud_font_texture()),
            )
            .unwrap();
        assert!(overlay_stats.quads > draw_list.quads.len() as u64);
        let with_f3 = screen.frame();
        let (f3_changed_px, _) = difference(&with_f3, &base_only, 8);
        assert!(
            f3_changed_px > 500,
            "GPU F3 perf overlay must draw visible panel, text, and sparkline ({f3_changed_px} px)"
        );

        // Live GPU timing breakdown line (`GPU: 1.4ms | SHD 0.3 | OPQ 0.5 | PST 0.4 | DRW 12`)
        // stays 100% GPU-eligible on `GpuUiRenderer::present_with_overlay` and renders extra
        // text quads (including the `|` separators from the 128x64 font atlas) with zero CPU fallback!
        let gpu_frame_stats = engine_render::gpu_profiler::GpuFrameStats {
            draw_calls: 12,
            indirect_draws: 3,
            culled_instances: 64,
            meshlets_drawn: 0,
            pass_timings: engine_render::GpuPassTimings {
                supported: true,
                total_ms: 1.4,
                cull_ms: 0.1,
                z_prepass_ms: 0.1,
                lighting_25d_ms: 0.0,
                shadows_ms: 0.3,
                opaque_ms: 0.5,
                sky_ms: 0.0,
                transparent_ms: 0.0,
                post_ms: 0.4,
                samples: 8,
            },
        };
        perf.observe_gpu_stats(gpu_frame_stats);
        let mut gpu_hud = PreparedPerfHud::default();
        assert!(gpu_hud.prepare_into(
            size,
            &perf,
            42,
            PerfHudStats {
                gpu_stats: Some(gpu_frame_stats),
                ..Default::default()
            },
        ));
        assert!(
            gpu_hud
                .active_lines()
                .iter()
                .any(|l| l == "GPU: 1.4ms | SHD 0.3 | OPQ 0.5 | PST 0.4 | DRW 12"),
            "GPU F3 HUD must include compact GPU timing breakdown line: {:?}",
            gpu_hud.active_lines()
        );
        let mut gpu_hud_quads = Vec::new();
        gpu_hud.emit_gpu_quads(size, &perf, 1, &mut gpu_hud_quads);
        assert!(
            gpu_hud_quads.len() > hud_quads.len() + 20,
            "GPU timing line must emit textured glyph quads including '|' separators"
        );
        let gpu_overlay_stats = screen
            .gpu
            .present_with_overlay(
                &mut screen.renderer,
                &draw_list,
                &gpu_hud_quads,
                std::slice::from_ref(perf_hud_font_texture()),
            )
            .unwrap();
        assert!(gpu_overlay_stats.quads > overlay_stats.quads);
        let with_gpu_f3 = screen.frame();
        let (gpu_line_diff_px, _) = difference(&with_gpu_f3, &with_f3, 8);
        assert!(
            gpu_line_diff_px > 100,
            "GPU timing line on F3 HUD must visibly render on the GPU ({gpu_line_diff_px} px)"
        );
    }
}
