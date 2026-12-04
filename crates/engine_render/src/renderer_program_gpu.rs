//! Candidate programs compile against real mesh, shadow and sprite interfaces.
//! Only the owned promise commits them; a failed candidate leaves prior handles live.
use super::interner::{AssetMap, ProgramId};
use super::{geometry_pipeline, geometry_pipeline_kind, program_shader, sprites_gpu};
use engine_assets::{CompiledMaterialProgram, MaterialProgram};
use std::collections::BTreeMap;
pub(super) const MAX_PROGRAMS: usize = 32;
pub(super) const MAX_PROGRAM_BYTES: usize = 512 * 1024;
#[derive(Clone)]
pub(super) struct ColorPipelines {
    pub opaque: wgpu::RenderPipeline,
    pub blend: wgpu::RenderPipeline,
    pub sprite: wgpu::RenderPipeline,
    pub sprite_additive: wgpu::RenderPipeline,
    pub sprite_cutout: wgpu::RenderPipeline,
    pub effects: super::effect_programs::Color,
}
#[derive(Clone)]
pub(super) struct Program {
    pub source: MaterialProgram,
    pub compiled: CompiledMaterialProgram,
    pub surface: Option<SurfacePipelines>,
    pub post: Option<super::effects::Pipelines>,
    pub bytes: usize,
    pub metadata: String,
}
#[derive(Clone)]
pub(super) struct SurfacePipelines {
    pub ldr: ColorPipelines,
    pub hdr: Option<ColorPipelines>,
    pub oit: Option<super::oit::Pair>,
    pub effects_oit: Option<super::effect_programs::Weighted>,
    pub shadow: wgpu::RenderPipeline,
    pub soft_depth: wgpu::RenderPipeline,
    pub outline_depth: wgpu::RenderPipeline,
    pub outline_normals: wgpu::RenderPipeline,
}
impl Program {
    pub fn surface(&self) -> &SurfacePipelines {
        self.surface.as_ref().expect("surface domain was admitted")
    }
}
pub(super) struct Pending {
    pub id: String,
    pub epoch: u64,
    pub bytes: usize,
    #[cfg(target_arch = "wasm32")]
    pub promise: Option<js_sys::Promise>,
}
#[derive(Default)]
pub(super) struct Cache {
    pub programs: AssetMap<ProgramId, Program>,
    pub tickets: BTreeMap<u64, Pending>,
    pub generation: u64,
    pub epoch: u64,
}
pub(super) struct Layouts<'a> {
    pub camera: &'a wgpu::BindGroupLayout,
    pub shadows: &'a wgpu::BindGroupLayout,
    pub material: &'a wgpu::BindGroupLayout,
    pub skin: &'a wgpu::BindGroupLayout,
    pub texture: &'a wgpu::BindGroupLayout,
    pub post: &'a wgpu::BindGroupLayout,
    pub soft: &'a wgpu::BindGroupLayout,
}
pub(super) fn prepare(
    device: &wgpu::Device,
    source: MaterialProgram,
    compiled: CompiledMaterialProgram,
    layouts: Layouts<'_>,
    hdr: bool,
    bytes: usize,
    asset_id: &str,
) -> Program {
    let metadata = serde_json::json!({
        "asset": asset_id,
        "kind": "material_program",
        "texture_ids": compiled.texture_bindings.iter().map(|binding| &binding.asset).collect::<Vec<_>>(),
        "parameter_bindings": compiled.parameter_bindings,
        "texture_bindings": compiled.texture_bindings,
        "stats": compiled.stats,
        "domain": source.domain,
        "shader_stages": if source.domain == engine_assets::ProgramDomain::Post { vec!["post"] } else { vec!["mesh", "shadow", "sprite", "particle", "trail"] },
        "vertex_deformation": source.vertex.is_some(),
    }).to_string();
    if source.domain == engine_assets::ProgramDomain::Post {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Candidate post effect"),
            source: wgpu::ShaderSource::Wgsl(super::effects::shader(&compiled.wgsl).into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Post effect layout"),
            bind_group_layouts: &[Some(layouts.post), None, Some(layouts.material)],
            immediate_size: 0,
        });
        let pipeline = |format| {
            super::post::fullscreen_pipeline(
                device,
                &layout,
                &shader,
                "post_fragment",
                format,
                false,
            )
        };
        let post = super::effects::Pipelines {
            ldr: pipeline(wgpu::TextureFormat::Rgba8Unorm),
            hdr: hdr.then(|| pipeline(wgpu::TextureFormat::Rgba16Float)),
        };
        return Program {
            source,
            compiled,
            surface: None,
            post: Some(post),
            bytes,
            metadata,
        };
    }
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Candidate authored mesh/shadow material"),
        source: wgpu::ShaderSource::Wgsl(program_shader::mesh(&compiled.wgsl).into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Authored mesh material layout"),
        bind_group_layouts: &[
            Some(layouts.camera),
            Some(layouts.shadows),
            Some(layouts.material),
            Some(layouts.skin),
        ],
        immediate_size: 0,
    });
    let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Authored shadow material layout"),
        bind_group_layouts: &[
            Some(layouts.camera),
            None,
            Some(layouts.material),
            Some(layouts.skin),
        ],
        immediate_size: 0,
    });
    let color = |format| ColorPipelines {
        effects: super::effect_programs::color(device, &layouts, &compiled.wgsl, format),
        opaque: geometry_pipeline(device, &shader, &layout, format, false, false),
        blend: geometry_pipeline(device, &shader, &layout, format, false, true),
        sprite: sprites_gpu::pipeline(
            device,
            sprites_gpu::Layouts {
                camera: layouts.camera,
                texture: layouts.texture,
                material: layouts.material,
                soft: layouts.soft,
            },
            sprites_gpu::Configuration {
                oit: None,
                depth_test: false,
                additive: false,
                format,
                program: &compiled.wgsl,
            },
        ),
        sprite_additive: sprites_gpu::pipeline(
            device,
            sprites_gpu::Layouts {
                camera: layouts.camera,
                texture: layouts.texture,
                material: layouts.material,
                soft: layouts.soft,
            },
            sprites_gpu::Configuration {
                oit: None,
                depth_test: false,
                additive: true,
                format,
                program: &compiled.wgsl,
            },
        ),
        sprite_cutout: sprites_gpu::cutout_pipeline(
            device,
            sprites_gpu::Layouts {
                camera: layouts.camera,
                texture: layouts.texture,
                material: layouts.material,
                soft: layouts.soft,
            },
            sprites_gpu::Cutout::Color,
            format,
            &compiled.wgsl,
        ),
    };
    let surface = SurfacePipelines {
        effects_oit: hdr
            .then(|| super::effect_programs::weighted(device, &layouts, &compiled.wgsl)),
        outline_depth: super::geometry_pipeline_mode(
            device,
            &shader,
            &layout,
            wgpu::TextureFormat::Rgba8Unorm,
            super::GeometryPass::Outline,
        ),
        outline_normals: super::geometry_pipeline_mode(
            device,
            &shader,
            &layout,
            wgpu::TextureFormat::Rgba8Unorm,
            super::GeometryPass::OutlineNormals,
        ),
        oit: hdr.then(|| super::oit::Pair {
            accumulation: super::geometry_pipeline_mode(
                device,
                &shader,
                &layout,
                wgpu::TextureFormat::Rgba16Float,
                super::GeometryPass::Oit(super::oit::Phase::Accumulation),
            ),
            revealage: super::geometry_pipeline_mode(
                device,
                &shader,
                &layout,
                wgpu::TextureFormat::Rgba8Unorm,
                super::GeometryPass::Oit(super::oit::Phase::Revealage),
            ),
        }),
        soft_depth: geometry_pipeline_kind(
            device,
            &shader,
            &layout,
            wgpu::TextureFormat::Rgba8Unorm,
            false,
            false,
            true,
        ),
        ldr: color(wgpu::TextureFormat::Rgba8Unorm),
        hdr: hdr.then(|| color(wgpu::TextureFormat::Rgba16Float)),
        shadow: geometry_pipeline(
            device,
            &shader,
            &shadow_layout,
            wgpu::TextureFormat::Rgba8Unorm,
            true,
            false,
        ),
    };
    Program {
        source,
        compiled,
        surface: Some(surface),
        post: None,
        bytes,
        metadata,
    }
}
