//! Bounded collision geometry. Meshes are authored collision data, independent of render assets.
use super::*;

pub const TRIMESH_COLLIDER: &str = "engine.trimesh_collider@1";
pub const MAX_MESH_VERTICES: usize = 4096;
pub const MAX_MESH_TRIANGLES: usize = 8192;
const MAX_WORLD_VERTICES: usize = 32_768;
const MAX_WORLD_TRIANGLES: usize = 65_536;

/// Local-space, indexed collision triangles. Only fixed bodies may use triangle meshes.
/// The body's world scale is baked into the collision vertices; pose remains on the body.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TriMeshCollider {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

pub(super) fn validate_mesh(mesh: &TriMeshCollider) -> Result<(), String> {
    if !(3..=MAX_MESH_VERTICES).contains(&mesh.vertices.len())
        || !(1..=MAX_MESH_TRIANGLES).contains(&mesh.triangles.len())
        || !mesh
            .vertices
            .iter()
            .flatten()
            .all(|v| finite_range(*v, -1000., 1000.))
    {
        return Err(format!(
            "Collision mesh needs 3..={MAX_MESH_VERTICES} finite vertices within +/-1000 and 1..={MAX_MESH_TRIANGLES} triangles"
        ));
    }
    for triangle in &mesh.triangles {
        if triangle.iter().any(|i| *i as usize >= mesh.vertices.len()) {
            return Err("Collision mesh triangle index is out of bounds".into());
        }
        let [a, b, c] = triangle.map(|i| glam::Vec3::from_array(mesh.vertices[i as usize]));
        if (b - a).cross(c - a).length_squared() <= 1e-12 {
            return Err(
                "Collision mesh triangles must have nonzero area (cross-product squared > 1e-12)"
                    .into(),
            );
        }
    }
    Ok(())
}

pub(super) fn validate_shape(
    body: &RigidBody,
    collider: &Collider,
    transform: &Transform,
    mesh: Option<&TriMeshCollider>,
    convex: Option<&ConvexCollider>,
    compound: Option<&CompoundCollider>,
    terrain: Option<&engine_model::TerrainDefinition>,
) -> Result<(), String> {
    if !transform
        .scale
        .iter()
        .all(|v| finite_range(*v, 0.001, 100_000.))
    {
        return Err("Physical world extents must be positive, finite, and at most 100000".into());
    }
    if collider.shape == "capsule" {
        let [x, y, z] = transform.scale;
        if (x - z).abs() > 1e-5 * x.max(z) || y < x {
            return Err(
                "Capsule world extents require X=Z diameter and Y total height >= diameter".into(),
            );
        }
    }
    match (collider.shape.as_str(), convex, compound) {
        ("convex_hull", Some(value), None) => {
            convex::convex_shape(
                &ConvexShape3d::Hull {
                    vertices: value.vertices.clone(),
                },
                transform.scale,
            )?;
        }
        ("compound", None, Some(value)) => {
            convex::compound_shape(value, transform.scale)?;
        }
        ("convex_hull" | "compound", _, _) => {
            return Err(
                "Convex/compound collider requires exactly its corresponding geometry component"
                    .into(),
            );
        }
        (_, None, None) => {}
        _ => return Err("Convex/compound geometry must match Collider.shape".into()),
    }
    if collider.shape == "heightfield" {
        let source = terrain.ok_or("Heightfield collider requires engine.terrain@1")?;
        source.validate()?;
        if body.kind != "fixed" || collider.sensor {
            return Err("Heightfield collision requires a fixed nonsensor body".into());
        }
        if source.size[0] * transform.scale[0] > 100_000.
            || source.size[1] * transform.scale[2] > 100_000.
            || source
                .heights
                .iter()
                .any(|h| (h * transform.scale[1]).abs() > 100_000.)
        {
            return Err("Scaled terrain exceeds physical coordinate bound 100000".into());
        }
    } else if terrain.is_some() {
        return Err("Physical terrain requires Collider.shape=heightfield".into());
    }
    match (collider.shape.as_str(), mesh) {
        ("trimesh", Some(mesh)) if body.kind == "fixed" => validate_mesh(mesh),
        ("trimesh", _) => Err("Triangle mesh colliders require a fixed rigid body and engine.trimesh_collider@1 geometry".into()),
        (_, Some(_)) => Err("engine.trimesh_collider@1 requires Collider.shape=trimesh".into()),
        _ => Ok(()),
    }
}

pub(super) fn build_shape(
    collider: &Collider,
    transform: &Transform,
    mesh: Option<&TriMeshCollider>,
    convex: Option<&ConvexCollider>,
    compound: Option<&CompoundCollider>,
    terrain: Option<&engine_model::TerrainDefinition>,
) -> Result<ColliderBuilder, String> {
    let [x, y, z] = transform.scale;
    match collider.shape.as_str() {
        "heightfield" => {
            let source = terrain.ok_or("Missing terrain source")?;
            source.validate()?;
            let [nx, nz] = source.samples.map(|n| n as usize);
            let heights =
                rapier3d::parry::utils::Array2::from_fn(nz, nx, |z, x| source.heights[z * nx + x]);
            let mut field = rapier3d::parry::shape::HeightField::new(
                heights,
                Vector::new(source.size[0] * x, y, source.size[1] * z),
            );
            for (i, removed) in source.holes.iter().enumerate() {
                if *removed {
                    field.set_cell_status(
                        i / (nx - 1),
                        i % (nx - 1),
                        rapier3d::parry::shape::HeightFieldCellStatus::LEFT_TRIANGLE_REMOVED
                            | rapier3d::parry::shape::HeightFieldCellStatus::RIGHT_TRIANGLE_REMOVED,
                    );
                }
            }
            Ok(ColliderBuilder::new(
                rapier3d::parry::shape::SharedShape::new(field),
            ))
        }
        "sphere" => Ok(ColliderBuilder::ball(x.max(y).max(z) * 0.5)),
        "capsule" => Ok(ColliderBuilder::capsule_y((y - x) * 0.5, x * 0.5)),
        "box" => Ok(ColliderBuilder::cuboid(x * 0.5, y * 0.5, z * 0.5)),
        "convex_hull" => Ok(ColliderBuilder::new(convex::convex_shape(
            &ConvexShape3d::Hull {
                vertices: convex.ok_or("Missing convex geometry")?.vertices.clone(),
            },
            transform.scale,
        )?)),
        "compound" => Ok(ColliderBuilder::new(convex::compound_shape(
            compound.ok_or("Missing compound geometry")?,
            transform.scale,
        )?)),
        "trimesh" => {
            let mesh = mesh.ok_or("Missing triangle mesh geometry")?;
            let vertices = mesh
                .vertices
                .iter()
                .map(|v| Vector::new(v[0] * x, v[1] * y, v[2] * z))
                .collect();
            // Fix interior triangulation seams without discarding back-face collisions:
            // collision meshes can be open floors and walls, not just closed solids.
            ColliderBuilder::trimesh_with_flags(
                vertices,
                mesh.triangles.clone(),
                TriMeshFlags::FIX_INTERNAL_EDGES_TWO_SIDED,
            )
            .map_err(|e| format!("Invalid triangle mesh: {e}"))
        }
        _ => Err("Unsupported collision shape".into()),
    }
}

/// Validate backend primitive geometry against engine-owned dimensions. Triangle index
/// values may change when Rapier welds duplicate vertices, but the indexed points must not.
pub(super) fn shape_matches(link: &BodyLink, shape: &SharedShape) -> bool {
    if link.validated_shape.matches_shape(shape, link) {
        return true;
    }
    let shape_ref = shape.as_ref();
    let [x, y, z] = link.last_transform.scale;
    match link.collider_config.shape.as_str() {
        "sphere" => shape_ref
            .as_ball()
            .is_some_and(|ball| ball.radius == x.max(y).max(z) * 0.5),
        "box" => shape_ref
            .as_cuboid()
            .is_some_and(|cuboid| cuboid.half_extents == Vector::new(x, y, z) * 0.5),
        "capsule" => shape_ref.as_capsule().is_some_and(|capsule| {
            capsule.radius == x * 0.5
                && capsule.segment.a == -Vector::Y * ((y - x) * 0.5)
                && capsule.segment.b == Vector::Y * ((y - x) * 0.5)
        }),
        "trimesh" => match (shape_ref.as_trimesh(), link.mesh_config.as_ref()) {
            (Some(actual), Some(expected)) => {
                actual.vertices().len() <= expected.vertices.len()
                    && actual.vertices().iter().all(|vertex| vertex.is_finite())
                    && actual.indices().len() == expected.triangles.len()
                    && actual.indices().iter().zip(&expected.triangles).all(
                        |(actual_triangle, expected_triangle)| {
                            actual_triangle.iter().zip(expected_triangle).all(
                                |(actual_index, expected_index)| {
                                    let source = expected.vertices[*expected_index as usize];
                                    actual.vertices().get(*actual_index as usize)
                                        == Some(&Vector::new(
                                            source[0] * x,
                                            source[1] * y,
                                            source[2] * z,
                                        ))
                                },
                            )
                        },
                    )
            }
            _ => false,
        },
        "heightfield" | "convex_hull" | "compound" => build_shape(
            &link.collider_config,
            &link.last_transform,
            link.mesh_config.as_ref(),
            link.convex_config.as_ref(),
            link.compound_config.as_ref(),
            link.terrain_config.as_ref(),
        )
        .is_ok_and(|expected| {
            // Shapes include derived hull topology/BVH data. Rebuilding and comparing
            // complete serialized geometry rejects tampered derived checkpoint fields.
            postcard::to_allocvec(&expected.shape).ok() == postcard::to_allocvec(shape).ok()
        }),
        _ => false,
    }
}

pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let mut terrain_count = 0usize;
    let mut terrain_samples = 0usize;
    for (_, terrain) in world.iter::<Terrain>() {
        terrain_count += 1;
        terrain_samples += terrain.0.heights.len();
    }
    if terrain_count > engine_model::MAX_TERRAINS
        || terrain_samples > engine_model::MAX_TERRAIN_SAMPLES
    {
        return Err("Terrain capacity exceeded".into());
    }
    let has_trimesh = world.has_component_type::<TriMeshCollider>();
    let has_convex = world.has_component_type::<ConvexCollider>();
    let has_compound = world.has_component_type::<CompoundCollider>();
    let has_terrain = world.has_component_type::<Terrain>();
    let mut body_count = 0usize;
    let (mut vertices, mut triangles, mut points) = (0, 0, 0);
    for (view, body) in world.iter_views_with::<RigidBody>() {
        body_count += 1;
        if body_count > MAX_BODIES {
            return Err(format!("At most {MAX_BODIES} rigid bodies are supported"));
        }
        let local = view
            .get::<Transform>()
            .ok_or("Rigid body missing transform")?;
        let transform: std::borrow::Cow<'_, Transform> = if view.parent().is_some() {
            std::borrow::Cow::Owned(physical_world_transform(
                local,
                physical_parent_for_view(world, &view)?,
            )?)
        } else {
            std::borrow::Cow::Borrowed(local)
        };
        let collider = view
            .get::<Collider>()
            .ok_or("Rigid body missing collider")?;
        let mesh = if has_trimesh {
            view.get::<TriMeshCollider>()
        } else {
            None
        };
        let convex = if has_convex {
            view.get::<ConvexCollider>()
        } else {
            None
        };
        let compound = if has_compound {
            view.get::<CompoundCollider>()
        } else {
            None
        };
        let terrain = if has_terrain {
            view.get::<Terrain>().map(|t| &t.0)
        } else {
            None
        };
        validate_shape(body, collider, &transform, mesh, convex, compound, terrain)?;
        points += convex::point_count(convex, compound);
        if let Some(mesh) = mesh {
            vertices += mesh.vertices.len();
            triangles += mesh.triangles.len();
        }
    }
    if has_trimesh
        && world
            .iter_views_with::<TriMeshCollider>()
            .any(|(view, _)| view.get::<RigidBody>().is_none())
    {
        return Err("Collision mesh is missing its rigid body".into());
    }
    if world
        .iter_views_with::<ConvexCollider>()
        .map(|(v, _)| v)
        .chain(world.iter_views_with::<CompoundCollider>().map(|(v, _)| v))
        .chain(world.iter_views_with::<CollisionGroups>().map(|(v, _)| v))
        .any(|view| view.get::<RigidBody>().is_none())
    {
        return Err("Collision geometry/groups require a rigid body".into());
    }
    validate_total(vertices, triangles, points)
}

fn validate_total(vertices: usize, triangles: usize, points: usize) -> Result<(), String> {
    if vertices > MAX_WORLD_VERTICES
        || triangles > MAX_WORLD_TRIANGLES
        || points > MAX_COLLISION_POINTS
    {
        Err(format!(
            "Scene collision meshes exceed {MAX_WORLD_VERTICES} vertices or {MAX_WORLD_TRIANGLES} triangles or {MAX_COLLISION_POINTS} convex points"
        ))
    } else {
        Ok(())
    }
}

/// Compute a physical pose directly from authored data for cross-component validation.
pub(super) fn scene_pose(scene: &engine_model::Scene, id: &str) -> Option<Transform> {
    let entity = scene.entities.get(id)?;
    let local: Transform =
        serde_json::from_value(entity.components.get("engine.transform3d@1")?.clone()).ok()?;
    let mut ancestry = Vec::new();
    let mut visited = BTreeSet::new();
    let mut parent = entity.parent.as_deref();
    while let Some(id) = parent {
        if !visited.insert(id) {
            return None;
        }
        let ancestor = scene.entities.get(id)?;
        let transform = ancestor
            .components
            .get("engine.transform3d@1")
            .and_then(|value| serde_json::from_value::<Transform>(value.clone()).ok())
            .unwrap_or_default();
        ancestry.push(transform);
        parent = ancestor.parent.as_deref();
    }
    let mut matrix = glam::Mat4::IDENTITY;
    for transform in ancestry.iter().rev() {
        matrix *= glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::from_array(transform.scale),
            glam::Quat::from_array(transform.rotation),
            glam::Vec3::from_array(transform.translation),
        );
    }
    physical_world_transform(
        &local,
        entity.parent.as_ref().map(|_| matrix.to_cols_array_2d()),
    )
    .ok()
}

fn scene_pose_context<'a>(
    context: &'a engine_model::ValidationContext<'_>,
    id: &str,
) -> Option<std::borrow::Cow<'a, Transform>> {
    let scene = context.scene();
    let entity = scene.entities.get(id)?;
    let local =
        if let Some(live) = context.runtime_component::<Transform>(id, engine_model::TRANSFORM) {
            std::borrow::Cow::Borrowed(live)
        } else {
            std::borrow::Cow::Owned(
                Transform::deserialize(entity.components.get(engine_model::TRANSFORM)?).ok()?,
            )
        };
    let Some(mut parent) = entity.parent.as_deref() else {
        return Some(local);
    };
    let mut ancestry = Vec::new();
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(parent) {
            return None;
        }
        let ancestor = scene.entities.get(parent)?;
        let transform = if let Some(live) =
            context.runtime_component::<Transform>(parent, engine_model::TRANSFORM)
        {
            live.clone()
        } else {
            ancestor
                .components
                .get(engine_model::TRANSFORM)
                .and_then(|value| Transform::deserialize(value).ok())
                .unwrap_or_default()
        };
        ancestry.push(transform);
        match ancestor.parent.as_deref() {
            Some(next) => parent = next,
            None => break,
        }
    }
    let mut matrix = glam::Mat4::IDENTITY;
    for transform in ancestry.iter().rev() {
        matrix *= glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::from_array(transform.scale),
            glam::Quat::from_array(transform.rotation),
            glam::Vec3::from_array(transform.translation),
        );
    }
    physical_world_transform(&local, Some(matrix.to_cols_array_2d()))
        .ok()
        .map(std::borrow::Cow::Owned)
}

pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    convex::register(builder)?;
    builder.register_component::<TriMeshCollider>(TRIMESH_COLLIDER, json!({
        "requires":[RIGID_BODY,COLLIDER,"engine.transform3d@1"],
        "description":"Fixed-body, two-sided collision triangles in local coordinates; world scale is baked into vertices. Degenerate and out-of-range triangles are rejected.",
        "fields":{
            "vertices":{"type":"array","items":"float3","min_length":3,"max_length":MAX_MESH_VERTICES,"coordinate_bounds":[-1000,1000]},
            "triangles":{"type":"array","items":"uint3","min_length":1,"max_length":MAX_MESH_TRIANGLES}
        },
        "scene_budget":{"vertices":MAX_WORLD_VERTICES,"triangles":MAX_WORLD_TRIANGLES}
    }), validate_mesh)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.physics.geometry@1", |context| {
            let scene = context.scene();
            let mut errors = Vec::new();
            let (mut vertices, mut triangles, mut points) = (0, 0, 0);
            for (id, entity) in &scene.entities {
                let Some(body_value) = entity.components.get(RIGID_BODY) else {
                    continue;
                };
                let body =
                    if let Some(live) = context.runtime_component::<RigidBody>(id, RIGID_BODY) {
                        std::borrow::Cow::Borrowed(live)
                    } else {
                        let Ok(decoded) = RigidBody::deserialize(body_value) else {
                            continue;
                        };
                        std::borrow::Cow::Owned(decoded)
                    };
                let Some(collider_value) = entity.components.get(COLLIDER) else {
                    continue;
                };
                let collider =
                    if let Some(live) = context.runtime_component::<Collider>(id, COLLIDER) {
                        std::borrow::Cow::Borrowed(live)
                    } else {
                        let Ok(decoded) = Collider::deserialize(collider_value) else {
                            continue;
                        };
                        std::borrow::Cow::Owned(decoded)
                    };
                let mesh = entity
                    .components
                    .get(TRIMESH_COLLIDER)
                    .and_then(|v| TriMeshCollider::deserialize(v).ok());
                if let Some(mesh) = &mesh {
                    vertices += mesh.vertices.len();
                    triangles += mesh.triangles.len();
                }
                let convex = entity
                    .components
                    .get(CONVEX_COLLIDER)
                    .and_then(|v| ConvexCollider::deserialize(v).ok());
                let compound = entity
                    .components
                    .get(COMPOUND_COLLIDER)
                    .and_then(|v| CompoundCollider::deserialize(v).ok());
                points += convex::point_count(convex.as_ref(), compound.as_ref());
                if let Some(pose) = scene_pose_context(context, id)
                    && let Err(message) = validate_shape(
                        &body,
                        &collider,
                        &pose,
                        mesh.as_ref(),
                        convex.as_ref(),
                        compound.as_ref(),
                        entity
                            .components
                            .get(engine_model::TERRAIN)
                            .and_then(|v| engine_model::TerrainDefinition::deserialize(v).ok())
                            .as_ref(),
                    )
                {
                    errors.push(engine_model::Diagnostic::new(
                        "physics_geometry",
                        format!("/entities/{id}/components"),
                        message,
                    ));
                }
            }
            if let Err(message) = validate_total(vertices, triangles, points) {
                errors.push(engine_model::Diagnostic::new(
                    "physics_geometry_capacity",
                    "/entities",
                    message,
                ));
            }
            errors
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;

    fn wedge_scene() -> engine_model::Scene {
        serde_json::from_str(include_str!("../../../examples/physics-mesh.scene.json")).unwrap()
    }

    #[test]
    fn wedge_pseudo_normals_use_deterministic_angles() {
        let scene = wedge_scene();
        let source = &scene.entities["a8100000-0000-4000-8000-000000000002"].components;
        let collider: Collider = serde_json::from_value(source[COLLIDER].clone()).unwrap();
        let transform: Transform =
            serde_json::from_value(source["engine.transform3d@1"].clone()).unwrap();
        let mesh: TriMeshCollider =
            serde_json::from_value(source[TRIMESH_COLLIDER].clone()).unwrap();
        let shape = build_shape(&collider, &transform, Some(&mesh), None, None, None).unwrap();
        let mesh = shape.shape.as_trimesh().unwrap();
        assert!(
            mesh.flags()
                .contains(TriMeshFlags::FIX_INTERNAL_EDGES_TWO_SIDED)
        );
        let bits: Vec<[u32; 3]> = mesh
            .pseudo_normals()
            .unwrap()
            .vertices_pseudo_normal
            .iter()
            .map(|normal| normal.to_array().map(f32::to_bits))
            .collect();
        // Bit-exact libm reference for the wedge that exposed std::acos differences.
        // Pin all components so removing deterministic angle dispatch fails on native.
        assert_eq!(
            bits,
            vec![
                [3200438715, 3185972992, 1058363477],
                [1052955067, 3185972992, 1058363476],
                [3214433132, 1069198954, 3212625760],
                [1066949484, 1069198954, 3212625762],
                [3217625050, 3217625050, 3217625051],
                [1070141402, 3217625050, 3217625050],
            ]
        );
    }

    #[test]
    fn wedge_contact_checkpoint_continues_every_backend_field() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let scene = wedge_scene();
        let mut original = builder.clone().build(scene.clone(), 17).unwrap();
        let initial = original.checkpoint().unwrap();
        let mut restored = builder.build(scene, 31).unwrap();
        restored.restore(initial).unwrap();
        assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
        let mut contact_seen = false;
        for tick in 1..=180 {
            original.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
            contact_seen |= original
                .world()
                .resource::<PhysicsState>()
                .unwrap()
                .contacts
                .iter()
                .any(|pair| {
                    (pair.0 == "a8100000-0000-4000-8000-000000000002"
                        && pair.1 == "a8100000-0000-4000-8000-000000000003")
                        || (pair.1 == "a8100000-0000-4000-8000-000000000002"
                            && pair.0 == "a8100000-0000-4000-8000-000000000003")
                });
            if tick == 60 {
                let checkpoint = serde_json::to_string(&original.checkpoint().unwrap()).unwrap();
                restored
                    .restore(serde_json::from_str(&checkpoint).unwrap())
                    .unwrap();
            }
        }
        assert!(contact_seen, "Fixture must exercise actual wedge contact");
    }
}

#[cfg(test)]
mod terrain_tests {
    use super::*;
    #[test]
    fn heightfield_triangles_match_full_resolution_render_geometry() {
        let source = engine_model::TerrainDefinition {
            holes: vec![],
            lod_transition: 0.,
            samples: [5, 9],
            size: [3., 7.],
            heights: (0..45).map(|i| (i % 7) as f32 * 0.125).collect(),
            layers: vec![engine_model::TerrainLayer {
                texture: None,
                color: [1.; 3],
                roughness: 0.5,
                metallic: 0.,
            }],
            weights: vec![],
            lod_distances: vec![10., 20.],
        };
        let transform = Transform::default();
        let shape = build_shape(
            &Collider {
                shape: "heightfield".into(),
                sensor: false,
            },
            &transform,
            None,
            None,
            None,
            Some(&source),
        )
        .unwrap();
        let heightfield = shape.shape.as_heightfield().unwrap();
        let mesh = source.mesh(0).unwrap();
        let mut index = 0;
        for z in 0..8 {
            for x in 0..4 {
                let (a, b) = heightfield.triangles_at(z, x);
                for triangle in [a.unwrap(), b.unwrap()] {
                    let actual = [
                        triangle.a.to_array(),
                        triangle.b.to_array(),
                        triangle.c.to_array(),
                    ];
                    let expected = [
                        mesh.vertices[mesh.indices[index] as usize].position,
                        mesh.vertices[mesh.indices[index + 1] as usize].position,
                        mesh.vertices[mesh.indices[index + 2] as usize].position,
                    ];
                    assert_eq!(actual, expected);
                    index += 3;
                }
            }
        }
    }
}
