use engine_core::InputState;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(engine_core::Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputMap {
    pub bindings: Vec<InputBinding>,
    /// Opt in to device capture after an explicit primary-button gesture.
    /// Capture ownership is host state, never simulation/checkpoint authority.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pointer_lock: bool,
}
fn is_false(value: &bool) -> bool {
    !*value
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
    PointerPlaneAxis {
        axis: PointerAxis3d,
        normal: [f32; 3],
        offset: f32,
        action: String,
        min: f32,
        max: f32,
    },
    GamepadPlayerButton {
        player: u8,
        button: u8,
        action: String,
    },
    GamepadPlayerAxis {
        player: u8,
        axis: u8,
        action: String,
        deadzone: f32,
        scale: f32,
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
            | Self::PointerPlaneAxis { action, .. }
            | Self::GamepadButton { action, .. }
            | Self::GamepadAxis { action, .. }
            | Self::GamepadPlayerButton { action, .. }
            | Self::GamepadPlayerAxis { action, .. } => action,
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
    pub pointer_ray: Option<PointerRay>,
    pub gamepads: Vec<GamepadSample>,
    pub player_gamepads: Vec<GamepadSample>,
}
/// Device-observed world ray. It is recorded as input, never inferred during replay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PointerRay {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PointerAxis3d {
    X,
    Y,
    Z,
}
impl PointerRay {
    pub fn validate(&self) -> Result<(), String> {
        let direction = glam::Vec3::from_array(self.direction);
        if !self
            .origin
            .iter()
            .all(|v| finite(*v, -1_000_000., 1_000_000.))
            || !direction.is_finite()
            || (direction.length_squared() - 1.).abs() > 0.001
        {
            return Err("Pointer ray requires a bounded origin and unit direction".into());
        }
        Ok(())
    }
}
fn valid_plane(normal: [f32; 3], offset: f32) -> bool {
    let normal = glam::Vec3::from_array(normal);
    normal.is_finite()
        && (normal.length_squared() - 1.).abs() <= 0.001
        && finite(offset, -100_000., 100_000.)
}
/// Intersect normal.dot(point) = offset. Parallel, behind-eye or out-of-bounds
/// intersections release the observation. Uses the same portable math on every host.
pub fn pointer_plane_point(
    ray: &PointerRay,
    normal: [f32; 3],
    offset: f32,
) -> Result<Option<[f32; 3]>, String> {
    ray.validate()?;
    if !valid_plane(normal, offset) {
        return Err("Pointer plane requires a unit normal and bounded offset".into());
    }
    let origin = glam::Vec3::from_array(ray.origin);
    let direction = glam::Vec3::from_array(ray.direction);
    let normal = glam::Vec3::from_array(normal);
    let denominator = normal.dot(direction);
    if denominator.abs() < 1e-6 {
        return Ok(None);
    }
    let distance = (offset - normal.dot(origin)) / denominator;
    if !finite(distance, 0., 1_000_000.) {
        return Ok(None);
    }
    let point = origin + direction * distance;
    Ok((point.is_finite() && point.abs().max_element() <= 100_000.).then(|| point.to_array()))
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
            InputBinding::PointerPlaneAxis {
                normal,
                offset,
                min,
                max,
                ..
            } => {
                valid_plane(*normal, *offset)
                    && finite(*min, -10000., 10000.)
                    && finite(*max, -10000., 10000.)
                    && max > min
            }
            InputBinding::GamepadPlayerButton { player, button, .. } => *player < 8 && *button < 32,
            InputBinding::GamepadPlayerAxis {
                player,
                axis,
                deadzone,
                scale,
                ..
            } => {
                *player < 8 && *axis < 16 && finite(*deadzone, 0., 0.95) && finite(*scale, -1., 1.)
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
    if let Some(ray) = &sample.pointer_ray {
        ray.validate()?;
    }
    if sample.keys.len() > 256
        || sample.keys.iter().any(|s| s.len() > 64)
        || sample.mouse_buttons.iter().any(|b| *b >= 8)
        || sample.gamepads.len() > 8
        || sample.player_gamepads.len() > 8
        || sample
            .pointer_world
            .is_some_and(|point| point.iter().any(|value| !finite(*value, -10000., 10000.)))
        || !sample
            .mouse_delta
            .iter()
            .all(|n| finite(*n, -10000., 10000.))
        || !finite(sample.wheel, -10000., 10000.)
        || sample
            .gamepads
            .iter()
            .chain(&sample.player_gamepads)
            .any(|p| {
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
                InputBinding::PointerPlaneAxis {
                    axis,
                    normal,
                    offset,
                    min,
                    max,
                    ..
                } => {
                    match sample
                        .pointer_ray
                        .as_ref()
                        .map(|ray| pointer_plane_point(ray, *normal, *offset))
                        .transpose()?
                        .flatten()
                    {
                        Some(point) => {
                            let coordinate = point[match axis {
                                PointerAxis3d::X => 0,
                                PointerAxis3d::Y => 1,
                                PointerAxis3d::Z => 2,
                            }];
                            (2. * (coordinate - min) / (max - min) - 1.).clamp(-1., 1.)
                        }
                        None => 0.,
                    }
                }
                InputBinding::GamepadPlayerButton { player, button, .. } => sample
                    .player_gamepads
                    .get(*player as usize)
                    .and_then(|p| p.buttons.get(*button as usize))
                    .copied()
                    .unwrap_or(0.),
                InputBinding::GamepadPlayerAxis {
                    player,
                    axis,
                    deadzone,
                    scale,
                    ..
                } => {
                    let raw = sample
                        .player_gamepads
                        .get(*player as usize)
                        .and_then(|p| p.axes.get(*axis as usize))
                        .copied()
                        .unwrap_or(0.);
                    if raw.abs() <= *deadzone {
                        0.
                    } else {
                        raw.signum() * (raw.abs() - deadzone) / (1. - deadzone) * scale
                    }
                }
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

mod controllers;
pub use controllers::*;

/// Logical actions are application-owned; admission never invents missing actions.
pub(crate) fn validate_actions(world: &engine_core::EngineWorld) -> Result<(), String> {
    for id in world.query::<crate::InputMap>() {
        for binding in &world.get::<crate::InputMap>(&id).unwrap().bindings {
            if !world.has_action(binding.action()) {
                return Err(format!(
                    "Input map {id} references unregistered action {}",
                    binding.action()
                ));
            }
        }
    }
    Ok(())
}
