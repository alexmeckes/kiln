//! Optional silhouette targets and exact, scene-local object ownership. Outline
//! identities are presentation data; neither geometry nor picking consumes them.
use super::post;
use engine_core::RenderEntity;
use engine_model::{AlphaMode, instances::InstanceOutlineIds};
use std::collections::BTreeMap;

pub(super) const MAX_OWNERS: usize = 512;
pub(super) const STYLE_BYTES: u64 = (MAX_OWNERS * 16) as u64;

#[derive(Default)]
pub(super) struct Frame {
    owners: BTreeMap<String, u32>,
    styles: Option<Box<[[f32; 4]; MAX_OWNERS]>>,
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
/// Readiness/admission checks do not build the 8 KiB style table or clone IDs.
/// The bounded stack read set also rejects duplicate owners before publication.
pub(super) fn requires_targets(entities: &[RenderEntity]) -> Result<bool, String> {
    let mut owners: [&str; MAX_OWNERS] = [""; MAX_OWNERS];
    let mut count = 0;
    for entity in entities {
        if eligible_style(entity)?.is_none() {
            continue;
        }
        if count == MAX_OWNERS {
            return Err(format!(
                "Outlines exceed {MAX_OWNERS} active eligible owners"
            ));
        }
        owners[count] = &entity.id;
        count += 1;
    }
    owners[..count].sort_unstable();
    if owners[..count].windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Outlined sources require unique entity IDs".into());
    }
    Ok(count > 0)
}
impl Frame {
    pub fn new(entities: &[RenderEntity]) -> Result<Self, String> {
        let mut sources = BTreeMap::new();
        for entity in entities {
            let Some(style) = eligible_style(entity)? else {
                continue;
            };
            if sources.insert(entity.id.clone(), style).is_some() {
                return Err("Outlined sources require unique entity IDs".into());
            }
            if sources.len() > MAX_OWNERS {
                return Err(format!(
                    "Outlines exceed {MAX_OWNERS} active eligible owners"
                ));
            }
        }
        if sources.len() > MAX_OWNERS {
            return Err(format!(
                "Outlines exceed {MAX_OWNERS} active eligible owners"
            ));
        }
        let mut result = Self::default();
        if !sources.is_empty() {
            result.styles = Some(Box::new([[0.; 4]; MAX_OWNERS]));
        }
        for (index, (id, style)) in sources.into_iter().enumerate() {
            result.owners.insert(id, index as u32 + 1);
            result.styles.as_mut().unwrap()[index] = [
                style.color[0],
                style.color[1],
                style.color[2],
                f32::from(style.width),
            ];
        }
        Ok(result)
    }
    pub fn enabled(&self) -> bool {
        !self.owners.is_empty()
    }
    pub fn count(&self) -> usize {
        self.owners.len()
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

#[derive(Clone)]
pub(super) struct Targets {
    pub ids: wgpu::TextureView,
    styles: wgpu::Buffer,
    group: wgpu::BindGroup,
}
pub(super) struct Passes {
    layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    ldr: wgpu::RenderPipeline,
    hdr: Option<wgpu::RenderPipeline>,
    /// Compiled with the other `Rgba8UnormSrgb` scene pipelines (`ensure_srgb`).
    srgb: Option<wgpu::RenderPipeline>,
}
impl Passes {
    pub fn new(device: &wgpu::Device, hdr: bool) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Outline packed depth, identities and styles"),
            entries: &[
                post::texture_layout(0),
                post::texture_layout(1),
                post::uniform_layout(2, STYLE_BYTES as usize),
            ],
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
        let pipeline = |format| {
            post::fullscreen_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "outline_fragment",
                format,
                true,
            )
        };
        Self {
            ldr: pipeline(wgpu::TextureFormat::Rgba8Unorm),
            hdr: hdr.then(|| pipeline(wgpu::TextureFormat::Rgba16Float)),
            srgb: None,
            layout,
            shader,
            pipeline_layout,
        }
    }
    /// Compile the `Rgba8UnormSrgb` dilation pipeline once; returns how many it compiled.
    /// The shader writes linear colour, which the sRGB attachment encodes.
    pub fn ensure_srgb(&mut self, device: &wgpu::Device) -> u32 {
        if self.srgb.is_some() {
            return 0;
        }
        self.srgb = Some(post::fullscreen_pipeline(
            device,
            &self.pipeline_layout,
            &self.shader,
            "outline_fragment",
            wgpu::TextureFormat::Rgba8UnormSrgb,
            true,
        ));
        1
    }
    pub fn target(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        depth: &wgpu::TextureView,
    ) -> Targets {
        let ids = post::texture(
            device,
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            "Exact outline owner/instance identities",
        );
        let styles = post::settings_buffer(device, STYLE_BYTES as usize, "Per-view outline styles");
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Outline inputs"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&ids),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: styles.as_entire_binding(),
                },
            ],
        });
        Targets { ids, styles, group }
    }
    pub fn draw(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &Targets,
        output: &wgpu::TextureView,
        frame: &Frame,
        accumulation: post::Accumulation,
    ) {
        queue.write_buffer(
            &target.styles,
            0,
            bytemuck::cast_slice(
                frame
                    .styles
                    .as_ref()
                    .expect("enabled outline frame")
                    .as_ref(),
            ),
        );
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
            ..Default::default()
        });
        pass.set_pipeline(match accumulation {
            post::Accumulation::Rgba16Float => self.hdr.as_ref().unwrap_or(&self.ldr),
            post::Accumulation::Rgba8UnormSrgb => self
                .srgb
                .as_ref()
                .expect("sRGB outline pipeline is compiled when the configuration is admitted"),
            post::Accumulation::Rgba8Unorm => &self.ldr,
        });
        pass.set_bind_group(0, &target.group, &[]);
        pass.draw(0..3, 0..1);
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
        assert!(!requires_targets(&[]).unwrap());
        assert!(frame.styles.is_none());
        let many: Vec<_> = (0..513).map(|index| entity(&index.to_string())).collect();
        assert!(Frame::new(&many).is_err());
        assert!(requires_targets(&many).is_err());
        assert!(requires_targets(&many[..512]).unwrap());
        assert_eq!(Frame::new(&many[..512]).unwrap().count(), 512);
    }
}
