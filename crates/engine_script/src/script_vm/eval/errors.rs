//! Outlined cold error constructors kept out of `run_bytecode` so the main dispatch
//! loop stays I-cache dense.

use super::{EvalError, VmValue};
use crate::script_vm::bytecode::BytecodeChunk;
use crate::script_vm::parser::Span;

#[cold]
#[inline(never)]
pub(super) fn fused_span_at(chunk: &BytecodeChunk, op_ip: usize, slot: usize) -> Span {
    let key = op_ip as u16;
    chunk
        .fused_spans
        .binary_search_by_key(&key, |entry| entry.op_ip)
        .map(|idx| chunk.fused_spans[idx].spans[slot])
        .unwrap_or_else(|_| chunk.spans[op_ip])
}

// --- Outlined cold error constructors (keep `run_bytecode` I-cache dense!) ---

#[cold]
#[inline(never)]
pub(super) fn err_fuel_single(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::fuel_exhausted(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
pub(super) fn err_fuel_fused(chunk: &BytecodeChunk, op_ip: usize, rem_fuel: u32) -> EvalError {
    EvalError::fuel_exhausted(Some(fused_span_at(chunk, op_ip, rem_fuel as usize)))
}

#[cold]
#[inline(never)]
pub(super) fn err_non_finite(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::non_finite(
        "floating-point result is NaN, infinite, or exceeds wire bounds",
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_non_finite_fused_slot(
    chunk: &BytecodeChunk,
    op_ip: usize,
    slot: usize,
) -> EvalError {
    EvalError::non_finite(
        "floating-point result is NaN, infinite, or exceeds wire bounds",
        Some(fused_span_at(chunk, op_ip, slot)),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_int_overflow(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::int_overflow(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
pub(super) fn err_div_zero(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::div_by_zero(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
pub(super) fn err_call_depth(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::call_depth(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
pub(super) fn err_fn_arity(
    name: &str,
    expected: usize,
    got: usize,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    EvalError::arity_error(name, &expected.to_string(), got, Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
pub(super) fn err_not_type(val: VmValue, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::type_error(
        format!("operator '!' requires bool, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_field_axis(
    val: VmValue,
    axis: u8,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    let field = match axis {
        0 => "x",
        1 => "y",
        _ => "z",
    };
    EvalError::type_error(
        format!("value of type {} has no field '.{field}'", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_field_unknown(
    val: VmValue,
    name: &str,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    EvalError::type_error(
        format!("value of type {} has no field '.{name}'", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_cond_type(
    kind: &str,
    val: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    EvalError::type_error(
        format!("'{kind}' condition must be bool, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_logic_type(
    op: &str,
    val: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    EvalError::type_error(
        format!("operator '{op}' requires bool, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_for_bound(
    which: &str,
    val: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    EvalError::type_error(
        format!("'for' range {which} must be int, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_unknown_ident(name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_unknown_ident",
        format!("unknown variable '{name}'"),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_assign_unknown(name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_unknown_ident",
        format!("cannot assign to undeclared variable '{name}'"),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_unknown_fn(name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_unknown_ident",
        format!("unknown function or builtin '{name}'"),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
pub(super) fn err_outside_loop(kind: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_control_flow",
        format!("'{kind}' used outside of a loop"),
        Some(chunk.spans[op_ip]),
    )
}
