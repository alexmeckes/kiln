//! Opt-in deterministic Dynamic Resolution Scaling (DRS) controller.
//!
//! Pure presentation-side controller that smooths observed frame times with an
//! exponential moving average (EMA), applies an asymmetric hysteresis deadband
//! around `target_frame_ms`, and enforces a cooldown between scale adjustments
//! so internal resolution never oscillates rapidly.
//!
//! Disabled by default (`enabled: false`), preserving bit-exact rendering when
//! opt-in DRS is not active.

use serde::{Deserialize, Serialize};

const EMA_ALPHA: f32 = 0.20;
const UPPER_HYSTERESIS_RATIO: f32 = 1.05;
const LOWER_HYSTERESIS_RATIO: f32 = 0.85;
const MIN_ALLOWED_SCALE: f32 = 0.5;
const MAX_ALLOWED_SCALE: f32 = 1.0;

/// Configuration for opt-in dynamic resolution scaling.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DynamicResolutionConfig {
    pub enabled: bool,
    pub min_scale: f32,
    pub max_scale: f32,
    pub target_frame_ms: f32,
    pub step_down: f32,
    pub step_up: f32,
    pub cooldown_frames: u32,
}

impl Default for DynamicResolutionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_scale: 0.70,
            max_scale: 1.0,
            target_frame_ms: 14.5,
            step_down: 0.05,
            step_up: 0.025,
            cooldown_frames: 15,
        }
    }
}

impl DynamicResolutionConfig {
    /// Return a sanitized copy with all fields clamped to safe, finite bounds.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        let min_scale = if self.min_scale.is_finite() {
            self.min_scale.clamp(MIN_ALLOWED_SCALE, MAX_ALLOWED_SCALE)
        } else {
            defaults.min_scale
        };
        let raw_max = if self.max_scale.is_finite() {
            self.max_scale.clamp(MIN_ALLOWED_SCALE, MAX_ALLOWED_SCALE)
        } else {
            defaults.max_scale
        };
        let max_scale = raw_max.max(min_scale);
        let target_frame_ms = if self.target_frame_ms.is_finite() && self.target_frame_ms > 0.0 {
            self.target_frame_ms.clamp(1.0, 200.0)
        } else {
            defaults.target_frame_ms
        };
        let step_down = if self.step_down.is_finite() && self.step_down > 0.0 {
            self.step_down.clamp(0.005, 0.5)
        } else {
            defaults.step_down
        };
        let step_up = if self.step_up.is_finite() && self.step_up > 0.0 {
            self.step_up.clamp(0.005, 0.5)
        } else {
            defaults.step_up
        };
        Self {
            enabled: self.enabled,
            min_scale,
            max_scale,
            target_frame_ms,
            step_down,
            step_up,
            cooldown_frames: self.cooldown_frames,
        }
    }
}

/// Snapshot of dynamic resolution state exported in capabilities and HUDs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DynamicResolutionStats {
    pub enabled: bool,
    pub current_scale: f32,
    pub min_scale: f32,
    pub max_scale: f32,
    pub target_frame_ms: f32,
    pub ema_frame_ms: f32,
    pub cooldown_remaining: u32,
    pub adjustments_down: u64,
    pub adjustments_up: u64,
    pub samples: u64,
}

impl Default for DynamicResolutionStats {
    fn default() -> Self {
        let cfg = DynamicResolutionConfig::default();
        Self {
            enabled: cfg.enabled,
            current_scale: 1.0,
            min_scale: cfg.min_scale,
            max_scale: cfg.max_scale,
            target_frame_ms: cfg.target_frame_ms,
            ema_frame_ms: 0.0,
            cooldown_remaining: 0,
            adjustments_down: 0,
            adjustments_up: 0,
            samples: 0,
        }
    }
}

/// Pure deterministic EMA + hysteresis + cooldown dynamic resolution controller.
#[derive(Clone, Debug)]
pub struct DynamicResolutionController {
    config: DynamicResolutionConfig,
    current_scale: f32,
    ema_frame_ms: f32,
    cooldown_remaining: u32,
    adjustments_down: u64,
    adjustments_up: u64,
    samples: u64,
}

impl Default for DynamicResolutionController {
    fn default() -> Self {
        Self::new(DynamicResolutionConfig::default())
    }
}

impl DynamicResolutionController {
    pub fn new(config: DynamicResolutionConfig) -> Self {
        let config = config.sanitized();
        let current_scale = if config.enabled {
            config.max_scale
        } else {
            1.0
        };
        Self {
            config,
            current_scale,
            ema_frame_ms: 0.0,
            cooldown_remaining: 0,
            adjustments_down: 0,
            adjustments_up: 0,
            samples: 0,
        }
    }

    pub fn config(&self) -> DynamicResolutionConfig {
        self.config
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Active scale factor (`1.0` whenever DRS is disabled).
    pub fn scale(&self) -> f32 {
        if self.config.enabled {
            self.current_scale
        } else {
            1.0
        }
    }

    /// Update configuration. Disabling immediately restores `1.0` scale;
    /// enabling starts cleanly at `max_scale` and resets stale EMA history.
    pub fn set_config(&mut self, config: DynamicResolutionConfig) {
        let was_enabled = self.config.enabled;
        let sanitized = config.sanitized();
        self.config = sanitized;
        if !sanitized.enabled {
            self.current_scale = 1.0;
            self.cooldown_remaining = 0;
        } else if !was_enabled {
            self.current_scale = sanitized.max_scale;
            self.ema_frame_ms = 0.0;
            self.cooldown_remaining = 0;
            self.samples = 0;
        } else {
            self.current_scale = self
                .current_scale
                .clamp(sanitized.min_scale, sanitized.max_scale);
        }
    }

    /// Record a measured frame duration in milliseconds and return the updated
    /// active render scale factor.
    pub fn record_frame_time_ms(&mut self, ms: f32) -> f32 {
        if !self.config.enabled {
            return 1.0;
        }
        if !ms.is_finite() || ms <= 0.0 {
            return self.current_scale;
        }
        let sample = ms.clamp(0.01, 500.0);
        if self.samples == 0 {
            self.ema_frame_ms = sample;
        } else {
            self.ema_frame_ms = self.ema_frame_ms * (1.0 - EMA_ALPHA) + sample * EMA_ALPHA;
        }
        self.samples = self.samples.saturating_add(1);

        if self.cooldown_remaining > 0 {
            self.cooldown_remaining -= 1;
            return self.current_scale;
        }

        let upper_threshold = self.config.target_frame_ms * UPPER_HYSTERESIS_RATIO;
        let lower_threshold = self.config.target_frame_ms * LOWER_HYSTERESIS_RATIO;

        if self.ema_frame_ms > upper_threshold {
            let next = snap_scale(
                self.current_scale - self.config.step_down,
                self.config.min_scale,
                self.config.max_scale,
            );
            if (next - self.current_scale).abs() > 1e-6 {
                self.current_scale = next;
                self.cooldown_remaining = self.config.cooldown_frames;
                self.adjustments_down = self.adjustments_down.saturating_add(1);
            }
        } else if self.ema_frame_ms < lower_threshold {
            let next = snap_scale(
                self.current_scale + self.config.step_up,
                self.config.min_scale,
                self.config.max_scale,
            );
            if (next - self.current_scale).abs() > 1e-6 {
                self.current_scale = next;
                self.cooldown_remaining = self.config.cooldown_frames;
                self.adjustments_up = self.adjustments_up.saturating_add(1);
            }
        }

        self.current_scale
    }

    pub fn stats(&self) -> DynamicResolutionStats {
        DynamicResolutionStats {
            enabled: self.config.enabled,
            current_scale: self.scale(),
            min_scale: self.config.min_scale,
            max_scale: self.config.max_scale,
            target_frame_ms: self.config.target_frame_ms,
            ema_frame_ms: self.ema_frame_ms,
            cooldown_remaining: self.cooldown_remaining,
            adjustments_down: self.adjustments_down,
            adjustments_up: self.adjustments_up,
            samples: self.samples,
        }
    }
}

#[inline]
fn snap_scale(raw: f32, min_scale: f32, max_scale: f32) -> f32 {
    let rounded = (raw * 1000.0).round() / 1000.0;
    rounded.clamp(min_scale, max_scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_resolution_disabled_always_returns_one() {
        let mut drs = DynamicResolutionController::default();
        assert!(!drs.is_enabled());
        assert_eq!(drs.scale(), 1.0);
        for _ in 0..50 {
            assert_eq!(drs.record_frame_time_ms(33.3), 1.0);
        }
        let stats = drs.stats();
        assert!(!stats.enabled);
        assert_eq!(stats.current_scale, 1.0);
        assert_eq!(stats.adjustments_down, 0);
        assert_eq!(stats.adjustments_up, 0);
    }

    #[test]
    fn dynamic_resolution_scales_down_under_heavy_load_and_clamps_to_min_scale() {
        let mut drs = DynamicResolutionController::new(DynamicResolutionConfig {
            enabled: true,
            min_scale: 0.70,
            max_scale: 1.0,
            target_frame_ms: 14.5,
            step_down: 0.05,
            step_up: 0.025,
            cooldown_frames: 4,
        });
        // First heavy frame triggers one step down immediately (1.0 -> 0.95).
        assert!((drs.record_frame_time_ms(22.0) - 0.95).abs() < 1e-5);
        assert_eq!(drs.stats().adjustments_down, 1);

        // Next 4 frames are inside cooldown: scale must stay at 0.95.
        for _ in 0..4 {
            assert!((drs.record_frame_time_ms(22.0) - 0.95).abs() < 1e-5);
        }
        // Frame after cooldown expires steps down again (0.95 -> 0.90).
        assert!((drs.record_frame_time_ms(22.0) - 0.90).abs() < 1e-5);

        // Sustained heavy load eventually clamps strictly to min_scale (0.70).
        for _ in 0..100 {
            let s = drs.record_frame_time_ms(28.0);
            assert!((0.70..=1.0).contains(&s), "scale out of bounds: {s}");
        }
        assert!((drs.scale() - 0.70).abs() < 1e-5);
        assert_eq!(drs.stats().adjustments_down, 6);
    }

    #[test]
    fn dynamic_resolution_hysteresis_keeps_scale_stable_near_target() {
        let mut drs = DynamicResolutionController::new(DynamicResolutionConfig {
            enabled: true,
            min_scale: 0.70,
            max_scale: 1.0,
            target_frame_ms: 14.5,
            step_down: 0.05,
            step_up: 0.025,
            cooldown_frames: 2,
        });
        // Drop to 0.90 first so both up and down headroom exist.
        for _ in 0..6 {
            drs.record_frame_time_ms(25.0);
        }
        let settled = drs.scale();
        assert!(settled < 1.0 && settled > 0.70);

        // Feed frames oscillating around target_frame_ms (within 0.85x..1.05x deadband: 12.325..15.225ms).
        // Let EMA first settle inside the deadband (during cooldown), then verify zero adjustments.
        let mut stable_scale = settled;
        for i in 0..60 {
            let sample = if i % 2 == 0 { 13.8 } else { 14.9 };
            let next = drs.record_frame_time_ms(sample);
            if i == 10 {
                stable_scale = next;
            } else if i > 10 {
                assert!(
                    (next - stable_scale).abs() < 1e-6,
                    "oscillated near target at frame {i}: {next} vs {stable_scale}"
                );
            }
        }
        let stats = drs.stats();
        assert_eq!(stats.adjustments_up, 0);
    }

    #[test]
    fn dynamic_resolution_scales_up_gradually_under_headroom_and_clamps_to_max() {
        let mut drs = DynamicResolutionController::new(DynamicResolutionConfig {
            enabled: true,
            min_scale: 0.70,
            max_scale: 0.95,
            target_frame_ms: 14.5,
            step_down: 0.05,
            step_up: 0.025,
            cooldown_frames: 3,
        });
        // Start at max_scale (0.95), drive down to min_scale (0.70).
        assert!((drs.scale() - 0.95).abs() < 1e-5);
        for _ in 0..40 {
            drs.record_frame_time_ms(25.0);
        }
        assert!((drs.scale() - 0.70).abs() < 1e-5);

        // Now give plenty of GPU headroom (6.0ms << 12.325ms) and verify gradual step_up.
        let mut prev = drs.scale();
        for _ in 0..100 {
            let cur = drs.record_frame_time_ms(6.0);
            assert!(cur >= prev - 1e-6, "must not step down under headroom");
            assert!(
                cur - prev <= 0.025 + 1e-5,
                "must step up by at most step_up (0.025): {prev} -> {cur}"
            );
            assert!((0.70..=0.95).contains(&cur));
            prev = cur;
        }
        assert!((drs.scale() - 0.95).abs() < 1e-5);
        assert!(drs.stats().adjustments_up >= 10);
    }

    #[test]
    fn dynamic_resolution_enforces_cooldown_and_sanitizes_invalid_config() {
        let cfg = DynamicResolutionConfig {
            enabled: true,
            min_scale: 0.10, // clamped to 0.50
            max_scale: 2.50, // clamped to 1.00
            target_frame_ms: f32::NAN,
            step_down: -1.0,
            step_up: f32::INFINITY,
            cooldown_frames: 15,
        }
        .sanitized();
        assert_eq!(cfg.min_scale, 0.50);
        assert_eq!(cfg.max_scale, 1.00);
        assert_eq!(cfg.target_frame_ms, 14.5);
        assert_eq!(cfg.step_down, 0.05);
        assert_eq!(cfg.step_up, 0.025);

        let mut drs = DynamicResolutionController::new(cfg);
        assert!((drs.record_frame_time_ms(30.0) - 0.95).abs() < 1e-5);
        assert_eq!(drs.stats().cooldown_remaining, 15);
        // Invalid frame samples are ignored and do not advance cooldown or corrupt scale.
        assert!((drs.record_frame_time_ms(f32::NAN) - 0.95).abs() < 1e-5);
        assert!((drs.record_frame_time_ms(-5.0) - 0.95).abs() < 1e-5);
        assert_eq!(drs.stats().cooldown_remaining, 15);
        for expected_rem in (0..15).rev() {
            assert!((drs.record_frame_time_ms(30.0) - 0.95).abs() < 1e-5);
            assert_eq!(drs.stats().cooldown_remaining, expected_rem);
        }
        // Next sample after cooldown expires steps down again.
        assert!((drs.record_frame_time_ms(30.0) - 0.90).abs() < 1e-5);

        // Disabling resets active scale to 1.0 immediately.
        drs.set_config(DynamicResolutionConfig {
            enabled: false,
            ..cfg
        });
        assert_eq!(drs.scale(), 1.0);
    }
}
