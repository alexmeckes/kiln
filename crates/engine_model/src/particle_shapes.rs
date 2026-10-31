//! Shared CPU/GPU particle birth distributions. Sampling belongs to each backend.
use serde::{Deserialize, Serialize};

/// Emitter-local birth positions. Shaped distributions require the legacy
/// position ranges to retain their defaults so there is only one authority.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParticleShape {
    #[default]
    Box,
    /// Uniform area in the local XY plane; equal radii produce a ring.
    Disk {
        inner_radius: f32,
        outer_radius: f32,
    },
    /// Uniform volume; equal radii produce a spherical surface.
    Sphere {
        inner_radius: f32,
        outer_radius: f32,
    },
}

/// Emitter-local birth velocities. Cone sampling is uniform in solid angle and
/// independent of the position shape; speed is uniform within the given range.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParticleVelocityShape {
    #[default]
    Box,
    Cone {
        axis: [f32; 3],
        half_angle_radians: f32,
        speed: [f32; 2],
    },
}

impl ParticleShape {
    pub fn is_box(&self) -> bool {
        matches!(self, Self::Box)
    }
    pub fn validate(&self) -> Result<(), String> {
        match *self {
            Self::Box => Ok(()),
            Self::Disk {
                inner_radius,
                outer_radius,
            }
            | Self::Sphere {
                inner_radius,
                outer_radius,
            } => {
                if !inner_radius.is_finite()
                    || !outer_radius.is_finite()
                    || !(0.0..=1000.).contains(&inner_radius)
                    || !(inner_radius..=1000.).contains(&outer_radius)
                {
                    return Err(
                        "Particle shape radii must be finite and ordered within 0..1000".into(),
                    );
                }
                Ok(())
            }
        }
    }
}
impl ParticleVelocityShape {
    pub fn is_box(&self) -> bool {
        matches!(self, Self::Box)
    }
    pub fn validate(&self) -> Result<(), String> {
        if let Self::Cone {
            axis,
            half_angle_radians,
            speed,
        } = *self
            && (axis.iter().any(|v| !v.is_finite() || v.abs() > 1.)
                || glam::Vec3::from_array(axis).length_squared() < 0.000001
                || !half_angle_radians.is_finite()
                || !(0.0..=std::f32::consts::PI).contains(&half_angle_radians)
                || speed
                    .iter()
                    .any(|v| !v.is_finite() || !(0.0..=100.).contains(v))
                || speed[0] > speed[1])
        {
            return Err("Particle cone requires a nonzero axis (components -1..1, length at least 0.001), half angle 0..pi and ordered speed 0..100".into());
        }
        Ok(())
    }
}
