//! Game-owned animation inputs derived from resolved capsule movement.
//! Graph clocks, transitions, blending and marker delivery belong to the engine.
use crate::{Phase, RIG, SignalState};
use engine_core::{EngineBuilder, EngineWorld};
use engine_features::{AnimationParameter, AnimationParameters};
use engine_physics::CharacterMotor;
use serde::{Deserialize, Serialize};

pub const ANIMATION_STATE: &str = "signal.animation_state@1";
const LANDING_TICKS: u32 = 10;

/// Landing is a game policy: retain a brief pose after a descending ground contact.
/// These previous observations are serialized so restoring in the air cannot lose
/// or manufacture the next landing edge.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalAnimationState {
    pub previous_grounded: Option<bool>,
    pub previous_vertical_velocity: f32,
    pub landing_ticks: u32,
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(ANIMATION_STATE, SignalAnimationState::default(), |state| {
        if state.landing_ticks > LANDING_TICKS
            || !state.previous_vertical_velocity.is_finite()
            || state.previous_vertical_velocity.abs() > 1000.
        {
            return Err("Invalid Signal Run animation observations".into());
        }
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn reset(world: &mut EngineWorld) -> Result<(), String> {
    *world
        .resource_mut::<SignalAnimationState>()
        .ok_or("Missing Signal Run animation observations")? = SignalAnimationState::default();
    Ok(())
}

/// Returns the old single-clip intent for scenes still using the legacy machine.
/// The unified controller reads the individual typed facts, not this string.
pub(crate) fn update_inputs(
    world: &mut EngineWorld,
    game: &SignalState,
    motor: &CharacterMotor,
) -> Result<&'static str, String> {
    let observations = world
        .resource_mut::<SignalAnimationState>()
        .ok_or("Missing Signal Run animation observations")?;
    observations.landing_ticks = observations.landing_ticks.saturating_sub(1);
    if motor.grounded
        && observations.previous_grounded == Some(false)
        && observations.previous_vertical_velocity < -0.5
    {
        observations.landing_ticks = LANDING_TICKS;
    }
    if !motor.grounded {
        observations.landing_ticks = 0;
    }
    observations.previous_grounded = Some(motor.grounded);
    observations.previous_vertical_velocity = motor.vertical_velocity;
    let landing = observations.landing_ticks > 0;
    let speed = glam::Vec2::new(motor.applied_velocity[0], motor.applied_velocity[2])
        .length()
        .min(9.);
    let active = game.phase == Phase::Playing;
    let pulse = active && game.pulse_ticks > 0;
    let legacy = if pulse {
        "pulse"
    } else if !motor.grounded {
        "jump"
    } else if active && speed > 0.1 {
        "run"
    } else {
        "idle"
    };
    if let Some(parameters) = world.get_mut::<AnimationParameters>(RIG) {
        for (name, value) in [
            ("motion", AnimationParameter::Text(legacy.into())),
            (
                "speed",
                AnimationParameter::Number(if active { speed as f64 } else { 0. }),
            ),
            ("grounded", AnimationParameter::Bool(motor.grounded)),
            (
                "vertical_speed",
                AnimationParameter::Number(motor.vertical_velocity as f64),
            ),
            ("landing", AnimationParameter::Bool(active && landing)),
            ("pulse", AnimationParameter::Bool(pulse)),
        ] {
            parameters.values.insert(name.into(), value);
        }
    }
    Ok(legacy)
}
