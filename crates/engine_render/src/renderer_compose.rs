//! Named-view composition and the display-encoding pass. Views are blended into
//! a full-surface composition target, then one pass encodes it onto the surface.
//! Pixel mode (`draw_pixel`) has no such target: pixel views are blended into the
//! internal image, which one nearest (or sharp-bilinear) pass writes straight to the
//! surface before `rect` views blend over it. Those translucent views mix in linear
//! light on every surface: one that is not sRGB (a WebGPU canvas is `Rgba8Unorm` or
//! `Bgra8Unorm`) is configured with its sRGB view format and the blend draws through
//! that view, so the hardware decodes and encodes around the mix. Opacity, order and
//! rectangles come from the active configuration every frame; the settings buffers and
//! bind groups persist with the prepared targets.
use super::pixel::PixelFit;
use super::post::{
    DISPLAY_FORMAT, fullscreen_pass_with_timestamps, fullscreen_pipeline, settings_buffer, texture,
    texture_layout, uniform_layout,
};
use super::program_shader;
use crate::gpu_profiler::{GpuProfiler, PassCategory};
use bytemuck::{Pod, Zeroable};
use engine_model::{PixelSettings, RenderPipeline, RenderView, ResolvedResolution};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Target surface view, dimensions, resolved primary mapping, and sub-pixel compensation.
pub struct ComposeTarget<'a> {
    pub output: &'a wgpu::TextureView,
    pub size: [u32; 2],
    pub compensation: [f32; 2],
    pub resolved: ResolvedResolution,
}

/// Target surface view and dimensions for pixel-mode display composition.
pub struct PixelOutput<'a> {
    pub view: &'a wgpu::TextureView,
    pub size: [u32; 2],
}

/// Mirrors `ComposeSettings` in `compose.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct ComposeSettings {
    /// Opacity, explicit display encoding, nearest reconstruction, unused.
    output: [f32; 4],
    /// Normalized source origin and visible extent within a padded target.
    crop: [f32; 4],
    /// Pixel mode: the sub-pixel compensation, a source offset in internal texels
    /// (X follows camera right, Y is top-down) in `crop.xy`.
    /// Pixel mode placement: origin x and y (surface pixels, or internal texels for a
    /// pixel view), scale, overscan.
    placement: [f32; 4],
    /// Pixel mode: visible internal width and height, unused, unused.
    visible: [f32; 4],
    /// Pixel mode: sRGB colour of the bars, unused.
    backdrop: [f32; 4],
}
impl ComposeSettings {
    fn view(opacity: f32, encode: bool) -> Self {
        Self {
            output: [opacity, if encode { 1. } else { 0. }, 0., 0.],
            crop: [0., 0., 1., 1.],
            ..Default::default()
        }
    }
}

/// The sRGB format a surface of `format` can be viewed as, when it is not sRGB itself
/// and has one.
fn linear_view_format(format: wgpu::TextureFormat) -> Option<wgpu::TextureFormat> {
    let linear = format.add_srgb_suffix();
    (!format.is_srgb() && linear.is_srgb()).then_some(linear)
}
/// The `view_formats` to configure a surface of `format` with, so translucent `rect`
/// views blend in linear light: its sRGB view, when it has one.
pub(super) fn surface_view_formats(format: wgpu::TextureFormat) -> Vec<wgpu::TextureFormat> {
    linear_view_format(format).into_iter().collect()
}

type OrderedViewList<R> = Vec<(usize, R, f32, i32)>;

pub(super) struct Compose {
    layout: wgpu::BindGroupLayout,
    blend: wgpu::RenderPipeline,
    display: wgpu::RenderPipeline,
    /// Pixel mode: views blended into the internal image, and the passes that write
    /// the internal image to the surface (nearest ×k, sharp-bilinear) and blend
    /// `rect` views over it.
    texel: wgpu::RenderPipeline,
    nearest: wgpu::RenderPipeline,
    sharp: wgpu::RenderPipeline,
    /// Blends `rect` views over the surface: it targets the surface's sRGB view when it
    /// has one (`linear`), so the mix happens in linear light.
    over: wgpu::RenderPipeline,
    linear: Option<wgpu::TextureFormat>,
    encode_surface: bool,
    order_scratch: RefCell<OrderedViewList<[f32; 4]>>,
    pixel_order_scratch: RefCell<OrderedViewList<[u32; 4]>>,
}

/// A view's source in the composition pass. Which texture it reads depends on
/// the live FXAA flag, so both bind groups exist.
#[derive(Clone)]
struct Source {
    settings: wgpu::Buffer,
    last_settings: Rc<Cell<Option<[u32; 20]>>>,
    tone: wgpu::BindGroup,
    antialiased: wgpu::BindGroup,
}
impl Source {
    fn write_settings(&self, queue: &wgpu::Queue, value: &ComposeSettings) {
        let bits: [u32; 20] = bytemuck::cast(*value);
        if self.last_settings.get() != Some(bits) {
            self.last_settings.set(Some(bits));
            queue.write_buffer(&self.settings, 0, bytemuck::bytes_of(value));
        }
    }
}
/// The full-surface target the views blend into and the display pass binding.
/// Pixel mode has neither.
#[derive(Clone)]
struct Composition {
    target: wgpu::TextureView,
    display: (wgpu::Buffer, wgpu::BindGroup, Rc<Cell<Option<[u32; 20]>>>),
}
/// Per-prepared-targets composition state: one source per view (primary first,
/// then the configuration's views in order) and, outside pixel mode, the composition
/// target.
#[derive(Clone)]
pub(super) struct Bindings {
    composition: Option<Composition>,
    sources: Vec<Source>,
}

/// What pixel mode composes: the authored settings, this surface's fit and the
/// primary view's internal display image.
pub(super) struct PixelDraw<'a> {
    pub settings: &'a PixelSettings,
    pub fit: &'a PixelFit,
    pub primary: &'a wgpu::TextureView,
    /// The surface through the view `rect` views blend through: its sRGB view
    /// (`Compose::linear_view`), or the surface's own view when that is sRGB.
    pub over: &'a wgpu::TextureView,
    /// The snapped camera's residual as a texel offset, zero without compensation.
    pub compensation: [f32; 2],
}

/// Fill `out` with the views that have a rectangle of type `R` as
/// `(source slot, rectangle, opacity, order)`, sorted by `(order, id)`.
fn fill_ordered<R>(
    config: &RenderPipeline,
    rectangle: impl Fn(&RenderView) -> Option<R>,
    out: &mut OrderedViewList<R>,
) {
    out.clear();
    out.extend(
        config.views.iter().enumerate().filter_map(|(index, view)| {
            Some((index + 1, rectangle(view)?, view.opacity, view.order))
        }),
    );
    out.sort_by(|a, b| {
        (a.3, config.views[a.0 - 1].id.as_str()).cmp(&(b.3, config.views[b.0 - 1].id.as_str()))
    });
}

impl Compose {
    pub fn new(
        device: &wgpu::Device,
        surface: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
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
        let make = |entry, format, blend| {
            fullscreen_pipeline(
                device,
                &pipeline_layout,
                &shader,
                entry,
                format,
                blend,
                pipeline_cache,
            )
        };
        let linear = linear_view_format(surface);
        Self {
            blend: make("compose_fragment", DISPLAY_FORMAT, true),
            display: make("compose_fragment", surface, false),
            texel: make("compose_texel", DISPLAY_FORMAT, true),
            nearest: make("compose_nearest", surface, false),
            sharp: make("compose_sharp", surface, false),
            over: make("compose_fragment", linear.unwrap_or(surface), true),
            layout,
            linear,
            encode_surface: !surface.is_srgb(),
            order_scratch: RefCell::new(Vec::new()),
            pixel_order_scratch: RefCell::new(Vec::new()),
        }
    }

    /// The view of a surface frame that `rect` views blend through in pixel mode, when
    /// the surface is not sRGB. The surface was configured with this view format
    /// (`surface_view_formats`).
    pub fn linear_view(&self, frame: &wgpu::Texture) -> Option<wgpu::TextureView> {
        self.linear.map(|format| {
            frame.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                ..Default::default()
            })
        })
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
    /// first, then the configuration's views in declaration order. Outside pixel mode
    /// the views blend into a surface-sized composition target allocated here.
    pub fn bind(
        &self,
        device: &wgpu::Device,
        surface: [u32; 2],
        sources: &[(&wgpu::TextureView, &wgpu::TextureView)],
        composition: bool,
    ) -> Bindings {
        let settings =
            |label| settings_buffer(device, std::mem::size_of::<ComposeSettings>(), label);
        let composition = composition.then(|| {
            let target = texture(
                device,
                surface,
                DISPLAY_FORMAT,
                "Linear-light composed views",
            );
            let display = settings("Persistent display settings");
            let group = self.group(device, &target, &display);
            Composition {
                target,
                display: (display, group, Rc::new(Cell::new(None))),
            }
        });
        Bindings {
            sources: sources
                .iter()
                .map(|(tone, antialiased)| {
                    let settings = settings("Persistent compose view settings");
                    Source {
                        tone: self.group(device, tone, &settings),
                        antialiased: self.group(device, antialiased, &settings),
                        settings,
                        last_settings: Rc::new(Cell::new(None)),
                    }
                })
                .collect(),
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
        target: ComposeTarget<'_>,
        mut profiler: Option<&mut GpuProfiler>,
    ) {
        let ComposeTarget {
            output,
            size,
            compensation,
            resolved,
        } = target;
        let composition = bindings
            .composition
            .as_ref()
            .expect("outside pixel mode the targets own a composition target");
        let fxaa = config.post.fxaa;
        let [x, y, width, height] = resolved.viewport;
        let primary_rect = [
            x as f32 / size[0] as f32,
            y as f32 / size[1] as f32,
            width as f32 / size[0] as f32,
            height as f32 / size[1] as f32,
        ];
        let exact_1to1 =
            resolved.internal == size && resolved.overscan == 0 && compensation == [0., 0.];
        let nearest = exact_1to1 || resolved.filter == engine_model::ResolutionFilter::Nearest;
        let primary_crop = [
            (resolved.overscan as f32 + compensation[0]) / resolved.target[0] as f32,
            (resolved.overscan as f32 + compensation[1]) / resolved.target[1] as f32,
            resolved.internal[0] as f32 / resolved.target[0] as f32,
            resolved.internal[1] as f32 / resolved.target[1] as f32,
        ];
        if config.views.is_empty() && resolved.viewport == [0, 0, size[0], size[1]] {
            // Fast path: full-surface primary view with no secondary views or letterbox
            // bars encodes directly to the surface in a single render pass.
            let direct_settings = ComposeSettings {
                crop: primary_crop,
                output: [
                    1.,
                    if self.encode_surface { 1. } else { 0. },
                    if nearest { 1. } else { 0. },
                    0.,
                ],
                ..Default::default()
            };
            let source = &bindings.sources[0];
            source.write_settings(queue, &direct_settings);
            let ts = profiler
                .as_deref_mut()
                .and_then(|p| p.begin_pass(PassCategory::Post));
            fullscreen_pass_with_timestamps(
                encoder,
                &self.display,
                if fxaa {
                    &source.antialiased
                } else {
                    &source.tone
                },
                output,
                "Final display encoding",
                ts,
            );
            return;
        }
        let primary_settings = ComposeSettings {
            crop: primary_crop,
            output: [1., 0., if nearest { 1. } else { 0. }, 0.],
            ..Default::default()
        };
        if config.views.is_empty() {
            bindings.sources[0].write_settings(queue, &primary_settings);
            let ts = profiler
                .as_deref_mut()
                .and_then(|p| p.begin_pass(PassCategory::Post));
            let mut composition_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Named view composition"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &composition.target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: srgb_to_linear(resolved.backdrop[0]),
                            g: srgb_to_linear(resolved.backdrop[1]),
                            b: srgb_to_linear(resolved.backdrop[2]),
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: ts,
                ..Default::default()
            });
            composition_pass.set_pipeline(&self.blend);
            let source = &bindings.sources[0];
            composition_pass.set_viewport(
                primary_rect[0] * size[0] as f32,
                primary_rect[1] * size[1] as f32,
                primary_rect[2] * size[0] as f32,
                primary_rect[3] * size[1] as f32,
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
        } else {
            let mut order = self.order_scratch.borrow_mut();
            order.clear();
            order.push((0, primary_rect, 1., i32::MIN));
            order.extend(config.views.iter().enumerate().filter_map(|(index, view)| {
                Some((index + 1, view.rect?, view.opacity, view.order))
            }));
            order.sort_by(|a, b| {
                let name_a = if a.0 == 0 {
                    "primary"
                } else {
                    config.views[a.0 - 1].id.as_str()
                };
                let name_b = if b.0 == 0 {
                    "primary"
                } else {
                    config.views[b.0 - 1].id.as_str()
                };
                (a.3, name_a).cmp(&(b.3, name_b))
            });
            for &(slot, _, opacity, _) in order.iter() {
                if slot == 0 {
                    bindings.sources[0].write_settings(queue, &primary_settings);
                } else {
                    bindings.sources[slot]
                        .write_settings(queue, &ComposeSettings::view(opacity, false));
                }
            }
            let ts = profiler
                .as_deref_mut()
                .and_then(|p| p.begin_pass(PassCategory::Post));
            let mut composition_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Named view composition"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &composition.target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: srgb_to_linear(resolved.backdrop[0]),
                            g: srgb_to_linear(resolved.backdrop[1]),
                            b: srgb_to_linear(resolved.backdrop[2]),
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: ts,
                ..Default::default()
            });
            composition_pass.set_pipeline(&self.blend);
            for &(slot, rect, _, _) in order.iter() {
                let source = &bindings.sources[slot];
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
        }
        let (settings, group, last_display) = &composition.display;
        // `composition.target` is always exact surface size with identity crop, so a
        // single 1:1 `textureLoad` (`output.z = 1.0`) matches 4-tap bilinear bit-for-bit.
        let mut display_settings = ComposeSettings::view(1., self.encode_surface);
        display_settings.output[2] = 1.;
        let display_bits: [u32; 20] = bytemuck::cast(display_settings);
        if last_display.get() != Some(display_bits) {
            last_display.set(Some(display_bits));
            queue.write_buffer(settings, 0, bytemuck::bytes_of(&display_settings));
        }
        let ts = profiler.and_then(|p| p.begin_pass(PassCategory::Post));
        fullscreen_pass_with_timestamps(
            encoder,
            &self.display,
            group,
            output,
            "Final display encoding",
            ts,
        );
    }

    /// Pixel mode. Blend the pixel views into `primary` (the internal display image)
    /// at their `pixel_rect` (offset by the overscan), write the internal image to
    /// `output` ×k with nearest filtering (or sharp-bilinear when `fit.sharp`) with
    /// bars of `backdrop`, then blend the `rect` views over the surface.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_pixel(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        config: &RenderPipeline,
        pixel: &PixelDraw,
        target: PixelOutput<'_>,
        profiler: Option<&mut GpuProfiler>,
    ) {
        let PixelOutput { view: output, size } = target;
        let PixelDraw { settings, fit, .. } = pixel;
        let m = pixel.fit.overscan;
        if !config.views.is_empty() {
            let mut pixel_views = self.pixel_order_scratch.borrow_mut();
            fill_ordered(config, |view| view.pixel_rect, &mut pixel_views);
            for &(slot, rect, opacity, _) in pixel_views.iter() {
                let mut view = ComposeSettings::view(opacity, false);
                view.placement = [(rect[0] + m) as f32, (rect[1] + m) as f32, 0., 0.];
                bindings.sources[slot].write_settings(queue, &view);
            }
            if !pixel_views.is_empty() {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Pixel views into the internal image"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: pixel.primary,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.texel);
                for &(slot, rect, _, _) in pixel_views.iter() {
                    pass.set_viewport(
                        (rect[0] + m) as f32,
                        (rect[1] + m) as f32,
                        rect[2] as f32,
                        rect[3] as f32,
                        0.,
                        1.,
                    );
                    pass.set_bind_group(0, &bindings.sources[slot].tone, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
        }

        let origin = fit.exact_origin(size);
        let backdrop = settings.backdrop.map(|channel| channel as f32);
        bindings.sources[0].write_settings(
            queue,
            &ComposeSettings {
                output: [1., if self.encode_surface { 1. } else { 0. }, 0., 0.],
                placement: [
                    origin[0] as f32,
                    origin[1] as f32,
                    fit.scale[0] as f32,
                    m as f32,
                ],
                visible: [fit.internal[0] as f32, fit.internal[1] as f32, 0., 0.],
                backdrop: [backdrop[0], backdrop[1], backdrop[2], 0.],
                crop: [pixel.compensation[0], pixel.compensation[1], 1., 1.],
            },
        );
        {
            let ts = profiler.and_then(|p| p.begin_pass(PassCategory::Post));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Pixel compose to the surface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: ts,
                ..Default::default()
            });
            pass.set_pipeline(if fit.sharp {
                &self.sharp
            } else {
                &self.nearest
            });
            pass.set_bind_group(0, &bindings.sources[0].tone, &[]);
            pass.draw(0..3, 0..1);
        }

        if config.views.is_empty() {
            return;
        }
        let mut rect_views = self.order_scratch.borrow_mut();
        fill_ordered(config, |view| view.rect, &mut rect_views);
        if rect_views.is_empty() {
            return;
        }
        // Through the sRGB view the hardware encodes the blended result; otherwise (a
        // surface with no sRGB view) the shader does, and the mix is of encoded values.
        let encode = self.linear.is_none() && self.encode_surface;
        for &(slot, _, opacity, _) in rect_views.iter() {
            bindings.sources[slot].write_settings(queue, &ComposeSettings::view(opacity, encode));
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Rect views over the pixel surface"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: pixel.over,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.over);
        for &(slot, rect, _, _) in rect_views.iter() {
            pass.set_viewport(
                rect[0] * size[0] as f32,
                rect[1] * size[1] as f32,
                rect[2] * size[0] as f32,
                rect[3] * size[1] as f32,
                0.,
                1.,
            );
            pass.set_bind_group(0, &bindings.sources[slot].tone, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn srgb_to_linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}
