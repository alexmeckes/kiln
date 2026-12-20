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
    validate_ray_exclusions(world, query)?;
    let scene = QueryScene2d::from_world(world)?;
    scene.ray_cast_unchecked(query)
}

/// Test whether any completed collider blocks the ray. Shares the exact filters,
/// solid-origin behavior and geometry predicate with `ray_cast`, but stops at
/// the first hit. It neither selects a nearest collider nor allocates a receipt.
pub fn ray_intersects(world: &EngineWorld, query: &RayQuery2d) -> Result<bool, String> {
    ray_intersects_borrowed(
        world,
        query.origin,
        query.direction,
        query.max_distance,
        query.include_sensors,
        query.memberships,
        query.filter,
        &query.excluded_entities,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ray_intersects_borrowed(
    world: &EngineWorld,
    origin: [f32; 2],
    direction: [f32; 2],
    max_distance: f32,
    include_sensors: bool,
    memberships: u32,
    filter: u32,
    excluded_entities: &[String],
) -> Result<bool, String> {
    let (ray, inv_dir, groups) = prepare_ray_parts(
        origin,
        direction,
        max_distance,
        memberships,
        filter,
        excluded_entities,
    )?;
    if excluded_entities.iter().any(|id| !world.contains(id)) {
        return Err(
            "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions"
                .into(),
        );
    }
    let scene = QueryScene2d::from_world(world)?;
    Ok(scene.ray_intersects_prepared(
        ray,
        inv_dir,
        max_distance,
        include_sensors,
        groups,
        excluded_entities,
    ))
}

fn validate_ray_exclusions(world: &EngineWorld, query: &RayQuery2d) -> Result<(), String> {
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
    Ok(())
}

fn prepare_ray_parts(
    origin: [f32; 2],
    direction: [f32; 2],
    max_distance: f32,
    memberships: u32,
    filter: u32,
    excluded_entities: &[String],
) -> Result<(Ray, [f32; 2], InteractionGroups), String> {
    let origin = Vector::from_array(origin);
    let direction = Vector::from_array(direction);
    if !origin.is_finite()
        || origin.abs().max_element() > 100000.
        || !direction.is_finite()
        || !direction.length_squared().is_finite()
        || direction.length_squared() < 1e-12
        || !bounded(max_distance, 0., 100000.)
        || excluded_entities.len() > MAX_QUERY_EXCLUSIONS2D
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
        Group::from_bits_retain(memberships),
        Group::from_bits_retain(filter),
        InteractionTestMode::And,
    );
    Ok((ray, inv_dir, groups))
}

#[inline]
fn ray_aabb_tmin_with_origin_max(
    ray: &Ray,
    inv_dir: [f32; 2],
    origin_max: f32,
    aabb: &Aabb,
    max_toi: f32,
) -> Option<f32> {
    let extent = aabb
        .mins
        .abs()
        .max(aabb.maxs.abs())
        .max_element()
        .max(origin_max);
    let pad = extent * 1e-4;
    let min_x = aabb.mins.x - pad;
    let max_x = aabb.maxs.x + pad;
    let min_y = aabb.mins.y - pad;
    let max_y = aabb.maxs.y + pad;

    let mut tmin = 0.0_f32;
    let mut tmax = max_toi + pad;

    if ray.dir.x == 0.0 || !inv_dir[0].is_finite() {
        if ray.origin.x < min_x || ray.origin.x > max_x {
            return None;
        }
    } else {
        let t0 = (min_x - ray.origin.x) * inv_dir[0];
        let t1 = (max_x - ray.origin.x) * inv_dir[0];
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return None;
        }
    }

    if ray.dir.y == 0.0 || !inv_dir[1].is_finite() {
        if ray.origin.y < min_y || ray.origin.y > max_y {
            return None;
        }
    } else {
        let t0 = (min_y - ray.origin.y) * inv_dir[1];
        let t1 = (max_y - ray.origin.y) * inv_dir[1];
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        tmin = tmin.max(lo);
        tmax = tmax.min(hi);
        if tmin > tmax {
            return None;
        }
    }

    (tmin <= max_toi + pad && tmax >= 0.0).then_some(tmin)
}

#[inline]
fn ray_aabb_tmin(ray: &Ray, inv_dir: [f32; 2], aabb: &Aabb, max_toi: f32) -> Option<f32> {
    let origin_max = ray.origin.abs().max_element().max(1.0);
    ray_aabb_tmin_with_origin_max(ray, inv_dir, origin_max, aabb, max_toi)
}

#[inline]
fn ray_may_hit_aabb_with_origin_max(
    ray: &Ray,
    inv_dir: [f32; 2],
    origin_max: f32,
    aabb: &Aabb,
    max_toi: f32,
) -> bool {
    ray_aabb_tmin_with_origin_max(ray, inv_dir, origin_max, aabb, max_toi).is_some()
}

fn validate_shape_exclusions(world: &EngineWorld, query: &ShapeQuery2d) -> Result<(), String> {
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
    Ok(())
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
    validate_shape_exclusions(world, &query.query)?;
    let scene = QueryScene2d::from_world(world)?;
    scene.shape_cast_unchecked(query)
}

/// Report touching or overlapping bodies in stable UUID order. A compound body
/// appears once. Filtering is geometric, including one-way platforms and tiles;
/// character-motor one-way policy never changes query geometry.
pub fn overlap(world: &EngineWorld, query: &OverlapQuery2d) -> Result<OverlapResult2d, String> {
    if !(1..=MAX_OVERLAP_RESULTS2D).contains(&query.limit) {
        return Err("2D overlap result limit must be 1..256".into());
    }
    validate_shape_exclusions(world, &query.query)?;
    let scene = QueryScene2d::from_world(world)?;
    scene.overlap_unchecked(query)
}

const BVH_THRESHOLD2D: usize = 16;
const BVH_LEAF_MAX2D: usize = 4;

#[derive(Clone, Copy)]
struct IndexedCollider2d {
    id_start: u32,
    id_len: u32,
    handle: ColliderHandle,
    aabb: Aabb,
    groups: InteractionGroups,
    is_sensor: bool,
}

#[derive(Clone, Copy)]
struct BvhNode2d {
    aabb: Aabb,
    /// When `count > 0`, leaf covering `order[first..first + count]`.
    /// When `count == 0`, internal node with children `first` and `first + 1`.
    first: u32,
    count: u32,
}

/// Derived, host-only deterministic AABB broadphase over enabled 2D colliders.
///
/// Entries in `colliders` are stored in ascending UUID order so `entry_idx` is
/// the exact canonical tie-breaking rank regardless of BVH traversal order.
/// Never serialized into checkpoints; lazily initialized on `&PhysicsState` and
/// invalidated on any solver or link mutation.
pub(crate) struct QueryIndex {
    id_arena: String,
    colliders: Vec<IndexedCollider2d>,
    nodes: Vec<BvhNode2d>,
    order: Vec<u32>,
    all_memberships: Group,
    all_filters: Group,
    solid_memberships: Group,
    solid_filters: Group,
}

impl QueryIndex {
    pub(crate) fn build(state: &PhysicsState) -> Self {
        let mut colliders = Vec::with_capacity(state.links.len());
        let mut id_arena = String::with_capacity(state.links.len().saturating_mul(36));
        let mut all_memberships = Group::NONE;
        let mut all_filters = Group::NONE;
        let mut solid_memberships = Group::NONE;
        let mut solid_filters = Group::NONE;
        for (id, link) in &state.links {
            if !link.enabled {
                continue;
            }
            let collider = &state.world.colliders[link.collider];
            let id_start = id_arena.len() as u32;
            id_arena.push_str(id);
            let groups = collider.collision_groups();
            let is_sensor = collider.is_sensor();
            all_memberships |= groups.memberships;
            all_filters |= groups.filter;
            if !is_sensor {
                solid_memberships |= groups.memberships;
                solid_filters |= groups.filter;
            }
            colliders.push(IndexedCollider2d {
                id_start,
                id_len: id.len() as u32,
                handle: link.collider,
                aabb: collider.compute_aabb(),
                groups,
                is_sensor,
            });
        }
        let (nodes, order) = if colliders.len() >= BVH_THRESHOLD2D {
            Self::build_bvh(&colliders)
        } else {
            (Vec::new(), Vec::new())
        };
        Self {
            id_arena,
            colliders,
            nodes,
            order,
            all_memberships,
            all_filters,
            solid_memberships,
            solid_filters,
        }
    }

    fn build_bvh(colliders: &[IndexedCollider2d]) -> (Vec<BvhNode2d>, Vec<u32>) {
        let n = colliders.len();
        let mut order: Vec<u32> = (0..n as u32).collect();
        let centroids: Vec<[f32; 2]> = colliders
            .iter()
            .map(|c| {
                let mid = (c.aabb.mins + c.aabb.maxs) * 0.5;
                [mid.x, mid.y]
            })
            .collect();
        let mut nodes = Vec::with_capacity((n / 2).max(1) * 2);
        nodes.push(BvhNode2d {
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
        colliders: &[IndexedCollider2d],
        centroids: &[[f32; 2]],
        order: &mut [u32],
        nodes: &mut Vec<BvhNode2d>,
    ) {
        let mut aabb = colliders[order[start] as usize].aabb;
        let first_c = centroids[order[start] as usize];
        let mut cmin = first_c;
        let mut cmax = first_c;
        for &idx in &order[start + 1..end] {
            let entry = &colliders[idx as usize];
            aabb.merge(&entry.aabb);
            let c = centroids[idx as usize];
            if c[0] < cmin[0] {
                cmin[0] = c[0];
            }
            if c[0] > cmax[0] {
                cmax[0] = c[0];
            }
            if c[1] < cmin[1] {
                cmin[1] = c[1];
            }
            if c[1] > cmax[1] {
                cmax[1] = c[1];
            }
        }
        let count = end - start;
        if count <= BVH_LEAF_MAX2D {
            order[start..end].sort_unstable();
            nodes[node_idx] = BvhNode2d {
                aabb,
                first: start as u32,
                count: count as u32,
            };
            return;
        }
        let axis = usize::from((cmax[1] - cmin[1]) > (cmax[0] - cmin[0]));
        let mid = count / 2;
        order[start..end].select_nth_unstable_by(mid, |&a, &b| {
            centroids[a as usize][axis]
                .total_cmp(&centroids[b as usize][axis])
                .then_with(|| a.cmp(&b))
        });
        let left_idx = nodes.len();
        nodes.push(BvhNode2d {
            aabb,
            first: 0,
            count: 0,
        });
        nodes.push(BvhNode2d {
            aabb,
            first: 0,
            count: 0,
        });
        nodes[node_idx] = BvhNode2d {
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
    fn id_of(&self, entry: &IndexedCollider2d) -> &str {
        let start = entry.id_start as usize;
        &self.id_arena[start..start + entry.id_len as usize]
    }

    #[inline]
    fn may_match_groups(&self, include_sensors: bool, groups: InteractionGroups) -> bool {
        let (m, f) = if include_sensors {
            (self.all_memberships, self.all_filters)
        } else {
            (self.solid_memberships, self.solid_filters)
        };
        groups.memberships.intersects(f) && m.intersects(groups.filter)
    }

    #[inline]
    fn resolve_exclusions(&self, excluded_entities: &[String]) -> ResolvedExclusions {
        let mut out = ResolvedExclusions {
            indices: [0; MAX_QUERY_EXCLUSIONS2D],
            len: 0,
        };
        if excluded_entities.is_empty() || self.colliders.is_empty() {
            return out;
        }
        let first_id = self.id_of(&self.colliders[0]);
        let last_id = self.id_of(self.colliders.last().unwrap());
        for ex in excluded_entities {
            let ex_str = ex.as_str();
            if ex_str < first_id || ex_str > last_id {
                continue;
            }
            if let Ok(idx) = self
                .colliders
                .binary_search_by(|entry| self.id_of(entry).cmp(ex_str))
            {
                out.indices[out.len as usize] = idx as u32;
                out.len += 1;
            }
        }
        out
    }
}

struct ResolvedExclusions {
    indices: [u32; MAX_QUERY_EXCLUSIONS2D],
    len: u8,
}

impl ResolvedExclusions {
    #[inline]
    fn contains(&self, entry_idx: u32) -> bool {
        let len = self.len as usize;
        let mut i = 0;
        while i < len {
            if self.indices[i] == entry_idx {
                return true;
            }
            i += 1;
        }
        false
    }
}

/// Immutable, UUID-ordered flat view of enabled 2D colliders with a deterministic
/// AABB BVH broadphase cached on `PhysicsState`.
pub struct QueryScene2d<'a> {
    colliders: &'a ColliderSet,
    index: &'a QueryIndex,
}

impl<'a> QueryScene2d<'a> {
    pub fn from_world(world: &'a EngineWorld) -> Result<Self, String> {
        let state = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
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
    fn allows_resolved(
        include_sensors: bool,
        groups: InteractionGroups,
        excluded: &ResolvedExclusions,
        entry_idx: u32,
        entry: &IndexedCollider2d,
    ) -> bool {
        (include_sensors || !entry.is_sensor)
            && groups.test(entry.groups)
            && (excluded.len == 0 || !excluded.contains(entry_idx))
    }

    fn prepare_ray_params(
        query: &RayQuery2d,
    ) -> Result<(Ray, [f32; 2], InteractionGroups), String> {
        prepare_ray_parts(
            query.origin,
            query.direction,
            query.max_distance,
            query.memberships,
            query.filter,
            &query.excluded_entities,
        )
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
        let entries = &self.index.colliders;
        if entries.is_empty() || !self.index.may_match_groups(query.include_sensors, groups) {
            return Ok(None);
        }
        let excluded = self.index.resolve_exclusions(&query.excluded_entities);
        let origin_max = ray.origin.abs().max_element().max(1.0);
        let mut best_toi = query.max_distance;
        let mut nearest: Option<(u32, rapier2d::parry::query::RayIntersection)> = None;

        let test_entry =
            |entry_idx: u32,
             best_toi: &mut f32,
             nearest: &mut Option<(u32, rapier2d::parry::query::RayIntersection)>| {
                let entry = &entries[entry_idx as usize];
                if !Self::allows_resolved(
                    query.include_sensors,
                    groups,
                    &excluded,
                    entry_idx,
                    entry,
                ) || !ray_may_hit_aabb_with_origin_max(
                    &ray,
                    inv_dir,
                    origin_max,
                    &entry.aabb,
                    *best_toi,
                ) {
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
                if best_toi == 0.0 && nearest.is_some() {
                    break;
                }
            }
        } else {
            let nodes = &self.index.nodes;
            let order = &self.index.order;
            let mut stack = [(0u32, 0.0f32); 64];
            let mut sp = 0usize;
            if let Some(root_t) =
                ray_aabb_tmin_with_origin_max(&ray, inv_dir, origin_max, &nodes[0].aabb, best_toi)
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
                    let lt = ray_aabb_tmin_with_origin_max(
                        &ray,
                        inv_dir,
                        origin_max,
                        &nodes[left as usize].aabb,
                        best_toi,
                    );
                    let rt = ray_aabb_tmin_with_origin_max(
                        &ray,
                        inv_dir,
                        origin_max,
                        &nodes[right as usize].aabb,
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

        Ok(nearest.map(|(entry_idx, hit)| RayHit2d {
            entity_id: self.index.id_of(&entries[entry_idx as usize]).to_owned(),
            distance: hit.time_of_impact,
            point: (ray.origin + ray.dir * hit.time_of_impact).to_array(),
            normal: hit.normal.to_array(),
        }))
    }

    fn ray_intersects_prepared(
        &self,
        ray: Ray,
        inv_dir: [f32; 2],
        max_toi: f32,
        include_sensors: bool,
        groups: InteractionGroups,
        excluded_entities: &[String],
    ) -> bool {
        let entries = &self.index.colliders;
        if entries.is_empty() || !self.index.may_match_groups(include_sensors, groups) {
            return false;
        }
        let excluded = self.index.resolve_exclusions(excluded_entities);
        let origin_max = ray.origin.abs().max_element().max(1.0);
        let hits_entry = |entry_idx: u32| -> bool {
            let entry = &entries[entry_idx as usize];
            if !Self::allows_resolved(include_sensors, groups, &excluded, entry_idx, entry)
                || !ray_may_hit_aabb_with_origin_max(
                    &ray,
                    inv_dir,
                    origin_max,
                    &entry.aabb,
                    max_toi,
                )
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
                    return true;
                }
            }
            return false;
        }

        let nodes = &self.index.nodes;
        let order = &self.index.order;
        let mut stack = [0u32; 64];
        let mut sp = 0usize;
        if ray_aabb_tmin_with_origin_max(&ray, inv_dir, origin_max, &nodes[0].aabb, max_toi)
            .is_some()
        {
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
                        return true;
                    }
                }
            } else {
                let left = node.first;
                let right = left + 1;
                let lt = ray_aabb_tmin_with_origin_max(
                    &ray,
                    inv_dir,
                    origin_max,
                    &nodes[left as usize].aabb,
                    max_toi,
                );
                let rt = ray_aabb_tmin_with_origin_max(
                    &ray,
                    inv_dir,
                    origin_max,
                    &nodes[right as usize].aabb,
                    max_toi,
                );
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
        false
    }

    fn ray_intersects_unchecked(&self, query: &RayQuery2d) -> Result<bool, String> {
        let (ray, inv_dir, groups) = Self::prepare_ray_params(query)?;
        Ok(self.ray_intersects_prepared(
            ray,
            inv_dir,
            query.max_distance,
            query.include_sensors,
            groups,
            &query.excluded_entities,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ray_intersects_parts_unchecked(
        &self,
        origin: [f32; 2],
        direction: [f32; 2],
        max_distance: f32,
        include_sensors: bool,
        memberships: u32,
        filter: u32,
        excluded_entities: &[String],
    ) -> Result<bool, String> {
        let (ray, inv_dir, groups) = prepare_ray_parts(
            origin,
            direction,
            max_distance,
            memberships,
            filter,
            excluded_entities,
        )?;
        Ok(self.ray_intersects_prepared(
            ray,
            inv_dir,
            max_distance,
            include_sensors,
            groups,
            excluded_entities,
        ))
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
        let entries = &self.index.colliders;
        if entries.is_empty()
            || !self
                .index
                .may_match_groups(query.query.filter.include_sensors, groups)
        {
            return Ok(None);
        }
        let excluded = self
            .index
            .resolve_exclusions(&query.query.filter.excluded_entities);
        let include_sensors = query.query.filter.include_sensors;
        let start_bounds = shape.compute_aabb(&pose);
        let start_bounds_padded = start_bounds.loosened(1e-4);
        let start_center = (start_bounds.mins + start_bounds.maxs) * 0.5;
        let half_extents = (start_bounds.maxs - start_bounds.mins) * 0.5 + Vector::splat(1e-4);
        let sweep_ray = Ray::new(start_center, direction);
        let sweep_inv_dir = [1.0 / direction.x, 1.0 / direction.y];
        let mut best_toi = query.max_distance;
        let mut end_pose = pose;
        end_pose.translation += direction * best_toi;
        let mut swept_bounds = start_bounds
            .merged(&shape.compute_aabb(&end_pose))
            .loosened(1e-4);
        struct BorrowedHit {
            entry_idx: u32,
            distance: f32,
            point: [f32; 2],
            query_point: [f32; 2],
            normal: [f32; 2],
            started_overlapping: bool,
        }
        let mut nearest: Option<BorrowedHit> = None;

        let test_entry = |entry_idx: u32,
                          best_toi: &mut f32,
                          swept_bounds: &mut Aabb,
                          nearest: &mut Option<BorrowedHit>|
         -> Result<(), String> {
            let entry = &entries[entry_idx as usize];
            if !Self::allows_resolved(include_sensors, groups, &excluded, entry_idx, entry) {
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
                .map_err(|_| "2D initial-overlap geometry is unsupported")?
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
                if best_toi == 0.0 && nearest.is_some() {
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
            if let Some(root_t) = ray_aabb_tmin(
                &sweep_ray,
                sweep_inv_dir,
                &expanded(nodes[0].aabb),
                best_toi,
            ) {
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
                        &expanded(nodes[left as usize].aabb),
                        best_toi,
                    );
                    let rt = ray_aabb_tmin(
                        &sweep_ray,
                        sweep_inv_dir,
                        &expanded(nodes[right as usize].aabb),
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

        Ok(nearest.map(|hit| ShapeHit2d {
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

    fn overlap_unchecked(&self, query: &OverlapQuery2d) -> Result<OverlapResult2d, String> {
        if !(1..=MAX_OVERLAP_RESULTS2D).contains(&query.limit) {
            return Err("2D overlap result limit must be 1..256".into());
        }
        let (shape, pose, groups) = Self::prepare_shape_params(&query.query)?;
        let entries = &self.index.colliders;
        if entries.is_empty()
            || !self
                .index
                .may_match_groups(query.query.filter.include_sensors, groups)
        {
            return Ok(OverlapResult2d {
                truncated: false,
                entity_ids: Vec::new(),
                total_matches: 0,
            });
        }
        let excluded = self
            .index
            .resolve_exclusions(&query.query.filter.excluded_entities);
        let include_sensors = query.query.filter.include_sensors;
        let query_bounds = shape.compute_aabb(&pose).loosened(1e-4);
        let mut matched_indices: Vec<u32> = Vec::new();

        let mut test_entry = |entry_idx: u32| -> Result<(), String> {
            let entry = &entries[entry_idx as usize];
            if !Self::allows_resolved(include_sensors, groups, &excluded, entry_idx, entry)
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
            .map_err(|_| "2D overlap geometry is unsupported")?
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

    #[test]
    fn bvh_broadphase_matches_linear_uuid_tie_breaking_and_invalidates_on_step() {
        let mut entities = BTreeMap::new();
        let mut ids = Vec::new();
        for i in 0..128usize {
            let id = format!("c0000000-0000-4000-8000-{i:012}");
            let x = (i % 16) as f32 * 2.5;
            let y = (i / 16) as f32 * 2.5;
            let mut entity = box_entity([x, y, 0.], [1., 1., 1.]);
            if i % 7 == 0 {
                entity.components.insert(
                    COLLIDER2D.into(),
                    json!(Collider2d {
                        sensor: true,
                        ..Default::default()
                    }),
                );
            }
            entities.insert(id.clone(), entity);
            ids.push(id);
        }
        let mut tie_ids = Vec::new();
        for k in 0..8usize {
            let id = format!("c1000000-0000-4000-8000-{k:012}");
            entities.insert(id.clone(), box_entity([100., 100., 0.], [2., 2., 1.]));
            tie_ids.push(id);
        }
        let scene = Scene {
            schema_version: 1,
            id: "c0000000-0000-4000-9000-000000000000".into(),
            label: "BVH 2D parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("test.bvh2d_invalidation_move")
                    .before("physics2d.step")
                    .writes("engine.transform3d@1"),
                |world, ctx| {
                    if ctx.tick == 0 {
                        world
                            .get_mut::<Transform>("c1000000-0000-4000-8000-000000000000")
                            .unwrap()
                            .translation = [200., 200., 0.];
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        let world = engine.world();
        let bvh_scene = QueryScene2d::from_world(world).unwrap();
        assert!(!bvh_scene.index.nodes.is_empty());

        let linear_index = QueryIndex {
            id_arena: bvh_scene.index.id_arena.clone(),
            colliders: bvh_scene.index.colliders.clone(),
            nodes: Vec::new(),
            order: Vec::new(),
            all_memberships: bvh_scene.index.all_memberships,
            all_filters: bvh_scene.index.all_filters,
            solid_memberships: bvh_scene.index.solid_memberships,
            solid_filters: bvh_scene.index.solid_filters,
        };
        let linear_scene = QueryScene2d {
            colliders: bvh_scene.colliders,
            index: &linear_index,
        };

        // 1. Equal-distance ray cast into coincident cluster picks lowest UUID.
        let tie_ray = RayQuery2d {
            origin: [100., 110.],
            direction: [0., -1.],
            max_distance: 20.,
            ..Default::default()
        };
        let bvh_tie = bvh_scene.ray_cast_unchecked(&tie_ray).unwrap();
        let lin_tie = linear_scene.ray_cast_unchecked(&tie_ray).unwrap();
        assert_eq!(bvh_tie, lin_tie);
        assert_eq!(bvh_tie.unwrap().entity_id, tie_ids[0]);

        // 2. Origin-inside-multiple-colliders (toi == 0.0) picks lowest UUID.
        let inside_ray = RayQuery2d {
            origin: [100., 100.],
            direction: [1., 0.],
            max_distance: 20.,
            ..Default::default()
        };
        let bvh_inside = bvh_scene.ray_cast_unchecked(&inside_ray).unwrap();
        let lin_inside = linear_scene.ray_cast_unchecked(&inside_ray).unwrap();
        assert_eq!(bvh_inside, lin_inside);
        assert_eq!(bvh_inside.unwrap().entity_id, tie_ids[0]);

        // 3. Diagonal rays, sensors, and exclusions across grid.
        for i in 0..64usize {
            let target = i * 2;
            let q = RayQuery2d {
                origin: [
                    (target % 16) as f32 * 2.5 - 3.0,
                    (target / 16) as f32 * 2.5 + 4.0,
                ],
                direction: [0.3, -0.4],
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
                bvh_scene.ray_cast_unchecked(&q).unwrap(),
                linear_scene.ray_cast_unchecked(&q).unwrap()
            );
            assert_eq!(
                bvh_scene.ray_intersects_unchecked(&q).unwrap(),
                linear_scene.ray_intersects_unchecked(&q).unwrap()
            );
        }

        // 4. Shape cast equal-distance and initial-overlap UUID ties.
        for origin in [[100., 110.], [100., 100.], [5., 10.]] {
            let q = ShapeCastQuery2d {
                query: ShapeQuery2d {
                    shape: ConvexShape2d::Circle { diameter: 0.6 },
                    position: origin,
                    ..Default::default()
                },
                direction: [0., -1.],
                max_distance: 20.,
            };
            assert_eq!(
                bvh_scene.shape_cast_unchecked(&q).unwrap(),
                linear_scene.shape_cast_unchecked(&q).unwrap()
            );
        }

        // 5. Overlap with truncation preserves exact ascending UUID order and total_matches.
        let ov_q = OverlapQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle { diameter: 1.0 },
                position: [100., 100.],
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
        let after_move = ray_cast(engine.world(), &tie_ray).unwrap();
        assert_eq!(after_move.unwrap().entity_id, tie_ids[1]);
    }

    #[test]
    fn wave50_borrowed_ray_intersects_resolved_exclusions_and_zero_distance_parity() {
        use engine_core::{EngineBuilder, Transform};
        use engine_model::{EntityDef, Scene};
        use serde_json::json;
        use std::collections::BTreeMap;

        let mut entities = BTreeMap::new();
        // Non-collider entities below, inside, and above the collider UUID range.
        let low_non_collider = "a0000000-0000-4000-8000-000000000001".to_string();
        let mid_non_collider = "c0500000-0000-4000-8000-000000000001".to_string();
        let high_non_collider = "f0000000-0000-4000-8000-000000000001".to_string();
        for id in [&low_non_collider, &mid_non_collider, &high_non_collider] {
            entities.insert(
                id.clone(),
                EntityDef {
                    label: "NonCollider".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            );
        }
        // 4 colliders (< BVH_THRESHOLD2D) so linear path is exercised, including max_distance == 0.
        let mut collider_ids = Vec::new();
        for i in 0..4usize {
            let id = format!("c1000000-0000-4000-8000-{i:012x}");
            collider_ids.push(id.clone());
            entities.insert(
                id,
                EntityDef {
                    label: format!("Box {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [i as f32 * 4.0, 0., 0.],
                                ..Default::default()
                            }),
                        ),
                        (
                            crate::RIGID_BODY2D.into(),
                            json!(crate::RigidBody2d {
                                kind: crate::BodyKind2d::Fixed,
                                ..Default::default()
                            }),
                        ),
                        (
                            crate::COLLIDER2D.into(),
                            json!(crate::Collider2d {
                                memberships: if i == 3 { 0b10 } else { 0b01 },
                                filter: 0b11,
                                sensor: i == 2,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "a9000000-0000-4000-8000-000000000000".into(),
            label: "Wave 50 query parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::Physics2dPlugin).unwrap();
        let engine = builder.build(scene, 11).unwrap();
        let world = engine.world();

        // Zero-distance ray inside collider #3 (not #0) must not break early on entry #0.
        let zero_ray = RayQuery2d {
            origin: [12.0, 0.0],
            direction: [1.0, 0.0],
            max_distance: 0.0,
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![
                low_non_collider.clone(),
                mid_non_collider.clone(),
                high_non_collider.clone(),
            ],
        };
        let hit = ray_cast(world, &zero_ray).unwrap().unwrap();
        assert_eq!(hit.entity_id, collider_ids[3]);
        assert_eq!(hit.distance, 0.0);
        assert!(ray_intersects(world, &zero_ray).unwrap());
        assert!(
            ray_intersects_borrowed(
                world,
                zero_ray.origin,
                zero_ray.direction,
                zero_ray.max_distance,
                zero_ray.include_sensors,
                zero_ray.memberships,
                zero_ray.filter,
                &zero_ray.excluded_entities,
            )
            .unwrap()
        );

        // Zero-distance shape cast inside collider #3 (not #0) also hits collider #3.
        let zero_cast = ShapeCastQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle { diameter: 0.1 },
                position: [12.0, 0.0],
                ..Default::default()
            },
            direction: [1.0, 0.0],
            max_distance: 0.0,
        };
        let shape_hit = shape_cast(world, &zero_cast).unwrap().unwrap();
        assert_eq!(shape_hit.entity_id, collider_ids[3]);
        assert!(shape_hit.started_overlapping);

        // Group-mask early-out when filter matches no solid collider.
        let disjoint = RayQuery2d {
            origin: [-2.0, 0.0],
            direction: [1.0, 0.0],
            max_distance: 30.0,
            include_sensors: false,
            memberships: 0b100,
            filter: 0b100,
            excluded_entities: vec![],
        };
        assert_eq!(ray_cast(world, &disjoint).unwrap(), None);
        assert!(!ray_intersects(world, &disjoint).unwrap());

        // Excluding collider #0 lets the ray hit collider #1 instead.
        let excl_first = RayQuery2d {
            origin: [-2.0, 0.0],
            direction: [1.0, 0.0],
            max_distance: 20.0,
            include_sensors: false,
            memberships: u32::MAX,
            filter: u32::MAX,
            excluded_entities: vec![collider_ids[0].clone(), low_non_collider.clone()],
        };
        assert_eq!(
            ray_cast(world, &excl_first).unwrap().unwrap().entity_id,
            collider_ids[1]
        );
        assert!(
            ray_intersects_borrowed(
                world,
                excl_first.origin,
                excl_first.direction,
                excl_first.max_distance,
                excl_first.include_sensors,
                excl_first.memberships,
                excl_first.filter,
                &excl_first.excluded_entities,
            )
            .unwrap()
        );
    }
}
