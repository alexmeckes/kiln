//! Small fixed-tick interaction state for game-owned resources/components.
//!
//! This module installs no scheduler, discovers no targets and awards no rewards.
//! The game supplies eligibility and logical held input once per active tick.
use serde::{Deserialize, Serialize};

pub const MAX_HOLD_TICKS: u32 = 216_000;

/// What happens to incomplete work when a requirement is interrupted.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InterruptedProgress {
    Retain,
    Reset,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HoldInteractionConfig {
    pub duration_ticks: u32,
    pub on_release: InterruptedProgress,
    /// Loss of range, permission, line of sight, or another game-owned requirement.
    pub on_ineligible: InterruptedProgress,
}
impl HoldInteractionConfig {
    /// Save-friendly nearby interaction: neutral input retains work; leaving
    /// eligibility cancels it. A browser resume deliberately clears held keys.
    pub fn nearby(duration_ticks: u32) -> Self {
        Self {
            duration_ticks,
            on_release: InterruptedProgress::Retain,
            on_ineligible: InterruptedProgress::Reset,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_HOLD_TICKS).contains(&self.duration_ticks) {
            return Err(format!(
                "Hold duration must be 1..={MAX_HOLD_TICKS} fixed ticks"
            ));
        }
        Ok(())
    }
}

/// An observation of this call, not a durable event or a reward queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldOutcome {
    Ineligible,
    Waiting,
    Charging,
    /// Only the tick that crosses the completion boundary returns this value.
    Completed,
    AlreadyCompleted,
}

/// Serialize this entire value inside a registered typed resource/component.
/// Completion is derived from the bounded counter, avoiding a second flag that
/// could disagree after restore. Config is retained, never silently replaced.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HoldInteraction {
    config: HoldInteractionConfig,
    progress_ticks: u32,
}
impl HoldInteraction {
    pub fn new(config: HoldInteractionConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            progress_ticks: 0,
        })
    }

    /// Call from the owning resource/component validator, including on restore.
    pub fn validate(&self) -> Result<(), String> {
        self.config.validate()?;
        if self.progress_ticks > self.config.duration_ticks {
            return Err("Hold progress exceeds its configured duration".into());
        }
        Ok(())
    }

    pub fn config(&self) -> HoldInteractionConfig {
        self.config
    }
    pub fn progress_ticks(&self) -> u32 {
        self.progress_ticks
    }
    pub fn is_complete(&self) -> bool {
        self.progress_ticks == self.config.duration_ticks
    }

    /// Integer UI feedback; the owning validator must accept the state first.
    pub fn progress_percent(&self) -> Result<u32, String> {
        self.validate()?;
        Ok(self.progress_ticks * 100 / self.config.duration_ticks)
    }

    /// Exactly one call per fixed simulation tick. Pause must stop the owning
    /// schedule; do not model pause by repeatedly supplying `held = false`.
    /// Ineligibility takes priority over release when both happen together.
    pub fn step(&mut self, eligible: bool, held: bool) -> Result<HoldOutcome, String> {
        self.validate()?;
        if self.is_complete() {
            return Ok(HoldOutcome::AlreadyCompleted);
        }
        if !eligible {
            if self.config.on_ineligible == InterruptedProgress::Reset {
                self.progress_ticks = 0;
            }
            return Ok(HoldOutcome::Ineligible);
        }
        if !held {
            if self.config.on_release == InterruptedProgress::Reset {
                self.progress_ticks = 0;
            }
            return Ok(HoldOutcome::Waiting);
        }
        self.progress_ticks += 1;
        Ok(if self.is_complete() {
            HoldOutcome::Completed
        } else {
            HoldOutcome::Charging
        })
    }

    /// Explicit new-run/rearm decision; never call just because a save loaded.
    /// Invalid serialized state is rejected rather than repaired by resetting.
    pub fn reset(&mut self) -> Result<(), String> {
        self.validate()?;
        self.progress_ticks = 0;
        Ok(())
    }
}

/// Inclusive point-to-point distance in world units. Use composed world positions,
/// not child-local translations. This does not imply contact, visibility or reach
/// through walls. For a planar game, explicitly project both positions to its plane.
pub fn within_interaction_radius(
    actor: [f32; 3],
    target: [f32; 3],
    radius: f32,
) -> Result<bool, String> {
    if !radius.is_finite() || radius <= 0. || !actor.iter().chain(&target).all(|v| v.is_finite()) {
        return Err("Interaction positions must be finite and radius positive and finite".into());
    }
    // Widen before subtraction/squaring: every finite f32 position remains
    // representable, with no overflowing distance or square-root dependency.
    let squared = actor.iter().zip(target).fold(0_f64, |sum, (a, b)| {
        let delta = f64::from(*a) - f64::from(b);
        sum + delta * delta
    });
    let radius = f64::from(radius);
    Ok(squared <= radius * radius)
}
