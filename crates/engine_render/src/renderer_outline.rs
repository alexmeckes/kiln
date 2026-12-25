//! Optional silhouette targets and exact, scene-local object ownership. Outline
//! identities are presentation data; neither geometry nor picking consumes them.
//!
//! Three fullscreen draws share one pass over the opaque prepass: the flat-colour
//! dilation, the `DstColor x strength` dilation and, in pixel mode with
//! `pixel.outlines.enabled`, the additive crease lines from the octahedral normal target.
use super::{camera::Camera, interner::FastMap, post};
use bytemuck::{Pod, Zeroable};
use engine_core::RenderEntity;
use engine_model::{AlphaMode, OutlineKernel, PixelOutlineSettings, instances::InstanceOutlineIds};
use glam::Mat4;
#[cfg(not(target_arch = "wasm32"))]
use glam::{Vec2, Vec3, Vec4};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) const MAX_OWNERS: usize = 512;
const TABLE_BYTES: u64 = (MAX_OWNERS * 16) as u64;
/// The owner style table followed by the per-view [`Params`].
pub(super) const STYLE_BYTES: u64 = TABLE_BYTES + std::mem::size_of::<Params>() as u64;
/// Extra bytes per internal pixel: the 32-bit identity, and with crease lines the
/// octahedral normal.
pub(super) const ID_BYTES_PER_PIXEL: u64 = 4;
pub(super) const NORMAL_BYTES_PER_PIXEL: u64 = 4;

/// What a scene needs the render targets to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Requirements {
    /// Identity target and style table (any eligible outlined owner).
    pub targets: bool,
    /// The normal target: an owner with `crease > 0` under `pixel.outlines.enabled`.
    pub normals: bool,
}

#[derive(Default)]
pub(super) struct Frame {
    owners: FastMap<String, u32>,
    owner_order: Vec<String>,
    styles: Option<Box<[[f32; 4]; MAX_OWNERS]>>,
    strengths: usize,
    creases: usize,
}

pub(super) struct ScannedSources<'a> {
    sources: [(&'a str, Option<&'a engine_model::MaterialOutline>); MAX_OWNERS],
    count: usize,
    creases: bool,
}

impl<'a> ScannedSources<'a> {
    pub fn scan(entities: &'a [RenderEntity]) -> Result<Self, String> {
        let mut sources: [(&'a str, Option<&'a engine_model::MaterialOutline>); MAX_OWNERS] =
            [("", None); MAX_OWNERS];
        let mut count = 0usize;
        let mut creases = false;
        for entity in entities {
            let Some(style) = eligible_style(entity)? else {
                continue;
            };
            if count == MAX_OWNERS {
                return Err(format!(
                    "Outlines exceed {MAX_OWNERS} active eligible owners"
                ));
            }
            creases |= style.crease > 0.;
            sources[count] = (entity.id.as_str(), Some(style));
            count += 1;
        }
        sources[..count].sort_unstable_by_key(|(id, _)| *id);
        if sources[..count]
            .windows(2)
            .any(|pair| pair[0].0 == pair[1].0)
        {
            return Err("Outlined sources require unique entity IDs".into());
        }
        Ok(Self {
            sources,
            count,
            creases,
        })
    }

    pub fn requirements(&self, pixel_outlines: bool) -> Requirements {
        Requirements {
            targets: self.count > 0,
            normals: self.count > 0 && self.creases && pixel_outlines,
        }
    }
}
fn eligible_style(entity: &RenderEntity) -> Result<Option<&engine_model::MaterialOutline>, String> {
    let Some(features) = &entity.material_features else {
        return Ok(None);
    };
    let Some(style) = &features.outline else {
        return Ok(None);
    };
    style.validate()?;
    let geometry = entity.mesh_id.is_some()
        || entity.procedural_mesh.is_some()
        || entity.terrain.is_some()
        || entity.instance_set.is_some()
        || entity.instance_burst.is_some()
        || entity.sprite.as_ref().is_some_and(|sprite| {
            sprite.alpha == engine_model::SpriteAlpha::Cutout && sprite.outline_ids
        })
        || ["box", "sphere", "capsule", "cylinder", "ring"].contains(&entity.kind.as_str());
    let imported = entity.mesh_id.is_some()
        || entity.instance_set.is_some()
        || entity.instance_burst.is_some();
    if !entity.active
        || !geometry
        || features.alpha_mode == AlphaMode::Blend
        || (imported && !entity.material_override)
        || entity
            .instance_set
            .as_ref()
            .is_some_and(|s| s.outline_ids == InstanceOutlineIds::None)
    {
        return Ok(None);
    }
    Ok(Some(style))
}
/// Inputs for recording the depth-aware outward silhouette outline pass.
pub struct DrawArgs<'a> {
    pub target: &'a Targets,
    pub output: &'a wgpu::TextureView,
    pub frame: &'a Frame,
    pub params: &'a Params,
    pub accumulation: post::Accumulation,
}

/// Readiness/admission checks do not build the 8 KiB style table or clone IDs.
/// The bounded stack read set also rejects duplicate owners before publication.
/// `pixel_outlines` is `render_pipeline.pixel.outlines.enabled`, which alone
/// allocates the normal target.
pub(super) fn requirements(
    entities: &[RenderEntity],
    pixel_outlines: bool,
) -> Result<Requirements, String> {
    let mut owners: [&str; MAX_OWNERS] = [""; MAX_OWNERS];
    let mut count = 0;
    let mut creases = false;
    for entity in entities {
        let Some(style) = eligible_style(entity)? else {
            continue;
        };
        if count == MAX_OWNERS {
            return Err(format!(
                "Outlines exceed {MAX_OWNERS} active eligible owners"
            ));
        }
        creases |= style.crease > 0.;
        owners[count] = &entity.id;
        count += 1;
    }
    owners[..count].sort_unstable();
    if owners[..count].windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Outlined sources require unique entity IDs".into());
    }
    Ok(Requirements {
        targets: count > 0,
        normals: count > 0 && creases && pixel_outlines,
    })
}
/// One owner's table entry: `[r, g, b, width + 4 * strength_mode + crease / 2]`. In
/// strength mode all three channels hold the strength.
fn pack_style(style: &engine_model::MaterialOutline) -> [f32; 4] {
    let (rgb, mode) = match style.strength {
        Some(strength) => ([strength; 3], 4.),
        None => (style.color, 0.),
    };
    [
        rgb[0],
        rgb[1],
        rgb[2],
        f32::from(style.width) + mode + style.crease * 0.5,
    ]
}
// The CPU reference and the tests decode the table as `outline.wgsl` does.
#[cfg(any(test, not(target_arch = "wasm32")))]
fn style_is_strength(style: [f32; 4]) -> bool {
    style[3].floor() > 4.5
}
#[cfg(any(test, not(target_arch = "wasm32")))]
fn style_width(style: [f32; 4]) -> f32 {
    let whole = style[3].floor();
    if whole > 4.5 { whole - 4. } else { whole }
}
#[cfg(any(test, not(target_arch = "wasm32")))]
fn style_crease(style: [f32; 4]) -> f32 {
    (style[3] - style[3].floor()) * 2.
}
impl Frame {
    #[cfg(test)]
    pub fn new(entities: &[RenderEntity]) -> Result<Self, String> {
        let scanned = ScannedSources::scan(entities)?;
        let mut result = Self::default();
        result.apply_sources(&scanned);
        Ok(result)
    }

    pub fn clear(&mut self) {
        if self.owners.is_empty() {
            return;
        }
        let prev_count = self.owners.len();
        self.owners.clear();
        self.owner_order.clear();
        self.strengths = 0;
        self.creases = 0;
        if let Some(table) = self.styles.as_deref_mut() {
            table[..prev_count].fill([0.; 4]);
        }
    }

    /// Rebuilds the outline style table in place, reusing the 8 KiB `styles`
    /// allocation and skipping `FastMap` / `String` rebuilds whenever the sorted
    /// set of outlined entity IDs is unchanged.
    pub fn apply_sources(&mut self, scanned: &ScannedSources<'_>) {
        if scanned.count == 0 {
            self.clear();
            return;
        }
        let prev_count = self.owners.len();
        let active = &scanned.sources[..scanned.count];
        let same_owners = self.owner_order.len() == scanned.count
            && self
                .owner_order
                .iter()
                .zip(active)
                .all(|(old, (new, _))| old == new);
        let table = self
            .styles
            .get_or_insert_with(|| Box::new([[0.; 4]; MAX_OWNERS]));
        if !same_owners {
            self.owners.clear();
            self.owners.reserve(scanned.count);
            self.owner_order.clear();
            self.owner_order.reserve(scanned.count);
            if prev_count > scanned.count {
                table[scanned.count..prev_count].fill([0.; 4]);
            }
            for (index, (id, _)) in active.iter().enumerate() {
                self.owners.insert((*id).to_owned(), index as u32 + 1);
                self.owner_order.push((*id).to_owned());
            }
        }
        self.strengths = 0;
        self.creases = 0;
        for (index, (_, style)) in active.iter().enumerate() {
            let style = style.expect("scanned outline style");
            table[index] = pack_style(style);
            self.strengths += usize::from(style.strength.is_some());
            self.creases += usize::from(style.crease > 0.);
        }
    }
    /// The 1-based owner index of an outlined entity, as written to the id target.
    pub fn owner(&self, id: &str) -> Option<u32> {
        self.owners.get(id).copied()
    }
    #[cfg(test)]
    pub fn enabled(&self) -> bool {
        !self.owners.is_empty()
    }
    pub fn count(&self) -> usize {
        self.owners.len()
    }
    /// What the allocation must hold for this frame under the live pixel setting.
    #[cfg(test)]
    pub fn requirements(&self, pixel_outlines: bool) -> Requirements {
        Requirements {
            targets: self.enabled(),
            normals: self.enabled() && self.creases > 0 && pixel_outlines,
        }
    }
    pub fn apply(&self, entity: &RenderEntity, parameters: &mut [u32; 52]) {
        let Some(owner) = self.owners.get(&entity.id) else {
            return;
        };
        let instances = entity.instance_burst.is_some()
            || entity
                .instance_set
                .as_ref()
                .is_some_and(|set| set.outline_ids == InstanceOutlineIds::Instance);
        parameters[10] = (*owner as f32 + if instances { 1024. } else { 0. }).to_bits();
    }
}

/// Per-view data of the edge tests, the tail of the style uniform.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(super) struct Params {
    inverse_view_projection: [[f32; 4]; 4],
    /// The world viewport `[x, y, width, height]` in target pixels.
    viewport: [f32; 4],
    /// `view depth = dot(row.xyz, world position) + row.w`.
    depth_row: [f32; 4],
    /// `depth_threshold`, `depth_slope`, `normal_threshold`.
    thresholds: [f32; 4],
    /// `x`: 1 with `pixel.outlines.enabled`; `y`: 1 for the square kernel.
    mode: [f32; 4],
}
impl Params {
    pub fn new(
        pixel: Option<&PixelOutlineSettings>,
        view_projection: Mat4,
        viewport: [f32; 4],
        camera: &Camera,
    ) -> Self {
        let forward = (camera.target - camera.eye()).normalize_or_zero();
        let mut params = Self {
            inverse_view_projection: view_projection.inverse().to_cols_array_2d(),
            viewport,
            depth_row: forward.extend(-forward.dot(camera.eye())).to_array(),
            ..Self::default()
        };
        if let Some(settings) = pixel.filter(|settings| settings.enabled) {
            params.thresholds = [
                settings.depth_threshold as f32,
                settings.depth_slope as f32,
                settings.normal_threshold as f32,
                0.,
            ];
            params.mode = [
                1.,
                f32::from(settings.kernel == OutlineKernel::Square),
                0.,
                0.,
            ];
        }
        params
    }
    pub fn pixel_outlines(&self) -> bool {
        self.mode[0] > 0.5
    }
}
impl Frame {
    /// The owner style table, as uploaded.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn table(&self) -> Option<&[[f32; 4]]> {
        if self.owners.is_empty() {
            return None;
        }
        self.styles
            .as_deref()
            .map(|table| &table[..self.owners.len()])
    }
}

#[derive(Clone)]
pub(super) struct Targets {
    pub ids: wgpu::TextureView,
    pub normals: Option<wgpu::TextureView>,
    styles: wgpu::Buffer,
    last_styles: Rc<RefCell<Vec<[u32; 4]>>>,
    last_params: Rc<Cell<Option<[u32; 32]>>>,
    group: wgpu::BindGroup,
    /// Binds the normals; present exactly when `normals` is.
    crease_group: Option<wgpu::BindGroup>,
}
/// The three draws of one accumulation format.
struct Pipelines {
    flat: wgpu::RenderPipeline,
    strength: wgpu::RenderPipeline,
    crease: wgpu::RenderPipeline,
}
pub(super) struct Passes {
    layout: wgpu::BindGroupLayout,
    crease_layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    crease_pipeline_layout: wgpu::PipelineLayout,
    ldr: Pipelines,
    hdr: Option<Pipelines>,
    /// Compiled with the other `Rgba8UnormSrgb` scene pipelines (`ensure_srgb`).
    srgb: Option<Pipelines>,
}
/// Pipelines compiled for each accumulation format.
pub(super) const PIPELINES_PER_FORMAT: u32 = 3;
impl Passes {
    pub fn new(
        device: &wgpu::Device,
        hdr: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let entries = [
            post::texture_layout(0),
            post::texture_layout(1),
            post::uniform_layout(2, STYLE_BYTES as usize),
        ];
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Outline packed depth, identities and styles"),
            entries: &entries,
        });
        let crease_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Outline crease inputs with normals"),
            entries: &[entries[0], entries[1], entries[2], post::texture_layout(3)],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Depth-aware outward silhouettes"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n{}",
                    include_str!("fullscreen.wgsl"),
                    include_str!("outline.wgsl")
                )
                .into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Outline dilation layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let crease_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Outline crease layout"),
                bind_group_layouts: &[Some(&crease_layout)],
                immediate_size: 0,
            });
        let mut passes = Self {
            ldr: Pipelines::new(
                device,
                &shader,
                &pipeline_layout,
                &crease_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                pipeline_cache,
            ),
            hdr: None,
            srgb: None,
            layout,
            crease_layout,
            shader,
            pipeline_layout,
            crease_pipeline_layout,
        };
        passes.hdr =
            hdr.then(|| passes.pipelines(device, wgpu::TextureFormat::Rgba16Float, pipeline_cache));
        passes
    }
    fn pipelines(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Pipelines {
        Pipelines::new(
            device,
            &self.shader,
            &self.pipeline_layout,
            &self.crease_pipeline_layout,
            format,
            pipeline_cache,
        )
    }
    /// Compile the `Rgba8UnormSrgb` pipelines once; returns how many it compiled.
    /// The shader writes linear colour, which the sRGB attachment encodes.
    pub fn ensure_srgb(
        &mut self,
        device: &wgpu::Device,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> u32 {
        if self.srgb.is_some() {
            return 0;
        }
        self.srgb =
            Some(self.pipelines(device, wgpu::TextureFormat::Rgba8UnormSrgb, pipeline_cache));
        PIPELINES_PER_FORMAT
    }
    pub fn target(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        depth: &wgpu::TextureView,
        normals: bool,
    ) -> Targets {
        let ids = post::texture(
            device,
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            "Exact outline owner/instance identities",
        );
        let normals = normals.then(|| {
            post::texture(
                device,
                size,
                wgpu::TextureFormat::Rgba8Unorm,
                "Octahedral outline normals",
            )
        });
        let styles = post::settings_buffer(device, STYLE_BYTES as usize, "Per-view outline styles");
        fn entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }
        }
        let mut entries = vec![
            entry(0, depth),
            entry(1, &ids),
            wgpu::BindGroupEntry {
                binding: 2,
                resource: styles.as_entire_binding(),
            },
        ];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Outline inputs"),
            layout: &self.layout,
            entries: &entries,
        });
        let crease_group = normals.as_ref().map(|normals| {
            entries.push(entry(3, normals));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Outline crease inputs"),
                layout: &self.crease_layout,
                entries: &entries,
            })
        });
        Targets {
            ids,
            normals,
            styles,
            last_styles: Rc::new(RefCell::new(Vec::new())),
            last_params: Rc::new(Cell::new(None)),
            group,
            crease_group,
        }
    }
    pub fn draw(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        args: DrawArgs<'_>,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let DrawArgs {
            target,
            output,
            frame,
            params,
            accumulation,
        } = args;
        let table = frame.styles.as_ref().expect("enabled outline frame");
        let active_len = frame.count();
        let active_bits: &[[u32; 4]] = bytemuck::cast_slice(&table[..active_len]);
        {
            let mut last = target.last_styles.borrow_mut();
            if last.as_slice() != active_bits {
                let upload_len = active_len.max(last.len());
                queue.write_buffer(
                    &target.styles,
                    0,
                    bytemuck::cast_slice(&table[..upload_len]),
                );
                last.clear();
                last.extend_from_slice(active_bits);
            }
        }
        let params_bits: [u32; 32] = bytemuck::cast(*params);
        if target.last_params.get() != Some(params_bits) {
            target.last_params.set(Some(params_bits));
            queue.write_buffer(&target.styles, TABLE_BYTES, bytemuck::bytes_of(params));
        }
        let pipelines = match accumulation {
            post::Accumulation::Rgba16Float => self.hdr.as_ref().unwrap_or(&self.ldr),
            post::Accumulation::Rgba8UnormSrgb => self
                .srgb
                .as_ref()
                .expect("sRGB outline pipelines are compiled when the configuration is admitted"),
            post::Accumulation::Rgba8Unorm => &self.ldr,
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Depth-aware outward silhouettes"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes,
            ..Default::default()
        });
        pass.set_bind_group(0, &target.group, &[]);
        if frame.strengths < frame.count() {
            pass.set_pipeline(&pipelines.flat);
            pass.draw(0..3, 0..1);
        }
        if frame.strengths > 0 {
            pass.set_pipeline(&pipelines.strength);
            pass.draw(0..3, 0..1);
        }
        if frame.creases > 0
            && params.pixel_outlines()
            && let Some(group) = &target.crease_group
        {
            pass.set_pipeline(&pipelines.crease);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
impl Pipelines {
    fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        crease_layout: &wgpu::PipelineLayout,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let make = |layout, entry, blend| {
            post::fullscreen_pipeline_blend(
                device,
                layout,
                shader,
                entry,
                format,
                blend,
                pipeline_cache,
            )
        };
        let component = |src_factor, dst_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: wgpu::BlendOperation::Add,
        };
        let blend = |color, alpha| Some(wgpu::BlendState { color, alpha });
        Self {
            flat: make(
                layout,
                "outline_fragment",
                Some(wgpu::BlendState::ALPHA_BLENDING),
            ),
            // DstColor x Src on colour; the scene alpha is kept.
            strength: make(
                layout,
                "outline_strength_fragment",
                blend(
                    component(wgpu::BlendFactor::Dst, wgpu::BlendFactor::Zero),
                    component(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
                ),
            ),
            // Additive on colour; the scene alpha is kept.
            crease: make(
                crease_layout,
                "crease_fragment",
                blend(
                    component(wgpu::BlendFactor::One, wgpu::BlendFactor::One),
                    component(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
                ),
            ),
        }
    }
}

/// The opaque outline prepass of the last primary draw, read back, with a CPU reference
/// of the edge tests. The reference follows `outline.wgsl` with the same `f32`
/// arithmetic, so the two agree except where a value lies within rounding of a
/// threshold; fixtures keep clear of those.
#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
pub struct OutlinePrepass {
    pub size: [u32; 2],
    /// Packed 24-bit depth per pixel, row by row from the top left.
    pub depth: Vec<u32>,
    /// Exact 32-bit identities: the owner in the upper 16 bits, the instance in the lower.
    pub ids: Vec<u32>,
    /// Octahedral normal bytes (RG) per pixel; empty without crease lines.
    pub normals: Vec<[u8; 2]>,
    pub(super) styles: Vec<[f32; 4]>,
    pub(super) params: Params,
}
#[cfg(not(target_arch = "wasm32"))]
impl OutlinePrepass {
    fn at(&self, x: i32, y: i32) -> Option<usize> {
        let [w, h] = self.size;
        (x >= 0 && y >= 0 && x < w as i32 && y < h as i32)
            .then(|| (y as u32 * w + x as u32) as usize)
    }
    fn position(&self, x: i32, y: i32, packed: u32) -> Vec3 {
        let params = &self.params;
        let ndc = Vec2::new(
            (x as f32 + 0.5 - params.viewport[0]) / params.viewport[2] * 2. - 1.,
            1. - (y as f32 + 0.5 - params.viewport[1]) / params.viewport[3] * 2.,
        );
        let h = Mat4::from_cols_array_2d(&params.inverse_view_projection)
            * Vec4::new(ndc.x, ndc.y, packed as f32 / 16_777_215., 1.);
        h.truncate() / h.w
    }
    fn view_depth(&self, position: Vec3) -> f32 {
        Vec3::from_slice(&self.params.depth_row).dot(position) + self.params.depth_row[3]
    }
    fn style(&self, id: u32) -> [f32; 4] {
        self.styles[(id >> 16) as usize - 1]
    }
    /// The `DstColor x strength` multiplier of the owner of `id`, or `None` for a flat colour.
    pub fn strength(&self, id: u32) -> Option<f32> {
        let style = self.style(id);
        style_is_strength(style).then_some(style[0])
    }
    /// The decoded octahedral normal of a pixel.
    pub fn normal(&self, x: i32, y: i32) -> Vec3 {
        let [r, g] = self.normals[self.at(x, y).expect("pixel inside the target")];
        let f = Vec2::new(f32::from(r) / 255., f32::from(g) / 255.) * 2. - Vec2::ONE;
        let mut n = Vec3::new(f.x, f.y, 1. - f.x.abs() - f.y.abs());
        if n.z < 0. {
            let sign = |v: f32| if v >= 0. { 1. } else { -1. };
            n = Vec3::new(
                (1. - n.y.abs()) * sign(n.x),
                (1. - n.x.abs()) * sign(n.y),
                n.z,
            );
        }
        n.normalize()
    }
    /// The identity of the source silhouette that paints pixel `(x, y)`, or 0.
    pub fn source(&self, x: i32, y: i32) -> u32 {
        let center = self.at(x, y).expect("pixel inside the target");
        let (center_id, center_depth) = (self.ids[center], self.depth[center]);
        let pixel_mode = self.params.pixel_outlines();
        let manhattan = pixel_mode && self.params.mode[1] < 0.5;
        let center_view = self.view_depth(self.position(x, y, center_depth));
        let (mut selected, mut best_depth, mut best_distance) = (0u32, 16_777_216u32, 9i32);
        for dy in -4..=4i32 {
            for dx in -4..=4i32 {
                let Some(index) = self.at(x + dx, y + dy) else {
                    continue;
                };
                let id = self.ids[index];
                if id >> 16 == 0 || id == center_id {
                    continue;
                }
                let radius = if manhattan {
                    dx.abs() + dy.abs()
                } else {
                    dx.abs().max(dy.abs())
                };
                if radius as f32 > style_width(self.style(id)) {
                    continue;
                }
                let depth = self.depth[index];
                if pixel_mode {
                    let source_view = self.view_depth(self.position(x + dx, y + dy, depth));
                    let [threshold, slope, ..] = self.params.thresholds;
                    if center_view - source_view <= threshold + slope * source_view {
                        continue;
                    }
                } else if depth > (center_depth + 1).min(16_777_215) {
                    continue;
                }
                if depth < best_depth
                    || (depth == best_depth
                        && (radius < best_distance || (radius == best_distance && id < selected)))
                {
                    (selected, best_depth, best_distance) = (id, depth, radius);
                }
            }
        }
        selected
    }
    /// Per pixel, row by row: the identity [`Self::source`] selects.
    pub fn sources(&self) -> Vec<u32> {
        let [w, h] = self.size;
        (0..h as i32)
            .flat_map(|y| (0..w as i32).map(move |x| (x, y)))
            .map(|(x, y)| self.source(x, y))
            .collect()
    }
    /// Per pixel, row by row: whether the crease pass marks it. Empty rows are false
    /// when the scene allocated no normal target.
    pub fn crease(&self) -> Vec<bool> {
        let [w, h] = self.size;
        (0..h as i32)
            .flat_map(|y| (0..w as i32).map(move |x| (x, y)))
            .map(|(x, y)| !self.normals.is_empty() && self.creased(x, y))
            .collect()
    }
    fn creased(&self, x: i32, y: i32) -> bool {
        let center = self.at(x, y).expect("pixel inside the target");
        let center_id = self.ids[center];
        if center_id >> 16 == 0 || style_crease(self.style(center_id)) <= 0. {
            return false;
        }
        let center_position = self.position(x, y, self.depth[center]);
        let center_view = self.view_depth(center_position);
        let center_normal = self.normal(x, y);
        let [threshold, slope, normal_threshold, _] = self.params.thresholds;
        let tolerance = threshold + slope * center_view;
        let square = self.params.mode[1] > 0.5;
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                if (dx == 0 && dy == 0) || (!square && dx != 0 && dy != 0) {
                    continue;
                }
                let Some(index) = self.at(x + dx, y + dy) else {
                    continue;
                };
                if self.ids[index] != center_id {
                    continue;
                }
                let position = self.position(x + dx, y + dy, self.depth[index]);
                if (self.view_depth(position) - center_view).abs() > tolerance {
                    continue;
                }
                let normal = self.normal(x + dx, y + dy);
                if 1. - center_normal.dot(normal) > normal_threshold
                    && (position - center_position).dot(center_normal) < 0.
                {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entity(id: &str) -> RenderEntity {
        serde_json::from_value(serde_json::json!({"id":id,"label":"Outline","kind":"box","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"object","active":true,"material_features":{"outline":{"color":[0.1,0.2,0.3],"width":2}}})).unwrap()
    }
    #[test]
    fn owners_are_exact_sorted_and_material_style_does_not_define_identity() {
        let a = entity("a");
        let b = entity("b");
        let frame = Frame::new(&[b.clone(), a.clone()]).unwrap();
        let mut first = [0u32; 52];
        let mut second = first;
        frame.apply(&a, &mut first);
        frame.apply(&b, &mut second);
        assert_eq!(f32::from_bits(first[10]), 1.);
        assert_eq!(f32::from_bits(second[10]), 2.);
        let mut changed = a.clone();
        changed
            .material_features
            .as_mut()
            .unwrap()
            .outline
            .as_mut()
            .unwrap()
            .color = [1., 0., 0.];
        changed
            .material_features
            .as_mut()
            .unwrap()
            .outline
            .as_mut()
            .unwrap()
            .width = 4;
        let changed_frame = Frame::new(&[changed.clone(), b]).unwrap();
        let mut after = [0u32; 52];
        changed_frame.apply(&changed, &mut after);
        assert_eq!(
            first, after,
            "style edits do not change material grouping or instance data"
        );
    }
    #[test]
    fn dormant_styles_have_no_resources_and_owner_cap_is_complete() {
        let mut value = entity("dormant");
        value.material_features.as_mut().unwrap().alpha_mode = AlphaMode::Blend;
        let frame = Frame::new(&[value]).unwrap();
        assert!(!frame.enabled());
        assert!(!requirements(&[], true).unwrap().targets);
        assert!(frame.styles.is_none());
        let many: Vec<_> = (0..513).map(|index| entity(&index.to_string())).collect();
        assert!(Frame::new(&many).is_err());
        assert!(requirements(&many, false).is_err());
        assert!(requirements(&many[..512], false).unwrap().targets);
        assert_eq!(Frame::new(&many[..512]).unwrap().count(), 512);
    }

    fn styled(id: &str, style: serde_json::Value) -> RenderEntity {
        let mut value = entity(id);
        value.material_features.as_mut().unwrap().outline =
            Some(serde_json::from_value(style).unwrap());
        value
    }
    #[test]
    fn the_normal_target_needs_a_crease_owner_and_pixel_outlines() {
        let plain = [styled("a", serde_json::json!({}))];
        let creased = [
            styled("a", serde_json::json!({})),
            styled("b", serde_json::json!({"crease": 0.5})),
        ];
        let want = |targets, normals| Requirements { targets, normals };
        assert_eq!(requirements(&plain, true).unwrap(), want(true, false));
        assert_eq!(requirements(&creased, false).unwrap(), want(true, false));
        assert_eq!(requirements(&creased, true).unwrap(), want(true, true));
        let frame = Frame::new(&creased).unwrap();
        assert_eq!(frame.requirements(true), want(true, true));
        assert_eq!(frame.requirements(false), want(true, false));
        assert_eq!(
            Frame::new(&plain).unwrap().requirements(true),
            want(true, false)
        );
        let mut dormant = styled("c", serde_json::json!({"crease": 1}));
        dormant.material_features.as_mut().unwrap().alpha_mode = AlphaMode::Blend;
        assert_eq!(
            requirements(&[dormant], true).unwrap(),
            Requirements::default()
        );
    }

    #[test]
    fn style_table_packs_width_strength_mode_and_crease_in_one_float() {
        for (style, color, width, strength, crease) in [
            (serde_json::json!({}), [0.; 3], 1., false, 0.),
            (
                serde_json::json!({"color":[0.25,0.5,1],"width":4}),
                [0.25, 0.5, 1.],
                4.,
                false,
                0.,
            ),
            (
                serde_json::json!({"width":4,"crease":1}),
                [0.; 3],
                4.,
                false,
                1.,
            ),
            (
                serde_json::json!({"width":1,"strength":0.42}),
                [0.42; 3],
                1.,
                true,
                0.,
            ),
            (
                serde_json::json!({"width":3,"strength":0,"crease":0.25}),
                [0.; 3],
                3.,
                true,
                0.25,
            ),
        ] {
            let frame = Frame::new(&[styled("a", style.clone())]).unwrap();
            let packed = frame.styles.as_ref().unwrap()[0];
            assert_eq!(packed[..3], color, "{style}");
            assert_eq!(style_width(packed), width, "{style}");
            assert_eq!(style_is_strength(packed), strength, "{style}");
            assert_eq!(style_crease(packed), crease, "{style}");
        }
    }

    /// A 5x5 orthographic prepass (pixel `(x, y)` looks at the world point `(x - 2, 2 - y)`)
    /// of one owner: a plane facing the viewer for `x <= 2` and a 45 degree plane for
    /// `x >= 3` that meets it midway between columns 2 and 3, receding (a convex edge) or
    /// approaching (concave).
    fn fold(convex: bool) -> OutlinePrepass {
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 5.,
            ortho_height: 5.,
            perspective: false,
            near: 0.,
            far: 10.,
            ..Camera::default()
        };
        let settings = PixelOutlineSettings {
            enabled: true,
            depth_threshold: 0.75,
            depth_slope: 0.,
            normal_threshold: 0.2,
            kernel: OutlineKernel::Cross,
        };
        let params = Params::new(
            Some(&settings),
            camera.matrix(1.),
            [0., 0., 5., 5.],
            &camera,
        );
        let lean = if convex { 1. } else { -1. };
        let encode = |n: Vec3| {
            let e = n.truncate() / (n.x.abs() + n.y.abs() + n.z.abs()) * 0.5 + Vec2::splat(0.5);
            [(e.x * 255.).round() as u8, (e.y * 255.).round() as u8]
        };
        let mut prepass = OutlinePrepass {
            size: [5, 5],
            depth: vec![],
            ids: vec![1 << 16; 25],
            normals: vec![],
            styles: vec![[0., 0., 0., 1.5]],
            params,
        };
        for _ in 0..5 {
            for x in 0..5 {
                let (z, normal) = if x <= 2 {
                    (0., Vec3::Z)
                } else {
                    (
                        -lean * (x as f32 - 2.5),
                        Vec3::new(lean, 0., 1.).normalize(),
                    )
                };
                prepass.normals.push(encode(normal));
                prepass.depth.push((((5. - z) / 10.) * 16_777_215.) as u32);
            }
        }
        prepass
    }
    fn marked_columns(prepass: &OutlinePrepass) -> Vec<usize> {
        let mask = prepass.crease();
        (0..5)
            .filter(|x| {
                (0..5).all(|y| mask[y * 5 + x]) && (0..5).all(|y| mask[y * 5 + x] == mask[*x])
            })
            .collect()
    }
    #[test]
    fn crease_reference_marks_both_sides_of_a_convex_edge_only() {
        let convex = fold(true);
        assert_eq!(marked_columns(&convex), [2, 3]);
        assert_eq!(
            convex.crease().iter().filter(|m| **m).count(),
            10,
            "no other pixel"
        );
        assert!(
            fold(false).crease().iter().all(|m| !m),
            "a concave fold is skipped"
        );
        let mut disabled = fold(true);
        disabled.styles[0][3] = 1.;
        assert!(disabled.crease().iter().all(|m| !m), "crease 0 draws none");
        // A 1 m depth step exceeds the 0.75 m tolerance: that is a depth edge.
        let mut stepped = fold(true);
        for y in 0..5 {
            for x in 3..5 {
                stepped.depth[y * 5 + x] += (1. / 10. * 16_777_215.) as u32;
            }
        }
        assert!(stepped.crease().iter().all(|m| !m));
        let mut square = fold(true);
        square.params.mode[1] = 1.;
        assert_eq!(
            marked_columns(&square),
            [2, 3],
            "the square kernel keeps the edge"
        );
    }
    #[test]
    fn silhouette_reference_follows_depth_threshold_and_kernel() {
        // Owner 1 (5 m away) covers x < 2 and owner 2 (8 m) the rest: only owner 2's
        // neighbouring column is painted, by owner 1.
        let mut prepass = fold(true);
        prepass.styles = vec![[0., 0., 0., 1.], [0., 0., 0., 1.]];
        for y in 0..5 {
            for x in 0..5 {
                let (owner, view) = if x < 2 { (1, 5.) } else { (2, 8.) };
                prepass.ids[y * 5 + x] = owner << 16;
                prepass.depth[y * 5 + x] = ((view / 10.) * 16_777_215.) as u32;
            }
        }
        let first_row = |prepass: &OutlinePrepass| prepass.sources()[..5].to_vec();
        assert_eq!(first_row(&prepass), [0, 0, 1 << 16, 0, 0]);
        prepass.params.thresholds[0] = 3.5;
        assert_eq!(
            first_row(&prepass),
            [0; 5],
            "3 m does not exceed a 3.5 m threshold"
        );
        prepass.params.mode[0] = 0.;
        assert_eq!(
            first_row(&prepass),
            [0, 0, 1 << 16, 0, 0],
            "without pixel.outlines the thresholds are ignored"
        );
        // A near pixel at (1, 1) paints its far neighbours: four with the cross kernel,
        // eight with the square kernel.
        let mut prepass = fold(true);
        prepass.styles = vec![[0., 0., 0., 1.], [0., 0., 0., 1.]];
        prepass.depth.fill(((8. / 10.) * 16_777_215.) as u32);
        prepass.ids.fill(2 << 16);
        prepass.ids[6] = 1 << 16;
        prepass.depth[6] = ((5. / 10.) * 16_777_215.) as u32;
        let painted = |prepass: &OutlinePrepass| {
            prepass
                .sources()
                .iter()
                .filter(|id| **id == 1 << 16)
                .count()
        };
        assert_eq!(painted(&prepass), 4);
        prepass.params.mode[1] = 1.;
        assert_eq!(painted(&prepass), 8);
    }
}
