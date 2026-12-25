//! Fragment-only effect variants share the material compiler and admission ticket.
//! Prepare once per immutable program; parameter edits only change material bindings.
use super::{oit, program_gpu::Layouts, sprites_gpu, trails_gpu};

#[derive(Clone)]
pub(super) struct Color {
    pub particles: wgpu::RenderPipeline,
    pub additive_particles: wgpu::RenderPipeline,
    pub trails: wgpu::RenderPipeline,
    pub additive_trails: wgpu::RenderPipeline,
    pub trails_xy: wgpu::RenderPipeline,
    pub additive_trails_xy: wgpu::RenderPipeline,
}
#[derive(Clone)]
pub(super) struct Weighted {
    pub particles: oit::Pair,
    pub trails: oit::Pair,
}
fn particle(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: &Layouts<'_>,
    configuration: sprites_gpu::Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    sprites_gpu::pipeline_samples_cached(
        device,
        shader_cache,
        sprites_gpu::Layouts {
            camera: layouts.camera,
            texture: layouts.texture,
            material: layouts.material,
            soft: layouts.soft,
            cache: layouts.cache,
        },
        configuration,
        sample_count,
    )
}
fn trail(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: &Layouts<'_>,
    configuration: trails_gpu::Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    trails_gpu::pipeline_samples_cached(
        device,
        shader_cache,
        trails_gpu::Layouts {
            camera: layouts.camera,
            texture: layouts.texture,
            material: layouts.material,
            soft: layouts.soft,
            cache: layouts.cache,
        },
        configuration,
        sample_count,
    )
}
pub(super) fn color_samples(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: &Layouts<'_>,
    program: &str,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> Color {
    let particles = particle(
        device,
        shader_cache,
        layouts,
        sprites_gpu::Configuration {
            depth_test: true,
            additive: false,
            oit: None,
            format,
            program,
        },
        sample_count,
    );
    let additive_particles = particle(
        device,
        shader_cache,
        layouts,
        sprites_gpu::Configuration {
            depth_test: true,
            additive: true,
            oit: None,
            format,
            program,
        },
        sample_count,
    );
    let mut ribbon = |depth_test, additive| {
        trail(
            device,
            shader_cache,
            layouts,
            trails_gpu::Configuration {
                depth_test,
                additive,
                oit: None,
                format,
                program,
            },
            sample_count,
        )
    };
    Color {
        particles,
        additive_particles,
        trails: ribbon(true, false),
        additive_trails: ribbon(true, true),
        trails_xy: ribbon(false, false),
        additive_trails_xy: ribbon(false, true),
    }
}
pub(super) fn weighted(
    device: &wgpu::Device,
    shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    layouts: &Layouts<'_>,
    program: &str,
) -> Weighted {
    let mut pair = |ribbon| {
        let mut pipeline = |phase, format| {
            if ribbon {
                trail(
                    device,
                    shader_cache,
                    layouts,
                    trails_gpu::Configuration {
                        depth_test: true,
                        additive: false,
                        oit: Some(phase),
                        format,
                        program,
                    },
                    1,
                )
            } else {
                particle(
                    device,
                    shader_cache,
                    layouts,
                    sprites_gpu::Configuration {
                        depth_test: true,
                        additive: false,
                        oit: Some(phase),
                        format,
                        program,
                    },
                    1,
                )
            }
        };
        oit::Pair {
            accumulation: pipeline(oit::Phase::Accumulation, wgpu::TextureFormat::Rgba16Float),
            revealage: pipeline(oit::Phase::Revealage, wgpu::TextureFormat::Rgba8Unorm),
        }
    };
    Weighted {
        particles: pair(false),
        trails: pair(true),
    }
}
