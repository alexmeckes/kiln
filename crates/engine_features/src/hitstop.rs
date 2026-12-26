//! Deterministic tick-counted hitstop / impact freeze and slow-motion window.
//!
//! Preserves exact checkpoint and replay determinism while letting
//! presentation-time effects (`CameraShake3d`, `CameraShake2d`, audio, haptics,
//! and hit-flash decay) continue ticking smoothly during gameplay freeze windows.

use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};

pub const HITSTOP_STATE: &str = "engine.hitstop_state@1";
pub const MAX_HITSTOP_TICKS: u32 = 600;
pub const DEFAULT_MAX_STACK_TICKS: u32 = 60;
pub const DEFAULT_FLASH_DECAY_PER_SEC: f32 = 8.0;
pub const MAX_FLASH_DECAY_PER_SEC: f32 = 64.0;
const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;

#[inline]
fn normalize_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

#[inline]
fn f32_wire_safe(value: f32) -> bool {
    value.is_finite() && value != -0.0
}

fn default_time_scale() -> f32 {
    1.0
}

fn default_max_stack_ticks() -> u32 {
    DEFAULT_MAX_STACK_TICKS
}

fn default_flash_decay() -> f32 {
    DEFAULT_FLASH_DECAY_PER_SEC
}

/// Optional structured hitstop trigger parameters with priority, stacking, and hit-flash.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HitstopRequest {
    pub ticks: u32,
    pub time_scale: f32,
    pub priority: i16,
    pub stack: bool,
    pub flash_intensity: f32,
}

impl Default for HitstopRequest {
    fn default() -> Self {
        Self {
            ticks: 4,
            time_scale: 0.0,
            priority: 0,
            stack: false,
            flash_intensity: 0.0,
        }
    }
}

/// Deterministic checkpointed hitstop / slow-motion resource (`engine.hitstop_state@1`).
///
/// Gameplay systems query [`effective_gameplay_dt`] or [`is_hitstop_active`] to
/// scale or pause gameplay integration during impact frames, while `CameraShake3d`,
/// `CameraShake2d`, audio, haptics, and `flash_intensity` continue advancing smoothly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HitstopState {
    pub remaining_ticks: u32,
    pub total_ticks: u32,
    #[serde(default = "default_time_scale")]
    pub time_scale: f32,
    pub priority: i16,
    #[serde(default = "default_max_stack_ticks")]
    pub max_stack_ticks: u32,
    pub flash_intensity: f32,
    #[serde(default = "default_flash_decay")]
    pub flash_decay: f32,
    pub trigger_count: u64,
}

impl Default for HitstopState {
    fn default() -> Self {
        Self {
            remaining_ticks: 0,
            total_ticks: 0,
            time_scale: default_time_scale(),
            priority: 0,
            max_stack_ticks: default_max_stack_ticks(),
            flash_intensity: 0.0,
            flash_decay: default_flash_decay(),
            trigger_count: 0,
        }
    }
}

impl HitstopState {
    /// True while a hitstop / slow-motion window has remaining ticks.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.remaining_ticks > 0
    }

    /// True while gameplay is completely frozen (`remaining_ticks > 0 && time_scale == 0.0`).
    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.remaining_ticks > 0 && self.time_scale == 0.0
    }

    /// Active gameplay time scale in `0.0..=1.0` (`1.0` when inactive).
    #[inline]
    pub fn current_time_scale(&self) -> f32 {
        if self.remaining_ticks > 0 {
            self.time_scale.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    /// Compute effective gameplay delta time for this tick (`dt * current_time_scale()`).
    #[inline]
    pub fn effective_dt(&self, dt: f32) -> f32 {
        if !dt.is_finite() || dt <= 0.0 {
            return 0.0;
        }
        normalize_zero(dt * self.current_time_scale())
    }

    /// Normalized remaining fraction in `0.0..=1.0` (`0.0` when inactive).
    #[inline]
    pub fn remaining_fraction(&self) -> f32 {
        if self.remaining_ticks == 0 || self.total_ticks == 0 {
            return 0.0;
        }
        normalize_zero((self.remaining_ticks as f32 / self.total_ticks as f32).clamp(0.0, 1.0))
    }

    /// Trigger a simple hitstop window at priority `0` with no stacking.
    pub fn trigger(&mut self, ticks: u32, time_scale: f32) -> bool {
        self.trigger_with(HitstopRequest {
            ticks,
            time_scale,
            priority: 0,
            stack: false,
            flash_intensity: 0.0,
        })
    }

    /// Trigger a hitstop window with explicit priority, stacking, and hit-flash parameters.
    ///
    /// Returns `true` if the trigger was accepted, or `false` if rejected (zero ticks,
    /// non-finite parameters, or lower priority than an active hitstop).
    pub fn trigger_with(&mut self, request: HitstopRequest) -> bool {
        if request.ticks == 0
            || !request.time_scale.is_finite()
            || !request.flash_intensity.is_finite()
        {
            return false;
        }
        let ts = normalize_zero(request.time_scale.clamp(0.0, 1.0));
        let flash = normalize_zero(request.flash_intensity.clamp(0.0, 1.0));
        let cap = self.max_stack_ticks.clamp(1, MAX_HITSTOP_TICKS);
        let clamped_ticks = request.ticks.min(cap);

        if self.remaining_ticks > 0 {
            if request.priority < self.priority {
                return false;
            }
            if request.priority > self.priority {
                self.remaining_ticks = clamped_ticks;
                self.total_ticks = clamped_ticks;
                self.time_scale = ts;
                self.priority = request.priority;
            } else if request.stack {
                self.remaining_ticks = self.remaining_ticks.saturating_add(request.ticks).min(cap);
                self.total_ticks = self.total_ticks.max(self.remaining_ticks);
                self.time_scale = normalize_zero(self.time_scale.min(ts));
            } else {
                self.remaining_ticks = self.remaining_ticks.max(clamped_ticks).min(cap);
                self.total_ticks = self.total_ticks.max(self.remaining_ticks);
                self.time_scale = normalize_zero(self.time_scale.min(ts));
            }
        } else {
            self.remaining_ticks = clamped_ticks;
            self.total_ticks = clamped_ticks;
            self.time_scale = ts;
            self.priority = request.priority;
        }

        if flash > self.flash_intensity {
            self.flash_intensity = flash;
        }
        self.trigger_count = self.trigger_count.saturating_add(1).min(SAFE_WIRE_U64);
        true
    }

    /// Immediately cancel any active hitstop window and clear hit-flash.
    pub fn clear(&mut self) {
        self.remaining_ticks = 0;
        self.total_ticks = 0;
        self.time_scale = 1.0;
        self.priority = 0;
        self.flash_intensity = 0.0;
    }

    /// Deterministically advance by one fixed tick. Decrements `remaining_ticks`
    /// and decays `flash_intensity` smoothly even while gameplay is frozen.
    pub fn step(&mut self, dt: f32) {
        if self.remaining_ticks > 0 {
            self.remaining_ticks -= 1;
            if self.remaining_ticks == 0 {
                self.total_ticks = 0;
                self.time_scale = 1.0;
                self.priority = 0;
            }
        }
        if self.flash_intensity > 0.0 && dt.is_finite() && dt > 0.0 {
            self.flash_intensity =
                normalize_zero((self.flash_intensity - self.flash_decay * dt).max(0.0));
        }
    }
}

pub fn validate_hitstop_state(state: &HitstopState) -> Result<(), String> {
    if state.remaining_ticks > MAX_HITSTOP_TICKS || state.total_ticks > MAX_HITSTOP_TICKS {
        return Err(format!(
            "HitstopState ticks must not exceed {MAX_HITSTOP_TICKS}"
        ));
    }
    if state.remaining_ticks > state.total_ticks {
        return Err("HitstopState remaining_ticks cannot exceed total_ticks".into());
    }
    if state.max_stack_ticks == 0 || state.max_stack_ticks > MAX_HITSTOP_TICKS {
        return Err(format!(
            "HitstopState max_stack_ticks must be in 1..={MAX_HITSTOP_TICKS}"
        ));
    }
    if !state.time_scale.is_finite() || !(0.0..=1.0).contains(&state.time_scale) {
        return Err("HitstopState time_scale must be finite within 0..=1".into());
    }
    if state.remaining_ticks == 0 && state.time_scale != 1.0 {
        return Err("HitstopState time_scale must be 1.0 when remaining_ticks is 0".into());
    }
    if !state.flash_intensity.is_finite() || !(0.0..=1.0).contains(&state.flash_intensity) {
        return Err("HitstopState flash_intensity must be finite within 0..=1".into());
    }
    if !state.flash_decay.is_finite()
        || !(0.0..=MAX_FLASH_DECAY_PER_SEC).contains(&state.flash_decay)
    {
        return Err(format!(
            "HitstopState flash_decay must be finite within 0..={MAX_FLASH_DECAY_PER_SEC}"
        ));
    }
    if state.trigger_count > SAFE_WIRE_U64 {
        return Err("HitstopState trigger_count exceeds safe wire integer range".into());
    }
    Ok(())
}

fn hitstop_hash_eligible(state: &HitstopState) -> bool {
    f32_wire_safe(state.time_scale)
        && f32_wire_safe(state.flash_intensity)
        && f32_wire_safe(state.flash_decay)
        && state.trigger_count <= SAFE_WIRE_U64
}

/// Trigger a deterministic hitstop window (`ticks` fixed ticks at `time_scale` in `0.0..=1.0`).
/// Returns `false` if `HitstopState` is not registered or the request is rejected.
pub fn trigger_hitstop(world: &mut EngineWorld, ticks: u32, time_scale: f32) -> bool {
    let Some(state) = world.resource_mut::<HitstopState>() else {
        return false;
    };
    state.trigger(ticks, time_scale)
}

/// Trigger a deterministic hitstop window with priority, stacking, and hit-flash options.
pub fn trigger_hitstop_with(world: &mut EngineWorld, request: HitstopRequest) -> bool {
    let Some(state) = world.resource_mut::<HitstopState>() else {
        return false;
    };
    state.trigger_with(request)
}

/// Clear any active hitstop window and flash in `world`.
pub fn clear_hitstop(world: &mut EngineWorld) {
    if let Some(state) = world.resource_mut::<HitstopState>() {
        state.clear();
    }
}

/// Returns `true` when `world` has an active hitstop / slow-motion window.
pub fn is_hitstop_active(world: &EngineWorld) -> bool {
    world
        .resource::<HitstopState>()
        .is_some_and(HitstopState::is_active)
}

/// Returns effective gameplay delta time (`dt * time_scale` during hitstop, or `dt` when inactive).
pub fn effective_gameplay_dt(world: &EngineWorld, dt: f32) -> f32 {
    if !dt.is_finite() || dt <= 0.0 {
        return 0.0;
    }
    match world.resource::<HitstopState>() {
        Some(state) => state.effective_dt(dt),
        None => normalize_zero(dt),
    }
}

/// Returns the current presentation hit-flash intensity in `0.0..=1.0`.
pub fn hitstop_flash_intensity(world: &EngineWorld) -> f32 {
    world
        .resource::<HitstopState>()
        .map_or(0.0, |state| state.flash_intensity)
}

/// Standalone opt-in plugin installing `engine.hitstop_state@1` and its deterministic
/// fixed-tick countdown & hit-flash decay system (`features.hitstop`).
#[derive(Clone, Copy, Debug, Default)]
pub struct HitstopPlugin;

impl Plugin for HitstopPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let already_registered = builder.catalog()["resources"]
            .as_object()
            .is_some_and(|r| r.contains_key(HITSTOP_STATE));
        if !already_registered {
            builder.register_resource(
                HITSTOP_STATE,
                HitstopState::default(),
                validate_hitstop_state,
            )?;
            builder.enable_runtime_resource_hash::<HitstopState>(
                HITSTOP_STATE,
                hitstop_hash_eligible,
            )?;
        }
        if !builder.has_tick_system("features.hitstop") {
            builder.add_system(
                SystemDescriptor::new("features.hitstop")
                    .reads(HITSTOP_STATE)
                    .writes(HITSTOP_STATE),
                step_hitstop,
            )?;
        }
        builder.add_resource_gated_restore_validator::<HitstopState>(validate_hitstop_world);
        Ok(())
    }
}

fn step_hitstop(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world
        .resource::<HitstopState>()
        .is_none_or(|s| s.remaining_ticks == 0 && s.flash_intensity == 0.0)
    {
        return Ok(());
    }
    if let Some(state) = world.resource_mut::<HitstopState>() {
        state.step(context.dt);
    }
    Ok(())
}

fn validate_hitstop_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(state) = world.resource::<HitstopState>() {
        validate_hitstop_state(state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CAMERA_SHAKE3D, CameraShake3d, CameraShake3dPlugin};
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const CAM_ID: &str = "b3000000-0000-4000-8000-000000000001";

    fn hitstop_scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "b3000000-0000-4000-9000-000000000001".into(),
            label: "Hitstop test".into(),
            entities: BTreeMap::from([(
                CAM_ID.into(),
                EntityDef {
                    label: "Camera".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            CAMERA_SHAKE3D.into(),
                            serde_json::to_value(CameraShake3d {
                                trauma: 0.8,
                                ..CameraShake3d::default()
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            )]),
        }
    }

    #[test]
    fn hitstop_countdown_slow_mo_effective_dt_and_shake_continuity() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(CameraShake3dPlugin).unwrap();
        builder.add_plugin(HitstopPlugin).unwrap();
        let engine = builder.build(hitstop_scene(), 1).unwrap();

        let dt = 1.0_f32 / 60.0;
        assert!(!is_hitstop_active(engine.world()));
        assert!((effective_gameplay_dt(engine.world(), dt) - dt).abs() < 1e-7);

        // Full freeze for 3 ticks with hit-flash.
        let mut engine = engine
            .edited_candidate(|world| {
                assert!(trigger_hitstop_with(
                    world,
                    HitstopRequest {
                        ticks: 3,
                        time_scale: 0.0,
                        priority: 1,
                        stack: false,
                        flash_intensity: 1.0,
                    }
                ));
                Ok(())
            })
            .unwrap();
        assert!(is_hitstop_active(engine.world()));
        assert_eq!(effective_gameplay_dt(engine.world(), dt), 0.0);

        let initial_trauma = engine.world().get::<CameraShake3d>(CAM_ID).unwrap().trauma;
        let initial_flash = hitstop_flash_intensity(engine.world());
        assert_eq!(initial_flash, 1.0);

        // Step 1: remaining 3 -> 2; camera shake & flash keep ticking smoothly!
        engine.step(InputState::default()).unwrap();
        assert!(is_hitstop_active(engine.world()));
        assert_eq!(
            engine
                .world()
                .resource::<HitstopState>()
                .unwrap()
                .remaining_ticks,
            2
        );
        assert!(
            engine.world().get::<CameraShake3d>(CAM_ID).unwrap().trauma < initial_trauma,
            "CameraShake3d must continue ticking during hitstop"
        );
        assert!(
            hitstop_flash_intensity(engine.world()) < initial_flash,
            "hit-flash must decay smoothly during hitstop"
        );

        // Remaining 2 ticks finish hitstop.
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert!(!is_hitstop_active(engine.world()));
        assert!((effective_gameplay_dt(engine.world(), dt) - dt).abs() < 1e-7);

        // Slow-motion window at 0.25x scale.
        let engine = engine
            .edited_candidate(|world| {
                assert!(trigger_hitstop(world, 4, 0.25));
                Ok(())
            })
            .unwrap();
        assert!(is_hitstop_active(engine.world()));
        assert!((effective_gameplay_dt(engine.world(), dt) - dt * 0.25).abs() < 1e-7);
    }

    #[test]
    fn hitstop_priority_override_and_stacking_cap() {
        let mut state = HitstopState {
            max_stack_ticks: 10,
            ..HitstopState::default()
        };

        assert!(state.trigger_with(HitstopRequest {
            ticks: 6,
            time_scale: 0.2,
            priority: 5,
            stack: false,
            flash_intensity: 0.5,
        }));
        // Lower priority cannot override active hitstop.
        assert!(!state.trigger_with(HitstopRequest {
            ticks: 20,
            time_scale: 0.0,
            priority: 2,
            stack: true,
            flash_intensity: 1.0,
        }));
        assert_eq!(state.remaining_ticks, 6);
        assert_eq!(state.time_scale, 0.2);
        assert_eq!(state.priority, 5);

        // Same priority with stacking adds ticks up to max_stack_ticks (10).
        assert!(state.trigger_with(HitstopRequest {
            ticks: 8,
            time_scale: 0.1,
            priority: 5,
            stack: true,
            flash_intensity: 0.9,
        }));
        assert_eq!(state.remaining_ticks, 10);
        assert_eq!(state.time_scale, 0.1);
        assert_eq!(state.flash_intensity, 0.9);

        // Higher priority overrides outright.
        assert!(state.trigger_with(HitstopRequest {
            ticks: 3,
            time_scale: 0.0,
            priority: 10,
            stack: false,
            flash_intensity: 1.0,
        }));
        assert_eq!(state.remaining_ticks, 3);
        assert_eq!(state.total_ticks, 3);
        assert_eq!(state.time_scale, 0.0);
        assert_eq!(state.priority, 10);
        validate_hitstop_state(&state).unwrap();
    }

    #[test]
    fn hitstop_checkpoint_roundtrip_and_replay_parity() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(CameraShake3dPlugin).unwrap();
        builder.add_plugin(HitstopPlugin).unwrap();
        let live = builder.build(hitstop_scene(), 7).unwrap();

        let mut live = live
            .edited_candidate(|world| {
                assert!(trigger_hitstop_with(
                    world,
                    HitstopRequest {
                        ticks: 8,
                        time_scale: 0.15,
                        priority: 3,
                        stack: false,
                        flash_intensity: 0.85,
                    }
                ));
                Ok(())
            })
            .unwrap();
        for _ in 0..3 {
            live.step(InputState::default()).unwrap();
        }
        let checkpoint = live.checkpoint().unwrap();

        let mut restore_builder = EngineBuilder::new();
        restore_builder.add_plugin(CameraShake3dPlugin).unwrap();
        restore_builder.add_plugin(HitstopPlugin).unwrap();
        let mut restored = restore_builder.build(hitstop_scene(), 7).unwrap();
        restored.restore(checkpoint).unwrap();

        assert_eq!(
            live.world().resource::<HitstopState>(),
            restored.world().resource::<HitstopState>()
        );
        assert_eq!(live.state_hash().unwrap(), restored.state_hash().unwrap());

        for _ in 0..10 {
            live.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                live.world().resource::<HitstopState>(),
                restored.world().resource::<HitstopState>()
            );
            assert_eq!(live.state_hash().unwrap(), restored.state_hash().unwrap());
        }
        assert!(!is_hitstop_active(restored.world()));
        assert_eq!(hitstop_flash_intensity(restored.world()), 0.0);
    }
}
