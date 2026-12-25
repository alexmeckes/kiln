//! Device observations for the native host. Logical mapping stays in features;
//! device state is deliberately absent from checkpoints.
use engine_core::{EngineWorld, InputState, input_contexts::capture_reset_message};
use engine_features::{InputMap, InputSample, map_inputs};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct NativeInput {
    physical: InputSample,
    preferences: engine_features::InputPreferences,
    cached_maps_key: Option<(u64, u64, u64, u64)>,
    cached_resolved_maps: Vec<InputMap>,
    pad_barriers: [bool; 8],
    player_pad_barriers: [bool; 8],
    pending_gamepads: Vec<engine_features::GamepadSample>,
    pending_player_gamepads: Vec<engine_features::GamepadSample>,
    pending_keys: BTreeSet<String>,
    pending_buttons: BTreeSet<u8>,
    reset_pending: bool,
    keyboard_captured: bool,
    modal_captured: bool,
}

impl NativeInput {
    /// Validate authored maps against the target's supported device contracts.
    pub fn validate(world: &EngineWorld) -> Result<(), String> {
        for (id, map) in world.iter::<InputMap>() {
            crate::capabilities::input_map(map).map_err(|error| format!("{error} ({id})"))?;
        }
        Ok(())
    }

    /// Codes use the same physical-key names as authored browser InputMap data.
    pub fn key(&mut self, code: &str, down: bool, repeat: bool) -> Result<(), String> {
        if code.is_empty() || code.len() > 64 || !code.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err("Native key requires a bounded physical code".into());
        }
        if down {
            // Focus/capture reset can occur while the OS still repeats a held
            // key. A repeat cannot re-admit a key whose ownership was cleared.
            if repeat && !self.physical.keys.contains(code) {
                return Ok(());
            }
            if self.physical.keys.len() >= 256 && !self.physical.keys.contains(code) {
                return Err("Native keyboard exceeds 256 held keys".into());
            }
            if self.pending_keys.len() >= 256 && !self.pending_keys.contains(code) {
                return Err("Native keyboard exceeds 256 pending keys".into());
            }
            self.physical.keys.insert(code.into());
            self.pending_keys.insert(code.into());
        } else {
            self.physical.keys.remove(code);
        }
        Ok(())
    }

    pub fn mouse_button(&mut self, button: u8, down: bool) -> Result<(), String> {
        if button >= 8 {
            return Err("Native mouse button exceeds supported range".into());
        }
        if down {
            self.physical.mouse_buttons.insert(button);
            self.pending_buttons.insert(button);
        } else {
            self.physical.mouse_buttons.remove(&button);
        }
        Ok(())
    }

    pub fn motion(&mut self, delta: [f32; 2]) -> Result<(), String> {
        if delta.iter().any(|v| !v.is_finite()) {
            return Err("Native mouse motion must be finite".into());
        }
        for (value, delta) in self.physical.mouse_delta.iter_mut().zip(delta) {
            *value = (*value + delta).clamp(-10000., 10000.);
        }
        Ok(())
    }

    pub fn wheel(&mut self, delta: f32) -> Result<(), String> {
        if !delta.is_finite() {
            return Err("Native wheel motion must be finite".into());
        }
        self.physical.wheel = (self.physical.wheel + delta).clamp(-10000., 10000.);
        Ok(())
    }

    pub fn pointer_world(&mut self, point: Option<[f32; 2]>) -> Result<(), String> {
        if point.is_some_and(|p| p.iter().any(|v| !v.is_finite() || v.abs() > 10000.)) {
            return Err("Native world pointer is outside supported bounds".into());
        }
        self.physical.pointer_world = point;
        Ok(())
    }

    pub fn pointer_ray(&mut self, ray: Option<engine_features::PointerRay>) -> Result<(), String> {
        if let Some(ray) = &ray {
            ray.validate()?;
        }
        self.physical.pointer_ray = ray;
        Ok(())
    }

    /// Call on focus loss, pause/load and scene replacement. Queued UI device
    /// edits must be cancelled separately by NativeUi::clear_input.
    pub fn reset(&mut self) {
        self.physical = InputSample::default();
        self.pad_barriers = [true; 8];
        self.player_pad_barriers = [true; 8];
        self.pending_gamepads.clear();
        self.pending_player_gamepads.clear();
        self.pending_keys.clear();
        self.pending_buttons.clear();
        self.reset_pending = true;
    }

    pub fn clear_controllers(&mut self) {
        self.physical.gamepads.clear();
        self.physical.player_gamepads.clear();
        self.pending_gamepads.clear();
        self.pending_player_gamepads.clear();
    }

    /// Returns `true` when any physical or pending gamepad samples are buffered.
    pub fn has_gamepad_samples(&self) -> bool {
        !self.physical.gamepads.is_empty()
            || !self.physical.player_gamepads.is_empty()
            || !self.pending_gamepads.is_empty()
            || !self.pending_player_gamepads.is_empty()
    }

    /// Clears current physical gamepad samples without allocating or disturbing
    /// already-latched pending presses for the next fixed sample.
    pub fn clear_gamepad_samples(&mut self) {
        self.physical.gamepads.clear();
        self.physical.player_gamepads.clear();
    }

    pub fn player_gamepads(
        &mut self,
        samples: Vec<engine_features::GamepadSample>,
    ) -> Result<(), String> {
        if samples.is_empty() {
            self.physical.player_gamepads.clear();
            return Ok(());
        }
        map_inputs(
            &[],
            &InputSample {
                player_gamepads: samples.clone(),
                ..Default::default()
            },
        )?;
        let samples = barrier_pads(samples, &mut self.player_pad_barriers);
        latch_pads(&mut self.pending_player_gamepads, &samples);
        self.physical.player_gamepads = samples;
        Ok(())
    }

    pub fn gamepads(&mut self, samples: Vec<engine_features::GamepadSample>) -> Result<(), String> {
        if samples.is_empty() {
            self.physical.gamepads.clear();
            return Ok(());
        }
        map_inputs(
            &[],
            &InputSample {
                gamepads: samples.clone(),
                ..Default::default()
            },
        )?;
        let samples = barrier_pads(samples, &mut self.pad_barriers);
        latch_pads(&mut self.pending_gamepads, &samples);
        self.physical.gamepads = samples;
        Ok(())
    }

    pub fn preferences(&self) -> &engine_features::InputPreferences {
        &self.preferences
    }
    pub fn rebind(
        &mut self,
        world: &EngineWorld,
        preferences: engine_features::InputPreferences,
    ) -> Result<Vec<engine_features::BindingConflict>, String> {
        let maps: Vec<_> = world
            .iter::<InputMap>()
            .map(|(_, map)| map.clone())
            .collect();
        let (_, conflicts) = engine_features::apply_input_preferences(&maps, &preferences)?;
        self.reset();
        self.preferences = preferences;
        self.cached_maps_key = None;
        self.cached_resolved_maps.clear();
        Ok(conflicts)
    }

    /// Publish UI focus changes at the device event boundary, before accepting
    /// later keydowns. Waiting until sampling would erase a fresh press made
    /// after focus was released, or miss enter/leave transitions between ticks.
    pub fn set_keyboard_captured(&mut self, captured: bool) {
        if self.keyboard_captured != captured {
            self.physical.keys.clear();
            self.pending_keys.clear();
            self.clear_controllers();
            self.pad_barriers = [true; 8];
            self.player_pad_barriers = [true; 8];
            // A global reset message would suppress the authored UI action that
            // entered focus. Release only physical keyboard ownership here.
            self.keyboard_captured = captured;
        }
    }

    /// Modal routing owns every gameplay device, including background pointer
    /// observations. Clearing both edges prevents an old hold from resuming.
    pub fn set_modal_captured(&mut self, captured: bool) {
        if self.modal_captured != captured {
            self.physical = InputSample::default();
            self.pending_keys.clear();
            self.pending_buttons.clear();
            self.clear_controllers();
            self.pad_barriers = [true; 8];
            self.player_pad_barriers = [true; 8];
            self.modal_captured = captured;
        }
    }

    pub fn sample(
        &mut self,
        world: &EngineWorld,
        ui: InputState,
        keyboard_captured: bool,
    ) -> Result<InputState, String> {
        let key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.topology_epoch(),
            world.input_map_epoch(),
        );
        if self.cached_maps_key != Some(key) {
            let raw_maps: Vec<InputMap> = world
                .iter::<InputMap>()
                .map(|(_, map)| map.clone())
                .collect();
            let (resolved, _) =
                engine_features::apply_input_preferences(&raw_maps, &self.preferences)?;
            self.cached_resolved_maps = resolved;
            self.cached_maps_key = Some(key);
        }
        let resolved = std::mem::take(&mut self.cached_resolved_maps);
        let result = self.sample_with_resolved_maps(
            &resolved,
            world.has_input_contexts(),
            ui,
            keyboard_captured,
        );
        self.cached_resolved_maps = resolved;
        result
    }

    /// Sample logical input against pre-extracted `InputMap` components so async simulation
    /// mode can map OS device events on the main thread without locking `EngineWorld`.
    pub fn sample_with_maps(
        &mut self,
        maps: &[InputMap],
        has_input_contexts: bool,
        ui: InputState,
        keyboard_captured: bool,
    ) -> Result<InputState, String> {
        let (maps, _) = engine_features::apply_input_preferences(maps, &self.preferences)?;
        self.sample_with_resolved_maps(&maps, has_input_contexts, ui, keyboard_captured)
    }

    fn sample_with_resolved_maps(
        &mut self,
        maps: &[InputMap],
        has_input_contexts: bool,
        ui: InputState,
        keyboard_captured: bool,
    ) -> Result<InputState, String> {
        self.set_keyboard_captured(keyboard_captured);
        let mut physical = self.physical.clone();
        physical.keys.extend(self.pending_keys.iter().cloned());
        physical.mouse_buttons.extend(&self.pending_buttons);
        if keyboard_captured {
            physical.keys.clear();
        }
        latch_pads(&mut physical.gamepads, &self.pending_gamepads);
        latch_pads(&mut physical.player_gamepads, &self.pending_player_gamepads);
        if keyboard_captured {
            physical.gamepads.clear();
            physical.player_gamepads.clear();
        }
        if self.modal_captured {
            physical = InputSample::default();
        }
        let mut input = map_inputs(maps, &physical)?;
        for (action, value) in ui.actions {
            let combined = input.actions.entry(action).or_default();
            *combined = (*combined + value).clamp(-1., 1.);
        }
        input.messages = ui.messages;
        if self.reset_pending && has_input_contexts {
            input.messages.insert(0, capture_reset_message());
        }
        input.validate()?;
        self.pending_keys.clear();
        self.pending_buttons.clear();
        self.pending_gamepads.clear();
        self.pending_player_gamepads.clear();
        self.physical.mouse_delta = [0.; 2];
        self.physical.wheel = 0.;
        self.reset_pending = false;
        Ok(input)
    }
}

fn barrier_pads(
    mut samples: Vec<engine_features::GamepadSample>,
    barriers: &mut [bool; 8],
) -> Vec<engine_features::GamepadSample> {
    for (sample, blocked) in samples.iter_mut().zip(barriers) {
        if *blocked {
            *blocked = !sample.buttons.iter().all(|v| *v <= 0.01)
                || !sample.axes.iter().all(|v| v.abs() <= 0.1);
            *sample = Default::default();
        }
    }
    samples
}

// Retain button presses between fixed samples, including down/up in one host turn.
fn latch_pads(
    target: &mut Vec<engine_features::GamepadSample>,
    samples: &[engine_features::GamepadSample],
) {
    if target.len() < samples.len() {
        target.resize_with(samples.len(), Default::default);
    }
    for (target, source) in target.iter_mut().zip(samples) {
        if target.buttons.len() < source.buttons.len() {
            target.buttons.resize(source.buttons.len(), 0.);
        }
        for (target, source) in target.buttons.iter_mut().zip(&source.buttons) {
            *target = target.max(*source);
        }
        target.axes = source.axes.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::EngineBuilder;
    use engine_features::{FeaturesPlugin, INPUT_MAP};
    use serde_json::json;

    #[test]
    fn held_controllers_survive_multiple_fixed_samples_and_short_presses_deliver_once() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.register_action("fire", "Fire", 0., 1.).unwrap();
        builder.register_action("move", "Move", -1., 1.).unwrap();
        let engine = builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d1000000-0000-4000-8000-000000000001","label":"Controller fixture","entities":{
            "d1000000-0000-4000-8000-000000000002":{"label":"Input","parent":null,"components":{
                INPUT_MAP:{"bindings":[{"kind":"gamepad_button","gamepad":0,"button":0,"action":"fire"},{"kind":"gamepad_axis","gamepad":0,"axis":0,"action":"move","deadzone":0.,"scale":1.}]}
            }}
        }})).unwrap(), 1).unwrap();
        let mut input = NativeInput::default();
        let pad = |button, axis| {
            vec![engine_features::GamepadSample {
                buttons: vec![button],
                axes: vec![axis],
            }]
        };
        input.gamepads(pad(1., 0.5)).unwrap();
        for _ in 0..3 {
            let mapped = input
                .sample(engine.world(), Default::default(), false)
                .unwrap();
            assert_eq!(mapped.actions["fire"], 1.);
            assert_eq!(mapped.actions["move"], 0.5);
        }
        input.gamepads(pad(0., 0.)).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), Default::default(), false)
                .unwrap()
                .actions["fire"],
            0.
        );
        input.gamepads(pad(1., 0.)).unwrap();
        input.gamepads(pad(0., 0.)).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), Default::default(), false)
                .unwrap()
                .actions["fire"],
            1.
        );
        assert_eq!(
            input
                .sample(engine.world(), Default::default(), false)
                .unwrap()
                .actions["fire"],
            0.
        );
    }

    #[test]
    fn controller_capture_exit_requires_neutral_before_held_button_can_map() {
        let mut input = NativeInput::default();
        let pad = |value| {
            vec![engine_features::GamepadSample {
                buttons: vec![value],
                axes: vec![],
            }]
        };
        input.set_keyboard_captured(true);
        input.set_keyboard_captured(false);
        input.gamepads(pad(1.)).unwrap();
        assert!(input.physical.gamepads[0].buttons.is_empty());
        input.gamepads(pad(1.)).unwrap();
        assert!(input.physical.gamepads[0].buttons.is_empty());
        input.gamepads(pad(0.)).unwrap();
        input.gamepads(pad(1.)).unwrap();
        assert_eq!(input.physical.gamepads[0].buttons, vec![1.]);
    }

    #[test]
    fn controller_press_is_retained_until_one_sample_and_disconnect_clears_it() {
        let mut input = NativeInput::default();
        let pad = |value| {
            vec![engine_features::GamepadSample {
                buttons: vec![value],
                axes: vec![],
            }]
        };
        input.gamepads(pad(1.)).unwrap();
        input.gamepads(pad(0.)).unwrap();
        assert_eq!(input.pending_gamepads[0].buttons[0], 1.);
        let engine = engine();
        input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert!(input.pending_gamepads.is_empty());
        input.gamepads(pad(1.)).unwrap();
        input.clear_controllers();
        assert!(input.pending_gamepads.is_empty());
        assert!(input.physical.gamepads.is_empty());
    }

    #[test]
    fn controller_sample_invalid_update_is_atomic() {
        let mut input = NativeInput::default();
        assert!(
            input
                .gamepads(vec![engine_features::GamepadSample {
                    buttons: vec![f32::NAN],
                    axes: vec![]
                }])
                .is_err()
        );
        assert!(input.physical.gamepads.is_empty());
        assert!(input.pending_gamepads.is_empty());
    }

    #[test]
    fn pointer_ray_rejects_invalid_updates_and_reset_releases_it() {
        let mut input = NativeInput::default();
        let ray = engine_features::PointerRay {
            origin: [1., 5., -3.],
            direction: [0., -1., 0.],
        };
        input.pointer_ray(Some(ray.clone())).unwrap();
        assert!(
            input
                .pointer_ray(Some(engine_features::PointerRay {
                    direction: [0.; 3],
                    ..ray.clone()
                }))
                .is_err()
        );
        assert_eq!(input.physical.pointer_ray, Some(ray));
        input.reset();
        assert_eq!(input.physical.pointer_ray, None);
        assert!(input.reset_pending);
    }

    fn engine() -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.register_action("move", "Move", -1., 1.).unwrap();
        builder.register_action("fire", "Fire", 0., 1.).unwrap();
        builder
            .add_plugin(engine_core::input_contexts::InputContextsPlugin {
                default_context: "game".into(),
                contexts: vec![engine_core::input_contexts::InputContext {
                    name: "game".into(),
                    actions: ["move".into(), "fire".into()].into(),
                    modal: false,
                    buffer_samples: 6,
                }],
            })
            .unwrap();
        builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d1000000-0000-4000-8000-000000000001","label":"Native input fixture","entities":{
            "d1000000-0000-4000-8000-000000000002":{"label":"Input","parent":null,"components":{
                INPUT_MAP:{"bindings":[{"kind":"keyboard","code":"KeyW","action":"move","value":1.},{"kind":"mouse_button","button":0,"action":"fire","value":1.}]}
            }}
        }})).unwrap(), 1).unwrap()
    }

    #[test]
    fn quick_events_survive_one_sample_and_focus_reset_rejects_stale_repeat() {
        let engine = engine();
        let mut input = NativeInput::default();
        input.key("KeyW", true, false).unwrap();
        input.key("KeyW", false, false).unwrap();
        input.mouse_button(0, true).unwrap();
        input.mouse_button(0, false).unwrap();
        let sample = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(sample.actions["move"], 1.);
        assert_eq!(sample.actions["fire"], 1.);
        let sample = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(sample.actions["move"], 0.);
        assert_eq!(sample.actions["fire"], 0.);
        input.key("KeyW", true, false).unwrap();
        input.reset();
        input.key("KeyW", true, true).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), InputState::default(), false)
                .unwrap()
                .actions["move"],
            0.
        );
        input.key("KeyW", false, false).unwrap();
        input.key("KeyW", true, false).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), InputState::default(), false)
                .unwrap()
                .actions["move"],
            1.
        );
    }

    #[test]
    fn ui_capture_releases_gameplay_and_observation_does_not_mutate_world() {
        let engine = engine();
        let before = engine.checkpoint().unwrap();
        let mut input = NativeInput::default();
        input.key("KeyW", true, false).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), InputState::default(), true)
                .unwrap()
                .actions["move"],
            0.
        );
        assert_eq!(
            input
                .sample(engine.world(), InputState::default(), false)
                .unwrap()
                .actions["move"],
            0.
        );
        assert_eq!(engine.checkpoint().unwrap(), before);
    }

    #[test]
    fn modal_capture_blocks_pointer_and_keys_without_replaying_old_holds() {
        let engine = engine();
        let mut input = NativeInput::default();
        input.key("KeyW", true, false).unwrap();
        input.mouse_button(0, true).unwrap();
        input.set_modal_captured(true);
        input.key("KeyW", true, false).unwrap();
        input.mouse_button(0, true).unwrap();
        input.motion([100., 50.]).unwrap();
        input.wheel(100.).unwrap();
        input.pointer_world(Some([3., 4.])).unwrap();
        let sample = input
            .sample(
                engine.world(),
                InputState {
                    actions: [("fire".into(), 1.)].into(),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        assert_eq!(sample.actions["move"], 0.);
        // Explicit authored UI actions still reach the simulation.
        assert_eq!(sample.actions["fire"], 1.);
        input.set_modal_captured(false);
        input.key("KeyW", true, true).unwrap();
        let sample = input
            .sample(engine.world(), Default::default(), false)
            .unwrap();
        assert_eq!(sample.actions["move"], 0.);
        assert_eq!(sample.actions["fire"], 0.);
        assert!(input.physical.pointer_world.is_none());
        assert_eq!(input.physical.mouse_delta, [0.; 2]);
        assert_eq!(input.physical.wheel, 0.);
    }

    #[test]
    fn fresh_key_after_leaving_ui_focus_survives_the_next_sample() {
        let engine = engine();
        let mut input = NativeInput::default();
        input.set_keyboard_captured(true);
        input
            .sample(engine.world(), InputState::default(), true)
            .unwrap();
        input.set_keyboard_captured(false);
        input.key("KeyW", true, false).unwrap();
        let sample = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(sample.actions["move"], 1.);
        assert!(sample.messages.is_empty());
    }

    #[test]
    fn focus_entered_and_left_between_samples_releases_old_held_keys() {
        let engine = engine();
        let mut input = NativeInput::default();
        input.key("KeyW", true, false).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), InputState::default(), false)
                .unwrap()
                .actions["move"],
            1.
        );
        input.set_keyboard_captured(true);
        input.set_keyboard_captured(false);
        input.key("KeyW", true, true).unwrap();
        let sample = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(sample.actions["move"], 0.);
        assert!(sample.messages.is_empty());
        input.key("KeyW", false, false).unwrap();
        input.key("KeyW", true, false).unwrap();
        assert_eq!(
            input
                .sample(engine.world(), InputState::default(), false)
                .unwrap()
                .actions["move"],
            1.
        );
    }

    #[test]
    fn entering_ui_focus_keeps_fresh_authored_action_and_records_explicit_reset() {
        let mut engine = engine();
        let mut input = NativeInput::default();
        input.key("KeyW", true, false).unwrap();
        let sample = input
            .sample(
                engine.world(),
                InputState {
                    actions: [("fire".into(), 1.)].into(),
                    messages: Vec::new(),
                },
                true,
            )
            .unwrap();
        assert!(sample.messages.is_empty());
        engine.step(sample).unwrap();
        assert!(
            engine
                .world()
                .action_state("game", "fire")
                .unwrap()
                .just_pressed
        );
        assert_eq!(
            engine.world().action_state("game", "move").unwrap().value,
            0.
        );
        input.reset();
        let reset = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(reset.messages, vec![capture_reset_message()]);
        assert!(
            input
                .sample(engine.world(), InputState::default(), false)
                .unwrap()
                .messages
                .is_empty()
        );
    }

    #[test]
    fn clear_gamepad_samples_and_empty_fast_path_preserve_latched_press_and_clear_physical() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.register_action("fire", "Fire", 0., 1.).unwrap();
        let engine = builder
            .build(
                serde_json::from_value(json!({
                    "schema_version": 1,
                    "id": "d1000000-0000-4000-8000-000000000001",
                    "label": "Idle gamepad fast-path fixture",
                    "entities": {
                        "d1000000-0000-4000-8000-000000000002": {
                            "label": "Input",
                            "parent": null,
                            "components": {
                                INPUT_MAP: {
                                    "bindings": [{
                                        "kind": "gamepad_button",
                                        "gamepad": 0,
                                        "button": 0,
                                        "action": "fire"
                                    }]
                                }
                            }
                        }
                    }
                }))
                .unwrap(),
                1,
            )
            .unwrap();

        let mut input = NativeInput::default();
        assert!(!input.has_gamepad_samples());

        // Empty fast paths are no-ops when already idle.
        input.gamepads(Vec::new()).unwrap();
        input.player_gamepads(Vec::new()).unwrap();
        input.clear_gamepad_samples();
        assert!(!input.has_gamepad_samples());

        // Press latches into pending_gamepads; clear_gamepad_samples clears physical only.
        let pressed = vec![engine_features::GamepadSample {
            buttons: vec![1.0],
            axes: vec![],
        }];
        input.gamepads(pressed.clone()).unwrap();
        input.player_gamepads(pressed).unwrap();
        assert!(input.has_gamepad_samples());
        input.clear_gamepad_samples();
        assert!(input.physical.gamepads.is_empty());
        assert!(input.physical.player_gamepads.is_empty());
        assert!(input.has_gamepad_samples());

        // Next fixed sample consumes the latched press once, then buffers are empty.
        let first = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(first.actions["fire"], 1.0);
        assert!(!input.has_gamepad_samples());
        let second = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(second.actions["fire"], 0.0);

        // Passing empty Vecs matches clear_gamepad_samples; clear_controllers wipes pending too.
        let pressed = vec![engine_features::GamepadSample {
            buttons: vec![1.0],
            axes: vec![],
        }];
        input.gamepads(pressed.clone()).unwrap();
        input.player_gamepads(pressed).unwrap();
        input.gamepads(Vec::new()).unwrap();
        input.player_gamepads(Vec::new()).unwrap();
        assert!(input.physical.gamepads.is_empty());
        assert!(input.physical.player_gamepads.is_empty());
        assert!(input.has_gamepad_samples());
        input.clear_controllers();
        assert!(!input.has_gamepad_samples());
    }

    #[test]
    fn native_input_caches_input_maps_and_invalidates_on_mutation_or_rebind() {
        let mut engine = engine();
        let mut input = NativeInput::default();
        input.key("KeyW", true, false).unwrap();

        let first = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(first.actions["move"], 1.0);
        let cached_key = input.cached_maps_key.expect("cache populated");

        // Second sample on same world reuses cached InputMap key.
        let second = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_eq!(second.actions["move"], 1.0);
        assert_eq!(input.cached_maps_key, Some(cached_key));

        // Mutating InputMap in the world advances input_map_epoch and invalidates the cache.
        engine = engine
            .edited_candidate(|world| {
                let map = world
                    .get_mut::<InputMap>("d1000000-0000-4000-8000-000000000002")
                    .unwrap();
                map.bindings.clear();
                Ok(())
            })
            .unwrap();
        let third = input
            .sample(engine.world(), InputState::default(), false)
            .unwrap();
        assert_ne!(input.cached_maps_key, Some(cached_key));
        assert_eq!(third.actions.get("move").copied().unwrap_or(0.0), 0.0);
    }
}
