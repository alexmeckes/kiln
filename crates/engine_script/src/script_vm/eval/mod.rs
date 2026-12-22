//! Fuel-bounded, deterministic VM evaluator and `libm` math builtins for `engine.script@1`.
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

use super::compiler::CompiledProgram;
use super::parser::{Program, Span};
use super::{MAX_CALL_DEPTH, MAX_SAFE_INT, ScriptValue, canonical_f64, is_finite_wire_f64};
use std::fmt;

/// Internal zero-allocation VM value representation.
///
/// String literals from [`CompiledProgram::strings`] travel as `u32` pool indices
/// (`LitStr`) and static strings (`"null"`, `"true"`, `"false"`) travel as `StaticStr`,
/// eliminating per-tick heap `String` allocations when passing keys to builtins such as
/// `get_global`, `set_global`, `get_var`, `set_var`, and `action_pressed`.
#[derive(Clone, Debug, Default)]
pub(crate) enum VmValue {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    LitStr(u32),
    StaticStr(&'static str),
    OwnedStr(String),
    Vec2([f64; 2]),
    Vec3([f64; 3]),
}

impl VmValue {
    #[inline]
    pub(crate) fn from_script(value: ScriptValue) -> Self {
        match value {
            ScriptValue::Null => Self::Null,
            ScriptValue::Bool(b) => Self::Bool(b),
            ScriptValue::Int(i) => Self::Int(i),
            ScriptValue::Float(f) => Self::Float(f),
            ScriptValue::Str(s) => Self::OwnedStr(s),
            ScriptValue::Vec2(v) => Self::Vec2(v),
            ScriptValue::Vec3(v) => Self::Vec3(v),
        }
    }

    #[inline]
    pub(crate) fn into_script(self, strings: &[Box<str>]) -> ScriptValue {
        match self {
            Self::Null => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(b),
            Self::Int(i) => ScriptValue::Int(i),
            Self::Float(f) => ScriptValue::Float(f),
            Self::LitStr(idx) => ScriptValue::Str(strings[idx as usize].to_string()),
            Self::StaticStr(s) => ScriptValue::Str(s.to_owned()),
            Self::OwnedStr(s) => ScriptValue::Str(s),
            Self::Vec2(v) => ScriptValue::Vec2(v),
            Self::Vec3(v) => ScriptValue::Vec3(v),
        }
    }

    #[inline]
    pub(crate) fn to_script_canonical(&self, strings: &[Box<str>]) -> ScriptValue {
        match self {
            Self::Null => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(*b),
            Self::Int(i) => ScriptValue::Int(*i),
            Self::Float(f) => ScriptValue::Float(canonical_f64(*f)),
            Self::LitStr(idx) => ScriptValue::Str(strings[*idx as usize].to_string()),
            Self::StaticStr(s) => ScriptValue::Str((*s).to_owned()),
            Self::OwnedStr(s) => ScriptValue::Str(s.clone()),
            Self::Vec2([x, y]) => ScriptValue::Vec2([canonical_f64(*x), canonical_f64(*y)]),
            Self::Vec3([x, y, z]) => {
                ScriptValue::Vec3([canonical_f64(*x), canonical_f64(*y), canonical_f64(*z)])
            }
        }
    }

    #[inline]
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::LitStr(_) | Self::StaticStr(_) | Self::OwnedStr(_) => "str",
            Self::Vec2(_) => "vec2",
            Self::Vec3(_) => "vec3",
        }
    }

    #[inline]
    pub(crate) fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Int(i) => Some(i as f64),
            Self::Float(f) => Some(f),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(i) => Some(i),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn as_str<'s>(&'s self, strings: &'s [Box<str>]) -> Option<&'s str> {
        match self {
            Self::LitStr(idx) => Some(&strings[*idx as usize]),
            Self::StaticStr(s) => Some(s),
            Self::OwnedStr(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Deterministic runtime error returned when a script halts abnormally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalError {
    pub code: &'static str,
    pub message: String,
    pub span: Option<Span>,
}

impl EvalError {
    #[cold]
    #[inline(never)]
    pub fn new(code: &'static str, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            code,
            message: message.into(),
            span,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn fuel_exhausted(span: Option<Span>) -> Self {
        Self::new(
            "script_fuel_exhausted",
            "script exceeded its per-tick fuel limit",
            span,
        )
    }

    #[cold]
    #[inline(never)]
    pub fn call_depth(span: Option<Span>) -> Self {
        Self::new(
            "script_call_depth_exceeded",
            format!("script call depth exceeded maximum of {MAX_CALL_DEPTH}"),
            span,
        )
    }

    #[cold]
    #[inline(never)]
    pub fn div_by_zero(span: Option<Span>) -> Self {
        Self::new("script_div_by_zero", "division or modulo by zero", span)
    }

    #[cold]
    #[inline(never)]
    pub fn non_finite(message: impl Into<String>, span: Option<Span>) -> Self {
        Self::new("script_non_finite", message, span)
    }

    #[cold]
    #[inline(never)]
    pub fn int_overflow(span: Option<Span>) -> Self {
        Self::new(
            "script_int_overflow",
            format!("integer operation overflowed JS-safe range +/-{MAX_SAFE_INT}"),
            span,
        )
    }

    #[cold]
    #[inline(never)]
    pub fn type_error(message: impl Into<String>, span: Option<Span>) -> Self {
        Self::new("script_type_error", message, span)
    }

    #[cold]
    #[inline(never)]
    pub fn arity_error(name: &str, expected: &str, got: usize, span: Option<Span>) -> Self {
        Self::new(
            "script_arity_error",
            format!("builtin/function '{name}' expected {expected} argument(s), got {got}"),
            span,
        )
    }

    #[cold]
    #[inline(never)]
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

/// Reusable scratch storage for [`evaluate_program_with_scratch`].
///
/// Retaining one `EvalScratch` across entities or ticks eliminates per-block
/// allocations, per-variable `String` key copies, and per-call argument `Vec`
/// allocations during script execution.
#[derive(Clone, Debug, Default)]
pub struct EvalScratch {
    pub(super) var_values: Vec<VmValue>,
    pub(super) arg_stack: Vec<VmValue>,
    pub(super) key_buf: String,
}

impl EvalScratch {
    /// Create an [`EvalScratch`] with pre-sized buffers for steady-state execution.
    pub fn with_capacity(vars: usize, _scopes: usize, args: usize) -> Self {
        Self {
            var_values: Vec::with_capacity(vars),
            arg_stack: Vec::with_capacity(args),
            key_buf: String::new(),
        }
    }

    /// Clear transient entries while preserving heap capacities for reuse.
    #[inline]
    pub fn clear(&mut self) {
        self.var_values.clear();
        self.arg_stack.clear();
        self.key_buf.clear();
    }

    /// Clear transient entries and shrink oversized transient capacities back to bounded caps.
    pub(crate) fn clear_and_cap(&mut self) {
        const MAX_VAR_CAP: usize = 256;
        const MAX_ARG_CAP: usize = 128;
        const MAX_KEY_CAP: usize = 128;
        self.clear();
        if self.var_values.capacity() > MAX_VAR_CAP {
            self.var_values.shrink_to_fit();
        }
        if self.arg_stack.capacity() > MAX_ARG_CAP {
            self.arg_stack.shrink_to_fit();
        }
        if self.key_buf.capacity() > MAX_KEY_CAP {
            self.key_buf.shrink_to_fit();
        }
    }

    pub(crate) fn capacities(&self) -> (usize, usize, usize) {
        (
            self.var_values.capacity(),
            self.key_buf.capacity(),
            self.arg_stack.capacity(),
        )
    }
}

enum Flow {
    None,
    Break(Span),
    Continue(Span),
    Return(VmValue),
}

struct Evaluator<'a, 'b, H: ScriptHost> {
    program: &'a CompiledProgram,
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
        program: &'a CompiledProgram,
        host: &'a mut H,
        fuel_limit: u32,
        scratch: &'b mut EvalScratch,
    ) -> Self {
        scratch
            .var_values
            .resize(program.top_slot_count as usize, VmValue::Null);
        Self {
            program,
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
    fn set_slot(&mut self, slot: u16, value: VmValue) {
        self.scratch.var_values[self.call_frame_base + slot as usize] = value;
    }

    #[inline]
    fn get_slot(&self, slot: u16) -> VmValue {
        self.scratch.var_values[self.call_frame_base + slot as usize].clone()
    }
}

/// Evaluate a parsed [`Program`] with strict fuel budgeting against `host`, reusing
/// `scratch` storage for lexical slots and call arguments.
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
    let compiled = &program.compiled;
    let mut eval = Evaluator::new(compiled, host, fuel_limit, scratch);
    let outcome = if compiled.statements.is_empty() {
        if let Some(fn_idx) = compiled.on_tick_fn {
            let func = &compiled.functions[fn_idx as usize];
            let arg_base = eval.scratch.arg_stack.len();
            eval.call_user_fn(func, arg_base, func.span)
        } else {
            Ok(VmValue::Null)
        }
    } else {
        match eval.exec_stmts(&compiled.statements) {
            Ok(Flow::Return(val)) => Ok(val),
            Ok(Flow::None) => Ok(VmValue::Null),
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
        Ok(value) => Ok(EvalOutcome {
            value: value.into_script(&compiled.strings),
            fuel_used,
        }),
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
