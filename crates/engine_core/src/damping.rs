//! Captured scalar/vector motion toward a target held constant for one sample.
//! Pure values: callers own clocks, lifetimes, resets and checkpoint storage.
use serde::{Deserialize, Serialize};

mod angular;
pub use angular::{AngularDampingSettings, DampedAngle, DampedRotation};

pub const MAX_DAMPING_VALUE: f32 = 100_000.;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DampingSettings {
    /// Seconds defining natural frequency omega = 2 / response_seconds.
    /// This is a response parameter, not a deadline for reaching the target.
    pub response_seconds: f32,
    /// Caps analytic displacement / dt and outgoing velocity magnitude.
    pub max_speed: f32,
}

impl DampingSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !self.response_seconds.is_finite()
            || !(0.001..=60.).contains(&self.response_seconds)
            || !self.max_speed.is_finite()
            || !(0.001..=MAX_DAMPING_VALUE).contains(&self.max_speed)
        {
            return Err(
                "Damping requires response_seconds 0.001..60 and max_speed 0.001..100000".into(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DampedScalar {
    pub value: f32,
    pub velocity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DampedVector3 {
    pub value: [f32; 3],
    pub velocity: [f32; 3],
}

fn bounded(values: &[f32]) -> Result<(), String> {
    if values
        .iter()
        .any(|v| !v.is_finite() || v.abs() > MAX_DAMPING_VALUE)
    {
        return Err(
            "Damping values and velocity components must be finite within +/-100000".into(),
        );
    }
    Ok(())
}

impl DampedScalar {
    /// An explicit reset to a value with zero momentum. Does not sample a target.
    pub fn at(value: f32) -> Result<Self, String> {
        let state = Self {
            value,
            velocity: 0.,
        };
        state.validate()?;
        Ok(state)
    }

    pub fn validate(&self) -> Result<(), String> {
        bounded(&[self.value, self.velocity])
    }

    /// Returns a candidate; errors cannot change the caller's state.
    pub fn step(&self, target: f32, dt: f32, settings: DampingSettings) -> Result<Self, String> {
        let (value, velocity) = step([self.value], [self.velocity], [target], dt, settings)?;
        Ok(Self {
            value: value[0],
            velocity: velocity[0],
        })
    }
}

impl DampedVector3 {
    /// An explicit reset to a value with zero world/vector-space momentum.
    pub fn at(value: [f32; 3]) -> Result<Self, String> {
        let state = Self {
            value,
            velocity: [0.; 3],
        };
        state.validate()?;
        Ok(state)
    }

    pub fn validate(&self) -> Result<(), String> {
        bounded(&self.value)?;
        bounded(&self.velocity)
    }

    /// Speed limits use vector magnitude, not independent per-axis limits.
    pub fn step(
        &self,
        target: [f32; 3],
        dt: f32,
        settings: DampingSettings,
    ) -> Result<Self, String> {
        let (value, velocity) = step(self.value, self.velocity, target, dt, settings)?;
        Ok(Self { value, velocity })
    }
}

fn limit<const N: usize>(values: &mut [f64; N], maximum: f64) {
    let length = libm::sqrt(values.iter().map(|v| v * v).sum());
    if length > maximum {
        let scale = maximum / length;
        for value in values {
            *value *= scale;
        }
    }
}

fn step<const N: usize>(
    value: [f32; N],
    velocity: [f32; N],
    target: [f32; N],
    dt: f32,
    settings: DampingSettings,
) -> Result<([f32; N], [f32; N]), String> {
    settings.validate()?;
    bounded(&value)?;
    bounded(&velocity)?;
    bounded(&target)?;
    if !dt.is_finite() || !(0. ..=1.).contains(&dt) {
        return Err("Damping sample dt must be finite in 0..1 seconds".into());
    }
    if dt == 0. {
        return Ok((value, velocity));
    }
    // Exact critically damped solution for a stationary target over this dt:
    // y(t) = (y0 + (v0 + omega*y0)*t) * exp(-omega*t).
    // f64 intermediates avoid large omega/offset products losing f32 precision;
    // pinned libm and explicit operations keep the native/Wasm arithmetic shared.
    let omega = 2. / f64::from(settings.response_seconds);
    let dt = f64::from(dt);
    let decay = libm::exp(-omega * dt);
    let mut displacement = [0.; N];
    let mut next_velocity = [0.; N];
    for i in 0..N {
        let offset = f64::from(value[i]) - f64::from(target[i]);
        let j = f64::from(velocity[i]) + omega * offset;
        displacement[i] = (offset + j * dt) * decay - offset;
        next_velocity[i] = (f64::from(velocity[i]) - omega * j * dt) * decay;
    }
    // The optional kinematic cap changes the analytic trajectory when active.
    // Apply both caps before rounding back to the engine's f32 values.
    limit(&mut displacement, f64::from(settings.max_speed) * dt);
    limit(&mut next_velocity, f64::from(settings.max_speed));
    let value = std::array::from_fn(|i| (f64::from(value[i]) + displacement[i]) as f32);
    let velocity = next_velocity.map(|v| v as f32);
    bounded(&value)?;
    bounded(&velocity)?;
    Ok((value, velocity))
}
