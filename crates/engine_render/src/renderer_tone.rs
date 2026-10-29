//! Bloom, exposure/tone mapping and FXAA. Each target owns one persistent
//! settings buffer and the bind groups for its textures, created with the
//! target; a frame only rewrites the buffer and records the passes.
use super::post::{
    DISPLAY_FORMAT, fullscreen_pass, fullscreen_pipeline, settings_buffer, texture_layout,
    uniform_layout,
};
use super::program_shader;
use bytemuck::{Pod, Zeroable};
use engine_model::PostProcessSettings;

/// Mirrors `ToneSettings` in `tone.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ToneSettings {
    tone: [f32; 4],
    tint: [f32; 4],
    bloom: [f32; 4],
}
impl ToneSettings {
    fn new(post: &PostProcessSettings, exposure: f32, hdr: bool) -> Self {
        Self {
            tone: [
                post.exposure * exposure,
                post.contrast,
                post.saturation,
                if post.tone_mapping == engine_model::ToneMapping::None {
                    1.
                } else {
                    0.
                },
            ],
            tint: [post.tint[0], post.tint[1], post.tint[2], 1.],
            bloom: [
                post.bloom.threshold,
                post.bloom.strength,
                post.bloom.radius,
                if post.bloom.enabled && hdr { 1. } else { 0. },
            ],
        }
    }
}

pub(super) struct Tone {
    layout: wgpu::BindGroupLayout,
    tone: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    bloom_hdr: Option<[wgpu::RenderPipeline; 3]>,
}

/// The textures of one target that the tone passes read and write.
pub(super) struct Textures<'a> {
    pub scene: &'a wgpu::TextureView,
    pub bloom_a: &'a wgpu::TextureView,
    pub bloom_b: &'a wgpu::TextureView,
    pub tone: &'a wgpu::TextureView,
    pub antialiased: &'a wgpu::TextureView,
}

#[derive(Clone)]
struct Stage {
    group: wgpu::BindGroup,
    output: wgpu::TextureView,
}
/// Per-target pass state: rebuilt only when the target's textures are.
#[derive(Clone)]
pub(super) struct Bindings {
    settings: wgpu::Buffer,
    bloom: [Stage; 3],
    tone: Stage,
    fxaa: Stage,
}

impl Tone {
    pub fn new(device: &wgpu::Device, hdr_supported: bool) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Tone source/bloom/settings"),
            entries: &[
                texture_layout(0),
                texture_layout(1),
                uniform_layout(2, std::mem::size_of::<ToneSettings>()),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Bloom, tone mapping and FXAA"),
            source: wgpu::ShaderSource::Wgsl(program_shader::TONE.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Tone pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |entry, format| {
            fullscreen_pipeline(device, &pipeline_layout, &shader, entry, format, false)
        };
        let bloom = |format| {
            [
                make("bloom_extract", format),
                make("bloom_horizontal", format),
                make("bloom_vertical", format),
            ]
        };
        Self {
            tone: make("tone_fragment", DISPLAY_FORMAT),
            fxaa: make("fxaa_fragment", DISPLAY_FORMAT),
            bloom_hdr: hdr_supported.then(|| bloom(wgpu::TextureFormat::Rgba16Float)),
            layout,
        }
    }

    pub fn bind(&self, device: &wgpu::Device, textures: Textures) -> Bindings {
        let settings = settings_buffer(
            device,
            std::mem::size_of::<ToneSettings>(),
            "Persistent tone settings",
        );
        let stage = |source: &wgpu::TextureView,
                     bloom: &wgpu::TextureView,
                     output: &wgpu::TextureView| Stage {
            group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Tone source binding"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(bloom),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: settings.as_entire_binding(),
                    },
                ],
            }),
            output: output.clone(),
        };
        Bindings {
            bloom: [
                stage(textures.scene, textures.scene, textures.bloom_a),
                stage(textures.bloom_a, textures.bloom_a, textures.bloom_b),
                stage(textures.bloom_b, textures.bloom_b, textures.bloom_a),
            ],
            tone: stage(textures.scene, textures.bloom_a, textures.tone),
            fxaa: stage(textures.tone, textures.tone, textures.antialiased),
            settings,
        }
    }

    /// Record bloom, tone mapping and FXAA for one target; returns the pass count.
    pub fn process(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        post: &PostProcessSettings,
        exposure: f32,
        hdr: bool,
    ) -> usize {
        queue.write_buffer(
            &bindings.settings,
            0,
            bytemuck::bytes_of(&ToneSettings::new(post, exposure, hdr)),
        );
        let mut count = 1;
        if post.bloom.enabled && hdr {
            let pipelines = self
                .bloom_hdr
                .as_ref()
                .expect("HDR targets require admitted HDR pipelines");
            for (pipeline, stage) in pipelines.iter().zip(&bindings.bloom) {
                fullscreen_pass(encoder, pipeline, &stage.group, &stage.output, "Bloom pass");
            }
            count += 3;
        }
        let stage = &bindings.tone;
        fullscreen_pass(
            encoder,
            &self.tone,
            &stage.group,
            &stage.output,
            "Final exposure and tone mapping",
        );
        if post.fxaa {
            let stage = &bindings.fxaa;
            fullscreen_pass(encoder, &self.fxaa, &stage.group, &stage.output, "FXAA");
            count += 1;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_mapping_selection_changes_only_reserved_uniform_lane() {
        let default = PostProcessSettings::default();
        let aces = ToneSettings::new(&default, 1., true);
        assert_eq!(aces.tone, [1., 1., 1., 0.]);
        let none = ToneSettings::new(
            &PostProcessSettings {
                tone_mapping: engine_model::ToneMapping::None,
                ..default
            },
            1.,
            true,
        );
        assert_eq!(&none.tone[..3], &aces.tone[..3]);
        assert_eq!(none.tone[3], 1.);
        assert_eq!(none.tint, aces.tint);
        assert_eq!(none.bloom, aces.bloom);
    }
}
