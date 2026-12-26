//! Previous-frame conservative Hi-Z max-depth pyramid (`R32Float`) for GPU occlusion culling.
//! Gracefully no-ops on WebGL2 or constrained adapters lacking compute / storage-texture support.
use super::gpu_cull::GpuCullCapabilities;
use glam::Mat4;

pub(super) const HIZ_DOWNSAMPLE_WGSL: &str = include_str!("hiz_downsample.wgsl");

/// Conservative depth bias added to sampled Hi-Z max depth before culling an AABB so
/// visible geometry never self-occludes under 24-bit depth quantization.
pub(super) const HIZ_DEPTH_EPSILON: f32 = 1e-5;

/// Compute the full mip chain length down to `1x1` for a 2D texture of `(width, height)`.
#[inline]
pub(super) fn mip_count_for_size(width: u32, height: u32) -> u32 {
    let max_dim = width.max(height).max(1);
    u32::BITS - max_dim.leading_zeros()
}

/// Active previous-frame Hi-Z pyramid resources handed to `GpuCuller::prepare_view`.
pub(super) struct HiZCullBinding<'a> {
    pub(super) pyramid_view: &'a wgpu::TextureView,
    pub(super) view_generation: u64,
    pub(super) frame_generation: u64,
    pub(super) prev_view_proj: Mat4,
    pub(super) size: [u32; 2],
    pub(super) mip_count: u32,
}

struct HiZPipelines {
    depth_copy_layout: wgpu::BindGroupLayout,
    depth_copy_msaa_layout: wgpu::BindGroupLayout,
    mip_downsample_layout: wgpu::BindGroupLayout,
    copy_pipeline: wgpu::ComputePipeline,
    copy_msaa_pipeline: wgpu::ComputePipeline,
    downsample_pipeline: wgpu::ComputePipeline,
}

impl HiZPipelines {
    fn new(device: &wgpu::Device, pipeline_cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Hi-Z conservative max-depth downsample"),
            source: wgpu::ShaderSource::Wgsl(HIZ_DOWNSAMPLE_WGSL.into()),
        });
        let dst_storage_entry = wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::R32Float,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let depth_copy_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Hi-Z mip 0 depth copy layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                dst_storage_entry,
            ],
        });
        let depth_copy_msaa_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Hi-Z mip 0 MSAA 4x depth copy layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: true,
                        },
                        count: None,
                    },
                    dst_storage_entry,
                ],
            });
        let mip_downsample_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Hi-Z mip downsample layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    dst_storage_entry,
                ],
            });
        let copy_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Hi-Z mip 0 depth copy pipeline layout"),
            bind_group_layouts: &[Some(&depth_copy_layout)],
            immediate_size: 0,
        });
        let copy_msaa_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Hi-Z mip 0 MSAA 4x depth copy pipeline layout"),
                bind_group_layouts: &[Some(&depth_copy_msaa_layout)],
                immediate_size: 0,
            });
        let downsample_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Hi-Z mip downsample pipeline layout"),
                bind_group_layouts: &[Some(&mip_downsample_layout)],
                immediate_size: 0,
            });
        let copy_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Hi-Z copy depth to mip 0"),
            layout: Some(&copy_pipeline_layout),
            module: &shader,
            entry_point: Some("copy_depth_mip0"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let copy_msaa_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Hi-Z copy MSAA 4x depth to mip 0"),
            layout: Some(&copy_msaa_pipeline_layout),
            module: &shader,
            entry_point: Some("copy_depth_mip0_msaa"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let downsample_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Hi-Z conservative max-depth mip downsample"),
                layout: Some(&downsample_pipeline_layout),
                module: &shader,
                entry_point: Some("downsample_mip"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });
        Self {
            depth_copy_layout,
            depth_copy_msaa_layout,
            mip_downsample_layout,
            copy_pipeline,
            copy_msaa_pipeline,
            downsample_pipeline,
        }
    }
}

struct HiZTextures {
    size: [u32; 2],
    mip_count: u32,
    _texture: wgpu::Texture,
    full_view: wgpu::TextureView,
    mip0_view: wgpu::TextureView,
    downsample_bind_groups: Vec<wgpu::BindGroup>,
}

impl HiZTextures {
    fn new(
        device: &wgpu::Device,
        mip_downsample_layout: &wgpu::BindGroupLayout,
        size: [u32; 2],
    ) -> Self {
        let mip_count = mip_count_for_size(size[0], size[1]);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Hi-Z R32Float max-depth pyramid"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let full_view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("Hi-Z full mip pyramid view"),
            base_mip_level: 0,
            mip_level_count: Some(mip_count),
            ..Default::default()
        });
        let mip_views: Vec<wgpu::TextureView> = (0..mip_count)
            .map(|level| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("Hi-Z single mip view"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let mut downsample_bind_groups = Vec::with_capacity(mip_count.saturating_sub(1) as usize);
        for level in 1..mip_count as usize {
            downsample_bind_groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Hi-Z mip downsample bind group"),
                layout: mip_downsample_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&mip_views[level - 1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&mip_views[level]),
                    },
                ],
            }));
        }
        let mip0_view = mip_views
            .into_iter()
            .next()
            .expect("Hi-Z pyramid has at least mip 0");
        Self {
            size,
            mip_count,
            _texture: texture,
            full_view,
            mip0_view,
            downsample_bind_groups,
        }
    }
}

/// Persistent previous-frame Hi-Z pyramid controller owned by `SceneRenderer`.
pub(super) struct HiZPyramid {
    supported: bool,
    enabled: bool,
    pipelines: Option<HiZPipelines>,
    pipeline_cache: Option<wgpu::PipelineCache>,
    pyramid: Option<HiZTextures>,
    pyramid_generation: u64,
    frame_generation: u64,
    pyramid_ready: bool,
    prev_view_proj: Mat4,
    frames_built: u64,
}

impl HiZPyramid {
    pub(super) fn detect_supported(
        gpu_cull_caps: &GpuCullCapabilities,
        device_limits: &wgpu::Limits,
    ) -> bool {
        gpu_cull_caps.supported
            && device_limits.max_storage_textures_per_shader_stage >= 1
            && device_limits.max_compute_workgroup_size_y >= 8
    }

    pub(super) fn new(supported: bool) -> Self {
        Self {
            supported,
            enabled: false,
            pipelines: None,
            pipeline_cache: None,
            pyramid: None,
            pyramid_generation: 0,
            frame_generation: 0,
            pyramid_ready: false,
            prev_view_proj: Mat4::IDENTITY,
            frames_built: 0,
        }
    }

    pub(super) fn set_pipeline_cache(&mut self, cache: Option<wgpu::PipelineCache>) {
        self.pipeline_cache = cache;
    }

    #[inline]
    pub(super) fn supported(&self) -> bool {
        self.supported
    }

    #[inline]
    pub(super) fn enabled(&self) -> bool {
        self.supported && self.enabled
    }

    pub(super) fn set_enabled(&mut self, enabled: bool) -> bool {
        let effective = self.supported && enabled;
        if self.enabled == effective {
            return false;
        }
        self.enabled = effective;
        if !effective {
            self.pyramid_ready = false;
        }
        true
    }

    #[inline]
    pub(super) fn invalidate(&mut self) {
        self.pyramid_ready = false;
    }

    #[inline]
    pub(super) fn pyramid_mips(&self) -> u32 {
        self.pyramid.as_ref().map_or(0, |tex| tex.mip_count)
    }

    #[inline]
    pub(super) fn pyramid_ready(&self) -> bool {
        self.enabled() && self.pyramid_ready
    }

    #[inline]
    pub(super) fn frames_built(&self) -> u64 {
        self.frames_built
    }

    /// Return previous-frame Hi-Z pyramid binding when enabled, built, and matching `target_size`.
    pub(super) fn cull_binding(&self, target_size: [u32; 2]) -> Option<HiZCullBinding<'_>> {
        if !self.enabled() || !self.pyramid_ready {
            return None;
        }
        let pyramid = self.pyramid.as_ref()?;
        if pyramid.size != target_size {
            return None;
        }
        Some(HiZCullBinding {
            pyramid_view: &pyramid.full_view,
            view_generation: self.pyramid_generation,
            frame_generation: self.frame_generation,
            prev_view_proj: self.prev_view_proj,
            size: pyramid.size,
            mip_count: pyramid.mip_count,
        })
    }

    /// Build the conservative `R32Float` max-depth Hi-Z pyramid from the primary view's
    /// completed 1x or 4x MSAA hardware depth texture so the next frame's GPU cull pass can occlude-cull.
    pub(super) fn build(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth_view: &wgpu::TextureView,
        multisampled: bool,
        size: [u32; 2],
        view_projection: Mat4,
    ) {
        if !self.enabled() || size[0] == 0 || size[1] == 0 {
            return;
        }
        if !view_projection
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite())
        {
            self.pyramid_ready = false;
            return;
        }
        let pipeline_cache = self.pipeline_cache.as_ref();
        let pipelines = self
            .pipelines
            .get_or_insert_with(|| HiZPipelines::new(device, pipeline_cache));
        let needs_alloc = self.pyramid.as_ref().is_none_or(|tex| tex.size != size);
        if needs_alloc {
            self.pyramid = Some(HiZTextures::new(
                device,
                &pipelines.mip_downsample_layout,
                size,
            ));
            self.pyramid_generation = self.pyramid_generation.wrapping_add(1);
        }
        let pyramid = self.pyramid.as_ref().expect("Hi-Z pyramid allocated");
        let (copy_bg, copy_pipeline) = if multisampled {
            (
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Hi-Z mip 0 MSAA 4x depth copy bind group"),
                    layout: &pipelines.depth_copy_msaa_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&pyramid.mip0_view),
                        },
                    ],
                }),
                &pipelines.copy_msaa_pipeline,
            )
        } else {
            (
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Hi-Z mip 0 depth copy bind group"),
                    layout: &pipelines.depth_copy_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&pyramid.mip0_view),
                        },
                    ],
                }),
                &pipelines.copy_pipeline,
            )
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Hi-Z conservative max-depth pyramid build"),
                timestamp_writes: None,
            });
            pass.set_pipeline(copy_pipeline);
            pass.set_bind_group(0, &copy_bg, &[]);
            pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);

            pass.set_pipeline(&pipelines.downsample_pipeline);
            let mut mip_w = size[0];
            let mut mip_h = size[1];
            for bg in &pyramid.downsample_bind_groups {
                mip_w = (mip_w >> 1).max(1);
                mip_h = (mip_h >> 1).max(1);
                pass.set_bind_group(0, bg, &[]);
                pass.dispatch_workgroups(mip_w.div_ceil(8), mip_h.div_ceil(8), 1);
            }
        }
        self.prev_view_proj = view_projection;
        self.pyramid_ready = true;
        self.frames_built = self.frames_built.saturating_add(1);
        self.frame_generation = self.frame_generation.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hi_z_downsample_wgsl_validates_with_strict_naga_caps() {
        let module = naga::front::wgsl::parse_str(HIZ_DOWNSAMPLE_WGSL)
            .expect("hiz_downsample.wgsl must parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("hiz_downsample.wgsl must pass strict WebGPU validation");
        assert_eq!(module.entry_points.len(), 3);
        assert_eq!(module.entry_points[0].name, "copy_depth_mip0");
        assert_eq!(module.entry_points[1].name, "copy_depth_mip0_msaa");
        assert_eq!(module.entry_points[2].name, "downsample_mip");
    }

    #[test]
    fn hi_z_mip_count_handles_power_of_two_and_odd_dimensions() {
        assert_eq!(mip_count_for_size(1, 1), 1);
        assert_eq!(mip_count_for_size(2, 2), 2);
        assert_eq!(mip_count_for_size(128, 128), 8);
        assert_eq!(mip_count_for_size(127, 95), 7);
        assert_eq!(mip_count_for_size(1920, 1080), 11);
    }
}
