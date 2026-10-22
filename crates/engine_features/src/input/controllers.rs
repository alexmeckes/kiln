use super::{
    GamepadSample, InputBinding, InputMap, InputSample, finite, validate_input_map, validate_sample,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Host-only connection capability. Generations never enter simulation checkpoints.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ControllerConnection {
    pub slot: u8,
    pub generation: u64,
}
#[derive(Clone, Debug, Default)]
struct ControllerSlot {
    generation: u64,
    connected: bool,
    released: bool,
    player: Option<u8>,
    sample: GamepadSample,
}
/// Stable, bounded host slots. A replacement must connect explicitly and cannot
/// inherit the previous connection's player claim or held controls.
#[derive(Clone, Debug, Default)]
pub struct ControllerSlots {
    slots: [ControllerSlot; 8],
}
impl ControllerSlots {
    pub fn connect(&mut self, slot: u8) -> Result<ControllerConnection, String> {
        let state = self
            .slots
            .get_mut(slot as usize)
            .ok_or("Invalid controller slot")?;
        if state.connected {
            return Err("Controller slot already connected".into());
        }
        let generation = state
            .generation
            .checked_add(1)
            .filter(|generation| *generation <= 9_007_199_254_740_991)
            .ok_or("Controller generation exhausted")?;
        *state = ControllerSlot {
            generation,
            connected: true,
            ..Default::default()
        };
        Ok(ControllerConnection { slot, generation })
    }
    fn current_mut(
        &mut self,
        connection: ControllerConnection,
    ) -> Result<&mut ControllerSlot, String> {
        self.slots
            .get_mut(connection.slot as usize)
            .filter(|state| state.connected && state.generation == connection.generation)
            .ok_or_else(|| "Stale controller connection".into())
    }
    pub fn disconnect(&mut self, connection: ControllerConnection) -> Result<(), String> {
        let state = self.current_mut(connection)?;
        state.connected = false;
        state.player = None;
        state.released = false;
        state.sample = GamepadSample::default();
        Ok(())
    }
    pub fn claim(&mut self, connection: ControllerConnection, player: u8) -> Result<(), String> {
        if player >= 8 {
            return Err("Invalid player slot".into());
        }
        self.current_mut(connection)?;
        if self
            .slots
            .iter()
            .any(|state| state.connected && state.player == Some(player))
        {
            return Err("Player already claimed".into());
        }
        let state = self.current_mut(connection)?;
        if state.player.is_some() {
            return Err("Controller already claimed".into());
        }
        state.player = Some(player);
        state.released = false;
        state.sample = GamepadSample::default();
        Ok(())
    }
    pub fn release(&mut self, connection: ControllerConnection) -> Result<(), String> {
        let state = self.current_mut(connection)?;
        state.player = None;
        state.released = false;
        state.sample = GamepadSample::default();
        Ok(())
    }
    pub fn sample(
        &mut self,
        connection: ControllerConnection,
        sample: GamepadSample,
    ) -> Result<(), String> {
        validate_sample(&InputSample {
            gamepads: vec![sample.clone()],
            ..Default::default()
        })?;
        let state = self.current_mut(connection)?;
        // Axes may drift slightly. A full release barrier prevents reconnect or
        // reassignment from manufacturing an input edge from held controls.
        if !state.released {
            state.released = sample.buttons.iter().all(|value| *value <= 0.01)
                && sample.axes.iter().all(|value| value.abs() <= 0.1);
            state.sample = GamepadSample::default();
        } else {
            state.sample = sample;
        }
        Ok(())
    }
    /// Legacy maps retain positional slots. Empty positions are never compacted.
    pub fn samples(&self) -> Vec<GamepadSample> {
        self.slots
            .iter()
            .map(|state| state.sample.clone())
            .collect()
    }
    /// Explicit player routing, independent of device enumeration order.
    pub fn player_samples(&self) -> Vec<GamepadSample> {
        let mut samples = vec![GamepadSample::default(); 8];
        for state in &self.slots {
            if let Some(player) = state.player {
                samples[player as usize] = state.sample.clone();
            }
        }
        samples
    }
    pub fn connection_for_player(&self, player: u8) -> Option<ControllerConnection> {
        self.slots
            .iter()
            .enumerate()
            .find(|(_, state)| state.connected && state.player == Some(player))
            .map(|(slot, state)| ControllerConnection {
                slot: slot as u8,
                generation: state.generation,
            })
    }
    pub fn validate_rumble(&mut self, request: &RumbleRequest) -> Result<(), String> {
        request.validate()?;
        self.current_mut(request.connection)?;
        Ok(())
    }
    /// Focus loss/restore starts a new release barrier without replaying output.
    pub fn reset(&mut self) {
        for state in &mut self.slots {
            state.released = false;
            state.sample = GamepadSample::default();
        }
    }
}
/// Transient device output; hosts consume once and stop it on focus loss,
/// disconnect, restore or runtime replacement. Never checkpoint this request.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RumbleRequest {
    pub connection: ControllerConnection,
    pub strong: f32,
    pub weak: f32,
    pub duration_ms: u16,
}
impl RumbleRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.connection.slot >= 8
            || self.connection.generation == 0
            || self.connection.generation > 9_007_199_254_740_991
            || !finite(self.strong, 0., 1.)
            || !finite(self.weak, 0., 1.)
            || self.duration_ms > 5000
        {
            return Err("Rumble exceeds bounded controller output".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BindingOverride {
    pub map: u16,
    pub binding: u16,
    pub expected: InputBinding,
    pub replacement: InputBinding,
}
/// User preferences are host storage, separate from game saves and authored maps.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputPreferences {
    pub version: u8,
    pub overrides: Vec<BindingOverride>,
}
impl Default for InputPreferences {
    fn default() -> Self {
        Self {
            version: 1,
            overrides: Vec::new(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BindingConflict {
    pub first: [u16; 2],
    pub second: [u16; 2],
}
/// Apply atomically. Overrides preserve action identity; conflicts are reported
/// without rejecting intentional shared physical controls.
pub fn apply_input_preferences(
    maps: &[InputMap],
    preferences: &InputPreferences,
) -> Result<(Vec<InputMap>, Vec<BindingConflict>), String> {
    if maps.len() > 256 || preferences.version != 1 || preferences.overrides.len() > 256 {
        return Err("Unsupported or oversized input preferences".into());
    }
    for map in maps {
        validate_input_map(map)?;
    }
    // Default host preferences must preserve the existing mapping contract.
    // Conflict-report capacity only constrains an explicit rebinding operation.
    if preferences.overrides.is_empty() {
        return Ok((maps.to_vec(), Vec::new()));
    }
    let mut candidate = maps.to_vec();
    let mut seen = BTreeSet::new();
    for entry in &preferences.overrides {
        if !seen.insert((entry.map, entry.binding)) {
            return Err("Duplicate binding override".into());
        }
        let binding = candidate
            .get_mut(entry.map as usize)
            .and_then(|map| map.bindings.get_mut(entry.binding as usize))
            .ok_or("Missing binding override target")?;
        if *binding != entry.expected {
            return Err("Rebinding source changed".into());
        }
        if binding.action() != entry.replacement.action() {
            return Err("Rebinding cannot change logical action".into());
        }
        *binding = entry.replacement.clone();
    }
    for map in &candidate {
        validate_input_map(map)?;
    }
    let mut controls = BTreeMap::<String, [u16; 2]>::new();
    let mut conflicts = Vec::new();
    for (map_index, map) in candidate.iter().enumerate() {
        for (binding_index, binding) in map.bindings.iter().enumerate() {
            let key = match binding {
                InputBinding::Keyboard { code, .. } => format!("key:{code}"),
                InputBinding::MouseButton { button, .. } => format!("mouse:{button}"),
                InputBinding::GamepadButton {
                    gamepad, button, ..
                } => format!("pad:{gamepad}:button:{button}"),
                InputBinding::GamepadAxis { gamepad, axis, .. } => {
                    format!("pad:{gamepad}:axis:{axis}")
                }
                InputBinding::GamepadPlayerButton { player, button, .. } => {
                    format!("player:{player}:button:{button}")
                }
                InputBinding::GamepadPlayerAxis { player, axis, .. } => {
                    format!("player:{player}:axis:{axis}")
                }
                _ => continue,
            };
            let location = [map_index as u16, binding_index as u16];
            if let Some(first) = controls.get(&key) {
                if conflicts.len() == 256 {
                    return Err("Input conflict report exceeds capacity".into());
                }
                conflicts.push(BindingConflict {
                    first: *first,
                    second: location,
                });
            } else {
                controls.insert(key, location);
            }
        }
    }
    Ok((candidate, conflicts))
}

/// Opt-in game-facing haptic intent. Device connections are resolved by the host.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RumbleIntent {
    pub serial: u64,
    pub owner: engine_core::deferred_commands::EntityLifetime,
    pub player: u8,
    pub strong: f32,
    pub weak: f32,
    pub duration_ms: u16,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RumbleIntents {
    serial: u64,
    intents: Vec<RumbleIntent>,
}
impl RumbleIntents {
    /// Hosts baseline this cursor after load/restore; historical requests never replay.
    pub fn cursor_lost(&self, cursor: u64) -> bool {
        cursor > self.serial
            || self
                .intents
                .first()
                .is_some_and(|intent| cursor.saturating_add(1) < intent.serial)
    }
    pub fn is_owner_live(&self, world: &engine_core::EngineWorld, serial: u64) -> bool {
        self.intents.iter().any(|intent| {
            intent.serial == serial
                && world.entity_lifetime(&intent.owner.entity_id).as_ref() == Some(&intent.owner)
        })
    }
    pub fn cursor(&self) -> u64 {
        self.serial
    }
    pub fn since<'a>(
        &'a self,
        world: &'a engine_core::EngineWorld,
        cursor: u64,
    ) -> impl Iterator<Item = &'a RumbleIntent> + 'a {
        self.intents.iter().filter(move |intent| {
            intent.serial > cursor
                && world.entity_lifetime(&intent.owner.entity_id).as_ref() == Some(&intent.owner)
        })
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct ControllerFeedbackPlugin;
impl engine_core::Plugin for ControllerFeedbackPlugin {
    fn build(&self, builder: &mut engine_core::EngineBuilder) -> Result<(), String> {
        builder.register_resource(
            "engine.controller_feedback@1",
            RumbleIntents::default(),
            validate_feedback,
        )?;
        builder.register_extension("engine.controller_feedback_contract@1", serde_json::json!({
            "resource":"engine.controller_feedback@1", "capacity":32, "maximum_duration_ms":5000,
            "ownership":"entity incarnation", "release_barrier":{"button_max":0.01,"axis_absolute_max":0.1}, "restore":"hosts baseline serial and stop device output",
            "overflow":"cursor_lost requires explicit resynchronization"
        }), ControllerFeedbackContract)?;
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct ControllerFeedbackContract;
fn validate_rumble_values(
    player: u8,
    strong: f32,
    weak: f32,
    duration_ms: u16,
) -> Result<(), String> {
    if player >= 8 || !finite(strong, 0., 1.) || !finite(weak, 0., 1.) || duration_ms > 5000 {
        return Err("Rumble exceeds bounded player output".into());
    }
    Ok(())
}
/// Publish a bounded once-only host observation from a game system. The owner
/// pins its entity incarnation; hosts drop expired owners and clear device output
/// on restore/focus loss. Overflow keeps only the newest 32 transient intents.
pub fn request_rumble(
    world: &mut engine_core::EngineWorld,
    owner: &engine_core::deferred_commands::EntityLifetime,
    player: u8,
    strong: f32,
    weak: f32,
    duration_ms: u16,
) -> Result<u64, String> {
    validate_rumble_values(player, strong, weak, duration_ms)?;
    if world.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
        return Err("Controller feedback owner expired".into());
    }
    let state = world
        .resource_mut::<RumbleIntents>()
        .ok_or("Install ControllerFeedbackPlugin")?;
    let serial = state
        .serial
        .checked_add(1)
        .filter(|serial| *serial <= 9_007_199_254_740_991)
        .ok_or("Controller feedback serial exhausted")?;
    if state.intents.len() == 32 {
        state.intents.remove(0);
    }
    state.intents.push(RumbleIntent {
        serial,
        owner: owner.clone(),
        player,
        strong,
        weak,
        duration_ms,
    });
    state.serial = serial;
    Ok(serial)
}

fn validate_feedback(state: &RumbleIntents) -> Result<(), String> {
    if state.intents.len() > 32 || state.serial > 9_007_199_254_740_991 {
        return Err("Controller feedback capacity exceeded".into());
    }
    if state.intents.is_empty() != (state.serial == 0)
        || state
            .intents
            .last()
            .is_some_and(|intent| intent.serial != state.serial)
        || state.intents.len() as u64 != state.serial.min(32)
    {
        return Err("Invalid controller feedback suffix".into());
    }
    let mut previous = state.serial.saturating_sub(state.intents.len() as u64);
    for intent in &state.intents {
        validate_rumble_values(
            intent.player,
            intent.strong,
            intent.weak,
            intent.duration_ms,
        )?;
        if intent.serial != previous + 1
            || intent.serial > state.serial
            || intent.owner.generation > engine_core::MAX_TICK
            || !uuid::Uuid::parse_str(&intent.owner.entity_id)
                .is_ok_and(|id| id.to_string() == intent.owner.entity_id)
        {
            return Err("Invalid controller feedback history".into());
        }
        previous = intent.serial;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_feedback_suffixes_are_rejected() {
        assert!(validate_feedback(&RumbleIntents::default()).is_ok());
        let intent = RumbleIntent {
            serial: 1,
            owner: engine_core::deferred_commands::EntityLifetime {
                entity_id: "ad000000-0000-4000-8000-000000000001".into(),
                generation: 0,
            },
            player: 0,
            strong: 1.,
            weak: 0.,
            duration_ms: 10,
        };
        let mut state = RumbleIntents {
            serial: 1,
            intents: vec![intent],
        };
        assert!(validate_feedback(&state).is_ok());
        state.serial = 2;
        assert!(validate_feedback(&state).is_err());
        state.serial = 1;
        state.intents[0].serial = 0;
        assert!(validate_feedback(&state).is_err());
        state.intents[0].serial = 1;
        state.intents[0].owner.generation = engine_core::MAX_TICK + 1;
        assert!(validate_feedback(&state).is_err());
        state.intents[0].owner.generation = 0;
        state.intents[0].owner.entity_id = "bad".into();
        assert!(validate_feedback(&state).is_err());
    }
}
