//! Bounded, read-only queries over completed collider poses. No pipeline update,
//! broad-phase rebuild or solver snapshot copy is needed to inspect geometry.
use crate::{ConvexShape3d, PhysicsState, convex, finite_range as bounded};
use engine_core::EngineWorld;
use rapier3d::parry::bounding_volume::BoundingVolume;
use rapier3d::parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};

pub const MAX_QUERY_EXCLUSIONS3D: usize = 64;
pub const MAX_OVERLAP_RESULTS3D: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct QueryFilter3d {
    pub include_sensors: bool,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}
impl Default for QueryFilter3d {
    fn default() -> Self {
        Self {
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![],
        }
    }
}

/// Explicit convex geometry in world meters, with a fixed unit XYZW rotation.
/// Query shape dimensions do not depend on any entity transform or renderer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ShapeQuery3d {
    pub shape: ConvexShape3d,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub filter: QueryFilter3d,
}

impl Default for ShapeQuery3d {
    fn default() -> Self {
        Self {
            shape: ConvexShape3d::default(),
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            filter: QueryFilter3d::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ShapeCastQuery3d {
    pub query: ShapeQuery3d,
    pub direction: [f32; 3],
    pub max_distance: f32,
}
impl Default for ShapeCastQuery3d {
    fn default() -> Self {
        Self {
            query: ShapeQuery3d::default(),
            direction: [0., -1., 0.],
            max_distance: 1000.,
        }
    }
}

/// World-space contact. Normal points out of the hit collider, and point is on
/// that collider. Query point is on the moving shape at impact. Initial overlap
/// (including touching) returns zero distance even when moving away.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShapeHit3d {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 3],
    pub query_point: [f32; 3],
    pub normal: [f32; 3],
    pub started_overlapping: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct OverlapQuery3d {
    pub query: ShapeQuery3d,
    pub limit: usize,
}
impl Default for OverlapQuery3d {
    fn default() -> Self {
        Self {
            query: ShapeQuery3d::default(),
            limit: 64,
        }
    }
}

/// Stable UUID order, one result per body even when several compound parts
/// overlap. The caller can distinguish a truncated list from all matches.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OverlapResult3d {
    pub entity_ids: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RayQuery3d {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub max_distance: f32,
    pub include_sensors: bool,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}
impl Default for RayQuery3d {
    fn default() -> Self {
        Self {
            origin: [0.; 3],
            direction: [0., -1., 0.],
            max_distance: 1000.,
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![],
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RayHit3d {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
/// Query completed physics geometry (also available at startup). No solver state
/// is changed. Nearest ties resolve by entity UUID; distances are world meters.
/// Origins inside solid geometry return distance zero. At most2048 colliders.
pub fn filtered_ray_cast(
    world: &EngineWorld,
    query: &RayQuery3d,
) -> Result<Option<RayHit3d>, String> {
    let hits = ray_hits(world, query)?;
    let origin = Vector::from_array(query.origin);
    let direction = Vector::from_array(query.direction).normalize();
    let mut nearest: Option<RayHit3d> = None;
    for (id, hit) in hits {
        if nearest
            .as_ref()
            .is_none_or(|old| hit.time_of_impact < old.distance)
        {
            nearest = Some(RayHit3d {
                entity_id: id.to_owned(),
                distance: hit.time_of_impact,
                point: (origin + direction * hit.time_of_impact).to_array(),
                normal: hit.normal.to_array(),
            });
        }
    }
    Ok(nearest)
}

/// Test whether any completed collider blocks the ray. Shares the exact filters,
/// solid-origin behavior and geometry predicate with `filtered_ray_cast`, but stops at
/// the first hit. It neither selects a nearest collider nor allocates a receipt.
pub fn ray_intersects(world: &EngineWorld, query: &RayQuery3d) -> Result<bool, String> {
    Ok(ray_hits(world, query)?.next().is_some())
}

// Lazy traversal lets boolean and nearest queries share admission and filtering.
// Use completed collider poses directly: queries also work after zero-time edits,
// before another solver step or broad-phase update.
fn ray_hits<'a>(
    world: &'a EngineWorld,
    query: &'a RayQuery3d,
) -> Result<impl Iterator<Item = (&'a str, rapier3d::parry::query::RayIntersection)> + 'a, String> {
    let origin = Vector::from_array(query.origin);
    let direction = Vector::from_array(query.direction);
    if !origin.is_finite()
        || origin.abs().max_element() > 100000.
        || !direction.is_finite()
        || !direction.length_squared().is_finite()
        || direction.length_squared() < 1e-12
        || !bounded(query.max_distance, 0., 100000.)
        || query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
        || query.excluded_entities.iter().any(|id| !world.contains(id))
    {
        return Err("3D ray requires bounded origin/direction/distance and at most 64 existing entity exclusions".into());
    }
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Physics3dPlugin is not installed")?;
    let ray = Ray::new(origin, direction.normalize());
    let groups = InteractionGroups::new(
        Group::from_bits_retain(query.memberships),
        Group::from_bits_retain(query.filter),
        InteractionTestMode::And,
    );
    Ok(state.links.iter().filter_map(move |(id, link)| {
        if !link.enabled {
            return None;
        }
        let collider = &state.world.colliders[link.collider];
        if (!query.include_sensors && collider.is_sensor())
            || query.excluded_entities.contains(id)
            || !groups.test(collider.collision_groups())
        {
            return None;
        }
        collider
            .shape()
            .cast_ray_and_get_normal(collider.position(), &ray, query.max_distance, true)
            .map(|hit| (id.as_str(), hit))
    }))
}

fn prepare_shape_query(
    world: &EngineWorld,
    query: &ShapeQuery3d,
) -> Result<(SharedShape, Pose, InteractionGroups), String> {
    if !query
        .position
        .iter()
        .all(|v| bounded(*v, -100000., 100000.))
        || !convex::unit_rotation(query.rotation)
        || query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
        || query
            .filter
            .excluded_entities
            .iter()
            .any(|id| !world.contains(id))
    {
        return Err("3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions".into());
    }
    let shape = convex::convex_shape(&query.shape, [1.; 3])?;
    let pose = Pose::from_parts(
        Vector::from_array(query.position),
        Rotation::from_array(query.rotation),
    );
    let groups = InteractionGroups::new(
        Group::from_bits_retain(query.filter.memberships),
        Group::from_bits_retain(query.filter.filter),
        InteractionTestMode::And,
    );
    Ok((shape, pose, groups))
}

fn allows(
    filter: &QueryFilter3d,
    groups: InteractionGroups,
    id: &str,
    collider: &Collider,
) -> bool {
    (filter.include_sensors || !collider.is_sensor())
        && !filter
            .excluded_entities
            .iter()
            .any(|excluded| excluded == id)
        && groups.test(collider.collision_groups())
}

/// Sweep a convex shape against completed physics geometry without rotation or
/// stepping. Direction is normalized; distance is world meters. Equal-distance
/// hits resolve by UUID, independent of solver handles or compound child order.
pub fn shape_cast(
    world: &EngineWorld,
    query: &ShapeCastQuery3d,
) -> Result<Option<ShapeHit3d>, String> {
    shape_cast_geometry(world, query, None)
}
/// Internal adapters may supply validated backend convex geometry while sharing
/// the public query's pose/filter bounds, witnesses and stable tie resolution.
pub(crate) fn shape_cast_geometry(
    world: &EngineWorld,
    query: &ShapeCastQuery3d,
    geometry: Option<SharedShape>,
) -> Result<Option<ShapeHit3d>, String> {
    let direction = Vector::from_array(query.direction);
    if !direction.is_finite()
        || !direction.length_squared().is_finite()
        || direction.length_squared() < 1e-12
        || !bounded(query.max_distance, 0., 100000.)
    {
        return Err(
            "3D shape cast requires nonzero finite direction and distance 0..100000".into(),
        );
    }
    let direction = direction.normalize();
    let (shape, pose, groups) = prepare_shape_query(world, &query.query)?;
    let shape = geometry.unwrap_or(shape);
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Physics3dPlugin is not installed")?;
    // Conservative swept bounds avoid expensive narrow-phase work for distant
    // bodies while retaining UUID iteration order for deterministic ties.
    let mut end_pose = pose;
    end_pose.translation += direction * query.max_distance;
    let swept_bounds = shape
        .compute_aabb(&pose)
        .merged(&shape.compute_aabb(&end_pose));
    let mut nearest: Option<ShapeHit3d> = None;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if !allows(&query.query.filter, groups, id, collider)
            || !swept_bounds.intersects(&collider.compute_aabb())
        {
            continue;
        }
        // An explicit contact query handles starts inside geometry even when the
        // cast points outwards or has zero distance. Its witnesses are in world
        // space; cast witnesses below are local and must be transformed.
        let initial = contact(
            collider.position(),
            collider.shape(),
            &pose,
            shape.as_ref(),
            0.,
        )
        .map_err(|_| "3D initial-overlap geometry is unsupported")?
        .filter(|hit| hit.dist <= 0.);
        let candidate = if let Some(hit) = initial {
            Some(ShapeHit3d {
                entity_id: id.clone(),
                distance: 0.,
                point: hit.point1.to_array(),
                query_point: hit.point2.to_array(),
                normal: hit.normal1.to_array(),
                started_overlapping: true,
            })
        } else {
            let hit = cast_shapes(
                collider.position(),
                Vector::ZERO,
                collider.shape(),
                &pose,
                direction,
                shape.as_ref(),
                ShapeCastOptions {
                    max_time_of_impact: query.max_distance,
                    target_distance: 0.,
                    stop_at_penetration: true,
                    compute_impact_geometry_on_penetration: true,
                },
            )
            .map_err(|_| "3D cast geometry is unsupported")?;
            if let Some(hit) = hit {
                if matches!(
                    hit.status,
                    ShapeCastStatus::Failed | ShapeCastStatus::OutOfIterations
                ) {
                    return Err("3D shape cast did not converge".into());
                }
                let point = collider.position().transform_point(hit.witness1);
                let query_point =
                    pose.transform_point(hit.witness2) + direction * hit.time_of_impact;
                let normal = collider.position().rotation * hit.normal1;
                Some(ShapeHit3d {
                    entity_id: id.clone(),
                    distance: hit.time_of_impact,
                    point: point.to_array(),
                    query_point: query_point.to_array(),
                    normal: normal.to_array(),
                    started_overlapping: hit.time_of_impact == 0.,
                })
            } else {
                None
            }
        };
        if let Some(hit) = candidate
            && nearest
                .as_ref()
                .is_none_or(|old| hit.distance < old.distance)
        {
            nearest = Some(hit);
        }
    }
    Ok(nearest)
}

/// Report touching or overlapping bodies in stable UUID order. A compound body
/// appears once. Touching counts as overlap; sensors require explicit opt-in.
pub fn overlap(world: &EngineWorld, query: &OverlapQuery3d) -> Result<OverlapResult3d, String> {
    if !(1..=MAX_OVERLAP_RESULTS3D).contains(&query.limit) {
        return Err("3D overlap result limit must be 1..256".into());
    }
    let (shape, pose, groups) = prepare_shape_query(world, &query.query)?;
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Physics3dPlugin is not installed")?;
    let query_bounds = shape.compute_aabb(&pose);
    let mut entity_ids = Vec::with_capacity(query.limit.min(state.links.len()));
    let mut total_matches = 0;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if !allows(&query.query.filter, groups, id, collider)
            || !query_bounds.intersects(&collider.compute_aabb())
        {
            continue;
        }
        let touching = contact(
            collider.position(),
            collider.shape(),
            &pose,
            shape.as_ref(),
            0.,
        )
        .map_err(|_| "3D overlap geometry is unsupported")?
        .is_some_and(|hit| hit.dist <= 0.);
        if touching {
            total_matches += 1;
            if entity_ids.len() < query.limit {
                entity_ids.push(id.clone());
            }
        }
    }
    Ok(OverlapResult3d {
        truncated: total_matches > entity_ids.len(),
        entity_ids,
        total_matches,
    })
}

/// Backwards-compatible camera sweep. Unknown exclusions retain the historical
/// no-op behavior; new typed query APIs reject them to catch authoring mistakes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SphereHit {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
pub fn sphere_cast(
    world: &EngineWorld,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
    radius: f32,
    excluded_ids: &[String],
) -> Result<Option<SphereHit>, String> {
    if excluded_ids.len() > MAX_QUERY_EXCLUSIONS3D {
        return Err("Sphere cast supports at most 64 exclusions".into());
    }
    let query = ShapeCastQuery3d {
        query: ShapeQuery3d {
            shape: ConvexShape3d::Sphere { radius },
            position: origin,
            filter: QueryFilter3d {
                excluded_entities: excluded_ids
                    .iter()
                    .filter(|id| world.contains(id))
                    .cloned()
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        },
        direction,
        max_distance,
    };
    Ok(shape_cast(world, &query)?.map(|hit| SphereHit {
        entity_id: hit.entity_id,
        distance: hit.distance,
        point: hit.point,
        normal: hit.normal,
    }))
}
