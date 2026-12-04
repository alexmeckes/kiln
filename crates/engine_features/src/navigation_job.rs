//! Captured 3D route search. Only the producer can certify capture provenance;
//! structural continuation validation is not a certificate of optimality.
use super::*;
use engine_core::jobs::{JobStep, RuntimeJob};

#[path = "navigation_destination_field.rs"]
mod destination_field;
pub use destination_field::*;

pub const NAVIGATION_ROUTE_JOB: &str = "engine.navigation_route3d@1";
/// One unit visits at most this many frontier, edge or predecessor operations.
pub const NAVIGATION_ROUTE_JOB_WORK: usize = 256;
const MAX_STATES: usize =
    MAX_NAVIGATION_REGIONS + 2 * MAX_NAVIGATION_PORTALS + crate::MAX_NAVIGATION_LINKS;

pub fn navigation_route_job_descriptor() -> serde_json::Value {
    json!({"version":1,"algorithm":"captured_portal_link_dijkstra_uuid_ties",
        "work_unit":{"max_frontier_edge_or_predecessor_operations":NAVIGATION_ROUTE_JOB_WORK},
        "input":"admitted_index_exact_projection_request_and_source_hash",
        "completion":"next_admitted_job_boundary; consumer_certifies_live_capture_and_canonical_result"})
}

type CapturedArrival = (String, Option<([f32; 3], f32)>);

// Tuples keep bounded queue records compact. Arrival entries name portals or
// links; link metadata is (entry point, extra cost), with exit at the node point.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteJobInput {
    base: NavigationRoute,
    regions: Vec<String>,
    entries: Vec<CapturedArrival>,
    nodes: Vec<(usize, Option<usize>, [f32; 3])>,
    exits: Vec<Vec<usize>>,
    start: Option<usize>,
    goal_region: Option<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
enum Phase {
    Search,
    Expand { node: usize, edge: usize },
    Reconstruct { cursor: usize },
    Done,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteJobProgress {
    phase: Phase,
    search: Search,
    visited: u32,
    operations: u64,
    best: Option<(f32, usize)>,
    reverse: Vec<usize>,
    output: Option<NavigationRouteJobOutput>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteJobOutput {
    status: NavigationRouteStatus,
    visited: u32,
    distance: f32,
    reverse: Vec<usize>,
}
pub struct NavigationRouteJob;

impl PreparedNavigation {
    /// Capture without executing search. Rebuild from source after restoration;
    /// do not treat caller-authored captured inputs as trusted geometry.
    pub fn capture_route_job(
        &self,
        request: &NavigationRouteRequest,
    ) -> Result<(NavigationRouteJobInput, NavigationRouteJobProgress), NavigationError> {
        let (allowed, base) = initialize_route(&self.bake, request)?;
        let regions: Vec<_> = self.bake.regions.keys().cloned().collect();
        let entries: Vec<_> = self
            .bake
            .portals
            .keys()
            .map(|id| (id.clone(), None))
            .chain(
                self.bake
                    .links
                    .iter()
                    .map(|(id, l)| (id.clone(), Some((l.entry, l.extra_cost)))),
            )
            .collect();
        let entry_indices: BTreeMap<_, _> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.0.clone(), i))
            .collect();
        let start_point = base
            .start
            .projection
            .as_ref()
            .map_or(Vec3::ZERO, |s| Vec3::from_array(s.point));
        let nodes = self
            .routes
            .states
            .iter()
            .map(|s| {
                (
                    regions.binary_search(&s.region).unwrap(),
                    s.entry.as_ref().map(|id| entry_indices[id]),
                    state_point(&self.bake, s, start_point).to_array(),
                )
            })
            .collect();
        let exits = regions
            .iter()
            .map(|region| {
                let exits = &self.routes.exits[region];
                exits
                    .portals
                    .iter()
                    .filter(|(_, target)| {
                        allowed.contains(self.routes.states[*target].region.as_str())
                    })
                    .map(|(_, target)| *target)
                    .chain(
                        exits
                            .links
                            .iter()
                            .filter(|(id, target)| {
                                let link = &self.bake.links[id];
                                allowed.contains(self.routes.states[*target].region.as_str())
                                    && link.enabled
                                    && !request.excluded_links.contains(id)
                                    && request.profile.radius <= link.clearance.radius
                                    && request.profile.height <= link.clearance.height
                                    && request.traversal.as_ref().is_some_and(|c| {
                                        crate::navigation_link_flight(link, c).is_some()
                                    })
                            })
                            .map(|(_, target)| *target),
                    )
                    .collect()
            })
            .collect();
        let start = base
            .start
            .projection
            .as_ref()
            .map(|s| self.routes.starts[&s.region]);
        let goal_region = base
            .goal
            .projection
            .as_ref()
            .map(|s| regions.binary_search(&s.region).unwrap());
        let input = NavigationRouteJobInput {
            base,
            regions,
            entries,
            nodes,
            exits,
            start,
            goal_region,
        };
        let progress = NavigationRouteJobProgress {
            phase: Phase::Search,
            search: Search::new(input.nodes.len(), input.start.unwrap_or(0)),
            visited: 0,
            operations: 0,
            best: None,
            reverse: Vec::new(),
            output: None,
        };
        Ok((input, progress))
    }
}
impl NavigationRouteJobInput {
    pub fn request(&self) -> &NavigationRouteRequest {
        &self.base.request
    }
    pub fn source_hash(&self) -> &str {
        &self.base.source_hash
    }
    fn cost(&self, from: usize, to: usize, cost: f32) -> f32 {
        let origin = Vec3::from_array(self.nodes[from].2);
        let destination = Vec3::from_array(self.nodes[to].2);
        match self.entries[self.nodes[to].1.unwrap()].1 {
            Some((entry, extra)) => {
                cost + origin.distance(Vec3::from_array(entry))
                    + Vec3::from_array(entry).distance(destination)
                    + extra
            }
            None => cost + origin.distance(destination),
        }
    }
    /// Expand a validated compact result into the ordinary public report. A live
    /// consumer must still certify provenance and canonical routing before use.
    pub fn report(&self, output: &NavigationRouteJobOutput) -> Result<NavigationRoute, String> {
        validate_input(self)?;
        validate_result(self, output)?;
        let mut report = self.base.clone();
        report.status = output.status;
        report.visited = output.visited;
        report.distance = output.distance;
        match output.status {
            NavigationRouteStatus::Found => {
                report.reason = "Minimum portal/link-anchor route; walking segments stay within center-safe regions and explicit traversal segments require physical execution".into();
                report
                    .waypoints
                    .push(report.start.projection.as_ref().unwrap().point);
                let states: Vec<_> = output
                    .reverse
                    .iter()
                    .rev()
                    .map(|i| &self.nodes[*i])
                    .collect();
                for pair in states.windows(2) {
                    let entry = &self.entries[pair[1].1.unwrap()];
                    let region = &self.regions[pair[0].0];
                    if let Some((position, _)) = entry.1 {
                        report.regions.push(region.clone());
                        report.waypoints.push(position);
                        report
                            .traversals
                            .insert(report.waypoints.len() - 1, entry.0.clone());
                    } else {
                        report.portals.push(entry.0.clone());
                    }
                    report.regions.push(region.clone());
                    report.waypoints.push(pair[1].2);
                }
                report
                    .regions
                    .push(self.regions[states.last().unwrap().0].clone());
                report
                    .waypoints
                    .push(report.goal.projection.as_ref().unwrap().point);
            }
            NavigationRouteStatus::BudgetExceeded => {
                report.reason =
                    "Visited-state budget exhausted before a minimum portal route was established"
                        .into()
            }
            _ => {}
        }
        Ok(report)
    }
}
impl NavigationRouteJobProgress {
    pub fn operations(&self) -> u64 {
        self.operations
    }
    pub fn visited(&self) -> u32 {
        self.visited
    }
    fn finish(&mut self, status: NavigationRouteStatus) {
        let output = NavigationRouteJobOutput {
            status,
            visited: self.visited,
            distance: if status == NavigationRouteStatus::Found {
                self.best.unwrap().0
            } else {
                0.
            },
            reverse: self.reverse.clone(),
        };
        self.phase = Phase::Done;
        self.output = Some(output);
    }
    fn end_search(&mut self) {
        if let Some((_, cursor)) = self.best {
            self.phase = Phase::Reconstruct { cursor };
        } else {
            self.finish(NavigationRouteStatus::Disconnected);
        }
    }
    fn operation(&mut self, input: &NavigationRouteJobInput) {
        self.operations += 1;
        match self.phase {
            Phase::Search => {
                if input.start.is_none() || input.goal_region.is_none() {
                    self.finish(input.base.status);
                    return;
                }
                let Some((Cost(cost), index)) = self.search.frontier.first().copied() else {
                    self.end_search();
                    return;
                };
                if self.best.is_some_and(|(best, _)| best <= cost) {
                    self.end_search();
                    return;
                }
                if self.visited == input.base.request.max_visited {
                    self.finish(NavigationRouteStatus::BudgetExceeded);
                    return;
                }
                self.search.frontier.pop_first();
                self.search.settled[index] = true;
                self.visited += 1;
                if Some(input.nodes[index].0) == input.goal_region {
                    let final_cost = cost
                        + Vec3::from_array(input.nodes[index].2).distance(Vec3::from_array(
                            input.base.goal.projection.as_ref().unwrap().point,
                        ));
                    if self.best.is_none_or(|(old, _)| final_cost < old) {
                        self.best = Some((final_cost, index));
                    }
                }
                self.phase = Phase::Expand {
                    node: index,
                    edge: 0,
                };
            }
            Phase::Expand { node, edge } => {
                let edges = &input.exits[input.nodes[node].0];
                if let Some(to) = edges.get(edge) {
                    self.search.relax(
                        node,
                        *to,
                        input.cost(node, *to, self.search.costs[node].unwrap()),
                    );
                    self.phase = Phase::Expand {
                        node,
                        edge: edge + 1,
                    };
                } else {
                    self.phase = Phase::Search;
                }
            }
            Phase::Reconstruct { cursor } => {
                self.reverse.push(cursor);
                if let Some(parent) = self.search.predecessors[cursor] {
                    self.phase = Phase::Reconstruct { cursor: parent };
                } else {
                    self.finish(NavigationRouteStatus::Found);
                }
            }
            Phase::Done => {}
        }
    }
}

#[path = "navigation_job_validation.rs"]
mod validation;
use validation::{validate_input, validate_progress, validate_result};
impl RuntimeJob for NavigationRouteJob {
    type Input = NavigationRouteJobInput;
    type Progress = NavigationRouteJobProgress;
    type Output = NavigationRouteJobOutput;
    fn reserved_bytes(input: &Self::Input) -> Result<usize, String> {
        Ok(serde_json::to_vec(input).map_err(|e| e.to_string())?.len()
            + input.nodes.len() * 96
            + 8192)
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
        if progress.phase != Phase::Done || progress.output.as_ref() != Some(output) {
            return Err("Navigation3D output differs from completed continuation".into());
        }
        validate_result(input, output)
    }
    fn step(
        input: &Self::Input,
        progress: &Self::Progress,
    ) -> Result<JobStep<Self::Progress, Self::Output>, String> {
        let mut next = progress.clone();
        for _ in 0..NAVIGATION_ROUTE_JOB_WORK {
            if next.phase == Phase::Done {
                break;
            }
            next.operation(input);
        }
        Ok(if let Some(output) = next.output.clone() {
            JobStep::Complete {
                progress: next,
                output,
            }
        } else {
            JobStep::Continue(next)
        })
    }
}
