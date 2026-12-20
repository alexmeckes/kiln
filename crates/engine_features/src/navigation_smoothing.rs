//! Bounded visibility shortcuts through an already selected corridor. Search
//! costs/ties remain untouched; crossing gates retain their surface elevations.
use super::*;
use glam::{DVec2, Vec3};

pub const MAX_NAVIGATION_SMOOTHING_TESTS: u32 = 16384;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationPathSmoothing {
    pub lookahead: u32,
    pub max_portal_tests: u32,
}
impl Default for NavigationPathSmoothing {
    fn default() -> Self {
        Self {
            lookahead: 32,
            max_portal_tests: 4096,
        }
    }
}
impl NavigationPathSmoothing {
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=64).contains(&self.lookahead)
            || !(1..=MAX_NAVIGATION_SMOOTHING_TESTS).contains(&self.max_portal_tests)
        {
            return Err(
                "Navigation smoothing needs lookahead 2..64 and portal tests 1..16384".into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCorridorPath {
    /// One point per original gate/anchor. Segment regions and traversal indices
    /// still refer to the original route; physics must consume every gate.
    pub waypoints: Vec<[f32; 3]>,
    /// Compact presentation indices only; not permission to skip physical gates.
    pub corners: Vec<usize>,
    /// Geometric travel only, excluding authored link extra_cost and search ties.
    pub distance: f32,
    pub original_distance: f32,
    pub portal_tests: u32,
    pub shortcuts: u32,
    pub budget_exhausted: bool,
}
fn invalid(message: &str) -> NavigationError {
    NavigationError::new("navigation_corridor", "/route", message)
}
fn length(points: &[[f32; 3]]) -> f32 {
    points
        .windows(2)
        .map(|p| Vec3::from_array(p[0]).distance(Vec3::from_array(p[1])))
        .sum()
}
fn on_surface(region: &NavigationBakedRegion, p: [f32; 3]) -> bool {
    let p = Vec3::from_array(p);
    p.is_finite()
        && (p - Vec3::from_array(region.vertices[0]))
            .dot(Vec3::from_array(region.normal))
            .abs()
            <= NAVIGATION_GEOMETRY_EPSILON
        && geometry::inside(region, p)
}
fn xz(p: [f32; 3]) -> DVec2 {
    DVec2::new(f64::from(p[0]), f64::from(p[2]))
}
fn cross(a: DVec2, b: DVec2) -> f64 {
    a.x * b.y - a.y * b.x
}

const MAX_NAV_SMOOTH_GATES_CAP: usize = 2_562;
const MAX_NAV_SMOOTH_CANDIDATE_CAP: usize = 66;

#[derive(Default)]
struct NavSmoothScratch {
    gate_endpoints: Vec<Option<[[f32; 3]; 2]>>,
    candidate: Vec<[f32; 3]>,
}

impl NavSmoothScratch {
    fn reset_and_cap(&mut self) {
        self.gate_endpoints.clear();
        if self.gate_endpoints.capacity() > MAX_NAV_SMOOTH_GATES_CAP {
            self.gate_endpoints.shrink_to_fit();
        }
        self.candidate.clear();
        if self.candidate.capacity() > MAX_NAV_SMOOTH_CANDIDATE_CAP {
            self.candidate.shrink_to_fit();
        }
    }
}

thread_local! {
    static NAV_SMOOTH_SCRATCH: std::cell::RefCell<NavSmoothScratch> =
        std::cell::RefCell::new(NavSmoothScratch::default());
}

fn with_nav_smooth_scratch<R>(f: impl FnOnce(&mut NavSmoothScratch) -> R) -> R {
    let mut scratch = NAV_SMOOTH_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = NAV_SMOOTH_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
pub(crate) fn nav_smooth_scratch_caps() -> (usize, usize) {
    NAV_SMOOTH_SCRATCH.with(|cell| {
        let scratch = cell.borrow();
        (
            scratch.gate_endpoints.capacity(),
            scratch.candidate.capacity(),
        )
    })
}

/// Reject ambiguous parallel/collinear crossings. The caller retains the
/// original corridor there instead of guessing which side of a boundary to use.
fn crossing(
    start: [f32; 3],
    end: [f32; 3],
    endpoints: [[f32; 3]; 2],
    previous: f64,
) -> Option<(f64, [f32; 3])> {
    let direction = xz(end) - xz(start);
    let edge = xz(endpoints[1]) - xz(endpoints[0]);
    let determinant = cross(direction, edge);
    if determinant.abs() <= 1e-12 {
        return None;
    }
    let offset = xz(endpoints[0]) - xz(start);
    let t = cross(offset, edge) / determinant;
    let u = cross(offset, direction) / determinant;
    // Strict segment/order tests are conservative at numerical boundaries.
    if !(previous..=1.).contains(&t) || !(0. ..=1.).contains(&u) {
        return None;
    }
    let point = std::array::from_fn(|axis| {
        let a = f64::from(endpoints[0][axis]);
        (a + (f64::from(endpoints[1][axis]) - a) * u) as f32
    });
    Some((t, point))
}

impl PreparedNavigation {
    /// Smooth only the supplied, structurally certified corridor, not its search
    /// optimality. Works with synchronous, budgeted and shared destination routes.
    pub fn smooth_route(
        &self,
        route: &NavigationRoute,
        settings: NavigationPathSmoothing,
    ) -> Result<NavigationCorridorPath, NavigationError> {
        settings.validate().map_err(|e| invalid(&e))?;
        with_nav_smooth_scratch(|scratch| {
            self.fill_corridor_gates(route, &mut scratch.gate_endpoints)?;
            let mut result = NavigationCorridorPath {
                waypoints: route.waypoints.clone(),
                corners: Vec::new(),
                distance: 0.,
                original_distance: length(&route.waypoints),
                portal_tests: 0,
                shortcuts: 0,
                budget_exhausted: false,
            };
            let mut start = 0;
            while start + 1 < route.waypoints.len() {
                if route.traversals.contains_key(&start) {
                    start += 1;
                    continue;
                }
                let end = route
                    .traversals
                    .range(start..)
                    .next()
                    .map_or(route.waypoints.len() - 1, |(i, _)| *i);
                let last = end.min(start + settings.lookahead as usize);
                let mut accepted = false;
                for target in ((start + 2)..=last).rev() {
                    scratch.candidate.clear();
                    scratch.candidate.push(route.waypoints[start]);
                    let mut previous = 0.;
                    let mut valid = true;
                    for (index, gate) in scratch
                        .gate_endpoints
                        .iter()
                        .enumerate()
                        .take(target)
                        .skip(start + 1)
                    {
                        if result.portal_tests == settings.max_portal_tests {
                            result.budget_exhausted = true;
                            valid = false;
                            break;
                        }
                        result.portal_tests += 1;
                        let endpoints = gate.ok_or_else(|| {
                            invalid("Walking shortcut crosses a traversal anchor")
                        })?;
                        let Some((t, point)) = crossing(
                            route.waypoints[start],
                            route.waypoints[target],
                            endpoints,
                            previous,
                        ) else {
                            valid = false;
                            break;
                        };
                        previous = t;
                        if !on_surface(&self.bake.regions[&route.regions[index - 1]], point)
                            || !on_surface(&self.bake.regions[&route.regions[index]], point)
                        {
                            valid = false;
                            break;
                        }
                        scratch.candidate.push(point);
                    }
                    if valid {
                        scratch.candidate.push(route.waypoints[target]);
                        if length(&scratch.candidate) <= length(&route.waypoints[start..=target]) {
                            if scratch.candidate.as_slice() != &route.waypoints[start..=target] {
                                result.shortcuts += 1;
                            }
                            result.waypoints[start..=target].copy_from_slice(&scratch.candidate);
                            start = target;
                            accepted = true;
                            break;
                        }
                    }
                    if result.budget_exhausted {
                        break;
                    }
                }
                if result.budget_exhausted {
                    break;
                }
                if !accepted {
                    start += 1;
                }
            }
            result.distance = length(&result.waypoints);
            // Roundoff across separately improved chunks must never lengthen the
            // complete returned path. Fall back atomically, retaining work receipts.
            if result.distance > result.original_distance {
                result.waypoints.clone_from(&route.waypoints);
                result.distance = result.original_distance;
                result.shortcuts = 0;
            }
            result.corners.push(0);
            for i in 1..result.waypoints.len() - 1 {
                let anchor =
                    route.traversals.contains_key(&i) || route.traversals.contains_key(&(i - 1));
                let last = *result.corners.last().unwrap();
                if anchor
                    || geometry::edge_distance(
                        Vec3::from_array(result.waypoints[i]),
                        Vec3::from_array(result.waypoints[last]),
                        Vec3::from_array(result.waypoints[i + 1]),
                    ) > NAVIGATION_GEOMETRY_EPSILON
                {
                    result.corners.push(i);
                }
            }
            result.corners.push(result.waypoints.len() - 1);
            Ok(result)
        })
    }

    fn fill_corridor_gates(
        &self,
        route: &NavigationRoute,
        gates: &mut Vec<Option<[[f32; 3]; 2]>>,
    ) -> Result<(), NavigationError> {
        let n = route.waypoints.len();
        if route.source_hash != self.bake.source_hash
            || route.status != NavigationRouteStatus::Found
            || !(2..=2562).contains(&n)
            || route.regions.len() + 1 != n
            || route.portals.len() + 2 * route.traversals.len() + 2 != n
            || route.waypoints.iter().any(|p| geometry::point(*p).is_err())
        {
            return Err(invalid("Expected a bounded found route from this source"));
        }
        for (position, report) in [
            (route.request.start, &route.start),
            (route.request.goal, &route.goal),
        ] {
            if self.project(
                &route.request.profile,
                position,
                route.request.max_projection_distance,
                &route.request.excluded_regions,
            )? != *report
            {
                return Err(invalid("Projection differs from the route request"));
            }
        }
        if route.start.projection.as_ref().map(|p| p.point) != route.waypoints.first().copied()
            || route.goal.projection.as_ref().map(|p| p.point) != route.waypoints.last().copied()
            || route.start.projection.as_ref().map(|p| &p.region) != route.regions.first()
            || route.goal.projection.as_ref().map(|p| &p.region) != route.regions.last()
        {
            return Err(invalid("Corridor endpoints differ from projections"));
        }
        for (index, region) in route.regions.iter().enumerate() {
            let region = self
                .bake
                .regions
                .get(region)
                .ok_or_else(|| invalid("Unknown corridor region"))?;
            if route
                .request
                .excluded_regions
                .contains(&route.regions[index])
                || region.clearance.radius < route.request.profile.radius
                || region.clearance.height < route.request.profile.height
                || region.slope_degrees > route.request.profile.max_slope_degrees
            {
                return Err(invalid("Corridor violates clearance or exclusions"));
            }
            if !route.traversals.contains_key(&index)
                && (!on_surface(region, route.waypoints[index])
                    || !on_surface(region, route.waypoints[index + 1]))
            {
                return Err(invalid("Walking segment leaves its convex surface"));
            }
        }
        if let Some(capabilities) = route.request.traversal {
            capabilities.validate().map_err(|e| invalid(&e))?;
        }
        for (&index, id) in &route.traversals {
            let link = self
                .bake
                .links
                .get(id)
                .ok_or_else(|| invalid("Unknown traversal link"))?;
            if !link.enabled
                || link.clearance.radius < route.request.profile.radius
                || link.clearance.height < route.request.profile.height
                || index == 0
                || index >= n - 2
                || route.waypoints[index] != link.entry
                || route.waypoints[index + 1] != link.exit
                || route.regions[index - 1] != link.from
                || route.regions[index] != link.from
                || route.regions[index + 1] != link.to
                || route.traversals.contains_key(&(index + 1))
                || route.request.excluded_links.contains(id)
                || route
                    .request
                    .traversal
                    .as_ref()
                    .is_none_or(|c| crate::navigation_link_flight(link, c).is_none())
            {
                return Err(invalid(
                    "Traversal anchors, direction or capabilities differ",
                ));
            }
        }
        gates.clear();
        gates.resize(n, None);
        let mut portals = route.portals.iter();
        for (index, gate) in gates.iter_mut().enumerate().take(n - 1).skip(1) {
            if route.traversals.contains_key(&index) || route.traversals.contains_key(&(index - 1))
            {
                continue;
            }
            let portal = portals
                .next()
                .and_then(|id| self.bake.portals.get(id))
                .ok_or_else(|| invalid("Missing corridor portal"))?;
            let from = &route.regions[index - 1];
            let to = &route.regions[index];
            if !((&portal.from == from && &portal.to == to)
                || (portal.bidirectional && &portal.to == from && &portal.from == to))
                || geometry::edge_distance(
                    Vec3::from_array(route.waypoints[index]),
                    Vec3::from_array(portal.endpoints[0]),
                    Vec3::from_array(portal.endpoints[1]),
                ) > NAVIGATION_GEOMETRY_EPSILON
            {
                return Err(invalid("Portal crossing differs from corridor"));
            }
            *gate = Some(portal.endpoints);
        }
        Ok(())
    }
}

#[cfg(test)]
mod smoothing_scratch_tests {
    use super::*;

    #[test]
    fn wave46_nav_smooth_scratch_parity_reuse_and_bounded_caps() {
        let id = |n: usize| format!("ed470000-0000-4000-8000-{n:012x}");
        let clearance = NavigationClearance {
            radius: 0.5,
            height: 2.,
        };
        let mut mesh = NavigationMesh {
            regions: BTreeMap::new(),
            portals: BTreeMap::new(),
            links: BTreeMap::new(),
        };
        // Wide corridor with alternating offset portals so portal midpoints zig-zag
        // while a straight visibility line cuts cleanly across every portal.
        for i in 0..16 {
            let x = i as f32 * 2.;
            mesh.regions.insert(
                id(i),
                NavigationRegion {
                    vertices: vec![[x, 0., 0.], [x, 0., 6.], [x + 2., 0., 6.], [x + 2., 0., 0.]],
                    clearance,
                },
            );
            if i > 0 {
                let (z0, z1) = if i % 2 == 0 { (0.5, 4.5) } else { (1.5, 5.5) };
                mesh.portals.insert(
                    id(100 + i),
                    NavigationPortal {
                        from: id(i - 1),
                        to: id(i),
                        endpoints: [[x, 0., z0], [x, 0., z1]],
                        bidirectional: true,
                    },
                );
            }
        }
        let bake = bake_navigation(&mesh).unwrap();
        let prepared = PreparedNavigation::from_bake(bake).unwrap();
        let route = prepared
            .route(&NavigationRouteRequest {
                start: [0.5, 0., 3.0],
                goal: [31.5, 0., 3.0],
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
            })
            .unwrap();
        assert_eq!(route.status, NavigationRouteStatus::Found);

        let settings = NavigationPathSmoothing::default();
        let baseline = prepared.smooth_route(&route, settings).unwrap();
        assert!(baseline.shortcuts > 0, "expected smoothing shortcuts");
        assert!(baseline.distance < baseline.original_distance);

        let caps_early = nav_smooth_scratch_caps();
        assert!(caps_early.0 >= route.waypoints.len());
        assert!(caps_early.1 >= 3);

        for _ in 0..20 {
            let smoothed = prepared.smooth_route(&route, settings).unwrap();
            assert_eq!(smoothed, baseline);
        }
        let caps_late = nav_smooth_scratch_caps();
        assert_eq!(
            caps_early, caps_late,
            "nav smooth scratch grew in steady state"
        );

        // Bounded capacity cap enforcement after an oversized transient spike.
        let mut spike = NavSmoothScratch::default();
        spike.gate_endpoints.reserve(MAX_NAV_SMOOTH_GATES_CAP + 64);
        spike.candidate.reserve(MAX_NAV_SMOOTH_CANDIDATE_CAP + 64);
        spike.reset_and_cap();
        assert!(spike.gate_endpoints.capacity() <= MAX_NAV_SMOOTH_GATES_CAP);
        assert!(spike.candidate.capacity() <= MAX_NAV_SMOOTH_CANDIDATE_CAP);
    }
}
