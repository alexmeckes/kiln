//! Opaque UI view images reuse the admitted secondary targets directly. Four
//! fixed uniform slots; no readback, duplicate renderer or retained target views.
use super::{SceneRenderer, post};
use bytemuck::{Pod, Zeroable};
use engine_features::{UiMask, UiViewSurface};
use std::cell::RefCell;
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Mask {
    rect: [f32; 4],
    data: [f32; 4],
    points: [[f32; 4]; 32],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Settings {
    rect: [f32; 4],
    clip: [f32; 4],
    output: [f32; 4],
    masks: [Mask; 8],
}
pub(super) struct Views {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    slots: [wgpu::Buffer; 4],
    groups: RefCell<[Option<(wgpu::TextureView, wgpu::BindGroup)>; 4]>,
    last_settings: RefCell<[Option<Box<[u8]>>; 4]>,
    encode: bool,
}
impl Views {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("UI camera texture bindings"),
            entries: &[
                post::texture_layout(0),
                post::uniform_layout(1, std::mem::size_of::<Settings>()),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("UI camera images and masks"),
            source: wgpu::ShaderSource::Wgsl(super::program_shader::UI_VIEWS.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("UI camera image pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = post::fullscreen_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "ui_view_fragment",
            format,
            false,
            pipeline_cache,
        );
        Self {
            layout,
            pipeline,
            slots: std::array::from_fn(|_| {
                post::settings_buffer(
                    device,
                    std::mem::size_of::<Settings>(),
                    "UI camera image settings",
                )
            }),
            groups: RefCell::new([const { None }; 4]),
            last_settings: RefCell::new([const { None }; 4]),
            encode: !format.is_srgb(),
        }
    }
    pub fn draw(
        &self,
        renderer: &SceneRenderer,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        prepared: &post::Prepared,
        config: &engine_model::RenderPipeline,
    ) -> Result<(), crate::RenderError> {
        if renderer.ui_view_surfaces.is_empty() {
            return Ok(());
        }
        let mut groups = self.groups.borrow_mut();
        let mut last_settings = self.last_settings.borrow_mut();
        for (index, surface) in renderer.ui_view_surfaces.iter().enumerate() {
            let slot = config
                .views
                .iter()
                .position(|v| v.id == surface.view)
                .ok_or_else(|| crate::error("UI viewport references an unadmitted view"))?;
            let low = [
                surface.clip[0].max(0.).floor() as u32,
                surface.clip[1].max(0.).floor() as u32,
            ];
            let high = [
                (surface.clip[0] + surface.clip[2])
                    .max(0.)
                    .ceil()
                    .min(renderer.config.width as f32) as u32,
                (surface.clip[1] + surface.clip[3])
                    .max(0.)
                    .ceil()
                    .min(renderer.config.height as f32) as u32,
            ];
            if high[0] <= low[0] || high[1] <= low[1] {
                continue;
            }
            let mut settings = Settings::zeroed();
            settings.rect = surface.rect;
            settings.clip = surface.clip;
            settings.output = [
                surface.masks.len() as f32,
                if self.encode { 1. } else { 0. },
                0.,
                0.,
            ];
            for (target, mask) in settings.masks.iter_mut().zip(&surface.masks) {
                target.rect = mask.rect;
                match &mask.shape {
                    UiMask::Ellipse => target.data[0] = 1.,
                    UiMask::RoundedRect { radius } => {
                        target.data[0] = 2.;
                        target.data[1] = *radius;
                    }
                    UiMask::Polygon { points } => {
                        target.data[0] = 3.;
                        target.data[1] = points.len() as f32;
                        for (out, p) in target.points.iter_mut().zip(points) {
                            out[0] = p[0];
                            out[1] = p[1];
                        }
                    }
                }
            }
            let bytes = bytemuck::bytes_of(&settings);
            if last_settings[index].as_deref() != Some(bytes) {
                renderer.queue.write_buffer(&self.slots[index], 0, bytes);
                match &mut last_settings[index] {
                    Some(buf) if buf.len() == bytes.len() => buf.copy_from_slice(bytes),
                    slot_buf => *slot_buf = Some(bytes.to_vec().into_boxed_slice()),
                }
            }
            let source_view = prepared.views[slot].output(config.post.fxaa);
            let needs_group = !matches!(&groups[index], Some((cached, _)) if cached == source_view);
            if needs_group {
                let group = renderer
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Current UI view output"),
                        layout: &self.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(source_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: self.slots[index].as_entire_binding(),
                            },
                        ],
                    });
                groups[index] = Some((source_view.clone(), group));
            }
            let group = &groups[index].as_ref().unwrap().1;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("UI camera image"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_scissor_rect(low[0], low[1], high[0] - low[0], high[1] - low[1]);
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        Ok(())
    }
}
impl SceneRenderer {
    /// Explicit surface picking; normal canvas picking keeps its primary-camera meaning.
    pub fn pick_ui_view(
        &self,
        entities: &[engine_core::RenderEntity],
        owner: &str,
        point: [f32; 2],
    ) -> Result<String, crate::RenderError> {
        let surface = self
            .ui_view_surfaces
            .iter()
            .find(|v| v.entity == owner)
            .ok_or_else(|| crate::error("Unknown UI viewport surface"))?;
        let Some(uv) = surface.point(point) else {
            return Ok("null".into());
        };
        let entity = self.pick_view(entities, &surface.view, uv[0], uv[1])?;
        Ok(serde_json::json!({"view":surface.view,"point":uv,"entity":entity}).to_string())
    }
    /// Host-owned sampled geometry. Validate the full candidate before replacing
    /// it; drawing checks named sources against the selected prepared pipeline.
    pub fn set_ui_views(&mut self, surfaces: Vec<UiViewSurface>) -> Result<(), crate::RenderError> {
        if surfaces == self.ui_view_surfaces {
            return Ok(());
        }
        if surfaces.len() > 4 {
            return Err(crate::error("UI viewport limit is four"));
        }
        for (index, surface) in surfaces.iter().enumerate() {
            if surfaces[..index]
                .iter()
                .any(|previous| previous.entity == surface.entity)
            {
                return Err(crate::error("Duplicate UI viewport owner"));
            }
            surface.validate().map_err(crate::error)?;
        }
        self.ui_view_surfaces = surfaces;
        #[cfg(test)]
        {
            self.ui_view_updates += 1;
        }
        Ok(())
    }
}
