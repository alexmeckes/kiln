//! Captured serial Dijkstra continuation. No callback observes a live world.
use super::*;
use engine_core::jobs::{JobStep, RuntimeJob};

pub(super) mod packed;
mod validation;
use validation::{validate_input, validate_progress};

pub const NAVIGATION_ROUTE_JOB2D: &str = "engine.navigation_route2d@1";
/// Maximum heap-pop or predecessor operations in one RuntimeJob callback.
pub const NAVIGATION_ROUTE_JOB_WORK2D: usize = 256;
const UNSEEN: u32 = u32::MAX;
const NO_PARENT: u16 = u16::MAX;

pub fn navigation_route_job2d_descriptor() -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "algorithm": "captured_entering_weight_dijkstra_row_major_ties",
        "work_unit": {"max_heap_pops_or_predecessors": NAVIGATION_ROUTE_JOB_WORK2D, "neighbors_per_pop": 4},
        "presentation_limit": MAX_NAVIGATION_WAYPOINTS2D,
        "capture": "eligible_weights_frame_exact_endpoints_query_and_original_hashes",
        "progress": "packed_little_endian_labels_predecessors_unique_binary_heap_and_reverse_path",
        "completion": "next_admitted_runtime_job_boundary"
    })
}

/// Immutable derived graph and exact endpoint decisions captured at submission.
/// Provenance hashes are observations, not a certificate: consumers must compare
/// the capture with their current prepared source before applying a receipt.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteJobInput2d {
    width: u16,
    height: u16,
    #[serde(with = "packed::u16s")]
    costs: Vec<u16>,
    frame: NavigationGrid2d,
    query: NavigationQuery2d,
    source_hash: String,
    preparation_hash: String,
    start_cell: Option<u16>,
    goal_cell: Option<u16>,
    early: Option<Early>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Early {
    StartFootprint,
    StartLink,
    GoalFootprint,
    GoalLink,
    Identical,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
enum Phase {
    Ready,
    Search,
    Reconstruct { cursor: u16, cost: u32 },
    Done { status: NavigationRouteStatus2d },
}

/// Complete saved frontier and predecessor state. Packed little-endian vectors
/// bound JSON overhead without changing the numeric domain of transport values.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteJobProgress2d {
    phase: Phase,
    #[serde(with = "packed::u32s")]
    distances: Vec<u32>,
    #[serde(with = "packed::u16s")]
    previous: Vec<u16>,
    #[serde(with = "packed::u16s")]
    heap: Vec<u16>,
    #[serde(with = "packed::u16s")]
    reverse_cells: Vec<u16>,
    settled_cells: u32,
}

impl NavigationRouteJobInput2d {
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn preparation_hash(&self) -> &str {
        &self.preparation_hash
    }
    pub fn query(&self) -> &NavigationQuery2d {
        &self.query
    }
    pub fn frame(&self) -> &NavigationGrid2d {
        &self.frame
    }
    fn cell(&self, index: u16) -> GridCell {
        [index % self.width, index / self.width]
    }
    fn center(&self, index: u16) -> [f32; 2] {
        let cell = self.cell(index);
        [
            super::validation::axis_center(&self.frame, 0, cell[0]),
            super::validation::axis_center(&self.frame, 1, cell[1]),
        ]
    }
    fn neighbors(&self, index: u16) -> impl Iterator<Item = u16> + '_ {
        let [x, y] = self.cell(index);
        [
            y.checked_sub(1).map(|y| [x, y]),
            x.checked_sub(1).map(|x| [x, y]),
            x.checked_add(1).map(|x| [x, y]),
            y.checked_add(1).map(|y| [x, y]),
        ]
        .into_iter()
        .flatten()
        .filter(|cell| cell[0] < self.width && cell[1] < self.height)
        .map(|cell| cell[1] * self.width + cell[0])
    }
    fn result(
        &self,
        status: NavigationRouteStatus2d,
        route: Option<NavigationRoute2d>,
    ) -> NavigationRouteResult2d {
        let reason = match (status, self.early) {
            (NavigationRouteStatus2d::StartBlocked, Some(Early::StartLink)) => {
                "Start link to its cell center is blocked"
            }
            (NavigationRouteStatus2d::StartBlocked, _) => "Start footprint is outside or blocked",
            (NavigationRouteStatus2d::GoalBlocked, Some(Early::GoalLink)) => {
                "Goal link from its cell center is blocked"
            }
            (NavigationRouteStatus2d::GoalBlocked, _) => "Goal footprint is outside or blocked",
            (NavigationRouteStatus2d::Found, Some(Early::Identical)) => {
                "Identical endpoints are clear"
            }
            (NavigationRouteStatus2d::Found, _) => "Weighted center route found",
            (NavigationRouteStatus2d::Unreachable, _) => "No center route within max_cost",
            (NavigationRouteStatus2d::RouteLimit, _) => "Route exceeds 512 cells",
        };
        NavigationRouteResult2d {
            source_hash: self.source_hash.clone(),
            preparation_hash: self.preparation_hash.clone(),
            query: self.query.clone(),
            status,
            reason: reason.into(),
            route,
        }
    }
    fn route(&self, reverse_cells: &[u16], cost: u32) -> NavigationRoute2d {
        let cells: Vec<_> = reverse_cells
            .iter()
            .rev()
            .map(|index| self.cell(*index))
            .collect();
        let mut waypoints = vec![self.query.start];
        if self.early != Some(Early::Identical) {
            for point in reverse_cells
                .iter()
                .rev()
                .map(|index| self.center(*index))
                .chain([self.query.goal])
            {
                if waypoints.last() != Some(&point) {
                    waypoints.push(point);
                }
            }
        }
        NavigationRoute2d {
            cells,
            waypoints,
            cost,
        }
    }
}

impl NavigationRouteJobProgress2d {
    /// Actual settled search cells; reconstruction and early decisions add no cells.
    pub fn settled_cells(&self) -> u32 {
        self.settled_cells
    }
    fn key(&self, index: u16) -> (u32, u16) {
        (self.distances[usize::from(index)], index)
    }
    fn push(&mut self, index: u16) {
        self.heap.push(index);
        let mut position = self.heap.len() - 1;
        while position > 0 {
            let parent = (position - 1) / 2;
            if self.key(self.heap[parent]) <= self.key(self.heap[position]) {
                break;
            }
            self.heap.swap(parent, position);
            position = parent;
        }
    }
    fn pop(&mut self) -> Option<u16> {
        let first = *self.heap.first()?;
        let last = self.heap.pop().unwrap();
        if !self.heap.is_empty() {
            self.heap[0] = last;
            let mut position = 0;
            loop {
                let left = position * 2 + 1;
                if left >= self.heap.len() {
                    break;
                }
                let right = left + 1;
                let child = if right < self.heap.len()
                    && self.key(self.heap[right]) < self.key(self.heap[left])
                {
                    right
                } else {
                    left
                };
                if self.key(self.heap[position]) <= self.key(self.heap[child]) {
                    break;
                }
                self.heap.swap(position, child);
                position = child;
            }
        }
        Some(first)
    }
    fn complete(
        mut self,
        input: &NavigationRouteJobInput2d,
        status: NavigationRouteStatus2d,
        cost: u32,
    ) -> JobStep<Self, NavigationRouteResult2d> {
        self.phase = Phase::Done { status };
        self.distances.clear();
        self.previous.clear();
        self.heap.clear();
        if status != NavigationRouteStatus2d::Found {
            self.reverse_cells.clear();
        }
        let route = (status == NavigationRouteStatus2d::Found)
            .then(|| input.route(&self.reverse_cells, cost));
        JobStep::Complete {
            progress: self,
            output: input.result(status, route),
        }
    }
}

impl PreparedNavigation2d {
    /// Capture endpoint clearance once. Each subsequent unit performs at most
    /// NAVIGATION_ROUTE_JOB_WORK2D operations, each popping one heap entry with
    /// four neighbors or following one predecessor. Final construction uses <=514
    /// waypoints. Serialization/validation overhead is separate from graph work.
    pub fn capture_route_job(
        &self,
        start: [f32; 2],
        goal: [f32; 2],
        max_cost: u32,
    ) -> Result<(NavigationRouteJobInput2d, NavigationRouteJobProgress2d), String> {
        super::validation::validate_point(start)?;
        super::validation::validate_point(goal)?;
        super::validation::validate_cost(max_cost)?;
        let index = |cell: GridCell| cell[1] * self.map.width + cell[0];
        let start_cell = self.containing_cell(start).map(index);
        let goal_cell = self.containing_cell(goal).map(index);
        let early = if start_cell.is_none() || !self.segment_clear(start, start)? {
            Some(Early::StartFootprint)
        } else if start == goal {
            Some(Early::Identical)
        } else if !self.segment_clear(start, self.center(self.containing_cell(start).unwrap()))? {
            Some(Early::StartLink)
        } else if goal_cell.is_none() || !self.segment_clear(goal, goal)? {
            Some(Early::GoalFootprint)
        } else if !self.segment_clear(self.center(self.containing_cell(goal).unwrap()), goal)? {
            Some(Early::GoalLink)
        } else {
            None
        };
        let input = NavigationRouteJobInput2d {
            width: self.map.width,
            height: self.map.height,
            costs: self.eligible.costs.clone(),
            frame: self.frame,
            query: NavigationQuery2d {
                start,
                goal,
                profile: self.profile,
                excluded_cells: self.exclusions.clone(),
                max_cost,
            },
            source_hash: self.source_hash.clone(),
            preparation_hash: self.preparation_hash.clone(),
            start_cell,
            goal_cell,
            early,
        };
        let mut progress = NavigationRouteJobProgress2d {
            phase: Phase::Ready,
            distances: Vec::new(),
            previous: Vec::new(),
            heap: Vec::new(),
            reverse_cells: Vec::new(),
            settled_cells: 0,
        };
        if early.is_none() {
            progress.phase = Phase::Search;
            progress.distances = vec![UNSEEN; input.costs.len()];
            progress.previous = vec![NO_PARENT; input.costs.len()];
            let start = start_cell.unwrap();
            progress.distances[usize::from(start)] = 0;
            progress.push(start);
        }
        Ok((input, progress))
    }
}

/// Register explicitly with RuntimeJobsPlugin; synchronous routing is unchanged.
pub struct NavigationRouteJob2d;
impl RuntimeJob for NavigationRouteJob2d {
    type Input = NavigationRouteJobInput2d;
    type Progress = NavigationRouteJobProgress2d;
    type Output = NavigationRouteResult2d;

    fn reserved_bytes(input: &Self::Input) -> Result<usize, String> {
        let input_bytes = serde_json::to_vec(input)
            .map_err(|error| error.to_string())?
            .len();
        let query_bytes = serde_json::to_vec(&input.query)
            .map_err(|error| error.to_string())?
            .len();
        let base64_bytes = |bytes: usize| bytes.div_ceil(3) * 4;
        // Active state: fixed labels/parents, at most one heap entry per cell,
        // and <=512 reverse indices. Terminal state clears those large vectors;
        // 128 bytes per possible path cell covers its cell, a bounded f32 point
        // pair and the final reverse index; the fixed allowance covers exact
        // endpoint points and result/progress metadata. Small graphs therefore
        // remain usable with the unchanged default 64KiB per-record limit.
        // This reserves the complete record, including terminal output's second
        // copy of the query and generous owner/clock/envelope metadata.
        let active =
            base64_bytes(input.costs.len() * 4) + 2 * base64_bytes(input.costs.len() * 2) + 4096;
        let path_cells = input.costs.len().min(MAX_NAVIGATION_PATH_CELLS2D);
        let terminal = query_bytes + path_cells * 128 + 4096;
        Ok(input_bytes + active.max(terminal) + 8192)
    }

    fn validate_input(input: &Self::Input) -> Result<(), String> {
        validate_input(input)
    }
    fn validate_progress(input: &Self::Input, progress: &Self::Progress) -> Result<(), String> {
        validate_progress(input, progress)
    }
    fn validate_output(
        input: &Self::Input,
        progress: &Self::Progress,
        output: &Self::Output,
    ) -> Result<(), String> {
        let Phase::Done { status } = progress.phase else {
            return Err("Navigation2D result requires completed progress".into());
        };
        let cost = if status == NavigationRouteStatus2d::Found {
            progress
                .reverse_cells
                .iter()
                .rev()
                .skip(1)
                .map(|index| u32::from(input.costs[usize::from(*index)]))
                .sum()
        } else {
            0
        };
        let route = (status == NavigationRouteStatus2d::Found)
            .then(|| input.route(&progress.reverse_cells, cost));
        if *output != input.result(status, route) {
            return Err("Navigation2D result differs from captured completed path".into());
        }
        Ok(())
    }
    fn step(
        input: &Self::Input,
        progress: &Self::Progress,
    ) -> Result<JobStep<Self::Progress, Self::Output>, String> {
        let mut progress = progress.clone();
        for _ in 0..NAVIGATION_ROUTE_JOB_WORK2D {
            match step_operation(input, progress)? {
                JobStep::Continue(next) => progress = next,
                completed => return Ok(completed),
            }
        }
        Ok(JobStep::Continue(progress))
    }
}

fn step_operation(
    input: &NavigationRouteJobInput2d,
    mut next: NavigationRouteJobProgress2d,
) -> Result<JobStep<NavigationRouteJobProgress2d, NavigationRouteResult2d>, String> {
    match next.phase {
        Phase::Ready => {
            let status = match input.early.ok_or("Missing Navigation2D early decision")? {
                Early::StartFootprint | Early::StartLink => NavigationRouteStatus2d::StartBlocked,
                Early::GoalFootprint | Early::GoalLink => NavigationRouteStatus2d::GoalBlocked,
                Early::Identical => {
                    next.reverse_cells
                        .push(input.start_cell.ok_or("Missing Navigation2D start")?);
                    NavigationRouteStatus2d::Found
                }
            };
            Ok(next.complete(input, status, 0))
        }
        Phase::Search => {
            let Some(index) = next.pop() else {
                return Ok(next.complete(input, NavigationRouteStatus2d::Unreachable, 0));
            };
            next.settled_cells += 1;
            let cost = next.distances[usize::from(index)];
            if Some(index) == input.goal_cell {
                next.phase = Phase::Reconstruct {
                    cursor: index,
                    cost,
                };
            } else {
                for neighbor in input.neighbors(index) {
                    let target = usize::from(neighbor);
                    let terrain = input.costs[target];
                    // All incoming edges pay the same target-cell weight.
                    // Dijkstra settles neighbors in minimum-distance order, so
                    // the first one to reach this target has its minimum label.
                    // Later neighbors cannot decrease it. This is exactly the
                    // old strict-relaxation predecessor and (cost,index) tie;
                    // there are no stale entries hidden inside a work unit.
                    if terrain == 0 || next.distances[target] != UNSEEN {
                        continue;
                    }
                    let distance = cost + u32::from(terrain);
                    if distance <= input.query.max_cost {
                        next.distances[target] = distance;
                        next.previous[target] = index;
                        next.push(neighbor);
                    }
                }
            }
            Ok(JobStep::Continue(next))
        }
        Phase::Reconstruct { cursor, cost } => {
            next.reverse_cells.push(cursor);
            if next.reverse_cells.len() > MAX_NAVIGATION_PATH_CELLS2D {
                return Ok(next.complete(input, NavigationRouteStatus2d::RouteLimit, 0));
            }
            if Some(cursor) == input.start_cell {
                return Ok(next.complete(input, NavigationRouteStatus2d::Found, cost));
            }
            let parent = next.previous[usize::from(cursor)];
            if parent == NO_PARENT {
                return Err("Incomplete Navigation2D predecessor chain".into());
            }
            next.phase = Phase::Reconstruct {
                cursor: parent,
                cost,
            };
            Ok(JobStep::Continue(next))
        }
        Phase::Done { .. } => {
            Err("Navigation2D completed search cannot receive another unit".into())
        }
    }
}
