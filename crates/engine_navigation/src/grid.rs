//! Bounded four-neighbor navigation and symmetric grid line of sight.
//! A zero terrain cost is impassable; entering any other cell pays its integer cost.
use engine_core::Component;
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

pub const GRID_MAP: &str = "engine.grid_map@1";
pub const GRID_OCCUPANT: &str = "engine.grid_occupant@1";
pub type GridCell = [u16; 2];
pub const MAX_GRID_CELLS: usize = 16_384;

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
    fn neighbors(&self, cell: GridCell) -> impl Iterator<Item = GridCell> + '_ {
        let [x, y] = cell;
        [
            y.checked_sub(1).map(|y| [x, y]),
            x.checked_sub(1).map(|x| [x, y]),
            x.checked_add(1).map(|x| [x, y]),
            y.checked_add(1).map(|y| [x, y]),
        ]
        .into_iter()
        .flatten()
        .filter(|cell| self.contains(*cell))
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
    fn search(
        &self,
        start: GridCell,
        blocked: &BTreeSet<GridCell>,
        budget: u32,
        goal: Option<GridCell>,
    ) -> (Vec<u32>, Vec<Option<usize>>) {
        let mut costs = vec![u32::MAX; self.costs.len()];
        let mut previous = vec![None; self.costs.len()];
        let mut queue = BinaryHeap::new();
        let first = self.index(start);
        costs[first] = 0;
        queue.push(Reverse((0u32, first)));
        while let Some(Reverse((cost, index))) = queue.pop() {
            if cost != costs[index] {
                continue;
            }
            let cell = self.cell(index);
            if goal == Some(cell) {
                break;
            }
            for neighbor in self.neighbors(cell) {
                let terrain = self.cost(neighbor).unwrap();
                if terrain == 0 || (neighbor != start && blocked.contains(&neighbor)) {
                    continue;
                }
                let next = cost + u32::from(terrain);
                let target = self.index(neighbor);
                if next <= budget && next < costs[target] {
                    costs[target] = next;
                    previous[target] = Some(index);
                    queue.push(Reverse((next, target)));
                }
            }
        }
        (costs, previous)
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
        let (costs, _) = self.search(start, blocked, budget, None);
        Ok(costs
            .into_iter()
            .enumerate()
            .filter(|(_, cost)| *cost != u32::MAX)
            .map(|(index, cost)| (self.cell(index), cost))
            .collect())
    }
    pub fn shortest_path(
        &self,
        start: GridCell,
        goal: GridCell,
        blocked: &BTreeSet<GridCell>,
        budget: u32,
    ) -> Result<Option<GridPath>, String> {
        self.check_query(start, blocked)?;
        if !self.contains(goal) {
            return Err("Navigation goal lies outside grid".into());
        }
        if !self.walkable(start)
            || !self.walkable(goal)
            || (goal != start && blocked.contains(&goal))
        {
            return Ok(None);
        }
        let (costs, previous) = self.search(start, blocked, budget, Some(goal));
        let mut cursor = self.index(goal);
        let cost = costs[cursor];
        if cost == u32::MAX {
            return Ok(None);
        }
        let mut cells = vec![goal];
        while cursor != self.index(start) {
            cursor = previous[cursor].ok_or("Incomplete navigation predecessor chain")?;
            cells.push(self.cell(cursor));
        }
        cells.reverse();
        Ok(Some(GridPath { cells, cost }))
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
