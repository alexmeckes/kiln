//! Bounded per-view targets and portable fullscreen passes. All textures belong
//! to presentation; allocation, composition and filtering never change a world.
use bytemuck::{Pod, Zeroable};
use engine_model::{HdrMode, PostProcessSettings, RenderPipeline};
use wgpu::util::DeviceExt;

pub(super) const MAX_TARGET_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

#[derive(Clone)]
pub(super) struct Target {
    pub size: [u32; 2],
    pub scene: wgpu::TextureView,
    pub depth: wgpu::TextureView,
    pub soft_depth: wgpu::TextureView,
    pub oit: Option<super::oit::Targets>,
    pub tone: wgpu::TextureView,
    pub antialiased: wgpu::TextureView,
    bloom_a: wgpu::TextureView,
    bloom_b: wgpu::TextureView,
}
impl Target {
    pub fn output(&self, fxaa: bool) -> &wgpu::TextureView {
        if fxaa { &self.antialiased } else { &self.tone }
    }
}
#[derive(Clone)]
pub(super) struct Prepared {
    pub key: String,
    pub config: RenderPipeline,
    pub hdr: bool,
    pub bytes: u64,
    pub primary: Target,
    pub views: Vec<Target>,
    composition: wgpu::TextureView,
}
pub(super) struct Cache {
    pub manual: RenderPipeline,
    pub prepared: Vec<Prepared>,
    pub active_key: String,
    pub generation: u64,
    pub pending_bytes: u64,
}
impl Cache {
    pub fn commit(&mut self, candidate: Prepared) {
        // Manual preview selection can be accepted before its first draw. A
        // later authored candidate must not evict that fallback if the host
        // cancels its scene admission. Keep active, manual and candidate at
        // most; all retained allocations participate in the staging budget.
        let manual_key = key(&self.manual, candidate.primary.size);
        self.prepared.retain(|value| {
            (value.key == self.active_key || value.key == manual_key) && value.key != candidate.key
        });
        self.prepared.push(candidate);
    }
}
pub(super) fn key(config: &RenderPipeline, size: [u32; 2]) -> String {
    serde_json::to_string(&(config, size)).expect("validated render configuration serializes")
}
pub(super) fn hdr_enabled(config: &RenderPipeline, supported: bool) -> Result<bool, String> {
    if config.transparency == engine_model::TransparencyMode::Weighted && !supported {
        return Err("Weighted transparency requires RGBA16Float rendering/blending; no silent sorting fallback".into());
    }
    match config.hdr {
        HdrMode::Required if !supported => Err(
            "This adapter cannot blend/render RGBA16Float; required HDR was not admitted".into(),
        ),
        HdrMode::Off => Ok(false),
        _ => Ok(supported),
    }
}
fn target_bytes([width, height]: [u32; 2], hdr: bool) -> u64 {
    let pixels = u64::from(width) * u64::from(height);
    let bloom_pixels = u64::from(width.div_ceil(2)) * u64::from(height.div_ceil(2));
    pixels * (if hdr { 8 } else { 4 } + 4 + 4 + 4 + 4) + bloom_pixels * if hdr { 16 } else { 8 }
}
pub(super) fn validate_allocation(
    config: &RenderPipeline,
    size: [u32; 2],
    hdr: bool,
    max_dimension: u32,
) -> Result<u64, String> {
    config.validate()?;
    let dimensions = std::iter::once(size).chain(config.views.iter().map(|v| v.size));
    // Composition blends decoded linear values in an sRGB target before final encoding.
    let mut bytes = u64::from(size[0]) * u64::from(size[1]) * 4;
    for dimensions in dimensions {
        if dimensions.iter().any(|v| *v == 0 || *v > max_dimension) {
            return Err("Render target exceeds the adapter's dimension limit".into());
        }
        bytes += target_bytes(dimensions, hdr);
        if config.transparency == engine_model::TransparencyMode::Weighted {
            bytes += u64::from(dimensions[0]) * u64::from(dimensions[1]) * 12;
        }
    }
    if bytes > MAX_TARGET_BYTES {
        return Err(format!(
            "Render targets need {bytes} bytes; active configuration limit is {MAX_TARGET_BYTES}"
        ));
    }
    Ok(bytes)
}
pub(super) fn texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}
fn target(device: &wgpu::Device, size: [u32; 2], hdr: bool, weighted: bool) -> Target {
    let format = if hdr {
        wgpu::TextureFormat::Rgba16Float
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let half = size.map(|v| v.div_ceil(2));
    Target {
        size,
        oit: weighted.then(|| super::oit::Targets::new(device, size)),
        scene: texture(device, size, format, "Linear scene accumulation"),
        depth: texture(device, size, wgpu::TextureFormat::Depth24Plus, "View depth"),
        soft_depth: texture(
            device,
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            "Packed opaque soft particle depth",
        ),
        tone: texture(device, size, DISPLAY_FORMAT, "Tone mapped view"),
        antialiased: texture(device, size, DISPLAY_FORMAT, "Antialiased view"),
        bloom_a: texture(device, half, format, "Bloom extraction/vertical blur"),
        bloom_b: texture(device, half, format, "Bloom horizontal blur"),
    }
}
pub(super) fn prepare(
    device: &wgpu::Device,
    config: RenderPipeline,
    size: [u32; 2],
    hdr: bool,
    max_dimension: u32,
) -> Result<Prepared, String> {
    let bytes = validate_allocation(&config, size, hdr, max_dimension)?;
    let weighted = config.transparency == engine_model::TransparencyMode::Weighted;
    let views = config
        .views
        .iter()
        .map(|view| target(device, view.size, hdr, weighted))
        .collect();
    Ok(Prepared {
        key: key(&config, size),
        primary: target(device, size, hdr, weighted),
        composition: texture(device, size, DISPLAY_FORMAT, "Linear-light composed views"),
        config,
        hdr,
        bytes,
        views,
    })
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Settings {
    tone: [f32; 4],
    tint: [f32; 4],
    bloom: [f32; 4],
    output: [f32; 4],
}
impl Settings {
    fn post(post: &PostProcessSettings, exposure: f32, hdr: bool) -> Self {
        Self {
            tone: [post.exposure * exposure, post.contrast, post.saturation, 0.],
            tint: [post.tint[0], post.tint[1], post.tint[2], 1.],
            bloom: [
                post.bloom.threshold,
                post.bloom.strength,
                post.bloom.radius,
                if post.bloom.enabled && hdr { 1. } else { 0. },
            ],
            output: [1., 0., 0., 0.],
        }
    }
}
pub(super) struct Passes {
    layout: wgpu::BindGroupLayout,
    tone: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    bloom_hdr: Option<[wgpu::RenderPipeline; 3]>,
    compose: wgpu::RenderPipeline,
    display: wgpu::RenderPipeline,
    encode_surface: bool,
}
impl Passes {
    pub fn new(device: &wgpu::Device, surface: wgpu::TextureFormat, hdr_supported: bool) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Portable fullscreen source/bloom/settings"),
            entries: &[
                texture_layout(0),
                texture_layout(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("HDR, bloom, tone mapping, FXAA and composition"),
            source: wgpu::ShaderSource::Wgsl(include_str!("fullscreen.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Fullscreen post pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |entry, format, blend| {
            pipeline(device, &pipeline_layout, &shader, entry, format, blend)
        };
        let bloom = |format| {
            [
                make("bloom_extract", format, false),
                make("bloom_horizontal", format, false),
                make("bloom_vertical", format, false),
            ]
        };
        Self {
            tone: make("tone_fragment", DISPLAY_FORMAT, false),
            fxaa: make("fxaa_fragment", DISPLAY_FORMAT, false),
            bloom_hdr: hdr_supported.then(|| bloom(wgpu::TextureFormat::Rgba16Float)),
            compose: make("compose_fragment", DISPLAY_FORMAT, true),
            display: make("compose_fragment", surface, false),
            layout,
            encode_surface: !surface.is_srgb(),
        }
    }
    fn binding(
        &self,
        device: &wgpu::Device,
        source: &wgpu::TextureView,
        bloom: &wgpu::TextureView,
        settings: Settings,
    ) -> wgpu::BindGroup {
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Immutable post pass settings"),
            contents: bytemuck::bytes_of(&settings),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Fullscreen source binding"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(bloom),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        })
    }
    pub fn process(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        post: &PostProcessSettings,
        exposure: f32,
        hdr: bool,
    ) -> usize {
        let settings = Settings::post(post, exposure, hdr);
        let mut count = 1;
        if post.bloom.enabled && hdr {
            let stages = self
                .bloom_hdr
                .as_ref()
                .expect("HDR targets require admitted HDR pipelines");
            for (index, source, output) in [
                (0, &target.scene, &target.bloom_a),
                (1, &target.bloom_a, &target.bloom_b),
                (2, &target.bloom_b, &target.bloom_a),
            ] {
                let binding = self.binding(device, source, source, settings);
                pass(encoder, &stages[index], &binding, output, "Bloom pass");
            }
            count += 3;
        }
        let binding = self.binding(device, &target.scene, &target.bloom_a, settings);
        pass(
            encoder,
            &self.tone,
            &binding,
            &target.tone,
            "Final exposure and tone mapping",
        );
        if post.fxaa {
            let binding = self.binding(device, &target.tone, &target.tone, settings);
            pass(encoder, &self.fxaa, &binding, &target.antialiased, "FXAA");
            count += 1;
        }
        count
    }
    pub fn compose(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        prepared: &Prepared,
        output: &wgpu::TextureView,
        size: [u32; 2],
    ) {
        let mut sources = vec![("primary", &prepared.primary, [0., 0., 1., 1.], 1., i32::MIN)];
        sources.extend(
            prepared
                .config
                .views
                .iter()
                .zip(&prepared.views)
                .map(|(view, target)| {
                    (
                        view.id.as_str(),
                        target,
                        view.rect,
                        view.opacity,
                        view.order,
                    )
                }),
        );
        sources.sort_by_key(|(name, _, _, _, order)| (*order, *name));
        let groups: Vec<_> = sources
            .iter()
            .map(|(_, target, _, opacity, _)| {
                let mut settings = Settings::post(&prepared.config.post, 1., prepared.hdr);
                settings.output = [*opacity, 0., 0., 0.];
                let source = target.output(prepared.config.post.fxaa);
                self.binding(device, source, source, settings)
            })
            .collect();
        let mut composition_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Named view composition"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &prepared.composition,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        composition_pass.set_pipeline(&self.compose);
        for ((_, _, rect, _, _), group) in sources.iter().zip(&groups) {
            composition_pass.set_viewport(
                rect[0] * size[0] as f32,
                rect[1] * size[1] as f32,
                rect[2] * size[0] as f32,
                rect[3] * size[1] as f32,
                0.,
                1.,
            );
            composition_pass.set_bind_group(0, group, &[]);
            composition_pass.draw(0..3, 0..1);
        }
        drop(composition_pass);
        let mut settings = Settings::post(&prepared.config.post, 1., prepared.hdr);
        settings.output = [1., if self.encode_surface { 1. } else { 0. }, 0., 0.];
        let binding = self.binding(
            device,
            &prepared.composition,
            &prepared.composition,
            settings,
        );
        pass(
            encoder,
            &self.display,
            &binding,
            output,
            "Final display encoding",
        );
    }
}
fn texture_layout(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
    blend: bool,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("fullscreen_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
fn pass(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    binding: &wgpu::BindGroup,
    output: &wgpu::TextureView,
    label: &str,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: output,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, binding, &[]);
    pass.draw(0..3, 0..1);
}
