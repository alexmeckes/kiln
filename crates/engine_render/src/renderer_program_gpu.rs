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
    pub opaque: super::pipelines::VertexPipelinePair,
    pub opaque_culled: super::pipelines::VertexPipelinePair,
    pub blend: super::pipelines::VertexPipelinePair,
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
pub(super) struct TiledSurfaceEnsureParams<'a> {
    pub camera_layout: &'a wgpu::BindGroupLayout,
    pub tiled_shadow_layout: &'a wgpu::BindGroupLayout,
    pub material_layout: &'a wgpu::BindGroupLayout,
    pub skin_layout: &'a wgpu::BindGroupLayout,
    pub accumulation: super::post::Accumulation,
    pub sample_count: u32,
    pub weighted: bool,
    pub pipeline_cache: Option<&'a wgpu::PipelineCache>,
}

#[derive(Clone)]
pub(super) struct TiledSurfaceColorPipelines {
    pub opaque: super::pipelines::VertexPipelinePair,
    pub opaque_culled: super::pipelines::VertexPipelinePair,
    pub blend: super::pipelines::VertexPipelinePair,
}
#[derive(Clone)]
pub(super) struct SurfacePipelines {
    pub ldr: ColorPipelines,
    pub hdr: Option<ColorPipelines>,
    pub msaa_ldr: Option<Box<ColorPipelines>>,
    pub msaa_hdr: Option<Box<ColorPipelines>>,
    pub tiled_ldr: Option<Box<TiledSurfaceColorPipelines>>,
    pub tiled_hdr: Option<Box<TiledSurfaceColorPipelines>>,
    pub tiled_srgb: Option<Box<TiledSurfaceColorPipelines>>,
    pub tiled_msaa_ldr: Option<Box<TiledSurfaceColorPipelines>>,
    pub tiled_msaa_hdr: Option<Box<TiledSurfaceColorPipelines>>,
    pub tiled_oit: Option<super::oit::MeshPair>,
    pub oit: Option<super::oit::MeshPair>,
    pub effects_oit: Option<super::effect_programs::Weighted>,
    pub shadow: super::pipelines::VertexPipelinePair,
    pub soft_depth: super::pipelines::VertexPipelinePair,
    pub outline_depth: super::pipelines::VertexPipelinePair,
    pub outline_normals: super::pipelines::VertexPipelinePair,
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
    pub fn surface_color_tiled(
        &self,
        accumulation: super::post::Accumulation,
        sample_count: u32,
    ) -> &TiledSurfaceColorPipelines {
        let surface = self.surface();
        if sample_count == 4 {
            match accumulation {
                super::post::Accumulation::Rgba16Float => surface
                    .tiled_msaa_hdr
                    .as_deref()
                    .or(surface.tiled_msaa_ldr.as_deref())
                    .expect("tiled MSAA surface pipelines prepared before drawing"),
                _ => surface
                    .tiled_msaa_ldr
                    .as_deref()
                    .expect("tiled MSAA surface pipelines prepared before drawing"),
            }
        } else {
            match accumulation {
                super::post::Accumulation::Rgba16Float => surface
                    .tiled_hdr
                    .as_deref()
                    .or(surface.tiled_ldr.as_deref())
                    .expect("tiled surface pipelines prepared before drawing"),
                super::post::Accumulation::Rgba8UnormSrgb => surface
                    .tiled_srgb
                    .as_deref()
                    .expect("tiled sRGB surface pipelines prepared before drawing"),
                super::post::Accumulation::Rgba8Unorm => surface
                    .tiled_ldr
                    .as_deref()
                    .expect("tiled LDR surface pipelines prepared before drawing"),
            }
        }
    }
    pub fn ensure_tiled(
        &mut self,
        device: &wgpu::Device,
        shader_cache: &mut crate::shader_cache::ShaderModuleCache,
        params: &TiledSurfaceEnsureParams<'_>,
    ) -> u32 {
        let &TiledSurfaceEnsureParams {
            camera_layout,
            tiled_shadow_layout,
            material_layout,
            skin_layout,
            accumulation,
            sample_count,
            weighted,
            pipeline_cache,
        } = params;
        let Some(surface) = &mut self.surface else {
            return 0;
        };
        let mut compiled = 0u32;
        let need_color = if sample_count == 4 {
            match accumulation {
                super::post::Accumulation::Rgba16Float => surface.tiled_msaa_hdr.is_none(),
                _ => surface.tiled_msaa_ldr.is_none(),
            }
        } else {
            match accumulation {
                super::post::Accumulation::Rgba16Float => surface.tiled_hdr.is_none(),
                super::post::Accumulation::Rgba8UnormSrgb => surface.tiled_srgb.is_none(),
                super::post::Accumulation::Rgba8Unorm => surface.tiled_ldr.is_none(),
            }
        };
        let need_oit = weighted && surface.tiled_oit.is_none();
        if !need_color && !need_oit {
            return 0;
        }
        let mesh_wgsl = program_shader::mesh_tiled(&self.compiled.wgsl);
        let shader = shader_cache.get_or_compile(
            device,
            Some("Tiled Forward+ authored mesh material"),
            &mesh_wgsl,
        );
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Tiled Forward+ authored mesh material layout"),
            bind_group_layouts: &[
                Some(camera_layout),
                Some(tiled_shadow_layout),
                Some(material_layout),
                Some(skin_layout),
            ],
            immediate_size: 0,
        });
        if need_color {
            let format = accumulation.format();
            let built = Box::new(TiledSurfaceColorPipelines {
                opaque: super::pipelines::geometry_pipeline_mode_samples(
                    device,
                    &shader,
                    &layout,
                    format,
                    super::GeometryPass::Opaque,
                    sample_count,
                    pipeline_cache,
                ),
                opaque_culled: super::pipelines::geometry_pipeline_mode_samples(
                    device,
                    &shader,
                    &layout,
                    format,
                    super::GeometryPass::OpaqueCulled,
                    sample_count,
                    pipeline_cache,
                ),
                blend: super::pipelines::geometry_pipeline_mode_samples(
                    device,
                    &shader,
                    &layout,
                    format,
                    super::GeometryPass::Blend,
                    sample_count,
                    pipeline_cache,
                ),
            });
            if sample_count == 4 {
                match accumulation {
                    super::post::Accumulation::Rgba16Float => surface.tiled_msaa_hdr = Some(built),
                    _ => surface.tiled_msaa_ldr = Some(built),
                }
            } else {
                match accumulation {
                    super::post::Accumulation::Rgba16Float => surface.tiled_hdr = Some(built),
                    super::post::Accumulation::Rgba8UnormSrgb => surface.tiled_srgb = Some(built),
                    super::post::Accumulation::Rgba8Unorm => surface.tiled_ldr = Some(built),
                }
            }
            compiled += 3;
        }
        if need_oit {
            surface.tiled_oit = Some(super::oit::MeshPair {
                accumulation: super::geometry_pipeline_mode(
                    device,
                    &shader,
                    &layout,
                    wgpu::TextureFormat::Rgba16Float,
                    super::GeometryPass::Oit(super::oit::Phase::Accumulation),
                    pipeline_cache,
                ),
                revealage: super::geometry_pipeline_mode(
                    device,
                    &shader,
                    &layout,
                    wgpu::TextureFormat::Rgba8Unorm,
                    super::GeometryPass::Oit(super::oit::Phase::Revealage),
                    pipeline_cache,
                ),
            });
            compiled += 2;
        }
        compiled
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
        cache: layouts.cache,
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
            layouts.cache,
        ),
        opaque_culled: super::pipelines::geometry_pipeline_mode_samples(
            device,
            shader,
            layout,
            format,
            super::GeometryPass::OpaqueCulled,
            sample_count,
            layouts.cache,
        ),
        blend: super::pipelines::geometry_pipeline_mode_samples(
            device,
            shader,
            layout,
            format,
            super::GeometryPass::Blend,
            sample_count,
            layouts.cache,
        ),
        sprite: sprites_gpu::pipeline_samples_cached(
            device,
            shader_cache,
            sprites_gpu::Layouts {
                camera: layouts.camera,
                texture: layouts.texture,
                material: layouts.material,
                soft: layouts.soft,
                cache: layouts.cache,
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
                cache: layouts.cache,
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
                cache: layouts.cache,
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
    pub cache: Option<&'a wgpu::PipelineCache>,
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
                layouts.cache,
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
            layouts.cache,
        ),
        outline_normals: super::geometry_pipeline_mode(
            device,
            &shader,
            &layout,
            wgpu::TextureFormat::Rgba8Unorm,
            super::GeometryPass::OutlineNormals,
            layouts.cache,
        ),
        oit: hdr.then(|| super::oit::MeshPair {
            accumulation: super::geometry_pipeline_mode(
                device,
                &shader,
                &layout,
                wgpu::TextureFormat::Rgba16Float,
                super::GeometryPass::Oit(super::oit::Phase::Accumulation),
                layouts.cache,
            ),
            revealage: super::geometry_pipeline_mode(
                device,
                &shader,
                &layout,
                wgpu::TextureFormat::Rgba8Unorm,
                super::GeometryPass::Oit(super::oit::Phase::Revealage),
                layouts.cache,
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
            layouts.cache,
        ),
        ldr,
        hdr: hdr_color,
        msaa_ldr: None,
        msaa_hdr: None,
        tiled_ldr: None,
        tiled_hdr: None,
        tiled_srgb: None,
        tiled_msaa_ldr: None,
        tiled_msaa_hdr: None,
        tiled_oit: None,
        shadow: geometry_pipeline(
            device,
            &shader,
            &shadow_layout,
            wgpu::TextureFormat::Rgba8Unorm,
            true,
            false,
            layouts.cache,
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
