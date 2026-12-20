//! Candidate programs compile against real mesh, shadow and sprite interfaces.
//! Only the owned promise commits them; a failed candidate leaves prior handles live.
use super::interner::{AssetMap, ProgramId};
use super::{geometry_pipeline, geometry_pipeline_kind, program_shader, sprites_gpu};
use crate::sprite_programs::BoundedPipelineCache;
use engine_assets::{CompiledMaterialProgram, MaterialProgram, ProgramDomain};
use std::collections::BTreeMap;
pub(super) const MAX_PROGRAMS: usize = 32;
pub(super) const MAX_PROGRAM_BYTES: usize = 512 * 1024;
#[derive(Clone)]
pub(super) struct ColorPipelines {
    pub opaque: wgpu::RenderPipeline,
    pub opaque_culled: wgpu::RenderPipeline,
    pub blend: wgpu::RenderPipeline,
    pub sprite: wgpu::RenderPipeline,
    pub sprite_additive: wgpu::RenderPipeline,
    pub sprite_cutout: wgpu::RenderPipeline,
    pub effects: super::effect_programs::Color,
}
#[derive(Clone)]
pub(super) struct SpriteColorPipelines {
    pub sprite: wgpu::RenderPipeline,
    pub sprite_additive: wgpu::RenderPipeline,
    pub sprite_cutout: wgpu::RenderPipeline,
}
#[derive(Clone)]
pub(super) struct SpritePipelines {
    pub ldr: SpriteColorPipelines,
    pub hdr: Option<SpriteColorPipelines>,
}
#[derive(Clone)]
pub(super) struct Program {
    pub source: MaterialProgram,
    pub compiled: CompiledMaterialProgram,
    pub surface: Option<SurfacePipelines>,
    pub post: Option<super::effects::Pipelines>,
    pub sprite: Option<SpritePipelines>,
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
    pub fn sprite_pipeline(&self, hdr: bool, additive: bool) -> &wgpu::RenderPipeline {
        if let Some(sprite) = &self.sprite {
            let color = if hdr {
                sprite.hdr.as_ref().unwrap_or(&sprite.ldr)
            } else {
                &sprite.ldr
            };
            return if additive {
                &color.sprite_additive
            } else {
                &color.sprite
            };
        }
        let surface = self.surface();
        let color = if hdr {
            surface.hdr.as_ref().unwrap_or(&surface.ldr)
        } else {
            &surface.ldr
        };
        if additive {
            &color.sprite_additive
        } else {
            &color.sprite
        }
    }
    pub fn sprite_cutout_pipeline(&self, hdr: bool) -> &wgpu::RenderPipeline {
        if let Some(sprite) = &self.sprite {
            let color = if hdr {
                sprite.hdr.as_ref().unwrap_or(&sprite.ldr)
            } else {
                &sprite.ldr
            };
            return &color.sprite_cutout;
        }
        let surface = self.surface();
        let color = if hdr {
            surface.hdr.as_ref().unwrap_or(&surface.ldr)
        } else {
            &surface.ldr
        };
        &color.sprite_cutout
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
    pub sprite_pipelines: BoundedPipelineCache<([u8; 32], bool), SpritePipelines>,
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
pub(super) struct PrepareRequest<'a> {
    pub source: MaterialProgram,
    pub compiled: CompiledMaterialProgram,
    pub layouts: Layouts<'a>,
    pub hdr: bool,
    pub bytes: usize,
    pub asset_id: &'a str,
    pub cached_sprite: Option<SpritePipelines>,
}
pub(super) fn prepare(device: &wgpu::Device, request: PrepareRequest<'_>) -> Program {
    let PrepareRequest {
        source,
        compiled,
        layouts,
        hdr,
        bytes,
        asset_id,
        cached_sprite,
    } = request;
    let shader_stages = match source.domain {
        ProgramDomain::Post => vec!["post"],
        ProgramDomain::Sprite => vec!["sprite", "tilemap"],
        ProgramDomain::Surface => vec!["mesh", "shadow", "sprite", "particle", "trail"],
    };
    let metadata = serde_json::json!({
        "asset": asset_id,
        "kind": "material_program",
        "texture_ids": compiled.texture_bindings.iter().map(|binding| &binding.asset).collect::<Vec<_>>(),
        "parameter_bindings": compiled.parameter_bindings,
        "texture_bindings": compiled.texture_bindings,
        "stats": compiled.stats,
        "domain": source.domain,
        "shader_stages": shader_stages,
        "vertex_deformation": source.vertex.is_some(),
    }).to_string();
    if source.domain == ProgramDomain::Sprite {
        let sprite = cached_sprite.unwrap_or_else(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Candidate 2D sprite shader program"),
                source: wgpu::ShaderSource::Wgsl(
                    program_shader::sprite_domain(&compiled.wgsl).into(),
                ),
            });
            let sprite_layouts = sprites_gpu::Layouts {
                camera: layouts.camera,
                texture: layouts.texture,
                material: layouts.material,
                soft: layouts.soft,
            };
            let build_color = |format| SpriteColorPipelines {
                sprite: sprites_gpu::pipeline_with_shader(
                    device,
                    &shader,
                    sprites_gpu::Layouts {
                        camera: sprite_layouts.camera,
                        texture: sprite_layouts.texture,
                        material: sprite_layouts.material,
                        soft: sprite_layouts.soft,
                    },
                    false,
                    false,
                    None,
                    format,
                ),
                sprite_additive: sprites_gpu::pipeline_with_shader(
                    device,
                    &shader,
                    sprites_gpu::Layouts {
                        camera: sprite_layouts.camera,
                        texture: sprite_layouts.texture,
                        material: sprite_layouts.material,
                        soft: sprite_layouts.soft,
                    },
                    false,
                    true,
                    None,
                    format,
                ),
                sprite_cutout: sprites_gpu::cutout_pipeline_with_shader(
                    device,
                    &shader,
                    sprites_gpu::Layouts {
                        camera: sprite_layouts.camera,
                        texture: sprite_layouts.texture,
                        material: sprite_layouts.material,
                        soft: sprite_layouts.soft,
                    },
                    sprites_gpu::Cutout::Color,
                    format,
                ),
            };
            SpritePipelines {
                ldr: build_color(wgpu::TextureFormat::Rgba8Unorm),
                hdr: hdr.then(|| build_color(wgpu::TextureFormat::Rgba16Float)),
            }
        });
        return Program {
            source,
            compiled,
            surface: None,
            post: None,
            sprite: Some(sprite),
            bytes,
            metadata,
        };
    }
    if source.domain == ProgramDomain::Post {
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
            sprite: None,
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
        opaque_culled: super::geometry_pipeline_mode(
            device,
            &shader,
            &layout,
            format,
            super::GeometryPass::OpaqueCulled,
        ),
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
        sprite: None,
        bytes,
        metadata,
    }
}
