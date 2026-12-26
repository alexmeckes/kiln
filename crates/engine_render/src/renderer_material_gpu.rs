//! Per-draw material bindings. Each map retains its own glTF sampler and encoding.
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Parameters {
    pub emissive_normal: [f32; 4],
    pub alpha: [f32; 4],
    pub occlusion: [f32; 4],
    pub transforms: [[f32; 8]; 5],
}

pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let mut entries = Vec::new();
    for map in 0..5 {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: map * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: map * 2 + 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 10,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(208),
        },
        count: None,
    });
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 11,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(256),
        },
        count: None,
    });
    for slot in 0..4 {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 12 + slot * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 13 + slot * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    for slot in 0..2 {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 20 + slot * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 21 + slot * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 24,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(208),
        },
        count: None,
    });
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 25,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    });
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 26,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new((super::toon::PARAMETER_COUNT * 4) as u64),
        },
        count: None,
    });
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 27,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    });
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: 28,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    });
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("PBR five-map material"),
        entries: &entries,
    })
}

pub(super) struct EnvironmentBinding<'a> {
    pub maps: [(&'a wgpu::TextureView, &'a wgpu::Sampler); 2],
    pub parameters: [f32; 52],
}
pub(super) struct ToonBinding<'a> {
    pub palette: &'a wgpu::TextureView,
    pub parameters: [f32; super::toon::PARAMETER_COUNT],
}
/// Own buffers alongside their group so parameter-only edits can reuse GPU objects.
pub(super) struct Binding {
    pub group: wgpu::BindGroup,
    buffers: [wgpu::Buffer; 4],
}
impl Binding {
    pub fn update(
        &self,
        queue: &wgpu::Queue,
        old: &super::MaterialKey,
        new: &super::MaterialKey,
    ) -> u64 {
        let mut old_params = old.parameters;
        super::material::encode_texture_skip_mask(
            &mut old_params,
            old.textures.map(|t| t != super::TextureKey::White),
        );
        let mut new_params = new.parameters;
        super::material::encode_texture_skip_mask(
            &mut new_params,
            new.textures.map(|t| t != super::TextureKey::White),
        );
        let old_blocks: [&[u32]; 4] = [
            &old_params,
            &old.program_parameters,
            &old.environment_parameters,
            &old.toon_parameters,
        ];
        let new_blocks: [&[u32]; 4] = [
            &new_params,
            &new.program_parameters,
            &new.environment_parameters,
            &new.toon_parameters,
        ];
        let mut bytes = 0;
        for (i, ((buffer, old_b), new_b)) in self
            .buffers
            .iter()
            .zip(old_blocks)
            .zip(new_blocks)
            .enumerate()
        {
            let changed = if i == 0 {
                old.parameters != new.parameters
            } else {
                old_b != new_b
            };
            if changed {
                // Keys contain the exact IEEE bits uploaded by initial admission.
                let data: &[u8] = bytemuck::cast_slice(new_b);
                queue.write_buffer(buffer, 0, data);
                bytes += data.len() as u64;
            }
        }
        bytes
    }
}
fn uniform_buffer(device: &wgpu::Device, label: &str, contents: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    })
}

pub(super) struct MaterialBindInputs<'a> {
    pub(super) maps: [(&'a wgpu::TextureView, &'a wgpu::Sampler); 5],
    pub(super) parameters: Parameters,
    pub(super) program_maps: [(&'a wgpu::TextureView, &'a wgpu::Sampler); 4],
    pub(super) program_parameters: [[f32; 4]; 16],
    pub(super) toon: ToonBinding<'a>,
    pub(super) environment: EnvironmentBinding<'a>,
    pub(super) brdf_lut: (&'a wgpu::TextureView, &'a wgpu::Sampler),
}

pub(super) fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    inputs: MaterialBindInputs<'_>,
) -> Binding {
    let MaterialBindInputs {
        maps,
        parameters,
        program_maps,
        program_parameters,
        toon,
        environment,
        brdf_lut,
    } = inputs;
    let buffer = uniform_buffer(
        device,
        "Reusable material factors",
        bytemuck::bytes_of(&parameters),
    );
    let program_buffer = uniform_buffer(
        device,
        "Reusable typed material parameters",
        bytemuck::cast_slice(&program_parameters),
    );
    let environment_buffer = uniform_buffer(
        device,
        "Reusable image lighting",
        bytemuck::cast_slice(&environment.parameters),
    );
    let toon_buffer = uniform_buffer(
        device,
        "Reusable toon bands and row selection",
        bytemuck::cast_slice(&toon.parameters),
    );
    let entries = [
        wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(maps[0].0),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::Sampler(maps[0].1),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(maps[1].0),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::Sampler(maps[1].1),
        },
        wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::TextureView(maps[2].0),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::Sampler(maps[2].1),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::TextureView(maps[3].0),
        },
        wgpu::BindGroupEntry {
            binding: 7,
            resource: wgpu::BindingResource::Sampler(maps[3].1),
        },
        wgpu::BindGroupEntry {
            binding: 8,
            resource: wgpu::BindingResource::TextureView(maps[4].0),
        },
        wgpu::BindGroupEntry {
            binding: 9,
            resource: wgpu::BindingResource::Sampler(maps[4].1),
        },
        wgpu::BindGroupEntry {
            binding: 10,
            resource: buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 11,
            resource: program_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 12,
            resource: wgpu::BindingResource::TextureView(program_maps[0].0),
        },
        wgpu::BindGroupEntry {
            binding: 13,
            resource: wgpu::BindingResource::Sampler(program_maps[0].1),
        },
        wgpu::BindGroupEntry {
            binding: 14,
            resource: wgpu::BindingResource::TextureView(program_maps[1].0),
        },
        wgpu::BindGroupEntry {
            binding: 15,
            resource: wgpu::BindingResource::Sampler(program_maps[1].1),
        },
        wgpu::BindGroupEntry {
            binding: 16,
            resource: wgpu::BindingResource::TextureView(program_maps[2].0),
        },
        wgpu::BindGroupEntry {
            binding: 17,
            resource: wgpu::BindingResource::Sampler(program_maps[2].1),
        },
        wgpu::BindGroupEntry {
            binding: 18,
            resource: wgpu::BindingResource::TextureView(program_maps[3].0),
        },
        wgpu::BindGroupEntry {
            binding: 19,
            resource: wgpu::BindingResource::Sampler(program_maps[3].1),
        },
        wgpu::BindGroupEntry {
            binding: 20,
            resource: wgpu::BindingResource::TextureView(environment.maps[0].0),
        },
        wgpu::BindGroupEntry {
            binding: 21,
            resource: wgpu::BindingResource::Sampler(environment.maps[0].1),
        },
        wgpu::BindGroupEntry {
            binding: 22,
            resource: wgpu::BindingResource::TextureView(environment.maps[1].0),
        },
        wgpu::BindGroupEntry {
            binding: 23,
            resource: wgpu::BindingResource::Sampler(environment.maps[1].1),
        },
        wgpu::BindGroupEntry {
            binding: 24,
            resource: environment_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 25,
            resource: wgpu::BindingResource::TextureView(toon.palette),
        },
        wgpu::BindGroupEntry {
            binding: 26,
            resource: toon_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 27,
            resource: wgpu::BindingResource::TextureView(brdf_lut.0),
        },
        wgpu::BindGroupEntry {
            binding: 28,
            resource: wgpu::BindingResource::Sampler(brdf_lut.1),
        },
    ];
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Reusable material textures and factors"),
        layout,
        entries: &entries,
    });
    Binding {
        group,
        buffers: [buffer, program_buffer, environment_buffer, toon_buffer],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toon_keeps_existing_material_uniform_layout() {
        assert_eq!(std::mem::size_of::<Parameters>(), 208);
        assert_eq!(
            std::mem::size_of::<[f32; super::super::toon::PARAMETER_COUNT]>(),
            224
        );
    }
}
