//! Bounded structural checks. Consumer certification binds captures to geometry
//! and checks completed reports against canonical search; no validator steps jobs.
use super::*;
fn fail(message: &str) -> Result<(), String> {
    Err(format!("Navigation3D job: {message}"))
}
fn id(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|v| v.to_string() == value)
}
fn finite(value: f32) -> bool {
    value.is_finite() && (0. ..=2_000_000_000.).contains(&value)
}
pub(super) fn validate_input(input: &NavigationRouteJobInput) -> Result<(), String> {
    let n = input.nodes.len();
    if n == 0
        || n > MAX_STATES
        || input.regions.is_empty()
        || input.regions.len() > MAX_NAVIGATION_REGIONS
        || input.exits.len() != input.regions.len()
        || input.entries.len() > MAX_NAVIGATION_PORTALS + crate::MAX_NAVIGATION_LINKS
        || !input.regions.windows(2).all(|v| v[0] < v[1])
        || input.regions.iter().any(|v| !id(v))
        || input.base.source_hash.len() != 64
        || !input
            .base
            .source_hash
            .bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
        || input.base.request.max_visited == 0
        || input.base.request.max_visited > MAX_NAVIGATION_VISITED
        || input.start.is_some_and(|i| i >= n)
        || input.goal_region.is_some_and(|i| i >= input.regions.len())
    {
        return fail("invalid captured bounds or identity");
    }
    geometry::clearance(NavigationClearance {
        radius: input.base.request.profile.radius,
        height: input.base.request.profile.height,
    })
    .map_err(|e| e.to_string())?;
    for point in [input.base.request.start, input.base.request.goal] {
        geometry::point(point).map_err(|e| e.to_string())?;
    }
    if !input.base.waypoints.is_empty()
        || !input.base.regions.is_empty()
        || !input.base.portals.is_empty()
        || !input.base.traversals.is_empty()
        || input.base.visited != 0
        || input.base.distance != 0.
        || !matches!(
            input.base.status,
            NavigationRouteStatus::Disconnected
                | NavigationRouteStatus::StartNotFound
                | NavigationRouteStatus::GoalNotFound
        )
    {
        return fail("capture contains a computed route");
    }
    let query = &input.base.request;
    if !query.profile.max_slope_degrees.is_finite()
        || !(0.0..=89.).contains(&query.profile.max_slope_degrees)
        || !query.max_projection_distance.is_finite()
        || !(0.0..=100000.).contains(&query.max_projection_distance)
        || query.excluded_regions.len() > MAX_NAVIGATION_REGIONS
        || query
            .excluded_regions
            .iter()
            .any(|id| input.regions.binary_search(id).is_err())
        || query.excluded_links.len() > crate::MAX_NAVIGATION_LINKS
        || query.excluded_links.iter().any(|id| {
            !input
                .entries
                .iter()
                .any(|(name, link)| name == id && link.is_some())
        })
    {
        return fail("invalid captured request");
    }
    if let Some(capabilities) = &query.traversal {
        capabilities.validate()?;
    }
    let mut ids = BTreeSet::new();
    for (name, link) in &input.entries {
        if !id(name) || !ids.insert(name) {
            return fail("invalid arrival IDs");
        }
        if let Some((point, extra)) = link {
            geometry::point(*point).map_err(|e| e.to_string())?;
            if !finite(*extra) {
                return fail("invalid link cost");
            }
        }
    }
    for (region, entry, point) in &input.nodes {
        if *region >= input.regions.len() || entry.is_some_and(|i| i >= input.entries.len()) {
            return fail("invalid captured node");
        }
        geometry::point(*point).map_err(|e| e.to_string())?;
    }
    let key = |i: usize| {
        (
            &input.regions[input.nodes[i].0],
            input.nodes[i].1.map(|e| &input.entries[e].0),
        )
    };
    if !(1..n).all(|i| key(i - 1) < key(i)) {
        return fail("state ordering differs from UUID ties");
    }
    let mut edges = 0;
    for exits in &input.exits {
        let mut seen = BTreeSet::new();
        for to in exits {
            if *to >= n || input.nodes[*to].1.is_none() || !seen.insert(*to) {
                return fail("invalid or duplicate edge");
            }
        }
        edges += exits.len();
    }
    if edges > 2 * MAX_NAVIGATION_PORTALS + crate::MAX_NAVIGATION_LINKS {
        return fail("edge capacity exceeded");
    }
    match (&input.base.start.projection, input.start) {
        (Some(p), Some(i))
            if input.nodes[i].1.is_none()
                && input.regions[input.nodes[i].0] == p.region
                && input.nodes[i].2 == p.point => {}
        (None, None) if input.base.status == NavigationRouteStatus::StartNotFound => {}
        _ => return fail("start projection mismatch"),
    }
    match (&input.base.goal.projection, input.goal_region) {
        (Some(p), Some(i)) if input.regions[i] == p.region => {
            geometry::point(p.point).map_err(|e| e.to_string())?;
        }
        (None, None) if input.base.status != NavigationRouteStatus::Disconnected => {}
        _ => return fail("goal projection mismatch"),
    }
    if input.start.is_some()
        && input.goal_region.is_some()
        && input.base.status != NavigationRouteStatus::Disconnected
    {
        return fail("invalid early decision");
    }
    Ok(())
}
pub(super) fn validate_progress(
    input: &NavigationRouteJobInput,
    p: &NavigationRouteJobProgress,
) -> Result<(), String> {
    let n = input.nodes.len();
    let s = &p.search;
    if s.costs.len() != n
        || s.settled.len() != n
        || s.predecessors.len() != n
        || s.frontier.len() > n
        || p.reverse.len() > n
        || p.reverse.iter().any(|i| *i >= n)
        || p.visited > input.base.request.max_visited
        || p.operations
            > (MAX_STATES * (2 * MAX_NAVIGATION_PORTALS + crate::MAX_NAVIGATION_LINKS + 4)) as u64
        || s.settled.iter().filter(|v| **v).count() != p.visited as usize
    {
        return fail("invalid continuation bounds");
    }
    let start = input.start.unwrap_or(0);
    if s.costs[start] != Some(0.) || s.predecessors[start].is_some() {
        return fail("invalid initial label");
    }
    let mut queued = vec![false; n];
    for (cost, i) in &s.frontier {
        if *i >= n || queued[*i] || s.settled[*i] || s.costs[*i].map(Cost) != Some(*cost) {
            return fail("invalid frontier");
        }
        queued[*i] = true;
    }
    for (i, is_queued) in queued.iter().copied().enumerate() {
        let Some(cost) = s.costs[i] else {
            if s.predecessors[i].is_some() || s.settled[i] || is_queued {
                return fail("unseen node retains history");
            }
            continue;
        };
        if !finite(cost) || !(s.settled[i] || is_queued) {
            return fail("invalid label membership");
        }
        if i != start {
            let parent = s.predecessors[i].ok_or("Navigation3D missing predecessor")?;
            if parent >= n
                || parent == i
                || !s.settled[parent]
                || s.costs[parent].is_none()
                || !input.exits[input.nodes[parent].0].contains(&i)
                || input.cost(parent, i, s.costs[parent].unwrap()) != cost
            {
                return fail("invalid predecessor edge or distance");
            }
        }
    }
    // Each parent chain must reach the initial state; memoize already checked
    // chains so zero-length edges cannot hide a cycle or cause quadratic replay.
    let mut colors = vec![0u8; n];
    colors[start] = 2;
    for i in 0..n {
        if s.costs[i].is_none() || colors[i] == 2 {
            continue;
        }
        let mut chain = Vec::new();
        let mut cursor = i;
        while colors[cursor] == 0 {
            colors[cursor] = 1;
            chain.push(cursor);
            cursor = s.predecessors[cursor].ok_or("Navigation3D chain has no root")?;
        }
        if colors[cursor] == 1 {
            return fail("predecessor cycle");
        }
        for node in chain {
            colors[node] = 2;
        }
    }
    if let Some((cost, i)) = p.best
        && (i >= n
            || !s.settled[i]
            || Some(input.nodes[i].0) != input.goal_region
            || !finite(cost)
            || cost
                != s.costs[i].unwrap()
                    + Vec3::from_array(input.nodes[i].2).distance(Vec3::from_array(
                        input
                            .base
                            .goal
                            .projection
                            .as_ref()
                            .ok_or("Missing goal")?
                            .point,
                    )))
    {
        return fail("invalid goal label");
    }
    if !p
        .reverse
        .windows(2)
        .all(|v| s.predecessors[v[0]] == Some(v[1]))
        || (!p.reverse.is_empty() && p.reverse.first().copied() != p.best.map(|v| v.1))
    {
        return fail("reconstruction differs from predecessor chain");
    }
    match p.phase {
        Phase::Search if !p.reverse.is_empty() => return fail("search retains path"),
        Phase::Expand { node, edge } => {
            if node >= n
                || !s.settled[node]
                || edge > input.exits[input.nodes[node].0].len()
                || !p.reverse.is_empty()
            {
                return fail("invalid expansion cursor");
            }
        }
        Phase::Reconstruct { cursor } => {
            if cursor >= n
                || !s.settled[cursor]
                || p.best.is_none()
                || p.reverse
                    .last()
                    .map_or(p.best.map(|v| v.1) != Some(cursor), |last| {
                        s.predecessors[*last] != Some(cursor)
                    })
            {
                return fail("invalid reconstruction cursor");
            }
        }
        Phase::Done => {
            let output = p
                .output
                .as_ref()
                .ok_or("Navigation3D completed result missing")?;
            if output.reverse != p.reverse
                || output.visited != p.visited
                || (output.status == NavigationRouteStatus::Found
                    && Some(output.distance) != p.best.map(|v| v.0))
            {
                return fail("completed continuation mismatch");
            }
            validate_result(input, output)?;
        }
        _ => {}
    }
    if p.phase != Phase::Done && p.output.is_some() {
        return fail("unfinished job has output");
    }
    Ok(())
}
pub(super) fn validate_result(
    input: &NavigationRouteJobInput,
    output: &NavigationRouteJobOutput,
) -> Result<(), String> {
    if output.visited > input.base.request.max_visited
        || !finite(output.distance)
        || output.reverse.len() > input.nodes.len()
        || output.reverse.iter().any(|i| *i >= input.nodes.len())
    {
        return fail("invalid output bounds");
    }
    match output.status {
        NavigationRouteStatus::Found => {
            if input.start.is_none() || input.goal_region.is_none() || output.reverse.is_empty() {
                return fail("found result lacks endpoints");
            }
            if output.reverse.last().copied() != input.start
                || output.reverse.first().map(|i| input.nodes[*i].0) != input.goal_region
                || output.visited == 0
            {
                return fail("invalid result endpoints");
            }
            let mut seen = BTreeSet::new();
            let mut cost = 0.;
            for i in &output.reverse {
                if !seen.insert(*i) {
                    return fail("result repeats state");
                }
            }
            for pair in output
                .reverse
                .iter()
                .rev()
                .copied()
                .collect::<Vec<_>>()
                .windows(2)
            {
                if !input.exits[input.nodes[pair[0]].0].contains(&pair[1]) {
                    return fail("result crosses missing edge");
                }
                cost = input.cost(pair[0], pair[1], cost);
            }
            cost += Vec3::from_array(input.nodes[output.reverse[0]].2).distance(Vec3::from_array(
                input
                    .base
                    .goal
                    .projection
                    .as_ref()
                    .ok_or("Missing goal")?
                    .point,
            ));
            if cost != output.distance {
                return fail("invalid result distance");
            }
        }
        NavigationRouteStatus::BudgetExceeded
            if output.visited != input.base.request.max_visited =>
        {
            return fail("invalid budget result");
        }
        NavigationRouteStatus::StartNotFound | NavigationRouteStatus::GoalNotFound
            if output.status != input.base.status || output.visited != 0 =>
        {
            return fail("invalid projection result");
        }
        _ => {}
    }
    if output.status != NavigationRouteStatus::Found
        && (!output.reverse.is_empty() || output.distance != 0.)
    {
        return fail("unsuccessful result retains path");
    }
    Ok(())
}
