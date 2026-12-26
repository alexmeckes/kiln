use super::*;
use engine_core::MAX_TICK;
use std::collections::BTreeSet;

static BEHAVIOR_TREE_SOURCE_HASH_CACHE: crate::SourceHashCache<BehaviorTree> =
    crate::SourceHashCache::new();

fn compute_tree_source_hash(source: &BehaviorTree) -> Result<String, String> {
    engine_core::canonical_hash(source)
}

pub(super) fn tree_source_hash(source: &BehaviorTree) -> Result<String, String> {
    BEHAVIOR_TREE_SOURCE_HASH_CACHE.get_or_compute(
        source,
        |cached, s| cached == s,
        Clone::clone,
        compute_tree_source_hash,
    )
}

pub(super) fn tree_source_hash_matches(
    source: &BehaviorTree,
    expected: &str,
) -> Result<bool, String> {
    BEHAVIOR_TREE_SOURCE_HASH_CACHE.matches_hash(
        source,
        expected,
        |cached, s| cached == s,
        Clone::clone,
        compute_tree_source_hash,
    )
}
pub(in crate::behavior) fn children(n: &BehaviorTreeNode) -> Vec<&str> {
    match n {
        BehaviorTreeNode::Sequence { children }
        | BehaviorTreeNode::Selector { children }
        | BehaviorTreeNode::Parallel { children, .. } => {
            children.iter().map(String::as_str).collect()
        }
        BehaviorTreeNode::ReactiveSelector { branches } => {
            branches.iter().map(|b| b.child.as_str()).collect()
        }
        BehaviorTreeNode::Invert { child }
        | BehaviorTreeNode::Repeat { child, .. }
        | BehaviorTreeNode::ReactiveSequence { child, .. } => vec![child],
        _ => vec![],
    }
}
fn walk(
    s: &BehaviorTree,
    id: &str,
    depth: usize,
    seen: &mut BTreeSet<String>,
) -> Result<(), String> {
    if depth > 8 || !seen.insert(id.into()) {
        return Err("Tree must have unique ownership, no cycles and depth<=8".into());
    }
    let n = s.nodes.get(id).ok_or("Missing behavior tree child")?;
    for c in children(n) {
        walk(s, c, depth + 1, seen)?;
    }
    Ok(())
}
pub fn validate_behavior_tree(s: &BehaviorTree) -> Result<(), String> {
    let fake = adapter(s);
    super::super::validate_behavior(&fake)?;
    if s.nodes.is_empty()
        || s.nodes.len() > 32
        || s.nodes.keys().any(|n| !super::super::validation::name(n))
    {
        return Err("Behavior tree requires1..32 bounded node names".into());
    }
    let mut seen = BTreeSet::new();
    walk(s, &s.root, 1, &mut seen)?;
    if seen.len() != s.nodes.len() {
        return Err("Every tree node must be reachable exactly once".into());
    }
    for n in s.nodes.values() {
        match n {
            BehaviorTreeNode::Sequence { children }
            | BehaviorTreeNode::Selector { children }
            | BehaviorTreeNode::Parallel { children, .. }
                if children.is_empty() || children.len() > 16 =>
            {
                return Err("Tree composites require1..16 ordered children".into());
            }
            BehaviorTreeNode::ReactiveSelector { branches } => {
                if branches.is_empty() || branches.len() > 16 {
                    return Err("Reactive selector requires1..16 ordered branches".into());
                }
                for branch in branches {
                    // Empty conditions are an explicit unconditional fallback.
                    super::super::validation::validate_calls(&fake, &branch.conditions)?;
                }
            }
            BehaviorTreeNode::ReactiveSequence { conditions, .. } => {
                if conditions.is_empty() {
                    return Err("Reactive sequence requires1..16 pure conditions".into());
                }
                super::super::validation::validate_calls(&fake, conditions)?;
            }
            BehaviorTreeNode::Repeat { count, .. } if !(1..=256).contains(count) => {
                return Err("Tree repeat count requires1..256".into());
            }
            BehaviorTreeNode::Condition { call } => {
                super::super::validation::validate_calls(&fake, std::slice::from_ref(call))?
            }
            BehaviorTreeNode::Wait { trigger } => {
                super::super::validation::validate_trigger(&fake, &s.parameters, trigger)?
            }
            BehaviorTreeNode::Task {
                start,
                tick,
                cancel,
                success,
                failure,
                timeout_ticks,
            } => {
                if !(1..=216000).contains(timeout_ticks) {
                    return Err("Tree task timeout requires1..216000".into());
                }
                for calls in [start, tick, cancel] {
                    super::super::validation::validate_calls(&fake, calls)?;
                }
                for call in success.iter().chain(failure) {
                    super::super::validation::validate_calls(&fake, std::slice::from_ref(call))?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
pub(super) fn source(
    r: &BehaviorRegistry,
    scene: &engine_model::Scene,
    id: &str,
    s: &BehaviorTree,
    params: &BTreeMap<String, BehaviorValue>,
) -> Result<(), String> {
    source_view(
        r,
        &super::super::registry::BehaviorSceneView::Scene(scene),
        id,
        s,
        params,
    )
}
pub(super) fn source_view(
    r: &BehaviorRegistry,
    view: &super::super::registry::BehaviorSceneView<'_, '_>,
    id: &str,
    s: &BehaviorTree,
    params: &BTreeMap<String, BehaviorValue>,
) -> Result<(), String> {
    let scene = view.scene();
    validate_behavior_tree(s)?;
    if scene
        .entities
        .get(id)
        .is_some_and(|e| e.components.contains_key(BEHAVIOR))
    {
        return Err("Behavior tree and FSM cannot own one entity".into());
    }
    let fake = adapter(s);
    r.validate_source_view(view, id, &fake, params)?;
    for n in s.nodes.values() {
        match n {
            BehaviorTreeNode::ReactiveSelector { branches } => {
                for branch in branches {
                    for condition in &branch.conditions {
                        r.validate_call_view(view, id, &fake, params, condition, true)?;
                    }
                }
            }
            BehaviorTreeNode::ReactiveSequence { conditions, .. } => {
                for condition in conditions {
                    r.validate_call_view(view, id, &fake, params, condition, true)?;
                }
            }
            BehaviorTreeNode::Condition { call } => {
                r.validate_call_view(view, id, &fake, params, call, true)?
            }
            BehaviorTreeNode::Task {
                start,
                tick,
                cancel,
                success,
                failure,
                ..
            } => {
                for call in start.iter().chain(tick).chain(cancel) {
                    r.validate_call_view(view, id, &fake, params, call, false)?;
                }
                for call in success.iter().chain(failure) {
                    r.validate_call_view(view, id, &fake, params, call, true)?;
                }
            }
            BehaviorTreeNode::Wait { trigger } => {
                super::super::validation::validate_trigger(&fake, params, trigger)?;
                if let BehaviorTrigger::SequenceMarker { source, name: _ } = trigger {
                    let target = registry::resolve_target(id, &fake, Some(source))?;
                    if !scene.entities[&target]
                        .components
                        .contains_key(crate::SEQUENCE)
                    {
                        return Err("Tree marker wait requires sequence binding".into());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}
pub(super) fn actions(s: &BehaviorTree) -> BTreeSet<String> {
    s.nodes
        .values()
        .filter_map(|n| {
            if let BehaviorTreeNode::Wait {
                trigger: BehaviorTrigger::Input { action, .. },
            } = n
            {
                Some(action.clone())
            } else {
                None
            }
        })
        .collect()
}
pub(in crate::behavior) fn state_valid(s: &BehaviorTreeState) -> Result<(), String> {
    if s.source_hash.len() != 64
        || !s
            .source_hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || s.admitted_tick > MAX_TICK
        || s.sampled_tick > MAX_TICK
        || s.sampled_tick < s.admitted_tick
        || s.memory.len() > 32
        || s.visited.len() > 32
        || s.visited.iter().collect::<BTreeSet<_>>().len() != s.visited.len()
        || s.memory.iter().any(|(id, m)| {
            !super::super::validation::name(id) || m.elapsed_ticks > MAX_TICK || m.cursor > 256
        })
        || s.previous_input.len() > 32
        || s.previous_input
            .values()
            .any(|v| !v.is_finite() || v.abs() > 1.)
    {
        return Err("Invalid bounded behavior tree sample".into());
    }
    super::super::validation::parameters(&s.parameters)?;
    Ok(())
}
pub(in crate::behavior) fn pair(
    source: &BehaviorTree,
    s: &BehaviorTreeState,
) -> Result<(), String> {
    state_valid(s)?;
    if !tree_source_hash_matches(source, &s.source_hash)?
        || s.memory.keys().ne(source.nodes.keys())
        || s.parameters.len() != source.parameters.len()
        || source.parameters.iter().any(|(n, v)| {
            s.parameters
                .get(n)
                .is_none_or(|p| p.value_type() != v.value_type())
        })
        || s.previous_input.keys().cloned().collect::<BTreeSet<_>>() != actions(source)
        || s.visited.iter().any(|n| !source.nodes.contains_key(n))
    {
        return Err("Tree source/parameters/memory do not match".into());
    }
    for (id, n) in &source.nodes {
        let m = &s.memory[id];
        let limit = match n {
            BehaviorTreeNode::Sequence { children } | BehaviorTreeNode::Selector { children } => {
                children.len() as u32
            }
            BehaviorTreeNode::ReactiveSelector { branches } => branches.len() as u32,
            BehaviorTreeNode::Repeat { count, .. } => *count,
            _ => 0,
        };
        if m.cursor > limit
            || (m.status == BehaviorTreeStatus::Idle && (m.cursor != 0 || m.elapsed_ticks != 0))
        {
            return Err("Tree cursor/idle memory is invalid".into());
        }
    }
    if s.cancelled
        && (s.memory[&source.root].status != BehaviorTreeStatus::Failure
            || s.memory
                .values()
                .any(|m| m.status == BehaviorTreeStatus::Running))
    {
        return Err("Cancelled tree retains running nodes".into());
    }
    if !s.executing && !s.cancelled {
        frontier(source, s, &source.root)?;
    }
    Ok(())
}
// A save must represent one coherent execution frontier. A checksum alone is
// insufficient: otherwise a forged parent cursor could skip unfinished tasks.
fn frontier(source: &BehaviorTree, s: &BehaviorTreeState, id: &str) -> Result<(), String> {
    use BehaviorTreeNode as N;
    use BehaviorTreeStatus as S;
    let m = &s.memory[id];
    let n = &source.nodes[id];
    let child_ids = children(n);
    let all_idle = child_ids.iter().all(|c| s.memory[*c].status == S::Idle);
    let valid = if m.status == S::Idle {
        all_idle
    } else {
        match n {
            N::Sequence { children } | N::Selector { children } => {
                let exhausted = if matches!(n, N::Sequence { .. }) {
                    S::Success
                } else {
                    S::Failure
                };
                let cursor = m.cursor as usize;
                let before = children[..cursor]
                    .iter()
                    .all(|c| s.memory[c].status == exhausted);
                if cursor == children.len() {
                    before && m.status == exhausted
                } else {
                    before
                        && children[cursor + 1..]
                            .iter()
                            .all(|c| s.memory[c].status == S::Idle)
                        && s.memory[&children[cursor]].status == m.status
                        && m.status != exhausted
                }
            }
            N::ReactiveSelector { branches } => {
                let cursor = m.cursor as usize;
                if cursor == branches.len() {
                    m.status == S::Failure && all_idle
                } else {
                    branches.iter().enumerate().all(|(i, b)| {
                        s.memory[&b.child].status == if i == cursor { m.status } else { S::Idle }
                    })
                }
            }
            N::ReactiveSequence { child, .. } => {
                s.memory[child].status == m.status
                    || (m.status == S::Failure && s.memory[child].status == S::Idle)
            }
            N::Parallel { children, success } => {
                let statuses: Vec<_> = children.iter().map(|c| s.memory[c].status).collect();
                let all = *success == BehaviorTreeParallelSuccess::All;
                let decisive = if all { S::Failure } else { S::Success };
                let exhausted = if all { S::Success } else { S::Failure };
                if m.status == S::Running {
                    statuses.contains(&S::Running)
                        && statuses.iter().all(|v| *v == S::Running || *v == exhausted)
                } else if m.status == exhausted {
                    statuses.iter().all(|v| *v == exhausted)
                } else {
                    m.status == decisive
                        && statuses.contains(&decisive)
                        && !statuses.contains(&S::Running)
                }
            }
            N::Invert { child } => {
                m.status
                    == match s.memory[child].status {
                        S::Success => S::Failure,
                        S::Failure => S::Success,
                        other => other,
                    }
            }
            N::Repeat { child, count } => {
                let child = s.memory[child].status;
                match m.status {
                    S::Success => m.cursor == *count && child == S::Success,
                    S::Failure => m.cursor < *count && child == S::Failure,
                    S::Running => {
                        m.cursor < *count
                            && (child == S::Running || (m.cursor > 0 && child == S::Idle))
                    }
                    S::Idle => false,
                }
            }
            N::Condition { .. } => {
                matches!(m.status, S::Success | S::Failure) && m.elapsed_ticks == 0
            }
            N::Wait { .. } => matches!(m.status, S::Running | S::Success),
            N::Task { timeout_ticks, .. } => m.elapsed_ticks <= u64::from(*timeout_ticks),
        }
    };
    if !valid {
        return Err(format!("Tree execution frontier disagrees at node {id}"));
    }
    for child in child_ids {
        frontier(source, s, child)?;
    }
    Ok(())
}
