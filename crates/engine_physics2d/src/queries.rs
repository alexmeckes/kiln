//! Bounded, read-only queries over completed collider poses. No pipeline update,
//! broad-phase rebuild or solver snapshot copy is needed to inspect geometry.
use crate::{ConvexShape2d, geometry, state::PhysicsState, types::bounded};
use engine_core::EngineWorld;
use rapier2d::parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact};
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};

pub const MAX_QUERY_EXCLUSIONS2D: usize = 64;
pub const MAX_OVERLAP_RESULTS2D: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct QueryFilter2d {
    pub include_sensors: bool,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}
impl Default for QueryFilter2d {
    fn default() -> Self {
        Self {
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![],
        }
    }
}

/// Explicit convex geometry in world meters, with a fixed Z rotation in radians.
/// Query shape dimensions do not depend on any entity transform or renderer.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ShapeQuery2d {
    pub shape: ConvexShape2d,
    pub position: [f32; 2],
    pub rotation: f32,
    pub filter: QueryFilter2d,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ShapeCastQuery2d {
    pub query: ShapeQuery2d,
    pub direction: [f32; 2],
    pub max_distance: f32,
}
impl Default for ShapeCastQuery2d {
    fn default() -> Self {
        Self {
            query: ShapeQuery2d::default(),
            direction: [0., -1.],
            max_distance: 1000.,
        }
    }
}

/// World-space contact. Normal points out of the hit collider, and point is on
/// that collider. Query point is on the moving shape at impact. Initial overlap
/// (including touching) returns zero distance even when moving away.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShapeHit2d {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 2],
    pub query_point: [f32; 2],
    pub normal: [f32; 2],
    pub started_overlapping: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct OverlapQuery2d {
    pub query: ShapeQuery2d,
    pub limit: usize,
}
impl Default for OverlapQuery2d {
    fn default() -> Self {
        Self {
            query: ShapeQuery2d::default(),
            limit: 64,
        }
    }
}

/// Stable UUID order, one result per body even when several compound parts
/// overlap. The caller can distinguish a truncated list from all matches.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OverlapResult2d {
    pub entity_ids: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RayQuery2d {
    pub origin: [f32; 2],
    pub direction: [f32; 2],
    pub max_distance: f32,
    pub include_sensors: bool,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}
impl Default for RayQuery2d {
    fn default() -> Self {
        Self {
            origin: [0.; 2],
            direction: [0., -1.],
            max_distance: 1000.,
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![],
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RayHit2d {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 2],
    pub normal: [f32; 2],
}
/// Query completed physics geometry (also available at startup). No solver state
/// is changed. Nearest ties resolve by entity UUID; distances are world meters.
/// Origins inside solid geometry return distance zero. At most2048 colliders.
pub fn ray_cast(world: &EngineWorld, query: &RayQuery2d) -> Result<Option<RayHit2d>, String> {
    let hits = ray_hits(world, query)?;
    let origin = Vector::from_array(query.origin);
    let direction = Vector::from_array(query.direction).normalize();
    let mut nearest: Option<RayHit2d> = None;
    for (id, hit) in hits {
        if nearest
            .as_ref()
            .is_none_or(|old| hit.time_of_impact < old.distance)
        {
            nearest = Some(RayHit2d {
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
/// solid-origin behavior and geometry predicate with `ray_cast`, but stops at
/// the first hit. It neither selects a nearest collider nor allocates a receipt.
pub fn ray_intersects(world: &EngineWorld, query: &RayQuery2d) -> Result<bool, String> {
    Ok(ray_hits(world, query)?.next().is_some())
}

// Lazy traversal lets boolean and nearest queries share admission and filtering.
// Use completed collider poses directly: queries also work after zero-time edits,
// before another solver step or broad-phase update.
fn ray_hits<'a>(
    world: &'a EngineWorld,
    query: &'a RayQuery2d,
) -> Result<impl Iterator<Item = (&'a str, rapier2d::parry::query::RayIntersection)> + 'a, String> {
    let origin = Vector::from_array(query.origin);
    let direction = Vector::from_array(query.direction);
    if !origin.is_finite()
        || origin.abs().max_element() > 100000.
        || !direction.is_finite()
        || !direction.length_squared().is_finite()
        || direction.length_squared() < 1e-12
        || !bounded(query.max_distance, 0., 100000.)
        || query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
        || query.excluded_entities.iter().any(|id| !world.contains(id))
    {
        return Err("2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions".into());
    }
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Physics2dPlugin is not installed")?;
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
    query: &ShapeQuery2d,
) -> Result<(SharedShape, Pose, InteractionGroups), String> {
    if !query
        .position
        .iter()
        .all(|v| bounded(*v, -100000., 100000.))
        || !bounded(
            query.rotation,
            -std::f32::consts::TAU,
            std::f32::consts::TAU,
        )
        || query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
        || query
            .filter
            .excluded_entities
            .iter()
            .any(|id| !world.contains(id))
    {
        return Err("2D shape queries require world position within +/-100000, rotation within +/-TAU and at most64 existing entity exclusions".into());
    }
    let shape = geometry::convex_shape(&query.shape, 1.)?;
    let pose = geometry::planar_pose(query.position, query.rotation);
    let groups = InteractionGroups::new(
        Group::from_bits_retain(query.filter.memberships),
        Group::from_bits_retain(query.filter.filter),
        InteractionTestMode::And,
    );
    Ok((shape, pose, groups))
}

fn allows(
    filter: &QueryFilter2d,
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
    query: &ShapeCastQuery2d,
) -> Result<Option<ShapeHit2d>, String> {
    let direction = Vector::from_array(query.direction);
    if !direction.is_finite()
        || !direction.length_squared().is_finite()
        || direction.length_squared() < 1e-12
        || !bounded(query.max_distance, 0., 100000.)
    {
        return Err(
            "2D shape cast requires nonzero finite direction and distance 0..100000".into(),
        );
    }
    let direction = direction.normalize();
    let (shape, pose, groups) = prepare_shape_query(world, &query.query)?;
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Physics2dPlugin is not installed")?;
    let mut nearest: Option<ShapeHit2d> = None;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if !allows(&query.query.filter, groups, id, collider) {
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
        .map_err(|_| "2D initial-overlap geometry is unsupported")?
        .filter(|hit| hit.dist <= 0.);
        let candidate = if let Some(hit) = initial {
            Some(ShapeHit2d {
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
            .map_err(|_| "2D cast geometry is unsupported")?;
            if let Some(hit) = hit {
                if matches!(
                    hit.status,
                    ShapeCastStatus::Failed | ShapeCastStatus::OutOfIterations
                ) {
                    return Err("2D shape cast did not converge".into());
                }
                let point = collider.position().transform_point(hit.witness1);
                let query_point =
                    pose.transform_point(hit.witness2) + direction * hit.time_of_impact;
                let normal = collider.position().rotation * hit.normal1;
                Some(ShapeHit2d {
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
/// appears once. Filtering is geometric, including one-way platforms and tiles;
/// character-motor one-way policy never changes query geometry.
pub fn overlap(world: &EngineWorld, query: &OverlapQuery2d) -> Result<OverlapResult2d, String> {
    if !(1..=MAX_OVERLAP_RESULTS2D).contains(&query.limit) {
        return Err("2D overlap result limit must be 1..256".into());
    }
    let (shape, pose, groups) = prepare_shape_query(world, &query.query)?;
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Physics2dPlugin is not installed")?;
    let mut entity_ids = Vec::with_capacity(query.limit.min(state.links.len()));
    let mut total_matches = 0;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if !allows(&query.query.filter, groups, id, collider) {
            continue;
        }
        let touching = contact(
            collider.position(),
            collider.shape(),
            &pose,
            shape.as_ref(),
            0.,
        )
        .map_err(|_| "2D overlap geometry is unsupported")?
        .is_some_and(|hit| hit.dist <= 0.);
        if touching {
            total_matches += 1;
            if entity_ids.len() < query.limit {
                entity_ids.push(id.clone());
            }
        }
    }
    Ok(OverlapResult2d {
        truncated: total_matches > entity_ids.len(),
        entity_ids,
        total_matches,
    })
}
