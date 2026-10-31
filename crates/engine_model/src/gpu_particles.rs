//! Explicit compute-only visual particles. No per-particle simulation authority.
use serde::{Deserialize, Serialize};
pub const GPU_PARTICLE_EMITTER: &str = "engine.gpu_particle_emitter@1";
pub const GPU_PARTICLE_STATE: &str = "engine.gpu_particle_state@1";
pub const MAX_GPU_PARTICLE_EMITTERS: usize = 32;
pub const MAX_GPU_PARTICLES_PER_EMITTER: u32 = 8192;
pub const MAX_GPU_PARTICLES: u32 = 65536;
pub const MAX_GPU_PARTICLE_CURVE_KEYS: usize = 8;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleTexture {
    pub asset: String,
    pub columns: u32,
    pub rows: u32,
    pub frame_ticks: u32,
    #[serde(default)]
    pub looped: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleScalarKey {
    pub time: f32,
    pub value: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleColorKey {
    pub time: f32,
    pub value: [f32; 4],
}
fn validate_times(times: impl Iterator<Item = f32>) -> Result<(), String> {
    // Validation also runs on sampled render inputs; avoid allocating a temporary curve.
    let mut count = 0;
    let mut previous = None;
    for time in times {
        if !time.is_finite()
            || !(0. ..=1.).contains(&time)
            || previous.is_some_and(|last| time <= last)
            || count == 0 && time != 0.
        {
            return Err("GPU particle curve times must increase from 0 to 1".into());
        }
        count += 1;
        previous = Some(time);
    }
    if count != 0 && (!(2..=MAX_GPU_PARTICLE_CURVE_KEYS).contains(&count) || previous != Some(1.)) {
        return Err("GPU particle curves require 2..8 keys with endpoints 0 and 1".into());
    }
    Ok(())
}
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<GpuParticleTexture>,
    /// Absolute world metres; empty retains constant `size`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub size_curve: Vec<GpuParticleScalarKey>,
    /// Absolute linear RGBA; empty retains `color` and its legacy alpha fade.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub color_curve: Vec<GpuParticleColorKey>,
    /// Billboard angle in radians; empty retains zero rotation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rotation_curve: Vec<GpuParticleScalarKey>,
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
        if self.texture.as_ref().is_some_and(|texture| {
            texture.asset.len() != 64
                || !texture
                    .asset
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !(1..=64).contains(&texture.columns)
                || !(1..=64).contains(&texture.rows)
                || !(1..=3600).contains(&texture.frame_ticks)
        }) {
            return Err("GPU particle texture requires lowercase SHA256, columns/rows 1..64 and frame_ticks 1..3600".into());
        }
        validate_times(self.size_curve.iter().map(|v| v.time))?;
        validate_times(self.color_curve.iter().map(|v| v.time))?;
        validate_times(self.rotation_curve.iter().map(|v| v.time))?;
        if self
            .size_curve
            .iter()
            .any(|k| !k.value.is_finite() || !(0. ..=100.).contains(&k.value))
            || self.color_curve.iter().any(|k| {
                k.value
                    .iter()
                    .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
            })
            || self
                .rotation_curve
                .iter()
                .any(|k| !k.value.is_finite() || k.value.abs() > 1000.)
        {
            return Err("GPU particle curve values require size 0..100 metres, RGBA 0..1 and rotation -1000..1000 radians".into());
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
