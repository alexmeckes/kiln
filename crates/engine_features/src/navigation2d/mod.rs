//! Static world-XY routing over weighted GridMap cells. Physical followers retain
//! collision authority; neither preparation nor queries mutate a running world.
use crate::{GridCell, GridMap};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod destination_field;
mod job;
mod prepare;
mod query;
mod schema;
mod validation;
pub use destination_field::{
    NAVIGATION_DESTINATION_FIELD_JOB_WORK2D, NAVIGATION_DESTINATION_FIELD_JOB2D,
    NavigationDestinationField2d, NavigationDestinationFieldJob2d,
    NavigationDestinationFieldJobInput2d, NavigationDestinationFieldJobProgress2d,
    ValidatedNavigationDestinationField2d, navigation_destination_field_job2d_descriptor,
};
pub use job::{
    NAVIGATION_ROUTE_JOB_WORK2D, NAVIGATION_ROUTE_JOB2D, NavigationRouteJob2d,
    NavigationRouteJobInput2d, NavigationRouteJobProgress2d, navigation_route_job2d_descriptor,
};
pub use prepare::{PreparedNavigation2d, prepare_navigation_grid2d};
pub use schema::{
    navigation_excluded_cells_schema, navigation_grid2d_schema, navigation_profile2d_schema,
    navigation_query2d_schema,
};
pub use validation::{
    navigation_grid2d_source_hash, validate_navigation_grid2d, validate_navigation_profile2d,
    validate_navigation_query2d, validate_navigation_source2d,
};

pub const NAVIGATION_GRID2D: &str = "engine.navigation_grid2d@1";
pub const MAX_NAVIGATION_GRIDS2D: usize = 16;
pub const MAX_NAVIGATION_CELLS2D: usize = 16_384;
pub const MAX_NAVIGATION_PATH_CELLS2D: usize = 512;
pub const MAX_NAVIGATION_WAYPOINTS2D: usize = MAX_NAVIGATION_PATH_CELLS2D + 2;
pub const MAX_NAVIGATION_COST2D: u32 = MAX_NAVIGATION_CELLS2D as u32 * 1000;
pub const NAVIGATION_WORLD_LIMIT2D: f32 = 100_000.;

#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationGrid2d {
    /// Minimum world XY corner. Owner transforms do not move the navigation frame.
    pub origin: [f32; 2],
    /// Positive world lengths. Columns grow +X; rows grow +Y (unlike LevelMap).
    pub cell_size: [f32; 2],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationProfile2d {
    pub radius: f32,
    pub skin_width: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationQuery2d {
    pub start: [f32; 2],
    pub goal: [f32; 2],
    pub profile: NavigationProfile2d,
    #[serde(default)]
    pub excluded_cells: BTreeSet<GridCell>,
    pub max_cost: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NavigationRouteStatus2d {
    Found,
    StartBlocked,
    GoalBlocked,
    Unreachable,
    RouteLimit,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRoute2d {
    /// Includes start and goal cells. At most 512 cells, in traversal order.
    pub cells: Vec<GridCell>,
    /// Exact start, cell centers, exact goal; adjacent identical points are removed.
    /// Identical endpoints instead yield one point after footprint clearance.
    pub waypoints: Vec<[f32; 2]>,
    /// Sum of entered cell weights; start cell and endpoint links cost zero.
    pub cost: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationRouteResult2d {
    pub source_hash: String,
    pub preparation_hash: String,
    pub query: NavigationQuery2d,
    pub status: NavigationRouteStatus2d,
    pub reason: String,
    pub route: Option<NavigationRoute2d>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavigationInspection2d {
    pub source_hash: String,
    pub preparation_hash: String,
    /// Exact arithmetic bounds from authored f32 origin/size and integer dimensions.
    pub bounds: [[f64; 2]; 2],
    pub width: u16,
    pub height: u16,
    pub cell_size: [f32; 2],
    pub profile: NavigationProfile2d,
    pub effective_half_extent: f64,
    pub total_cells: usize,
    pub blocked_source_cells: usize,
    pub excluded_cells: usize,
    pub ineligible_cells: usize,
    /// Row-major center eligibility, including all explicit exclusions and clearance.
    pub eligible_cells: Vec<GridCell>,
}

/// Convenience query. Followers should retain PreparedNavigation2d for repeated
/// queries with the exact same source, profile and explicit exclusion set.
pub fn route_navigation2d(
    map: &GridMap,
    frame: &NavigationGrid2d,
    query: &NavigationQuery2d,
) -> Result<NavigationRouteResult2d, String> {
    validate_navigation_query2d(query)?;
    prepare_navigation_grid2d(map, frame, &query.profile, &query.excluded_cells)?.route(
        query.start,
        query.goal,
        query.max_cost,
    )
}

pub fn inspect_navigation_grid2d(
    map: &GridMap,
    frame: &NavigationGrid2d,
    profile: &NavigationProfile2d,
    excluded_cells: &BTreeSet<GridCell>,
) -> Result<NavigationInspection2d, String> {
    Ok(prepare_navigation_grid2d(map, frame, profile, excluded_cells)?.inspect())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    let mut descriptor = navigation_grid2d_schema();
    descriptor["requires"] = serde_json::json!([crate::GRID_MAP]);
    builder.register_component::<NavigationGrid2d>(
        NAVIGATION_GRID2D,
        descriptor,
        validate_navigation_grid2d,
    )?;
    builder.model_registry_mut().register_scene_validator(
        "engine.navigation_grid2d.scene@1",
        validation::validate_scene,
    )
}
