//! Read-only authored UI inspection shared by CLI, MCP and HTTP.
use crate::{
    CliError,
    project::Project,
    store::{LoadedSceneModel, SceneStore},
    wire_value,
};
use engine_features::{UiInputSample, UiLayoutRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
};

pub const MAX_ENTITY_ID_FILTERS: usize = 256;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UiQueryRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<engine_features::UiLayoutDevice>,
    pub scene: String,
    pub viewport: [f32; 2],
    #[serde(default)]
    pub scroll: BTreeMap<String, [f32; 2]>,
    #[serde(default)]
    pub input: Option<UiInputSample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entity_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub diagnostics_only: bool,
}

impl UiQueryRequest {
    pub(crate) fn validate(&self) -> Result<(), CliError> {
        if self.entity_ids.len() > MAX_ENTITY_ID_FILTERS {
            return Err(CliError::new(
                "ui_query_limit",
                "entity_ids may list at most 256 entities",
                json!({"max_entity_ids": MAX_ENTITY_ID_FILTERS, "actual": self.entity_ids.len()}),
            ));
        }
        Ok(())
    }
}

pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["scene","viewport"],"properties":{
        "scene":{"type":"string","description":"Project-relative authored scene path"},
        "viewport":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":1,"maximum":32768}},
        "device":{"type":["object","null"],"description":"Optional UI raster facts: surface [device pixels], scale 0.5..8, pixel_k integer or null, align [device pixels]. Grid scenes use these facts; other scenes ignore them."},
        "scroll":{"type":"object","maxProperties":256,"description":"UI UUID to requested [x,y] scroll in CSS pixels; resolver clamps to content bounds"},
        "input":{"type":["object","null"],"description":"Optional virtual-control sample: controls:[{entity:UUID,value:[right,up]}]; holds use [pressure,0]. At most ten samples."},
        "entity_ids":{"type":"array","maxItems":MAX_ENTITY_ID_FILTERS,"items":{"type":"string"},"description":"Optional list of UI entity UUIDs to include in layout.elements; preserves full layout resolution, diagnostics, revisions, and input, plus missing_entity_ids"},
        "diagnostics_only":{"type":"boolean","default":false,"description":"Omit resolved element boxes and focus_order; return revisions, layout.diagnostics, element_count, and input"}
    }})
}

impl Project {
    /// Observes authored boxes and visibility without executing game startup.
    /// Live runtime UI is inspected through the equivalent Wasm query.
    pub fn ui_layout(&self, request: UiQueryRequest) -> Result<Value, CliError> {
        request.validate()?;
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "ui_layout", wire_value(&request)?)
        {
            return result;
        }
        let _guard = self.observation_guard()?;
        let scene = AuthoredUiScene::read(self, &request.scene)?;
        scene.resolve(&request, &crate::store::catalog_revision())
    }
}

/// One validated document can serve several viewports in an ordered batch.
struct AuthoredUiScene {
    model: engine_model::Scene,
    document_revision: String,
    scene_revision: OnceCell<String>,
}

impl AuthoredUiScene {
    fn read(project: &Project, path: &str) -> Result<Self, CliError> {
        let LoadedSceneModel {
            model,
            document_revision,
            ..
        } = SceneStore::open_for_observation(&project.scene_path(path)?)?.read_scene_model()?;
        Ok(Self {
            model,
            document_revision,
            scene_revision: OnceCell::new(),
        })
    }

    fn resolve(&self, request: &UiQueryRequest, catalog: &str) -> Result<Value, CliError> {
        let query = UiLayoutRequest {
            device: request.device.clone(),
            viewport: request.viewport,
            scroll: request.scroll.clone(),
        };
        let report =
            engine_features::resolve_ui_layout(&self.model, &query).map_err(|message| {
                CliError::new("ui_layout_invalid", message, json!({"scene":request.scene}))
            })?;
        let input = request
            .input
            .as_ref()
            .map(|sample| engine_features::map_ui_input(&self.model, sample))
            .transpose()
            .map_err(|message| {
                CliError::new("ui_input_invalid", message, json!({"scene":request.scene}))
            })?;
        // Match Wasm's Value projection: JSON numbers retain the exact f32
        // value promoted to f64, without mixing in shortest-f32 spellings.
        let total_elements = report.elements.len();
        let mut layout = serde_json::to_value(&report).map_err(crate::serialization_error)?;
        let mut result = json!({
            "path": request.scene,
            "scope": "authored_ui_without_startup",
            "document_revision": self.document_revision,
            "scene_revision": self.scene_revision.get_or_init(|| self.model.revision()),
            "validation_catalog": catalog,
            "input": input
        });
        if request.diagnostics_only {
            if let Some(map) = layout.as_object_mut() {
                map.remove("elements");
                map.remove("focus_order");
            }
            if let Some(top) = result.as_object_mut() {
                top.insert("diagnostics_only".into(), json!(true));
                top.insert("element_count".into(), json!(total_elements));
            }
        } else if !request.entity_ids.is_empty() {
            let mut seen = BTreeSet::new();
            let mut missing_entity_ids = Vec::new();
            for id in &request.entity_ids {
                if seen.insert(id.as_str()) && !report.elements.contains_key(id) {
                    missing_entity_ids.push(id.as_str());
                }
            }
            if let Some(elements) = layout["elements"].as_object_mut() {
                elements.retain(|id, _| seen.contains(id.as_str()));
            }
            let matched = layout["elements"]
                .as_object()
                .map_or(0, serde_json::Map::len);
            if let Some(top) = result.as_object_mut() {
                top.insert("element_count".into(), json!(total_elements));
                top.insert("matched_element_count".into(), json!(matched));
                top.insert("missing_entity_ids".into(), json!(missing_entity_ids));
            }
        }
        result["layout"] = layout;
        Ok(result)
    }
}

/// Bounded, ordered observations sharing one project guard and scene admission.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UiBatchRequest {
    pub queries: Vec<UiBatchItem>,
    #[serde(default)]
    pub validation_catalog: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UiBatchItem {
    pub query: UiQueryRequest,
    #[serde(default)]
    pub document_revision: Option<String>,
}

pub const MAX_BATCH_QUERIES: usize = 16;
const MAX_BATCH_REQUEST_BYTES: usize = 64 * 1024;
const MAX_BATCH_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub fn batch_request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["queries"],"properties":{
        "validation_catalog":{"type":["string","null"]},
        "queries":{"type":"array","minItems":1,"maxItems":MAX_BATCH_QUERIES,"items":{
            "type":"object","additionalProperties":false,"required":["query"],"properties":{
                "query":request_schema(),"document_revision":{"type":["string","null"]}
            }
        }}
    }})
}

impl UiBatchRequest {
    /// Shared transport-independent bounds, checked before application dispatch.
    pub(crate) fn validate(&self) -> Result<(), CliError> {
        if self.queries.is_empty()
            || self.queries.len() > MAX_BATCH_QUERIES
            || serde_json::to_vec(self)
                .map_err(crate::serialization_error)?
                .len()
                > MAX_BATCH_REQUEST_BYTES
        {
            return Err(CliError::new(
                "ui_batch_limit",
                "Use 1..16 queries and at most 64 KiB per UI batch",
                json!({"max_queries":MAX_BATCH_QUERIES,"max_request_bytes":MAX_BATCH_REQUEST_BYTES}),
            ));
        }
        for item in &self.queries {
            item.query.validate()?;
        }
        Ok(())
    }
}

impl Project {
    pub fn ui_layout_batch(&self, request: UiBatchRequest) -> Result<Value, CliError> {
        request.validate()?;
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "ui_layout_batch",
            wire_value(&request)?,
        ) {
            return result;
        }
        let _guard = self.observation_guard()?;
        let catalog = crate::store::catalog_revision();
        if request
            .validation_catalog
            .as_ref()
            .is_some_and(|expected| expected != &catalog)
        {
            return Err(CliError::new(
                "ui_batch_catalog_changed",
                "The observed validation catalog changed",
                json!({"expected":request.validation_catalog,"actual":catalog}),
            ));
        }
        let mut scenes = BTreeMap::new();
        let mut results = Vec::with_capacity(request.queries.len());
        // Reserve envelope space and cap retained results, not just the transport.
        let mut response_bytes = 1024;
        for (index, item) in request.queries.iter().enumerate() {
            let loaded = match scenes.entry(item.query.scene.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(AuthoredUiScene::read(self, &item.query.scene)?)
                }
            };
            if item
                .document_revision
                .as_ref()
                .is_some_and(|expected| expected != &loaded.document_revision)
            {
                return Err(CliError::new(
                    "ui_batch_scene_changed",
                    "An observed scene changed; reconsider the complete batch",
                    json!({"index":index,"scene":item.query.scene,"expected":item.document_revision,"actual":loaded.document_revision}),
                ));
            }
            let result = loaded.resolve(&item.query, &catalog)?;
            response_bytes += serde_json::to_vec(&result)
                .map_err(crate::serialization_error)?
                .len()
                + 1;
            if response_bytes > MAX_BATCH_RESPONSE_BYTES {
                return Err(CliError::new(
                    "ui_batch_response_limit",
                    "UI batch results exceed 8 MiB; request fewer queries",
                    json!({"index":index,"max_response_bytes":MAX_BATCH_RESPONSE_BYTES}),
                ));
            }
            results.push(result);
        }
        let mut batch = json!({"scope":"authored_ui_without_startup","validation_catalog":catalog});
        batch["results"] = Value::Array(results);
        Ok(batch)
    }

    /// Recheck original document guards after supervised read-only work. Scene
    /// files need not be compiled inputs, and direct source writes do not take
    /// the cooperating project lock. Do not rerun admitted scene validators here.
    pub(crate) fn verify_ui_batch_documents(
        &self,
        request: &UiBatchRequest,
    ) -> Result<(), CliError> {
        let _guard = self.observation_guard()?;
        let mut revisions = BTreeMap::new();
        for (index, item) in request.queries.iter().enumerate() {
            if let Some(expected) = &item.document_revision {
                let actual = match revisions.entry(&item.query.scene) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                        SceneStore::open_for_observation(&self.scene_path(&item.query.scene)?)?
                            .read_revision()?,
                    ),
                };
                if expected.as_str() != actual.as_str() {
                    return Err(CliError::new(
                        "ui_batch_scene_changed",
                        "An observed scene changed; reconsider the complete batch",
                        json!({"index":index,"scene":item.query.scene,"expected":expected,"actual":actual}),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn final_batch_guards_recheck_all_source_documents_without_readmission() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let mut queries = Vec::new();
        for scene in ["first.scene.json", "second.scene.json"] {
            let path = directory.path().join(scene);
            let document =
                json!({"schema_version":1,"id":Uuid::new_v4(),"label":scene,"entities":{}});
            fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            let revision = SceneStore::open_for_observation(&path)
                .unwrap()
                .read_scene()
                .unwrap()
                .document_revision;
            queries.push(UiBatchItem {
                query: UiQueryRequest {
                    device: None,
                    scene: scene.into(),
                    viewport: [390., 844.],
                    scroll: BTreeMap::new(),
                    input: None,
                    entity_ids: Vec::new(),
                    diagnostics_only: false,
                },
                document_revision: Some(revision),
            });
        }
        // Repeated viewports retain their own original guards as well.
        queries.push(queries[0].clone());
        let request = UiBatchRequest {
            queries,
            validation_catalog: Some(crate::store::catalog_revision()),
        };
        project.verify_ui_batch_documents(&request).unwrap();
        // Invalid direct source edits must be reported as changed exact bytes,
        // rather than rerunning validation or accepting the earlier admission.
        fs::write(directory.path().join("second.scene.json"), "invalid scene").unwrap();
        let error = project.verify_ui_batch_documents(&request).unwrap_err();
        assert_eq!(error.code, "ui_batch_scene_changed");
        assert_eq!(error.details["index"], 1);
        assert_eq!(error.details["scene"], "second.scene.json");
    }
}
