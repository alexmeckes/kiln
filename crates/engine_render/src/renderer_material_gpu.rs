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
        let old_blocks: [&[u32]; 4] = [
            &old.parameters,
            &old.program_parameters,
            &old.environment_parameters,
            &old.toon_parameters,
        ];
        let new_blocks: [&[u32]; 4] = [
            &new.parameters,
            &new.program_parameters,
            &new.environment_parameters,
            &new.toon_parameters,
        ];
        let mut bytes = 0;
        for ((buffer, old), new) in self.buffers.iter().zip(old_blocks).zip(new_blocks) {
            if old != new {
                // Keys contain the exact IEEE bits uploaded by initial admission.
                let data: &[u8] = bytemuck::cast_slice(new);
                queue.write_buffer(buffer, 0, data);
                bytes += data.len() as u64;
            }
        }
        bytes
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    maps: [(&wgpu::TextureView, &wgpu::Sampler); 5],
    parameters: Parameters,
    program_maps: [(&wgpu::TextureView, &wgpu::Sampler); 4],
    program_parameters: [[f32; 4]; 16],
    toon: ToonBinding<'_>,
    environment: EnvironmentBinding<'_>,
) -> Binding {
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Reusable material factors"),
        contents: bytemuck::bytes_of(&parameters),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    let mut entries = Vec::new();
    for (index, (view, sampler)) in maps.iter().enumerate() {
        entries.push(wgpu::BindGroupEntry {
            binding: index as u32 * 2,
            resource: wgpu::BindingResource::TextureView(view),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: index as u32 * 2 + 1,
            resource: wgpu::BindingResource::Sampler(sampler),
        });
    }
    entries.push(wgpu::BindGroupEntry {
        binding: 10,
        resource: buffer.as_entire_binding(),
    });
    let program_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Reusable typed material parameters"),
        contents: bytemuck::cast_slice(&program_parameters),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    entries.push(wgpu::BindGroupEntry {
        binding: 11,
        resource: program_buffer.as_entire_binding(),
    });
    for (index, (view, sampler)) in program_maps.iter().enumerate() {
        entries.push(wgpu::BindGroupEntry {
            binding: 12 + index as u32 * 2,
            resource: wgpu::BindingResource::TextureView(view),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 13 + index as u32 * 2,
            resource: wgpu::BindingResource::Sampler(sampler),
        });
    }
    for (index, (view, sampler)) in environment.maps.iter().enumerate() {
        entries.push(wgpu::BindGroupEntry {
            binding: 20 + index as u32 * 2,
            resource: wgpu::BindingResource::TextureView(view),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 21 + index as u32 * 2,
            resource: wgpu::BindingResource::Sampler(sampler),
        });
    }
    let environment_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Reusable image lighting"),
        contents: bytemuck::cast_slice(&environment.parameters),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    entries.push(wgpu::BindGroupEntry {
        binding: 24,
        resource: environment_buffer.as_entire_binding(),
    });
    entries.push(wgpu::BindGroupEntry {
        binding: 25,
        resource: wgpu::BindingResource::TextureView(toon.palette),
    });
    let toon_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Reusable toon bands and row selection"),
        contents: bytemuck::cast_slice(&toon.parameters),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    entries.push(wgpu::BindGroupEntry {
        binding: 26,
        resource: toon_buffer.as_entire_binding(),
    });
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
