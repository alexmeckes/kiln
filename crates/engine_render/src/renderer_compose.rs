//! Named-view composition and the display-encoding pass. Views are blended into
//! a full-surface composition target, then one pass encodes it onto the surface.
//! Opacity, order and rectangles come from the active configuration every frame;
//! the settings buffers and bind groups persist with the prepared targets.
use super::post::{
    DISPLAY_FORMAT, fullscreen_pass, fullscreen_pipeline, settings_buffer, texture, texture_layout,
    uniform_layout,
};
use super::program_shader;
use bytemuck::{Pod, Zeroable};
use engine_model::RenderPipeline;

/// Mirrors `ComposeSettings` in `compose.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ComposeSettings {
    /// Opacity, explicit display encoding, unused, unused.
    output: [f32; 4],
}

pub(super) struct Compose {
    layout: wgpu::BindGroupLayout,
    blend: wgpu::RenderPipeline,
    display: wgpu::RenderPipeline,
    encode_surface: bool,
}

/// A view's source in the composition pass. Which texture it reads depends on
/// the live FXAA flag, so both bind groups exist.
#[derive(Clone)]
struct Source {
    settings: wgpu::Buffer,
    tone: wgpu::BindGroup,
    antialiased: wgpu::BindGroup,
}
/// Per-prepared-targets composition state: the target the views blend into, one
/// source per view (primary first, then the configuration's views in order) and
/// the display pass binding.
#[derive(Clone)]
pub(super) struct Bindings {
    composition: wgpu::TextureView,
    sources: Vec<Source>,
    display: (wgpu::Buffer, wgpu::BindGroup),
}

impl Compose {
    pub fn new(device: &wgpu::Device, surface: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Compose source/settings"),
            entries: &[
                texture_layout(0),
                uniform_layout(1, std::mem::size_of::<ComposeSettings>()),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Named view composition and display encoding"),
            source: wgpu::ShaderSource::Wgsl(program_shader::COMPOSE.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Compose pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        Self {
            blend: fullscreen_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "compose_fragment",
                DISPLAY_FORMAT,
                true,
            ),
            display: fullscreen_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "compose_fragment",
                surface,
                false,
            ),
            layout,
            encode_surface: !surface.is_srgb(),
        }
    }

    fn group(
        &self,
        device: &wgpu::Device,
        source: &wgpu::TextureView,
        settings: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Compose source binding"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: settings.as_entire_binding(),
                },
            ],
        })
    }

    /// `sources` lists each view's tone-mapped and antialiased texture, primary
    /// first, then the configuration's views in declaration order.
    pub fn bind(
        &self,
        device: &wgpu::Device,
        surface: [u32; 2],
        sources: &[(&wgpu::TextureView, &wgpu::TextureView)],
    ) -> Bindings {
        let settings =
            |label| settings_buffer(device, std::mem::size_of::<ComposeSettings>(), label);
        let composition = texture(
            device,
            surface,
            DISPLAY_FORMAT,
            "Linear-light composed views",
        );
        let display = settings("Persistent display settings");
        let display_group = self.group(device, &composition, &display);
        Bindings {
            sources: sources
                .iter()
                .map(|(tone, antialiased)| {
                    let settings = settings("Persistent compose view settings");
                    Source {
                        tone: self.group(device, tone, &settings),
                        antialiased: self.group(device, antialiased, &settings),
                        settings,
                    }
                })
                .collect(),
            display: (display, display_group),
            composition,
        }
    }

    /// Blend the primary view and the live configuration's views into the
    /// composition target, then encode it to `output`. `config` is the active
    /// configuration, whose view list matches the prepared targets' allocation key.
    pub fn draw(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        config: &RenderPipeline,
        output: &wgpu::TextureView,
        size: [u32; 2],
    ) {
        let fxaa = config.post.fxaa;
        let mut order = vec![("primary", 0, [0., 0., 1., 1.], 1., i32::MIN)];
        order.extend(config.views.iter().enumerate().map(|(index, view)| {
            (
                view.id.as_str(),
                index + 1,
                view.rect,
                view.opacity,
                view.order,
            )
        }));
        order.sort_by_key(|(name, _, _, _, order)| (*order, *name));
        for (_, slot, _, opacity, _) in &order {
            queue.write_buffer(
                &bindings.sources[*slot].settings,
                0,
                bytemuck::bytes_of(&ComposeSettings {
                    output: [*opacity, 0., 0., 0.],
                }),
            );
        }
        let mut composition_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Named view composition"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &bindings.composition,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        composition_pass.set_pipeline(&self.blend);
        for (_, slot, rect, _, _) in &order {
            let source = &bindings.sources[*slot];
            composition_pass.set_viewport(
                rect[0] * size[0] as f32,
                rect[1] * size[1] as f32,
                rect[2] * size[0] as f32,
                rect[3] * size[1] as f32,
                0.,
                1.,
            );
            composition_pass.set_bind_group(
                0,
                if fxaa {
                    &source.antialiased
                } else {
                    &source.tone
                },
                &[],
            );
            composition_pass.draw(0..3, 0..1);
        }
        drop(composition_pass);
        let (settings, group) = &bindings.display;
        queue.write_buffer(
            settings,
            0,
            bytemuck::bytes_of(&ComposeSettings {
                output: [1., if self.encode_surface { 1. } else { 0. }, 0., 0.],
            }),
        );
        fullscreen_pass(
            encoder,
            &self.display,
            group,
            output,
            "Final display encoding",
        );
    }
}
