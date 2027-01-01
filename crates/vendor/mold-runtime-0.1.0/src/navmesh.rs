//! Pure-Rust Recast-style convex polygon `NavMesh`, zero-allocation A* corridor search +
//! Simple Stupid Funnel Algorithm path smoothing, chunk-border portal stitching, and compact
//! binary serialization.

use crate::error::{Result as RuntimeResult, invalid};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};

const NAVMESH_MAGIC: &[u8; 4] = b"NAVM";
const NAVMESH_VERSION: u32 = 1;
const MAX_NAVMESH_VERTICES: usize = 2_000_000;
const MAX_NAVMESH_POLYS: usize = 1_000_000;
const MAX_NAVMESH_PORTALS: usize = 500_000;
const MAX_NAVMESH_LINKS: usize = 250_000;

/// Sentinel value stored in [`NavPoly::neighbors`] for open boundary edges.
pub const NO_NEIGHBOR: u32 = u32::MAX;

/// Walkable convex polygon inside a [`NavMesh`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct NavPoly {
    /// Ordered CCW (in XY) vertex indices into [`NavMesh::vertices`].
    pub vertices: Vec<u32>,
    /// Adjacent polygon index per edge `(vertices[i], vertices[(i + 1) % n])`, or [`NO_NEIGHBOR`].
    pub neighbors: Vec<u32>,
    /// Geometric centroid of this polygon.
    pub center: [f32; 3],
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    /// Walkable area tag (`0` = default walkable ground).
    pub area: u8,
    /// Bitmask of traversal capability flags (e.g. walk, jump, swim).
    pub flags: u16,
}

/// Chunk-border portal linking two stitched [`NavMesh`] chunks seamlessly.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct NavPortal {
    pub poly_index: u32,
    pub edge_index: u16,
    pub left: [f32; 3],
    pub right: [f32; 3],
    pub chunk_id: u32,
    pub target_chunk_id: u32,
    pub target_poly_index: u32,
}

/// Directed or bidirectional off-mesh traversal link (jump, ladder, teleporter).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct OffMeshLink {
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub start_poly: u32,
    pub end_poly: u32,
    pub radius: f32,
    pub bidirectional: bool,
    pub cost_multiplier: f32,
    pub flags: u16,
}

/// Runtime convex-polygon navigation mesh (Z-up world coordinates matching `WorldStreamer`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct NavMesh {
    pub vertices: Vec<[f32; 3]>,
    pub polys: Vec<NavPoly>,
    pub portals: Vec<NavPortal>,
    pub off_mesh_links: Vec<OffMeshLink>,
    pub cell_size: f32,
    pub agent_height: f32,
    pub agent_radius: f32,
}

#[derive(Clone, Copy, Debug)]
struct OpenNode {
    f_score: f32,
    poly: u32,
}

impl PartialEq for OpenNode {
    fn eq(&self, other: &Self) -> bool {
        self.poly == other.poly && self.f_score.to_bits() == other.f_score.to_bits()
    }
}

impl Eq for OpenNode {}

impl Ord for OpenNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap ordered by lowest `f_score`, deterministically tie-broken by lowest `poly`.
        other
            .f_score
            .total_cmp(&self.f_score)
            .then_with(|| other.poly.cmp(&self.poly))
    }
}

impl PartialOrd for OpenNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Reusable scratch buffers enabling zero-allocation per-query A* + funnel pathfinding.
#[derive(Clone, Debug, Default)]
pub struct NavPathScratch {
    g_score: Vec<f32>,
    came_from: Vec<u32>,
    came_via_link: Vec<u32>,
    visited_gen: Vec<u32>,
    closed_gen: Vec<u32>,
    generation: u32,
    open_heap: BinaryHeap<OpenNode>,
    corridor: Vec<u32>,
    corridor_links: Vec<u32>,
    portal_left: Vec<[f32; 3]>,
    portal_right: Vec<[f32; 3]>,
    out_path: Vec<[f32; 3]>,
}

impl NavPathScratch {
    /// Preallocate internal buffers for a navigation mesh of `poly_count` polygons so subsequent
    /// [`NavMesh::find_path_into`] queries allocate zero heap memory.
    pub fn with_capacity(poly_count: usize) -> Self {
        let mut s = Self::default();
        s.ensure_capacity(poly_count);
        s
    }

    fn ensure_capacity(&mut self, poly_count: usize) {
        if self.g_score.len() < poly_count {
            self.g_score.resize(poly_count, f32::INFINITY);
            self.came_from.resize(poly_count, NO_NEIGHBOR);
            self.came_via_link.resize(poly_count, NO_NEIGHBOR);
            self.visited_gen.resize(poly_count, 0);
            self.closed_gen.resize(poly_count, 0);
        }
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.visited_gen.fill(0);
            self.closed_gen.fill(0);
            self.generation = 1;
        }
        self.open_heap.clear();
        self.corridor.clear();
        self.corridor_links.clear();
        self.portal_left.clear();
        self.portal_right.clear();
        self.out_path.clear();
    }
}

impl NavMesh {
    /// Locate the closest walkable polygon and snapped 3D point within `max_extents` of `point`.
    pub fn find_nearest_poly(
        &self,
        point: [f32; 3],
        max_extents: [f32; 3],
    ) -> Option<(u32, [f32; 3])> {
        if self.polys.is_empty()
            || point.iter().chain(&max_extents).any(|c| !c.is_finite())
            || max_extents.iter().any(|&c| c < 0.0)
        {
            return None;
        }
        let q_lo = [
            point[0] - max_extents[0],
            point[1] - max_extents[1],
            point[2] - max_extents[2],
        ];
        let q_hi = [
            point[0] + max_extents[0],
            point[1] + max_extents[1],
            point[2] + max_extents[2],
        ];

        let mut best: Option<(u32, [f32; 3], f32)> = None;
        for (pi, poly) in self.polys.iter().enumerate() {
            if poly.bounds_max[0] < q_lo[0]
                || poly.bounds_min[0] > q_hi[0]
                || poly.bounds_max[1] < q_lo[1]
                || poly.bounds_min[1] > q_hi[1]
                || poly.bounds_max[2] < q_lo[2]
                || poly.bounds_min[2] > q_hi[2]
            {
                continue;
            }
            let closest = self.closest_point_on_poly(poly, point);
            let dx = closest[0] - point[0];
            let dy = closest[1] - point[1];
            let dz = closest[2] - point[2];
            if dx.abs() > max_extents[0] + 1e-4
                || dy.abs() > max_extents[1] + 1e-4
                || dz.abs() > max_extents[2] + 1e-4
            {
                continue;
            }
            let d2 = dx * dx + dy * dy + dz * dz;
            if best.is_none_or(|(_, _, bd2)| d2 < bd2) {
                best = Some((pi as u32, closest, d2));
            }
        }
        best.map(|(pi, p, _)| (pi, p))
    }

    /// Zero-allocation A* polygon corridor search + Simple Stupid Funnel pathfinding writing
    /// directly into `scratch` and returning a borrowed slice of taut 3D waypoints.
    pub fn find_path_into<'a>(
        &self,
        start: [f32; 3],
        goal: [f32; 3],
        scratch: &'a mut NavPathScratch,
    ) -> Option<&'a [[f32; 3]]> {
        let search_ext = [
            (self.agent_radius * 8.0).max(2.0),
            (self.agent_radius * 8.0).max(2.0),
            (self.agent_height * 4.0).max(4.0),
        ];
        let (start_poly, start_pt) = self.find_nearest_poly(start, search_ext)?;
        let (goal_poly, goal_pt) = self.find_nearest_poly(goal, search_ext)?;

        scratch.ensure_capacity(self.polys.len());

        if start_poly == goal_poly {
            scratch.out_path.push(start_pt);
            if dist_sq3(start_pt, goal_pt) > 1e-8 {
                scratch.out_path.push(goal_pt);
            }
            return Some(&scratch.out_path);
        }

        let stamp = scratch.generation;
        let s_idx = start_poly as usize;
        scratch.g_score[s_idx] = 0.0;
        scratch.visited_gen[s_idx] = stamp;
        scratch.came_from[s_idx] = NO_NEIGHBOR;
        scratch.came_via_link[s_idx] = NO_NEIGHBOR;
        scratch.open_heap.push(OpenNode {
            f_score: dist3(start_pt, goal_pt),
            poly: start_poly,
        });

        let mut found = false;
        while let Some(cur) = scratch.open_heap.pop() {
            let ci = cur.poly as usize;
            if scratch.closed_gen[ci] == stamp {
                continue;
            }
            scratch.closed_gen[ci] = stamp;
            if cur.poly == goal_poly {
                found = true;
                break;
            }
            let cur_g = scratch.g_score[ci];
            let cur_center = if cur.poly == start_poly {
                start_pt
            } else {
                self.polys[ci].center
            };

            // 1. Expand adjacent polygon edges.
            for &nb in &self.polys[ci].neighbors {
                if nb == NO_NEIGHBOR {
                    continue;
                }
                let ni = nb as usize;
                if ni >= self.polys.len() || scratch.closed_gen[ni] == stamp {
                    continue;
                }
                let step_cost = dist3(cur_center, self.polys[ni].center);
                let cand_g = cur_g + step_cost;
                if scratch.visited_gen[ni] != stamp || cand_g < scratch.g_score[ni] {
                    scratch.visited_gen[ni] = stamp;
                    scratch.g_score[ni] = cand_g;
                    scratch.came_from[ni] = cur.poly;
                    scratch.came_via_link[ni] = NO_NEIGHBOR;
                    let h = dist3(self.polys[ni].center, goal_pt);
                    scratch.open_heap.push(OpenNode {
                        f_score: cand_g + h,
                        poly: nb,
                    });
                }
            }

            // 2. Expand off-mesh links originating at `cur.poly`.
            for (li, link) in self.off_mesh_links.iter().enumerate() {
                let target = if link.start_poly == cur.poly {
                    Some((link.end_poly, link.start, link.end))
                } else if link.bidirectional && link.end_poly == cur.poly {
                    Some((link.start_poly, link.end, link.start))
                } else {
                    None
                };
                if let Some((nb, lp_start, lp_end)) = target {
                    let ni = nb as usize;
                    if ni >= self.polys.len() || scratch.closed_gen[ni] == stamp {
                        continue;
                    }
                    let mult = link.cost_multiplier.max(0.01);
                    let step_cost = dist3(cur_center, lp_start) + dist3(lp_start, lp_end) * mult;
                    let cand_g = cur_g + step_cost;
                    if scratch.visited_gen[ni] != stamp || cand_g < scratch.g_score[ni] {
                        scratch.visited_gen[ni] = stamp;
                        scratch.g_score[ni] = cand_g;
                        scratch.came_from[ni] = cur.poly;
                        scratch.came_via_link[ni] = li as u32;
                        let h = dist3(lp_end, goal_pt);
                        scratch.open_heap.push(OpenNode {
                            f_score: cand_g + h,
                            poly: nb,
                        });
                    }
                }
            }
        }

        if !found {
            return None;
        }

        // Reconstruct polygon corridor in forward order.
        let mut cur = goal_poly;
        while cur != NO_NEIGHBOR {
            scratch.corridor.push(cur);
            scratch
                .corridor_links
                .push(scratch.came_via_link[cur as usize]);
            if cur == start_poly {
                break;
            }
            cur = scratch.came_from[cur as usize];
        }
        scratch.corridor.reverse();
        scratch.corridor_links.reverse();

        // Build portal sequence `(left, right)` in XY along corridor & run Simple Stupid Funnel.
        scratch.portal_left.push(start_pt);
        scratch.portal_right.push(start_pt);

        for i in 0..scratch.corridor.len() - 1 {
            let pa = scratch.corridor[i];
            let pb = scratch.corridor[i + 1];
            let link_idx = scratch.corridor_links[i + 1];
            if link_idx != NO_NEIGHBOR {
                let link = &self.off_mesh_links[link_idx as usize];
                let (lp_a, lp_b) = if link.start_poly == pa {
                    (link.start, link.end)
                } else {
                    (link.end, link.start)
                };
                scratch.portal_left.push(lp_a);
                scratch.portal_right.push(lp_a);
                scratch.portal_left.push(lp_b);
                scratch.portal_right.push(lp_b);
            } else if let Some((left, right)) = self.shared_portal_edge(pa, pb) {
                scratch.portal_left.push(left);
                scratch.portal_right.push(right);
            } else {
                let mid = self.polys[pb as usize].center;
                scratch.portal_left.push(mid);
                scratch.portal_right.push(mid);
            }
        }

        scratch.portal_left.push(goal_pt);
        scratch.portal_right.push(goal_pt);

        run_stupid_funnel(
            &scratch.portal_left,
            &scratch.portal_right,
            &mut scratch.out_path,
        );

        Some(&scratch.out_path)
    }

    /// Find the shortest taut 3D path from `start` to `goal` using A* + Simple Stupid Funnel,
    /// reusing `scratch` to avoid intermediate allocations.
    pub fn find_path(
        &self,
        start: [f32; 3],
        goal: [f32; 3],
        scratch: &mut NavPathScratch,
    ) -> Option<Vec<[f32; 3]>> {
        self.find_path_into(start, goal, scratch)
            .map(|s| s.to_vec())
    }

    /// Return the directed portal `(left, right)` when crossing from polygon `from` into `to`
    /// (so `left` is to the left of the crossing direction and `right` is to the right in XY).
    fn shared_portal_edge(&self, from: u32, to: u32) -> Option<([f32; 3], [f32; 3])> {
        let poly = &self.polys[from as usize];
        let n = poly.vertices.len();
        for i in 0..n {
            if poly.neighbors[i] == to {
                // For a CCW polygon in XY, edge `a -> b` has interior on the LEFT and neighbor `to`
                // on the RIGHT. Therefore walking OUT across edge `(a, b)` into `to` puts `b` on
                // our LEFT and `a` on our RIGHT!
                let a = self.vertices[poly.vertices[i] as usize];
                let b = self.vertices[poly.vertices[(i + 1) % n] as usize];
                return Some((b, a));
            }
        }
        None
    }

    fn closest_point_on_poly(&self, poly: &NavPoly, point: [f32; 3]) -> [f32; 3] {
        let n = poly.vertices.len();
        if n < 3 {
            return poly.center;
        }
        // Check if XY projection lies inside this convex CCW polygon (and interpolate exact Z).
        let mut inside = true;
        for i in 0..n {
            let a = self.vertices[poly.vertices[i] as usize];
            let b = self.vertices[poly.vertices[(i + 1) % n] as usize];
            if tri_area2_xy(a, b, point) < -1e-5 {
                inside = false;
                break;
            }
        }
        if inside {
            let v0 = self.vertices[poly.vertices[0] as usize];
            for i in 1..n - 1 {
                let v1 = self.vertices[poly.vertices[i] as usize];
                let v2 = self.vertices[poly.vertices[i + 1] as usize];
                if let Some(z) = interpolate_tri_z_xy(v0, v1, v2, point[0], point[1]) {
                    return [point[0], point[1], z];
                }
            }
            return [point[0], point[1], poly.center[2]];
        }

        // Otherwise return closest point along any boundary edge.
        let mut best_p = poly.center;
        let mut best_d2 = f32::INFINITY;
        for i in 0..n {
            let a = self.vertices[poly.vertices[i] as usize];
            let b = self.vertices[poly.vertices[(i + 1) % n] as usize];
            let q = closest_point_on_segment(point, a, b);
            let d2 = dist_sq3(point, q);
            if d2 < best_d2 {
                best_d2 = d2;
                best_p = q;
            }
        }
        best_p
    }

    /// Encode this `NavMesh` into a compact deterministic little-endian binary buffer.
    pub fn to_bytes(&self) -> RuntimeResult<Vec<u8>> {
        if self.vertices.len() > MAX_NAVMESH_VERTICES
            || self.polys.len() > MAX_NAVMESH_POLYS
            || self.portals.len() > MAX_NAVMESH_PORTALS
            || self.off_mesh_links.len() > MAX_NAVMESH_LINKS
        {
            return Err(invalid("NavMesh exceeds binary serialization limits"));
        }
        let mut out = Vec::with_capacity(
            36 + self.vertices.len() * 12 + self.polys.len() * 64 + self.portals.len() * 42,
        );
        out.extend_from_slice(NAVMESH_MAGIC);
        out.extend_from_slice(&NAVMESH_VERSION.to_le_bytes());
        out.extend_from_slice(&self.cell_size.to_bits().to_le_bytes());
        out.extend_from_slice(&self.agent_height.to_bits().to_le_bytes());
        out.extend_from_slice(&self.agent_radius.to_bits().to_le_bytes());
        out.extend_from_slice(&(self.vertices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.polys.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.portals.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.off_mesh_links.len() as u32).to_le_bytes());

        for v in &self.vertices {
            for c in v {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
        }
        for p in &self.polys {
            if p.vertices.len() != p.neighbors.len() || p.vertices.len() > u16::MAX as usize {
                return Err(invalid("NavPoly vertices/neighbors mismatch"));
            }
            out.extend_from_slice(&(p.vertices.len() as u16).to_le_bytes());
            out.push(p.area);
            out.extend_from_slice(&p.flags.to_le_bytes());
            for &vi in &p.vertices {
                out.extend_from_slice(&vi.to_le_bytes());
            }
            for &ni in &p.neighbors {
                out.extend_from_slice(&ni.to_le_bytes());
            }
            for c in p.center {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            for c in p.bounds_min {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            for c in p.bounds_max {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
        }
        for portal in &self.portals {
            out.extend_from_slice(&portal.poly_index.to_le_bytes());
            out.extend_from_slice(&portal.edge_index.to_le_bytes());
            for c in portal.left {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            for c in portal.right {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            out.extend_from_slice(&portal.chunk_id.to_le_bytes());
            out.extend_from_slice(&portal.target_chunk_id.to_le_bytes());
            out.extend_from_slice(&portal.target_poly_index.to_le_bytes());
        }
        for link in &self.off_mesh_links {
            for c in link.start {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            for c in link.end {
                out.extend_from_slice(&c.to_bits().to_le_bytes());
            }
            out.extend_from_slice(&link.start_poly.to_le_bytes());
            out.extend_from_slice(&link.end_poly.to_le_bytes());
            out.extend_from_slice(&link.radius.to_bits().to_le_bytes());
            out.push(u8::from(link.bidirectional));
            out.extend_from_slice(&link.cost_multiplier.to_bits().to_le_bytes());
            out.extend_from_slice(&link.flags.to_le_bytes());
        }
        Ok(out)
    }

    /// Decode a `NavMesh` from its compact deterministic binary representation.
    pub fn from_bytes(bytes: &[u8]) -> RuntimeResult<Self> {
        let mut pos = 0usize;
        let read_slice = |pos: &mut usize, len: usize| -> RuntimeResult<&[u8]> {
            let end = pos
                .checked_add(len)
                .ok_or_else(|| invalid("NavMesh binary offset overflow"))?;
            let slice = bytes
                .get(*pos..end)
                .ok_or_else(|| invalid("NavMesh binary buffer truncated"))?;
            *pos = end;
            Ok(slice)
        };
        let read_u8 = |pos: &mut usize| -> RuntimeResult<u8> { Ok(read_slice(pos, 1)?[0]) };
        let read_u16 = |pos: &mut usize| -> RuntimeResult<u16> {
            let s = read_slice(pos, 2)?;
            Ok(u16::from_le_bytes([s[0], s[1]]))
        };
        let read_u32 = |pos: &mut usize| -> RuntimeResult<u32> {
            let s = read_slice(pos, 4)?;
            Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let read_f32 = |pos: &mut usize| -> RuntimeResult<f32> {
            let v = f32::from_bits(read_u32(pos)?);
            if !v.is_finite() {
                return Err(invalid("NavMesh binary contains non-finite float"));
            }
            Ok(v)
        };
        let read_vec3 = |pos: &mut usize| -> RuntimeResult<[f32; 3]> {
            Ok([read_f32(pos)?, read_f32(pos)?, read_f32(pos)?])
        };

        if read_slice(&mut pos, 4)? != NAVMESH_MAGIC {
            return Err(invalid("invalid NavMesh magic bytes"));
        }
        let version = read_u32(&mut pos)?;
        if version != NAVMESH_VERSION {
            return Err(invalid(format!("unsupported NavMesh version {version}")));
        }
        let cell_size = read_f32(&mut pos)?;
        let agent_height = read_f32(&mut pos)?;
        let agent_radius = read_f32(&mut pos)?;
        let v_count = read_u32(&mut pos)? as usize;
        let p_count = read_u32(&mut pos)? as usize;
        let portal_count = read_u32(&mut pos)? as usize;
        let link_count = read_u32(&mut pos)? as usize;
        if v_count > MAX_NAVMESH_VERTICES
            || p_count > MAX_NAVMESH_POLYS
            || portal_count > MAX_NAVMESH_PORTALS
            || link_count > MAX_NAVMESH_LINKS
        {
            return Err(invalid("NavMesh binary counts exceed maximum limits"));
        }

        let mut vertices = Vec::with_capacity(v_count);
        for _ in 0..v_count {
            vertices.push(read_vec3(&mut pos)?);
        }

        let mut polys = Vec::with_capacity(p_count);
        for _ in 0..p_count {
            let nv = read_u16(&mut pos)? as usize;
            let area = read_u8(&mut pos)?;
            let flags = read_u16(&mut pos)?;
            let mut pverts = Vec::with_capacity(nv);
            for _ in 0..nv {
                let vi = read_u32(&mut pos)?;
                if vi as usize >= v_count {
                    return Err(invalid("NavMesh poly vertex index out of bounds"));
                }
                pverts.push(vi);
            }
            let mut neighbors = Vec::with_capacity(nv);
            for _ in 0..nv {
                let ni = read_u32(&mut pos)?;
                if ni != NO_NEIGHBOR && ni as usize >= p_count {
                    return Err(invalid("NavMesh poly neighbor index out of bounds"));
                }
                neighbors.push(ni);
            }
            let center = read_vec3(&mut pos)?;
            let bounds_min = read_vec3(&mut pos)?;
            let bounds_max = read_vec3(&mut pos)?;
            polys.push(NavPoly {
                vertices: pverts,
                neighbors,
                center,
                bounds_min,
                bounds_max,
                area,
                flags,
            });
        }

        let mut portals = Vec::with_capacity(portal_count);
        for _ in 0..portal_count {
            let poly_index = read_u32(&mut pos)?;
            let edge_index = read_u16(&mut pos)?;
            let left = read_vec3(&mut pos)?;
            let right = read_vec3(&mut pos)?;
            let chunk_id = read_u32(&mut pos)?;
            let target_chunk_id = read_u32(&mut pos)?;
            let target_poly_index = read_u32(&mut pos)?;
            portals.push(NavPortal {
                poly_index,
                edge_index,
                left,
                right,
                chunk_id,
                target_chunk_id,
                target_poly_index,
            });
        }

        let mut off_mesh_links = Vec::with_capacity(link_count);
        for _ in 0..link_count {
            let start = read_vec3(&mut pos)?;
            let end = read_vec3(&mut pos)?;
            let start_poly = read_u32(&mut pos)?;
            let end_poly = read_u32(&mut pos)?;
            let radius = read_f32(&mut pos)?;
            let bidirectional = read_u8(&mut pos)? != 0;
            let cost_multiplier = read_f32(&mut pos)?;
            let flags = read_u16(&mut pos)?;
            off_mesh_links.push(OffMeshLink {
                start,
                end,
                start_poly,
                end_poly,
                radius,
                bidirectional,
                cost_multiplier,
                flags,
            });
        }

        if pos != bytes.len() {
            return Err(invalid("NavMesh binary has trailing unread bytes"));
        }

        Ok(Self {
            vertices,
            polys,
            portals,
            off_mesh_links,
            cell_size,
            agent_height,
            agent_radius,
        })
    }
}

/// Stitch multiple adjacent [`NavMesh`] chunks into one unified seamless [`NavMesh`], linking
/// matching open boundary edges across chunk borders within `border_tolerance` and recording
/// [`NavPortal`] records for every cross-chunk seam edge.
pub fn stitch_navmesh_chunks(chunks: &[&NavMesh], border_tolerance: f32) -> RuntimeResult<NavMesh> {
    if chunks.is_empty() {
        return Ok(NavMesh::default());
    }
    if !border_tolerance.is_finite() || border_tolerance < 0.0 {
        return Err(invalid(
            "stitch_navmesh_chunks border_tolerance must be finite and >= 0",
        ));
    }

    let cell_size = chunks[0].cell_size;
    let agent_height = chunks[0].agent_height;
    let agent_radius = chunks[0].agent_radius;

    let mut out = NavMesh {
        vertices: Vec::new(),
        polys: Vec::new(),
        portals: Vec::new(),
        off_mesh_links: Vec::new(),
        cell_size,
        agent_height,
        agent_radius,
    };

    // Track per-poly chunk ID and collect open boundary edges for cross-chunk matching.
    let mut poly_chunk: Vec<u32> = Vec::new();
    for (ci, chunk) in chunks.iter().enumerate() {
        let v_offset = out.vertices.len() as u32;
        let p_offset = out.polys.len() as u32;
        out.vertices.extend_from_slice(&chunk.vertices);
        for p in &chunk.polys {
            let vertices = p.vertices.iter().map(|&vi| vi + v_offset).collect();
            let neighbors = p
                .neighbors
                .iter()
                .map(|&ni| {
                    if ni == NO_NEIGHBOR {
                        NO_NEIGHBOR
                    } else {
                        ni + p_offset
                    }
                })
                .collect();
            out.polys.push(NavPoly {
                vertices,
                neighbors,
                center: p.center,
                bounds_min: p.bounds_min,
                bounds_max: p.bounds_max,
                area: p.area,
                flags: p.flags,
            });
            poly_chunk.push(ci as u32);
        }
        for link in &chunk.off_mesh_links {
            let mut remapped = *link;
            remapped.start_poly += p_offset;
            remapped.end_poly += p_offset;
            out.off_mesh_links.push(remapped);
        }
    }

    // Collect open boundary edges `(poly_idx, edge_idx, chunk_id, p0, p1)`.
    struct OpenEdge {
        poly: u32,
        edge: usize,
        chunk: u32,
        a: [f32; 3],
        b: [f32; 3],
    }
    let mut open_edges = Vec::new();
    for (pi, p) in out.polys.iter().enumerate() {
        let n = p.vertices.len();
        for ei in 0..n {
            if p.neighbors[ei] == NO_NEIGHBOR {
                let a = out.vertices[p.vertices[ei] as usize];
                let b = out.vertices[p.vertices[(ei + 1) % n] as usize];
                open_edges.push(OpenEdge {
                    poly: pi as u32,
                    edge: ei,
                    chunk: poly_chunk[pi],
                    a,
                    b,
                });
            }
        }
    }

    // Deterministic spatial bucket hash on quantized edge midpoint for fast cross-chunk matching.
    let tol = border_tolerance.max(1e-4);
    let bucket_size = (tol * 4.0).max(cell_size.max(0.25));
    let mut buckets: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
    for (idx, oe) in open_edges.iter().enumerate() {
        let mx = 0.5 * (oe.a[0] + oe.b[0]);
        let my = 0.5 * (oe.a[1] + oe.b[1]);
        let bx = (mx / bucket_size).floor() as i32;
        let by = (my / bucket_size).floor() as i32;
        buckets.entry((bx, by)).or_default().push(idx);
    }

    let tol_sq = tol * tol;
    let mut matched = vec![false; open_edges.len()];

    for i in 0..open_edges.len() {
        if matched[i] {
            continue;
        }
        let ea = &open_edges[i];
        let mx = 0.5 * (ea.a[0] + ea.b[0]);
        let my = 0.5 * (ea.a[1] + ea.b[1]);
        let bx = (mx / bucket_size).floor() as i32;
        let by = (my / bucket_size).floor() as i32;

        let mut best_j: Option<(usize, f32)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(cands) = buckets.get(&(bx + dx, by + dy)) {
                    for &j in cands {
                        if j <= i || matched[j] {
                            continue;
                        }
                        let eb = &open_edges[j];
                        if eb.chunk == ea.chunk {
                            continue;
                        }
                        // Opposite orientation across shared border: ea.a ~ eb.b && ea.b ~ eb.a.
                        let d0 = dist_sq3(ea.a, eb.b);
                        let d1 = dist_sq3(ea.b, eb.a);
                        if d0 <= tol_sq && d1 <= tol_sq {
                            let score = d0 + d1;
                            if best_j.is_none_or(|(_, bs)| score < bs) {
                                best_j = Some((j, score));
                            }
                        } else if edges_overlap_on_border(ea.a, ea.b, eb.b, eb.a, tol) {
                            let score = dist_sq3(
                                [
                                    0.5 * (ea.a[0] + ea.b[0]),
                                    0.5 * (ea.a[1] + ea.b[1]),
                                    0.5 * (ea.a[2] + ea.b[2]),
                                ],
                                [
                                    0.5 * (eb.a[0] + eb.b[0]),
                                    0.5 * (eb.a[1] + eb.b[1]),
                                    0.5 * (eb.a[2] + eb.b[2]),
                                ],
                            ) + tol_sq;
                            if best_j.is_none_or(|(_, bs)| score < bs) {
                                best_j = Some((j, score));
                            }
                        }
                    }
                }
            }
        }

        if let Some((j, _)) = best_j {
            matched[i] = true;
            matched[j] = true;
            let eb = &open_edges[j];
            out.polys[ea.poly as usize].neighbors[ea.edge] = eb.poly;
            out.polys[eb.poly as usize].neighbors[eb.edge] = ea.poly;
            out.portals.push(NavPortal {
                poly_index: ea.poly,
                edge_index: ea.edge as u16,
                left: ea.b,
                right: ea.a,
                chunk_id: ea.chunk,
                target_chunk_id: eb.chunk,
                target_poly_index: eb.poly,
            });
            out.portals.push(NavPortal {
                poly_index: eb.poly,
                edge_index: eb.edge as u16,
                left: eb.b,
                right: eb.a,
                chunk_id: eb.chunk,
                target_chunk_id: ea.chunk,
                target_poly_index: ea.poly,
            });
        }
    }

    Ok(out)
}

fn edges_overlap_on_border(
    a0: [f32; 3],
    a1: [f32; 3],
    b0: [f32; 3],
    b1: [f32; 3],
    tol: f32,
) -> bool {
    let dir = [a1[0] - a0[0], a1[1] - a0[1], a1[2] - a0[2]];
    let len2 = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
    if len2 <= 1e-8 {
        return false;
    }
    let inv = 1.0 / len2;
    let project = |p: [f32; 3]| -> (f32, f32) {
        let d = [p[0] - a0[0], p[1] - a0[1], p[2] - a0[2]];
        let t = (d[0] * dir[0] + d[1] * dir[1] + d[2] * dir[2]) * inv;
        let q = [a0[0] + dir[0] * t, a0[1] + dir[1] * t, a0[2] + dir[2] * t];
        (t, dist_sq3(p, q))
    };
    let (t0, d0) = project(b0);
    let (t1, d1) = project(b1);
    let tol2 = tol * tol;
    if d0 > tol2 || d1 > tol2 {
        return false;
    }
    let lo = t0.min(t1).max(0.0);
    let hi = t0.max(t1).min(1.0);
    (hi - lo) > 0.25
}

// ============================================================================
// Simple Stupid Funnel Algorithm (2.5D XY Funnel with Preserved Z Elevation)
// ============================================================================

fn run_stupid_funnel(lefts: &[[f32; 3]], rights: &[[f32; 3]], out: &mut Vec<[f32; 3]>) {
    let n = lefts.len();
    if n == 0 {
        return;
    }
    let mut apex = lefts[0];
    let mut portal_left = lefts[0];
    let mut portal_right = rights[0];
    let mut left_idx = 0usize;
    let mut right_idx = 0usize;

    out.push(apex);

    let mut i = 1usize;
    while i < n {
        let left = lefts[i];
        let right = rights[i];

        // Update right funnel edge (in right-handed XY, moving CCW/inward has area2 >= 0).
        if tri_area2_xy(apex, portal_right, right) >= 0.0 {
            if same_xy(apex, portal_right) || tri_area2_xy(apex, portal_left, right) < 0.0 {
                portal_right = right;
                right_idx = i;
            } else {
                // Right crossed over left -> emit left corner as new apex.
                push_unique_waypoint(out, portal_left);
                apex = portal_left;
                let apex_idx = left_idx;
                portal_left = apex;
                portal_right = apex;
                left_idx = apex_idx;
                right_idx = apex_idx;
                i = apex_idx + 1;
                continue;
            }
        }

        // Update left funnel edge (in right-handed XY, moving CW/inward has area2 <= 0).
        if tri_area2_xy(apex, portal_left, left) <= 0.0 {
            if same_xy(apex, portal_left) || tri_area2_xy(apex, portal_right, left) > 0.0 {
                portal_left = left;
                left_idx = i;
            } else {
                // Left crossed over right -> emit right corner as new apex.
                push_unique_waypoint(out, portal_right);
                apex = portal_right;
                let apex_idx = right_idx;
                portal_left = apex;
                portal_right = apex;
                left_idx = apex_idx;
                right_idx = apex_idx;
                i = apex_idx + 1;
                continue;
            }
        }

        i += 1;
    }

    push_unique_waypoint(out, lefts[n - 1]);
}

#[inline]
fn push_unique_waypoint(out: &mut Vec<[f32; 3]>, p: [f32; 3]) {
    if out.last().is_none_or(|&last| dist_sq3(last, p) > 1e-8) {
        out.push(p);
    }
}

#[inline]
fn same_xy(a: [f32; 3], b: [f32; 3]) -> bool {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy <= 1e-10
}

/// Twice the signed XY area of triangle `(a, b, c)`: `> 0` if CCW (`c` is strictly LEFT of `a -> b`).
#[inline]
fn tri_area2_xy(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> f32 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

#[inline]
fn dist_sq3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

#[inline]
fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    dist_sq3(a, b).sqrt()
}

#[inline]
fn closest_point_on_segment(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    if len2 <= 1e-12 {
        return a;
    }
    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let t = ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / len2).clamp(0.0, 1.0);
    [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t]
}

#[inline]
fn interpolate_tri_z_xy(a: [f32; 3], b: [f32; 3], c: [f32; 3], x: f32, y: f32) -> Option<f32> {
    let e0x = b[0] - a[0];
    let e0y = b[1] - a[1];
    let e1x = c[0] - a[0];
    let e1y = c[1] - a[1];
    let det = e0x * e1y - e0y * e1x;
    if det.abs() <= 1e-10 {
        return None;
    }
    let px = x - a[0];
    let py = y - a[1];
    let inv = 1.0 / det;
    let u = (px * e1y - py * e1x) * inv;
    let v = (e0x * py - e0y * px) * inv;
    if u >= -1e-4 && v >= -1e-4 && u + v <= 1.0 + 1e-4 {
        let uc = u.clamp(0.0, 1.0);
        let vc = v.clamp(0.0, 1.0 - uc);
        let wc = 1.0 - uc - vc;
        Some(wc * a[2] + uc * b[2] + vc * c[2])
    } else {
        None
    }
}
