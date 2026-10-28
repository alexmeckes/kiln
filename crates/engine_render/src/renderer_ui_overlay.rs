//! Bounded host UI presentation, composited after the scene's tone mapping.
//! This module sees pixels only: focus, controls and all game state stay in the host.
const MAX_DIMENSION: u32 = 4096;
const MAX_BYTES: usize = 32 * 1024 * 1024;

struct Image {
    texture: wgpu::Texture,
    bindings: [wgpu::BindGroup; 2],
    size: [u32; 2],
}

pub(super) struct Overlay {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 2],
    nearest: bool,
    image: Option<Image>,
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

    pub fn set_nearest(&mut self, nearest: bool) {
        self.nearest = nearest;
    }
    pub fn nearest(&self) -> bool {
        self.nearest
    }
    pub fn clear(&mut self) {
        self.image = None;
        self.nearest = false;
    }

    pub fn draw(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let Some(image) = &self.image else {
            return;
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

#[cfg(test)]
mod tests {
    use super::validate_image;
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
