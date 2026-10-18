use super::*;
pub(super) fn validate(g: &PlatformerGraph2d) -> Result<(), String> {
    if g.supports.is_empty()
        || g.supports.len() > 128
        || g.supports.iter().any(|s| !id(s))
        || g.supports.iter().collect::<BTreeSet<_>>().len() != g.supports.len()
        || g.nodes.is_empty()
        || g.nodes.len() > MAX_PLATFORMER_NODES2D
        || g.links.len() > MAX_PLATFORMER_LINKS2D
    {
        return Err("Platformer graph exceeds 128 nodes/256 links".into());
    }
    for (key, n) in &g.nodes {
        if !id(key)
            || n.support >= g.supports.len()
            || !bounded(n.x, -0.5, 0.5)
            || n.tile_edge
                .is_some_and(|edge| edge >= 8 || n.tile_cell.is_none())
            || n.tile_cell.is_some_and(|c| c.iter().any(|v| *v >= 128))
        {
            return Err("Invalid platformer station UUID or local offset".into());
        }
    }
    for (key, l) in &g.links {
        if !id(key)
            || l.from == l.to
            || !g.nodes.contains_key(&l.from)
            || !g.nodes.contains_key(&l.to)
            || !(1..=1_000_000).contains(&l.cost)
            || !(1..=3600).contains(&l.timeout_ticks)
            || !bounded(l.radius, 0.001, 100.)
            || !bounded(l.height, 2. * l.radius, 1000.)
            || l.carrier.is_some_and(|c| c >= g.supports.len())
            || (l.kind == PlatformerLinkKind2d::Ride) != l.carrier.is_some()
            || (l.kind == PlatformerLinkKind2d::Walk
                && (g.nodes[&l.from].support != g.nodes[&l.to].support
                    || g.nodes[&l.from].tile_cell != g.nodes[&l.to].tile_cell
                    || g.nodes[&l.from].tile_edge != g.nodes[&l.to].tile_edge))
            || l.carrier
                .as_ref()
                .is_some_and(|c| c == &g.nodes[&l.from].support || c == &g.nodes[&l.to].support)
        {
            return Err("Invalid platformer link endpoints, carrier, clearance or bounds".into());
        }
    }
    Ok(())
}
/// Bounded deterministic Dijkstra. Positive authored costs and UUID ordering fix
/// ties. Disabled or too-small links close immediately; a route is not clearance
/// evidence for the intervening physical flight. None means disconnected.
pub fn route_platformer2d(
    g: &PlatformerGraph2d,
    start: &str,
    goal: &str,
    radius: f32,
    height: f32,
) -> Result<Option<Vec<String>>, String> {
    validate(g)?;
    if !g.nodes.contains_key(start)
        || !g.nodes.contains_key(goal)
        || !bounded(radius, 0.001, 100.)
        || !bounded(height, 2. * radius, 1000.)
    {
        return Err("Invalid platformer route endpoints/profile".into());
    }
    let mut distances = BTreeMap::from([(start.to_owned(), 0u64)]);
    let mut previous: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut visited = BTreeSet::new();
    for _ in 0..g.nodes.len() {
        let Some((node, cost)) = distances
            .iter()
            .filter(|(n, _)| !visited.contains(*n))
            .min_by_key(|(n, c)| (**c, *n))
            .map(|(n, c)| (n.clone(), *c))
        else {
            break;
        };
        if node == goal {
            let mut path = Vec::new();
            let mut cursor = goal;
            while cursor != start {
                let (from, link) = previous
                    .get(cursor)
                    .ok_or("Broken platformer route predecessor")?;
                path.push(link.clone());
                cursor = from;
            }
            path.reverse();
            return Ok(Some(path));
        }
        visited.insert(node.clone());
        for (key, link) in &g.links {
            if link.from != node || !link.enabled || link.radius < radius || link.height < height {
                continue;
            }
            let next = cost + u64::from(link.cost);
            if distances.get(&link.to).is_none_or(|old| next < *old) {
                distances.insert(link.to.clone(), next);
                previous.insert(link.to.clone(), (node.clone(), key.clone()));
            }
        }
    }
    Ok(None)
}
