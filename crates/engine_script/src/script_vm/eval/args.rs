//! Value comparison and builtin argument validation helpers for the script VM evaluator.

use super::{EvalError, EvalScratch, VmValue};
use crate::script_vm::parser::Span;

#[inline]
pub(super) fn values_equal(
    a: &VmValue,
    b: &VmValue,
    strings: &[Box<str>],
    scratch: &EvalScratch,
) -> bool {
    match (*a, *b) {
        (VmValue::Null, VmValue::Null) => true,
        (VmValue::Bool(x), VmValue::Bool(y)) => x == y,
        (VmValue::Int(x), VmValue::Int(y)) => x == y,
        (VmValue::Float(x), VmValue::Float(y)) => x == y,
        (VmValue::Int(x), VmValue::Float(y)) => (x as f64) == y,
        (VmValue::Float(x), VmValue::Int(y)) => x == (y as f64),
        (VmValue::LitStr(x), VmValue::LitStr(y)) => x == y,
        (VmValue::StaticStr(x), VmValue::StaticStr(y)) => x == y,
        (x, y)
            if x.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                .is_some()
                && y.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                    .is_some() =>
        {
            x.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                == y.as_str(strings, &scratch.str_arena, &scratch.str_spans)
        }
        (VmValue::Vec2(x), VmValue::Vec2(y)) => {
            scratch.vec2_arena[x as usize] == scratch.vec2_arena[y as usize]
        }
        (VmValue::Vec3(x), VmValue::Vec3(y)) => {
            scratch.vec3_arena[x as usize] == scratch.vec3_arena[y as usize]
        }
        _ => false,
    }
}

#[cold]
#[inline(never)]
pub(super) fn compare_values(
    a: &VmValue,
    b: &VmValue,
    strings: &[Box<str>],
    scratch: &EvalScratch,
    span: Span,
) -> Result<std::cmp::Ordering, EvalError> {
    match (*a, *b) {
        (VmValue::Int(x), VmValue::Int(y)) => Ok(x.cmp(&y)),
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            Ok(x.as_f64().unwrap().total_cmp(&y.as_f64().unwrap()))
        }
        (x, y)
            if x.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                .is_some()
                && y.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                    .is_some() =>
        {
            Ok(x.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                .unwrap()
                .cmp(
                    y.as_str(strings, &scratch.str_arena, &scratch.str_spans)
                        .unwrap(),
                ))
        }
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[inline]
pub(super) fn expect_0(name: &str, args: &[VmValue], span: Span) -> Result<(), EvalError> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(EvalError::arity_error(name, "0", args.len(), Some(span)))
    }
}

#[inline]
pub(super) fn expect_1_num(name: &str, args: &[VmValue], span: Span) -> Result<f64, EvalError> {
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

#[inline]
pub(super) fn expect_2_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<(f64, f64), EvalError> {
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

#[inline]
pub(super) fn expect_3_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_4_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_5_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_n_nums<const N: usize>(
    name: &str,
    args: &[VmValue],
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

pub(super) fn shortest_angle_delta(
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

#[inline]
pub(super) fn expect_vec3_or_3_nums(
    name: &str,
    args: &[VmValue],
    vec3_arena: &[[f64; 3]],
    span: Span,
) -> Result<[f64; 3], EvalError> {
    if args.len() == 1 {
        if let VmValue::Vec3(idx) = args[0] {
            return Ok(vec3_arena[idx as usize]);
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

#[inline]
pub(super) fn expect_1_str<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    str_arena: &'a str,
    str_spans: &[(u32, u32)],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0]
        .as_str(strings, str_arena, str_spans)
        .ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() requires str argument, got {}",
                    args[0].type_name()
                ),
                Some(span),
            )
        })
}

#[inline]
pub(super) fn expect_opt_1_str_or_self<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    str_arena: &'a str,
    str_spans: &[(u32, u32)],
    self_id: &'a str,
    span: Span,
) -> Result<&'a str, EvalError> {
    match args.len() {
        0 => Ok(self_id),
        1 => args[0]
            .as_str(strings, str_arena, str_spans)
            .ok_or_else(|| {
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

#[inline]
pub(super) fn expect_key_arg<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    str_arena: &'a str,
    str_spans: &[(u32, u32)],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.is_empty() || args.len() > 2 {
        return Err(EvalError::arity_error(
            name,
            "1 or 2",
            args.len(),
            Some(span),
        ));
    }
    args[0]
        .as_str(strings, str_arena, str_spans)
        .ok_or_else(|| {
            EvalError::type_error(
                format!("{name}() key must be str, got {}", args[0].type_name()),
                Some(span),
            )
        })
}
