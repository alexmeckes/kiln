//! Read-only authored UI inspection shared by CLI, MCP and HTTP.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_features::{UiInputSample, UiLayoutRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UiQueryRequest {
    pub scene: String,
    pub viewport: [f32; 2],
    #[serde(default)]
    pub scroll: BTreeMap<String, [f32; 2]>,
    #[serde(default)]
    pub input: Option<UiInputSample>,
}

pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["scene","viewport"],"properties":{
        "scene":{"type":"string","description":"Project-relative authored scene path"},
        "viewport":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":1,"maximum":32768}},
        "scroll":{"type":"object","maxProperties":256,"description":"UI UUID to requested [x,y] scroll in CSS pixels; resolver clamps to content bounds"},
        "input":{"type":["object","null"],"description":"Optional virtual-control sample: controls:[{entity:UUID,value:[right,up]}]; holds use [pressure,0]. At most ten samples."}
    }})
}

impl Project {
    /// Observes authored boxes and visibility without executing game startup.
    /// Live runtime UI is inspected through the equivalent Wasm query.
    pub fn ui_layout(&self, request: UiQueryRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "ui_layout", wire_value(&request)?)
        {
            return result;
        }
        let _guard = self.observation_guard()?;
        let store = SceneStore::open_for_observation(&self.scene_path(&request.scene)?)?;
        let loaded = store.read_scene()?;
        let query = UiLayoutRequest {
            viewport: request.viewport,
            scroll: request.scroll,
        };
        let report =
            engine_features::resolve_ui_layout(&loaded.model, &query).map_err(|message| {
                CliError::new("ui_layout_invalid", message, json!({"scene":request.scene}))
            })?;
        let input = request
            .input
            .map(|sample| engine_features::map_ui_input(&loaded.model, &sample))
            .transpose()
            .map_err(|message| {
                CliError::new("ui_input_invalid", message, json!({"scene":request.scene}))
            })?;
        // Match Wasm's Value projection: JSON numbers retain the exact f32
        // value promoted to f64, without mixing in shortest-f32 spellings.
        let layout = serde_json::to_value(&report).map_err(crate::serialization_error)?;
        Ok(
            json!({"path":request.scene,"scope":"authored_ui_without_startup","document_revision":loaded.document_revision,
            "scene_revision":loaded.model.revision(),"validation_catalog":crate::store::catalog_revision(),
            "layout":layout,"input":input}),
        )
    }
}
