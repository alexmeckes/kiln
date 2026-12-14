//! Bounded, read-only queries over completed collider poses. No pipeline update,
//! broad-phase rebuild or solver snapshot copy is needed to inspect geometry.
use crate::{ConvexShape2d, geometry, state::PhysicsState, types::bounded};
use engine_core::EngineWorld;
use rapier2d::parry::bounding_volume::BoundingVolume;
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
    let prepared = prepare_ray(world, query)?;
    let mut best_toi = query.max_distance;
    let mut nearest: Option<(&str, rapier2d::parry::query::RayIntersection)> = None;
    for (id, link) in &prepared.state.links {
        if !link.enabled {
            continue;
        }
        let collider = &prepared.state.world.colliders[link.collider];
        if (!query.include_sensors && collider.is_sensor())
            || (!query.excluded_entities.is_empty() && query.excluded_entities.contains(id))
            || !prepared.groups.test(collider.collision_groups())
        {
            continue;
        }
        let aabb = collider.compute_aabb();
        if !ray_may_hit_aabb(&prepared.ray, prepared.inv_dir, &aabb, best_toi) {
            continue;
        }
        if let Some(hit) = collider.shape().cast_ray_and_get_normal(
            collider.position(),
            &prepared.ray,
            best_toi,
            true,
        ) && nearest
            .as_ref()
            .is_none_or(|(_, old)| hit.time_of_impact < old.time_of_impact)
        {
            best_toi = hit.time_of_impact;
            nearest = Some((id.as_str(), hit));
            if best_toi == 0.0 {
                break;
            }
        }
    }
    Ok(nearest.map(|(id, hit)| RayHit2d {
        entity_id: id.to_owned(),
        distance: hit.time_of_impact,
        point: (prepared.ray.origin + prepared.ray.dir * hit.time_of_impact).to_array(),
        normal: hit.normal.to_array(),
    }))
}

/// Test whether any completed collider blocks the ray. Shares the exact filters,
/// solid-origin behavior and geometry predicate with `ray_cast`, but stops at
/// the first hit. It neither selects a nearest collider nor allocates a receipt.
pub fn ray_intersects(world: &EngineWorld, query: &RayQuery2d) -> Result<bool, String> {
    let prepared = prepare_ray(world, query)?;
    for (id, link) in &prepared.state.links {
        if !link.enabled {
            continue;
        }
        let collider = &prepared.state.world.colliders[link.collider];
        if (!query.include_sensors && collider.is_sensor())
            || (!query.excluded_entities.is_empty() && query.excluded_entities.contains(id))
            || !prepared.groups.test(collider.collision_groups())
        {
            continue;
        }
        let aabb = collider.compute_aabb();
        if !ray_may_hit_aabb(&prepared.ray, prepared.inv_dir, &aabb, query.max_distance) {
            continue;
        }
        if collider
            .shape()
            .cast_ray(collider.position(), &prepared.ray, query.max_distance, true)
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct PreparedRay<'a> {
    state: &'a PhysicsState,
    ray: Ray,
    inv_dir: [f32; 2],
    groups: InteractionGroups,
}

// Use completed collider poses directly: queries also work after zero-time edits,
// before another solver step or broad-phase update.
fn prepare_ray<'a>(world: &'a EngineWorld, query: &RayQuery2d) -> Result<PreparedRay<'a>, String> {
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
    let dir = direction.normalize();
    let ray = Ray::new(origin, dir);
    let inv_dir = [1.0 / dir.x, 1.0 / dir.y];
    let groups = InteractionGroups::new(
        Group::from_bits_retain(query.memberships),
        Group::from_bits_retain(query.filter),
        InteractionTestMode::And,
    );
    Ok(PreparedRay {
        state,
        ray,
        inv_dir,
        groups,
    })
}

fn ray_may_hit_aabb(ray: &Ray, inv_dir: [f32; 2], aabb: &Aabb, max_toi: f32) -> bool {
    let extent = aabb
        .mins
        .abs()
        .max(aabb.maxs.abs())
        .max_element()
        .max(ray.origin.abs().max_element())
        .max(1.0);
    let pad = extent * 1e-4;
    let min_x = aabb.mins.x - pad;
    let max_x = aabb.maxs.x + pad;
    let min_y = aabb.mins.y - pad;
    let max_y = aabb.maxs.y + pad;

    let mut tmin = 0.0_f32;
    let mut tmax = max_toi;

    if ray.dir.x == 0.0 || !inv_dir[0].is_finite() {
        if ray.origin.x < min_x || ray.origin.x > max_x {
            return false;
        }
    } else {
        let t0 = (min_x - ray.origin.x) * inv_dir[0];
        let t1 = (max_x - ray.origin.x) * inv_dir[0];
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return false;
        }
    }

    if ray.dir.y == 0.0 || !inv_dir[1].is_finite() {
        if ray.origin.y < min_y || ray.origin.y > max_y {
            return false;
        }
    } else {
        let t0 = (min_y - ray.origin.y) * inv_dir[1];
        let t1 = (max_y - ray.origin.y) * inv_dir[1];
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return false;
        }
    }

    tmin <= max_toi && tmax >= 0.0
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
        && (filter.excluded_entities.is_empty()
            || !filter
                .excluded_entities
                .iter()
                .any(|excluded| excluded == id))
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
    let start_bounds = shape.compute_aabb(&pose);
    let start_bounds_padded = start_bounds.loosened(1e-4);
    let mut best_toi = query.max_distance;
    let mut end_pose = pose;
    end_pose.translation += direction * best_toi;
    let mut swept_bounds = start_bounds
        .merged(&shape.compute_aabb(&end_pose))
        .loosened(1e-4);
    struct BorrowedHit<'a> {
        entity_id: &'a str,
        distance: f32,
        point: [f32; 2],
        query_point: [f32; 2],
        normal: [f32; 2],
        started_overlapping: bool,
    }
    let mut nearest: Option<BorrowedHit<'_>> = None;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if !allows(&query.query.filter, groups, id, collider) {
            continue;
        }
        let collider_aabb = collider.compute_aabb();
        if !swept_bounds.intersects(&collider_aabb) {
            continue;
        }
        // An explicit contact query handles starts inside geometry even when the
        // cast points outwards or has zero distance. Its witnesses are in world
        // space; cast witnesses below are local and must be transformed.
        let initial = if start_bounds_padded.intersects(&collider_aabb) {
            contact(
                collider.position(),
                collider.shape(),
                &pose,
                shape.as_ref(),
                0.,
            )
            .map_err(|_| "2D initial-overlap geometry is unsupported")?
            .filter(|hit| hit.dist <= 0.)
        } else {
            None
        };
        let candidate = if let Some(hit) = initial {
            Some(BorrowedHit {
                entity_id: id.as_str(),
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
                    max_time_of_impact: best_toi,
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
                Some(BorrowedHit {
                    entity_id: id.as_str(),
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
            best_toi = hit.distance;
            nearest = Some(hit);
            if best_toi == 0. {
                break;
            }
            end_pose = pose;
            end_pose.translation += direction * best_toi;
            swept_bounds = start_bounds
                .merged(&shape.compute_aabb(&end_pose))
                .loosened(1e-4);
        }
    }
    Ok(nearest.map(|hit| ShapeHit2d {
        entity_id: hit.entity_id.to_owned(),
        distance: hit.distance,
        point: hit.point,
        query_point: hit.query_point,
        normal: hit.normal,
        started_overlapping: hit.started_overlapping,
    }))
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
    let query_bounds = shape.compute_aabb(&pose).loosened(1e-4);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BodyKind2d, COLLIDER2D, Collider2d, Physics2dPlugin, RIGID_BODY2D, RigidBody2d};
    use engine_core::{EngineBuilder, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn box_entity(position: [f32; 3], scale: [f32; 3]) -> EntityDef {
        EntityDef {
            label: "Box".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: position,
                        rotation: [0., 0., 0., 1.],
                        scale,
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Fixed,
                        ..Default::default()
                    }),
                ),
                (COLLIDER2D.into(), json!(Collider2d::default())),
            ]),
        }
    }

    #[test]
    fn ray_cast_preserves_uuid_tie_breaking_shrinking_toi_and_grazing_boundaries() {
        let id_a = "00000000-0000-4000-8000-000000000001";
        let id_b = "00000000-0000-4000-8000-000000000002";
        let id_c = "00000000-0000-4000-8000-000000000003";
        let scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000000".into(),
            label: "Ray tie-break test".into(),
            entities: BTreeMap::from([
                // A and B overlap at x = 5..6, so a ray from origin ties at distance 5.
                (id_a.into(), box_entity([5.5, 0., 0.], [1., 1., 1.])),
                (id_b.into(), box_entity([5.5, 0., 0.], [1., 1., 1.])),
                // C is closer at x = 2..3 (larger UUID, smaller distance).
                (id_c.into(), box_entity([2.5, 0., 0.], [1., 1., 1.])),
            ]),
        };

        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let engine = builder.build(scene, 7).unwrap();

        // C wins despite larger UUID because its TOI (2.0) < A/B TOI (5.0).
        let q = RayQuery2d {
            origin: [0., 0.],
            direction: [1., 0.],
            max_distance: 10.,
            ..Default::default()
        };
        let hit = ray_cast(engine.world(), &q).unwrap().unwrap();
        assert_eq!(hit.entity_id, id_c);
        assert_eq!(hit.distance, 2.);

        // Excluding C: A and B tie at distance 5.0; A wins by UUID order.
        let q_tie = RayQuery2d {
            excluded_entities: vec![id_c.into()],
            ..q.clone()
        };
        let hit = ray_cast(engine.world(), &q_tie).unwrap().unwrap();
        assert_eq!(hit.entity_id, id_a);
        assert_eq!(hit.distance, 5.);

        // Origin inside A and B: distance 0 tie resolves to A and exits early.
        let q_inside = RayQuery2d {
            origin: [5.5, 0.],
            ..q.clone()
        };
        let hit = ray_cast(engine.world(), &q_inside).unwrap().unwrap();
        assert_eq!(hit.entity_id, id_a);
        assert_eq!(hit.distance, 0.);

        // Exact boundary distance (max_distance == 2.0) and exact grazing top edge (y == 0.5).
        let q_exact = RayQuery2d {
            origin: [0., 0.5],
            max_distance: 2.,
            ..q.clone()
        };
        let hit = ray_cast(engine.world(), &q_exact).unwrap().unwrap();
        assert_eq!(hit.entity_id, id_c);
        assert_eq!(hit.distance, 2.);
        assert!(ray_intersects(engine.world(), &q_exact).unwrap());
    }
}
