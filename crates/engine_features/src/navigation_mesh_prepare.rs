//! Bounded floor-triangle preparation. Boundary edges shrink by capsule radius;
//! matching interior edges retain connectivity. Explicit blockers conservatively
//! remove intersected regions rather than pretending to carve arbitrary solids.
use crate::{
    NavigationClearance, NavigationError, NavigationMesh, NavigationPortal, NavigationQueryProfile,
    NavigationRegion, bake_navigation,
};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationTriangleRecipe {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub profile: NavigationQueryProfile,
    /// Explicit physical AABBs, including ceilings. Radius/height expansion is
    /// applied here; callers must not pre-inflate them a second time.
    pub blockers: Vec<NavigationMeshBlocker>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationMeshBlocker {
    pub min: [f32; 3],
    pub max: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedTriangleNavigation {
    pub mesh: NavigationMesh,
    pub input_triangles: usize,
    pub rejected_slope: usize,
    pub rejected_clearance: usize,
}
fn error(message: &str) -> NavigationError {
    NavigationError::new("triangle_preparation", "", message)
}
fn id(index: usize, portal: bool) -> String {
    format!(
        "e7100000-0000-4000-8000-{:012x}",
        index + if portal { 0x100000 } else { 1 }
    )
}
fn horizontal(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}
fn edge_same(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> bool {
    a == d && b == c
}
fn clip(polygon: &[Vec2], a: Vec2, b: Vec2, inset: f32) -> Vec<Vec2> {
    let edge = b - a;
    let normal = Vec2::new(edge.y, -edge.x).normalize();
    let signed = |p: Vec2| (p - a).dot(normal) - inset;
    let mut out = Vec::new();
    for i in 0..polygon.len() {
        let current = polygon[i];
        let previous = polygon[(i + polygon.len() - 1) % polygon.len()];
        let c = signed(current);
        let p = signed(previous);
        if (c >= 0.) != (p >= 0.) {
            out.push(previous + (current - previous) * (p / (p - c)));
        }
        if c >= 0. {
            out.push(current);
        }
    }
    out
}
fn edge_overlap(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> Option<[Vec3; 2]> {
    let delta = b - a;
    let length = delta.length();
    if length <= 0.0001 {
        return None;
    }
    let axis = delta / length;
    if (c - a).cross(axis).length() > 0.0001 || (d - a).cross(axis).length() > 0.0001 {
        return None;
    }
    let u = (c - a).dot(axis);
    let v = (d - a).dot(axis);
    let low = 0f32.max(u.min(v));
    let high = length.min(u.max(v));
    (high - low > 0.0001).then_some([a + axis * low, a + axis * high])
}
pub fn prepare_triangle_navigation(
    recipe: &NavigationTriangleRecipe,
) -> Result<PreparedTriangleNavigation, NavigationError> {
    if !(3..=4096).contains(&recipe.vertices.len())
        || !(1..=512).contains(&recipe.triangles.len())
        || recipe.blockers.len() > 128
    {
        return Err(error(
            "Triangle preparation needs 3..4096 vertices, 1..512 triangles and at most 128 blockers",
        ));
    }
    let profile = recipe.profile;
    if !profile.radius.is_finite()
        || !(0.001..=100.).contains(&profile.radius)
        || !profile.height.is_finite()
        || !(2. * profile.radius..=1000.).contains(&profile.height)
        || !profile.max_slope_degrees.is_finite()
        || !(0. ..89.).contains(&profile.max_slope_degrees)
        || !recipe
            .vertices
            .iter()
            .flatten()
            .all(|v| v.is_finite() && v.abs() <= 100000.)
    {
        return Err(error(
            "Triangle preparation has invalid points or capsule/slope bounds",
        ));
    }
    for blocker in &recipe.blockers {
        if !(0..3).all(|i| {
            blocker.min[i].is_finite()
                && blocker.max[i].is_finite()
                && blocker.min[i].abs() <= 100000.
                && blocker.max[i].abs() <= 100000.
                && blocker.min[i] < blocker.max[i]
        }) {
            return Err(error("Blockers need ordered finite AABB bounds"));
        }
    }
    let mut triangles = Vec::new();
    let mut rejected_slope = 0;
    for (index, indices) in recipe.triangles.iter().enumerate() {
        if indices.iter().any(|i| *i as usize >= recipe.vertices.len()) {
            return Err(error("Triangle index outside vertex array"));
        }
        let triangle = indices.map(|i| Vec3::from_array(recipe.vertices[i as usize]));
        // Compare positions rather than indices: split vertex seams must not hide
        // duplicate faces with identical or reversed winding.
        if recipe.triangles[..index].iter().any(|previous| {
            let points = previous.map(|i| Vec3::from_array(recipe.vertices[i as usize]));
            triangle.iter().all(|point| points.contains(point))
        }) {
            return Err(error("Duplicate source triangle"));
        }
        let cross = (triangle[1] - triangle[0]).cross(triangle[2] - triangle[0]);
        if cross.length_squared() <= 1e-12 {
            return Err(error("Degenerate source triangle"));
        }
        let normal = cross.normalize();
        if normal.y <= 0. || Vec3::Y.angle_between(normal).to_degrees() > profile.max_slope_degrees
        {
            rejected_slope += 1;
            continue;
        }
        triangles.push((index, triangle, normal));
    }
    // More than two incident floor faces is ambiguous. Duplicate faces are not
    // repaired because they could hide a broken source mesh or wrong winding.
    let mut regions = BTreeMap::new();
    let mut rejected_clearance = 0;
    for (source, triangle, normal) in &triangles {
        let mut polygon: Vec<_> = triangle.iter().copied().map(horizontal).collect();
        for edge in 0..3 {
            let a = triangle[edge];
            let b = triangle[(edge + 1) % 3];
            let neighbors = triangles
                .iter()
                .filter(|(other, points, _)| {
                    other != source
                        && (0..3).any(|i| edge_same(a, b, points[i], points[(i + 1) % 3]))
                })
                .count();
            if neighbors > 1 {
                return Err(error("Nonmanifold floor edge has multiple neighbors"));
            }
            polygon = clip(
                &polygon,
                horizontal(a),
                horizontal(b),
                if neighbors == 0 { profile.radius } else { 0. },
            );
            if polygon.len() < 3 {
                break;
            }
        }
        if polygon.len() < 3 {
            rejected_clearance += 1;
            continue;
        }
        let points: Vec<_> = polygon
            .into_iter()
            .map(|p| {
                Vec3::new(
                    p.x,
                    triangle[0].y
                        - (normal.x * (p.x - triangle[0].x) + normal.z * (p.y - triangle[0].z))
                            / normal.y,
                    p.y,
                )
            })
            .collect();
        let min = points
            .iter()
            .copied()
            .fold(Vec3::splat(f32::INFINITY), Vec3::min);
        let max = points
            .iter()
            .copied()
            .fold(Vec3::splat(f32::NEG_INFINITY), Vec3::max);
        if recipe.blockers.iter().any(|b| {
            min.x - profile.radius < b.max[0]
                && max.x + profile.radius > b.min[0]
                && min.z - profile.radius < b.max[2]
                && max.z + profile.radius > b.min[2]
                && min.y + 0.0001 < b.max[1]
                && max.y + profile.height > b.min[1]
        }) {
            rejected_clearance += 1;
            continue;
        }
        regions.insert(
            id(*source, false),
            NavigationRegion {
                vertices: points.into_iter().map(|p| p.to_array()).collect(),
                clearance: NavigationClearance {
                    radius: profile.radius,
                    height: profile.height,
                },
            },
        );
    }
    if regions.is_empty() {
        return Err(error(
            "No floor region remains after slope, boundary clearance and blocker admission",
        ));
    }
    let entries: Vec<_> = regions.iter().collect();
    let mut portals = BTreeMap::new();
    for (i, (from, a)) in entries.iter().enumerate() {
        for (to, b) in entries.iter().skip(i + 1) {
            for ai in 0..a.vertices.len() {
                for bi in 0..b.vertices.len() {
                    if let Some(endpoints) = edge_overlap(
                        Vec3::from_array(a.vertices[ai]),
                        Vec3::from_array(a.vertices[(ai + 1) % a.vertices.len()]),
                        Vec3::from_array(b.vertices[bi]),
                        Vec3::from_array(b.vertices[(bi + 1) % b.vertices.len()]),
                    ) {
                        if portals.len() >= 1024 {
                            return Err(error("Prepared portal budget exceeded"));
                        }
                        portals.insert(
                            id(portals.len(), true),
                            NavigationPortal {
                                from: (*from).clone(),
                                to: (*to).clone(),
                                endpoints: endpoints.map(|p| p.to_array()),
                                bidirectional: true,
                            },
                        );
                    }
                }
            }
        }
    }
    let mesh = NavigationMesh {
        regions,
        portals,
        links: BTreeMap::new(),
    };
    bake_navigation(&mesh)?;
    Ok(PreparedTriangleNavigation {
        mesh,
        input_triangles: recipe.triangles.len(),
        rejected_slope,
        rejected_clearance,
    })
}
