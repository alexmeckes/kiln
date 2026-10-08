//! One read-only navigation operation shared by CLI, HTTP and MCP.
//! Preparation returns a candidate component; persistence uses guarded apply/transact.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_features::{
    NAVIGATION_MESH, NavigationMesh, NavigationRouteRequest, NavigationSurfaceRecipe,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum NavigationRequest {
    Inspect {
        scene: String,
        mesh: String,
    },
    Prepare {
        scene: String,
        recipe: NavigationSurfaceRecipe,
    },
    Route {
        scene: String,
        mesh: String,
        query: NavigationRouteRequest,
    },
}
impl NavigationRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::Route { scene, .. } => scene,
        }
    }
}
fn navigation_error(error: engine_features::NavigationError) -> CliError {
    CliError::new(
        "navigation_invalid",
        error.to_string(),
        json!({"diagnostic":error}),
    )
}
fn observed_mesh(scene: &engine_model::Scene, id: &str) -> Result<NavigationMesh, CliError> {
    let value = scene
        .entities
        .get(id)
        .and_then(|e| e.components.get(NAVIGATION_MESH))
        .ok_or_else(|| {
            CliError::new(
                "navigation_mesh_missing",
                "Selected entity has no authored navigation mesh",
                json!({"entity":id}),
            )
        })?;
    serde_json::from_value(value.clone()).map_err(crate::serialization_error)
}
impl Project {
    pub fn navigation(&self, request: NavigationRequest) -> Result<Value, CliError> {
        // Dispatch first: a selected application child must acquire its own guard.
        // This path only observes a current publication; it never builds/selects.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "navigation", wire_value(&request)?)
        {
            return result;
        }
        let loaded = {
            let _guard = self.observation_guard()?;
            let store = SceneStore::open_for_observation(&self.scene_path(request.scene())?)?;
            store.read_scene()?
        };
        let mut result = json!({
            "path":request.scene(),
            "scope":"authored_static_navigation_without_startup",
            "document_id":loaded.document_id,
            "document_revision":loaded.document_revision,
            "scene_revision":loaded.model.revision(),
            "validation_catalog":crate::store::catalog_revision(),
            "clearance_authority":"declared center-safe surfaces; generated recipes check only their declared surfaces/blockers, not arbitrary game collision geometry",
            "read_only":true
        });
        match request {
            NavigationRequest::Inspect { mesh, .. } => {
                let source = observed_mesh(&loaded.model, &mesh)?;
                let bake = engine_features::bake_navigation(&source).map_err(navigation_error)?;
                result["entity"] = json!(mesh);
                result["mesh"] = wire_value(&source)?;
                result["bake"] = wire_value(&bake)?;
            }
            NavigationRequest::Prepare { recipe, .. } => {
                let prepared =
                    engine_features::prepare_navigation(&recipe).map_err(navigation_error)?;
                let component = wire_value(&prepared.mesh)?;
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = registry.validate_component(NAVIGATION_MESH, &component);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "navigation_unsupported",
                        "Selected application does not admit the prepared navigation component",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                result["candidate_component"] = json!({NAVIGATION_MESH:component});
                result["bake"] = wire_value(&prepared.bake)?;
                result["preparation"] = json!({"input_surfaces":prepared.input_surfaces,"input_blockers":prepared.input_blockers,"discarded_cells":prepared.discarded_cells});
            }
            NavigationRequest::Route { mesh, query, .. } => {
                let source = observed_mesh(&loaded.model, &mesh)?;
                let bake = engine_features::bake_navigation(&source).map_err(navigation_error)?;
                let route =
                    engine_features::route_navigation(&bake, &query).map_err(navigation_error)?;
                result["entity"] = json!(mesh);
                result["route"] = wire_value(&route)?;
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let point = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-100000,"maximum":100000}});
    let profile = json!({"type":"object","additionalProperties":false,"required":["radius","height","max_slope_degrees"],"properties":{
        "radius":{"type":"number","minimum":0.001,"maximum":1000},
        "height":{"type":"number","minimum":0.002,"maximum":2000,"description":"Total capsule height, at least twice radius"},
        "max_slope_degrees":{"type":"number","minimum":0,"maximum":89}
    }});
    let scene = json!({"type":"string","description":"Existing project-relative scene; returned document revision/catalog remain the guards for later persistence"});
    let mesh = json!({"type":"string","format":"uuid","description":"Entity containing engine.navigation_mesh@1"});
    let query = json!({"type":"object","additionalProperties":false,"required":["start","goal","profile","max_projection_distance","max_visited"],"properties":{
        "start":point,"goal":point,"profile":profile,
        "max_projection_distance":{"type":"number","minimum":0,"maximum":100000},
        "max_visited":{"type":"integer","minimum":1,"maximum":2049},
        "excluded_regions":{"type":"array","maxItems":512,"uniqueItems":true,"items":{"type":"string","format":"uuid"},"default":[]}
    }});
    let pair = json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":-100000,"maximum":100000}});
    let mut preparation_profile = profile.clone();
    preparation_profile["properties"]["radius"]["maximum"] = json!(100);
    preparation_profile["properties"]["height"]["maximum"] = json!(1000);
    preparation_profile["properties"]["max_slope_degrees"]
        .as_object_mut()
        .unwrap()
        .remove("maximum");
    preparation_profile["properties"]["max_slope_degrees"]["exclusiveMaximum"] = json!(89);
    let recipe = json!({"type":"object","additionalProperties":false,"required":["profile","surfaces","blockers"],"properties":{
        "profile":preparation_profile,
        "surfaces":{"type":"object","minProperties":1,"maxProperties":32,"description":"Canonical UUIDs identify source patches; at most256 coordinate cuts per axis and65536 total partition cells; final512regions/1024portals still apply","additionalProperties":{
            "type":"object","additionalProperties":false,"required":["min","max","elevation"],"properties":{
                "min":pair,"max":pair,"elevation":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"},"description":"World floor y = elevation[0] + elevation[1]*(x-min.x) + elevation[2]*(z-min.z)"}
            }}},
        "blockers":{"type":"object","maxProperties":128,"description":"Declared world-space AABBs; omitted real geometry is not inferred","additionalProperties":{
            "type":"object","additionalProperties":false,"required":["min","max"],"properties":{"min":point,"max":point}}}
    }});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene","mesh"],"properties":{"action":{"const":"inspect"},"scene":scene,"mesh":mesh}},
        {"type":"object","additionalProperties":false,"required":["action","scene","recipe"],"properties":{"action":{"const":"prepare"},"scene":scene,"recipe":recipe}},
        {"type":"object","additionalProperties":false,"required":["action","scene","mesh","query"],"properties":{"action":{"const":"route"},"scene":scene,"mesh":mesh,"query":query}}
    ]})
}
