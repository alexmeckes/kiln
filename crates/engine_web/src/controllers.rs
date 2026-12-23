//! Transient controller ownership and preferences. Neither belongs to saves.
use crate::{WasmSimulation, error};
use engine_features::input::{
    ControllerConnection, ControllerSlots, InputPreferences, RumbleRequest, apply_input_preferences,
};
use wasm_bindgen::prelude::*;

#[derive(Default)]
pub(crate) struct ControllerHost {
    pub slots: ControllerSlots,
    pub preferences: InputPreferences,
    pub managed: bool,
    feedback_reset: std::cell::Cell<bool>,
}

impl WasmSimulation {
    pub(crate) fn reset_controller_capture(&mut self) {
        self.controllers.slots.reset();
        self.controllers.feedback_reset.set(true);
    }
    pub(crate) fn input_maps(&self) -> Vec<engine_features::InputMap> {
        let world = self.simulation().engine().world();
        if !world.has_component_type::<engine_features::InputMap>() {
            return Vec::new();
        }
        world
            .iter::<engine_features::InputMap>()
            .map(|(_, map)| map.clone())
            .collect()
    }
}
#[wasm_bindgen]
impl WasmSimulation {
    pub fn input_maps_json(&self) -> Result<String, JsValue> {
        let (maps, _) = apply_input_preferences(&self.input_maps(), &self.controllers.preferences)
            .map_err(error)?;
        serde_json::to_string(&maps).map_err(error)
    }
    pub fn controller_connect(&mut self, slot: u8) -> Result<String, JsValue> {
        let connection = self.controllers.slots.connect(slot).map_err(error)?;
        self.controllers.managed = true;
        serde_json::to_string(&connection).map_err(error)
    }
    pub fn controller_disconnect(&mut self, connection_json: &str) -> Result<(), JsValue> {
        self.controllers
            .slots
            .disconnect(connection(connection_json)?)
            .map_err(error)
    }
    pub fn controller_claim(&mut self, connection_json: &str, player: u8) -> Result<(), JsValue> {
        self.controllers
            .slots
            .claim(connection(connection_json)?, player)
            .map_err(error)
    }
    pub fn controller_release(&mut self, connection_json: &str) -> Result<(), JsValue> {
        self.controllers
            .slots
            .release(connection(connection_json)?)
            .map_err(error)
    }
    pub fn controller_sample(
        &mut self,
        connection_json: &str,
        sample_json: &str,
    ) -> Result<(), JsValue> {
        if sample_json.len() > 4096 {
            return Err(error("Controller sample exceeds 4 KiB"));
        }
        self.controllers
            .slots
            .sample(
                connection(connection_json)?,
                serde_json::from_str(sample_json).map_err(error)?,
            )
            .map_err(error)
    }
    pub fn controller_reset(&mut self) {
        self.reset_controller_capture();
    }
    /// Validate against current authored bindings before atomically replacing preferences.
    pub fn set_input_preferences(&mut self, preferences_json: &str) -> Result<String, JsValue> {
        if preferences_json.len() > 64 * 1024 {
            return Err(error("Input preferences exceed 64 KiB"));
        }
        let preferences: InputPreferences =
            serde_json::from_str(preferences_json).map_err(error)?;
        let (_, conflicts) =
            apply_input_preferences(&self.input_maps(), &preferences).map_err(error)?;
        self.controllers.preferences = preferences;
        self.controllers.slots.reset();
        serde_json::to_string(&conflicts).map_err(error)
    }
    pub fn input_preferences(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.controllers.preferences).map_err(error)
    }
    /// Read bounded producer-owned intent; caller baselines cursor on runtime admission.
    pub fn controller_feedback(&self, cursor: u64, active_json: &str) -> Result<String, JsValue> {
        if active_json.len() > 4096 {
            return Err(error("Active rumble list exceeds 4 KiB"));
        }
        let active: Vec<u64> = serde_json::from_str(active_json).map_err(error)?;
        if active.len() > 8 {
            return Err(error("Too many active rumble requests"));
        }
        let world = self.simulation().engine().world();
        let reset = self.controllers.feedback_reset.replace(false);
        #[derive(serde::Serialize)]
        struct ControllerFeedbackReply<'a, I: serde::Serialize> {
            cursor: u64,
            lost: bool,
            intents: &'a [I],
            live: &'a [u64],
        }
        match world.resource::<engine_features::input::RumbleIntents>() {
            Some(state) => {
                let intents: Vec<_> = state.since(world, cursor).collect();
                let live: Vec<u64> = active
                    .into_iter()
                    .filter(|serial| state.is_owner_live(world, *serial))
                    .collect();
                serde_json::to_string(&ControllerFeedbackReply {
                    cursor: state.cursor(),
                    lost: reset || state.cursor_lost(cursor),
                    intents: &intents,
                    live: &live,
                })
                .map_err(error)
            }
            None => serde_json::to_string(&ControllerFeedbackReply::<u8> {
                cursor: 0,
                lost: reset,
                intents: &[],
                live: &[],
            })
            .map_err(error),
        }
    }
    pub fn controller_validate_rumble(&mut self, request_json: &str) -> Result<(), JsValue> {
        if request_json.len() > 4096 {
            return Err(error("Controller rumble exceeds 4 KiB"));
        }
        let request: RumbleRequest = serde_json::from_str(request_json).map_err(error)?;
        self.controllers
            .slots
            .validate_rumble(&request)
            .map_err(error)
    }
}
fn connection(json: &str) -> Result<ControllerConnection, JsValue> {
    if json.len() > 256 {
        return Err(error("Controller connection exceeds 256 bytes"));
    }
    serde_json::from_str(json).map_err(error)
}
