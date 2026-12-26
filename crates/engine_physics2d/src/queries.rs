//! Bounded, read-only queries over completed collider poses. No pipeline update,
//! broad-phase rebuild or solver snapshot copy is needed to inspect geometry.
use crate::{ConvexShape2d, geometry, state::PhysicsState, types::bounded};
use engine_core::EngineWorld;
use engine_core::physics_queries::{
    BvhOrderedVisitor, MAX_OVERLAP_RESULTS, MAX_QUERY_EXCLUSIONS, PARALLEL_QUERY_THRESHOLD,
    ResolvedExclusions, build_bvh, run_query_batch, traverse_bvh_any, traverse_bvh_ordered,
    traverse_bvh_overlap,
};
use rapier2d::parry::bounding_volume::BoundingVolume;
use rapier2d::parry::query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact};
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};

pub const MAX_QUERY_EXCLUSIONS2D: usize = MAX_QUERY_EXCLUSIONS;
pub const MAX_OVERLAP_RESULTS2D: usize = MAX_OVERLAP_RESULTS;
/// Minimum batch size before 2D spatial queries fan out across the persistent worker pool.
pub const PARALLEL_QUERY_THRESHOLD2D: usize = PARALLEL_QUERY_THRESHOLD;

pub type QueryFilter2d = engine_core::physics_queries::QueryFilter;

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
pub type OverlapResult2d = engine_core::physics_queries::OverlapResult;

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
        &BorrowedRay2d {
            origin: query.origin,
            direction: query.direction,
            max_distance: query.max_distance,
            include_sensors: query.include_sensors,
            memberships: query.memberships,
            filter: query.filter,
            excluded_entities: &query.excluded_entities,
        },
    )
}

pub(crate) struct BorrowedRay2d<'a> {
    pub(crate) origin: [f32; 2],
    pub(crate) direction: [f32; 2],
    pub(crate) max_distance: f32,
    pub(crate) include_sensors: bool,
    pub(crate) memberships: u32,
    pub(crate) filter: u32,
    pub(crate) excluded_entities: &'a [String],
}

pub(crate) fn ray_intersects_borrowed(
    world: &EngineWorld,
    ray_input: &BorrowedRay2d<'_>,
) -> Result<bool, String> {
    let BorrowedRay2d {
        origin,
        direction,
        max_distance,
        include_sensors,
        memberships,
        filter,
        excluded_entities,
    } = *ray_input;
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

#[inline]
fn same_aabb_bits_2d(a: Aabb, b: Aabb) -> bool {
    a.mins.x.to_bits() == b.mins.x.to_bits()
        && a.mins.y.to_bits() == b.mins.y.to_bits()
        && a.maxs.x.to_bits() == b.maxs.x.to_bits()
        && a.maxs.y.to_bits() == b.maxs.y.to_bits()
}

struct BvhTier2d {
    /// Global canonical `entry_idx`s in ascending UUID order.
    entries: Vec<u32>,
    nodes: Vec<BvhNode2d>,
    /// Leaf order containing global canonical `entry_idx`s.
    order: Vec<u32>,
    parents: Vec<u32>,
    leaf_nodes: Vec<u32>,
    refit_count: u32,
}

impl BvhTier2d {
    fn build(
        colliders: &[IndexedCollider2d],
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

    fn rebuild_bvh(&mut self, colliders: &[IndexedCollider2d], entry_to_tier_pos: Option<&[u32]>) {
        let aabbs: Vec<([f32; 2], [f32; 2])> = self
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
            .map(|n| BvhNode2d {
                aabb: Aabb::new(Vector::from_array(n.mins), Vector::from_array(n.maxs)),
                first: n.first,
                count: n.count,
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
        colliders: &[IndexedCollider2d],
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
            if same_aabb_bits_2d(merged, self.nodes[leaf_idx].aabb) {
                continue;
            }
            self.nodes[leaf_idx].aabb = merged;
            let mut cur = self.parents[leaf_idx];
            while cur != u32::MAX {
                let ci = cur as usize;
                let left = self.nodes[ci].first as usize;
                let next_aabb = self.nodes[left].aabb.merged(&self.nodes[left + 1].aabb);
                if same_aabb_bits_2d(next_aabb, self.nodes[ci].aabb) {
                    break;
                }
                self.nodes[ci].aabb = next_aabb;
                cur = self.parents[ci];
            }
        }
        self.refit_count += 1;
    }
}

/// Derived, host-only persistent two-tier deterministic AABB broadphase over enabled 2D colliders.
///
/// Entries in `colliders` are stored in ascending UUID order so `entry_idx` is
/// the exact canonical tie-breaking rank regardless of tier or BVH traversal order.
/// Fixed colliders reside in `static_tier` (rebuilt only on structural/static edits)
/// while dynamic/kinematic colliders reside in `dynamic_tier` (incrementally refitted
/// for moved links after each solver step). Never serialized into checkpoints.
pub(crate) struct QueryIndex {
    id_arena: String,
    colliders: Vec<IndexedCollider2d>,
    link_to_entry: Vec<u32>,
    entry_to_dynamic_pos: Vec<u32>,
    static_tier: BvhTier2d,
    dynamic_tier: BvhTier2d,
    all_memberships: Group,
    all_filters: Group,
    solid_memberships: Group,
    solid_filters: Group,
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
        let mut all_memberships = Group::NONE;
        let mut all_filters = Group::NONE;
        let mut solid_memberships = Group::NONE;
        let mut solid_filters = Group::NONE;
        for (link_idx, entry) in state.links.entries().iter().enumerate() {
            let link = &entry.value;
            if !link.enabled {
                continue;
            }
            let collider = &state.world.colliders[link.collider];
            let id = entry.id.as_str();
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
            let entry_idx = colliders.len() as u32;
            link_to_entry[link_idx] = entry_idx;
            if link.config.kind == crate::BodyKind2d::Fixed {
                static_entries.push(entry_idx);
                entry_to_dynamic_pos.push(u32::MAX);
            } else {
                let dyn_pos = dynamic_entries.len() as u32;
                dynamic_entries.push(entry_idx);
                entry_to_dynamic_pos.push(dyn_pos);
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
        let static_tier = BvhTier2d::build(&colliders, static_entries, None);
        let dynamic_tier =
            BvhTier2d::build(&colliders, dynamic_entries, Some(&entry_to_dynamic_pos));
        Self {
            id_arena,
            colliders,
            link_to_entry,
            entry_to_dynamic_pos,
            static_tier,
            dynamic_tier,
            all_memberships,
            all_filters,
            solid_memberships,
            solid_filters,
            #[cfg(test)]
            static_build_count: 1,
        }
    }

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
                    if same_aabb_bits_2d(next_aabb, entry.aabb) {
                        continue;
                    }
                    let dyn_pos = self.entry_to_dynamic_pos[entry_idx as usize];
                    if dyn_pos == u32::MAX {
                        return false;
                    }
                    entry.aabb = next_aabb;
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
                    if same_aabb_bits_2d(next_aabb, entry.aabb) {
                        continue;
                    }
                    entry.aabb = next_aabb;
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
        ResolvedExclusions::resolve(self.colliders.len(), excluded_entities, |i| {
            self.id_of(&self.colliders[i])
        })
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
            && (excluded.is_empty() || !excluded.contains(entry_idx))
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
        let best_toi = query.max_distance;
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
                        node_meta: |n: &BvhNode2d| (n.first, n.count),
                        node_tmin: |n: &BvhNode2d, toi| {
                            ray_aabb_tmin_with_origin_max(&ray, inv_dir, origin_max, &n.aabb, toi)
                        },
                        node_filter: |_: &BvhNode2d, _: &(f32, _)| true,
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
                    |n| ray_aabb_tmin_with_origin_max(&ray, inv_dir, origin_max, &n.aabb, max_toi),
                    hits_entry,
                )
            };
            if hit {
                return true;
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

    pub(crate) fn ray_intersects_parts_unchecked(
        &self,
        ray_input: &BorrowedRay2d<'_>,
    ) -> Result<bool, String> {
        let BorrowedRay2d {
            origin,
            direction,
            max_distance,
            include_sensors,
            memberships,
            filter,
            excluded_entities,
        } = *ray_input;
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
        let best_toi = query.max_distance;
        let mut end_pose = pose;
        end_pose.translation += direction * best_toi;
        let swept_bounds = start_bounds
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
                        node_meta: |n: &BvhNode2d| (n.first, n.count),
                        node_tmin: |n: &BvhNode2d, toi| {
                            ray_aabb_tmin(&sweep_ray, sweep_inv_dir, &expanded(n.aabb), toi)
                        },
                        node_filter: |n: &BvhNode2d, s: &(f32, Aabb, Option<BorrowedHit>)| {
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
        if needs_sort && matched_indices.len() > 1 {
            matched_indices.sort_unstable();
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
        run_query_batch(
            world,
            requests,
            |q| &q.excluded_entities,
            "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions",
            |q| self.ray_cast_unchecked(q),
        )
    }

    pub fn ray_intersects_batch(
        &self,
        world: &EngineWorld,
        requests: &[RayQuery2d],
    ) -> Result<Vec<bool>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.excluded_entities,
            "2D ray requires bounded origin/direction/distance and at most64 existing entity exclusions",
            |q| self.ray_intersects_unchecked(q),
        )
    }

    pub fn shape_cast_batch(
        &self,
        world: &EngineWorld,
        requests: &[ShapeCastQuery2d],
    ) -> Result<Vec<Option<ShapeHit2d>>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.query.filter.excluded_entities,
            "2D shape queries require world position within +/-100000, rotation within +/-TAU and at most64 existing entity exclusions",
            |q| self.shape_cast_unchecked(q),
        )
    }

    pub fn overlap_batch(
        &self,
        world: &EngineWorld,
        requests: &[OverlapQuery2d],
    ) -> Result<Vec<OverlapResult2d>, String> {
        run_query_batch(
            world,
            requests,
            |q| &q.query.filter.excluded_entities,
            "2D shape queries require world position within +/-100000, rotation within +/-TAU and at most64 existing entity exclusions",
            |q| self.overlap_unchecked(q),
        )
    }
}

fn with_scene_batch<Req, Res>(
    world: &EngineWorld,
    requests: &[Req],
    run: impl FnOnce(&QueryScene2d<'_>, &[Req]) -> Result<Vec<Res>, String>,
) -> Result<Vec<Res>, String> {
    if requests.is_empty() {
        let _ = world
            .resource::<PhysicsState>()
            .ok_or("Physics2dPlugin is not installed")?;
        return Ok(Vec::new());
    }
    let scene = QueryScene2d::from_world(world)?;
    run(&scene, requests)
}

/// Deterministic batch nearest-hit 2D ray casts. Fans out across the persistent worker pool
/// when `requests.len() >= 16` with bit-exact parity to sequential `ray_cast`.
pub fn ray_cast_batch(
    world: &EngineWorld,
    requests: &[RayQuery2d],
) -> Result<Vec<Option<RayHit2d>>, String> {
    with_scene_batch(world, requests, |s, r| s.ray_cast_batch(world, r))
}

/// Deterministic batch boolean 2D ray intersection tests.
pub fn ray_intersects_batch(
    world: &EngineWorld,
    requests: &[RayQuery2d],
) -> Result<Vec<bool>, String> {
    with_scene_batch(world, requests, |s, r| s.ray_intersects_batch(world, r))
}

/// Deterministic batch 2D convex shape casts.
pub fn shape_cast_batch(
    world: &EngineWorld,
    requests: &[ShapeCastQuery2d],
) -> Result<Vec<Option<ShapeHit2d>>, String> {
    with_scene_batch(world, requests, |s, r| s.shape_cast_batch(world, r))
}

/// Deterministic batch 2D overlap queries.
pub fn overlap_batch(
    world: &EngineWorld,
    requests: &[OverlapQuery2d],
) -> Result<Vec<OverlapResult2d>, String> {
    with_scene_batch(world, requests, |s, r| s.overlap_batch(world, r))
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
        assert!(!bvh_scene.index.static_tier.nodes.is_empty());

        let linear_index = QueryIndex {
            id_arena: bvh_scene.index.id_arena.clone(),
            colliders: bvh_scene.index.colliders.clone(),
            link_to_entry: bvh_scene.index.link_to_entry.clone(),
            entry_to_dynamic_pos: bvh_scene.index.entry_to_dynamic_pos.clone(),
            static_tier: BvhTier2d {
                entries: (0..bvh_scene.index.colliders.len() as u32).collect(),
                nodes: Vec::new(),
                order: Vec::new(),
                parents: Vec::new(),
                leaf_nodes: Vec::new(),
                refit_count: 0,
            },
            dynamic_tier: BvhTier2d {
                entries: Vec::new(),
                nodes: Vec::new(),
                order: Vec::new(),
                parents: Vec::new(),
                leaf_nodes: Vec::new(),
                refit_count: 0,
            },
            all_memberships: bvh_scene.index.all_memberships,
            all_filters: bvh_scene.index.all_filters,
            solid_memberships: bvh_scene.index.solid_memberships,
            solid_filters: bvh_scene.index.solid_filters,
            static_build_count: 1,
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
                &BorrowedRay2d {
                    origin: zero_ray.origin,
                    direction: zero_ray.direction,
                    max_distance: zero_ray.max_distance,
                    include_sensors: zero_ray.include_sensors,
                    memberships: zero_ray.memberships,
                    filter: zero_ray.filter,
                    excluded_entities: &zero_ray.excluded_entities,
                },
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
                &BorrowedRay2d {
                    origin: excl_first.origin,
                    direction: excl_first.direction,
                    max_distance: excl_first.max_distance,
                    include_sensors: excl_first.include_sensors,
                    memberships: excl_first.memberships,
                    filter: excl_first.filter,
                    excluded_entities: &excl_first.excluded_entities,
                },
            )
            .unwrap()
        );
    }

    #[test]
    fn two_tier_persistent_query_index_2d_matches_fresh_monolithic_across_motion_and_static_edits()
    {
        let mut entities = BTreeMap::new();
        let mut fixed_ids = Vec::new();
        for i in 0..36usize {
            let id = format!("e0000000-0000-4000-8000-{i:012}");
            let x = (i % 6) as f32 * 3.0;
            let y = (i / 6) as f32 * 3.0;
            let mut def = box_entity([x, y, 0.], [1.3, 1.3, 1.]);
            if i % 9 == 0 {
                def.components.insert(
                    COLLIDER2D.into(),
                    json!(Collider2d {
                        sensor: true,
                        ..Default::default()
                    }),
                );
            }
            entities.insert(id.clone(), def);
            fixed_ids.push(id);
        }
        let tie_fixed = "e1000000-0000-4000-8000-000000000002".to_string();
        let tie_dyn_low = "e1000000-0000-4000-8000-000000000001".to_string();
        let tie_dyn_high = "e1000000-0000-4000-8000-000000000003".to_string();
        entities.insert(tie_fixed.clone(), box_entity([50., 50., 0.], [2., 2., 1.]));
        for id in [&tie_dyn_low, &tie_dyn_high] {
            let mut def = box_entity([50., 50., 0.], [2., 2., 1.]);
            def.components.insert(
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: BodyKind2d::Dynamic,
                    gravity_scale: 0.,
                    ..Default::default()
                }),
            );
            entities.insert(id.clone(), def);
        }
        for i in 0..24usize {
            let id = format!("e2000000-0000-4000-8000-{i:012}");
            let x = (i % 6) as f32 * 3.0 + 0.5;
            let y = (i / 6) as f32 * 3.0 + 18.0;
            let mut def = box_entity([x, y, 0.], [1., 1., 1.]);
            def.components.insert(
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: BodyKind2d::Dynamic,
                    velocity: [0.3, -1.0],
                    ..Default::default()
                }),
            );
            entities.insert(id, def);
        }
        let scene = Scene {
            schema_version: 1,
            id: "e0000000-0000-4000-9000-000000000000".into(),
            label: "Two-tier persistent 2D QueryIndex parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let mut engine = builder.build(scene, 99).unwrap();

        let (static_ptr, build_count) = {
            let s = QueryScene2d::from_world(engine.world()).unwrap();
            assert!(!s.index.static_tier.nodes.is_empty());
            assert!(!s.index.dynamic_tier.nodes.is_empty());
            (
                s.index.static_tier.nodes.as_ptr() as usize,
                s.index.static_build_count,
            )
        };
        assert_eq!(build_count, 1);

        let verify_against_fresh = |world: &EngineWorld| {
            let persistent = QueryScene2d::from_world(world).unwrap();
            let state = world.resource::<PhysicsState>().unwrap();
            let fresh_index = QueryIndex::build(state);
            let fresh = QueryScene2d {
                colliders: &state.world.colliders,
                index: &fresh_index,
            };
            for origin in [[50., 58.], [50., 50.]] {
                let q = RayQuery2d {
                    origin,
                    direction: [0., -1.],
                    max_distance: 20.,
                    ..Default::default()
                };
                assert_eq!(
                    persistent.ray_cast_unchecked(&q).unwrap(),
                    fresh.ray_cast_unchecked(&q).unwrap()
                );
                let q_ex = RayQuery2d {
                    excluded_entities: vec![tie_dyn_low.clone()],
                    ..q
                };
                assert_eq!(
                    persistent.ray_cast_unchecked(&q_ex).unwrap(),
                    fresh.ray_cast_unchecked(&q_ex).unwrap()
                );
            }
            for i in 0..32usize {
                let x = (i % 8) as f32 * 2.2 - 1.0;
                let y = (i / 8) as f32 * 4.0 + 25.0;
                let rq = RayQuery2d {
                    origin: [x, y],
                    direction: [0.15, -0.95],
                    max_distance: 45.0,
                    include_sensors: i % 3 == 0,
                    ..Default::default()
                };
                assert_eq!(
                    persistent.ray_cast_unchecked(&rq).unwrap(),
                    fresh.ray_cast_unchecked(&rq).unwrap()
                );
                assert_eq!(
                    persistent.ray_intersects_unchecked(&rq).unwrap(),
                    fresh.ray_intersects_unchecked(&rq).unwrap()
                );
                let sq = ShapeCastQuery2d {
                    query: ShapeQuery2d {
                        shape: ConvexShape2d::Circle { diameter: 0.6 },
                        position: [x, y],
                        ..Default::default()
                    },
                    direction: [0.1, -1.0],
                    max_distance: 35.0,
                };
                assert_eq!(
                    persistent.shape_cast_unchecked(&sq).unwrap(),
                    fresh.shape_cast_unchecked(&sq).unwrap()
                );
                let oq = OverlapQuery2d {
                    query: ShapeQuery2d {
                        shape: ConvexShape2d::Circle { diameter: 3.0 },
                        position: if i == 0 {
                            [50., 50.]
                        } else {
                            [x, (i / 8) as f32 * 3.0]
                        },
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

        for _ in 0..15 {
            engine.step(engine_core::InputState::default()).unwrap();
            let cur_ptr = QueryScene2d::from_world(engine.world())
                .unwrap()
                .index
                .static_tier
                .nodes
                .as_ptr() as usize;
            assert_eq!(
                cur_ptr, static_ptr,
                "2D static BVH must persist without rebuild across dynamic ticks"
            );
            verify_against_fresh(engine.world());
        }

        // Static pose edit + despawn cleanly invalidates and rebuilds.
        engine = engine
            .edited_candidate(|w| {
                w.get_mut::<Transform>(&fixed_ids[1]).unwrap().translation = [80., 80., 0.];
                w.despawn(&fixed_ids[2])?;
                Ok(())
            })
            .unwrap();
        engine.step(engine_core::InputState::default()).unwrap();
        verify_against_fresh(engine.world());
        let moved_hit = ray_cast(
            engine.world(),
            &RayQuery2d {
                origin: [80., 85.],
                direction: [0., -1.],
                max_distance: 10.,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(moved_hit.entity_id, fixed_ids[1]);
    }
}
