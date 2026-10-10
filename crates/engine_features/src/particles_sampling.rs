//! Pure counter-based birth sampling. New shape lanes do not alter legacy box,
//! lifetime or rotation samples. Explicit libm keeps transcendental arithmetic
//! identical in native and Wasm builds, independent of the host C library.
use super::{ParticleEmitter, ParticleShape, ParticleVelocityShape, runtime};
use glam::{Vec2, Vec3};

fn unit(source: &ParticleEmitter, serial: u32, lane: u32) -> f32 {
    runtime::sample_range(source, serial, lane, 0., 1.)
}

fn box_sample(
    source: &ParticleEmitter,
    serial: u32,
    first_lane: u32,
    min: [f32; 3],
    max: [f32; 3],
) -> Vec3 {
    Vec3::from_array(std::array::from_fn(|axis| {
        runtime::sample_range(
            source,
            serial,
            first_lane + axis as u32,
            min[axis],
            max[axis],
        )
    }))
}

fn circle(source: &ParticleEmitter, serial: u32, lane: u32) -> Vec2 {
    let angle = unit(source, serial, lane) * std::f32::consts::TAU;
    Vec2::new(libm::cosf(angle), libm::sinf(angle))
}

pub(super) fn position(source: &ParticleEmitter, serial: u32) -> Vec3 {
    match source.shape {
        ParticleShape::Box => {
            box_sample(source, serial, 1, source.position_min, source.position_max)
        }
        ParticleShape::Disk {
            inner_radius,
            outer_radius,
        } => {
            let inner_squared = inner_radius * inner_radius;
            let radius = libm::sqrtf(
                inner_squared
                    + (outer_radius * outer_radius - inner_squared) * unit(source, serial, 18),
            );
            (circle(source, serial, 16) * radius).extend(0.)
        }
        ParticleShape::Sphere {
            inner_radius,
            outer_radius,
        } => {
            let inner_cubed = inner_radius * inner_radius * inner_radius;
            let radius = libm::cbrtf(
                inner_cubed
                    + (outer_radius * outer_radius * outer_radius - inner_cubed)
                        * unit(source, serial, 18),
            );
            let z = 1. - 2. * unit(source, serial, 17);
            let ring = circle(source, serial, 16) * libm::sqrtf((1. - z * z).max(0.));
            Vec3::new(ring.x, ring.y, z) * radius
        }
    }
}

pub(super) fn velocity(source: &ParticleEmitter, serial: u32) -> Vec3 {
    match source.velocity_shape {
        ParticleVelocityShape::Box => {
            box_sample(source, serial, 4, source.velocity_min, source.velocity_max)
        }
        ParticleVelocityShape::Cone {
            axis,
            half_angle_radians,
            speed,
        } => {
            let axis = Vec3::from_array(axis).normalize();
            // Pick a well-conditioned perpendicular even at the axis poles.
            let reference = if axis.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
            let tangent = axis.cross(reference).normalize();
            let bitangent = axis.cross(tangent);
            let cosine = 1. - unit(source, serial, 24) * (1. - libm::cosf(half_angle_radians));
            let ring = circle(source, serial, 23) * libm::sqrtf((1. - cosine * cosine).max(0.));
            let direction = axis * cosine + tangent * ring.x + bitangent * ring.y;
            direction * runtime::sample_range(source, serial, 25, speed[0], speed[1])
        }
    }
}
