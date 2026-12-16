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
/// Minimum batch size before 2D spatial queries fan out across the persistent worker pool.
pub const PARALLEL_QUERY_THRESHOLD2D: usize = 16;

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

struct QueryCollider2d<'a> {
    id: &'a str,
    collider: &'a Collider,
    aabb: Aabb,
    groups: InteractionGroups,
    is_sensor: bool,
}

/// Immutable, UUID-ordered flat view of enabled 2D colliders with precomputed AABBs.
pub struct QueryScene2d<'a> {
    colliders: Vec<QueryCollider2d<'a>>,
}

impl<'a> QueryScene2d<'a> {
    pub fn from_world(world: &'a EngineWorld) -> Result<Self, String> {
        let state = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
        let mut colliders = Vec::with_capacity(state.links.len());
        for (id, link) in &state.links {
            if !link.enabled {
                continue;
            }
            let collider = &state.world.colliders[link.collider];
            colliders.push(QueryCollider2d {
                id: id.as_str(),
                collider,
                aabb: collider.compute_aabb(),
                groups: collider.collision_groups(),
                is_sensor: collider.is_sensor(),
            });
        }
        Ok(Self { colliders })
    }

    pub fn len(&self) -> usize {
        self.colliders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.colliders.is_empty()
    }

    fn allows_entry(
        filter: &QueryFilter2d,
        groups: InteractionGroups,
        entry: &QueryCollider2d<'_>,
    ) -> bool {
        (filter.include_sensors || !entry.is_sensor)
            && (filter.excluded_entities.is_empty()
                || !filter
                    .excluded_entities
                    .iter()
                    .any(|excluded| excluded == entry.id))
            && groups.test(entry.groups)
    }

    fn prepare_ray_params(
        query: &RayQuery2d,
    ) -> Result<(Ray, [f32; 2], InteractionGroups), String> {
        let origin = Vector::from_array(query.origin);
        let direction = Vector::from_array(query.direction);
        if !origin.is_finite()
            || origin.abs().max_element() > 100000.
            || !direction.is_finite()
            || !direction.length_squared().is_finite()
            || direction.length_squared() < 1e-12
            || !bounded(query.max_distance, 0., 100000.)
            || query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
        {
            return Err(
                "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions"
                    .into(),
            );
        }
        let dir = direction.normalize();
        let ray = Ray::new(origin, dir);
        let inv_dir = [1.0 / dir.x, 1.0 / dir.y];
        let groups = InteractionGroups::new(
            Group::from_bits_retain(query.memberships),
            Group::from_bits_retain(query.filter),
            InteractionTestMode::And,
        );
        Ok((ray, inv_dir, groups))
    }

    fn prepare_shape_params(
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
        {
            return Err(
                "2D shape queries require world position within +/-100000, rotation within +/-TAU and at most64 existing entity exclusions"
                    .into(),
            );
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

    fn ray_cast_unchecked(&self, query: &RayQuery2d) -> Result<Option<RayHit2d>, String> {
        let (ray, inv_dir, groups) = Self::prepare_ray_params(query)?;
        let mut best_toi = query.max_distance;
        let mut nearest: Option<(&str, rapier2d::parry::query::RayIntersection)> = None;
        for entry in &self.colliders {
            if (!query.include_sensors && entry.is_sensor)
                || (!query.excluded_entities.is_empty()
                    && query.excluded_entities.iter().any(|ex| ex == entry.id))
                || !groups.test(entry.groups)
            {
                continue;
            }
            if !ray_may_hit_aabb(&ray, inv_dir, &entry.aabb, best_toi) {
                continue;
            }
            if let Some(hit) = entry.collider.shape().cast_ray_and_get_normal(
                entry.collider.position(),
                &ray,
                best_toi,
                true,
            ) && nearest
                .as_ref()
                .is_none_or(|(_, old)| hit.time_of_impact < old.time_of_impact)
            {
                best_toi = hit.time_of_impact;
                nearest = Some((entry.id, hit));
                if best_toi == 0.0 {
                    break;
                }
            }
        }
        Ok(nearest.map(|(id, hit)| RayHit2d {
            entity_id: id.to_owned(),
            distance: hit.time_of_impact,
            point: (ray.origin + ray.dir * hit.time_of_impact).to_array(),
            normal: hit.normal.to_array(),
        }))
    }

    fn ray_intersects_unchecked(&self, query: &RayQuery2d) -> Result<bool, String> {
        let (ray, inv_dir, groups) = Self::prepare_ray_params(query)?;
        for entry in &self.colliders {
            if (!query.include_sensors && entry.is_sensor)
                || (!query.excluded_entities.is_empty()
                    && query.excluded_entities.iter().any(|ex| ex == entry.id))
                || !groups.test(entry.groups)
            {
                continue;
            }
            if !ray_may_hit_aabb(&ray, inv_dir, &entry.aabb, query.max_distance) {
                continue;
            }
            if entry
                .collider
                .shape()
                .cast_ray(entry.collider.position(), &ray, query.max_distance, true)
                .is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn shape_cast_unchecked(&self, query: &ShapeCastQuery2d) -> Result<Option<ShapeHit2d>, String> {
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
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query)?;
        let start_bounds = shape.compute_aabb(&pose);
        let start_bounds_padded = start_bounds.loosened(1e-4);
        let mut best_toi = query.max_distance;
        let mut end_pose = pose;
        end_pose.translation += direction * best_toi;
        let mut swept_bounds = start_bounds
            .merged(&shape.compute_aabb(&end_pose))
            .loosened(1e-4);
        struct BorrowedHit<'b> {
            entity_id: &'b str,
            distance: f32,
            point: [f32; 2],
            query_point: [f32; 2],
            normal: [f32; 2],
            started_overlapping: bool,
        }
        let mut nearest: Option<BorrowedHit<'_>> = None;
        for entry in &self.colliders {
            if !Self::allows_entry(&query.query.filter, groups, entry) {
                continue;
            }
            let collider_aabb = entry.aabb;
            if !swept_bounds.intersects(&collider_aabb) {
                continue;
            }
            let initial = if start_bounds_padded.intersects(&collider_aabb) {
                contact(
                    entry.collider.position(),
                    entry.collider.shape(),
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
                    entity_id: entry.id,
                    distance: 0.,
                    point: hit.point1.to_array(),
                    query_point: hit.point2.to_array(),
                    normal: hit.normal1.to_array(),
                    started_overlapping: true,
                })
            } else {
                let hit = cast_shapes(
                    entry.collider.position(),
                    Vector::ZERO,
                    entry.collider.shape(),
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
                    let point = entry.collider.position().transform_point(hit.witness1);
                    let query_point =
                        pose.transform_point(hit.witness2) + direction * hit.time_of_impact;
                    let normal = entry.collider.position().rotation * hit.normal1;
                    Some(BorrowedHit {
                        entity_id: entry.id,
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

    fn overlap_unchecked(&self, query: &OverlapQuery2d) -> Result<OverlapResult2d, String> {
        if !(1..=MAX_OVERLAP_RESULTS2D).contains(&query.limit) {
            return Err("2D overlap result limit must be 1..256".into());
        }
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query)?;
        let query_bounds = shape.compute_aabb(&pose).loosened(1e-4);
        let mut entity_ids = Vec::with_capacity(query.limit.min(self.colliders.len()));
        let mut total_matches = 0;
        for entry in &self.colliders {
            if !Self::allows_entry(&query.query.filter, groups, entry)
                || !query_bounds.intersects(&entry.aabb)
            {
                continue;
            }
            let touching = contact(
                entry.collider.position(),
                entry.collider.shape(),
                &pose,
                shape.as_ref(),
                0.,
            )
            .map_err(|_| "2D overlap geometry is unsupported")?
            .is_some_and(|hit| hit.dist <= 0.);
            if touching {
                total_matches += 1;
                if entity_ids.len() < query.limit {
                    entity_ids.push(entry.id.to_owned());
                }
            }
        }
        Ok(OverlapResult2d {
            truncated: total_matches > entity_ids.len(),
            entity_ids,
            total_matches,
        })
    }

    pub fn ray_cast_batch(
        &self,
        world: &EngineWorld,
        requests: &[RayQuery2d],
    ) -> Result<Vec<Option<RayHit2d>>, String> {
        for query in requests {
            if query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
                || query.excluded_entities.iter().any(|id| !world.contains(id))
            {
                return Err(
                    "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD2D {
            return requests
                .iter()
                .map(|query| self.ray_cast_unchecked(query))
                .collect();
        }
        let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
        crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
            self.ray_cast_unchecked(&requests[idx])
        })
    }

    pub fn ray_intersects_batch(
        &self,
        world: &EngineWorld,
        requests: &[RayQuery2d],
    ) -> Result<Vec<bool>, String> {
        for query in requests {
            if query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
                || query.excluded_entities.iter().any(|id| !world.contains(id))
            {
                return Err(
                    "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD2D {
            return requests
                .iter()
                .map(|query| self.ray_intersects_unchecked(query))
                .collect();
        }
        let mut results = vec![false; requests.len()];
        let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
        crate::parallel::try_for_each_chunk_mut(&mut results, min_chunk, |base, chunk| {
            for (offset, slot) in chunk.iter_mut().enumerate() {
                *slot = self.ray_intersects_unchecked(&requests[base + offset])?;
            }
            Ok::<(), String>(())
        })?;
        Ok(results)
    }

    pub fn shape_cast_batch(
        &self,
        world: &EngineWorld,
        requests: &[ShapeCastQuery2d],
    ) -> Result<Vec<Option<ShapeHit2d>>, String> {
        for query in requests {
            if query.query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
                || query
                    .query
                    .filter
                    .excluded_entities
                    .iter()
                    .any(|id| !world.contains(id))
            {
                return Err(
                    "2D shape queries require world position within +/-100000, rotation within +/-TAU and at most64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD2D {
            return requests
                .iter()
                .map(|query| self.shape_cast_unchecked(query))
                .collect();
        }
        let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
        crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
            self.shape_cast_unchecked(&requests[idx])
        })
    }

    pub fn overlap_batch(
        &self,
        world: &EngineWorld,
        requests: &[OverlapQuery2d],
    ) -> Result<Vec<OverlapResult2d>, String> {
        for query in requests {
            if query.query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
                || query
                    .query
                    .filter
                    .excluded_entities
                    .iter()
                    .any(|id| !world.contains(id))
            {
                return Err(
                    "2D shape queries require world position within +/-100000, rotation within +/-TAU and at most64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD2D {
            return requests
                .iter()
                .map(|query| self.overlap_unchecked(query))
                .collect();
        }
        let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
        crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
            self.overlap_unchecked(&requests[idx])
        })
    }
}

/// Deterministic batch nearest-hit 2D ray casts. Fans out across the persistent worker pool
/// when `requests.len() >= 16` with bit-exact parity to sequential `ray_cast`.
pub fn ray_cast_batch(
    world: &EngineWorld,
    requests: &[RayQuery2d],
) -> Result<Vec<Option<RayHit2d>>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene2d::from_world(world)?;
    scene.ray_cast_batch(world, requests)
}

/// Deterministic batch boolean 2D ray intersection tests.
pub fn ray_intersects_batch(
    world: &EngineWorld,
    requests: &[RayQuery2d],
) -> Result<Vec<bool>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene2d::from_world(world)?;
    scene.ray_intersects_batch(world, requests)
}

/// Deterministic batch 2D convex shape casts.
pub fn shape_cast_batch(
    world: &EngineWorld,
    requests: &[ShapeCastQuery2d],
) -> Result<Vec<Option<ShapeHit2d>>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene2d::from_world(world)?;
    scene.shape_cast_batch(world, requests)
}

/// Deterministic batch 2D overlap queries.
pub fn overlap_batch(
    world: &EngineWorld,
    requests: &[OverlapQuery2d],
) -> Result<Vec<OverlapResult2d>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene2d::from_world(world)?;
    scene.overlap_batch(world, requests)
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

    #[test]
    fn parallel_batch_2d_queries_match_sequential_bit_exact() {
        let count = 96usize;
        let ids: Vec<String> = (0..count)
            .map(|i| format!("d1000000-0000-4000-8000-{i:012}"))
            .collect();
        let mut entities = BTreeMap::new();
        for (i, id) in ids.iter().enumerate() {
            let x = (i % 12) as f32 * 2.5;
            let y = (i / 12) as f32 * 2.5;
            let mut def = box_entity([x, y, 0.], [1.2, 1.2, 1.]);
            if i % 7 == 0 {
                def.components.insert(
                    COLLIDER2D.into(),
                    json!(Collider2d {
                        sensor: true,
                        ..Default::default()
                    }),
                );
            }
            entities.insert(id.clone(), def);
        }
        let scene = Scene {
            schema_version: 1,
            id: "d1000000-0000-4000-9000-000000000000".into(),
            label: "Parallel 2D batch query parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let engine = builder.build(scene, 7).unwrap();
        let world = engine.world();

        let ray_queries: Vec<RayQuery2d> = (0..64)
            .map(|i| {
                let target = i % count;
                let x = (target % 12) as f32 * 2.5;
                let y = (target / 12) as f32 * 2.5;
                RayQuery2d {
                    origin: [x, y + 6.],
                    direction: [0., -1.],
                    max_distance: 20.,
                    include_sensors: i % 5 == 0,
                    excluded_entities: if i % 9 == 0 {
                        vec![ids[target].clone()]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                }
            })
            .collect();

        let seq_rays: Vec<_> = ray_queries
            .iter()
            .map(|q| ray_cast(world, q).unwrap())
            .collect();
        let par_rays = ray_cast_batch(world, &ray_queries).unwrap();
        for (s, p) in seq_rays.iter().zip(&par_rays) {
            assert_eq!(s, p);
            if let (Some(sh), Some(ph)) = (s, p) {
                assert_eq!(sh.distance.to_bits(), ph.distance.to_bits());
                assert_eq!(sh.point.map(f32::to_bits), ph.point.map(f32::to_bits));
                assert_eq!(sh.normal.map(f32::to_bits), ph.normal.map(f32::to_bits));
            }
        }

        let seq_hits: Vec<bool> = ray_queries
            .iter()
            .map(|q| ray_intersects(world, q).unwrap())
            .collect();
        let par_hits = ray_intersects_batch(world, &ray_queries).unwrap();
        assert_eq!(seq_hits, par_hits);

        let shape_queries: Vec<ShapeCastQuery2d> = (0..48)
            .map(|i| {
                let target = i % count;
                let x = (target % 12) as f32 * 2.5;
                let y = (target / 12) as f32 * 2.5;
                ShapeCastQuery2d {
                    query: ShapeQuery2d {
                        shape: ConvexShape2d::Circle { diameter: 0.5 },
                        position: [x, y + 6.],
                        ..Default::default()
                    },
                    direction: [0., -1.],
                    max_distance: 20.,
                }
            })
            .collect();
        let seq_casts: Vec<_> = shape_queries
            .iter()
            .map(|q| shape_cast(world, q).unwrap())
            .collect();
        let par_casts = shape_cast_batch(world, &shape_queries).unwrap();
        assert_eq!(seq_casts, par_casts);

        let overlap_queries: Vec<OverlapQuery2d> = (0..48)
            .map(|i| {
                let target = i % count;
                let x = (target % 12) as f32 * 2.5;
                let y = (target / 12) as f32 * 2.5;
                OverlapQuery2d {
                    query: ShapeQuery2d {
                        shape: ConvexShape2d::Circle { diameter: 2.0 },
                        position: [x, y],
                        ..Default::default()
                    },
                    limit: 16,
                }
            })
            .collect();
        let seq_overlaps: Vec<_> = overlap_queries
            .iter()
            .map(|q| overlap(world, q).unwrap())
            .collect();
        let par_overlaps = overlap_batch(world, &overlap_queries).unwrap();
        assert_eq!(seq_overlaps, par_overlaps);
    }
}
