//! No search replay: structural continuations, then a complete Bellman
//! certificate on publication. Strict hop descent rules out zero-cost cycles.
use super::*;
fn fail() -> String {
    "Invalid Navigation3D destination field".into()
}
pub(super) fn input(i: &NavigationDestinationFieldInput) -> Result<(), String> {
    super::super::validation::validate_input(&i.graph)?;
    let g = &i.graph;
    let n = g.nodes.len();
    if g.base.request.start != g.base.request.goal
        || g.base.request.max_visited != MAX_NAVIGATION_VISITED
        || i.origins.len() != n
        || i.arrivals.len() != g.regions.len()
    {
        return Err(fail());
    }
    let mut origins = vec![None; n];
    for (region, exits) in g.exits.iter().enumerate() {
        for &node in exits {
            if origins[node].replace(region).is_some() {
                return Err(fail());
            }
        }
    }
    let mut arrivals = vec![Vec::new(); g.regions.len()];
    for (node, (region, entry, _)) in g.nodes.iter().enumerate() {
        if entry.is_some() {
            arrivals[*region].push(node);
        }
    }
    if origins != i.origins || arrivals != i.arrivals {
        return Err(fail());
    }
    Ok(())
}
fn labels(
    i: &NavigationDestinationFieldInput,
    f: &NavigationDestinationField,
) -> Result<(), String> {
    let n = i.graph.nodes.len();
    if f.labels.len() != n
        || f.next.len() != n
        || f.settled as usize > n
        || f.operations > (MAX_STATES * (MAX_STATES + 3) + 1) as u64
    {
        return Err(fail());
    }
    for node in 0..n {
        let Some(label) = f.labels[node] else {
            if f.next[node].is_some() {
                return Err(fail());
            }
            continue;
        };
        if i.graph.nodes[node].1.is_none()
            || !label.0.0.is_finite()
            || !(0. ..=1e15).contains(&label.0.0)
            || label.1 as usize >= n
        {
            return Err(fail());
        }
        match f.next[node] {
            None if i.terminal(node) == Some(label) => {}
            Some(next)
                if next < n
                    && next != node
                    && i.graph.exits[i.graph.nodes[node].0].contains(&next)
                    && f.labels[next].is_some_and(|tail| {
                        tail.1 < label.1 && i.edge(node, next, tail) == label
                    }) => {}
            _ => return Err(fail()),
        }
    }
    Ok(())
}
pub(super) fn field(
    i: &NavigationDestinationFieldInput,
    f: &NavigationDestinationField,
) -> Result<(), String> {
    labels(i, f)?;
    if f.settled as usize != f.labels.iter().flatten().count() {
        return Err(fail());
    }
    let operations = 1
        + 2 * u64::from(f.settled)
        + f.labels
            .iter()
            .enumerate()
            .filter(|(_, label)| label.is_some())
            .map(|(node, _)| i.predecessors(node).len() as u64)
            .sum::<u64>();
    if f.operations != operations {
        return Err("Destination field operation receipt differs from completed graph work".into());
    }
    for node in 0..i.graph.nodes.len() {
        if i.graph.nodes[node].1.is_none() {
            continue;
        }
        let mut best = i.terminal(node).map(|label| (label, None));
        for &next in &i.graph.exits[i.graph.nodes[node].0] {
            if let Some(tail) = f.labels[next] {
                let candidate = (i.edge(node, next, tail), Some(next));
                if best.is_none_or(|old| candidate < old) {
                    best = Some(candidate);
                }
            }
        }
        if f.labels[node].map(|label| (label, f.next[node])) != best {
            return Err(
                "Destination field violates optimal Bellman labels or successor ties".into(),
            );
        }
    }
    Ok(())
}
pub(super) fn progress(
    i: &NavigationDestinationFieldInput,
    p: &NavigationDestinationFieldProgress,
) -> Result<(), String> {
    labels(i, &p.field)?;
    let n = i.graph.nodes.len();
    if p.settled.len() != n
        || p.frontier.len() > n
        || p.settled.iter().filter(|v| **v).count() != p.field.settled as usize
    {
        return Err(fail());
    }
    let mut queued = vec![false; n];
    for &(label, node) in &p.frontier {
        if node >= n || queued[node] || p.settled[node] || p.field.labels[node] != Some(label) {
            return Err(fail());
        }
        queued[node] = true;
    }
    for (node, &queued) in queued.iter().enumerate() {
        if p.field.labels[node].is_some() != (p.settled[node] || queued)
            || p.field.next[node].is_some_and(|next| !p.settled[next])
        {
            return Err(fail());
        }
    }
    if let Some((node, edge)) = p.expansion
        && (node >= n || !p.settled[node] || edge > i.predecessors(node).len())
    {
        return Err(fail());
    }
    if p.done {
        if !p.frontier.is_empty() || p.expansion.is_some() {
            return Err(fail());
        }
        field(i, &p.field)?;
    }
    Ok(())
}
