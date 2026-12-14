//! Separate opaque depth avoids sampling an active depth attachment on either backend.
pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Opaque depth for soft particles"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(96),
                },
                count: None,
            },
        ],
    })
}

pub(super) fn sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor::default())
}

use std::{cell::Cell, rc::Rc};

/// Persistent per-target soft-depth uniform buffer and bind group, updated via `queue.write_buffer`.
#[derive(Clone)]
pub(super) struct Binding {
    buffer: wgpu::Buffer,
    pub group: wgpu::BindGroup,
    last_values: Rc<Cell<Option<[u32; 24]>>>,
}

impl Binding {
    pub(super) fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        depth: &wgpu::TextureView,
    ) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Soft particle view reconstruction"),
            size: 96,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Soft particle view"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: buffer.as_entire_binding(),
                },
            ],
        });
        Self {
            buffer,
            group,
            last_values: Rc::new(Cell::new(None)),
        }
    }

    pub(super) fn update(
        &self,
        queue: &wgpu::Queue,
        camera: &super::camera::Camera,
        size: [u32; 2],
        projection: glam::Mat4,
    ) {
        let mut values = [0f32; 24];
        values[..16].copy_from_slice(&projection.inverse().to_cols_array());
        values[16..20].copy_from_slice(
            &(camera.target - camera.eye())
                .normalize()
                .extend(0.)
                .to_array(),
        );
        values[20..24].copy_from_slice(&[size[0] as f32, size[1] as f32, 0., 0.]);
        let bits: [u32; 24] = bytemuck::cast(values);
        if self.last_values.get() == Some(bits) {
            return;
        }
        self.last_values.set(Some(bits));
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&values));
    }
}
