//! Fuel-bounded, deterministic bytecode VM evaluator and `libm` math builtins for `engine.script@1`.
//!
//! Every statement, loop iteration, operator, and call consumes fuel so adversarial
//! or buggy scripts (including infinite `while true {}` loops) halt deterministically
//! with `"script_fuel_exhausted"`. All floating-point math routes through `libm` and
//! rejects NaN/Inf/out-of-wire-range values to guarantee 100% native == `wasm32` parity.

mod args;
mod builtins_entity;
mod builtins_geometry;
mod builtins_math;
mod builtins_world;
mod dispatch;
mod errors;
mod expr;
mod ops;
mod reg_vm;

use super::bytecode::BytecodeProgram;
use super::parser::{Program, Span};
use super::{MAX_CALL_DEPTH, MAX_SAFE_INT, ScriptValue, canonical_f64, is_finite_wire_f64};
use std::fmt;

/// Zero-allocation value tag returned by fast-path [`ScriptHost`] read helpers.
///
/// String payloads are written directly into the caller-supplied scratch buffer
/// and indicated via [`Self::StrInBuf`], avoiding intermediate `String` heap allocations.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum HostValueTag {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    StrInBuf,
    Vec2([f64; 2]),
    Vec3([f64; 3]),
}

impl HostValueTag {
    #[inline]
    pub fn from_script_into(value: ScriptValue, out_str: &mut String) -> Self {
        match value {
            ScriptValue::Null => Self::Null,
            ScriptValue::Bool(b) => Self::Bool(b),
            ScriptValue::Int(i) => Self::Int(i),
            ScriptValue::Float(f) => Self::Float(f),
            ScriptValue::Str(s) => {
                out_str.push_str(&s);
                Self::StrInBuf
            }
            ScriptValue::Vec2(v) => Self::Vec2(v),
            ScriptValue::Vec3(v) => Self::Vec3(v),
        }
    }

    #[inline]
    pub fn into_script(self) -> ScriptValue {
        match self {
            Self::Null | Self::StrInBuf => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(b),
            Self::Int(i) => ScriptValue::Int(i),
            Self::Float(f) => ScriptValue::Float(f),
            Self::Vec2(v) => ScriptValue::Vec2(v),
            Self::Vec3(v) => ScriptValue::Vec3(v),
        }
    }

    #[inline]
    pub fn from_script_ref_into(value: &ScriptValue, out_str: &mut String) -> Self {
        match value {
            ScriptValue::Null => Self::Null,
            ScriptValue::Bool(b) => Self::Bool(*b),
            ScriptValue::Int(i) => Self::Int(*i),
            ScriptValue::Float(f) => Self::Float(*f),
            ScriptValue::Str(s) => {
                out_str.push_str(s);
                Self::StrInBuf
            }
            ScriptValue::Vec2(v) => Self::Vec2(*v),
            ScriptValue::Vec3(v) => Self::Vec3(*v),
        }
    }
}

/// Compact 1-byte static string tag for `str(null|true|false)` so `VmValue` stays 16 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum StaticStrId {
    Null = 0,
    True = 1,
    False = 2,
}

impl StaticStrId {
    #[inline(always)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::True => "true",
            Self::False => "false",
        }
    }
}

/// Internal compact 16-byte `Copy` VM value representation (zero `Drop` glue!).
///
/// String literals from [`BytecodeProgram::strings`] travel as `u32` pool indices
/// (`LitStr`), static strings (`"null"`, `"true"`, `"false"`) travel as 1-byte
/// `StaticStrId`, dynamic strings live in [`EvalScratch::str_arena`], and `Vec2`/`Vec3`
/// values live in [`EvalScratch::vec2_arena`] / [`EvalScratch::vec3_arena`]. Keeping
/// `VmValue` at 16 bytes allows values to pass in two CPU registers and halves L1
/// cache traffic across `var_values` and `arg_stack`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum VmValue {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    LitStr(u32),
    StaticStr(StaticStrId),
    OwnedStr(u32),
    Vec2(u32),
    Vec3(u32),
}

impl VmValue {
    #[inline(always)]
    pub(crate) fn from_host_tag(
        tag: HostValueTag,
        arena_start: usize,
        scratch: &mut EvalScratch,
    ) -> Self {
        match tag {
            HostValueTag::Null => Self::Null,
            HostValueTag::Bool(b) => Self::Bool(b),
            HostValueTag::Int(i) => Self::Int(i),
            HostValueTag::Float(f) => Self::Float(f),
            HostValueTag::StrInBuf => scratch.finish_arena_str(arena_start),
            HostValueTag::Vec2(v) => scratch.push_vec2(v),
            HostValueTag::Vec3(v) => scratch.push_vec3(v),
        }
    }

    #[inline]
    pub(crate) fn into_script(self, strings: &[Box<str>], scratch: &EvalScratch) -> ScriptValue {
        match self {
            Self::Null => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(b),
            Self::Int(i) => ScriptValue::Int(i),
            Self::Float(f) => ScriptValue::Float(f),
            Self::LitStr(idx) => ScriptValue::Str(strings[idx as usize].to_string()),
            Self::StaticStr(id) => ScriptValue::Str(id.as_str().to_owned()),
            Self::OwnedStr(idx) => {
                let (start, len) = scratch.str_spans[idx as usize];
                let s = &scratch.str_arena[start as usize..(start + len) as usize];
                ScriptValue::Str(s.to_owned())
            }
            Self::Vec2(idx) => ScriptValue::Vec2(scratch.vec2_arena[idx as usize]),
            Self::Vec3(idx) => ScriptValue::Vec3(scratch.vec3_arena[idx as usize]),
        }
    }

    #[inline]
    pub(crate) fn to_script_canonical(
        self,
        strings: &[Box<str>],
        scratch: &EvalScratch,
    ) -> ScriptValue {
        match self {
            Self::Null => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(b),
            Self::Int(i) => ScriptValue::Int(i),
            Self::Float(f) => ScriptValue::Float(canonical_f64(f)),
            Self::LitStr(idx) => ScriptValue::Str(strings[idx as usize].to_string()),
            Self::StaticStr(id) => ScriptValue::Str(id.as_str().to_owned()),
            Self::OwnedStr(idx) => {
                let (start, len) = scratch.str_spans[idx as usize];
                let s = &scratch.str_arena[start as usize..(start + len) as usize];
                ScriptValue::Str(s.to_owned())
            }
            Self::Vec2(idx) => {
                let [x, y] = scratch.vec2_arena[idx as usize];
                ScriptValue::Vec2([canonical_f64(x), canonical_f64(y)])
            }
            Self::Vec3(idx) => {
                let [x, y, z] = scratch.vec3_arena[idx as usize];
                ScriptValue::Vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)])
            }
        }
    }

    #[inline]
    pub(crate) fn type_name(&self) -> &'static str {
        match *self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::LitStr(_) | Self::StaticStr(_) | Self::OwnedStr(_) => "str",
            Self::Vec2(_) => "vec2",
            Self::Vec3(_) => "vec3",
        }
    }

    #[inline(always)]
    pub(crate) fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Int(i) => Some(i as f64),
            Self::Float(f) => Some(f),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(i) => Some(i),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn as_str<'s>(
        &self,
        strings: &'s [Box<str>],
        str_arena: &'s str,
        str_spans: &[(u32, u32)],
    ) -> Option<&'s str> {
        match *self {
            Self::LitStr(idx) => Some(&strings[idx as usize]),
            Self::StaticStr(id) => Some(id.as_str()),
            Self::OwnedStr(idx) => {
                let (start, len) = str_spans[idx as usize];
                Some(&str_arena[start as usize..(start + len) as usize])
            }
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

/// Host interface exposed to script builtins. Implemented by the engine runtime in `host`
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
    fn get_var_lit(&mut self, _lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.get_var(key)
    }
    fn set_var_lit(&mut self, _lit_idx: u16, key: &str, value: ScriptValue) -> Result<(), String> {
        self.set_var(key, value)
    }
    fn get_global_lit(&mut self, _lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.get_global(key)
    }
    fn set_global_lit(
        &mut self,
        _lit_idx: u16,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), String> {
        self.set_global(key, value)
    }
    fn get_var_or_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.get_global_lit(lit_idx, key)
            .or_else(|| self.get_var_lit(lit_idx, key))
    }
    #[doc(hidden)]
    fn read_var_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.get_var_lit(lit_idx, key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }
    #[doc(hidden)]
    fn read_global_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.get_global_lit(lit_idx, key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }
    #[doc(hidden)]
    fn read_var_or_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.get_var_or_lit(lit_idx, key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }
    #[doc(hidden)]
    fn read_param_fast(&self, key: &str, out_str: &mut String) -> Option<HostValueTag> {
        self.get_param(key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }
    #[doc(hidden)]
    fn read_param_lit_fast(
        &self,
        _lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.read_param_fast(key, out_str)
    }
    #[doc(hidden)]
    fn set_var_lit_tag(
        &mut self,
        lit_idx: u16,
        key: &str,
        tag: HostValueTag,
    ) -> Result<(), String> {
        self.set_var_lit(lit_idx, key, tag.into_script())
    }
    #[doc(hidden)]
    fn set_global_lit_tag(
        &mut self,
        lit_idx: u16,
        key: &str,
        tag: HostValueTag,
    ) -> Result<(), String> {
        self.set_global_lit(lit_idx, key, tag.into_script())
    }
    #[doc(hidden)]
    fn set_var_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        self.set_var_lit(lit_idx, key, ScriptValue::Str(val.to_owned()))
    }
    #[doc(hidden)]
    fn set_global_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        self.set_global_lit(lit_idx, key, ScriptValue::Str(val.to_owned()))
    }
    #[doc(hidden)]
    fn copy_entity_by_label(&self, label: &str, out: &mut String) -> bool {
        if let Some(id) = self.find_entity_by_label(label) {
            out.push_str(&id);
            true
        } else {
            false
        }
    }
    #[doc(hidden)]
    fn copy_nearest_entity(&self, name_prefix: &str, max_radius: f64, out: &mut String) -> bool {
        if let Some(id) = self.find_nearest_entity(name_prefix, max_radius) {
            out.push_str(&id);
            true
        } else {
            false
        }
    }
    #[doc(hidden)]
    fn copy_entity_in_radius(
        &self,
        center: [f64; 3],
        radius: f64,
        index: usize,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self.find_entity_in_radius(center, radius, index) {
            out.push_str(&id);
            true
        } else {
            false
        }
    }
    #[doc(hidden)]
    fn copy_label(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(label) = self.get_label(entity_id) {
            out.push_str(&label);
            true
        } else {
            false
        }
    }
    #[doc(hidden)]
    fn copy_parent(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(parent) = self.get_parent(entity_id) {
            out.push_str(&parent);
            true
        } else {
            false
        }
    }
    #[doc(hidden)]
    fn copy_nearest_with_component(
        &self,
        kind: &str,
        max_dist: Option<f64>,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self.find_nearest_with_component(kind, max_dist) {
            out.push_str(&id);
            true
        } else {
            false
        }
    }
    fn cooldown_ready_fast(
        &mut self,
        _lit_idx: Option<u16>,
        _cd_name: &str,
        _interval: u64,
    ) -> Result<Option<bool>, String> {
        Ok(None)
    }
    #[doc(hidden)]
    fn game_add_fast(
        &mut self,
        _lit_idx: Option<u16>,
        _key: &str,
        _delta: HostValueTag,
        _result_observed: bool,
    ) -> Result<Option<HostValueTag>, String> {
        Ok(None)
    }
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

#[derive(Clone, Copy, Debug)]
pub(super) struct CallFrame {
    /// Caller chunk index (`None` = top-level chunk, `Some(idx)` = `functions[idx]`).
    pub(super) caller_fn: Option<u16>,
    pub(super) return_ip: usize,
    pub(super) saved_frame_base: usize,
    pub(super) saved_vars_len: usize,
    pub(super) saved_for_len: usize,
    /// Optional caller-frame slot to write the return value into directly (`u16::MAX` = push to `arg_stack`).
    pub(super) ret_slot: u16,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ForLoopState {
    pub(super) current: i64,
    pub(super) end: i64,
    pub(super) inclusive: bool,
}

/// Reusable scratch storage for [`evaluate_program_with_scratch`].
///
/// Retaining one `EvalScratch` across entities or ticks eliminates per-block
/// allocations, per-variable `String` key copies, per-call argument `Vec`
/// allocations, per-call frame stack allocations, and per-tick runtime string
/// heap allocations during bytecode execution.
#[derive(Clone, Debug, Default)]
pub struct EvalScratch {
    pub(super) var_values: Vec<VmValue>,
    /// Flat value stack (also supplies call argument slices directly to builtins).
    pub(super) arg_stack: Vec<VmValue>,
    pub(super) call_frames: Vec<CallFrame>,
    pub(super) for_stack: Vec<ForLoopState>,
    /// Contiguous pooled byte buffer backing dynamically created runtime strings (`VmValue::OwnedStr`).
    pub(super) str_arena: String,
    /// `(byte_offset, byte_len)` slices into [`Self::str_arena`].
    pub(super) str_spans: Vec<(u32, u32)>,
    /// Contiguous arena backing 2D vector values (`VmValue::Vec2(u32)`).
    pub(super) vec2_arena: Vec<[f64; 2]>,
    /// Contiguous arena backing 3D vector values (`VmValue::Vec3(u32)`).
    pub(super) vec3_arena: Vec<[f64; 3]>,
    /// Reusable temporary buffer for safe string concatenation when operands reside in `str_arena`.
    pub(super) tmp_str: String,
    pub(super) key_buf: String,
    /// Unboxed typed register banks reused across entities/ticks by the register VM tier.
    pub(super) reg_f64: Vec<f64>,
    pub(super) reg_i64: Vec<i64>,
    pub(super) reg_bool: Vec<bool>,
    pub(super) reg_any: Vec<VmValue>,
}

impl EvalScratch {
    /// Create an [`EvalScratch`] with pre-sized buffers for steady-state execution.
    pub fn with_capacity(vars: usize, scopes: usize, args: usize) -> Self {
        Self {
            var_values: Vec::with_capacity(vars),
            arg_stack: Vec::with_capacity(args),
            call_frames: Vec::with_capacity(scopes),
            for_stack: Vec::with_capacity(4),
            str_arena: String::new(),
            str_spans: Vec::new(),
            vec2_arena: Vec::new(),
            vec3_arena: Vec::new(),
            tmp_str: String::new(),
            key_buf: String::new(),
            reg_f64: Vec::new(),
            reg_i64: Vec::new(),
            reg_bool: Vec::new(),
            reg_any: Vec::new(),
        }
    }

    #[inline(always)]
    pub(super) fn push_vec2(&mut self, v: [f64; 2]) -> VmValue {
        let idx = u32::try_from(self.vec2_arena.len()).expect("vec2 arena overflow");
        self.vec2_arena.push(v);
        VmValue::Vec2(idx)
    }

    #[inline(always)]
    pub(super) fn push_vec3(&mut self, v: [f64; 3]) -> VmValue {
        let idx = u32::try_from(self.vec3_arena.len()).expect("vec3 arena overflow");
        self.vec3_arena.push(v);
        VmValue::Vec3(idx)
    }

    #[inline]
    pub(super) fn finish_arena_str(&mut self, start: usize) -> VmValue {
        let len = self.str_arena.len() - start;
        let idx = u32::try_from(self.str_spans.len()).expect("owned string arena overflow");
        self.str_spans.push((
            u32::try_from(start).expect("str_arena offset overflow"),
            u32::try_from(len).expect("str_arena length overflow"),
        ));
        VmValue::OwnedStr(idx)
    }

    #[inline]
    pub(super) fn push_str_copy(&mut self, s: &str) -> VmValue {
        let start = self.str_arena.len();
        self.str_arena.push_str(s);
        self.finish_arena_str(start)
    }

    #[inline]
    pub(super) fn push_owned_str(&mut self, s: String) -> VmValue {
        self.push_str_copy(&s)
    }

    /// Clear transient entries while preserving heap capacities for reuse.
    #[inline]
    pub fn clear(&mut self) {
        self.var_values.clear();
        self.arg_stack.clear();
        self.call_frames.clear();
        self.for_stack.clear();
        self.str_arena.clear();
        self.str_spans.clear();
        self.vec2_arena.clear();
        self.vec3_arena.clear();
        self.tmp_str.clear();
        self.key_buf.clear();
        self.reg_f64.clear();
        self.reg_i64.clear();
        self.reg_bool.clear();
        self.reg_any.clear();
    }

    /// Clear transient entries and shrink oversized transient capacities back to bounded caps.
    pub(crate) fn clear_and_cap(&mut self) {
        const MAX_VAR_CAP: usize = 256;
        const MAX_ARG_CAP: usize = 128;
        const MAX_FRAME_CAP: usize = 64;
        const MAX_FOR_CAP: usize = 32;
        const MAX_STR_ARENA_CAP: usize = 4_096;
        const MAX_STR_SPANS_CAP: usize = 128;
        const MAX_VEC_ARENA_CAP: usize = 256;
        const MAX_TMP_STR_CAP: usize = 512;
        const MAX_KEY_CAP: usize = 128;
        self.clear();
        if self.var_values.capacity() > MAX_VAR_CAP {
            self.var_values.shrink_to_fit();
        }
        if self.arg_stack.capacity() > MAX_ARG_CAP {
            self.arg_stack.shrink_to_fit();
        }
        if self.call_frames.capacity() > MAX_FRAME_CAP {
            self.call_frames.shrink_to_fit();
        }
        if self.for_stack.capacity() > MAX_FOR_CAP {
            self.for_stack.shrink_to_fit();
        }
        if self.str_arena.capacity() > MAX_STR_ARENA_CAP {
            self.str_arena.shrink_to_fit();
        }
        if self.str_spans.capacity() > MAX_STR_SPANS_CAP {
            self.str_spans.shrink_to_fit();
        }
        if self.vec2_arena.capacity() > MAX_VEC_ARENA_CAP {
            self.vec2_arena.shrink_to_fit();
        }
        if self.vec3_arena.capacity() > MAX_VEC_ARENA_CAP {
            self.vec3_arena.shrink_to_fit();
        }
        if self.tmp_str.capacity() > MAX_TMP_STR_CAP {
            self.tmp_str.shrink_to_fit();
        }
        if self.key_buf.capacity() > MAX_KEY_CAP {
            self.key_buf.shrink_to_fit();
        }
        if self.reg_f64.capacity() > MAX_VAR_CAP {
            self.reg_f64.shrink_to_fit();
        }
        if self.reg_i64.capacity() > MAX_VAR_CAP {
            self.reg_i64.shrink_to_fit();
        }
        if self.reg_bool.capacity() > MAX_VAR_CAP {
            self.reg_bool.shrink_to_fit();
        }
        if self.reg_any.capacity() > MAX_VAR_CAP {
            self.reg_any.shrink_to_fit();
        }
    }

    pub(crate) fn capacities(&self) -> (usize, usize, usize) {
        (
            self.var_values.capacity(),
            self.call_frames.capacity(),
            self.arg_stack.capacity(),
        )
    }
}

struct Evaluator<'a, 'b, H: ScriptHost> {
    program: &'a BytecodeProgram,
    scratch: &'b mut EvalScratch,
    host: &'a mut H,
    rng_counter: u64,
}

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    fn new(program: &'a BytecodeProgram, host: &'a mut H, scratch: &'b mut EvalScratch) -> Self {
        Self {
            program,
            scratch,
            host,
            rng_counter: 0,
        }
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
}

/// Evaluate a parsed [`Program`] with strict fuel budgeting against `host`, reusing
/// `scratch` storage for lexical slots, flat value stack, and call frames.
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
    let bytecode = &program.bytecode;
    let mut eval = Evaluator::new(bytecode, host, scratch);
    let mut fuel_remaining = fuel_limit;
    let outcome = if !bytecode.has_top_statements {
        if let Some(fn_idx) = bytecode.on_tick_fn {
            let chunk = &bytecode.functions[fn_idx as usize];
            if let Some(reg_chunk) = chunk.reg.as_ref() {
                eval.run_reg_chunk(Some(fn_idx), reg_chunk, 1, &mut fuel_remaining)
            } else {
                eval.run_bytecode(Some(fn_idx), 1, &mut fuel_remaining)
            }
        } else {
            Ok(VmValue::Null)
        }
    } else if let Some(reg_chunk) = bytecode.top.reg.as_ref() {
        eval.run_reg_chunk(None, reg_chunk, 0, &mut fuel_remaining)
    } else {
        eval.run_bytecode(None, 0, &mut fuel_remaining)
    };
    let fuel_used = fuel_limit.saturating_sub(fuel_remaining);
    let result = match outcome {
        Ok(value) => Ok(EvalOutcome {
            value: value.into_script(&bytecode.strings, eval.scratch),
            fuel_used,
        }),
        Err(err) => Err((err, fuel_used)),
    };
    eval.scratch.clear();
    result
}

/// Reference legacy bytecode evaluator (bypasses typed unboxed register tier) for
/// exhaustive parity verification in unit tests.
#[cfg(test)]
pub(crate) fn evaluate_program_legacy_with_scratch<H: ScriptHost>(
    program: &Program,
    host: &mut H,
    fuel_limit: u32,
    scratch: &mut EvalScratch,
) -> Result<EvalOutcome, (EvalError, u32)> {
    scratch.clear();
    let bytecode = &program.bytecode;
    let mut eval = Evaluator::new(bytecode, host, scratch);
    let mut fuel_remaining = fuel_limit;
    let outcome = if !bytecode.has_top_statements {
        if let Some(fn_idx) = bytecode.on_tick_fn {
            eval.run_bytecode(Some(fn_idx), 1, &mut fuel_remaining)
        } else {
            Ok(VmValue::Null)
        }
    } else {
        eval.run_bytecode(None, 0, &mut fuel_remaining)
    };
    let fuel_used = fuel_limit.saturating_sub(fuel_remaining);
    let result = match outcome {
        Ok(value) => Ok(EvalOutcome {
            value: value.into_script(&bytecode.strings, eval.scratch),
            fuel_used,
        }),
        Err(err) => Err((err, fuel_used)),
    };
    eval.scratch.clear();
    result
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
