//! Wrapped angles and world-space quaternion error damping. Quaternion updates
//! use one tangent-space sample, not an exact finite-time rigid-body solution.
use super::{DampingSettings, bounded, step};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AngularDampingSettings {
    pub response_seconds: f32,
    /// Radians/second. Caps the sampled turn / dt and outgoing velocity magnitude.
    pub max_angular_speed: f32,
}

impl AngularDampingSettings {
    fn linear(self) -> DampingSettings {
        DampingSettings {
            response_seconds: self.response_seconds,
            max_speed: self.max_angular_speed,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        self.linear().validate().map_err(|_| {
            "Angular damping requires response_seconds 0.001..60 and max_angular_speed 0.001..100000 radians/second".into()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DampedAngle {
    /// Wrapped radians in (-PI, PI], using f32 PI at the boundary.
    pub angle: f32,
    pub angular_velocity: f32,
}

fn wrap(angle: f64) -> f32 {
    // Use the public f32 boundary for both the interval and its period, so
    // exactly +/- f32::PI choose the same tie rather than adjacent floats.
    let pi = f64::from(std::f32::consts::PI);
    let value = ((angle + pi).rem_euclid(2. * pi) - pi) as f32;
    if value == -std::f32::consts::PI {
        std::f32::consts::PI
    } else if value == 0. {
        0.
    } else {
        value
    }
}

impl DampedAngle {
    /// Wrap a bounded angle and explicitly clear momentum.
    pub fn at(angle: f32) -> Result<Self, String> {
        bounded(&[angle])?;
        Ok(Self {
            angle: wrap(f64::from(angle)),
            angular_velocity: 0.,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        bounded(&[self.angle, self.angular_velocity])?;
        if self.angle <= -std::f32::consts::PI || self.angle > std::f32::consts::PI {
            return Err("Damped angle state must be wrapped to (-PI, PI] radians".into());
        }
        Ok(())
    }

    pub fn step(
        &self,
        target: f32,
        dt: f32,
        settings: AngularDampingSettings,
    ) -> Result<Self, String> {
        self.validate()?;
        settings.validate()?;
        bounded(&[target])?;
        let error = wrap(f64::from(target) - f64::from(self.angle));
        let (turn, velocity) = step(
            [0.],
            [self.angular_velocity],
            [error],
            dt,
            settings.linear(),
        )?;
        if dt == 0. {
            return Ok(*self);
        }
        Ok(Self {
            angle: wrap(f64::from(self.angle) + f64::from(turn[0])),
            angular_velocity: velocity[0],
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DampedRotation {
    /// Normalized XYZW quaternion. Equivalent signs produce the same positive-dt sample.
    pub rotation: [f32; 4],
    /// World-space axis times radians/second; not Euler-angle rates.
    pub angular_velocity: [f32; 3],
}

fn unit(rotation: [f32; 4]) -> Result<[f64; 4], String> {
    let q = rotation.map(f64::from);
    let length_squared: f64 = q.iter().map(|v| v * v).sum();
    if !length_squared.is_finite() || (length_squared - 1.).abs() > 0.0001 {
        return Err("Angular damping requires a normalized finite XYZW quaternion".into());
    }
    Ok(canonical(q))
}

// Choose a sign independently of the input representation. At an exact half
// turn use the first nonzero X/Y/Z axis, including when W is negative zero.
fn canonical(mut q: [f64; 4]) -> [f64; 4] {
    let length = libm::sqrt(q.iter().map(|v| v * v).sum());
    let sign = [q[3], q[0], q[1], q[2]]
        .into_iter()
        .find(|v| *v != 0.)
        .unwrap_or(1.);
    let divisor = if sign < 0. { -length } else { length };
    for v in &mut q {
        *v = if *v == 0. { 0. } else { *v / divisor };
    }
    q
}

fn multiply(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [x, y, z, w] = a;
    let [bx, by, bz, bw] = b;
    [
        w * bx + x * bw + y * bz - z * by,
        w * by - x * bz + y * bw + z * bx,
        w * bz + x * by - y * bx + z * bw,
        w * bw - x * bx - y * by - z * bz,
    ]
}

impl DampedRotation {
    /// Normalize/canonicalize an admitted orientation and clear world momentum.
    pub fn at(rotation: [f32; 4]) -> Result<Self, String> {
        Ok(Self {
            rotation: unit(rotation)?.map(|v| v as f32),
            angular_velocity: [0.; 3],
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        unit(self.rotation)?;
        bounded(&self.angular_velocity)
    }

    pub fn step(
        &self,
        target: [f32; 4],
        dt: f32,
        settings: AngularDampingSettings,
    ) -> Result<Self, String> {
        self.validate()?;
        settings.validate()?;
        let current = unit(self.rotation)?;
        let target = unit(target)?;
        let inverse = [-current[0], -current[1], -current[2], current[3]];
        let error = canonical(multiply(target, inverse));
        let sine = libm::sqrt(error[..3].iter().map(|v| v * v).sum());
        let factor = if sine == 0. {
            2.
        } else {
            2. * libm::atan2(sine, error[3]) / sine
        };
        let goal = std::array::from_fn(|i| (error[i] * factor) as f32);
        // Reuse the scalar/vector response and magnitude caps. Left multiplication
        // applies a world-space turn; saved velocity stays in that same frame.
        let (turn, velocity) = step([0.; 3], self.angular_velocity, goal, dt, settings.linear())?;
        if dt == 0. {
            return Ok(*self);
        }
        let turn = turn.map(f64::from);
        let angle = libm::sqrt(turn.iter().map(|v| v * v).sum());
        let factor = if angle == 0. {
            0.5
        } else {
            libm::sin(angle * 0.5) / angle
        };
        let delta = [
            turn[0] * factor,
            turn[1] * factor,
            turn[2] * factor,
            libm::cos(angle * 0.5),
        ];
        let result = Self {
            rotation: canonical(multiply(delta, current)).map(|v| v as f32),
            angular_velocity: velocity,
        };
        result.validate()?;
        Ok(result)
    }
}
