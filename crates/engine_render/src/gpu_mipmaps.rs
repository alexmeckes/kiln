//! Portable GPU render-pass mipmap pyramid generator for uncompressed RGBA8 textures.
//!
//! Renders each mip level `1..mip_count` with a fullscreen triangle sampling mip `level - 1`
//! through a linear clamp sampler into a `RENDER_ATTACHMENT` view of the target mip level.
//! Using `RENDER_ATTACHMENT` on `Rgba8UnormSrgb` leverages hardware sRGB-to-linear filtering
//! and works identically across Metal, DX12, Vulkan, WebGPU, and WebGL2 with zero
//! storage-texture format restrictions.

use crate::shader_cache::ShaderModuleCache;

/// Embedded WGSL source for the fullscreen-triangle mipmap blit shader.
pub const MIPMAP_BLIT_WGSL: &str = include_str!("mipmap_blit.wgsl");

/// Telemetry snapshot for [`GpuMipmapGenerator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GpuMipmapStats {
    pub supported: bool,
    pub generated_textures: u64,
    pub generated_mips: u64,
    pub batched_submits: u64,
}

/// Compute the full mipmap pyramid level count for a 2D texture of `(width, height)`.
#[inline]
pub fn mip_level_count(width: u32, height: u32) -> u32 {
    width.max(height).max(1).ilog2() + 1
}

/// Compute the exact RGBA8 byte footprint of a full mipmap pyramid for `(width, height)`.
pub fn mip_chain_rgba8_bytes(width: u32, height: u32, mip_count: u32) -> usize {
    let mut total = 0usize;
    let (mut w, mut h) = (width.max(1), height.max(1));
    for _ in 0..mip_count.max(1) {
        total = total.saturating_add((w as usize).saturating_mul(h as usize).saturating_mul(4));
        if w == 1 && h == 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    total
}

struct SharedResources {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
}

/// Lazy, portable GPU mipmap generator supporting both `Rgba8UnormSrgb` and `Rgba8Unorm`.
#[derive(Default)]
pub struct GpuMipmapGenerator {
    shared: Option<SharedResources>,
    srgb_pipeline: Option<wgpu::RenderPipeline>,
    linear_pipeline: Option<wgpu::RenderPipeline>,
    pipeline_cache: Option<wgpu::PipelineCache>,
    generated_textures: u64,
    generated_mips: u64,
    batched_submits: u64,
}

impl GpuMipmapGenerator {
    /// Create a new idle generator; pipelines are compiled lazily on first GPU mipmap request.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach or clear an optional `wgpu::PipelineCache` used for lazy blit pipeline creation.
    pub fn set_pipeline_cache(&mut self, cache: Option<wgpu::PipelineCache>) {
        self.pipeline_cache = cache;
    }

    /// Cumulative telemetry snapshot (`supported` is always `true` on all wgpu backends).
    #[inline]
    pub fn stats(&self) -> GpuMipmapStats {
        GpuMipmapStats {
            supported: true,
            generated_textures: self.generated_textures,
            generated_mips: self.generated_mips,
            batched_submits: self.batched_submits,
        }
    }

    /// Record one batched mipmap `CommandEncoder` submission.
    #[inline]
    pub fn record_batched_submit(&mut self) {
        self.batched_submits = self.batched_submits.saturating_add(1);
    }

    /// Cumulative textures whose mipmap chains were generated on the GPU.
    #[inline]
    pub fn generated_textures(&self) -> u64 {
        self.generated_textures
    }

    /// Cumulative individual mip levels rendered on the GPU.
    #[inline]
    pub fn generated_mips(&self) -> u64 {
        self.generated_mips
    }

    fn ensure_resources(
        &mut self,
        device: &wgpu::Device,
        shader_cache: &mut ShaderModuleCache,
        srgb: bool,
    ) {
        let shared = self.shared.get_or_insert_with(|| {
            let bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("GPU mipmap blit bind group layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                    ],
                });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("GPU mipmap blit pipeline layout"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("GPU mipmap linear clamp sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            });
            SharedResources {
                bind_group_layout,
                pipeline_layout,
                sampler,
            }
        });
        let target_slot = if srgb {
            &mut self.srgb_pipeline
        } else {
            &mut self.linear_pipeline
        };
        if target_slot.is_none() {
            let format = if srgb {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let shader =
                shader_cache.get_or_compile(device, Some("GPU mipmap blit"), MIPMAP_BLIT_WGSL);
            *target_slot = Some(
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(if srgb {
                        "GPU mipmap blit (Rgba8UnormSrgb)"
                    } else {
                        "GPU mipmap blit (Rgba8Unorm)"
                    }),
                    layout: Some(&shared.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_main"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: self.pipeline_cache.as_ref(),
                }),
            );
        }
    }

    /// Record render passes generating mip levels `1..mip_count` of `texture` into `encoder`.
    ///
    /// `texture` must have been created with `TEXTURE_BINDING | RENDER_ATTACHMENT` and
    /// `mip_level_count >= mip_count`, with mip 0 already populated. Handles both power-of-two
    /// and arbitrary odd/NPOT dimensions cleanly. Returns the number of mip levels rendered.
    pub fn generate(
        &mut self,
        device: &wgpu::Device,
        shader_cache: &mut ShaderModuleCache,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        mip_count: u32,
        srgb: bool,
    ) -> u32 {
        if mip_count <= 1 {
            return 0;
        }
        self.ensure_resources(device, shader_cache, srgb);
        let shared = self
            .shared
            .as_ref()
            .expect("GPU mipmap shared resources initialized");
        let pipeline = if srgb {
            self.srgb_pipeline
                .as_ref()
                .expect("GPU mipmap sRGB pipeline initialized")
        } else {
            self.linear_pipeline
                .as_ref()
                .expect("GPU mipmap linear pipeline initialized")
        };
        let view_format = Some(if srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        });

        for level in 1..mip_count {
            let src_view = texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("GPU mipmap source mip"),
                format: view_format,
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: level - 1,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let dst_view = texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("GPU mipmap target mip"),
                format: view_format,
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU mipmap blit bind group"),
                layout: &shared.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&shared.sampler),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("GPU mipmap blit pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        let rendered = mip_count - 1;
        self.generated_textures = self.generated_textures.saturating_add(1);
        self.generated_mips = self.generated_mips.saturating_add(u64::from(rendered));
        rendered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_mipmap_level_counts_cover_pot_and_odd_dimensions() {
        assert_eq!(mip_level_count(1, 1), 1);
        assert_eq!(mip_level_count(2, 2), 2);
        assert_eq!(mip_level_count(256, 256), 9);
        assert_eq!(mip_level_count(129, 97), 8);
        assert_eq!(mip_level_count(7, 5), 3);
        assert_eq!(mip_level_count(4096, 2048), 13);
    }

    #[test]
    fn gpu_mipmap_blit_wgsl_validates_for_webgpu_and_webgl2_glsl_es_300() {
        let module = naga::front::wgsl::parse_str(MIPMAP_BLIT_WGSL)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(MIPMAP_BLIT_WGSL)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("mipmap_blit.wgsl must validate under WebGPU/WebGL2 capabilities");
        assert!(module.entry_points.iter().any(|e| e.name == "vs_main"));
        assert!(module.entry_points.iter().any(|e| e.name == "fs_main"));
        for entry in &module.entry_points {
            let mut glsl = String::new();
            let options = naga::back::glsl::Options {
                version: naga::back::glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
                binding_map: Default::default(),
                zero_initialize_workgroup_memory: true,
            };
            let pipeline = naga::back::glsl::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
                multiview: None,
            };
            let mut writer = naga::back::glsl::Writer::new(
                &mut glsl,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .expect("naga GLSL ES 300 writer init failed");
            writer.write().expect("naga GLSL ES 300 write failed");
            assert!(
                !glsl.is_empty(),
                "GLSL ES 300 output for {} was empty",
                entry.name
            );
        }
    }

    #[cfg(feature = "native")]
    #[test]
    fn gpu_mipmap_generator_filters_srgb_and_linear_pyramids_accurately_on_gpu() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .expect("native GPU adapter required");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("GPU mipmap unit test device"),
            required_features: wgpu::Features::empty(),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .expect("native GPU device creation failed");

        let mut generator = GpuMipmapGenerator::new();
        let mut shader_cache = ShaderModuleCache::default();

        // 4x4 checkerboard of pure black (0) and pure white (255):
        // - Linear (Rgba8Unorm) average is 0.5 => ~128.
        // - sRGB (Rgba8UnormSrgb) decodes to 0.0 and 1.0, averages in linear to 0.5, encodes to sRGB => ~188.
        let mut checker = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let idx = (y * 4 + x) * 4;
                let v = if (x + y) % 2 == 0 { 255u8 } else { 0u8 };
                checker[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }

        let run_case = |srgb: bool,
                        generator: &mut GpuMipmapGenerator,
                        shader_cache: &mut ShaderModuleCache|
         -> [u8; 4] {
            let format = if srgb {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let mip_count = mip_level_count(4, 4);
            assert_eq!(mip_count, 3);
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("GPU mipmap test checkerboard"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &checker,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * 4),
                    rows_per_image: Some(4),
                },
                wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
            );
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("GPU mipmap unit test encoder"),
            });
            let rendered =
                generator.generate(&device, shader_cache, &mut encoder, &tex, mip_count, srgb);
            assert_eq!(rendered, 2);

            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU mipmap 1x1 readback"),
                size: 256,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 2,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);

            let slice = readback.slice(..4);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            rx.recv().unwrap().unwrap();
            let view = slice.get_mapped_range().unwrap();
            let px = [view[0], view[1], view[2], view[3]];
            drop(view);
            readback.unmap();
            px
        };

        let srgb_mip = run_case(true, &mut generator, &mut shader_cache);
        let linear_mip = run_case(false, &mut generator, &mut shader_cache);

        assert!(
            (182..=192).contains(&srgb_mip[0]),
            "sRGB 50/50 checkerboard mip must average in linear space (~188), got {srgb_mip:?}"
        );
        assert_eq!(srgb_mip[3], 255);
        assert!(
            (124..=132).contains(&linear_mip[0]),
            "linear 50/50 checkerboard mip must average directly (~128), got {linear_mip:?}"
        );
        assert_eq!(linear_mip[3], 255);
        assert_eq!(generator.generated_textures(), 2);
        assert_eq!(generator.generated_mips(), 4);
        // Both pipelines shared the single cached WGSL shader module (1 miss + 1 hit).
        assert_eq!(shader_cache.stats().misses, 1);
        assert_eq!(shader_cache.stats().hits, 1);
    }
}
