use super::*;

impl PreparedNavigation2d {
    pub fn route(
        &self,
        start: [f32; 2],
        goal: [f32; 2],
        max_cost: u32,
    ) -> Result<NavigationRouteResult2d, String> {
        validation::validate_point(start)?;
        validation::validate_point(goal)?;
        validation::validate_cost(max_cost)?;
        let mut result = NavigationRouteResult2d {
            source_hash: self.source_hash.clone(),
            preparation_hash: self.preparation_hash.clone(),
            query: NavigationQuery2d {
                start,
                goal,
                profile: self.profile,
                excluded_cells: self.exclusions.clone(),
                max_cost,
            },
            status: NavigationRouteStatus2d::StartBlocked,
            reason: "Start footprint is outside or blocked".into(),
            route: None,
        };
        let Some(start_cell) = self.containing_cell(start) else {
            return Ok(result);
        };
        if !self.segment_clear(start, start)? {
            return Ok(result);
        }
        // Already-arrived actors must not travel to a center and back. Point
        // clearance still applies even when no physical movement is requested.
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
        if !self.segment_clear(start, self.center(start_cell))? {
            result.reason = "Start link to its cell center is blocked".into();
            return Ok(result);
        }
        result.status = NavigationRouteStatus2d::GoalBlocked;
        result.reason = "Goal footprint is outside or blocked".into();
        let Some(goal_cell) = self.containing_cell(goal) else {
            return Ok(result);
        };
        if !self.segment_clear(goal, goal)? {
            return Ok(result);
        }
        if !self.segment_clear(self.center(goal_cell), goal)? {
            result.reason = "Goal link from its cell center is blocked".into();
            return Ok(result);
        }
        // For four-neighbor centers, the expanded connecting rectangle covers
        // exactly cells already checked by either endpoint footprint. Therefore
        // center eligibility suffices for every axis-aligned search edge.
        let Some(path) =
            self.eligible
                .shortest_path(start_cell, goal_cell, &BTreeSet::new(), max_cost)?
        else {
            result.status = NavigationRouteStatus2d::Unreachable;
            result.reason = "No center route within max_cost".into();
            return Ok(result);
        };
        if path.cells.len() > MAX_NAVIGATION_PATH_CELLS2D {
            result.status = NavigationRouteStatus2d::RouteLimit;
            result.reason = "Route exceeds 512 cells".into();
            return Ok(result);
        }
        let mut waypoints = Vec::with_capacity(path.cells.len() + 2);
        waypoints.push(start);
        for point in path
            .cells
            .iter()
            .map(|cell| self.center(*cell))
            .chain([goal])
        {
            if waypoints.last() != Some(&point) {
                waypoints.push(point);
            }
        }
        result.status = NavigationRouteStatus2d::Found;
        result.reason = "Weighted center route found".into();
        result.route = Some(NavigationRoute2d {
            cells: path.cells,
            waypoints,
            cost: path.cost,
        });
        Ok(result)
    }
}
