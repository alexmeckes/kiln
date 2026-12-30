//! Zero-dependency, fuel-bounded, deterministic hot-reloadable scripting VM
//! (`engine.script@1` / `engine.script_state@1`).
//!
//! Opt-in plugin (`ScriptPlugin` / `ScriptTypesPlugin`) providing a compact imperative
//! scripting language with deterministic `libm` math, strict fuel and call-depth limits,
//! per-entity checkpointed variables, next-tick signal delivery, and a compiled AST cache
//! for steady-state 60 Hz ticks and live `--hot-reload` editing.

mod bytecode;
mod causal;
mod compiler;
mod dense_vars;
mod effects;
pub use parser::analyze_effects;
pub mod eval;
pub mod host;
pub mod parser;
#[cfg(test)]
mod tests;

pub use dense_vars::DenseEntityVars;

use engine_core::Component;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use eval::{
    EvalError, EvalOutcome, EvalScratch, ScriptHost, deterministic_rand_f32, evaluate_program,
    evaluate_program_with_scratch, splitmix64_mix,
};
pub use host::{
    SceneScriptChecker, ScriptCacheStats, ScriptPlugin, ScriptTypesPlugin,
    clear_compiled_script_cache, compiled_script_cache_stats, dry_run_script, emit_script_signal,
    set_script_global, validate_script_component, validate_script_state,
};
pub use parser::{BinOp, Expr, FnDef, ParseError, Program, Span, Stmt, UnaryOp, parse_program};

pub const SCRIPT: &str = "engine.script@1";
pub const SCRIPT_STATE: &str = "engine.script_state@1";

pub const MAX_SCRIPT_ENTITIES: usize = 256;
pub const MAX_SCRIPT_SPAWN_ENTITIES: usize = 512;
pub const MAX_SCRIPT_SOURCE_BYTES: usize = 16_384;
pub const MIN_SCRIPT_FUEL: u32 = 64;
pub const DEFAULT_SCRIPT_FUEL: u32 = 4_096;
pub const MAX_SCRIPT_FUEL: u32 = 16_384;
pub const MAX_SCRIPT_PARAMS: usize = 32;
pub const MAX_SCRIPT_ENTITY_VARS: usize = 64;
pub const MAX_SCRIPT_ENTITIES_WITH_VARS: usize = 256;
pub const MAX_SCRIPT_GLOBALS: usize = 256;
pub const MAX_SCRIPT_SIGNALS: usize = 256;
pub const MAX_SCRIPT_EVENTS: usize = 128;
pub const MAX_SCRIPT_CUES: usize = 128;
pub const MAX_SCRIPT_ERRORS: usize = 64;
pub const MAX_DRY_RUN_TICKS: u32 = 120;
pub const MAX_SCRIPT_STRING_BYTES: usize = 256;
pub const MAX_SCRIPT_NAME_BYTES: usize = 64;
pub const MAX_CALL_DEPTH: usize = 32;
pub const MAX_AST_DEPTH: usize = 64;
/// Maximum height of one expression tree, including left-associative operator chains. Bounds the
/// recursion of compiling, cloning, and dropping an expression.
pub const MAX_EXPR_DEPTH: usize = 512;
/// Maximum arguments in one call (the bytecode argument count is a `u8`).
pub const MAX_CALL_ARGS: usize = u8::MAX as usize;
pub const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
pub const MAX_SCRIPT_POSITION_ABS: f64 = 100_000.0;
pub const MIN_SCRIPT_SCALE: f64 = 0.001;
pub const MAX_SCRIPT_SCALE: f64 = 1_000.0;
pub const DEFAULT_SCRIPT_ACTION_THRESHOLD: f32 = 0.5;

fn default_true() -> bool {
    true
}

fn default_fuel_limit() -> u32 {
    DEFAULT_SCRIPT_FUEL
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[inline(always)]
pub(crate) fn canonical_f64(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

#[inline]
pub(crate) fn is_valid_script_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SCRIPT_NAME_BYTES
        && !value.chars().any(char::is_control)
}

/// Validates a `ScriptState::globals` key: accepts standard 1..=64-byte script names
/// as well as per-entity cooldown keys `"__cd:<uuid>:<name>"`.
#[inline]
pub(crate) fn is_valid_global_key(value: &str) -> bool {
    if is_valid_script_name(value) {
        return true;
    }
    if let Some(rest) = value.strip_prefix("__cd:")
        && let Some((entity_id, name)) = rest.split_once(':')
    {
        return engine_model::is_canonical_uuid(entity_id) && is_valid_script_name(name);
    }
    false
}

#[inline]
pub(crate) fn is_valid_script_string(value: &str) -> bool {
    value.len() <= MAX_SCRIPT_STRING_BYTES && !value.chars().any(char::is_control)
}

#[inline(always)]
pub(crate) fn is_finite_wire_f64(value: f64) -> bool {
    // IEEE 754: NaN.abs() <= M and (+/-Inf).abs() <= M are both false.
    value.abs() <= MAX_SAFE_INT as f64
}

/// Portable, deterministic value type shared across `engine.script@1` params,
/// VM evaluation, and checkpointed `engine.script_state@1` variables.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ScriptValue {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Vec2([f64; 2]),
    Vec3([f64; 3]),
}

impl ScriptValue {
    /// Normalize `-0.0` floats to `+0.0` for bit-exact checkpoint/hash stability.
    pub fn canonicalize(self) -> Self {
        match self {
            Self::Float(v) => Self::Float(canonical_f64(v)),
            Self::Vec2([x, y]) => Self::Vec2([canonical_f64(x), canonical_f64(y)]),
            Self::Vec3([x, y, z]) => {
                Self::Vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)])
            }
            other => other,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Str(_) => "str",
            Self::Vec2(_) => "vec2",
            Self::Vec3(_) => "vec3",
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Int(i) => Some(i as f64),
            Self::Float(f) => Some(f),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(i) => Some(i),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Validate a [`ScriptValue`] against finite-float, JS-safe integer, and string bounds.
pub fn validate_script_value(value: &ScriptValue) -> Result<(), String> {
    match value {
        ScriptValue::Null | ScriptValue::Bool(_) => Ok(()),
        ScriptValue::Int(i) => {
            if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(i) {
                Ok(())
            } else {
                Err(format!(
                    "Script integer {i} exceeds JS-safe wire range +/-{MAX_SAFE_INT}"
                ))
            }
        }
        ScriptValue::Float(f) => {
            if is_finite_wire_f64(*f) {
                Ok(())
            } else {
                Err("Script float must be finite and within JS-safe wire bounds".into())
            }
        }
        ScriptValue::Str(s) => {
            if is_valid_script_string(s) {
                Ok(())
            } else {
                Err(format!(
                    "Script string must be at most {MAX_SCRIPT_STRING_BYTES} printable bytes"
                ))
            }
        }
        ScriptValue::Vec2(v) => {
            if v.iter().all(|n| is_finite_wire_f64(*n)) {
                Ok(())
            } else {
                Err("Script vec2 components must be finite and within wire bounds".into())
            }
        }
        ScriptValue::Vec3(v) => {
            if v.iter().all(|n| is_finite_wire_f64(*n)) {
                Ok(())
            } else {
                Err("Script vec3 components must be finite and within wire bounds".into())
            }
        }
    }
}

/// Authored component (`engine.script@1`) attaching a fuel-bounded deterministic script
/// to an entity with optional typed parameter overrides.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptComponent {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub source: String,
    #[serde(default = "default_fuel_limit")]
    pub fuel_limit: u32,
    #[serde(default)]
    pub params: BTreeMap<String, ScriptValue>,
}

impl Default for ScriptComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            source: String::new(),
            fuel_limit: DEFAULT_SCRIPT_FUEL,
            params: BTreeMap::new(),
        }
    }
}

/// Structured gameplay event emitted by a script via `emit_event(name, value)`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptEvent {
    pub tick: u64,
    pub entity_id: String,
    pub name: String,
    pub value: ScriptValue,
}

/// Deterministic receipt recording an audio cue requested by a script via `play_cue(name)`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScriptCueRequest {
    pub entity_id: String,
    pub cue: String,
    pub tick: u64,
}

/// Deterministic receipt recorded when a script halts with a runtime error
/// (such as `"script_fuel_exhausted"` or `"script_call_depth_exceeded"`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScriptErrorReceipt {
    pub tick: u64,
    pub entity_id: String,
    pub code: String,
    pub message: String,
}

/// Structured report produced by [`dry_run_script`] for zero-game-startup CLI/MCP
/// syntax validation and fuel profiling.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptDryRunReport {
    /// Static may-effects, including branches not reached during the dry run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<engine_core::effects::Effects>,
    pub valid: bool,
    pub diagnostics: Vec<String>,
    pub source_bytes: usize,
    pub fuel_limit: u32,
    pub ticks_run: u32,
    pub total_fuel_used: u64,
    pub max_tick_fuel: u32,
    pub events: Vec<ScriptEvent>,
    pub signals: Vec<String>,
    pub cues: Vec<ScriptCueRequest>,
    pub vars: BTreeMap<String, ScriptValue>,
    pub final_pos: [f64; 3],
}

/// Checkpointed world resource (`engine.script_state@1`) storing per-entity persistent
/// variables, shared globals, next-tick signal queues, fuel receipts, emitted events,
/// audio cue requests, and runtime error receipts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptState {
    #[serde(default)]
    pub entity_vars: DenseEntityVars,
    #[serde(default)]
    pub globals: BTreeMap<String, ScriptValue>,
    #[serde(default)]
    pub signals: Vec<String>,
    #[serde(default)]
    pub next_tick_signals: Vec<String>,
    #[serde(default)]
    pub last_fuel_used: BTreeMap<String, u32>,
    #[serde(default)]
    pub last_events: Vec<ScriptEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_cues: Vec<ScriptCueRequest>,
    #[serde(default)]
    pub last_errors: Vec<ScriptErrorReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rng: Option<engine_core::random::RandomStream>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub spawn_seq: u64,
}
