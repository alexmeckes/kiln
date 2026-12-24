//! Fast-path and fallback arithmetic, comparison, and numeric range-check helpers
//! for the bytecode VM evaluator.

use super::args::{compare_values, values_equal};
use super::errors::{err_div_zero, err_int_overflow, err_non_finite};
use super::{EvalError, EvalScratch, VmValue};
use crate::script_vm::bytecode::{BinKind, BytecodeChunk, CmpKind};
use crate::script_vm::parser::Span;
use crate::script_vm::{MAX_SAFE_INT, MAX_SCRIPT_STRING_BYTES, canonical_f64};

const MAX_SAFE_U64_SPAN: u64 = (MAX_SAFE_INT as u64) * 2;

#[inline(always)]
pub(super) fn eval_bin_val_f64(
    kind: BinKind,
    lhs: VmValue,
    rhs: f64,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (kind, lhs) {
        (BinKind::Add, VmValue::Float(a)) => {
            Ok(VmValue::Float(checked_f64_free(a + rhs, chunk, op_ip)?))
        }
        (BinKind::Sub, VmValue::Float(a)) => {
            Ok(VmValue::Float(checked_f64_free(a - rhs, chunk, op_ip)?))
        }
        (BinKind::Mul, VmValue::Float(a)) => {
            Ok(VmValue::Float(checked_f64_free(a * rhs, chunk, op_ip)?))
        }
        (BinKind::Mul, VmValue::Int(a)) => Ok(VmValue::Float(checked_f64_free(
            (a as f64) * rhs,
            chunk,
            op_ip,
        )?)),
        (BinKind::Div, VmValue::Float(a)) => {
            if rhs == 0.0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Float(checked_f64_free(a / rhs, chunk, op_ip)?))
        }
        (BinKind::Lt, VmValue::Float(a)) => Ok(VmValue::Bool(a < rhs)),
        (BinKind::Le, VmValue::Float(a)) => Ok(VmValue::Bool(a <= rhs)),
        (BinKind::Gt, VmValue::Float(a)) => Ok(VmValue::Bool(a > rhs)),
        (BinKind::Ge, VmValue::Float(a)) => Ok(VmValue::Bool(a >= rhs)),
        _ => eval_bin_slow(
            kind,
            lhs,
            VmValue::Float(rhs),
            strings,
            scratch,
            chunk,
            op_ip,
        ),
    }
}

#[inline(always)]
pub(super) fn eval_bin_f64_val(
    kind: BinKind,
    lhs: f64,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (kind, rhs) {
        (BinKind::Add, VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(lhs + b, chunk, op_ip)?))
        }
        (BinKind::Sub, VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(lhs - b, chunk, op_ip)?))
        }
        (BinKind::Mul, VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(lhs * b, chunk, op_ip)?))
        }
        (BinKind::Mul, VmValue::Int(b)) => Ok(VmValue::Float(checked_f64_free(
            lhs * (b as f64),
            chunk,
            op_ip,
        )?)),
        (BinKind::Div, VmValue::Float(b)) => {
            if b == 0.0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Float(checked_f64_free(lhs / b, chunk, op_ip)?))
        }
        _ => eval_bin_slow(
            kind,
            VmValue::Float(lhs),
            rhs,
            strings,
            scratch,
            chunk,
            op_ip,
        ),
    }
}

#[inline(always)]
pub(super) fn eval_bin_val_i64(
    kind: BinKind,
    lhs: VmValue,
    rhs: i64,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (kind, lhs) {
        (BinKind::Add, VmValue::Int(a)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_add(rhs),
            chunk,
            op_ip,
        )?)),
        (BinKind::Sub, VmValue::Int(a)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_sub(rhs),
            chunk,
            op_ip,
        )?)),
        (BinKind::Mul, VmValue::Int(a)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_mul(rhs),
            chunk,
            op_ip,
        )?)),
        (BinKind::Rem, VmValue::Int(a)) => {
            if rhs == 0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Int(checked_i64_free(
                a.checked_rem(rhs),
                chunk,
                op_ip,
            )?))
        }
        (BinKind::Eq, VmValue::Int(a)) => Ok(VmValue::Bool(a == rhs)),
        (BinKind::Ne, VmValue::Int(a)) => Ok(VmValue::Bool(a != rhs)),
        (BinKind::Lt, VmValue::Int(a)) => Ok(VmValue::Bool(a < rhs)),
        (BinKind::Le, VmValue::Int(a)) => Ok(VmValue::Bool(a <= rhs)),
        (BinKind::Gt, VmValue::Int(a)) => Ok(VmValue::Bool(a > rhs)),
        (BinKind::Ge, VmValue::Int(a)) => Ok(VmValue::Bool(a >= rhs)),
        _ => eval_bin_slow(kind, lhs, VmValue::Int(rhs), strings, scratch, chunk, op_ip),
    }
}

#[inline(always)]
pub(super) fn eval_cmp_val_i64(
    kind: CmpKind,
    lhs: VmValue,
    rhs: i64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    if let VmValue::Int(a) = lhs {
        return Ok(match kind {
            CmpKind::Eq => a == rhs,
            CmpKind::Ne => a != rhs,
            CmpKind::Lt => a < rhs,
            CmpKind::Le => a <= rhs,
            CmpKind::Gt => a > rhs,
            CmpKind::Ge => a >= rhs,
        });
    }
    eval_cmp_val_i64_slow(kind, lhs, rhs, chunk, op_ip)
}

#[cold]
#[inline(never)]
fn eval_cmp_val_i64_slow(
    kind: CmpKind,
    lhs: VmValue,
    rhs: i64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match (kind, lhs) {
        (CmpKind::Eq, VmValue::Float(a)) => Ok(a == (rhs as f64)),
        (CmpKind::Ne, VmValue::Float(a)) => Ok(a != (rhs as f64)),
        (CmpKind::Eq, _) => Ok(false),
        (CmpKind::Ne, _) => Ok(true),
        (_, VmValue::Float(a)) => {
            let rf = rhs as f64;
            Ok(match kind {
                CmpKind::Lt => a < rf,
                CmpKind::Le => a <= rf,
                CmpKind::Gt => a > rf,
                CmpKind::Ge => a >= rf,
                CmpKind::Eq | CmpKind::Ne => unreachable!(),
            })
        }
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and int", lhs.type_name()),
            Some(chunk.spans[op_ip]),
        )),
    }
}

#[inline(always)]
pub(super) fn eval_cmp_val_f64(
    kind: CmpKind,
    lhs: VmValue,
    rhs: f64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    if let VmValue::Float(a) = lhs {
        return Ok(match kind {
            CmpKind::Lt => a < rhs,
            CmpKind::Le => a <= rhs,
            CmpKind::Gt => a > rhs,
            CmpKind::Ge => a >= rhs,
            CmpKind::Eq => a == rhs,
            CmpKind::Ne => a != rhs,
        });
    }
    eval_cmp_val_f64_slow(kind, lhs, rhs, chunk, op_ip)
}

#[cold]
#[inline(never)]
fn eval_cmp_val_f64_slow(
    kind: CmpKind,
    lhs: VmValue,
    rhs: f64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match (kind, lhs) {
        (CmpKind::Eq, VmValue::Int(a)) => Ok((a as f64) == rhs),
        (CmpKind::Ne, VmValue::Int(a)) => Ok((a as f64) != rhs),
        (CmpKind::Eq, _) => Ok(false),
        (CmpKind::Ne, _) => Ok(true),
        (_, VmValue::Int(a)) => {
            let af = a as f64;
            Ok(match kind {
                CmpKind::Lt => af < rhs,
                CmpKind::Le => af <= rhs,
                CmpKind::Gt => af > rhs,
                CmpKind::Ge => af >= rhs,
                CmpKind::Eq | CmpKind::Ne => unreachable!(),
            })
        }
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and float", lhs.type_name()),
            Some(chunk.spans[op_ip]),
        )),
    }
}

#[inline(always)]
pub(super) fn eval_bin_fast(
    kind: BinKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (kind, lhs, rhs) {
        (BinKind::Add, VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a + b, chunk, op_ip)?))
        }
        (BinKind::Sub, VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a - b, chunk, op_ip)?))
        }
        (BinKind::Mul, VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a * b, chunk, op_ip)?))
        }
        (BinKind::Div, VmValue::Float(a), VmValue::Float(b)) => {
            if b == 0.0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Float(checked_f64_free(a / b, chunk, op_ip)?))
        }
        (BinKind::Add, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_add(b),
            chunk,
            op_ip,
        )?)),
        (BinKind::Sub, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_sub(b),
            chunk,
            op_ip,
        )?)),
        (BinKind::Mul, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_mul(b),
            chunk,
            op_ip,
        )?)),
        (BinKind::Mul, VmValue::Int(a), VmValue::Float(b)) => Ok(VmValue::Float(checked_f64_free(
            (a as f64) * b,
            chunk,
            op_ip,
        )?)),
        (BinKind::Mul, VmValue::Float(a), VmValue::Int(b)) => Ok(VmValue::Float(checked_f64_free(
            a * (b as f64),
            chunk,
            op_ip,
        )?)),
        (BinKind::Lt, VmValue::Float(a), VmValue::Float(b)) => Ok(VmValue::Bool(a < b)),
        (BinKind::Le, VmValue::Float(a), VmValue::Float(b)) => Ok(VmValue::Bool(a <= b)),
        (BinKind::Gt, VmValue::Float(a), VmValue::Float(b)) => Ok(VmValue::Bool(a > b)),
        (BinKind::Ge, VmValue::Float(a), VmValue::Float(b)) => Ok(VmValue::Bool(a >= b)),
        (BinKind::Lt, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Bool(a < b)),
        (BinKind::Le, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Bool(a <= b)),
        (BinKind::Gt, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Bool(a > b)),
        (BinKind::Ge, VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Bool(a >= b)),
        _ => eval_bin_slow(kind, lhs, rhs, strings, scratch, chunk, op_ip),
    }
}

#[cold]
#[inline(never)]
fn eval_bin_slow(
    kind: BinKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match kind {
        BinKind::Add => eval_add_fast(lhs, rhs, strings, scratch, chunk, op_ip),
        BinKind::Sub => eval_sub_fast(lhs, rhs, scratch, chunk, op_ip),
        BinKind::Mul => eval_mul_fast(lhs, rhs, scratch, chunk, op_ip),
        BinKind::Div => eval_div_fast(lhs, rhs, scratch, chunk, op_ip),
        BinKind::Rem => eval_rem_fast(lhs, rhs, chunk, op_ip),
        BinKind::Eq => Ok(VmValue::Bool(values_equal(&lhs, &rhs, strings, scratch))),
        BinKind::Ne => Ok(VmValue::Bool(!values_equal(&lhs, &rhs, strings, scratch))),
        BinKind::Lt => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Lt,
            lhs,
            rhs,
            strings,
            scratch,
            chunk,
            op_ip,
        )?)),
        BinKind::Le => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Le,
            lhs,
            rhs,
            strings,
            scratch,
            chunk,
            op_ip,
        )?)),
        BinKind::Gt => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Gt,
            lhs,
            rhs,
            strings,
            scratch,
            chunk,
            op_ip,
        )?)),
        BinKind::Ge => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Ge,
            lhs,
            rhs,
            strings,
            scratch,
            chunk,
            op_ip,
        )?)),
    }
}

#[inline(always)]
pub(super) fn eval_add_fast(
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a + b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_add(b),
            chunk,
            op_ip,
        )?)),
        _ => eval_add_slow(lhs, rhs, strings, scratch, chunk.spans[op_ip]),
    }
}

#[inline(always)]
pub(super) fn eval_sub_fast(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a - b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_sub(b),
            chunk,
            op_ip,
        )?)),
        _ => eval_sub_slow(lhs, rhs, scratch, chunk.spans[op_ip]),
    }
}

#[inline(always)]
pub(super) fn eval_mul_fast(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a * b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_mul(b),
            chunk,
            op_ip,
        )?)),
        (VmValue::Int(a), VmValue::Float(b)) => Ok(VmValue::Float(checked_f64_free(
            (a as f64) * b,
            chunk,
            op_ip,
        )?)),
        (VmValue::Float(a), VmValue::Int(b)) => Ok(VmValue::Float(checked_f64_free(
            a * (b as f64),
            chunk,
            op_ip,
        )?)),
        _ => eval_mul_slow(lhs, rhs, scratch, chunk.spans[op_ip]),
    }
}

#[cold]
#[inline(never)]
pub(super) fn eval_mul_fast_with_span(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span(a * b, span)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => match b.checked_mul(a) {
            Some(v) if (v.wrapping_add(MAX_SAFE_INT) as u64) <= MAX_SAFE_U64_SPAN => {
                Ok(VmValue::Int(v))
            }
            _ => Err(EvalError::int_overflow(Some(span))),
        },
        (VmValue::Int(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span((a as f64) * b, span)?))
        }
        (VmValue::Float(a), VmValue::Int(b)) => {
            Ok(VmValue::Float(checked_f64_span(a * (b as f64), span)?))
        }
        _ => eval_mul_slow(lhs, rhs, scratch, span),
    }
}

#[inline(always)]
pub(super) fn eval_div_fast(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            if b == 0.0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Float(checked_f64_free(a / b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => {
            if b == 0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Int(checked_i64_free(
                a.checked_div(b),
                chunk,
                op_ip,
            )?))
        }
        _ => eval_div_slow(lhs, rhs, scratch, chunk.spans[op_ip]),
    }
}

#[inline(always)]
pub(super) fn eval_rem_fast(
    lhs: VmValue,
    rhs: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Int(b)) => {
            if b == 0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Int(checked_i64_free(
                a.checked_rem(b),
                chunk,
                op_ip,
            )?))
        }
        _ => eval_rem_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline(always)]
pub(super) fn eval_cmp_fast(
    kind: CmpKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Int(b)) => Ok(match kind {
            CmpKind::Eq => a == b,
            CmpKind::Ne => a != b,
            CmpKind::Lt => a < b,
            CmpKind::Le => a <= b,
            CmpKind::Gt => a > b,
            CmpKind::Ge => a >= b,
        }),
        (VmValue::Float(a), VmValue::Float(b)) => Ok(match kind {
            CmpKind::Eq => a == b,
            CmpKind::Ne => a != b,
            CmpKind::Lt => a < b,
            CmpKind::Le => a <= b,
            CmpKind::Gt => a > b,
            CmpKind::Ge => a >= b,
        }),
        _ => eval_cmp_slow(kind, lhs, rhs, strings, scratch, chunk, op_ip),
    }
}

#[cold]
#[inline(never)]
fn eval_cmp_slow(
    kind: CmpKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match kind {
        CmpKind::Eq => Ok(values_equal(&lhs, &rhs, strings, scratch)),
        CmpKind::Ne => Ok(!values_equal(&lhs, &rhs, strings, scratch)),
        _ => {
            let ord = compare_values(&lhs, &rhs, strings, scratch, chunk.spans[op_ip])?;
            Ok(match kind {
                CmpKind::Lt => ord.is_lt(),
                CmpKind::Le => ord.is_le(),
                CmpKind::Gt => ord.is_gt(),
                CmpKind::Ge => ord.is_ge(),
                CmpKind::Eq | CmpKind::Ne => unreachable!(),
            })
        }
    }
}

#[inline(always)]
pub(super) fn eval_neg_fast(
    val: VmValue,
    scratch: &mut EvalScratch,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match val {
        VmValue::Float(f) => Ok(VmValue::Float(checked_f64_free(-f, chunk, op_ip)?)),
        VmValue::Int(i) => Ok(VmValue::Int(checked_i64_free(
            i.checked_neg(),
            chunk,
            op_ip,
        )?)),
        _ => eval_neg_slow(val, scratch, chunk.spans[op_ip]),
    }
}

#[cold]
#[inline(never)]
fn eval_neg_slow(
    val: VmValue,
    scratch: &mut EvalScratch,
    span: Span,
) -> Result<VmValue, EvalError> {
    match val {
        VmValue::Vec2(idx) => {
            let [x, y] = scratch.vec2_arena[idx as usize];
            let res = [checked_f64_span(-x, span)?, checked_f64_span(-y, span)?];
            Ok(scratch.push_vec2(res))
        }
        VmValue::Vec3(idx) => {
            let [x, y, z] = scratch.vec3_arena[idx as usize];
            let res = [
                checked_f64_span(-x, span)?,
                checked_f64_span(-y, span)?,
                checked_f64_span(-z, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        other => Err(EvalError::type_error(
            format!("cannot negate value of type {}", other.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_add_slow(
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    scratch: &mut EvalScratch,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span((a as f64) + b, span)?))
        }
        (VmValue::Float(a), VmValue::Int(b)) => {
            Ok(VmValue::Float(checked_f64_span(a + (b as f64), span)?))
        }
        (a, b)
            if a.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                .is_some()
                && b.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                    .is_some() =>
        {
            let a_len = a
                .as_str(strings, &scratch.str_arena, &scratch.str_spans)
                .unwrap()
                .len();
            let b_len = b
                .as_str(strings, &scratch.str_arena, &scratch.str_spans)
                .unwrap()
                .len();
            let total = a_len + b_len;
            if total > MAX_SCRIPT_STRING_BYTES {
                return Err(EvalError::host_error(
                    format!("string concatenation exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                    Some(span),
                ));
            }
            if !matches!(a, VmValue::OwnedStr(_)) && !matches!(b, VmValue::OwnedStr(_)) {
                let a_str = match a {
                    VmValue::LitStr(i) => strings[i as usize].as_ref(),
                    VmValue::StaticStr(id) => id.as_str(),
                    _ => unreachable!(),
                };
                let b_str = match b {
                    VmValue::LitStr(i) => strings[i as usize].as_ref(),
                    VmValue::StaticStr(id) => id.as_str(),
                    _ => unreachable!(),
                };
                let start = scratch.str_arena.len();
                scratch.str_arena.push_str(a_str);
                scratch.str_arena.push_str(b_str);
                Ok(scratch.finish_arena_str(start))
            } else {
                scratch.tmp_str.clear();
                scratch.tmp_str.push_str(
                    a.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                        .unwrap(),
                );
                scratch.tmp_str.push_str(
                    b.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                        .unwrap(),
                );
                let start = scratch.str_arena.len();
                scratch.str_arena.push_str(&scratch.tmp_str);
                Ok(scratch.finish_arena_str(start))
            }
        }
        (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
            let [ax, ay] = scratch.vec2_arena[ai as usize];
            let [bx, by] = scratch.vec2_arena[bi as usize];
            let res = [
                checked_f64_span(ax + bx, span)?,
                checked_f64_span(ay + by, span)?,
            ];
            Ok(scratch.push_vec2(res))
        }
        (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
            let [ax, ay, az] = scratch.vec3_arena[ai as usize];
            let [bx, by, bz] = scratch.vec3_arena[bi as usize];
            let res = [
                checked_f64_span(ax + bx, span)?,
                checked_f64_span(ay + by, span)?,
                checked_f64_span(az + bz, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot add {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_sub_slow(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span((a as f64) - b, span)?))
        }
        (VmValue::Float(a), VmValue::Int(b)) => {
            Ok(VmValue::Float(checked_f64_span(a - (b as f64), span)?))
        }
        (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
            let [ax, ay] = scratch.vec2_arena[ai as usize];
            let [bx, by] = scratch.vec2_arena[bi as usize];
            let res = [
                checked_f64_span(ax - bx, span)?,
                checked_f64_span(ay - by, span)?,
            ];
            Ok(scratch.push_vec2(res))
        }
        (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
            let [ax, ay, az] = scratch.vec3_arena[ai as usize];
            let [bx, by, bz] = scratch.vec3_arena[bi as usize];
            let res = [
                checked_f64_span(ax - bx, span)?,
                checked_f64_span(ay - by, span)?,
                checked_f64_span(az - bz, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot subtract {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_mul_slow(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
            let [ax, ay] = scratch.vec2_arena[ai as usize];
            let [bx, by] = scratch.vec2_arena[bi as usize];
            let res = [
                checked_f64_span(ax * bx, span)?,
                checked_f64_span(ay * by, span)?,
            ];
            Ok(scratch.push_vec2(res))
        }
        (VmValue::Vec2(ai), scalar) | (scalar, VmValue::Vec2(ai)) if scalar.as_f64().is_some() => {
            let [ax, ay] = scratch.vec2_arena[ai as usize];
            let s = scalar.as_f64().unwrap();
            let res = [
                checked_f64_span(ax * s, span)?,
                checked_f64_span(ay * s, span)?,
            ];
            Ok(scratch.push_vec2(res))
        }
        (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
            let [ax, ay, az] = scratch.vec3_arena[ai as usize];
            let [bx, by, bz] = scratch.vec3_arena[bi as usize];
            let res = [
                checked_f64_span(ax * bx, span)?,
                checked_f64_span(ay * by, span)?,
                checked_f64_span(az * bz, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        (VmValue::Vec3(ai), scalar) | (scalar, VmValue::Vec3(ai)) if scalar.as_f64().is_some() => {
            let [ax, ay, az] = scratch.vec3_arena[ai as usize];
            let s = scalar.as_f64().unwrap();
            let res = [
                checked_f64_span(ax * s, span)?,
                checked_f64_span(ay * s, span)?,
                checked_f64_span(az * s, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot multiply {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_div_slow(
    lhs: VmValue,
    rhs: VmValue,
    scratch: &mut EvalScratch,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
            let denom = b.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Float(checked_f64_span(
                a.as_f64().unwrap() / denom,
                span,
            )?))
        }
        (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
            let [ax, ay] = scratch.vec2_arena[ai as usize];
            let [bx, by] = scratch.vec2_arena[bi as usize];
            if bx == 0.0 || by == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            let res = [
                checked_f64_span(ax / bx, span)?,
                checked_f64_span(ay / by, span)?,
            ];
            Ok(scratch.push_vec2(res))
        }
        (VmValue::Vec2(ai), scalar) if scalar.as_f64().is_some() => {
            let [ax, ay] = scratch.vec2_arena[ai as usize];
            let denom = scalar.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            let res = [
                checked_f64_span(ax / denom, span)?,
                checked_f64_span(ay / denom, span)?,
            ];
            Ok(scratch.push_vec2(res))
        }
        (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
            let [ax, ay, az] = scratch.vec3_arena[ai as usize];
            let [bx, by, bz] = scratch.vec3_arena[bi as usize];
            if bx == 0.0 || by == 0.0 || bz == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            let res = [
                checked_f64_span(ax / bx, span)?,
                checked_f64_span(ay / by, span)?,
                checked_f64_span(az / bz, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        (VmValue::Vec3(ai), scalar) if scalar.as_f64().is_some() => {
            let [ax, ay, az] = scratch.vec3_arena[ai as usize];
            let denom = scalar.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            let res = [
                checked_f64_span(ax / denom, span)?,
                checked_f64_span(ay / denom, span)?,
                checked_f64_span(az / denom, span)?,
            ];
            Ok(scratch.push_vec3(res))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot divide {} by {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_rem_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    if let (Some(af), Some(bf)) = (lhs.as_f64(), rhs.as_f64()) {
        if bf == 0.0 {
            return Err(EvalError::div_by_zero(Some(span)));
        }
        Ok(VmValue::Float(checked_f64_span(libm::fmod(af, bf), span)?))
    } else {
        Err(EvalError::type_error(
            format!(
                "cannot compute remainder of {} and {}",
                lhs.type_name(),
                rhs.type_name()
            ),
            Some(span),
        ))
    }
}

#[inline(always)]
pub(super) fn checked_f64_free(
    value: f64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<f64, EvalError> {
    if crate::script_vm::is_finite_wire_f64(value) {
        Ok(canonical_f64(value))
    } else {
        Err(err_non_finite(chunk, op_ip))
    }
}

#[inline(always)]
pub(super) fn checked_i64_free(
    value: Option<i64>,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<i64, EvalError> {
    if let Some(v) = value
        && (v.wrapping_add(MAX_SAFE_INT) as u64) <= MAX_SAFE_U64_SPAN
    {
        Ok(v)
    } else {
        Err(err_int_overflow(chunk, op_ip))
    }
}

#[inline]
pub(super) fn checked_f64_span(value: f64, span: Span) -> Result<f64, EvalError> {
    if crate::script_vm::is_finite_wire_f64(value) {
        Ok(canonical_f64(value))
    } else {
        Err(EvalError::non_finite(
            "floating-point result is NaN, infinite, or exceeds wire bounds",
            Some(span),
        ))
    }
}
