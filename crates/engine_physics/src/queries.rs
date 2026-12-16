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
/// Minimum batch size before 3D spatial queries fan out across the persistent worker pool.
pub const PARALLEL_QUERY_THRESHOLD3D: usize = 16;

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
/// Conservative padded AABB ray test returning `Some(tmin)` if the ray may hit
/// the padded AABB within `[0.0, max_toi]`. Guards against grazing-ray ULP error,
/// exact `t == max_toi` boundaries, and subnormal `1.0 / dir` overflow.
#[inline]
fn ray_aabb_tmin(ray: &Ray, inv_dir: Vector, aabb: Aabb, max_toi: f32) -> Option<f32> {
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
                return None;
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
                return None;
            }
        }
    }
    Some(tmin)
}

#[inline]
fn ray_may_hit_aabb(ray: &Ray, inv_dir: Vector, aabb: Aabb, max_toi: f32) -> bool {
    ray_aabb_tmin(ray, inv_dir, aabb, max_toi).is_some()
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

const BVH_THRESHOLD3D: usize = 16;
const BVH_LEAF_MAX3D: usize = 4;

#[derive(Clone, Copy)]
struct IndexedCollider3d {
    id_start: u32,
    id_len: u32,
    handle: ColliderHandle,
    aabb: Aabb,
    groups: InteractionGroups,
    is_sensor: bool,
}

#[derive(Clone, Copy)]
struct BvhNode3d {
    aabb: Aabb,
    /// When `count > 0`, leaf covering `order[first..first + count]`.
    /// When `count == 0`, internal node with children `first` and `first + 1`.
    first: u32,
    count: u32,
}

/// Derived, host-only deterministic AABB broadphase over enabled 3D colliders.
///
/// Entries in `colliders` are stored in ascending UUID order so `entry_idx` is
/// the exact canonical tie-breaking rank regardless of BVH traversal order.
/// Never serialized into checkpoints; lazily initialized on `&PhysicsState` and
/// invalidated on any solver or link mutation.
pub(crate) struct QueryIndex {
    id_arena: String,
    colliders: Vec<IndexedCollider3d>,
    nodes: Vec<BvhNode3d>,
    order: Vec<u32>,
}

impl QueryIndex {
    pub(crate) fn build(state: &PhysicsState) -> Self {
        let mut colliders = Vec::with_capacity(state.links.len());
        let mut id_arena = String::with_capacity(state.links.len().saturating_mul(36));
        for (id, link) in &state.links {
            if !link.enabled {
                continue;
            }
            let collider = &state.world.colliders[link.collider];
            let id_start = id_arena.len() as u32;
            id_arena.push_str(id);
            colliders.push(IndexedCollider3d {
                id_start,
                id_len: id.len() as u32,
                handle: link.collider,
                aabb: collider.compute_aabb(),
                groups: collider.collision_groups(),
                is_sensor: collider.is_sensor(),
            });
        }
        let (nodes, order) = if colliders.len() >= BVH_THRESHOLD3D {
            Self::build_bvh(&colliders)
        } else {
            (Vec::new(), Vec::new())
        };
        Self {
            id_arena,
            colliders,
            nodes,
            order,
        }
    }

    fn build_bvh(colliders: &[IndexedCollider3d]) -> (Vec<BvhNode3d>, Vec<u32>) {
        let n = colliders.len();
        let mut order: Vec<u32> = (0..n as u32).collect();
        let centroids: Vec<[f32; 3]> = colliders
            .iter()
            .map(|c| {
                let mid = (c.aabb.mins + c.aabb.maxs) * 0.5;
                [mid.x, mid.y, mid.z]
            })
            .collect();
        let mut nodes = Vec::with_capacity((n / 2).max(1) * 2);
        nodes.push(BvhNode3d {
            aabb: colliders[0].aabb,
            first: 0,
            count: n as u32,
        });
        Self::build_node(0, 0, n, colliders, &centroids, &mut order, &mut nodes);
        (nodes, order)
    }

    fn build_node(
        node_idx: usize,
        start: usize,
        end: usize,
        colliders: &[IndexedCollider3d],
        centroids: &[[f32; 3]],
        order: &mut [u32],
        nodes: &mut Vec<BvhNode3d>,
    ) {
        let mut aabb = colliders[order[start] as usize].aabb;
        let first_c = centroids[order[start] as usize];
        let mut cmin = first_c;
        let mut cmax = first_c;
        for &idx in &order[start + 1..end] {
            let entry = &colliders[idx as usize];
            aabb.merge(&entry.aabb);
            let c = centroids[idx as usize];
            for axis in 0..3 {
                if c[axis] < cmin[axis] {
                    cmin[axis] = c[axis];
                }
                if c[axis] > cmax[axis] {
                    cmax[axis] = c[axis];
                }
            }
        }
        let count = end - start;
        if count <= BVH_LEAF_MAX3D {
            order[start..end].sort_unstable();
            nodes[node_idx] = BvhNode3d {
                aabb,
                first: start as u32,
                count: count as u32,
            };
            return;
        }
        let extents = [cmax[0] - cmin[0], cmax[1] - cmin[1], cmax[2] - cmin[2]];
        let mut axis = 0usize;
        if extents[1] > extents[axis] {
            axis = 1;
        }
        if extents[2] > extents[axis] {
            axis = 2;
        }
        let mid = count / 2;
        order[start..end].select_nth_unstable_by(mid, |&a, &b| {
            centroids[a as usize][axis]
                .total_cmp(&centroids[b as usize][axis])
                .then_with(|| a.cmp(&b))
        });
        let left_idx = nodes.len();
        nodes.push(BvhNode3d {
            aabb,
            first: 0,
            count: 0,
        });
        nodes.push(BvhNode3d {
            aabb,
            first: 0,
            count: 0,
        });
        nodes[node_idx] = BvhNode3d {
            aabb,
            first: left_idx as u32,
            count: 0,
        };
        Self::build_node(
            left_idx,
            start,
            start + mid,
            colliders,
            centroids,
            order,
            nodes,
        );
        Self::build_node(
            left_idx + 1,
            start + mid,
            end,
            colliders,
            centroids,
            order,
            nodes,
        );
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

    fn prepare_ray_params(query: &RayQuery3d) -> Result<(Ray, Vector, InteractionGroups), String> {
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
        let dir = direction.normalize();
        let ray = Ray::new(origin, dir);
        let inv_dir = Vector::new(1.0 / dir.x, 1.0 / dir.y, 1.0 / dir.z);
        let groups = InteractionGroups::new(
            Group::from_bits_retain(query.memberships),
            Group::from_bits_retain(query.filter),
            InteractionTestMode::And,
        );
        Ok((ray, inv_dir, groups))
    }

    fn prepare_shape_params(
        query: &ShapeQuery3d,
    ) -> Result<(SharedShape, Pose, InteractionGroups), String> {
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

    fn filtered_ray_cast_unchecked(&self, query: &RayQuery3d) -> Result<Option<RayHit3d>, String> {
        let (ray, inv_dir, groups) = Self::prepare_ray_params(query)?;
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(None);
        }
        let mut best_toi = query.max_distance;
        let mut nearest: Option<(u32, rapier3d::parry::query::RayIntersection)> = None;

        let test_entry =
            |entry_idx: u32,
             best_toi: &mut f32,
             nearest: &mut Option<(u32, rapier3d::parry::query::RayIntersection)>| {
                let entry = &entries[entry_idx as usize];
                if !self.allows_ray_entry(query, groups, entry)
                    || !ray_may_hit_aabb(&ray, inv_dir, entry.aabb, *best_toi)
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

        if self.index.nodes.is_empty() {
            for entry_idx in 0..entries.len() as u32 {
                test_entry(entry_idx, &mut best_toi, &mut nearest);
                if best_toi == 0.0 {
                    break;
                }
            }
        } else {
            let nodes = &self.index.nodes;
            let order = &self.index.order;
            let mut stack = [(0u32, 0.0f32); 64];
            let mut sp = 0usize;
            if let Some(root_t) = ray_aabb_tmin(&ray, inv_dir, nodes[0].aabb, best_toi) {
                stack[sp] = (0, root_t);
                sp += 1;
            }
            while sp > 0 {
                sp -= 1;
                let (node_idx, node_tmin) = stack[sp];
                if node_tmin > best_toi {
                    continue;
                }
                let node = &nodes[node_idx as usize];
                if node.count > 0 {
                    let start = node.first as usize;
                    let end = start + node.count as usize;
                    for &entry_idx in &order[start..end] {
                        test_entry(entry_idx, &mut best_toi, &mut nearest);
                    }
                    if best_toi == 0.0 && nearest.as_ref().is_some_and(|(idx, _)| *idx == 0) {
                        break;
                    }
                } else {
                    let left = node.first;
                    let right = left + 1;
                    let lt = ray_aabb_tmin(&ray, inv_dir, nodes[left as usize].aabb, best_toi);
                    let rt = ray_aabb_tmin(&ray, inv_dir, nodes[right as usize].aabb, best_toi);
                    match (lt, rt) {
                        (Some(lt), Some(rt)) => {
                            if lt <= rt {
                                stack[sp] = (right, rt);
                                stack[sp + 1] = (left, lt);
                            } else {
                                stack[sp] = (left, lt);
                                stack[sp + 1] = (right, rt);
                            }
                            sp += 2;
                        }
                        (Some(lt), None) => {
                            stack[sp] = (left, lt);
                            sp += 1;
                        }
                        (None, Some(rt)) => {
                            stack[sp] = (right, rt);
                            sp += 1;
                        }
                        (None, None) => {}
                    }
                }
            }
        }

        Ok(nearest.map(|(entry_idx, hit)| RayHit3d {
            entity_id: self.index.id_of(&entries[entry_idx as usize]).to_owned(),
            distance: hit.time_of_impact,
            point: (ray.origin + ray.dir * hit.time_of_impact).to_array(),
            normal: hit.normal.to_array(),
        }))
    }

    fn ray_intersects_unchecked(&self, query: &RayQuery3d) -> Result<bool, String> {
        let (ray, inv_dir, groups) = Self::prepare_ray_params(query)?;
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(false);
        }
        let max_toi = query.max_distance;
        let hits_entry = |entry_idx: u32| -> bool {
            let entry = &entries[entry_idx as usize];
            if !self.allows_ray_entry(query, groups, entry)
                || !ray_may_hit_aabb(&ray, inv_dir, entry.aabb, max_toi)
            {
                return false;
            }
            let collider = &self.colliders[entry.handle];
            collider
                .shape()
                .cast_ray(collider.position(), &ray, max_toi, true)
                .is_some()
        };

        if self.index.nodes.is_empty() {
            for entry_idx in 0..entries.len() as u32 {
                if hits_entry(entry_idx) {
                    return Ok(true);
                }
            }
            return Ok(false);
        }

        let nodes = &self.index.nodes;
        let order = &self.index.order;
        let mut stack = [0u32; 64];
        let mut sp = 0usize;
        if ray_aabb_tmin(&ray, inv_dir, nodes[0].aabb, max_toi).is_some() {
            stack[sp] = 0;
            sp += 1;
        }
        while sp > 0 {
            sp -= 1;
            let node = &nodes[stack[sp] as usize];
            if node.count > 0 {
                let start = node.first as usize;
                let end = start + node.count as usize;
                for &entry_idx in &order[start..end] {
                    if hits_entry(entry_idx) {
                        return Ok(true);
                    }
                }
            } else {
                let left = node.first;
                let right = left + 1;
                let lt = ray_aabb_tmin(&ray, inv_dir, nodes[left as usize].aabb, max_toi);
                let rt = ray_aabb_tmin(&ray, inv_dir, nodes[right as usize].aabb, max_toi);
                match (lt, rt) {
                    (Some(lt), Some(rt)) => {
                        if lt <= rt {
                            stack[sp] = right;
                            stack[sp + 1] = left;
                        } else {
                            stack[sp] = left;
                            stack[sp + 1] = right;
                        }
                        sp += 2;
                    }
                    (Some(_), None) => {
                        stack[sp] = left;
                        sp += 1;
                    }
                    (None, Some(_)) => {
                        stack[sp] = right;
                        sp += 1;
                    }
                    (None, None) => {}
                }
            }
        }
        Ok(false)
    }

    fn shape_cast_unchecked(&self, query: &ShapeCastQuery3d) -> Result<Option<ShapeHit3d>, String> {
        self.shape_cast_with_geometry_unchecked(query, None)
    }

    fn shape_cast_with_geometry_unchecked(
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
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query)?;
        let shape = geometry.unwrap_or(shape);
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(None);
        }
        let start_bounds = shape.compute_aabb(&pose);
        let start_bounds_padded = start_bounds.loosened(1e-4);
        let start_center = (start_bounds.mins + start_bounds.maxs) * 0.5;
        let half_extents = (start_bounds.maxs - start_bounds.mins) * 0.5 + Vector::splat(1e-4);
        let sweep_ray = Ray::new(start_center, direction);
        let sweep_inv_dir = Vector::new(1.0 / direction.x, 1.0 / direction.y, 1.0 / direction.z);
        let mut best_toi = query.max_distance;
        let mut end_pose = pose;
        end_pose.translation += direction * best_toi;
        let mut swept_bounds = start_bounds
            .merged(&shape.compute_aabb(&end_pose))
            .loosened(1e-4);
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
                    shape.as_ref(),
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
                let mut next_end = pose;
                next_end.translation += direction * *best_toi;
                *swept_bounds = start_bounds
                    .merged(&shape.compute_aabb(&next_end))
                    .loosened(1e-4);
            }
            Ok(())
        };

        if self.index.nodes.is_empty() {
            for entry_idx in 0..entries.len() as u32 {
                test_entry(entry_idx, &mut best_toi, &mut swept_bounds, &mut nearest)?;
                if best_toi == 0.0 {
                    break;
                }
            }
        } else {
            let expanded =
                |aabb: Aabb| Aabb::new(aabb.mins - half_extents, aabb.maxs + half_extents);
            let nodes = &self.index.nodes;
            let order = &self.index.order;
            let mut stack = [(0u32, 0.0f32); 64];
            let mut sp = 0usize;
            if let Some(root_t) =
                ray_aabb_tmin(&sweep_ray, sweep_inv_dir, expanded(nodes[0].aabb), best_toi)
            {
                stack[sp] = (0, root_t);
                sp += 1;
            }
            while sp > 0 {
                sp -= 1;
                let (node_idx, node_tmin) = stack[sp];
                if node_tmin > best_toi {
                    continue;
                }
                let node = &nodes[node_idx as usize];
                if !swept_bounds.intersects(&node.aabb) {
                    continue;
                }
                if node.count > 0 {
                    let start = node.first as usize;
                    let end = start + node.count as usize;
                    for &entry_idx in &order[start..end] {
                        test_entry(entry_idx, &mut best_toi, &mut swept_bounds, &mut nearest)?;
                    }
                    if best_toi == 0.0 && nearest.as_ref().is_some_and(|hit| hit.entry_idx == 0) {
                        break;
                    }
                } else {
                    let left = node.first;
                    let right = left + 1;
                    let lt = ray_aabb_tmin(
                        &sweep_ray,
                        sweep_inv_dir,
                        expanded(nodes[left as usize].aabb),
                        best_toi,
                    );
                    let rt = ray_aabb_tmin(
                        &sweep_ray,
                        sweep_inv_dir,
                        expanded(nodes[right as usize].aabb),
                        best_toi,
                    );
                    match (lt, rt) {
                        (Some(lt), Some(rt)) => {
                            if lt <= rt {
                                stack[sp] = (right, rt);
                                stack[sp + 1] = (left, lt);
                            } else {
                                stack[sp] = (left, lt);
                                stack[sp + 1] = (right, rt);
                            }
                            sp += 2;
                        }
                        (Some(lt), None) => {
                            stack[sp] = (left, lt);
                            sp += 1;
                        }
                        (None, Some(rt)) => {
                            stack[sp] = (right, rt);
                            sp += 1;
                        }
                        (None, None) => {}
                    }
                }
            }
        }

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
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query)?;
        let entries = &self.index.colliders;
        if entries.is_empty() {
            return Ok(OverlapResult3d {
                truncated: false,
                entity_ids: Vec::new(),
                total_matches: 0,
            });
        }
        let query_bounds = shape.compute_aabb(&pose);
        let mut matched_indices: Vec<u32> = Vec::new();

        let mut test_entry = |entry_idx: u32| -> Result<(), String> {
            let entry = &entries[entry_idx as usize];
            if !self.allows_entry(&query.query.filter, groups, entry)
                || !query_bounds.intersects(&entry.aabb)
            {
                return Ok(());
            }
            let collider = &self.colliders[entry.handle];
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
                matched_indices.push(entry_idx);
            }
            Ok(())
        };

        if self.index.nodes.is_empty() {
            for entry_idx in 0..entries.len() as u32 {
                test_entry(entry_idx)?;
            }
        } else {
            let nodes = &self.index.nodes;
            let order = &self.index.order;
            let mut stack = [0u32; 64];
            let mut sp = 0usize;
            if query_bounds.intersects(&nodes[0].aabb) {
                stack[sp] = 0;
                sp += 1;
            }
            while sp > 0 {
                sp -= 1;
                let node = &nodes[stack[sp] as usize];
                if node.count > 0 {
                    let start = node.first as usize;
                    let end = start + node.count as usize;
                    for &entry_idx in &order[start..end] {
                        test_entry(entry_idx)?;
                    }
                } else {
                    let left = node.first;
                    let right = left + 1;
                    if query_bounds.intersects(&nodes[right as usize].aabb) {
                        stack[sp] = right;
                        sp += 1;
                    }
                    if query_bounds.intersects(&nodes[left as usize].aabb) {
                        stack[sp] = left;
                        sp += 1;
                    }
                }
            }
            if matched_indices.len() > 1 {
                matched_indices.sort_unstable();
            }
        }

        let total_matches = matched_indices.len();
        let entity_ids: Vec<String> = matched_indices
            .into_iter()
            .take(query.limit)
            .map(|idx| self.index.id_of(&entries[idx as usize]).to_owned())
            .collect();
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
        for query in requests {
            if query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
                || query.excluded_entities.iter().any(|id| !world.contains(id))
            {
                return Err(
                    "3D ray requires bounded origin/direction/distance and at most 64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD3D {
            return requests
                .iter()
                .map(|query| self.filtered_ray_cast_unchecked(query))
                .collect();
        }
        let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
        crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
            self.filtered_ray_cast_unchecked(&requests[idx])
        })
    }

    pub fn ray_intersects_batch(
        &self,
        world: &EngineWorld,
        requests: &[RayQuery3d],
    ) -> Result<Vec<bool>, String> {
        for query in requests {
            if query.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
                || query.excluded_entities.iter().any(|id| !world.contains(id))
            {
                return Err(
                    "3D ray requires bounded origin/direction/distance and at most 64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD3D {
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
        requests: &[ShapeCastQuery3d],
    ) -> Result<Vec<Option<ShapeHit3d>>, String> {
        for query in requests {
            if query.query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
                || query
                    .query
                    .filter
                    .excluded_entities
                    .iter()
                    .any(|id| !world.contains(id))
            {
                return Err(
                    "3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD3D {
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
        requests: &[OverlapQuery3d],
    ) -> Result<Vec<OverlapResult3d>, String> {
        for query in requests {
            if query.query.filter.excluded_entities.len() > MAX_QUERY_EXCLUSIONS3D
                || query
                    .query
                    .filter
                    .excluded_entities
                    .iter()
                    .any(|id| !world.contains(id))
            {
                return Err(
                    "3D shape queries require world position within +/-100000, unit XYZW rotation and at most 64 existing entity exclusions"
                        .into(),
                );
            }
        }
        if requests.len() < PARALLEL_QUERY_THRESHOLD3D {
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

/// Deterministic batch nearest-hit 3D ray casts. Fans out across the persistent worker pool
/// when `requests.len() >= 16` with bit-exact parity to sequential `filtered_ray_cast`.
pub fn filtered_ray_cast_batch(
    world: &EngineWorld,
    requests: &[RayQuery3d],
) -> Result<Vec<Option<RayHit3d>>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics3dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene::from_world(world)?;
    scene.filtered_ray_cast_batch(world, requests)
}

/// Deterministic batch boolean 3D ray intersection tests.
pub fn ray_intersects_batch(
    world: &EngineWorld,
    requests: &[RayQuery3d],
) -> Result<Vec<bool>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics3dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene::from_world(world)?;
    scene.ray_intersects_batch(world, requests)
}

/// Deterministic batch 3D convex shape casts.
pub fn shape_cast_batch(
    world: &EngineWorld,
    requests: &[ShapeCastQuery3d],
) -> Result<Vec<Option<ShapeHit3d>>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics3dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene::from_world(world)?;
    scene.shape_cast_batch(world, requests)
}

/// Deterministic batch 3D overlap queries.
pub fn overlap_batch(
    world: &EngineWorld,
    requests: &[OverlapQuery3d],
) -> Result<Vec<OverlapResult3d>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics3dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene::from_world(world)?;
    scene.overlap_batch(world, requests)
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
        assert!(!bvh_scene.index.nodes.is_empty());

        // Construct an equivalent un-indexed linear QueryIndex for direct oracle comparison.
        let linear_index = QueryIndex {
            id_arena: bvh_scene.index.id_arena.clone(),
            colliders: bvh_scene.index.colliders.clone(),
            nodes: Vec::new(),
            order: Vec::new(),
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
}
