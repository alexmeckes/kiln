//! Collider-free, explicitly sampled spatial observations. The borrowed world
//! cannot change while an index is in use; rebuild at the consumer's boundary.
use super::*;
use crate::deferred_commands::EntityLifetime;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Copy, Debug)]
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

#[derive(Debug)]
struct Entry {
    owner: EntityLifetime,
    position: [f32; 3],
    layers: u32,
    active: bool,
}
#[derive(Debug)]
struct Node {
    min: [f32; 3],
    max: [f32; 3],
    // Median entry index; child indices use the same bounded node arena.
    entry: usize,
    children: [Option<usize>; 2],
}

/// Derived immutable point BVH, at most 4096 nodes. This is not checkpointed or
/// a resource. Its borrow prevents retaining live-world results across edits,
/// stepping, restoration or scene replacement. Hits retained after dropping the
/// index are historical observations, never automatically live references.
pub struct SpatialIndex<'world> {
    world: &'world EngineWorld,
    dimensions: SpatialDimensions,
    entries: Vec<Entry>,
    nodes: Vec<Node>,
    root: Option<usize>,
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
        let mut entries = Vec::new();
        for id in world.query::<SpatialAnchor>() {
            if entries.len() == MAX_SPATIAL_ENTRIES {
                return Err("Spatial index entry capacity exceeded".into());
            }
            let anchor = world.get::<SpatialAnchor>(&id).unwrap();
            finite_point(anchor.offset)?;
            let position = world
                .world_matrix(&id)?
                .transform_point3(Vec3::from_array(anchor.offset))
                .to_array();
            // Finite local/world matrices can still overflow when applied.
            finite_point(position)?;
            entries.push(Entry {
                owner: world
                    .entity_lifetime(&id)
                    .ok_or("Spatial owner is missing")?,
                position,
                layers: anchor.layers,
                active: world.is_entity_active(&id),
            });
        }
        let mut index = Self {
            world,
            dimensions,
            entries,
            nodes: Vec::new(),
            root: None,
        };
        let mut order: Vec<_> = (0..index.entries.len()).collect();
        index.root = index.build(&mut order);
        Ok(index)
    }

    pub fn scene_id(&self) -> &str {
        self.world.scene_id()
    }
    pub fn tick(&self) -> u64 {
        self.world.tick()
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn build(&mut self, order: &mut [usize]) -> Option<usize> {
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
        });
        let (left, right) = order.split_at_mut(middle);
        let children = [self.build(left), self.build(&mut right[1..])];
        self.nodes[node].children = children;
        Some(node)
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
        if (0..self.dimensions.axes()).any(|axis| min[axis] > max[axis]) {
            return Err("Spatial AABB has reversed bounds".into());
        }
        valid_limit(limit)?;
        let mut hits = Vec::new();
        self.visit(
            self.root,
            &|node| {
                (0..self.dimensions.axes())
                    .all(|axis| node.min[axis] <= max[axis] && node.max[axis] >= min[axis])
            },
            &mut |entry| {
                if self.matches(entry, filter)
                    && (0..self.dimensions.axes()).all(|axis| {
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
            self.root,
            &|node| {
                let distance: f64 = (0..self.dimensions.axes())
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
                let distance: f64 = (0..self.dimensions.axes())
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
        let node = &self.nodes[node];
        if intersects(node) {
            emit(&self.entries[node.entry])?;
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
