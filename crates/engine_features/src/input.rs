use engine_core::InputState;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(engine_core::Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputMap {
    pub bindings: Vec<InputBinding>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputBinding {
    Keyboard {
        code: String,
        action: String,
        value: f32,
    },
    MouseButton {
        button: u8,
        action: String,
        value: f32,
    },
    MouseAxis {
        axis: MouseAxis,
        action: String,
        sensitivity: f32,
    },
    PointerAxis {
        axis: MouseAxis,
        action: String,
        min: f32,
        max: f32,
    },
    GamepadButton {
        gamepad: u8,
        button: u8,
        action: String,
    },
    GamepadAxis {
        gamepad: u8,
        axis: u8,
        action: String,
        deadzone: f32,
        scale: f32,
    },
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MouseAxis {
    X,
    Y,
    Wheel,
}
impl InputBinding {
    pub fn action(&self) -> &str {
        match self {
            Self::Keyboard { action, .. }
            | Self::MouseButton { action, .. }
            | Self::MouseAxis { action, .. }
            | Self::PointerAxis { action, .. }
            | Self::GamepadButton { action, .. }
            | Self::GamepadAxis { action, .. } => action,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct InputSample {
    pub keys: BTreeSet<String>,
    pub mouse_buttons: BTreeSet<u8>,
    pub mouse_delta: [f32; 2],
    pub wheel: f32,
    pub pointer_world: Option<[f32; 2]>,
    pub gamepads: Vec<GamepadSample>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GamepadSample {
    pub buttons: Vec<f32>,
    pub axes: Vec<f32>,
}
fn finite(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && value >= min && value <= max
}
fn name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}
pub fn validate_input_map(map: &InputMap) -> Result<(), String> {
    if map.bindings.len() > 256 {
        return Err("At most 256 input bindings are supported".into());
    }
    for binding in &map.bindings {
        if !name(binding.action()) {
            return Err("Input action must have a bounded nonempty name".into());
        }
        let valid = match binding {
            InputBinding::Keyboard { code, value, .. } => {
                !code.is_empty()
                    && code.len() <= 64
                    && code.bytes().all(|c| c.is_ascii_alphanumeric())
                    && finite(*value, -1., 1.)
            }
            InputBinding::MouseButton { button, value, .. } => {
                *button < 8 && finite(*value, -1., 1.)
            }
            InputBinding::MouseAxis { sensitivity, .. } => {
                finite(*sensitivity, -10., 10.) && *sensitivity != 0.
            }
            InputBinding::PointerAxis { axis, min, max, .. } => {
                *axis != MouseAxis::Wheel
                    && finite(*min, -10000., 10000.)
                    && finite(*max, -10000., 10000.)
                    && max > min
            }
            InputBinding::GamepadButton {
                gamepad, button, ..
            } => *gamepad < 8 && *button < 32,
            InputBinding::GamepadAxis {
                gamepad,
                axis,
                deadzone,
                scale,
                ..
            } => {
                *gamepad < 8 && *axis < 16 && finite(*deadzone, 0., 0.95) && finite(*scale, -1., 1.)
            }
        };
        if !valid {
            return Err(
                "Input binding contains an invalid device index, code, range, or deadzone".into(),
            );
        }
    }
    Ok(())
}
fn validate_sample(sample: &InputSample) -> Result<(), String> {
    if sample.keys.len() > 256
        || sample.keys.iter().any(|s| s.len() > 64)
        || sample.mouse_buttons.iter().any(|b| *b >= 8)
        || sample.gamepads.len() > 8
        || sample
            .pointer_world
            .is_some_and(|point| point.iter().any(|value| !finite(*value, -10000., 10000.)))
        || !sample
            .mouse_delta
            .iter()
            .all(|n| finite(*n, -10000., 10000.))
        || !finite(sample.wheel, -10000., 10000.)
        || sample.gamepads.iter().any(|p| {
            p.buttons.len() > 32
                || p.axes.len() > 16
                || p.buttons.iter().any(|n| !finite(*n, 0., 1.))
                || p.axes.iter().any(|n| !finite(*n, -1., 1.))
        })
    {
        return Err(
            "Input sample exceeds bounded device state or contains nonfinite values".into(),
        );
    }
    Ok(())
}
pub fn map_input(map: &InputMap, sample: &InputSample) -> Result<InputState, String> {
    map_inputs(std::slice::from_ref(map), sample)
}
pub fn map_inputs(maps: &[InputMap], sample: &InputSample) -> Result<InputState, String> {
    validate_sample(sample)?;
    if maps.len() > 256 {
        return Err("At most 256 input maps are supported".into());
    }
    let mut actions = BTreeMap::<String, f32>::new();
    for map in maps {
        validate_input_map(map)?;
        for binding in &map.bindings {
            let value = match binding {
                InputBinding::Keyboard { code, value, .. } => {
                    if sample.keys.contains(code) {
                        *value
                    } else {
                        0.
                    }
                }
                InputBinding::MouseButton { button, value, .. } => {
                    if sample.mouse_buttons.contains(button) {
                        *value
                    } else {
                        0.
                    }
                }
                InputBinding::MouseAxis {
                    axis, sensitivity, ..
                } => {
                    (match axis {
                        MouseAxis::X => sample.mouse_delta[0],
                        MouseAxis::Y => sample.mouse_delta[1],
                        MouseAxis::Wheel => sample.wheel,
                    }) * sensitivity
                }
                InputBinding::PointerAxis { axis, min, max, .. } => sample
                    .pointer_world
                    .map(|point| {
                        let value = point[if *axis == MouseAxis::X { 0 } else { 1 }];
                        (2. * (value - min) / (max - min) - 1.).clamp(-1., 1.)
                    })
                    .unwrap_or(0.),
                InputBinding::GamepadButton {
                    gamepad, button, ..
                } => sample
                    .gamepads
                    .get(*gamepad as usize)
                    .and_then(|p| p.buttons.get(*button as usize))
                    .copied()
                    .unwrap_or(0.),
                InputBinding::GamepadAxis {
                    gamepad,
                    axis,
                    deadzone,
                    scale,
                    ..
                } => {
                    let raw = sample
                        .gamepads
                        .get(*gamepad as usize)
                        .and_then(|p| p.axes.get(*axis as usize))
                        .copied()
                        .unwrap_or(0.);
                    if raw.abs() <= *deadzone {
                        0.
                    } else {
                        raw.signum() * (raw.abs() - deadzone) / (1. - deadzone) * scale
                    }
                }
            };
            *actions.entry(binding.action().into()).or_default() += value;
        }
    }
    for value in actions.values_mut() {
        *value = value.clamp(-1., 1.);
    }
    let input = InputState {
        actions,
        messages: Vec::new(),
    };
    input.validate()?;
    Ok(input)
}
