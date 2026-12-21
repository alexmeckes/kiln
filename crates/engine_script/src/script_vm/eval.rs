//! Fuel-bounded, deterministic AST evaluator and `libm` math builtins for `engine.script@1`.
//!
//! Every statement, loop iteration, operator, and call consumes fuel so adversarial
//! or buggy scripts (including infinite `while true {}` loops) halt deterministically
//! with `"script_fuel_exhausted"`. All floating-point math routes through `libm` and
//! rejects NaN/Inf/out-of-wire-range values to guarantee 100% native == `wasm32` parity.

use super::parser::{BinOp, Expr, FnDef, Program, Span, Stmt, UnaryOp};
use super::{
    MAX_CALL_DEPTH, MAX_SAFE_INT, MAX_SCRIPT_STRING_BYTES, ScriptValue, canonical_f64,
    is_finite_wire_f64, is_valid_script_name,
};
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

    fn exec_block(&mut self, stmts: &'a [Stmt]) -> Result<Flow, EvalError> {
        self.push_scope();
        let outcome = self.exec_stmts(stmts);
        self.pop_scope();
        outcome
    }

    fn exec_stmts(&mut self, stmts: &'a [Stmt]) -> Result<Flow, EvalError> {
        for stmt in stmts {
            let flow = self.exec_stmt(stmt)?;
            if !matches!(flow, Flow::None) {
                return Ok(flow);
            }
        }
        Ok(Flow::None)
    }

    fn exec_stmt(&mut self, stmt: &'a Stmt) -> Result<Flow, EvalError> {
        match stmt {
            Stmt::Let { name, value, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(value)?;
                self.define_var(name.as_str(), val);
                Ok(Flow::None)
            }
            Stmt::Assign { name, value, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(value)?;
                self.assign_var(name, val, *span)?;
                Ok(Flow::None)
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let cond_val = self.eval_expr(cond)?;
                let truthy = cond_val.as_bool().ok_or_else(|| {
                    EvalError::type_error(
                        format!("'if' condition must be bool, got {}", cond_val.type_name()),
                        Some(cond.span()),
                    )
                })?;
                if truthy {
                    self.exec_block(then_branch)
                } else if let Some(else_stmts) = else_branch {
                    self.exec_block(else_stmts)
                } else {
                    Ok(Flow::None)
                }
            }
            Stmt::While { cond, body, span } => {
                self.consume_fuel(1, Some(*span))?;
                self.loop_depth += 1;
                let result = (|| {
                    loop {
                        self.consume_fuel(1, Some(*span))?;
                        let cond_val = self.eval_expr(cond)?;
                        let truthy = cond_val.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "'while' condition must be bool, got {}",
                                    cond_val.type_name()
                                ),
                                Some(cond.span()),
                            )
                        })?;
                        if !truthy {
                            break;
                        }
                        match self.exec_block(body)? {
                            Flow::None | Flow::Continue(_) => {}
                            Flow::Break(_) => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                    }
                    Ok(Flow::None)
                })();
                self.loop_depth -= 1;
                result
            }
            Stmt::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let start_val = self.eval_expr(start)?;
                let end_val = self.eval_expr(end)?;
                let start_i = start_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "'for' range start must be int, got {}",
                            start_val.type_name()
                        ),
                        Some(start.span()),
                    )
                })?;
                let end_i = end_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!("'for' range end must be int, got {}", end_val.type_name()),
                        Some(end.span()),
                    )
                })?;
                self.loop_depth += 1;
                let result = (|| {
                    let mut current = start_i;
                    loop {
                        let in_range = if *inclusive {
                            current <= end_i
                        } else {
                            current < end_i
                        };
                        if !in_range {
                            break;
                        }
                        self.consume_fuel(1, Some(*span))?;
                        self.push_scope();
                        self.define_var(var.as_str(), ScriptValue::Int(current));
                        let flow = self.exec_stmts(body);
                        self.pop_scope();
                        match flow? {
                            Flow::None | Flow::Continue(_) => {}
                            Flow::Break(_) => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                        if current == end_i {
                            break;
                        }
                        current = Self::checked_i64(current.checked_add(1), Some(*span))?;
                    }
                    Ok(Flow::None)
                })();
                self.loop_depth -= 1;
                result
            }
            Stmt::Break(span) => {
                self.consume_fuel(1, Some(*span))?;
                if self.loop_depth == 0 {
                    return Err(EvalError::new(
                        "script_control_flow",
                        "'break' used outside of a loop",
                        Some(*span),
                    ));
                }
                Ok(Flow::Break(*span))
            }
            Stmt::Continue(span) => {
                self.consume_fuel(1, Some(*span))?;
                if self.loop_depth == 0 {
                    return Err(EvalError::new(
                        "script_control_flow",
                        "'continue' used outside of a loop",
                        Some(*span),
                    ));
                }
                Ok(Flow::Continue(*span))
            }
            Stmt::Return(expr, span) => {
                self.consume_fuel(1, Some(*span))?;
                let val = match expr {
                    Some(e) => self.eval_expr(e)?,
                    None => ScriptValue::Null,
                };
                Ok(Flow::Return(val))
            }
            Stmt::Expr(expr, span) => {
                self.consume_fuel(1, Some(*span))?;
                self.eval_expr(expr)?;
                Ok(Flow::None)
            }
        }
    }

    fn eval_expr(&mut self, expr: &'a Expr) -> Result<ScriptValue, EvalError> {
        match expr {
            Expr::Null(_) => Ok(ScriptValue::Null),
            Expr::Bool(b, _) => Ok(ScriptValue::Bool(*b)),
            Expr::Int(i, _) => Ok(ScriptValue::Int(*i)),
            Expr::Float(f, _) => Ok(ScriptValue::Float(canonical_f64(*f))),
            Expr::Str(s, _) => Ok(ScriptValue::Str(s.clone())),
            Expr::Ident(name, span) => {
                self.consume_fuel(1, Some(*span))?;
                self.lookup_var(name, *span)
            }
            Expr::Unary { op, expr, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(expr)?;
                match op {
                    UnaryOp::Neg => match val {
                        ScriptValue::Int(i) => Ok(ScriptValue::Int(Self::checked_i64(
                            i.checked_neg(),
                            Some(*span),
                        )?)),
                        ScriptValue::Float(f) => {
                            Ok(ScriptValue::Float(Self::checked_f64(-f, Some(*span))?))
                        }
                        ScriptValue::Vec2([x, y]) => Ok(ScriptValue::Vec2([
                            Self::checked_f64(-x, Some(*span))?,
                            Self::checked_f64(-y, Some(*span))?,
                        ])),
                        ScriptValue::Vec3([x, y, z]) => Ok(ScriptValue::Vec3([
                            Self::checked_f64(-x, Some(*span))?,
                            Self::checked_f64(-y, Some(*span))?,
                            Self::checked_f64(-z, Some(*span))?,
                        ])),
                        other => Err(EvalError::type_error(
                            format!("cannot negate value of type {}", other.type_name()),
                            Some(*span),
                        )),
                    },
                    UnaryOp::Not => match val {
                        ScriptValue::Bool(b) => Ok(ScriptValue::Bool(!b)),
                        other => Err(EvalError::type_error(
                            format!("operator '!' requires bool, got {}", other.type_name()),
                            Some(*span),
                        )),
                    },
                }
            }
            Expr::Binary {
                op,
                left,
                right,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                match op {
                    BinOp::And => {
                        let lhs = self.eval_expr(left)?;
                        let lhs_b = lhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '&&' requires bool, got {}", lhs.type_name()),
                                Some(left.span()),
                            )
                        })?;
                        if !lhs_b {
                            return Ok(ScriptValue::Bool(false));
                        }
                        let rhs = self.eval_expr(right)?;
                        let rhs_b = rhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '&&' requires bool, got {}", rhs.type_name()),
                                Some(right.span()),
                            )
                        })?;
                        Ok(ScriptValue::Bool(rhs_b))
                    }
                    BinOp::Or => {
                        let lhs = self.eval_expr(left)?;
                        let lhs_b = lhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '||' requires bool, got {}", lhs.type_name()),
                                Some(left.span()),
                            )
                        })?;
                        if lhs_b {
                            return Ok(ScriptValue::Bool(true));
                        }
                        let rhs = self.eval_expr(right)?;
                        let rhs_b = rhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '||' requires bool, got {}", rhs.type_name()),
                                Some(right.span()),
                            )
                        })?;
                        Ok(ScriptValue::Bool(rhs_b))
                    }
                    _ => {
                        let lhs = self.eval_expr(left)?;
                        let rhs = self.eval_expr(right)?;
                        self.eval_binary(*op, lhs, rhs, *span)
                    }
                }
            }
            Expr::Field {
                target,
                field,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(target)?;
                match (&val, field.as_str()) {
                    (ScriptValue::Vec2([x, _]), "x") => Ok(ScriptValue::Float(*x)),
                    (ScriptValue::Vec2([_, y]), "y") => Ok(ScriptValue::Float(*y)),
                    (ScriptValue::Vec3([x, _, _]), "x") => Ok(ScriptValue::Float(*x)),
                    (ScriptValue::Vec3([_, y, _]), "y") => Ok(ScriptValue::Float(*y)),
                    (ScriptValue::Vec3([_, _, z]), "z") => Ok(ScriptValue::Float(*z)),
                    _ => Err(EvalError::type_error(
                        format!("value of type {} has no field '.{field}'", val.type_name()),
                        Some(*span),
                    )),
                }
            }
            Expr::Call { callee, args, span } => {
                self.consume_fuel(1, Some(*span))?;
                let arg_base = self.scratch.arg_stack.len();
                for arg in args {
                    let val = match self.eval_expr(arg) {
                        Ok(v) => v,
                        Err(err) => {
                            self.scratch.arg_stack.truncate(arg_base);
                            return Err(err);
                        }
                    };
                    self.scratch.arg_stack.push(val);
                }
                let res = self.eval_call(callee, arg_base, *span);
                self.scratch.arg_stack.truncate(arg_base);
                res
            }
        }
    }

    fn eval_binary(
        &self,
        op: BinOp,
        lhs: ScriptValue,
        rhs: ScriptValue,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        match op {
            BinOp::Eq => Ok(ScriptValue::Bool(values_equal(&lhs, &rhs))),
            BinOp::Ne => Ok(ScriptValue::Bool(!values_equal(&lhs, &rhs))),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ord = compare_values(&lhs, &rhs, span)?;
                let matched = match op {
                    BinOp::Lt => ord.is_lt(),
                    BinOp::Le => ord.is_le(),
                    BinOp::Gt => ord.is_gt(),
                    BinOp::Ge => ord.is_ge(),
                    _ => unreachable!(),
                };
                Ok(ScriptValue::Bool(matched))
            }
            BinOp::Add => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => Ok(ScriptValue::Int(
                    Self::checked_i64(a.checked_add(b), Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Float(b)) => {
                    Ok(ScriptValue::Float(Self::checked_f64(a + b, Some(span))?))
                }
                (ScriptValue::Int(a), ScriptValue::Float(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64((a as f64) + b, Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Int(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64(a + (b as f64), Some(span))?,
                )),
                (ScriptValue::Str(mut a), ScriptValue::Str(b)) => {
                    if a.len() + b.len() > MAX_SCRIPT_STRING_BYTES {
                        return Err(EvalError::host_error(
                            format!("string concatenation exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                            Some(span),
                        ));
                    }
                    a.push_str(&b);
                    Ok(ScriptValue::Str(a))
                }
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax + bx, Some(span))?,
                        Self::checked_f64(ay + by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax + bx, Some(span))?,
                        Self::checked_f64(ay + by, Some(span))?,
                        Self::checked_f64(az + bz, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot add {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Sub => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => Ok(ScriptValue::Int(
                    Self::checked_i64(a.checked_sub(b), Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Float(b)) => {
                    Ok(ScriptValue::Float(Self::checked_f64(a - b, Some(span))?))
                }
                (ScriptValue::Int(a), ScriptValue::Float(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64((a as f64) - b, Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Int(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64(a - (b as f64), Some(span))?,
                )),
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax - bx, Some(span))?,
                        Self::checked_f64(ay - by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax - bx, Some(span))?,
                        Self::checked_f64(ay - by, Some(span))?,
                        Self::checked_f64(az - bz, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot subtract {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Mul => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => Ok(ScriptValue::Int(
                    Self::checked_i64(a.checked_mul(b), Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Float(b)) => {
                    Ok(ScriptValue::Float(Self::checked_f64(a * b, Some(span))?))
                }
                (ScriptValue::Int(a), ScriptValue::Float(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64((a as f64) * b, Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Int(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64(a * (b as f64), Some(span))?,
                )),
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax * bx, Some(span))?,
                        Self::checked_f64(ay * by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec2([ax, ay]), scalar) | (scalar, ScriptValue::Vec2([ax, ay]))
                    if scalar.as_f64().is_some() =>
                {
                    let s = scalar.as_f64().unwrap();
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax * s, Some(span))?,
                        Self::checked_f64(ay * s, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax * bx, Some(span))?,
                        Self::checked_f64(ay * by, Some(span))?,
                        Self::checked_f64(az * bz, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), scalar)
                | (scalar, ScriptValue::Vec3([ax, ay, az]))
                    if scalar.as_f64().is_some() =>
                {
                    let s = scalar.as_f64().unwrap();
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax * s, Some(span))?,
                        Self::checked_f64(ay * s, Some(span))?,
                        Self::checked_f64(az * s, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot multiply {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Div => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                    if b == 0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Int(Self::checked_i64(
                        a.checked_div(b),
                        Some(span),
                    )?))
                }
                (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                    let denom = b.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Float(Self::checked_f64(
                        a.as_f64().unwrap() / denom,
                        Some(span),
                    )?))
                }
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    if bx == 0.0 || by == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax / bx, Some(span))?,
                        Self::checked_f64(ay / by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec2([ax, ay]), scalar) if scalar.as_f64().is_some() => {
                    let denom = scalar.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax / denom, Some(span))?,
                        Self::checked_f64(ay / denom, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    if bx == 0.0 || by == 0.0 || bz == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax / bx, Some(span))?,
                        Self::checked_f64(ay / by, Some(span))?,
                        Self::checked_f64(az / bz, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), scalar) if scalar.as_f64().is_some() => {
                    let denom = scalar.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax / denom, Some(span))?,
                        Self::checked_f64(ay / denom, Some(span))?,
                        Self::checked_f64(az / denom, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot divide {} by {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Rem => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                    if b == 0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Int(Self::checked_i64(
                        a.checked_rem(b),
                        Some(span),
                    )?))
                }
                (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                    let denom = b.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Float(Self::checked_f64(
                        libm::fmod(a.as_f64().unwrap(), denom),
                        Some(span),
                    )?))
                }
                (a, b) => Err(EvalError::type_error(
                    format!(
                        "cannot compute remainder of {} and {}",
                        a.type_name(),
                        b.type_name()
                    ),
                    Some(span),
                )),
            },
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    fn eval_call(
        &mut self,
        callee: &str,
        arg_base: usize,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        if let Some(func) = self.functions.get(callee) {
            return self.call_user_fn(func, arg_base, span);
        }
        self.call_builtin(callee, arg_base, span)
    }

    fn call_user_fn(
        &mut self,
        func: &'a FnDef,
        arg_base: usize,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        let arg_count = self.scratch.arg_stack.len() - arg_base;
        if arg_count != func.params.len() {
            return Err(EvalError::arity_error(
                &func.name,
                &func.params.len().to_string(),
                arg_count,
                Some(span),
            ));
        }
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(EvalError::call_depth(Some(span)));
        }
        let saved_call_frame_base = self.call_frame_base;
        let saved_scope_marks_len = self.scratch.scope_marks.len();
        let saved_vars_len = self.var_names.len();
        let saved_loop_depth = self.loop_depth;

        self.call_depth += 1;
        self.loop_depth = 0;
        self.call_frame_base = saved_vars_len;
        self.scratch.scope_marks.push(saved_vars_len);

        for (i, param) in func.params.iter().enumerate() {
            let val =
                std::mem::replace(&mut self.scratch.arg_stack[arg_base + i], ScriptValue::Null);
            self.define_var(param.as_str(), val);
        }
        self.scratch.arg_stack.truncate(arg_base);

        let outcome = self.exec_stmts(&func.body);

        self.var_names.truncate(saved_vars_len);
        self.scratch.var_values.truncate(saved_vars_len);
        self.scratch.scope_marks.truncate(saved_scope_marks_len);
        self.call_frame_base = saved_call_frame_base;
        self.loop_depth = saved_loop_depth;
        self.call_depth -= 1;

        match outcome? {
            Flow::Return(val) => Ok(val),
            Flow::None => Ok(ScriptValue::Null),
            Flow::Break(s) | Flow::Continue(s) => Err(EvalError::new(
                "script_control_flow",
                "break/continue escaped loop",
                Some(s),
            )),
        }
    }

    fn call_builtin(
        &mut self,
        name: &str,
        arg_base: usize,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        let args = &self.scratch.arg_stack[arg_base..];
        match name {
            // --- Deterministic libm Math Builtins ---
            "sin" => {
                let x = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::sin(x),
                    Some(span),
                )?))
            }
            "cos" => {
                let x = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::cos(x),
                    Some(span),
                )?))
            }
            "tan" => {
                let x = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::tan(x),
                    Some(span),
                )?))
            }
            "atan2" => {
                let (y, x) = expect_2_nums(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::atan2(y, x),
                    Some(span),
                )?))
            }
            "sqrt" => {
                let x = expect_1_num(name, args, span)?;
                if x < 0.0 {
                    return Err(EvalError::non_finite(
                        "sqrt argument must be non-negative",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::sqrt(x),
                    Some(span),
                )?))
            }
            "abs" => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    ScriptValue::Int(i) => Ok(ScriptValue::Int(Self::checked_i64(
                        i.checked_abs(),
                        Some(span),
                    )?)),
                    ScriptValue::Float(f) => Ok(ScriptValue::Float(Self::checked_f64(
                        libm::fabs(f),
                        Some(span),
                    )?)),
                    ref other => Err(EvalError::type_error(
                        format!("abs() requires int or float, got {}", other.type_name()),
                        Some(span),
                    )),
                }
            }
            "min" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                        Ok(ScriptValue::Int((*a).min(*b)))
                    }
                    (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                        let af = a.as_f64().unwrap();
                        let bf = b.as_f64().unwrap();
                        Ok(ScriptValue::Float(canonical_f64(if af <= bf {
                            af
                        } else {
                            bf
                        })))
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "min() requires numbers, got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "max" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                        Ok(ScriptValue::Int((*a).max(*b)))
                    }
                    (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                        let af = a.as_f64().unwrap();
                        let bf = b.as_f64().unwrap();
                        Ok(ScriptValue::Float(canonical_f64(if af >= bf {
                            af
                        } else {
                            bf
                        })))
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "max() requires numbers, got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "clamp" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                match (&args[0], &args[1], &args[2]) {
                    (ScriptValue::Int(x), ScriptValue::Int(lo), ScriptValue::Int(hi)) => {
                        if lo > hi {
                            return Err(EvalError::type_error(
                                "clamp() requires min <= max",
                                Some(span),
                            ));
                        }
                        Ok(ScriptValue::Int((*x).clamp(*lo, *hi)))
                    }
                    (x, lo, hi)
                        if x.as_f64().is_some()
                            && lo.as_f64().is_some()
                            && hi.as_f64().is_some() =>
                    {
                        let xv = x.as_f64().unwrap();
                        let lov = lo.as_f64().unwrap();
                        let hiv = hi.as_f64().unwrap();
                        if lov > hiv {
                            return Err(EvalError::type_error(
                                "clamp() requires min <= max",
                                Some(span),
                            ));
                        }
                        Ok(ScriptValue::Float(canonical_f64(xv.clamp(lov, hiv))))
                    }
                    _ => Err(EvalError::type_error(
                        "clamp() requires 3 numeric arguments",
                        Some(span),
                    )),
                }
            }
            "lerp" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let t = args[2].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "lerp() third argument t must be numeric, got {}",
                            args[2].type_name()
                        ),
                        Some(span),
                    )
                })?;
                match (&args[0], &args[1]) {
                    (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                        let af = a.as_f64().unwrap();
                        let bf = b.as_f64().unwrap();
                        Ok(ScriptValue::Float(Self::checked_f64(
                            af + (bf - af) * t,
                            Some(span),
                        )?))
                    }
                    (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                        Ok(ScriptValue::Vec2([
                            Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                            Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                        ]))
                    }
                    (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                        Ok(ScriptValue::Vec3([
                            Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                            Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                            Self::checked_f64(az + (bz - az) * t, Some(span))?,
                        ]))
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "lerp() requires matching numeric, vec2, or vec3 operands, got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "lerp_vec2" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let ScriptValue::Vec2([ax, ay]) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "lerp_vec2() arg 1 must be vec2, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let ScriptValue::Vec2([bx, by]) = args[1] else {
                    return Err(EvalError::type_error(
                        format!(
                            "lerp_vec2() arg 2 must be vec2, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    ));
                };
                let t = args[2].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "lerp_vec2() third argument t must be numeric, got {}",
                            args[2].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "lerp_vec2() interpolation factor t must be finite",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Vec2([
                    Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                    Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                ]))
            }
            "lerp_vec3" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let ScriptValue::Vec3([ax, ay, az]) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "lerp_vec3() arg 1 must be vec3, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let ScriptValue::Vec3([bx, by, bz]) = args[1] else {
                    return Err(EvalError::type_error(
                        format!(
                            "lerp_vec3() arg 2 must be vec3, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    ));
                };
                let t = args[2].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "lerp_vec3() third argument t must be numeric, got {}",
                            args[2].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "lerp_vec3() interpolation factor t must be finite",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Vec3([
                    Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                    Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                    Self::checked_f64(az + (bz - az) * t, Some(span))?,
                ]))
            }
            "smoothstep" => {
                let (edge0, edge1, x) = expect_3_nums(name, args, span)?;
                let value = if edge0 == edge1 {
                    if x < edge0 { 0.0 } else { 1.0 }
                } else {
                    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                };
                Ok(ScriptValue::Float(Self::checked_f64(value, Some(span))?))
            }
            "ease_in" => {
                let t = expect_1_num(name, args, span)?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "ease_in() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let u = t.clamp(0.0, 1.0);
                Ok(ScriptValue::Float(Self::checked_f64(u * u, Some(span))?))
            }
            "ease_out" => {
                let t = expect_1_num(name, args, span)?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "ease_out() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let u = t.clamp(0.0, 1.0);
                let inv = 1.0 - u;
                Ok(ScriptValue::Float(Self::checked_f64(
                    1.0 - inv * inv,
                    Some(span),
                )?))
            }
            "ease_in_out" => {
                let t = expect_1_num(name, args, span)?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "ease_in_out() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let u = t.clamp(0.0, 1.0);
                let value = if u < 0.5 {
                    4.0 * u * u * u
                } else {
                    let k = -2.0 * u + 2.0;
                    1.0 - (k * k * k) * 0.5
                };
                Ok(ScriptValue::Float(Self::checked_f64(value, Some(span))?))
            }
            "sign" => {
                let x = expect_1_num(name, args, span)?;
                if !x.is_finite() {
                    return Err(EvalError::non_finite(
                        "sign() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let value = if x < 0.0 {
                    -1.0
                } else if x > 0.0 {
                    1.0
                } else {
                    0.0
                };
                Ok(ScriptValue::Float(Self::checked_f64(value, Some(span))?))
            }
            "wrap" => {
                let (x, lo, hi) = expect_3_nums(name, args, span)?;
                if !x.is_finite() || !lo.is_finite() || !hi.is_finite() {
                    return Err(EvalError::non_finite(
                        "wrap() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if lo >= hi {
                    return Err(EvalError::type_error("wrap() requires lo < hi", Some(span)));
                }
                let span_len = hi - lo;
                if !span_len.is_finite() || span_len <= 0.0 {
                    return Err(EvalError::non_finite(
                        "wrap() range span overflowed finite f64",
                        Some(span),
                    ));
                }
                let quotient = (x - lo) / span_len;
                if !quotient.is_finite() {
                    return Err(EvalError::non_finite(
                        "wrap() quotient overflowed finite f64",
                        Some(span),
                    ));
                }
                let mut r = x - libm::floor(quotient) * span_len;
                if !r.is_finite() {
                    return Err(EvalError::non_finite(
                        "wrap() produced non-finite result",
                        Some(span),
                    ));
                }
                if r >= hi || r < lo {
                    r = lo;
                }
                Ok(ScriptValue::Float(Self::checked_f64(r, Some(span))?))
            }
            "move_toward_angle" => {
                let (current, target, max_delta) = expect_3_nums(name, args, span)?;
                if !current.is_finite() || !target.is_finite() || !max_delta.is_finite() {
                    return Err(EvalError::non_finite(
                        "move_toward_angle() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if max_delta < 0.0 {
                    return Err(EvalError::type_error(
                        "move_toward_angle() requires max_delta >= 0",
                        Some(span),
                    ));
                }
                let diff = shortest_angle_delta(current, target, name, span)?;
                let next = if libm::fabs(diff) <= max_delta {
                    current + diff
                } else {
                    current + libm::copysign(max_delta, diff)
                };
                Ok(ScriptValue::Float(Self::checked_f64(next, Some(span))?))
            }
            "inverse_lerp" => {
                let (a, b, x) = expect_3_nums(name, args, span)?;
                if !a.is_finite() || !b.is_finite() || !x.is_finite() {
                    return Err(EvalError::non_finite(
                        "inverse_lerp() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if a == b {
                    return Err(EvalError::type_error(
                        "inverse_lerp() requires a != b",
                        Some(span),
                    ));
                }
                let span_len = b - a;
                if !span_len.is_finite() || span_len == 0.0 {
                    return Err(EvalError::non_finite(
                        "inverse_lerp() range span overflowed finite f64",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Float(Self::checked_f64(
                    (x - a) / span_len,
                    Some(span),
                )?))
            }
            "remap" => {
                let (x, in_lo, in_hi, out_lo, out_hi) = expect_5_nums(name, args, span)?;
                if !x.is_finite()
                    || !in_lo.is_finite()
                    || !in_hi.is_finite()
                    || !out_lo.is_finite()
                    || !out_hi.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "remap() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if in_lo == in_hi {
                    return Err(EvalError::type_error(
                        "remap() requires in_lo != in_hi",
                        Some(span),
                    ));
                }
                let in_span = in_hi - in_lo;
                let out_span = out_hi - out_lo;
                if !in_span.is_finite() || in_span == 0.0 || !out_span.is_finite() {
                    return Err(EvalError::non_finite(
                        "remap() range span overflowed finite f64",
                        Some(span),
                    ));
                }
                let t = (x - in_lo) / in_span;
                let result = out_lo + t * out_span;
                Ok(ScriptValue::Float(Self::checked_f64(result, Some(span))?))
            }
            "damp" => {
                let (current, target, rate, dt) = expect_4_nums(name, args, span)?;
                if !current.is_finite()
                    || !target.is_finite()
                    || !rate.is_finite()
                    || !dt.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "damp() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if rate < 0.0 || dt < 0.0 {
                    return Err(EvalError::type_error(
                        "damp() requires rate >= 0 and dt >= 0",
                        Some(span),
                    ));
                }
                if rate == 0.0 || dt == 0.0 {
                    return Ok(ScriptValue::Float(Self::checked_f64(current, Some(span))?));
                }
                let exponent = -rate * dt;
                let next = if !exponent.is_finite() || exponent <= -700.0 {
                    target
                } else {
                    let factor = 1.0 - libm::exp(exponent);
                    current + (target - current) * factor
                };
                Ok(ScriptValue::Float(Self::checked_f64(next, Some(span))?))
            }
            "lerp_angle" => {
                let (a, b, t) = expect_3_nums(name, args, span)?;
                if !a.is_finite() || !b.is_finite() || !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "lerp_angle() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                let diff = shortest_angle_delta(a, b, name, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    a + diff * t,
                    Some(span),
                )?))
            }
            "ping_pong" => {
                let (t, length) = expect_2_nums(name, args, span)?;
                if !t.is_finite() || !length.is_finite() {
                    return Err(EvalError::non_finite(
                        "ping_pong() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if length <= 0.0 {
                    return Err(EvalError::type_error(
                        "ping_pong() requires length > 0",
                        Some(span),
                    ));
                }
                let period = 2.0 * length;
                if !period.is_finite() || period <= 0.0 {
                    return Err(EvalError::non_finite(
                        "ping_pong() period overflowed finite f64",
                        Some(span),
                    ));
                }
                let quotient = t / period;
                if !quotient.is_finite() {
                    return Err(EvalError::non_finite(
                        "ping_pong() quotient overflowed finite f64",
                        Some(span),
                    ));
                }
                let m = t - libm::floor(quotient) * period;
                if !m.is_finite() {
                    return Err(EvalError::non_finite(
                        "ping_pong() produced non-finite intermediate",
                        Some(span),
                    ));
                }
                let value = (length - libm::fabs(m - length)).clamp(0.0, length);
                Ok(ScriptValue::Float(Self::checked_f64(value, Some(span))?))
            }
            "fract" => {
                let x = expect_1_num(name, args, span)?;
                if !x.is_finite() {
                    return Err(EvalError::non_finite(
                        "fract() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let mut r = x - libm::floor(x);
                if r >= 1.0 || r < 0.0 {
                    r = 0.0;
                }
                Ok(ScriptValue::Float(Self::checked_f64(r, Some(span))?))
            }
            "move_toward_vec2" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let ScriptValue::Vec2([cx, cy]) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "move_toward_vec2() current must be vec2, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let ScriptValue::Vec2([tx, ty]) = args[1] else {
                    return Err(EvalError::type_error(
                        format!(
                            "move_toward_vec2() target must be vec2, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    ));
                };
                let max_delta = args[2].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "move_toward_vec2() max_delta must be numeric, got {}",
                            args[2].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !max_delta.is_finite() || max_delta < 0.0 {
                    return Err(EvalError::type_error(
                        "move_toward_vec2() requires finite max_delta >= 0",
                        Some(span),
                    ));
                }
                let dx = tx - cx;
                let dy = ty - cy;
                let dist = libm::sqrt(dx * dx + dy * dy);
                if !dist.is_finite() {
                    return Err(EvalError::non_finite(
                        "move_toward_vec2() produced non-finite distance",
                        Some(span),
                    ));
                }
                if dist == 0.0 || dist <= max_delta {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(tx, Some(span))?,
                        Self::checked_f64(ty, Some(span))?,
                    ]))
                } else if max_delta == 0.0 {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(cx, Some(span))?,
                        Self::checked_f64(cy, Some(span))?,
                    ]))
                } else {
                    let scale = max_delta / dist;
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(cx + dx * scale, Some(span))?,
                        Self::checked_f64(cy + dy * scale, Some(span))?,
                    ]))
                }
            }
            "move_toward_vec3" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let ScriptValue::Vec3([cx, cy, cz]) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "move_toward_vec3() current must be vec3, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let ScriptValue::Vec3([tx, ty, tz]) = args[1] else {
                    return Err(EvalError::type_error(
                        format!(
                            "move_toward_vec3() target must be vec3, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    ));
                };
                let max_delta = args[2].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "move_toward_vec3() max_delta must be numeric, got {}",
                            args[2].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !max_delta.is_finite() || max_delta < 0.0 {
                    return Err(EvalError::type_error(
                        "move_toward_vec3() requires finite max_delta >= 0",
                        Some(span),
                    ));
                }
                let dx = tx - cx;
                let dy = ty - cy;
                let dz = tz - cz;
                let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                if !dist.is_finite() {
                    return Err(EvalError::non_finite(
                        "move_toward_vec3() produced non-finite distance",
                        Some(span),
                    ));
                }
                if dist == 0.0 || dist <= max_delta {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(tx, Some(span))?,
                        Self::checked_f64(ty, Some(span))?,
                        Self::checked_f64(tz, Some(span))?,
                    ]))
                } else if max_delta == 0.0 {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(cx, Some(span))?,
                        Self::checked_f64(cy, Some(span))?,
                        Self::checked_f64(cz, Some(span))?,
                    ]))
                } else {
                    let scale = max_delta / dist;
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(cx + dx * scale, Some(span))?,
                        Self::checked_f64(cy + dy * scale, Some(span))?,
                        Self::checked_f64(cz + dz * scale, Some(span))?,
                    ]))
                }
            }
            "move_toward" => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let max_delta = args[2].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "move_toward() max_delta must be numeric, got {}",
                            args[2].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !max_delta.is_finite() || max_delta < 0.0 {
                    return Err(EvalError::type_error(
                        "move_toward() requires finite max_delta >= 0",
                        Some(span),
                    ));
                }
                match (&args[0], &args[1]) {
                    (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                        let cur = a.as_f64().unwrap();
                        let tgt = b.as_f64().unwrap();
                        let diff = tgt - cur;
                        let next = if libm::fabs(diff) <= max_delta {
                            tgt
                        } else {
                            cur + libm::copysign(max_delta, diff)
                        };
                        Ok(ScriptValue::Float(Self::checked_f64(next, Some(span))?))
                    }
                    (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                        let dx = bx - ax;
                        let dy = by - ay;
                        let dist = libm::sqrt(dx * dx + dy * dy);
                        if dist <= max_delta || dist == 0.0 {
                            Ok(ScriptValue::Vec2([
                                Self::checked_f64(*bx, Some(span))?,
                                Self::checked_f64(*by, Some(span))?,
                            ]))
                        } else {
                            let scale = max_delta / dist;
                            Ok(ScriptValue::Vec2([
                                Self::checked_f64(ax + dx * scale, Some(span))?,
                                Self::checked_f64(ay + dy * scale, Some(span))?,
                            ]))
                        }
                    }
                    (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                        let dx = bx - ax;
                        let dy = by - ay;
                        let dz = bz - az;
                        let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                        if dist <= max_delta || dist == 0.0 {
                            Ok(ScriptValue::Vec3([
                                Self::checked_f64(*bx, Some(span))?,
                                Self::checked_f64(*by, Some(span))?,
                                Self::checked_f64(*bz, Some(span))?,
                            ]))
                        } else {
                            let scale = max_delta / dist;
                            Ok(ScriptValue::Vec3([
                                Self::checked_f64(ax + dx * scale, Some(span))?,
                                Self::checked_f64(ay + dy * scale, Some(span))?,
                                Self::checked_f64(az + dz * scale, Some(span))?,
                            ]))
                        }
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "move_toward() requires matching numeric, vec2, or vec3 operands, got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "floor" => {
                let x = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::floor(x),
                    Some(span),
                )?))
            }
            "ceil" => {
                let x = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::ceil(x),
                    Some(span),
                )?))
            }
            "round" => {
                let x = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::round(x),
                    Some(span),
                )?))
            }
            "vec2" => {
                let (x, y) = expect_2_nums(name, args, span)?;
                Ok(ScriptValue::Vec2([
                    Self::checked_f64(x, Some(span))?,
                    Self::checked_f64(y, Some(span))?,
                ]))
            }
            "vec3" => {
                let (x, y, z) = expect_3_nums(name, args, span)?;
                Ok(ScriptValue::Vec3([
                    Self::checked_f64(x, Some(span))?,
                    Self::checked_f64(y, Some(span))?,
                    Self::checked_f64(z, Some(span))?,
                ]))
            }
            "len" => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    ScriptValue::Vec2([x, y]) => Ok(ScriptValue::Float(Self::checked_f64(
                        libm::sqrt(x * x + y * y),
                        Some(span),
                    )?)),
                    ScriptValue::Vec3([x, y, z]) => Ok(ScriptValue::Float(Self::checked_f64(
                        libm::sqrt(x * x + y * y + z * z),
                        Some(span),
                    )?)),
                    ref other => Err(EvalError::type_error(
                        format!("len() requires vec2 or vec3, got {}", other.type_name()),
                        Some(span),
                    )),
                }
            }
            "dot" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => Ok(
                        ScriptValue::Float(Self::checked_f64(ax * bx + ay * by, Some(span))?),
                    ),
                    (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                        Ok(ScriptValue::Float(Self::checked_f64(
                            ax * bx + ay * by + az * bz,
                            Some(span),
                        )?))
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "dot() requires matching vec2 or vec3 arguments, got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "normalize" => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    ScriptValue::Vec2([x, y]) => {
                        let mag = libm::sqrt(x * x + y * y);
                        if !mag.is_finite() || mag < 1e-6 {
                            Ok(ScriptValue::Vec2([0.0, 0.0]))
                        } else {
                            Ok(ScriptValue::Vec2([
                                Self::checked_f64(x / mag, Some(span))?,
                                Self::checked_f64(y / mag, Some(span))?,
                            ]))
                        }
                    }
                    ScriptValue::Vec3([x, y, z]) => {
                        let mag = libm::sqrt(x * x + y * y + z * z);
                        if !mag.is_finite() || mag < 1e-6 {
                            Ok(ScriptValue::Vec3([0.0, 0.0, 0.0]))
                        } else {
                            Ok(ScriptValue::Vec3([
                                Self::checked_f64(x / mag, Some(span))?,
                                Self::checked_f64(y / mag, Some(span))?,
                                Self::checked_f64(z / mag, Some(span))?,
                            ]))
                        }
                    }
                    ref other => Err(EvalError::type_error(
                        format!(
                            "normalize() requires vec2 or vec3, got {}",
                            other.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "distance_2d" => match args.len() {
                2 => match (&args[0], &args[1]) {
                    (ScriptValue::Vec2([ax, az]), ScriptValue::Vec2([bx, bz])) => {
                        Ok(ScriptValue::Float(Self::checked_f64(
                            libm::hypot(bx - ax, bz - az),
                            Some(span),
                        )?))
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "distance_2d() 2-arg form requires (vec2, vec2), got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                },
                4 => {
                    let (ax, az, bx) = expect_3_nums(name, &args[..3], span)?;
                    let bz = args[3].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "distance_2d() arg 4 must be numeric, got {}",
                                args[3].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    Ok(ScriptValue::Float(Self::checked_f64(
                        libm::hypot(bx - ax, bz - az),
                        Some(span),
                    )?))
                }
                got => Err(EvalError::arity_error(name, "2 or 4", got, Some(span))),
            },
            "deg_to_rad" => {
                let deg = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    deg * (std::f64::consts::PI / 180.0),
                    Some(span),
                )?))
            }
            "rad_to_deg" => {
                let rad = expect_1_num(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    rad * (180.0 / std::f64::consts::PI),
                    Some(span),
                )?))
            }

            // --- Engine Host Builtins ---
            "entity_id" => {
                expect_0(name, args, span)?;
                Ok(ScriptValue::Str(self.host.entity_id().to_owned()))
            }
            "tick" => {
                expect_0(name, args, span)?;
                let tick = i64::try_from(self.host.tick())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(ScriptValue::Int(tick))
            }
            "dt" => {
                expect_0(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    self.host.dt(),
                    Some(span),
                )?))
            }
            "get_pos" => {
                expect_0(name, args, span)?;
                let [x, y, z] = self.host.get_pos();
                Ok(ScriptValue::Vec3([
                    canonical_f64(x),
                    canonical_f64(y),
                    canonical_f64(z),
                ]))
            }
            "get_pos_x" | "get_pos_y" | "get_pos_z" => {
                let axis = match name {
                    "get_pos_x" => 0,
                    "get_pos_y" => 1,
                    _ => 2,
                };
                match args.len() {
                    0 => Ok(ScriptValue::Float(canonical_f64(self.host.get_pos()[axis]))),
                    1 => {
                        let id = args[0].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "{name}() entity_id must be str, got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        Ok(match self.host.get_entity_pos(id) {
                            Some(pos) => ScriptValue::Float(canonical_f64(pos[axis])),
                            None => ScriptValue::Null,
                        })
                    }
                    n => Err(EvalError::arity_error(name, "0 or 1", n, Some(span))),
                }
            }
            "set_pos" => {
                let pos = if args.len() == 2 {
                    let x = args[0].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_pos() x must be numeric, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let y = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_pos() y must be numeric, got {}", args[1].type_name()),
                            Some(span),
                        )
                    })?;
                    let cur = self.host.get_pos();
                    [x, y, cur[2]]
                } else {
                    expect_vec3_or_3_nums(name, args, span)?
                };
                self.host
                    .set_pos(pos)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "translate" | "move_by" => {
                let delta = if args.len() == 2 {
                    let dx = args[0].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("{name}() dx must be numeric, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let dy = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("{name}() dy must be numeric, got {}", args[1].type_name()),
                            Some(span),
                        )
                    })?;
                    [dx, dy, 0.0]
                } else {
                    expect_vec3_or_3_nums(name, args, span)?
                };
                self.host
                    .translate(delta)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "get_entity_pos" => {
                let id = expect_1_str(name, args, span)?;
                Ok(match self.host.get_entity_pos(id) {
                    Some([x, y, z]) => {
                        ScriptValue::Vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)])
                    }
                    None => ScriptValue::Null,
                })
            }
            "set_entity_pos" => {
                if args.len() != 2 && args.len() != 4 {
                    return Err(EvalError::arity_error(
                        name,
                        "2 or 4",
                        args.len(),
                        Some(span),
                    ));
                }
                let id = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "set_entity_pos() id must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let pos = expect_vec3_or_3_nums(name, &args[1..], span)?;
                let updated = self
                    .host
                    .set_entity_pos(id, pos)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(updated))
            }
            "distance" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                        let dx = bx - ax;
                        let dy = by - ay;
                        Ok(ScriptValue::Float(Self::checked_f64(
                            libm::sqrt(dx * dx + dy * dy),
                            Some(span),
                        )?))
                    }
                    (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                        let dx = bx - ax;
                        let dy = by - ay;
                        let dz = bz - az;
                        Ok(ScriptValue::Float(Self::checked_f64(
                            libm::sqrt(dx * dx + dy * dy + dz * dz),
                            Some(span),
                        )?))
                    }
                    (ScriptValue::Str(id_a), ScriptValue::Str(id_b)) => {
                        match (
                            self.host.get_entity_pos(id_a),
                            self.host.get_entity_pos(id_b),
                        ) {
                            (Some([ax, ay, az]), Some([bx, by, bz])) => {
                                let dx = bx - ax;
                                let dy = by - ay;
                                let dz = bz - az;
                                Ok(ScriptValue::Float(Self::checked_f64(
                                    libm::sqrt(dx * dx + dy * dy + dz * dz),
                                    Some(span),
                                )?))
                            }
                            _ => Ok(ScriptValue::Null),
                        }
                    }
                    (a, b) => Err(EvalError::type_error(
                        format!(
                            "distance() requires matching vec2, vec3, or entity id strings, got {} and {}",
                            a.type_name(),
                            b.type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "find_nearest_entity" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let prefix = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "find_nearest_entity() prefix must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let max_radius = args[1].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "find_nearest_entity() max_radius must be numeric, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !max_radius.is_finite() || max_radius < 0.0 {
                    return Err(EvalError::non_finite(
                        "find_nearest_entity() max_radius must be finite and >= 0",
                        Some(span),
                    ));
                }
                Ok(match self.host.find_nearest_entity(prefix, max_radius) {
                    Some(found) => ScriptValue::Str(found),
                    None => ScriptValue::Null,
                })
            }
            "entity_count" => {
                expect_0(name, args, span)?;
                let count = i64::try_from(self.host.entity_count())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(ScriptValue::Int(count))
            }
            "count_entities_in_radius" => {
                let (center, radius) = match args.len() {
                    2 => {
                        let ScriptValue::Vec3(pos) = args[0] else {
                            return Err(EvalError::type_error(
                                format!(
                                    "count_entities_in_radius() 2-arg form requires (vec3, radius), got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            ));
                        };
                        let r = args[1].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "count_entities_in_radius() radius must be numeric, got {}",
                                    args[1].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        (pos, r)
                    }
                    4 => {
                        let (x, y, z) = expect_3_nums(name, &args[..3], span)?;
                        let r = args[3].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "count_entities_in_radius() radius must be numeric, got {}",
                                    args[3].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        ([x, y, z], r)
                    }
                    got => {
                        return Err(EvalError::arity_error(name, "2 or 4", got, Some(span)));
                    }
                };
                if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0 {
                    return Err(EvalError::non_finite(
                        "count_entities_in_radius() requires finite center and radius >= 0",
                        Some(span),
                    ));
                }
                let count = i64::try_from(self.host.count_entities_in_radius(center, radius))
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(ScriptValue::Int(count))
            }
            "find_entity_in_radius" => {
                let (center, radius, index_val) = match args.len() {
                    3 => {
                        let ScriptValue::Vec3(pos) = args[0] else {
                            return Err(EvalError::type_error(
                                format!(
                                    "find_entity_in_radius() 3-arg form requires (vec3, radius, index), got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            ));
                        };
                        let r = args[1].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "find_entity_in_radius() radius must be numeric, got {}",
                                    args[1].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        (pos, r, &args[2])
                    }
                    5 => {
                        let (x, y, z) = expect_3_nums(name, &args[..3], span)?;
                        let r = args[3].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "find_entity_in_radius() radius must be numeric, got {}",
                                    args[3].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        ([x, y, z], r, &args[4])
                    }
                    got => {
                        return Err(EvalError::arity_error(name, "3 or 5", got, Some(span)));
                    }
                };
                if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0 {
                    return Err(EvalError::non_finite(
                        "find_entity_in_radius() requires finite center and radius >= 0",
                        Some(span),
                    ));
                }
                let index = index_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "find_entity_in_radius() index must be int, got {}",
                            index_val.type_name()
                        ),
                        Some(span),
                    )
                })?;
                if index < 0 {
                    return Ok(ScriptValue::Null);
                }
                let Ok(idx) = usize::try_from(index) else {
                    return Ok(ScriptValue::Null);
                };
                Ok(match self.host.find_entity_in_radius(center, radius, idx) {
                    Some(found) => ScriptValue::Str(found),
                    None => ScriptValue::Null,
                })
            }
            "find_entity_by_label" => {
                let label = expect_1_str(name, args, span)?;
                Ok(match self.host.find_entity_by_label(label) {
                    Some(found) => ScriptValue::Str(found),
                    None => ScriptValue::Null,
                })
            }
            "get_label" => {
                let id = expect_1_str(name, args, span)?;
                Ok(match self.host.get_label(id) {
                    Some(label) => ScriptValue::Str(label),
                    None => ScriptValue::Null,
                })
            }
            "get_parent" => {
                let id = expect_opt_1_str_or_self(name, args, self.host.entity_id(), span)?;
                Ok(match self.host.get_parent(id) {
                    Some(parent) => ScriptValue::Str(parent),
                    None => ScriptValue::Null,
                })
            }
            "get_children_count" => {
                let id = expect_opt_1_str_or_self(name, args, self.host.entity_id(), span)?;
                let count = i64::try_from(self.host.get_children_count(id))
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(ScriptValue::Int(count))
            }
            "has_component" => {
                let (entity_id, kind) = match args.len() {
                    1 => {
                        let kind = args[0].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "has_component() component kind must be str, got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        (self.host.entity_id(), kind)
                    }
                    2 => {
                        let id = args[0].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "has_component() entity_id must be str, got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        let kind = args[1].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "has_component() component kind must be str, got {}",
                                    args[1].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        (id, kind)
                    }
                    got => {
                        return Err(EvalError::arity_error(name, "1 or 2", got, Some(span)));
                    }
                };
                Ok(ScriptValue::Bool(self.host.has_component(entity_id, kind)))
            }
            "count_entities_with_component" => {
                let kind = expect_1_str(name, args, span)?;
                let count = i64::try_from(self.host.count_entities_with_component(kind))
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(ScriptValue::Int(count))
            }
            "find_nearest_with_component" => {
                if args.is_empty() || args.len() > 2 {
                    return Err(EvalError::arity_error(
                        name,
                        "1 or 2",
                        args.len(),
                        Some(span),
                    ));
                }
                let kind = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "find_nearest_with_component() component kind must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let max_dist = match args.get(1) {
                    None => None,
                    Some(val) => {
                        let d = val.as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "find_nearest_with_component() max_dist must be numeric, got {}",
                                    val.type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        if !d.is_finite() || d < 0.0 {
                            return Err(EvalError::type_error(
                                "find_nearest_with_component() requires finite max_dist >= 0",
                                Some(span),
                            ));
                        }
                        Some(d)
                    }
                };
                Ok(
                    match self.host.find_nearest_with_component(kind, max_dist) {
                        Some(found) => ScriptValue::Str(found),
                        None => ScriptValue::Null,
                    },
                )
            }
            "get_entity_rotation" => {
                let id = expect_1_str(name, args, span)?;
                match self.host.get_entity_rotation(id) {
                    Some(yaw) => Ok(ScriptValue::Float(Self::checked_f64(yaw, Some(span))?)),
                    None => Ok(ScriptValue::Null),
                }
            }
            "get_entity_scale" => {
                let id = expect_1_str(name, args, span)?;
                match self.host.get_entity_scale(id) {
                    Some([sx, sy, sz]) => Ok(ScriptValue::Vec3([
                        Self::checked_f64(sx, Some(span))?,
                        Self::checked_f64(sy, Some(span))?,
                        Self::checked_f64(sz, Some(span))?,
                    ])),
                    None => Ok(ScriptValue::Null),
                }
            }
            "is_active" => {
                let id = expect_opt_1_str_or_self(name, args, self.host.entity_id(), span)?;
                Ok(ScriptValue::Bool(self.host.is_active(id)))
            }
            "distance_to" => {
                let Some(cur) = self.host.get_entity_pos(self.host.entity_id()) else {
                    return Ok(ScriptValue::Float(-1.0));
                };
                let other = match args.len() {
                    1 => match &args[0] {
                        ScriptValue::Str(other_id) => {
                            let Some(pos) = self.host.get_entity_pos(other_id) else {
                                return Ok(ScriptValue::Float(-1.0));
                            };
                            pos
                        }
                        ScriptValue::Vec3(pos) => *pos,
                        other => {
                            return Err(EvalError::type_error(
                                format!(
                                    "distance_to() expected entity_id (str) or vec3, got {}",
                                    other.type_name()
                                ),
                                Some(span),
                            ));
                        }
                    },
                    3 => {
                        let (x, y, z) = expect_3_nums(name, args, span)?;
                        [x, y, z]
                    }
                    n => return Err(EvalError::arity_error(name, "1 or 3", n, Some(span))),
                };
                let dx = other[0] - cur[0];
                let dy = other[1] - cur[1];
                let dz = other[2] - cur[2];
                let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                Ok(ScriptValue::Float(Self::checked_f64(dist, Some(span))?))
            }
            "move_toward_entity" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let other_id = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "move_toward_entity() target entity_id must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let max_step = args[1].as_f64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "move_toward_entity() max_step must be numeric, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !max_step.is_finite() || max_step < 0.0 {
                    return Err(EvalError::type_error(
                        "move_toward_entity() max_step must be finite and >= 0.0",
                        Some(span),
                    ));
                }
                let Some(cur) = self.host.get_entity_pos(self.host.entity_id()) else {
                    return Ok(ScriptValue::Bool(false));
                };
                let Some(target) = self.host.get_entity_pos(other_id) else {
                    return Ok(ScriptValue::Bool(false));
                };
                let dx = target[0] - cur[0];
                let dy = target[1] - cur[1];
                let dz = target[2] - cur[2];
                let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                if !dist.is_finite() {
                    return Err(EvalError::non_finite(
                        "move_toward_entity() produced non-finite distance",
                        Some(span),
                    ));
                }
                const ARRIVE_EPS: f64 = 1e-5;
                if dist <= ARRIVE_EPS {
                    return Ok(ScriptValue::Bool(true));
                }
                if max_step == 0.0 {
                    return Ok(ScriptValue::Bool(false));
                }
                if dist <= max_step {
                    self.host
                        .set_pos(target)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    return Ok(ScriptValue::Bool(true));
                }
                let scale = max_step / dist;
                let next = [
                    Self::checked_f64(cur[0] + dx * scale, Some(span))?,
                    Self::checked_f64(cur[1] + dy * scale, Some(span))?,
                    Self::checked_f64(cur[2] + dz * scale, Some(span))?,
                ];
                self.host
                    .set_pos(next)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                let rdx = target[0] - next[0];
                let rdy = target[1] - next[1];
                let rdz = target[2] - next[2];
                let rem = libm::sqrt(rdx * rdx + rdy * rdy + rdz * rdz);
                Ok(ScriptValue::Bool(rem <= ARRIVE_EPS))
            }
            "get_rotation" => {
                expect_0(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    self.host.get_rotation(),
                    Some(span),
                )?))
            }
            "set_rotation" => {
                let yaw = expect_1_num(name, args, span)?;
                self.host
                    .set_rotation(yaw)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "set_rotation_euler" => {
                let [rx, ry, rz] = expect_vec3_or_3_nums(name, args, span)?;
                self.host
                    .set_rotation_euler(rx, ry, rz)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "look_at" => {
                let target = expect_vec3_or_3_nums(name, args, span)?;
                self.host
                    .look_at(target)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "get_scale" => {
                expect_0(name, args, span)?;
                let [sx, sy, sz] = self.host.get_scale();
                Ok(ScriptValue::Vec3([
                    canonical_f64(sx),
                    canonical_f64(sy),
                    canonical_f64(sz),
                ]))
            }
            "set_scale" => {
                let scale = expect_vec3_or_3_nums(name, args, span)?;
                self.host
                    .set_scale(scale)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "play_cue" => {
                let cue = expect_1_str(name, args, span)?;
                self.host
                    .play_cue(cue)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "rand_f32" => match args.len() {
                0 => Ok(ScriptValue::Float(Self::checked_f64(
                    self.host.next_rand_f32(),
                    Some(span),
                )?)),
                1 => {
                    let seed = args[0].as_i64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("rand_f32() seed must be int, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    Ok(ScriptValue::Float(deterministic_rand_f32(
                        seed as u64,
                        self.host.tick(),
                    )))
                }
                n => Err(EvalError::arity_error(name, "0 or 1", n, Some(span))),
            },
            "rand_range" => match args.len() {
                2 => {
                    let min = args[0].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() min must be numeric, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() max must be numeric, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if !min.is_finite() || !max.is_finite() || min > max {
                        return Err(EvalError::type_error(
                            "rand_range() requires finite min <= max",
                            Some(span),
                        ));
                    }
                    let t = self.host.next_rand_f32();
                    Ok(ScriptValue::Float(Self::checked_f64(
                        min + t * (max - min),
                        Some(span),
                    )?))
                }
                3 => {
                    let seed = args[0].as_i64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("rand_range() seed must be int, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let min = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() min must be numeric, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max = args[2].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() max must be numeric, got {}",
                                args[2].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if !min.is_finite() || !max.is_finite() || min > max {
                        return Err(EvalError::type_error(
                            "rand_range() requires finite min <= max",
                            Some(span),
                        ));
                    }
                    let t = deterministic_rand_f32(seed as u64, self.host.tick());
                    Ok(ScriptValue::Float(Self::checked_f64(
                        min + t * (max - min),
                        Some(span),
                    )?))
                }
                n => Err(EvalError::arity_error(name, "2 or 3", n, Some(span))),
            },
            "rand_int" => {
                let (seed_u64, min, max) = match args.len() {
                    2 => {
                        let min = args[0].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() min must be int, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let max = args[1].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() max must be int, got {}", args[1].type_name()),
                                Some(span),
                            )
                        })?;
                        let mut h = 0xcbf2_9ce4_8422_2325u64;
                        for &b in self.host.entity_id().as_bytes() {
                            h = (h ^ u64::from(b)).wrapping_mul(0x1000_0000_01b3);
                        }
                        self.rng_counter = self.rng_counter.wrapping_add(1);
                        let seed = h ^ self.rng_counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                        (seed, min, max)
                    }
                    3 => {
                        let seed = args[0].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() seed must be int, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let min = args[1].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() min must be int, got {}", args[1].type_name()),
                                Some(span),
                            )
                        })?;
                        let max = args[2].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() max must be int, got {}", args[2].type_name()),
                                Some(span),
                            )
                        })?;
                        (seed as u64, min, max)
                    }
                    got => {
                        return Err(EvalError::arity_error(name, "2 or 3", got, Some(span)));
                    }
                };
                if !(-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&min)
                    || !(-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&max)
                {
                    return Err(EvalError::int_overflow(Some(span)));
                }
                if min > max {
                    return Err(EvalError::type_error(
                        "rand_int() requires min <= max",
                        Some(span),
                    ));
                }
                if min == max {
                    return Ok(ScriptValue::Int(min));
                }
                let span_u64 = (i128::from(max) - i128::from(min)) as u64;
                let mix = splitmix64_mix(seed_u64, self.host.tick());
                let offset = mix % (span_u64 + 1);
                let rolled = (i128::from(min) + i128::from(offset)) as i64;
                Ok(ScriptValue::Int(rolled))
            }
            "vec_length" => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                let len = match args[0] {
                    ScriptValue::Vec2([x, y]) => libm::sqrt(x * x + y * y),
                    ScriptValue::Vec3([x, y, z]) => libm::sqrt(x * x + y * y + z * z),
                    _ => {
                        return Err(EvalError::type_error(
                            format!(
                                "vec_length() requires vec2 or vec3, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        ));
                    }
                };
                Ok(ScriptValue::Float(Self::checked_f64(len, Some(span))?))
            }
            "reflect" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (ScriptValue::Vec2([vx, vy]), ScriptValue::Vec2([nx, ny])) => {
                        let nlen = libm::sqrt(nx * nx + ny * ny);
                        if !nlen.is_finite() || nlen < 1e-6 {
                            return Ok(ScriptValue::Vec2([
                                Self::checked_f64(*vx, Some(span))?,
                                Self::checked_f64(*vy, Some(span))?,
                            ]));
                        }
                        let (ux, uy) = (nx / nlen, ny / nlen);
                        let d = vx * ux + vy * uy;
                        Ok(ScriptValue::Vec2([
                            Self::checked_f64(vx - 2.0 * d * ux, Some(span))?,
                            Self::checked_f64(vy - 2.0 * d * uy, Some(span))?,
                        ]))
                    }
                    (ScriptValue::Vec3([vx, vy, vz]), ScriptValue::Vec3([nx, ny, nz])) => {
                        let nlen = libm::sqrt(nx * nx + ny * ny + nz * nz);
                        if !nlen.is_finite() || nlen < 1e-6 {
                            return Ok(ScriptValue::Vec3([
                                Self::checked_f64(*vx, Some(span))?,
                                Self::checked_f64(*vy, Some(span))?,
                                Self::checked_f64(*vz, Some(span))?,
                            ]));
                        }
                        let (ux, uy, uz) = (nx / nlen, ny / nlen, nz / nlen);
                        let d = vx * ux + vy * uy + vz * uz;
                        Ok(ScriptValue::Vec3([
                            Self::checked_f64(vx - 2.0 * d * ux, Some(span))?,
                            Self::checked_f64(vy - 2.0 * d * uy, Some(span))?,
                            Self::checked_f64(vz - 2.0 * d * uz, Some(span))?,
                        ]))
                    }
                    _ => Err(EvalError::type_error(
                        format!(
                            "reflect() requires matching (vec2, vec2) or (vec3, vec3), got ({}, {})",
                            args[0].type_name(),
                            args[1].type_name()
                        ),
                        Some(span),
                    )),
                }
            }
            "angle_between" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let (dot, la, lb) = match (&args[0], &args[1]) {
                    (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => (
                        ax * bx + ay * by,
                        libm::sqrt(ax * ax + ay * ay),
                        libm::sqrt(bx * bx + by * by),
                    ),
                    (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => (
                        ax * bx + ay * by + az * bz,
                        libm::sqrt(ax * ax + ay * ay + az * az),
                        libm::sqrt(bx * bx + by * by + bz * bz),
                    ),
                    _ => {
                        return Err(EvalError::type_error(
                            format!(
                                "angle_between() requires matching (vec2, vec2) or (vec3, vec3), got ({}, {})",
                                args[0].type_name(),
                                args[1].type_name()
                            ),
                            Some(span),
                        ));
                    }
                };
                if !la.is_finite() || !lb.is_finite() || la < 1e-6 || lb < 1e-6 {
                    return Ok(ScriptValue::Float(0.0));
                }
                let cos_theta = (dot / (la * lb)).clamp(-1.0, 1.0);
                Ok(ScriptValue::Float(Self::checked_f64(
                    libm::acos(cos_theta),
                    Some(span),
                )?))
            }
            "angle_diff" => {
                let (a, b) = expect_2_nums(name, args, span)?;
                if !a.is_finite() || !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "angle_diff() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                let diff = shortest_angle_delta(a, b, name, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(diff, Some(span))?))
            }
            "point_in_rect" => {
                let [px, py, rx, ry, rw, rh] = expect_n_nums::<6>(name, args, span)?;
                if !px.is_finite()
                    || !py.is_finite()
                    || !rx.is_finite()
                    || !ry.is_finite()
                    || !rw.is_finite()
                    || !rh.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "point_in_rect() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if rw < 0.0 || rh < 0.0 {
                    return Err(EvalError::type_error(
                        "point_in_rect() requires rw >= 0 and rh >= 0",
                        Some(span),
                    ));
                }
                let rx_max = rx + rw;
                let ry_max = ry + rh;
                if !rx_max.is_finite() || !ry_max.is_finite() {
                    return Err(EvalError::non_finite(
                        "point_in_rect() bounds overflowed finite f64",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Bool(
                    px >= rx && px <= rx_max && py >= ry && py <= ry_max,
                ))
            }
            "point_in_circle" => {
                let [px, py, cx, cy, r] = expect_n_nums::<5>(name, args, span)?;
                if !px.is_finite()
                    || !py.is_finite()
                    || !cx.is_finite()
                    || !cy.is_finite()
                    || !r.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "point_in_circle() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if r < 0.0 {
                    return Err(EvalError::type_error(
                        "point_in_circle() requires r >= 0",
                        Some(span),
                    ));
                }
                let dx = px - cx;
                let dy = py - cy;
                let dist_sq = dx * dx + dy * dy;
                let r_sq = r * r;
                if !dist_sq.is_finite() || !r_sq.is_finite() {
                    return Err(EvalError::non_finite(
                        "point_in_circle() squared distance overflowed finite f64",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Bool(dist_sq <= r_sq))
            }
            "circles_overlap" => {
                let [x1, y1, r1, x2, y2, r2] = expect_n_nums::<6>(name, args, span)?;
                if !x1.is_finite()
                    || !y1.is_finite()
                    || !r1.is_finite()
                    || !x2.is_finite()
                    || !y2.is_finite()
                    || !r2.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "circles_overlap() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if r1 < 0.0 || r2 < 0.0 {
                    return Err(EvalError::type_error(
                        "circles_overlap() requires r1 >= 0 and r2 >= 0",
                        Some(span),
                    ));
                }
                let dx = x2 - x1;
                let dy = y2 - y1;
                let dist_sq = dx * dx + dy * dy;
                let r_sum = r1 + r2;
                let r_sum_sq = r_sum * r_sum;
                if !dist_sq.is_finite() || !r_sum_sq.is_finite() {
                    return Err(EvalError::non_finite(
                        "circles_overlap() squared distance overflowed finite f64",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Bool(dist_sq <= r_sum_sq))
            }
            "aabb_overlap_2d" => {
                let [ax, ay, aw, ah, bx, by, bw, bh] = expect_n_nums::<8>(name, args, span)?;
                if !ax.is_finite()
                    || !ay.is_finite()
                    || !aw.is_finite()
                    || !ah.is_finite()
                    || !bx.is_finite()
                    || !by.is_finite()
                    || !bw.is_finite()
                    || !bh.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "aabb_overlap_2d() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if aw < 0.0 || ah < 0.0 || bw < 0.0 || bh < 0.0 {
                    return Err(EvalError::type_error(
                        "aabb_overlap_2d() requires aw >= 0, ah >= 0, bw >= 0, and bh >= 0",
                        Some(span),
                    ));
                }
                let a_max_x = ax + aw;
                let a_max_y = ay + ah;
                let b_max_x = bx + bw;
                let b_max_y = by + bh;
                if !a_max_x.is_finite()
                    || !a_max_y.is_finite()
                    || !b_max_x.is_finite()
                    || !b_max_y.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "aabb_overlap_2d() bounds overflowed finite f64",
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Bool(
                    ax <= b_max_x && a_max_x >= bx && ay <= b_max_y && a_max_y >= by,
                ))
            }
            "closest_point_on_segment_2d" => {
                let [px, py, ax, ay, bx, by] = expect_n_nums::<6>(name, args, span)?;
                if !px.is_finite()
                    || !py.is_finite()
                    || !ax.is_finite()
                    || !ay.is_finite()
                    || !bx.is_finite()
                    || !by.is_finite()
                {
                    return Err(EvalError::non_finite(
                        "closest_point_on_segment_2d() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                let abx = bx - ax;
                let aby = by - ay;
                let len_sq = abx * abx + aby * aby;
                if !len_sq.is_finite() {
                    return Err(EvalError::non_finite(
                        "closest_point_on_segment_2d() segment length overflowed finite f64",
                        Some(span),
                    ));
                }
                if len_sq == 0.0 {
                    return Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax, Some(span))?,
                        Self::checked_f64(ay, Some(span))?,
                    ]));
                }
                let apx = px - ax;
                let apy = py - ay;
                let dot = apx * abx + apy * aby;
                if !dot.is_finite() {
                    return Err(EvalError::non_finite(
                        "closest_point_on_segment_2d() projection overflowed finite f64",
                        Some(span),
                    ));
                }
                let t = (dot / len_sq).clamp(0.0, 1.0);
                Ok(ScriptValue::Vec2([
                    Self::checked_f64(ax + abx * t, Some(span))?,
                    Self::checked_f64(ay + aby * t, Some(span))?,
                ]))
            }
            "cooldown_ready" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let cd_name = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "cooldown_ready() name must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if !is_valid_script_name(cd_name) {
                    return Err(EvalError::type_error(
                        "cooldown_ready() name must be 1..=64 printable bytes",
                        Some(span),
                    ));
                }
                let interval = args[1].as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "cooldown_ready() interval_ticks must be int, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if interval < 0 {
                    return Err(EvalError::type_error(
                        "cooldown_ready() interval_ticks must be >= 0",
                        Some(span),
                    ));
                }
                let key = format!("__cd:{}:{cd_name}", self.host.entity_id());
                let current_tick = self.host.tick();
                let ready = match self.host.get_global(&key) {
                    Some(ScriptValue::Int(last)) if last >= 0 => {
                        current_tick.saturating_sub(last as u64) >= interval as u64
                    }
                    _ => true,
                };
                if ready {
                    self.host
                        .set_global(&key, ScriptValue::Int(current_tick as i64))
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Bool(true))
                } else {
                    Ok(ScriptValue::Bool(false))
                }
            }
            "get_var" => {
                let (key, default) = expect_key_and_opt_default(name, args, span)?;
                Ok(self.host.get_var(key).unwrap_or(default))
            }
            "get_var_or" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!("get_var_or() key must be str, got {}", args[0].type_name()),
                        Some(span),
                    )
                })?;
                let default = args[1].clone();
                Ok(self
                    .host
                    .get_global(key)
                    .or_else(|| self.host.get_var(key))
                    .unwrap_or(default))
            }
            "set_var" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!("set_var() key must be str, got {}", args[0].type_name()),
                        Some(span),
                    )
                })?;
                self.host
                    .set_var(key, args[1].clone().canonicalize())
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "get_global" | "game_get" => {
                let (key, default) = expect_key_and_opt_default(name, args, span)?;
                Ok(self.host.get_global(key).unwrap_or(default))
            }
            "set_global" | "game_set" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!("{name}() key must be str, got {}", args[0].type_name()),
                        Some(span),
                    )
                })?;
                self.host
                    .set_global(key, args[1].clone().canonicalize())
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "game_add" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!("game_add() key must be str, got {}", args[0].type_name()),
                        Some(span),
                    )
                })?;
                let current = self.host.get_global(key).unwrap_or(ScriptValue::Int(0));
                let next = match (&current, &args[1]) {
                    (ScriptValue::Null, ScriptValue::Int(d)) => {
                        ScriptValue::Int(Self::checked_i64(Some(*d), Some(span))?)
                    }
                    (ScriptValue::Null, ScriptValue::Float(d)) => {
                        ScriptValue::Float(Self::checked_f64(*d, Some(span))?)
                    }
                    (ScriptValue::Int(c), ScriptValue::Int(d)) => {
                        ScriptValue::Int(Self::checked_i64(c.checked_add(*d), Some(span))?)
                    }
                    (c, d) if c.as_f64().is_some() && d.as_f64().is_some() => ScriptValue::Float(
                        Self::checked_f64(c.as_f64().unwrap() + d.as_f64().unwrap(), Some(span))?,
                    ),
                    (c, d) => {
                        return Err(EvalError::type_error(
                            format!(
                                "game_add() requires numeric state and delta, got {} and {}",
                                c.type_name(),
                                d.type_name()
                            ),
                            Some(span),
                        ));
                    }
                };
                self.host
                    .set_global(key, next.clone())
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(next)
            }
            "str" => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                let text = match &args[0] {
                    ScriptValue::Null => "null".to_owned(),
                    ScriptValue::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
                    ScriptValue::Int(i) => i.to_string(),
                    ScriptValue::Float(f) => format!("{}", canonical_f64(*f)),
                    ScriptValue::Str(s) => s.clone(),
                    ScriptValue::Vec2([x, y]) => {
                        format!("({}, {})", canonical_f64(*x), canonical_f64(*y))
                    }
                    ScriptValue::Vec3([x, y, z]) => format!(
                        "({}, {}, {})",
                        canonical_f64(*x),
                        canonical_f64(*y),
                        canonical_f64(*z)
                    ),
                };
                if text.len() > MAX_SCRIPT_STRING_BYTES {
                    return Err(EvalError::host_error(
                        format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                        Some(span),
                    ));
                }
                Ok(ScriptValue::Str(text))
            }
            "get_param" => {
                let (key, default) = expect_key_and_opt_default(name, args, span)?;
                Ok(self.host.get_param(key).unwrap_or(default))
            }
            "action_pressed" | "input_down" => {
                let key = expect_1_str(name, args, span)?;
                Ok(ScriptValue::Bool(self.host.action_pressed(key)))
            }
            "input_pressed" => {
                let key = expect_1_str(name, args, span)?;
                Ok(ScriptValue::Bool(self.host.input_pressed(key)))
            }
            "is_pressed" => {
                let key = expect_1_str(name, args, span)?;
                Ok(ScriptValue::Bool(self.host.action_value(key) > 0.5))
            }
            "get_input_axis" | "input_axis" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let neg = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "get_input_axis() neg_action must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let pos = args[1].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "get_input_axis() pos_action must be str, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let axis =
                    (self.host.action_value(pos) - self.host.action_value(neg)).clamp(-1.0, 1.0);
                Ok(ScriptValue::Float(Self::checked_f64(axis, Some(span))?))
            }
            "action_value" => {
                let key = expect_1_str(name, args, span)?;
                Ok(ScriptValue::Float(Self::checked_f64(
                    self.host.action_value(key),
                    Some(span),
                )?))
            }
            "emit_signal" => {
                let key = expect_1_str(name, args, span)?;
                self.host
                    .emit_signal(key)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "has_signal" => {
                let key = expect_1_str(name, args, span)?;
                Ok(ScriptValue::Bool(self.host.has_signal(key)))
            }
            "emit_event" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!("emit_event() name must be str, got {}", args[0].type_name()),
                        Some(span),
                    )
                })?;
                self.host
                    .emit_event(key, args[1].clone().canonicalize())
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Null)
            }
            "set_color" => {
                let (r, g, b) = expect_3_nums(name, args, span)?;
                if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "set_color() requires finite RGB components",
                        Some(span),
                    ));
                }
                let rgb = [
                    canonical_f64(r.clamp(0.0, 1.0)),
                    canonical_f64(g.clamp(0.0, 1.0)),
                    canonical_f64(b.clamp(0.0, 1.0)),
                ];
                let updated = self
                    .host
                    .set_color(rgb)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(updated))
            }
            "set_emissive" => {
                let (r, g, b) = expect_3_nums(name, args, span)?;
                if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "set_emissive() requires finite RGB components",
                        Some(span),
                    ));
                }
                let rgb = [
                    canonical_f64(r.clamp(0.0, 10.0)),
                    canonical_f64(g.clamp(0.0, 10.0)),
                    canonical_f64(b.clamp(0.0, 10.0)),
                ];
                let updated = self
                    .host
                    .set_emissive(rgb)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(updated))
            }
            "set_sprite_tint" => {
                let (r, g, b, a) = expect_4_nums(name, args, span)?;
                if !r.is_finite() || !g.is_finite() || !b.is_finite() || !a.is_finite() {
                    return Err(EvalError::non_finite(
                        "set_sprite_tint() requires finite RGBA components",
                        Some(span),
                    ));
                }
                let rgba = [
                    canonical_f64(r.clamp(0.0, 1.0)),
                    canonical_f64(g.clamp(0.0, 1.0)),
                    canonical_f64(b.clamp(0.0, 1.0)),
                    canonical_f64(a.clamp(0.0, 1.0)),
                ];
                let updated = self
                    .host
                    .set_sprite_tint(rgba)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(updated))
            }
            "set_ui_text" => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let target_id = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "set_ui_text() entity_id must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let text = args[1].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "set_ui_text() text must be str, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if text.len() > MAX_SCRIPT_STRING_BYTES
                    || text
                        .chars()
                        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
                {
                    return Err(EvalError::type_error(
                        format!(
                            "set_ui_text() text must be <= {MAX_SCRIPT_STRING_BYTES} bytes of valid text without control characters"
                        ),
                        Some(span),
                    ));
                }
                let updated = self
                    .host
                    .set_ui_text(target_id, text)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(updated))
            }
            "ray_hits_sphere" => {
                let [ox, oy, oz, dx, dy, dz, cx, cy, cz, radius] =
                    expect_n_nums::<10>(name, args, span)?;
                if ![ox, oy, oz, dx, dy, dz, cx, cy, cz, radius]
                    .iter()
                    .all(|v| v.is_finite())
                {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if radius < 0.0 {
                    return Err(EvalError::type_error(
                        "ray_hits_sphere() radius must be >= 0",
                        Some(span),
                    ));
                }
                let dir_len_sq = dx * dx + dy * dy + dz * dz;
                if !dir_len_sq.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() direction length overflowed finite f64",
                        Some(span),
                    ));
                }
                if dir_len_sq == 0.0 {
                    return Err(EvalError::type_error(
                        "ray_hits_sphere() direction must be non-zero",
                        Some(span),
                    ));
                }
                let dir_len = libm::sqrt(dir_len_sq);
                let ndx = dx / dir_len;
                let ndy = dy / dir_len;
                let ndz = dz / dir_len;
                let ocx = ox - cx;
                let ocy = oy - cy;
                let ocz = oz - cz;
                let c = ocx * ocx + ocy * ocy + ocz * ocz - radius * radius;
                if !c.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() distance overflowed finite f64",
                        Some(span),
                    ));
                }
                if c <= 0.0 {
                    return Ok(ScriptValue::Float(0.0));
                }
                let b = ocx * ndx + ocy * ndy + ocz * ndz;
                if !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() projection overflowed finite f64",
                        Some(span),
                    ));
                }
                if b > 0.0 {
                    return Ok(ScriptValue::Float(-1.0));
                }
                let disc = b * b - c;
                if !disc.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() discriminant overflowed finite f64",
                        Some(span),
                    ));
                }
                if disc < 0.0 {
                    return Ok(ScriptValue::Float(-1.0));
                }
                let t = (-b - libm::sqrt(disc)).max(0.0);
                Ok(ScriptValue::Float(Self::checked_f64(t, Some(span))?))
            }
            "ray_hits_aabb_2d" => {
                let [ox, oy, dx, dy, min_x, min_y, max_x, max_y] =
                    expect_n_nums::<8>(name, args, span)?;
                if ![ox, oy, dx, dy, min_x, min_y, max_x, max_y]
                    .iter()
                    .all(|v| v.is_finite())
                {
                    return Err(EvalError::non_finite(
                        "ray_hits_aabb_2d() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                if min_x > max_x || min_y > max_y {
                    return Err(EvalError::type_error(
                        "ray_hits_aabb_2d() requires min <= max",
                        Some(span),
                    ));
                }
                let dir_len_sq = dx * dx + dy * dy;
                if !dir_len_sq.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_aabb_2d() direction length overflowed finite f64",
                        Some(span),
                    ));
                }
                if dir_len_sq == 0.0 {
                    return Err(EvalError::type_error(
                        "ray_hits_aabb_2d() direction must be non-zero",
                        Some(span),
                    ));
                }
                let dir_len = libm::sqrt(dir_len_sq);
                let ndx = dx / dir_len;
                let ndy = dy / dir_len;
                if ox >= min_x && ox <= max_x && oy >= min_y && oy <= max_y {
                    return Ok(ScriptValue::Float(0.0));
                }
                let mut t_min = 0.0_f64;
                let mut t_max = f64::INFINITY;
                for (o, nd, lo, hi) in [(ox, ndx, min_x, max_x), (oy, ndy, min_y, max_y)] {
                    if nd == 0.0 {
                        if o < lo || o > hi {
                            return Ok(ScriptValue::Float(-1.0));
                        }
                    } else {
                        let mut t1 = (lo - o) / nd;
                        let mut t2 = (hi - o) / nd;
                        if !t1.is_finite() || !t2.is_finite() {
                            return Err(EvalError::non_finite(
                                "ray_hits_aabb_2d() slab intersection overflowed finite f64",
                                Some(span),
                            ));
                        }
                        if t1 > t2 {
                            std::mem::swap(&mut t1, &mut t2);
                        }
                        if t1 > t_min {
                            t_min = t1;
                        }
                        if t2 < t_max {
                            t_max = t2;
                        }
                        if t_max < t_min {
                            return Ok(ScriptValue::Float(-1.0));
                        }
                    }
                }
                if t_max < 0.0 {
                    return Ok(ScriptValue::Float(-1.0));
                }
                Ok(ScriptValue::Float(Self::checked_f64(
                    t_min.max(0.0),
                    Some(span),
                )?))
            }
            "trigger_camera_shake" => {
                let intensity = expect_1_num(name, args, span)?;
                if !intensity.is_finite() {
                    return Err(EvalError::non_finite(
                        "trigger_camera_shake() intensity must be finite",
                        Some(span),
                    ));
                }
                if intensity < 0.0 {
                    return Err(EvalError::type_error(
                        "trigger_camera_shake() intensity must be >= 0",
                        Some(span),
                    ));
                }
                let clamped = canonical_f64(intensity.clamp(0.0, 1.0));
                let updated = self
                    .host
                    .trigger_camera_shake(clamped)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(updated))
            }
            "set_visible" => match args.len() {
                1 => {
                    let visible = args[0].as_bool().ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_visible() requires bool, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let id = self.host.entity_id().to_owned();
                    let updated = self
                        .host
                        .set_visible(&id, visible)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Bool(updated))
                }
                2 => {
                    let id = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_visible() entity_id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let visible = args[1].as_bool().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_visible() visible must be bool, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let updated = self
                        .host
                        .set_visible(id, visible)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Bool(updated))
                }
                n => Err(EvalError::arity_error(name, "1 or 2", n, Some(span))),
            },
            "set_active" => match args.len() {
                1 => {
                    let active = args[0].as_bool().ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_active() requires bool, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    self.host
                        .set_active(active)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                2 => {
                    let id = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_active() entity_id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let active = args[1].as_bool().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_active() active must be bool, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let updated = self
                        .host
                        .set_entity_active(id, active)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Bool(updated))
                }
                n => Err(EvalError::arity_error(name, "1 or 2", n, Some(span))),
            },
            "spawn_primitive" => {
                // Supports:
                // - spawn_primitive(kind, vec3 [, label])
                // - spawn_primitive(kind, x, y, z [, label [, r, g, b [, sx, sy, sz]]])
                if args.len() < 2 {
                    return Err(EvalError::arity_error(
                        name,
                        "2, 3, 4, 5, 8, or 11",
                        args.len(),
                        Some(span),
                    ));
                }
                let kind = args[0].as_str().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "spawn_primitive() kind must be str, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    )
                })?;
                let (pos, label, color, scale) = if let ScriptValue::Vec3(pos) = args[1] {
                    if args.len() > 3 {
                        return Err(EvalError::arity_error(
                            name,
                            "2 or 3 with vec3 position",
                            args.len(),
                            Some(span),
                        ));
                    }
                    let label = if args.len() == 3 {
                        Some(args[2].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "spawn_primitive() label must be str, got {}",
                                    args[2].type_name()
                                ),
                                Some(span),
                            )
                        })?)
                    } else {
                        None
                    };
                    (pos, label, None, None)
                } else {
                    if !matches!(args.len(), 4 | 5 | 8 | 11) {
                        return Err(EvalError::arity_error(
                            name,
                            "4, 5, 8, or 11",
                            args.len(),
                            Some(span),
                        ));
                    }
                    let num_at = |idx: usize, field: &str| -> Result<f64, EvalError> {
                        args[idx].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "spawn_primitive() {field} must be numeric, got {}",
                                    args[idx].type_name()
                                ),
                                Some(span),
                            )
                        })
                    };
                    let pos = [num_at(1, "x")?, num_at(2, "y")?, num_at(3, "z")?];
                    let label = if args.len() >= 5 {
                        Some(args[4].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "spawn_primitive() label must be str, got {}",
                                    args[4].type_name()
                                ),
                                Some(span),
                            )
                        })?)
                    } else {
                        None
                    };
                    let color = if args.len() >= 8 {
                        Some([num_at(5, "r")?, num_at(6, "g")?, num_at(7, "b")?])
                    } else {
                        None
                    };
                    let scale = if args.len() == 11 {
                        Some([num_at(8, "sx")?, num_at(9, "sy")?, num_at(10, "sz")?])
                    } else {
                        None
                    };
                    (pos, label, color, scale)
                };
                let uuid = self
                    .host
                    .spawn_primitive(kind, pos, label, color, scale)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Str(uuid))
            }
            "despawn_entity" => {
                let id = expect_1_str(name, args, span)?;
                let removed = self
                    .host
                    .despawn_entity(id)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ScriptValue::Bool(removed))
            }
            "despawn_self" => {
                expect_0(name, args, span)?;
                self.host.despawn_self();
                Ok(ScriptValue::Null)
            }
            _ => Err(EvalError::new(
                "script_unknown_ident",
                format!("unknown function or builtin '{name}'"),
                Some(span),
            )),
        }
    }
}

fn values_equal(a: &ScriptValue, b: &ScriptValue) -> bool {
    match (a, b) {
        (ScriptValue::Null, ScriptValue::Null) => true,
        (ScriptValue::Bool(x), ScriptValue::Bool(y)) => x == y,
        (ScriptValue::Int(x), ScriptValue::Int(y)) => x == y,
        (ScriptValue::Float(x), ScriptValue::Float(y)) => x == y,
        (ScriptValue::Int(x), ScriptValue::Float(y)) => (*x as f64) == *y,
        (ScriptValue::Float(x), ScriptValue::Int(y)) => *x == (*y as f64),
        (ScriptValue::Str(x), ScriptValue::Str(y)) => x == y,
        (ScriptValue::Vec2(x), ScriptValue::Vec2(y)) => x == y,
        (ScriptValue::Vec3(x), ScriptValue::Vec3(y)) => x == y,
        _ => false,
    }
}

fn compare_values(
    a: &ScriptValue,
    b: &ScriptValue,
    span: Span,
) -> Result<std::cmp::Ordering, EvalError> {
    match (a, b) {
        (ScriptValue::Int(x), ScriptValue::Int(y)) => Ok(x.cmp(y)),
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            Ok(x.as_f64().unwrap().total_cmp(&y.as_f64().unwrap()))
        }
        (ScriptValue::Str(x), ScriptValue::Str(y)) => Ok(x.cmp(y)),
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

fn expect_0(name: &str, args: &[ScriptValue], span: Span) -> Result<(), EvalError> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(EvalError::arity_error(name, "0", args.len(), Some(span)))
    }
}

fn expect_1_num(name: &str, args: &[ScriptValue], span: Span) -> Result<f64, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires numeric argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

fn expect_2_nums(name: &str, args: &[ScriptValue], span: Span) -> Result<(f64, f64), EvalError> {
    if args.len() != 2 {
        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
    }
    let a = args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 1 must be numeric, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })?;
    let b = args[1].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 2 must be numeric, got {}",
                args[1].type_name()
            ),
            Some(span),
        )
    })?;
    Ok((a, b))
}

fn expect_3_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64, f64), EvalError> {
    if args.len() != 3 {
        return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
    }
    let a = args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 1 must be numeric, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })?;
    let b = args[1].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 2 must be numeric, got {}",
                args[1].type_name()
            ),
            Some(span),
        )
    })?;
    let c = args[2].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 3 must be numeric, got {}",
                args[2].type_name()
            ),
            Some(span),
        )
    })?;
    Ok((a, b, c))
}

fn expect_4_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64, f64, f64), EvalError> {
    if args.len() != 4 {
        return Err(EvalError::arity_error(name, "4", args.len(), Some(span)));
    }
    let mut out = [0.0; 4];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok((out[0], out[1], out[2], out[3]))
}

fn expect_5_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64, f64, f64, f64), EvalError> {
    if args.len() != 5 {
        return Err(EvalError::arity_error(name, "5", args.len(), Some(span)));
    }
    let mut out = [0.0; 5];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok((out[0], out[1], out[2], out[3], out[4]))
}

fn expect_n_nums<const N: usize>(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<[f64; N], EvalError> {
    if args.len() != N {
        return Err(EvalError::arity_error(
            name,
            &N.to_string(),
            args.len(),
            Some(span),
        ));
    }
    let mut out = [0.0; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok(out)
}

fn shortest_angle_delta(
    current: f64,
    target: f64,
    name: &str,
    span: Span,
) -> Result<f64, EvalError> {
    const PI: f64 = std::f64::consts::PI;
    const TAU: f64 = std::f64::consts::TAU;
    let raw = target - current;
    if !raw.is_finite() {
        return Err(EvalError::non_finite(
            format!("{name}() angle difference overflowed finite f64"),
            Some(span),
        ));
    }
    let mut diff = raw - libm::floor((raw + PI) / TAU) * TAU;
    if diff <= -PI {
        diff += TAU;
    }
    if diff > PI {
        diff -= TAU;
    }
    Ok(diff)
}

fn expect_vec3_or_3_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<[f64; 3], EvalError> {
    if args.len() == 1 {
        if let ScriptValue::Vec3(v) = args[0] {
            return Ok(v);
        }
        return Err(EvalError::type_error(
            format!(
                "{name}() single argument must be vec3, got {}",
                args[0].type_name()
            ),
            Some(span),
        ));
    }
    let (x, y, z) = expect_3_nums(name, args, span)?;
    Ok([x, y, z])
}

fn expect_1_str<'a>(name: &str, args: &'a [ScriptValue], span: Span) -> Result<&'a str, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_str().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires str argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

fn expect_opt_1_str_or_self<'a>(
    name: &str,
    args: &'a [ScriptValue],
    self_id: &'a str,
    span: Span,
) -> Result<&'a str, EvalError> {
    match args.len() {
        0 => Ok(self_id),
        1 => args[0].as_str().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() entity_id must be str, got {}",
                    args[0].type_name()
                ),
                Some(span),
            )
        }),
        got => Err(EvalError::arity_error(name, "0 or 1", got, Some(span))),
    }
}

fn expect_key_and_opt_default<'a>(
    name: &str,
    args: &'a [ScriptValue],
    span: Span,
) -> Result<(&'a str, ScriptValue), EvalError> {
    if args.is_empty() || args.len() > 2 {
        return Err(EvalError::arity_error(
            name,
            "1 or 2",
            args.len(),
            Some(span),
        ));
    }
    let key = args[0].as_str().ok_or_else(|| {
        EvalError::type_error(
            format!("{name}() key must be str, got {}", args[0].type_name()),
            Some(span),
        )
    })?;
    let default = args.get(1).cloned().unwrap_or(ScriptValue::Null);
    Ok((key, default))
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
