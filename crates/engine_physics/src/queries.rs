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
/// Conservative padded AABB ray test guarding against grazing-ray ULP error,
/// exact `t == max_toi` boundaries, and subnormal `1.0 / dir` overflow.
fn ray_may_hit_aabb(ray: &Ray, inv_dir: Vector, aabb: Aabb, max_toi: f32) -> bool {
    let scale = aabb.mins.abs().max(aabb.maxs.abs()).max_element().max(1.0);
    let pad = scale * 1e-4;
    let mins = aabb.mins - Vector::splat(pad);
    let maxs = aabb.maxs + Vector::splat(pad);
    let mut tmin = 0.0_f32;
    let mut tmax = max_toi + pad;
    for axis in 0..3 {
        let dir = ray.dir[axis];
        let inv = inv_dir[axis];
        let origin = ray.origin[axis];
        if dir == 0.0 || !inv.is_finite() {
            if origin < mins[axis] || origin > maxs[axis] {
                return false;
            }
        } else {
            let mut t1 = (mins[axis] - origin) * inv;
            let mut t2 = (maxs[axis] - origin) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return false;
            }
        }
    }
    true
}

/// Query completed physics geometry (also available at startup). No solver state
/// is changed. Nearest ties resolve by entity UUID; distances are world meters.
/// Origins inside solid geometry return distance zero. At most2048 colliders.
pub fn filtered_ray_cast(
    world: &EngineWorld,
    query: &RayQuery3d,
) -> Result<Option<RayHit3d>, String> {
    let (state, ray, inv_dir, groups) = prepare_ray_query(world, query)?;
    let mut best_toi = query.max_distance;
    let mut nearest: Option<(&str, rapier3d::parry::query::RayIntersection)> = None;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if (!query.include_sensors && collider.is_sensor())
            || (!query.excluded_entities.is_empty() && query.excluded_entities.contains(id))
            || !groups.test(collider.collision_groups())
        {
            continue;
        }
        if !ray_may_hit_aabb(&ray, inv_dir, collider.compute_aabb(), best_toi) {
            continue;
        }
        if let Some(hit) =
            collider
                .shape()
                .cast_ray_and_get_normal(collider.position(), &ray, best_toi, true)
            && nearest
                .as_ref()
                .is_none_or(|(_, old)| hit.time_of_impact < old.time_of_impact)
        {
            best_toi = hit.time_of_impact;
            nearest = Some((id.as_str(), hit));
            if best_toi == 0. {
                break;
            }
        }
    }
    Ok(nearest.map(|(id, hit)| RayHit3d {
        entity_id: id.to_owned(),
        distance: hit.time_of_impact,
        point: (ray.origin + ray.dir * hit.time_of_impact).to_array(),
        normal: hit.normal.to_array(),
    }))
}

/// Test whether any completed collider blocks the ray. Shares the exact filters,
/// solid-origin behavior and geometry predicate with `filtered_ray_cast`, but stops at
/// the first hit. It neither selects a nearest collider nor allocates a receipt.
pub fn ray_intersects(world: &EngineWorld, query: &RayQuery3d) -> Result<bool, String> {
    let (state, ray, inv_dir, groups) = prepare_ray_query(world, query)?;
    for (id, link) in &state.links {
        if !link.enabled {
            continue;
        }
        let collider = &state.world.colliders[link.collider];
        if (!query.include_sensors && collider.is_sensor())
            || (!query.excluded_entities.is_empty() && query.excluded_entities.contains(id))
            || !groups.test(collider.collision_groups())
        {
            continue;
        }
        if !ray_may_hit_aabb(&ray, inv_dir, collider.compute_aabb(), query.max_distance) {
            continue;
        }
        if collider
            .shape()
            .cast_ray(collider.position(), &ray, query.max_distance, true)
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// Shared admission and filtering for boolean and nearest 3D ray queries.
// Use completed collider poses directly: queries also work after zero-time edits,
// before another solver step or broad-phase update.
fn prepare_ray_query<'a>(
    world: &'a EngineWorld,
    query: &RayQuery3d,
) -> Result<(&'a PhysicsState, Ray, Vector, InteractionGroups), String> {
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
    let dir = direction.normalize();
    let ray = Ray::new(origin, dir);
    let inv_dir = Vector::new(1.0 / dir.x, 1.0 / dir.y, 1.0 / dir.z);
    let groups = InteractionGroups::new(
        Group::from_bits_retain(query.memberships),
        Group::from_bits_retain(query.filter),
        InteractionTestMode::And,
    );
    Ok((state, ray, inv_dir, groups))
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
        point: [f32; 3],
        query_point: [f32; 3],
        normal: [f32; 3],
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
            .map_err(|_| "3D initial-overlap geometry is unsupported")?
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
    Ok(nearest.map(|hit| ShapeHit3d {
        entity_id: hit.entity_id.to_owned(),
        distance: hit.distance,
        point: hit.point,
        query_point: hit.query_point,
        normal: hit.normal,
        started_overlapping: hit.started_overlapping,
    }))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{COLLIDER, Collider as AuthorCollider, PhysicsPlugin, RIGID_BODY, RigidBody};
    use engine_core::{EngineBuilder, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn box_entity(translation: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> EntityDef {
        EntityDef {
            label: "Box".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation,
                        rotation,
                        scale,
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(AuthorCollider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        }
    }

    #[test]
    fn ray_aabb_culling_preserves_grazing_subnormal_and_uuid_tie_breaking() {
        const A: &str = "a1000000-0000-4000-8000-000000000001";
        const B: &str = "a1000000-0000-4000-8000-000000000002";
        const ROTATED: &str = "a1000000-0000-4000-8000-000000000003";
        const FAR: &str = "a1000000-0000-4000-8000-000000000004";
        let rot = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_4).to_array();
        let scene = Scene {
            schema_version: 1,
            id: "a1000000-0000-4000-8000-000000000000".into(),
            label: "Ray culling test".into(),
            entities: BTreeMap::from([
                (
                    A.into(),
                    box_entity([0., 0., 0.], [0., 0., 0., 1.], [2., 2., 2.]),
                ),
                (
                    B.into(),
                    box_entity([0., 0., 0.], [0., 0., 0., 1.], [2., 2., 2.]),
                ),
                (ROTATED.into(), box_entity([10., 0., 0.], rot, [2., 2., 2.])),
                (
                    FAR.into(),
                    box_entity([50_000., 0., 0.], [0., 0., 0., 1.], [2., 2., 2.]),
                ),
            ]),
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let engine = builder.build(scene, 1).unwrap();

        // Exact equal-distance tie resolves to the smaller UUID (A), and excluding A resolves to B.
        let tie = RayQuery3d {
            origin: [0., 5., 0.],
            direction: [0., -1., 0.],
            max_distance: 4.0,
            ..Default::default()
        };
        let hit_a = filtered_ray_cast(engine.world(), &tie).unwrap().unwrap();
        assert_eq!(hit_a.entity_id, A);
        assert_eq!(hit_a.distance, 4.0);
        assert!(ray_intersects(engine.world(), &tie).unwrap());

        let tie_without_a = RayQuery3d {
            excluded_entities: vec![A.into()],
            ..tie.clone()
        };
        let hit_b = filtered_ray_cast(engine.world(), &tie_without_a)
            .unwrap()
            .unwrap();
        assert_eq!(hit_b.entity_id, B);
        assert_eq!(hit_b.distance, 4.0);

        // Subnormal direction component (1.0 / dir overflows to inf) still hits accurately.
        let subnormal = RayQuery3d {
            origin: [0., 5., 0.],
            direction: [1e-40, -1., 0.],
            max_distance: 10.,
            ..Default::default()
        };
        assert_eq!(
            filtered_ray_cast(engine.world(), &subnormal)
                .unwrap()
                .unwrap()
                .entity_id,
            A
        );
        assert!(ray_intersects(engine.world(), &subnormal).unwrap());

        // Grazing ray on rotated box edge and box at large coordinates matches exact narrow-phase.
        let half_diag = std::f32::consts::SQRT_2;
        let grazing = RayQuery3d {
            origin: [10. + half_diag - 1e-5, 5., 0.],
            direction: [0., -1., 0.],
            max_distance: 10.,
            ..Default::default()
        };
        assert_eq!(
            filtered_ray_cast(engine.world(), &grazing)
                .unwrap()
                .unwrap()
                .entity_id,
            ROTATED
        );
        assert!(ray_intersects(engine.world(), &grazing).unwrap());

        let far_grazing = RayQuery3d {
            origin: [50_000. + 1.0, 5., 0.],
            direction: [0., -1., 0.],
            max_distance: 4.0,
            ..Default::default()
        };
        assert_eq!(
            filtered_ray_cast(engine.world(), &far_grazing)
                .unwrap()
                .unwrap()
                .entity_id,
            FAR
        );
        assert!(ray_intersects(engine.world(), &far_grazing).unwrap());
    }
}
