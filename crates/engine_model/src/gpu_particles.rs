//! Explicit compute-only visual particles. No per-particle simulation authority.
use serde::{Deserialize, Serialize};
pub const GPU_PARTICLE_EMITTER: &str = "engine.gpu_particle_emitter@1";
pub const GPU_PARTICLE_STATE: &str = "engine.gpu_particle_state@1";
pub const MAX_GPU_PARTICLE_EMITTERS: usize = 32;
pub const MAX_GPU_PARTICLES_PER_EMITTER: u32 = 8192;
pub const MAX_GPU_PARTICLES: u32 = 65536;
/// Bursts that can be live in one burst-mode emitter at once.
pub const MAX_GPU_PARTICLE_BURSTS: usize = 16;
/// Largest absolute burst origin coordinate, in metres.
pub const MAX_GPU_PARTICLE_BURST_ORIGIN: f32 = 100_000.;
/// How an emitter spawns particles. Loop is the original local-space repeating
/// effect and is omitted from saved sources; burst emits one-shot world-space
/// groups on request inside the emitter's `count` capacity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuParticleMode {
    #[default]
    Loop,
    Burst,
}
impl GpuParticleMode {
    fn is_loop(&self) -> bool {
        *self == Self::Loop
    }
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
    #[serde(default, skip_serializing_if = "GpuParticleMode::is_loop")]
    pub mode: GpuParticleMode,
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
/// One live burst. `age` counts accepted active ticks since emission; `serial`
/// keys its randomness so it survives earlier bursts retiring.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleBurstRecord {
    pub age: u32,
    pub count: u32,
    pub serial: u32,
    pub origin: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParticleState {
    pub source_hash: String,
    pub phase_tick: u32,
    /// Live bursts, oldest first. Always empty in loop mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bursts: Vec<GpuParticleBurstRecord>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub next_serial: u32,
}
fn is_zero(value: &u32) -> bool {
    *value == 0
}
impl GpuParticleState {
    /// Particles alive across all bursts.
    pub fn live(&self) -> u32 {
        self.bursts.iter().map(|burst| burst.count).sum()
    }
    /// Burst-list invariants that do not depend on the emitter source.
    pub fn validate_bursts(&self) -> Result<(), String> {
        let ordered = self
            .bursts
            .windows(2)
            .all(|pair| pair[0].serial < pair[1].serial && pair[0].age >= pair[1].age);
        if self.bursts.len() > MAX_GPU_PARTICLE_BURSTS
            || !ordered
            || self.bursts.iter().any(|burst| {
                burst.count == 0
                    || burst.count > MAX_GPU_PARTICLES_PER_EMITTER
                    || burst.serial >= self.next_serial
                    || burst
                        .origin
                        .iter()
                        .any(|v| !v.is_finite() || v.abs() > MAX_GPU_PARTICLE_BURST_ORIGIN)
            })
        {
            return Err("Invalid GPU particle burst list".into());
        }
        Ok(())
    }
    /// Phase and burst consistency with the emitter these inputs are pinned to.
    pub fn validate_for(&self, source: &GpuParticleEmitter) -> Result<(), String> {
        self.validate_bursts()?;
        let valid = match source.mode {
            GpuParticleMode::Loop => {
                self.phase_tick < source.lifetime_ticks
                    && self.bursts.is_empty()
                    && self.next_serial == 0
            }
            GpuParticleMode::Burst => {
                self.phase_tick == 0
                    && self
                        .bursts
                        .iter()
                        .all(|burst| burst.age < source.lifetime_ticks)
                    && u64::from(self.live()) <= u64::from(source.count)
            }
        };
        if !valid {
            return Err("GPU particle saved phase or bursts do not match the emitter".into());
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn emitter(mode: GpuParticleMode) -> GpuParticleEmitter {
        GpuParticleEmitter {
            count: 512,
            lifetime_ticks: 60,
            seed: 1,
            position_extent: [0.; 3],
            velocity_min: [0.; 3],
            velocity_max: [1.; 3],
            acceleration: [0.; 3],
            size: 0.1,
            color: [1.; 4],
            additive: false,
            playing: true,
            mode,
        }
    }
    fn burst(age: u32, count: u32, serial: u32) -> GpuParticleBurstRecord {
        GpuParticleBurstRecord {
            age,
            count,
            serial,
            origin: [1., 2., 3.],
        }
    }
    fn state(bursts: Vec<GpuParticleBurstRecord>, next_serial: u32) -> GpuParticleState {
        GpuParticleState {
            source_hash: "0".repeat(64),
            phase_tick: 0,
            bursts,
            next_serial,
        }
    }

    #[test]
    fn loop_mode_and_empty_burst_state_serialize_as_before() {
        let source = serde_json::to_value(emitter(GpuParticleMode::Loop)).unwrap();
        assert!(source.get("mode").is_none());
        let state = serde_json::to_value(state(vec![], 0)).unwrap();
        assert_eq!(state, json!({"source_hash":"0".repeat(64),"phase_tick":0}));
        let parsed: GpuParticleEmitter = serde_json::from_value(source).unwrap();
        assert_eq!(parsed.mode, GpuParticleMode::Loop);
        let burst = serde_json::to_value(emitter(GpuParticleMode::Burst)).unwrap();
        assert_eq!(burst["mode"], "burst");
        let live = serde_json::to_value(state_with_one()).unwrap();
        assert_eq!(live["bursts"][0]["origin"], json!([1.0, 2.0, 3.0]));
        assert_eq!(live["next_serial"], 1);
    }
    fn state_with_one() -> GpuParticleState {
        state(vec![burst(0, 8, 0)], 1)
    }

    #[test]
    fn burst_state_bounds_and_emitter_consistency() {
        let source = emitter(GpuParticleMode::Burst);
        assert!(source.validate().is_ok());
        assert!(
            state(vec![burst(5, 256, 0), burst(5, 256, 1)], 2)
                .validate_for(&source)
                .is_ok()
        );
        let mut ok = state(vec![burst(59, 1, 4)], 5);
        assert!(ok.validate_for(&source).is_ok());
        ok.phase_tick = 1;
        assert!(ok.validate_for(&source).is_err());
        let invalid = [
            state((0..17).map(|n| burst(1, 1, n)).collect(), 17),
            state(vec![burst(0, 0, 0)], 1),
            state(vec![burst(60, 8, 0)], 1),
            state(vec![burst(3, 8, 1), burst(3, 8, 1)], 2),
            state(vec![burst(3, 8, 2), burst(3, 8, 1)], 3),
            state(vec![burst(1, 8, 0), burst(2, 8, 1)], 2),
            state(vec![burst(1, 8, 1)], 1),
            state(vec![burst(1, 256, 0), burst(1, 257, 1)], 2),
        ];
        for state in invalid {
            assert!(state.validate_for(&source).is_err(), "{state:?}");
        }
        let mut far = state(vec![burst(0, 8, 0)], 1);
        far.bursts[0].origin = [100_001., 0., 0.];
        assert!(far.validate_bursts().is_err());
        far.bursts[0].origin = [0., f32::NAN, 0.];
        assert!(far.validate_bursts().is_err());
        // Loop emitters never carry bursts or serials.
        let looped = emitter(GpuParticleMode::Loop);
        assert!(state_with_one().validate_for(&looped).is_err());
        assert!(state(vec![], 3).validate_for(&looped).is_err());
        assert!(state(vec![], 0).validate_for(&looped).is_ok());
    }
}
