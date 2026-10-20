//! Deterministic projection and portal/link-state search. Walking segments stay
//! inside convex regions; explicitly marked link segments require physical traversal.
use super::*;
use geometry::{clearance, closest_edge, error, inside, point, validate_baked_input};
use glam::Vec3;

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
fn eligible(
    bake: &NavigationBake,
    profile: &NavigationQueryProfile,
    excluded: &BTreeSet<String>,
) -> BTreeSet<String> {
    bake.regions
        .iter()
        .filter(|(id, r)| {
            !excluded.contains(*id)
                && profile.radius <= r.clearance.radius
                && profile.height <= r.clearance.height
                && r.slope_degrees <= profile.max_slope_degrees
        })
        .map(|(id, _)| id.clone())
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
            closest_edge(
                p,
                Vec3::from_array(*a),
                Vec3::from_array(region.vertices[(i + 1) % region.vertices.len()]),
            )
        })
        .min_by(|a, b| a.distance_squared(p).total_cmp(&b.distance_squared(p)))
        .expect("Validated polygon has edges")
}
fn project(
    bake: &NavigationBake,
    allowed: &BTreeSet<String>,
    p: Vec3,
    max_distance: f32,
) -> NavigationProjectionReport {
    let nearest = allowed
        .iter()
        .map(|id| {
            let projected = closest(&bake.regions[id], p);
            NavigationProjection {
                region: id.clone(),
                point: projected.to_array(),
                distance: projected.distance(p),
            }
        })
        .min_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.region.cmp(&b.region))
        });
    let distance = nearest.as_ref().map(|p| p.distance);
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
            nearest
        } else {
            None
        },
        closest_distance: distance,
        eligible_regions: allowed.len() as u32,
    }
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
    Ok(project(
        bake,
        &eligible(bake, profile, excluded),
        p,
        max_distance,
    ))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct State {
    region: String,
    entry: Option<String>,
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
    result: &mut NavigationRoute,
    end: State,
    predecessors: &BTreeMap<State, State>,
) {
    let mut states = vec![end];
    while let Some(previous) = predecessors.get(states.last().expect("Nonempty path")) {
        states.push(previous.clone());
    }
    states.reverse();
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
    route_prepared(bake, request)
}

pub(super) fn route_prepared(
    bake: &NavigationBake,
    request: &NavigationRouteRequest,
) -> Result<NavigationRoute, NavigationError> {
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
    let Some(start) = result.start.projection.clone() else {
        result.status = NavigationRouteStatus::StartNotFound;
        result.reason = format!("Start projection rejected: {:?}", result.start.status);
        return Ok(result);
    };
    let Some(goal) = result.goal.projection.clone() else {
        result.status = NavigationRouteStatus::GoalNotFound;
        result.reason = format!("Goal projection rejected: {:?}", result.goal.status);
        return Ok(result);
    };
    let start_point = Vec3::from_array(start.point);
    let goal_point = Vec3::from_array(goal.point);
    let start_state = State {
        region: start.region,
        entry: None,
    };
    let mut distance = BTreeMap::from([(start_state, 0.0f32)]);
    let mut settled = BTreeSet::new();
    let mut predecessors = BTreeMap::new();
    let mut best_goal: Option<(f32, State)> = None;
    loop {
        let next = distance
            .iter()
            .filter(|(key, _)| !settled.contains(*key))
            .min_by(|(ak, av), (bk, bv)| av.total_cmp(bv).then_with(|| ak.cmp(bk)))
            .map(|(key, cost)| (key.clone(), *cost));
        let Some((current, cost)) = next else {
            break;
        };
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
        settled.insert(current.clone());
        result.visited += 1;
        let current_point = state_point(bake, &current, start_point);
        if current.region == goal.region {
            let final_cost = cost + current_point.distance(goal_point);
            if best_goal.as_ref().is_none_or(|(old, _)| final_cost < *old) {
                best_goal = Some((final_cost, current.clone()));
            }
        }
        for (id, portal) in &bake.portals {
            let neighbor = if portal.from == current.region {
                &portal.to
            } else if portal.bidirectional && portal.to == current.region {
                &portal.from
            } else {
                continue;
            };
            if !allowed.contains(neighbor) {
                continue;
            }
            let key = State {
                region: neighbor.clone(),
                entry: Some(id.clone()),
            };
            if settled.contains(&key) {
                continue;
            }
            let candidate = cost + current_point.distance(midpoint(portal));
            if distance.get(&key).is_none_or(|old| candidate < *old) {
                predecessors.insert(key.clone(), current.clone());
                distance.insert(key, candidate);
            }
        }
        if let Some(capabilities) = &request.traversal {
            for (id, link) in &bake.links {
                if link.from != current.region
                    || !link.enabled
                    || request.excluded_links.contains(id)
                    || !allowed.contains(&link.to)
                    || request.profile.radius > link.clearance.radius
                    || request.profile.height > link.clearance.height
                    || crate::navigation_link_flight(link, capabilities).is_none()
                {
                    continue;
                }
                let key = State {
                    region: link.to.clone(),
                    entry: Some(id.clone()),
                };
                if settled.contains(&key) {
                    continue;
                }
                let entry = Vec3::from_array(link.entry);
                let candidate = cost
                    + current_point.distance(entry)
                    + entry.distance(Vec3::from_array(link.exit))
                    + link.extra_cost;
                if distance.get(&key).is_none_or(|old| candidate < *old) {
                    predecessors.insert(key.clone(), current.clone());
                    distance.insert(key, candidate);
                }
            }
        }
    }
    if let Some((distance, end)) = best_goal {
        result.status = NavigationRouteStatus::Found;
        result.reason="Minimum portal/link-anchor route; walking segments stay within center-safe regions and explicit traversal segments require physical execution".into();
        result.distance = distance;
        fill_path(bake, &mut result, end, &predecessors);
    }
    Ok(result)
}
