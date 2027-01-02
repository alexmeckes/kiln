//! Bounded host UI presentation, composited after the scene's tone mapping.
//! This module sees pixels only: focus, controls and all game state stay in the host.
const MAX_DIMENSION: u32 = 4096;
const MAX_BYTES: usize = 32 * 1024 * 1024;

struct Image {
    texture: wgpu::Texture,
    bindings: [wgpu::BindGroup; 2],
    size: [u32; 2],
    /// Painted on the GPU by the host (premultiplied, sRGB-encoded) instead of uploaded.
    canvas: bool,
}

/// Where the overlay texture sits on the surface: its top-left at `origin` (surface pixels),
/// every texel drawn as a `scale` x `scale` block.
#[derive(Clone, Copy)]
struct Placement {
    origin: [u32; 2],
    scale: u32,
}

pub(super) struct Overlay {
    /// Uploaded straight-alpha pixels, then a GPU-painted canvas.
    pipelines: [wgpu::RenderPipeline; 2],
    layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 2],
    nearest: bool,
    image: Option<Image>,
    /// `None` stretches the texture over the whole surface (the desktop window).
    placement: Option<Placement>,
    /// The colour of the surface outside a placed texture, and the 1x1 texture holding it.
    bleed: Option<[u8; 4]>,
    bleed_image: Option<Image>,
    max_viewport: u32,
}
impl Overlay {
    pub fn new(
        device: &wgpu::Device,
        surface: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = super::texture_gpu::layout(device);
        // Keep both choices resident: changing the host frame's text policy
        // selects a binding without reallocating the texture or sampler.
        let samplers = [wgpu::FilterMode::Linear, wgpu::FilterMode::Nearest].map(|filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Native UI presentation sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Native UI after scene composition"),
            source: wgpu::ShaderSource::Wgsl(include_str!("ui-overlay.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Native UI pixel layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let entries = if surface.is_srgb() {
            ["ui_fragment", "ui_canvas_fragment"]
        } else {
            ["ui_encoded_fragment", "ui_canvas_encoded_fragment"]
        };
        let pipelines = entries.map(|entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Native UI composition"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("fullscreen_vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: surface,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: pipeline_cache,
            })
        });
        Self {
            pipelines,
            layout,
            samplers,
            nearest: false,
            image: None,
            placement: None,
            bleed: None,
            bleed_image: None,
            max_viewport: device.limits().max_texture_dimension_2d,
        }
    }

    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), String> {
        validate_image(size, rgba.len())?;
        self.validate_adapter(size)?;
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        if self
            .image
            .as_ref()
            .is_none_or(|image| image.canvas || image.size != size)
        {
            self.image = Some(self.image(device, size, false));
        }
        let image = self
            .image
            .as_ref()
            .expect("validated UI image is allocated");
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &image.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: Some(size[1]),
            },
            extent,
        );
        Ok(())
    }

    fn validate_adapter(&self, size: [u32; 2]) -> Result<(), String> {
        if size.iter().any(|dimension| *dimension > self.max_viewport) {
            return Err("UI overlay exceeds adapter texture dimensions".into());
        }
        Ok(())
    }

    fn image(&self, device: &wgpu::Device, size: [u32; 2], canvas: bool) -> Image {
        let (format, usage) = if canvas {
            (
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
        } else {
            (
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureUsages::COPY_DST,
            )
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Host UI RGBA pixels"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | usage,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bindings = std::array::from_fn(|index| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Host UI pixels"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.samplers[index]),
                    },
                ],
            })
        });
        Image {
            texture,
            bindings,
            size,
            canvas,
        }
    }

    /// The overlay as a render target of `size`, and whether it is new (its content undefined).
    pub fn canvas(
        &mut self,
        device: &wgpu::Device,
        size: [u32; 2],
    ) -> Result<(wgpu::TextureView, bool), String> {
        validate_size(size)?;
        self.validate_adapter(size)?;
        let fresh = self
            .image
            .as_ref()
            .is_none_or(|image| !image.canvas || image.size != size);
        if fresh {
            self.image = Some(self.image(device, size, true));
        }
        self.placement = None;
        let image = self.image.as_ref().expect("UI canvas is allocated");
        Ok((image.texture.create_view(&Default::default()), fresh))
    }

    /// Replace a rectangle of the resident texture. The region is validated against the texture
    /// before any device call.
    pub fn upload_region(
        &mut self,
        queue: &wgpu::Queue,
        origin: [u32; 2],
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), String> {
        let image = self
            .image
            .as_ref()
            .ok_or("UI overlay region needs an uploaded texture")?;
        if image.canvas {
            return Err("UI overlay region needs an uploaded texture".into());
        }
        validate_region(image.size, origin, size, rgba.len())?;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &image.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: origin[0],
                    y: origin[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: Some(size[1]),
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// Draw the texture at `origin` (surface pixels) scaled by an integer, clipped to the surface.
    pub fn set_placement(&mut self, origin: [u32; 2], scale: u32) {
        self.placement = Some(Placement {
            origin,
            scale: scale.max(1),
        });
    }

    /// Continue the overlay over the rest of the surface in one straight-alpha sRGB colour.
    pub fn set_bleed(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        color: Option<[u8; 4]>,
    ) {
        if color != self.bleed
            && let Some(rgba) = color
        {
            if self.bleed_image.is_none() {
                self.bleed_image = Some(self.image(device, [1, 1], false));
            }
            let image = self.bleed_image.as_ref().expect("bleed texel is allocated");
            queue.write_texture(
                image.texture.as_image_copy(),
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.bleed = color;
    }

    pub fn set_nearest(&mut self, nearest: bool) {
        self.nearest = nearest;
    }
    pub fn nearest(&self) -> bool {
        self.nearest
    }
    pub fn clear(&mut self) {
        self.image = None;
        self.nearest = false;
        self.placement = None;
        self.bleed = None;
    }

    pub fn draw(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let Some(image) = &self.image else {
            return;
        };
        let target = view.texture();
        let placed = match self.placement {
            None => None,
            Some(placement) => {
                match placed_rect(
                    [target.width(), target.height()],
                    image.size,
                    placement.origin,
                    placement.scale,
                ) {
                    Some(rect) => Some(rect),
                    // Entirely off the surface: nothing to draw.
                    None => return,
                }
            }
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Host UI overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipelines[usize::from(image.canvas)]);
        if let Some(([x, y, w, h], scissor)) = placed {
            // A placed rectangle beyond the adapter's viewport limit keeps the stretch.
            if w <= self.max_viewport as f32 && h <= self.max_viewport as f32 {
                pass.set_viewport(x, y, w, h, 0., 1.);
                pass.set_scissor_rect(scissor[0], scissor[1], scissor[2], scissor[3]);
            }
        }
        pass.set_bind_group(0, &image.bindings[usize::from(self.nearest)], &[]);
        pass.draw(0..3, 0..1);
        if let Some(([_, _, w, h], inside)) = placed
            && w <= self.max_viewport as f32
            && h <= self.max_viewport as f32
            && self.bleed.is_some()
            && let Some(texel) = &self.bleed_image
        {
            let size = [target.width(), target.height()];
            pass.set_pipeline(&self.pipelines[0]);
            pass.set_bind_group(0, &texel.bindings[1], &[]);
            pass.set_viewport(0., 0., size[0] as f32, size[1] as f32, 0., 1.);
            for [x, y, w, h] in bands(size, inside) {
                if w > 0 && h > 0 {
                    pass.set_scissor_rect(x, y, w, h);
                    pass.draw(0..3, 0..1);
                }
            }
        }
    }
}

fn validate_size(size: [u32; 2]) -> Result<(), String> {
    if size
        .iter()
        .any(|dimension| *dimension == 0 || *dimension > MAX_DIMENSION)
    {
        return Err("UI overlay dimensions must be within 1..4096".into());
    }
    if size[0] as usize * size[1] as usize * 4 > MAX_BYTES {
        return Err("UI overlay requires exact RGBA8 bytes within 32 MiB".into());
    }
    Ok(())
}

fn validate_image(size: [u32; 2], bytes: usize) -> Result<(), String> {
    validate_size(size)?;
    if bytes != size[0] as usize * size[1] as usize * 4 {
        return Err("UI overlay requires exact RGBA8 bytes within 32 MiB".into());
    }
    Ok(())
}

fn validate_region(
    texture: [u32; 2],
    origin: [u32; 2],
    size: [u32; 2],
    bytes: usize,
) -> Result<(), String> {
    let end = |axis: usize| u64::from(origin[axis]) + u64::from(size[axis]);
    if size.contains(&0) || end(0) > u64::from(texture[0]) || end(1) > u64::from(texture[1]) {
        return Err("UI overlay region must be non-empty and inside the texture".into());
    }
    if bytes != size[0] as usize * size[1] as usize * 4 {
        return Err("UI overlay region requires exact RGBA8 bytes".into());
    }
    Ok(())
}

/// The viewport (floats, may extend past the surface) and the scissor (clipped to the surface)
/// of a texture drawn at integer `scale` from `origin`; `None` when nothing of it is visible.
fn placed_rect(
    target: [u32; 2],
    texture: [u32; 2],
    origin: [u32; 2],
    scale: u32,
) -> Option<([f32; 4], [u32; 4])> {
    if origin[0] >= target[0] || origin[1] >= target[1] {
        return None;
    }
    let size = texture.map(|v| v.saturating_mul(scale));
    let visible = [0, 1].map(|axis| size[axis].min(target[axis] - origin[axis]));
    Some((
        [
            origin[0] as f32,
            origin[1] as f32,
            size[0] as f32,
            size[1] as f32,
        ],
        [origin[0], origin[1], visible[0], visible[1]],
    ))
}

/// The surface outside `inside`: top and bottom (full width), then left and right. May be empty.
fn bands(target: [u32; 2], inside: [u32; 4]) -> [[u32; 4]; 4] {
    let ([width, height], [x, y, w, h]) = (target, inside);
    [
        [0, 0, width, y],
        [0, y + h, width, height - y - h],
        [0, y, x, h],
        [x + w, y, width - x - w, h],
    ]
}

#[cfg(test)]
mod tests {
    use super::{bands, placed_rect, validate_image, validate_region};
    #[test]
    fn bands_tile_the_surface_around_the_placed_overlay() {
        type Case = ([u32; 2], [u32; 2], [u32; 2], u32, [[u32; 4]; 4]);
        const NONE: [u32; 4] = [0; 4];
        let cases: [Case; 4] = [
            (
                [1080, 2400],
                [270, 551],
                [0, 132],
                4,
                [[0, 0, 1080, 132], [0, 2336, 1080, 64], NONE, NONE],
            ),
            (
                [1080, 2400],
                [1079, 2203],
                [0, 134],
                1,
                [
                    [0, 0, 1080, 134],
                    [0, 2337, 1080, 63],
                    NONE,
                    [1079, 134, 1, 2203],
                ],
            ),
            (
                [1080, 2400],
                [540, 1102],
                [0, 134],
                2,
                [[0, 0, 1080, 134], [0, 2338, 1080, 62], NONE, NONE],
            ),
            (
                [2400, 1080],
                [2266, 1016],
                [134, 0],
                1,
                [NONE, [0, 1016, 2400, 64], [0, 0, 134, 1016], NONE],
            ),
        ];
        let area = |r: &[u32; 4]| u64::from(r[2]) * u64::from(r[3]);
        for (target, texture, origin, scale, expected) in cases {
            let (_, inside) = placed_rect(target, texture, origin, scale).unwrap();
            let drawn = bands(target, inside);
            for (band, expected) in drawn.iter().zip(expected) {
                // An empty band may sit anywhere: it is not drawn.
                if area(&expected) == 0 {
                    assert_eq!(area(band), 0);
                } else {
                    assert_eq!(*band, expected);
                }
            }
            assert_eq!(
                drawn.iter().map(area).sum::<u64>() + area(&inside),
                u64::from(target[0]) * u64::from(target[1])
            );
        }
        assert!(bands([64, 32], [0, 0, 64, 32]).iter().all(|r| area(r) == 0));
    }
    #[test]
    fn region_outside_the_texture_is_rejected_before_any_device_call() {
        assert!(validate_region([64, 32], [8, 8], [16, 16], 16 * 16 * 4).is_ok());
        for (origin, size, bytes) in [
            ([60, 0], [8, 8], 8 * 8 * 4),
            ([0, 30], [8, 8], 8 * 8 * 4),
            ([u32::MAX, 0], [2, 2], 16),
            ([0, 0], [0, 4], 0),
            ([0, 0], [4, 4], 63),
        ] {
            assert!(validate_region([64, 32], origin, size, bytes).is_err());
        }
    }
    #[test]
    fn placement_scales_from_the_origin_and_clips_to_the_surface() {
        let (viewport, scissor) = placed_rect([100, 80], [30, 20], [10, 5], 3).unwrap();
        assert_eq!(viewport, [10., 5., 90., 60.]);
        assert_eq!(scissor, [10, 5, 90, 60]);
        let (viewport, scissor) = placed_rect([100, 80], [40, 30], [10, 5], 3).unwrap();
        assert_eq!(viewport, [10., 5., 120., 90.]);
        assert_eq!(scissor, [10, 5, 90, 75]);
        assert!(placed_rect([100, 80], [4, 4], [100, 0], 2).is_none());
    }
    #[test]
    fn rejects_bad_or_unbounded_pixels_before_device_mutation() {
        assert!(validate_image([640, 480], 640 * 480 * 4).is_ok());
        for (size, bytes) in [
            ([0, 1], 0),
            ([u32::MAX, 1], 4),
            ([4096, 4096], 0),
            ([2, 2], 15),
        ] {
            assert!(validate_image(size, bytes).is_err());
        }
    }
}
