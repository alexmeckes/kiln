//! Deterministic projection and portal/link-state search. Walking segments stay
//! inside convex regions; explicitly marked link segments require physical traversal.
use super::*;
use geometry::{clearance, closest_edge, error, inside, point, validate_baked_input};
use glam::Vec3;

#[path = "navigation_job.rs"]
mod job;
pub use job::*;

fn validate_query(
    bake: &NavigationBake,
    profile: &NavigationQueryProfile,
    max_distance: f32,
    excluded: &BTreeSet<String>,
) -> Result<(), NavigationError> {
    clearance(NavigationClearance {
        radius: profile.radius,
        height: profile.height,
    })?;
    if !profile.max_slope_degrees.is_finite() || !(0.0..=89.).contains(&profile.max_slope_degrees) {
        return Err(error(
            "slope_bounds",
            "/profile/max_slope_degrees",
            "Maximum slope must be finite and within 0..89 degrees",
        ));
    }
    if !max_distance.is_finite() || !(0.0..=100000.).contains(&max_distance) {
        return Err(error(
            "projection_bounds",
            "/max_projection_distance",
            "Projection limit must be finite and within 0..100000 metres",
        ));
    }
    if excluded.len() > MAX_NAVIGATION_REGIONS
        || excluded.iter().any(|id| !bake.regions.contains_key(id))
    {
        return Err(error(
            "excluded_region",
            "/excluded_regions",
            "Excluded IDs must name existing regions within the mesh budget",
        ));
    }
    Ok(())
}
fn is_eligible(
    id: &str,
    region: &NavigationBakedRegion,
    profile: &NavigationQueryProfile,
    excluded: &BTreeSet<String>,
) -> bool {
    !excluded.contains(id)
        && profile.radius <= region.clearance.radius
        && profile.height <= region.clearance.height
        && region.slope_degrees <= profile.max_slope_degrees
}
fn eligible<'a>(
    bake: &'a NavigationBake,
    profile: &NavigationQueryProfile,
    excluded: &BTreeSet<String>,
) -> BTreeSet<&'a str> {
    bake.regions
        .iter()
        .filter(|(id, r)| is_eligible(id, r, profile, excluded))
        .map(|(id, _)| id.as_str())
        .collect()
}
fn closest(region: &NavigationBakedRegion, p: Vec3) -> Vec3 {
    let normal = Vec3::from_array(region.normal);
    let projected = p - normal * (p - Vec3::from_array(region.vertices[0])).dot(normal);
    if inside(region, projected) {
        return projected;
    }
    region
        .vertices
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let pt = closest_edge(
                p,
                Vec3::from_array(*a),
                Vec3::from_array(region.vertices[(i + 1) % region.vertices.len()]),
            );
            (pt, pt.distance_squared(p))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("Validated polygon has edges")
        .0
}
fn projection_report(
    nearest: Option<(&str, [f32; 3], f32)>,
    eligible_regions: u32,
    max_distance: f32,
) -> NavigationProjectionReport {
    let distance = nearest.map(|(_, _, distance)| distance);
    let status = match distance {
        None => NavigationProjectionStatus::NoEligibleRegion,
        Some(distance) if distance > max_distance => {
            NavigationProjectionStatus::OutsideProjectionLimit
        }
        Some(_) => NavigationProjectionStatus::Projected,
    };
    NavigationProjectionReport {
        status,
        projection: if status == NavigationProjectionStatus::Projected {
            nearest.map(|(id, point, distance)| NavigationProjection {
                region: id.to_owned(),
                point,
                distance,
            })
        } else {
            None
        },
        closest_distance: distance,
        eligible_regions,
    }
}
fn project(
    bake: &NavigationBake,
    allowed: &BTreeSet<&str>,
    p: Vec3,
    max_distance: f32,
) -> NavigationProjectionReport {
    let nearest = allowed
        .iter()
        .map(|&id| {
            let projected = closest(&bake.regions[id], p);
            (id, projected.to_array(), projected.distance(p))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(b.0)));
    projection_report(nearest, allowed.len() as u32, max_distance)
}

pub fn project_navigation(
    bake: &NavigationBake,
    profile: &NavigationQueryProfile,
    position: [f32; 3],
    max_distance: f32,
    excluded: &BTreeSet<String>,
) -> Result<NavigationProjectionReport, NavigationError> {
    validate_baked_input(bake)?;
    project_prepared(bake, profile, position, max_distance, excluded)
}

pub(super) fn project_prepared(
    bake: &NavigationBake,
    profile: &NavigationQueryProfile,
    position: [f32; 3],
    max_distance: f32,
    excluded: &BTreeSet<String>,
) -> Result<NavigationProjectionReport, NavigationError> {
    validate_query(bake, profile, max_distance, excluded)?;
    let p = point(position)?;
    let mut eligible_regions = 0u32;
    let mut nearest: Option<(&str, [f32; 3], f32)> = None;
    for (id, region) in &bake.regions {
        if !is_eligible(id, region, profile, excluded) {
            continue;
        }
        eligible_regions += 1;
        let projected = closest(region, p);
        let candidate = (id.as_str(), projected.to_array(), projected.distance(p));
        if nearest.as_ref().is_none_or(|best| {
            candidate
                .2
                .total_cmp(&best.2)
                .then_with(|| candidate.0.cmp(best.0))
                .is_lt()
        }) {
            nearest = Some(candidate);
        }
    }
    Ok(projection_report(nearest, eligible_regions, max_distance))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct State {
    region: String,
    entry: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct RegionExits {
    portals: Vec<(String, usize)>,
    links: Vec<(String, usize)>,
}

#[derive(Clone, Debug, Default)]
struct IndexedRegionExits {
    portals: Vec<(usize, usize, Vec3)>,
    links: Vec<(String, usize, usize)>,
}

/// Only admitted immutable geometry may build this index. State indices follow
/// the original (region UUID, optional arrival UUID) ordering, including a start
/// state for each region. Numeric ties therefore retain the old search order.
/// Unused start states are never enqueued. All storage is bounded by mesh limits.
#[derive(Clone, Debug)]
pub(super) struct RouteGraph {
    states: Vec<State>,
    starts: BTreeMap<String, usize>,
    exits: BTreeMap<String, RegionExits>,
    region_indices: BTreeMap<String, usize>,
    state_region: Vec<usize>,
    state_entry_point: Vec<Option<Vec3>>,
    region_exits: Vec<IndexedRegionExits>,
}

impl RouteGraph {
    pub(super) fn new(bake: &NavigationBake) -> Self {
        let mut states: BTreeSet<State> = bake
            .regions
            .keys()
            .map(|region| State {
                region: region.clone(),
                entry: None,
            })
            .collect();
        let region_indices: BTreeMap<String, usize> = bake
            .regions
            .keys()
            .enumerate()
            .map(|(i, region)| (region.clone(), i))
            .collect();
        let mut exits: BTreeMap<String, RegionExits> = bake
            .regions
            .keys()
            .map(|region| (region.clone(), RegionExits::default()))
            .collect();
        let mut region_exits = vec![IndexedRegionExits::default(); bake.regions.len()];
        for (id, portal) in &bake.portals {
            states.insert(State {
                region: portal.to.clone(),
                entry: Some(id.clone()),
            });
            if portal.bidirectional {
                states.insert(State {
                    region: portal.from.clone(),
                    entry: Some(id.clone()),
                });
            }
        }
        for (id, link) in &bake.links {
            states.insert(State {
                region: link.to.clone(),
                entry: Some(id.clone()),
            });
        }
        let states: Vec<_> = states.into_iter().collect();
        let state_region: Vec<usize> = states.iter().map(|s| region_indices[&s.region]).collect();
        let state_entry_point: Vec<Option<Vec3>> = states
            .iter()
            .map(|s| {
                s.entry.as_ref().map(|id| {
                    bake.portals
                        .get(id)
                        .map_or_else(|| Vec3::from_array(bake.links[id].exit), midpoint)
                })
            })
            .collect();
        let index = |region: &str, entry: Option<&str>| {
            states
                .binary_search_by(|s| {
                    s.region
                        .as_str()
                        .cmp(region)
                        .then_with(|| s.entry.as_deref().cmp(&entry))
                })
                .expect("Indexed admitted state")
        };
        let starts = bake
            .regions
            .keys()
            .map(|region| (region.clone(), index(region, None)))
            .collect();
        // Preserve UUID iteration order and portals-before-links relaxation.
        for (id, portal) in &bake.portals {
            let mid = midpoint(portal);
            let from_region = region_indices[&portal.from];
            let to_region = region_indices[&portal.to];
            let to_state = index(&portal.to, Some(id));
            exits
                .get_mut(&portal.from)
                .unwrap()
                .portals
                .push((id.clone(), to_state));
            region_exits[from_region]
                .portals
                .push((to_state, to_region, mid));
            if portal.bidirectional {
                let from_state = index(&portal.from, Some(id));
                exits
                    .get_mut(&portal.to)
                    .unwrap()
                    .portals
                    .push((id.clone(), from_state));
                region_exits[to_region]
                    .portals
                    .push((from_state, from_region, mid));
            }
        }
        for (id, link) in &bake.links {
            let from_region = region_indices[&link.from];
            let to_region = region_indices[&link.to];
            let to_state = index(&link.to, Some(id));
            exits
                .get_mut(&link.from)
                .unwrap()
                .links
                .push((id.clone(), to_state));
            region_exits[from_region]
                .links
                .push((id.clone(), to_state, to_region));
        }
        Self {
            states,
            starts,
            exits,
            region_indices,
            state_region,
            state_entry_point,
            region_exits,
        }
    }
}

/// Match f32::total_cmp from the original scan, including signed zero.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Cost(f32);
impl PartialEq for Cost {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0).is_eq()
    }
}
impl Eq for Cost {}
impl PartialOrd for Cost {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Cost {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Search {
    costs: Vec<Option<f32>>,
    settled: Vec<bool>,
    predecessors: Vec<Option<usize>>,
    frontier: BTreeSet<(Cost, usize)>,
}
impl Search {
    fn new(states: usize, start: usize) -> Self {
        let mut search = Self {
            costs: vec![None; states],
            settled: vec![false; states],
            predecessors: vec![None; states],
            frontier: BTreeSet::new(),
        };
        search.costs[start] = Some(0.);
        search.frontier.insert((Cost(0.), start));
        search
    }
    fn relax(&mut self, from: usize, to: usize, candidate: f32) {
        if self.settled[to] || !self.costs[to].is_none_or(|old| candidate < old) {
            return;
        }
        if let Some(old) = self.costs[to] {
            // Decrease-key removes the previous entry: no stale heap records,
            // and frontier storage never exceeds the admitted state count.
            self.frontier.remove(&(Cost(old), to));
        }
        self.costs[to] = Some(candidate);
        self.predecessors[to] = Some(from);
        self.frontier.insert((Cost(candidate), to));
    }
}
fn midpoint(portal: &NavigationPortal) -> Vec3 {
    (Vec3::from_array(portal.endpoints[0]) + Vec3::from_array(portal.endpoints[1])) * 0.5
}
fn state_point(bake: &NavigationBake, state: &State, start: Vec3) -> Vec3 {
    state.entry.as_ref().map_or(start, |id| {
        bake.portals
            .get(id)
            .map_or_else(|| Vec3::from_array(bake.links[id].exit), midpoint)
    })
}
fn fill_path(
    bake: &NavigationBake,
    graph: &RouteGraph,
    result: &mut NavigationRoute,
    end: usize,
    predecessors: &[Option<usize>],
) {
    let mut indices = vec![end];
    while let Some(previous) = predecessors[*indices.last().expect("Nonempty path")] {
        indices.push(previous);
    }
    indices.reverse();
    fill_path_indices(bake, graph, result, &indices);
}
fn fill_path_indices(
    bake: &NavigationBake,
    graph: &RouteGraph,
    result: &mut NavigationRoute,
    indices: &[usize],
) {
    let states: Vec<_> = indices.iter().map(|index| &graph.states[*index]).collect();
    result.waypoints.push(
        result
            .start
            .projection
            .as_ref()
            .expect("Accepted start")
            .point,
    );
    for pair in states.windows(2) {
        let portal = pair[1].entry.as_ref().expect("Arrival has portal");
        if let Some(link) = bake.links.get(portal) {
            result.regions.push(pair[0].region.clone());
            result.waypoints.push(link.entry);
            result
                .traversals
                .insert(result.waypoints.len() - 1, portal.clone());
            result.regions.push(pair[0].region.clone());
            result.waypoints.push(link.exit);
        } else {
            result.regions.push(pair[0].region.clone());
            result.portals.push(portal.clone());
            result
                .waypoints
                .push(midpoint(&bake.portals[portal]).to_array());
        }
    }
    result
        .regions
        .push(states.last().expect("Nonempty path").region.clone());
    result.waypoints.push(
        result
            .goal
            .projection
            .as_ref()
            .expect("Accepted goal")
            .point,
    );
}
/// Minimum length within the explicit portal-midpoint graph. The search state is
/// an arrival portal AND region, so the cost of the next segment is well-defined.
/// A route is not globally shortest over continuous portal crossing positions.
pub fn route_navigation(
    bake: &NavigationBake,
    request: &NavigationRouteRequest,
) -> Result<NavigationRoute, NavigationError> {
    validate_baked_input(bake)?;
    route_prepared(bake, &RouteGraph::new(bake), request)
}

fn initialize_route<'a>(
    bake: &'a NavigationBake,
    request: &NavigationRouteRequest,
) -> Result<(BTreeSet<&'a str>, NavigationRoute), NavigationError> {
    validate_query(
        bake,
        &request.profile,
        request.max_projection_distance,
        &request.excluded_regions,
    )?;
    if let Some(capabilities) = &request.traversal {
        capabilities
            .validate()
            .map_err(|message| error("traversal_capabilities", "/traversal", &message))?;
    }
    if request.excluded_links.len() > crate::MAX_NAVIGATION_LINKS
        || request
            .excluded_links
            .iter()
            .any(|id| !bake.links.contains_key(id))
    {
        return Err(error(
            "excluded_link",
            "/excluded_links",
            "Excluded link IDs must exist in the navigation mesh",
        ));
    }
    let raw_start = point(request.start)?;
    let raw_goal = point(request.goal)?;
    if request.max_visited == 0 || request.max_visited > MAX_NAVIGATION_VISITED {
        return Err(error(
            "search_budget",
            "/max_visited",
            "Visited-state budget must be 1..2561",
        ));
    }
    let allowed = eligible(bake, &request.profile, &request.excluded_regions);
    let mut result = NavigationRoute {
        traversals: BTreeMap::new(),
        source_hash: bake.source_hash.clone(),
        request: request.clone(),
        status: NavigationRouteStatus::Disconnected,
        reason:
            "No portal route connects the projected endpoints under this profile and exclusions"
                .into(),
        start: project(bake, &allowed, raw_start, request.max_projection_distance),
        goal: project(bake, &allowed, raw_goal, request.max_projection_distance),
        waypoints: Vec::new(),
        regions: Vec::new(),
        portals: Vec::new(),
        distance: 0.,
        visited: 0,
    };
    if result.start.projection.is_none() {
        result.status = NavigationRouteStatus::StartNotFound;
        result.reason = format!("Start projection rejected: {:?}", result.start.status);
    } else if result.goal.projection.is_none() {
        result.status = NavigationRouteStatus::GoalNotFound;
        result.reason = format!("Goal projection rejected: {:?}", result.goal.status);
    }
    Ok((allowed, result))
}

pub(super) fn route_prepared(
    bake: &NavigationBake,
    graph: &RouteGraph,
    request: &NavigationRouteRequest,
) -> Result<NavigationRoute, NavigationError> {
    let (allowed, mut result) = initialize_route(bake, request)?;
    let (Some(start), Some(goal)) = (
        result.start.projection.clone(),
        result.goal.projection.clone(),
    ) else {
        return Ok(result);
    };
    let start_point = Vec3::from_array(start.point);
    let goal_point = Vec3::from_array(goal.point);
    let goal_region = graph.region_indices[&goal.region];
    let mut allowed_mask = vec![false; graph.region_exits.len()];
    for &region in &allowed {
        if let Some(&idx) = graph.region_indices.get(region) {
            allowed_mask[idx] = true;
        }
    }
    let mut search = Search::new(graph.states.len(), graph.starts[&start.region]);
    let mut best_goal: Option<(f32, usize)> = None;
    while let Some((Cost(cost), current_index)) = search.frontier.pop_first() {
        if best_goal
            .as_ref()
            .is_some_and(|(goal_cost, _)| *goal_cost <= cost)
        {
            break;
        }
        if result.visited == request.max_visited {
            result.status = NavigationRouteStatus::BudgetExceeded;
            result.reason =
                "Visited-state budget exhausted before a minimum portal route was established"
                    .into();
            return Ok(result);
        }
        search.settled[current_index] = true;
        result.visited += 1;
        let current_point = graph.state_entry_point[current_index].unwrap_or(start_point);
        let current_region = graph.state_region[current_index];
        if current_region == goal_region {
            let final_cost = cost + current_point.distance(goal_point);
            if best_goal.as_ref().is_none_or(|(old, _)| final_cost < *old) {
                best_goal = Some((final_cost, current_index));
            }
        }
        let exits = &graph.region_exits[current_region];
        for &(target, target_region, portal_mid) in &exits.portals {
            if !allowed_mask[target_region] || search.settled[target] {
                continue;
            }
            let candidate = cost + current_point.distance(portal_mid);
            search.relax(current_index, target, candidate);
        }
        if let Some(capabilities) = &request.traversal {
            for (id, target, target_region) in &exits.links {
                if !allowed_mask[*target_region] || search.settled[*target] {
                    continue;
                }
                let link = &bake.links[id];
                if !link.enabled
                    || request.excluded_links.contains(id)
                    || request.profile.radius > link.clearance.radius
                    || request.profile.height > link.clearance.height
                    || crate::navigation_link_flight(link, capabilities).is_none()
                {
                    continue;
                }
                let entry = Vec3::from_array(link.entry);
                let candidate = cost
                    + current_point.distance(entry)
                    + entry.distance(Vec3::from_array(link.exit))
                    + link.extra_cost;
                search.relax(current_index, *target, candidate);
            }
        }
    }
    if let Some((distance, end)) = best_goal {
        result.status = NavigationRouteStatus::Found;
        result.reason="Minimum portal/link-anchor route; walking segments stay within center-safe regions and explicit traversal segments require physical execution".into();
        result.distance = distance;
        fill_path(bake, graph, &mut result, end, &search.predecessors);
    }
    Ok(result)
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn adjacency_retains_direction_and_id_order_without_global_edge_scans() {
        let id = |n: usize| format!("ed100000-0000-4000-8000-{n:012x}");
        let clearance = NavigationClearance {
            radius: 0.5,
            height: 2.,
        };
        let mut mesh = NavigationMesh {
            regions: BTreeMap::new(),
            portals: BTreeMap::new(),
            links: BTreeMap::new(),
        };
        for i in 0..32 {
            let x = i as f32;
            mesh.regions.insert(
                id(i),
                NavigationRegion {
                    vertices: vec![[x, 0., 0.], [x, 0., 1.], [x + 1., 0., 1.], [x + 1., 0., 0.]],
                    clearance,
                },
            );
            if i > 0 {
                mesh.portals.insert(
                    id(100 + i),
                    NavigationPortal {
                        from: id(i - 1),
                        to: id(i),
                        endpoints: [[x, 0., 0.], [x, 0., 1.]],
                        bidirectional: i % 2 == 0,
                    },
                );
            }
        }
        mesh.links.insert(
            id(200),
            NavigationLink {
                from: id(0),
                to: id(31),
                entry: [0.5, 0., 0.5],
                exit: [31.5, 0., 0.5],
                kind: crate::NavigationLinkKind::Ride,
                clearance,
                enabled: true,
                extra_cost: 0.,
            },
        );
        let bake = bake_navigation(&mesh).unwrap();
        let graph = RouteGraph::new(&bake);
        assert!(graph.states.windows(2).all(|pair| pair[0] < pair[1]));
        let mut examined = 0;
        for (region, exits) in &graph.exits {
            let expected: Vec<_> = bake
                .portals
                .iter()
                .filter_map(|(id, p)| {
                    let target = if &p.from == region {
                        &p.to
                    } else if p.bidirectional && &p.to == region {
                        &p.from
                    } else {
                        return None;
                    };
                    Some((id.clone(), target.clone()))
                })
                .collect();
            let actual: Vec<_> = exits
                .portals
                .iter()
                .map(|(id, target)| (id.clone(), graph.states[*target].region.clone()))
                .collect();
            assert_eq!(actual, expected);
            let expected_links: Vec<_> = bake
                .links
                .iter()
                .filter(|(_, l)| &l.from == region)
                .map(|(id, l)| (id.clone(), l.to.clone()))
                .collect();
            let actual_links: Vec<_> = exits
                .links
                .iter()
                .map(|(id, target)| (id.clone(), graph.states[*target].region.clone()))
                .collect();
            assert_eq!(actual_links, expected_links);
            examined += exits.portals.len() + exits.links.len();
        }
        // Count edges examined in one expansion per region: incidence, not all
        // edges times all regions. This check is independent of wall-clock load.
        assert_eq!(examined, 47);
        assert_eq!(
            bake.regions.len() * (bake.portals.len() + bake.links.len()),
            1024
        );
    }

    #[test]
    fn frontier_decrease_key_ties_and_settlement_are_bounded() {
        let mut search = Search::new(4, 0);
        assert_eq!(search.frontier.pop_first(), Some((Cost(0.), 0)));
        search.settled[0] = true;
        search.relax(0, 1, 8.);
        search.relax(0, 2, 4.);
        search.relax(0, 3, 4.);
        search.relax(2, 1, 4.);
        search.relax(3, 1, 4.); // Equal cost must retain the first predecessor.
        search.relax(1, 0, 0.); // Settled states never reopen.
        assert_eq!(search.frontier.len(), 3);
        assert_eq!(search.predecessors[1], Some(2));
        assert_eq!(search.frontier.pop_first(), Some((Cost(4.), 1)));
        assert_eq!(search.frontier.pop_first(), Some((Cost(4.), 2)));
        assert_eq!(search.frontier.pop_first(), Some((Cost(4.), 3)));
        assert!(search.frontier.is_empty());
        assert!(Cost(-0.) < Cost(0.));
    }

    #[test]
    fn repeated_improvements_replace_instead_of_accumulating_queue_entries() {
        let mut search = Search::new(2, 0);
        for cost in (1..1000).rev() {
            search.relax(0, 1, cost as f32);
            assert_eq!(search.frontier.len(), 2);
        }
        assert_eq!(search.frontier.pop_first(), Some((Cost(0.), 0)));
        assert_eq!(search.frontier.pop_first(), Some((Cost(1.), 1)));
        assert!(search.frontier.is_empty());
    }
}
