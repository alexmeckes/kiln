//! Observed static XY navigation shared by CLI, HTTP and MCP. Preparation
//! returns exact component operations; ordinary guarded apply owns publication.
use crate::{
    CliError,
    authoring::{AuthoringObservation, component_change_operations},
    project::Project,
    wire_value,
};
use engine_features::{
    GRID_MAP, GridCell, GridMap, NAVIGATION_GRID2D, NavigationGrid2d, NavigationProfile2d,
    NavigationQuery2d,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[cfg(feature = "physics2d")]
use engine_physics2d::PlatformerPrepare2d;
#[cfg(not(feature = "physics2d"))]
type PlatformerPrepare2d = Value;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Navigation2dCandidate {
    pub map: GridMap,
    pub frame: NavigationGrid2d,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Navigation2dRequest {
    PlatformerPrepare {
        scene: String,
        graph: String,
        document_revision: String,
        validation_catalog: String,
        recipe: PlatformerPrepare2d,
    },
    PlatformerInspect {
        scene: String,
        graph: String,
    },
    PlatformerRoute {
        scene: String,
        graph: String,
        document_revision: String,
        validation_catalog: String,
        start: String,
        goal: String,
        radius: f32,
        height: f32,
    },
    Inspect {
        scene: String,
        grid: String,
        profile: NavigationProfile2d,
        #[serde(default)]
        excluded_cells: BTreeSet<GridCell>,
    },
    Prepare {
        scene: String,
        grid: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Navigation2dCandidate,
        #[serde(default)]
        query: Option<NavigationQuery2d>,
    },
    Route {
        scene: String,
        grid: String,
        document_revision: String,
        validation_catalog: String,
        query: NavigationQuery2d,
    },
}

impl Navigation2dRequest {
    fn scene(&self) -> &str {
        match self {
            Self::PlatformerPrepare { scene, .. }
            | Self::PlatformerInspect { scene, .. }
            | Self::PlatformerRoute { scene, .. }
            | Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::Route { scene, .. } => scene,
        }
    }
}

fn navigation_error(error: String) -> CliError {
    CliError::new("navigation2d_invalid", error, json!({}))
}

fn check_guards(
    loaded: &AuthoringObservation,
    document_revision: &str,
    validation_catalog: &str,
) -> Result<(), CliError> {
    if let Some(details) = loaded.guard_conflict(Some(document_revision), Some(validation_catalog))
    {
        return Err(CliError::new(
            "navigation2d_conflict",
            "Navigation guards no longer match the observed scene/application; inspect and reconsider the request",
            details,
        ));
    }
    Ok(())
}

fn observed_grid(scene: &engine_model::Scene, id: &str) -> Result<Navigation2dCandidate, CliError> {
    let component = |name: &str| {
        scene
            .entities
            .get(id)
            .and_then(|entity| entity.components.get(name))
            .cloned()
            .ok_or_else(|| {
                CliError::new(
                    "navigation2d_grid_missing",
                    "Selected grid requires both an authored GridMap and NavigationGrid2d frame",
                    json!({"entity": id, "component": name}),
                )
            })
    };
    Ok(Navigation2dCandidate {
        map: serde_json::from_value(component(GRID_MAP)?).map_err(crate::serialization_error)?,
        frame: serde_json::from_value(component(NAVIGATION_GRID2D)?)
            .map_err(crate::serialization_error)?,
    })
}

#[cfg(feature = "physics2d")]
fn observed_platformer(
    scene: &engine_model::Scene,
    id: &str,
) -> Result<engine_physics2d::PlatformerGraph2d, CliError> {
    let value = scene
        .entities
        .get(id)
        .and_then(|e| e.components.get(engine_physics2d::PLATFORMER_GRAPH2D))
        .ok_or_else(|| {
            CliError::new(
                "platformer_graph_missing",
                "Selected entity lacks a platformer graph",
                json!({"entity":id}),
            )
        })?;
    serde_json::from_value(value.clone()).map_err(crate::serialization_error)
}

impl Project {
    pub fn navigation2d(&self, request: Navigation2dRequest) -> Result<Value, CliError> {
        // Resolve the current application before locks. Observation never builds
        // an application, runs startup, or samples live physics/game policy.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "navigation2d", wire_value(&request)?)
        {
            return result;
        }
        #[cfg(not(feature = "physics2d"))]
        if matches!(
            &request,
            Navigation2dRequest::PlatformerPrepare { .. }
                | Navigation2dRequest::PlatformerInspect { .. }
                | Navigation2dRequest::PlatformerRoute { .. }
        ) {
            return Err(CliError::new(
                "feature_disabled",
                "Platformer navigation requires 2D physics. Enable build.physics2d in engine.toml and rebuild the project",
                json!({"feature":"physics2d", "setting":"build.physics2d"}),
            ));
        }
        let loaded = self.observe_authoring_scene(request.scene())?;
        let mut result = loaded.response(
            request.scene(),
            "authored_static_navigation2d_without_startup",
        );
        result["clearance_authority"] = json!(
            "Conservative square clearance against declared grid cells and exclusions only. Physical geometry is not inferred; runtime followers report actual motor obstruction."
        );
        match request {
            #[cfg(feature = "physics2d")]
            Navigation2dRequest::PlatformerPrepare {
                graph,
                document_revision,
                validation_catalog,
                recipe,
                ..
            } => {
                check_guards(&loaded, &document_revision, &validation_catalog)?;
                let original = loaded.model.entities.get(&graph).ok_or_else(|| {
                    navigation_error(
                        "Platformer preparation requires an existing graph destination entity"
                            .into(),
                    )
                })?;
                let prepared = engine_physics2d::prepare_platformer2d(&loaded.model, &recipe)
                    .map_err(navigation_error)?;
                let value = wire_value(&prepared.graph)?;
                let operations = component_change_operations(
                    &loaded.document_id,
                    &graph,
                    engine_physics2d::PLATFORMER_GRAPH2D,
                    original
                        .components
                        .get(engine_physics2d::PLATFORMER_GRAPH2D),
                    Some(&value),
                )?;
                let mut candidate = loaded.model.clone();
                candidate
                    .entities
                    .get_mut(&graph)
                    .unwrap()
                    .components
                    .insert(engine_physics2d::PLATFORMER_GRAPH2D.into(), value);
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = candidate.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "platformer_candidate_invalid",
                        "Complete prepared scene failed admission; existing graph goal references may need explicit updates",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                if serde_json::to_vec(&candidate)
                    .map_err(crate::serialization_error)?
                    .len()
                    > engine_model::MAX_JSON_BYTES
                {
                    return Err(navigation_error(
                        "Prepared scene exceeds persisted byte limit".into(),
                    ));
                }
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&candidate)?;
                }
                result["entity"] = json!(graph);
                result["preparation"] = wire_value(&prepared)?;
                result["operations"] = json!(operations);
                result["clearance_authority"] = json!(
                    "Conservative fixed-box envelopes and capsule sweeps against authored convex tile polygons for the selected controller; moving bodies remain runtime obstacles. No startup or game callback executed. Publish these exact operations with the original response guards."
                );
            }
            #[cfg(feature = "physics2d")]
            Navigation2dRequest::PlatformerInspect { graph, .. } => {
                result["source"] = wire_value(&observed_platformer(&loaded.model, &graph)?)?;
                result["entity"] = json!(graph);
                result["clearance_authority"] = json!(
                    "Explicit station/link graph only; physical landing, carrier support and obstruction are runtime observations."
                );
            }
            #[cfg(feature = "physics2d")]
            Navigation2dRequest::PlatformerRoute {
                graph,
                document_revision,
                validation_catalog,
                start,
                goal,
                radius,
                height,
                ..
            } => {
                check_guards(&loaded, &document_revision, &validation_catalog)?;
                let source = observed_platformer(&loaded.model, &graph)?;
                let route =
                    engine_physics2d::route_platformer2d(&source, &start, &goal, radius, height)
                        .map_err(navigation_error)?;
                result["entity"] = json!(graph);
                result["route"] =
                    json!({"status":if route.is_some(){"found"}else{"disconnected"},"links":route});
                result["clearance_authority"] = json!(
                    "Declared link envelopes only. A route is not physical clearance or successful traversal evidence."
                );
            }
            #[cfg(not(feature = "physics2d"))]
            Navigation2dRequest::PlatformerPrepare { .. }
            | Navigation2dRequest::PlatformerInspect { .. }
            | Navigation2dRequest::PlatformerRoute { .. } => {
                unreachable!("disabled operations rejected before observation")
            }
            Navigation2dRequest::Inspect {
                grid,
                profile,
                excluded_cells,
                ..
            } => {
                let source = observed_grid(&loaded.model, &grid)?;
                result["entity"] = json!(grid);
                result["source"] = wire_value(&source)?;
                result["inspection"] = wire_value(
                    &engine_features::inspect_navigation_grid2d(
                        &source.map,
                        &source.frame,
                        &profile,
                        &excluded_cells,
                    )
                    .map_err(navigation_error)?,
                )?;
            }
            Navigation2dRequest::Route {
                grid,
                document_revision,
                validation_catalog,
                query,
                ..
            } => {
                check_guards(&loaded, &document_revision, &validation_catalog)?;
                let source = observed_grid(&loaded.model, &grid)?;
                result["entity"] = json!(grid);
                result["route"] = wire_value(
                    &engine_features::route_navigation2d(&source.map, &source.frame, &query)
                        .map_err(navigation_error)?,
                )?;
            }
            Navigation2dRequest::Prepare {
                grid,
                document_revision,
                validation_catalog,
                candidate,
                query,
                ..
            } => {
                check_guards(&loaded, &document_revision, &validation_catalog)?;
                let original = loaded.model.entities.get(&grid).ok_or_else(|| {
                    CliError::new(
                        "navigation2d_entity_missing",
                        "Navigation preparation requires an existing destination entity",
                        json!({"entity": grid}),
                    )
                })?;
                let components = [
                    (GRID_MAP, wire_value(&candidate.map)?),
                    (NAVIGATION_GRID2D, wire_value(&candidate.frame)?),
                ];
                let mut scene = loaded.model.clone();
                let destination = scene.entities.get_mut(&grid).unwrap();
                let mut operations = Vec::new();
                for (name, value) in &components {
                    operations.extend(component_change_operations(
                        &loaded.document_id,
                        &grid,
                        name,
                        original.components.get(*name),
                        Some(value),
                    )?);
                    destination.components.insert((*name).into(), value.clone());
                }
                // Validate the complete selected-application scene, including
                // existing followers and tactical occupants of the edited grid.
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = scene.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "navigation2d_unsupported",
                        "Selected application does not admit the complete candidate navigation scene",
                        json!({"diagnostics": diagnostics}),
                    ));
                }
                let bytes =
                    serde_json::to_vec_pretty(&scene).map_err(crate::serialization_error)?;
                if bytes.len() > engine_model::MAX_JSON_BYTES {
                    return Err(CliError::new(
                        "navigation2d_scene_capacity",
                        "Prepared scene exceeds the persisted scene byte limit",
                        json!({"actual_bytes": bytes.len(), "maximum_bytes": engine_model::MAX_JSON_BYTES}),
                    ));
                }
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&scene)?;
                }
                result["entity"] = json!(grid);
                result["candidate_components"] = json!({
                    GRID_MAP: candidate.map,
                    NAVIGATION_GRID2D: candidate.frame,
                });
                result["operations"] = json!(operations);
                result["route"] = match query {
                    Some(query) => wire_value(
                        &engine_features::route_navigation2d(
                            &candidate.map,
                            &candidate.frame,
                            &query,
                        )
                        .map_err(navigation_error)?,
                    )?,
                    None => Value::Null,
                };
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type": "string", "description": "Project-relative authored scene path"});
    let grid = json!({"type": "string", "format": "uuid", "description": "Stable authored grid entity UUID"});
    let document = json!({"type": "string", "description": "Original scene document revision; never refresh blindly after a conflict"});
    let catalog = json!({"type": "string", "description": "Original selected-application validation catalog"});
    let query = engine_features::navigation_query2d_schema();
    json!({
        "description": "Inspect, prepare or route on explicit world-XY navigation grids without startup or live physics. Rows advance +Y from the minimum corner. Touching blocked cells or the outer edge fails conservative square clearance.",
        "oneOf": [
            {"type":"object","additionalProperties":false,"required":["action","scene","graph","document_revision","validation_catalog","recipe"],"properties":{"action":{"const":"platformer_prepare"},"scene":scene,"graph":{"type":"string","format":"uuid"},"document_revision":document,"validation_catalog":catalog,"recipe":{"type":"object","additionalProperties":false,"required":["actor","speed","max_flight_ticks"],"properties":{"actor":{"type":"string","format":"uuid"},"speed":{"type":"number","minimum":0.01,"maximum":100},"max_flight_ticks":{"type":"integer","minimum":1,"maximum":600}}}}},
            {"type":"object","additionalProperties":false,"required":["action","scene","graph"],"properties":{"action":{"const":"platformer_inspect"},"scene":scene,"graph":{"type":"string","format":"uuid"}}},
            {"type":"object","additionalProperties":false,"required":["action","scene","graph","document_revision","validation_catalog","start","goal","radius","height"],"properties":{"action":{"const":"platformer_route"},"scene":scene,"graph":{"type":"string","format":"uuid"},"document_revision":document,"validation_catalog":catalog,"start":{"type":"string","format":"uuid"},"goal":{"type":"string","format":"uuid"},"radius":{"type":"number","minimum":0.001,"maximum":100},"height":{"type":"number","minimum":0.002,"maximum":1000}}},
            {
                "type": "object", "additionalProperties": false,
                "required": ["action", "scene", "grid", "profile"],
                "properties": {
                    "action": {"const": "inspect"}, "scene": scene, "grid": grid,
                    "profile": engine_features::navigation_profile2d_schema(),
                    "excluded_cells": engine_features::navigation_excluded_cells_schema()
                }
            },
            {
                "type": "object", "additionalProperties": false,
                "required": ["action", "scene", "grid", "document_revision", "validation_catalog", "candidate"],
                "properties": {
                    "action": {"const": "prepare"}, "scene": scene, "grid": grid,
                    "document_revision": document, "validation_catalog": catalog,
                    "candidate": {
                        "type": "object", "additionalProperties": false,
                        "required": ["map", "frame"],
                        "properties": {
                            "map": engine_features::grid_map_schema(),
                            "frame": engine_features::navigation_grid2d_schema()
                        }
                    },
                    "query": {"oneOf": [
            {"type":"object","additionalProperties":false,"required":["action","scene","graph"],"properties":{"action":{"const":"platformer_inspect"},"scene":scene,"graph":{"type":"string","format":"uuid"}}},
            {"type":"object","additionalProperties":false,"required":["action","scene","graph","document_revision","validation_catalog","start","goal","radius","height"],"properties":{"action":{"const":"platformer_route"},"scene":scene,"graph":{"type":"string","format":"uuid"},"document_revision":document,"validation_catalog":catalog,"start":{"type":"string","format":"uuid"},"goal":{"type":"string","format":"uuid"},"radius":{"type":"number","minimum":0.001,"maximum":100},"height":{"type":"number","minimum":0.002,"maximum":1000}}},query, {"type": "null"}]}
                }
            },
            {
                "type": "object", "additionalProperties": false,
                "required": ["action", "scene", "grid", "document_revision", "validation_catalog", "query"],
                "properties": {
                    "action": {"const": "route"}, "scene": scene, "grid": grid,
                    "document_revision": document, "validation_catalog": catalog,
                    "query": query
                }
            }
        ]
    })
}

#[cfg(all(test, not(feature = "physics2d")))]
mod disabled_tests {
    use super::*;

    #[test]
    fn platformer_requests_remain_supported_wire_operations() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let request: Navigation2dRequest = serde_json::from_value(json!({
            "action":"platformer_prepare", "scene":"missing.scene.json", "graph":"graph",
            "document_revision":"original", "validation_catalog":"original",
            "recipe":{"actor":"actor", "speed":2.0, "max_flight_ticks":30}
        }))
        .unwrap();
        let error = project.navigation2d(request).unwrap_err();
        assert_eq!(error.code, "feature_disabled");
        assert_eq!(error.details["feature"], "physics2d");
    }
}
