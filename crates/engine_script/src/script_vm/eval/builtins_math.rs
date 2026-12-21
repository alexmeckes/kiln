//! Deterministic `libm` scalar math, easing, interpolation, and vector builtins.

use super::expr::{
    expect_1_num, expect_2_nums, expect_3_nums, expect_4_nums, expect_5_nums, shortest_angle_delta,
};
use super::{EvalError, Evaluator, ScriptHost};
use crate::script_vm::parser::Span;
use crate::script_vm::{ScriptValue, canonical_f64};

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn try_call_math_builtin(
        &mut self,
        name: &str,
        arg_base: usize,
        span: Span,
    ) -> Option<Result<ScriptValue, EvalError>> {
        let mut unknown = false;
        let res: Result<ScriptValue, EvalError> = (|| {
            let args = &self.scratch.arg_stack[arg_base..];
            match name {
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

                _ => {
                    unknown = true;
                    Ok(ScriptValue::Null)
                }
            }
        })();
        if unknown { None } else { Some(res) }
    }
}
