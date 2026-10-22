//! Explicit compute-only visual particles. No per-particle simulation authority.
use serde::{Deserialize, Serialize};
pub const GPU_PARTICLE_EMITTER: &str = "engine.gpu_particle_emitter@1";
pub const GPU_PARTICLE_STATE: &str = "engine.gpu_particle_state@1";
pub const MAX_GPU_PARTICLE_EMITTERS: usize = 32;
pub const MAX_GPU_PARTICLES_PER_EMITTER: u32 = 8192;
pub const MAX_GPU_PARTICLES: u32 = 65536;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleEmitter {
    pub count: u32,
    pub lifetime_ticks: u32,
    pub seed: u32,
    pub position_extent: [f32; 3],
    pub velocity_min: [f32; 3],
    pub velocity_max: [f32; 3],
    pub acceleration: [f32; 3],
    pub size: f32,
    pub color: [f32; 4],
    #[serde(default)]
    pub additive: bool,
    #[serde(default = "playing")]
    pub playing: bool,
}
fn playing() -> bool {
    true
}
impl GpuParticleEmitter {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_GPU_PARTICLES_PER_EMITTER).contains(&self.count)
            || !(1..=3600).contains(&self.lifetime_ticks)
        {
            return Err("GPU particles require count 1..8192 and lifetime_ticks 1..3600".into());
        }
        if !self.size.is_finite()
            || !(0.0001..=100.).contains(&self.size)
            || self
                .position_extent
                .iter()
                .any(|v| !v.is_finite() || !(0. ..=10000.).contains(v))
            || self
                .velocity_min
                .iter()
                .chain(&self.velocity_max)
                .chain(&self.acceleration)
                .any(|v| !v.is_finite() || v.abs() > 1000.)
            || (0..3).any(|i| self.velocity_min[i] > self.velocity_max[i])
            || self
                .color
                .iter()
                .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
        {
            return Err("GPU particles require finite bounded extents, ordered velocity, acceleration, size and RGBA".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleState {
    pub source_hash: String,
    pub phase_tick: u32,
}
