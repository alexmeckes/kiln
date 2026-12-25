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
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};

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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
/// against all other non-vertical triangles in the soup.
fn has_vertical_clearance(tri_idx: usize, soup: &[SoupTriangle], agent_height: f32) -> bool {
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
        for (other_idx, other) in soup.iter().enumerate() {
            if other_idx == tri_idx {
                continue;
            }
            // Ignore vertical walls (zero XZ footprint).
            if other.normal.y.abs() <= 1e-5 {
                continue;
            }
            // Quick Y-range rejection: triangle must have some part within the headroom band.
            if other.max_y <= sample.y + CLEARANCE_FLOOR_EPS
                || other.min_y >= sample.y + agent_height - CLEARANCE_CEILING_EPS
            {
                continue;
            }
            if let Some(hit_y) = other.eval_y_at_xz(sample.x, sample.z) {
                let headroom = hit_y - sample.y;
                if headroom > CLEARANCE_FLOOR_EPS && headroom < agent_height - CLEARANCE_CEILING_EPS
                {
                    obstructed = true;
                    break;
                }
            }
        }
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

    // 2. Classify walkable triangles by upward normal and overhead vertical clearance.
    let min_normal_y = libm::cosf(config.max_slope_deg * DEG_TO_RAD);
    let mut rejected_slope = 0usize;
    let mut rejected_clearance = 0usize;
    let mut walkable_polys: Vec<WorkingPoly> = Vec::new();

    for (idx, tri) in soup.iter().enumerate() {
        if tri.normal.y < min_normal_y - 1e-6 {
            rejected_slope += 1;
            continue;
        }
        if !has_vertical_clearance(idx, &soup, config.agent_height) {
            rejected_clearance += 1;
            continue;
        }
        walkable_polys.push(WorkingPoly::from_verts(tri.verts.to_vec(), tri.normal));
    }

    // 3. Deterministically merge coplanar adjacent walkable triangles into convex polygons.
    let mut merged = true;
    while merged {
        merged = false;
        'pair_search: for i in 0..walkable_polys.len() {
            for j in (i + 1)..walkable_polys.len() {
                if let Some(combined) = try_merge_coplanar(&walkable_polys[i], &walkable_polys[j]) {
                    walkable_polys[i] = combined;
                    walkable_polys.remove(j);
                    merged = true;
                    break 'pair_search;
                }
            }
        }
    }

    // 4. Identify pre-inset portal edges so only non-portal boundary edges receive agent_radius inset.
    let poly_centroids: Vec<V3> = walkable_polys.iter().map(WorkingPoly::centroid).collect();
    let mut is_portal_edge: Vec<Vec<bool>> = walkable_polys
        .iter()
        .map(|p| vec![false; p.verts.len()])
        .collect();

    for i in 0..walkable_polys.len() {
        let na = walkable_polys[i].verts.len();
        for j in (i + 1)..walkable_polys.len() {
            let nb = walkable_polys[j].verts.len();
            for ea in 0..na {
                let a0 = walkable_polys[i].verts[ea];
                let a1 = walkable_polys[i].verts[(ea + 1) % na];
                for eb in 0..nb {
                    let b0 = walkable_polys[j].verts[eb];
                    let b1 = walkable_polys[j].verts[(eb + 1) % nb];
                    if find_portal_edge_overlap(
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
                }
            }
        }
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

    // 6. Compute final inter-region portals on post-inset convex polygons.
    let mut portals: Vec<BakedNavPortal> = Vec::new();
    for (i, ra) in final_regions.iter().enumerate() {
        let ca = V3::from_arr(ra.centroid);
        let na = ra.vertices.len();
        for (j, rb) in final_regions.iter().enumerate().skip(i + 1) {
            let cb = V3::from_arr(rb.centroid);
            let nb = rb.vertices.len();
            let mut best_overlap: Option<EdgeOverlap> = None;
            let mut best_width = 0.0_f32;
            for ea in 0..na {
                let a0 = V3::from_arr(ra.vertices[ea]);
                let a1 = V3::from_arr(ra.vertices[(ea + 1) % na]);
                for eb in 0..nb {
                    let b0 = V3::from_arr(rb.vertices[eb]);
                    let b1 = V3::from_arr(rb.vertices[(eb + 1) % nb]);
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

    Ok(BakedNavMesh {
        config: *config,
        regions: final_regions,
        portals,
        rejected_slope,
        rejected_clearance,
        rejected_area,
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
    /// Find the closest baked region directly containing `point` in XZ (within `max_vertical_delta`
    /// vertically), returning `(region_index, projected_3d_point)`.
    pub fn find_region_at(
        &self,
        point: [f32; 3],
        max_vertical_delta: f32,
    ) -> Option<(usize, [f32; 3])> {
        if !point.iter().all(|v| v.is_finite()) || !max_vertical_delta.is_finite() {
            return None;
        }
        let p = V3::from_arr(point);
        let mut best: Option<(usize, V3, f32)> = None;
        for (idx, region) in self.regions.iter().enumerate() {
            let normal = V3::from_arr(region.normal);
            let v0 = V3::from_arr(region.vertices[0]);
            // Project vertically onto region plane at (p.x, p.z).
            let plane_y = v0.y - (normal.x * (p.x - v0.x) + normal.z * (p.z - v0.z)) / normal.y;
            let dy = (plane_y - p.y).abs();
            if dy > max_vertical_delta {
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
    }

    fn snap_point_to_region(&self, point: [f32; 3]) -> Option<(usize, V3)> {
        if !point.iter().all(|v| v.is_finite()) || self.regions.is_empty() {
            return None;
        }
        let p = V3::from_arr(point);
        let max_horiz = self.config.agent_radius + 0.25;
        let max_vert = self.config.step_height + 0.25;

        let mut best: Option<(usize, V3, f32)> = None;
        for (idx, region) in self.regions.iter().enumerate() {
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
            }
        }
        best.map(|(idx, pt, _)| (idx, pt))
    }

    /// Find a shortest 3D smoothed path from `start` to `goal` over the multi-level portal graph.
    ///
    /// Uses A* over portal arrival states followed by 3D funnel / string-pulling smoothing
    /// that preserves exact floor, ramp, bridge, and stair elevations.
    pub fn find_path(&self, start: [f32; 3], goal: [f32; 3]) -> Option<Vec<[f32; 3]>> {
        let (start_region, start_pt) = self.snap_point_to_region(start)?;
        let (goal_region, goal_pt) = self.snap_point_to_region(goal)?;

        if start_region == goal_region {
            let mut out = vec![start_pt.to_arr()];
            push_unique_point(&mut out, goal_pt);
            return Some(out);
        }

        // Build adjacency list per region: (portal_idx, neighbor_region, portal_midpoint_3d).
        let mut adj: Vec<Vec<(usize, usize, V3)>> = vec![Vec::new(); self.regions.len()];
        for (p_idx, portal) in self.portals.iter().enumerate() {
            let mid_a = V3::from_arr(portal.edge_a[0])
                .add(V3::from_arr(portal.edge_a[1]))
                .scale(0.5);
            let mid_b = V3::from_arr(portal.edge_b[0])
                .add(V3::from_arr(portal.edge_b[1]))
                .scale(0.5);
            let mid = mid_a.add(mid_b).scale(0.5);
            adj[portal.region_a].push((p_idx, portal.region_b, mid));
            adj[portal.region_b].push((p_idx, portal.region_a, mid));
        }

        // State 0 is start in `start_region`; states `1 + 2*p` and `1 + 2*p + 1` correspond to
        // entering `region_a` or `region_b` through portal `p`.
        let num_states = 1 + self.portals.len() * 2;
        let mut state_region = vec![0usize; num_states];
        let mut state_point = vec![start_pt; num_states];
        let mut state_portal: Vec<Option<usize>> = vec![None; num_states];
        state_region[0] = start_region;
        state_point[0] = start_pt;

        for (p_idx, portal) in self.portals.iter().enumerate() {
            let mid_a = V3::from_arr(portal.edge_a[0])
                .add(V3::from_arr(portal.edge_a[1]))
                .scale(0.5);
            let mid_b = V3::from_arr(portal.edge_b[0])
                .add(V3::from_arr(portal.edge_b[1]))
                .scale(0.5);
            let mid = mid_a.add(mid_b).scale(0.5);

            let sa = 1 + 2 * p_idx;
            state_region[sa] = portal.region_a;
            state_point[sa] = mid;
            state_portal[sa] = Some(p_idx);

            let sb = 1 + 2 * p_idx + 1;
            state_region[sb] = portal.region_b;
            state_point[sb] = mid;
            state_portal[sb] = Some(p_idx);
        }

        let mut g_score = vec![f32::INFINITY; num_states];
        let mut parent: Vec<Option<usize>> = vec![None; num_states];
        let mut closed = vec![false; num_states];
        let mut open = BinaryHeap::new();

        g_score[0] = 0.0;
        open.push(AStarNode {
            f_score: OrderedF32(start_pt.dist(goal_pt)),
            g_score: OrderedF32(0.0),
            state: 0,
        });

        let mut best_goal_state: Option<(f32, usize)> = None;

        while let Some(current) = open.pop() {
            let s = current.state;
            if closed[s] {
                continue;
            }
            if let Some((best_cost, _)) = best_goal_state
                && current.f_score.0 >= best_cost
            {
                break;
            }
            closed[s] = true;

            let cur_region = state_region[s];
            let cur_point = state_point[s];
            let cur_g = g_score[s];

            if cur_region == goal_region {
                let total = cur_g + cur_point.dist(goal_pt);
                if best_goal_state.is_none_or(|(best_cost, _)| total < best_cost) {
                    best_goal_state = Some((total, s));
                }
            }

            for &(p_idx, next_region, portal_mid) in &adj[cur_region] {
                let portal = &self.portals[p_idx];
                let next_state = if next_region == portal.region_a {
                    1 + 2 * p_idx
                } else {
                    1 + 2 * p_idx + 1
                };
                if closed[next_state] {
                    continue;
                }
                let step_cost = cur_point.dist(portal_mid) + portal.step_delta;
                let tentative_g = cur_g + step_cost;
                if tentative_g < g_score[next_state] {
                    g_score[next_state] = tentative_g;
                    parent[next_state] = Some(s);
                    let f = tentative_g + portal_mid.dist(goal_pt);
                    open.push(AStarNode {
                        f_score: OrderedF32(f),
                        g_score: OrderedF32(tentative_g),
                        state: next_state,
                    });
                }
            }
        }

        let (_, end_state) = best_goal_state?;

        // Reconstruct state sequence and build oriented corridor portals.
        let mut chain = Vec::new();
        let mut cur = end_state;
        chain.push(cur);
        while let Some(prev) = parent[cur] {
            chain.push(prev);
            cur = prev;
        }
        chain.reverse();

        let mut corridor_portals = Vec::with_capacity(chain.len().saturating_sub(1));
        for pair in chain.windows(2) {
            let from_region = state_region[pair[0]];
            let p_idx = state_portal[pair[1]]?;
            corridor_portals.push(orient_portal(
                &self.portals[p_idx],
                from_region,
                &self.regions,
            ));
        }

        Some(funnel_smooth_3d(start_pt, goal_pt, &corridor_portals))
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
}
