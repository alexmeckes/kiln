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
    presentation_cache: Option<Vec<engine_core::RenderEntity>>,
}
impl WasmNetworkView {
    pub(crate) fn presentation_ref(&self) -> Result<&[engine_core::RenderEntity], String> {
        let _ = self.client.frame()?;
        Ok(self.presentation_cache.as_deref().unwrap_or(&[]))
    }

    fn sync_presentation_cache(&mut self) {
        self.presentation_cache = self
            .client
            .frame()
            .ok()
            .map(engine_runtime::network::ViewFrame::presentation);
    }
}
#[wasm_bindgen]
impl WasmNetworkView {
    #[wasm_bindgen(constructor)]
    pub fn new(session: &str, identity_json: &str) -> Result<WasmNetworkView, JsValue> {
        let identity: ViewIdentity = decode(identity_json, 4096)?;
        Ok(Self {
            client: ViewClient::new(session.into(), identity).map_err(error)?,
            presentation_cache: None,
        })
    }
    pub fn network_identity_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(self.client.identity()).map_err(error)
    }
    pub fn connect_network_frame(&mut self, text: &str, lead: u32) -> Result<(), JsValue> {
        let frame: ViewFrame = decode(text, MAX_VIEW_BYTES)?;
        self.client.connect(frame, lead as u64).map_err(error)?;
        self.sync_presentation_cache();
        Ok(())
    }
    pub fn predict_network_actions(&mut self, text: &str) -> Result<String, JsValue> {
        let actions: Actions = decode(text, MAX_PACKET_BYTES)?;
        serde_json::to_string(&self.client.input(actions).map_err(error)?).map_err(error)
    }
    pub fn receive_network_update(&mut self, text: &str) -> Result<String, JsValue> {
        let frame: ViewFrame = decode(text, MAX_VIEW_BYTES)?;
        let report = self.client.receive(frame).map_err(error)?;
        if !report.ignored {
            self.sync_presentation_cache();
        }
        serde_json::to_string(&report).map_err(error)
    }
    pub fn network_authoritative_frame_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(self.client.frame().map_err(error)?).map_err(error)
    }
    pub fn presentation_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(self.presentation_ref().map_err(error)?).map_err(error)
    }
    pub fn disconnect_network(&mut self) {
        self.client.disconnect();
        self.presentation_cache = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_runtime::network::{
        NETWORK_VISIBILITY, NetworkPlugin, NetworkServer, NetworkVisibility, ReplicationViewPolicy,
        ViewAudience,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn network_view_presentation_ref_reuses_cached_slice_without_per_frame_cloning() {
        let entity_id = "e6330000-0000-4000-8000-000000000001";
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e6330000-0000-4000-8000-000000000000",
            "label": "Network view cache test",
            "entities": {
                entity_id: {
                    "label": "Box",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [1.0, 2.0, 3.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.presentation@1": { "role": "decoration", "active": true },
                        "engine.shape@1": { "kind": "box", "color": [0.3, 0.6, 0.9] },
                        NETWORK_VISIBILITY: NetworkVisibility {
                            audience: ViewAudience::Public,
                            presentation: true,
                            always_relevant: true,
                            ..Default::default()
                        }
                    }
                }
            }
        }))
        .unwrap();
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(NetworkPlugin).unwrap();
        let sim = engine_runtime::Simulation::from_builder(builder, scene, 7).unwrap();
        let ticket = "secret-ticket-alice-00000000000000";
        let tickets = BTreeMap::from([("alice".into(), ticket.into())]);
        let mut server = NetworkServer::new(sim, "net-view-cache".into(), tickets).unwrap();
        server
            .configure_view(ReplicationViewPolicy::default())
            .unwrap();
        let identity = server.view_identity().unwrap();
        let frame1 = server.connect_view("alice", ticket, &identity).unwrap();

        let mut view = WasmNetworkView {
            client: ViewClient::new("net-view-cache".into(), identity).unwrap(),
            presentation_cache: None,
        };
        assert!(view.presentation_ref().is_err());

        view.client.connect(frame1.clone(), 2).unwrap();
        view.sync_presentation_cache();
        let slice_a = view.presentation_ref().unwrap();
        let slice_b = view.presentation_ref().unwrap();
        assert_eq!(slice_a.len(), 1);
        assert_eq!(
            slice_a.as_ptr(),
            slice_b.as_ptr(),
            "repeated presentation_ref() reads must borrow the cached slice without cloning"
        );
        assert_eq!(slice_a, frame1.presentation().as_slice());

        // Stale duplicate update is ignored and preserves cached slice pointer.
        let ptr_before_stale = slice_a.as_ptr();
        let stale_report = view.client.receive(frame1.clone()).unwrap();
        assert!(stale_report.ignored);
        assert_eq!(view.presentation_ref().unwrap().as_ptr(), ptr_before_stale);

        // Fresh authoritative frame refreshes cache cleanly.
        let frame2 = server
            .poll_view("alice", ticket, frame1.generation)
            .unwrap();
        let report2 = view.client.receive(frame2.clone()).unwrap();
        assert!(!report2.ignored);
        view.sync_presentation_cache();
        assert_eq!(
            view.presentation_ref().unwrap(),
            frame2.presentation().as_slice()
        );

        view.disconnect_network();
        assert!(view.presentation_ref().is_err());
    }
}
