//! Bounded, read-only queries over completed collider poses. No pipeline update,
//! broad-phase rebuild or solver snapshot copy is needed to inspect geometry.
use crate::{ConvexShape3d, PhysicsState, convex, finite_range as bounded};
use engine_core::EngineWorld;
use engine_core::physics_queries::{
    BvhOrderedVisitor, MAX_OVERLAP_RESULTS, MAX_QUERY_EXCLUSIONS, PARALLEL_QUERY_THRESHOLD,
    build_bvh, run_query_batch, traverse_bvh_any, traverse_bvh_ordered, traverse_bvh_overlap,
};
use rapier3d::parry::bounding_volume::BoundingVolume;
use rapier3d::parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};

pub const MAX_QUERY_EXCLUSIONS3D: usize = MAX_QUERY_EXCLUSIONS;
pub const MAX_OVERLAP_RESULTS3D: usize = MAX_OVERLAP_RESULTS;
/// Minimum batch size before 3D spatial queries fan out across the persistent worker pool.
pub const PARALLEL_QUERY_THRESHOLD3D: usize = PARALLEL_QUERY_THRESHOLD;

pub type QueryFilter3d = engine_core::physics_queries::QueryFilter;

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
pub type OverlapResult3d = engine_core::physics_queries::OverlapResult;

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
#[inline]
fn aabb_padded(aabb: Aabb) -> (Vector, Vector, f32) {
    let scale = aabb.mins.abs().max(aabb.maxs.abs()).max_element().max(1.0);
    let pad = scale * 1e-4;
    (
        aabb.mins - Vector::splat(pad),
        aabb.maxs + Vector::splat(pad),
        pad,
    )
}

#[derive(Clone, Copy)]
struct PreparedRay {
    ray: Ray,
    inv_dir: Vector,
    fin_x: bool,
    fin_y: bool,
    fin_z: bool,
}

impl PreparedRay {
    #[inline]
    fn new(origin: Vector, dir: Vector) -> Self {
        let inv_dir = Vector::new(1.0 / dir.x, 1.0 / dir.y, 1.0 / dir.z);
        Self {
            ray: Ray::new(origin, dir),
            inv_dir,
            fin_x: dir.x != 0.0 && inv_dir.x.is_finite(),
            fin_y: dir.y != 0.0 && inv_dir.y.is_finite(),
            fin_z: dir.z != 0.0 && inv_dir.z.is_finite(),
        }
    }
}

/// Conservative padded AABB ray test returning `Some(tmin)` if the ray may hit
/// the padded AABB within `[0.0, max_toi]`. Guards against grazing-ray ULP error,
/// exact `t == max_toi` boundaries, and subnormal `1.0 / dir` overflow.
#[inline]
fn ray_aabb_tmin_padded(
    prepared: &PreparedRay,
    mins: Vector,
    maxs: Vector,
    pad: f32,
    max_toi: f32,
) -> Option<f32> {
    let origin = prepared.ray.origin;
    let inv_dir = prepared.inv_dir;
    let mut tmin = 0.0_f32;
    let mut tmax = max_toi + pad;
    if !prepared.fin_x {
        if origin.x < mins.x || origin.x > maxs.x {
            return None;
        }
    } else {
        let t1 = (mins.x - origin.x) * inv_dir.x;
        let t2 = (maxs.x - origin.x) * inv_dir.x;
        let (lo, hi) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return None;
        }
    }
    if !prepared.fin_y {
        if origin.y < mins.y || origin.y > maxs.y {
            return None;
        }
    } else {
        let t1 = (mins.y - origin.y) * inv_dir.y;
        let t2 = (maxs.y - origin.y) * inv_dir.y;
        let (lo, hi) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return None;
        }
    }
    if !prepared.fin_z {
        if origin.z < mins.z || origin.z > maxs.z {
            return None;
        }
    } else {
        let t1 = (mins.z - origin.z) * inv_dir.z;
        let t2 = (maxs.z - origin.z) * inv_dir.z;
        let (lo, hi) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return None;
        }
    }
    Some(tmin)
}

#[inline]
fn ray_aabb_tmin(prepared: &PreparedRay, aabb: Aabb, max_toi: f32) -> Option<f32> {
    let (mins, maxs, pad) = aabb_padded(aabb);
    ray_aabb_tmin_padded(prepared, mins, maxs, pad, max_toi)
}

enum QueryShape {
    Ball(rapier3d::parry::shape::Ball),
    Cuboid(rapier3d::parry::shape::Cuboid),
    Capsule(rapier3d::parry::shape::Capsule),
    Shared(SharedShape),
}

impl QueryShape {
    fn from_convex(shape: &ConvexShape3d) -> Result<Self, String> {
        let size_valid = |v: f32| bounded(v, 0.001, 1000.);
        match shape {
            ConvexShape3d::Box { size }
                if size_valid(size[0]) && size_valid(size[1]) && size_valid(size[2]) =>
            {
                Ok(Self::Cuboid(rapier3d::parry::shape::Cuboid::new(
                    Vector::new(size[0] * 0.5, size[1] * 0.5, size[2] * 0.5),
                )))
            }
            ConvexShape3d::Sphere { radius } if size_valid(*radius) => {
                Ok(Self::Ball(rapier3d::parry::shape::Ball::new(*radius)))
            }
            ConvexShape3d::Capsule { radius, height }
                if size_valid(*radius) && size_valid(*height) && *height >= 2. * radius =>
            {
                Ok(Self::Capsule(rapier3d::parry::shape::Capsule::new_y(
                    (height - 2. * radius) * 0.5,
                    *radius,
                )))
            }
            ConvexShape3d::Hull { .. } => Ok(Self::Shared(convex::convex_shape(shape, [1.; 3])?)),
            _ => Err("Convex dimensions must be finite in 0.001..1000; capsules require height >= 2*radius and curved parts require uniform scale".into()),
        }
    }

    #[inline]
    fn as_shape(&self) -> &dyn Shape {
        match self {
            Self::Ball(b) => b,
            Self::Cuboid(c) => c,
            Self::Capsule(c) => c,
            Self::Shared(s) => s.as_ref(),
        }
    }
}

/// Query completed physics geometry (also available at startup). No solver state
/// is changed. Nearest ties resolve by entity UUID; distances are world meters.
/// Origins inside solid geometry return distance zero. At most2048 colliders.
pub fn filtered_ray_cast(
    world: &EngineWorld,
    query: &RayQuery3d,
) -> Result<Option<RayHit3d>, String> {
    validate_ray_exclusions(world, query)?;
    let scene = QueryScene::from_world(world)?;
    scene.filtered_ray_cast_unchecked(query)
}

/// Test whether any completed collider blocks the ray. Shares the exact filters,
/// solid-origin behavior and geometry predicate with `filtered_ray_cast`, but stops at
/// the first hit. It neither selects a nearest collider nor allocates a receipt.
pub fn ray_intersects(world: &EngineWorld, query: &RayQuery3d) -> Result<bool, String> {
    validate_ray_exclusions(world, query)?;
    let scene = QueryScene::from_world(world)?;
    scene.ray_intersects_unchecked(query)
}

fn validate_ray_exclusions(world: &EngineWorld, query: &RayQuery3d) -> Result<(), String> {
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
    Ok(())
}

fn validate_shape_exclusions(world: &EngineWorld, query: &ShapeQuery3d) -> Result<(), String> {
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
    Ok(())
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
    validate_shape_exclusions(world, &query.query)?;
    let scene = QueryScene::from_world(world)?;
    scene.shape_cast_with_geometry_unchecked(query, geometry)
}

/// Report touching or overlapping bodies in stable UUID order. A compound body
/// appears once. Touching counts as overlap; sensors require explicit opt-in.
pub fn overlap(world: &EngineWorld, query: &OverlapQuery3d) -> Result<OverlapResult3d, String> {
    if !(1..=MAX_OVERLAP_RESULTS3D).contains(&query.limit) {
        return Err("3D overlap result limit must be 1..256".into());
    }
    validate_shape_exclusions(world, &query.query)?;
    let scene = QueryScene::from_world(world)?;
    scene.overlap_unchecked(query)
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

fn validate_shape_exclusions_read(
    world: &engine_core::ReadWorld<'_>,
    query: &ShapeQuery3d,
) -> Result<(), String> {
    if query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
        || query
            .filter
            .excluded_entities
            .iter()
            .any(|id| !world.contains(id).unwrap_or(false))
    {
        return Err(
            "3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions"
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn shape_cast_read(
    world: &engine_core::ReadWorld<'_>,
    query: &ShapeCastQuery3d,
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
    validate_shape_exclusions_read(world, &query.query)?;
    let scene = QueryScene::from_read_world(world)?;
    scene.shape_cast_with_geometry_unchecked(query, None)
}

pub(crate) fn overlap_read(
    world: &engine_core::ReadWorld<'_>,
    query: &OverlapQuery3d,
) -> Result<OverlapResult3d, String> {
    if !(1..=MAX_OVERLAP_RESULTS3D).contains(&query.limit) {
        return Err("3D overlap result limit must be 1..256".into());
    }
    validate_shape_exclusions_read(world, &query.query)?;
    let scene = QueryScene::from_read_world(world)?;
    scene.overlap_unchecked(query)
}

thread_local! {
    static SPHERE_CAST_EXCLUDED_SCRATCH: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn sphere_cast_read(
    world: &engine_core::ReadWorld<'_>,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
    radius: f32,
    excluded_ids: &[String],
) -> Result<Option<SphereHit>, String> {
    if excluded_ids.len() > MAX_QUERY_EXCLUSIONS3D {
        return Err("Sphere cast supports at most 64 exclusions".into());
    }
    let mut excluded = SPHERE_CAST_EXCLUDED_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default()
    });
    let mut count = 0usize;
    let collect_res: Result<(), String> = (|| {
        for id in excluded_ids {
            if world.contains(id)? {
                if let Some(slot) = excluded.get_mut(count) {
                    slot.clear();
                    slot.push_str(id);
                } else {
                    excluded.push(id.clone());
                }
                count += 1;
            }
        }
        Ok(())
    })();
    if let Err(err) = collect_res {
        excluded.clear();
        SPHERE_CAST_EXCLUDED_SCRATCH.with(|cell| {
            if let Ok(mut buf) = cell.try_borrow_mut() {
                *buf = excluded;
            }
        });
        return Err(err);
    }
    excluded.truncate(count);
    let mut query = ShapeCastQuery3d {
        query: ShapeQuery3d {
            shape: ConvexShape3d::Sphere { radius },
            position: origin,
            filter: QueryFilter3d {
                excluded_entities: excluded,
                ..Default::default()
            },
            ..Default::default()
        },
        direction,
        max_distance,
    };
    let result = shape_cast_read(world, &query).map(|hit| {
        hit.map(|hit| SphereHit {
            entity_id: hit.entity_id,
            distance: hit.distance,
            point: hit.point,
            normal: hit.normal,
        })
    });
    let mut returned = std::mem::take(&mut query.query.filter.excluded_entities);
    if returned.capacity() > MAX_QUERY_EXCLUSIONS3D {
        returned.truncate(MAX_QUERY_EXCLUSIONS3D);
        returned.shrink_to(MAX_QUERY_EXCLUSIONS3D);
    }
    SPHERE_CAST_EXCLUDED_SCRATCH.with(|cell| {
        if let Ok(mut buf) = cell.try_borrow_mut() {
            *buf = returned;
        }
    });
    result
}

#[derive(Clone, Copy)]
struct IndexedCollider3d {
    id_start: u32,
    id_len: u32,
    handle: ColliderHandle,
    aabb: Aabb,
    padded_mins: Vector,
    padded_maxs: Vector,
    pad: f32,
    groups: InteractionGroups,
    is_sensor: bool,
}

#[derive(Clone, Copy)]
struct BvhNode3d {
    aabb: Aabb,
    padded_mins: Vector,
    padded_maxs: Vector,
    pad: f32,
    /// When `count > 0`, leaf covering `order[first..first + count]`.
    /// When `count == 0`, internal node with children `first` and `first + 1`.
    first: u32,
    count: u32,
}

#[inline]
fn same_aabb_bits_3d(a: Aabb, b: Aabb) -> bool {
    a.mins.x.to_bits() == b.mins.x.to_bits()
        && a.mins.y.to_bits() == b.mins.y.to_bits()
        && a.mins.z.to_bits() == b.mins.z.to_bits()
        && a.maxs.x.to_bits() == b.maxs.x.to_bits()
        && a.maxs.y.to_bits() == b.maxs.y.to_bits()
        && a.maxs.z.to_bits() == b.maxs.z.to_bits()
}

struct BvhTier3d {
    /// Global canonical `entry_idx`s in ascending UUID order.
    entries: Vec<u32>,
    nodes: Vec<BvhNode3d>,
    /// Leaf order containing global canonical `entry_idx`s.
    order: Vec<u32>,
    /// Parent node index for each node (`u32::MAX` for root); populated for dynamic tier refit.
    parents: Vec<u32>,
    /// Leaf node index for each local position `0..entries.len()`; populated for dynamic tier refit.
    leaf_nodes: Vec<u32>,
    refit_count: u32,
}

impl BvhTier3d {
    fn build(
        colliders: &[IndexedCollider3d],
        entries: Vec<u32>,
        entry_to_tier_pos: Option<&[u32]>,
    ) -> Self {
        let mut tier = Self {
            entries,
            nodes: Vec::new(),
            order: Vec::new(),
            parents: Vec::new(),
            leaf_nodes: Vec::new(),
            refit_count: 0,
        };
        tier.rebuild_bvh(colliders, entry_to_tier_pos);
        tier
    }

    fn rebuild_bvh(&mut self, colliders: &[IndexedCollider3d], entry_to_tier_pos: Option<&[u32]>) {
        let aabbs: Vec<([f32; 3], [f32; 3])> = self
            .entries
            .iter()
            .map(|&entry_idx| {
                let a = colliders[entry_idx as usize].aabb;
                (a.mins.to_array(), a.maxs.to_array())
            })
            .collect();
        let (raw_nodes, raw_order) = build_bvh(&aabbs);
        self.order = raw_order
            .into_iter()
            .map(|local_idx| self.entries[local_idx as usize])
            .collect();
        self.nodes = raw_nodes
            .into_iter()
            .map(|n| {
                let aabb = Aabb::new(Vector::from_array(n.mins), Vector::from_array(n.maxs));
                let (padded_mins, padded_maxs, pad) = aabb_padded(aabb);
                BvhNode3d {
                    aabb,
                    padded_mins,
                    padded_maxs,
                    pad,
                    first: n.first,
                    count: n.count,
                }
            })
            .collect();
        self.parents.clear();
        self.leaf_nodes.clear();
        self.refit_count = 0;
        if let Some(map) = entry_to_tier_pos
            && !self.nodes.is_empty()
        {
            self.parents.resize(self.nodes.len(), u32::MAX);
            self.leaf_nodes.resize(self.entries.len(), u32::MAX);
            for (node_idx, node) in self.nodes.iter().enumerate() {
                if node.count == 0 {
                    let left = node.first as usize;
                    self.parents[left] = node_idx as u32;
                    self.parents[left + 1] = node_idx as u32;
                } else {
                    let start = node.first as usize;
                    let end = start + node.count as usize;
                    for &entry_idx in &self.order[start..end] {
                        let pos = map[entry_idx as usize] as usize;
                        self.leaf_nodes[pos] = node_idx as u32;
                    }
                }
            }
        }
    }

    fn refit_dirty(
        &mut self,
        colliders: &[IndexedCollider3d],
        dirty_positions: &[u32],
        entry_to_tier_pos: &[u32],
    ) {
        if self.nodes.is_empty() || dirty_positions.is_empty() {
            return;
        }
        if dirty_positions.len().saturating_mul(4) >= self.entries.len() || self.refit_count >= 64 {
            self.rebuild_bvh(colliders, Some(entry_to_tier_pos));
            return;
        }
        for &pos in dirty_positions {
            let leaf_idx = self.leaf_nodes[pos as usize] as usize;
            let leaf = self.nodes[leaf_idx];
            let start = leaf.first as usize;
            let end = start + leaf.count as usize;
            let mut merged = colliders[self.order[start] as usize].aabb;
            for &entry_idx in &self.order[start + 1..end] {
                merged.merge(&colliders[entry_idx as usize].aabb);
            }
            if same_aabb_bits_3d(merged, self.nodes[leaf_idx].aabb) {
                continue;
            }
            let (padded_mins, padded_maxs, pad) = aabb_padded(merged);
            self.nodes[leaf_idx].aabb = merged;
            self.nodes[leaf_idx].padded_mins = padded_mins;
            self.nodes[leaf_idx].padded_maxs = padded_maxs;
            self.nodes[leaf_idx].pad = pad;
            let mut cur = self.parents[leaf_idx];
            while cur != u32::MAX {
                let ci = cur as usize;
                let left = self.nodes[ci].first as usize;
                let next_aabb = self.nodes[left].aabb.merged(&self.nodes[left + 1].aabb);
                if same_aabb_bits_3d(next_aabb, self.nodes[ci].aabb) {
                    break;
                }
                let (pm, px, p) = aabb_padded(next_aabb);
                self.nodes[ci].aabb = next_aabb;
                self.nodes[ci].padded_mins = pm;
                self.nodes[ci].padded_maxs = px;
                self.nodes[ci].pad = p;
                cur = self.parents[ci];
            }
        }
        self.refit_count += 1;
    }
}

/// Derived, host-only persistent two-tier deterministic AABB broadphase over enabled 3D colliders.
///
/// Entries in `colliders` are stored in ascending UUID order so `entry_idx` is
/// the exact canonical tie-breaking rank regardless of tier or BVH traversal order.
/// Fixed colliders reside in `static_tier` (rebuilt only on structural/static edits)
/// while dynamic/kinematic colliders reside in `dynamic_tier` (incrementally refitted
/// for moved links after each solver step). Never serialized into checkpoints.
pub(crate) struct QueryIndex {
    id_arena: String,
    colliders: Vec<IndexedCollider3d>,
    link_to_entry: Vec<u32>,
    entry_to_dynamic_pos: Vec<u32>,
    static_tier: BvhTier3d,
    dynamic_tier: BvhTier3d,
    #[cfg(test)]
    static_build_count: u32,
}

impl QueryIndex {
    pub(crate) fn build(state: &PhysicsState) -> Self {
        let mut colliders = Vec::with_capacity(state.links.len());
        let mut id_arena = String::with_capacity(state.links.len().saturating_mul(36));
        let mut link_to_entry = vec![u32::MAX; state.links.len()];
        let mut entry_to_dynamic_pos = Vec::with_capacity(state.links.len());
        let mut static_entries = Vec::new();
        let mut dynamic_entries = Vec::new();
        for (link_idx, entry) in state.links.entries().iter().enumerate() {
            let link = &entry.value;
            if !link.enabled {
                continue;
            }
            let collider = &state.world.colliders[link.collider];
            let id = entry.id.as_str();
            let id_start = id_arena.len() as u32;
            id_arena.push_str(id);
            let aabb = collider.compute_aabb();
            let (padded_mins, padded_maxs, pad) = aabb_padded(aabb);
            let entry_idx = colliders.len() as u32;
            link_to_entry[link_idx] = entry_idx;
            if link.config.kind == "fixed" {
                static_entries.push(entry_idx);
                entry_to_dynamic_pos.push(u32::MAX);
            } else {
                let dyn_pos = dynamic_entries.len() as u32;
                dynamic_entries.push(entry_idx);
                entry_to_dynamic_pos.push(dyn_pos);
            }
            colliders.push(IndexedCollider3d {
                id_start,
                id_len: id.len() as u32,
                handle: link.collider,
                aabb,
                padded_mins,
                padded_maxs,
                pad,
                groups: collider.collision_groups(),
                is_sensor: collider.is_sensor(),
            });
        }
        let static_tier = BvhTier3d::build(&colliders, static_entries, None);
        let dynamic_tier =
            BvhTier3d::build(&colliders, dynamic_entries, Some(&entry_to_dynamic_pos));
        Self {
            id_arena,
            colliders,
            link_to_entry,
            entry_to_dynamic_pos,
            static_tier,
            dynamic_tier,
            #[cfg(test)]
            static_build_count: 1,
        }
    }

    /// Incrementally update dynamic collider AABBs and refit `dynamic_tier` without
    /// rebuilding `static_tier`. Returns `false` if a static entry moved or link count
    /// drifted, signaling the caller to drop and rebuild the index on next query.
    pub(crate) fn update_dynamic_links(
        &mut self,
        colliders: &ColliderSet,
        link_count: usize,
        link_indices: Option<&[u32]>,
    ) -> bool {
        if self.link_to_entry.len() != link_count {
            return false;
        }
        let mut dirty_positions = Vec::new();
        match link_indices {
            Some(indices) => {
                for &link_idx in indices {
                    let Some(&entry_idx) = self.link_to_entry.get(link_idx as usize) else {
                        return false;
                    };
                    if entry_idx == u32::MAX {
                        continue;
                    }
                    let entry = &mut self.colliders[entry_idx as usize];
                    let Some(collider) = colliders.get(entry.handle) else {
                        return false;
                    };
                    let next_aabb = collider.compute_aabb();
                    if same_aabb_bits_3d(next_aabb, entry.aabb) {
                        continue;
                    }
                    let dyn_pos = self.entry_to_dynamic_pos[entry_idx as usize];
                    if dyn_pos == u32::MAX {
                        return false;
                    }
                    let (padded_mins, padded_maxs, pad) = aabb_padded(next_aabb);
                    entry.aabb = next_aabb;
                    entry.padded_mins = padded_mins;
                    entry.padded_maxs = padded_maxs;
                    entry.pad = pad;
                    dirty_positions.push(dyn_pos);
                }
            }
            None => {
                for (dyn_pos, &entry_idx) in self.dynamic_tier.entries.iter().enumerate() {
                    let entry = &mut self.colliders[entry_idx as usize];
                    let Some(collider) = colliders.get(entry.handle) else {
                        return false;
                    };
                    let next_aabb = collider.compute_aabb();
                    if same_aabb_bits_3d(next_aabb, entry.aabb) {
                        continue;
                    }
                    let (padded_mins, padded_maxs, pad) = aabb_padded(next_aabb);
                    entry.aabb = next_aabb;
                    entry.padded_mins = padded_mins;
                    entry.padded_maxs = padded_maxs;
                    entry.pad = pad;
                    dirty_positions.push(dyn_pos as u32);
                }
            }
        }
        if !dirty_positions.is_empty() {
            self.dynamic_tier.refit_dirty(
                &self.colliders,
                &dirty_positions,
                &self.entry_to_dynamic_pos,
            );
        }
        true
    }

    #[inline]
    fn id_of(&self, entry: &IndexedCollider3d) -> &str {
        let start = entry.id_start as usize;
        &self.id_arena[start..start + entry.id_len as usize]
    }
}

/// Immutable, UUID-ordered flat view of enabled 3D colliders with a deterministic
/// AABB BVH broadphase cached on `PhysicsState`.
///
/// Reusing one `QueryScene` across a batch avoids repeated `BTreeMap` pointer chasing
/// and redundant per-collider AABB recomputation while enabling deterministic parallel
/// batch queries over disjoint output slots.
pub struct QueryScene<'a> {
    colliders: &'a ColliderSet,
    index: &'a QueryIndex,
}

impl<'a> QueryScene<'a> {
    pub fn from_world(world: &'a EngineWorld) -> Result<Self, String> {
        let state = world
            .resource::<PhysicsState>()
            .ok_or("Physics3dPlugin is not installed")?;
        Ok(Self {
            colliders: &state.world.colliders,
            index: state.query_index(),
        })
    }

    pub(crate) fn from_read_world(world: &'a engine_core::ReadWorld<'_>) -> Result<Self, String> {
        let state = world
            .resource::<PhysicsState>()?
            .ok_or("Physics3dPlugin is not installed")?;
        Ok(Self {
            colliders: &state.world.colliders,
            index: state.query_index(),
        })
    }

    pub fn len(&self) -> usize {
        self.index.colliders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.colliders.is_empty()
    }

    #[inline]
    fn allows_entry(
        &self,
        filter: &QueryFilter3d,
        groups: InteractionGroups,
        entry: &IndexedCollider3d,
    ) -> bool {
        (filter.include_sensors || !entry.is_sensor)
            && groups.test(entry.groups)
            && (filter.excluded_entities.is_empty() || {
                let id = self.index.id_of(entry);
                !filter
                    .excluded_entities
                    .iter()
                    .any(|excluded| excluded == id)
            })
    }

    #[inline]
    fn allows_ray_entry(
        &self,
        query: &RayQuery3d,
        groups: InteractionGroups,
        entry: &IndexedCollider3d,
    ) -> bool {
        (query.include_sensors || !entry.is_sensor)
            && groups.test(entry.groups)
            && (query.excluded_entities.is_empty() || {
                let id = self.index.id_of(entry);
                !query.excluded_entities.iter().any(|ex| ex == id)
            })
    }

    fn prepare_ray_params(query: &RayQuery3d) -> Result<(PreparedRay, InteractionGroups), String> {
        let origin = Vector::from_array(query.origin);
        let direction = Vector::from_array(query.direction);
        if !origin.is_finite()
            || origin.abs().max_element() > 100000.
            || !direction.is_finite()
            || !direction.length_squared().is_finite()
            || direction.length_squared() < 1e-12
            || !bounded(query.max_distance, 0., 100000.)
            || query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
        {
            return Err(
                "3D ray requires bounded origin/direction/distance and at most 64 existing entity exclusions"
                    .into(),
            );
        }
        let prepared = PreparedRay::new(origin, direction.normalize());
        let groups = InteractionGroups::new(
            Group::from_bits_retain(query.memberships),
            Group::from_bits_retain(query.filter),
            InteractionTestMode::And,
        );
        Ok((prepared, groups))
    }

    fn prepare_shape_params(
        query: &ShapeQuery3d,
        geometry: Option<SharedShape>,
    ) -> Result<(QueryShape, Pose, InteractionGroups), String> {
        if !query
            .position
            .iter()
            .all(|v| bounded(*v, -100000., 100000.))
            || !convex::unit_rotation(query.rotation)
            || query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
        {
            return Err(
                "3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions"
                    .into(),
            );
        }
        let shape = match geometry {
            Some(shared) => QueryShape::Shared(shared),
            None => QueryShape::from_convex(&query.shape)?,
        };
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

    pub(crate) fn filtered_ray_cast_unchecked(
        &self,
        query: &RayQuery3d,
    ) -> Result<Option<RayHit3d>, String> {
        let (prepared, groups) = Self::prepare_ray_params(query)?;
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(None);
        }
        let ray = prepared.ray;
        let best_toi = query.max_distance;
        let mut nearest: Option<(u32, rapier3d::parry::query::RayIntersection)> = None;

        let test_entry =
            |entry_idx: u32,
             best_toi: &mut f32,
             nearest: &mut Option<(u32, rapier3d::parry::query::RayIntersection)>| {
                let entry = &entries[entry_idx as usize];
                if !self.allows_ray_entry(query, groups, entry)
                    || ray_aabb_tmin_padded(
                        &prepared,
                        entry.padded_mins,
                        entry.padded_maxs,
                        entry.pad,
                        *best_toi,
                    )
                    .is_none()
                {
                    return;
                }
                let collider = &self.colliders[entry.handle];
                if let Some(hit) = collider.shape().cast_ray_and_get_normal(
                    collider.position(),
                    &ray,
                    *best_toi,
                    true,
                ) && nearest.as_ref().is_none_or(|(best_idx, old)| {
                    hit.time_of_impact < old.time_of_impact
                        || (hit.time_of_impact == old.time_of_impact && entry_idx < *best_idx)
                }) {
                    *best_toi = hit.time_of_impact;
                    *nearest = Some((entry_idx, hit));
                }
            };

        let mut state = (best_toi, nearest);
        for tier in [&self.index.static_tier, &self.index.dynamic_tier] {
            if tier.entries.is_empty()
                || (state.0 == 0.0 && state.1.as_ref().is_some_and(|(idx, _)| *idx == 0))
            {
                continue;
            }
            if tier.nodes.is_empty() {
                for &entry_idx in &tier.entries {
                    if state.0 == 0.0 && state.1.as_ref().is_some_and(|(idx, _)| *idx < entry_idx) {
                        break;
                    }
                    test_entry(entry_idx, &mut state.0, &mut state.1);
                }
            } else {
                let _ = traverse_bvh_ordered::<_, _, (), _, _, _, _, _, _>(
                    &tier.nodes,
                    &tier.order,
                    &mut state,
                    BvhOrderedVisitor {
                        node_meta: |n: &BvhNode3d| (n.first, n.count),
                        node_tmin: |n: &BvhNode3d, toi| {
                            ray_aabb_tmin_padded(
                                &prepared,
                                n.padded_mins,
                                n.padded_maxs,
                                n.pad,
                                toi,
                            )
                        },
                        node_filter: |_: &BvhNode3d, _: &(f32, _)| true,
                        best_toi: |s: &(f32, _)| s.0,
                        stop_after_leaf: |s: &(f32, Option<(u32, _)>)| {
                            s.0 == 0.0 && s.1.as_ref().is_some_and(|(idx, _)| *idx == 0)
                        },
                        visit_entry: |entry_idx, s: &mut (f32, _)| {
                            test_entry(entry_idx, &mut s.0, &mut s.1);
                            Ok(())
                        },
                    },
                );
            }
        }
        nearest = state.1;

        Ok(nearest.map(|(entry_idx, hit)| RayHit3d {
            entity_id: self.index.id_of(&entries[entry_idx as usize]).to_owned(),
            distance: hit.time_of_impact,
            point: (ray.origin + ray.dir * hit.time_of_impact).to_array(),
            normal: hit.normal.to_array(),
        }))
    }

    fn ray_intersects_unchecked(&self, query: &RayQuery3d) -> Result<bool, String> {
        let (prepared, groups) = Self::prepare_ray_params(query)?;
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(false);
        }
        let ray = prepared.ray;
        let max_toi = query.max_distance;
        let hits_entry = |entry_idx: u32| -> bool {
            let entry = &entries[entry_idx as usize];
            if !self.allows_ray_entry(query, groups, entry)
                || ray_aabb_tmin_padded(
                    &prepared,
                    entry.padded_mins,
                    entry.padded_maxs,
                    entry.pad,
                    max_toi,
                )
                .is_none()
            {
                return false;
            }
            let collider = &self.colliders[entry.handle];
            collider
                .shape()
                .cast_ray(collider.position(), &ray, max_toi, true)
                .is_some()
        };

        for tier in [&self.index.static_tier, &self.index.dynamic_tier] {
            if tier.entries.is_empty() {
                continue;
            }
            let hit = if tier.nodes.is_empty() {
                tier.entries.iter().copied().any(hits_entry)
            } else {
                traverse_bvh_any(
                    &tier.nodes,
                    &tier.order,
                    |n| (n.first, n.count),
                    |n| {
                        ray_aabb_tmin_padded(
                            &prepared,
                            n.padded_mins,
                            n.padded_maxs,
                            n.pad,
                            max_toi,
                        )
                    },
                    hits_entry,
                )
            };
            if hit {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn shape_cast_unchecked(&self, query: &ShapeCastQuery3d) -> Result<Option<ShapeHit3d>, String> {
        self.shape_cast_with_geometry_unchecked(query, None)
    }

    pub(crate) fn shape_cast_with_geometry_unchecked(
        &self,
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
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query, geometry)?;
        let shape_ref = shape.as_shape();
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(None);
        }
        let start_bounds = shape_ref.compute_aabb(&pose);
        let start_bounds_padded = start_bounds.loosened(1e-4);
        let start_center = (start_bounds.mins + start_bounds.maxs) * 0.5;
        let half_extents = (start_bounds.maxs - start_bounds.mins) * 0.5 + Vector::splat(1e-4);
        let sweep_ray = PreparedRay::new(start_center, direction);
        let best_toi = query.max_distance;
        let delta0 = direction * best_toi;
        let swept_bounds = Aabb::new(
            start_bounds.mins + delta0.min(Vector::ZERO) - Vector::splat(1e-4),
            start_bounds.maxs + delta0.max(Vector::ZERO) + Vector::splat(1e-4),
        );
        struct BorrowedHit {
            entry_idx: u32,
            distance: f32,
            point: [f32; 3],
            query_point: [f32; 3],
            normal: [f32; 3],
            started_overlapping: bool,
        }
        let mut nearest: Option<BorrowedHit> = None;

        let test_entry = |entry_idx: u32,
                          best_toi: &mut f32,
                          swept_bounds: &mut Aabb,
                          nearest: &mut Option<BorrowedHit>|
         -> Result<(), String> {
            let entry = &entries[entry_idx as usize];
            if !self.allows_entry(&query.query.filter, groups, entry) {
                return Ok(());
            }
            let collider_aabb = entry.aabb;
            if !swept_bounds.intersects(&collider_aabb) {
                return Ok(());
            }
            let collider = &self.colliders[entry.handle];
            let initial = if start_bounds_padded.intersects(&collider_aabb) {
                contact(collider.position(), collider.shape(), &pose, shape_ref, 0.)
                    .map_err(|_| "3D initial-overlap geometry is unsupported")?
                    .filter(|hit| hit.dist <= 0.)
            } else {
                None
            };
            let candidate = if let Some(hit) = initial {
                Some(BorrowedHit {
                    entry_idx,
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
                    shape_ref,
                    ShapeCastOptions {
                        max_time_of_impact: *best_toi,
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
                        entry_idx,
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
                && nearest.as_ref().is_none_or(|old| {
                    hit.distance < old.distance
                        || (hit.distance == old.distance && hit.entry_idx < old.entry_idx)
                })
            {
                *best_toi = hit.distance;
                *nearest = Some(hit);
                let delta = direction * *best_toi;
                *swept_bounds = Aabb::new(
                    start_bounds.mins + delta.min(Vector::ZERO) - Vector::splat(1e-4),
                    start_bounds.maxs + delta.max(Vector::ZERO) + Vector::splat(1e-4),
                );
            }
            Ok(())
        };

        let expanded = |aabb: Aabb| Aabb::new(aabb.mins - half_extents, aabb.maxs + half_extents);
        let mut state = (best_toi, swept_bounds, nearest);
        for tier in [&self.index.static_tier, &self.index.dynamic_tier] {
            if tier.entries.is_empty()
                || (state.0 == 0.0 && state.2.as_ref().is_some_and(|h| h.entry_idx == 0))
            {
                continue;
            }
            if tier.nodes.is_empty() {
                for &entry_idx in &tier.entries {
                    if state.0 == 0.0 && state.2.as_ref().is_some_and(|h| h.entry_idx < entry_idx) {
                        break;
                    }
                    test_entry(entry_idx, &mut state.0, &mut state.1, &mut state.2)?;
                }
            } else {
                traverse_bvh_ordered::<_, _, String, _, _, _, _, _, _>(
                    &tier.nodes,
                    &tier.order,
                    &mut state,
                    BvhOrderedVisitor {
                        node_meta: |n: &BvhNode3d| (n.first, n.count),
                        node_tmin: |n: &BvhNode3d, toi| {
                            ray_aabb_tmin(&sweep_ray, expanded(n.aabb), toi)
                        },
                        node_filter: |n: &BvhNode3d, s: &(f32, Aabb, Option<BorrowedHit>)| {
                            s.1.intersects(&n.aabb)
                        },
                        best_toi: |s: &(f32, Aabb, Option<BorrowedHit>)| s.0,
                        stop_after_leaf: |s: &(f32, Aabb, Option<BorrowedHit>)| {
                            s.0 == 0.0 && s.2.as_ref().is_some_and(|h| h.entry_idx == 0)
                        },
                        visit_entry: |entry_idx, s: &mut (f32, Aabb, Option<BorrowedHit>)| {
                            test_entry(entry_idx, &mut s.0, &mut s.1, &mut s.2)
                        },
                    },
                )?;
            }
        }
        nearest = state.2;

        Ok(nearest.map(|hit| ShapeHit3d {
            entity_id: self
                .index
                .id_of(&entries[hit.entry_idx as usize])
                .to_owned(),
            distance: hit.distance,
            point: hit.point,
            query_point: hit.query_point,
            normal: hit.normal,
            started_overlapping: hit.started_overlapping,
        }))
    }

    fn overlap_unchecked(&self, query: &OverlapQuery3d) -> Result<OverlapResult3d, String> {
        if !(1..=MAX_OVERLAP_RESULTS3D).contains(&query.limit) {
            return Err("3D overlap result limit must be 1..256".into());
        }
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query, None)?;
        let shape_ref = shape.as_shape();
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(OverlapResult3d {
                truncated: false,
                entity_ids: Vec::new(),
                total_matches: 0,
            });
        }
        let query_bounds = shape_ref.compute_aabb(&pose);
        let mut stack_matches = [0u32; 32];
        let mut stack_len = 0usize;
        let mut overflow_matches: Vec<u32> = Vec::new();

        let mut test_entry = |entry_idx: u32| -> Result<(), String> {
            let entry = &entries[entry_idx as usize];
            if !self.allows_entry(&query.query.filter, groups, entry)
                || !query_bounds.intersects(&entry.aabb)
            {
                return Ok(());
            }
            let collider = &self.colliders[entry.handle];
            let touching = contact(collider.position(), collider.shape(), &pose, shape_ref, 0.)
                .map_err(|_| "3D overlap geometry is unsupported")?
                .is_some_and(|hit| hit.dist <= 0.);
            if touching {
                if overflow_matches.is_empty() && stack_len < stack_matches.len() {
                    stack_matches[stack_len] = entry_idx;
                    stack_len += 1;
                } else {
                    if overflow_matches.is_empty() {
                        overflow_matches.reserve(stack_matches.len() * 2);
                        overflow_matches.extend_from_slice(&stack_matches[..stack_len]);
                    }
                    overflow_matches.push(entry_idx);
                }
            }
            Ok(())
        };

        let needs_sort = !self.index.static_tier.nodes.is_empty()
            || !self.index.dynamic_tier.nodes.is_empty()
            || (!self.index.static_tier.entries.is_empty()
                && !self.index.dynamic_tier.entries.is_empty());
        for tier in [&self.index.static_tier, &self.index.dynamic_tier] {
            if tier.entries.is_empty() {
                continue;
            }
            if tier.nodes.is_empty() {
                for &entry_idx in &tier.entries {
                    test_entry(entry_idx)?;
                }
            } else {
                traverse_bvh_overlap(
                    &tier.nodes,
                    &tier.order,
                    |n| (n.first, n.count),
                    |n| query_bounds.intersects(&n.aabb),
                    &mut test_entry,
                )?;
            }
        }

        let matched_slice: &[u32] = if overflow_matches.is_empty() {
            if needs_sort && stack_len > 1 {
                stack_matches[..stack_len].sort_unstable();
            }
            &stack_matches[..stack_len]
        } else {
            if needs_sort && overflow_matches.len() > 1 {
                overflow_matches.sort_unstable();
            }
            overflow_matches.as_slice()
        };

        let total_matches = matched_slice.len();
        let take = total_matches.min(query.limit);
        let mut entity_ids = Vec::with_capacity(take);
        for &idx in &matched_slice[..take] {
            entity_ids.push(self.index.id_of(&entries[idx as usize]).to_owned());
        }
        Ok(OverlapResult3d {
            truncated: total_matches > entity_ids.len(),
            entity_ids,
            total_matches,
        })
    }

    pub fn filtered_ray_cast_batch(
        &self,
        world: &EngineWorld,
        requests: &[RayQuery3d],
    ) -> Result<Vec<Option<RayHit3d>>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.excluded_entities,
            "3D ray requires bounded origin/direction/distance and at most 64 existing entity exclusions",
            |q| self.filtered_ray_cast_unchecked(q),
        )
    }

    pub fn ray_intersects_batch(
        &self,
        world: &EngineWorld,
        requests: &[RayQuery3d],
    ) -> Result<Vec<bool>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.excluded_entities,
            "3D ray requires bounded origin/direction/distance and at most 64 existing entity exclusions",
            |q| self.ray_intersects_unchecked(q),
        )
    }

    pub fn shape_cast_batch(
        &self,
        world: &EngineWorld,
        requests: &[ShapeCastQuery3d],
    ) -> Result<Vec<Option<ShapeHit3d>>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.query.filter.excluded_entities,
            "3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions",
            |q| self.shape_cast_unchecked(q),
        )
    }

    pub fn overlap_batch(
        &self,
        world: &EngineWorld,
        requests: &[OverlapQuery3d],
    ) -> Result<Vec<OverlapResult3d>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.query.filter.excluded_entities,
            "3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions",
            |q| self.overlap_unchecked(q),
        )
    }
}

fn with_scene_batch<Req, Res>(
    world: &EngineWorld,
    requests: &[Req],
    run: impl FnOnce(&QueryScene<'_>, &[Req]) -> Result<Vec<Res>, String>,
) -> Result<Vec<Res>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics3dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene::from_world(world)?;
    run(&scene, requests)
}

/// Deterministic batch nearest-hit 3D ray casts. Fans out across the persistent worker pool
/// when `requests.len() >= 16` with bit-exact parity to sequential `filtered_ray_cast`.
pub fn filtered_ray_cast_batch(
    world: &EngineWorld,
    requests: &[RayQuery3d],
) -> Result<Vec<Option<RayHit3d>>, String> {
    with_scene_batch(world, requests, |s, r| s.filtered_ray_cast_batch(world, r))
}

/// Deterministic batch boolean 3D ray intersection tests.
pub fn ray_intersects_batch(
    world: &EngineWorld,
    requests: &[RayQuery3d],
) -> Result<Vec<bool>, String> {
    with_scene_batch(world, requests, |s, r| s.ray_intersects_batch(world, r))
}

/// Deterministic batch 3D convex shape casts.
pub fn shape_cast_batch(
    world: &EngineWorld,
    requests: &[ShapeCastQuery3d],
) -> Result<Vec<Option<ShapeHit3d>>, String> {
    with_scene_batch(world, requests, |s, r| s.shape_cast_batch(world, r))
}

/// Deterministic batch 3D overlap queries.
pub fn overlap_batch(
    world: &EngineWorld,
    requests: &[OverlapQuery3d],
) -> Result<Vec<OverlapResult3d>, String> {
    with_scene_batch(world, requests, |s, r| s.overlap_batch(world, r))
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

    #[test]
    fn parallel_batch_3d_queries_match_sequential_bit_exact() {
        let count = 96usize;
        let ids: Vec<String> = (0..count)
            .map(|i| format!("b1000000-0000-4000-8000-{i:012}"))
            .collect();
        let mut entities = BTreeMap::new();
        for (i, id) in ids.iter().enumerate() {
            let x = (i % 12) as f32 * 2.5;
            let z = (i / 12) as f32 * 2.5;
            let mut def = box_entity([x, 0., z], [0., 0., 0., 1.], [1.5, 1.5, 1.5]);
            if i % 7 == 0 {
                def.components.insert(
                    COLLIDER.into(),
                    json!(AuthorCollider {
                        shape: "box".into(),
                        sensor: true,
                    }),
                );
            }
            entities.insert(id.clone(), def);
        }
        let scene = Scene {
            schema_version: 1,
            id: "b1000000-0000-4000-9000-000000000000".into(),
            label: "Parallel 3D batch query parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let engine = builder.build(scene, 5).unwrap();
        let world = engine.world();

        let ray_queries: Vec<RayQuery3d> = (0..64)
            .map(|i| {
                let target = i % count;
                let x = (target % 12) as f32 * 2.5;
                let z = (target / 12) as f32 * 2.5;
                RayQuery3d {
                    origin: [x, 8., z],
                    direction: [0., -1., 0.],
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
            .map(|q| filtered_ray_cast(world, q).unwrap())
            .collect();
        let par_rays = filtered_ray_cast_batch(world, &ray_queries).unwrap();
        assert_eq!(seq_rays.len(), par_rays.len());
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

        let shape_queries: Vec<ShapeCastQuery3d> = (0..48)
            .map(|i| {
                let target = i % count;
                let x = (target % 12) as f32 * 2.5;
                let z = (target / 12) as f32 * 2.5;
                ShapeCastQuery3d {
                    query: ShapeQuery3d {
                        shape: ConvexShape3d::Sphere { radius: 0.3 },
                        position: [x, 8., z],
                        ..Default::default()
                    },
                    direction: [0., -1., 0.],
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

        let overlap_queries: Vec<OverlapQuery3d> = (0..48)
            .map(|i| {
                let target = i % count;
                let x = (target % 12) as f32 * 2.5;
                let z = (target / 12) as f32 * 2.5;
                OverlapQuery3d {
                    query: ShapeQuery3d {
                        shape: ConvexShape3d::Sphere { radius: 1.5 },
                        position: [x, 0., z],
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

    #[test]
    fn bvh_broadphase_matches_linear_uuid_tie_breaking_and_invalidates_on_step() {
        let mut entities = BTreeMap::new();
        let mut ids = Vec::new();
        // Create 128 grid boxes + 8 coincident boxes at the origin (for t==0 and equal-distance ties).
        for i in 0..128usize {
            let id = format!("b0000000-0000-4000-8000-{i:012}");
            let x = (i % 16) as f32 * 2.5;
            let z = (i / 16) as f32 * 2.5;
            let mut entity = box_entity([x, 0., z], [0., 0., 0., 1.], [1., 1., 1.]);
            if i % 7 == 0 {
                entity.components.insert(
                    COLLIDER.into(),
                    json!(AuthorCollider {
                        shape: "box".into(),
                        sensor: true,
                    }),
                );
            }
            entities.insert(id.clone(), entity);
            ids.push(id);
        }
        // Coincident cluster at (100, 0, 100) with reversed spatial insertion order.
        let mut tie_ids = Vec::new();
        for k in 0..8usize {
            let id = format!("b1000000-0000-4000-8000-{k:012}");
            entities.insert(
                id.clone(),
                box_entity([100., 0., 100.], [0., 0., 0., 1.], [2., 2., 2.]),
            );
            tie_ids.push(id);
        }
        let scene = Scene {
            schema_version: 1,
            id: "b0000000-0000-4000-9000-000000000000".into(),
            label: "BVH 3D parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("test.bvh_invalidation_move")
                    .before("physics.step")
                    .writes("engine.transform3d@1"),
                |world, ctx| {
                    if ctx.tick == 0 {
                        world
                            .get_mut::<Transform>("b1000000-0000-4000-8000-000000000000")
                            .unwrap()
                            .translation = [200., 0., 200.];
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        let world = engine.world();
        let bvh_scene = QueryScene::from_world(world).unwrap();
        assert!(!bvh_scene.index.static_tier.nodes.is_empty());

        // Construct an equivalent un-indexed linear QueryIndex for direct oracle comparison.
        let linear_index = QueryIndex {
            id_arena: bvh_scene.index.id_arena.clone(),
            colliders: bvh_scene.index.colliders.clone(),
            link_to_entry: bvh_scene.index.link_to_entry.clone(),
            entry_to_dynamic_pos: bvh_scene.index.entry_to_dynamic_pos.clone(),
            static_tier: BvhTier3d {
                entries: (0..bvh_scene.index.colliders.len() as u32).collect(),
                nodes: Vec::new(),
                order: Vec::new(),
                parents: Vec::new(),
                leaf_nodes: Vec::new(),
                refit_count: 0,
            },
            dynamic_tier: BvhTier3d {
                entries: Vec::new(),
                nodes: Vec::new(),
                order: Vec::new(),
                parents: Vec::new(),
                leaf_nodes: Vec::new(),
                refit_count: 0,
            },
            static_build_count: 1,
        };
        let linear_scene = QueryScene {
            colliders: bvh_scene.colliders,
            index: &linear_index,
        };

        // 1. Equal-distance ray cast into coincident cluster must pick lowest UUID.
        let tie_ray = RayQuery3d {
            origin: [100., 10., 100.],
            direction: [0., -1., 0.],
            max_distance: 20.,
            ..Default::default()
        };
        let bvh_tie = bvh_scene.filtered_ray_cast_unchecked(&tie_ray).unwrap();
        let lin_tie = linear_scene.filtered_ray_cast_unchecked(&tie_ray).unwrap();
        assert_eq!(bvh_tie, lin_tie);
        assert_eq!(bvh_tie.unwrap().entity_id, tie_ids[0]);

        // 2. Origin-inside-multiple-colliders (toi == 0.0) must pick lowest UUID.
        let inside_ray = RayQuery3d {
            origin: [100., 0., 100.],
            direction: [1., 0., 0.],
            max_distance: 20.,
            ..Default::default()
        };
        let bvh_inside = bvh_scene.filtered_ray_cast_unchecked(&inside_ray).unwrap();
        let lin_inside = linear_scene
            .filtered_ray_cast_unchecked(&inside_ray)
            .unwrap();
        assert_eq!(bvh_inside, lin_inside);
        assert_eq!(bvh_inside.unwrap().entity_id, tie_ids[0]);

        // 3. Diagonal rays, axis-aligned rays, sensors, and exclusions across grid.
        for i in 0..64usize {
            let target = i * 2;
            let q = RayQuery3d {
                origin: [
                    (target % 16) as f32 * 2.5 - 3.0,
                    6.0,
                    (target / 16) as f32 * 2.5 - 2.0,
                ],
                direction: [0.3, -0.6, 0.2],
                max_distance: 40.,
                include_sensors: i % 3 == 0,
                excluded_entities: if i % 4 == 0 {
                    vec![ids[target].clone()]
                } else {
                    vec![]
                },
                ..Default::default()
            };
            assert_eq!(
                bvh_scene.filtered_ray_cast_unchecked(&q).unwrap(),
                linear_scene.filtered_ray_cast_unchecked(&q).unwrap()
            );
            assert_eq!(
                bvh_scene.ray_intersects_unchecked(&q).unwrap(),
                linear_scene.ray_intersects_unchecked(&q).unwrap()
            );
        }

        // 4. Shape cast equal-distance and initial-overlap UUID ties.
        for origin in [[100., 10., 100.], [100., 0., 100.], [5., 6., 5.]] {
            let q = ShapeCastQuery3d {
                query: ShapeQuery3d {
                    shape: ConvexShape3d::Sphere { radius: 0.3 },
                    position: origin,
                    ..Default::default()
                },
                direction: [0., -1., 0.],
                max_distance: 20.,
            };
            assert_eq!(
                bvh_scene.shape_cast_unchecked(&q).unwrap(),
                linear_scene.shape_cast_unchecked(&q).unwrap()
            );
        }

        // 5. Overlap with truncation preserves exact ascending UUID order and total_matches.
        let ov_q = OverlapQuery3d {
            query: ShapeQuery3d {
                shape: ConvexShape3d::Sphere { radius: 0.5 },
                position: [100., 0., 100.],
                ..Default::default()
            },
            limit: 3,
        };
        let bvh_ov = bvh_scene.overlap_unchecked(&ov_q).unwrap();
        let lin_ov = linear_scene.overlap_unchecked(&ov_q).unwrap();
        assert_eq!(bvh_ov, lin_ov);
        assert_eq!(bvh_ov.total_matches, 8);
        assert!(bvh_ov.truncated);
        assert_eq!(bvh_ov.entity_ids, tie_ids[..3]);

        // 6. Moving a collider and stepping invalidates the cached QueryIndex.
        engine.step(engine_core::InputState::default()).unwrap();
        let after_move = filtered_ray_cast(engine.world(), &tie_ray).unwrap();
        assert_eq!(after_move.unwrap().entity_id, tie_ids[1]);
    }

    #[test]
    fn wave50_stack_query_shapes_and_overlap_overflow_match_exact_bounds() {
        let mut entities = BTreeMap::new();
        // Place 40 coincident boxes at the origin to exercise the >32 overlap overflow path.
        for i in 0..40usize {
            let id = format!("c2000000-0000-4000-8000-{i:012}");
            entities.insert(id, box_entity([0., 0., 0.], [0., 0., 0., 1.], [2., 2., 2.]));
        }
        let scene = Scene {
            schema_version: 1,
            id: "c2000000-0000-4000-9000-000000000000".into(),
            label: "Wave50 stack shape and overlap overflow".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let engine = builder.build(scene, 50).unwrap();
        let world = engine.world();

        for shape in [
            ConvexShape3d::Sphere { radius: 0.4 },
            ConvexShape3d::Box {
                size: [0.8, 0.8, 0.8],
            },
            ConvexShape3d::Capsule {
                radius: 0.25,
                height: 1.0,
            },
        ] {
            let ov = overlap(
                world,
                &OverlapQuery3d {
                    query: ShapeQuery3d {
                        shape: shape.clone(),
                        position: [0., 0., 0.],
                        ..Default::default()
                    },
                    limit: 36,
                },
            )
            .unwrap();
            assert_eq!(ov.total_matches, 40);
            assert!(ov.truncated);
            assert_eq!(ov.entity_ids.len(), 36);
            assert!(ov.entity_ids.windows(2).all(|w| w[0] < w[1]));

            let hit = shape_cast(
                world,
                &ShapeCastQuery3d {
                    query: ShapeQuery3d {
                        shape,
                        position: [0., 6., 0.],
                        ..Default::default()
                    },
                    direction: [0., -1., 0.],
                    max_distance: 10.,
                },
            )
            .unwrap()
            .unwrap();
            assert_eq!(hit.entity_id, "c2000000-0000-4000-8000-000000000000");
        }

        // Invalid dimensions still reject with the exact convex dimension error.
        let invalid = overlap(
            world,
            &OverlapQuery3d {
                query: ShapeQuery3d {
                    shape: ConvexShape3d::Capsule {
                        radius: 0.5,
                        height: 0.5,
                    },
                    position: [0., 0., 0.],
                    ..Default::default()
                },
                limit: 8,
            },
        );
        assert!(invalid.is_err());
    }

    #[test]
    fn two_tier_persistent_query_index_matches_fresh_monolithic_across_motion_and_static_edits() {
        let mut entities = BTreeMap::new();
        let mut fixed_ids = Vec::new();
        let mut dyn_ids = Vec::new();

        // 36 fixed boxes (including sensors and a static+dynamic coincident tie cluster).
        for i in 0..36usize {
            let id = format!("f0000000-0000-4000-8000-{i:012}");
            let x = (i % 6) as f32 * 3.0;
            let z = (i / 6) as f32 * 3.0;
            let mut def = box_entity([x, 0., z], [0., 0., 0., 1.], [1.4, 1.4, 1.4]);
            if i % 9 == 0 {
                def.components.insert(
                    COLLIDER.into(),
                    json!(AuthorCollider {
                        shape: "box".into(),
                        sensor: true,
                    }),
                );
            }
            entities.insert(id.clone(), def);
            fixed_ids.push(id);
        }
        // Coincident fixed & dynamic boxes at (50, 0, 50) for mixed-tier tie-breaking.
        let tie_fixed = "f1000000-0000-4000-8000-000000000002".to_string();
        let tie_dyn_low = "f1000000-0000-4000-8000-000000000001".to_string();
        let tie_dyn_high = "f1000000-0000-4000-8000-000000000003".to_string();
        entities.insert(
            tie_fixed.clone(),
            box_entity([50., 0., 50.], [0., 0., 0., 1.], [2., 2., 2.]),
        );
        for id in [&tie_dyn_low, &tie_dyn_high] {
            let mut def = box_entity([50., 0., 50.], [0., 0., 0., 1.], [2., 2., 2.]);
            def.components.insert(
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: "dynamic".into(),
                    gravity_scale: 0.,
                    ..Default::default()
                }),
            );
            entities.insert(id.clone(), def);
        }
        // 24 moving dynamic boxes above the grid.
        for i in 0..24usize {
            let id = format!("f2000000-0000-4000-8000-{i:012}");
            let x = (i % 6) as f32 * 3.0 + 0.5;
            let z = (i / 6) as f32 * 3.0 + 0.5;
            let mut def = box_entity([x, 5.0 + (i % 3) as f32, z], [0., 0., 0., 1.], [1., 1., 1.]);
            def.components.insert(
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: "dynamic".into(),
                    velocity: [0.4, -0.5, -0.3],
                    ..Default::default()
                }),
            );
            entities.insert(id.clone(), def);
            dyn_ids.push(id);
        }

        let scene = Scene {
            schema_version: 1,
            id: "f0000000-0000-4000-9000-000000000000".into(),
            label: "Two-tier persistent 3D QueryIndex parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        let mut engine = builder.build(scene, 99).unwrap();

        // Warm QueryIndex at tick 0 and capture the static BVH buffer pointer.
        let (static_ptr, build_count) = {
            let s = QueryScene::from_world(engine.world()).unwrap();
            assert!(!s.index.static_tier.nodes.is_empty());
            assert!(!s.index.dynamic_tier.nodes.is_empty());
            (
                s.index.static_tier.nodes.as_ptr() as usize,
                s.index.static_build_count,
            )
        };
        assert_eq!(build_count, 1);

        let verify_against_fresh = |world: &EngineWorld| {
            let persistent = QueryScene::from_world(world).unwrap();
            let state = world.resource::<PhysicsState>().unwrap();
            let fresh_index = QueryIndex::build(state);
            let fresh = QueryScene {
                colliders: &state.world.colliders,
                index: &fresh_index,
            };
            // Mixed static+dynamic equal-distance ray tie & t==0 tie.
            for origin in [[50., 8., 50.], [50., 0., 50.]] {
                let q = RayQuery3d {
                    origin,
                    direction: [0., -1., 0.],
                    max_distance: 20.,
                    ..Default::default()
                };
                assert_eq!(
                    persistent.filtered_ray_cast_unchecked(&q).unwrap(),
                    fresh.filtered_ray_cast_unchecked(&q).unwrap()
                );
                let q_ex = RayQuery3d {
                    excluded_entities: vec![tie_dyn_low.clone()],
                    ..q
                };
                assert_eq!(
                    persistent.filtered_ray_cast_unchecked(&q_ex).unwrap(),
                    fresh.filtered_ray_cast_unchecked(&q_ex).unwrap()
                );
            }
            // Sweep grid rays, shape casts, and truncated overlaps.
            for i in 0..32usize {
                let x = (i % 8) as f32 * 2.2 - 1.0;
                let z = (i / 8) as f32 * 2.2 - 1.0;
                let rq = RayQuery3d {
                    origin: [x, 12.0, z],
                    direction: [0.15, -0.95, 0.2],
                    max_distance: 35.0,
                    include_sensors: i % 3 == 0,
                    ..Default::default()
                };
                assert_eq!(
                    persistent.filtered_ray_cast_unchecked(&rq).unwrap(),
                    fresh.filtered_ray_cast_unchecked(&rq).unwrap()
                );
                assert_eq!(
                    persistent.ray_intersects_unchecked(&rq).unwrap(),
                    fresh.ray_intersects_unchecked(&rq).unwrap()
                );
                let sq = ShapeCastQuery3d {
                    query: ShapeQuery3d {
                        shape: ConvexShape3d::Sphere { radius: 0.4 },
                        position: [x, 10.0, z],
                        ..Default::default()
                    },
                    direction: [0.1, -1.0, -0.1],
                    max_distance: 25.0,
                };
                assert_eq!(
                    persistent.shape_cast_unchecked(&sq).unwrap(),
                    fresh.shape_cast_unchecked(&sq).unwrap()
                );
                let oq = OverlapQuery3d {
                    query: ShapeQuery3d {
                        shape: ConvexShape3d::Sphere { radius: 2.2 },
                        position: if i == 0 { [50., 0., 50.] } else { [x, 1.0, z] },
                        ..Default::default()
                    },
                    limit: 2,
                };
                assert_eq!(
                    persistent.overlap_unchecked(&oq).unwrap(),
                    fresh.overlap_unchecked(&oq).unwrap()
                );
            }
        };

        // Step 15 ticks of dynamic motion: static BVH MUST remain persistent (same pointer!).
        for _ in 0..15 {
            engine.step(engine_core::InputState::default()).unwrap();
            let cur_ptr = QueryScene::from_world(engine.world())
                .unwrap()
                .index
                .static_tier
                .nodes
                .as_ptr() as usize;
            assert_eq!(
                cur_ptr, static_ptr,
                "static BVH must persist without rebuild across dynamic ticks"
            );
            verify_against_fresh(engine.world());
        }

        // Static edit (move a fixed collider) + structural edit (despawn a fixed collider).
        engine = engine
            .edited_candidate(|w| {
                w.get_mut::<Transform>(&fixed_ids[1]).unwrap().translation = [80., 0., 80.];
                w.despawn(&fixed_ids[2])?;
                Ok(())
            })
            .unwrap();
        engine.step(engine_core::InputState::default()).unwrap();
        verify_against_fresh(engine.world());
        let moved_hit = filtered_ray_cast(
            engine.world(),
            &RayQuery3d {
                origin: [80., 5., 80.],
                direction: [0., -1., 0.],
                max_distance: 10.,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(moved_hit.entity_id, fixed_ids[1]);
    }
}
