//! Pure collision cooking. Input positions are already in the intended collider
//! frame; asset formats, project guards and persistence belong to authoring tools.
use crate::{
    ColliderPart3d, CompoundCollider, ConvexCollider, ConvexShape3d, TriMeshCollider, convex,
    geometry,
};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};

pub const MAX_COLLISION_SOURCE_VERTICES: usize = 4096;
pub const MAX_COLLISION_SOURCE_TRIANGLES: usize = 8192;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPreparationKind {
    ConvexHull,
    Compound,
    TriMesh,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CollisionMeshSource {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "shape", content = "geometry", rename_all = "snake_case")]
pub enum PreparedCollision {
    ConvexHull(ConvexCollider),
    Compound(CompoundCollider),
    TriMesh(TriMeshCollider),
}

/// Canonicalize the hull point cloud, retaining only geometric hull vertices.
/// This is hull cooking, not decomposition: concavities are deliberately filled.
fn hull(vertices: &[[f32; 3]]) -> Result<ConvexCollider, String> {
    let mut points: Vec<_> = vertices.iter().copied().map(Vector::from_array).collect();
    points.sort_by(|a, b| {
        a.x.total_cmp(&b.x)
            .then(a.y.total_cmp(&b.y))
            .then(a.z.total_cmp(&b.z))
    });
    points.dedup();
    let shape = SharedShape::convex_hull(&points)
        .ok_or("Source cannot form a three-dimensional convex hull")?;
    let mut vertices: Vec<_> = shape
        .as_convex_polyhedron()
        .ok_or("Unexpected cooked hull shape")?
        .points()
        .iter()
        .map(|v| v.to_array())
        .collect();
    vertices.sort_by(|a, b| {
        a[0].total_cmp(&b[0])
            .then(a[1].total_cmp(&b[1]))
            .then(a[2].total_cmp(&b[2]))
    });
    convex::validate_vertices(&vertices)?;
    Ok(ConvexCollider { vertices })
}

/// Each selected source primitive becomes one compound part; no automatic convex
/// decomposition or lossy simplification is performed. Degenerate triangles,
/// missing volume, or final hull budgets fail explicitly. No assets are mutated.
pub fn prepare_collision(
    kind: CollisionPreparationKind,
    sources: &[CollisionMeshSource],
) -> Result<PreparedCollision, String> {
    let vertex_count: usize = sources.iter().map(|v| v.vertices.len()).sum();
    let triangle_count: usize = sources.iter().map(|v| v.triangles.len()).sum();
    if sources.is_empty()
        || sources.len() > crate::MAX_COMPOUND_PARTS
        || vertex_count > MAX_COLLISION_SOURCE_VERTICES
        || triangle_count > MAX_COLLISION_SOURCE_TRIANGLES
    {
        return Err("Collision cooking needs 1..16 selected primitives, at most 4096 vertices and 8192 triangles".into());
    }
    for source in sources {
        geometry::validate_mesh(&TriMeshCollider {
            vertices: source.vertices.clone(),
            triangles: source.triangles.clone(),
        })?;
    }
    match kind {
        CollisionPreparationKind::ConvexHull => Ok(PreparedCollision::ConvexHull(hull(
            &sources
                .iter()
                .flat_map(|v| v.vertices.iter().copied())
                .collect::<Vec<_>>(),
        )?)),
        CollisionPreparationKind::Compound => {
            let parts = sources
                .iter()
                .map(|source| {
                    Ok(ColliderPart3d {
                        shape: ConvexShape3d::Hull {
                            vertices: hull(&source.vertices)?.vertices,
                        },
                        translation: [0.; 3],
                        rotation: [0., 0., 0., 1.],
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(PreparedCollision::Compound(CompoundCollider { parts }))
        }
        CollisionPreparationKind::TriMesh => {
            let mut mesh = TriMeshCollider {
                vertices: Vec::with_capacity(vertex_count),
                triangles: Vec::with_capacity(triangle_count),
            };
            for source in sources {
                let offset = mesh.vertices.len() as u32;
                mesh.vertices.extend_from_slice(&source.vertices);
                mesh.triangles
                    .extend(source.triangles.iter().map(|t| t.map(|i| i + offset)));
            }
            geometry::validate_mesh(&mesh)?;
            Ok(PreparedCollision::TriMesh(mesh))
        }
    }
}
