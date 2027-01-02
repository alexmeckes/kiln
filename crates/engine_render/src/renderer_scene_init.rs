//! Device/surface initialization and scene pipeline builder for `SceneRenderer`.
use super::*;

/// The configuration this renderer uses on `surface`, and the present modes it supports.
pub(super) fn surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    size: [u32; 2],
) -> Result<(wgpu::SurfaceConfiguration, Vec<wgpu::PresentMode>), RenderError> {
    let mut config = surface
        .get_default_config(adapter, size[0], size[1])
        .ok_or_else(|| error("No supported surface format"))?;
    let surface_caps = surface.get_capabilities(adapter);
    let present_modes = if surface_caps.present_modes.is_empty() {
        vec![wgpu::PresentMode::Fifo]
    } else {
        surface_caps.present_modes
    };
    if let Some(format) = surface_caps
        .formats
        .into_iter()
        .find(wgpu::TextureFormat::is_srgb)
    {
        config.format = format;
    }
    // A surface that is not sRGB (a WebGPU canvas) is viewable as sRGB, which
    // pixel mode's translucent `rect` views blend through.
    config.view_formats = compose::surface_view_formats(config.format);
    config.desired_maximum_frame_latency =
        SceneRenderer::desired_frame_latency_for_present_mode(config.present_mode);
    Ok((config, present_modes))
}

/// Give the thread back once between groups of pipelines, so a caller that polls the creation
/// once per frame is never held for all of it. A caller that blocks on it only loops again. The
/// web build compiles through without yielding.
async fn yield_now() {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut yielded = false;
        std::future::poll_fn(|context| {
            if std::mem::replace(&mut yielded, true) {
                return std::task::Poll::Ready(());
            }
            context.waker().wake_by_ref();
            std::task::Poll::Pending
        })
        .await;
    }
}

/// Everything needed to compile a [`ScenePipelines`] for one scene format. The sRGB set
/// is built on first use (pixel mode with `tone_mapping: none`), so the inputs are kept.
pub(super) struct SceneBuilder {
    device: wgpu::Device,
    shader: wgpu::ShaderModule,
    material_pipeline_layout: wgpu::PipelineLayout,
    simple_layout: wgpu::PipelineLayout,
    camera_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    soft_layout: wgpu::BindGroupLayout,
    default_program: String,
    pipeline_cache: Option<wgpu::PipelineCache>,
}
impl SceneBuilder {
    /// The render pipelines in one [`ScenePipelines`].
    pub(super) const PIPELINES: u32 = 18;

    #[inline]
    pub(super) fn shader(&self) -> &wgpu::ShaderModule {
        &self.shader
    }

    #[inline]
    pub(super) fn material_pipeline_layout(&self) -> &wgpu::PipelineLayout {
        &self.material_pipeline_layout
    }

    pub(super) fn build_oit(&self, resolve_layout: &wgpu::BindGroupLayout) -> oit::Pipelines {
        let cache = self.pipeline_cache.as_ref();
        oit::Pipelines::new(
            &self.device,
            &self.shader,
            &self.material_pipeline_layout,
            sprites_gpu::Layouts {
                camera: &self.camera_layout,
                texture: &self.texture_layout,
                material: &self.material_layout,
                soft: &self.soft_layout,
                cache,
            },
            trails_gpu::Layouts {
                camera: &self.camera_layout,
                texture: &self.texture_layout,
                material: &self.material_layout,
                soft: &self.soft_layout,
                cache,
            },
            resolve_layout,
            &self.default_program,
        )
    }

    pub(super) fn set_pipeline_cache(&mut self, cache: Option<wgpu::PipelineCache>) {
        self.pipeline_cache = cache;
    }

    pub(super) fn build(&self, format: wgpu::TextureFormat) -> ScenePipelines {
        let (device, shader) = (&self.device, &self.shader);
        let (material_pipeline_layout, simple_layout) =
            (&self.material_pipeline_layout, &self.simple_layout);
        let (camera_layout, texture_layout) = (&self.camera_layout, &self.texture_layout);
        let (material_layout, soft_layout) = (&self.material_layout, &self.soft_layout);
        let default_program = &self.default_program;
        let cache = self.pipeline_cache.as_ref();
        let make_trails = |format, depth_test, additive| {
            trails_gpu::pipeline(
                device,
                trails_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                    cache,
                },
                trails_gpu::Configuration {
                    oit: None,
                    depth_test,
                    additive,
                    format,
                    program: default_program,
                },
            )
        };
        let make_cutout = |kind| {
            sprites_gpu::cutout_pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                    cache,
                },
                kind,
                format,
                default_program,
            )
        };
        ScenePipelines {
            outline_depth: geometry_pipeline_mode(
                device,
                shader,
                material_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                GeometryPass::Outline,
                cache,
            ),
            outline_normals: geometry_pipeline_mode(
                device,
                shader,
                material_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                GeometryPass::OutlineNormals,
                cache,
            ),
            soft_depth: geometry_pipeline_kind(
                device,
                shader,
                material_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                false,
                false,
                true,
                cache,
            ),
            trails: make_trails(format, true, false),
            additive_trails: make_trails(format, true, true),
            trails_xy: make_trails(format, false, false),
            additive_trails_xy: make_trails(format, false, true),
            sprites: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                    cache,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: false,
                    additive: false,
                    format,
                    program: default_program,
                },
            ),
            additive_sprites: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                    cache,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: false,
                    additive: true,
                    format,
                    program: default_program,
                },
            ),
            sprites_cutout: make_cutout(sprites_gpu::Cutout::Color),
            sprites_cutout_outline: make_cutout(sprites_gpu::Cutout::Outline),
            sprites_cutout_outline_normals: make_cutout(sprites_gpu::Cutout::OutlineNormals),
            opaque: geometry_pipeline(
                device,
                shader,
                material_pipeline_layout,
                format,
                false,
                false,
                cache,
            ),
            opaque_culled: geometry_pipeline_mode(
                device,
                shader,
                material_pipeline_layout,
                format,
                GeometryPass::OpaqueCulled,
                cache,
            ),
            blend: geometry_pipeline(
                device,
                shader,
                material_pipeline_layout,
                format,
                false,
                true,
                cache,
            ),
            grid: line_pipeline(device, shader, simple_layout, format, false, cache),
            particles: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                    cache,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: true,
                    additive: false,
                    format,
                    program: default_program,
                },
            ),
            additive_particles: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                    cache,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: true,
                    additive: true,
                    format,
                    program: default_program,
                },
            ),
        }
    }
}

impl SceneRenderer {
    #[cfg(target_arch = "wasm32")]
    pub async fn create(
        canvas: web_sys::HtmlCanvasElement,
        backend: &str,
    ) -> Result<SceneRenderer, RenderError> {
        let requested = match backend {
            "auto" => wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            "webgpu" => {
                if !cfg!(feature = "webgpu") {
                    return Err(error("WebGPU is not compiled into this build"));
                }
                wgpu::Backends::BROWSER_WEBGPU
            }
            "webgl" => {
                if !cfg!(feature = "webgl") {
                    return Err(error("WebGL2 is not compiled into this build"));
                }
                wgpu::Backends::GL
            }
            _ => return Err(error("Backend must be auto, webgpu, or webgl")),
        };
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = requested;
        let instance = if backend == "auto" {
            wgpu::util::new_instance_with_webgpu_detection(descriptor).await
        } else {
            wgpu::Instance::new(descriptor)
        };
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(error)?;
        let size = [canvas.width(), canvas.height()];
        Self::create_for_surface(
            instance,
            Some(surface),
            size,
            backend,
            false,
            |_, info| PipelineCacheAttachment::default_for_backend(info.backend),
            canvas,
        )
        .await
    }

    /// Create the same scene renderer on a host-owned native window surface.
    /// The surface must retain its window owner (for example an `Arc<Window>`).
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: [u32; 2],
    ) -> Result<Self, RenderError> {
        Self::create_native_with_pipeline_cache(instance, surface, size, |_, info| {
            PipelineCacheAttachment::default_for_backend(info.backend)
        })
        .await
    }

    /// Create the native scene renderer and invoke `pipeline_cache_hook` right after
    /// `wgpu::Device` creation so both eager startup pipelines and lazy pipelines share the
    /// host-supplied `wgpu::PipelineCache`.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native_with_pipeline_cache<F>(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: [u32; 2],
        pipeline_cache_hook: F,
    ) -> Result<Self, RenderError>
    where
        F: FnOnce(&wgpu::Device, &wgpu::AdapterInfo) -> PipelineCacheAttachment,
    {
        Self::create_for_surface(
            instance,
            Some(surface),
            size,
            "native",
            false,
            pipeline_cache_hook,
        )
        .await
    }

    /// Native GPU renderer with no window, display handle, surface or event loop.
    /// Automatically falls back to a software adapter (`force_fallback_adapter: true`)
    /// if no hardware adapter is available.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native_offscreen(size: [u32; 2]) -> Result<Self, RenderError> {
        Self::create_native_offscreen_with_options(size, false).await
    }

    /// Native offscreen renderer with explicit software-adapter selection.
    /// When `software_only` is true, requests `force_fallback_adapter: true` directly;
    /// otherwise tries hardware adapters first and automatically falls back to software.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native_offscreen_with_options(
        size: [u32; 2],
        software_only: bool,
    ) -> Result<Self, RenderError> {
        Self::create_native_offscreen_with_pipeline_cache(size, software_only, |_, info| {
            PipelineCacheAttachment::default_for_backend(info.backend)
        })
        .await
    }

    /// Native offscreen renderer with an explicit host-supplied `wgpu::PipelineCache` hook.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native_offscreen_with_pipeline_cache<F>(
        size: [u32; 2],
        software_only: bool,
        pipeline_cache_hook: F,
    ) -> Result<Self, RenderError>
    where
        F: FnOnce(&wgpu::Device, &wgpu::AdapterInfo) -> PipelineCacheAttachment,
    {
        capture::dimensions(size)?;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let backend_label = if software_only {
            "native_offscreen_software"
        } else {
            "native_offscreen"
        };
        Self::create_for_surface(
            instance,
            None,
            size,
            backend_label,
            software_only,
            pipeline_cache_hook,
        )
        .await
    }

    /// Ordered `(power_preference, force_fallback_adapter)` attempts for adapter acquisition.
    /// Explicit software mode tries only `force_fallback_adapter: true`; automatic mode
    /// tries preferred power, alternate power, and then automatic software fallback.
    pub fn adapter_request_sequence(
        preferred_power: wgpu::PowerPreference,
        software_only: bool,
    ) -> Vec<(wgpu::PowerPreference, bool)> {
        if software_only {
            return vec![(wgpu::PowerPreference::LowPower, true)];
        }
        let alt_power = match preferred_power {
            wgpu::PowerPreference::HighPerformance => wgpu::PowerPreference::LowPower,
            _ => wgpu::PowerPreference::HighPerformance,
        };
        vec![
            (preferred_power, false),
            (alt_power, false),
            (wgpu::PowerPreference::LowPower, true),
        ]
    }

    /// Classify an admitted wgpu adapter as `"software"` or `"hardware"`.
    pub fn classify_adapter_kind(
        device_type: wgpu::DeviceType,
        forced_fallback: bool,
    ) -> &'static str {
        if forced_fallback || device_type == wgpu::DeviceType::Cpu {
            "software"
        } else {
            "hardware"
        }
    }
    /// Select GPU power preference for adapter admission.
    /// Respects optional `KILN_GPU_POWER` (`"low"` -> `LowPower`, `"high"` -> `HighPerformance`,
    /// case-insensitive). Otherwise defaults to `HighPerformance` for windowed native desktop
    /// (`backend == "native"`) and `LowPower` for offscreen/browser/battery-sensitive paths.
    pub fn select_power_preference(
        backend: &str,
        env_override: Option<&str>,
    ) -> wgpu::PowerPreference {
        if let Some(raw) = env_override {
            match raw.trim().to_ascii_lowercase().as_str() {
                "low" | "low_power" | "lowpower" => return wgpu::PowerPreference::LowPower,
                "high" | "high_performance" | "highperformance" => {
                    return wgpu::PowerPreference::HighPerformance;
                }
                _ => {}
            }
        }
        if backend == "native" {
            wgpu::PowerPreference::HighPerformance
        } else {
            wgpu::PowerPreference::LowPower
        }
    }

    /// Select anisotropic filtering level for linear mipmapped 3D material samplers:
    /// `8` on WebGPU/Vulkan/DX12/Metal, and `1` on WebGL2 (`Backend::Gl`) for downlevel safety.
    pub fn select_anisotropy_clamp(backend: wgpu::Backend) -> u16 {
        if backend == wgpu::Backend::Gl { 1 } else { 8 }
    }

    /// Select device limits for adapter admission:
    /// - Full native/WebGPU adapters (`backend != Backend::Gl` and WebGPU-compliant downlevel caps)
    ///   receive full WebGPU baseline limits scaled to the adapter's resolution/buffer limits
    ///   instead of being artificially throttled to WebGL2 minimums.
    /// - WebGL2 / downlevel adapters stay on `downlevel_webgl2_defaults()`, with the bounded
    ///   compute bump when GPU particles are supported.
    pub fn select_device_limits(
        backend: wgpu::Backend,
        downlevel_webgpu_compliant: bool,
        adapter_limits: &wgpu::Limits,
        gpu_particles_supported: bool,
    ) -> (wgpu::Limits, &'static str) {
        if backend != wgpu::Backend::Gl && downlevel_webgpu_compliant {
            let defaults = wgpu::Limits::defaults()
                .using_resolution(adapter_limits.clone())
                .using_alignment(adapter_limits.clone());
            // Only pick full WebGPU limits if the adapter satisfies every field.
            if defaults.check_limits(adapter_limits) {
                return (defaults, "webgpu_native");
            }
        }
        let mut limits =
            wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter_limits.clone());
        if gpu_particles_supported {
            limits.max_storage_buffers_per_shader_stage = 1;
            limits.max_storage_buffer_binding_size = 393216;
            limits.max_compute_invocations_per_workgroup = 64;
            limits.max_compute_workgroup_size_x = 64;
            limits.max_compute_workgroup_size_y = 1;
            limits.max_compute_workgroup_size_z = 1;
            limits.max_compute_workgroups_per_dimension = 128;
        }
        (limits, "downlevel_webgl2")
    }

    async fn create_for_surface<F>(
        instance: wgpu::Instance,
        surface: Option<wgpu::Surface<'static>>,
        size: [u32; 2],
        backend: &str,
        software_only: bool,
        pipeline_cache_hook: F,
        #[cfg(target_arch = "wasm32")] canvas: web_sys::HtmlCanvasElement,
    ) -> Result<Self, RenderError>
    where
        F: FnOnce(&wgpu::Device, &wgpu::AdapterInfo) -> PipelineCacheAttachment,
    {
        #[cfg(not(target_arch = "wasm32"))]
        let env_override = std::env::var("KILN_GPU_POWER").ok();
        #[cfg(target_arch = "wasm32")]
        let env_override: Option<String> = None;
        let preferred_power = Self::select_power_preference(backend, env_override.as_deref());
        let attempts = Self::adapter_request_sequence(preferred_power, software_only);
        let mut selected = None;
        let mut first_error = None;
        for (power_preference, force_fallback_adapter) in attempts {
            match instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference,
                    compatible_surface: surface.as_ref(),
                    force_fallback_adapter,
                    apply_limit_buckets: false,
                })
                .await
            {
                Ok(adapter) => {
                    selected = Some((adapter, power_preference, force_fallback_adapter));
                    break;
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        let Some((adapter, active_power, used_fallback_adapter)) = selected else {
            return Err(match first_error {
                Some(err) => error(err),
                None => error("No compatible wgpu hardware or software adapter found"),
            });
        };
        let power_preference_label = match active_power {
            wgpu::PowerPreference::HighPerformance => "high_performance",
            _ => "low_power",
        };
        let info = adapter.get_info();
        let adapter_kind = Self::classify_adapter_kind(info.device_type, used_fallback_adapter);
        let backend_name = backend_label(info.backend);
        let anisotropy_clamp = Self::select_anisotropy_clamp(info.backend);
        let hdr_features = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float);
        let hdr_supported = hdr_features.allowed_usages.contains(
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        ) && hdr_features
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE);
        let hdr_filterable = hdr_features
            .allowed_usages
            .contains(wgpu::TextureUsages::TEXTURE_BINDING)
            && hdr_features
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE);
        let depth_features = adapter.get_texture_format_features(wgpu::TextureFormat::Depth24Plus);
        let depth_blit_1x_supported = info.backend != wgpu::Backend::Gl
            && depth_features.allowed_usages.contains(
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
        let depth_blit_4x_supported = depth_blit_1x_supported
            && depth_features
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);
        let adapter_limits = adapter.limits();
        let downlevel = adapter.get_downlevel_capabilities();
        let view_formats_supported = info.backend != wgpu::Backend::Gl
            && downlevel.flags.contains(wgpu::DownlevelFlags::VIEW_FORMATS);
        let gpu_particles_supported = info.backend != wgpu::Backend::Gl
            && downlevel
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            && adapter_limits.max_storage_buffers_per_shader_stage >= 1
            && adapter_limits.max_storage_buffer_binding_size >= 393216
            && adapter_limits.max_compute_invocations_per_workgroup >= 64
            && adapter_limits.max_compute_workgroup_size_x >= 64
            && adapter_limits.max_compute_workgroups_per_dimension >= 128;
        let (limits, limits_profile) = Self::select_device_limits(
            info.backend,
            downlevel.is_webgpu_compliant(),
            &adapter_limits,
            gpu_particles_supported,
        );
        let gpu_cull_caps = gpu_cull::GpuCullCapabilities::detect(
            info.backend,
            &downlevel,
            adapter.features(),
            &limits,
        );
        let hi_z_supported = hi_z::HiZPyramid::detect_supported(&gpu_cull_caps, &limits);
        let tiled_lighting_caps = crate::tiled_lighting::TiledLightingCapabilities::detect(
            info.backend,
            &downlevel,
            &limits,
        );
        let gpu_pre_skinning =
            crate::gpu_skinning::GpuPreSkinner::from_limits(info.backend, &downlevel, &limits);
        let mega_buffer_supported = info.backend != wgpu::Backend::Gl
            && downlevel.flags.contains(wgpu::DownlevelFlags::BASE_VERTEX)
            && limits.max_buffer_size >= crate::mega_buffer::DEFAULT_VERTEX_STRIDE as u64;
        let mega_vertex_cap = crate::mega_buffer::DEFAULT_VERTEX_CAPACITY_BYTES
            .min(usize::try_from(limits.max_buffer_size).unwrap_or(usize::MAX));
        let mega_index_cap = crate::mega_buffer::DEFAULT_INDEX_CAPACITY_BYTES
            .min(usize::try_from(limits.max_buffer_size).unwrap_or(usize::MAX));
        let mut required_features = if gpu_cull_caps.supported {
            wgpu::Features::INDIRECT_FIRST_INSTANCE
        } else {
            wgpu::Features::empty()
        };
        let max_dimension = limits.max_texture_dimension_2d;
        let max_storage_buffers = limits.max_storage_buffers_per_shader_stage;
        let bc_textures_supported = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        if bc_textures_supported {
            required_features |= wgpu::Features::TEXTURE_COMPRESSION_BC;
        }
        let etc2_textures_supported = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2);
        if etc2_textures_supported {
            required_features |= wgpu::Features::TEXTURE_COMPRESSION_ETC2;
        }
        let timestamp_queries_supported = info.backend != wgpu::Backend::Gl
            && adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        if timestamp_queries_supported {
            required_features |= wgpu::Features::TIMESTAMP_QUERY;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let pipeline_cache_supported = adapter.features().contains(wgpu::Features::PIPELINE_CACHE);
        #[cfg(not(target_arch = "wasm32"))]
        if pipeline_cache_supported {
            required_features |= wgpu::Features::PIPELINE_CACHE;
        }
        #[cfg(target_arch = "wasm32")]
        let pipeline_cache_supported = false;
        #[cfg(not(target_arch = "wasm32"))]
        let (limits, bindless_requested) = {
            let mut limits = limits;
            let requested = if info.backend != wgpu::Backend::Gl {
                let support = crate::bindless_textures::detect_bindless_support(
                    adapter.features(),
                    &adapter_limits,
                );
                if support.supported {
                    required_features |= crate::bindless_textures::REQUIRED_BINDLESS_FEATURES;
                    limits.max_binding_array_elements_per_shader_stage =
                        adapter_limits.max_binding_array_elements_per_shader_stage;
                    limits.max_binding_array_sampler_elements_per_shader_stage =
                        adapter_limits.max_binding_array_sampler_elements_per_shader_stage;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            (limits, requested)
        };
        #[cfg(target_arch = "wasm32")]
        let bindless_requested = false;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Scene renderer"),
                required_limits: limits,
                required_features,
                ..Default::default()
            })
            .await
            .map_err(error)?;
        yield_now().await;
        let pipeline_cache_attachment = pipeline_cache_hook(&device, &info);
        let pipeline_cache_os_managed = pipeline_cache_attachment.os_managed;
        let pipeline_cache_loaded_bytes = pipeline_cache_attachment.loaded_bytes;
        let pipeline_cache = pipeline_cache_attachment.cache;
        let mut gpu_pre_skinning = gpu_pre_skinning;
        gpu_pre_skinning.set_pipeline_cache(pipeline_cache.clone());
        let bindless_support = if bindless_requested {
            crate::bindless_textures::detect_bindless_support(device.features(), &device.limits())
        } else {
            crate::bindless_textures::BindlessSupport::default()
        };
        let bindless_textures =
            crate::bindless_textures::BindlessTextureTable::new(bindless_support);
        let fault = Arc::new(Mutex::new(None));
        let validation_fault = fault.clone();
        device.on_uncaptured_error(Arc::new(move |gpu_error| {
            let message = format!("GPU validation error: {gpu_error}");
            platform::log_error(&message);
            if let Ok(mut slot) = validation_fault.lock() {
                *slot = Some(message);
            }
        }));
        let lost = status::LostSlot::default();
        device.set_device_lost_callback(status::on_device_lost(lost.clone()));
        let width = size[0].clamp(1, max_dimension);
        let height = size[1].clamp(1, max_dimension);
        #[cfg(not(target_arch = "wasm32"))]
        let mut supported_present_modes = vec![wgpu::PresentMode::Fifo];
        let config = if let Some(surface) = &surface {
            let (config, _present_modes) = surface_config(surface, &adapter, [width, height])?;
            #[cfg(not(target_arch = "wasm32"))]
            {
                supported_present_modes = _present_modes;
            }
            surface.configure(&device, &config);
            config
        } else {
            wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: post::DISPLAY_FORMAT,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width,
                height,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: Self::desired_frame_latency_for_present_mode(
                    wgpu::PresentMode::Fifo,
                ),
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
            }
        };
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Scene lighting and camera"),
            contents: bytemuck::bytes_of(&Uniforms::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let lighting2d_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Flat XY lights and occluder edges"),
            contents: bytemuck::bytes_of(&lighting2d::Uniforms::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Scene uniform layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let camera_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Scene uniforms"),
            layout: &camera_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lighting2d_buffer.as_entire_binding(),
                },
            ],
        });
        let shadow_size = 2048.min(max_dimension);
        let static_shadow_copy_supported = info.backend != wgpu::Backend::Gl;
        let (shadow_depth_texture, shadow_depth) = shadow_depth_texture_and_view(
            &device,
            1,
            1,
            true,
            static_shadow_copy_supported,
            "Directional shadow placeholder",
        );
        let (local_shadow_depth_texture, local_shadow_depth) = shadow_depth_texture_and_view(
            &device,
            1,
            1,
            true,
            static_shadow_copy_supported,
            "Local shadow atlas placeholder",
        );
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("PCF shadow comparison"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shadow sampling layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let shadow_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shadow comparison map"),
            layout: &shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&local_shadow_depth),
                },
            ],
        });
        let skin_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Per-draw skin palette and GPU morph"),
            entries: &crate::morph_gpu::GpuMorphPool::group3_layout_entries(
                skin::MAX_PALETTE_BYTES as u64,
            ),
        });
        let skin_pool = skin_pool::SkinPool::new(&device);
        let morph_gpu = crate::morph_gpu::GpuMorphPool::new(
            &device,
            &queue,
            &skin_layout,
            skin_pool.buffer(),
            skin_pool.buffer_generation(),
            skin::MAX_PALETTE_BYTES as u64,
        );
        let texture_layout = texture_gpu::layout(&device);
        let soft_layout = soft_particles::layout(&device);
        let white_image = texture::from_rgba(1, 1, vec![255; 4]);
        let (white_srgb, white_linear) = if view_formats_supported {
            texture_gpu::upload_aliased(&device, &queue, &white_image)
        } else {
            (
                texture_gpu::upload(&device, &queue, &white_image),
                texture_gpu::upload_encoded(&device, &queue, &white_image, false),
            )
        };
        let white_texture = GpuTexture {
            srgb: white_srgb,
            linear: white_linear,
            sampler: texture_gpu::create_sampler(
                &device,
                texture::Sampler::default(),
                anisotropy_clamp,
            ),
        };
        let brdf_lut_view = texture_gpu::upload_rgba8_mips(
            &device,
            &queue,
            &[(
                ibl::BRDF_LUT_SIZE,
                ibl::BRDF_LUT_SIZE,
                ibl::cached_brdf_lut_rgba8().to_vec(),
            )],
            "Split-sum GGX BRDF integration LUT",
        );
        let brdf_lut_sampler = texture_gpu::create_sampler(
            &device,
            texture::Sampler {
                u: texture::Wrap::Clamp,
                v: texture::Wrap::Clamp,
                mag_linear: true,
                min_linear: true,
                mip_linear: false,
                mipmaps: false,
            },
            1,
        );
        let material_layout = material_gpu::layout(&device);
        let default_program = program_shader::default_program();
        // Renderer pipelines, including optional outline entrypoints, are admitted
        // as one device candidate. Backend validation errors must not escape uncaught.
        let pipeline_oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let pipeline_validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Scene PBR and editor overlays"),
            source: wgpu::ShaderSource::Wgsl(program_shader::mesh(&default_program).into()),
        });
        let material_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Scene material pipeline"),
                bind_group_layouts: &[
                    Some(&camera_layout),
                    Some(&shadow_layout),
                    Some(&material_layout),
                    Some(&skin_layout),
                ],
                immediate_size: 0,
            });
        let simple_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Shadow and editor pipeline"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Shadow skin pipeline"),
                bind_group_layouts: &[
                    Some(&camera_layout),
                    None,
                    Some(&material_layout),
                    Some(&skin_layout),
                ],
                immediate_size: 0,
            });
        let shadow_depth_only_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Shadow depth-only opaque pipeline layout"),
                bind_group_layouts: &[Some(&camera_layout), None, None, Some(&skin_layout)],
                immediate_size: 0,
            });
        let scene_builder = SceneBuilder {
            device: device.clone(),
            shader: shader.clone(),
            material_pipeline_layout: material_pipeline_layout.clone(),
            simple_layout: simple_layout.clone(),
            camera_layout: camera_layout.clone(),
            texture_layout: texture_layout.clone(),
            material_layout: material_layout.clone(),
            soft_layout: soft_layout.clone(),
            default_program: default_program.clone(),
            pipeline_cache: pipeline_cache.clone(),
        };
        let scene_ldr = scene_builder.build(wgpu::TextureFormat::Rgba8Unorm);
        yield_now().await;
        let scene_hdr =
            hdr_supported.then(|| scene_builder.build(wgpu::TextureFormat::Rgba16Float));
        yield_now().await;
        let oit_layout = oit::resolve_layout(&device);
        let shadow_pipeline = geometry_pipeline(
            &device,
            &shader,
            &shadow_pipeline_layout,
            config.format,
            true,
            false,
            pipeline_cache.as_ref(),
        );
        let shadow_depth_only_pipeline = shadow_depth_only_pipeline(
            &device,
            &shader,
            &shadow_depth_only_pipeline_layout,
            pipeline_cache.as_ref(),
        );
        let shadow_clear_pipeline = shadow_clear_pipeline(&device, pipeline_cache.as_ref());
        let overlay_pipeline = line_pipeline(
            &device,
            &shader,
            &simple_layout,
            post::DISPLAY_FORMAT,
            true,
            pipeline_cache.as_ref(),
        );
        let debug_depth_pipeline = line_pipeline(
            &device,
            &shader,
            &simple_layout,
            post::DISPLAY_FORMAT,
            false,
            pipeline_cache.as_ref(),
        );
        yield_now().await;
        let trail_capacity = 256;
        let trail_buffer = trails_gpu::vertex_buffer(&device, trail_capacity);
        let particle_capacity = 256;
        let particle_buffer = sprites_gpu::instance_buffer(&device, particle_capacity);
        let white_sprite = texture_gpu::bind(
            &device,
            &texture_layout,
            &white_texture.srgb,
            texture::Sampler::default(),
        );
        let sprite_capacity = 256;
        let sprite_buffer = sprites_gpu::instance_buffer(&device, sprite_capacity);
        let post_passes = post::Passes::new(
            &device,
            config.format,
            hdr_supported,
            hdr_filterable,
            depth_blit_1x_supported,
            depth_blit_4x_supported,
            soft_layout.clone(),
            oit_layout,
            pipeline_cache.as_ref(),
        );
        let default_pipeline = Rc::new(engine_model::RenderPipeline::default());
        let default_key = post::AllocationKey::new(
            &default_pipeline,
            [width, height],
            hdr_supported,
            shadow_size,
        );
        let prepared =
            post::prepare(&device, &post_passes, default_key, max_dimension).map_err(error)?;
        let render_cache = Rc::new(RefCell::new(post::Cache {
            manual: Rc::clone(&default_pipeline),
            manual_key: prepared.key.clone(),
            active_key: prepared.key.clone(),
            presentation_config: Rc::clone(&default_pipeline),
            active_config: default_pipeline,
            allocations: 1,
            allocation_bytes: prepared.bytes,
            prepared: vec![Rc::new(prepared)],
            last_prepared_index: 0,
            generation: 0,
            pending_bytes: 0,
        }));
        let cube_geometry = primitives::cube_geometry();
        let sphere_geometry = primitives::sphere_geometry();
        let cube = mesh(
            &device,
            cube_geometry.0,
            cube_geometry.1.into_iter().map(u32::from).collect(),
            [1.; 3],
            0.65,
            0.0,
        );
        let sphere = mesh(
            &device,
            sphere_geometry.0,
            sphere_geometry.1.into_iter().map(u32::from).collect(),
            [1.; 3],
            0.65,
            0.0,
        );
        let curved = ["capsule", "cylinder", "ring"].map(|kind| {
            let (v, i) = primitives::curved_geometry(kind);
            mesh(
                &device,
                v,
                i.into_iter().map(u32::from).collect(),
                [1.; 3],
                0.65,
                0.,
            )
        });
        let gpu_cull = gpu_cull_caps
            .supported
            .then(|| gpu_cull::GpuCuller::new(&device, pipeline_cache.as_ref()));
        yield_now().await;
        let instance_capacity = 256;
        let instance_buffer = instance_buffer(&device, instance_capacity, gpu_cull.is_some());
        let line_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Editor world lines"),
            size: (4096 + 2 * engine_model::MAX_DEBUG_SEGMENTS) as u64
                * std::mem::size_of::<LineVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let capabilities = serde_json::json!({
            "backend":format!("{:?}",info.backend), "adapter":info.name, "adapter_kind":adapter_kind, "requested_backend":backend,
            "power_preference":power_preference_label,
            "desired_maximum_frame_latency":config.desired_maximum_frame_latency,
            "anisotropy_clamp":anisotropy_clamp,
            "device_limits_profile":limits_profile,
            "max_storage_buffers_per_shader_stage":max_storage_buffers,
            "hardware_backface_culling":true,
            "renderer":"Rust / wgpu 30.0.1", "profile":"scene renderer",
            "max_texture_dimension":max_dimension, "instancing":true, "depth_buffer":true,
            "meshes":["box","sphere","capsule","cylinder","ring","GLB static triangle primitives","GLB weighted skinned primitives"],
            "lighting":"GGX metallic/roughness + directional + ambient + 16 authored point/spot/rect lights",
            "shadows":true, "shadow_map_size":shadow_size, "shadow_filter":"four-tap comparison PCF",
            "tone_mapping":"ACES approximation", "fog":"exponential squared",
            "camera":["perspective","orthographic","orbit","pan","zoom"],
            "selection":"deformed ray/triangle mesh picking + world bounds and axis gizmo",
            "mesh_limitations":["UV0/UV1 PNG/JPEG maps and KHR_texture_transform; no general material extensions","default sorted transparency; opt-in bounded weighted OIT is approximate, without exact refraction","point/spot/rect shadows bounded to twelve atlas faces; blend surfaces do not cast shadows","geometric picking ignores alpha pixels","skinned singular blends rejected"],
            "textures":{
                "formats":["PNG 8-bit","JPEG 8-bit","KTX2 BC1/BC4/BC5/BC7/ETC2"],
                "bc_compression":bc_textures_supported,
                "etc2_compression":etc2_textures_supported,
                "color_space":"sRGB color/emissive and linear normal/metallic-roughness",
                "view_format_aliasing":view_formats_supported,
                "mipmaps":"role-specific linear-light color or linear data box filtering", "external_sampler":"repeat / trilinear",
                "max_dimension":texture::MAX_DIMENSION, "max_decoded_bytes":texture::MAX_DECODED_BYTES,
                "cache_budget_bytes":texture::MAX_TEXTURE_CACHE_BYTES
            },
            "persistence":"renderer GPU cache; project asset persistence belongs to host"
        });
        let environment_sampler = texture_gpu::create_sampler(
            &device,
            texture::Sampler {
                v: texture::Wrap::Clamp,
                ..Default::default()
            },
            1,
        );
        let ui_views = ui_views::Views::new(&device, config.format, pipeline_cache.as_ref());
        #[cfg(not(target_arch = "wasm32"))]
        let ui_overlay = ui_overlay::Overlay::new(&device, config.format, pipeline_cache.as_ref());
        yield_now().await;
        #[cfg(not(target_arch = "wasm32"))]
        let offscreen_output = surface
            .is_none()
            .then(|| capture::target(&device, [width, height]));
        let view_texture_sampler = texture_gpu::create_sampler(
            &device,
            texture::Sampler {
                u: texture::Wrap::Clamp,
                v: texture::Wrap::Clamp,
                ..Default::default()
            },
            1,
        );
        let sky_pass = sky::Sky::new(&device, hdr_supported, pipeline_cache.as_ref());
        yield_now().await;
        let mut hi_z = hi_z::HiZPyramid::new(hi_z_supported);
        hi_z.set_pipeline_cache(pipeline_cache.clone());
        let mut gpu_mipmaps = crate::gpu_mipmaps::GpuMipmapGenerator::new();
        gpu_mipmaps.set_pipeline_cache(pipeline_cache.clone());
        let gpu_ibl_supported = crate::ibl::GpuIblPrefilterer::detect_supported(
            info.backend,
            &downlevel,
            &device.limits(),
            hdr_filterable,
        );
        let mut gpu_ibl = crate::ibl::GpuIblPrefilterer::new(gpu_ibl_supported);
        gpu_ibl.set_pipeline_cache(pipeline_cache.clone());
        let gpu_profiler =
            crate::gpu_profiler::GpuProfiler::new(&device, timestamp_queries_supported);
        let dynamic_resolution = crate::dynamic_resolution::DynamicResolutionController::default();
        let material_table = if bindless_textures.is_supported() {
            crate::material_table::GpuMaterialTable::new(&device)
        } else {
            crate::material_table::GpuMaterialTable::disabled()
        };
        let mega_buffer = crate::mega_buffer::GeometryMegaBuffer::with_capacity(
            mega_buffer_supported,
            mega_buffer_supported,
            mega_vertex_cap,
            mega_index_cap,
            crate::mega_buffer::DEFAULT_VERTEX_STRIDE,
        );
        let pipeline_failure = pipeline_validation.pop().await;
        let allocation_failure = pipeline_oom.pop().await;
        if let Some(failure) = pipeline_failure.or(allocation_failure) {
            return Err(error(format!(
                "Renderer pipeline admission failed: {failure}"
            )));
        }
        let mut result = Self {
            #[cfg(target_arch = "wasm32")]
            canvas,
            #[cfg(not(target_arch = "wasm32"))]
            logical_size: [width as f32, height as f32],
            #[cfg(not(target_arch = "wasm32"))]
            ui_overlay,
            #[cfg(not(target_arch = "wasm32"))]
            ui_overlay_signature: None,
            #[cfg(not(target_arch = "wasm32"))]
            ui_overlay_uploads: 0,
            #[cfg(not(target_arch = "wasm32"))]
            last_ui_upload_mode: UiUploadMode::None,
            #[cfg(not(target_arch = "wasm32"))]
            last_ui_upload_bytes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            supported_present_modes,
            backend_name,
            adapter_kind,
            adapter_info: info,
            pipeline_cache_supported,
            pipeline_cache_os_managed,
            pipeline_cache_loaded_bytes,
            pipeline_cache,
            ui_views,
            ui_view_surfaces: Vec::new(),
            #[cfg(test)]
            ui_view_updates: 0,
            surface,
            #[cfg(not(target_arch = "wasm32"))]
            offscreen_output,
            #[cfg(not(target_arch = "wasm32"))]
            offscreen_ready: false,
            #[cfg(not(target_arch = "wasm32"))]
            instance,
            #[cfg(not(target_arch = "wasm32"))]
            adapter,
            device,
            queue,
            config,
            scene_ldr,
            scene_hdr,
            scene_srgb: None,
            scene_builder,
            oit: None,
            shadow_pipeline,
            shadow_depth_only_pipeline,
            shadow_clear_pipeline,
            soft_depth_geometry_passes: 0,
            soft_depth_blit_passes: 0,
            depth_only_shadow_draws: 0,
            #[cfg(test)]
            force_soft_depth_geometry_pass: false,
            #[cfg(test)]
            force_full_shadow_pipeline: false,
            overlay_pipeline,
            debug_depth_pipeline,
            particle_buffer,
            particle_capacity,
            particle_count: 0,
            effects_receipts: [0; 3],
            decal_receiver_visits: 0,
            particle_culled: 0,
            particle_hidden: 0,
            particle_batch_count: 0,
            trail_buffer,
            trail_capacity,
            trail_statistics: Default::default(),
            trail_vertex_count: 0,
            trail_batch_count: 0,
            white_sprite,
            lighting2d_buffer,
            lighting2d_counts: [0; 3],
            lighting2d_uploaded: None,
            #[cfg(test)]
            lighting2d_uploads: 0,
            sprite_buffer,
            sprite_capacity,
            sprite_count: 0,
            sprite_batch_count: 0,
            sprite_visibility: Default::default(),
            sprite_batches: Arc::new(engine_model::SpriteBatches2d::default()),
            sprite_batches_revision: 0,
            empty_sprite_batches: Arc::new(engine_model::SpriteBatches2d::default()),
            interpolated_sprite_batches: Arc::new(engine_model::SpriteBatches2d::default()),
            validated_sprite_batch_pair: None,
            static_sprite_batch_cache: StaticSpriteBatchCache::default(),
            static_particle_cache: StaticParticleCache::default(),
            large_sprite_chunk_hashes: Vec::new(),
            sprite_buffer_write_gen: 0,
            particle_buffer_write_gen: 0,
            textures_generation: 0,
            #[cfg(test)]
            sprite_buffer_uploads: 0,
            #[cfg(test)]
            particle_buffer_uploads: 0,
            #[cfg(test)]
            queue_submits: 0,
            post_passes,
            render_cache,
            hdr_supported,
            hdr_filterable,
            view_formats_supported,
            bc_textures_supported,
            etc2_textures_supported,
            active_hdr: hdr_supported,
            active_accumulation: if hdr_supported {
                post::Accumulation::Rgba16Float
            } else {
                post::Accumulation::Rgba8Unorm
            },
            grade: None,
            active_view_size: [width, height],
            drawing_views: false,
            post_pass_count: 0,
            direct_swapchain_composed: false,
            outline_frame: outline::Frame::default(),
            outline_pass_count: 0,
            outline_params: None,
            pixel_ortho: false,
            view_receipts: Vec::new(),
            presentation_time: 0.,
            camera_buffer,
            camera_uniforms_uploaded: None,
            #[cfg(all(test, not(target_arch = "wasm32")))]
            camera_uniform_uploads: 0,
            camera_layout,
            camera_group,
            secondary_camera_uniforms: Vec::new(),
            active_camera_slot: 0,
            shadow_group,
            shadow_depth_texture,
            shadow_depth,
            local_shadow_depth_texture,
            local_shadow_depth,
            shadow_depth_dirty: true,
            local_shadow_depth_dirty: true,
            local_shadow_uniforms: Vec::new(),
            local_shadow_uniforms_uploaded: Vec::new(),
            far_shadow_uniforms: None,
            far_shadow_uniforms_uploaded: None,
            shadow_sampler,
            shadow_alloc: stability::ShadowAlloc::default(),
            shadow_settings: None,
            snap_receipt: stability::SnapReceipt::default(),
            pixel_sprite_receipt: pixel_sprites::Receipt::default(),
            dither_skipped: 0,
            local_shadow_faces: 0,
            main_culled_draws: 0,
            main_culled_instances: 0,
            sprite_culled_quads: 0,
            culled_decals: 0,
            culled_trails: 0,
            culled_particles: 0,
            opaque_front_to_back_draws: 0,
            shadow_culled_draws: 0,
            shadow_culled_instances: 0,
            local_shadow_culled_draws: 0,
            local_shadow_culled_instances: 0,
            anisotropy_clamp,
            mesh_instance_count: 0,
            mesh_batch_count: 0,
            lod_culled: 0,
            mesh_lod_receipts: Vec::new(),
            skin_layout,
            skin_pool,
            morph_gpu,
            skin_draws: 0,
            toon_row_clamped: std::cell::Cell::new(0),
            skin_vertices: 0,
            skin_palettes_uploaded: 0,
            skin_palettes_skipped_unchanged: 0,
            skin_palettes_skipped_culled: 0,
            skin_bytes_uploaded: 0,
            total_skin_palettes_uploaded: 0,
            total_skin_palettes_skipped_unchanged: 0,
            total_skin_palettes_skipped_culled: 0,
            total_skin_bytes_uploaded: 0,
            texture_layout,
            soft_layout,
            environment_sampler,
            view_texture_sampler,
            environment_receipts: diagnostics::EnvironmentDraws::default(),
            white_texture,
            brdf_lut_view,
            brdf_lut_sampler,
            material_layout,
            shadow_layout,
            programs: Rc::new(RefCell::new(program_gpu::Cache::default())),
            materials: material_cache::MaterialTable::default(),
            retired_materials: material_cache::RetiredPool::default(),
            surface_cache: FastMap::default(),
            cpu_staging: staging::Pool::default(),
            particle_scratch: particle_scratch::Pool::default(),
            view_containers: ViewContainers::default(),
            scene_bvh: bvh::SceneBvh::default(),
            gpu_cull_caps,
            gpu_cull,
            hi_z,
            z_prepass: z_prepass::ZPrepassState::default(),
            tiled_lighting_caps,
            tiled_culler: None,
            tiled_shadow_layout: None,
            tiled_shadow_group: None,
            tiled_shadow_group_sync: (0, 0),
            tiled_shadow_group_generation: 0,
            tiled_mesh_ldr: None,
            tiled_mesh_hdr: None,
            tiled_mesh_srgb: None,
            tiled_mesh_msaa_ldr: None,
            tiled_mesh_msaa_hdr: None,
            tiled_oit_mesh: None,
            opaque_bundles: render_bundle::OpaqueBundleCache::default(),
            surface_generation: 0,
            shadow_group_generation: 0,
            instance_buffer_generation: 1,
            instance_data_revision: 0,
            opaque_instance_data_revision: 0,
            static_opaque_instance_data_revision: 0,
            static_promotion_revision: 0,
            dynamic_opaque_instance_data_revision: 0,
            retained_scene: retained_scene::RetainedScene::default(),
            skin_pool_generation: 0,
            morph_pool_generation: 0,
            morph_data_revision: 0,
            geometry_generation: 0,
            material_alpha_test_generation: 0,
            instance_set_generation: 0,
            next_static_buffer_id: 0,
            prepared_transforms: Vec::new(),
            prepared_transforms_key: None,
            frame_prep: FramePrep::default(),
            shadow_cache: ShadowMapCache::new(static_shadow_copy_supported),
            frame_lights: None,
            material_binding_creations: 0,
            material_binding_reuses: 0,
            material_uniform_upload_bytes: 0,
            copied_view_entities: 0,
            textures: AssetMap::new(),
            view_textures: Vec::new(),
            instance_buffer,
            instance_capacity,
            instance_upload_cache: UploadCache::default(),
            particle_upload_cache: UploadCache::default(),
            sprite_upload_cache: UploadCache::default(),
            trail_upload_cache: UploadCache::default(),
            line_upload_cache: UploadCache::default(),
            instance_tables: BTreeMap::new(),
            instance_sets: BTreeMap::new(),
            instance_set_receipts: Vec::new(),
            burst_receipts: Vec::new(),
            vat_pipeline: None,
            vat_shadow_cameras: None,
            vat_atlases: BTreeMap::new(),
            vat_instance_pool: Vec::new(),
            vat_instance_scratch: Vec::new(),
            vat_prepared_draws: Vec::new(),
            vat_shadow_bounds: None,
            vat_shadow_revision: 0,
            vat_shadow_cached_revision: 0,
            vat_shadow_last_hash: 0,
            vat_last_draws: 0,
            vat_last_instances: 0,
            vat_last_shadow_draws: 0,
            vat_last_shadow_instances: 0,
            presentation_tick: 0,
            presentation_fraction: 0.,
            burst_scale: 1.,
            instance_set_uploads: 0,
            line_buffer,
            cube,
            sphere,
            curved,
            assets: AssetMap::new(),
            terrain_meshes: AssetMap::new(),
            procedural_meshes: AssetMap::new(),
            gpu_particles_supported,
            gpu_particles: Rc::new(RefCell::new(gpu_particles::State::default())),
            gpu_particle_receipts: Vec::new(),
            gpu_particles_population: String::new(),
            terrain_active: BTreeSet::new(),
            terrain_receipts: Vec::new(),
            terrain_hashes: Default::default(),
            morph_pool: Vec::new(),
            morph_uploads: 0,
            morph_vertices: 0,
            cpu_morph_vertices: 0,
            camera: Camera::default(),
            camera_revision: 1,
            last_camera_bits: camera_bits(&Camera::default()),
            snapping_primary: true,
            render_camera: Camera::default(),
            view_projection: Mat4::IDENTITY,
            capabilities,
            selected: String::new(),
            fault,
            lost,
            pipeline_prepares: 0,
            frame_count: 0,
            pending_upload: None,
            light_count: 0,
            max_dimension,
            shadow_size,
            grid: true,
            gizmos: true,
            clear_color: [0.04, 0.055, 0.08],
            shadows: true,
            light_direction: Vec3::new(-0.5, 0.8, 0.35).normalize(),
            light_color: Vec3::new(4.8, 4.5, 4.1),
            ambient: Vec3::new(0.25, 0.3, 0.38),
            exposure: 1.0,
            fog_color: Vec3::new(0.08, 0.12, 0.18),
            fog_density: 0.003,
            fog_height_falloff: 0.0,
            fog_base_height: 0.0,
            fog_sun_scatter: 0.0,
            fog_start_distance: 0.0,
            ibl_specular: 0.0,
            hemisphere_ambient: 0.0,
            specular_aa: 0.0,
            contact_shadow: 0.0,
            edge_glow: 0.0,
            moldpack_wind: moldpack::MoldPackWindParams::default(),
            sky_settings: engine_model::SkySettings::default(),
            sky_pass,
            resource_limits: engine_model::ResourceLimits::default(),
            texture_lru_clock: 1,
            texture_lru_evictions: 0,
            gpu_profiler,
            dynamic_resolution,
            material_cache_surgical_invalidations: 0,
            material_cache_retained_on_update: 0,
            shader_cache: crate::shader_cache::ShaderModuleCache::default(),
            gpu_mipmaps,
            gpu_ibl,
            ibl_prefilters_executed: 0,
            gpu_ibl_prefilters: 0,
            cpu_ibl_prefilters: 0,
            gpu_pre_skinning,
            pre_skinned_slices: FastMap::default(),
            material_table,
            material_table_flushed_dirty_this_frame: false,
            bindless_textures,
            specialized_pipelines: pipelines::SpecializedMeshPipelines::default(),
            #[cfg(not(target_arch = "wasm32"))]
            bindless_pipelines: pipelines::BindlessMaterialPipelines::default(),
            mega_buffer,
        };
        result.update_camera();
        Ok(result)
    }
}
