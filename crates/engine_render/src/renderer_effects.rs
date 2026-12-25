//! Ordered fullscreen programs share two targets per view. The final pass always
//! writes ping[0], so tone bindings and allocations survive live chain edits.
use super::post;
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
pub(super) struct Pipelines {
    pub ldr: wgpu::RenderPipeline,
    pub hdr: Option<wgpu::RenderPipeline>,
}
#[derive(Clone)]
pub(super) struct Targets {
    pub ping: [wgpu::TextureView; 2],
    pub inputs: [wgpu::BindGroup; 3],
    pub settings: wgpu::Buffer,
    last_time: Rc<Cell<Option<u32>>>,
}
pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Read-only post color/depth/time"),
        entries: &[
            post::texture_layout(0),
            post::texture_layout(1),
            post::uniform_layout(2, 16),
        ],
    })
}
pub(super) fn shader(program: &str) -> String {
    format!(
        "{}\n{program}\n{}",
        include_str!("fullscreen.wgsl"),
        r#"
@fragment fn post_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let result = post_effect(PostInput(input.uv, screen_color(input.uv), screen_depth(input.uv), _engine_post_settings.time_seconds));
    return vec4<f32>(_engine_post_finite(result).rgb, 1.);
}
"#
    )
}
impl Targets {
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        size: [u32; 2],
        format: wgpu::TextureFormat,
        scene: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) -> Self {
        let ping =
            std::array::from_fn(|_| post::texture(device, size, format, "Post effect ping-pong"));
        let settings = post::settings_buffer(device, 16, "Post presentation clock");
        let inputs = [scene, &ping[0], &ping[1]].map(|color| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Post immutable color/depth inputs"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(color),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: settings.as_entire_binding(),
                    },
                ],
            })
        });
        Self {
            ping,
            inputs,
            settings,
            last_time: Rc::new(Cell::new(None)),
        }
    }
    pub fn upload_time(&self, queue: &wgpu::Queue, presentation_time: f32) {
        let bits = presentation_time.to_bits();
        if self.last_time.get() != Some(bits) {
            self.last_time.set(Some(bits));
            queue.write_buffer(
                &self.settings,
                0,
                bytemuck::cast_slice(&[presentation_time, 0., 0., 0.]),
            );
        }
    }
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        material: &wgpu::BindGroup,
        index: usize,
        count: usize,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let output = (count - 1 - index) % 2;
        let input = if index == 0 { 0 } else { 2 - output };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Authored post effect"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.ping[output],
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.inputs[input], &[]);
        pass.set_bind_group(2, material, &[]);
        pass.draw(0..3, 0..1);
    }
}
