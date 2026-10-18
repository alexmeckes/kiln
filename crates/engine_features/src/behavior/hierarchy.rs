//! Parent-state paths and transition domains. Shared by admission, execution and
//! restore; flattening transitions would lose retained parent clocks and exits.
use super::*;
use engine_core::MAX_TICK;
pub(super) fn enabled(s: &Behavior) -> bool {
    s.states.iter().any(|n| n.parent.is_some())
}
pub(super) fn node<'a>(s: &'a Behavior, name: &str) -> Result<&'a BehaviorNode, String> {
    s.states
        .iter()
        .find(|n| n.name == name)
        .ok_or_else(|| format!("Unknown behavior state {name}"))
}
pub(super) fn path<'a>(s: &'a Behavior, name: &str) -> Result<Vec<&'a BehaviorNode>, String> {
    let mut out = Vec::new();
    let mut n = node(s, name)?;
    loop {
        if out.len() >= 8 || out.iter().any(|old: &&BehaviorNode| old.name == n.name) {
            return Err("Behavior hierarchy requires acyclic paths of at most8 states".into());
        }
        out.push(n);
        if let Some(parent) = &n.parent {
            n = node(s, parent)?;
        } else {
            break;
        }
    }
    out.reverse();
    Ok(out)
}
pub(super) fn leaf<'a>(s: &'a Behavior, name: &str) -> Result<&'a BehaviorNode, String> {
    let mut n = node(s, name)?;
    for _ in 0..8 {
        if let Some(initial) = &n.initial {
            let child = node(s, initial)?;
            if child.parent.as_deref() != Some(n.name.as_str()) {
                return Err("Composite initial must name a direct child".into());
            }
            n = child;
        } else {
            return Ok(n);
        }
    }
    Err("Behavior initial descent exceeds depth8".into())
}
pub(super) fn validate(s: &Behavior) -> Result<(), String> {
    if node(s, &s.initial)?.parent.is_some() {
        return Err("Behavior initial must be a root state".into());
    }
    for n in &s.states {
        path(s, &n.name)?;
        leaf(s, &n.name)?;
        let composite = s
            .states
            .iter()
            .any(|c| c.parent.as_deref() == Some(n.name.as_str()));
        if composite != n.initial.is_some() {
            return Err(
                "Composite states require an initial child; leaves cannot declare one".into(),
            );
        }
    }
    Ok(())
}
pub(super) fn frames(s: &Behavior, leaf: &str, tick: u64) -> Result<Vec<BehaviorFrame>, String> {
    if !enabled(s) {
        return Ok(vec![]);
    }
    Ok(path(s, leaf)?
        .iter()
        .map(|n| BehaviorFrame {
            state: n.name.clone(),
            entered_tick: tick,
            elapsed_ticks: 0,
        })
        .collect())
}
pub(super) fn candidates<'a>(
    s: &'a Behavior,
    leaf: &str,
) -> Result<Vec<(&'a BehaviorNode, usize, &'a BehaviorTransition)>, String> {
    let p = path(s, leaf)?;
    let mut out = Vec::new();
    for (depth, n) in p.into_iter().enumerate() {
        for (index, t) in n.transitions.iter().enumerate() {
            out.push((depth, n, index, t));
        }
    }
    out.sort_by_key(|(depth, _, index, t)| {
        (
            std::cmp::Reverse(t.priority),
            std::cmp::Reverse(*depth),
            *index,
        )
    });
    Ok(out.into_iter().map(|(_, n, i, t)| (n, i, t)).collect())
}
pub(super) fn increment(frames: &mut [BehaviorFrame]) -> Result<(), String> {
    for f in frames {
        f.elapsed_ticks = f
            .elapsed_ticks
            .checked_add(1)
            .filter(|v| *v <= MAX_TICK)
            .ok_or("Behavior parent timer overflow")?;
    }
    Ok(())
}
pub(super) fn validate_pair(s: &Behavior, state: &BehaviorState) -> Result<(), String> {
    let p = path(s, &state.state)?;
    if node(s, &state.state)?.initial.is_some() {
        return Err("Active behavior state must be a leaf".into());
    }
    if !enabled(s) {
        if !state.hierarchy.is_empty()
            || state.last_transition_owner.is_some()
            || state.decisions.iter().any(|d| d.state.is_some())
        {
            return Err("Flat behavior has unexpected hierarchy observations".into());
        }
    } else {
        if p.len() != state.hierarchy.len()
            || p.iter().zip(&state.hierarchy).any(|(n, f)| {
                n.name != f.state || f.entered_tick > MAX_TICK || f.elapsed_ticks > MAX_TICK
            })
            || state.hierarchy.windows(2).any(|w| {
                w[0].entered_tick > w[1].entered_tick || w[0].elapsed_ticks < w[1].elapsed_ticks
            })
            || state.hierarchy.last().is_none_or(|f| {
                f.entered_tick != state.entered_tick || f.elapsed_ticks != state.elapsed_ticks
            })
            || state.last_transition.is_some() != state.last_transition_owner.is_some()
        {
            return Err("Behavior active path and leaf/parent clocks disagree".into());
        }
    }
    Ok(())
}
