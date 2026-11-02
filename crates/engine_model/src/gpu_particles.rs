//! Explicit compute-only visual particles. No per-particle simulation authority.
use crate::{ParticleBillboard, ParticleShape, ParticleVelocityShape};
use serde::{Deserialize, Serialize};
pub const GPU_PARTICLE_EMITTER: &str = "engine.gpu_particle_emitter@1";
pub const GPU_PARTICLE_STATE: &str = "engine.gpu_particle_state@1";
pub const MAX_GPU_PARTICLE_EMITTERS: usize = 32;
pub const MAX_GPU_PARTICLES_PER_EMITTER: u32 = 8192;
pub const MAX_GPU_PARTICLES: u32 = 65536;
pub const MAX_GPU_PARTICLE_CURVE_KEYS: usize = 8;

pub const MAX_GPU_PARTICLE_BATCHES: usize = 64;
pub const MAX_GPU_PARTICLE_REQUESTS: usize = 16;
pub const MAX_GPU_PARTICLE_SERIAL: u64 = (1u64 << 53) - 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuParticleSpace {
    #[default]
    Local,
    World,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleEmission {
    #[serde(default)]
    pub space: GpuParticleSpace,
    #[serde(default)]
    pub burst: u32,
    #[serde(default)]
    pub rate_per_second: u32,
    #[serde(default = "playing")]
    pub autoplay: bool,
}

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
    /// Omitted box retains the original serialized source and random lanes.
    #[serde(default, skip_serializing_if = "ParticleShape::is_box")]
    pub shape: ParticleShape,
    #[serde(default, skip_serializing_if = "ParticleVelocityShape::is_box")]
    pub velocity_shape: ParticleVelocityShape,
    #[serde(default)]
    pub position_extent: [f32; 3],
    #[serde(default)]
    pub velocity_min: [f32; 3],
    #[serde(default)]
    pub velocity_max: [f32; 3],
    pub acceleration: [f32; 3],
    pub size: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billboard: Option<ParticleBillboard>,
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
    /// None retains the legacy repeating population. Some enables finite births.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emission: Option<GpuParticleEmission>,
    /// Opaque intersection fade distance in view-space metres; zero disables it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub soft_distance: f32,
}
fn is_zero(value: &f32) -> bool {
    *value == 0.
}
fn playing() -> bool {
    true
}
impl GpuParticleEmitter {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(billboard) = &self.billboard {
            billboard.validate(
                self.size_curve
                    .iter()
                    .fold(self.size, |peak, key| peak.max(key.value)),
            )?;
        }
        self.shape.validate()?;
        self.velocity_shape.validate()?;
        if !self.shape.is_box() && self.position_extent != [0.; 3] {
            return Err("GPU disk/sphere shapes require zero position_extent; offset the emitter transform instead".into());
        }
        if !self.velocity_shape.is_box()
            && (self.velocity_min != [0.; 3] || self.velocity_max != [0.; 3])
        {
            return Err(
                "GPU cone velocity requires zero velocity_min/max; use cone speed and axis".into(),
            );
        }
        if !(1..=MAX_GPU_PARTICLES_PER_EMITTER).contains(&self.count)
            || !(1..=3600).contains(&self.lifetime_ticks)
        {
            return Err("GPU particles require count 1..8192 and lifetime_ticks 1..3600".into());
        }
        if !self.soft_distance.is_finite()
            || !(0. ..=100.).contains(&self.soft_distance)
            || !self.size.is_finite()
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
            return Err("GPU particles require finite bounded extents, ordered velocity, acceleration, size, RGBA and soft_distance 0..100".into());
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
        if self
            .emission
            .as_ref()
            .is_some_and(|e| e.burst > MAX_GPU_PARTICLES_PER_EMITTER || e.rate_per_second > 12000)
        {
            return Err("GPU emission requires burst 0..8192 and rate_per_second 0..12000".into());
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<GpuParticleStream>,
}

/// Historical inputs only: positions/velocities remain GPU-derived.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleBatch {
    pub first_serial: u64,
    pub count: u32,
    pub age_ticks: u32,
    pub birth_frame: Option<[[f32; 4]; 4]>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleStream {
    pub emitting: bool,
    pub rate_remainder: u32,
    pub next_serial: u64,
    pub dropped: u64,
    pub retired: u64,
    pub pending: Vec<u32>,
    pub batches: Vec<GpuParticleBatch>,
}
impl GpuParticleStream {
    pub fn live_count(&self) -> u32 {
        self.batches.iter().map(|b| b.count).sum()
    }
}
pub fn validate_gpu_birth_frame(frame: &[[f32; 4]; 4]) -> Result<(), String> {
    if frame
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
        || frame[0][3] != 0.
        || frame[1][3] != 0.
        || frame[2][3] != 0.
        || frame[3][3] != 1.
    {
        return Err("GPU birth frames must be finite bounded affine matrices".into());
    }
    Ok(())
}
impl GpuParticleState {
    pub fn validate(&self) -> Result<(), String> {
        if self.source_hash.len() != 64
            || !self
                .source_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.phase_tick >= 3600
        {
            return Err("Invalid GPU particle source pin or phase".into());
        }
        let Some(stream) = &self.stream else {
            return Ok(());
        };
        if stream.batches.len() > MAX_GPU_PARTICLE_BATCHES
            || stream.pending.len() > MAX_GPU_PARTICLE_REQUESTS
            || stream
                .pending
                .iter()
                .any(|n| !(1..=MAX_GPU_PARTICLES_PER_EMITTER).contains(n))
            || stream.rate_remainder >= 60
            || stream.next_serial > MAX_GPU_PARTICLE_SERIAL
            || stream.dropped > stream.next_serial
            || stream.retired > stream.next_serial - stream.dropped
        {
            return Err("GPU stream exceeds queue, clock or receipt bounds".into());
        }
        let mut live = 0u64;
        let mut end = 0u64;
        let mut previous_age = 3600;
        for batch in &stream.batches {
            if !(1..=MAX_GPU_PARTICLES_PER_EMITTER).contains(&batch.count)
                || batch.age_ticks >= previous_age
                || batch.first_serial < end
                || batch.first_serial > stream.next_serial
                || u64::from(batch.count) > stream.next_serial - batch.first_serial
            {
                return Err(
                    "GPU batches require ordered disjoint serials and decreasing bounded ages"
                        .into(),
                );
            }
            if let Some(frame) = &batch.birth_frame {
                validate_gpu_birth_frame(frame)?;
            }
            end = batch.first_serial + u64::from(batch.count);
            previous_age = batch.age_ticks;
            live += u64::from(batch.count);
        }
        if live > u64::from(MAX_GPU_PARTICLES_PER_EMITTER)
            || live != stream.next_serial - stream.dropped - stream.retired
        {
            return Err("GPU live population disagrees with emission receipts".into());
        }
        Ok(())
    }
    pub fn validate_for(&self, source: &GpuParticleEmitter) -> Result<(), String> {
        self.validate()?;
        if self.phase_tick >= source.lifetime_ticks
            || self.stream.is_some() != source.emission.is_some()
        {
            return Err("GPU saved phase/emission mode disagrees with its source".into());
        }
        if let (Some(stream), Some(emission)) = (&self.stream, &source.emission)
            && (stream.live_count() > source.count
                || stream.batches.iter().any(|b| {
                    b.age_ticks >= source.lifetime_ticks
                        || b.birth_frame.is_some() != (emission.space == GpuParticleSpace::World)
                }))
        {
            return Err("GPU saved batches disagree with capacity, lifetime or space".into());
        }
        Ok(())
    }
}
