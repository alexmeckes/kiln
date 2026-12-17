//! Native controller observations. Slots and output are host state, never saves.
use engine_features::input::{ControllerConnection, ControllerSlots, GamepadSample, RumbleRequest};
use gilrs::{Axis, Button, GamepadId, Gilrs};
use std::time::{Duration, Instant};

pub struct NativeGamepads {
    gilrs: Gilrs,
    devices: [Option<(GamepadId, ControllerConnection)>; 8],
    pub slots: ControllerSlots,
    effects: [Option<(gilrs::ff::Effect, Instant)>; 8],
    feedback_cursor: u64,
    pub last_output_error: Option<String>,
    effect_owners: [Option<(engine_core::deferred_commands::EntityLifetime, u64)>; 8],
}
impl NativeGamepads {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            gilrs: Gilrs::new().map_err(|e| format!("Controller device initialization: {e}"))?,
            feedback_cursor: 0,
            last_output_error: None,
            effect_owners: std::array::from_fn(|_| None),
            devices: [None; 8],
            slots: ControllerSlots::default(),
            effects: std::array::from_fn(|_| None),
        })
    }
    /// Enumeration only fills empty slots; removing a pad never shifts its peers.
    pub fn poll(&mut self) -> Result<Vec<GamepadSample>, String> {
        // Bound each host turn even when a device floods events.
        let mut presses = Vec::new();
        for _ in 0..4096 {
            let Some(event) = self.gilrs.next_event() else {
                break;
            };
            match event.event {
                gilrs::EventType::Disconnected => {
                    // A disconnect/reconnect can reuse the same backend ID
                    // before final enumeration. Revoke the old incarnation at
                    // the event boundary, even when final state is connected.
                    presses.retain(|(id, _)| *id != event.id);
                    for index in 0..8 {
                        if let Some((id, connection)) = self.devices[index]
                            && id == event.id
                        {
                            self.stop(index);
                            self.slots.disconnect(connection)?;
                            self.devices[index] = None;
                        }
                    }
                }
                gilrs::EventType::ButtonPressed(button, _)
                    if presses.len() < 136 && !presses.contains(&(event.id, button)) =>
                {
                    presses.push((event.id, button));
                }
                _ => {}
            }
        }
        for index in 0..8 {
            if let Some((id, connection)) = self.devices[index]
                && !self.gilrs.gamepad(id).is_connected()
            {
                self.stop(index);
                self.slots.disconnect(connection)?;
                self.devices[index] = None;
            }
        }
        let mut connected = [None; 8];
        let mut connected_len = 0usize;
        for (id, _) in self.gilrs.gamepads().take(8) {
            connected[connected_len] = Some(id);
            connected_len += 1;
        }
        for id in connected[..connected_len].iter().flatten().copied() {
            if !self.devices.iter().flatten().any(|(known, _)| *known == id)
                && let Some(index) = self.devices.iter().position(Option::is_none)
            {
                let connection = self.slots.connect(index as u8)?;
                self.devices[index] = Some((id, connection));
            }
        }
        // Start is an explicit join gesture. Reconnected pads receive no old claim.
        for (id, button) in &presses {
            if *button == Button::Start
                && let Some((_, connection)) =
                    self.devices.iter().flatten().find(|(known, _)| known == id)
                && !(0..8)
                    .any(|player| self.slots.connection_for_player(player) == Some(*connection))
                && let Some(player) =
                    (0..8).find(|player| self.slots.connection_for_player(*player).is_none())
            {
                self.slots.claim(*connection, player)?;
            }
        }
        for index in 0..8 {
            if let Some((_, deadline)) = &self.effects[index]
                && Instant::now() >= *deadline
            {
                self.stop(index);
            }
            if let Some((id, connection)) = self.devices[index] {
                let pad = self.gilrs.gamepad(id);
                // W3C standard layout: face, shoulders, triggers, menu, sticks, dpad, home.
                let buttons: Vec<_> = [
                    Button::South,
                    Button::East,
                    Button::West,
                    Button::North,
                    Button::LeftTrigger,
                    Button::RightTrigger,
                    Button::LeftTrigger2,
                    Button::RightTrigger2,
                    Button::Select,
                    Button::Start,
                    Button::LeftThumb,
                    Button::RightThumb,
                    Button::DPadUp,
                    Button::DPadDown,
                    Button::DPadLeft,
                    Button::DPadRight,
                    Button::Mode,
                ]
                .into_iter()
                .map(|button| {
                    pad.button_data(button)
                        .map_or(0., |data| data.value())
                        .clamp(0., 1.)
                        .max(if presses.contains(&(id, button)) {
                            1.
                        } else {
                            0.
                        })
                })
                .collect();
                // gilrs Y is upward positive; shared/browser standard Y is downward positive.
                let axes = vec![
                    pad.value(Axis::LeftStickX),
                    -pad.value(Axis::LeftStickY),
                    pad.value(Axis::RightStickX),
                    -pad.value(Axis::RightStickY),
                ];
                self.slots
                    .sample(connection, GamepadSample { buttons, axes })?;
            }
        }
        if self.connected_count() == 0 {
            return Ok(Vec::new());
        }
        Ok(self.slots.samples())
    }
    pub fn connection_slots(&self) -> [Option<ControllerConnection>; 8] {
        std::array::from_fn(|index| self.devices[index].map(|(_, connection)| connection))
    }
    pub fn connected_count(&self) -> usize {
        self.devices.iter().flatten().count()
    }
    pub fn connections(&self) -> Vec<ControllerConnection> {
        self.devices
            .iter()
            .flatten()
            .map(|(_, connection)| *connection)
            .collect()
    }
    pub fn rumble_supported(&self, connection: ControllerConnection) -> bool {
        self.devices
            .get(connection.slot as usize)
            .and_then(|value| *value)
            .is_some_and(|(id, current)| {
                current == connection && self.gilrs.gamepad(id).is_ff_supported()
            })
    }
    /// One bounded effect per pad; a new request replaces output, never queues it.
    pub fn rumble(&mut self, request: &RumbleRequest) -> Result<(), String> {
        self.slots.validate_rumble(request)?;
        if !self.rumble_supported(request.connection) {
            return Err("Controller rumble unsupported on this device/platform".into());
        }
        let index = request.connection.slot as usize;
        self.stop(index);
        if request.duration_ms == 0 {
            return Ok(());
        }
        let id = self.devices[index].ok_or("Controller disconnected")?.0;
        use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Repeat, Replay, Ticks};
        let duration = Ticks::from_ms(u32::from(request.duration_ms));
        let mut builder = EffectBuilder::new();
        for kind in [
            BaseEffectType::Strong {
                magnitude: (request.strong * 65535.) as u16,
            },
            BaseEffectType::Weak {
                magnitude: (request.weak * 65535.) as u16,
            },
        ] {
            builder.add_effect(BaseEffect {
                kind,
                scheduling: Replay {
                    play_for: duration,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        let effect = builder
            .gamepads(&[id])
            .repeat(Repeat::For(duration))
            .finish(&mut self.gilrs)
            .map_err(|e| e.to_string())?;
        effect.play().map_err(|e| e.to_string())?;
        self.effects[index] = Some((
            effect,
            Instant::now() + Duration::from_millis(u64::from(request.duration_ms)),
        ));
        Ok(())
    }
    pub fn feedback(&mut self, world: &engine_core::EngineWorld, enabled: bool) {
        let Some(intents) = world.resource::<engine_features::RumbleIntents>() else {
            return;
        };
        if intents.cursor_lost(self.feedback_cursor) {
            self.baseline_feedback(world);
            return;
        }
        for index in 0..8 {
            if (self.effects[index].is_some() || self.effect_owners[index].is_some())
                && (!enabled
                    || self.effect_owners[index]
                        .as_ref()
                        .is_some_and(|(owner, serial)| {
                            world.entity_lifetime(&owner.entity_id).as_ref() != Some(owner)
                                || !intents.is_owner_live(world, *serial)
                        }))
            {
                self.stop(index);
            }
        }
        if intents.cursor() == self.feedback_cursor {
            return;
        }
        let pending: Vec<_> = intents
            .since(world, self.feedback_cursor)
            .cloned()
            .collect();
        self.feedback_cursor = intents.cursor();
        if !enabled {
            return;
        }
        for intent in pending {
            if let Some(connection) = self.slots.connection_for_player(intent.player) {
                let request = RumbleRequest {
                    connection,
                    strong: intent.strong,
                    weak: intent.weak,
                    duration_ms: intent.duration_ms,
                };
                match self.rumble(&request) {
                    Ok(()) => {
                        self.last_output_error = None;
                        self.effect_owners[connection.slot as usize] =
                            Some((intent.owner, intent.serial));
                    }
                    Err(error) => self.last_output_error = Some(error),
                }
            }
        }
    }
    pub fn baseline_feedback(&mut self, world: &engine_core::EngineWorld) {
        self.reset();
        self.feedback_cursor = world
            .resource::<engine_features::RumbleIntents>()
            .map_or(0, |state| state.cursor());
    }
    fn stop(&mut self, index: usize) {
        self.effect_owners[index] = None;
        if let Some((effect, _)) = self.effects[index].take() {
            let _ = effect.stop();
        }
    }
    pub fn reset(&mut self) {
        for index in 0..8 {
            self.stop(index);
        }
        self.slots.reset();
    }
}
impl Drop for NativeGamepads {
    fn drop(&mut self) {
        self.reset();
    }
}

/// Host UI repeat uses wall time; it never creates gameplay action edges.
#[derive(Default)]
pub struct ControllerUi {
    held: [bool; 7],
    repeat: Option<Instant>,
}
impl ControllerUi {
    pub fn is_idle(&self) -> bool {
        !self.held.iter().any(|v| *v) && self.repeat.is_none()
    }
    pub fn reset(&mut self) {
        self.held = [false; 7];
        self.repeat = None;
    }
    pub fn update(&mut self, pads: &[GamepadSample], ui: &mut crate::native_ui::NativeUi) {
        if pads.is_empty() && self.is_idle() {
            return;
        }
        let mut down = [false; 7];
        for pad in pads {
            let button = |index: usize| pad.buttons.get(index).is_some_and(|v| *v > 0.5);
            let axis = |index: usize| pad.axes.get(index).copied().unwrap_or(0.);
            down[0] |= button(12) || axis(1) < -0.6;
            down[1] |= button(13) || axis(1) > 0.6;
            down[2] |= button(14) || axis(0) < -0.6;
            down[3] |= button(15) || axis(0) > 0.6;
            down[4] |= button(0);
            down[5] |= button(1);
            down[6] |= button(9);
        }
        if ui.focused().is_none() {
            if down[6] && !self.held[6] {
                ui.key("Tab", true, false, false);
            }
            self.held = down;
            self.repeat = None;
            return;
        }
        let now = Instant::now();
        let repeat = self.repeat.is_some_and(|deadline| now >= deadline);
        for (index, code) in [
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Enter",
            "Escape",
            "Tab",
        ]
        .into_iter()
        .enumerate()
        {
            if down[index] != self.held[index] {
                ui.key(code, down[index], false, false);
            } else if index < 4 && down[index] && repeat {
                // NativeUi's navigation intentionally accepts fresh moves only.
                ui.key(code, true, false, false);
            }
        }
        if down[..4] != self.held[..4] {
            self.repeat = down[..4]
                .iter()
                .any(|v| *v)
                .then(|| now + Duration::from_millis(400));
        } else if repeat {
            self.repeat = Some(now + Duration::from_millis(100));
        }
        self.held = down;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gameplay_sticks_do_not_start_ui_navigation_or_repeat() {
        let mut navigation = ControllerUi::default();
        let mut ui = crate::native_ui::NativeUi::new();
        navigation.update(
            &[GamepadSample {
                buttons: vec![],
                axes: vec![1., 0.],
            }],
            &mut ui,
        );
        assert!(ui.focused().is_none());
        assert!(navigation.repeat.is_none());
        navigation.reset();
        assert_eq!(navigation.held, [false; 7]);
    }
}
