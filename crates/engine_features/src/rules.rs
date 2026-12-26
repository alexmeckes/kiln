//! Hot-reloadable deterministic gameplay rules (`engine.rules@1` / `engine.rules_state@1`).
//!
//! Opt-in plugin (`RulesPlugin` / `RulesTypesPlugin`) providing bounded, JSON-authored
//! trigger/condition/effect gameplay rules evaluated in deterministic ascending entity UUID
//! and declared rule order. All runtime state lives in the checkpointed `engine.rules_state@1`
//! resource so save/restore and native/Wasm runs remain bit-exact.

use engine_core::{
    Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform,
    activation::{ACTIVATION, ActivationPlugin},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const RULES: &str = "engine.rules@1";
pub const RULES_STATE: &str = "engine.rules_state@1";

pub const MAX_RULE_ENTITIES: usize = 256;
pub const MAX_RULES_PER_ENTITY: usize = 32;
pub const MAX_RULE_CONDITIONS: usize = 8;
pub const MAX_RULE_ACTIONS: usize = 8;
pub const MAX_RULE_FLAGS: usize = 256;
pub const MAX_RULE_STATS: usize = 256;
pub const MAX_RULE_SIGNALS: usize = 256;
pub const MAX_RULE_TRACKED_KEYS: usize = 512;
pub const MAX_RULE_LAST_FIRED: usize = 64;
pub const MAX_RULE_NAME_BYTES: usize = 64;
pub const MAX_RULE_COOLDOWN_TICKS: u32 = 216_000;
pub const MAX_RULE_POSITION_ABS: f32 = 1_000_000.0;
pub const DEFAULT_ACTION_THRESHOLD: f32 = 0.5;

fn default_true() -> bool {
    true
}

fn is_valid_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_RULE_NAME_BYTES && !value.chars().any(char::is_control)
}

fn is_valid_rule_id(value: &str) -> bool {
    is_valid_name(value) && !value.contains(':')
}

fn is_valid_tracked_key(value: &str) -> bool {
    if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        return false;
    }
    let Some((entity_id, rule_id)) = value.split_once(':') else {
        return false;
    };
    engine_model::is_canonical_uuid(entity_id) && is_valid_rule_id(rule_id)
}

fn is_valid_vec3(v: [f32; 3]) -> bool {
    v.iter()
        .all(|n| n.is_finite() && n.abs() <= MAX_RULE_POSITION_ABS)
}

fn canonical_f32(n: f32) -> f32 {
    if n == 0.0 { 0.0 } else { n }
}

fn write_rule_state_key(buf: &mut String, entity_id: &str, rule_id: &str) {
    buf.clear();
    buf.push_str(entity_id);
    buf.push(':');
    buf.push_str(rule_id);
}

/// Comparison operator for [`RuleCondition::StatCompare`].
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    #[inline]
    pub fn evaluate(self, lhs: i64, rhs: i64) -> bool {
        match self {
            Self::Eq => lhs == rhs,
            Self::Ne => lhs != rhs,
            Self::Lt => lhs < rhs,
            Self::Le => lhs <= rhs,
            Self::Gt => lhs > rhs,
            Self::Ge => lhs >= rhs,
        }
    }
}

/// Authored trigger determining when a [`RuleDef`] is eligible to evaluate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleTrigger {
    Always,
    Once,
    EveryTicks { interval: u32 },
    OnSignal { name: String },
    OnAction { action: String },
}

/// Authored predicate that must pass for a triggered [`RuleDef`] to fire.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleCondition {
    FlagIs {
        name: String,
        expected: bool,
    },
    StatCompare {
        name: String,
        op: CompareOp,
        value: i64,
    },
    CooldownReady,
}

/// Authored deterministic effect executed when a [`RuleDef`] fires.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleAction {
    SetFlag {
        name: String,
        value: bool,
    },
    ToggleFlag {
        name: String,
    },
    SetStat {
        name: String,
        value: i64,
    },
    AddStat {
        name: String,
        delta: i64,
    },
    EmitSignal {
        name: String,
    },
    SetActive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        active: bool,
    },
    Translate {
        delta: [f32; 3],
    },
    SetTransformPosition {
        position: [f32; 3],
    },
    DespawnSelf,
    EmitEvent {
        name: String,
        value: i64,
    },
}

/// One authored gameplay rule inside a [`RuleSet`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuleDef {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub trigger: RuleTrigger,
    #[serde(default)]
    pub conditions: Vec<RuleCondition>,
    pub actions: Vec<RuleAction>,
    #[serde(default)]
    pub cooldown_ticks: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fires: Option<u32>,
}

/// Authored component (`engine.rules@1`) attaching up to 32 deterministic gameplay rules to an entity.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuleSet {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub rules: Vec<RuleDef>,
}

impl Default for RuleSet {
    fn default() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
        }
    }
}

/// Structured event payload emitted by [`RuleAction::EmitEvent`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuleEvent {
    pub name: String,
    pub value: i64,
}

/// Deterministic receipt recording one rule firing on a fixed tick.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FiredRuleReceipt {
    pub tick: u64,
    pub entity_id: String,
    pub rule_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<RuleEvent>,
}

/// Checkpointed world resource (`engine.rules_state@1`) storing all rule flags, stats,
/// next-tick signal queues, cooldowns, fire counts, and latest-tick receipts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RulesState {
    #[serde(default)]
    pub flags: BTreeMap<String, bool>,
    #[serde(default)]
    pub stats: BTreeMap<String, i64>,
    #[serde(default)]
    pub signals: Vec<String>,
    #[serde(default)]
    pub next_tick_signals: Vec<String>,
    #[serde(default)]
    pub rule_cooldowns: BTreeMap<String, u32>,
    #[serde(default)]
    pub rule_fired_counts: BTreeMap<String, u32>,
    #[serde(default)]
    pub last_fired: Vec<FiredRuleReceipt>,
}

/// Validate a [`RuleSet`] component against bounded schema and determinism constraints.
pub fn validate_rule_set(set: &RuleSet) -> Result<(), String> {
    if set.rules.len() > MAX_RULES_PER_ENTITY {
        return Err(format!(
            "RuleSet exceeds maximum of {MAX_RULES_PER_ENTITY} rules per entity"
        ));
    }
    let mut seen_ids = BTreeSet::new();
    for rule in &set.rules {
        if !is_valid_rule_id(&rule.id) {
            return Err(format!(
                "Rule id '{}' must be 1..={MAX_RULE_NAME_BYTES} printable bytes without ':'",
                rule.id
            ));
        }
        if !seen_ids.insert(rule.id.as_str()) {
            return Err(format!("Duplicate rule id '{}' in RuleSet", rule.id));
        }
        if rule.cooldown_ticks > MAX_RULE_COOLDOWN_TICKS {
            return Err(format!(
                "Rule '{}' cooldown_ticks exceeds maximum {MAX_RULE_COOLDOWN_TICKS}",
                rule.id
            ));
        }
        if rule.max_fires == Some(0) {
            return Err(format!(
                "Rule '{}' max_fires must be >= 1 when specified",
                rule.id
            ));
        }
        match &rule.trigger {
            RuleTrigger::Always | RuleTrigger::Once => {}
            RuleTrigger::EveryTicks { interval } => {
                if *interval == 0 || *interval > MAX_RULE_COOLDOWN_TICKS {
                    return Err(format!(
                        "Rule '{}' every_ticks interval must be in 1..={MAX_RULE_COOLDOWN_TICKS}",
                        rule.id
                    ));
                }
            }
            RuleTrigger::OnSignal { name } => {
                if !is_valid_name(name) {
                    return Err(format!("Rule '{}' has invalid signal name", rule.id));
                }
            }
            RuleTrigger::OnAction { action } => {
                if !is_valid_name(action) {
                    return Err(format!("Rule '{}' has invalid action name", rule.id));
                }
            }
        }
        if rule.conditions.len() > MAX_RULE_CONDITIONS {
            return Err(format!(
                "Rule '{}' exceeds maximum of {MAX_RULE_CONDITIONS} conditions",
                rule.id
            ));
        }
        for condition in &rule.conditions {
            match condition {
                RuleCondition::FlagIs { name, .. } | RuleCondition::StatCompare { name, .. } => {
                    if !is_valid_name(name) {
                        return Err(format!(
                            "Rule '{}' condition has invalid flag/stat name",
                            rule.id
                        ));
                    }
                }
                RuleCondition::CooldownReady => {}
            }
        }
        if rule.actions.len() > MAX_RULE_ACTIONS {
            return Err(format!(
                "Rule '{}' exceeds maximum of {MAX_RULE_ACTIONS} actions",
                rule.id
            ));
        }
        for action in &rule.actions {
            match action {
                RuleAction::SetFlag { name, .. }
                | RuleAction::ToggleFlag { name }
                | RuleAction::SetStat { name, .. }
                | RuleAction::AddStat { name, .. }
                | RuleAction::EmitSignal { name }
                | RuleAction::EmitEvent { name, .. } => {
                    if !is_valid_name(name) {
                        return Err(format!("Rule '{}' action has invalid name", rule.id));
                    }
                }
                RuleAction::SetActive { target, .. } => {
                    if let Some(id) = target
                        && !engine_model::is_canonical_uuid(id)
                    {
                        return Err(format!(
                            "Rule '{}' set_active target '{id}' must be a canonical UUID",
                            rule.id
                        ));
                    }
                }
                RuleAction::Translate { delta } => {
                    if !is_valid_vec3(*delta) {
                        return Err(format!(
                            "Rule '{}' translate delta must be finite within ±{MAX_RULE_POSITION_ABS}",
                            rule.id
                        ));
                    }
                }
                RuleAction::SetTransformPosition { position } => {
                    if !is_valid_vec3(*position) {
                        return Err(format!(
                            "Rule '{}' set_transform_position must be finite within ±{MAX_RULE_POSITION_ABS}",
                            rule.id
                        ));
                    }
                }
                RuleAction::DespawnSelf => {}
            }
        }
    }
    Ok(())
}

/// Validate the checkpointed [`RulesState`] resource against bounded capacity invariants.
pub fn validate_rules_state(state: &RulesState) -> Result<(), String> {
    if state.flags.len() > MAX_RULE_FLAGS {
        return Err(format!("RulesState flags exceed maximum {MAX_RULE_FLAGS}"));
    }
    for name in state.flags.keys() {
        if !is_valid_name(name) {
            return Err("RulesState contains invalid flag name".into());
        }
    }
    if state.stats.len() > MAX_RULE_STATS {
        return Err(format!("RulesState stats exceed maximum {MAX_RULE_STATS}"));
    }
    for name in state.stats.keys() {
        if !is_valid_name(name) {
            return Err("RulesState contains invalid stat name".into());
        }
    }
    if state.signals.len() > MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState signals exceed maximum {MAX_RULE_SIGNALS}"
        ));
    }
    for signal in &state.signals {
        if !is_valid_name(signal) {
            return Err("RulesState contains invalid signal name".into());
        }
    }
    if state.next_tick_signals.len() > MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState next_tick_signals exceed maximum {MAX_RULE_SIGNALS}"
        ));
    }
    for signal in &state.next_tick_signals {
        if !is_valid_name(signal) {
            return Err("RulesState contains invalid next_tick_signal name".into());
        }
    }
    if state.rule_cooldowns.len() > MAX_RULE_TRACKED_KEYS {
        return Err(format!(
            "RulesState rule_cooldowns exceed maximum {MAX_RULE_TRACKED_KEYS}"
        ));
    }
    for (key, &ticks) in &state.rule_cooldowns {
        if !is_valid_tracked_key(key) || ticks > MAX_RULE_COOLDOWN_TICKS {
            return Err("RulesState contains invalid rule_cooldown entry".into());
        }
    }
    if state.rule_fired_counts.len() > MAX_RULE_TRACKED_KEYS {
        return Err(format!(
            "RulesState rule_fired_counts exceed maximum {MAX_RULE_TRACKED_KEYS}"
        ));
    }
    for key in state.rule_fired_counts.keys() {
        if !is_valid_tracked_key(key) {
            return Err("RulesState contains invalid rule_fired_counts key".into());
        }
    }
    if state.last_fired.len() > MAX_RULE_LAST_FIRED {
        return Err(format!(
            "RulesState last_fired exceeds maximum {MAX_RULE_LAST_FIRED}"
        ));
    }
    for receipt in &state.last_fired {
        if !engine_model::is_canonical_uuid(&receipt.entity_id)
            || !is_valid_rule_id(&receipt.rule_id)
            || receipt.events.len() > MAX_RULE_ACTIONS
        {
            return Err("RulesState contains invalid FiredRuleReceipt".into());
        }
        for event in &receipt.events {
            if !is_valid_name(&event.name) {
                return Err("RulesState contains invalid RuleEvent name".into());
            }
        }
    }
    Ok(())
}

/// Queue a deterministic signal on [`RulesState`] for delivery on the next rules tick.
pub fn emit_rule_signal(world: &mut EngineWorld, name: impl Into<String>) -> Result<(), String> {
    let name = name.into();
    if !is_valid_name(&name) {
        return Err("Invalid rule signal name".into());
    }
    let state = world
        .resource_mut::<RulesState>()
        .ok_or("RulesState resource is not registered; install RulesPlugin")?;
    if state.next_tick_signals.len() >= MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState next_tick_signals capacity ({MAX_RULE_SIGNALS}) exceeded"
        ));
    }
    state.next_tick_signals.push(name);
    Ok(())
}

/// Set a named boolean flag in [`RulesState`].
pub fn set_rule_flag(
    world: &mut EngineWorld,
    name: impl Into<String>,
    value: bool,
) -> Result<(), String> {
    let name = name.into();
    if !is_valid_name(&name) {
        return Err("Invalid rule flag name".into());
    }
    let state = world
        .resource_mut::<RulesState>()
        .ok_or("RulesState resource is not registered; install RulesPlugin")?;
    if !state.flags.contains_key(&name) && state.flags.len() >= MAX_RULE_FLAGS {
        return Err(format!(
            "RulesState flags capacity ({MAX_RULE_FLAGS}) exceeded"
        ));
    }
    state.flags.insert(name, value);
    Ok(())
}

/// Set a named integer stat in [`RulesState`].
pub fn set_rule_stat(
    world: &mut EngineWorld,
    name: impl Into<String>,
    value: i64,
) -> Result<(), String> {
    let name = name.into();
    if !is_valid_name(&name) {
        return Err("Invalid rule stat name".into());
    }
    let state = world
        .resource_mut::<RulesState>()
        .ok_or("RulesState resource is not registered; install RulesPlugin")?;
    if !state.stats.contains_key(&name) && state.stats.len() >= MAX_RULE_STATS {
        return Err(format!(
            "RulesState stats capacity ({MAX_RULE_STATS}) exceeded"
        ));
    }
    state.stats.insert(name, value);
    Ok(())
}

fn rules_component_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "description": "Hot-reloadable bounded deterministic gameplay rules evaluated in ascending entity UUID and declared rule order.",
        "required": ["rules"],
        "additionalProperties": false,
        "properties": {
            "enabled": { "type": "boolean", "default": true },
            "rules": {
                "type": "array",
                "maxItems": MAX_RULES_PER_ENTITY,
                "items": {
                    "type": "object",
                    "required": ["id", "trigger", "actions"],
                    "additionalProperties": false,
                    "properties": {
                        "id": { "type": "string", "minLength": 1, "maxLength": MAX_RULE_NAME_BYTES },
                        "enabled": { "type": "boolean", "default": true },
                        "trigger": {
                            "type": "object",
                            "description": "always | once | every_ticks {interval} | on_signal {name} | on_action {action}"
                        },
                        "conditions": {
                            "type": "array",
                            "maxItems": MAX_RULE_CONDITIONS,
                            "description": "flag_is {name, expected} | stat_compare {name, op, value} | cooldown_ready"
                        },
                        "actions": {
                            "type": "array",
                            "maxItems": MAX_RULE_ACTIONS,
                            "description": "set_flag | toggle_flag | set_stat | add_stat | emit_signal | set_active | translate | set_transform_position | despawn_self | emit_event"
                        },
                        "cooldown_ticks": { "type": "integer", "minimum": 0, "maximum": MAX_RULE_COOLDOWN_TICKS, "default": 0 },
                        "max_fires": { "type": ["integer", "null"], "minimum": 1 }
                    }
                }
            }
        }
    })
}

/// Registers `engine.rules@1` and `engine.rules_state@1` schemas and validators without
/// installing the runtime tick system.
pub struct RulesTypesPlugin;

impl Plugin for RulesTypesPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        if !b.catalog()["components"]
            .as_object()
            .is_some_and(|c| c.contains_key(ACTIVATION))
        {
            b.add_plugin(ActivationPlugin)?;
        }
        b.register_component::<RuleSet>(RULES, rules_component_schema(), validate_rule_set)?;
        b.register_resource(RULES_STATE, RulesState::default(), validate_rules_state)?;
        Ok(())
    }
}

/// Opt-in hot-reloadable deterministic gameplay rules plugin (`engine.rules@1`).
///
/// Installs [`RulesTypesPlugin`] plus the fixed-tick `features.rules` system and restore
/// validator without altering `FeaturesPlugin`'s default catalog hash.
pub struct RulesPlugin;

impl Plugin for RulesPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        b.add_plugin(RulesTypesPlugin)?;
        b.add_parallel_write_system_when(
            SystemDescriptor::new("features.rules")
                .reads(engine_core::system_access::ENTITIES)
                .reads(RULES)
                .writes(ACTIVATION)
                .writes(RULES_STATE)
                .writes(engine_model::TRANSFORM),
            is_rules_active,
            step_rules_parallel,
        )?;
        b.add_restore_validator(validate_rules_world);
        Ok(())
    }
}

fn validate_rules_world(world: &EngineWorld) -> Result<(), String> {
    let mut count = 0usize;
    for (_, set) in world.iter_handles::<RuleSet>() {
        count += 1;
        if count > MAX_RULE_ENTITIES {
            return Err(format!(
                "Scene exceeds maximum of {MAX_RULE_ENTITIES} entities with {RULES}"
            ));
        }
        validate_rule_set(set)?;
    }
    if let Some(state) = world.resource::<RulesState>() {
        validate_rules_state(state)?;
    }
    Ok(())
}

fn trigger_matches(
    trigger: &RuleTrigger,
    tick: &TickContext,
    signals: &[String],
    fired_count: u32,
) -> bool {
    match trigger {
        RuleTrigger::Always => true,
        RuleTrigger::Once => fired_count == 0,
        RuleTrigger::EveryTicks { interval } => tick.tick.is_multiple_of(u64::from(*interval)),
        RuleTrigger::OnSignal { name } => signals.iter().any(|signal| signal == name),
        RuleTrigger::OnAction { action } => {
            tick.input.actions.get(action).copied().unwrap_or(0.0) >= DEFAULT_ACTION_THRESHOLD
        }
    }
}

fn conditions_match(conditions: &[RuleCondition], state: &RulesState, cooldown: u32) -> bool {
    conditions.iter().all(|condition| match condition {
        RuleCondition::FlagIs { name, expected } => {
            state.flags.get(name).copied().unwrap_or(false) == *expected
        }
        RuleCondition::StatCompare { name, op, value } => {
            let current = state.stats.get(name).copied().unwrap_or(0);
            op.evaluate(current, *value)
        }
        RuleCondition::CooldownReady => cooldown == 0,
    })
}

fn is_rules_active(world: &EngineWorld, _ctx: &TickContext) -> bool {
    if world.has_component_type::<RuleSet>() {
        return true;
    }
    world.resource::<RulesState>().is_some_and(|state| {
        !state.last_fired.is_empty()
            || !state.signals.is_empty()
            || !state.next_tick_signals.is_empty()
            || !state.rule_cooldowns.is_empty()
    })
}

fn step_idle_rules_state_parallel(
    world: &engine_core::ReadWorld<'_>,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let state_ref = world
        .resource::<RulesState>()?
        .ok_or("RulesState resource missing")?;
    let needs_update = !state_ref.last_fired.is_empty()
        || !state_ref.signals.is_empty()
        || !state_ref.next_tick_signals.is_empty()
        || !state_ref.rule_cooldowns.is_empty();
    if !needs_update {
        return Ok(());
    }
    let mut state = state_ref.clone();
    if state.signals.len() + state.next_tick_signals.len() > MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState signals capacity ({MAX_RULE_SIGNALS}) exceeded"
        ));
    }
    state.last_fired.clear();
    state.next_tick_signals.clear();
    state.signals.clear();
    for cooldown in state.rule_cooldowns.values_mut() {
        *cooldown = cooldown.saturating_sub(1);
    }
    state.rule_cooldowns.retain(|_, remaining| *remaining > 0);
    validate_rules_state(&state)?;
    out.set_resource(state)
}

fn is_entity_active_with_overlay(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    active_overrides: &BTreeMap<String, bool>,
) -> Result<bool, String> {
    if active_overrides.is_empty() {
        return world.is_entity_active(id);
    }
    let mut current = Some(id);
    let mut depth = 0usize;
    while let Some(cur) = current {
        if let Some(&enabled) = active_overrides.get(cur) {
            if !enabled {
                return Ok(false);
            }
        } else if let Some(act) = world.get::<engine_core::activation::Activation>(cur)?
            && !act.enabled
        {
            return Ok(false);
        }
        depth += 1;
        if depth > 256 {
            break;
        }
        current = world.parent(cur)?;
    }
    Ok(true)
}

fn step_rules_parallel(
    world: &engine_core::ReadWorld<'_>,
    tick: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<RuleSet>() {
        return step_idle_rules_state_parallel(world, out);
    }
    let mut entity_entries: Vec<(engine_core::EntityHandle, String)> = Vec::new();
    for (h, _) in world.iter_handles::<RuleSet>()? {
        entity_entries.push((h, world.entity_id(h)?.unwrap().to_owned()));
    }
    if entity_entries.is_empty() {
        return step_idle_rules_state_parallel(world, out);
    }
    if entity_entries.len() > MAX_RULE_ENTITIES {
        return Err(format!(
            "Scene exceeds maximum of {MAX_RULE_ENTITIES} entities with {RULES}"
        ));
    }

    let mut state = world
        .resource::<RulesState>()?
        .ok_or("RulesState resource missing")?
        .clone();
    state.last_fired.clear();
    let promoted = std::mem::take(&mut state.next_tick_signals);
    if state.signals.len() + promoted.len() > MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState signals capacity ({MAX_RULE_SIGNALS}) exceeded"
        ));
    }
    let mut active_signals = std::mem::take(&mut state.signals);
    active_signals.extend(promoted);

    let mut fired_cooldown_keys_this_tick: BTreeSet<String> = BTreeSet::new();
    let mut key_buf = String::with_capacity(64);
    let mut active_overrides: BTreeMap<String, bool> = BTreeMap::new();
    let mut transform_overrides: BTreeMap<engine_core::EntityHandle, Transform> = BTreeMap::new();
    let mut despawned: BTreeSet<String> = BTreeSet::new();

    for (handle, entity_id) in entity_entries {
        if despawned.contains(&entity_id) {
            continue;
        }
        if !is_entity_active_with_overlay(world, &entity_id, &active_overrides)? {
            continue;
        }
        let Some(rule_set) = world.get_by_handle::<RuleSet>(handle)? else {
            continue;
        };
        if !rule_set.enabled {
            continue;
        }

        let mut despawn_self = false;
        for rule in &rule_set.rules {
            if !rule.enabled {
                continue;
            }
            write_rule_state_key(&mut key_buf, &entity_id, &rule.id);
            let fired_count = state
                .rule_fired_counts
                .get(key_buf.as_str())
                .copied()
                .unwrap_or(0);
            if let Some(limit) = rule.max_fires
                && fired_count >= limit
            {
                continue;
            }
            let remaining_cooldown = state
                .rule_cooldowns
                .get(key_buf.as_str())
                .copied()
                .unwrap_or(0);
            if !trigger_matches(&rule.trigger, tick, &active_signals, fired_count) {
                continue;
            }
            if remaining_cooldown > 0 {
                continue;
            }
            if !conditions_match(&rule.conditions, &state, remaining_cooldown) {
                continue;
            }

            let next_count = fired_count.saturating_add(1);
            if let Some(slot) = state.rule_fired_counts.get_mut(key_buf.as_str()) {
                *slot = next_count;
            } else {
                if state.rule_fired_counts.len() >= MAX_RULE_TRACKED_KEYS {
                    return Err(format!(
                        "RulesState rule_fired_counts capacity ({MAX_RULE_TRACKED_KEYS}) exceeded"
                    ));
                }
                state.rule_fired_counts.insert(key_buf.clone(), next_count);
            }
            if rule.cooldown_ticks > 0 {
                if let Some(slot) = state.rule_cooldowns.get_mut(key_buf.as_str()) {
                    *slot = rule.cooldown_ticks;
                } else {
                    if state.rule_cooldowns.len() >= MAX_RULE_TRACKED_KEYS {
                        return Err(format!(
                            "RulesState rule_cooldowns capacity ({MAX_RULE_TRACKED_KEYS}) exceeded"
                        ));
                    }
                    state
                        .rule_cooldowns
                        .insert(key_buf.clone(), rule.cooldown_ticks);
                }
                fired_cooldown_keys_this_tick.insert(key_buf.clone());
            }

            let mut emitted_events = Vec::new();
            for action in &rule.actions {
                match action {
                    RuleAction::SetFlag { name, value } => {
                        if !state.flags.contains_key(name) && state.flags.len() >= MAX_RULE_FLAGS {
                            return Err(format!(
                                "RulesState flags capacity ({MAX_RULE_FLAGS}) exceeded"
                            ));
                        }
                        state.flags.insert(name.clone(), *value);
                    }
                    RuleAction::ToggleFlag { name } => {
                        let next = !state.flags.get(name).copied().unwrap_or(false);
                        if !state.flags.contains_key(name) && state.flags.len() >= MAX_RULE_FLAGS {
                            return Err(format!(
                                "RulesState flags capacity ({MAX_RULE_FLAGS}) exceeded"
                            ));
                        }
                        state.flags.insert(name.clone(), next);
                    }
                    RuleAction::SetStat { name, value } => {
                        if !state.stats.contains_key(name) && state.stats.len() >= MAX_RULE_STATS {
                            return Err(format!(
                                "RulesState stats capacity ({MAX_RULE_STATS}) exceeded"
                            ));
                        }
                        state.stats.insert(name.clone(), *value);
                    }
                    RuleAction::AddStat { name, delta } => {
                        let next = state
                            .stats
                            .get(name)
                            .copied()
                            .unwrap_or(0)
                            .saturating_add(*delta);
                        if !state.stats.contains_key(name) && state.stats.len() >= MAX_RULE_STATS {
                            return Err(format!(
                                "RulesState stats capacity ({MAX_RULE_STATS}) exceeded"
                            ));
                        }
                        state.stats.insert(name.clone(), next);
                    }
                    RuleAction::EmitSignal { name } => {
                        if state.next_tick_signals.len() >= MAX_RULE_SIGNALS {
                            return Err(format!(
                                "RulesState next_tick_signals capacity ({MAX_RULE_SIGNALS}) exceeded"
                            ));
                        }
                        state.next_tick_signals.push(name.clone());
                    }
                    RuleAction::SetActive { target, active } => {
                        let target_id = target.as_deref().unwrap_or(&entity_id);
                        if despawned.contains(target_id) || !world.contains(target_id)? {
                            return Err(format!(
                                "Rule '{}' set_active target '{target_id}' does not exist",
                                rule.id
                            ));
                        }
                        active_overrides.insert(target_id.to_owned(), *active);
                        out.set_component(
                            target_id,
                            engine_core::activation::Activation { enabled: *active },
                        )?;
                    }
                    RuleAction::Translate { delta } => {
                        let mut current = if let Some(t) = transform_overrides.get(&handle) {
                            t.clone()
                        } else {
                            world
                                .get_by_handle::<Transform>(handle)?
                                .ok_or_else(|| {
                                    format!(
                                        "Rule '{}' translate requires {} on entity {entity_id}",
                                        rule.id,
                                        engine_model::TRANSFORM
                                    )
                                })?
                                .clone()
                        };
                        for (axis, d) in current.translation.iter_mut().zip(delta) {
                            let updated = canonical_f32(*axis + *d);
                            if !updated.is_finite() || updated.abs() > MAX_RULE_POSITION_ABS {
                                return Err(format!(
                                    "Rule '{}' translate produced out-of-bounds transform",
                                    rule.id
                                ));
                            }
                            *axis = updated;
                        }
                        transform_overrides.insert(handle, current.clone());
                        out.set_by_handle(handle, current)?;
                    }
                    RuleAction::SetTransformPosition { position } => {
                        let mut current = if let Some(t) = transform_overrides.get(&handle) {
                            t.clone()
                        } else {
                            world
                                .get_by_handle::<Transform>(handle)?
                                .ok_or_else(|| {
                                    format!(
                                        "Rule '{}' set_transform_position requires {} on entity {entity_id}",
                                        rule.id,
                                        engine_model::TRANSFORM
                                    )
                                })?
                                .clone()
                        };
                        current.translation = [
                            canonical_f32(position[0]),
                            canonical_f32(position[1]),
                            canonical_f32(position[2]),
                        ];
                        transform_overrides.insert(handle, current.clone());
                        out.set_by_handle(handle, current)?;
                    }
                    RuleAction::DespawnSelf => {
                        despawn_self = true;
                    }
                    RuleAction::EmitEvent { name, value } => {
                        out.emit("rules.event", &entity_id, None, format!("{name}={value}"));
                        emitted_events.push(RuleEvent {
                            name: name.clone(),
                            value: *value,
                        });
                    }
                }
            }

            if state.last_fired.len() == MAX_RULE_LAST_FIRED {
                state.last_fired.remove(0);
            }
            state.last_fired.push(FiredRuleReceipt {
                tick: tick.tick,
                entity_id: entity_id.clone(),
                rule_id: rule.id.clone(),
                events: emitted_events,
            });

            if despawn_self {
                despawned.insert(entity_id.clone());
                out.stage_despawn(&entity_id)?;
                break;
            }
        }
    }

    state.rule_cooldowns.retain(|key, ticks| {
        if fired_cooldown_keys_this_tick.contains(key) {
            *ticks > 0
        } else {
            *ticks = ticks.saturating_sub(1);
            *ticks > 0
        }
    });

    out.set_resource(state)?;
    Ok(())
}

#[allow(dead_code)]
fn step_idle_rules_state(world: &mut EngineWorld) -> Result<(), String> {
    let needs_update = {
        let state = world
            .resource::<RulesState>()
            .ok_or("RulesState resource missing")?;
        !state.last_fired.is_empty()
            || !state.signals.is_empty()
            || !state.next_tick_signals.is_empty()
            || !state.rule_cooldowns.is_empty()
    };
    if !needs_update {
        return Ok(());
    }
    let state = world
        .resource_mut::<RulesState>()
        .ok_or("RulesState resource missing")?;
    if state.signals.len() + state.next_tick_signals.len() > MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState signals capacity ({MAX_RULE_SIGNALS}) exceeded"
        ));
    }
    state.last_fired.clear();
    state.next_tick_signals.clear();
    state.signals.clear();
    for cooldown in state.rule_cooldowns.values_mut() {
        *cooldown = cooldown.saturating_sub(1);
    }
    state.rule_cooldowns.retain(|_, remaining| *remaining > 0);
    validate_rules_state(state)?;
    Ok(())
}

#[allow(dead_code)]
fn step_rules(world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<RuleSet>() {
        return step_idle_rules_state(world);
    }
    let entity_entries: Vec<(engine_core::EntityHandle, String)> = world
        .iter_handles::<RuleSet>()
        .map(|(h, _)| (h, world.entity_id(h).unwrap().to_owned()))
        .collect();
    if entity_entries.is_empty() {
        return step_idle_rules_state(world);
    }
    if entity_entries.len() > MAX_RULE_ENTITIES {
        return Err(format!(
            "Scene exceeds maximum of {MAX_RULE_ENTITIES} entities with {RULES}"
        ));
    }

    // Snapshot & promote next-tick signals into current-tick signals and clear last_fired.
    let mut state = world
        .resource::<RulesState>()
        .ok_or("RulesState resource missing")?
        .clone();
    state.last_fired.clear();
    let promoted = std::mem::take(&mut state.next_tick_signals);
    if state.signals.len() + promoted.len() > MAX_RULE_SIGNALS {
        return Err(format!(
            "RulesState signals capacity ({MAX_RULE_SIGNALS}) exceeded"
        ));
    }
    let mut active_signals = std::mem::take(&mut state.signals);
    active_signals.extend(promoted);

    let mut fired_cooldown_keys_this_tick: BTreeSet<String> = BTreeSet::new();
    let mut key_buf = String::with_capacity(64);

    for (handle, entity_id) in entity_entries {
        let Some(view) = world
            .entity_view_by_handle(handle)
            .filter(|v| v.id() == entity_id.as_str())
        else {
            continue;
        };
        if !view.is_active() {
            continue;
        }
        let Some(rule_set) = view.get::<RuleSet>().cloned() else {
            continue;
        };
        if !rule_set.enabled {
            continue;
        }

        let mut despawn_self = false;
        for rule in &rule_set.rules {
            if !rule.enabled {
                continue;
            }
            write_rule_state_key(&mut key_buf, &entity_id, &rule.id);
            let fired_count = state
                .rule_fired_counts
                .get(key_buf.as_str())
                .copied()
                .unwrap_or(0);
            if let Some(limit) = rule.max_fires
                && fired_count >= limit
            {
                continue;
            }
            let remaining_cooldown = state
                .rule_cooldowns
                .get(key_buf.as_str())
                .copied()
                .unwrap_or(0);
            if !trigger_matches(&rule.trigger, tick, &active_signals, fired_count) {
                continue;
            }
            if remaining_cooldown > 0 {
                continue;
            }
            if !conditions_match(&rule.conditions, &state, remaining_cooldown) {
                continue;
            }

            // Record firing metadata (bounded capacity checks; reuse existing map keys in place).
            let next_count = fired_count.saturating_add(1);
            if let Some(slot) = state.rule_fired_counts.get_mut(key_buf.as_str()) {
                *slot = next_count;
            } else {
                if state.rule_fired_counts.len() >= MAX_RULE_TRACKED_KEYS {
                    return Err(format!(
                        "RulesState rule_fired_counts capacity ({MAX_RULE_TRACKED_KEYS}) exceeded"
                    ));
                }
                state.rule_fired_counts.insert(key_buf.clone(), next_count);
            }
            if rule.cooldown_ticks > 0 {
                if let Some(slot) = state.rule_cooldowns.get_mut(key_buf.as_str()) {
                    *slot = rule.cooldown_ticks;
                } else {
                    if state.rule_cooldowns.len() >= MAX_RULE_TRACKED_KEYS {
                        return Err(format!(
                            "RulesState rule_cooldowns capacity ({MAX_RULE_TRACKED_KEYS}) exceeded"
                        ));
                    }
                    state
                        .rule_cooldowns
                        .insert(key_buf.clone(), rule.cooldown_ticks);
                }
                fired_cooldown_keys_this_tick.insert(key_buf.clone());
            }

            let mut emitted_events = Vec::new();
            for action in &rule.actions {
                match action {
                    RuleAction::SetFlag { name, value } => {
                        if !state.flags.contains_key(name) && state.flags.len() >= MAX_RULE_FLAGS {
                            return Err(format!(
                                "RulesState flags capacity ({MAX_RULE_FLAGS}) exceeded"
                            ));
                        }
                        state.flags.insert(name.clone(), *value);
                    }
                    RuleAction::ToggleFlag { name } => {
                        let next = !state.flags.get(name).copied().unwrap_or(false);
                        if !state.flags.contains_key(name) && state.flags.len() >= MAX_RULE_FLAGS {
                            return Err(format!(
                                "RulesState flags capacity ({MAX_RULE_FLAGS}) exceeded"
                            ));
                        }
                        state.flags.insert(name.clone(), next);
                    }
                    RuleAction::SetStat { name, value } => {
                        if !state.stats.contains_key(name) && state.stats.len() >= MAX_RULE_STATS {
                            return Err(format!(
                                "RulesState stats capacity ({MAX_RULE_STATS}) exceeded"
                            ));
                        }
                        state.stats.insert(name.clone(), *value);
                    }
                    RuleAction::AddStat { name, delta } => {
                        let next = state
                            .stats
                            .get(name)
                            .copied()
                            .unwrap_or(0)
                            .saturating_add(*delta);
                        if !state.stats.contains_key(name) && state.stats.len() >= MAX_RULE_STATS {
                            return Err(format!(
                                "RulesState stats capacity ({MAX_RULE_STATS}) exceeded"
                            ));
                        }
                        state.stats.insert(name.clone(), next);
                    }
                    RuleAction::EmitSignal { name } => {
                        if state.next_tick_signals.len() >= MAX_RULE_SIGNALS {
                            return Err(format!(
                                "RulesState next_tick_signals capacity ({MAX_RULE_SIGNALS}) exceeded"
                            ));
                        }
                        state.next_tick_signals.push(name.clone());
                    }
                    RuleAction::SetActive { target, active } => {
                        let target_id = target.as_deref().unwrap_or(&entity_id);
                        if !world.contains(target_id) {
                            return Err(format!(
                                "Rule '{}' set_active target '{target_id}' does not exist",
                                rule.id
                            ));
                        }
                        world.set_entity_active(target_id, *active)?;
                    }
                    RuleAction::Translate { delta } => {
                        let mut next = world
                            .entity_view_by_handle(handle)
                            .and_then(|v| v.get::<Transform>())
                            .ok_or_else(|| {
                                format!(
                                    "Rule '{}' translate requires {} on entity {entity_id}",
                                    rule.id,
                                    engine_model::TRANSFORM
                                )
                            })?
                            .translation;
                        for (axis, d) in next.iter_mut().zip(delta) {
                            let updated = canonical_f32(*axis + *d);
                            if !updated.is_finite() || updated.abs() > MAX_RULE_POSITION_ABS {
                                return Err(format!(
                                    "Rule '{}' translate produced out-of-bounds transform",
                                    rule.id
                                ));
                            }
                            *axis = updated;
                        }
                        if let Some(transform) = world.get_mut_by_handle::<Transform>(handle) {
                            transform.translation = next;
                        }
                    }
                    RuleAction::SetTransformPosition { position } => {
                        let transform = world
                            .get_mut_by_handle::<Transform>(handle)
                            .ok_or_else(|| {
                                format!(
                                    "Rule '{}' set_transform_position requires {} on entity {entity_id}",
                                    rule.id,
                                    engine_model::TRANSFORM
                                )
                            })?;
                        transform.translation = [
                            canonical_f32(position[0]),
                            canonical_f32(position[1]),
                            canonical_f32(position[2]),
                        ];
                    }
                    RuleAction::DespawnSelf => {
                        despawn_self = true;
                    }
                    RuleAction::EmitEvent { name, value } => {
                        world.emit("rules.event", &entity_id, None, &format!("{name}={value}"));
                        emitted_events.push(RuleEvent {
                            name: name.clone(),
                            value: *value,
                        });
                    }
                }
            }

            if state.last_fired.len() == MAX_RULE_LAST_FIRED {
                state.last_fired.remove(0);
            }
            state.last_fired.push(FiredRuleReceipt {
                tick: tick.tick,
                entity_id: entity_id.clone(),
                rule_id: rule.id.clone(),
                events: emitted_events,
            });

            if despawn_self {
                world.despawn(&entity_id)?;
                break;
            }
        }
    }

    // Decrement cooldowns for rules that did not fire this tick; prune expired entries.
    state.rule_cooldowns.retain(|key, ticks| {
        if fired_cooldown_keys_this_tick.contains(key) {
            *ticks > 0
        } else {
            *ticks = ticks.saturating_sub(1);
            *ticks > 0
        }
    });

    *world
        .resource_mut::<RulesState>()
        .ok_or("RulesState resource missing")? = state;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Engine, InputState};
    use engine_model::{EntityDef, Scene};

    const SCENE_ID: &str = "f0000000-0000-4000-8000-000000000000";
    const ENT_A: &str = "f0000000-0000-4000-8000-000000000001";
    const ENT_B: &str = "f0000000-0000-4000-8000-000000000002";
    const ENT_C: &str = "f0000000-0000-4000-8000-000000000003";

    fn entity_with_rules(label: &str, rules: RuleSet) -> EntityDef {
        EntityDef {
            label: label.into(),
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (RULES.into(), serde_json::to_value(rules).unwrap()),
            ]),
        }
    }

    fn build_engine(entities: BTreeMap<String, EntityDef>, register_jump: bool) -> Engine {
        let mut b = EngineBuilder::new();
        if register_jump {
            b.register_action("jump", "Jump action", 0.0, 1.0).unwrap();
        }
        b.add_plugin(RulesPlugin).unwrap();
        b.build(
            Scene {
                schema_version: 1,
                id: SCENE_ID.into(),
                label: "Rules test".into(),
                entities,
            },
            77,
        )
        .unwrap()
    }

    #[test]
    fn schema_validation_and_bounds_reject_invalid_rules_and_state() {
        // Valid minimal rule set passes.
        let valid = RuleSet {
            enabled: true,
            rules: vec![RuleDef {
                id: "init".into(),
                enabled: true,
                trigger: RuleTrigger::Once,
                conditions: vec![RuleCondition::CooldownReady],
                actions: vec![RuleAction::SetFlag {
                    name: "ready".into(),
                    value: true,
                }],
                cooldown_ticks: 0,
                max_fires: Some(1),
            }],
        };
        assert!(validate_rule_set(&valid).is_ok());

        // > 32 rules rejected.
        let too_many = RuleSet {
            enabled: true,
            rules: (0..=MAX_RULES_PER_ENTITY)
                .map(|i| RuleDef {
                    id: format!("r{i}"),
                    enabled: true,
                    trigger: RuleTrigger::Once,
                    conditions: vec![],
                    actions: vec![RuleAction::SetFlag {
                        name: "f".into(),
                        value: true,
                    }],
                    cooldown_ticks: 0,
                    max_fires: None,
                })
                .collect(),
        };
        assert!(validate_rule_set(&too_many).is_err());

        // Duplicate rule IDs rejected.
        let mut dup = valid.clone();
        dup.rules.push(dup.rules[0].clone());
        assert!(validate_rule_set(&dup).is_err());

        // Colon in rule id rejected.
        let mut bad_id = valid.clone();
        bad_id.rules[0].id = "a:b".into();
        assert!(validate_rule_set(&bad_id).is_err());

        // EveryTicks interval == 0 rejected.
        let mut bad_interval = valid.clone();
        bad_interval.rules[0].trigger = RuleTrigger::EveryTicks { interval: 0 };
        assert!(validate_rule_set(&bad_interval).is_err());

        // max_fires == Some(0) rejected.
        let mut bad_max = valid.clone();
        bad_max.rules[0].max_fires = Some(0);
        assert!(validate_rule_set(&bad_max).is_err());

        // > 8 conditions rejected.
        let mut too_many_conds = valid.clone();
        too_many_conds.rules[0].conditions = vec![RuleCondition::CooldownReady; 9];
        assert!(validate_rule_set(&too_many_conds).is_err());

        // > 8 actions rejected.
        let mut too_many_acts = valid.clone();
        too_many_acts.rules[0].actions = vec![RuleAction::DespawnSelf; 9];
        assert!(validate_rule_set(&too_many_acts).is_err());

        // Non-finite translate delta rejected.
        let mut bad_vec = valid.clone();
        bad_vec.rules[0].actions = vec![RuleAction::Translate {
            delta: [f32::NAN, 0.0, 0.0],
        }];
        assert!(validate_rule_set(&bad_vec).is_err());

        // Non-UUID SetActive target rejected.
        let mut bad_target = valid.clone();
        bad_target.rules[0].actions = vec![RuleAction::SetActive {
            target: Some("not-a-uuid".into()),
            active: false,
        }];
        assert!(validate_rule_set(&bad_target).is_err());

        // Unknown JSON fields rejected by deny_unknown_fields.
        let unknown_field = json!({
            "enabled": true,
            "rules": [],
            "unexpected": 123
        });
        assert!(serde_json::from_value::<RuleSet>(unknown_field).is_err());

        // Invalid tracked key in RulesState rejected.
        let mut bad_state = RulesState::default();
        bad_state.rule_cooldowns.insert("bad_key".into(), 1);
        assert!(validate_rules_state(&bad_state).is_err());
    }

    #[test]
    fn triggers_conditions_cooldowns_max_fires_and_actions_execute_deterministically() {
        let rules_a = RuleSet {
            enabled: true,
            rules: vec![
                RuleDef {
                    id: "startup_once".into(),
                    enabled: true,
                    trigger: RuleTrigger::Once,
                    conditions: vec![],
                    actions: vec![
                        RuleAction::SetFlag {
                            name: "armed".into(),
                            value: true,
                        },
                        RuleAction::SetStat {
                            name: "score".into(),
                            value: 10,
                        },
                    ],
                    cooldown_ticks: 0,
                    max_fires: None,
                },
                RuleDef {
                    id: "pulse_every_2".into(),
                    enabled: true,
                    trigger: RuleTrigger::EveryTicks { interval: 2 },
                    conditions: vec![
                        RuleCondition::FlagIs {
                            name: "armed".into(),
                            expected: true,
                        },
                        RuleCondition::StatCompare {
                            name: "score".into(),
                            op: CompareOp::Ge,
                            value: 10,
                        },
                    ],
                    actions: vec![
                        RuleAction::AddStat {
                            name: "score".into(),
                            delta: 5,
                        },
                        RuleAction::Translate {
                            delta: [1.5, 0.0, 0.0],
                        },
                    ],
                    cooldown_ticks: 0,
                    max_fires: Some(2),
                },
                RuleDef {
                    id: "jump_cooldown".into(),
                    enabled: true,
                    trigger: RuleTrigger::OnAction {
                        action: "jump".into(),
                    },
                    conditions: vec![RuleCondition::CooldownReady],
                    actions: vec![
                        RuleAction::ToggleFlag {
                            name: "boosted".into(),
                        },
                        RuleAction::AddStat {
                            name: "jumps".into(),
                            delta: 1,
                        },
                        RuleAction::EmitEvent {
                            name: "jumped".into(),
                            value: 1,
                        },
                    ],
                    cooldown_ticks: 2,
                    max_fires: None,
                },
            ],
        };

        let mut engine = build_engine(
            BTreeMap::from([(ENT_A.into(), entity_with_rules("Hero", rules_a))]),
            true,
        );

        let jump_input = || {
            let mut input = InputState::default();
            input.actions.insert("jump".into(), 1.0);
            input
        };

        // Tick 0: startup_once fires (score=10), pulse_every_2 fires (0%2==0 -> score=15, x=1.5),
        // jump_cooldown fires (jumps=1, boosted=true, cooldown=2).
        engine.step(jump_input()).unwrap();
        let st = engine.world().resource::<RulesState>().unwrap();
        assert_eq!(st.flags.get("armed"), Some(&true));
        assert_eq!(st.flags.get("boosted"), Some(&true));
        assert_eq!(st.stats.get("score"), Some(&15));
        assert_eq!(st.stats.get("jumps"), Some(&1));
        assert_eq!(st.last_fired.len(), 3);
        assert_eq!(
            st.last_fired[2].events,
            vec![RuleEvent {
                name: "jumped".into(),
                value: 1
            }]
        );
        assert_eq!(engine.world().events().len(), 1);
        assert_eq!(engine.world().events()[0].kind, "rules.event");
        assert_eq!(engine.world().events()[0].message, "jumped=1");
        assert_eq!(
            engine.world().get::<Transform>(ENT_A).unwrap().translation,
            [1.5, 0.0, 0.0]
        );

        // Tick 1: jump held, blocked by cooldown (2 -> 1); pulse_every_2 skipped (tick 1).
        engine.step(jump_input()).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .stats
                .get("jumps"),
            Some(&1)
        );

        // Tick 2: pulse_every_2 fires 2nd & final time (score=20, x=3.0); jump still blocked (1 -> 0).
        engine.step(jump_input()).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .stats
                .get("score"),
            Some(&20)
        );
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .stats
                .get("jumps"),
            Some(&1)
        );

        // Tick 3: jump cooldown expired -> fires again (jumps=2, boosted toggled false!).
        engine.step(jump_input()).unwrap();
        let st = engine.world().resource::<RulesState>().unwrap();
        assert_eq!(st.stats.get("jumps"), Some(&2));
        assert_eq!(st.flags.get("boosted"), Some(&false));

        // Tick 4: pulse_every_2 reached max_fires=2 -> does NOT fire again (score stays 20).
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .stats
                .get("score"),
            Some(&20)
        );
        assert_eq!(
            engine.world().get::<Transform>(ENT_A).unwrap().translation,
            [3.0, 0.0, 0.0]
        );
    }

    #[test]
    fn next_tick_signal_chaining_set_active_set_position_and_despawn_self() {
        // Entity A emits "phase_2" on tick 0, disables Entity C on tick 0.
        let rules_a = RuleSet {
            enabled: true,
            rules: vec![RuleDef {
                id: "kickoff".into(),
                enabled: true,
                trigger: RuleTrigger::Once,
                conditions: vec![],
                actions: vec![
                    RuleAction::EmitSignal {
                        name: "phase_2".into(),
                    },
                    RuleAction::SetActive {
                        target: Some(ENT_C.into()),
                        active: false,
                    },
                ],
                cooldown_ticks: 0,
                max_fires: None,
            }],
        };

        // Entity B reacts to "phase_2" on tick 1 -> moves to [9, 8, 7], emits "cleanup",
        // then on tick 2 reacts to "cleanup" -> sets flag & despawns itself.
        let rules_b = RuleSet {
            enabled: true,
            rules: vec![
                RuleDef {
                    id: "on_phase_2".into(),
                    enabled: true,
                    trigger: RuleTrigger::OnSignal {
                        name: "phase_2".into(),
                    },
                    conditions: vec![],
                    actions: vec![
                        RuleAction::SetTransformPosition {
                            position: [9.0, 8.0, 7.0],
                        },
                        RuleAction::EmitSignal {
                            name: "cleanup".into(),
                        },
                    ],
                    cooldown_ticks: 0,
                    max_fires: None,
                },
                RuleDef {
                    id: "on_cleanup".into(),
                    enabled: true,
                    trigger: RuleTrigger::OnSignal {
                        name: "cleanup".into(),
                    },
                    conditions: vec![],
                    actions: vec![
                        RuleAction::SetFlag {
                            name: "b_despawned".into(),
                            value: true,
                        },
                        RuleAction::DespawnSelf,
                    ],
                    cooldown_ticks: 0,
                    max_fires: None,
                },
            ],
        };

        // Entity C has Always rule, but Entity A disables C before C runs on tick 0!
        let rules_c = RuleSet {
            enabled: true,
            rules: vec![RuleDef {
                id: "should_not_run".into(),
                enabled: true,
                trigger: RuleTrigger::Always,
                conditions: vec![],
                actions: vec![RuleAction::SetFlag {
                    name: "c_ran".into(),
                    value: true,
                }],
                cooldown_ticks: 0,
                max_fires: None,
            }],
        };

        let mut engine = build_engine(
            BTreeMap::from([
                (ENT_A.into(), entity_with_rules("A", rules_a)),
                (ENT_B.into(), entity_with_rules("B", rules_b)),
                (ENT_C.into(), entity_with_rules("C", rules_c)),
            ]),
            false,
        );

        // Tick 0: A fires & queues "phase_2" for tick 1; C is disabled before C runs!
        engine.step(InputState::default()).unwrap();
        assert!(!engine.world().is_entity_active(ENT_C));
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .flags
                .get("c_ran"),
            None
        );
        assert_eq!(
            engine.world().get::<Transform>(ENT_B).unwrap().translation,
            [0.0, 0.0, 0.0],
            "next-tick signal must NOT fire on the same tick"
        );

        // Tick 1: B receives "phase_2", teleports to [9, 8, 7], queues "cleanup" for tick 2.
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine.world().get::<Transform>(ENT_B).unwrap().translation,
            [9.0, 8.0, 7.0]
        );
        assert!(engine.world().contains(ENT_B));

        // Tick 2: B receives "cleanup", sets flag, and despawns itself.
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .flags
                .get("b_despawned"),
            Some(&true)
        );
        assert!(!engine.world().contains(ENT_B));
    }

    #[test]
    fn checkpoint_save_restore_is_bit_exact_across_signals_and_cooldowns() {
        let rules = RuleSet {
            enabled: true,
            rules: vec![
                RuleDef {
                    id: "ping".into(),
                    enabled: true,
                    trigger: RuleTrigger::EveryTicks { interval: 2 },
                    conditions: vec![],
                    actions: vec![
                        RuleAction::EmitSignal {
                            name: "pong_sig".into(),
                        },
                        RuleAction::AddStat {
                            name: "pings".into(),
                            delta: 1,
                        },
                    ],
                    cooldown_ticks: 1,
                    max_fires: None,
                },
                RuleDef {
                    id: "pong".into(),
                    enabled: true,
                    trigger: RuleTrigger::OnSignal {
                        name: "pong_sig".into(),
                    },
                    conditions: vec![],
                    actions: vec![
                        RuleAction::AddStat {
                            name: "pongs".into(),
                            delta: 10,
                        },
                        RuleAction::EmitEvent {
                            name: "pong".into(),
                            value: 10,
                        },
                    ],
                    cooldown_ticks: 0,
                    max_fires: None,
                },
            ],
        };

        let entities = BTreeMap::from([(ENT_A.into(), entity_with_rules("Node", rules))]);
        let mut continuous = build_engine(entities.clone(), false);
        let mut restored = build_engine(entities, false);

        // Step 3 ticks, capture checkpoint mid-flight (with active next_tick_signals & cooldowns).
        for _ in 0..3 {
            continuous.step(InputState::default()).unwrap();
        }
        let cp = continuous.checkpoint().unwrap();
        restored.restore(cp).unwrap();

        // Advance both for 6 more ticks and assert bit-exact state & checkpoint parity.
        for _ in 0..6 {
            continuous.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                continuous.state_hash().unwrap(),
                restored.state_hash().unwrap()
            );
            assert_eq!(
                continuous.checkpoint().unwrap(),
                restored.checkpoint().unwrap()
            );
        }
        let st = restored.world().resource::<RulesState>().unwrap();
        assert!(st.stats.get("pings").copied().unwrap_or(0) >= 3);
        assert!(st.stats.get("pongs").copied().unwrap_or(0) >= 30);
    }

    #[test]
    fn rules_plugin_is_opt_in_and_does_not_alter_features_plugin_catalog_hash() {
        let mut default_only = EngineBuilder::new();
        default_only.add_plugin(crate::FeaturesPlugin).unwrap();
        let default_catalog = default_only.catalog();
        assert!(
            !default_catalog["components"]
                .as_object()
                .unwrap()
                .contains_key(RULES)
        );
        assert!(
            !default_catalog["resources"]
                .as_object()
                .unwrap()
                .contains_key(RULES_STATE)
        );

        let mut with_rules = EngineBuilder::new();
        with_rules.add_plugin(crate::FeaturesPlugin).unwrap();
        with_rules.add_plugin(RulesPlugin).unwrap();
        let with_rules_catalog = with_rules.catalog();
        assert!(
            with_rules_catalog["components"]
                .as_object()
                .unwrap()
                .contains_key(RULES)
        );
        assert!(
            with_rules_catalog["resources"]
                .as_object()
                .unwrap()
                .contains_key(RULES_STATE)
        );
    }

    #[test]
    fn compare_ops_saturating_add_helpers_and_hot_reload_preserve_state() {
        assert!(CompareOp::Eq.evaluate(5, 5));
        assert!(!CompareOp::Eq.evaluate(5, 6));
        assert!(CompareOp::Ne.evaluate(5, 6));
        assert!(CompareOp::Lt.evaluate(4, 5));
        assert!(CompareOp::Le.evaluate(5, 5));
        assert!(CompareOp::Gt.evaluate(6, 5));
        assert!(CompareOp::Ge.evaluate(5, 5));

        let initial_rules = RuleSet {
            enabled: true,
            rules: vec![RuleDef {
                id: "saturate".into(),
                enabled: true,
                trigger: RuleTrigger::OnSignal { name: "go".into() },
                conditions: vec![RuleCondition::StatCompare {
                    name: "hp".into(),
                    op: CompareOp::Gt,
                    value: 0,
                }],
                actions: vec![RuleAction::AddStat {
                    name: "hp".into(),
                    delta: 100,
                }],
                cooldown_ticks: 0,
                max_fires: None,
            }],
        };

        let mut engine = build_engine(
            BTreeMap::from([(ENT_A.into(), entity_with_rules("A", initial_rules))]),
            false,
        );

        // Seed state via helpers and hot-reload candidate edit.
        engine = engine
            .edited_candidate(|world| {
                set_rule_flag(world, "seeded", true)?;
                set_rule_stat(world, "hp", i64::MAX - 10)?;
                emit_rule_signal(world, "go")?;
                Ok(())
            })
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<RulesState>()
                .unwrap()
                .stats
                .get("hp"),
            Some(&i64::MAX),
            "AddStat must saturate without overflowing"
        );

        // Hot-reload the entity's RuleSet mid-session without losing existing flags/stats.
        let hot_reloaded = RuleSet {
            enabled: true,
            rules: vec![RuleDef {
                id: "after_reload".into(),
                enabled: true,
                trigger: RuleTrigger::Once,
                conditions: vec![RuleCondition::FlagIs {
                    name: "seeded".into(),
                    expected: true,
                }],
                actions: vec![RuleAction::SetStat {
                    name: "reloaded".into(),
                    value: 42,
                }],
                cooldown_ticks: 0,
                max_fires: None,
            }],
        };
        engine = engine
            .edited_candidate(|world| world.insert(ENT_A, hot_reloaded))
            .unwrap();
        engine.step(InputState::default()).unwrap();
        let st = engine.world().resource::<RulesState>().unwrap();
        assert_eq!(st.flags.get("seeded"), Some(&true));
        assert_eq!(st.stats.get("hp"), Some(&i64::MAX));
        assert_eq!(st.stats.get("reloaded"), Some(&42));
    }

    #[test]
    fn rules_idle_short_circuit_and_in_place_transform_preserve_determinism() {
        // 1. Zero RuleSet entities + empty state short-circuits cleanly and preserves flags/stats,
        //    while still draining pending signals/cooldowns when present.
        let mut idle_engine = build_engine(BTreeMap::new(), false);
        idle_engine = idle_engine
            .edited_candidate(|world| {
                set_rule_flag(world, "keep", true)?;
                set_rule_stat(world, "score", 7)?;
                Ok(())
            })
            .unwrap();
        for _ in 0..10 {
            idle_engine.step(InputState::default()).unwrap();
        }
        let st = idle_engine.world().resource::<RulesState>().unwrap();
        assert_eq!(st.flags.get("keep"), Some(&true));
        assert_eq!(st.stats.get("score"), Some(&7));
        assert!(st.signals.is_empty());
        assert!(st.next_tick_signals.is_empty());
        assert!(st.rule_cooldowns.is_empty());

        // Pending signal / cooldown still drain cleanly with zero RuleSet entities.
        idle_engine = idle_engine
            .edited_candidate(|world| {
                emit_rule_signal(world, "ping")?;
                world
                    .resource_mut::<RulesState>()
                    .unwrap()
                    .rule_cooldowns
                    .insert(format!("{ENT_A}:cd"), 2);
                Ok(())
            })
            .unwrap();
        idle_engine.step(InputState::default()).unwrap();
        let st = idle_engine.world().resource::<RulesState>().unwrap();
        assert!(st.signals.is_empty());
        assert!(st.next_tick_signals.is_empty());
        assert_eq!(st.rule_cooldowns.get(&format!("{ENT_A}:cd")), Some(&1));
        idle_engine.step(InputState::default()).unwrap();
        let st = idle_engine.world().resource::<RulesState>().unwrap();
        assert!(st.rule_cooldowns.is_empty());

        // 2. Repeated Translate + SetTransformPosition + cooldowns produce identical
        //    determinism hashes across two independent engine instances.
        let rules = RuleSet {
            enabled: true,
            rules: vec![
                RuleDef {
                    id: "step_move".into(),
                    enabled: true,
                    trigger: RuleTrigger::Always,
                    conditions: vec![RuleCondition::CooldownReady],
                    actions: vec![
                        RuleAction::Translate {
                            delta: [1.5, -0.5, 0.25],
                        },
                        RuleAction::AddStat {
                            name: "moves".into(),
                            delta: 1,
                        },
                    ],
                    cooldown_ticks: 2,
                    max_fires: Some(5),
                },
                RuleDef {
                    id: "snap_reset".into(),
                    enabled: true,
                    trigger: RuleTrigger::EveryTicks { interval: 7 },
                    conditions: vec![],
                    actions: vec![RuleAction::SetTransformPosition {
                        position: [0.0, 2.0, -0.0],
                    }],
                    cooldown_ticks: 0,
                    max_fires: None,
                },
            ],
        };
        let mut a = build_engine(
            BTreeMap::from([(ENT_A.into(), entity_with_rules("Mover", rules.clone()))]),
            false,
        );
        let mut b = build_engine(
            BTreeMap::from([(ENT_A.into(), entity_with_rules("Mover", rules))]),
            false,
        );
        for _ in 0..16 {
            a.step(InputState::default()).unwrap();
            b.step(InputState::default()).unwrap();
            assert_eq!(a.state_hash().unwrap(), b.state_hash().unwrap());
        }
        let tr = a.world().get::<Transform>(ENT_A).unwrap();
        assert_eq!(tr.translation, [0.0, 2.0, 0.0]);
        assert_eq!(tr.translation[2].to_bits(), 0.0_f32.to_bits());
        let st = a.world().resource::<RulesState>().unwrap();
        assert_eq!(st.stats.get("moves"), Some(&5));
        assert_eq!(
            st.rule_fired_counts.get(&format!("{ENT_A}:step_move")),
            Some(&5)
        );
    }
}
