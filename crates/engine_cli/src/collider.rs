//! Read-only imported collision inspection/cooking. The returned exact component
//! operations retain the caller's original scene/catalog guards for ordinary apply.
#[cfg(feature = "physics3d")]
use crate::authoring::component_change_operations;
use crate::{CliError, project::Project, wire_value};
use engine_assets::CharacterAsset;
#[cfg(feature = "physics3d")]
use engine_physics::{
    COLLIDER, COMPOUND_COLLIDER, CONVEX_COLLIDER, Collider, CollisionMeshSource,
    CollisionPreparationKind, PreparedCollision, TRIMESH_COLLIDER,
};
#[cfg(not(feature = "physics3d"))]
type CollisionPreparationKind = Value;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) struct ExtractedMeshSource {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct CollisionPrimitiveSelection {
    pub node: usize,
    pub primitive: usize,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColliderRequest {
    Inspect {
        scene: String,
        asset_id: String,
    },
    Prepare {
        scene: String,
        asset_id: String,
        entity_id: String,
        kind: CollisionPreparationKind,
        primitives: Vec<CollisionPrimitiveSelection>,
        document_revision: String,
        validation_catalog: String,
    },
}
impl ColliderRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. } | Self::Prepare { scene, .. } => scene,
        }
    }
    fn asset(&self) -> &str {
        match self {
            Self::Inspect { asset_id, .. } | Self::Prepare { asset_id, .. } => asset_id,
        }
    }
}
fn invalid(message: impl Into<String>) -> CliError {
    CliError::new("collider_invalid", message, json!({}))
}
fn animated_frame(asset: &CharacterAsset, mut node: Option<usize>) -> bool {
    while let Some(index) = node {
        if asset
            .clips
            .iter()
            .any(|clip| clip.tracks.iter().any(|track| track.node == index))
        {
            return true;
        }
        node = asset.nodes[index].parent;
    }
    false
}

pub(crate) fn collision_sources(
    asset: &CharacterAsset,
    primitives: &[CollisionPrimitiveSelection],
) -> Result<Vec<ExtractedMeshSource>, CliError> {
    if primitives.is_empty()
        || primitives.len() > 16
        || primitives.iter().collect::<BTreeSet<_>>().len() != primitives.len()
    {
        return Err(invalid("Select 1..16 distinct source node/primitive pairs"));
    }
    let mut sources = Vec::with_capacity(primitives.len());
    let (mut vertex_count, mut triangle_count) = (0, 0);
    // Canonical source order makes requests independent of UI selection order.
    for selection in primitives.iter().collect::<BTreeSet<_>>() {
        let primitive = asset
            .primitives
            .iter()
            .find(|p| p.node == selection.node && p.primitive == selection.primitive)
            .ok_or_else(|| invalid("Selected source node/primitive pair is missing"))?;
        let node = &asset.nodes[primitive.node];
        if !node.active
            || primitive.skin.is_some()
            || !primitive.morph_targets.is_empty()
            || animated_frame(asset, Some(primitive.node))
        {
            return Err(invalid(
                "Only active, unskinned, unmorphed and unanimated primitives can be cooked; posed collision requires explicit static source assets",
            ));
        }
        vertex_count += primitive.vertices.len();
        triangle_count += primitive.indices.len() / 3;
        if vertex_count > 4096 || triangle_count > 8192 {
            return Err(invalid(
                "Selected collision source exceeds 4096 vertices or 8192 triangles",
            ));
        }
        let matrix = glam::Mat4::from_cols_array_2d(&node.world_matrix);
        let vertices = primitive
            .vertices
            .iter()
            .map(|v| {
                matrix
                    .transform_point3(glam::Vec3::from_array(v.position))
                    .to_array()
            })
            .collect();
        // Shared decoding already guarantees a complete triangle index stream.
        let triangles = primitive.indices.as_chunks::<3>().0.to_vec();
        sources.push(ExtractedMeshSource {
            vertices,
            triangles,
        });
    }
    Ok(sources)
}

impl Project {
    pub fn collider(&self, request: ColliderRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "collider", wire_value(&request)?)
        {
            return result;
        }
        let observed = self.observe_authoring_scene(request.scene())?;
        if let ColliderRequest::Prepare {
            document_revision,
            validation_catalog,
            ..
        } = &request
            && let Some(details) =
                observed.guard_conflict(Some(document_revision), Some(validation_catalog))
        {
            return Err(CliError::new(
                "collider_conflict",
                "Collider preparation requires the original destination scene/catalog observation",
                details,
            ));
        }
        // Content hashes are immutable and verified by asset_bytes. The prepared
        // geometry is self-contained; no source asset is loaded by physics at runtime.
        let asset =
            CharacterAsset::parse(&self.asset_bytes(request.asset())?).map_err(|diagnostics| {
                CliError::new(
                    "collider_import_failed",
                    "Cannot decode imported collision source",
                    json!({"diagnostics":diagnostics}),
                )
            })?;
        let mut result = observed.response(request.scene(), "authored_collision_without_startup");
        result["asset_id"] = json!(request.asset());
        result["coordinate_frame"] = json!(
            "Source GLB world positions baked into collider-local meters; destination transform applies afterward. No normalization, simplification or automatic decomposition."
        );
        match request {
            ColliderRequest::Inspect { .. } => {
                let primitives: Vec<_> = asset
                    .primitives
                    .iter()
                    .map(|primitive| {
                        let node = &asset.nodes[primitive.node];
                        let animated_frame = animated_frame(&asset, Some(primitive.node));
                        let eligible_static = node.active
                            && primitive.skin.is_none()
                            && primitive.morph_targets.is_empty()
                            && !animated_frame;
                        json!({
                            "node": primitive.node,
                            "primitive": primitive.primitive,
                            "vertices": primitive.vertices.len(),
                            "triangles": primitive.indices.len() / 3,
                            "active": node.active,
                            "skinned": primitive.skin.is_some(),
                            "animated_frame": animated_frame,
                            "morph_targets": primitive.morph_targets.len(),
                            "eligible_static": eligible_static,
                            "world_matrix": node.world_matrix
                        })
                    })
                    .collect();
                result["primitives"] = json!(primitives);
                result["limits"] = json!({"selected_primitives":16,"input_vertices":4096,"input_triangles":8192,"hull_vertices":64,"compound_parts":16});
            }
            ColliderRequest::Prepare {
                entity_id,
                kind,
                primitives,
                ..
            } => {
                #[cfg(not(feature = "physics3d"))]
                {
                    let _ = (entity_id, kind, primitives);
                    return Err(CliError::new(
                        "physics3d_disabled",
                        "3D collider preparation requires the physics3d feature (set build.physics3d = true in engine.toml)",
                        json!({"field": "build.physics3d"}),
                    ));
                }
                #[cfg(feature = "physics3d")]
                {
                    if primitives.is_empty()
                        || primitives.len() > 16
                        || primitives.iter().collect::<BTreeSet<_>>().len() != primitives.len()
                    {
                        return Err(invalid("Select 1..16 distinct source node/primitive pairs"));
                    }
                    let entity = observed
                        .model
                        .entities
                        .get(&entity_id)
                        .ok_or_else(|| invalid("Destination entity does not exist"))?;
                    let sensor = entity
                        .components
                        .get(COLLIDER)
                        .map(|value| {
                            serde_json::from_value::<Collider>(value.clone()).map(|v| v.sensor)
                        })
                        .transpose()
                        .map_err(crate::serialization_error)?
                        .unwrap_or(false);
                    let extracted = collision_sources(&asset, &primitives)?;
                    let vertex_count: usize = extracted.iter().map(|s| s.vertices.len()).sum();
                    let triangle_count: usize = extracted.iter().map(|s| s.triangles.len()).sum();
                    let sources: Vec<CollisionMeshSource> = extracted
                        .into_iter()
                        .map(|s| CollisionMeshSource {
                            vertices: s.vertices,
                            triangles: s.triangles,
                        })
                        .collect();
                    let prepared =
                        engine_physics::prepare_collision(kind, &sources).map_err(invalid)?;
                    let (shape, geometry_name, geometry) = match prepared {
                        PreparedCollision::ConvexHull(value) => {
                            ("convex_hull", CONVEX_COLLIDER, wire_value(&value)?)
                        }
                        PreparedCollision::Compound(value) => {
                            ("compound", COMPOUND_COLLIDER, wire_value(&value)?)
                        }
                        PreparedCollision::TriMesh(value) => {
                            ("trimesh", TRIMESH_COLLIDER, wire_value(&value)?)
                        }
                    };
                    let mut candidate = observed.model.clone();
                    let components =
                        &mut candidate.entities.get_mut(&entity_id).unwrap().components;
                    for name in [CONVEX_COLLIDER, COMPOUND_COLLIDER, TRIMESH_COLLIDER] {
                        components.remove(name);
                    }
                    components.insert(
                        COLLIDER.into(),
                        json!(Collider {
                            shape: shape.into(),
                            sensor
                        }),
                    );
                    components.insert(geometry_name.into(), geometry);
                    let registry =
                        engine_runtime::application_registry().map_err(crate::runtime_error)?;
                    let diagnostics = candidate.validate_with_registry(&registry);
                    if !diagnostics.is_empty() {
                        return Err(CliError::new(
                            "collider_candidate_invalid",
                            "Prepared collision is incompatible with the destination body, transform or application",
                            json!({"diagnostics":diagnostics}),
                        ));
                    }
                    let mut operations = Vec::new();
                    for name in [
                        COLLIDER,
                        CONVEX_COLLIDER,
                        COMPOUND_COLLIDER,
                        TRIMESH_COLLIDER,
                    ] {
                        operations.extend(component_change_operations(
                            &observed.document_id,
                            &entity_id,
                            name,
                            entity.components.get(name),
                            candidate.entities[&entity_id].components.get(name),
                        )?);
                    }
                    result["entity_id"] = json!(entity_id);
                    result["kind"] = json!(kind);
                    result["input_vertices"] = json!(vertex_count);
                    result["input_triangles"] = json!(triangle_count);
                    result["candidate_components"] = json!({COLLIDER: candidate.entities[&entity_id].components[COLLIDER], geometry_name: candidate.entities[&entity_id].components[geometry_name]});
                    result["operations"] = json!(operations);
                }
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene =
        json!({"type":"string","description":"Existing project-relative destination scene"});
    let asset = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene","asset_id"],"properties":{"action":{"const":"inspect"},"scene":scene,"asset_id":asset}},
        {"type":"object","additionalProperties":false,"required":["action","scene","asset_id","entity_id","kind","primitives","document_revision","validation_catalog"],"properties":{
            "action":{"const":"prepare"},"scene":scene,"asset_id":asset,"entity_id":{"type":"string","format":"uuid"},"kind":{"enum":["convex_hull","compound","tri_mesh"]},
            "primitives":{"type":"array","minItems":1,"maxItems":16,"uniqueItems":true,"items":{"type":"object","additionalProperties":false,"required":["node","primitive"],"properties":{"node":{"type":"integer","minimum":0},"primitive":{"type":"integer","minimum":0}}}},
            "document_revision":{"type":"string"},"validation_catalog":{"type":"string"}
        }}
    ]})
}
