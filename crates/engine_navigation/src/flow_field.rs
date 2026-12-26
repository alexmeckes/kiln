//! Deterministic O(1) flow-field horde steering for 2D grids and 3D navigation meshes.
//!
//! Built once per quantized shared goal using a bounded indexed binary min-heap
//! (decrease-key with zero duplicate heap entries), then sampled in O(1) per agent
//! with zero `NavigationRoute` cloning and fed directly into parallel
//! [`CrowdAvoidanceSolver`] for 10,000-agent hordes.
//!
//! All transcendental math uses `libm` exclusively so `1T == NT` outputs are
//! bit-identical across runs, worker counts, and platforms.

use crate::crowd_avoidance::{
    CrowdAgent, CrowdAvoidanceConfig, CrowdAvoidanceSolver, CrowdAvoidanceWorkspace,
    PARALLEL_CROWD_AVOIDANCE_THRESHOLD,
};
use crate::grid::{GridCell, GridMap, MAX_GRID_CELLS, validate_grid};
use crate::navigation::{NavigationError, NavigationQueryProfile, PreparedNavigation};
use crate::navigation2d::{NavigationGrid2d, PreparedNavigation2d};
use crate::navmesh_bake::BakedNavMesh;
use std::cmp::Ordering;
use std::collections::BTreeSet;

const NONE_U16: u16 = u16::MAX;
const NONE_U32: u32 = u32::MAX;
const DIR_EPSILON: f32 = 1e-6;

#[inline]
fn clean_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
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

/// Bounded indexed binary min-heap supporting O(log N) decrease-key with zero
/// stale/duplicate entries.
struct IndexedMinHeap<K: Ord + Copy> {
    heap: Vec<usize>,
    pos: Vec<u32>,
    keys: Vec<K>,
}

impl<K: Ord + Copy> IndexedMinHeap<K> {
    fn new(capacity: usize, sentinel: K) -> Self {
        Self {
            heap: Vec::with_capacity(capacity.min(1024)),
            pos: vec![NONE_U32; capacity],
            keys: vec![sentinel; capacity],
        }
    }

    #[inline]
    fn push_or_decrease(&mut self, node: usize, key: K) {
        let existing_pos = self.pos[node];
        if existing_pos == NONE_U32 {
            let idx = self.heap.len();
            self.heap.push(node);
            self.pos[node] = idx as u32;
            self.keys[node] = key;
            self.sift_up(idx);
        } else if key < self.keys[node] {
            self.keys[node] = key;
            self.sift_up(existing_pos as usize);
        }
    }

    #[inline]
    fn pop(&mut self) -> Option<(usize, K)> {
        if self.heap.is_empty() {
            return None;
        }
        let root = self.heap[0];
        let root_key = self.keys[root];
        self.pos[root] = NONE_U32;
        let last = self.heap.pop().unwrap();
        if !self.heap.is_empty() {
            self.heap[0] = last;
            self.pos[last] = 0;
            self.sift_down(0);
        }
        Some((root, root_key))
    }

    #[inline]
    fn sift_up(&mut self, mut idx: usize) {
        let node = self.heap[idx];
        let key = self.keys[node];
        while idx > 0 {
            let parent_idx = (idx - 1) >> 1;
            let parent_node = self.heap[parent_idx];
            if key >= self.keys[parent_node] {
                break;
            }
            self.heap[idx] = parent_node;
            self.pos[parent_node] = idx as u32;
            idx = parent_idx;
        }
        self.heap[idx] = node;
        self.pos[node] = idx as u32;
    }

    #[inline]
    fn sift_down(&mut self, mut idx: usize) {
        let len = self.heap.len();
        let node = self.heap[idx];
        let key = self.keys[node];
        loop {
            let left = (idx << 1) + 1;
            if left >= len {
                break;
            }
            let right = left + 1;
            let mut best_child = left;
            let mut best_node = self.heap[left];
            let mut best_key = self.keys[best_node];
            if right < len {
                let right_node = self.heap[right];
                let right_key = self.keys[right_node];
                if right_key < best_key {
                    best_child = right;
                    best_node = right_node;
                    best_key = right_key;
                }
            }
            if key <= best_key {
                break;
            }
            self.heap[idx] = best_node;
            self.pos[best_node] = idx as u32;
            idx = best_child;
        }
        self.heap[idx] = node;
        self.pos[node] = idx as u32;
    }
}

/// Quantize a 2D world goal coordinate into a deterministic integer cache key.
#[inline]
pub fn quantize_goal_2d(goal: [f32; 2], step: f32) -> [i32; 2] {
    let inv = if step.is_finite() && step > 0.0 {
        1.0 / step
    } else {
        1.0
    };
    [
        libm::floorf(goal[0] * inv + 0.5).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32,
        libm::floorf(goal[1] * inv + 0.5).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32,
    ]
}

/// Quantize a 3D world goal coordinate into a deterministic integer cache key.
#[inline]
pub fn quantize_goal_3d(goal: [f32; 3], step: f32) -> [i32; 3] {
    let inv = if step.is_finite() && step > 0.0 {
        1.0 / step
    } else {
        1.0
    };
    [
        libm::floorf(goal[0] * inv + 0.5).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32,
        libm::floorf(goal[1] * inv + 0.5).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32,
        libm::floorf(goal[2] * inv + 0.5).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32,
    ]
}

#[inline]
fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    libm::sqrtf(dx * dx + dy * dy + dz * dz)
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq <= DIR_EPSILON * DIR_EPSILON {
        return [0.0, 0.0, 0.0];
    }
    let inv = 1.0 / libm::sqrtf(len_sq);
    [
        clean_zero(v[0] * inv),
        clean_zero(v[1] * inv),
        clean_zero(v[2] * inv),
    ]
}

#[inline]
fn normalize2(v: [f32; 2]) -> [f32; 2] {
    let len_sq = v[0] * v[0] + v[1] * v[1];
    if len_sq <= DIR_EPSILON * DIR_EPSILON {
        return [0.0, 0.0];
    }
    let inv = 1.0 / libm::sqrtf(len_sq);
    [clean_zero(v[0] * inv), clean_zero(v[1] * inv)]
}

/// Precomputed 2D reverse-Dijkstra flow field over a weighted [`GridMap`].
///
/// Built once per shared goal cell via an indexed binary min-heap, enabling O(1)
/// per-agent steering lookups without cloning individual routes.
#[derive(Clone, Debug, PartialEq)]
pub struct FlowField2d {
    width: u16,
    height: u16,
    goal_cell: GridCell,
    goal_world: Option<[f32; 2]>,
    quantized_key: [i32; 2],
    costs: Vec<u32>,
    next_cell: Vec<u16>,
    directions: Vec<[f32; 2]>,
}

impl FlowField2d {
    /// Build a 2D flow field over `map` targeting `goal_cell` (avoiding zero-cost
    /// terrain and `blocked` cells) using a bounded indexed binary min-heap.
    pub fn build(
        map: &GridMap,
        goal_cell: GridCell,
        blocked: &BTreeSet<GridCell>,
    ) -> Result<Self, String> {
        validate_grid(map)?;
        if !map.contains(goal_cell) {
            return Err("FlowField2d goal lies outside grid".into());
        }
        if blocked.len() > MAX_GRID_CELLS || blocked.iter().any(|c| !map.contains(*c)) {
            return Err("FlowField2d blockers must be bounded grid cells".into());
        }
        let width = usize::from(map.width);
        let height = usize::from(map.height);
        let total = width * height;
        let goal_idx = usize::from(goal_cell[1]) * width + usize::from(goal_cell[0]);

        let mut costs = vec![u32::MAX; total];
        let mut hops = vec![u32::MAX; total];
        let mut next_cell = vec![NONE_U16; total];
        let mut directions = vec![[0.0, 0.0]; total];

        if map.costs[goal_idx] == 0 || blocked.contains(&goal_cell) {
            return Ok(Self {
                width: map.width,
                height: map.height,
                goal_cell,
                goal_world: None,
                quantized_key: [i32::from(goal_cell[0]), i32::from(goal_cell[1])],
                costs,
                next_cell,
                directions,
            });
        }

        let mut is_blocked = Vec::new();
        if !blocked.is_empty() {
            is_blocked.resize(total, false);
            for &[bx, by] in blocked {
                is_blocked[usize::from(by) * width + usize::from(bx)] = true;
            }
        }

        let mut heap = IndexedMinHeap::new(total, (u32::MAX, u32::MAX, NONE_U16));
        costs[goal_idx] = 0;
        hops[goal_idx] = 0;
        heap.push_or_decrease(goal_idx, (0, 0, goal_idx as u16));

        while let Some((u, (u_cost, u_hops, _))) = heap.pop() {
            if u_cost != costs[u] || u_hops != hops[u] {
                continue;
            }
            let enter_u = u32::from(map.costs[u]);
            let next_cost = u_cost.saturating_add(enter_u);
            let next_hops = u_hops + 1;
            let ux = u % width;
            let uy = u / width;

            let neighbors = [
                uy.checked_sub(1).map(|ny| ny * width + ux),
                ux.checked_sub(1).map(|nx| uy * width + nx),
                (ux + 1 < width).then_some(uy * width + (ux + 1)),
                (uy + 1 < height).then_some((uy + 1) * width + ux),
            ];
            for v in neighbors.into_iter().flatten() {
                if map.costs[v] == 0 {
                    continue;
                }
                if !is_blocked.is_empty() && is_blocked[v] {
                    continue;
                }
                let u_u16 = u as u16;
                let better = (next_cost, next_hops, u_u16) < (costs[v], hops[v], next_cell[v]);
                if better {
                    costs[v] = next_cost;
                    hops[v] = next_hops;
                    next_cell[v] = u_u16;
                    heap.push_or_decrease(v, (next_cost, next_hops, v as u16));
                }
            }
        }

        for idx in 0..total {
            let nxt = next_cell[idx];
            if nxt == NONE_U16 {
                continue;
            }
            let nx = usize::from(nxt) % width;
            let ny = usize::from(nxt) / width;
            let x = idx % width;
            let y = idx / width;
            let dx = nx as f32 - x as f32;
            let dy = ny as f32 - y as f32;
            directions[idx] = normalize2([dx, dy]);
        }

        Ok(Self {
            width: map.width,
            height: map.height,
            goal_cell,
            goal_world: None,
            quantized_key: [i32::from(goal_cell[0]), i32::from(goal_cell[1])],
            costs,
            next_cell,
            directions,
        })
    }

    /// Build a 2D flow field over a [`PreparedNavigation2d`] grid for a quantized world goal.
    pub fn build_prepared(
        prepared: &PreparedNavigation2d,
        goal_world: [f32; 2],
        quantize_step: f32,
    ) -> Result<Self, String> {
        if !goal_world.iter().all(|v| v.is_finite()) {
            return Err("FlowField2d goal_world must be finite".into());
        }
        let quantized_key = quantize_goal_2d(goal_world, quantize_step);
        let snapped = if quantize_step.is_finite() && quantize_step > 0.0 {
            [
                quantized_key[0] as f32 * quantize_step,
                quantized_key[1] as f32 * quantize_step,
            ]
        } else {
            goal_world
        };
        let goal_cell = prepared
            .containing_cell_world(snapped)
            .or_else(|| prepared.containing_cell_world(goal_world))
            .ok_or_else(|| "FlowField2d world goal lies outside prepared grid".to_owned())?;
        let mut field = Self::build(prepared.eligible_grid(), goal_cell, &BTreeSet::new())?;
        field.goal_world = Some(snapped);
        field.quantized_key = quantized_key;
        Ok(field)
    }

    #[inline]
    pub fn width(&self) -> u16 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u16 {
        self.height
    }

    #[inline]
    pub fn goal_cell(&self) -> GridCell {
        self.goal_cell
    }

    #[inline]
    pub fn quantized_goal_key(&self) -> [i32; 2] {
        self.quantized_key
    }

    #[inline]
    fn cell_index(&self, cell: GridCell) -> Option<usize> {
        (cell[0] < self.width && cell[1] < self.height)
            .then(|| usize::from(cell[1]) * usize::from(self.width) + usize::from(cell[0]))
    }

    /// O(1) unit steering direction `[dx, dy]` for `cell`. Returns `[0.0, 0.0]`
    /// at the goal cell, out-of-bounds cells, or unreachable cells.
    #[inline]
    pub fn sample_direction(&self, cell: GridCell) -> [f32; 2] {
        self.cell_index(cell)
            .map_or([0.0, 0.0], |idx| self.directions[idx])
    }

    /// O(1) world-space unit steering direction `[dx, dy]` for `position`.
    #[inline]
    pub fn sample_direction_world(&self, position: [f32; 2], frame: &NavigationGrid2d) -> [f32; 2] {
        let cx = libm::floorf((position[0] - frame.origin[0]) / frame.cell_size[0]);
        let cy = libm::floorf((position[1] - frame.origin[1]) / frame.cell_size[1]);
        if cx < 0.0 || cy < 0.0 || cx >= f32::from(self.width) || cy >= f32::from(self.height) {
            return [0.0, 0.0];
        }
        let cell = [cx as u16, cy as u16];
        if cell == self.goal_cell {
            let goal_pt = self.goal_world.unwrap_or([
                frame.origin[0] + (f32::from(self.goal_cell[0]) + 0.5) * frame.cell_size[0],
                frame.origin[1] + (f32::from(self.goal_cell[1]) + 0.5) * frame.cell_size[1],
            ]);
            return normalize2([goal_pt[0] - position[0], goal_pt[1] - position[1]]);
        }
        self.sample_direction(cell)
    }

    /// O(1) shortest-path travel cost from `cell` to the goal, or `None` if unreachable.
    #[inline]
    pub fn sample_cost(&self, cell: GridCell) -> Option<u32> {
        let idx = self.cell_index(cell)?;
        let c = self.costs[idx];
        (c != u32::MAX).then_some(c)
    }

    /// O(1) next cell along the optimal flow toward the goal, or `None` at goal/unreachable.
    #[inline]
    pub fn next_cell(&self, cell: GridCell) -> Option<GridCell> {
        let idx = self.cell_index(cell)?;
        let nxt = self.next_cell[idx];
        (nxt != NONE_U16).then(|| [nxt % self.width, nxt / self.width])
    }

    #[inline]
    pub fn is_reachable(&self, cell: GridCell) -> bool {
        self.sample_cost(cell).is_some()
    }

    /// Populate `agent.preferred_velocity` directly in-place for a 2D horde mapped onto
    /// `CrowdAgent`'s XZ plane (`[x, 0.0, y]`), in parallel above
    /// [`PARALLEL_CROWD_AVOIDANCE_THRESHOLD`].
    pub fn steer_crowd_agents_2d(
        &self,
        frame: &NavigationGrid2d,
        agents: &mut [CrowdAgent],
        arrival_radius: f32,
    ) {
        let arrival_sq = arrival_radius.max(0.0) * arrival_radius.max(0.0);
        let goal_pt = self.goal_world.unwrap_or([
            frame.origin[0] + (f32::from(self.goal_cell[0]) + 0.5) * frame.cell_size[0],
            frame.origin[1] + (f32::from(self.goal_cell[1]) + 0.5) * frame.cell_size[1],
        ]);
        let update_one = |agent: &mut CrowdAgent| {
            let pos2 = [agent.position[0], agent.position[2]];
            let gx = goal_pt[0] - pos2[0];
            let gy = goal_pt[1] - pos2[1];
            if gx * gx + gy * gy <= arrival_sq {
                agent.preferred_velocity = [0.0, 0.0, 0.0];
                return;
            }
            let dir = self.sample_direction_world(pos2, frame);
            agent.preferred_velocity = [
                clean_zero(dir[0] * agent.max_speed),
                0.0,
                clean_zero(dir[1] * agent.max_speed),
            ];
        };
        if agents.len() < PARALLEL_CROWD_AVOIDANCE_THRESHOLD {
            for agent in agents {
                update_one(agent);
            }
        } else {
            let chunk = (agents.len() / engine_model::parallel::worker_count()).max(16);
            engine_model::parallel::for_each_chunk_mut(agents, chunk, |_, slice| {
                for agent in slice {
                    update_one(agent);
                }
            });
        }
    }

    /// Steer a 2D horde via O(1) flow-field lookups and solve parallel ORCA avoidance
    /// in a single zero-route-clone pass.
    pub fn step_horde_2d(
        &self,
        frame: &NavigationGrid2d,
        agents: &mut [CrowdAgent],
        arrival_radius: f32,
        config: &CrowdAvoidanceConfig,
        workspace: &mut CrowdAvoidanceWorkspace,
        out_velocities: &mut Vec<[f32; 3]>,
    ) -> Result<(), String> {
        self.steer_crowd_agents_2d(frame, agents, arrival_radius);
        CrowdAvoidanceSolver::step_into(agents, config, workspace, out_velocities)
    }
}

/// Precomputed 3D reverse-Dijkstra flow field over navigation mesh regions.
///
/// Built once per quantized shared goal using a bounded indexed binary min-heap,
/// enabling O(1) per-agent steering lookups that feed straight into parallel
/// [`CrowdAvoidanceSolver`] with zero per-agent `NavigationRoute` cloning.
#[derive(Clone, Debug, PartialEq)]
pub struct FlowField3d {
    goal_region: usize,
    goal_point: [f32; 3],
    quantized_key: [i32; 3],
    costs: Vec<f32>,
    next_region: Vec<u32>,
    steering_target: Vec<[f32; 3]>,
    directions: Vec<[f32; 3]>,
}

impl FlowField3d {
    /// Build a 3D flow field over `mesh` for a quantized shared `goal`.
    /// Returns `None` if `mesh` has no regions or `goal` cannot snap to a region.
    pub fn build_baked(mesh: &BakedNavMesh, goal: [f32; 3], quantize_step: f32) -> Option<Self> {
        if mesh.regions.is_empty() || !goal.iter().all(|v| v.is_finite()) {
            return None;
        }
        let quantized_key = quantize_goal_3d(goal, quantize_step);
        let snapped_query = if quantize_step.is_finite() && quantize_step > 0.0 {
            [
                quantized_key[0] as f32 * quantize_step,
                quantized_key[1] as f32 * quantize_step,
                quantized_key[2] as f32 * quantize_step,
            ]
        } else {
            goal
        };
        let (goal_region, goal_point) = mesh
            .snap_point_to_region_public(snapped_query)
            .or_else(|| mesh.snap_point_to_region_public(goal))?;

        let n = mesh.regions.len();
        // Build compact CSR adjacency over regions (portals are bidirectional).
        let mut counts = vec![0u32; n];
        for portal in &mesh.portals {
            counts[portal.region_a] += 1;
            counts[portal.region_b] += 1;
        }
        let mut offsets = Vec::with_capacity(n + 1);
        let mut acc = 0u32;
        offsets.push(0);
        for &c in &counts {
            acc += c;
            offsets.push(acc);
        }
        let mut cursors = offsets[..n].to_vec();
        let mut edges = vec![(0usize, [0.0f32; 3], 0.0f32); acc as usize];
        for portal in &mesh.portals {
            let mid = [
                clean_zero(
                    (portal.edge_a[0][0]
                        + portal.edge_a[1][0]
                        + portal.edge_b[0][0]
                        + portal.edge_b[1][0])
                        * 0.25,
                ),
                clean_zero(
                    (portal.edge_a[0][1]
                        + portal.edge_a[1][1]
                        + portal.edge_b[0][1]
                        + portal.edge_b[1][1])
                        * 0.25,
                ),
                clean_zero(
                    (portal.edge_a[0][2]
                        + portal.edge_a[1][2]
                        + portal.edge_b[0][2]
                        + portal.edge_b[1][2])
                        * 0.25,
                ),
            ];
            let sa = cursors[portal.region_a] as usize;
            edges[sa] = (portal.region_b, mid, portal.step_delta);
            cursors[portal.region_a] += 1;
            let sb = cursors[portal.region_b] as usize;
            edges[sb] = (portal.region_a, mid, portal.step_delta);
            cursors[portal.region_b] += 1;
        }

        let mut costs = vec![f32::INFINITY; n];
        let mut hops = vec![u32::MAX; n];
        let mut next_region = vec![NONE_U32; n];
        let mut steering_target = vec![[0.0f32; 3]; n];
        let mut heap = IndexedMinHeap::new(n, (OrderedF32(f32::INFINITY), u32::MAX, usize::MAX));

        costs[goal_region] = 0.0;
        hops[goal_region] = 0;
        steering_target[goal_region] = goal_point;
        heap.push_or_decrease(goal_region, (OrderedF32(0.0), 0, goal_region));

        while let Some((r, (OrderedF32(r_cost), r_hops, _))) = heap.pop() {
            if r_cost.total_cmp(&costs[r]).is_ne() || r_hops != hops[r] {
                continue;
            }
            let r_target = steering_target[r];
            let start = offsets[r] as usize;
            let end = offsets[r + 1] as usize;
            for &(nb, mid, step_delta) in &edges[start..end] {
                let cand_cost = r_cost + dist3(mid, r_target) + step_delta;
                let cand_hops = r_hops + 1;
                let r_u32 = r as u32;
                let better = (OrderedF32(cand_cost), cand_hops, r_u32)
                    < (OrderedF32(costs[nb]), hops[nb], next_region[nb]);
                if better {
                    costs[nb] = cand_cost;
                    hops[nb] = cand_hops;
                    next_region[nb] = r_u32;
                    steering_target[nb] = mid;
                    heap.push_or_decrease(nb, (OrderedF32(cand_cost), cand_hops, nb));
                }
            }
        }

        let mut directions = vec![[0.0f32; 3]; n];
        for r in 0..n {
            if !costs[r].is_finite() {
                continue;
            }
            let c = mesh.regions[r].centroid;
            let t = steering_target[r];
            directions[r] = normalize3([t[0] - c[0], t[1] - c[1], t[2] - c[2]]);
        }

        Some(Self {
            goal_region,
            goal_point,
            quantized_key,
            costs,
            next_region,
            steering_target,
            directions,
        })
    }

    /// Build a 3D flow field over a [`PreparedNavigation`] mesh for a quantized shared `goal`.
    pub fn build_prepared(
        prepared: &PreparedNavigation,
        goal: [f32; 3],
        profile: &NavigationQueryProfile,
        max_projection_distance: f32,
        excluded_regions: &BTreeSet<String>,
        quantize_step: f32,
    ) -> Result<Option<Self>, NavigationError> {
        let quantized_key = quantize_goal_3d(goal, quantize_step);
        let snapped_query = if quantize_step.is_finite() && quantize_step > 0.0 {
            [
                quantized_key[0] as f32 * quantize_step,
                quantized_key[1] as f32 * quantize_step,
                quantized_key[2] as f32 * quantize_step,
            ]
        } else {
            goal
        };
        let proj_report = prepared.project(
            profile,
            snapped_query,
            max_projection_distance,
            excluded_regions,
        )?;
        let Some(proj) = proj_report.projection else {
            return Ok(None);
        };
        let bake = prepared.bake();
        let region_ids: Vec<&String> = bake.regions.keys().collect();
        let n = region_ids.len();
        let goal_region = region_ids
            .binary_search(&&proj.region)
            .expect("Projected region exists in bake");

        let mut eligible = vec![false; n];
        let mut centroids = vec![[0.0f32; 3]; n];
        for (idx, id) in region_ids.iter().enumerate() {
            let r = &bake.regions[*id];
            eligible[idx] = !excluded_regions.contains(*id)
                && profile.radius <= r.clearance.radius
                && profile.height <= r.clearance.height
                && r.slope_degrees <= profile.max_slope_degrees;
            let inv = 1.0 / (r.vertices.len().max(1) as f32);
            let mut sum = [0.0f32; 3];
            for v in &r.vertices {
                sum[0] += v[0];
                sum[1] += v[1];
                sum[2] += v[2];
            }
            centroids[idx] = [
                clean_zero(sum[0] * inv),
                clean_zero(sum[1] * inv),
                clean_zero(sum[2] * inv),
            ];
        }

        // Reverse adjacency: edges stored per destination region `to` -> list of `(from, portal_mid)`.
        let mut rev_edges: Vec<Vec<(usize, [f32; 3])>> = vec![Vec::new(); n];
        for portal in bake.portals.values() {
            let from_idx = region_ids.binary_search(&&portal.from).unwrap();
            let to_idx = region_ids.binary_search(&&portal.to).unwrap();
            if !eligible[from_idx] || !eligible[to_idx] {
                continue;
            }
            let mid = [
                clean_zero((portal.endpoints[0][0] + portal.endpoints[1][0]) * 0.5),
                clean_zero((portal.endpoints[0][1] + portal.endpoints[1][1]) * 0.5),
                clean_zero((portal.endpoints[0][2] + portal.endpoints[1][2]) * 0.5),
            ];
            rev_edges[to_idx].push((from_idx, mid));
            if portal.bidirectional {
                rev_edges[from_idx].push((to_idx, mid));
            }
        }

        let mut costs = vec![f32::INFINITY; n];
        let mut hops = vec![u32::MAX; n];
        let mut next_region = vec![NONE_U32; n];
        let mut steering_target = vec![[0.0f32; 3]; n];
        let mut heap = IndexedMinHeap::new(n, (OrderedF32(f32::INFINITY), u32::MAX, usize::MAX));

        costs[goal_region] = 0.0;
        hops[goal_region] = 0;
        steering_target[goal_region] = proj.point;
        heap.push_or_decrease(goal_region, (OrderedF32(0.0), 0, goal_region));

        while let Some((r, (OrderedF32(r_cost), r_hops, _))) = heap.pop() {
            if r_cost.total_cmp(&costs[r]).is_ne() || r_hops != hops[r] {
                continue;
            }
            let r_target = steering_target[r];
            for &(from_idx, mid) in &rev_edges[r] {
                let cand_cost = r_cost + dist3(mid, r_target);
                let cand_hops = r_hops + 1;
                let r_u32 = r as u32;
                let better = (OrderedF32(cand_cost), cand_hops, r_u32)
                    < (
                        OrderedF32(costs[from_idx]),
                        hops[from_idx],
                        next_region[from_idx],
                    );
                if better {
                    costs[from_idx] = cand_cost;
                    hops[from_idx] = cand_hops;
                    next_region[from_idx] = r_u32;
                    steering_target[from_idx] = mid;
                    heap.push_or_decrease(from_idx, (OrderedF32(cand_cost), cand_hops, from_idx));
                }
            }
        }

        let mut directions = vec![[0.0f32; 3]; n];
        for r in 0..n {
            if !costs[r].is_finite() {
                continue;
            }
            let c = centroids[r];
            let t = steering_target[r];
            directions[r] = normalize3([t[0] - c[0], t[1] - c[1], t[2] - c[2]]);
        }

        Ok(Some(Self {
            goal_region,
            goal_point: proj.point,
            quantized_key,
            costs,
            next_region,
            steering_target,
            directions,
        }))
    }

    #[inline]
    pub fn region_count(&self) -> usize {
        self.costs.len()
    }

    #[inline]
    pub fn goal_region(&self) -> usize {
        self.goal_region
    }

    #[inline]
    pub fn goal_point(&self) -> [f32; 3] {
        self.goal_point
    }

    #[inline]
    pub fn quantized_goal_key(&self) -> [i32; 3] {
        self.quantized_key
    }

    /// O(1) precomputed unit steering direction for `region_idx`.
    /// Returns `[0.0, 0.0, 0.0]` if `region_idx` is out of bounds or unreachable.
    #[inline]
    pub fn sample_direction(&self, region_idx: usize) -> [f32; 3] {
        self.directions
            .get(region_idx)
            .copied()
            .unwrap_or([0.0, 0.0, 0.0])
    }

    /// O(1) unit steering direction from an exact agent `position` in `region_idx`
    /// straight toward that region's exit portal midpoint (or exact goal point).
    #[inline]
    pub fn sample_direction_from_position(
        &self,
        region_idx: usize,
        position: [f32; 3],
    ) -> [f32; 3] {
        let Some(&cost) = self.costs.get(region_idx) else {
            return [0.0, 0.0, 0.0];
        };
        if !cost.is_finite() {
            return [0.0, 0.0, 0.0];
        }
        let target = self.steering_target[region_idx];
        normalize3([
            target[0] - position[0],
            target[1] - position[1],
            target[2] - position[2],
        ])
    }

    /// O(1) steering target point (exit portal midpoint or exact goal point) for `region_idx`.
    #[inline]
    pub fn sample_target(&self, region_idx: usize) -> Option<[f32; 3]> {
        let cost = *self.costs.get(region_idx)?;
        cost.is_finite().then(|| self.steering_target[region_idx])
    }

    /// O(1) reverse-Dijkstra cost from `region_idx` to the goal, or `None` if unreachable.
    #[inline]
    pub fn sample_cost(&self, region_idx: usize) -> Option<f32> {
        let cost = *self.costs.get(region_idx)?;
        cost.is_finite().then_some(cost)
    }

    /// O(1) successor region index along the optimal flow, or `None` at goal/unreachable.
    #[inline]
    pub fn next_region(&self, region_idx: usize) -> Option<usize> {
        let nxt = *self.next_region.get(region_idx)?;
        (nxt != NONE_U32).then_some(nxt as usize)
    }

    #[inline]
    pub fn is_reachable(&self, region_idx: usize) -> bool {
        self.sample_cost(region_idx).is_some()
    }

    /// Populate `agent.preferred_velocity` directly in-place using O(1) flow-field
    /// lookups for every agent, in parallel above [`PARALLEL_CROWD_AVOIDANCE_THRESHOLD`].
    /// `agent_regions` must have the same length as `agents`.
    pub fn steer_crowd_agents(
        &self,
        agent_regions: &[usize],
        agents: &mut [CrowdAgent],
        arrival_radius: f32,
    ) {
        debug_assert_eq!(agent_regions.len(), agents.len());
        let len = agents.len().min(agent_regions.len());
        let agents = &mut agents[..len];
        let regions = &agent_regions[..len];
        let arrival_sq = arrival_radius.max(0.0) * arrival_radius.max(0.0);
        let goal_pt = self.goal_point;
        let goal_reg = self.goal_region;

        let update_one = |agent: &mut CrowdAgent, region_idx: usize| {
            if region_idx == goal_reg {
                let dx = goal_pt[0] - agent.position[0];
                let dy = goal_pt[1] - agent.position[1];
                let dz = goal_pt[2] - agent.position[2];
                if dx * dx + dy * dy + dz * dz <= arrival_sq {
                    agent.preferred_velocity = [0.0, 0.0, 0.0];
                    return;
                }
            }
            let dir = self.sample_direction_from_position(region_idx, agent.position);
            agent.preferred_velocity = [
                clean_zero(dir[0] * agent.max_speed),
                clean_zero(dir[1] * agent.max_speed),
                clean_zero(dir[2] * agent.max_speed),
            ];
        };

        if len < PARALLEL_CROWD_AVOIDANCE_THRESHOLD {
            for (agent, &reg) in agents.iter_mut().zip(regions.iter()) {
                update_one(agent, reg);
            }
        } else {
            let chunk = (len / engine_model::parallel::worker_count()).max(16);
            engine_model::parallel::for_each_chunk_mut(agents, chunk, |start, slice| {
                for (offset, agent) in slice.iter_mut().enumerate() {
                    update_one(agent, regions[start + offset]);
                }
            });
        }
    }

    /// Steer a 3D horde via O(1) flow-field lookups and execute parallel ORCA local
    /// avoidance in a single zero-route-clone pass (`1T == NT` bit-exact).
    pub fn step_horde(
        &self,
        agent_regions: &[usize],
        agents: &mut [CrowdAgent],
        arrival_radius: f32,
        config: &CrowdAvoidanceConfig,
        workspace: &mut CrowdAvoidanceWorkspace,
        out_velocities: &mut Vec<[f32; 3]>,
    ) -> Result<(), String> {
        if agent_regions.len() != agents.len() {
            return Err(
                "FlowField3d::step_horde requires agent_regions.len() == agents.len()".into(),
            );
        }
        self.steer_crowd_agents(agent_regions, agents, arrival_radius);
        CrowdAvoidanceSolver::step_into(agents, config, workspace, out_velocities)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation::{
        NavigationClearance, NavigationMesh, NavigationPortal, NavigationRegion,
    };
    use crate::navmesh_bake::{NavMeshBakeConfig, bake_navmesh_from_triangles};
    use std::collections::BTreeMap;

    #[test]
    fn flow_field_2d_guides_1024_horde_agents_deterministically_with_o1_lookup() {
        let width = 64u16;
        let height = 64u16;
        let mut costs = vec![10u16; usize::from(width) * usize::from(height)];
        // Dividing wall at x = 32 with a doorway at y = 28..=36.
        for y in 0..usize::from(height) {
            if !(28..=36).contains(&y) {
                costs[y * usize::from(width) + 32] = 0;
            }
        }
        let map = GridMap {
            width,
            height,
            costs,
        };
        let frame = NavigationGrid2d {
            origin: [0.0, 0.0],
            cell_size: [1.0, 1.0],
        };
        let field = FlowField2d::build(&map, [56, 32], &BTreeSet::new()).unwrap();
        assert_eq!(field.sample_cost([56, 32]), Some(0));
        assert_eq!(field.sample_cost([32, 0]), None); // wall cell
        assert!(field.sample_cost([4, 4]).is_some());

        // Verify flow field cost matches A* shortest_path cost on sampled cells.
        for start in [[4, 4], [10, 50], [31, 10], [50, 50]] {
            let path = map
                .shortest_path(start, [56, 32], &BTreeSet::new(), u32::MAX)
                .unwrap()
                .unwrap();
            assert_eq!(field.sample_cost(start), Some(path.cost));
        }

        // Spawn 1,024 horde agents on the west side of the wall and step through CrowdAvoidanceSolver.
        let count = 1024usize;
        let mut agents: Vec<CrowdAgent> = (0..count)
            .map(|i| {
                let gx = (i % 24) as f32 + 2.5;
                let gy = (i / 24) as f32 + 6.5;
                CrowdAgent {
                    id: (i as u64) + 1,
                    position: [gx, 0.0, gy],
                    velocity: [0.0, 0.0, 0.0],
                    preferred_velocity: [0.0, 0.0, 0.0],
                    radius: 0.3,
                    max_speed: 4.0,
                    height: 1.8,
                }
            })
            .collect();

        // Build a permuted copy to prove 1T == NT & permutation bit-exactness.
        let mut permuted = agents.clone();
        permuted.reverse();

        let config = CrowdAvoidanceConfig {
            neighbor_dist: 3.0,
            max_neighbors: 8,
            time_horizon: 1.5,
            layer_tolerance: 0.5,
            dt: 1.0 / 60.0,
        };
        let mut ws_a = CrowdAvoidanceWorkspace::new();
        let mut ws_b = CrowdAvoidanceWorkspace::new();
        let mut vel_a = Vec::new();
        let mut vel_b = Vec::new();

        // Also compare parallel steer against single-threaded sequential steer.
        let mut seq_agents = agents.clone();
        for a in &mut seq_agents {
            let dir = field.sample_direction_world([a.position[0], a.position[2]], &frame);
            a.preferred_velocity = [
                clean_zero(dir[0] * a.max_speed),
                0.0,
                clean_zero(dir[1] * a.max_speed),
            ];
        }
        field.steer_crowd_agents_2d(&frame, &mut agents, 0.25);
        for (par, seq) in agents.iter().zip(&seq_agents) {
            assert_eq!(
                par.preferred_velocity.map(f32::to_bits),
                seq.preferred_velocity.map(f32::to_bits),
                "FlowField2d parallel steering diverged from sequential for agent {}",
                par.id
            );
        }

        let initial_avg_dist: f32 = agents
            .iter()
            .map(|a| dist3(a.position, [56.5, 0.0, 32.5]))
            .sum::<f32>()
            / count as f32;

        for _ in 0..20 {
            field
                .step_horde_2d(&frame, &mut agents, 0.25, &config, &mut ws_a, &mut vel_a)
                .unwrap();
            field
                .step_horde_2d(&frame, &mut permuted, 0.25, &config, &mut ws_b, &mut vel_b)
                .unwrap();
            for (a, v) in agents.iter_mut().zip(&vel_a) {
                a.velocity = *v;
                a.position[0] += v[0] * config.dt;
                a.position[2] += v[2] * config.dt;
            }
            for (b, v) in permuted.iter_mut().zip(&vel_b) {
                b.velocity = *v;
                b.position[0] += v[0] * config.dt;
                b.position[2] += v[2] * config.dt;
            }
        }

        // Bit-exact match between canonical and reversed input order after 20 horde ticks.
        let mut by_id_a: Vec<(u64, [u32; 3], [u32; 3])> = agents
            .iter()
            .map(|a| {
                (
                    a.id,
                    a.position.map(f32::to_bits),
                    a.velocity.map(f32::to_bits),
                )
            })
            .collect();
        let mut by_id_b: Vec<(u64, [u32; 3], [u32; 3])> = permuted
            .iter()
            .map(|a| {
                (
                    a.id,
                    a.position.map(f32::to_bits),
                    a.velocity.map(f32::to_bits),
                )
            })
            .collect();
        by_id_a.sort_unstable_by_key(|e| e.0);
        by_id_b.sort_unstable_by_key(|e| e.0);
        assert_eq!(
            by_id_a, by_id_b,
            "FlowField2d horde diverged under permutation"
        );

        let final_avg_dist: f32 = agents
            .iter()
            .map(|a| dist3(a.position, [56.5, 0.0, 32.5]))
            .sum::<f32>()
            / count as f32;
        assert!(
            final_avg_dist < initial_avg_dist - 0.5,
            "expected 1024-agent 2D horde to advance toward goal ({initial_avg_dist} -> {final_avg_dist})"
        );
    }

    #[test]
    fn flow_field_3d_guides_1024_horde_agents_on_baked_and_prepared_meshes_bit_exact() {
        // 1) Multi-region BakedNavMesh from a large floor with a pillar hole.
        let mut triangles: Vec<[[f32; 3]; 3]> = Vec::new();
        let tile = 8.0_f32;
        for gz in 0..8usize {
            for gx in 0..8usize {
                if (gx == 3 || gx == 4) && (gz == 3 || gz == 4) {
                    continue; // central obstacle cutout
                }
                let x0 = gx as f32 * tile;
                let z0 = gz as f32 * tile;
                let x1 = x0 + tile;
                let z1 = z0 + tile;
                triangles.push([[x0, 0.0, z0], [x0, 0.0, z1], [x1, 0.0, z1]]);
                triangles.push([[x0, 0.0, z0], [x1, 0.0, z1], [x1, 0.0, z0]]);
            }
        }
        let baked = bake_navmesh_from_triangles(&triangles, &NavMeshBakeConfig::default()).unwrap();
        assert!(baked.regions.len() >= 4);

        let goal = [60.0, 0.0, 60.0];
        let flow = FlowField3d::build_baked(&baked, goal, 0.5).unwrap();
        assert_eq!(flow.quantized_goal_key(), quantize_goal_3d(goal, 0.5));
        assert!(flow.is_reachable(flow.goal_region()));

        // Spawn 1,024 horde agents across reachable regions and steer directly into ORCA.
        let count = 1024usize;
        let mut agents = Vec::with_capacity(count);
        let mut regions = Vec::with_capacity(count);
        for i in 0..count {
            let gx = (i % 16) as f32 * 1.2 + 2.0;
            let gz = (i / 16) as f32 * 0.9 + 2.0;
            let pos = [gx, 0.0, gz];
            let (reg_idx, snapped) = baked.snap_point_to_region_index(pos).unwrap();
            assert!(flow.is_reachable(reg_idx));
            regions.push(reg_idx);
            agents.push(CrowdAgent {
                id: (i as u64) + 100,
                position: snapped,
                velocity: [0.0, 0.0, 0.0],
                preferred_velocity: [0.0, 0.0, 0.0],
                radius: 0.25,
                max_speed: 4.5,
                height: 1.8,
            });
        }

        // Verify parallel steer matches sequential bit-for-bit.
        let mut seq_agents = agents.clone();
        for (a, &r) in seq_agents.iter_mut().zip(&regions) {
            let d = flow.sample_direction_from_position(r, a.position);
            a.preferred_velocity = [
                clean_zero(d[0] * a.max_speed),
                clean_zero(d[1] * a.max_speed),
                clean_zero(d[2] * a.max_speed),
            ];
        }
        flow.steer_crowd_agents(&regions, &mut agents, 0.25);
        for (par, seq) in agents.iter().zip(&seq_agents) {
            assert_eq!(
                par.preferred_velocity.map(f32::to_bits),
                seq.preferred_velocity.map(f32::to_bits)
            );
        }

        let mut agents_perm = agents.clone();
        let mut regions_perm = regions.clone();
        agents_perm.reverse();
        regions_perm.reverse();

        let config = CrowdAvoidanceConfig {
            neighbor_dist: 2.5,
            max_neighbors: 8,
            time_horizon: 1.5,
            layer_tolerance: 0.5,
            dt: 1.0 / 60.0,
        };
        let mut ws_a = CrowdAvoidanceWorkspace::new();
        let mut ws_b = CrowdAvoidanceWorkspace::new();
        let mut vel_a = Vec::new();
        let mut vel_b = Vec::new();

        let initial_avg_dist: f32 = agents
            .iter()
            .map(|a| dist3(a.position, flow.goal_point()))
            .sum::<f32>()
            / count as f32;

        for _ in 0..25 {
            flow.step_horde(&regions, &mut agents, 0.25, &config, &mut ws_a, &mut vel_a)
                .unwrap();
            flow.step_horde(
                &regions_perm,
                &mut agents_perm,
                0.25,
                &config,
                &mut ws_b,
                &mut vel_b,
            )
            .unwrap();
            for ((a, v), r) in agents.iter_mut().zip(&vel_a).zip(regions.iter_mut()) {
                a.velocity = *v;
                a.position[0] += v[0] * config.dt;
                a.position[1] += v[1] * config.dt;
                a.position[2] += v[2] * config.dt;
                if let Some((next_r, _)) = baked.snap_point_to_region_index(a.position) {
                    *r = next_r;
                }
            }
            for ((b, v), r) in agents_perm
                .iter_mut()
                .zip(&vel_b)
                .zip(regions_perm.iter_mut())
            {
                b.velocity = *v;
                b.position[0] += v[0] * config.dt;
                b.position[1] += v[1] * config.dt;
                b.position[2] += v[2] * config.dt;
                if let Some((next_r, _)) = baked.snap_point_to_region_index(b.position) {
                    *r = next_r;
                }
            }
        }

        let mut out_a: Vec<(u64, [u32; 3], [u32; 3])> = agents
            .iter()
            .map(|a| {
                (
                    a.id,
                    a.position.map(f32::to_bits),
                    a.velocity.map(f32::to_bits),
                )
            })
            .collect();
        let mut out_b: Vec<(u64, [u32; 3], [u32; 3])> = agents_perm
            .iter()
            .map(|a| {
                (
                    a.id,
                    a.position.map(f32::to_bits),
                    a.velocity.map(f32::to_bits),
                )
            })
            .collect();
        out_a.sort_unstable_by_key(|e| e.0);
        out_b.sort_unstable_by_key(|e| e.0);
        assert_eq!(
            out_a, out_b,
            "FlowField3d 1024-agent horde diverged under permutation"
        );

        let final_avg_dist: f32 = agents
            .iter()
            .map(|a| dist3(a.position, flow.goal_point()))
            .sum::<f32>()
            / count as f32;
        assert!(
            final_avg_dist < initial_avg_dist - 0.5,
            "expected 1024-agent 3D horde to advance toward goal ({initial_avg_dist} -> {final_avg_dist})"
        );

        // 2) PreparedNavigation flow field consistency check.
        let id = |n: usize| format!("ff300000-0000-4000-8000-{n:012x}");
        let clearance = NavigationClearance {
            radius: 0.5,
            height: 2.0,
        };
        let mut mesh = NavigationMesh {
            regions: BTreeMap::new(),
            portals: BTreeMap::new(),
            links: BTreeMap::new(),
        };
        for i in 0..8usize {
            let x = i as f32 * 2.0;
            mesh.regions.insert(
                id(i),
                NavigationRegion {
                    vertices: vec![[x, 0., 0.], [x, 0., 2.], [x + 2., 0., 2.], [x + 2., 0., 0.]],
                    clearance,
                },
            );
            if i > 0 {
                mesh.portals.insert(
                    id(100 + i),
                    NavigationPortal {
                        from: id(i - 1),
                        to: id(i),
                        endpoints: [[x, 0., 0.], [x, 0., 2.]],
                        bidirectional: true,
                    },
                );
            }
        }
        let prepared = PreparedNavigation::from_mesh(&mesh).unwrap();
        let profile = NavigationQueryProfile {
            radius: 0.4,
            height: 1.8,
            max_slope_degrees: 30.0,
        };
        let prep_flow = FlowField3d::build_prepared(
            &prepared,
            [15.0, 0.0, 1.0],
            &profile,
            1.0,
            &BTreeSet::new(),
            0.25,
        )
        .unwrap()
        .unwrap();
        assert_eq!(prep_flow.region_count(), 8);
        assert_eq!(prep_flow.goal_region(), 7);
        for r in 0..7usize {
            assert_eq!(prep_flow.next_region(r), Some(r + 1));
            assert!(prep_flow.sample_direction(r)[0] > 0.99);
        }
    }
}
