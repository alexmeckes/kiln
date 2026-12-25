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
    pub msaa_ldr: Option<Box<SpriteColorPipelines>>,
    pub msaa_hdr: Option<Box<SpriteColorPipelines>>,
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
    pub msaa_ldr: Option<Box<ColorPipelines>>,
    pub msaa_hdr: Option<Box<ColorPipelines>>,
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
    pub fn surface_color(&self, hdr: bool, sample_count: u32) -> &ColorPipelines {
        let surface = self.surface();
        if sample_count == 4 {
            if hdr {
                surface
                    .msaa_hdr
                    .as_deref()
                    .or(surface.msaa_ldr.as_deref())
                    .expect("MSAA surface pipelines prepared before drawing")
            } else {
                surface
                    .msaa_ldr
                    .as_deref()
                    .expect("MSAA surface pipelines prepared before drawing")
            }
        } else if hdr {
            surface.hdr.as_ref().unwrap_or(&surface.ldr)
        } else {
            &surface.ldr
        }
    }
    pub fn sprite_pipeline_for(
        &self,
        hdr: bool,
        additive: bool,
        sample_count: u32,
    ) -> &wgpu::RenderPipeline {
        if let Some(sprite) = &self.sprite {
            let color = if sample_count == 4 {
                if hdr {
                    sprite
                        .msaa_hdr
                        .as_deref()
                        .or(sprite.msaa_ldr.as_deref())
                        .expect("MSAA sprite pipelines prepared before drawing")
                } else {
                    sprite
                        .msaa_ldr
                        .as_deref()
                        .expect("MSAA sprite pipelines prepared before drawing")
                }
            } else if hdr {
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
        let color = self.surface_color(hdr, sample_count);
        if additive {
            &color.sprite_additive
        } else {
            &color.sprite
        }
    }
    pub fn sprite_cutout_pipeline_for(
        &self,
        hdr: bool,
        sample_count: u32,
    ) -> &wgpu::RenderPipeline {
        if let Some(sprite) = &self.sprite {
            let color = if sample_count == 4 {
                if hdr {
                    sprite
                        .msaa_hdr
                        .as_deref()
                        .or(sprite.msaa_ldr.as_deref())
                        .expect("MSAA sprite pipelines prepared before drawing")
                } else {
                    sprite
                        .msaa_ldr
                        .as_deref()
                        .expect("MSAA sprite pipelines prepared before drawing")
                }
            } else if hdr {
                sprite.hdr.as_ref().unwrap_or(&sprite.ldr)
            } else {
                &sprite.ldr
            };
            return &color.sprite_cutout;
        }
        &self.surface_color(hdr, sample_count).sprite_cutout
    }
    pub fn ensure_msaa(
        &mut self,
        device: &wgpu::Device,
        shader_cache: &mut crate::shader_cache::ShaderModuleCache,
        layouts: &Layouts<'_>,
        hdr: bool,
    ) -> u32 {
        if let Some(sprite) = &mut self.sprite {
            let use_hdr = hdr && sprite.hdr.is_some();
            let slot = if use_hdr {
                &mut sprite.msaa_hdr
            } else {
                &mut sprite.msaa_ldr
            };
            if slot.is_some() {
                return 0;
            }
            let format = if use_hdr {
                wgpu::TextureFormat::Rgba16Float
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let wgsl = program_shader::sprite_domain(&self.compiled.wgsl);
            let shader =
                shader_cache.get_or_compile(device, Some("MSAA 2D sprite shader program"), &wgsl);
            *slot = Some(Box::new(build_sprite_color_pipelines(
                device, &shader, layouts, format, 4,
            )));
            return 3;
        }
        if let Some(surface) = &mut self.surface {
            let use_hdr = hdr && surface.hdr.is_some();
            let slot = if use_hdr {
                &mut surface.msaa_hdr
            } else {
                &mut surface.msaa_ldr
            };
            if slot.is_some() {
                return 0;
            }
            let format = if use_hdr {
                wgpu::TextureFormat::Rgba16Float
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let wgsl = program_shader::mesh(&self.compiled.wgsl);
            let shader =
                shader_cache.get_or_compile(device, Some("MSAA authored mesh material"), &wgsl);
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("MSAA authored mesh material layout"),
                bind_group_layouts: &[
                    Some(layouts.camera),
                    Some(layouts.shadows),
                    Some(layouts.material),
                    Some(layouts.skin),
                ],
                immediate_size: 0,
            });
            *slot = Some(Box::new(build_surface_color_pipelines(
                device,
                shader_cache,
                SurfaceColorPipelineParams {
                    shader: &shader,
                    layout: &layout,
                    layouts,
                    wgsl: &self.compiled.wgsl,
                    format,
                    sample_count: 4,
                },
            )));
            return 12;
        }
        0
    }
}

fn build_sprite_color_pipelines(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layouts: &Layouts<'_>,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> SpriteColorPipelines {
    let make_layouts = || sprites_gpu::Layouts {
        camera: layouts.camera,
        texture: layouts.texture,
        material: layouts.material,
        soft: layouts.soft,
    };
    SpriteColorPipelines {
        sprite: sprites_gpu::pipeline_with_shader_samples(
            device,
            shader,
            make_layouts(),
            sprites_gpu::ShaderPipelineOptions {
                depth_test: false,
                additive: false,
                oit: None,
                format,
                sample_count,
            },
        ),
        sprite_additive: sprites_gpu::pipeline_with_shader_samples(
            device,
            shader,
            make_layouts(),
            sprites_gpu::ShaderPipelineOptions {
                depth_test: false,
                additive: true,
                oit: None,
                format,
                sample_count,
            },
        ),
        sprite_cutout: sprites_gpu::cutout_pipeline_with_shader_samples(
            device,
            shader,
            make_layouts(),
            sprites_gpu::Cutout::Color,
            format,
            sample_count,
        ),
    }
}

struct SurfaceColorPipelineParams<'a> {
    shader: &'a wgpu::ShaderModule,
    layout: &'a wgpu::PipelineLayout,
    layouts: &'a Layouts<'a>,
    wgsl: &'a str,
    format: wgpu::TextureFormat,
    sample_count: u32,
}

fn build_surface_color_pipelines(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    params: SurfaceColorPipelineParams<'_>,
) -> ColorPipelines {
    let SurfaceColorPipelineParams {
        shader,
        layout,
        layouts,
        wgsl,
        format,
        sample_count,
    } = params;
    ColorPipelines {
        effects: super::effect_programs::color_samples(
            device,
            shader_cache,
            layouts,
            wgsl,
            format,
            sample_count,
        ),
        opaque: super::pipelines::geometry_pipeline_mode_samples(
            device,
            shader,
            layout,
            format,
            super::GeometryPass::Opaque,
            sample_count,
        ),
        opaque_culled: super::pipelines::geometry_pipeline_mode_samples(
            device,
            shader,
            layout,
            format,
            super::GeometryPass::OpaqueCulled,
            sample_count,
        ),
        blend: super::pipelines::geometry_pipeline_mode_samples(
            device,
            shader,
            layout,
            format,
            super::GeometryPass::Blend,
            sample_count,
        ),
        sprite: sprites_gpu::pipeline_samples_cached(
            device,
            shader_cache,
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
                program: wgsl,
            },
            sample_count,
        ),
        sprite_additive: sprites_gpu::pipeline_samples_cached(
            device,
            shader_cache,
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
                program: wgsl,
            },
            sample_count,
        ),
        sprite_cutout: sprites_gpu::cutout_pipeline_samples_cached(
            device,
            shader_cache,
            sprites_gpu::Layouts {
                camera: layouts.camera,
                texture: layouts.texture,
                material: layouts.material,
                soft: layouts.soft,
            },
            sprites_gpu::Cutout::Color,
            format,
            wgsl,
            sample_count,
        ),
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
pub(super) fn prepare(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    request: PrepareRequest<'_>,
) -> Program {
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
            let wgsl = program_shader::sprite_domain(&compiled.wgsl);
            let shader = shader_cache.get_or_compile(
                device,
                Some("Candidate 2D sprite shader program"),
                &wgsl,
            );
            let build_color =
                |format| build_sprite_color_pipelines(device, &shader, &layouts, format, 1);
            SpritePipelines {
                ldr: build_color(wgpu::TextureFormat::Rgba8Unorm),
                hdr: hdr.then(|| build_color(wgpu::TextureFormat::Rgba16Float)),
                msaa_ldr: None,
                msaa_hdr: None,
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
        let wgsl = super::effects::shader(&compiled.wgsl);
        let shader = shader_cache.get_or_compile(device, Some("Candidate post effect"), &wgsl);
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
    let mesh_wgsl = program_shader::mesh(&compiled.wgsl);
    let shader = shader_cache.get_or_compile(
        device,
        Some("Candidate authored mesh/shadow material"),
        &mesh_wgsl,
    );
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
    let effects_oit = hdr
        .then(|| super::effect_programs::weighted(device, shader_cache, &layouts, &compiled.wgsl));
    let ldr = build_surface_color_pipelines(
        device,
        shader_cache,
        SurfaceColorPipelineParams {
            shader: &shader,
            layout: &layout,
            layouts: &layouts,
            wgsl: &compiled.wgsl,
            format: wgpu::TextureFormat::Rgba8Unorm,
            sample_count: 1,
        },
    );
    let hdr_color = hdr.then(|| {
        build_surface_color_pipelines(
            device,
            shader_cache,
            SurfaceColorPipelineParams {
                shader: &shader,
                layout: &layout,
                layouts: &layouts,
                wgsl: &compiled.wgsl,
                format: wgpu::TextureFormat::Rgba16Float,
                sample_count: 1,
            },
        )
    });
    let surface = SurfacePipelines {
        effects_oit,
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
        ldr,
        hdr: hdr_color,
        msaa_ldr: None,
        msaa_hdr: None,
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
