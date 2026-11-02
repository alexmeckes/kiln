//! Read the production compute output, not a CPU reimplementation of sampling.
use super::*;
use std::time::Duration;
use wgpu::util::DeviceExt;

struct Probe {
    renderer: SceneRenderer,
    pipeline: wgpu::ComputePipeline,
}
impl Probe {
    fn new() -> Self {
        let renderer = pollster::block_on(SceneRenderer::create_native_offscreen([32, 32]))
            .expect("native GPU required for particle distribution proof");
        let module = renderer
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Production particle sampling proof"),
                source: wgpu::ShaderSource::Wgsl(shader().into()),
            });
        let pipeline = renderer
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("simulate"),
                compilation_options: Default::default(),
                cache: None,
            });
        Self { renderer, pipeline }
    }
    fn sample(&self, input: Input) -> Vec<Vec3> {
        self.sample_full(input)
            .into_iter()
            .map(|p| Vec3::new(p[0], p[1], p[2]))
            .collect()
    }
    fn sample_full(&self, input: Input) -> Vec<[f32; 12]> {
        let device = &self.renderer.device;
        let input_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&input),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bytes = u64::from(input.parameters[0]) * 48;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: input_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(input.parameters[0].div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, bytes);
        let submission = self.renderer.queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(10)),
            })
            .unwrap();
        receiver
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .unwrap();
        let mapped = readback.slice(..).get_mapped_range().unwrap();
        let values: &[f32] = bytemuck::cast_slice(&mapped);
        let points = values.as_chunks::<12>().0.to_vec();
        drop(mapped);
        readback.unmap();
        points
    }
}
fn input(shape: ParticleShape, velocity: ParticleVelocityShape, age: u32) -> Input {
    let mut input = Input::zeroed();
    input.model = Mat4::IDENTITY.to_cols_array_2d();
    input.parameters = [8192, 0, 120, 42];
    input.shape = shape_input(&shape);
    input.cone = cone_input(&velocity);
    input.speed = speed_input(&velocity);
    input.emission = [1, 1, 0, 0];
    input.batches[0] = BirthBatch {
        model: input.model,
        range: [0, 8192, age, u32::MAX - 17], // exercise carry into the high serial bits
        serial: [12, 0, 0, 0],
    };
    input
}
fn mean(values: impl Iterator<Item = f32>) -> f32 {
    values.sum::<f32>() / 8192.
}
fn near(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() < tolerance,
        "{actual} differs from {expected} by >= {tolerance}"
    );
}
#[test]
fn production_gpu_shape_distributions_and_transformed_motion() {
    let probe = Probe::new();
    for (shape, power) in [
        (
            ParticleShape::Disk {
                inner_radius: 0.5,
                outer_radius: 1.,
            },
            2,
        ),
        (
            ParticleShape::Sphere {
                inner_radius: 0.5,
                outer_radius: 1.,
            },
            3,
        ),
    ] {
        let points = probe.sample(input(shape.clone(), ParticleVelocityShape::Box, 0));
        for p in &points {
            assert!(p.is_finite());
            assert!((0.49998..=1.00002).contains(&p.length()));
            if power == 2 {
                assert_eq!(p.z, 0.);
            }
        }
        // Uniform radius would fail this area/volume moment assertion.
        near(
            mean(points.iter().map(|p| p.length().powi(power))),
            (0.5f32.powi(power) + 1.) * 0.5,
            0.012,
        );
        for axis in 0..3 {
            near(mean(points.iter().map(|p| p[axis])), 0., 0.025);
            if power == 3 {
                near(
                    mean(points.iter().map(|p| p.normalize()[axis].powi(2))),
                    1. / 3.,
                    0.015,
                );
            }
        }
        let shell = if power == 2 {
            ParticleShape::Disk {
                inner_radius: 1.,
                outer_radius: 1.,
            }
        } else {
            ParticleShape::Sphere {
                inner_radius: 1.,
                outer_radius: 1.,
            }
        };
        for p in probe.sample(input(shell, ParticleVelocityShape::Box, 0)) {
            near(p.length(), 1., 0.00002);
        }
    }
    for shape in [
        ParticleShape::Disk {
            inner_radius: 0.,
            outer_radius: 0.,
        },
        ParticleShape::Sphere {
            inner_radius: 0.,
            outer_radius: 0.,
        },
    ] {
        assert!(
            probe
                .sample(input(shape, ParticleVelocityShape::Box, 0))
                .iter()
                .all(|p| *p == Vec3::ZERO)
        );
    }
    for axis in [[0., 1., 0.], [1., 0., 0.], [0.3, 0.7, -0.2]] {
        let normal = Vec3::from_array(axis).normalize();
        for angle in [0., 0.7, std::f32::consts::PI] {
            let velocity = ParticleVelocityShape::Cone {
                axis,
                half_angle_radians: angle,
                speed: [1., 2.],
            };
            let points = probe.sample(input(ParticleShape::Box, velocity.clone(), 60));
            for p in &points {
                assert!((0.99998..=2.00002).contains(&p.length()));
                assert!(p.normalize().dot(normal) >= angle.cos() - 0.00002);
            }
            near(mean(points.iter().map(|p| p.length())), 1.5, 0.015);
            near(
                mean(points.iter().map(|p| p.normalize().dot(normal))),
                (1. + angle.cos()) * 0.5,
                0.02,
            );
            // Shared shape+velocity lanes must stay independent; translation,
            // rotation, nonuniform scale and acceleration apply to the complete birth.
            let shape = ParticleShape::Disk {
                inner_radius: 0.2,
                outer_radius: 0.8,
            };
            let births = probe.sample(input(shape.clone(), ParticleVelocityShape::Box, 0));
            let mut combined = input(shape, velocity, 60);
            combined.acceleration = [0., -0.25, 0.1, 0.];
            let frame = Mat4::from_scale_rotation_translation(
                Vec3::new(2., 0.5, 1.5),
                glam::Quat::from_rotation_x(0.7),
                Vec3::new(3., -2., 1.),
            );
            combined.model = Mat4::from_translation(Vec3::splat(1000.)).to_cols_array_2d();
            combined.batches[0].model = frame.to_cols_array_2d();
            let transformed = probe.sample(combined);
            for ((birth, velocity), actual) in births.iter().zip(&points).zip(&transformed) {
                let expected =
                    frame.transform_point3(*birth + *velocity + Vec3::new(0., -0.125, 0.05));
                assert!((*actual - expected).length() < 0.0001);
            }
            assert_eq!(
                transformed,
                probe.sample(combined),
                "reconstructed GPU inputs changed output"
            );
        }
    }
}

#[test]
fn production_gpu_billboard_geometry_uses_completed_velocity_and_caps() {
    let probe = Probe::new();
    let mut input = input(ParticleShape::Box, ParticleVelocityShape::Box, 60);
    input.velocity_min = [1., 2., 0., 0.];
    input.velocity_max = input.velocity_min;
    input.acceleration = [0., 0.5, 0., 0.];
    input.billboard = [0.25, 1., 0.5, 2.];
    input.extent_size[3] = 0.5;
    input.right = [1., 0., 0., 0.];
    input.up = [0., 1., 0., 0.];
    let frame = Mat4::from_scale_rotation_translation(
        Vec3::new(2., 0.5, 1.),
        glam::Quat::from_rotation_z(0.7),
        Vec3::new(10., 4., 1.),
    );
    input.batches[0].model = frame.to_cols_array_2d();
    input.model = Mat4::from_translation(Vec3::splat(1000.)).to_cols_array_2d();
    let expected = frame.transform_vector3(Vec3::new(1., 2.5, 0.));
    for sample in probe.sample_full(input) {
        assert_eq!(sample[8], 60.);
        near(sample[3], 0.125, 0.00001);
        near(sample[9], 0.5 + expected.length() * 0.5, 0.00001);
        near(sample[10], expected.y / expected.length(), 0.00001);
        near(sample[11], -expected.x / expected.length(), 0.00001);
    }
    input.billboard[2] = 10.;
    for sample in probe.sample_full(input) {
        near(sample[9], 2., 0.00001);
    }
    input.velocity_min = [0.; 4];
    input.velocity_max = [0.; 4];
    input.acceleration = [0.; 4];
    for sample in probe.sample_full(input) {
        near(sample[9], 0.5, 0.00001);
        near(sample[10], 1., 0.00001);
        near(sample[11], 0., 0.00001);
    }
}
