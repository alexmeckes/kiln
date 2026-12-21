//! Fuel-bounded, deterministic AST evaluator and `libm` math builtins for `engine.script@1`.
//!
//! Every statement, loop iteration, operator, and call consumes fuel so adversarial
//! or buggy scripts (including infinite `while true {}` loops) halt deterministically
//! with `"script_fuel_exhausted"`. All floating-point math routes through `libm` and
//! rejects NaN/Inf/out-of-wire-range values to guarantee 100% native == `wasm32` parity.

mod builtins_entity;
mod builtins_geometry;
mod builtins_math;
mod builtins_world;
mod expr;

use super::parser::{FnDef, Program, Span};
use super::{MAX_CALL_DEPTH, MAX_SAFE_INT, ScriptValue, canonical_f64, is_finite_wire_f64};
use std::collections::HashMap;
use std::fmt;

/// Deterministic runtime error returned when a script halts abnormally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalError {
    pub code: &'static str,
    pub message: String,
    pub span: Option<Span>,
}

impl EvalError {
    pub fn new(code: &'static str, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            code,
            message: message.into(),
            span,
        }
    }

    pub fn fuel_exhausted(span: Option<Span>) -> Self {
        Self::new(
            "script_fuel_exhausted",
            "script exceeded its per-tick fuel limit",
            span,
        )
    }

    pub fn call_depth(span: Option<Span>) -> Self {
        Self::new(
            "script_call_depth_exceeded",
            format!("script call depth exceeded maximum of {MAX_CALL_DEPTH}"),
            span,
        )
    }

    pub fn div_by_zero(span: Option<Span>) -> Self {
        Self::new("script_div_by_zero", "division or modulo by zero", span)
    }

    pub fn non_finite(message: impl Into<String>, span: Option<Span>) -> Self {
        Self::new("script_non_finite", message, span)
    }

    pub fn int_overflow(span: Option<Span>) -> Self {
        Self::new(
            "script_int_overflow",
            format!("integer operation overflowed JS-safe range +/-{MAX_SAFE_INT}"),
            span,
        )
    }

    pub fn type_error(message: impl Into<String>, span: Option<Span>) -> Self {
        Self::new("script_type_error", message, span)
    }

    pub fn arity_error(name: &str, expected: &str, got: usize, span: Option<Span>) -> Self {
        Self::new(
            "script_arity_error",
            format!("builtin/function '{name}' expected {expected} argument(s), got {got}"),
            span,
        )
    }

    pub fn host_error(message: impl Into<String>, span: Option<Span>) -> Self {
        Self::new("script_host_error", message, span)
    }
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(span) = self.span {
            write!(
                f,
                "{} at {}:{}: {}",
                self.code, span.line, span.col, self.message
            )
        } else {
            write!(f, "{}: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for EvalError {}

/// Outcome of evaluating a script program on one tick.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalOutcome {
    pub value: ScriptValue,
    pub fuel_used: u32,
}

/// Deterministic SplitMix64 mixing of `(seed, tick)` for zero-hidden-state RNG.
#[inline]
pub fn splitmix64_mix(seed: u64, tick: u64) -> u64 {
    let mut z = seed
        .wrapping_add(tick.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Deterministic `[0.0, 1.0)` float derived from `(seed, tick)` via SplitMix64.
/// Uses exact dyadic 24-bit mantissa scaling for 100% bit-exact native == `wasm32` parity.
#[inline]
pub fn deterministic_rand_f32(seed: u64, tick: u64) -> f64 {
    let mantissa = (splitmix64_mix(seed, tick) >> 40) as u32;
    f64::from(mantissa) * (1.0 / 16_777_216.0)
}

/// Host interface exposed to script builtins. Implemented by the engine runtime in `host.rs`
/// and by lightweight mock hosts in unit tests.
pub trait ScriptHost {
    fn entity_id(&self) -> &str;
    fn tick(&self) -> u64;
    fn dt(&self) -> f64;
    fn get_pos(&self) -> [f64; 3];
    fn set_pos(&mut self, pos: [f64; 3]) -> Result<(), String>;
    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String>;
    fn get_entity_pos(&self, id: &str) -> Option<[f64; 3]>;
    fn set_entity_pos(&mut self, id: &str, pos: [f64; 3]) -> Result<bool, String>;
    fn find_nearest_entity(&self, name_prefix: &str, max_radius: f64) -> Option<String>;
    fn entity_count(&self) -> usize;
    fn count_entities_in_radius(&self, center: [f64; 3], radius: f64) -> usize;
    fn find_entity_in_radius(&self, center: [f64; 3], radius: f64, index: usize) -> Option<String>;
    fn find_entity_by_label(&self, label: &str) -> Option<String>;
    fn get_label(&self, entity_id: &str) -> Option<String>;
    fn get_parent(&self, _entity_id: &str) -> Option<String> {
        None
    }
    fn get_children_count(&self, _entity_id: &str) -> usize {
        0
    }
    fn has_component(&self, _entity_id: &str, _kind: &str) -> bool {
        false
    }
    fn count_entities_with_component(&self, _kind: &str) -> usize {
        0
    }
    fn find_nearest_with_component(&self, _kind: &str, _max_dist: Option<f64>) -> Option<String> {
        None
    }
    fn get_entity_rotation(&self, entity_id: &str) -> Option<f64> {
        (entity_id == self.entity_id()).then(|| self.get_rotation())
    }
    fn get_entity_scale(&self, entity_id: &str) -> Option<[f64; 3]> {
        (entity_id == self.entity_id()).then(|| self.get_scale())
    }
    fn is_active(&self, entity_id: &str) -> bool {
        entity_id == self.entity_id()
    }
    fn get_rotation(&self) -> f64;
    fn set_rotation(&mut self, yaw_rad: f64) -> Result<(), String>;
    fn set_rotation_euler(&mut self, rx: f64, ry: f64, rz: f64) -> Result<(), String>;
    fn look_at(&mut self, target: [f64; 3]) -> Result<(), String>;
    fn get_scale(&self) -> [f64; 3];
    fn set_scale(&mut self, scale: [f64; 3]) -> Result<(), String>;
    fn get_var(&self, key: &str) -> Option<ScriptValue>;
    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String>;
    fn get_global(&self, key: &str) -> Option<ScriptValue>;
    fn set_global(&mut self, key: &str, value: ScriptValue) -> Result<(), String>;
    fn get_param(&self, key: &str) -> Option<ScriptValue>;
    fn action_pressed(&self, name: &str) -> bool;
    fn action_value(&self, name: &str) -> f64;
    /// Rising-edge check: true only on the tick `name` transitioned from `<= 0.5` to `> 0.5`.
    fn input_pressed(&self, name: &str) -> bool {
        self.action_pressed(name)
    }
    /// Next deterministic `[0.0, 1.0)` float drawn from the world's checkpointed `RandomStream`.
    fn next_rand_f32(&mut self) -> f64 {
        deterministic_rand_f32(0x5343_5249_5054, self.tick())
    }
    fn emit_signal(&mut self, name: &str) -> Result<(), String>;
    fn has_signal(&self, name: &str) -> bool;
    fn emit_event(&mut self, name: &str, value: ScriptValue) -> Result<(), String>;
    fn play_cue(&mut self, cue: &str) -> Result<(), String>;
    fn set_color(&mut self, _color: [f64; 3]) -> Result<bool, String> {
        Ok(false)
    }
    fn set_emissive(&mut self, _emissive: [f64; 3]) -> Result<bool, String> {
        Ok(false)
    }
    fn set_sprite_tint(&mut self, _tint: [f64; 4]) -> Result<bool, String> {
        Ok(false)
    }
    fn set_ui_text(&mut self, _entity_id: &str, _text: &str) -> Result<bool, String> {
        Ok(false)
    }
    fn trigger_camera_shake(&mut self, _intensity: f64) -> Result<bool, String> {
        Ok(false)
    }
    fn set_active(&mut self, active: bool) -> Result<(), String>;
    fn set_entity_active(&mut self, entity_id: &str, active: bool) -> Result<bool, String> {
        if entity_id == self.entity_id() {
            self.set_active(active)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn set_visible(&mut self, _entity_id: &str, _visible: bool) -> Result<bool, String> {
        Ok(false)
    }
    fn spawn_primitive(
        &mut self,
        _kind: &str,
        _pos: [f64; 3],
        _label: Option<&str>,
        _color: Option<[f64; 3]>,
        _scale: Option<[f64; 3]>,
    ) -> Result<String, String> {
        Err("spawn_primitive is not supported by this script host".into())
    }
    fn despawn_entity(&mut self, entity_id: &str) -> Result<bool, String> {
        if entity_id == self.entity_id() {
            self.despawn_self();
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn despawn_self(&mut self);
}

const INLINE_LOCAL_CAPACITY: usize = 64;
const FN_LINEAR_THRESHOLD: usize = 8;

/// Reusable scratch storage for [`evaluate_program_with_scratch`].
///
/// Retaining one `EvalScratch` across entities or ticks eliminates per-block
/// `BTreeMap` allocations, per-variable `String` key copies, and per-call argument
/// `Vec` allocations during script execution.
#[derive(Clone, Debug, Default)]
pub struct EvalScratch {
    var_values: Vec<ScriptValue>,
    scope_marks: Vec<usize>,
    arg_stack: Vec<ScriptValue>,
}

impl EvalScratch {
    /// Create an [`EvalScratch`] with pre-sized buffers for steady-state execution.
    pub fn with_capacity(vars: usize, scopes: usize, args: usize) -> Self {
        Self {
            var_values: Vec::with_capacity(vars),
            scope_marks: Vec::with_capacity(scopes),
            arg_stack: Vec::with_capacity(args),
        }
    }

    /// Clear transient entries while preserving heap capacities for reuse.
    #[inline]
    pub fn clear(&mut self) {
        self.var_values.clear();
        self.scope_marks.clear();
        self.arg_stack.clear();
    }

    /// Clear transient entries and shrink oversized transient capacities back to bounded caps.
    pub(crate) fn clear_and_cap(&mut self) {
        const MAX_VAR_CAP: usize = 256;
        const MAX_SCOPE_CAP: usize = 128;
        const MAX_ARG_CAP: usize = 128;
        self.clear();
        if self.var_values.capacity() > MAX_VAR_CAP {
            self.var_values.shrink_to_fit();
        }
        if self.scope_marks.capacity() > MAX_SCOPE_CAP {
            self.scope_marks.shrink_to_fit();
        }
        if self.arg_stack.capacity() > MAX_ARG_CAP {
            self.arg_stack.shrink_to_fit();
        }
    }

    pub(crate) fn capacities(&self) -> (usize, usize, usize) {
        (
            self.var_values.capacity(),
            self.scope_marks.capacity(),
            self.arg_stack.capacity(),
        )
    }
}

/// Zero-allocation stack of borrowed variable names for up to 64 live locals
/// (spills transparently to a heap `Vec` for deeper recursion or larger frames).
struct InlineStrStack<'a> {
    inline: [&'a str; INLINE_LOCAL_CAPACITY],
    len: usize,
    overflow: Vec<&'a str>,
}

impl<'a> InlineStrStack<'a> {
    #[inline]
    fn new() -> Self {
        Self {
            inline: [""; INLINE_LOCAL_CAPACITY],
            len: 0,
            overflow: Vec::new(),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn push(&mut self, name: &'a str) {
        if self.len < INLINE_LOCAL_CAPACITY {
            self.inline[self.len] = name;
        } else {
            self.overflow.push(name);
        }
        self.len += 1;
    }

    #[inline]
    fn get(&self, idx: usize) -> &'a str {
        if idx < INLINE_LOCAL_CAPACITY {
            self.inline[idx]
        } else {
            self.overflow[idx - INLINE_LOCAL_CAPACITY]
        }
    }

    #[inline]
    fn truncate(&mut self, new_len: usize) {
        if new_len < self.len {
            if self.len > INLINE_LOCAL_CAPACITY {
                self.overflow
                    .truncate(new_len.saturating_sub(INLINE_LOCAL_CAPACITY));
            }
            self.len = new_len;
        }
    }
}

enum FnLookup<'a> {
    Linear(&'a [FnDef]),
    Map(HashMap<&'a str, &'a FnDef>),
}

impl<'a> FnLookup<'a> {
    fn new(functions: &'a [FnDef]) -> Self {
        if functions.len() <= FN_LINEAR_THRESHOLD {
            Self::Linear(functions)
        } else {
            let mut map = HashMap::with_capacity(functions.len());
            for func in functions {
                map.insert(func.name.as_str(), func);
            }
            Self::Map(map)
        }
    }

    #[inline]
    fn get(&self, name: &str) -> Option<&'a FnDef> {
        match self {
            Self::Linear(slice) => slice.iter().rev().find(|f| f.name == name),
            Self::Map(map) => map.get(name).copied(),
        }
    }
}

enum Flow {
    None,
    Break(Span),
    Continue(Span),
    Return(ScriptValue),
}

struct Evaluator<'a, 'b, H: ScriptHost> {
    functions: FnLookup<'a>,
    var_names: InlineStrStack<'a>,
    scratch: &'b mut EvalScratch,
    call_frame_base: usize,
    host: &'a mut H,
    fuel_limit: u32,
    fuel_remaining: u32,
    call_depth: usize,
    loop_depth: usize,
    rng_counter: u64,
}

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    fn new(
        program: &'a Program,
        host: &'a mut H,
        fuel_limit: u32,
        scratch: &'b mut EvalScratch,
    ) -> Self {
        scratch.scope_marks.push(0);
        Self {
            functions: FnLookup::new(&program.functions),
            var_names: InlineStrStack::new(),
            scratch,
            call_frame_base: 0,
            host,
            fuel_limit,
            fuel_remaining: fuel_limit,
            call_depth: 0,
            loop_depth: 0,
            rng_counter: 0,
        }
    }

    #[inline]
    fn fuel_used(&self) -> u32 {
        self.fuel_limit.saturating_sub(self.fuel_remaining)
    }

    #[inline]
    fn consume_fuel(&mut self, cost: u32, span: Option<Span>) -> Result<(), EvalError> {
        if self.fuel_remaining < cost {
            self.fuel_remaining = 0;
            return Err(EvalError::fuel_exhausted(span));
        }
        self.fuel_remaining -= cost;
        Ok(())
    }

    #[inline]
    fn checked_f64(value: f64, span: Option<Span>) -> Result<f64, EvalError> {
        if is_finite_wire_f64(value) {
            Ok(canonical_f64(value))
        } else {
            Err(EvalError::non_finite(
                "floating-point result is NaN, infinite, or exceeds wire bounds",
                span,
            ))
        }
    }

    #[inline]
    fn checked_i64(value: Option<i64>, span: Option<Span>) -> Result<i64, EvalError> {
        match value {
            Some(v) if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&v) => Ok(v),
            _ => Err(EvalError::int_overflow(span)),
        }
    }

    #[inline]
    fn push_scope(&mut self) {
        self.scratch.scope_marks.push(self.var_names.len());
    }

    #[inline]
    fn pop_scope(&mut self) {
        if let Some(mark) = self.scratch.scope_marks.pop() {
            self.var_names.truncate(mark);
            self.scratch.var_values.truncate(mark);
        }
    }

    #[inline]
    fn define_var(&mut self, name: &'a str, value: ScriptValue) {
        let block_base = self
            .scratch
            .scope_marks
            .last()
            .copied()
            .unwrap_or(self.call_frame_base);
        for idx in (block_base..self.var_names.len()).rev() {
            if self.var_names.get(idx) == name {
                self.scratch.var_values[idx] = value;
                return;
            }
        }
        self.var_names.push(name);
        self.scratch.var_values.push(value);
    }

    #[inline]
    fn assign_var(&mut self, name: &str, value: ScriptValue, span: Span) -> Result<(), EvalError> {
        for idx in (self.call_frame_base..self.var_names.len()).rev() {
            if self.var_names.get(idx) == name {
                self.scratch.var_values[idx] = value;
                return Ok(());
            }
        }
        Err(EvalError::new(
            "script_unknown_ident",
            format!("cannot assign to undeclared variable '{name}'"),
            Some(span),
        ))
    }

    #[inline]
    fn lookup_var(&self, name: &str, span: Span) -> Result<ScriptValue, EvalError> {
        for idx in (self.call_frame_base..self.var_names.len()).rev() {
            if self.var_names.get(idx) == name {
                return Ok(self.scratch.var_values[idx].clone());
            }
        }
        Err(EvalError::new(
            "script_unknown_ident",
            format!("unknown variable '{name}'"),
            Some(span),
        ))
    }
}

/// Evaluate a parsed [`Program`] with strict fuel budgeting against `host`, reusing
/// `scratch` storage for lexical scopes and call arguments.
///
/// Top-level statements execute in declaration order. If a script defines a zero-argument
/// `fn on_tick()` and has no top-level statements, `on_tick()` is invoked automatically.
/// On error, returns `(EvalError, fuel_used)` so the runtime can record exact fuel receipts.
pub fn evaluate_program_with_scratch<H: ScriptHost>(
    program: &Program,
    host: &mut H,
    fuel_limit: u32,
    scratch: &mut EvalScratch,
) -> Result<EvalOutcome, (EvalError, u32)> {
    scratch.clear();
    let mut eval = Evaluator::new(program, host, fuel_limit, scratch);
    let outcome = if program.statements.is_empty() {
        if let Some(on_tick) = eval.functions.get("on_tick") {
            if on_tick.params.is_empty() {
                let arg_base = eval.scratch.arg_stack.len();
                eval.call_user_fn(on_tick, arg_base, on_tick.span)
            } else {
                Ok(ScriptValue::Null)
            }
        } else {
            Ok(ScriptValue::Null)
        }
    } else {
        match eval.exec_stmts(&program.statements) {
            Ok(Flow::Return(val)) => Ok(val),
            Ok(Flow::None) => Ok(ScriptValue::Null),
            Ok(Flow::Break(s) | Flow::Continue(s)) => Err(EvalError::new(
                "script_control_flow",
                "break/continue outside loop",
                Some(s),
            )),
            Err(err) => Err(err),
        }
    };
    let fuel_used = eval.fuel_used();
    eval.scratch.clear();
    match outcome {
        Ok(value) => Ok(EvalOutcome { value, fuel_used }),
        Err(err) => Err((err, fuel_used)),
    }
}

/// Evaluate a parsed [`Program`] with strict fuel budgeting against `host`.
///
/// Top-level statements execute in declaration order. If a script defines a zero-argument
/// `fn on_tick()` and has no top-level statements, `on_tick()` is invoked automatically.
/// On error, returns `(EvalError, fuel_used)` so the runtime can record exact fuel receipts.
pub fn evaluate_program<H: ScriptHost>(
    program: &Program,
    host: &mut H,
    fuel_limit: u32,
) -> Result<EvalOutcome, (EvalError, u32)> {
    let mut scratch = EvalScratch::default();
    evaluate_program_with_scratch(program, host, fuel_limit, &mut scratch)
}
