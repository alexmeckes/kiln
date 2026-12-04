//! Start-independent reverse portal/link search. Labels minimize reverse-added
//! distance, then hop count, then successor UUID order. Hop count makes zero-cost
//! portal cycles well founded without changing or quantizing geometric costs.
use super::*;
#[path = "navigation_destination_validation.rs"]
mod validation;

pub const NAVIGATION_DESTINATION_FIELD_JOB: &str = "engine.navigation_destination_field3d@1";
pub fn navigation_destination_field_descriptor() -> serde_json::Value {
    json!({"version":1,"algorithm":"reverse_portal_link_dijkstra",
        "ties":"reverse_f32_distance_then_hops_then_successor_uuid",
        "work_unit":{"max_frontier_or_edge_operations":NAVIGATION_ROUTE_JOB_WORK},
        "capture":"exact_goal_profile_exclusions_traversal_source; independent_of_start",
        "certificate":"complete_bellman_labels_and_strictly_decreasing_hops",
        "max_visited":"extracted_route_states; not_forward_search_visits"})
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationDestinationFieldInput {
    graph: NavigationRouteJobInput,
    // Each directed arrival has one originating region. Grouped predecessors
    // avoid materializing the quadratic turn graph at high-degree junctions.
    origins: Vec<Option<usize>>,
    arrivals: Vec<Vec<usize>>,
}
type Label = (Cost, u32);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationDestinationField {
    labels: Vec<Option<Label>>,
    next: Vec<Option<usize>>,
    pub operations: u64,
    pub settled: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationDestinationFieldProgress {
    field: NavigationDestinationField,
    settled: Vec<bool>,
    frontier: BTreeSet<(Label, usize)>,
    expansion: Option<(usize, usize)>,
    done: bool,
}
/// Private certificate, recreated after decoding. Never accept labels merely
/// because they deserialize or because a job reports completion.
#[derive(Clone, Debug)]
pub struct ValidatedNavigationDestinationField {
    input: NavigationDestinationFieldInput,
    field: NavigationDestinationField,
}
pub struct NavigationDestinationFieldJob;

impl NavigationDestinationFieldInput {
    pub fn source_hash(&self) -> &str {
        &self.graph.base.source_hash
    }
    pub fn request(&self) -> &NavigationRouteRequest {
        &self.graph.base.request
    }
    fn terminal(&self, node: usize) -> Option<Label> {
        (self.graph.nodes[node].1.is_some()
            && Some(self.graph.nodes[node].0) == self.graph.goal_region)
            .then(|| {
                (
                    Cost(
                        Vec3::from_array(self.graph.nodes[node].2).distance(Vec3::from_array(
                            self.graph.base.goal.projection.as_ref().unwrap().point,
                        )),
                    ),
                    0,
                )
            })
    }
    fn edge(&self, from: usize, to: usize, tail: Label) -> Label {
        (Cost(self.graph.cost(from, to, 0.) + tail.0.0), tail.1 + 1)
    }
    fn predecessors(&self, node: usize) -> &[usize] {
        self.origins[node].map_or(&[], |region| self.arrivals[region].as_slice())
    }
    pub fn matches_prepared(&self, prepared: &PreparedNavigation) -> Result<bool, String> {
        Ok(prepared
            .capture_destination_field(self.request())
            .map_err(|e| e.to_string())?
            .0
            == *self)
    }
}
impl PreparedNavigation {
    /// Capture filtered connectivity without searching. Start and extraction
    /// budget do not participate in a destination field's identity.
    pub fn capture_destination_field(
        &self,
        request: &NavigationRouteRequest,
    ) -> Result<
        (
            NavigationDestinationFieldInput,
            NavigationDestinationFieldProgress,
        ),
        NavigationError,
    > {
        // Validate the caller's entire request before normalizing sharing keys.
        initialize_route(&self.bake, request)?;
        let mut query = request.clone();
        query.start = query.goal;
        query.max_visited = MAX_NAVIGATION_VISITED;
        let (mut graph, _) = self.capture_route_job(&query)?;
        let allowed = eligible(&self.bake, &query.profile, &query.excluded_regions);
        for (i, id) in graph.regions.iter().enumerate() {
            if !allowed.contains(id.as_str()) {
                graph.exits[i].clear();
            }
        }
        let mut origins = vec![None; graph.nodes.len()];
        for (region, exits) in graph.exits.iter().enumerate() {
            for node in exits {
                origins[*node] = Some(region);
            }
        }
        let mut arrivals = vec![Vec::new(); graph.regions.len()];
        for (node, (region, entry, _)) in graph.nodes.iter().enumerate() {
            if entry.is_some() {
                arrivals[*region].push(node);
            }
        }
        let input = NavigationDestinationFieldInput {
            graph,
            origins,
            arrivals,
        };
        let n = input.graph.nodes.len();
        let mut progress = NavigationDestinationFieldProgress {
            field: NavigationDestinationField {
                labels: vec![None; n],
                next: vec![None; n],
                operations: 0,
                settled: 0,
            },
            settled: vec![false; n],
            frontier: BTreeSet::new(),
            expansion: None,
            done: false,
        };
        for node in 0..n {
            if let Some(label) = input.terminal(node) {
                progress.field.labels[node] = Some(label);
                progress.frontier.insert((label, node));
            }
        }
        Ok((input, progress))
    }
    pub fn certify_destination_field(
        &self,
        input: &NavigationDestinationFieldInput,
        field: &NavigationDestinationField,
    ) -> Result<ValidatedNavigationDestinationField, String> {
        if !input.matches_prepared(self)? {
            return Err("Destination field capture differs from admitted geometry".into());
        }
        validation::field(input, field)?;
        Ok(ValidatedNavigationDestinationField {
            input: input.clone(),
            field: field.clone(),
        })
    }
}
impl NavigationDestinationFieldProgress {
    pub fn operations(&self) -> u64 {
        self.field.operations
    }
    fn operation(&mut self, input: &NavigationDestinationFieldInput) {
        self.field.operations += 1;
        if let Some((node, edge)) = self.expansion {
            if let Some(&from) = input.predecessors(node).get(edge) {
                self.expansion = Some((node, edge + 1));
                if self.settled[from] {
                    return;
                }
                let candidate = input.edge(from, node, self.field.labels[node].unwrap());
                let old = self.field.labels[from];
                if old.is_none_or(|v| candidate < v)
                    || old == Some(candidate) && self.field.next[from].is_some_and(|v| node < v)
                {
                    if let Some(old) = old {
                        self.frontier.remove(&(old, from));
                    }
                    self.field.labels[from] = Some(candidate);
                    self.field.next[from] = Some(node);
                    self.frontier.insert((candidate, from));
                }
            } else {
                self.expansion = None;
            }
        } else if let Some((_, node)) = self.frontier.pop_first() {
            self.settled[node] = true;
            self.field.settled += 1;
            self.expansion = Some((node, 0));
        } else {
            self.done = true;
        }
    }
}
impl ValidatedNavigationDestinationField {
    /// Extraction visits only the selected successor chain and the start
    /// region's exits. It neither searches nor validates the full graph again.
    pub fn route(
        &self,
        prepared: &PreparedNavigation,
        request: &NavigationRouteRequest,
    ) -> Result<NavigationRoute, String> {
        let mut normalized = request.clone();
        normalized.start = normalized.goal;
        normalized.max_visited = MAX_NAVIGATION_VISITED;
        if self.input.source_hash() != prepared.bake.source_hash
            || self.input.request() != &normalized
        {
            return Err("Destination field does not match route geometry/profile/goal".into());
        }
        let (_, mut route) =
            initialize_route(&prepared.bake, request).map_err(|e| e.to_string())?;
        let (Some(start), Some(goal)) = (
            route.start.projection.clone(),
            route.goal.projection.clone(),
        ) else {
            return Ok(route);
        };
        let graph = &self.input.graph;
        let region = graph
            .regions
            .binary_search(&start.region)
            .map_err(|_| "Start region missing")?;
        let start_node = prepared.routes.starts[&start.region];
        let mut best = if start.region == goal.region {
            Some((
                (
                    Cost(Vec3::from_array(start.point).distance(Vec3::from_array(goal.point))),
                    0,
                ),
                None,
            ))
        } else {
            None
        };
        for &to in &graph.exits[region] {
            if let Some(tail) = self.field.labels[to] {
                let origin = Vec3::from_array(start.point);
                let target = Vec3::from_array(graph.nodes[to].2);
                let edge = graph.entries[graph.nodes[to].1.unwrap()].1.map_or_else(
                    || origin.distance(target),
                    |(entry, extra)| {
                        origin.distance(Vec3::from_array(entry))
                            + Vec3::from_array(entry).distance(target)
                            + extra
                    },
                );
                let candidate = ((Cost(edge + tail.0.0), tail.1 + 1), Some(to));
                if best.is_none_or(|old| candidate < old) {
                    best = Some(candidate);
                }
            }
        }
        let Some((label, mut next)) = best else {
            return Ok(route);
        };
        let states = label.1 + 1;
        route.visited = states.min(request.max_visited);
        if states > request.max_visited {
            route.status = NavigationRouteStatus::BudgetExceeded;
            route.reason = "Shared destination route exceeds extracted-state budget".into();
            return Ok(route);
        }
        let mut indices = Vec::with_capacity(states as usize);
        indices.push(start_node);
        // The certificate proves strict hop descent even at zero-length portals.
        while let Some(node) = next {
            indices.push(node);
            next = self.field.next[node];
        }
        fill_path_indices(&prepared.bake, &prepared.routes, &mut route, &indices);
        route.status = NavigationRouteStatus::Found;
        route.distance = label.0.0;
        route.reason =
            "Shared destination route: reverse-added distance, hop count, successor UUID ties"
                .into();
        Ok(route)
    }
}
impl RuntimeJob for NavigationDestinationFieldJob {
    type Input = NavigationDestinationFieldInput;
    type Progress = NavigationDestinationFieldProgress;
    type Output = NavigationDestinationField;
    fn reserved_bytes(input: &Self::Input) -> Result<usize, String> {
        Ok(serde_json::to_vec(input).map_err(|e| e.to_string())?.len()
            + input.graph.nodes.len() * 112
            + 8192)
    }
    fn validate_input(input: &Self::Input) -> Result<(), String> {
        validation::input(input)
    }
    fn validate_progress(input: &Self::Input, p: &Self::Progress) -> Result<(), String> {
        validation::progress(input, p)
    }
    fn validate_output(
        input: &Self::Input,
        p: &Self::Progress,
        out: &Self::Output,
    ) -> Result<(), String> {
        if !p.done || &p.field != out {
            return Err("Destination field output differs from continuation".into());
        }
        validation::field(input, out)
    }
    fn step(
        input: &Self::Input,
        p: &Self::Progress,
    ) -> Result<JobStep<Self::Progress, Self::Output>, String> {
        let mut next = p.clone();
        for _ in 0..NAVIGATION_ROUTE_JOB_WORK {
            if next.done {
                break;
            }
            next.operation(input);
        }
        Ok(if next.done {
            JobStep::Complete {
                output: next.field.clone(),
                progress: next,
            }
        } else {
            JobStep::Continue(next)
        })
    }
}
