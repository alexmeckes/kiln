use super::*;
use engine_core::MAX_TICK;
use std::collections::BTreeSet;

static BEHAVIOR_SOURCE_HASH_CACHE: crate::SourceHashCache<Behavior> = crate::SourceHashCache::new();

pub(super) fn name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}
fn compute_behavior_source_hash(source: &Behavior) -> Result<String, String> {
    engine_core::canonical_hash(&serde_json::to_value(source).map_err(|error| error.to_string())?)
}
pub fn behavior_source_hash(source: &Behavior) -> Result<String, String> {
    BEHAVIOR_SOURCE_HASH_CACHE.get_or_compute(
        source,
        |cached, s| cached == s,
        Clone::clone,
        compute_behavior_source_hash,
    )
}
pub(super) fn behavior_source_hash_matches(
    source: &Behavior,
    expected: &str,
) -> Result<bool, String> {
    BEHAVIOR_SOURCE_HASH_CACHE.matches_hash(
        source,
        expected,
        |cached, s| cached == s,
        Clone::clone,
        compute_behavior_source_hash,
    )
}
pub(super) fn parameters(values: &BTreeMap<String, BehaviorValue>) -> Result<(), String> {
    if values.len() > MAX_BEHAVIOR_PARAMETERS || values.keys().any(|key| !name(key)) {
        return Err("Behavior parameters require at most 32 bounded names".into());
    }
    for value in values.values() {
        value.validate()?;
    }
    Ok(())
}
pub fn validate_behavior(source: &Behavior) -> Result<(), String> {
    parameters(&source.parameters)?;
    let names: BTreeSet<_> = source
        .states
        .iter()
        .map(|state| state.name.as_str())
        .collect();
    if source.states.is_empty()
        || source.states.len() > MAX_BEHAVIOR_STATES
        || names.len() != source.states.len()
        || names.iter().any(|value| !name(value))
        || !names.contains(source.initial.as_str())
    {
        return Err("Behavior requires 1..32 unique states and an existing initial state".into());
    }
    hierarchy::validate(source)?;
    let bindings: BTreeSet<_> = source
        .bindings
        .iter()
        .map(|binding| binding.name.as_str())
        .collect();
    if source.bindings.len() > MAX_BEHAVIOR_BINDINGS
        || bindings.len() != source.bindings.len()
        || source.bindings.iter().any(|binding| {
            !name(&binding.name) || uuid::Uuid::parse_str(&binding.entity_id).is_err()
        })
    {
        return Err("Behavior requires at most 32 unique named UUID bindings".into());
    }
    if source
        .states
        .iter()
        .map(|state| state.transitions.len())
        .sum::<usize>()
        > MAX_BEHAVIOR_TRANSITIONS
    {
        return Err("Behavior permits at most 128 transitions".into());
    }
    for state in &source.states {
        for calls in [&state.enter, &state.exit] {
            validate_calls(source, calls)?;
        }
        for transition in &state.transitions {
            if !names.contains(transition.to.as_str()) {
                return Err(format!("Unknown behavior destination {}", transition.to));
            }
            validate_trigger(source, &source.parameters, &transition.trigger)?;
            validate_calls(source, &transition.conditions)?;
        }
    }
    Ok(())
}
pub(super) fn validate_calls(source: &Behavior, calls: &[BehaviorCall]) -> Result<(), String> {
    if calls.len() > MAX_BEHAVIOR_CALLS {
        return Err("Behavior action/condition lists permit at most 16 calls".into());
    }
    for call in calls {
        if !name(&call.capability)
            || call.arguments.len() > 16
            || call.arguments.keys().any(|arg| !name(arg))
        {
            return Err("Invalid behavior call".into());
        }
        registry::resolve_target("owner", source, call.target.as_deref())?;
        for value in call.arguments.values() {
            match value {
                BehaviorArgument::Binding { name } => {
                    registry::resolve_target("owner", source, Some(name))?;
                }
                _ => value.resolve(&source.parameters)?.validate()?,
            }
        }
    }
    Ok(())
}
pub(super) fn validate_trigger(
    source: &Behavior,
    parameters: &BTreeMap<String, BehaviorValue>,
    trigger: &BehaviorTrigger,
) -> Result<(), String> {
    match trigger {
        BehaviorTrigger::Always => {}
        BehaviorTrigger::After { ticks } => match ticks.resolve(parameters)? {
            BehaviorValue::Integer(value) if (1..=216000).contains(&value) => {}
            _ => return Err("Behavior timers require integer ticks in 1..216000".into()),
        },
        BehaviorTrigger::Signal {
            name: signal,
            source: binding,
        } => {
            if !name(signal) {
                return Err("Invalid behavior signal name".into());
            }
            registry::resolve_target("owner", source, binding.as_deref())?;
        }
        BehaviorTrigger::Input {
            action, threshold, ..
        } => {
            if !name(action) || !threshold.is_finite() || !(0.0..=1.0).contains(threshold) {
                return Err(
                    "Behavior input requires an action and finite threshold in 0..1".into(),
                );
            }
        }
        BehaviorTrigger::SequenceMarker {
            source: binding,
            name: marker,
        } => {
            if !name(marker) {
                return Err("Invalid sequence marker name".into());
            }
            registry::resolve_target("owner", source, Some(binding))?;
        }
    }
    Ok(())
}
pub fn validate_behavior_state(state: &BehaviorState) -> Result<(), String> {
    parameters(&state.parameters)?;
    if state.source_hash.len() != 64
        || !state
            .source_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || !name(&state.state)
        || !name(&state.evaluated_state)
        || state
            .previous
            .as_ref()
            .is_some_and(|previous| !name(previous))
        || state.hierarchy.len() > 8
        || state
            .hierarchy
            .iter()
            .any(|f| !name(&f.state) || f.entered_tick > MAX_TICK || f.elapsed_ticks > MAX_TICK)
        || state
            .last_transition_owner
            .as_ref()
            .is_some_and(|n| !name(n))
        || state.entered_tick > MAX_TICK
        || state.elapsed_ticks > MAX_TICK
        || state.transitions > MAX_TICK
        || state.reason.len() > 512
        || state.decisions.len() > MAX_BEHAVIOR_TRANSITIONS
        || state.previous_input.len() > 128
        || state.previous_input.keys().any(|key| !name(key))
        || state
            .previous_input
            .values()
            .any(|value| !value.is_finite() || value.abs() > 1.)
        || state.decisions.iter().any(|decision| {
            decision.transition >= MAX_BEHAVIOR_TRANSITIONS as u32
                || decision.reason.len() > 512
                || decision.state.as_ref().is_some_and(|n| !name(n))
        })
        || state
            .last_transition
            .is_some_and(|index| index >= MAX_BEHAVIOR_TRANSITIONS as u32)
    {
        return Err("Invalid behavior runtime state".into());
    }
    Ok(())
}
pub(super) fn validate_pair(source: &Behavior, state: &BehaviorState) -> Result<(), String> {
    validate_behavior_state(state)?;
    hierarchy::validate_pair(source, state)?;
    if !behavior_source_hash_matches(source, &state.source_hash)?
        || !source.states.iter().any(|node| node.name == state.state)
        || state
            .previous
            .as_ref()
            .is_some_and(|previous| !source.states.iter().any(|node| &node.name == previous))
        || source.parameters.len() != state.parameters.len()
        || source.parameters.iter().any(|(name, value)| {
            state
                .parameters
                .get(name)
                .is_none_or(|actual| actual.value_type() != value.value_type())
        })
    {
        return Err("Behavior state does not match its source or parameter types".into());
    }
    Ok(())
}
pub(super) fn validate_signals(signals: &BehaviorSignals) -> Result<(), String> {
    if signals.next_sequence > MAX_TICK || signals.pending.len() > MAX_BEHAVIOR_SIGNALS {
        return Err("Behavior signal capacity/counter exceeded".into());
    }
    let mut previous = None;
    for signal in &signals.pending {
        if signal
            .region
            .as_ref()
            .is_some_and(|r| !name(r) || signal.target.is_none())
            || !name(&signal.name)
            || signal.delivery_tick > MAX_TICK
            || signal.sequence >= signals.next_sequence
            || previous.is_some_and(|value| value >= signal.sequence)
            || uuid::Uuid::parse_str(&signal.source).is_err()
            || signal
                .target
                .as_ref()
                .is_some_and(|target| uuid::Uuid::parse_str(target).is_err())
        {
            return Err("Invalid ordered behavior signal queue".into());
        }
        previous = Some(signal.sequence);
    }
    Ok(())
}
