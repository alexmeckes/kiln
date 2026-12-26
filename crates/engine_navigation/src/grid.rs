//! Bounded four-neighbor navigation and symmetric grid line of sight.
//! A zero terrain cost is impassable; entering any other cell pays its integer cost.
use engine_core::Component;
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

pub const GRID_MAP: &str = "engine.grid_map@1";
pub const GRID_OCCUPANT: &str = "engine.grid_occupant@1";
pub type GridCell = [u16; 2];
pub const MAX_GRID_CELLS: usize = 16_384;
const NO_PREDECESSOR: u16 = u16::MAX;

#[derive(Default)]
struct GridSearchScratch {
    epoch: u32,
    seen_epoch: Vec<u32>,
    g_costs: Vec<u32>,
    previous: Vec<u16>,
    blocked_epoch: u32,
    blocked_stamp: Vec<u32>,
    open_astar: BinaryHeap<Reverse<(u32, u32, u16)>>,
    open_dijkstra: BinaryHeap<Reverse<(u32, u16)>>,
}

impl GridSearchScratch {
    fn prepare(&mut self, len: usize) -> u32 {
        if self.epoch == u32::MAX {
            self.seen_epoch.fill(0);
            self.epoch = 1;
        } else {
            self.epoch += 1;
        }
        if self.seen_epoch.len() < len {
            self.seen_epoch.resize(len, 0);
            self.g_costs.resize(len, u32::MAX);
            self.previous.resize(len, NO_PREDECESSOR);
        }
        self.open_astar.clear();
        self.open_dijkstra.clear();
        self.epoch
    }

    fn prepare_blocked(&mut self, len: usize, width: usize, blocked: &BTreeSet<GridCell>) -> u32 {
        if self.blocked_epoch == u32::MAX {
            self.blocked_stamp.fill(0);
            self.blocked_epoch = 1;
        } else {
            self.blocked_epoch += 1;
        }
        if self.blocked_stamp.len() < len {
            self.blocked_stamp.resize(len, 0);
        }
        let stamp = self.blocked_epoch;
        for &[bx, by] in blocked {
            self.blocked_stamp[usize::from(by) * width + usize::from(bx)] = stamp;
        }
        stamp
    }

    fn cap(&mut self) {
        self.open_astar.clear();
        self.open_dijkstra.clear();
        if self.open_astar.capacity() > MAX_GRID_CELLS * 2 {
            self.open_astar.shrink_to(MAX_GRID_CELLS * 2);
        }
        if self.open_dijkstra.capacity() > MAX_GRID_CELLS * 2 {
            self.open_dijkstra.shrink_to(MAX_GRID_CELLS * 2);
        }
    }
}

thread_local! {
    static GRID_SEARCH_SCRATCH: RefCell<GridSearchScratch> =
        RefCell::new(GridSearchScratch::default());
}

fn with_grid_search_scratch<R>(f: impl FnOnce(&mut GridSearchScratch) -> R) -> R {
    let mut scratch = GRID_SEARCH_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.cap();
    let _ = GRID_SEARCH_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

/// Shared full JSON Schema for registered discovery and guarded authoring.
/// Exact dimensions×costs length and total cell capacity remain typed validation.
pub fn grid_map_schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false,
        "required":["width","height","costs"],
        "description":"Bounded four-neighbor weighted grid. Zero terrain cost blocks travel/sight. Row-major costs length must equal width*height, with at most 16384 cells.",
        "properties":{
            "width":{"type":"integer", "minimum":1, "maximum":256},
            "height":{"type":"integer", "minimum":1, "maximum":256},
            "costs":{"type":"array", "minItems":1, "maxItems":MAX_GRID_CELLS,
                "items":{"type":"integer", "minimum":0, "maximum":1000}}
        }
    })
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GridMap {
    pub width: u16,
    pub height: u16,
    pub costs: Vec<u16>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GridOccupant {
    pub map: String,
    pub cell: GridCell,
    pub blocking: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GridPath {
    /// Includes start and goal. Start itself has zero travel cost.
    pub cells: Vec<GridCell>,
    pub cost: u32,
}

pub fn validate_grid(map: &GridMap) -> Result<(), String> {
    let cells = usize::from(map.width) * usize::from(map.height);
    if map.width == 0
        || map.height == 0
        || map.width > 256
        || map.height > 256
        || cells > MAX_GRID_CELLS
        || map.costs.len() != cells
        || map.costs.iter().any(|cost| *cost > 1000)
    {
        return Err("Grid needs dimensions 1..256, at most 16384 cells, and one terrain cost 0..1000 per cell".into());
    }
    Ok(())
}
pub fn validate_occupant(occupant: &GridOccupant) -> Result<(), String> {
    if !uuid::Uuid::parse_str(&occupant.map)
        .is_ok_and(|id| id.hyphenated().to_string() == occupant.map)
    {
        return Err("Grid occupant map must be a canonical entity UUID".into());
    }
    Ok(())
}
impl GridMap {
    pub fn contains(&self, cell: GridCell) -> bool {
        cell[0] < self.width && cell[1] < self.height
    }
    pub fn cost(&self, cell: GridCell) -> Option<u16> {
        self.contains(cell)
            .then(|| {
                self.costs
                    .get(usize::from(cell[1]) * usize::from(self.width) + usize::from(cell[0]))
                    .copied()
            })
            .flatten()
    }
    pub fn walkable(&self, cell: GridCell) -> bool {
        self.cost(cell).is_some_and(|cost| cost > 0)
    }
    pub fn distance(a: GridCell, b: GridCell) -> u32 {
        u32::from(a[0].abs_diff(b[0])) + u32::from(a[1].abs_diff(b[1]))
    }
    fn index(&self, cell: GridCell) -> usize {
        usize::from(cell[1]) * usize::from(self.width) + usize::from(cell[0])
    }
    fn cell(&self, index: usize) -> GridCell {
        [
            (index % usize::from(self.width)) as u16,
            (index / usize::from(self.width)) as u16,
        ]
    }
    fn check_query(&self, start: GridCell, blocked: &BTreeSet<GridCell>) -> Result<(), String> {
        validate_grid(self)?;
        if !self.contains(start)
            || blocked.len() > MAX_GRID_CELLS
            || blocked.iter().any(|cell| !self.contains(*cell))
        {
            return Err("Navigation start and dynamic blockers must be bounded grid cells".into());
        }
        Ok(())
    }
    #[inline]
    fn min_positive_cost(&self) -> u32 {
        let mut min_c = u16::MAX;
        for &c in &self.costs {
            if c == 1 {
                return 1;
            }
            if c > 0 && c < min_c {
                min_c = c;
            }
        }
        if min_c == u16::MAX {
            1
        } else {
            u32::from(min_c)
        }
    }

    pub fn reachable(
        &self,
        start: GridCell,
        blocked: &BTreeSet<GridCell>,
        budget: u32,
    ) -> Result<BTreeMap<GridCell, u32>, String> {
        self.check_query(start, blocked)?;
        if !self.walkable(start) {
            return Ok(BTreeMap::new());
        }
        let width = usize::from(self.width);
        let height = usize::from(self.height);
        let total = self.costs.len();
        let first = self.index(start);
        let has_blocked = !blocked.is_empty();
        with_grid_search_scratch(|scratch| {
            let epoch = scratch.prepare(total);
            let blocked_stamp = if has_blocked {
                scratch.prepare_blocked(total, width, blocked)
            } else {
                0
            };
            scratch.seen_epoch[first] = epoch;
            scratch.g_costs[first] = 0;
            scratch.open_dijkstra.push(Reverse((0u32, first as u16)));
            let mut result = BTreeMap::new();
            while let Some(Reverse((cost, index_u16))) = scratch.open_dijkstra.pop() {
                let index = usize::from(index_u16);
                if cost != scratch.g_costs[index] {
                    continue;
                }
                let x = index % width;
                let y = index / width;
                result.insert([x as u16, y as u16], cost);
                let neighbors = [
                    y.checked_sub(1).map(|ny| ny * width + x),
                    x.checked_sub(1).map(|nx| y * width + nx),
                    (x + 1 < width).then_some(y * width + (x + 1)),
                    (y + 1 < height).then_some((y + 1) * width + x),
                ];
                for target in neighbors.into_iter().flatten() {
                    let terrain = self.costs[target];
                    if terrain == 0
                        || (has_blocked
                            && target != first
                            && scratch.blocked_stamp[target] == blocked_stamp)
                    {
                        continue;
                    }
                    let next = cost + u32::from(terrain);
                    if next > budget {
                        continue;
                    }
                    let old_g = if scratch.seen_epoch[target] == epoch {
                        scratch.g_costs[target]
                    } else {
                        u32::MAX
                    };
                    if next < old_g {
                        scratch.seen_epoch[target] = epoch;
                        scratch.g_costs[target] = next;
                        scratch.open_dijkstra.push(Reverse((next, target as u16)));
                    }
                }
            }
            Ok(result)
        })
    }

    /// Admissible consistent A* search (`f = g + min_cost * manhattan(cell, goal)`)
    /// using thread-local epoch-stamped scratch arrays (zero per-query heap allocs).
    ///
    /// Because entering cost depends solely on the target cell (`terrain >= min_cost >= 1`),
    /// ordering the min-heap by `(f, g, cell_index)` and tie-breaking equal-`g` predecessors
    /// by smallest predecessor index produces the exact same path and cost as Dijkstra on
    /// every weighted or unweighted grid while expanding far fewer nodes.
    fn shortest_path_internal(
        &self,
        start: GridCell,
        goal: GridCell,
        blocked: &BTreeSet<GridCell>,
        budget: u32,
        use_heuristic: bool,
    ) -> Result<(Option<GridPath>, usize), String> {
        self.check_query(start, blocked)?;
        if !self.contains(goal) {
            return Err("Navigation goal lies outside grid".into());
        }
        if !self.walkable(start)
            || !self.walkable(goal)
            || (goal != start && blocked.contains(&goal))
        {
            return Ok((None, 0));
        }
        if start == goal {
            return Ok((
                Some(GridPath {
                    cells: vec![start],
                    cost: 0,
                }),
                1,
            ));
        }
        let width = usize::from(self.width);
        let height = usize::from(self.height);
        let total = self.costs.len();
        let first = self.index(start);
        let goal_idx = self.index(goal);
        let has_blocked = !blocked.is_empty();
        let min_cost = if use_heuristic {
            self.min_positive_cost()
        } else {
            0
        };
        let gx = usize::from(goal[0]);
        let gy = usize::from(goal[1]);
        let heuristic = |idx: usize| -> u32 {
            if min_cost == 0 {
                return 0;
            }
            let x = idx % width;
            let y = idx / width;
            let manhattan = (x.abs_diff(gx) + y.abs_diff(gy)) as u32;
            min_cost.saturating_mul(manhattan)
        };
        let start_h = heuristic(first);
        if u64::from(start_h) > u64::from(budget) {
            return Ok((None, 0));
        }
        with_grid_search_scratch(|scratch| {
            let epoch = scratch.prepare(total);
            let blocked_stamp = if has_blocked {
                scratch.prepare_blocked(total, width, blocked)
            } else {
                0
            };
            scratch.seen_epoch[first] = epoch;
            scratch.g_costs[first] = 0;
            scratch.previous[first] = NO_PREDECESSOR;
            scratch
                .open_astar
                .push(Reverse((start_h, 0u32, first as u16)));

            let mut expanded = 0usize;
            let mut found = false;
            while let Some(Reverse((_, cost, index_u16))) = scratch.open_astar.pop() {
                let index = usize::from(index_u16);
                if cost != scratch.g_costs[index] {
                    continue;
                }
                expanded += 1;
                if index == goal_idx {
                    found = true;
                    break;
                }
                let x = index % width;
                let y = index / width;
                let neighbors = [
                    y.checked_sub(1).map(|ny| ny * width + x),
                    x.checked_sub(1).map(|nx| y * width + nx),
                    (x + 1 < width).then_some(y * width + (x + 1)),
                    (y + 1 < height).then_some((y + 1) * width + x),
                ];
                for target in neighbors.into_iter().flatten() {
                    let terrain = self.costs[target];
                    if terrain == 0
                        || (has_blocked
                            && target != first
                            && scratch.blocked_stamp[target] == blocked_stamp)
                    {
                        continue;
                    }
                    let next = cost + u32::from(terrain);
                    if next > budget {
                        continue;
                    }
                    let h = heuristic(target);
                    let f_u64 = u64::from(next) + u64::from(h);
                    if f_u64 > u64::from(budget) {
                        continue;
                    }
                    let seen = scratch.seen_epoch[target] == epoch;
                    let old_g = if seen {
                        scratch.g_costs[target]
                    } else {
                        u32::MAX
                    };
                    if next < old_g {
                        scratch.seen_epoch[target] = epoch;
                        scratch.g_costs[target] = next;
                        scratch.previous[target] = index_u16;
                        scratch.open_astar.push(Reverse((
                            f_u64.min(u64::from(u32::MAX)) as u32,
                            next,
                            target as u16,
                        )));
                    } else if next == old_g && index_u16 < scratch.previous[target] {
                        scratch.previous[target] = index_u16;
                    }
                }
            }
            if !found {
                return Ok((None, expanded));
            }
            let cost = scratch.g_costs[goal_idx];
            let mut cursor = goal_idx;
            let mut cells = vec![goal];
            while cursor != first {
                let prev = scratch.previous[cursor];
                if prev == NO_PREDECESSOR {
                    return Err("Incomplete navigation predecessor chain".into());
                }
                cursor = usize::from(prev);
                cells.push(self.cell(cursor));
            }
            cells.reverse();
            Ok((Some(GridPath { cells, cost }), expanded))
        })
    }

    pub fn shortest_path(
        &self,
        start: GridCell,
        goal: GridCell,
        blocked: &BTreeSet<GridCell>,
        budget: u32,
    ) -> Result<Option<GridPath>, String> {
        self.shortest_path_internal(start, goal, blocked, budget, true)
            .map(|(path, _)| path)
    }

    /// Reference Dijkstra and A* expansion count comparison for testing and profiling.
    #[cfg(test)]
    pub(crate) fn shortest_path_with_expansions(
        &self,
        start: GridCell,
        goal: GridCell,
        blocked: &BTreeSet<GridCell>,
        budget: u32,
        use_heuristic: bool,
    ) -> Result<(Option<GridPath>, usize), String> {
        self.shortest_path_internal(start, goal, blocked, budget, use_heuristic)
    }
    /// Supercover visibility is symmetric. Opaque corner-touching cells block shots;
    /// endpoints are included, and dynamic blockers are supplied explicitly.
    pub fn line_of_sight(
        &self,
        start: GridCell,
        end: GridCell,
        opaque: &BTreeSet<GridCell>,
    ) -> Result<bool, String> {
        validate_grid(self)?;
        if !self.contains(start)
            || !self.contains(end)
            || opaque.len() > MAX_GRID_CELLS
            || opaque.iter().any(|cell| !self.contains(*cell))
        {
            return Err("Visibility endpoints/blockers must lie inside the bounded grid".into());
        }
        let clear = |x: i32, y: i32| {
            let cell = [x as u16, y as u16];
            self.walkable(cell) && !opaque.contains(&cell)
        };
        let (mut x, mut y) = (i32::from(start[0]), i32::from(start[1]));
        let dx = i32::from(end[0]) - x;
        let dy = i32::from(end[1]) - y;
        let (nx, ny) = (dx.abs(), dy.abs());
        let (sx, sy) = (dx.signum(), dy.signum());
        let (mut ix, mut iy) = (0, 0);
        if !clear(x, y) {
            return Ok(false);
        }
        while ix < nx || iy < ny {
            let decision = (1 + 2 * ix) * ny - (1 + 2 * iy) * nx;
            if decision == 0 {
                if !clear(x + sx, y) || !clear(x, y + sy) {
                    return Ok(false);
                }
                x += sx;
                y += sy;
                ix += 1;
                iy += 1;
            } else if decision < 0 {
                x += sx;
                ix += 1;
            } else {
                y += sy;
                iy += 1;
            }
            if !clear(x, y) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
pub(crate) fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut occupied = BTreeSet::new();
    let mut total = 0;
    for (id, entity) in &scene.entities {
        if let Some(value) = entity.components.get(GRID_MAP)
            && let Ok(map) = <GridMap as serde::Deserialize>::deserialize(value)
        {
            total += map.costs.len();
        }
        let Some(value) = entity.components.get(GRID_OCCUPANT) else {
            continue;
        };
        let Ok(occupant) = <GridOccupant as serde::Deserialize>::deserialize(value) else {
            continue;
        };
        let map = scene
            .entities
            .get(&occupant.map)
            .and_then(|entity| entity.components.get(GRID_MAP))
            .and_then(|value| <GridMap as serde::Deserialize>::deserialize(value).ok());
        if !map.as_ref().is_some_and(|map| map.walkable(occupant.cell)) {
            errors.push(Diagnostic::new(
                "grid_occupant",
                format!("/entities/{id}/components/{GRID_OCCUPANT}"),
                "Occupant must reference a registered grid and a walkable cell",
            ));
        }
        if occupant.blocking && !occupied.insert((occupant.map, occupant.cell)) {
            errors.push(Diagnostic::new(
                "grid_overlap",
                format!("/entities/{id}/components/{GRID_OCCUPANT}"),
                "Blocking occupants cannot share a grid cell",
            ));
        }
    }
    if total > 65_536 {
        errors.push(Diagnostic::new(
            "grid_capacity",
            "/entities",
            "Total authored grid cells exceed 65536",
        ));
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn astar_matches_dijkstra_bit_exact_with_far_fewer_expansions_and_zero_steady_allocs() {
        // 64x64 weighted grid (min positive cost = 5, swamp patches cost = 20, wall with gap).
        let width = 64u16;
        let height = 64u16;
        let mut costs = vec![5u16; usize::from(width) * usize::from(height)];
        for y in 0..usize::from(height) {
            for x in 0..usize::from(width) {
                if (x + y) % 7 == 0 {
                    costs[y * usize::from(width) + x] = 20;
                }
            }
        }
        for y in 4..60usize {
            if y != 32 {
                costs[y * usize::from(width) + 30] = 0;
            }
        }
        let map = GridMap {
            width,
            height,
            costs,
        };
        let blocked = BTreeSet::from([[15, 15], [40, 32], [40, 33]]);
        let queries = [
            ([2, 2], [60, 60], u32::MAX),
            ([10, 50], [55, 12], u32::MAX),
            ([3, 32], [61, 32], 2000),
            ([1, 1], [62, 62], 100), // under budget -> unreachable
        ];
        for (start, goal, budget) in queries {
            let (astar_path, astar_exp) = map
                .shortest_path_with_expansions(start, goal, &blocked, budget, true)
                .unwrap();
            let (dijk_path, dijk_exp) = map
                .shortest_path_with_expansions(start, goal, &blocked, budget, false)
                .unwrap();
            assert_eq!(
                astar_path, dijk_path,
                "A* path diverged from Dijkstra for {start:?} -> {goal:?} (budget {budget})"
            );
            if astar_path.is_some() {
                assert!(
                    astar_exp < dijk_exp,
                    "expected A* expansions ({astar_exp}) < Dijkstra expansions ({dijk_exp}) for {start:?}->{goal:?}"
                );
            }
        }

        // Open 64x64 uniform grid: A* expands dramatically fewer nodes than Dijkstra.
        let open_map = GridMap {
            width: 64,
            height: 64,
            costs: vec![1u16; 64 * 64],
        };
        let (astar_open, astar_exp) = open_map
            .shortest_path_with_expansions([32, 32], [62, 32], &BTreeSet::new(), u32::MAX, true)
            .unwrap();
        let (dijk_open, dijk_exp) = open_map
            .shortest_path_with_expansions([32, 32], [62, 32], &BTreeSet::new(), u32::MAX, false)
            .unwrap();
        assert_eq!(astar_open, dijk_open);
        assert!(
            astar_exp * 5 < dijk_exp,
            "expected >5x expansion reduction on open grid (astar={astar_exp}, dijk={dijk_exp})"
        );

        // Steady-state thread-local scratch reuse: capacities remain stable across 32 queries.
        let _ = open_map
            .shortest_path([1, 1], [62, 62], &BTreeSet::new(), u32::MAX)
            .unwrap();
        let caps_before = GRID_SEARCH_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.seen_epoch.capacity(),
                s.g_costs.capacity(),
                s.previous.capacity(),
                s.open_astar.capacity(),
            )
        });
        for step in 0..32u16 {
            let p = open_map
                .shortest_path(
                    [1 + (step % 5), 1],
                    [62 - (step % 5), 62],
                    &BTreeSet::new(),
                    u32::MAX,
                )
                .unwrap();
            assert!(p.is_some());
        }
        let caps_after = GRID_SEARCH_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.seen_epoch.capacity(),
                s.g_costs.capacity(),
                s.previous.capacity(),
                s.open_astar.capacity(),
            )
        });
        assert_eq!(caps_before, caps_after, "grid scratch grew in steady state");
    }
}
