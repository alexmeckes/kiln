//! Derived path certificates are transient. Saved paths are reconstructed from
//! the saved canonical route and sampled effective geometry during cold restore.
use super::*;
use engine_features::{NavigationCorridorPath, NavigationPathSmoothing, NavigationRouteStatus};

/// Minimum batch size before multi-agent 3D navigation path smoothing fans out
/// across the persistent worker pool with bit-identical sequential parity.
pub const PARALLEL_SMOOTHING_THRESHOLD3D: usize = 8;

/// Deterministically smooth a batch of canonical navigation routes against a prepared
/// navigation mesh, fanning out across `engine_parallel` when `requests.len() >= 8`.
pub fn smooth_routes_batch(
    prepared: &PreparedNavigation,
    requests: &[(&NavigationRoute, NavigationPathSmoothing)],
) -> Result<Vec<NavigationCorridorPath>, String> {
    if requests.len() < PARALLEL_SMOOTHING_THRESHOLD3D {
        return requests
            .iter()
            .map(|(route, settings)| {
                prepared
                    .smooth_route(route, *settings)
                    .map_err(|e| e.to_string())
            })
            .collect();
    }
    let min_chunk = (requests.len() / crate::parallel::worker_count()).max(2);
    crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
        let (route, settings) = requests[idx];
        prepared
            .smooth_route(route, settings)
            .map_err(|e| e.to_string())
    })
}

#[derive(Clone)]
pub(super) struct Certificate {
    route: NavigationRoute,
    settings: NavigationPathSmoothing,
    path: NavigationCorridorPath,
}
impl Certificate {
    fn matches(&self, route: &NavigationRoute, settings: NavigationPathSmoothing) -> bool {
        self.route == *route && self.settings == settings
    }
}
pub(super) fn refresh(
    world: &mut EngineWorld,
    id: &str,
    state: &mut NavigationAgentState,
    prepared: &PreparedNavigation,
    agent: &NavigationAgent,
) -> Result<(), String> {
    let Some((route, settings)) = state
        .route
        .as_ref()
        .filter(|r| r.status == NavigationRouteStatus::Found)
        .zip(agent.smoothing)
    else {
        state.path = None;
        if world
            .resource::<NavigationCache>()
            .is_some_and(|c| c.paths.contains_key(id))
        {
            world
                .resource_mut::<NavigationCache>()
                .unwrap()
                .paths
                .remove(id);
        }
        return Ok(());
    };
    if let Some(c) = world
        .resource::<NavigationCache>()
        .unwrap()
        .paths
        .get(id)
        .filter(|c| c.matches(route, settings))
    {
        if state.path.as_ref() != Some(&c.path) {
            state.path = Some(c.path.clone());
        }
        return Ok(());
    }
    let path = prepared
        .smooth_route(route, settings)
        .map_err(|e| e.to_string())?;
    world
        .resource_mut::<NavigationCache>()
        .unwrap()
        .paths
        .insert(
            id.into(),
            Certificate {
                route: route.clone(),
                settings,
                path: path.clone(),
            },
        );
    state.path = Some(path);
    Ok(())
}
pub(super) fn validate(
    world: &EngineWorld,
    id: &str,
    state: &NavigationAgentState,
    prepared: &PreparedNavigation,
    settings: &NavigationAgent,
) -> Result<(), String> {
    let Some((route, settings)) = state
        .route
        .as_ref()
        .filter(|r| r.status == NavigationRouteStatus::Found)
        .zip(settings.smoothing)
    else {
        return if state.path.is_none() {
            Ok(())
        } else {
            Err("Navigation path has no opted-in found route".into())
        };
    };
    if let Some(c) = world
        .resource::<NavigationCache>()
        .and_then(|c| c.paths.get(id))
        .filter(|c| c.matches(route, settings))
    {
        if state.path.as_ref() == Some(&c.path) {
            return Ok(());
        }
    } else if state.path.as_ref()
        == Some(
            &prepared
                .smooth_route(route, settings)
                .map_err(|e| e.to_string())?,
        )
    {
        return Ok(());
    }
    Err("Navigation smoothed path differs from its corridor and sampled policy".into())
}
pub(super) fn points(state: &NavigationAgentState) -> &[[f32; 3]] {
    state.path.as_ref().map_or_else(
        || {
            state
                .route
                .as_ref()
                .map_or(&[][..], |r| r.waypoints.as_slice())
        },
        |p| p.waypoints.as_slice(),
    )
}
pub(super) fn validate_bounds(state: &NavigationAgentState) -> Result<(), String> {
    if let Some(p) = &state.path
        && (state.route.as_ref().is_none_or(|r| {
            r.status != NavigationRouteStatus::Found || r.waypoints.len() != p.waypoints.len()
        }) || p.waypoints.len() > 2562
            || p.waypoints.iter().any(|p| !finite_point(p))
            || p.corners.len() > p.waypoints.len()
            || p.corners.iter().any(|i| *i >= p.waypoints.len())
            || p.corners.windows(2).any(|w| w[0] >= w[1])
            || !p.distance.is_finite()
            || !p.original_distance.is_finite()
            || p.distance < 0.
            || p.distance > p.original_distance
            || p.portal_tests > engine_features::MAX_NAVIGATION_SMOOTHING_TESTS
            || p.shortcuts > 2561)
    {
        return Err("Navigation smoothed path exceeds its bounds".into());
    }
    Ok(())
}
