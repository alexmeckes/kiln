//! Fast-path and fallback arithmetic, comparison, and numeric range-check helpers
//! for the bytecode VM evaluator.

use super::args::{compare_values, values_equal};
use super::errors::{err_div_zero, err_int_overflow, err_non_finite};
use super::{EvalError, EvalScratch, VmValue};
use crate::script_vm::bytecode::{BinKind, BytecodeChunk, CmpKind};
use crate::script_vm::parser::Span;
use crate::script_vm::{MAX_SCRIPT_STRING_BYTES, canonical_f64};

#[inline]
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
        (BinKind::Lt, VmValue::Float(a)) => Ok(VmValue::Bool(a.total_cmp(&rhs).is_lt())),
        (BinKind::Le, VmValue::Float(a)) => Ok(VmValue::Bool(a.total_cmp(&rhs).is_le())),
        (BinKind::Gt, VmValue::Float(a)) => Ok(VmValue::Bool(a.total_cmp(&rhs).is_gt())),
        (BinKind::Ge, VmValue::Float(a)) => Ok(VmValue::Bool(a.total_cmp(&rhs).is_ge())),
        _ => eval_bin_fast(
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

#[inline]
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
        _ => eval_bin_fast(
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

#[inline]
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
        _ => eval_bin_fast(kind, lhs, VmValue::Int(rhs), strings, scratch, chunk, op_ip),
    }
}

#[inline]
pub(super) fn eval_cmp_val_i64(
    kind: CmpKind,
    lhs: VmValue,
    rhs: i64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match (kind, lhs) {
        (CmpKind::Eq, VmValue::Int(a)) => Ok(a == rhs),
        (CmpKind::Ne, VmValue::Int(a)) => Ok(a != rhs),
        (CmpKind::Lt, VmValue::Int(a)) => Ok(a < rhs),
        (CmpKind::Le, VmValue::Int(a)) => Ok(a <= rhs),
        (CmpKind::Gt, VmValue::Int(a)) => Ok(a > rhs),
        (CmpKind::Ge, VmValue::Int(a)) => Ok(a >= rhs),
        (CmpKind::Eq, VmValue::Float(a)) => Ok(a == (rhs as f64)),
        (CmpKind::Ne, VmValue::Float(a)) => Ok(a != (rhs as f64)),
        (CmpKind::Eq, _) => Ok(false),
        (CmpKind::Ne, _) => Ok(true),
        (_, VmValue::Float(a)) => {
            let ord = a.total_cmp(&(rhs as f64));
            Ok(match kind {
                CmpKind::Lt => ord.is_lt(),
                CmpKind::Le => ord.is_le(),
                CmpKind::Gt => ord.is_gt(),
                CmpKind::Ge => ord.is_ge(),
                CmpKind::Eq | CmpKind::Ne => unreachable!(),
            })
        }
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and int", lhs.type_name()),
            Some(chunk.spans[op_ip]),
        )),
    }
}

#[inline]
pub(super) fn eval_cmp_val_f64(
    kind: CmpKind,
    lhs: VmValue,
    rhs: f64,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match (kind, lhs) {
        (CmpKind::Lt, VmValue::Float(a)) => Ok(a.total_cmp(&rhs).is_lt()),
        (CmpKind::Le, VmValue::Float(a)) => Ok(a.total_cmp(&rhs).is_le()),
        (CmpKind::Gt, VmValue::Float(a)) => Ok(a.total_cmp(&rhs).is_gt()),
        (CmpKind::Ge, VmValue::Float(a)) => Ok(a.total_cmp(&rhs).is_ge()),
        (CmpKind::Eq, VmValue::Float(a)) => Ok(a == rhs),
        (CmpKind::Ne, VmValue::Float(a)) => Ok(a != rhs),
        (CmpKind::Eq, VmValue::Int(a)) => Ok((a as f64) == rhs),
        (CmpKind::Ne, VmValue::Int(a)) => Ok((a as f64) != rhs),
        (CmpKind::Eq, _) => Ok(false),
        (CmpKind::Ne, _) => Ok(true),
        (_, VmValue::Int(a)) => {
            let ord = (a as f64).total_cmp(&rhs);
            Ok(match kind {
                CmpKind::Lt => ord.is_lt(),
                CmpKind::Le => ord.is_le(),
                CmpKind::Gt => ord.is_gt(),
                CmpKind::Ge => ord.is_ge(),
                CmpKind::Eq | CmpKind::Ne => unreachable!(),
            })
        }
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and float", lhs.type_name()),
            Some(chunk.spans[op_ip]),
        )),
    }
}

#[inline]
pub(super) fn eval_bin_fast(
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
        BinKind::Sub => eval_sub_fast(lhs, rhs, chunk, op_ip),
        BinKind::Mul => eval_mul_fast(lhs, rhs, chunk, op_ip),
        BinKind::Div => eval_div_fast(lhs, rhs, chunk, op_ip),
        BinKind::Rem => eval_rem_fast(lhs, rhs, chunk, op_ip),
        BinKind::Eq => Ok(VmValue::Bool(values_equal(
            &lhs,
            &rhs,
            strings,
            &scratch.str_arena,
            &scratch.str_spans,
        ))),
        BinKind::Ne => Ok(VmValue::Bool(!values_equal(
            &lhs,
            &rhs,
            strings,
            &scratch.str_arena,
            &scratch.str_spans,
        ))),
        BinKind::Lt => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Lt,
            lhs,
            rhs,
            strings,
            (&scratch.str_arena, &scratch.str_spans),
            chunk,
            op_ip,
        )?)),
        BinKind::Le => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Le,
            lhs,
            rhs,
            strings,
            (&scratch.str_arena, &scratch.str_spans),
            chunk,
            op_ip,
        )?)),
        BinKind::Gt => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Gt,
            lhs,
            rhs,
            strings,
            (&scratch.str_arena, &scratch.str_spans),
            chunk,
            op_ip,
        )?)),
        BinKind::Ge => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Ge,
            lhs,
            rhs,
            strings,
            (&scratch.str_arena, &scratch.str_spans),
            chunk,
            op_ip,
        )?)),
    }
}

#[inline]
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

#[inline]
pub(super) fn eval_sub_fast(
    lhs: VmValue,
    rhs: VmValue,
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
        _ => eval_sub_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline]
pub(super) fn eval_mul_fast(
    lhs: VmValue,
    rhs: VmValue,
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
        _ => eval_mul_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[cold]
#[inline(never)]
pub(super) fn eval_mul_fast_with_span(
    lhs: VmValue,
    rhs: VmValue,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span(a * b, span)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => match b.checked_mul(a) {
            Some(v)
                if (-crate::script_vm::MAX_SAFE_INT..=crate::script_vm::MAX_SAFE_INT)
                    .contains(&v) =>
            {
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
        _ => eval_mul_slow(lhs, rhs, span),
    }
}

#[inline]
pub(super) fn eval_div_fast(
    lhs: VmValue,
    rhs: VmValue,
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
        _ => eval_div_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline]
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

#[inline]
pub(super) fn eval_cmp_fast(
    kind: CmpKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    arena: (&str, &[(u32, u32)]),
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    let (str_arena, str_spans) = arena;
    match (kind, lhs, rhs) {
        (CmpKind::Eq, _, _) => Ok(values_equal(&lhs, &rhs, strings, str_arena, str_spans)),
        (CmpKind::Ne, _, _) => Ok(!values_equal(&lhs, &rhs, strings, str_arena, str_spans)),
        (CmpKind::Lt, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_lt()),
        (CmpKind::Le, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_le()),
        (CmpKind::Gt, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_gt()),
        (CmpKind::Ge, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_ge()),
        (CmpKind::Lt, VmValue::Int(a), VmValue::Int(b)) => Ok(a < b),
        (CmpKind::Le, VmValue::Int(a), VmValue::Int(b)) => Ok(a <= b),
        (CmpKind::Gt, VmValue::Int(a), VmValue::Int(b)) => Ok(a > b),
        (CmpKind::Ge, VmValue::Int(a), VmValue::Int(b)) => Ok(a >= b),
        _ => {
            let ord = compare_values(
                &lhs,
                &rhs,
                strings,
                str_arena,
                str_spans,
                chunk.spans[op_ip],
            )?;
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

#[inline]
pub(super) fn eval_neg_fast(
    val: VmValue,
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
        _ => eval_neg_slow(val, chunk.spans[op_ip]),
    }
}

#[cold]
#[inline(never)]
fn eval_neg_slow(val: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match val {
        VmValue::Vec2([x, y]) => Ok(VmValue::Vec2([
            checked_f64_span(-x, span)?,
            checked_f64_span(-y, span)?,
        ])),
        VmValue::Vec3([x, y, z]) => Ok(VmValue::Vec3([
            checked_f64_span(-x, span)?,
            checked_f64_span(-y, span)?,
            checked_f64_span(-z, span)?,
        ])),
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
            // Zero-alloc concatenation into `scratch.str_arena` using `scratch.tmp_str`
            // whenever either operand already lives in `str_arena`.
            if !matches!(a, VmValue::OwnedStr(_)) && !matches!(b, VmValue::OwnedStr(_)) {
                let a_str = match a {
                    VmValue::LitStr(i) => strings[i as usize].as_ref(),
                    VmValue::StaticStr(s) => s,
                    _ => unreachable!(),
                };
                let b_str = match b {
                    VmValue::LitStr(i) => strings[i as usize].as_ref(),
                    VmValue::StaticStr(s) => s,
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
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
            checked_f64_span(ax + bx, span)?,
            checked_f64_span(ay + by, span)?,
        ])),
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
            checked_f64_span(ax + bx, span)?,
            checked_f64_span(ay + by, span)?,
            checked_f64_span(az + bz, span)?,
        ])),
        (a, b) => Err(EvalError::type_error(
            format!("cannot add {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_sub_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span((a as f64) - b, span)?))
        }
        (VmValue::Float(a), VmValue::Int(b)) => {
            Ok(VmValue::Float(checked_f64_span(a - (b as f64), span)?))
        }
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
            checked_f64_span(ax - bx, span)?,
            checked_f64_span(ay - by, span)?,
        ])),
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
            checked_f64_span(ax - bx, span)?,
            checked_f64_span(ay - by, span)?,
            checked_f64_span(az - bz, span)?,
        ])),
        (a, b) => Err(EvalError::type_error(
            format!("cannot subtract {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_mul_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
            checked_f64_span(ax * bx, span)?,
            checked_f64_span(ay * by, span)?,
        ])),
        (VmValue::Vec2([ax, ay]), scalar) | (scalar, VmValue::Vec2([ax, ay]))
            if scalar.as_f64().is_some() =>
        {
            let s = scalar.as_f64().unwrap();
            Ok(VmValue::Vec2([
                checked_f64_span(ax * s, span)?,
                checked_f64_span(ay * s, span)?,
            ]))
        }
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
            checked_f64_span(ax * bx, span)?,
            checked_f64_span(ay * by, span)?,
            checked_f64_span(az * bz, span)?,
        ])),
        (VmValue::Vec3([ax, ay, az]), scalar) | (scalar, VmValue::Vec3([ax, ay, az]))
            if scalar.as_f64().is_some() =>
        {
            let s = scalar.as_f64().unwrap();
            Ok(VmValue::Vec3([
                checked_f64_span(ax * s, span)?,
                checked_f64_span(ay * s, span)?,
                checked_f64_span(az * s, span)?,
            ]))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot multiply {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_div_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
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
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => {
            if bx == 0.0 || by == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec2([
                checked_f64_span(ax / bx, span)?,
                checked_f64_span(ay / by, span)?,
            ]))
        }
        (VmValue::Vec2([ax, ay]), scalar) if scalar.as_f64().is_some() => {
            let denom = scalar.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec2([
                checked_f64_span(ax / denom, span)?,
                checked_f64_span(ay / denom, span)?,
            ]))
        }
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => {
            if bx == 0.0 || by == 0.0 || bz == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec3([
                checked_f64_span(ax / bx, span)?,
                checked_f64_span(ay / by, span)?,
                checked_f64_span(az / bz, span)?,
            ]))
        }
        (VmValue::Vec3([ax, ay, az]), scalar) if scalar.as_f64().is_some() => {
            let denom = scalar.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec3([
                checked_f64_span(ax / denom, span)?,
                checked_f64_span(ay / denom, span)?,
                checked_f64_span(az / denom, span)?,
            ]))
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

#[inline]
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

#[inline]
pub(super) fn checked_i64_free(
    value: Option<i64>,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<i64, EvalError> {
    match value {
        Some(v)
            if (-crate::script_vm::MAX_SAFE_INT..=crate::script_vm::MAX_SAFE_INT).contains(&v) =>
        {
            Ok(v)
        }
        _ => Err(err_int_overflow(chunk, op_ip)),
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
