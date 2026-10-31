//! Shared authored quad geometry; camera projection is read-only renderer work.
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ParticleBillboard {
    /// Width / unstretched height. `size` remains the base height in world metres.
    pub aspect_ratio: f32,
    /// Align local +Y with velocity projected into the billboard/XY plane.
    pub velocity_aligned: bool,
    /// Add world speed times this duration to the height, capped by max_length.
    pub stretch_seconds: f32,
    pub max_length: f32,
}
impl Default for ParticleBillboard {
    fn default() -> Self {
        Self {
            aspect_ratio: 1.,
            velocity_aligned: false,
            stretch_seconds: 0.,
            max_length: 100.,
        }
    }
}
impl ParticleBillboard {
    pub fn validate(&self, peak_size: f32) -> Result<(), String> {
        if !self.aspect_ratio.is_finite()
            || !(0.0625..=16.).contains(&self.aspect_ratio)
            || !self.stretch_seconds.is_finite()
            || !(0. ..=10.).contains(&self.stretch_seconds)
            || !self.max_length.is_finite()
            || !(0.0001..=100.).contains(&self.max_length)
            || !peak_size.is_finite()
            || peak_size > self.max_length
        {
            return Err("Particle billboard requires aspect_ratio 0.0625..16, stretch_seconds 0..10 and max_length 0.0001..100 at least the largest source size".into());
        }
        Ok(())
    }
    /// Conservative radius, also covering authored rotation and any camera plane.
    pub fn radius(&self, peak_size: f32) -> f32 {
        (peak_size * self.aspect_ratio).max(if self.stretch_seconds > 0. {
            self.max_length
        } else {
            peak_size
        })
    }
}
