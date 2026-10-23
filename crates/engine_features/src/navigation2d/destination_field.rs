//! Explicit shared-goal routing. Reverse labels pay the *current* cell's weight;
//! extraction chooses the row-major next neighbor among optimal labels. This
//! policy is deterministic but can select different tied paths than forward search.
use super::*;
use engine_core::jobs::{JobStep, RuntimeJob};

use super::job::packed;
mod validation;

pub const NAVIGATION_DESTINATION_FIELD_JOB2D: &str = "engine.navigation_destination_field2d@1";
pub const NAVIGATION_DESTINATION_FIELD_JOB_WORK2D: usize = 256;
const UNSEEN: u32 = u32::MAX;
const ABSENT: u16 = u16::MAX;
const SETTLED: u16 = u16::MAX - 1;

pub fn navigation_destination_field_job2d_descriptor() -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "algorithm": "reverse_entering_weight_dijkstra_indexed_heap",
        "route_ties": "row_major_next_neighbor_among_optimal_labels",
        "work_unit": {"max_expansions": NAVIGATION_DESTINATION_FIELD_JOB_WORK2D, "neighbors_per_expansion": 4},
        "capture": "eligible_weights_frame_profile_exclusions_exact_goal_original_hashes",
        "progress": "packed_little_endian_distances_unique_indexed_heap_positions",
        "certificate": "full_positive_weight_bellman_consistency_linear_in_cells",
        "completion": "next_admitted_runtime_job_boundary"
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum GoalDecision {
    Clear,
    FootprintBlocked,
    LinkBlocked,
}

/// Immutable captured graph; starts and max_cost deliberately do not participate.
/// Original hashes are provenance, checked against prepared content at certification.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationDestinationFieldJobInput2d {
    width: u16,
    height: u16,
    #[serde(with = "packed::u16s")]
    costs: Vec<u16>,
    frame: NavigationGrid2d,
    profile: NavigationProfile2d,
    excluded_cells: BTreeSet<GridCell>,
    goal: [f32; 2],
    goal_cell: Option<u16>,
    goal_decision: GoalDecision,
    source_hash: String,
    preparation_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavigationDestinationFieldJobProgress2d {
    done: bool,
    #[serde(with = "packed::u32s")]
    distances: Vec<u32>,
    #[serde(with = "packed::u16s")]
    heap: Vec<u16>,
    /// Queue index, SETTLED, or ABSENT. The unique indexed heap supports real
    /// decrease-key: reverse entering-weight edges cannot use first discovery.
    #[serde(with = "packed::u16s")]
    positions: Vec<u16>,
    settled_cells: u32,
}

/// Completed labels. Deserialization alone does not certify optimality; use the
/// RuntimeJob validator or PreparedNavigation2d::certify_destination_field.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavigationDestinationField2d {
    #[serde(with = "packed::u32s")]
    distances: Vec<u32>,
    settled_cells: u32,
}

/// Transient owned certificate; private fields prevent forged routes. Keep this
/// outside checkpoints, bound to the exact immutable field/input observations.
#[derive(Clone, Debug)]
pub struct ValidatedNavigationDestinationField2d {
    input: NavigationDestinationFieldJobInput2d,
    field: NavigationDestinationField2d,
}

impl NavigationDestinationFieldJobInput2d {
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn preparation_hash(&self) -> &str {
        &self.preparation_hash
    }
    pub fn frame(&self) -> &NavigationGrid2d {
        &self.frame
    }
    pub fn profile(&self) -> &NavigationProfile2d {
        &self.profile
    }
    pub fn excluded_cells(&self) -> &BTreeSet<GridCell> {
        &self.excluded_cells
    }
    pub fn goal(&self) -> [f32; 2] {
        self.goal
    }

    /// Full compatibility check, intended once per certificate rather than once
    /// per follower. Includes goal endpoint decisions and captured graph content.
    pub fn matches_prepared(&self, prepared: &PreparedNavigation2d, goal: [f32; 2]) -> bool {
        self.goal == goal
            && self.width == prepared.map.width
            && self.height == prepared.map.height
            && self.costs == prepared.eligible.costs
            && self.frame == prepared.frame
            && self.profile == prepared.profile
            && self.excluded_cells == prepared.exclusions
            && self.source_hash == prepared.source_hash
            && self.preparation_hash == prepared.preparation_hash
            && prepared.goal_decision(goal).is_ok_and(|(cell, decision)| {
                cell == self.goal_cell && decision == self.goal_decision
            })
    }
    fn cell(&self, index: u16) -> GridCell {
        [index % self.width, index / self.width]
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
    fn containing_cell(&self, point: [f32; 2]) -> Option<u16> {
        let mut cell = [0; 2];
        for axis in 0..2 {
            let p = f64::from(point[axis]);
            let origin = f64::from(self.frame.origin[axis]);
            let size = f64::from(self.frame.cell_size[axis]);
            if p < origin || p >= origin + f64::from([self.width, self.height][axis]) * size {
                return None;
            }
            cell[axis] = ((p - origin) / size).floor() as u16;
        }
        Some(cell[1] * self.width + cell[0])
    }
}
impl NavigationDestinationField2d {
    pub fn settled_cells(&self) -> u32 {
        self.settled_cells
    }
}
impl NavigationDestinationFieldJobProgress2d {
    pub fn settled_cells(&self) -> u32 {
        self.settled_cells
    }
    fn key(&self, index: u16) -> (u32, u16) {
        (self.distances[usize::from(index)], index)
    }
    fn swap(&mut self, a: usize, b: usize) {
        self.heap.swap(a, b);
        self.positions[usize::from(self.heap[a])] = a as u16;
        self.positions[usize::from(self.heap[b])] = b as u16;
    }
    fn update(&mut self, index: u16) {
        let mut position = self.positions[usize::from(index)];
        if position == ABSENT {
            position = self.heap.len() as u16;
            self.heap.push(index);
            self.positions[usize::from(index)] = position;
        }
        let mut position = usize::from(position);
        while position > 0 {
            let parent = (position - 1) / 2;
            if self.key(self.heap[parent]) <= self.key(self.heap[position]) {
                break;
            }
            self.swap(parent, position);
            position = parent;
        }
    }
    fn pop(&mut self) -> Option<u16> {
        let index = *self.heap.first()?;
        let last = self.heap.pop().unwrap();
        self.positions[usize::from(index)] = SETTLED;
        if !self.heap.is_empty() {
            self.heap[0] = last;
            self.positions[usize::from(last)] = 0;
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
                self.swap(position, child);
                position = child;
            }
        }
        Some(index)
    }
}

impl PreparedNavigation2d {
    fn goal_decision(&self, goal: [f32; 2]) -> Result<(Option<u16>, GoalDecision), String> {
        super::validation::validate_point(goal)?;
        let cell = self.containing_cell(goal);
        let decision = match cell {
            None => GoalDecision::FootprintBlocked,
            Some(cell) => {
                if !self.segment_clear(goal, goal)? {
                    GoalDecision::FootprintBlocked
                } else if !self.segment_clear(self.center(cell), goal)? {
                    GoalDecision::LinkBlocked
                } else {
                    GoalDecision::Clear
                }
            }
        };
        Ok((
            cell.map(|cell| cell[1] * self.map.width + cell[0]),
            decision,
        ))
    }

    /// Capture a reverse field reusable across arbitrary starts and cost limits.
    /// One work unit expands at most 256 cells, with four reverse edges each.
    pub fn capture_destination_field_job(
        &self,
        goal: [f32; 2],
    ) -> Result<
        (
            NavigationDestinationFieldJobInput2d,
            NavigationDestinationFieldJobProgress2d,
        ),
        String,
    > {
        let (goal_cell, goal_decision) = self.goal_decision(goal)?;
        let input = NavigationDestinationFieldJobInput2d {
            width: self.map.width,
            height: self.map.height,
            costs: self.eligible.costs.clone(),
            frame: self.frame,
            profile: self.profile,
            excluded_cells: self.exclusions.clone(),
            goal,
            goal_cell,
            goal_decision,
            source_hash: self.source_hash.clone(),
            preparation_hash: self.preparation_hash.clone(),
        };
        let mut progress = NavigationDestinationFieldJobProgress2d {
            done: false,
            distances: vec![UNSEEN; input.costs.len()],
            heap: Vec::new(),
            positions: vec![ABSENT; input.costs.len()],
            settled_cells: 0,
        };
        if goal_decision == GoalDecision::Clear {
            let goal = goal_cell.unwrap();
            progress.distances[usize::from(goal)] = 0;
            progress.update(goal);
        }
        Ok((input, progress))
    }

    /// Certify all labels in linear time, including every unreachable cell. This
    /// checks captured graph/endpoint provenance before creating a private token.
    pub fn certify_destination_field(
        &self,
        input: &NavigationDestinationFieldJobInput2d,
        field: &NavigationDestinationField2d,
    ) -> Result<ValidatedNavigationDestinationField2d, String> {
        validation::validate_input(input)?;
        if !input.matches_prepared(self, input.goal) {
            return Err("Destination field capture differs from prepared source".into());
        }
        validation::validate_field(input, field)?;
        Ok(ValidatedNavigationDestinationField2d {
            input: input.clone(),
            field: field.clone(),
        })
    }
}
impl ValidatedNavigationDestinationField2d {
    pub fn settled_cells(&self) -> u32 {
        self.field.settled_cells
    }
    /// Extract at most 512 route cells. Compatibility is O(1); certification is
    /// never replayed per follower. Positive weights make optimal labels decrease
    /// strictly, so canonical row-major successor selection cannot cycle.
    pub fn route(
        &self,
        prepared: &PreparedNavigation2d,
        start: [f32; 2],
        max_cost: u32,
    ) -> Result<NavigationRouteResult2d, String> {
        super::validation::validate_point(start)?;
        super::validation::validate_cost(max_cost)?;
        if prepared.source_hash != self.input.source_hash
            || prepared.preparation_hash != self.input.preparation_hash
        {
            return Err("Certified destination field does not match prepared source".into());
        }
        let goal = self.input.goal;
        let mut result = NavigationRouteResult2d {
            source_hash: self.input.source_hash.clone(),
            preparation_hash: self.input.preparation_hash.clone(),
            query: NavigationQuery2d {
                start,
                goal,
                profile: self.input.profile,
                excluded_cells: self.input.excluded_cells.clone(),
                max_cost,
            },
            status: NavigationRouteStatus2d::StartBlocked,
            reason: "Start footprint is outside or blocked".into(),
            route: None,
        };
        let Some(start_cell) = prepared.containing_cell(start) else {
            return Ok(result);
        };
        if !prepared.segment_clear(start, start)? {
            return Ok(result);
        }
        if start == goal {
            result.status = NavigationRouteStatus2d::Found;
            result.reason = "Identical endpoints are clear".into();
            result.route = Some(NavigationRoute2d {
                cells: vec![start_cell],
                waypoints: vec![start],
                cost: 0,
            });
            return Ok(result);
        }
        if !prepared.segment_clear(start, prepared.center(start_cell))? {
            result.reason = "Start link to its cell center is blocked".into();
            return Ok(result);
        }
        if self.input.goal_decision != GoalDecision::Clear {
            result.status = NavigationRouteStatus2d::GoalBlocked;
            result.reason = if self.input.goal_decision == GoalDecision::LinkBlocked {
                "Goal link from its cell center is blocked"
            } else {
                "Goal footprint is outside or blocked"
            }
            .into();
            return Ok(result);
        }
        let mut cursor = start_cell[1] * self.input.width + start_cell[0];
        let cost = self.field.distances[usize::from(cursor)];
        if cost == UNSEEN || cost > max_cost {
            result.status = NavigationRouteStatus2d::Unreachable;
            result.reason = "No center route within max_cost".into();
            return Ok(result);
        }
        let mut cells = Vec::new();
        loop {
            cells.push(self.input.cell(cursor));
            if cells.len() > MAX_NAVIGATION_PATH_CELLS2D {
                result.status = NavigationRouteStatus2d::RouteLimit;
                result.reason = "Route exceeds 512 cells".into();
                return Ok(result);
            }
            if Some(cursor) == self.input.goal_cell {
                break;
            }
            cursor = self
                .input
                .neighbors(cursor)
                .find(|neighbor| {
                    self.input.costs[usize::from(*neighbor)] != 0
                        && self.field.distances[usize::from(*neighbor)]
                            .checked_add(u32::from(self.input.costs[usize::from(*neighbor)]))
                            == Some(self.field.distances[usize::from(cursor)])
                })
                .ok_or("Certified destination field lacks optimal successor")?;
        }
        let mut waypoints = vec![start];
        for point in cells
            .iter()
            .map(|cell| prepared.center(*cell))
            .chain([goal])
        {
            if waypoints.last() != Some(&point) {
                waypoints.push(point);
            }
        }
        result.status = NavigationRouteStatus2d::Found;
        result.reason = "Weighted center route found".into();
        result.route = Some(NavigationRoute2d {
            cells,
            waypoints,
            cost,
        });
        Ok(result)
    }
}

/// Explicit registration preserves all existing synchronous and individual-job
/// routing semantics. No live world or physical follower is accessed here.
pub struct NavigationDestinationFieldJob2d;
impl RuntimeJob for NavigationDestinationFieldJob2d {
    type Input = NavigationDestinationFieldJobInput2d;
    type Progress = NavigationDestinationFieldJobProgress2d;
    type Output = NavigationDestinationField2d;
    fn reserved_bytes(input: &Self::Input) -> Result<usize, String> {
        let input_bytes =
            serde_json::to_vec(&serde_json::to_value(input).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?
                .len();
        let packed = |bytes: usize| bytes.div_ceil(3) * 4;
        // Active: distances + heap + positions. Terminal: distances in both
        // progress and output. Allow metadata without enlarging the 512KiB cap.
        Ok(input_bytes + 2 * packed(input.costs.len() * 4) + 12_288)
    }
    fn validate_input(input: &Self::Input) -> Result<(), String> {
        validation::validate_input(input)
    }
    fn validate_progress(input: &Self::Input, progress: &Self::Progress) -> Result<(), String> {
        validation::validate_progress(input, progress)
    }
    fn validate_output(
        input: &Self::Input,
        progress: &Self::Progress,
        output: &Self::Output,
    ) -> Result<(), String> {
        if !progress.done
            || output.distances != progress.distances
            || output.settled_cells != progress.settled_cells
        {
            return Err("Destination field output differs from completed progress".into());
        }
        validation::validate_field(input, output)
    }
    fn step(
        input: &Self::Input,
        progress: &Self::Progress,
    ) -> Result<JobStep<Self::Progress, Self::Output>, String> {
        if progress.done {
            return Err("Completed destination field cannot receive more work".into());
        }
        let mut next = progress.clone();
        for _ in 0..NAVIGATION_DESTINATION_FIELD_JOB_WORK2D {
            let Some(index) = next.pop() else {
                break;
            };
            next.settled_cells += 1;
            // Reversing u -> v must retain forward entering weight cost(v).
            let distance =
                next.distances[usize::from(index)] + u32::from(input.costs[usize::from(index)]);
            for neighbor in input.neighbors(index) {
                let target = usize::from(neighbor);
                if input.costs[target] != 0
                    && next.positions[target] != SETTLED
                    && distance < next.distances[target]
                {
                    next.distances[target] = distance;
                    next.update(neighbor);
                }
            }
        }
        if next.heap.is_empty() {
            next.done = true;
            next.positions.clear();
            let output = NavigationDestinationField2d {
                distances: next.distances.clone(),
                settled_cells: next.settled_cells,
            };
            Ok(JobStep::Complete {
                progress: next,
                output,
            })
        } else {
            Ok(JobStep::Continue(next))
        }
    }
}
