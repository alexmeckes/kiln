//! Bounded host UI presentation, composited after the scene's tone mapping.
//! This module sees pixels only: focus, controls and all game state stay in the host.
const MAX_DIMENSION: u32 = 4096;
const MAX_BYTES: usize = 32 * 1024 * 1024;

struct Image {
    texture: wgpu::Texture,
    bindings: [wgpu::BindGroup; 2],
    size: [u32; 2],
}

/// Where the overlay texture sits on the surface: its top-left at `origin` (surface pixels),
/// every texel drawn as a `scale` x `scale` block.
#[derive(Clone, Copy)]
struct Placement {
    origin: [u32; 2],
    scale: u32,
}

pub(super) struct Overlay {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 2],
    nearest: bool,
    image: Option<Image>,
    /// `None` stretches the texture over the whole surface (the desktop window).
    placement: Option<Placement>,
    max_viewport: u32,
}
impl Overlay {
    pub fn new(device: &wgpu::Device, surface: wgpu::TextureFormat) -> Self {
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
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
                entry_point: Some(if surface.is_srgb() {
                    "ui_fragment"
                } else {
                    "ui_encoded_fragment"
                }),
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
            cache: None,
        });
        Self {
            pipeline,
            layout,
            samplers,
            nearest: false,
            image: None,
            placement: None,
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
        if size
            .iter()
            .any(|dimension| *dimension > device.limits().max_texture_dimension_2d)
        {
            return Err("UI overlay exceeds adapter texture dimensions".into());
        }
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        if self.image.as_ref().is_none_or(|image| image.size != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Host UI RGBA pixels"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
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
            self.image = Some(Image {
                texture,
                bindings,
                size,
            });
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
        pass.set_pipeline(&self.pipeline);
        if let Some(([x, y, w, h], scissor)) = placed {
            // A placed rectangle beyond the adapter's viewport limit keeps the stretch.
            if w <= self.max_viewport as f32 && h <= self.max_viewport as f32 {
                pass.set_viewport(x, y, w, h, 0., 1.);
                pass.set_scissor_rect(scissor[0], scissor[1], scissor[2], scissor[3]);
            }
        }
        pass.set_bind_group(0, &image.bindings[usize::from(self.nearest)], &[]);
        pass.draw(0..3, 0..1);
    }
}

fn validate_image(size: [u32; 2], bytes: usize) -> Result<(), String> {
    if size
        .iter()
        .any(|dimension| *dimension == 0 || *dimension > MAX_DIMENSION)
    {
        return Err("UI overlay dimensions must be within 1..4096".into());
    }
    let required = size[0] as usize * size[1] as usize * 4;
    if required > MAX_BYTES || bytes != required {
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

#[cfg(test)]
mod tests {
    use super::{placed_rect, validate_image, validate_region};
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
