//! Transport-independent network bindings. Fetch and credentials stay in the
//! browser host; authoritative replay and ownership remain in shared Rust.
use crate::{BrowserRuntime, WasmSimulation, error};
use engine_runtime::network::{
    Actions, FrameUpdate, MAX_PACKET_BYTES, MAX_STATE_BYTES, NetworkIdentity, PredictedClient,
    ServerFrame,
};
use wasm_bindgen::prelude::*;
fn decode<T: serde::de::DeserializeOwned>(text: &str, limit: usize) -> Result<T, JsValue> {
    let value = engine_model::parse_unique_json(text, limit).map_err(error)?;
    serde_json::from_value(value).map_err(error)
}
impl WasmSimulation {
    pub(crate) fn require_local_authority(&self) -> Result<(), JsValue> {
        if self.network.is_some() {
            Err(error(
                "Network connection owns simulation advancement; disconnect before local mutation",
            ))
        } else {
            Ok(())
        }
    }
}
#[wasm_bindgen]
impl WasmSimulation {
    pub fn network_identity_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&NetworkIdentity::of(self.simulation())).map_err(error)
    }
    pub fn connect_network_frame(&mut self, frame_json: &str, lead: u32) -> Result<(), JsValue> {
        if self.editor_mode {
            return Err(error("Editor previews cannot join network sessions"));
        }
        let frame: ServerFrame = decode(frame_json, MAX_STATE_BYTES)?;
        let BrowserRuntime::Scene(sim) = &mut self.runtime else {
            return Err(error(
                "Network sessions currently require a single composed simulation, not WorldSession travel",
            ));
        };
        let presentation_epoch = frame.presentation_epoch;
        let client = PredictedClient::connect(sim, frame, lead as u64).map_err(error)?;
        self.presentation.network_connect(
            sim.engine(),
            client.peer().to_owned(),
            presentation_epoch,
        );
        self.network = Some(client);
        self.snap_presentation();
        Ok(())
    }
    pub fn predict_network_actions(&mut self, actions_json: &str) -> Result<String, JsValue> {
        let actions: Actions = decode(actions_json, MAX_PACKET_BYTES)?;
        let BrowserRuntime::Scene(sim) = &mut self.runtime else {
            return Err(error("Network requires scene runtime"));
        };
        let packet = self
            .network
            .as_mut()
            .ok_or_else(|| error("Not connected"))?
            .predict(sim, actions)
            .map_err(error)?;
        self.presentation.observe(sim.engine());
        serde_json::to_string(&packet).map_err(error)
    }
    pub fn network_authoritative_frame_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(
            self.network
                .as_ref()
                .ok_or_else(|| error("Not connected"))?
                .authoritative_frame(),
        )
        .map_err(error)
    }
    pub fn network_acknowledged_frame(&self) -> Result<String, JsValue> {
        self.network
            .as_ref()
            .ok_or_else(|| error("Not connected"))?
            .acknowledged_frame()
            .map_err(error)
    }
    pub fn receive_network_update(&mut self, update_json: &str) -> Result<String, JsValue> {
        let update: FrameUpdate = decode(update_json, MAX_STATE_BYTES + 256)?;
        let frame = update
            .reconstruct(Some(
                self.network
                    .as_ref()
                    .ok_or_else(|| error("Not connected"))?
                    .authoritative_frame(),
            ))
            .map_err(error)?;
        self.receive_network_frame_value(frame)
    }
    pub fn receive_network_frame(&mut self, frame_json: &str) -> Result<String, JsValue> {
        let frame: ServerFrame = decode(frame_json, MAX_STATE_BYTES)?;
        self.receive_network_frame_value(frame)
    }
    /// Device elapsed time since the last newly admitted server tick. This affects
    /// remote presentation only; simulation ticks and prediction stay unchanged.
    pub fn set_network_render_elapsed(&mut self, seconds: f32) -> Result<(), JsValue> {
        self.presentation.network_elapsed(seconds).map_err(error)
    }
    /// Drops device prediction history only. The host must also send disconnect;
    /// an unreachable server eventually expires its bounded lease.
    pub fn disconnect_network(&mut self) {
        self.network = None;
        self.presentation.network_disconnect();
        self.snap_presentation();
    }
}

impl WasmSimulation {
    fn receive_network_frame_value(&mut self, frame: ServerFrame) -> Result<String, JsValue> {
        let BrowserRuntime::Scene(sim) = &mut self.runtime else {
            return Err(error("Network requires scene runtime"));
        };
        let authoritative = sim
            .engine()
            .restored_candidate(frame.checkpoint.clone())
            .map_err(error)?;
        let epoch = frame.presentation_epoch;
        let report = self
            .network
            .as_mut()
            .ok_or_else(|| error("Not connected"))?
            .receive(sim, frame)
            .map_err(error)?;
        if !report.ignored {
            self.presentation.network_observe(&authoritative, epoch);
            self.presentation
                .network_reconciled(self.runtime.simulation().engine());
        }
        serde_json::to_string(&report).map_err(error)
    }
}
