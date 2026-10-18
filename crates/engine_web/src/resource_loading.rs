//! Browser I/O uses the same ownership/reservation decisions as native workers.
use crate::error;
use engine_assets::resource_loading::{Budget, ResourceLedger, Ticket};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct WasmResourceLedger(ResourceLedger);
#[wasm_bindgen]
impl WasmResourceLedger {
    #[wasm_bindgen(constructor)]
    pub fn new(encoded: u32, decoded: u32, concurrent: usize) -> Result<Self, JsValue> {
        ResourceLedger::new(Budget {
            encoded: encoded.into(),
            decoded: decoded.into(),
            concurrent,
        })
        .map(Self)
        .map_err(error)
    }
    pub fn own(&mut self, owner: &str, requests: &str, priority: u8) -> Result<(), JsValue> {
        let value = engine_model::parse_unique_json(requests, 1024 * 1024).map_err(error)?;
        self.0
            .own(
                owner,
                serde_json::from_value(value).map_err(error)?,
                priority,
            )
            .map_err(error)
    }
    pub fn release(&mut self, owner: &str) {
        self.0.release(owner);
    }
    pub fn retry(&mut self, id: &str) -> Result<(), JsValue> {
        self.0.retry(id).map_err(error)
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn trim(&mut self) {
        self.0.trim();
    }
    pub fn next_json(&mut self) -> Result<Option<String>, JsValue> {
        self.0
            .reserve_next()
            .map_err(error)?
            .map(|t| serde_json::to_string(&t).map_err(error))
            .transpose()
    }
    pub fn settle(
        &mut self,
        ticket: &str,
        encoded: u32,
        decoded: u32,
        failure: Option<String>,
    ) -> Result<bool, JsValue> {
        let ticket = parse_ticket(ticket)?;
        self.0
            .settle(
                &ticket,
                match failure {
                    Some(error) => Err(error),
                    None => Ok((encoded.into(), decoded.into())),
                },
            )
            .map_err(error)
    }
    pub fn cancelled(&self, ticket: &str) -> Result<bool, JsValue> {
        Ok(self.0.cancelled(&parse_ticket(ticket)?))
    }
    pub fn ready(&self, owner: &str) -> bool {
        self.0.ready(owner)
    }
    pub fn retained_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.0.retained()).map_err(error)
    }
    pub fn status_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.0.status()).map_err(error)
    }
}
fn parse_ticket(text: &str) -> Result<Ticket, JsValue> {
    let value = engine_model::parse_unique_json(text, 4096).map_err(error)?;
    serde_json::from_value(value).map_err(error)
}
