//! Deterministic 3D multi-level triangle-soup NavMesh baker and 3D funnel pathfinder.
//!
//! Bakes arbitrary 3D world-space triangle soups (Y-up, right-handed) into connected
//! convex polygon regions with overhead vertical clearance filtering, conservative
//! `agent_radius` boundary insetting, sloped ramp portals, vertical `step_height`
//! stair portals, A* + 3D string-pulling pathfinding, and conversion into Kiln's
//! [`crate::NavigationMesh`] component format.
//!
//! All transcendental math uses `libm` exclusively, and all inputs are canonicalized
//! so outputs are bit-identical across runs and input triangle permutations.

use crate::{
    MAX_NAVIGATION_LINKS, MAX_NAVIGATION_PORTALS, MAX_NAVIGATION_REGIONS, MAX_NAVIGATION_VERTICES,
    NAVIGATION_GEOMETRY_EPSILON, NavigationClearance, NavigationLink, NavigationLinkKind,
    NavigationMesh, NavigationPortal, NavigationRegion, validate_navigation_mesh,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};
use std::sync::OnceLock;

const DEGENERATE_AREA_SQ_EPS: f32 = 1e-12;
const COPLANAR_NORMAL_EPS: f32 = 1e-4;
const COPLANAR_PLANE_EPS: f32 = 1e-4;
const CLEARANCE_FLOOR_EPS: f32 = 1e-3;
const CLEARANCE_CEILING_EPS: f32 = 1e-4;
const EDGE_MATCH_EPS: f32 = 1e-3;
const PORTAL_MIN_WIDTH: f32 = 1e-3;
const BARY_EPS: f32 = 1e-6;
const CONVEX_TURN_EPS: f32 = 1e-5;
const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;
const RAD_TO_DEG: f32 = 180.0 / core::f32::consts::PI;

/// Configuration for deterministic 3D multi-level triangle-soup NavMesh baking.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavMeshBakeConfig {
    /// Horizontal capsule radius inset applied to non-portal boundary edges (metres).
    pub agent_radius: f32,
    /// Minimum vertical headroom required above walkable surfaces (metres).
    pub agent_height: f32,
    /// Maximum walkable surface slope from horizontal `+Y` (degrees, `0..=89`).
    pub max_slope_deg: f32,
    /// Maximum vertical step height bridged between adjacent horizontal/sloped edges (metres).
    pub step_height: f32,
    /// Minimum post-inset 3D polygon area kept in the baked mesh (square metres).
    pub min_region_area: f32,
}

impl Default for NavMeshBakeConfig {
    fn default() -> Self {
        Self {
            agent_radius: 0.35,
            agent_height: 1.8,
            max_slope_deg: 45.0,
            step_height: 0.45,
            min_region_area: 0.25,
        }
    }
}

/// A single convex, coplanar, upward-wound baked navigation polygon region.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedNavRegion {
    /// Deterministic sequential region ID.
    pub id: u32,
    /// Convex, coplanar, upward-wound polygon vertices in static world coordinates.
    pub vertices: Vec<[f32; 3]>,
    /// Unit upward surface normal (`normal[1] > 0`).
    pub normal: [f32; 3],
    /// 3D polygon centroid.
    pub centroid: [f32; 3],
    /// Surface area in square metres.
    pub area: f32,
    /// Surface slope angle in degrees from `+Y`.
    pub slope_deg: f32,
    /// Axis-aligned bounding box minimum.
    pub bounds_min: [f32; 3],
    /// Axis-aligned bounding box maximum.
    pub bounds_max: [f32; 3],
}

/// A portal connecting two adjacent baked regions (shared 3D edge or vertical step edge).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedNavPortal {
    /// Deterministic sequential portal ID.
    pub id: u32,
    /// Index into [`BakedNavMesh::regions`] for the first region.
    pub region_a: usize,
    /// Index into [`BakedNavMesh::regions`] for the second region.
    pub region_b: usize,
    /// Portal segment endpoints lying on `region_a`'s boundary.
    pub edge_a: [[f32; 3]; 2],
    /// Portal segment endpoints lying on `region_b`'s boundary.
    pub edge_b: [[f32; 3]; 2],
    /// Maximum vertical difference across the portal endpoints (`0` for seamless/ramp portals).
    pub step_delta: f32,
}

/// Deterministic baked 3D multi-level navigation mesh with portal graph and pathfinding.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedNavMesh {
    /// Baking configuration used to produce this mesh.
    pub config: NavMeshBakeConfig,
    /// Walkable convex polygon regions in canonical deterministic order.
    pub regions: Vec<BakedNavRegion>,
    /// Bidirectional portals connecting adjacent regions in canonical deterministic order.
    pub portals: Vec<BakedNavPortal>,
    /// Input triangles rejected due to slope exceeding `max_slope_deg` or downward normal.
    pub rejected_slope: usize,
    /// Walkable triangles rejected due to low overhead vertical clearance (`< agent_height`).
    pub rejected_clearance: usize,
    /// Candidate regions rejected after `agent_radius` inset or `min_region_area` filtering.
    pub rejected_area: usize,
    /// Derived Region BVH and CSR portal adjacency graph; excluded from wire serde and equality.
    #[serde(skip)]
    accel: OnceLock<BakedNavCache>,
}

impl Clone for BakedNavMesh {
    fn clone(&self) -> Self {
        let accel = OnceLock::new();
        if let Some(cached) = self.accel.get() {
            let _ = accel.set(cached.clone());
        }
        Self {
            config: self.config,
            regions: self.regions.clone(),
            portals: self.portals.clone(),
            rejected_slope: self.rejected_slope,
            rejected_clearance: self.rejected_clearance,
            rejected_area: self.rejected_area,
            accel,
        }
    }
}

impl PartialEq for BakedNavMesh {
    fn eq(&self, other: &Self) -> bool {
        self.config == other.config
            && self.regions == other.regions
            && self.portals == other.portals
            && self.rejected_slope == other.rejected_slope
            && self.rejected_clearance == other.rejected_clearance
            && self.rejected_area == other.rejected_area
    }
}

/// Generic deterministic 3D AABB BVH over indexed items (triangles, edges, or regions).
#[derive(Clone, Debug, Default)]
struct AabbBvhNode {
    min: [f32; 3],
    max: [f32; 3],
    /// When `right == 0`, leaf covering `leaves[left..left + count]`; else child node indices.
    left: u32,
    right: u32,
    count: u32,
}

#[derive(Clone, Debug, Default)]
struct AabbBvh {
    nodes: Vec<AabbBvhNode>,
    leaves: Vec<usize>,
}

impl AabbBvh {
    const LEAF_CAP: usize = 4;

    fn build(aabbs: &[([f32; 3], [f32; 3])]) -> Self {
        if aabbs.is_empty() {
            return Self::default();
        }
        let centroids: Vec<[f32; 3]> = aabbs
            .iter()
            .map(|(lo, hi)| {
                [
                    (lo[0] + hi[0]) * 0.5,
                    (lo[1] + hi[1]) * 0.5,
                    (lo[2] + hi[2]) * 0.5,
                ]
            })
            .collect();
        let mut indices: Vec<usize> = (0..aabbs.len()).collect();
        let mut bvh = Self {
            nodes: Vec::with_capacity(aabbs.len() * 2),
            leaves: Vec::with_capacity(aabbs.len()),
        };
        bvh.build_node(&mut indices, aabbs, &centroids);
        bvh
    }

    fn build_node(
        &mut self,
        slice: &mut [usize],
        aabbs: &[([f32; 3], [f32; 3])],
        centroids: &[[f32; 3]],
    ) -> u32 {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        let mut c_min = [f32::INFINITY; 3];
        let mut c_max = [f32::NEG_INFINITY; 3];
        for &idx in slice.iter() {
            let (lo, hi) = aabbs[idx];
            let c = centroids[idx];
            for axis in 0..3 {
                min[axis] = min[axis].min(lo[axis]);
                max[axis] = max[axis].max(hi[axis]);
                c_min[axis] = c_min[axis].min(c[axis]);
                c_max[axis] = c_max[axis].max(c[axis]);
            }
        }
        let node_idx = self.nodes.len() as u32;
        if slice.len() <= Self::LEAF_CAP {
            let start = self.leaves.len() as u32;
            slice.sort_unstable();
            self.leaves.extend_from_slice(slice);
            self.nodes.push(AabbBvhNode {
                min,
                max,
                left: start,
                right: 0,
                count: slice.len() as u32,
            });
            return node_idx;
        }
        let ext = [
            c_max[0] - c_min[0],
            c_max[1] - c_min[1],
            c_max[2] - c_min[2],
        ];
        let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] {
            0
        } else if ext[1] >= ext[2] {
            1
        } else {
            2
        };
        slice.sort_by(|&a, &b| {
            centroids[a][axis]
                .total_cmp(&centroids[b][axis])
                .then_with(|| a.cmp(&b))
        });
        let mid = slice.len() / 2;
        let (l_slice, r_slice) = slice.split_at_mut(mid);
        self.nodes.push(AabbBvhNode {
            min,
            max,
            left: 0,
            right: 0,
            count: (l_slice.len() + r_slice.len()) as u32,
        });
        let left = self.build_node(l_slice, aabbs, centroids);
        let right = self.build_node(r_slice, aabbs, centroids);
        self.nodes[node_idx as usize].left = left;
        self.nodes[node_idx as usize].right = right;
        node_idx
    }

    #[inline]
    fn query_aabb(&self, q_min: [f32; 3], q_max: [f32; 3], mut on_leaf: impl FnMut(usize) -> bool) {
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = [0u32; 64];
        let mut top = 1usize;
        stack[0] = 0;
        while top > 0 {
            top -= 1;
            let node = &self.nodes[stack[top] as usize];
            if node.max[0] < q_min[0]
                || node.min[0] > q_max[0]
                || node.max[1] < q_min[1]
                || node.min[1] > q_max[1]
                || node.max[2] < q_min[2]
                || node.min[2] > q_max[2]
            {
                continue;
            }
            if node.right == 0 {
                let start = node.left as usize;
                let end = start + node.count as usize;
                for &idx in &self.leaves[start..end] {
                    if !on_leaf(idx) {
                        return;
                    }
                }
            } else {
                stack[top] = node.right;
                top += 1;
                stack[top] = node.left;
                top += 1;
            }
        }
    }
}

#[inline]
fn baked_aabb_dist_sq_f64(p: V3, min: [f32; 3], max: [f32; 3]) -> f64 {
    let dx = if p.x < min[0] {
        f64::from(min[0]) - f64::from(p.x)
    } else if p.x > max[0] {
        f64::from(p.x) - f64::from(max[0])
    } else {
        0.0
    };
    let dy = if p.y < min[1] {
        f64::from(min[1]) - f64::from(p.y)
    } else if p.y > max[1] {
        f64::from(p.y) - f64::from(max[1])
    } else {
        0.0
    };
    let dz = if p.z < min[2] {
        f64::from(min[2]) - f64::from(p.z)
    } else if p.z > max[2] {
        f64::from(p.z) - f64::from(max[2])
    } else {
        0.0
    };
    dx * dx + dy * dy + dz * dz
}

#[derive(Clone, Copy, Debug)]
struct CsrPortalEdge {
    next_state: u32,
    mid: V3,
    step_delta: f32,
}

/// Cached Region BVH + CSR portal adjacency graph + precomputed portal states for `BakedNavMesh`.
#[derive(Clone, Debug)]
struct BakedNavCache {
    region_bvh: AabbBvh,
    /// CSR offsets of length `regions.len() + 1`.
    adj_offsets: Vec<u32>,
    /// Flat CSR portal edges in canonical ascending portal index order per region.
    adj_edges: Vec<CsrPortalEdge>,
    /// Precomputed arrival region for state `s` (`1..=2*portals.len()`).
    state_region: Vec<u32>,
    /// Precomputed arrival midpoint for state `s` (`1..=2*portals.len()`).
    state_point: Vec<V3>,
    /// Precomputed portal index for state `s` (`1..=2*portals.len()`).
    state_portal: Vec<u32>,
}

impl BakedNavCache {
    fn build(regions: &[BakedNavRegion], portals: &[BakedNavPortal]) -> Self {
        let aabbs: Vec<([f32; 3], [f32; 3])> = regions
            .iter()
            .map(|r| (r.bounds_min, r.bounds_max))
            .collect();
        let region_bvh = AabbBvh::build(&aabbs);

        let num_regions = regions.len();
        let mut counts = vec![0u32; num_regions];
        for portal in portals {
            counts[portal.region_a] += 1;
            counts[portal.region_b] += 1;
        }
        let mut adj_offsets = Vec::with_capacity(num_regions + 1);
        let mut acc = 0u32;
        adj_offsets.push(0);
        for c in &counts {
            acc += *c;
            adj_offsets.push(acc);
        }

        let mut cursors = adj_offsets[..num_regions].to_vec();
        let mut adj_edges = vec![
            CsrPortalEdge {
                next_state: 0,
                mid: V3::new(0.0, 0.0, 0.0),
                step_delta: 0.0,
            };
            acc as usize
        ];

        let num_states = 1 + portals.len() * 2;
        let mut state_region = vec![0u32; num_states];
        let mut state_point = vec![V3::new(0.0, 0.0, 0.0); num_states];
        let mut state_portal = vec![0u32; num_states];

        for (p_idx, portal) in portals.iter().enumerate() {
            let mid_a = V3::from_arr(portal.edge_a[0])
                .add(V3::from_arr(portal.edge_a[1]))
                .scale(0.5);
            let mid_b = V3::from_arr(portal.edge_b[0])
                .add(V3::from_arr(portal.edge_b[1]))
                .scale(0.5);
            let mid = mid_a.add(mid_b).scale(0.5);

            let sa = (1 + 2 * p_idx) as u32;
            let sb = (1 + 2 * p_idx + 1) as u32;

            state_region[sa as usize] = portal.region_a as u32;
            state_point[sa as usize] = mid;
            state_portal[sa as usize] = p_idx as u32;

            state_region[sb as usize] = portal.region_b as u32;
            state_point[sb as usize] = mid;
            state_portal[sb as usize] = p_idx as u32;

            // Edge leaving region_a arrives in region_b (state sb).
            let slot_a = cursors[portal.region_a] as usize;
            adj_edges[slot_a] = CsrPortalEdge {
                next_state: sb,
                mid,
                step_delta: portal.step_delta,
            };
            cursors[portal.region_a] += 1;

            // Edge leaving region_b arrives in region_a (state sa).
            let slot_b = cursors[portal.region_b] as usize;
            adj_edges[slot_b] = CsrPortalEdge {
                next_state: sa,
                mid,
                step_delta: portal.step_delta,
            };
            cursors[portal.region_b] += 1;
        }

        Self {
            region_bvh,
            adj_offsets,
            adj_edges,
            state_region,
            state_point,
            state_portal,
        }
    }
}

const MAX_BAKED_ASTAR_STATES_CAP: usize = 8_192;
const MAX_BAKED_ASTAR_OPEN_CAP: usize = 16_384;

#[derive(Default)]
struct BakedAStarScratch {
    g_score: Vec<f32>,
    parent: Vec<u32>,
    seen_stamp: Vec<u32>,
    closed_stamp: Vec<u32>,
    stamp: u32,
    open: BinaryHeap<AStarNode>,
    chain: Vec<usize>,
    corridor_portals: Vec<DirectedPortal>,
}

impl BakedAStarScratch {
    fn prepare(&mut self, num_states: usize) -> u32 {
        if self.stamp == u32::MAX {
            self.seen_stamp.fill(0);
            self.closed_stamp.fill(0);
            self.stamp = 1;
        } else {
            self.stamp += 1;
        }
        if self.g_score.len() < num_states {
            self.g_score.resize(num_states, f32::INFINITY);
            self.parent.resize(num_states, u32::MAX);
            self.seen_stamp.resize(num_states, 0);
            self.closed_stamp.resize(num_states, 0);
        }
        self.open.clear();
        self.chain.clear();
        self.corridor_portals.clear();
        self.stamp
    }

    fn reset_and_cap(&mut self) {
        self.open.clear();
        if self.open.capacity() > MAX_BAKED_ASTAR_OPEN_CAP {
            self.open.shrink_to_fit();
        }
        self.chain.clear();
        if self.chain.capacity() > MAX_BAKED_ASTAR_STATES_CAP {
            self.chain.shrink_to_fit();
        }
        self.corridor_portals.clear();
        if self.corridor_portals.capacity() > MAX_BAKED_ASTAR_STATES_CAP {
            self.corridor_portals.shrink_to_fit();
        }
        if self.g_score.capacity() > MAX_BAKED_ASTAR_STATES_CAP {
            self.g_score.clear();
            self.g_score.shrink_to_fit();
            self.parent.clear();
            self.parent.shrink_to_fit();
            self.seen_stamp.clear();
            self.seen_stamp.shrink_to_fit();
            self.closed_stamp.clear();
            self.closed_stamp.shrink_to_fit();
            self.stamp = 0;
        }
    }
}

thread_local! {
    static BAKED_ASTAR_SCRATCH: RefCell<BakedAStarScratch> =
        RefCell::new(BakedAStarScratch::default());
}

fn with_baked_astar_scratch<R>(f: impl FnOnce(&mut BakedAStarScratch) -> R) -> R {
    let mut scratch = BAKED_ASTAR_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = BAKED_ASTAR_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[derive(Clone, Copy, Debug)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

impl V3 {
    #[inline]
    fn new(x: f32, y: f32, z: f32) -> Self {
        Self {
            x: clean_zero(x),
            y: clean_zero(y),
            z: clean_zero(z),
        }
    }

    #[inline]
    fn from_arr(a: [f32; 3]) -> Self {
        Self::new(a[0], a[1], a[2])
    }

    #[inline]
    fn to_arr(self) -> [f32; 3] {
        [clean_zero(self.x), clean_zero(self.y), clean_zero(self.z)]
    }

    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }

    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    #[inline]
    fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    #[inline]
    fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline]
    fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    #[inline]
    fn len_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    fn len(self) -> f32 {
        libm::sqrtf(self.len_sq())
    }

    #[inline]
    fn dist(self, o: Self) -> f32 {
        self.sub(o).len()
    }

    #[inline]
    fn dist_sq(self, o: Self) -> f32 {
        self.sub(o).len_sq()
    }

    #[inline]
    fn normalize(self) -> Option<Self> {
        let l = self.len();
        if l <= 1e-12 {
            None
        } else {
            Some(self.scale(1.0 / l))
        }
    }

    #[inline]
    fn lerp(self, o: Self, t: f32) -> Self {
        Self::new(
            self.x + (o.x - self.x) * t,
            self.y + (o.y - self.y) * t,
            self.z + (o.z - self.z) * t,
        )
    }

    #[inline]
    fn xz(self) -> V2 {
        V2::new(self.x, self.z)
    }
}

#[derive(Clone, Copy, Debug)]
struct V2 {
    x: f32,
    z: f32,
}

impl V2 {
    #[inline]
    fn new(x: f32, z: f32) -> Self {
        Self {
            x: clean_zero(x),
            z: clean_zero(z),
        }
    }

    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.z + o.z)
    }

    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.z - o.z)
    }

    #[inline]
    fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.z * s)
    }

    #[inline]
    fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.z * o.z
    }

    #[inline]
    fn cross(self, o: Self) -> f32 {
        self.x * o.z - self.z * o.x
    }

    #[inline]
    fn len_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    fn len(self) -> f32 {
        libm::sqrtf(self.len_sq())
    }
}

#[inline]
fn clean_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

#[inline]
fn cmp_point(a: &[f32; 3], b: &[f32; 3]) -> Ordering {
    a[0].total_cmp(&b[0])
        .then_with(|| a[1].total_cmp(&b[1]))
        .then_with(|| a[2].total_cmp(&b[2]))
}

#[inline]
fn cmp_triangle(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> Ordering {
    cmp_point(&a[0], &b[0])
        .then_with(|| cmp_point(&a[1], &b[1]))
        .then_with(|| cmp_point(&a[2], &b[2]))
}

/// Cyclically rotate triangle vertices so the lexicographically smallest vertex is first,
/// preserving winding order.
fn canonicalize_triangle(tri: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let t = [
        [
            clean_zero(tri[0][0]),
            clean_zero(tri[0][1]),
            clean_zero(tri[0][2]),
        ],
        [
            clean_zero(tri[1][0]),
            clean_zero(tri[1][1]),
            clean_zero(tri[1][2]),
        ],
        [
            clean_zero(tri[2][0]),
            clean_zero(tri[2][1]),
            clean_zero(tri[2][2]),
        ],
    ];
    let mut best = 0usize;
    if cmp_point(&t[1], &t[best]).is_lt() {
        best = 1;
    }
    if cmp_point(&t[2], &t[best]).is_lt() {
        best = 2;
    }
    [t[best], t[(best + 1) % 3], t[(best + 2) % 3]]
}

/// Cyclically rotate polygon vertices so the lexicographically smallest vertex is first,
/// preserving upward winding order.
fn canonicalize_polygon(mut verts: Vec<[f32; 3]>) -> Vec<[f32; 3]> {
    if verts.is_empty() {
        return verts;
    }
    for v in &mut verts {
        v[0] = clean_zero(v[0]);
        v[1] = clean_zero(v[1]);
        v[2] = clean_zero(v[2]);
    }
    let mut best = 0usize;
    for i in 1..verts.len() {
        if cmp_point(&verts[i], &verts[best]).is_lt() {
            best = i;
        }
    }
    verts.rotate_left(best);
    verts
}

fn validate_config(config: &NavMeshBakeConfig) -> Result<(), String> {
    if !config.agent_radius.is_finite() || !(0.0..=100.0).contains(&config.agent_radius) {
        return Err("NavMeshBakeConfig.agent_radius must be finite and within 0..=100".into());
    }
    if !config.agent_height.is_finite() || !(0.01..=1000.0).contains(&config.agent_height) {
        return Err("NavMeshBakeConfig.agent_height must be finite and within 0.01..=1000".into());
    }
    if !config.max_slope_deg.is_finite() || !(0.0..=89.0).contains(&config.max_slope_deg) {
        return Err("NavMeshBakeConfig.max_slope_deg must be finite and within 0..=89".into());
    }
    if !config.step_height.is_finite() || !(0.0..=100.0).contains(&config.step_height) {
        return Err("NavMeshBakeConfig.step_height must be finite and within 0..=100".into());
    }
    if !config.min_region_area.is_finite() || !(0.0..=1e6).contains(&config.min_region_area) {
        return Err("NavMeshBakeConfig.min_region_area must be finite and >= 0".into());
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct SoupTriangle {
    verts: [V3; 3],
    normal: V3,
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
    min_z: f32,
    max_z: f32,
}

impl SoupTriangle {
    fn new(raw: [[f32; 3]; 3], normal: V3) -> Self {
        let verts = [
            V3::from_arr(raw[0]),
            V3::from_arr(raw[1]),
            V3::from_arr(raw[2]),
        ];
        let min_x = verts[0].x.min(verts[1].x).min(verts[2].x);
        let max_x = verts[0].x.max(verts[1].x).max(verts[2].x);
        let min_y = verts[0].y.min(verts[1].y).min(verts[2].y);
        let max_y = verts[0].y.max(verts[1].y).max(verts[2].y);
        let min_z = verts[0].z.min(verts[1].z).min(verts[2].z);
        let max_z = verts[0].z.max(verts[1].z).max(verts[2].z);
        Self {
            verts,
            normal,
            min_x,
            max_x,
            min_y,
            max_y,
            min_z,
            max_z,
        }
    }

    /// Evaluate the triangle's Y elevation at `(x, z)` if `(x, z)` lies inside its XZ projection.
    fn eval_y_at_xz(&self, x: f32, z: f32) -> Option<f32> {
        if x < self.min_x - BARY_EPS
            || x > self.max_x + BARY_EPS
            || z < self.min_z - BARY_EPS
            || z > self.max_z + BARY_EPS
        {
            return None;
        }
        let a = self.verts[0];
        let b = self.verts[1];
        let c = self.verts[2];
        let denom = (b.z - c.z) * (a.x - c.x) + (c.x - b.x) * (a.z - c.z);
        if denom.abs() <= 1e-10 {
            return None;
        }
        let inv_denom = 1.0 / denom;
        let u = ((b.z - c.z) * (x - c.x) + (c.x - b.x) * (z - c.z)) * inv_denom;
        let v = ((c.z - a.z) * (x - c.x) + (a.x - c.x) * (z - c.z)) * inv_denom;
        let w = 1.0 - u - v;
        if u >= -BARY_EPS && v >= -BARY_EPS && w >= -BARY_EPS {
            Some(u * a.y + v * b.y + w * c.y)
        } else {
            None
        }
    }
}

/// Check whether a walkable triangle has sufficient vertical headroom (`>= agent_height`)
/// against all other non-vertical triangles in the soup, accelerated by a 3D AABB BVH.
fn has_vertical_clearance_bvh(
    tri_idx: usize,
    soup: &[SoupTriangle],
    ceiling_bvh: &AabbBvh,
    non_vertical_indices: &[usize],
    agent_height: f32,
) -> bool {
    let tri = &soup[tri_idx];
    let a = tri.verts[0];
    let b = tri.verts[1];
    let c = tri.verts[2];
    // Sample centroid + 3 interior barycentric points to catch partial low ceilings cleanly
    // while ignoring walls/faces that merely touch a boundary edge.
    let samples = [
        a.add(b).add(c).scale(1.0 / 3.0),
        a.scale(0.6).add(b.scale(0.2)).add(c.scale(0.2)),
        a.scale(0.2).add(b.scale(0.6)).add(c.scale(0.2)),
        a.scale(0.2).add(b.scale(0.2)).add(c.scale(0.6)),
    ];

    let mut blocked_samples = 0usize;
    let mut centroid_blocked = false;

    for (s_idx, sample) in samples.iter().enumerate() {
        let mut obstructed = false;
        let q_min = [
            sample.x - BARY_EPS * 2.0,
            sample.y + CLEARANCE_FLOOR_EPS,
            sample.z - BARY_EPS * 2.0,
        ];
        let q_max = [
            sample.x + BARY_EPS * 2.0,
            sample.y + agent_height - CLEARANCE_CEILING_EPS,
            sample.z + BARY_EPS * 2.0,
        ];
        ceiling_bvh.query_aabb(q_min, q_max, |nv_idx| {
            let other_idx = non_vertical_indices[nv_idx];
            if other_idx == tri_idx {
                return true;
            }
            let other = &soup[other_idx];
            if other.max_y <= sample.y + CLEARANCE_FLOOR_EPS
                || other.min_y >= sample.y + agent_height - CLEARANCE_CEILING_EPS
            {
                return true;
            }
            if let Some(hit_y) = other.eval_y_at_xz(sample.x, sample.z) {
                let headroom = hit_y - sample.y;
                if headroom > CLEARANCE_FLOOR_EPS && headroom < agent_height - CLEARANCE_CEILING_EPS
                {
                    obstructed = true;
                    return false;
                }
            }
            true
        });
        if obstructed {
            if s_idx == 0 {
                centroid_blocked = true;
            }
            blocked_samples += 1;
        }
    }

    !centroid_blocked && blocked_samples < 2
}

#[derive(Clone, Debug)]
struct WorkingPoly {
    verts: Vec<V3>,
    normal: V3,
    plane_d: f32,
}

impl WorkingPoly {
    fn from_verts(verts: Vec<V3>, normal: V3) -> Self {
        let plane_d = normal.dot(verts[0]);
        Self {
            verts,
            normal,
            plane_d,
        }
    }

    fn centroid(&self) -> V3 {
        let mut sum = V3::new(0.0, 0.0, 0.0);
        for v in &self.verts {
            sum = sum.add(*v);
        }
        sum.scale(1.0 / self.verts.len() as f32)
    }

    fn area(&self) -> f32 {
        if self.verts.len() < 3 {
            return 0.0;
        }
        let origin = self.verts[0];
        let mut total = 0.0_f32;
        for i in 1..(self.verts.len() - 1) {
            let cross = self.verts[i]
                .sub(origin)
                .cross(self.verts[i + 1].sub(origin));
            total += cross.dot(self.normal) * 0.5;
        }
        total.max(0.0)
    }
}

fn points_close(a: V3, b: V3, eps: f32) -> bool {
    a.dist_sq(b) <= eps * eps
}

/// Try to merge two coplanar adjacent polygons sharing an exact opposite edge.
/// Returns a strictly convex merged polygon (up to `MAX_NAVIGATION_VERTICES`) if valid.
fn try_merge_coplanar(a: &WorkingPoly, b: &WorkingPoly) -> Option<WorkingPoly> {
    if a.normal.dot(b.normal) < 1.0 - COPLANAR_NORMAL_EPS {
        return None;
    }
    if (a.plane_d - b.plane_d).abs() > COPLANAR_PLANE_EPS {
        return None;
    }

    let na = a.verts.len();
    let nb = b.verts.len();
    let mut shared: Option<(usize, usize)> = None;
    'outer: for ia in 0..na {
        let a0 = a.verts[ia];
        let a1 = a.verts[(ia + 1) % na];
        for ib in 0..nb {
            let b0 = b.verts[ib];
            let b1 = b.verts[(ib + 1) % nb];
            if points_close(a0, b1, COPLANAR_PLANE_EPS) && points_close(a1, b0, COPLANAR_PLANE_EPS)
            {
                shared = Some((ia, ib));
                break 'outer;
            }
        }
    }
    let (ia, ib) = shared?;

    // Stitch boundary loop: start at a[ia+1], walk A around to a[ia], then b[ib+2]..b[ib-1].
    let mut merged = Vec::with_capacity(na + nb - 2);
    for k in 1..=na {
        merged.push(a.verts[(ia + k) % na]);
    }
    for k in 2..nb {
        merged.push(b.verts[(ib + k) % nb]);
    }

    // Remove consecutive duplicate or collinear vertices along the merged perimeter.
    let cleaned = remove_collinear_vertices(merged, a.normal);
    if !(3..=MAX_NAVIGATION_VERTICES).contains(&cleaned.len()) {
        return None;
    }

    // Verify strict convexity and coplanarity within Kiln's navigation tolerance.
    if !is_strictly_convex_coplanar(&cleaned, a.normal) {
        return None;
    }

    Some(WorkingPoly::from_verts(cleaned, a.normal))
}

fn remove_collinear_vertices(mut verts: Vec<V3>, normal: V3) -> Vec<V3> {
    let mut changed = true;
    while changed && verts.len() >= 3 {
        changed = false;
        let n = verts.len();
        for i in 0..n {
            let prev = verts[(i + n - 1) % n];
            let curr = verts[i];
            let next = verts[(i + 1) % n];
            let e1 = curr.sub(prev);
            let e2 = next.sub(curr);
            let l1 = e1.len();
            let l2 = e2.len();
            if l1 <= NAVIGATION_GEOMETRY_EPSILON || l2 <= NAVIGATION_GEOMETRY_EPSILON {
                verts.remove(i);
                changed = true;
                break;
            }
            let cross = e1.cross(e2).dot(normal);
            if cross.abs() <= CONVEX_TURN_EPS * l1 * l2 && e1.dot(e2) > 0.0 {
                verts.remove(i);
                changed = true;
                break;
            }
        }
    }
    verts
}

fn is_strictly_convex_coplanar(verts: &[V3], normal: V3) -> bool {
    let n = verts.len();
    if !(3..=MAX_NAVIGATION_VERTICES).contains(&n) {
        return false;
    }
    let plane_cross = verts[1].sub(verts[0]).cross(verts[2].sub(verts[1]));
    if plane_cross.len_sq() <= NAVIGATION_GEOMETRY_EPSILON * NAVIGATION_GEOMETRY_EPSILON * 1e-8 {
        return false;
    }
    let Some(plane_normal) = plane_cross.normalize() else {
        return false;
    };
    if plane_normal.y <= 0.00001 || plane_normal.dot(normal) < 0.999 {
        return false;
    }
    for i in 0..n {
        let p = verts[i];
        if (p.sub(verts[0]).dot(plane_normal)).abs() > NAVIGATION_GEOMETRY_EPSILON {
            return false;
        }
        let next = verts[(i + 1) % n];
        let after = verts[(i + 2) % n];
        let edge = next.sub(p);
        let edge_len = edge.len();
        if edge_len <= NAVIGATION_GEOMETRY_EPSILON {
            return false;
        }
        let turn = edge.cross(after.sub(next)).dot(plane_normal);
        if turn <= NAVIGATION_GEOMETRY_EPSILON * NAVIGATION_GEOMETRY_EPSILON {
            return false;
        }
        let neg_eps_len = -NAVIGATION_GEOMETRY_EPSILON * edge_len;
        for q in verts {
            if edge.cross(q.sub(p)).dot(plane_normal) < neg_eps_len {
                return false;
            }
        }
    }
    true
}

/// Result of testing whether two directed polygon edges overlap as a valid portal
/// (either a seamless 3D edge or a vertical step edge within `step_height`).
struct EdgeOverlap {
    edge_a: [V3; 2],
    edge_b: [V3; 2],
    step_delta: f32,
}

fn find_portal_edge_overlap(
    a0: V3,
    a1: V3,
    centroid_a: V3,
    b0: V3,
    b1: V3,
    centroid_b: V3,
    step_height: f32,
) -> Option<EdgeOverlap> {
    let a0_xz = a0.xz();
    let a1_xz = a1.xz();
    let b0_xz = b0.xz();
    let b1_xz = b1.xz();

    let da = a1_xz.sub(a0_xz);
    let db = b1_xz.sub(b0_xz);
    let len_a = da.len();
    let len_b = db.len();
    if len_a <= PORTAL_MIN_WIDTH || len_b <= PORTAL_MIN_WIDTH {
        return None;
    }

    let axis = da.scale(1.0 / len_a);
    // Adjacent upward-wound polygons on opposite sides of a shared edge have oppositely directed edges.
    if db.dot(axis) >= -1e-4 * len_b {
        return None;
    }

    // Collinearity in XZ within tolerance.
    let perp0 = b0_xz.sub(a0_xz).cross(axis).abs();
    let perp1 = b1_xz.sub(a0_xz).cross(axis).abs();
    if perp0 > EDGE_MATCH_EPS || perp1 > EDGE_MATCH_EPS {
        return None;
    }

    // Polygons must lie on opposite sides of the shared edge line in XZ.
    let side_a = da.cross(centroid_a.xz().sub(a0_xz));
    let side_b = da.cross(centroid_b.xz().sub(a0_xz));
    if side_a * side_b >= 0.0 {
        return None;
    }

    let u0 = b0_xz.sub(a0_xz).dot(axis);
    let u1 = b1_xz.sub(a0_xz).dot(axis);
    let low = 0.0_f32.max(u0.min(u1));
    let high = len_a.min(u0.max(u1));
    if high - low <= PORTAL_MIN_WIDTH {
        return None;
    }

    let ta0 = (low / len_a).clamp(0.0, 1.0);
    let ta1 = (high / len_a).clamp(0.0, 1.0);
    let pa0 = a0.lerp(a1, ta0);
    let pa1 = a0.lerp(a1, ta1);

    let axis_b = db.scale(1.0 / len_b);
    let tb0 = (pa0.xz().sub(b0_xz).dot(axis_b) / len_b).clamp(0.0, 1.0);
    let tb1 = (pa1.xz().sub(b0_xz).dot(axis_b) / len_b).clamp(0.0, 1.0);
    let pb0 = b0.lerp(b1, tb0);
    let pb1 = b0.lerp(b1, tb1);

    let dy0 = (pa0.y - pb0.y).abs();
    let dy1 = (pa1.y - pb1.y).abs();
    let step_delta = dy0.max(dy1);
    if step_delta > step_height + 1e-4 {
        return None;
    }

    // For seamless edges (within NAVIGATION_GEOMETRY_EPSILON), snap edge_b to edge_a
    // to eliminate sub-epsilon float drift.
    let (final_b0, final_b1, clean_step) = if step_delta <= NAVIGATION_GEOMETRY_EPSILON {
        (pa0, pa1, 0.0)
    } else {
        (pb0, pb1, step_delta)
    };

    Some(EdgeOverlap {
        edge_a: [pa0, pa1],
        edge_b: [final_b0, final_b1],
        step_delta: clean_step,
    })
}

/// Clip a 2D XZ convex polygon inward by `inset` along directed edge `a -> b`.
/// For upward-wound (+Y normal) polygons, the inward normal in XZ is `(+dz, -dx) / len`.
fn clip_polygon_xz(polygon: &[V2], a: V2, b: V2, inset: f32) -> Vec<V2> {
    let edge = b.sub(a);
    let len = edge.len();
    if len <= 1e-8 {
        return polygon.to_vec();
    }
    let inward = V2::new(edge.z / len, -edge.x / len);
    let signed = |p: V2| p.sub(a).dot(inward) - inset;

    let mut out = Vec::with_capacity(polygon.len() + 1);
    let n = polygon.len();
    for i in 0..n {
        let curr = polygon[i];
        let prev = polygon[(i + n - 1) % n];
        let sc = signed(curr);
        let sp = signed(prev);
        if (sc >= 0.0) != (sp >= 0.0) {
            let denom = sp - sc;
            if denom.abs() > 1e-12 {
                let t = (sp / denom).clamp(0.0, 1.0);
                out.push(prev.add(curr.sub(prev).scale(t)));
            }
        }
        if sc >= 0.0 {
            out.push(curr);
        }
    }
    out
}

fn project_xz_to_plane(p: V2, ref_point: V3, normal: V3) -> V3 {
    let y =
        ref_point.y - (normal.x * (p.x - ref_point.x) + normal.z * (p.z - ref_point.z)) / normal.y;
    V3::new(p.x, y, p.z)
}

/// Bake a deterministic 3D multi-level navigation mesh from an arbitrary triangle soup.
///
/// Input vertices are validated for finiteness and non-degeneracy, canonicalized, and
/// sorted so the baked output is bit-identical regardless of input triangle ordering.
pub fn bake_navmesh_from_triangles(
    triangles: &[[[f32; 3]; 3]],
    config: &NavMeshBakeConfig,
) -> Result<BakedNavMesh, String> {
    validate_config(config)?;
    if triangles.is_empty() {
        return Err("Triangle soup cannot be empty".into());
    }

    // 1. Validate all input triangles and canonicalize order for permutation invariance.
    let mut canonical_tris = Vec::with_capacity(triangles.len());
    for (idx, tri) in triangles.iter().enumerate() {
        for (vi, v) in tri.iter().enumerate() {
            if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
                return Err(format!(
                    "Triangle {idx} vertex {vi} contains non-finite coordinates"
                ));
            }
            if v[0].abs() > 100_000.0 || v[1].abs() > 100_000.0 || v[2].abs() > 100_000.0 {
                return Err(format!(
                    "Triangle {idx} vertex {vi} exceeds +/-100000 metre world bounds"
                ));
            }
        }
        let canon = canonicalize_triangle(*tri);
        let a = V3::from_arr(canon[0]);
        let b = V3::from_arr(canon[1]);
        let c = V3::from_arr(canon[2]);
        let cross = b.sub(a).cross(c.sub(a));
        if cross.len_sq() <= DEGENERATE_AREA_SQ_EPS {
            return Err(format!("Triangle {idx} is degenerate (zero area)"));
        }
        canonical_tris.push(canon);
    }

    canonical_tris.sort_by(cmp_triangle);

    let mut soup = Vec::with_capacity(canonical_tris.len());
    for tri in &canonical_tris {
        let a = V3::from_arr(tri[0]);
        let b = V3::from_arr(tri[1]);
        let c = V3::from_arr(tri[2]);
        let normal = b
            .sub(a)
            .cross(c.sub(a))
            .normalize()
            .ok_or_else(|| "Degenerate triangle normal".to_string())?;
        soup.push(SoupTriangle::new(*tri, normal));
    }

    // 2. Classify walkable triangles by upward normal and overhead vertical clearance (O(T log T)).
    let mut non_vertical_indices = Vec::with_capacity(soup.len());
    let mut non_vertical_aabbs = Vec::with_capacity(soup.len());
    for (idx, tri) in soup.iter().enumerate() {
        if tri.normal.y.abs() > 1e-5 {
            non_vertical_indices.push(idx);
            non_vertical_aabbs.push((
                [tri.min_x, tri.min_y, tri.min_z],
                [tri.max_x, tri.max_y, tri.max_z],
            ));
        }
    }
    let ceiling_bvh = AabbBvh::build(&non_vertical_aabbs);

    let min_normal_y = libm::cosf(config.max_slope_deg * DEG_TO_RAD);
    let mut rejected_slope = 0usize;
    let mut rejected_clearance = 0usize;
    let mut walkable_polys: Vec<WorkingPoly> = Vec::new();

    for (idx, tri) in soup.iter().enumerate() {
        if tri.normal.y < min_normal_y - 1e-6 {
            rejected_slope += 1;
            continue;
        }
        if !has_vertical_clearance_bvh(
            idx,
            &soup,
            &ceiling_bvh,
            &non_vertical_indices,
            config.agent_height,
        ) {
            rejected_clearance += 1;
            continue;
        }
        walkable_polys.push(WorkingPoly::from_verts(tri.verts.to_vec(), tri.normal));
    }

    // 3. Deterministically merge coplanar adjacent walkable triangles into convex polygons
    // using a quantized edge-midpoint spatial hash (O(T log T) instead of O(T^3)).
    const MERGE_CELL_SIZE: f32 = 0.01;
    const MERGE_INV_CELL: f32 = 1.0 / MERGE_CELL_SIZE;
    const MERGE_BOUNDARY_EPS: f32 = COPLANAR_PLANE_EPS * 2.0;

    #[inline]
    fn edge_midpoint_cell(a: V3, b: V3) -> (i64, i64, i64) {
        let mx = (a.x + b.x) * 0.5;
        let my = (a.y + b.y) * 0.5;
        let mz = (a.z + b.z) * 0.5;
        (
            libm::floorf(mx * MERGE_INV_CELL) as i64,
            libm::floorf(my * MERGE_INV_CELL) as i64,
            libm::floorf(mz * MERGE_INV_CELL) as i64,
        )
    }

    #[inline]
    fn axis_cell_range(coord: f32) -> (i64, i64) {
        let scaled = coord * MERGE_INV_CELL;
        let base = libm::floorf(scaled) as i64;
        let frac = (coord - (base as f32) * MERGE_CELL_SIZE).max(0.0);
        let lo = if frac <= MERGE_BOUNDARY_EPS {
            base - 1
        } else {
            base
        };
        let hi = if MERGE_CELL_SIZE - frac <= MERGE_BOUNDARY_EPS {
            base + 1
        } else {
            base
        };
        (lo, hi)
    }

    fn index_poly_edges(
        poly_idx: usize,
        poly: &WorkingPoly,
        edge_hash: &mut HashMap<(i64, i64, i64), Vec<usize>>,
    ) {
        let n = poly.verts.len();
        for e in 0..n {
            let key = edge_midpoint_cell(poly.verts[e], poly.verts[(e + 1) % n]);
            let bucket = edge_hash.entry(key).or_default();
            if bucket.last().copied() != Some(poly_idx) {
                bucket.push(poly_idx);
            }
        }
    }

    let poly_count = walkable_polys.len();
    let mut alive = vec![true; poly_count];
    let mut edge_hash: HashMap<(i64, i64, i64), Vec<usize>> =
        HashMap::with_capacity(poly_count * 3);
    for (idx, poly) in walkable_polys.iter().enumerate() {
        index_poly_edges(idx, poly, &mut edge_hash);
    }

    let mut worklist: BTreeSet<usize> = (0..poly_count).collect();
    let mut candidates: Vec<usize> = Vec::new();
    while let Some(i) = worklist.pop_first() {
        if !alive[i] {
            continue;
        }
        candidates.clear();
        let n = walkable_polys[i].verts.len();
        for e in 0..n {
            let a = walkable_polys[i].verts[e];
            let b = walkable_polys[i].verts[(e + 1) % n];
            let mx = (a.x + b.x) * 0.5;
            let my = (a.y + b.y) * 0.5;
            let mz = (a.z + b.z) * 0.5;
            let (x0, x1) = axis_cell_range(mx);
            let (y0, y1) = axis_cell_range(my);
            let (z0, z1) = axis_cell_range(mz);
            for cx in x0..=x1 {
                for cy in y0..=y1 {
                    for cz in z0..=z1 {
                        if let Some(bucket) = edge_hash.get(&(cx, cy, cz)) {
                            for &other in bucket {
                                if other != i && alive[other] {
                                    candidates.push(other);
                                }
                            }
                        }
                    }
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();

        for &j in &candidates {
            let (lo, hi) = if i < j { (i, j) } else { (j, i) };
            if let Some(combined) = try_merge_coplanar(&walkable_polys[lo], &walkable_polys[hi]) {
                walkable_polys[lo] = combined;
                alive[hi] = false;
                index_poly_edges(lo, &walkable_polys[lo], &mut edge_hash);
                worklist.insert(lo);
                break;
            }
        }
    }

    let walkable_polys: Vec<WorkingPoly> = walkable_polys
        .into_iter()
        .enumerate()
        .filter_map(|(idx, poly)| alive[idx].then_some(poly))
        .collect();

    // 4. Identify pre-inset portal edges using a 3D Edge AABB BVH (O(R log R) instead of O(R^2 * E^2))
    // so only non-portal boundary edges receive agent_radius inset.
    let poly_centroids: Vec<V3> = walkable_polys.iter().map(WorkingPoly::centroid).collect();
    let mut is_portal_edge: Vec<Vec<bool>> = walkable_polys
        .iter()
        .map(|p| vec![false; p.verts.len()])
        .collect();

    let mut pre_edges: Vec<(usize, usize, V3, V3)> = Vec::new();
    let mut pre_edge_aabbs: Vec<([f32; 3], [f32; 3])> = Vec::new();
    for (p_idx, poly) in walkable_polys.iter().enumerate() {
        let n = poly.verts.len();
        for e in 0..n {
            let v0 = poly.verts[e];
            let v1 = poly.verts[(e + 1) % n];
            pre_edges.push((p_idx, e, v0, v1));
            pre_edge_aabbs.push((
                [v0.x.min(v1.x), v0.y.min(v1.y), v0.z.min(v1.z)],
                [v0.x.max(v1.x), v0.y.max(v1.y), v0.z.max(v1.z)],
            ));
        }
    }
    let pre_edge_bvh = AabbBvh::build(&pre_edge_aabbs);
    let xz_pad = EDGE_MATCH_EPS + 1e-4;
    let y_pad = config.step_height + 2e-4;
    for (edge_idx, &(i, ea, a0, a1)) in pre_edges.iter().enumerate() {
        let (lo, hi) = pre_edge_aabbs[edge_idx];
        let q_min = [lo[0] - xz_pad, lo[1] - y_pad, lo[2] - xz_pad];
        let q_max = [hi[0] + xz_pad, hi[1] + y_pad, hi[2] + xz_pad];
        pre_edge_bvh.query_aabb(q_min, q_max, |other_edge_idx| {
            let (j, eb, b0, b1) = pre_edges[other_edge_idx];
            if j > i
                && find_portal_edge_overlap(
                    a0,
                    a1,
                    poly_centroids[i],
                    b0,
                    b1,
                    poly_centroids[j],
                    config.step_height,
                )
                .is_some()
            {
                is_portal_edge[i][ea] = true;
                is_portal_edge[j][eb] = true;
            }
            true
        });
    }

    // 5. Apply conservative agent_radius inset along non-portal boundary edges and filter by area.
    let mut rejected_area = 0usize;
    let mut final_regions: Vec<BakedNavRegion> = Vec::new();

    for (poly_idx, poly) in walkable_polys.iter().enumerate() {
        let mut clipped_xz: Vec<V2> = poly.verts.iter().map(|v| v.xz()).collect();
        if config.agent_radius > 0.0 {
            let n = poly.verts.len();
            for (e, &portal_edge) in is_portal_edge[poly_idx].iter().enumerate().take(n) {
                if portal_edge {
                    continue;
                }
                let a = poly.verts[e].xz();
                let b = poly.verts[(e + 1) % n].xz();
                clipped_xz = clip_polygon_xz(&clipped_xz, a, b, config.agent_radius);
                if clipped_xz.len() < 3 {
                    break;
                }
            }
        }

        if clipped_xz.len() < 3 {
            rejected_area += 1;
            continue;
        }

        let projected: Vec<V3> = clipped_xz
            .into_iter()
            .map(|p| project_xz_to_plane(p, poly.verts[0], poly.normal))
            .collect();
        let cleaned = remove_collinear_vertices(projected, poly.normal);
        if cleaned.len() < 3 || !is_strictly_convex_coplanar(&cleaned, poly.normal) {
            rejected_area += 1;
            continue;
        }

        let region_poly = WorkingPoly::from_verts(cleaned, poly.normal);
        let area = region_poly.area();
        if area < config.min_region_area {
            rejected_area += 1;
            continue;
        }

        let verts_arr =
            canonicalize_polygon(region_poly.verts.iter().map(|v| v.to_arr()).collect());
        let centroid = region_poly.centroid().to_arr();
        let mut bounds_min = [f32::INFINITY; 3];
        let mut bounds_max = [f32::NEG_INFINITY; 3];
        for v in &verts_arr {
            for axis in 0..3 {
                bounds_min[axis] = bounds_min[axis].min(v[axis]);
                bounds_max[axis] = bounds_max[axis].max(v[axis]);
            }
        }
        let cos_val = poly.normal.y.clamp(-1.0, 1.0);
        let slope_deg = libm::acosf(cos_val) * RAD_TO_DEG;

        final_regions.push(BakedNavRegion {
            id: 0,
            vertices: verts_arr,
            normal: poly.normal.to_arr(),
            centroid,
            area,
            slope_deg: clean_zero(slope_deg),
            bounds_min,
            bounds_max,
        });
    }

    // Sort regions canonically by centroid then first vertex for deterministic IDs.
    final_regions.sort_by(|a, b| {
        cmp_point(&a.centroid, &b.centroid).then_with(|| cmp_point(&a.vertices[0], &b.vertices[0]))
    });
    for (idx, r) in final_regions.iter_mut().enumerate() {
        r.id = idx as u32;
    }

    // 6. Compute final inter-region portals on post-inset convex polygons using a 3D Edge AABB BVH
    // (O(R log R)), preserving exact canonical `(i, j, ea, eb)` evaluation order.
    let mut post_edges: Vec<(usize, usize, V3, V3)> = Vec::new();
    let mut post_edge_aabbs: Vec<([f32; 3], [f32; 3])> = Vec::new();
    let mut region_edge_range: Vec<(usize, usize)> = Vec::with_capacity(final_regions.len());
    for (r_idx, r) in final_regions.iter().enumerate() {
        let start = post_edges.len();
        let n = r.vertices.len();
        for e in 0..n {
            let v0 = V3::from_arr(r.vertices[e]);
            let v1 = V3::from_arr(r.vertices[(e + 1) % n]);
            post_edges.push((r_idx, e, v0, v1));
            post_edge_aabbs.push((
                [v0.x.min(v1.x), v0.y.min(v1.y), v0.z.min(v1.z)],
                [v0.x.max(v1.x), v0.y.max(v1.y), v0.z.max(v1.z)],
            ));
        }
        region_edge_range.push((start, post_edges.len()));
    }
    let post_edge_bvh = AabbBvh::build(&post_edge_aabbs);

    let mut portals: Vec<BakedNavPortal> = Vec::new();
    let mut pair_hits: Vec<(usize, usize, usize, usize, usize)> = Vec::new();
    for (i, ra) in final_regions.iter().enumerate() {
        let ca = V3::from_arr(ra.centroid);
        pair_hits.clear();
        let (e_start, e_end) = region_edge_range[i];
        for edge_a_idx in e_start..e_end {
            let (_, ea, _, _) = post_edges[edge_a_idx];
            let (lo, hi) = post_edge_aabbs[edge_a_idx];
            let q_min = [lo[0] - xz_pad, lo[1] - y_pad, lo[2] - xz_pad];
            let q_max = [hi[0] + xz_pad, hi[1] + y_pad, hi[2] + xz_pad];
            post_edge_bvh.query_aabb(q_min, q_max, |edge_b_idx| {
                let (j, eb, _, _) = post_edges[edge_b_idx];
                if j > i {
                    pair_hits.push((j, ea, eb, edge_a_idx, edge_b_idx));
                }
                true
            });
        }
        pair_hits.sort_unstable_by_key(|&(j, ea, eb, _, _)| (j, ea, eb));

        let mut cursor = 0usize;
        while cursor < pair_hits.len() {
            let j = pair_hits[cursor].0;
            let cb = V3::from_arr(final_regions[j].centroid);
            let mut best_overlap: Option<EdgeOverlap> = None;
            let mut best_width = 0.0_f32;
            while cursor < pair_hits.len() && pair_hits[cursor].0 == j {
                let (_, _, _, edge_a_idx, edge_b_idx) = pair_hits[cursor];
                cursor += 1;
                let (_, _, a0, a1) = post_edges[edge_a_idx];
                let (_, _, b0, b1) = post_edges[edge_b_idx];
                if let Some(ov) =
                    find_portal_edge_overlap(a0, a1, ca, b0, b1, cb, config.step_height)
                {
                    let w = ov.edge_a[0].xz().sub(ov.edge_a[1].xz()).len();
                    if w > best_width {
                        best_width = w;
                        best_overlap = Some(ov);
                    }
                }
            }
            if let Some(ov) = best_overlap {
                portals.push(BakedNavPortal {
                    id: portals.len() as u32,
                    region_a: i,
                    region_b: j,
                    edge_a: [ov.edge_a[0].to_arr(), ov.edge_a[1].to_arr()],
                    edge_b: [ov.edge_b[0].to_arr(), ov.edge_b[1].to_arr()],
                    step_delta: clean_zero(ov.step_delta),
                });
            }
        }
    }

    let accel = OnceLock::new();
    let _ = accel.set(BakedNavCache::build(&final_regions, &portals));

    Ok(BakedNavMesh {
        config: *config,
        regions: final_regions,
        portals,
        rejected_slope,
        rejected_clearance,
        rejected_area,
        accel,
    })
}

fn closest_point_on_segment(p: V3, a: V3, b: V3) -> V3 {
    let ab = b.sub(a);
    let len_sq = ab.len_sq();
    if len_sq <= 1e-12 {
        return a;
    }
    let t = (p.sub(a).dot(ab) / len_sq).clamp(0.0, 1.0);
    a.add(ab.scale(t))
}

fn point_inside_region(region: &BakedNavRegion, p: V3) -> bool {
    let normal = V3::from_arr(region.normal);
    let n = region.vertices.len();
    for i in 0..n {
        let a = V3::from_arr(region.vertices[i]);
        let b = V3::from_arr(region.vertices[(i + 1) % n]);
        let edge = b.sub(a);
        if edge.cross(p.sub(a)).dot(normal) < -NAVIGATION_GEOMETRY_EPSILON * edge.len() {
            return false;
        }
    }
    true
}

fn closest_point_on_region(region: &BakedNavRegion, p: V3) -> V3 {
    let normal = V3::from_arr(region.normal);
    let v0 = V3::from_arr(region.vertices[0]);
    let projected = p.sub(normal.scale(p.sub(v0).dot(normal)));
    if point_inside_region(region, projected) {
        return projected;
    }
    let n = region.vertices.len();
    let mut best = V3::from_arr(region.vertices[0]);
    let mut best_sq = f32::INFINITY;
    for i in 0..n {
        let a = V3::from_arr(region.vertices[i]);
        let b = V3::from_arr(region.vertices[(i + 1) % n]);
        let cand = closest_point_on_segment(p, a, b);
        let d_sq = cand.dist_sq(p);
        if d_sq < best_sq {
            best_sq = d_sq;
            best = cand;
        }
    }
    best
}

#[derive(Clone, Copy, Debug)]
struct OrderedF32(f32);

impl PartialEq for OrderedF32 {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0).is_eq()
    }
}
impl Eq for OrderedF32 {}
impl PartialOrd for OrderedF32 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for OrderedF32 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[derive(Clone, Copy, Debug)]
struct AStarNode {
    f_score: OrderedF32,
    g_score: OrderedF32,
    state: usize,
}

impl PartialEq for AStarNode {
    fn eq(&self, other: &Self) -> bool {
        self.f_score == other.f_score && self.g_score == other.g_score && self.state == other.state
    }
}
impl Eq for AStarNode {}
impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering for min-heap behavior inside BinaryHeap.
        other
            .f_score
            .cmp(&self.f_score)
            .then_with(|| other.g_score.cmp(&self.g_score))
            .then_with(|| other.state.cmp(&self.state))
    }
}

#[inline]
fn tri_area_2d(a: V2, b: V2, c: V2) -> f32 {
    (b.x - a.x) * (c.z - a.z) - (b.z - a.z) * (c.x - a.x)
}

#[inline]
fn v2_close(a: V2, b: V2) -> bool {
    a.sub(b).len_sq() <= 1e-10
}

#[derive(Clone, Copy)]
struct DirectedPortal {
    left_from: V3,
    right_from: V3,
    left_to: V3,
    right_to: V3,
    step_delta: f32,
    plane_changed: bool,
}

fn orient_portal(
    portal: &BakedNavPortal,
    from_region: usize,
    regions: &[BakedNavRegion],
) -> DirectedPortal {
    let (e_from, e_to, to_region) = if portal.region_a == from_region {
        (portal.edge_a, portal.edge_b, portal.region_b)
    } else {
        (portal.edge_b, portal.edge_a, portal.region_a)
    };
    let mut f0 = V3::from_arr(e_from[0]);
    let mut f1 = V3::from_arr(e_from[1]);
    let mut t0 = V3::from_arr(e_to[0]);
    let mut t1 = V3::from_arr(e_to[1]);

    // Orient so tri_area_2d(from_centroid, left, right) > 0.
    let from_c = V3::from_arr(regions[from_region].centroid).xz();
    if tri_area_2d(from_c, f0.xz(), f1.xz()) < 0.0 {
        core::mem::swap(&mut f0, &mut f1);
        core::mem::swap(&mut t0, &mut t1);
    }

    let n_from = V3::from_arr(regions[from_region].normal);
    let n_to = V3::from_arr(regions[to_region].normal);
    let plane_changed =
        n_from.dot(n_to) < 1.0 - 1e-3 || portal.step_delta > NAVIGATION_GEOMETRY_EPSILON;

    DirectedPortal {
        left_from: f0,
        right_from: f1,
        left_to: t0,
        right_to: t1,
        step_delta: portal.step_delta,
        plane_changed,
    }
}

/// Compute parameter `u in [0, 1]` along portal segment `[p_left, p_right]` where XZ segment
/// `[seg_a, seg_b]` crosses it, falling back to closest projection if nearly parallel.
fn portal_crossing_param(seg_a: V2, seg_b: V2, p_left: V2, p_right: V2) -> f32 {
    let d = seg_b.sub(seg_a);
    let e = p_right.sub(p_left);
    let denom = d.cross(e);
    if denom.abs() > 1e-8 {
        let offset = p_left.sub(seg_a);
        let u = offset.cross(d) / denom;
        return u.clamp(0.0, 1.0);
    }
    let e_len_sq = e.len_sq();
    if e_len_sq <= 1e-12 {
        return 0.5;
    }
    let mid = seg_a.add(seg_b).scale(0.5);
    (mid.sub(p_left).dot(e) / e_len_sq).clamp(0.0, 1.0)
}

fn push_unique_point(out: &mut Vec<[f32; 3]>, p: V3) {
    let arr = p.to_arr();
    if let Some(last) = out.last()
        && V3::from_arr(*last).dist_sq(p) <= 1e-8
    {
        return;
    }
    out.push(arr);
}

/// String-pull a 3D multi-level corridor using the Simple Stupid Funnel Algorithm in XZ,
/// inserting exact 3D hinge/step points whenever the path crosses a slope or elevation change.
fn funnel_smooth_3d(start: V3, goal: V3, corridor_portals: &[DirectedPortal]) -> Vec<[f32; 3]> {
    if corridor_portals.is_empty() {
        let mut out = vec![start.to_arr()];
        push_unique_point(&mut out, goal);
        return out;
    }

    // Build portal list: index 0..m are corridor portals, index m is the degenerate goal portal.
    let m = corridor_portals.len();
    let mut lefts_2d = Vec::with_capacity(m + 1);
    let mut rights_2d = Vec::with_capacity(m + 1);
    let mut lefts_3d = Vec::with_capacity(m + 1);
    let mut rights_3d = Vec::with_capacity(m + 1);
    for p in corridor_portals {
        lefts_2d.push(p.left_from.xz());
        rights_2d.push(p.right_from.xz());
        lefts_3d.push(p.left_from);
        rights_3d.push(p.right_from);
    }
    lefts_2d.push(goal.xz());
    rights_2d.push(goal.xz());
    lefts_3d.push(goal);
    rights_3d.push(goal);

    // Track (3D corner point, portal index where that corner was emitted; None for start, Some(m) for goal).
    let mut corners: Vec<(V3, Option<usize>)> = Vec::with_capacity(m + 2);
    corners.push((start, None));

    let mut apex_2d = start.xz();
    let mut left_2d = lefts_2d[0];
    let mut right_2d = rights_2d[0];
    let mut left_3d = lefts_3d[0];
    let mut right_3d = rights_3d[0];
    let mut apex_idx: Option<usize> = None;
    let mut left_idx: usize = 0;
    let mut right_idx: usize = 0;

    let mut i = 1usize;
    while i <= m {
        let new_left_2d = lefts_2d[i];
        let new_right_2d = rights_2d[i];
        let new_left_3d = lefts_3d[i];
        let new_right_3d = rights_3d[i];

        // Update right funnel edge.
        if tri_area_2d(apex_2d, right_2d, new_right_2d) <= 0.0 {
            if v2_close(apex_2d, right_2d) || tri_area_2d(apex_2d, left_2d, new_right_2d) > 0.0 {
                right_2d = new_right_2d;
                right_3d = new_right_3d;
                right_idx = i;
            } else {
                // Right crossed over left -> commit left corner and restart funnel from left.
                if left_idx >= m {
                    break;
                }
                corners.push((left_3d, Some(left_idx)));
                apex_2d = left_2d;
                apex_idx = Some(left_idx);
                left_2d = apex_2d;
                right_2d = apex_2d;
                left_3d = lefts_3d[left_idx];
                right_3d = left_3d;
                right_idx = left_idx;
                i = left_idx + 1;
                continue;
            }
        }

        // Update left funnel edge.
        if tri_area_2d(apex_2d, left_2d, new_left_2d) >= 0.0 {
            if v2_close(apex_2d, left_2d) || tri_area_2d(apex_2d, right_2d, new_left_2d) < 0.0 {
                left_2d = new_left_2d;
                left_3d = new_left_3d;
                left_idx = i;
            } else {
                // Left crossed over right -> commit right corner and restart funnel from right.
                if right_idx >= m {
                    break;
                }
                corners.push((right_3d, Some(right_idx)));
                apex_2d = right_2d;
                apex_idx = Some(right_idx);
                left_2d = apex_2d;
                right_2d = apex_2d;
                left_3d = rights_3d[right_idx];
                right_3d = left_3d;
                left_idx = right_idx;
                i = right_idx + 1;
                continue;
            }
        }

        let _ = apex_idx;
        i += 1;
    }
    corners.push((goal, Some(m)));

    // Expand each segment between consecutive funnel corners to insert 3D elevation hinge/step
    // waypoints on every crossed portal that changes surface plane or elevation.
    let mut out = Vec::with_capacity(corners.len() + m);
    push_unique_point(&mut out, corners[0].0);

    for pair in corners.windows(2) {
        let (p_start, idx_start) = pair[0];
        let (p_end, idx_end) = pair[1];
        let from_p = match idx_start {
            None => 0usize,
            Some(idx) => {
                // If we committed a corner on a step portal, ensure we also step onto the upper/lower side.
                if idx < m && corridor_portals[idx].step_delta > NAVIGATION_GEOMETRY_EPSILON {
                    let cp = &corridor_portals[idx];
                    let u = portal_crossing_param(
                        p_start.xz(),
                        p_end.xz(),
                        cp.left_from.xz(),
                        cp.right_from.xz(),
                    );
                    let to_pt = cp.left_to.lerp(cp.right_to, u);
                    push_unique_point(&mut out, to_pt);
                }
                (idx + 1).min(m)
            }
        };
        let to_p = idx_end.unwrap_or(m).min(m);

        if from_p < to_p {
            for cp in &corridor_portals[from_p..to_p] {
                if !cp.plane_changed {
                    continue;
                }
                let u = portal_crossing_param(
                    p_start.xz(),
                    p_end.xz(),
                    cp.left_from.xz(),
                    cp.right_from.xz(),
                );
                let pt_from = cp.left_from.lerp(cp.right_from, u);
                push_unique_point(&mut out, pt_from);
                if cp.step_delta > NAVIGATION_GEOMETRY_EPSILON {
                    let pt_to = cp.left_to.lerp(cp.right_to, u);
                    push_unique_point(&mut out, pt_to);
                }
            }
        }

        push_unique_point(&mut out, p_end);
    }

    out
}

fn deterministic_nav_uuid(namespace_tag: u16, index: usize) -> String {
    let idx = index as u64;
    let hi = ((namespace_tag as u64) << 48) | ((idx >> 16) & 0xFFFF_FFFF);
    let lo = idx & 0xFFFF_FFFF_FFFF;
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (hi >> 16) as u32,
        (hi & 0xFFFF) as u16,
        namespace_tag & 0x0FFF,
        ((idx >> 48) as u16) & 0x0FFF,
        lo
    )
}

impl BakedNavMesh {
    #[inline]
    fn cache(&self) -> &BakedNavCache {
        self.accel
            .get_or_init(|| BakedNavCache::build(&self.regions, &self.portals))
    }

    /// Find the closest baked region directly containing `point` in XZ (within `max_vertical_delta`
    /// vertically), returning `(region_index, projected_3d_point)`.
    pub fn find_region_at(
        &self,
        point: [f32; 3],
        max_vertical_delta: f32,
    ) -> Option<(usize, [f32; 3])> {
        if !point.iter().all(|v| v.is_finite())
            || !max_vertical_delta.is_finite()
            || max_vertical_delta < 0.0
            || self.regions.is_empty()
        {
            return None;
        }
        let p = V3::from_arr(point);
        let cache = self.cache();
        // Expand XZ query slightly by tolerance so boundary points inside `point_inside_region`
        // (which uses `NAVIGATION_GEOMETRY_EPSILON`) are never missed.
        let xz_eps = NAVIGATION_GEOMETRY_EPSILON * 2.0 + 1e-4;
        let y_eps = max_vertical_delta + 1e-3;
        let q_min = [p.x - xz_eps, p.y - y_eps, p.z - xz_eps];
        let q_max = [p.x + xz_eps, p.y + y_eps, p.z + xz_eps];

        let mut best: Option<(usize, V3, f32)> = None;
        cache.region_bvh.query_aabb(q_min, q_max, |idx| {
            let region = &self.regions[idx];
            let normal = V3::from_arr(region.normal);
            let v0 = V3::from_arr(region.vertices[0]);
            let plane_y = v0.y - (normal.x * (p.x - v0.x) + normal.z * (p.z - v0.z)) / normal.y;
            let dy = (plane_y - p.y).abs();
            if dy > max_vertical_delta {
                return true;
            }
            let cand = V3::new(p.x, plane_y, p.z);
            if !point_inside_region(region, cand) {
                return true;
            }
            if best.is_none_or(|(best_idx, _, best_dy)| {
                dy < best_dy || (dy == best_dy && idx < best_idx)
            }) {
                best = Some((idx, cand, dy));
            }
            true
        });
        best.map(|(idx, pt, _)| (idx, pt.to_arr()))
    }

    fn snap_point_to_region(&self, point: [f32; 3]) -> Option<(usize, V3)> {
        if !point.iter().all(|v| v.is_finite()) || self.regions.is_empty() {
            return None;
        }
        let p = V3::from_arr(point);
        let max_horiz = self.config.agent_radius + 0.25;
        let max_vert = self.config.step_height + 0.25;
        let cache = self.cache();
        let bvh = &cache.region_bvh;
        if bvh.nodes.is_empty() {
            return None;
        }

        let max_horiz_pad = max_horiz + 1e-4;
        let max_vert_pad = max_vert + 1e-4;
        let mut best: Option<(usize, V3, f32)> = None;
        let mut best_limit_sq = f64::INFINITY;
        let mut stack = [(0u32, 0.0_f64); 64];
        let root = &bvh.nodes[0];
        if p.x < root.min[0] - max_horiz_pad
            || p.x > root.max[0] + max_horiz_pad
            || p.z < root.min[2] - max_horiz_pad
            || p.z > root.max[2] + max_horiz_pad
            || p.y < root.min[1] - max_vert_pad
            || p.y > root.max[1] + max_vert_pad
        {
            return None;
        }
        let mut top = 1usize;
        stack[0] = (0, baked_aabb_dist_sq_f64(p, root.min, root.max));

        while top > 0 {
            top -= 1;
            let (node_idx, node_dist_sq) = stack[top];
            if node_dist_sq > best_limit_sq {
                continue;
            }
            let node = &bvh.nodes[node_idx as usize];
            if node.right == 0 {
                let start = node.left as usize;
                let end = start + node.count as usize;
                for &idx in &bvh.leaves[start..end] {
                    let region = &self.regions[idx];
                    let closest = closest_point_on_region(region, p);
                    let horiz = closest.xz().sub(p.xz()).len();
                    let vert = (closest.y - p.y).abs();
                    if horiz > max_horiz || vert > max_vert {
                        continue;
                    }
                    let dist_sq = closest.dist_sq(p);
                    if best.is_none_or(|(best_idx, _, best_sq)| {
                        dist_sq
                            .total_cmp(&best_sq)
                            .then_with(|| idx.cmp(&best_idx))
                            .is_lt()
                    }) {
                        best = Some((idx, closest, dist_sq));
                        best_limit_sq = f64::from(dist_sq) * (1.0 + 1e-5) + 1e-6;
                    }
                }
            } else {
                let l_idx = node.left;
                let r_idx = node.right;
                let l_node = &bvh.nodes[l_idx as usize];
                let r_node = &bvh.nodes[r_idx as usize];
                let l_in_box = p.x >= l_node.min[0] - max_horiz_pad
                    && p.x <= l_node.max[0] + max_horiz_pad
                    && p.z >= l_node.min[2] - max_horiz_pad
                    && p.z <= l_node.max[2] + max_horiz_pad
                    && p.y >= l_node.min[1] - max_vert_pad
                    && p.y <= l_node.max[1] + max_vert_pad;
                let r_in_box = p.x >= r_node.min[0] - max_horiz_pad
                    && p.x <= r_node.max[0] + max_horiz_pad
                    && p.z >= r_node.min[2] - max_horiz_pad
                    && p.z <= r_node.max[2] + max_horiz_pad
                    && p.y >= r_node.min[1] - max_vert_pad
                    && p.y <= r_node.max[1] + max_vert_pad;
                let l_d = if l_in_box {
                    baked_aabb_dist_sq_f64(p, l_node.min, l_node.max)
                } else {
                    f64::INFINITY
                };
                let r_d = if r_in_box {
                    baked_aabb_dist_sq_f64(p, r_node.min, r_node.max)
                } else {
                    f64::INFINITY
                };
                if l_d <= r_d {
                    if r_d <= best_limit_sq {
                        stack[top] = (r_idx, r_d);
                        top += 1;
                    }
                    if l_d <= best_limit_sq {
                        stack[top] = (l_idx, l_d);
                        top += 1;
                    }
                } else {
                    if l_d <= best_limit_sq {
                        stack[top] = (l_idx, l_d);
                        top += 1;
                    }
                    if r_d <= best_limit_sq {
                        stack[top] = (r_idx, r_d);
                        top += 1;
                    }
                }
            }
        }
        best.map(|(idx, pt, _)| (idx, pt))
    }

    /// Snap a 3D world point to the nearest walkable region index and projected 3D point.
    pub fn snap_point_to_region_index(&self, point: [f32; 3]) -> Option<(usize, [f32; 3])> {
        self.snap_point_to_region(point)
            .map(|(idx, pt)| (idx, pt.to_arr()))
    }

    pub(crate) fn snap_point_to_region_public(&self, point: [f32; 3]) -> Option<(usize, [f32; 3])> {
        self.snap_point_to_region_index(point)
    }

    /// Find a shortest 3D smoothed path from `start` to `goal` over the multi-level portal graph.
    ///
    /// Uses cached CSR adjacency + thread-local A* scratch buffers over portal arrival states
    /// followed by 3D funnel / string-pulling smoothing that preserves exact floor, ramp,
    /// bridge, and stair elevations.
    pub fn find_path(&self, start: [f32; 3], goal: [f32; 3]) -> Option<Vec<[f32; 3]>> {
        let (start_region, start_pt) = self.snap_point_to_region(start)?;
        let (goal_region, goal_pt) = self.snap_point_to_region(goal)?;

        if start_region == goal_region {
            let mut out = vec![start_pt.to_arr()];
            push_unique_point(&mut out, goal_pt);
            return Some(out);
        }

        let cache = self.cache();
        let num_states = 1 + self.portals.len() * 2;

        with_baked_astar_scratch(|scratch| {
            let stamp = scratch.prepare(num_states);
            scratch.g_score[0] = 0.0;
            scratch.parent[0] = u32::MAX;
            scratch.seen_stamp[0] = stamp;
            scratch.open.push(AStarNode {
                f_score: OrderedF32(start_pt.dist(goal_pt)),
                g_score: OrderedF32(0.0),
                state: 0,
            });

            let mut best_goal_state: Option<(f32, usize)> = None;

            while let Some(current) = scratch.open.pop() {
                let s = current.state;
                if scratch.closed_stamp[s] == stamp {
                    continue;
                }
                if let Some((best_cost, _)) = best_goal_state
                    && current.f_score.0 >= best_cost
                {
                    break;
                }
                scratch.closed_stamp[s] = stamp;

                let (cur_region, cur_point) = if s == 0 {
                    (start_region, start_pt)
                } else {
                    (cache.state_region[s] as usize, cache.state_point[s])
                };
                let cur_g = scratch.g_score[s];

                if cur_region == goal_region {
                    let total = cur_g + cur_point.dist(goal_pt);
                    if best_goal_state.is_none_or(|(best_cost, _)| total < best_cost) {
                        best_goal_state = Some((total, s));
                    }
                }

                let edge_start = cache.adj_offsets[cur_region] as usize;
                let edge_end = cache.adj_offsets[cur_region + 1] as usize;
                for edge in &cache.adj_edges[edge_start..edge_end] {
                    let next_state = edge.next_state as usize;
                    if scratch.closed_stamp[next_state] == stamp {
                        continue;
                    }
                    let step_cost = cur_point.dist(edge.mid) + edge.step_delta;
                    let tentative_g = cur_g + step_cost;
                    let old_g = if scratch.seen_stamp[next_state] == stamp {
                        scratch.g_score[next_state]
                    } else {
                        f32::INFINITY
                    };
                    if tentative_g < old_g {
                        scratch.seen_stamp[next_state] = stamp;
                        scratch.g_score[next_state] = tentative_g;
                        scratch.parent[next_state] = s as u32;
                        let f = tentative_g + edge.mid.dist(goal_pt);
                        scratch.open.push(AStarNode {
                            f_score: OrderedF32(f),
                            g_score: OrderedF32(tentative_g),
                            state: next_state,
                        });
                    }
                }
            }

            let (_, end_state) = best_goal_state?;

            let mut cur = end_state;
            scratch.chain.push(cur);
            while scratch.parent[cur] != u32::MAX {
                let prev = scratch.parent[cur] as usize;
                scratch.chain.push(prev);
                cur = prev;
            }
            scratch.chain.reverse();

            for pair in scratch.chain.windows(2) {
                let from_region = if pair[0] == 0 {
                    start_region
                } else {
                    cache.state_region[pair[0]] as usize
                };
                let p_idx = cache.state_portal[pair[1]] as usize;
                scratch.corridor_portals.push(orient_portal(
                    &self.portals[p_idx],
                    from_region,
                    &self.regions,
                ));
            }

            Some(funnel_smooth_3d(
                start_pt,
                goal_pt,
                &scratch.corridor_portals,
            ))
        })
    }

    /// Convert this baked navigation mesh into Kiln's [`NavigationMesh`] representation
    /// (canonical UUID keys, convex regions, shared-edge portals, and bidirectional links
    /// for vertical `step_height` transitions).
    pub fn to_navigation_mesh_regions(&self) -> Result<NavigationMesh, String> {
        if self.regions.is_empty() {
            return Err("BakedNavMesh contains no walkable regions".into());
        }
        if self.regions.len() > MAX_NAVIGATION_REGIONS {
            return Err(format!(
                "BakedNavMesh has {} regions, exceeding NavigationMesh limit {MAX_NAVIGATION_REGIONS}",
                self.regions.len()
            ));
        }

        let radius = self.config.agent_radius.clamp(0.001, 1000.0);
        let height = self
            .config
            .agent_height
            .max(radius * 2.0 + 0.001)
            .clamp(0.002, 2000.0);
        let clearance = NavigationClearance { radius, height };

        let mut regions = BTreeMap::new();
        let mut region_ids = Vec::with_capacity(self.regions.len());

        for (idx, region) in self.regions.iter().enumerate() {
            if !(3..=MAX_NAVIGATION_VERTICES).contains(&region.vertices.len()) {
                return Err(format!(
                    "BakedNavRegion {idx} has {} vertices (Kiln requires 3..={MAX_NAVIGATION_VERTICES})",
                    region.vertices.len()
                ));
            }
            let id = deterministic_nav_uuid(0x0011, idx + 1);
            region_ids.push(id.clone());
            regions.insert(
                id,
                NavigationRegion {
                    vertices: region.vertices.clone(),
                    clearance,
                },
            );
        }

        let mut portals = BTreeMap::new();
        let mut links = BTreeMap::new();
        let mut portal_serial = 1usize;
        let mut link_serial = 1usize;

        for portal in &self.portals {
            if portal.step_delta <= NAVIGATION_GEOMETRY_EPSILON {
                if portals.len() >= MAX_NAVIGATION_PORTALS {
                    return Err(format!(
                        "BakedNavMesh portals exceed NavigationMesh limit {MAX_NAVIGATION_PORTALS}"
                    ));
                }
                let pid = deterministic_nav_uuid(0x0012, portal_serial);
                portal_serial += 1;
                portals.insert(
                    pid,
                    NavigationPortal {
                        from: region_ids[portal.region_a].clone(),
                        to: region_ids[portal.region_b].clone(),
                        endpoints: portal.edge_a,
                        bidirectional: true,
                    },
                );
            } else {
                // Represent vertical step transitions as bidirectional NavigationLinks so
                // Kiln's strict shared-3D-edge portal admission validates cleanly.
                let mid_a = V3::from_arr(portal.edge_a[0])
                    .add(V3::from_arr(portal.edge_a[1]))
                    .scale(0.5);
                let mid_b = V3::from_arr(portal.edge_b[0])
                    .add(V3::from_arr(portal.edge_b[1]))
                    .scale(0.5);
                let ca = V3::from_arr(self.regions[portal.region_a].centroid);
                let cb = V3::from_arr(self.regions[portal.region_b].centroid);
                let anchor_a = mid_a.lerp(ca, 0.02).to_arr();
                let anchor_b = mid_b.lerp(cb, 0.02).to_arr();

                if links.len() + 2 > MAX_NAVIGATION_LINKS {
                    return Err(format!(
                        "BakedNavMesh step links exceed NavigationMesh limit {MAX_NAVIGATION_LINKS}"
                    ));
                }
                let kind_ab = if anchor_b[1] < anchor_a[1] {
                    NavigationLinkKind::Drop
                } else {
                    NavigationLinkKind::Jump
                };
                let kind_ba = if anchor_a[1] < anchor_b[1] {
                    NavigationLinkKind::Drop
                } else {
                    NavigationLinkKind::Jump
                };

                let lid_ab = deterministic_nav_uuid(0x0013, link_serial);
                link_serial += 1;
                links.insert(
                    lid_ab,
                    NavigationLink {
                        from: region_ids[portal.region_a].clone(),
                        to: region_ids[portal.region_b].clone(),
                        entry: anchor_a,
                        exit: anchor_b,
                        kind: kind_ab,
                        clearance,
                        enabled: true,
                        extra_cost: 0.0,
                    },
                );

                let lid_ba = deterministic_nav_uuid(0x0013, link_serial);
                link_serial += 1;
                links.insert(
                    lid_ba,
                    NavigationLink {
                        from: region_ids[portal.region_b].clone(),
                        to: region_ids[portal.region_a].clone(),
                        entry: anchor_b,
                        exit: anchor_a,
                        kind: kind_ba,
                        clearance,
                        enabled: true,
                        extra_cost: 0.0,
                    },
                );
            }
        }

        let mesh = NavigationMesh {
            links,
            regions,
            portals,
        };
        validate_navigation_mesh(&mesh)?;
        Ok(mesh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PreparedNavigation;

    /// Helper: push an upward-wound (+Y normal) quad in XZ, given its 4 corners in
    /// `(x0, z0), (x0, z1), (x1, z1), (x1, z0)` order with individual Y elevations.
    fn push_quad(
        tris: &mut Vec<[[f32; 3]; 3]>,
        p00: [f32; 3],
        p01: [f32; 3],
        p11: [f32; 3],
        p10: [f32; 3],
    ) {
        tris.push([p00, p01, p11]);
        tris.push([p00, p11, p10]);
    }

    /// Helper: push a downward-facing (-Y normal) ceiling quad.
    fn push_ceiling_quad(
        tris: &mut Vec<[[f32; 3]; 3]>,
        x0: f32,
        x1: f32,
        z0: f32,
        z1: f32,
        y: f32,
    ) {
        let p00 = [x0, y, z0];
        let p01 = [x0, y, z1];
        let p11 = [x1, y, z1];
        let p10 = [x1, y, z0];
        // Reversed winding -> downward (-Y) normal.
        tris.push([p00, p11, p01]);
        tris.push([p00, p10, p11]);
    }

    /// Build a two-story building connected by a 30-degree ramp, a bridge spanning over
    /// an underpass on Floor 1, plus a low-clearance 1.0 m ceiling alcove.
    fn build_two_story_ramp_bridge_scene() -> Vec<[[f32; 3]; 3]> {
        let mut tris = Vec::new();
        // Floor 1 main hall: x in [0, 8], z in [0, 4], y = 0.0
        push_quad(
            &mut tris,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 4.0],
            [8.0, 0.0, 4.0],
            [8.0, 0.0, 0.0],
        );

        // Floor 1 underpass corridor continuing under the bridge: x in [8, 16], z in [4, 8], y = 0.0
        // Connected to main hall? Also add underpass directly beneath bridge at x in [12, 18], z in [0, 4], y = 0.0
        push_quad(
            &mut tris,
            [12.0, 0.0, 0.0],
            [12.0, 0.0, 4.0],
            [18.0, 0.0, 4.0],
            [18.0, 0.0, 0.0],
        );

        // 30-degree ramp from x = 8 (y = 0.0) up to x = 8 + run (y = 3.0).
        // tan(30 deg) = 1 / sqrt(3) => run = 3.0 * sqrt(3) ~= 5.1961524
        let ramp_run = 3.0 * libm::sqrtf(3.0);
        let ramp_end_x = 8.0 + ramp_run;
        // Ramp runs along z in [0, 4] from x=8 to x=ramp_end_x, rising from y=0 to y=3.0
        push_quad(
            &mut tris,
            [8.0, 0.0, 0.0],
            [8.0, 0.0, 4.0],
            [ramp_end_x, 3.0, 4.0],
            [ramp_end_x, 3.0, 0.0],
        );

        // Floor 2 landing + bridge over the underpass: x in [ramp_end_x, 22], z in [0, 4], y = 3.0
        // (Note: ramp_end_x ~= 13.196, so x in [13.196, 18] sits directly over the y=0 underpass
        // with 3.0 m vertical separation >= agent_height 1.8 m!)
        push_quad(
            &mut tris,
            [ramp_end_x, 3.0, 0.0],
            [ramp_end_x, 3.0, 4.0],
            [22.0, 3.0, 4.0],
            [22.0, 3.0, 0.0],
        );

        // Low-clearance alcove off Floor 1: x in [-4, 0], z in [0, 4], y = 0.0,
        // with a 1.0 m ceiling directly above it (< agent_height 1.8 m).
        push_quad(
            &mut tris,
            [-4.0, 0.0, 0.0],
            [-4.0, 0.0, 4.0],
            [0.0, 0.0, 4.0],
            [0.0, 0.0, 0.0],
        );
        push_ceiling_quad(&mut tris, -4.0, 0.0, 0.0, 4.0, 1.0);

        tris
    }

    #[test]
    fn two_story_ramp_bridge_underpass_and_low_ceiling_alcove() {
        let tris = build_two_story_ramp_bridge_scene();
        let config = NavMeshBakeConfig::default();
        let baked = bake_navmesh_from_triangles(&tris, &config).expect("bake should succeed");

        // Low-clearance alcove triangles (2 triangles) must be rejected by vertical clearance!
        assert_eq!(baked.rejected_clearance, 2);
        assert!(
            baked.find_region_at([-2.0, 0.0, 2.0], 0.5).is_none(),
            "Low-clearance 1.0 m alcove must be excluded from baked NavMesh"
        );
        // Underpass at y = 0.0 directly below the y = 3.0 bridge must be preserved!
        assert!(
            baked.find_region_at([15.0, 0.0, 2.0], 0.2).is_some(),
            "Underpass below 3.0 m bridge must be preserved"
        );
        // Bridge deck at y = 3.0 directly above the underpass must be preserved!
        assert!(
            baked.find_region_at([15.0, 3.0, 2.0], 0.2).is_some(),
            "Bridge deck at y = 3.0 must be preserved"
        );

        // Path from Floor 1 up the 30° ramp onto Floor 2 and across the bridge!
        let path = baked
            .find_path([2.0, 0.0, 2.0], [20.0, 3.0, 2.0])
            .expect("path up ramp and across bridge must exist");
        assert!(
            path.len() >= 4,
            "path should include ramp bottom & top hinge points: {path:?}"
        );
        assert!((path[0][1] - 0.0).abs() < 1e-3);
        assert!((path.last().unwrap()[1] - 3.0).abs() < 1e-3);

        // Verify monotonicity in X and Y (routes up the ramp, never teleports through floors).
        for seg in path.windows(2) {
            assert!(
                seg[1][0] >= seg[0][0] - 1e-3,
                "path must progress forward up ramp: {path:?}"
            );
            assert!(
                seg[1][1] >= seg[0][1] - 1e-3,
                "path elevation must climb monotonically: {path:?}"
            );
            let dx = seg[1][0] - seg[0][0];
            let dy = seg[1][1] - seg[0][1];
            if dx > 0.1 {
                let slope_tan = dy / dx;
                assert!(
                    slope_tan <= 0.65,
                    "path segment must follow <= 30° ramp rather than teleporting vertically: {seg:?}"
                );
            }
        }

        // Verify clean conversion into Kiln's NavigationMesh & PreparedNavigation admission.
        let kiln_mesh = baked
            .to_navigation_mesh_regions()
            .expect("conversion to Kiln NavigationMesh must succeed");
        let prepared = PreparedNavigation::from_mesh(&kiln_mesh)
            .expect("PreparedNavigation::from_mesh must admit baked mesh");
        assert_eq!(prepared.bake().regions.len(), baked.regions.len());
    }

    #[test]
    fn staircase_connects_within_step_height_while_cliff_disconnects() {
        let mut tris = Vec::new();
        // Bottom floor: x in [0, 3], z in [0, 3], y = 0.0
        push_quad(
            &mut tris,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 3.0],
            [3.0, 0.0, 3.0],
            [3.0, 0.0, 0.0],
        );
        // 4 stair treads with 0.3 m risers (<= step_height 0.45 m), each 0.6 m deep.
        for step in 0..4 {
            let x0 = 3.0 + step as f32 * 0.6;
            let x1 = x0 + 0.6;
            let y = (step + 1) as f32 * 0.3;
            push_quad(
                &mut tris,
                [x0, y, 0.0],
                [x0, y, 3.0],
                [x1, y, 3.0],
                [x1, y, 0.0],
            );
        }
        // Top landing: x in [5.4, 8.4], z in [0, 3], y = 1.5 (another 0.3 m step up from 1.2 m)
        push_quad(
            &mut tris,
            [5.4, 1.5, 0.0],
            [5.4, 1.5, 3.0],
            [8.4, 1.5, 3.0],
            [8.4, 1.5, 0.0],
        );
        // Adjacent cliff drop: x in [8.4, 11.4], z in [0, 3], y = 0.5 (1.0 m drop > step_height 0.45 m)
        push_quad(
            &mut tris,
            [8.4, 0.5, 0.0],
            [8.4, 0.5, 3.0],
            [11.4, 0.5, 3.0],
            [11.4, 0.5, 0.0],
        );

        let config = NavMeshBakeConfig::default();
        let baked =
            bake_navmesh_from_triangles(&tris, &config).expect("staircase bake must succeed");

        // Bottom floor -> top landing must connect smoothly up the 0.3 m risers!
        let stair_path = baked
            .find_path([1.0, 0.0, 1.5], [7.0, 1.5, 1.5])
            .expect("0.3 m staircase must connect bottom floor to top landing");
        assert!((stair_path[0][1] - 0.0).abs() < 1e-3);
        assert!((stair_path.last().unwrap()[1] - 1.5).abs() < 1e-3);

        // Top landing -> 1.0 m cliff drop must NOT connect!
        assert!(
            baked.find_path([7.0, 1.5, 1.5], [10.0, 0.5, 1.5]).is_none(),
            "1.0 m cliff drop (> 0.45 m step_height) must not connect"
        );

        // Conversion to Kiln NavigationMesh must also validate cleanly (emitting step links).
        let kiln_mesh = baked
            .to_navigation_mesh_regions()
            .expect("staircase conversion to NavigationMesh must succeed");
        assert!(
            !kiln_mesh.links.is_empty(),
            "stair steps should emit NavigationLinks"
        );
        PreparedNavigation::from_mesh(&kiln_mesh)
            .expect("PreparedNavigation must accept stair mesh");
    }

    #[test]
    fn bake_and_paths_are_bit_identical_across_runs_and_permutations() {
        let base_tris = build_two_story_ramp_bridge_scene();
        let config = NavMeshBakeConfig::default();

        let ref_baked = bake_navmesh_from_triangles(&base_tris, &config).unwrap();
        let ref_path = ref_baked
            .find_path([1.5, 0.0, 1.2], [20.5, 3.0, 2.8])
            .expect("reference path must exist");

        // Repeated run bit-identity
        let repeat_baked = bake_navmesh_from_triangles(&base_tris, &config).unwrap();
        let repeat_path = repeat_baked
            .find_path([1.5, 0.0, 1.2], [20.5, 3.0, 2.8])
            .unwrap();
        assert_eq!(ref_baked, repeat_baked);
        assert_eq!(ref_path, repeat_path);

        // Reversed input order + cyclically rotated vertices
        let mut reversed: Vec<[[f32; 3]; 3]> = base_tris
            .iter()
            .rev()
            .enumerate()
            .map(|(i, t)| match i % 3 {
                0 => *t,
                1 => [t[1], t[2], t[0]],
                _ => [t[2], t[0], t[1]],
            })
            .collect();
        let rev_baked = bake_navmesh_from_triangles(&reversed, &config).unwrap();
        let rev_path = rev_baked
            .find_path([1.5, 0.0, 1.2], [20.5, 3.0, 2.8])
            .unwrap();
        assert_eq!(
            serde_json::to_string(&ref_baked).unwrap(),
            serde_json::to_string(&rev_baked).unwrap()
        );
        assert_eq!(ref_path.len(), rev_path.len());
        for (a, b) in ref_path.iter().zip(rev_path.iter()) {
            assert_eq!(
                [a[0].to_bits(), a[1].to_bits(), a[2].to_bits()],
                [b[0].to_bits(), b[1].to_bits(), b[2].to_bits()]
            );
        }

        // Deterministic Fisher-Yates shuffle with fixed LCG seed
        let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
        for i in (1..reversed.len()).rev() {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = (seed as usize) % (i + 1);
            reversed.swap(i, j);
        }
        let shuf_baked = bake_navmesh_from_triangles(&reversed, &config).unwrap();
        let shuf_path = shuf_baked
            .find_path([1.5, 0.0, 1.2], [20.5, 3.0, 2.8])
            .unwrap();
        assert_eq!(
            serde_json::to_string(&ref_baked).unwrap(),
            serde_json::to_string(&shuf_baked).unwrap()
        );
        for (a, b) in ref_path.iter().zip(shuf_path.iter()) {
            assert_eq!(
                [a[0].to_bits(), a[1].to_bits(), a[2].to_bits()],
                [b[0].to_bits(), b[1].to_bits(), b[2].to_bits()]
            );
        }
    }

    #[test]
    fn rejects_non_finite_and_degenerate_triangles() {
        let config = NavMeshBakeConfig::default();
        let nan_tri = [[[f32::NAN, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]]];
        assert!(bake_navmesh_from_triangles(&nan_tri, &config).is_err());

        let deg_tri = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]];
        assert!(bake_navmesh_from_triangles(&deg_tri, &config).is_err());
    }

    #[test]
    fn baked_bvh_csr_and_spatial_hash_bake_match_linear_reference_bit_exact() {
        // Multi-level terraced grid (12 x 12 = 144 quads = 288 triangles) with step terraces
        // so we produce many distinct convex regions, portals, and elevation transitions.
        let mut tris = Vec::new();
        let grid = 12usize;
        for gz in 0..grid {
            for gx in 0..grid {
                let x0 = gx as f32 * 2.0;
                let x1 = x0 + 2.0;
                let z0 = gz as f32 * 2.0;
                let z1 = z0 + 2.0;
                // Alternate 0.25 m step terraces every 2 columns so regions stay split and
                // generate dense step portals + flat coplanar merges within each 2x12 strip.
                let y = ((gx / 2) as f32) * 0.25 + ((gz / 4) as f32) * 0.2;
                push_quad(
                    &mut tris,
                    [x0, y, z0],
                    [x0, y, z1],
                    [x1, y, z1],
                    [x1, y, z0],
                );
            }
        }
        // Add an overpass bridge above the terraced grid at y = 4.0 to test vertical BVH queries.
        push_quad(
            &mut tris,
            [4.0, 4.0, 4.0],
            [4.0, 4.0, 12.0],
            [16.0, 4.0, 12.0],
            [16.0, 4.0, 4.0],
        );

        let config = NavMeshBakeConfig::default();
        let baked = bake_navmesh_from_triangles(&tris, &config).expect("large bake succeeds");
        assert!(baked.regions.len() >= 18);
        assert!(!baked.portals.is_empty());

        // Permutation invariance check on the large O(T log T) bake.
        let mut reversed: Vec<_> = tris.iter().copied().rev().collect();
        let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
        for i in (1..reversed.len()).rev() {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = (seed as usize) % (i + 1);
            reversed.swap(i, j);
        }
        let baked_shuffled = bake_navmesh_from_triangles(&reversed, &config).unwrap();
        assert_eq!(
            serde_json::to_string(&baked).unwrap(),
            serde_json::to_string(&baked_shuffled).unwrap()
        );

        // Verify BVH `find_region_at` and `snap_point_to_region` match brute-force linear scan
        // bit-exact across interior, boundary-seam, overpass, and out-of-bounds queries.
        let linear_find_region_at = |mesh: &BakedNavMesh, point: [f32; 3], max_v: f32| {
            let p = V3::from_arr(point);
            let mut best: Option<(usize, V3, f32)> = None;
            for (idx, region) in mesh.regions.iter().enumerate() {
                let normal = V3::from_arr(region.normal);
                let v0 = V3::from_arr(region.vertices[0]);
                let plane_y = v0.y - (normal.x * (p.x - v0.x) + normal.z * (p.z - v0.z)) / normal.y;
                let dy = (plane_y - p.y).abs();
                if dy > max_v {
                    continue;
                }
                let cand = V3::new(p.x, plane_y, p.z);
                if !point_inside_region(region, cand) {
                    continue;
                }
                if best.is_none_or(|(_, _, best_dy)| dy < best_dy) {
                    best = Some((idx, cand, dy));
                }
            }
            best.map(|(idx, pt, _)| (idx, pt.to_arr()))
        };
        let linear_snap = |mesh: &BakedNavMesh, point: [f32; 3]| {
            let p = V3::from_arr(point);
            let max_h = mesh.config.agent_radius + 0.25;
            let max_v = mesh.config.step_height + 0.25;
            let mut best: Option<(usize, [f32; 3], f32)> = None;
            for (idx, region) in mesh.regions.iter().enumerate() {
                let c = closest_point_on_region(region, p);
                let h = c.xz().sub(p.xz()).len();
                let v = (c.y - p.y).abs();
                if h > max_h || v > max_v {
                    continue;
                }
                let d_sq = c.dist_sq(p);
                if best.is_none_or(|(b_idx, _, b_sq)| {
                    d_sq.total_cmp(&b_sq).then_with(|| idx.cmp(&b_idx)).is_lt()
                }) {
                    best = Some((idx, c.to_arr(), d_sq));
                }
            }
            best.map(|(idx, pt, _)| (idx, pt))
        };

        let sample_points = [
            [1.0, 0.0, 1.0],
            [4.0, 0.25, 8.0],
            [10.0, 4.0, 8.0],
            [10.0, 0.7, 8.0],
            [22.5, 1.65, 22.5],
            [-5.0, 0.0, 5.0],
            [12.0, 2.0, 12.0],
        ];
        for &pt in &sample_points {
            assert_eq!(
                baked.find_region_at(pt, 0.5),
                linear_find_region_at(&baked, pt, 0.5),
                "find_region_at mismatch at {pt:?}"
            );
            assert_eq!(
                baked.snap_point_to_region(pt).map(|(i, p)| (i, p.to_arr())),
                linear_snap(&baked, pt),
                "snap_point_to_region mismatch at {pt:?}"
            );
        }

        // Verify cached CSR `find_path()` works identically across repeated queries (scratch reuse)
        // AND after serde JSON round-trip (lazy cache rebuild).
        let path_first = baked
            .find_path([1.0, 0.0, 1.0], [22.5, 1.65, 22.5])
            .expect("path across terraced grid must succeed");
        for _ in 0..10 {
            assert_eq!(
                baked
                    .find_path([1.0, 0.0, 1.0], [22.5, 1.65, 22.5])
                    .unwrap(),
                path_first
            );
        }
        let wire = serde_json::to_string(&baked).unwrap();
        let deserialized: BakedNavMesh = serde_json::from_str(&wire).unwrap();
        assert_eq!(deserialized, baked);
        assert_eq!(
            deserialized
                .find_path([1.0, 0.0, 1.0], [22.5, 1.65, 22.5])
                .unwrap(),
            path_first
        );
    }
}
