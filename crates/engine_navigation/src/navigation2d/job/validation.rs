//! Linear structural validation; never replays graph search.
use super::*;

pub(super) fn validate_input(input: &NavigationRouteJobInput2d) -> Result<(), String> {
    let map = GridMap {
        width: input.width,
        height: input.height,
        costs: input.costs.clone(),
    };
    validate_navigation_source2d(&map, &input.frame)?;
    validate_navigation_query2d(&input.query)?;
    if input
        .query
        .excluded_cells
        .iter()
        .any(|cell| !map.contains(*cell))
        || [&input.source_hash, &input.preparation_hash]
            .iter()
            .any(|hash| {
                hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
    {
        return Err("Invalid Navigation2D captured provenance or exclusions".into());
    }
    let containing = |point: [f32; 2]| -> Option<u16> {
        let point = point.map(f64::from);
        let mut cell = [0; 2];
        for axis in 0..2 {
            let origin = f64::from(input.frame.origin[axis]);
            let size = f64::from(input.frame.cell_size[axis]);
            let count = [input.width, input.height][axis];
            if point[axis] < origin || point[axis] >= origin + f64::from(count) * size {
                return None;
            }
            cell[axis] = ((point[axis] - origin) / size).floor() as u16;
        }
        map.contains(cell).then(|| cell[1] * input.width + cell[0])
    };
    if input.start_cell != containing(input.query.start)
        || input.goal_cell != containing(input.query.goal)
    {
        return Err("Navigation2D captured endpoint cell mismatch".into());
    }
    let valid = match input.early {
        None => {
            input.query.start != input.query.goal
                && input
                    .start_cell
                    .is_some_and(|i| input.costs[usize::from(i)] > 0)
                && input
                    .goal_cell
                    .is_some_and(|i| input.costs[usize::from(i)] > 0)
        }
        Some(Early::Identical) => {
            input.query.start == input.query.goal && input.start_cell.is_some()
        }
        Some(Early::StartFootprint) => true,
        Some(Early::StartLink) => {
            input.start_cell.is_some() && input.query.start != input.query.goal
        }
        Some(Early::GoalFootprint) => {
            input.start_cell.is_some() && input.query.start != input.query.goal
        }
        Some(Early::GoalLink) => {
            input.start_cell.is_some()
                && input.goal_cell.is_some()
                && input.query.start != input.query.goal
        }
    };
    if !valid {
        return Err("Invalid Navigation2D captured endpoint decision".into());
    }
    Ok(())
}

pub(super) fn validate_progress(
    input: &NavigationRouteJobInput2d,
    progress: &NavigationRouteJobProgress2d,
) -> Result<(), String> {
    let count = input.costs.len();
    if progress.settled_cells as usize > count
        || progress.reverse_cells.len() > MAX_NAVIGATION_PATH_CELLS2D
        || progress
            .reverse_cells
            .iter()
            .any(|index| usize::from(*index) >= count)
    {
        return Err("Navigation2D continuation exceeds graph/path bounds".into());
    }
    for pair in progress.reverse_cells.windows(2) {
        if GridMap::distance(input.cell(pair[0]), input.cell(pair[1])) != 1 {
            return Err("Navigation2D reconstruction cells are not adjacent".into());
        }
    }
    match progress.phase {
        Phase::Ready => {
            if input.early.is_none()
                || progress.settled_cells != 0
                || !progress.reverse_cells.is_empty()
            {
                return Err("Invalid Navigation2D initial decision progress".into());
            }
        }
        Phase::Done { status } => {
            let early_status = match input.early {
                Some(Early::Identical) => Some(NavigationRouteStatus2d::Found),
                Some(Early::StartFootprint | Early::StartLink) => {
                    Some(NavigationRouteStatus2d::StartBlocked)
                }
                Some(Early::GoalFootprint | Early::GoalLink) => {
                    Some(NavigationRouteStatus2d::GoalBlocked)
                }
                None => None,
            };
            if early_status.is_some_and(|expected| expected != status)
                || (early_status.is_none()
                    && matches!(
                        status,
                        NavigationRouteStatus2d::StartBlocked
                            | NavigationRouteStatus2d::GoalBlocked
                    ))
            {
                return Err("Navigation2D completed status disagrees with captured query".into());
            }
            if (early_status.is_some() && progress.settled_cells != 0)
                || (early_status.is_none() && progress.settled_cells == 0)
                || (status == NavigationRouteStatus2d::RouteLimit
                    && progress.settled_cells as usize <= MAX_NAVIGATION_PATH_CELLS2D)
            {
                return Err("Navigation2D completed status has impossible settled work".into());
            }
            if status == NavigationRouteStatus2d::Found {
                if progress.reverse_cells.first().copied() != input.goal_cell
                    || progress.reverse_cells.last().copied() != input.start_cell
                {
                    return Err("Navigation2D completed path has wrong endpoints".into());
                }
                let mut seen = BTreeSet::new();
                let mut cost = 0;
                for (position, index) in progress.reverse_cells.iter().rev().enumerate() {
                    if !seen.insert(*index)
                        || (input.early != Some(Early::Identical)
                            && input.costs[usize::from(*index)] == 0)
                    {
                        return Err("Navigation2D completed path repeats or blocks a cell".into());
                    }
                    if position > 0 {
                        cost += u32::from(input.costs[usize::from(*index)]);
                    }
                }
                if cost > input.query.max_cost {
                    return Err("Navigation2D completed path exceeds max_cost".into());
                }
            } else if !progress.reverse_cells.is_empty() {
                return Err("Navigation2D unsuccessful result retains a path".into());
            }
        }
        Phase::Search | Phase::Reconstruct { .. } => {
            if input.early.is_some()
                || progress.distances.len() != count
                || progress.previous.len() != count
                || progress.heap.len() > count
                || progress.settled_cells == 0 && !progress.reverse_cells.is_empty()
            {
                return Err("Invalid Navigation2D search vector shape".into());
            }
            let start = usize::from(input.start_cell.ok_or("Missing Navigation2D start")?);
            if progress.distances[start] != 0 || progress.previous[start] != NO_PARENT {
                return Err("Invalid Navigation2D initial distance".into());
            }
            let mut discovered = 0;
            for index in 0..count {
                let distance = progress.distances[index];
                let previous = progress.previous[index];
                if distance == UNSEEN {
                    if previous != NO_PARENT {
                        return Err("Unseen Navigation2D cell retains a predecessor".into());
                    }
                    continue;
                }
                discovered += 1;
                if input.costs[index] == 0 || distance > input.query.max_cost {
                    return Err("Invalid Navigation2D discovered distance".into());
                }
                if index != start
                    && (usize::from(previous) >= count
                        || GridMap::distance(input.cell(index as u16), input.cell(previous)) != 1
                        || progress.distances[usize::from(previous)]
                            .checked_add(u32::from(input.costs[index]))
                            != Some(distance))
                {
                    return Err("Invalid Navigation2D predecessor label".into());
                }
            }
            let mut seen = vec![false; count];
            for (position, index) in progress.heap.iter().enumerate() {
                let cell = usize::from(*index);
                if cell >= count
                    || seen[cell]
                    || progress.distances[cell] == UNSEEN
                    || position > 0
                        && progress.key(progress.heap[(position - 1) / 2]) > progress.key(*index)
                {
                    return Err("Invalid Navigation2D frontier heap".into());
                }
                seen[cell] = true;
            }
            if discovered != progress.settled_cells as usize + progress.heap.len() {
                return Err("Navigation2D settled/frontier counts disagree".into());
            }
            // A label is discovered only while its predecessor is being popped.
            // Thus a frontier cell cannot already parent any discovered cell.
            if progress
                .previous
                .iter()
                .any(|parent| *parent != NO_PARENT && seen[usize::from(*parent)])
            {
                return Err("Navigation2D frontier contains a predecessor already expanded".into());
            }
            match progress.phase {
                Phase::Search if !progress.reverse_cells.is_empty() => {
                    return Err("Navigation2D search retains reconstruction cells".into());
                }
                Phase::Reconstruct { cursor, cost } => {
                    if usize::from(cursor) >= count
                        || progress.settled_cells == 0
                        || cost > input.query.max_cost
                        || progress.distances[usize::from(input.goal_cell.unwrap())] != cost
                        || progress.distances[usize::from(cursor)] == UNSEEN
                        || seen[usize::from(cursor)]
                        || seen[usize::from(input.goal_cell.unwrap())]
                        || (!progress.reverse_cells.is_empty()
                            && (progress.reverse_cells.first().copied() != input.goal_cell
                                || progress.previous
                                    [usize::from(*progress.reverse_cells.last().unwrap())]
                                    != cursor))
                    {
                        return Err("Invalid Navigation2D reconstruction cursor".into());
                    }
                    if progress
                        .reverse_cells
                        .windows(2)
                        .any(|pair| progress.previous[usize::from(pair[0])] != pair[1])
                    {
                        return Err(
                            "Navigation2D reconstruction differs from its predecessor chain".into(),
                        );
                    }
                }
                _ => {}
            }
            return Ok(());
        }
    }
    if !progress.distances.is_empty() || !progress.previous.is_empty() || !progress.heap.is_empty()
    {
        return Err("Navigation2D inactive phase retains frontier storage".into());
    }
    Ok(())
}
