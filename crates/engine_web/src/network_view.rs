//! Read-only projected network observations; no server scene, solver state or
//! private resource is needed to consume input receipts and render a view.
use crate::error;
use engine_runtime::network::{
    Actions, MAX_PACKET_BYTES, MAX_VIEW_BYTES, ViewClient, ViewFrame, ViewIdentity,
};
use wasm_bindgen::prelude::*;
fn decode<T: serde::de::DeserializeOwned>(text: &str, limit: usize) -> Result<T, JsValue> {
    serde_json::from_value(engine_model::parse_unique_json(text, limit).map_err(error)?)
        .map_err(error)
}
#[wasm_bindgen]
pub struct WasmNetworkView {
    pub(crate) client: ViewClient,
}
#[wasm_bindgen]
impl WasmNetworkView {
    #[wasm_bindgen(constructor)]
    pub fn new(session: &str, identity_json: &str) -> Result<WasmNetworkView, JsValue> {
        let identity: ViewIdentity = decode(identity_json, 4096)?;
        Ok(Self {
            client: ViewClient::new(session.into(), identity).map_err(error)?,
        })
    }
    pub fn network_identity_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(self.client.identity()).map_err(error)
    }
    pub fn connect_network_frame(&mut self, text: &str, lead: u32) -> Result<(), JsValue> {
        let frame: ViewFrame = decode(text, MAX_VIEW_BYTES)?;
        self.client.connect(frame, lead as u64).map_err(error)
    }
    pub fn predict_network_actions(&mut self, text: &str) -> Result<String, JsValue> {
        let actions: Actions = decode(text, MAX_PACKET_BYTES)?;
        serde_json::to_string(&self.client.input(actions).map_err(error)?).map_err(error)
    }
    pub fn receive_network_update(&mut self, text: &str) -> Result<String, JsValue> {
        let frame: ViewFrame = decode(text, MAX_VIEW_BYTES)?;
        serde_json::to_string(&self.client.receive(frame).map_err(error)?).map_err(error)
    }
    pub fn network_authoritative_frame_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(self.client.frame().map_err(error)?).map_err(error)
    }
    pub fn presentation_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.client.frame().map_err(error)?.presentation()).map_err(error)
    }
    pub fn disconnect_network(&mut self) {
        self.client.disconnect();
    }
}
