//! Explicit, bounded triangulation for deterministic 2D blend selection.
//! Geometry uses f64 arithmetic over authored f32 coordinates. No topology is
//! inferred, and a selection is shared by pose and root-displacement evaluation.
use super::BlendSample2d;
use std::collections::{BTreeMap, BTreeSet};

type Point = [f64; 2];
type Edge = [usize; 2];
const MIN_AREA: f64 = 1e-8;
const MIN_RELATIVE_AREA: f64 = 1e-8;

/// Positive coefficients in ascending authored sample-index order. Pairwise
/// interpolation consumes this same sequence for poses and motion deltas.
#[derive(Clone, Copy, Debug)]
pub(super) struct Selection {
    contributors: [(usize, f32); 3],
    len: usize,
}
impl Selection {
    #[inline]
    pub(super) fn as_slice(&self) -> &[(usize, f32)] {
        &self.contributors[..self.len]
    }
    fn vertex(index: usize) -> Self {
        Self {
            contributors: [(index, 1.), (0, 0.), (0, 0.)],
            len: 1,
        }
    }
    fn edge(edge: Edge, amount: f64) -> Self {
        let t = amount as f32;
        if t <= 0. {
            Self::vertex(edge[0])
        } else if t >= 1. {
            Self::vertex(edge[1])
        } else {
            Self {
                contributors: [(edge[0], 1. - t), (edge[1], t), (0, 0.)],
                len: 2,
            }
        }
    }
}
fn point(sample: &BlendSample2d) -> Point {
    sample.position.map(f64::from)
}
fn orient(a: Point, b: Point, c: Point) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}
fn distance_squared(a: Point, b: Point) -> f64 {
    let x = b[0] - a[0];
    let y = b[1] - a[1];
    x * x + y * y
}
fn sorted_edge(a: usize, b: usize) -> Edge {
    [a.min(b), a.max(b)]
}
fn edges(triangle: [usize; 3]) -> [Edge; 3] {
    let [a, b, c] = triangle;
    [[a, b], [b, c], [c, a]]
}
fn on_segment(p: Point, a: Point, b: Point) -> bool {
    orient(a, b, p) == 0.
        && (0..2).all(|axis| p[axis] >= a[axis].min(b[axis]) && p[axis] <= a[axis].max(b[axis]))
}
fn strictly_inside(p: Point, triangle: [usize; 3], samples: &[BlendSample2d]) -> bool {
    edges(triangle)
        .iter()
        .all(|[a, b]| orient(point(&samples[*a]), point(&samples[*b]), p) > 0.)
}
fn segments_intersect(a: Point, b: Point, c: Point, d: Point) -> bool {
    let ab_c = orient(a, b, c);
    let ab_d = orient(a, b, d);
    let cd_a = orient(c, d, a);
    let cd_b = orient(c, d, b);
    (ab_c * ab_d < 0. && cd_a * cd_b < 0.)
        || on_segment(a, c, d)
        || on_segment(b, c, d)
        || on_segment(c, a, b)
        || on_segment(d, a, b)
}
fn validate_triangle_pair(
    a: [usize; 3],
    b: [usize; 3],
    samples: &[BlendSample2d],
) -> Result<(), String> {
    for ea in edges(a) {
        for eb in edges(b) {
            if sorted_edge(ea[0], ea[1]) == sorted_edge(eb[0], eb[1]) {
                continue;
            }
            let shared = ea.iter().find(|id| eb.contains(id));
            if let Some(shared) = shared {
                let other_a = ea.iter().find(|id| *id != shared).unwrap();
                let other_b = eb.iter().find(|id| *id != shared).unwrap();
                if on_segment(
                    point(&samples[*other_a]),
                    point(&samples[eb[0]]),
                    point(&samples[eb[1]]),
                ) || on_segment(
                    point(&samples[*other_b]),
                    point(&samples[ea[0]]),
                    point(&samples[ea[1]]),
                ) {
                    return Err("2D blend edges overlap or form a T-junction".into());
                }
            } else if segments_intersect(
                point(&samples[ea[0]]),
                point(&samples[ea[1]]),
                point(&samples[eb[0]]),
                point(&samples[eb[1]]),
            ) {
                return Err("2D blend edges cross or form a T-junction".into());
            }
        }
    }
    if a.iter()
        .any(|id| strictly_inside(point(&samples[*id]), b, samples))
        || b.iter()
            .any(|id| strictly_inside(point(&samples[*id]), a, samples))
    {
        return Err("2D blend triangle interiors overlap".into());
    }
    Ok(())
}

/// Admit one conforming triangulation of a convex polygon, allowing interior
/// samples. A single boundary loop plus connected edge-neighbor faces rules out
/// holes and islands; pairwise geometry rules out folds and hidden overlaps.
pub(super) fn validate(samples: &[BlendSample2d], triangles: &[[usize; 3]]) -> Result<(), String> {
    if !(3..=16).contains(&samples.len()) || !(1..=32).contains(&triangles.len()) {
        return Err("2D blends require 3..16 samples and 1..32 triangles".into());
    }
    let mut children = BTreeSet::new();
    for (index, sample) in samples.iter().enumerate() {
        if !children.insert(&sample.node)
            || sample
                .position
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1e6)
            || samples[..index]
                .iter()
                .any(|other| other.position == sample.position)
        {
            return Err(
                "2D blends require distinct children and distinct finite positions within ±1000000"
                    .into(),
            );
        }
    }
    let mut used = BTreeSet::new();
    let mut unique = BTreeSet::new();
    let mut edge_faces: BTreeMap<Edge, Vec<(usize, Edge)>> = BTreeMap::new();
    for (index, triangle) in triangles.iter().copied().enumerate() {
        let mut canonical = triangle;
        canonical.sort();
        if triangle.iter().any(|id| *id >= samples.len())
            || canonical[0] == canonical[1]
            || canonical[1] == canonical[2]
            || !unique.insert(canonical)
        {
            return Err(
                "2D blend triangles require distinct in-range sample indices and no duplicates"
                    .into(),
            );
        }
        let [a, b, c] = triangle.map(|id| point(&samples[id]));
        let area = orient(a, b, c);
        let longest = distance_squared(a, b)
            .max(distance_squared(b, c))
            .max(distance_squared(c, a));
        if area <= MIN_AREA || area <= longest * MIN_RELATIVE_AREA {
            return Err("2D blend triangles must be counterclockwise with twice-area > 1e-8 and > 1e-8 times the longest squared edge".into());
        }
        used.extend(triangle);
        for edge in edges(triangle) {
            edge_faces
                .entry(sorted_edge(edge[0], edge[1]))
                .or_default()
                .push((index, edge));
        }
    }
    if used.len() != samples.len() {
        return Err("Every 2D blend sample must belong to the triangulation".into());
    }
    let mut neighbors = vec![Vec::new(); triangles.len()];
    let mut boundary = BTreeMap::new();
    let mut incoming = BTreeSet::new();
    for faces in edge_faces.values() {
        match faces.as_slice() {
            [(face_a, edge_a), (face_b, edge_b)]
                if edge_a[0] == edge_b[1] && edge_a[1] == edge_b[0] =>
            {
                neighbors[*face_a].push(*face_b);
                neighbors[*face_b].push(*face_a);
            }
            [(_, edge)] => {
                if boundary.insert(edge[0], edge[1]).is_some() || !incoming.insert(edge[1]) {
                    return Err("2D blend boundary must be a simple closed polygon".into());
                }
            }
            _ => {
                return Err(
                    "2D blend edges must have one boundary face or two oppositely oriented faces"
                        .into(),
                );
            }
        }
    }
    let mut reached = BTreeSet::new();
    let mut pending = vec![0];
    while let Some(face) = pending.pop() {
        if reached.insert(face) {
            pending.extend(&neighbors[face]);
        }
    }
    if reached.len() != triangles.len() {
        return Err("2D blend triangles must form one connected edge-neighbor domain".into());
    }
    let start = *boundary
        .keys()
        .next()
        .ok_or("2D blend requires an outer boundary")?;
    let mut polygon = Vec::new();
    let mut current = start;
    loop {
        if polygon.contains(&current) {
            break;
        }
        polygon.push(current);
        current = *boundary.get(&current).ok_or("2D blend boundary is open")?;
    }
    if current != start || polygon.len() != boundary.len() {
        return Err("2D blend boundary must have one loop without holes".into());
    }
    for index in 0..polygon.len() {
        let a = point(&samples[polygon[index]]);
        let b = point(&samples[polygon[(index + 1) % polygon.len()]]);
        let c = point(&samples[polygon[(index + 2) % polygon.len()]]);
        if orient(a, b, c) < 0. {
            return Err("2D blend outer boundary must be convex".into());
        }
    }
    for (index, triangle) in triangles.iter().enumerate() {
        for other in &triangles[index + 1..] {
            validate_triangle_pair(*triangle, *other, samples)?;
        }
    }
    Ok(())
}
fn projection(p: Point, a: Point, b: Point) -> (f64, Point) {
    let delta = [b[0] - a[0], b[1] - a[1]];
    let t = (((p[0] - a[0]) * delta[0] + (p[1] - a[1]) * delta[1]) / distance_squared(a, b))
        .clamp(0., 1.);
    let projected = [a[0] + delta[0] * t, a[1] + delta[1] * t];
    (t, projected)
}
/// Called only after topology and numeric parameter validation. Boundary edges
/// and shared interior edges use one canonical endpoint ordering; triangle list
/// order and cyclic permutations cannot choose a different pose at a seam.
pub(super) fn select(samples: &[BlendSample2d], triangles: &[[usize; 3]], p: Point) -> Selection {
    if let Some(index) = samples.iter().position(|sample| point(sample) == p) {
        return Selection::vertex(index);
    }
    // Bounded by MAX_TRIANGLES = 32 -> at most 96 directed edges; sort and count on stack.
    let mut raw_edges = [[0usize; 2]; 96];
    let mut raw_edge_len = 0usize;
    for triangle in triangles {
        for [a, b] in edges(*triangle) {
            raw_edges[raw_edge_len] = sorted_edge(a, b);
            raw_edge_len += 1;
        }
    }
    raw_edges[..raw_edge_len].sort_unstable();
    let mut unique_edges = [([0usize; 2], 0u8); 96];
    let mut unique_len = 0usize;
    let mut i = 0usize;
    while i < raw_edge_len {
        let edge = raw_edges[i];
        let mut count = 1u8;
        i += 1;
        while i < raw_edge_len && raw_edges[i] == edge {
            count = count.saturating_add(1);
            i += 1;
        }
        unique_edges[unique_len] = (edge, count);
        unique_len += 1;
    }
    for &(edge, _) in &unique_edges[..unique_len] {
        let a = point(&samples[edge[0]]);
        let b = point(&samples[edge[1]]);
        if on_segment(p, a, b) {
            return Selection::edge(edge, projection(p, a, b).0);
        }
    }
    let mut ordered = [[0usize; 3]; 32];
    let tri_len = triangles.len();
    for (dst, &tri) in ordered[..tri_len].iter_mut().zip(triangles.iter()) {
        let mut t = tri;
        t.sort_unstable();
        *dst = t;
    }
    ordered[..tri_len].sort_unstable();
    for &triangle in &ordered[..tri_len] {
        let [a, b, c] = triangle.map(|id| point(&samples[id]));
        let area = orient(a, b, c);
        let weights = [
            orient(b, c, p) / area,
            orient(c, a, p) / area,
            orient(a, b, p) / area,
        ];
        if weights.iter().all(|weight| *weight >= 0.) {
            let total: f64 = weights.iter().sum();
            let mut contributors = [(0usize, 0.0f32); 3];
            let mut len = 0usize;
            for (index, weight) in triangle.into_iter().zip(weights) {
                let weight = (weight / total) as f32;
                if weight > 0. {
                    contributors[len] = (index, weight);
                    len += 1;
                }
            }
            return Selection { contributors, len };
        }
    }
    // Convex admission makes the nearest point unique. Equal endpoint distances
    // still use lexicographic edge indices as an explicit deterministic tie-break.
    let mut nearest = None;
    for &(edge, count) in &unique_edges[..unique_len] {
        if count != 1 {
            continue;
        }
        let (t, projected) = projection(p, point(&samples[edge[0]]), point(&samples[edge[1]]));
        // Factoring |projected-p|² - |old-p|² avoids losing small differences
        // to the shared |p|² term for allowed parameters as large as 1e12.
        if nearest
            .as_ref()
            .is_none_or(|(_, _, old): &(Edge, f64, Point)| {
                (projected[0] - old[0]) * (projected[0] + old[0] - 2. * p[0])
                    + (projected[1] - old[1]) * (projected[1] + old[1] - 2. * p[1])
                    < 0.
            })
        {
            nearest = Some((edge, t, projected));
        }
    }
    let (edge, t, _) = nearest.expect("Validated 2D topology has a boundary");
    Selection::edge(edge, t)
}
