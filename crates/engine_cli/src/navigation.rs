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
    PrepareAsset {
        scene: String,
        asset_id: String,
        primitives: Vec<crate::collider::CollisionPrimitiveSelection>,
        #[serde(default)]
        world_transform: engine_core::Transform,
        profile: engine_features::NavigationQueryProfile,
        blockers: Vec<engine_features::NavigationMeshBlocker>,
    },
    PrepareTriangles {
        scene: String,
        recipe: engine_features::NavigationTriangleRecipe,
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
            | Self::PrepareTriangles { scene, .. }
            | Self::PrepareAsset { scene, .. }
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
            NavigationRequest::PrepareAsset {
                asset_id,
                primitives,
                world_transform,
                profile,
                blockers,
                ..
            } => {
                let diagnostics = engine_runtime::application_registry()
                    .map_err(crate::runtime_error)?
                    .validate_component("engine.transform3d@1", &wire_value(&world_transform)?);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "navigation_transform",
                        "Invalid source-to-world transform",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                let asset = engine_assets::CharacterAsset::parse(&self.asset_bytes(&asset_id)?)
                    .map_err(|diagnostics| {
                        CliError::new(
                            "navigation_import",
                            "Cannot decode navigation source asset",
                            json!({"diagnostics":diagnostics}),
                        )
                    })?;
                let sources = crate::collider::collision_sources(&asset, &primitives)?;
                let matrix = glam::Mat4::from_scale_rotation_translation(
                    glam::Vec3::from_array(world_transform.scale),
                    glam::Quat::from_array(world_transform.rotation),
                    glam::Vec3::from_array(world_transform.translation),
                );
                let mut recipe = engine_features::NavigationTriangleRecipe {
                    vertices: Vec::new(),
                    triangles: Vec::new(),
                    profile,
                    blockers,
                };
                for source in sources {
                    let offset = recipe.vertices.len() as u32;
                    recipe.vertices.extend(source.vertices.iter().map(|p| {
                        matrix
                            .transform_point3(glam::Vec3::from_array(*p))
                            .to_array()
                    }));
                    recipe
                        .triangles
                        .extend(source.triangles.iter().map(|t| t.map(|i| i + offset)));
                }
                result["asset_id"] = json!(asset_id);
                result["world_transform"] = wire_value(&world_transform)?;
                append_triangle_preparation(&mut result, &recipe)?;
            }
            NavigationRequest::PrepareTriangles { recipe, .. } => {
                append_triangle_preparation(&mut result, &recipe)?;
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

fn append_triangle_preparation(
    result: &mut Value,
    recipe: &engine_features::NavigationTriangleRecipe,
) -> Result<(), CliError> {
    let prepared =
        engine_features::prepare_triangle_navigation(recipe).map_err(navigation_error)?;
    let component = wire_value(&prepared.mesh)?;
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let diagnostics = registry.validate_component(NAVIGATION_MESH, &component);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "navigation_unsupported",
            "Selected application rejects prepared triangle navigation",
            json!({"diagnostics":diagnostics}),
        ));
    }
    result["candidate_component"] = json!({NAVIGATION_MESH:component});
    result["bake"] =
        wire_value(&engine_features::bake_navigation(&prepared.mesh).map_err(navigation_error)?)?;
    result["preparation"] = json!({"input_triangles":prepared.input_triangles,"rejected_slope":prepared.rejected_slope,"rejected_clearance":prepared.rejected_clearance});
    result["clearance_authority"] = json!(
        "Selected world-space floor triangles with boundary radius inset; only explicit AABB blockers certify obstacles/headroom. Intersected regions are removed conservatively, not recarved."
    );
    Ok(())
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
        "max_visited":{"type":"integer","minimum":1,"maximum":2561},
        "traversal":{"type":["object","null"],"additionalProperties":false,"required":["speed","jump_speed","gravity","max_drop"],"properties":{"speed":{"type":"number","minimum":0.001,"maximum":120},"jump_speed":{"type":"number","minimum":0,"maximum":100},"gravity":{"type":"number","minimum":0.001,"maximum":100},"max_drop":{"type":"number","minimum":0,"maximum":100}}},
        "excluded_links":{"type":"array","maxItems":256,"uniqueItems":true,"items":{"type":"string","format":"uuid"},"default":[]},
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
    let triangle_recipe = json!({"type":"object","additionalProperties":false,"required":["vertices","triangles","profile","blockers"],"properties":{
        "vertices":{"type":"array","minItems":3,"maxItems":4096,"items":point},
        "triangles":{"type":"array","minItems":1,"maxItems":512,"items":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"integer","minimum":0}}},
        "profile":preparation_profile,
        "blockers":{"type":"array","maxItems":128,"items":{"type":"object","additionalProperties":false,"required":["min","max"],"properties":{"min":point,"max":point}}}
    }});
    let primitive_selection =
        crate::collider::request_schema()["oneOf"][1]["properties"]["primitives"].clone();
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene","mesh"],"properties":{"action":{"const":"inspect"},"scene":scene,"mesh":mesh}},
        {"type":"object","additionalProperties":false,"required":["action","scene","recipe"],"properties":{"action":{"const":"prepare"},"scene":scene,"recipe":recipe}},
        {"type":"object","additionalProperties":false,"required":["action","scene","recipe"],"properties":{"action":{"const":"prepare_triangles"},"scene":scene,"recipe":triangle_recipe}},
        {"type":"object","additionalProperties":false,"required":["action","scene","asset_id","primitives","profile","blockers"],"properties":{"action":{"const":"prepare_asset"},"scene":scene,"asset_id":{"type":"string","pattern":"^[a-f0-9]{64}$"},"primitives":primitive_selection,"world_transform":{"type":"object","description":"engine.transform3d@1 source-to-world transform, defaults identity"},"profile":preparation_profile,"blockers":triangle_recipe["properties"]["blockers"]}},
        {"type":"object","additionalProperties":false,"required":["action","scene","mesh","query"],"properties":{"action":{"const":"route"},"scene":scene,"mesh":mesh,"query":query}}
    ]})
}
