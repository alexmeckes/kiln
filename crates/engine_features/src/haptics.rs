//! Deterministic gamepad haptics / rumble envelope queue.
//!
//! Advances bounded per-player rumble envelopes deterministically each fixed
//! tick using pure `libm` math and exposes clamped, finite `(low_motor, high_motor)`
//! values in `[0.0, 1.0]` for desktop, mobile, and web gamepad hosts.

use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};

pub const HAPTICS_STATE: &str = "engine.haptics_state@1";
pub const MAX_HAPTICS_PLAYERS: usize = 8;
pub const MAX_HAPTICS_ENVELOPES: usize = 32;
pub const MIN_HAPTICS_DURATION_SEC: f32 = 0.001;
pub const MAX_HAPTICS_DURATION_SEC: f32 = 10.0;
pub const MAX_HAPTICS_DELAY_SEC: f32 = 10.0;
const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;

#[inline]
fn normalize_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

#[inline]
fn f32_wire_safe(value: f32) -> bool {
    value.is_finite() && value != -0.0
}

fn default_true() -> bool {
    true
}

fn default_one() -> f32 {
    1.0
}

fn default_duration() -> f32 {
    0.15
}

/// Deterministic modulation envelope shape for gamepad rumble motors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RumblePattern {
    /// Constant motor output for the full active window.
    #[default]
    Constant,
    /// Immediate sharp impact punch with fast quadratic/cubic roll-off.
    Impact,
    /// Heavy initial blast followed by turbulent rumbling low-frequency decay.
    Explosion,
    /// Three rhythmic tactile pulses across the envelope duration.
    Pulse,
    /// Double-thump "lub-dub" cardiac pulse followed by a quiet rest phase.
    Heartbeat,
}

/// A single bounded deterministic rumble envelope targeting one player slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RumbleEnvelope {
    pub id: u64,
    pub player_slot: u8,
    pub low_freq: f32,
    pub high_freq: f32,
    #[serde(default = "default_duration")]
    pub duration_sec: f32,
    pub delay_sec: f32,
    pub elapsed_sec: f32,
    pub pattern: RumblePattern,
}

impl Default for RumbleEnvelope {
    fn default() -> Self {
        Self {
            id: 0,
            player_slot: 0,
            low_freq: 0.0,
            high_freq: 0.0,
            duration_sec: default_duration(),
            delay_sec: 0.0,
            elapsed_sec: 0.0,
            pattern: RumblePattern::Constant,
        }
    }
}

impl RumbleEnvelope {
    /// True once this envelope has completed its delay + active duration.
    #[inline]
    pub fn is_finished(&self) -> bool {
        self.elapsed_sec >= self.delay_sec + self.duration_sec
    }

    /// Remaining total time in seconds (including any remaining delay).
    #[inline]
    pub fn remaining_sec(&self) -> f32 {
        ((self.delay_sec + self.duration_sec) - self.elapsed_sec).max(0.0)
    }

    /// Deterministically evaluate `(low_motor, high_motor)` in `[0.0, 1.0]` at
    /// `self.elapsed_sec` using pure `libm` math.
    pub fn sample(&self) -> (f32, f32) {
        if self.elapsed_sec < self.delay_sec || self.is_finished() || self.duration_sec <= 0.0 {
            return (0.0, 0.0);
        }
        let t = ((self.elapsed_sec - self.delay_sec) / self.duration_sec).clamp(0.0, 1.0);
        let (low_mul, high_mul) = pattern_curve(self.pattern, t);
        let low = normalize_zero((self.low_freq * low_mul).clamp(0.0, 1.0));
        let high = normalize_zero((self.high_freq * high_mul).clamp(0.0, 1.0));
        (
            if low.is_finite() { low } else { 0.0 },
            if high.is_finite() { high } else { 0.0 },
        )
    }
}

#[inline]
fn pattern_curve(pattern: RumblePattern, t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    match pattern {
        RumblePattern::Constant => (1.0, 1.0),
        RumblePattern::Impact => {
            let inv = 1.0 - t;
            let low = inv * inv;
            let high = low * inv;
            (low, high)
        }
        RumblePattern::Explosion => {
            let inv = 1.0 - t;
            let rumble_mod = 0.72 + 0.28 * libm::cosf(t * 9.0 * std::f32::consts::PI).abs();
            let low = libm::powf(inv, 1.35) * rumble_mod;
            let high =
                inv * inv * (0.65 + 0.35 * libm::cosf(t * 15.0 * std::f32::consts::PI).abs());
            (low.clamp(0.0, 1.0), high.clamp(0.0, 1.0))
        }
        RumblePattern::Pulse => {
            // 3 distinct bursts across [0, 1]: each cycle active on [0, 0.55), silent on [0.55, 1.0).
            let phase = (t * 3.0) - libm::floorf(t * 3.0);
            if phase < 0.55 {
                let shaped = libm::sinf((phase / 0.55) * std::f32::consts::PI);
                (shaped, shaped)
            } else {
                (0.0, 0.0)
            }
        }
        RumblePattern::Heartbeat => {
            // Double Gaussian-like "lub-dub" lobes centered at t = 0.14 and t = 0.34, quiet rest after.
            let d1 = (t - 0.14) / 0.055;
            let d2 = (t - 0.34) / 0.045;
            let lub = libm::expf(-0.5 * d1 * d1);
            let dub = 0.72 * libm::expf(-0.5 * d2 * d2);
            let low = (lub + dub).clamp(0.0, 1.0);
            let high = (0.45 * lub + 0.9 * dub).clamp(0.0, 1.0);
            (low, high)
        }
    }
}

/// Deterministic checkpointed gamepad haptics / rumble resource (`engine.haptics_state@1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HapticsState {
    pub next_id: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_one")]
    pub master_intensity: f32,
    pub envelopes: Vec<RumbleEnvelope>,
    pub motors: [[f32; 2]; MAX_HAPTICS_PLAYERS],
}

impl Default for HapticsState {
    fn default() -> Self {
        Self {
            next_id: 0,
            enabled: true,
            master_intensity: 1.0,
            envelopes: Vec::with_capacity(MAX_HAPTICS_ENVELOPES),
            motors: [[0.0; 2]; MAX_HAPTICS_PLAYERS],
        }
    }
}

impl HapticsState {
    /// Read the active clamped `(low_motor, high_motor)` intensities in `[0.0, 1.0]`
    /// for `player_slot` (`0..8`). Out-of-range slots or disabled haptics return `(0.0, 0.0)`.
    #[inline]
    pub fn active_motors(&self, player_slot: u8) -> (f32, f32) {
        if !self.enabled {
            return (0.0, 0.0);
        }
        match self.motors.get(player_slot as usize) {
            Some(&[low, high]) => (low, high),
            None => (0.0, 0.0),
        }
    }

    /// Push a validated [`RumbleEnvelope`] into the bounded queue.
    /// When full (`MAX_HAPTICS_ENVELOPES`), evicts the soonest-finishing envelope
    /// deterministically (lowest remaining time, tie-broken by lowest `id`).
    pub fn push_envelope(&mut self, mut envelope: RumbleEnvelope) -> Result<u64, String> {
        let next_id = self
            .next_id
            .checked_add(1)
            .filter(|id| *id <= SAFE_WIRE_U64)
            .ok_or("HapticsState id counter exhausted")?;
        envelope.id = next_id;
        envelope.low_freq = normalize_zero(envelope.low_freq);
        envelope.high_freq = normalize_zero(envelope.high_freq);
        envelope.duration_sec = normalize_zero(envelope.duration_sec);
        envelope.delay_sec = normalize_zero(envelope.delay_sec);
        envelope.elapsed_sec = normalize_zero(envelope.elapsed_sec);
        validate_rumble_envelope(&envelope)?;

        if self.envelopes.len() >= MAX_HAPTICS_ENVELOPES
            && let Some((evict_idx, _)) =
                self.envelopes.iter().enumerate().min_by(|(_, a), (_, b)| {
                    a.remaining_sec()
                        .total_cmp(&b.remaining_sec())
                        .then_with(|| a.id.cmp(&b.id))
                })
        {
            self.envelopes.remove(evict_idx);
        }
        self.next_id = next_id;
        self.envelopes.push(envelope);
        self.recompute_motors();
        Ok(next_id)
    }

    /// Advance all active rumble envelopes by `dt` seconds with zero heap allocations
    /// in steady state, retiring finished envelopes and recomputing per-player motors.
    pub fn step(&mut self, dt: f32) {
        if !dt.is_finite() || dt < 0.0 {
            return;
        }
        self.envelopes.retain_mut(|env| {
            env.elapsed_sec = normalize_zero(env.elapsed_sec + dt);
            !env.is_finished()
        });
        self.recompute_motors();
    }

    /// Recompute `self.motors` across all 8 player slots with zero heap allocations.
    pub fn recompute_motors(&mut self) {
        self.motors = [[0.0; 2]; MAX_HAPTICS_PLAYERS];
        if !self.enabled || !self.master_intensity.is_finite() || self.master_intensity <= 0.0 {
            return;
        }
        let master = self.master_intensity.clamp(0.0, 1.0);
        for env in &self.envelopes {
            let slot = env.player_slot as usize;
            if slot >= MAX_HAPTICS_PLAYERS {
                continue;
            }
            let (low, high) = env.sample();
            self.motors[slot][0] =
                normalize_zero((self.motors[slot][0] + low * master).clamp(0.0, 1.0));
            self.motors[slot][1] =
                normalize_zero((self.motors[slot][1] + high * master).clamp(0.0, 1.0));
        }
    }

    /// Clear all envelopes and motors for a single player slot.
    pub fn clear_player(&mut self, player_slot: u8) {
        self.envelopes.retain(|env| env.player_slot != player_slot);
        self.recompute_motors();
    }

    /// Clear all active rumble envelopes and zero all motors.
    pub fn clear_all(&mut self) {
        self.envelopes.clear();
        self.motors = [[0.0; 2]; MAX_HAPTICS_PLAYERS];
    }
}

pub fn validate_rumble_envelope(env: &RumbleEnvelope) -> Result<(), String> {
    if env.id > SAFE_WIRE_U64 {
        return Err("RumbleEnvelope id exceeds safe wire integer range".into());
    }
    if usize::from(env.player_slot) >= MAX_HAPTICS_PLAYERS {
        return Err(format!(
            "RumbleEnvelope player_slot must be in 0..{MAX_HAPTICS_PLAYERS}"
        ));
    }
    if !env.low_freq.is_finite() || !(0.0..=1.0).contains(&env.low_freq) {
        return Err("RumbleEnvelope low_freq must be finite within 0..=1".into());
    }
    if !env.high_freq.is_finite() || !(0.0..=1.0).contains(&env.high_freq) {
        return Err("RumbleEnvelope high_freq must be finite within 0..=1".into());
    }
    if !env.duration_sec.is_finite()
        || !(MIN_HAPTICS_DURATION_SEC..=MAX_HAPTICS_DURATION_SEC).contains(&env.duration_sec)
    {
        return Err(format!(
            "RumbleEnvelope duration_sec must be finite within {MIN_HAPTICS_DURATION_SEC}..={MAX_HAPTICS_DURATION_SEC}"
        ));
    }
    if !env.delay_sec.is_finite() || !(0.0..=MAX_HAPTICS_DELAY_SEC).contains(&env.delay_sec) {
        return Err(format!(
            "RumbleEnvelope delay_sec must be finite within 0..={MAX_HAPTICS_DELAY_SEC}"
        ));
    }
    if !env.elapsed_sec.is_finite()
        || env.elapsed_sec < 0.0
        || env.elapsed_sec > MAX_HAPTICS_DELAY_SEC + MAX_HAPTICS_DURATION_SEC
    {
        return Err("RumbleEnvelope elapsed_sec out of valid range".into());
    }
    Ok(())
}

pub fn validate_haptics_state(state: &HapticsState) -> Result<(), String> {
    if state.next_id > SAFE_WIRE_U64 {
        return Err("HapticsState next_id exceeds safe wire integer range".into());
    }
    if !state.master_intensity.is_finite() || !(0.0..=1.0).contains(&state.master_intensity) {
        return Err("HapticsState master_intensity must be finite within 0..=1".into());
    }
    if state.envelopes.len() > MAX_HAPTICS_ENVELOPES {
        return Err(format!(
            "HapticsState exceeds maximum of {MAX_HAPTICS_ENVELOPES} envelopes"
        ));
    }
    for env in &state.envelopes {
        if env.id == 0 || env.id > state.next_id {
            return Err("HapticsState envelope id out of sequence".into());
        }
        validate_rumble_envelope(env)?;
    }
    for &[low, high] in &state.motors {
        if !low.is_finite()
            || !(0.0..=1.0).contains(&low)
            || !high.is_finite()
            || !(0.0..=1.0).contains(&high)
        {
            return Err("HapticsState motors must be finite within 0..=1".into());
        }
    }
    Ok(())
}

fn haptics_hash_eligible(state: &HapticsState) -> bool {
    state.next_id <= SAFE_WIRE_U64
        && f32_wire_safe(state.master_intensity)
        && state
            .motors
            .iter()
            .all(|&[l, h]| f32_wire_safe(l) && f32_wire_safe(h))
        && state.envelopes.iter().all(|e| {
            e.id <= SAFE_WIRE_U64
                && f32_wire_safe(e.low_freq)
                && f32_wire_safe(e.high_freq)
                && f32_wire_safe(e.duration_sec)
                && f32_wire_safe(e.delay_sec)
                && f32_wire_safe(e.elapsed_sec)
        })
}

/// Queue a deterministic rumble envelope on `player_slot` (`0..8`).
pub fn trigger_rumble(
    world: &mut EngineWorld,
    player_slot: u8,
    low_freq: f32,
    high_freq: f32,
    duration_sec: f32,
    delay_sec: f32,
    pattern: RumblePattern,
) -> Result<u64, String> {
    let state = world
        .resource_mut::<HapticsState>()
        .ok_or("HapticsState resource is not registered; install HapticsPlugin")?;
    state.push_envelope(RumbleEnvelope {
        id: 0,
        player_slot,
        low_freq: low_freq.clamp(0.0, 1.0),
        high_freq: high_freq.clamp(0.0, 1.0),
        duration_sec,
        delay_sec,
        elapsed_sec: 0.0,
        pattern,
    })
}

/// Queue a crisp impact rumble scaled by `intensity` (`0.0..=1.0`).
pub fn trigger_impact_rumble(
    world: &mut EngineWorld,
    player_slot: u8,
    intensity: f32,
) -> Result<u64, String> {
    let scale = if intensity.is_finite() {
        intensity.clamp(0.0, 1.0)
    } else {
        return Err("Impact rumble intensity must be finite".into());
    };
    trigger_rumble(
        world,
        player_slot,
        scale,
        (scale * 0.85).clamp(0.0, 1.0),
        0.14,
        0.0,
        RumblePattern::Impact,
    )
}

/// Queue a heavy rolling explosion rumble scaled by `intensity` (`0.0..=1.0`).
pub fn trigger_explosion_rumble(
    world: &mut EngineWorld,
    player_slot: u8,
    intensity: f32,
) -> Result<u64, String> {
    let scale = if intensity.is_finite() {
        intensity.clamp(0.0, 1.0)
    } else {
        return Err("Explosion rumble intensity must be finite".into());
    };
    trigger_rumble(
        world,
        player_slot,
        scale,
        (scale * 0.65).clamp(0.0, 1.0),
        0.65,
        0.0,
        RumblePattern::Explosion,
    )
}

/// Read the active `(low_motor, high_motor)` intensities for `player_slot` (`0..8`).
pub fn active_haptics_motors(world: &EngineWorld, player_slot: u8) -> (f32, f32) {
    world
        .resource::<HapticsState>()
        .map_or((0.0, 0.0), |state| state.active_motors(player_slot))
}

/// Clear all active rumble envelopes in `world`.
pub fn clear_haptics(world: &mut EngineWorld) {
    if let Some(state) = world.resource_mut::<HapticsState>() {
        state.clear_all();
    }
}

/// Standalone opt-in plugin installing `engine.haptics_state@1` and its deterministic
/// fixed-tick rumble envelope stepping system (`features.haptics`).
#[derive(Clone, Copy, Debug, Default)]
pub struct HapticsPlugin;

impl Plugin for HapticsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let already_registered = builder.catalog()["resources"]
            .as_object()
            .is_some_and(|r| r.contains_key(HAPTICS_STATE));
        if !already_registered {
            builder.register_resource(
                HAPTICS_STATE,
                HapticsState::default(),
                validate_haptics_state,
            )?;
            builder.enable_runtime_resource_hash::<HapticsState>(
                HAPTICS_STATE,
                haptics_hash_eligible,
            )?;
        }
        if !builder.has_tick_system("features.haptics") {
            builder.add_system(
                SystemDescriptor::new("features.haptics")
                    .reads(HAPTICS_STATE)
                    .writes(HAPTICS_STATE),
                step_haptics,
            )?;
        }
        builder.add_resource_gated_restore_validator::<HapticsState>(validate_haptics_world);
        Ok(())
    }
}

fn step_haptics(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world
        .resource::<HapticsState>()
        .is_none_or(|s| s.envelopes.is_empty() && s.motors.iter().all(|&m| m == [0.0, 0.0]))
    {
        return Ok(());
    }
    if let Some(state) = world.resource_mut::<HapticsState>() {
        state.step(context.dt);
    }
    Ok(())
}

fn validate_haptics_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(state) = world.resource::<HapticsState>() {
        validate_haptics_state(state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_model::Scene;
    use std::collections::BTreeMap;

    fn empty_scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "b3000000-0000-4000-8000-000000000002".into(),
            label: "Haptics test".into(),
            entities: BTreeMap::new(),
        }
    }

    #[test]
    fn all_rumble_patterns_produce_deterministic_bounded_expected_curves() {
        // Impact: starts strong at t=0, strictly decays to near zero at t=0.95.
        let mut impact = RumbleEnvelope {
            id: 1,
            player_slot: 0,
            low_freq: 1.0,
            high_freq: 1.0,
            duration_sec: 1.0,
            delay_sec: 0.0,
            elapsed_sec: 0.0,
            pattern: RumblePattern::Impact,
        };
        let (l0, h0) = impact.sample();
        impact.elapsed_sec = 0.5;
        let (l5, h5) = impact.sample();
        impact.elapsed_sec = 0.9;
        let (l9, h9) = impact.sample();
        assert_eq!((l0, h0), (1.0, 1.0));
        assert!(l0 > l5 && l5 > l9 && h5 < l5, "impact should decay crisply");
        assert!(h9 >= 0.0 && l9 >= 0.0);

        // Explosion: sustained low-end rumble that decays over duration with finite modulation.
        let mut explosion = RumbleEnvelope {
            pattern: RumblePattern::Explosion,
            ..impact.clone()
        };
        explosion.elapsed_sec = 0.05;
        let (el_early, _) = explosion.sample();
        explosion.elapsed_sec = 0.85;
        let (el_late, _) = explosion.sample();
        assert!(el_early > 0.5 && el_late > 0.0 && el_early > el_late * 2.0);

        // Pulse: active during pulse peak, silent during gap between pulses.
        let mut pulse = RumbleEnvelope {
            pattern: RumblePattern::Pulse,
            ..impact.clone()
        };
        pulse.elapsed_sec = 0.09; // first pulse peak
        let (pl_on, ph_on) = pulse.sample();
        pulse.elapsed_sec = 0.25; // gap before second pulse
        let (pl_off, ph_off) = pulse.sample();
        assert!(pl_on > 0.8 && ph_on > 0.8);
        assert_eq!((pl_off, ph_off), (0.0, 0.0));

        // Heartbeat: two distinct peaks (lub at 0.14, dub at 0.34) and quiet rest at 0.80.
        let mut hb = RumbleEnvelope {
            pattern: RumblePattern::Heartbeat,
            ..impact.clone()
        };
        hb.elapsed_sec = 0.14;
        let (lub_l, _) = hb.sample();
        hb.elapsed_sec = 0.24;
        let (valley_l, _) = hb.sample();
        hb.elapsed_sec = 0.34;
        let (dub_l, _) = hb.sample();
        hb.elapsed_sec = 0.80;
        let (rest_l, rest_h) = hb.sample();
        assert!(lub_l > 0.9 && dub_l > 0.65);
        assert!(valley_l < dub_l * 0.7);
        assert!(rest_l < 0.01 && rest_h < 0.01);

        // Sweep all 5 patterns across 100 points: strictly finite & in [0.0, 1.0].
        for pattern in [
            RumblePattern::Constant,
            RumblePattern::Impact,
            RumblePattern::Explosion,
            RumblePattern::Pulse,
            RumblePattern::Heartbeat,
        ] {
            let mut env = RumbleEnvelope {
                pattern,
                ..impact.clone()
            };
            for i in 0..100 {
                env.elapsed_sec = i as f32 / 100.0;
                let (l, h) = env.sample();
                assert!(l.is_finite() && (0.0..=1.0).contains(&l));
                assert!(h.is_finite() && (0.0..=1.0).contains(&h));
            }
        }
    }

    #[test]
    fn multi_player_mixing_clamping_delay_and_capacity_eviction() {
        let mut state = HapticsState::default();
        // Player 0 gets two overlapping rumbles that sum > 1.0 -> clamped to 1.0.
        state
            .push_envelope(RumbleEnvelope {
                player_slot: 0,
                low_freq: 0.7,
                high_freq: 0.6,
                duration_sec: 0.5,
                delay_sec: 0.0,
                pattern: RumblePattern::Constant,
                ..RumbleEnvelope::default()
            })
            .unwrap();
        state
            .push_envelope(RumbleEnvelope {
                player_slot: 0,
                low_freq: 0.6,
                high_freq: 0.7,
                duration_sec: 0.5,
                delay_sec: 0.0,
                pattern: RumblePattern::Constant,
                ..RumbleEnvelope::default()
            })
            .unwrap();
        // Player 1 gets a delayed rumble.
        state
            .push_envelope(RumbleEnvelope {
                player_slot: 1,
                low_freq: 0.4,
                high_freq: 0.8,
                duration_sec: 0.3,
                delay_sec: 0.1,
                pattern: RumblePattern::Constant,
                ..RumbleEnvelope::default()
            })
            .unwrap();

        assert_eq!(state.active_motors(0), (1.0, 1.0));
        assert_eq!(state.active_motors(1), (0.0, 0.0));
        assert_eq!(state.active_motors(99), (0.0, 0.0));

        state.step(0.12);
        assert_eq!(state.active_motors(0), (1.0, 1.0));
        assert!((state.active_motors(1).0 - 0.4).abs() < 1e-6);
        assert!((state.active_motors(1).1 - 0.8).abs() < 1e-6);

        // Push beyond MAX_HAPTICS_ENVELOPES -> bounded at 32.
        for i in 0..40 {
            state
                .push_envelope(RumbleEnvelope {
                    player_slot: (i % MAX_HAPTICS_PLAYERS) as u8,
                    low_freq: 0.5,
                    high_freq: 0.5,
                    duration_sec: 0.25,
                    ..RumbleEnvelope::default()
                })
                .unwrap();
        }
        assert_eq!(state.envelopes.len(), MAX_HAPTICS_ENVELOPES);
        validate_haptics_state(&state).unwrap();
    }

    #[test]
    fn haptics_plugin_triggers_and_checkpoint_roundtrip_parity() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(HapticsPlugin).unwrap();
        let live = builder.build(empty_scene(), 3).unwrap();

        let mut live = live
            .edited_candidate(|world| {
                trigger_impact_rumble(world, 0, 0.9)?;
                trigger_explosion_rumble(world, 2, 0.8)?;
                trigger_rumble(world, 1, 0.6, 0.5, 0.4, 0.05, RumblePattern::Heartbeat)?;
                Ok(())
            })
            .unwrap();

        assert!(active_haptics_motors(live.world(), 0).0 > 0.8);
        assert!(active_haptics_motors(live.world(), 2).0 > 0.7);
        assert_eq!(active_haptics_motors(live.world(), 1), (0.0, 0.0));

        for _ in 0..5 {
            live.step(InputState::default()).unwrap();
        }
        let checkpoint = live.checkpoint().unwrap();

        let mut restore_builder = EngineBuilder::new();
        restore_builder.add_plugin(HapticsPlugin).unwrap();
        let mut restored = restore_builder.build(empty_scene(), 3).unwrap();
        restored.restore(checkpoint).unwrap();

        assert_eq!(
            live.world().resource::<HapticsState>(),
            restored.world().resource::<HapticsState>()
        );
        assert_eq!(live.state_hash().unwrap(), restored.state_hash().unwrap());

        for _ in 0..45 {
            live.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                live.world().resource::<HapticsState>(),
                restored.world().resource::<HapticsState>()
            );
            assert_eq!(live.state_hash().unwrap(), restored.state_hash().unwrap());
        }
        // All envelopes finished and motors zeroed.
        for slot in 0..MAX_HAPTICS_PLAYERS as u8 {
            assert_eq!(active_haptics_motors(restored.world(), slot), (0.0, 0.0));
        }
        assert!(
            restored
                .world()
                .resource::<HapticsState>()
                .unwrap()
                .envelopes
                .is_empty()
        );
    }
}
