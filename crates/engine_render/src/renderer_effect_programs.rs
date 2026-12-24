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
    layouts: &Layouts<'_>,
    program: &str,
    format: wgpu::TextureFormat,
    additive: bool,
    phase: Option<oit::Phase>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    sprites_gpu::pipeline_samples(
        device,
        sprites_gpu::Layouts {
            camera: layouts.camera,
            texture: layouts.texture,
            material: layouts.material,
            soft: layouts.soft,
        },
        sprites_gpu::Configuration {
            depth_test: true,
            additive,
            oit: phase,
            format,
            program,
        },
        sample_count,
    )
}
fn trail(
    device: &wgpu::Device,
    layouts: &Layouts<'_>,
    configuration: trails_gpu::Configuration<'_>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    trails_gpu::pipeline_samples(
        device,
        trails_gpu::Layouts {
            camera: layouts.camera,
            texture: layouts.texture,
            material: layouts.material,
            soft: layouts.soft,
        },
        configuration,
        sample_count,
    )
}
pub(super) fn color_samples(
    device: &wgpu::Device,
    layouts: &Layouts<'_>,
    program: &str,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> Color {
    let ribbon = |depth_test, additive| {
        trail(
            device,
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
        particles: particle(device, layouts, program, format, false, None, sample_count),
        additive_particles: particle(device, layouts, program, format, true, None, sample_count),
        trails: ribbon(true, false),
        additive_trails: ribbon(true, true),
        trails_xy: ribbon(false, false),
        additive_trails_xy: ribbon(false, true),
    }
}
pub(super) fn weighted(device: &wgpu::Device, layouts: &Layouts<'_>, program: &str) -> Weighted {
    let pair = |ribbon| {
        let pipeline = |phase, format| {
            if ribbon {
                trail(
                    device,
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
                particle(device, layouts, program, format, false, Some(phase), 1)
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
