use super::*;
use std::cell::RefCell;

struct PlatformerDijkstraScratch {
    distances: Vec<u64>,
    visited: Vec<bool>,
    prev_node: Vec<usize>,
    prev_link_idx: Vec<usize>,
}

impl PlatformerDijkstraScratch {
    fn new() -> Self {
        Self {
            distances: Vec::new(),
            visited: Vec::new(),
            prev_node: Vec::new(),
            prev_link_idx: Vec::new(),
        }
    }

    fn reset(&mut self, node_count: usize) {
        self.distances.clear();
        self.distances.resize(node_count, u64::MAX);
        self.visited.clear();
        self.visited.resize(node_count, false);
        self.prev_node.clear();
        self.prev_node.resize(node_count, usize::MAX);
        self.prev_link_idx.clear();
        self.prev_link_idx.resize(node_count, usize::MAX);
    }

    fn cap(&mut self) {
        if self.distances.capacity() > MAX_PLATFORMER_NODES2D {
            self.distances.truncate(MAX_PLATFORMER_NODES2D);
            self.distances.shrink_to(MAX_PLATFORMER_NODES2D);
        }
        if self.visited.capacity() > MAX_PLATFORMER_NODES2D {
            self.visited.truncate(MAX_PLATFORMER_NODES2D);
            self.visited.shrink_to(MAX_PLATFORMER_NODES2D);
        }
        if self.prev_node.capacity() > MAX_PLATFORMER_NODES2D {
            self.prev_node.truncate(MAX_PLATFORMER_NODES2D);
            self.prev_node.shrink_to(MAX_PLATFORMER_NODES2D);
        }
        if self.prev_link_idx.capacity() > MAX_PLATFORMER_NODES2D {
            self.prev_link_idx.truncate(MAX_PLATFORMER_NODES2D);
            self.prev_link_idx.shrink_to(MAX_PLATFORMER_NODES2D);
        }
    }
}

thread_local! {
    static PLATFORMER_DIJKSTRA_SCRATCH: RefCell<PlatformerDijkstraScratch> =
        RefCell::new(PlatformerDijkstraScratch::new());
}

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
    let mut scratch = PLATFORMER_DIJKSTRA_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::replace(&mut *s, PlatformerDijkstraScratch::new()))
            .unwrap_or_else(|_| PlatformerDijkstraScratch::new())
    });
    let result = route_platformer2d_with_scratch(g, start, goal, radius, height, &mut scratch);
    scratch.cap();
    PLATFORMER_DIJKSTRA_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

fn route_platformer2d_with_scratch(
    g: &PlatformerGraph2d,
    start: &str,
    goal: &str,
    radius: f32,
    height: f32,
    scratch: &mut PlatformerDijkstraScratch,
) -> Result<Option<Vec<String>>, String> {
    // `g.nodes` is a BTreeMap with <= MAX_PLATFORMER_NODES2D (128) canonical UUID keys.
    // Collecting stack-sized borrowed `&str` slices preserves ascending UUID tie-breaking
    // without allocating per-query BTreeMap/BTreeSet nodes or intermediate Strings.
    let node_count = g.nodes.len();
    let mut node_ids: [&str; MAX_PLATFORMER_NODES2D] = [""; MAX_PLATFORMER_NODES2D];
    for (idx, key) in g.nodes.keys().enumerate() {
        node_ids[idx] = key.as_str();
    }
    let node_slice = &node_ids[..node_count];
    let start_idx = node_slice
        .binary_search(&start)
        .map_err(|_| "Invalid platformer route endpoints/profile")?;
    let goal_idx = node_slice
        .binary_search(&goal)
        .map_err(|_| "Invalid platformer route endpoints/profile")?;

    scratch.reset(node_count);
    scratch.distances[start_idx] = 0;

    for _ in 0..node_count {
        let mut best_idx = usize::MAX;
        let mut best_cost = u64::MAX;
        for i in 0..node_count {
            if !scratch.visited[i] && scratch.distances[i] < best_cost {
                best_cost = scratch.distances[i];
                best_idx = i;
            }
        }
        if best_idx == usize::MAX {
            break;
        }
        if best_idx == goal_idx {
            let mut path = Vec::new();
            let mut cursor = goal_idx;
            while cursor != start_idx {
                let from = scratch.prev_node[cursor];
                let link_idx = scratch.prev_link_idx[cursor];
                if from == usize::MAX || link_idx == usize::MAX {
                    return Err("Broken platformer route predecessor".into());
                }
                let link_key = g
                    .links
                    .keys()
                    .nth(link_idx)
                    .ok_or("Broken platformer route predecessor")?;
                path.push(link_key.clone());
                cursor = from;
            }
            path.reverse();
            return Ok(Some(path));
        }
        scratch.visited[best_idx] = true;
        let best_id = node_slice[best_idx];
        for (link_idx, link) in g.links.values().enumerate() {
            if link.from.as_str() != best_id
                || !link.enabled
                || link.radius < radius
                || link.height < height
            {
                continue;
            }
            let Ok(to_idx) = node_slice.binary_search(&link.to.as_str()) else {
                continue;
            };
            let next = best_cost + u64::from(link.cost);
            if next < scratch.distances[to_idx] {
                scratch.distances[to_idx] = next;
                scratch.prev_node[to_idx] = best_idx;
                scratch.prev_link_idx[to_idx] = link_idx;
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_dijkstra(
        g: &PlatformerGraph2d,
        start: &str,
        goal: &str,
        radius: f32,
        height: f32,
    ) -> Option<Vec<String>> {
        let mut distances = BTreeMap::from([(start.to_owned(), 0u64)]);
        let mut previous: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut visited = BTreeSet::new();
        for _ in 0..g.nodes.len() {
            let (node, cost) = distances
                .iter()
                .filter(|(n, _)| !visited.contains(*n))
                .min_by_key(|(n, c)| (**c, *n))
                .map(|(n, c)| (n.clone(), *c))?;
            if node == goal {
                let mut path = Vec::new();
                let mut cursor = goal;
                while cursor != start {
                    let (from, link) = previous.get(cursor)?;
                    path.push(link.clone());
                    cursor = from;
                }
                path.reverse();
                return Some(path);
            }
            visited.insert(node.clone());
            for (key, link) in &g.links {
                if link.from != node
                    || !link.enabled
                    || link.radius < radius
                    || link.height < height
                {
                    continue;
                }
                let next = cost + u64::from(link.cost);
                if distances.get(&link.to).is_none_or(|old| next < *old) {
                    distances.insert(link.to.clone(), next);
                    previous.insert(link.to.clone(), (node.clone(), key.clone()));
                }
            }
        }
        None
    }

    #[test]
    fn wave46_platformer_dijkstra_scratch_matches_reference_and_stays_bounded() {
        let s0 = "a1000000-0000-4000-8000-000000000001".to_owned();
        let n_start = "b1000000-0000-4000-8000-000000000001".to_owned();
        let n_mid_a = "b1000000-0000-4000-8000-000000000002".to_owned();
        let n_mid_b = "b1000000-0000-4000-8000-000000000003".to_owned();
        let n_goal = "b1000000-0000-4000-8000-000000000004".to_owned();
        let l1 = "c1000000-0000-4000-8000-000000000001".to_owned();
        let l2 = "c1000000-0000-4000-8000-000000000002".to_owned();
        let l3 = "c1000000-0000-4000-8000-000000000003".to_owned();
        let l4 = "c1000000-0000-4000-8000-000000000004".to_owned();

        let make_node = |x: f32| PlatformerNode2d {
            support: 0,
            x,
            tile_cell: None,
            tile_edge: None,
        };
        let make_link = |from: &str, to: &str, cost: u32| PlatformerLink2d {
            from: from.to_owned(),
            to: to.to_owned(),
            kind: PlatformerLinkKind2d::Walk,
            cost,
            timeout_ticks: 120,
            radius: 0.4,
            height: 1.6,
            carrier: None,
            enabled: true,
        };

        let graph = PlatformerGraph2d {
            supports: vec![s0],
            nodes: BTreeMap::from([
                (n_start.clone(), make_node(-0.4)),
                (n_mid_a.clone(), make_node(-0.1)),
                (n_mid_b.clone(), make_node(0.1)),
                (n_goal.clone(), make_node(0.4)),
            ]),
            links: BTreeMap::from([
                (l1.clone(), make_link(&n_start, &n_mid_a, 10)),
                (l2.clone(), make_link(&n_start, &n_mid_b, 10)),
                (l3.clone(), make_link(&n_mid_a, &n_goal, 10)),
                (l4.clone(), make_link(&n_mid_b, &n_goal, 10)),
            ]),
        };

        let expected = reference_dijkstra(&graph, &n_start, &n_goal, 0.3, 1.2);
        assert_eq!(expected, Some(vec![l1.clone(), l3.clone()]));

        // Warm scratch, then verify repeated queries produce exact parity and zero capacity growth.
        let first = route_platformer2d(&graph, &n_start, &n_goal, 0.3, 1.2).unwrap();
        assert_eq!(first, expected);
        let cap_after_first = PLATFORMER_DIJKSTRA_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.distances.capacity(),
                s.visited.capacity(),
                s.prev_node.capacity(),
                s.prev_link_idx.capacity(),
            )
        });
        assert!(cap_after_first.0 <= MAX_PLATFORMER_NODES2D);

        for _ in 0..32 {
            let route = route_platformer2d(&graph, &n_start, &n_goal, 0.3, 1.2).unwrap();
            assert_eq!(route, expected);
        }
        let cap_after_many = PLATFORMER_DIJKSTRA_SCRATCH.with(|cell| {
            let s = cell.borrow();
            (
                s.distances.capacity(),
                s.visited.capacity(),
                s.prev_node.capacity(),
                s.prev_link_idx.capacity(),
            )
        });
        assert_eq!(cap_after_first, cap_after_many);
    }
}
