//! Collider-free, explicitly sampled spatial observations. The borrowed world
//! cannot change while an index is in use; sample at the consumer's boundary.
use super::*;
use crate::change_tracking::{ChangeKind, ChangeObservation, ChangeReadError};
use crate::deferred_commands::EntityLifetime;
use std::{borrow::Cow, sync::Arc};

pub const SPATIAL_ANCHOR: &str = "engine.spatial_anchor@1";
pub const MAX_SPATIAL_ENTRIES: usize = engine_model::MAX_ENTITIES;
pub const MAX_SPATIAL_RESULTS: usize = 512;

/// A point in the owner's local frame, transformed by its complete hierarchy.
/// Layers are application-defined bits; zero belongs to no query layer.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialAnchor {
    pub offset: [f32; 3],
    pub layers: u32,
}

pub struct SpatialPlugin;
impl Plugin for SpatialPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_component::<SpatialAnchor>(
            SPATIAL_ANCHOR,
            json!({"type":"object", "required":["offset","layers"],
                "properties":{
                    "offset":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},
                    "layers":{"type":"integer","minimum":0,"maximum":u32::MAX}},
                "additionalProperties":false}),
            |anchor| finite_point(anchor.offset),
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialDimensions {
    Xy,
    Xyz,
}
impl SpatialDimensions {
    fn axes(self) -> usize {
        match self {
            Self::Xy => 2,
            Self::Xyz => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialFilter {
    /// Matches when at least one bit overlaps the anchor's layers.
    pub layers: u32,
    /// Uses the inherited activation captured when the index was sampled.
    pub active_only: bool,
}
impl Default for SpatialFilter {
    fn default() -> Self {
        Self {
            layers: u32::MAX,
            active_only: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpatialHit {
    pub scene_id: String,
    pub owner: EntityLifetime,
    pub position: [f32; 3],
    /// XY or XYZ distance according to the sampled index. AABB hits use zero.
    pub distance_squared: f64,
}

#[derive(Clone, Debug)]
struct Entry {
    owner: EntityLifetime,
    position: [f32; 3],
    layers: u32,
    active: bool,
}
#[derive(Clone, Debug)]
struct Node {
    min: [f32; 3],
    max: [f32; 3],
    // Median entry index; child indices use the same bounded node arena.
    entry: usize,
    children: [Option<usize>; 2],
    parent: Option<usize>,
}

/// Derived immutable point BVH, at most 4096 nodes. This is not checkpointed or
/// a resource. Its borrow prevents retaining live-world results across edits,
/// stepping, restoration or scene replacement. Hits retained after dropping the
/// index are historical observations, never automatically live references.
pub struct SpatialIndex<'world> {
    world: &'world EngineWorld,
    data: Cow<'world, SpatialData>,
    refresh_stats: SpatialRefreshStats,
}

#[derive(Clone, Debug)]
struct SpatialData {
    dimensions: SpatialDimensions,
    entries: Vec<Entry>,
    nodes: Vec<Node>,
    root: Option<usize>,
    by_id: BTreeMap<String, usize>,
    entry_nodes: Vec<usize>,
}

impl<'world> SpatialIndex<'world> {
    /// Full rebuild at an explicit scheduling boundary; no systems are installed.
    pub fn sample(
        world: &'world EngineWorld,
        dimensions: SpatialDimensions,
    ) -> Result<Self, String> {
        if !world.registry.components.contains_key(SPATIAL_ANCHOR) {
            return Err("SpatialPlugin must be registered before sampling".into());
        }
        let data = SpatialData::sample(world, dimensions)?;
        let refresh_stats = SpatialRefreshStats {
            points_recomputed: data.entries.len(),
            activations_refreshed: data.entries.len(),
            nodes_refit: data.nodes.len(),
            tree_rebuilt: true,
            ..Default::default()
        };
        Ok(Self {
            world,
            data: Cow::Owned(data),
            refresh_stats,
        })
    }

    /// Work performed by this sampling boundary; transient diagnostic counters.
    pub fn refresh_stats(&self) -> SpatialRefreshStats {
        self.refresh_stats
    }

    pub fn scene_id(&self) -> &str {
        self.world.scene_id()
    }
    pub fn tick(&self) -> u64 {
        self.world.tick()
    }
    pub fn len(&self) -> usize {
        self.data.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.entries.is_empty()
    }

    /// Inclusive point range. All matches must fit the explicit result bound.
    pub fn aabb(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        filter: SpatialFilter,
        limit: usize,
    ) -> Result<Vec<SpatialHit>, String> {
        finite_point(min)?;
        finite_point(max)?;
        if (0..self.data.dimensions.axes()).any(|axis| min[axis] > max[axis]) {
            return Err("Spatial AABB has reversed bounds".into());
        }
        valid_limit(limit)?;
        let mut hits = Vec::new();
        self.visit(
            self.data.root,
            &|node| {
                (0..self.data.dimensions.axes())
                    .all(|axis| node.min[axis] <= max[axis] && node.max[axis] >= min[axis])
            },
            &mut |entry| {
                if self.matches(entry, filter)
                    && (0..self.data.dimensions.axes()).all(|axis| {
                        entry.position[axis] >= min[axis] && entry.position[axis] <= max[axis]
                    })
                {
                    if hits.len() == limit {
                        return Err(
                            "Spatial query result capacity exceeded; narrow the query".into()
                        );
                    }
                    hits.push(self.hit(entry, 0.));
                }
                Ok(())
            },
        )?;
        hits.sort_by(|a, b| a.owner.entity_id.cmp(&b.owner.entity_id));
        Ok(hits)
    }

    /// Inclusive center-distance query, sorted by distance then UUID.
    pub fn radius(
        &self,
        center: [f32; 3],
        radius: f32,
        filter: SpatialFilter,
        limit: usize,
    ) -> Result<Vec<SpatialHit>, String> {
        let mut hits = self.radius_hits(center, radius, filter, limit, false)?;
        sort_hits(&mut hits);
        Ok(hits)
    }

    /// Up to `count` nearest points inside an explicit finite search radius.
    /// Unlike range queries, limiting to the requested nearest count is semantic.
    pub fn nearest(
        &self,
        center: [f32; 3],
        radius: f32,
        filter: SpatialFilter,
        count: usize,
    ) -> Result<Vec<SpatialHit>, String> {
        let mut hits = self.radius_hits(center, radius, filter, count, true)?;
        sort_hits(&mut hits);
        Ok(hits)
    }

    fn radius_hits(
        &self,
        center: [f32; 3],
        radius: f32,
        filter: SpatialFilter,
        limit: usize,
        nearest: bool,
    ) -> Result<Vec<SpatialHit>, String> {
        finite_point(center)?;
        if !radius.is_finite() || radius < 0. {
            return Err("Spatial radius must be finite and nonnegative".into());
        }
        valid_limit(limit)?;
        let radius_squared = f64::from(radius) * f64::from(radius);
        let mut hits = Vec::new();
        self.visit(
            self.data.root,
            &|node| {
                let distance: f64 = (0..self.data.dimensions.axes())
                    .map(|axis| {
                        let c = f64::from(center[axis]);
                        let delta = if c < f64::from(node.min[axis]) {
                            f64::from(node.min[axis]) - c
                        } else if c > f64::from(node.max[axis]) {
                            c - f64::from(node.max[axis])
                        } else {
                            0.
                        };
                        delta * delta
                    })
                    .sum();
                distance <= radius_squared
            },
            &mut |entry| {
                if !self.matches(entry, filter) {
                    return Ok(());
                }
                let distance: f64 = (0..self.data.dimensions.axes())
                    .map(|axis| {
                        let delta = f64::from(entry.position[axis]) - f64::from(center[axis]);
                        delta * delta
                    })
                    .sum();
                if distance <= radius_squared {
                    if !nearest && hits.len() == limit {
                        return Err(
                            "Spatial query result capacity exceeded; narrow the query".into()
                        );
                    }
                    let hit = self.hit(entry, distance);
                    if nearest {
                        // Keep temporary storage bounded by count + one, even if
                        // every indexed point overlaps the search volume.
                        let slot = hits
                            .binary_search_by(|existing| compare_hits(existing, &hit))
                            .unwrap_or_else(|slot| slot);
                        hits.insert(slot, hit);
                        if hits.len() > limit {
                            hits.pop();
                        }
                    } else {
                        hits.push(hit);
                    }
                }
                Ok(())
            },
        )?;
        Ok(hits)
    }

    fn visit(
        &self,
        node: Option<usize>,
        intersects: &impl Fn(&Node) -> bool,
        emit: &mut impl FnMut(&Entry) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(node) = node else {
            return Ok(());
        };
        let node = &self.data.nodes[node];
        if intersects(node) {
            emit(&self.data.entries[node.entry])?;
            for child in node.children {
                self.visit(child, intersects, emit)?;
            }
        }
        Ok(())
    }
    fn matches(&self, entry: &Entry, filter: SpatialFilter) -> bool {
        entry.layers & filter.layers != 0 && (!filter.active_only || entry.active)
    }
    fn hit(&self, entry: &Entry, distance_squared: f64) -> SpatialHit {
        SpatialHit {
            scene_id: self.scene_id().into(),
            owner: entry.owner.clone(),
            position: entry.position,
            distance_squared,
        }
    }
}

fn finite_point(point: [f32; 3]) -> Result<(), String> {
    if point.into_iter().all(f32::is_finite) {
        Ok(())
    } else {
        Err("Spatial coordinates must be finite".into())
    }
}
fn valid_limit(limit: usize) -> Result<(), String> {
    if (1..=MAX_SPATIAL_RESULTS).contains(&limit) {
        Ok(())
    } else {
        Err("Spatial result bound must be between 1 and 512".into())
    }
}
fn sort_hits(hits: &mut [SpatialHit]) {
    hits.sort_by(compare_hits);
}
fn compare_hits(a: &SpatialHit, b: &SpatialHit) -> std::cmp::Ordering {
    a.distance_squared
        .total_cmp(&b.distance_squared)
        .then_with(|| a.owner.entity_id.cmp(&b.owner.entity_id))
}

impl SpatialData {
    fn sample(world: &EngineWorld, dimensions: SpatialDimensions) -> Result<Self, String> {
        let mut entries = Vec::new();
        for id in world.query::<SpatialAnchor>() {
            if entries.len() == MAX_SPATIAL_ENTRIES {
                return Err("Spatial index entry capacity exceeded".into());
            }
            entries.push(sample_entry(world, &id)?);
        }
        let mut data = Self {
            dimensions,
            entries,
            nodes: Vec::new(),
            root: None,
            by_id: BTreeMap::new(),
            entry_nodes: Vec::new(),
        };
        data.rebuild_tree();
        Ok(data)
    }

    fn rebuild_tree(&mut self) {
        self.by_id = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| (entry.owner.entity_id.clone(), i))
            .collect();
        self.nodes.clear();
        self.entry_nodes = vec![0; self.entries.len()];
        let mut order: Vec<_> = (0..self.entries.len()).collect();
        self.root = self.build(&mut order, None);
    }
    fn build(&mut self, order: &mut [usize], parent: Option<usize>) -> Option<usize> {
        if order.is_empty() {
            return None;
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for &entry in order.iter() {
            for axis in 0..3 {
                min[axis] = min[axis].min(self.entries[entry].position[axis]);
                max[axis] = max[axis].max(self.entries[entry].position[axis]);
            }
        }
        let axis = (0..self.dimensions.axes())
            .max_by(|&a, &b| {
                (f64::from(max[a]) - f64::from(min[a]))
                    .total_cmp(&(f64::from(max[b]) - f64::from(min[b])))
                    .then_with(|| b.cmp(&a))
            })
            .unwrap();
        order.sort_unstable_by(|&a, &b| {
            self.entries[a].position[axis]
                .total_cmp(&self.entries[b].position[axis])
                .then_with(|| {
                    self.entries[a]
                        .owner
                        .entity_id
                        .cmp(&self.entries[b].owner.entity_id)
                })
        });
        let middle = order.len() / 2;
        let entry = order[middle];
        let node = self.nodes.len();
        self.nodes.push(Node {
            min,
            max,
            entry,
            children: [None, None],
            parent,
        });
        let (left, right) = order.split_at_mut(middle);
        self.entry_nodes[entry] = node;
        let children = [
            self.build(left, Some(node)),
            self.build(&mut right[1..], Some(node)),
        ];
        self.nodes[node].children = children;
        Some(node)
    }

    fn refit(&mut self, changed_entries: impl Iterator<Item = usize>) -> usize {
        let mut dirty = BTreeSet::new();
        for entry in changed_entries {
            let mut node = Some(self.entry_nodes[entry]);
            while let Some(index) = node {
                if !dirty.insert(index) {
                    break;
                }
                node = self.nodes[index].parent;
            }
        }
        // Preorder construction gives children larger indices than parents.
        for &index in dirty.iter().rev() {
            let position = self.entries[self.nodes[index].entry].position;
            let mut min = position;
            let mut max = position;
            for child in self.nodes[index].children.into_iter().flatten() {
                for axis in 0..3 {
                    min[axis] = min[axis].min(self.nodes[child].min[axis]);
                    max[axis] = max[axis].max(self.nodes[child].max[axis]);
                }
            }
            self.nodes[index].min = min;
            self.nodes[index].max = max;
        }
        dirty.len()
    }
}

fn sample_entry(world: &EngineWorld, id: &str) -> Result<Entry, String> {
    let anchor = world
        .get::<SpatialAnchor>(id)
        .ok_or("Spatial owner is missing")?;
    finite_point(anchor.offset)?;
    let position = world
        .world_matrix(id)?
        .transform_point3(Vec3::from_array(anchor.offset))
        .to_array();
    finite_point(position)?;
    Ok(Entry {
        owner: world
            .entity_lifetime(id)
            .ok_or("Spatial owner is missing")?,
        position,
        layers: anchor.layers,
        active: world.is_entity_active(id),
    })
}

/// Why a retained observation needed a complete baseline instead of journal updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialRebuildReason {
    InitialSample,
    SourceChanged,
    Reset,
    JournalOverflow,
}

/// Transient work counters for one explicit sampling boundary. They do not enter
/// snapshots/checkpoints and do not affect query results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpatialRefreshStats {
    pub journal_records: usize,
    pub points_recomputed: usize,
    pub activations_refreshed: usize,
    pub nodes_refit: usize,
    pub tree_rebuilt: bool,
    pub full_rebuild: Option<SpatialRebuildReason>,
}

/// Caller-owned incremental point cache. Install ChangeTrackingPlugin as well as
/// SpatialPlugin. Only `sample` exposes queries, borrowing both cache and world
/// until the returned immutable observation is dropped.
///
/// ```compile_fail
/// # use engine_core::{EngineWorld, Transform};
/// # use engine_core::spatial::{RetainedSpatialIndex, SpatialFilter};
/// fn cannot_mutate(cache: &mut RetainedSpatialIndex, world: &mut EngineWorld) {
///     let index = cache.sample(world).unwrap();
///     world.get_mut::<Transform>("owner");
///     index.nearest([0.; 3], 10., SpatialFilter::default(), 1).unwrap();
/// }
/// ```
pub struct RetainedSpatialIndex {
    dimensions: SpatialDimensions,
    source: Option<Arc<()>>,
    observation: Option<ChangeObservation>,
    data: Option<SpatialData>,
}

#[derive(Default)]
struct DirtyEntry {
    point: bool,
    activation: bool,
}

impl RetainedSpatialIndex {
    pub fn new(dimensions: SpatialDimensions) -> Self {
        Self {
            dimensions,
            source: None,
            observation: None,
            data: None,
        }
    }

    /// Refresh at this world boundary and obtain the same immutable query API as
    /// SpatialIndex::sample. Failed refreshes leave the previous cache and cursor
    /// intact; no stale view is returned. Lost journal history explicitly rebuilds.
    pub fn sample<'a>(&'a mut self, world: &'a EngineWorld) -> Result<SpatialIndex<'a>, String> {
        if !world.registry.components.contains_key(SPATIAL_ANCHOR) {
            return Err("SpatialPlugin must be registered before sampling".into());
        }
        let observation = world.observe_changes().map_err(|error| {
            format!("Retained spatial sampling requires ChangeTrackingPlugin: {error}")
        })?;
        let reason = match (&self.source, &self.observation) {
            (None, _) | (_, None) => Some(SpatialRebuildReason::InitialSample),
            (Some(source), _) if !Arc::ptr_eq(source, &world.derived_identity) => {
                Some(SpatialRebuildReason::SourceChanged)
            }
            (_, Some(previous)) if previous.reset_epoch != observation.reset_epoch => {
                Some(SpatialRebuildReason::Reset)
            }
            _ => None,
        };
        let mut stats = SpatialRefreshStats::default();
        let batch = if reason.is_none() {
            match world.changes_after(self.observation.as_ref().unwrap()) {
                Ok(batch) => Some(batch),
                Err(ChangeReadError::ResyncRequired { .. }) => {
                    stats.full_rebuild = Some(SpatialRebuildReason::JournalOverflow);
                    None
                }
                Err(error) => return Err(format!("Retained spatial change read failed: {error}")),
            }
        } else {
            stats.full_rebuild = reason;
            None
        };
        if let Some(batch) = batch {
            stats.journal_records = batch.records.len();
            let mut dirty: BTreeMap<String, DirtyEntry> = BTreeMap::new();
            let mut activation_roots = BTreeSet::new();
            for record in batch.records {
                let Some(id) = record.entity_id else {
                    continue;
                };
                match record.change {
                    ChangeKind::WorldTransformInvalidated => {
                        dirty.entry(id).or_default().point = true
                    }
                    ChangeKind::EntityAdded
                    | ChangeKind::EntityRemoved
                    | ChangeKind::EntityChanged => {
                        dirty.entry(id.clone()).or_default().point = true;
                        activation_roots.insert(id);
                    }
                    ChangeKind::ParentChanged => {
                        activation_roots.insert(id);
                    }
                    ChangeKind::ComponentAdded { component }
                    | ChangeKind::ComponentChanged { component }
                    | ChangeKind::ComponentRemoved { component } => {
                        if component == SPATIAL_ANCHOR || component == "engine.transform3d@1" {
                            dirty.entry(id.clone()).or_default().point = true;
                        }
                        if component == crate::activation::ACTIVATION {
                            activation_roots.insert(id);
                        }
                    }
                    ChangeKind::ResourceChanged { .. } => {}
                }
            }
            for id in world.subtree_ids(&activation_roots) {
                dirty.entry(id).or_default().activation = true;
            }
            let data = self.data.as_ref().unwrap();
            // Stage every fallible point read before touching retained state.
            let mut updates = Vec::new();
            let mut structural = false;
            let mut next_len = data.entries.len();
            for (id, dirty) in dirty {
                let old = data.by_id.get(&id).map(|&i| &data.entries[i]);
                let present = world.get::<SpatialAnchor>(&id).is_some();
                let entry = if present && (dirty.point || old.is_none()) {
                    stats.points_recomputed += 1;
                    stats.activations_refreshed += 1;
                    Some(sample_entry(world, &id)?)
                } else if present && dirty.activation {
                    let mut entry = old.unwrap().clone();
                    entry.active = world.is_entity_active(&id);
                    stats.activations_refreshed += 1;
                    Some(entry)
                } else if !present {
                    None
                } else {
                    continue;
                };
                if old.is_some() != entry.is_some() {
                    structural = true;
                    if entry.is_some() {
                        next_len += 1;
                    } else {
                        next_len -= 1;
                    }
                }
                if old.is_some() || entry.is_some() {
                    updates.push((id, entry));
                }
            }
            if next_len > MAX_SPATIAL_ENTRIES {
                return Err("Spatial index entry capacity exceeded".into());
            }
            let data = self.data.as_mut().unwrap();
            if structural {
                let updates: BTreeMap<_, _> = updates.into_iter().collect();
                data.entries
                    .retain(|entry| !updates.contains_key(&entry.owner.entity_id));
                data.entries.extend(updates.into_values().flatten());
                data.rebuild_tree();
                stats.tree_rebuilt = true;
                stats.nodes_refit = data.nodes.len();
            } else {
                let mut moved = Vec::new();
                for (id, entry) in updates {
                    let index = data.by_id[&id];
                    let entry = entry.unwrap();
                    if entry.position != data.entries[index].position {
                        moved.push(index);
                    }
                    data.entries[index] = entry;
                }
                stats.nodes_refit = data.refit(moved.into_iter());
            }
        } else {
            let data = SpatialData::sample(world, self.dimensions)?;
            stats.points_recomputed = data.entries.len();
            stats.activations_refreshed = data.entries.len();
            stats.nodes_refit = data.nodes.len();
            stats.tree_rebuilt = true;
            self.data = Some(data);
        }
        self.source = Some(world.derived_identity.clone());
        self.observation = Some(observation);
        Ok(SpatialIndex {
            world,
            data: Cow::Borrowed(self.data.as_ref().unwrap()),
            refresh_stats: stats,
        })
    }
}
