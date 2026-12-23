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
const MAX_NAV_REGION_SCRATCH_CAP: usize = MAX_NAVIGATION_REGIONS;
const MAX_NAV_STATE_SCRATCH_CAP: usize =
    MAX_NAVIGATION_REGIONS + 2 * MAX_NAVIGATION_PORTALS + crate::MAX_NAVIGATION_LINKS;
const MAX_NAV_OPEN_SCRATCH_CAP: usize = MAX_NAV_STATE_SCRATCH_CAP * 2;

fn cap_nav_vec<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to_fit();
    }
}

#[derive(Default)]
struct NavQueryScratch {
    allowed_mask: Vec<bool>,
    costs: Vec<Option<f32>>,
    settled: Vec<bool>,
    predecessors: Vec<Option<usize>>,
    open: std::collections::BinaryHeap<std::cmp::Reverse<(Cost, usize)>>,
    path_indices: Vec<usize>,
}

impl NavQueryScratch {
    #[inline]
    fn relax(&mut self, from: usize, to: usize, candidate: f32) {
        if self.settled[to] || !self.costs[to].is_none_or(|old| candidate < old) {
            return;
        }
        self.costs[to] = Some(candidate);
        self.predecessors[to] = Some(from);
        self.open.push(std::cmp::Reverse((Cost(candidate), to)));
    }

    fn reset_and_cap(&mut self) {
        cap_nav_vec(&mut self.allowed_mask, MAX_NAV_REGION_SCRATCH_CAP);
        cap_nav_vec(&mut self.costs, MAX_NAV_STATE_SCRATCH_CAP);
        cap_nav_vec(&mut self.settled, MAX_NAV_STATE_SCRATCH_CAP);
        cap_nav_vec(&mut self.predecessors, MAX_NAV_STATE_SCRATCH_CAP);
        self.open.clear();
        if self.open.capacity() > MAX_NAV_OPEN_SCRATCH_CAP {
            self.open.shrink_to_fit();
        }
        cap_nav_vec(&mut self.path_indices, MAX_NAV_STATE_SCRATCH_CAP);
    }
}

thread_local! {
    static NAV_QUERY_SCRATCH: std::cell::RefCell<NavQueryScratch> =
        std::cell::RefCell::new(NavQueryScratch::default());
}

fn with_nav_query_scratch<R>(f: impl FnOnce(&mut NavQueryScratch) -> R) -> R {
    let mut scratch = NAV_QUERY_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = NAV_QUERY_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NavQueryScratchCaps {
    allowed_mask_cap: usize,
    costs_cap: usize,
    settled_cap: usize,
    predecessors_cap: usize,
    open_cap: usize,
    path_indices_cap: usize,
}

#[cfg(test)]
fn nav_query_scratch_caps() -> NavQueryScratchCaps {
    NAV_QUERY_SCRATCH.with(|cell| {
        let scratch = cell.borrow();
        NavQueryScratchCaps {
            allowed_mask_cap: scratch.allowed_mask.capacity(),
            costs_cap: scratch.costs.capacity(),
            settled_cap: scratch.settled.capacity(),
            predecessors_cap: scratch.predecessors.capacity(),
            open_cap: scratch.open.capacity(),
            path_indices_cap: scratch.path_indices.capacity(),
        }
    })
}

fn fill_path_indices(
    bake: &NavigationBake,
    graph: &RouteGraph,
    result: &mut NavigationRoute,
    indices: &[usize],
) {
    result.waypoints.push(
        result
            .start
            .projection
            .as_ref()
            .expect("Accepted start")
            .point,
    );
    for pair in indices.windows(2) {
        let prev = &graph.states[pair[0]];
        let next = &graph.states[pair[1]];
        let portal = next.entry.as_ref().expect("Arrival has portal");
        if let Some(link) = bake.links.get(portal) {
            result.regions.push(prev.region.clone());
            result.waypoints.push(link.entry);
            result
                .traversals
                .insert(result.waypoints.len() - 1, portal.clone());
            result.regions.push(prev.region.clone());
            result.waypoints.push(link.exit);
        } else {
            result.regions.push(prev.region.clone());
            result.portals.push(portal.clone());
            result
                .waypoints
                .push(midpoint(&bake.portals[portal]).to_array());
        }
    }
    let last = &graph.states[*indices.last().expect("Nonempty path")];
    result.regions.push(last.region.clone());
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

fn validate_route_request(
    bake: &NavigationBake,
    request: &NavigationRouteRequest,
) -> Result<(Vec3, Vec3), NavigationError> {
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
    Ok((raw_start, raw_goal))
}

fn initialize_route<'a>(
    bake: &'a NavigationBake,
    request: &NavigationRouteRequest,
) -> Result<(BTreeSet<&'a str>, NavigationRoute), NavigationError> {
    let (raw_start, raw_goal) = validate_route_request(bake, request)?;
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
    let (raw_start, raw_goal) = validate_route_request(bake, request)?;
    with_nav_query_scratch(|scratch| {
        let region_count = graph.region_exits.len();
        scratch.allowed_mask.clear();
        scratch.allowed_mask.resize(region_count, false);

        let mut eligible_regions = 0u32;
        let mut start_nearest: Option<(&str, [f32; 3], f32)> = None;
        let mut goal_nearest: Option<(&str, [f32; 3], f32)> = None;
        for (idx, (id, region)) in bake.regions.iter().enumerate() {
            if !is_eligible(id, region, &request.profile, &request.excluded_regions) {
                continue;
            }
            scratch.allowed_mask[idx] = true;
            eligible_regions += 1;
            let sp = closest(region, raw_start);
            let start_cand = (id.as_str(), sp.to_array(), sp.distance(raw_start));
            if start_nearest.as_ref().is_none_or(|best| {
                start_cand
                    .2
                    .total_cmp(&best.2)
                    .then_with(|| start_cand.0.cmp(best.0))
                    .is_lt()
            }) {
                start_nearest = Some(start_cand);
            }
            let gp = closest(region, raw_goal);
            let goal_cand = (id.as_str(), gp.to_array(), gp.distance(raw_goal));
            if goal_nearest.as_ref().is_none_or(|best| {
                goal_cand
                    .2
                    .total_cmp(&best.2)
                    .then_with(|| goal_cand.0.cmp(best.0))
                    .is_lt()
            }) {
                goal_nearest = Some(goal_cand);
            }
        }

        let mut result = NavigationRoute {
            traversals: BTreeMap::new(),
            source_hash: bake.source_hash.clone(),
            request: request.clone(),
            status: NavigationRouteStatus::Disconnected,
            reason:
                "No portal route connects the projected endpoints under this profile and exclusions"
                    .into(),
            start: projection_report(
                start_nearest,
                eligible_regions,
                request.max_projection_distance,
            ),
            goal: projection_report(
                goal_nearest,
                eligible_regions,
                request.max_projection_distance,
            ),
            waypoints: Vec::new(),
            regions: Vec::new(),
            portals: Vec::new(),
            distance: 0.,
            visited: 0,
        };
        if result.start.projection.is_none() {
            result.status = NavigationRouteStatus::StartNotFound;
            result.reason = format!("Start projection rejected: {:?}", result.start.status);
            return Ok(result);
        }
        if result.goal.projection.is_none() {
            result.status = NavigationRouteStatus::GoalNotFound;
            result.reason = format!("Goal projection rejected: {:?}", result.goal.status);
            return Ok(result);
        }

        let start = result.start.projection.as_ref().expect("Accepted start");
        let goal = result.goal.projection.as_ref().expect("Accepted goal");
        let start_point = Vec3::from_array(start.point);
        let goal_point = Vec3::from_array(goal.point);
        let goal_region = graph.region_indices[&goal.region];
        let start_state = graph.starts[&start.region];

        let state_count = graph.states.len();
        scratch.costs.clear();
        scratch.costs.resize(state_count, None);
        scratch.settled.clear();
        scratch.settled.resize(state_count, false);
        scratch.predecessors.clear();
        scratch.predecessors.resize(state_count, None);
        scratch.open.clear();
        scratch.costs[start_state] = Some(0.);
        scratch
            .open
            .push(std::cmp::Reverse((Cost(0.), start_state)));

        let mut best_goal: Option<(f32, usize)> = None;
        while let Some(std::cmp::Reverse((Cost(cost), current_index))) = scratch.open.pop() {
            if scratch.settled[current_index]
                || scratch.costs[current_index].is_none_or(|best| cost.total_cmp(&best).is_ne())
            {
                continue;
            }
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
            scratch.settled[current_index] = true;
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
                if !scratch.allowed_mask[target_region] || scratch.settled[target] {
                    continue;
                }
                let candidate = cost + current_point.distance(portal_mid);
                scratch.relax(current_index, target, candidate);
            }
            if let Some(capabilities) = &request.traversal {
                for (id, target, target_region) in &exits.links {
                    if !scratch.allowed_mask[*target_region] || scratch.settled[*target] {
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
                    scratch.relax(current_index, *target, candidate);
                }
            }
        }
        if let Some((distance, end)) = best_goal {
            result.status = NavigationRouteStatus::Found;
            result.reason = "Minimum portal/link-anchor route; walking segments stay within center-safe regions and explicit traversal segments require physical execution".into();
            result.distance = distance;
            scratch.path_indices.clear();
            scratch.path_indices.push(end);
            while let Some(previous) =
                scratch.predecessors[*scratch.path_indices.last().expect("Nonempty path")]
            {
                scratch.path_indices.push(previous);
            }
            scratch.path_indices.reverse();
            fill_path_indices(bake, graph, &mut result, &scratch.path_indices);
        }
        Ok(result)
    })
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

    #[test]
    fn wave46_nav_query_scratch_parity_reuse_and_bounded_caps() {
        let id = |n: usize| format!("ed460000-0000-4000-8000-{n:012x}");
        let clearance = NavigationClearance {
            radius: 0.5,
            height: 2.,
        };
        let mut mesh = NavigationMesh {
            regions: BTreeMap::new(),
            portals: BTreeMap::new(),
            links: BTreeMap::new(),
        };
        for i in 0..24 {
            let x = i as f32;
            mesh.regions.insert(
                id(i),
                NavigationRegion {
                    vertices: vec![[x, 0., 0.], [x, 0., 2.], [x + 1., 0., 2.], [x + 1., 0., 0.]],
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
        mesh.links.insert(
            id(200),
            NavigationLink {
                from: id(2),
                to: id(21),
                entry: [2.5, 0., 1.],
                exit: [21.5, 0., 1.],
                kind: crate::NavigationLinkKind::Ride,
                clearance,
                enabled: true,
                extra_cost: 0.5,
            },
        );
        let bake = bake_navigation(&mesh).unwrap();
        let prepared = PreparedNavigation::from_bake(bake.clone()).unwrap();

        let queries = [
            NavigationRouteRequest {
                start: [0.25, 0., 0.25],
                goal: [23.75, 0., 1.75],
                profile: NavigationQueryProfile {
                    radius: 0.4,
                    height: 1.8,
                    max_slope_degrees: 30.,
                },
                max_projection_distance: 2.,
                excluded_regions: BTreeSet::new(),
                traversal: None,
                excluded_links: BTreeSet::new(),
                max_visited: 512,
            },
            NavigationRouteRequest {
                start: [0.25, 0., 0.25],
                goal: [23.75, 0., 1.75],
                profile: NavigationQueryProfile {
                    radius: 0.4,
                    height: 1.8,
                    max_slope_degrees: 30.,
                },
                max_projection_distance: 2.,
                excluded_regions: BTreeSet::new(),
                traversal: Some(crate::NavigationTraversalCapabilities {
                    speed: 6.,
                    jump_speed: 6.,
                    gravity: 9.8,
                    max_drop: 4.,
                }),
                excluded_links: BTreeSet::new(),
                max_visited: 512,
            },
        ];

        // Reference parity: compare synchronous pooled search against the BTreeSet-backed
        // NavigationRouteJob oracle across both walking-only and traversal-link queries.
        for req in &queries {
            let sync_route = prepared.route(req).unwrap();
            assert_eq!(sync_route.status, NavigationRouteStatus::Found);
            let (job_input, mut job_progress) = prepared.capture_route_job(req).unwrap();
            let job_output = loop {
                match <NavigationRouteJob as engine_core::jobs::RuntimeJob>::step(
                    &job_input,
                    &job_progress,
                )
                .unwrap()
                {
                    engine_core::jobs::JobStep::Continue(next) => job_progress = next,
                    engine_core::jobs::JobStep::Complete { output, .. } => break output,
                }
            };
            let job_route = job_input.report(&job_output).unwrap();
            assert_eq!(sync_route, job_route);
        }

        // Steady-state scratch reuse: capacities warm on query 1 and stay stable across 20 runs.
        let baseline_route = prepared.route(&queries[0]).unwrap();
        let caps_early = nav_query_scratch_caps();
        assert!(caps_early.allowed_mask_cap >= 24);
        assert!(caps_early.costs_cap >= prepared.routes.states.len());
        assert!(caps_early.open_cap > 0);
        assert!(caps_early.path_indices_cap >= 24);
        for _ in 0..20 {
            let route = prepared.route(&queries[0]).unwrap();
            assert_eq!(route, baseline_route);
        }
        let caps_late = nav_query_scratch_caps();
        assert_eq!(
            caps_early, caps_late,
            "nav query scratch grew in steady state"
        );

        // Bounded capacity cap enforcement after an oversized transient spike.
        let mut spike = NavQueryScratch::default();
        spike.allowed_mask.reserve(MAX_NAV_REGION_SCRATCH_CAP + 64);
        spike.costs.reserve(MAX_NAV_STATE_SCRATCH_CAP + 64);
        spike.settled.reserve(MAX_NAV_STATE_SCRATCH_CAP + 64);
        spike.predecessors.reserve(MAX_NAV_STATE_SCRATCH_CAP + 64);
        spike.open.reserve(MAX_NAV_OPEN_SCRATCH_CAP + 64);
        spike.path_indices.reserve(MAX_NAV_STATE_SCRATCH_CAP + 64);
        spike.reset_and_cap();
        assert!(spike.allowed_mask.capacity() <= MAX_NAV_REGION_SCRATCH_CAP);
        assert!(spike.costs.capacity() <= MAX_NAV_STATE_SCRATCH_CAP);
        assert!(spike.settled.capacity() <= MAX_NAV_STATE_SCRATCH_CAP);
        assert!(spike.predecessors.capacity() <= MAX_NAV_STATE_SCRATCH_CAP);
        assert!(spike.open.capacity() <= MAX_NAV_OPEN_SCRATCH_CAP);
        assert!(spike.path_indices.capacity() <= MAX_NAV_STATE_SCRATCH_CAP);
    }
}
