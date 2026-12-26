//! Previous-frame conservative Hi-Z max-depth pyramid (`R32Float`) for GPU occlusion culling.
//! Gracefully no-ops on WebGL2 or constrained adapters lacking compute / storage-texture support.
use super::gpu_cull::GpuCullCapabilities;
use bytemuck::{Pod, Zeroable};
use glam::Mat4;
use wgpu::util::DeviceExt;

pub(super) const HIZ_DOWNSAMPLE_WGSL: &str = include_str!("hiz_downsample.wgsl");
pub(super) const SPD_HIZ_WGSL: &str = include_str!("spd_hiz.wgsl");

/// Uniform payload consumed by `spd_hiz.wgsl` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct SpdParams {
    src_dim: [u32; 2],
    dst1_dim: [u32; 2],
    dst2_dim: [u32; 2],
    dst3_dim: [u32; 2],
    dst4_dim: [u32; 2],
    active_mips: u32,
    _pad: u32,
}

const _: () = assert!(std::mem::size_of::<SpdParams>() == 48);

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
    spd_layout: Option<wgpu::BindGroupLayout>,
    copy_pipeline: wgpu::ComputePipeline,
    copy_msaa_pipeline: wgpu::ComputePipeline,
    downsample_pipeline: wgpu::ComputePipeline,
    spd_pipeline: Option<wgpu::ComputePipeline>,
}

impl HiZPipelines {
    fn spd_supported(limits: &wgpu::Limits) -> bool {
        limits.max_storage_textures_per_shader_stage >= 4
            && limits.max_compute_invocations_per_workgroup >= 256
            && limits.max_compute_workgroup_size_x >= 16
            && limits.max_compute_workgroup_size_y >= 16
    }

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
        let (spd_layout, spd_pipeline) = if Self::spd_supported(&device.limits()) {
            let spd_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Hi-Z SPD single-pass LDS max-depth downsample"),
                source: wgpu::ShaderSource::Wgsl(SPD_HIZ_WGSL.into()),
            });
            let dst_slot = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: wgpu::TextureFormat::R32Float,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Hi-Z SPD 4-mip downsample layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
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
                    dst_slot(2),
                    dst_slot(3),
                    dst_slot(4),
                    dst_slot(5),
                ],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Hi-Z SPD 4-mip pipeline layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Hi-Z SPD 4-mip downsample pipeline"),
                layout: Some(&pl),
                module: &spd_shader,
                entry_point: Some("spd_downsample_4mips"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });
            (Some(layout), Some(pipe))
        } else {
            (None, None)
        };
        Self {
            depth_copy_layout,
            depth_copy_msaa_layout,
            mip_downsample_layout,
            spd_layout,
            copy_pipeline,
            copy_msaa_pipeline,
            downsample_pipeline,
            spd_pipeline,
        }
    }
}

struct SpdBatch {
    _params_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    workgroups: [u32; 2],
}

struct HiZTextures {
    size: [u32; 2],
    mip_count: u32,
    #[cfg_attr(not(test), allow(dead_code))]
    texture: wgpu::Texture,
    full_view: wgpu::TextureView,
    mip0_view: wgpu::TextureView,
    downsample_bind_groups: Vec<wgpu::BindGroup>,
    _spd_dummy: Option<wgpu::Texture>,
    spd_batches: Vec<SpdBatch>,
}

impl HiZTextures {
    fn new(
        device: &wgpu::Device,
        mip_downsample_layout: &wgpu::BindGroupLayout,
        spd_layout: Option<&wgpu::BindGroupLayout>,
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
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | if cfg!(test) {
                    wgpu::TextureUsages::COPY_SRC
                } else {
                    wgpu::TextureUsages::empty()
                },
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
        let mut mip_dims = Vec::with_capacity(mip_count as usize);
        let mut cur_w = size[0];
        let mut cur_h = size[1];
        for _ in 0..mip_count {
            mip_dims.push([cur_w, cur_h]);
            cur_w = (cur_w >> 1).max(1);
            cur_h = (cur_h >> 1).max(1);
        }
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
        let (spd_dummy, spd_batches) = if let Some(spd_layout) = spd_layout
            && mip_count > 1
        {
            let dummy = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Hi-Z SPD unused mip dummy"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            let dummy_view = dummy.create_view(&Default::default());
            let mut batches = Vec::with_capacity((mip_count - 1).div_ceil(4) as usize);
            let mut src_level = 0usize;
            while src_level + 1 < mip_count as usize {
                let remaining = (mip_count as usize) - 1 - src_level;
                let active_mips = remaining.min(4) as u32;
                let dst_dim = |offset: usize| {
                    if src_level + offset < mip_dims.len() {
                        mip_dims[src_level + offset]
                    } else {
                        [1, 1]
                    }
                };
                let dst_view = |offset: usize| {
                    if src_level + offset < mip_views.len() {
                        &mip_views[src_level + offset]
                    } else {
                        &dummy_view
                    }
                };
                let dst1_dim = dst_dim(1);
                let params = SpdParams {
                    src_dim: mip_dims[src_level],
                    dst1_dim,
                    dst2_dim: dst_dim(2),
                    dst3_dim: dst_dim(3),
                    dst4_dim: dst_dim(4),
                    active_mips,
                    _pad: 0,
                };
                let params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Hi-Z SPD batch params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Hi-Z SPD 4-mip batch bind group"),
                    layout: spd_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: params_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&mip_views[src_level]),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(dst_view(1)),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(dst_view(2)),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(dst_view(3)),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::TextureView(dst_view(4)),
                        },
                    ],
                });
                batches.push(SpdBatch {
                    _params_buffer: params_buffer,
                    bind_group,
                    workgroups: [dst1_dim[0].div_ceil(16), dst1_dim[1].div_ceil(16)],
                });
                src_level += active_mips as usize;
            }
            (Some(dummy), batches)
        } else {
            (None, Vec::new())
        };
        let mip0_view = mip_views
            .into_iter()
            .next()
            .expect("Hi-Z pyramid has at least mip 0");
        Self {
            size,
            mip_count,
            texture,
            full_view,
            mip0_view,
            downsample_bind_groups,
            _spd_dummy: spd_dummy,
            spd_batches,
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
    spd_active: bool,
    last_dispatches: u32,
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
            spd_active: false,
            last_dispatches: 0,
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

    #[inline]
    pub(super) fn spd_active(&self) -> bool {
        self.enabled() && self.spd_active
    }

    #[inline]
    pub(super) fn last_dispatches(&self) -> u32 {
        self.last_dispatches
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
                pipelines.spd_layout.as_ref(),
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
        let mut dispatches = 1u32;
        let used_spd = pipelines.spd_pipeline.is_some() && !pyramid.spd_batches.is_empty();
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Hi-Z conservative max-depth pyramid build"),
                timestamp_writes: None,
            });
            pass.set_pipeline(copy_pipeline);
            pass.set_bind_group(0, &copy_bg, &[]);
            pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);

            if let Some(spd_pipeline) = pipelines.spd_pipeline.as_ref()
                && !pyramid.spd_batches.is_empty()
            {
                pass.set_pipeline(spd_pipeline);
                for batch in &pyramid.spd_batches {
                    pass.set_bind_group(0, &batch.bind_group, &[]);
                    pass.dispatch_workgroups(batch.workgroups[0], batch.workgroups[1], 1);
                    dispatches = dispatches.saturating_add(1);
                }
            } else {
                pass.set_pipeline(&pipelines.downsample_pipeline);
                let mut mip_w = size[0];
                let mut mip_h = size[1];
                for bg in &pyramid.downsample_bind_groups {
                    mip_w = (mip_w >> 1).max(1);
                    mip_h = (mip_h >> 1).max(1);
                    pass.set_bind_group(0, bg, &[]);
                    pass.dispatch_workgroups(mip_w.div_ceil(8), mip_h.div_ceil(8), 1);
                    dispatches = dispatches.saturating_add(1);
                }
            }
        }
        self.prev_view_proj = view_projection;
        self.pyramid_ready = true;
        self.spd_active = used_spd;
        self.last_dispatches = dispatches;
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
    fn spd_hiz_wgsl_validates_with_strict_naga_caps() {
        let module = naga::front::wgsl::parse_str(SPD_HIZ_WGSL).unwrap_or_else(|err| {
            panic!(
                "spd_hiz.wgsl parse failed:\n{}",
                err.emit_to_string(SPD_HIZ_WGSL)
            )
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("spd_hiz.wgsl must pass strict WebGPU validation");
        assert_eq!(module.entry_points.len(), 1);
        assert_eq!(module.entry_points[0].name, "spd_downsample_4mips");
    }

    #[test]
    fn hi_z_mip_count_handles_power_of_two_and_odd_dimensions() {
        assert_eq!(mip_count_for_size(1, 1), 1);
        assert_eq!(mip_count_for_size(2, 2), 2);
        assert_eq!(mip_count_for_size(128, 128), 8);
        assert_eq!(mip_count_for_size(127, 95), 7);
        assert_eq!(mip_count_for_size(1920, 1080), 11);
    }

    #[cfg(feature = "native")]
    #[test]
    fn hi_z_spd_matches_single_level_downsample_exactly_on_even_and_odd_sizes() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
        else {
            return;
        };
        let Ok((device, queue)) = pollster::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("Hi-Z SPD parity test device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::defaults()
                    .using_resolution(adapter.limits())
                    .using_alignment(adapter.limits()),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }),
        ) else {
            return;
        };

        let read_all_mips =
            |tex: &wgpu::Texture, size: [u32; 2], mip_count: u32| -> Vec<Vec<f32>> {
                let mut mips = Vec::with_capacity(mip_count as usize);
                let mut w = size[0];
                let mut h = size[1];
                for level in 0..mip_count {
                    let row_bytes = (w * 4).div_ceil(256) * 256;
                    let buf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Hi-Z mip readback"),
                        size: u64::from(row_bytes * h),
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    });
                    let mut enc = device.create_command_encoder(&Default::default());
                    enc.copy_texture_to_buffer(
                        wgpu::TexelCopyTextureInfo {
                            texture: tex,
                            mip_level: level,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyBufferInfo {
                            buffer: &buf,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(row_bytes),
                                rows_per_image: Some(h),
                            },
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                    queue.submit(Some(enc.finish()));
                    let slice = buf.slice(..);
                    let (tx, rx) = std::sync::mpsc::channel();
                    slice.map_async(wgpu::MapMode::Read, move |r| {
                        let _ = tx.send(r);
                    });
                    let _ = device.poll(wgpu::PollType::wait_indefinitely());
                    rx.recv().unwrap().unwrap();
                    let mapped = slice.get_mapped_range().unwrap();
                    let mut out = Vec::with_capacity((w * h) as usize);
                    for y in 0..h {
                        let start = (y * row_bytes) as usize;
                        let row: &[f32] =
                            bytemuck::cast_slice(&mapped[start..start + (w * 4) as usize]);
                        out.extend_from_slice(row);
                    }
                    drop(mapped);
                    buf.unmap();
                    mips.push(out);
                    w = (w >> 1).max(1);
                    h = (h >> 1).max(1);
                }
                mips
            };

        let pipelines = HiZPipelines::new(&device, None);
        assert!(
            pipelines.spd_pipeline.is_some(),
            "native adapter with WebGPU defaults must enable SPD Hi-Z"
        );

        for size in [[128u32, 128], [127, 95], [193, 109], [33, 17]] {
            let mip_count = mip_count_for_size(size[0], size[1]);
            // Fill hardware Depth24Plus with a deterministic high-frequency pseudo-random pattern.
            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("SPD test depth"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth24Plus,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let depth_view = depth_tex.create_view(&Default::default());
            let fill_wgsl = r#"
                @vertex fn vs(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
                    let pts = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                    return vec4<f32>(pts[idx], 0.0, 1.0);
                }
                @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @builtin(frag_depth) f32 {
                    let p = floor(pos.xy);
                    let h = fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453);
                    return clamp(0.05 + h * 0.9, 0.01, 0.99);
                }
            "#;
            let fill_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("SPD depth fill"),
                source: wgpu::ShaderSource::Wgsl(fill_wgsl.into()),
            });
            let fill_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[],
                immediate_size: 0,
            });
            let fill_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&fill_pl),
                vertex: wgpu::VertexState {
                    module: &fill_mod,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &fill_mod,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth24Plus,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });

            // Build reference pyramid via serial single-level downsample_mip.
            let ref_tex = HiZTextures::new(&device, &pipelines.mip_downsample_layout, None, size);
            // Build SPD pyramid via 4-mip LDS batches.
            let spd_tex = HiZTextures::new(
                &device,
                &pipelines.mip_downsample_layout,
                pipelines.spd_layout.as_ref(),
                size,
            );
            assert_eq!(
                spd_tex.spd_batches.len(),
                (mip_count - 1).div_ceil(4) as usize,
                "SPD must compress {mip_count} mips into ceil((m-1)/4) batches for {size:?}"
            );

            let ref_copy_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipelines.depth_copy_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&depth_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&ref_tex.mip0_view),
                    },
                ],
            });
            let spd_copy_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipelines.depth_copy_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&depth_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&spd_tex.mip0_view),
                    },
                ],
            });

            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Fill depth for SPD parity"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                rpass.set_pipeline(&fill_pipe);
                rpass.draw(0..3, 0..1);
            }
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                // Reference serial downsample.
                pass.set_pipeline(&pipelines.copy_pipeline);
                pass.set_bind_group(0, &ref_copy_bg, &[]);
                pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);
                pass.set_pipeline(&pipelines.downsample_pipeline);
                let mut mw = size[0];
                let mut mh = size[1];
                for bg in &ref_tex.downsample_bind_groups {
                    mw = (mw >> 1).max(1);
                    mh = (mh >> 1).max(1);
                    pass.set_bind_group(0, bg, &[]);
                    pass.dispatch_workgroups(mw.div_ceil(8), mh.div_ceil(8), 1);
                }

                // SPD 4-mip LDS downsample.
                pass.set_pipeline(&pipelines.copy_pipeline);
                pass.set_bind_group(0, &spd_copy_bg, &[]);
                pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);
                pass.set_pipeline(pipelines.spd_pipeline.as_ref().unwrap());
                for batch in &spd_tex.spd_batches {
                    pass.set_bind_group(0, &batch.bind_group, &[]);
                    pass.dispatch_workgroups(batch.workgroups[0], batch.workgroups[1], 1);
                }
            }
            queue.submit(Some(encoder.finish()));

            let ref_mips = read_all_mips(&ref_tex.texture, size, mip_count);
            let spd_mips = read_all_mips(&spd_tex.texture, size, mip_count);
            for level in 0..mip_count as usize {
                assert_eq!(
                    spd_mips[level], ref_mips[level],
                    "SPD Hi-Z mip {level} for {size:?} must match serial max(d) downsample bit-for-bit"
                );
            }
        }
    }
}
