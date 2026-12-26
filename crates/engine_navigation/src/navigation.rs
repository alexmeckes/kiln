//! Static world-space navigation over explicitly authored capsule-center surfaces.
//! Clearance is an author declaration, never inferred from a visual mesh.
use crate::{NavigationLink, NavigationTraversalCapabilities};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[path = "navigation_carve.rs"]
mod carve;
pub use carve::{NavigationCarve, NavigationCarveBox, carve_navigation};

#[path = "navigation_geometry.rs"]
mod geometry;
#[path = "navigation_query.rs"]
mod query;
pub use geometry::{bake_navigation, navigation_source_hash, validate_navigation_bake};
pub use query::{
    NAVIGATION_DESTINATION_FIELD_JOB, NAVIGATION_ROUTE_JOB, NAVIGATION_ROUTE_JOB_WORK,
    NavigationDestinationField, NavigationDestinationFieldInput, NavigationDestinationFieldJob,
    NavigationDestinationFieldProgress, NavigationRouteJob, NavigationRouteJobInput,
    NavigationRouteJobOutput, NavigationRouteJobProgress, ValidatedNavigationDestinationField,
    navigation_destination_field_descriptor, navigation_route_job_descriptor, project_navigation,
    route_navigation, route_navigation_astar,
};

#[path = "navigation_smoothing.rs"]
mod smoothing;
pub use smoothing::{
    MAX_NAVIGATION_SMOOTHING_TESTS, NavigationCorridorPath, NavigationPathSmoothing,
};

pub const NAVIGATION_MESH: &str = "engine.navigation_mesh@1";
pub const MAX_NAVIGATION_REGIONS: usize = 512;
pub const MAX_NAVIGATION_PORTALS: usize = 1024;
pub const MAX_NAVIGATION_VERTICES: usize = 16;
pub const MAX_NAVIGATION_VISITED: u32 = 2561;
/// Geometry admission distance in world metres, not a physics collision margin.
pub const NAVIGATION_GEOMETRY_EPSILON: f32 = 0.0001;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationClearance {
    pub radius: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRegion {
    /// Convex, coplanar, upward-wound floor points in STATIC WORLD coordinates.
    /// The polygon already describes permitted capsule-center positions.
    pub vertices: Vec<[f32; 3]>,
    /// Author-certified maximum capsule dimensions throughout the region.
    pub clearance: NavigationClearance,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationPortal {
    pub from: String,
    pub to: String,
    /// Nonzero segment contained in one boundary edge of each incident region.
    pub endpoints: [[f32; 3]; 2],
    #[serde(default = "yes")]
    pub bidirectional: bool,
}
fn yes() -> bool {
    true
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationMesh {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, NavigationLink>,
    /// Stable IDs are scoped to this mesh, not references to scene entities.
    pub regions: BTreeMap<String, NavigationRegion>,
    pub portals: BTreeMap<String, NavigationPortal>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationBakedRegion {
    pub vertices: Vec<[f32; 3]>,
    pub clearance: NavigationClearance,
    pub normal: [f32; 3],
    pub slope_degrees: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationBake {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, NavigationLink>,
    pub format: String,
    pub version: u32,
    pub source_hash: String,
    pub regions: BTreeMap<String, NavigationBakedRegion>,
    pub portals: BTreeMap<String, NavigationPortal>,
}

/// Immutable, admitted navigation geometry for repeated runtime queries.
/// This derived cache is not checkpoint authority: reconstruct it from the saved
/// mesh/bake after restore. Editing the source requires a new preparation.
#[derive(Clone, Debug)]
pub struct PreparedNavigation {
    bake: NavigationBake,
    routes: query::RouteGraph,
}
impl PreparedNavigation {
    pub fn from_mesh(mesh: &NavigationMesh) -> Result<Self, NavigationError> {
        let bake = bake_navigation(mesh)?;
        let routes = query::RouteGraph::new(&bake);
        Ok(Self { bake, routes })
    }
    pub fn from_bake(bake: NavigationBake) -> Result<Self, NavigationError> {
        geometry::validate_baked_input(&bake)?;
        let routes = query::RouteGraph::new(&bake);
        Ok(Self { bake, routes })
    }
    pub fn bake(&self) -> &NavigationBake {
        &self.bake
    }
    /// Subtract sampled boxes without readmitting this immutable source.
    /// The profile, boxes and complete generated result are still validated.
    pub fn carve(
        &self,
        profile: NavigationQueryProfile,
        boxes: &[NavigationCarveBox],
    ) -> Result<NavigationCarve, NavigationError> {
        carve::carve_prepared(&self.bake, profile, boxes)
    }
    pub fn route(
        &self,
        request: &NavigationRouteRequest,
    ) -> Result<NavigationRoute, NavigationError> {
        query::route_prepared(&self.bake, &self.routes, request)
    }
    /// Admissible consistent A* search over the portal/link graph (`g + dist(portal, goal)`),
    /// matching [`PreparedNavigation::route`]'s exact shortest-path cost with fewer expansions.
    pub fn route_astar(
        &self,
        request: &NavigationRouteRequest,
    ) -> Result<NavigationRoute, NavigationError> {
        query::route_prepared_astar(&self.bake, &self.routes, request)
    }
    pub fn project(
        &self,
        profile: &NavigationQueryProfile,
        position: [f32; 3],
        max_distance: f32,
        excluded: &BTreeSet<String>,
    ) -> Result<NavigationProjectionReport, NavigationError> {
        query::project_prepared_indexed(
            &self.bake,
            &self.routes,
            profile,
            position,
            max_distance,
            excluded,
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationQueryProfile {
    pub radius: f32,
    pub height: f32,
    pub max_slope_degrees: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationProjection {
    pub region: String,
    pub point: [f32; 3],
    pub distance: f32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NavigationProjectionStatus {
    Projected,
    NoEligibleRegion,
    OutsideProjectionLimit,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationProjectionReport {
    pub status: NavigationProjectionStatus,
    pub projection: Option<NavigationProjection>,
    /// Distance to the closest eligible point even when the explicit limit rejects it.
    pub closest_distance: Option<f32>,
    pub eligible_regions: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traversal: Option<NavigationTraversalCapabilities>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub excluded_links: BTreeSet<String>,
    pub start: [f32; 3],
    pub goal: [f32; 3],
    pub profile: NavigationQueryProfile,
    pub max_projection_distance: f32,
    pub max_visited: u32,
    #[serde(default)]
    pub excluded_regions: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NavigationRouteStatus {
    Found,
    StartNotFound,
    GoalNotFound,
    Disconnected,
    BudgetExceeded,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRoute {
    /// Segment-start waypoint index to a directed link UUID. These air segments
    /// are the only segments not contained in their declared floor region.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub traversals: BTreeMap<usize, String>,
    pub source_hash: String,
    pub request: NavigationRouteRequest,
    pub status: NavigationRouteStatus,
    pub reason: String,
    pub start: NavigationProjectionReport,
    pub goal: NavigationProjectionReport,
    /// Projected start, crossed portal midpoints/link anchors, and projected goal.
    pub waypoints: Vec<[f32; 3]>,
    /// Region for each successive waypoint segment; length = waypoints.len()-1.
    pub regions: Vec<String>,
    pub portals: Vec<String>,
    pub distance: f32,
    pub visited: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavigationError {
    pub code: String,
    pub path: String,
    pub message: String,
}
impl std::fmt::Display for NavigationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at {}: {}", self.code, self.path, self.message)
    }
}
impl std::error::Error for NavigationError {}
impl NavigationError {
    pub(crate) fn new(code: &str, path: impl Into<String>, message: &str) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
        }
    }
}

pub fn validate_navigation_mesh(mesh: &NavigationMesh) -> Result<(), String> {
    geometry::validate_geometry(mesh, |_, _, _| {}).map_err(|e| e.to_string())
}

// Only the floating-point fields can lose information on this derived serde
// roundtrip. Keep the regular codec and its ordered diagnostics for unsafe
// values. Geometry and link admission still run on every eligible mesh.
fn mesh_wire_eligible(mesh: &NavigationMesh) -> bool {
    fn safe(v: f32) -> bool {
        v.abs() < 9_007_199_254_740_992.0_f32
    }
    fn point(p: &[f32; 3]) -> bool {
        p.iter().copied().all(safe)
    }
    fn dimensions(NavigationClearance { radius, height }: NavigationClearance) -> bool {
        safe(radius) && safe(height)
    }

    let NavigationMesh {
        regions,
        portals,
        links,
    } = mesh;
    regions.values().all(
        |NavigationRegion {
             vertices,
             clearance,
         }| { dimensions(*clearance) && vertices.iter().all(point) },
    ) && portals.values().all(|portal| {
        let NavigationPortal {
            from: _,
            to: _,
            endpoints,
            bidirectional: _,
        } = portal;
        endpoints.iter().all(point)
    }) && links.values().all(|link| {
        let NavigationLink {
            from: _,
            to: _,
            entry,
            exit,
            kind: _,
            clearance,
            enabled: _,
            extra_cost,
        } = link;
        point(entry) && point(exit) && dimensions(*clearance) && safe(*extra_cost)
    })
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<NavigationMesh>(NAVIGATION_MESH, json!({
        "description": "Static world-space convex capsule-center surfaces and shared-boundary portals. Clearance is explicitly author-certified; no collision/visual-mesh inference. Entity transforms do not transform these world coordinates.",
        "bounds": {"regions":512,"portals":1024,"links":256,"vertices_per_region":16,"visited_states":2561},
        "fields": {
            "links": "Optional canonical UUID to directed {from,to,entry,exit,kind:jump|drop|ride,clearance,enabled,extra_cost}. Endpoints lie inside incident regions; explicit query/controller capabilities required. Ride execution requires the physics navigation carrier binding component.",
            "regions": "Canonical UUID to {vertices:[[x,y,z]],clearance:{radius,height}}. Upward convex coplanar floor points, already inset for the declared capsule dimensions.",
            "portals": "Canonical UUID to {from,to,endpoints:[[x,y,z],[x,y,z]],bidirectional:true}. IDs refer to regions in this mesh. Both endpoints must share a boundary edge of both incident regions; no gaps, jumps or teleports."
        },
        "smoothing": "PreparedNavigation::smooth_route: opt-in bounded corridor shortcuts, preserving per-region crossing gates and traversal anchors. 2..64 lookahead; 1..16384 portal tests. Search cost and corridor remain unchanged.",
        "query": "Explicit radius/height/slope/projection-distance/visited budget. Deterministic shortest route within the portal-midpoint graph; not a continuous geodesic. Reports rejected projections, disconnected regions and exhausted budget. Physics remains collision authority.",
        "geometry_tolerance_metres": NAVIGATION_GEOMETRY_EPSILON
    }), validate_navigation_mesh)?;
    builder.enable_runtime_component_validation::<NavigationMesh>(
        NAVIGATION_MESH,
        mesh_wire_eligible,
    )?;
    builder.enable_runtime_component_hash::<NavigationMesh>(NAVIGATION_MESH)?;
    builder
        .model_registry_mut()
        .cache_component_decode::<NavigationMesh>(NAVIGATION_MESH)
}
