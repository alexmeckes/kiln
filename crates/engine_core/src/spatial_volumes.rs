//! Collider-free, explicitly sampled exact volume overlaps. Broadphase bounds
//! only prune candidates; returned hits pass the shape narrowphase.
use super::*;
use crate::change_tracking::{ChangeKind, ChangeObservation, ChangeReadError};
use crate::deferred_commands::EntityLifetime;
use crate::spatial::{SpatialDimensions, SpatialFilter};
use std::{borrow::Cow, sync::Arc};

pub const SPATIAL_VOLUME: &str = "engine.spatial_volume@1";
pub const MAX_SPATIAL_VOLUME_ENTRIES: usize = engine_model::MAX_ENTITIES;
pub const MAX_SPATIAL_VOLUME_RESULTS: usize = 512;

/// XY interprets Sphere as a circle and Box as its first two local half-extents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SpatialVolumeShape {
    Sphere { radius: f32 },
    Box { half_extents: [f32; 3] },
}

/// Authored local shape. Boxes use the complete affine hierarchy (including
/// shear); circles/spheres require uniform orthogonal composed scale.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialVolume {
    pub offset: [f32; 3],
    pub shape: SpatialVolumeShape,
    pub layers: u32,
}

pub struct SpatialVolumePlugin;
impl Plugin for SpatialVolumePlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_component::<SpatialVolume>(
            SPATIAL_VOLUME,
            json!({"type":"object", "required":["offset","shape","layers"],
                "properties":{
                    "offset":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},
                    "shape":{"oneOf":[
                        {"type":"object","required":["kind","radius"],"properties":{
                            "kind":{"const":"sphere"},"radius":{"type":"number","minimum":0}},"additionalProperties":false},
                        {"type":"object","required":["kind","half_extents"],"properties":{
                            "kind":{"const":"box"},"half_extents":{"type":"array","items":{"type":"number","exclusiveMinimum":0},"minItems":3,"maxItems":3}},"additionalProperties":false}]},
                    "layers":{"type":"integer","minimum":0,"maximum":u32::MAX}},
                "additionalProperties":false}),
            |volume| { finite(volume.offset)?; validate_shape(&volume.shape) },
        )?;
        Ok(())
    }
}

/// World-space query shape, optionally rotated about its center. Rotation must
/// be a finite unit quaternion; query half-extents and radius are world units.
#[derive(Clone, Debug)]
pub struct SpatialVolumeQuery {
    pub center: [f32; 3],
    pub shape: SpatialVolumeShape,
    pub rotation: [f32; 4],
}
impl SpatialVolumeQuery {
    pub fn sphere(center: [f32; 3], radius: f32) -> Self {
        Self {
            center,
            shape: SpatialVolumeShape::Sphere { radius },
            rotation: [0., 0., 0., 1.],
        }
    }
    pub fn cuboid(center: [f32; 3], half_extents: [f32; 3], rotation: [f32; 4]) -> Self {
        Self {
            center,
            shape: SpatialVolumeShape::Box { half_extents },
            rotation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpatialVolumeHit {
    pub scene_id: String,
    pub owner: EntityLifetime,
    pub center: [f32; 3],
}

type V = [f64; 3];
fn axes(dimensions: SpatialDimensions) -> usize {
    if dimensions == SpatialDimensions::Xy {
        2
    } else {
        3
    }
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: V, s: f64) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn finite(p: [f32; 3]) -> Result<(), String> {
    if p.into_iter().all(f32::is_finite) {
        Ok(())
    } else {
        Err("Spatial volume coordinates must be finite".into())
    }
}
fn validate_shape(shape: &SpatialVolumeShape) -> Result<(), String> {
    match shape {
        SpatialVolumeShape::Sphere { radius } if radius.is_finite() && *radius >= 0. => Ok(()),
        SpatialVolumeShape::Box { half_extents }
            if half_extents.iter().all(|v| v.is_finite() && *v > 0.) =>
        {
            Ok(())
        }
        _ => Err(
            "Spatial volume requires a finite nonnegative radius or positive finite half-extents"
                .into(),
        ),
    }
}
#[derive(Clone, Debug, PartialEq)]
enum Geometry {
    Sphere { center: V, radius: f64 },
    // Half-edge vectors preserve the actual affine box, rather than replacing
    // rotated or sheared boxes with their broadphase AABB.
    Box { center: V, edges: [V; 3] },
}
impl Geometry {
    fn center(&self) -> V {
        match self {
            Self::Sphere { center, .. } | Self::Box { center, .. } => *center,
        }
    }
    fn bounds(&self) -> (V, V) {
        let extent = match self {
            Self::Sphere { radius, .. } => [*radius; 3],
            Self::Box { edges, .. } => std::array::from_fn(|i| {
                edges
                    .iter()
                    .fold(0f64, |sum, e| (sum + e[i].abs()).next_up())
            }),
        };
        // Outward rounding at every bound operation avoids losing a true
        // candidate to a rounded-in AABB. Narrowphase uses original geometry.
        let extent = extent.map(f64::next_up);
        (
            sub(self.center(), extent).map(f64::next_down),
            add(self.center(), extent).map(f64::next_up),
        )
    }
}

fn geometry(
    center: [f32; 3],
    shape: &SpatialVolumeShape,
    basis: [V; 3],
    dimensions: SpatialDimensions,
) -> Result<Geometry, String> {
    finite(center)?;
    validate_shape(shape)?;
    if !basis.iter().flatten().all(|v| v.is_finite()) {
        return Err("Spatial volume transform must be finite".into());
    }
    let n = axes(dimensions);
    if n == 2 && (basis[0][2] != 0. || basis[1][2] != 0.) {
        return Err("XY spatial volumes require a plane-preserving composed transform".into());
    }
    let mut center = center.map(f64::from);
    if n == 2 {
        center[2] = 0.;
    }
    let lengths: V = basis.map(|v| dot(v, v).sqrt());
    if lengths[..n].contains(&0.) {
        return Err("Spatial volume transform is singular".into());
    }
    match shape {
        SpatialVolumeShape::Sphere { radius } => {
            // Tolerance admits f32 quaternion/hierarchy roundoff, not authored
            // anisotropy or shear. Radius uses the first composed axis.
            for i in 0..n {
                if (lengths[i] / lengths[0] - 1.).abs() > 1e-6 {
                    return Err("Spatial sphere/circle requires uniform composed scale".into());
                }
                for j in 0..i {
                    if (dot(basis[i], basis[j]) / (lengths[i] * lengths[j])).abs() > 1e-6 {
                        return Err("Spatial sphere/circle does not support composed shear".into());
                    }
                }
            }
            Ok(Geometry::Sphere {
                center,
                radius: f64::from(*radius) * lengths[0],
            })
        }
        SpatialVolumeShape::Box { half_extents } => {
            let mut edges = std::array::from_fn(|i| mul(basis[i], f64::from(half_extents[i])));
            if n == 2 {
                edges[2] = [0.; 3];
            }
            // Bound the complete normalized inverse, rather than pairwise
            // angles: three axes can be jointly ill-conditioned even when
            // every pair and sequential residual appears acceptable.
            let unit: [V; 3] = std::array::from_fn(|i| mul(basis[i], 1. / lengths[i]));
            let inverse_norm_squared = if n == 2 {
                let determinant = cross(unit[0], unit[1])[2];
                2. / (determinant * determinant)
            } else {
                let cofactors = [
                    cross(unit[1], unit[2]),
                    cross(unit[2], unit[0]),
                    cross(unit[0], unit[1]),
                ];
                let determinant = dot(unit[0], cofactors[0]);
                cofactors.iter().map(|v| dot(*v, *v)).sum::<f64>() / (determinant * determinant)
            };
            if !inverse_norm_squared.is_finite() || inverse_norm_squared > 1e8 {
                return Err("Spatial box transform is ill-conditioned (normalized inverse Frobenius norm must not exceed 1e4)".into());
            }
            let determinant = if n == 2 {
                cross(edges[0], edges[1])[2]
            } else {
                dot(edges[0], cross(edges[1], edges[2]))
            };
            if determinant == 0. {
                return Err("Spatial box transform is singular".into());
            }
            Ok(Geometry::Box { center, edges })
        }
    }
}
fn query_geometry(
    query: &SpatialVolumeQuery,
    dimensions: SpatialDimensions,
) -> Result<Geometry, String> {
    let q = query.rotation.map(f64::from);
    let norm: f64 = q.iter().map(|v| v * v).sum();
    if !norm.is_finite() || (norm - 1.).abs() > 1e-6 {
        return Err("Spatial volume query rotation must be a finite unit quaternion".into());
    }
    let [x, y, z, w] = q.map(|v| v / norm.sqrt());
    // Scalar f64 quaternion conversion is shared verbatim by native and Wasm.
    let basis = [
        [
            1. - 2. * (y * y + z * z),
            2. * (x * y + z * w),
            2. * (x * z - y * w),
        ],
        [
            2. * (x * y - z * w),
            1. - 2. * (x * x + z * z),
            2. * (y * z + x * w),
        ],
        [
            2. * (x * z + y * w),
            2. * (y * z - x * w),
            1. - 2. * (x * x + y * y),
        ],
    ];
    geometry(query.center, &query.shape, basis, dimensions)
}

// Exact closest feature search on the affine box: enumerate fixed/free local
// coordinates. At most 27 bounded systems (9 in XY), independent of scene size.
fn point_box_distance_squared(point: V, center: V, edges: [V; 3], n: usize) -> f64 {
    let target = sub(point, center);
    let lengths = edges.map(|e| dot(e, e).sqrt());
    let unit: [V; 3] = std::array::from_fn(|i| {
        if i < n {
            mul(edges[i], 1. / lengths[i])
        } else {
            [0.; 3]
        }
    });
    // Containment uses the direct nonsquared coordinate system. Normal
    // equations are reserved for lower-dimensional boundary features, where
    // a rounded interior classification cannot create a zero-distance hit.
    let contained = if n == 2 {
        let determinant = cross(unit[0], unit[1])[2];
        let coordinates = [
            cross(target, unit[1])[2] / determinant / lengths[0],
            cross(unit[0], target)[2] / determinant / lengths[1],
        ];
        coordinates.into_iter().all(|v| v.abs() <= 1.)
    } else {
        let cofactors = [
            cross(unit[1], unit[2]),
            cross(unit[2], unit[0]),
            cross(unit[0], unit[1]),
        ];
        let determinant = dot(unit[0], cofactors[0]);
        (0..3).all(|i| (dot(target, cofactors[i]) / determinant / lengths[i]).abs() <= 1.)
    };
    if contained {
        return 0.;
    }
    let mut best = f64::INFINITY;
    // Code zero means every coordinate free and was handled above.
    for mut code in 1..3usize.pow(n as u32) {
        let mut free = [0; 3];
        let mut count = 0;
        let mut residual = target;
        let mut coordinates = [0.; 3];
        for i in 0..n {
            let state = code % 3;
            code /= 3;
            if state == 0 {
                free[count] = i;
                count += 1;
            } else {
                coordinates[i] = if state == 1 { -1. } else { 1. };
                residual = sub(residual, mul(edges[i], coordinates[i]));
            }
        }
        let mut system = [[0.; 4]; 3];
        for i in 0..count {
            for j in 0..count {
                system[i][j] = dot(unit[free[i]], unit[free[j]]);
            }
            system[i][count] = dot(unit[free[i]], residual);
        }
        let mut valid = true;
        for i in 0..count {
            let pivot = (i..count)
                .max_by(|&a, &b| system[a][i].abs().total_cmp(&system[b][i].abs()))
                .unwrap();
            system.swap(i, pivot);
            if system[i][i] == 0. {
                valid = false;
                break;
            }
            let scale = system[i][i];
            for value in &mut system[i][i..=count] {
                *value /= scale;
            }
            let pivot_row = system[i];
            for (j, row) in system.iter_mut().enumerate().take(count) {
                if j != i {
                    let scale = row[i];
                    for (value, pivot) in row[i..=count].iter_mut().zip(&pivot_row[i..=count]) {
                        *value -= scale * pivot;
                    }
                }
            }
        }
        if !valid {
            continue;
        }
        for i in 0..count {
            coordinates[free[i]] = system[i][count] / lengths[free[i]];
        }
        if coordinates[..n]
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1.)
        {
            continue;
        }
        let mut delta = target;
        for i in 0..n {
            delta = sub(delta, mul(edges[i], coordinates[i]));
        }
        best = best.min(dot(delta, delta));
    }
    best
}
fn overlaps(a: &Geometry, b: &Geometry, n: usize) -> bool {
    match (a, b) {
        (
            Geometry::Sphere {
                center: a,
                radius: ar,
            },
            Geometry::Sphere {
                center: b,
                radius: br,
            },
        ) => {
            let delta = sub(*a, *b);
            dot(delta, delta) <= (ar + br) * (ar + br)
        }
        (Geometry::Sphere { center, radius }, Geometry::Box { center: bc, edges })
        | (Geometry::Box { center: bc, edges }, Geometry::Sphere { center, radius }) => {
            point_box_distance_squared(*center, *bc, *edges, n) <= radius * radius
        }
        (
            Geometry::Box {
                center: ac,
                edges: ae,
            },
            Geometry::Box {
                center: bc,
                edges: be,
            },
        ) => {
            let delta = sub(*ac, *bc);
            let separated = |axis: V| {
                dot(delta, axis).abs()
                    > ae[..n].iter().map(|e| dot(*e, axis).abs()).sum::<f64>()
                        + be[..n].iter().map(|e| dot(*e, axis).abs()).sum::<f64>()
            };
            if n == 2 {
                for edge in ae[..2].iter().chain(be[..2].iter()) {
                    if separated([-edge[1], edge[0], 0.]) {
                        return false;
                    }
                }
            } else {
                for edges in [ae, be] {
                    for i in 0..3 {
                        if separated(cross(edges[(i + 1) % 3], edges[(i + 2) % 3])) {
                            return false;
                        }
                    }
                }
                for a in ae {
                    for b in be {
                        if separated(cross(*a, *b)) {
                            return false;
                        }
                    }
                }
            }
            true
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    owner: EntityLifetime,
    center: [f32; 3],
    geometry: Geometry,
    min: V,
    max: V,
    layers: u32,
    active: bool,
}
#[derive(Clone, Debug)]
struct Node {
    min: V,
    max: V,
    entry: usize,
    children: [Option<usize>; 2],
    parent: Option<usize>,
}
#[derive(Clone, Debug)]
struct VolumeData {
    dimensions: SpatialDimensions,
    entries: Vec<Entry>,
    nodes: Vec<Node>,
    root: Option<usize>,
    by_id: BTreeMap<String, usize>,
    entry_nodes: Vec<usize>,
}

/// Immutable boundary observation, borrowing the world. Retained hit values are
/// historical scene/incarnation observations after this borrow ends.
pub struct SpatialVolumeIndex<'world> {
    world: &'world EngineWorld,
    data: Cow<'world, VolumeData>,
    refresh_stats: SpatialVolumeRefreshStats,
}
impl<'world> SpatialVolumeIndex<'world> {
    pub fn sample(
        world: &'world EngineWorld,
        dimensions: SpatialDimensions,
    ) -> Result<Self, String> {
        if !world.registry.components.contains_key(SPATIAL_VOLUME) {
            return Err("SpatialVolumePlugin must be registered before sampling".into());
        }
        let data = VolumeData::sample(world, dimensions)?;
        let refresh_stats = SpatialVolumeRefreshStats {
            volumes_recomputed: data.entries.len(),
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
    pub fn refresh_stats(&self) -> SpatialVolumeRefreshStats {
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
    /// Inclusive exact shape overlap, sorted by UUID. Overflow returns an error
    /// without returning a partial set. Broadphase AABBs never constitute a hit.
    pub fn overlap(
        &self,
        query: &SpatialVolumeQuery,
        filter: SpatialFilter,
        limit: usize,
    ) -> Result<Vec<SpatialVolumeHit>, String> {
        let query = query_geometry(query, self.data.dimensions)?;
        self.overlap_geometry(&query, filter, limit, None)
    }
    /// Query the owner's exact sampled affine shape, excluding the owner itself.
    /// Source activation and layers do not gate this explicit query; the filter
    /// applies to targets. An expired lifetime or absent source volume is an error.
    pub fn overlap_entity(
        &self,
        owner: &EntityLifetime,
        filter: SpatialFilter,
        limit: usize,
    ) -> Result<Vec<SpatialVolumeHit>, String> {
        let entry = self
            .data
            .by_id
            .get(&owner.entity_id)
            .map(|index| &self.data.entries[*index])
            .filter(|entry| &entry.owner == owner)
            .ok_or("Spatial volume query owner is missing or expired")?;
        self.overlap_geometry(&entry.geometry, filter, limit, Some(owner))
    }
    fn overlap_geometry(
        &self,
        query: &Geometry,
        filter: SpatialFilter,
        limit: usize,
        excluded: Option<&EntityLifetime>,
    ) -> Result<Vec<SpatialVolumeHit>, String> {
        if !(1..=MAX_SPATIAL_VOLUME_RESULTS).contains(&limit) {
            return Err("Spatial volume result bound must be between 1 and 512".into());
        }
        let (min, max) = query.bounds();
        let params = VolumeQuery {
            min: &min,
            max: &max,
            query,
            filter,
            limit,
            excluded,
        };
        let mut hits = Vec::new();
        self.visit(self.data.root, &params, &mut hits)?;
        hits.sort_by(|a, b| a.owner.entity_id.cmp(&b.owner.entity_id));
        Ok(hits)
    }
    fn visit(
        &self,
        node: Option<usize>,
        params: &VolumeQuery<'_>,
        hits: &mut Vec<SpatialVolumeHit>,
    ) -> Result<(), String> {
        let Some(node) = node else {
            return Ok(());
        };
        let node = &self.data.nodes[node];
        let n = axes(self.data.dimensions);
        if (0..n).any(|i| node.max[i] < params.min[i] || node.min[i] > params.max[i]) {
            return Ok(());
        }
        let entry = &self.data.entries[node.entry];
        if params.excluded != Some(&entry.owner)
            && entry.layers & params.filter.layers != 0
            && (!params.filter.active_only || entry.active)
            && (0..n).all(|i| entry.max[i] >= params.min[i] && entry.min[i] <= params.max[i])
            && overlaps(&entry.geometry, params.query, n)
        {
            if hits.len() == params.limit {
                return Err(
                    "Spatial volume query result capacity exceeded; narrow the query".into(),
                );
            }
            hits.push(SpatialVolumeHit {
                scene_id: self.scene_id().into(),
                owner: entry.owner.clone(),
                center: entry.center,
            });
        }
        for child in node.children {
            self.visit(child, params, hits)?;
        }
        Ok(())
    }
}
struct VolumeQuery<'a> {
    min: &'a V,
    max: &'a V,
    query: &'a Geometry,
    filter: SpatialFilter,
    limit: usize,
    excluded: Option<&'a EntityLifetime>,
}
fn sample_entry_with_volume(
    world: &EngineWorld,
    id: &str,
    volume: &SpatialVolume,
    dimensions: SpatialDimensions,
) -> Result<(Entry, [[f32; 3]; 3]), String> {
    finite(volume.offset)?;
    let matrix = world.world_matrix(id)?;
    let center = matrix
        .transform_point3(Vec3::from_array(volume.offset))
        .to_array();
    let linear = [
        matrix.x_axis.truncate().to_array(),
        matrix.y_axis.truncate().to_array(),
        matrix.z_axis.truncate().to_array(),
    ];
    let basis = [
        linear[0].map(f64::from),
        linear[1].map(f64::from),
        linear[2].map(f64::from),
    ];
    let geom = geometry(center, &volume.shape, basis, dimensions)?;
    let (min, max) = geom.bounds();
    Ok((
        Entry {
            owner: world
                .entity_lifetime(id)
                .ok_or("Spatial volume owner is missing")?,
            center,
            geometry: geom,
            min,
            max,
            layers: volume.layers,
            active: world.is_entity_active(id),
        },
        linear,
    ))
}
impl VolumeData {
    fn sample(world: &EngineWorld, dimensions: SpatialDimensions) -> Result<Self, String> {
        let mut entries = Vec::new();
        if world.has_component_type::<SpatialVolume>() {
            for (id, volume) in world.iter::<SpatialVolume>() {
                if entries.len() == MAX_SPATIAL_VOLUME_ENTRIES {
                    return Err("Spatial volume index entry capacity exceeded".into());
                }
                entries.push(sample_entry_with_volume(world, id, volume, dimensions)?.0);
            }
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
            .map(|(i, e)| (e.owner.entity_id.clone(), i))
            .collect();
        self.nodes.clear();
        self.nodes.reserve(self.entries.len());
        self.entry_nodes = vec![0; self.entries.len()];
        let mut order: Vec<_> = (0..self.entries.len()).collect();
        self.root = self.build(&mut order, None);
    }
    fn build(&mut self, order: &mut [usize], parent: Option<usize>) -> Option<usize> {
        if order.is_empty() {
            return None;
        }
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for &i in order.iter() {
            let entry = &self.entries[i];
            for j in 0..3 {
                min[j] = min[j].min(entry.min[j]);
                max[j] = max[j].max(entry.max[j]);
            }
        }
        let axis = (0..axes(self.dimensions))
            .max_by(|&a, &b| {
                (max[a] - min[a])
                    .total_cmp(&(max[b] - min[b]))
                    .then_with(|| b.cmp(&a))
            })
            .unwrap();
        order.sort_unstable_by(|&a, &b| {
            self.entries[a].geometry.center()[axis]
                .total_cmp(&self.entries[b].geometry.center()[axis])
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
        self.entry_nodes[entry] = node;
        let (left, right) = order.split_at_mut(middle);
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
        if dirty.is_empty() {
            return 0;
        }
        for &i in dirty.iter().rev() {
            let entry = &self.entries[self.nodes[i].entry];
            let (mut min, mut max) = (entry.min, entry.max);
            for child in self.nodes[i].children.into_iter().flatten() {
                for axis in 0..3 {
                    min[axis] = min[axis].min(self.nodes[child].min[axis]);
                    max[axis] = max[axis].max(self.nodes[child].max[axis]);
                }
            }
            self.nodes[i].min = min;
            self.nodes[i].max = max;
        }
        dirty.len()
    }
}

/// Why a retained observation needed a complete baseline instead of journal updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialVolumeRebuildReason {
    InitialSample,
    SourceChanged,
    Reset,
    JournalOverflow,
}

/// Transient work counters for one explicit sampling boundary. They do not enter
/// snapshots/checkpoints and do not affect query results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpatialVolumeRefreshStats {
    pub journal_records: usize,
    pub volumes_recomputed: usize,
    pub activations_refreshed: usize,
    pub nodes_refit: usize,
    pub tree_rebuilt: bool,
    pub full_rebuild: Option<SpatialVolumeRebuildReason>,
}

/// Caller-owned incremental volume cache. Install ChangeTrackingPlugin as well as
/// SpatialVolumePlugin. Only `sample` exposes queries, borrowing both cache and world
/// until the returned immutable observation is dropped.
///
/// ```compile_fail
/// # use engine_core::{EngineWorld, Transform};
/// # use engine_core::spatial_volumes::RetainedSpatialVolumeIndex;
/// # use engine_core::spatial::SpatialFilter;
/// fn cannot_mutate(cache: &mut RetainedSpatialVolumeIndex, world: &mut EngineWorld) {
///     let index = cache.sample(world).unwrap();
///     world.get_mut::<Transform>("owner");
///     index.overlap(&engine_core::spatial_volumes::SpatialVolumeQuery::sphere([0.; 3], 10.), SpatialFilter::default(), 1).unwrap();
/// }
/// ```
pub struct RetainedSpatialVolumeIndex {
    dimensions: SpatialDimensions,
    source: Option<Arc<()>>,
    observation: Option<ChangeObservation>,
    data: Option<VolumeData>,
}

#[derive(Default)]
struct DirtyEntry {
    volume: bool,
    activation: bool,
}

impl RetainedSpatialVolumeIndex {
    pub fn new(dimensions: SpatialDimensions) -> Self {
        Self {
            dimensions,
            source: None,
            observation: None,
            data: None,
        }
    }

    /// Refresh at this world boundary and obtain the same immutable query API as
    /// SpatialVolumeIndex::sample. Failed refreshes leave the previous cache and cursor
    /// intact; no stale view is returned. Lost journal history explicitly rebuilds.
    pub fn sample<'a>(
        &'a mut self,
        world: &'a EngineWorld,
    ) -> Result<SpatialVolumeIndex<'a>, String> {
        if !world.registry.components.contains_key(SPATIAL_VOLUME) {
            return Err("SpatialVolumePlugin must be registered before sampling".into());
        }
        let observation = world.observe_changes().map_err(|error| {
            format!("Retained spatial volume sampling requires ChangeTrackingPlugin: {error}")
        })?;
        let reason = match (&self.source, &self.observation) {
            (None, _) | (_, None) => Some(SpatialVolumeRebuildReason::InitialSample),
            (Some(source), _) if !Arc::ptr_eq(source, &world.derived_identity) => {
                Some(SpatialVolumeRebuildReason::SourceChanged)
            }
            (_, Some(previous)) if previous.reset_epoch != observation.reset_epoch => {
                Some(SpatialVolumeRebuildReason::Reset)
            }
            _ => None,
        };
        let mut stats = SpatialVolumeRefreshStats::default();
        let batch = if reason.is_none() {
            match world.changes_after(self.observation.as_ref().unwrap()) {
                Ok(batch) => Some(batch),
                Err(ChangeReadError::ResyncRequired { .. }) => {
                    stats.full_rebuild = Some(SpatialVolumeRebuildReason::JournalOverflow);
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
            if !batch.records.is_empty() {
                let mut dirty: BTreeMap<String, DirtyEntry> = BTreeMap::new();
                let mut activation_roots = BTreeSet::new();
                for record in batch.records {
                    let Some(id) = record.entity_id else {
                        continue;
                    };
                    match record.change {
                        ChangeKind::WorldTransformInvalidated => {
                            dirty.entry(id).or_default().volume = true
                        }
                        ChangeKind::EntityAdded
                        | ChangeKind::EntityRemoved
                        | ChangeKind::EntityChanged => {
                            dirty.entry(id.clone()).or_default().volume = true;
                            activation_roots.insert(id);
                        }
                        ChangeKind::ParentChanged => {
                            activation_roots.insert(id);
                        }
                        ChangeKind::ComponentAdded { component }
                        | ChangeKind::ComponentChanged { component }
                        | ChangeKind::ComponentRemoved { component } => {
                            if component == SPATIAL_VOLUME || component == "engine.transform3d@1" {
                                dirty.entry(id.clone()).or_default().volume = true;
                            }
                            if component == crate::activation::ACTIVATION {
                                activation_roots.insert(id);
                            }
                        }
                        ChangeKind::ResourceChanged { .. } => {}
                    }
                }
                if !activation_roots.is_empty() {
                    for id in world.subtree_ids(&activation_roots) {
                        dirty.entry(id).or_default().activation = true;
                    }
                }
                if !dirty.is_empty() {
                    let data = self.data.as_ref().unwrap();
                    // Stage every fallible volume read before touching retained state.
                    let mut updates = Vec::new();
                    let mut structural = false;
                    let mut next_len = data.entries.len();
                    for (id, dirty) in dirty {
                        let old = data.by_id.get(&id).map(|&i| &data.entries[i]);
                        let volume = world.get::<SpatialVolume>(&id);
                        let entry = if let Some(volume) = volume {
                            if dirty.volume || old.is_none() {
                                stats.volumes_recomputed += 1;
                                stats.activations_refreshed += 1;
                                Some(
                                    sample_entry_with_volume(world, &id, volume, self.dimensions)?
                                        .0,
                                )
                            } else if dirty.activation
                                && let Some(old_entry) = old
                            {
                                let mut entry = old_entry.clone();
                                entry.active = world.is_entity_active(&id);
                                stats.activations_refreshed += 1;
                                Some(entry)
                            } else {
                                continue;
                            }
                        } else {
                            None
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
                    if next_len > MAX_SPATIAL_VOLUME_ENTRIES {
                        return Err("Spatial volume index entry capacity exceeded".into());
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
                    } else if !updates.is_empty() {
                        let mut moved = Vec::new();
                        for (id, entry) in updates {
                            let index = data.by_id[&id];
                            let entry = entry.unwrap();
                            if entry.geometry != data.entries[index].geometry {
                                moved.push(index);
                            }
                            data.entries[index] = entry;
                        }
                        if !moved.is_empty() {
                            stats.nodes_refit = data.refit(moved.into_iter());
                        }
                    }
                }
            }
        } else {
            let data = VolumeData::sample(world, self.dimensions)?;
            stats.volumes_recomputed = data.entries.len();
            stats.activations_refreshed = data.entries.len();
            stats.nodes_refit = data.nodes.len();
            stats.tree_rebuilt = true;
            self.data = Some(data);
        }
        self.source = Some(world.derived_identity.clone());
        self.observation = Some(observation);
        Ok(SpatialVolumeIndex {
            world,
            data: Cow::Borrowed(self.data.as_ref().unwrap()),
            refresh_stats: stats,
        })
    }
}

pub(crate) struct SampledSweptTarget<'a> {
    pub(crate) owner: EntityLifetime,
    pub(crate) shape: crate::swept_geometry::SweptWorldShape,
    pub(crate) layers: u32,
    pub(crate) active: bool,
    pub(crate) linear: [[f32; 3]; 3],
    pub(crate) volume: &'a SpatialVolume,
}

/// Complete validated geometry for saved continuous trigger observations.
pub(crate) fn sample_swept_targets<'a>(
    world: &'a EngineWorld,
    dimensions: SpatialDimensions,
) -> Result<Vec<SampledSweptTarget<'a>>, String> {
    if !world.has_component_type::<SpatialVolume>() {
        return Ok(Vec::new());
    }
    let mut targets = Vec::new();
    // `world.iter` visits `world.entities` (`BTreeMap`) in ascending entity_id order.
    for (id, volume) in world.iter::<SpatialVolume>() {
        if targets.len() == MAX_SPATIAL_VOLUME_ENTRIES {
            return Err("Swept target capacity exceeded".into());
        }
        let (entry, linear) = sample_entry_with_volume(world, id, volume, dimensions)?;
        let shape = match entry.geometry {
            Geometry::Sphere { center, radius } => {
                crate::swept_geometry::SweptWorldShape::Sphere { center, radius }
            }
            Geometry::Box { center, edges } => {
                crate::swept_geometry::SweptWorldShape::Box { center, edges }
            }
        };
        targets.push(SampledSweptTarget {
            owner: entry.owner,
            shape,
            layers: entry.layers,
            active: entry.active,
            linear,
            volume,
        });
    }
    Ok(targets)
}

/// Reconstruct only a retained frame's shape, without consulting the live world.
pub(crate) fn validate_swept_frame(
    shape: &SpatialVolumeShape,
    linear: [[f32; 3]; 3],
    dimensions: SpatialDimensions,
    retained: &crate::swept_geometry::SweptWorldShape,
) -> Result<(), String> {
    let expected = match geometry([0.; 3], shape, linear.map(|v| v.map(f64::from)), dimensions)? {
        Geometry::Sphere { center, radius } => {
            crate::swept_geometry::SweptWorldShape::Sphere { center, radius }
        }
        Geometry::Box { center, edges } => {
            crate::swept_geometry::SweptWorldShape::Box { center, edges }
        }
    };
    if !expected.same_frame(retained) {
        return Err("Swept target geometry differs from saved authored frame".into());
    }
    Ok(())
}

#[cfg(test)]
mod numerical_tests {
    use super::*;
    #[test]
    fn jointly_ill_conditioned_xyz_axes_reject_even_when_pair_residuals_pass() {
        let e = 0.00011;
        let basis = [[1., 0., 0.], [1., e, 0.], [0., 1., e]];
        assert!(
            geometry(
                [0.; 3],
                &SpatialVolumeShape::Box {
                    half_extents: [1.; 3]
                },
                basis,
                SpatialDimensions::Xyz
            )
            .is_err()
        );
    }
}
