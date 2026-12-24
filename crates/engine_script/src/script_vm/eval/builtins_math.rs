//! Deterministic `libm` scalar math, easing, interpolation, and vector builtins.

use super::args::{
    expect_1_num, expect_2_nums, expect_3_nums, expect_4_nums, expect_5_nums, shortest_angle_delta,
};
use super::{EvalError, Evaluator, ScriptHost, VmValue};
use crate::script_vm::canonical_f64;
use crate::script_vm::compiler::MathBuiltin;
use crate::script_vm::parser::Span;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn call_math_builtin(
        &mut self,
        builtin: MathBuiltin,
        arg_base: usize,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        let name = builtin.name();
        let args = &self.scratch.arg_stack[arg_base..];
        match builtin {
            MathBuiltin::Sin => {
                let x = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(libm::sin(x), Some(span))?))
            }
            MathBuiltin::Cos => {
                let x = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(libm::cos(x), Some(span))?))
            }
            MathBuiltin::Tan => {
                let x = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(libm::tan(x), Some(span))?))
            }
            MathBuiltin::Atan2 => {
                let (y, x) = expect_2_nums(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    libm::atan2(y, x),
                    Some(span),
                )?))
            }
            MathBuiltin::Sqrt => {
                let x = expect_1_num(name, args, span)?;
                if x < 0.0 {
                    return Err(EvalError::non_finite(
                        "sqrt argument must be non-negative",
                        Some(span),
                    ));
                }
                Ok(VmValue::Float(Self::checked_f64(
                    libm::sqrt(x),
                    Some(span),
                )?))
            }
            MathBuiltin::Abs => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    VmValue::Int(i) => Ok(VmValue::Int(Self::checked_i64(
                        i.checked_abs(),
                        Some(span),
                    )?)),
                    VmValue::Float(f) => Ok(VmValue::Float(Self::checked_f64(
                        libm::fabs(f),
                        Some(span),
                    )?)),
                    ref other => Err(EvalError::type_error(
                        format!("abs() requires int or float, got {}", other.type_name()),
                        Some(span),
                    )),
                }
            }
            MathBuiltin::Min => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int((*a).min(*b))),
                    (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                        let af = a.as_f64().unwrap();
                        let bf = b.as_f64().unwrap();
                        Ok(VmValue::Float(canonical_f64(if af <= bf {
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
            MathBuiltin::Max => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (&args[0], &args[1]) {
                    (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int((*a).max(*b))),
                    (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                        let af = a.as_f64().unwrap();
                        let bf = b.as_f64().unwrap();
                        Ok(VmValue::Float(canonical_f64(if af >= bf {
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
            MathBuiltin::Clamp => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                match (&args[0], &args[1], &args[2]) {
                    (VmValue::Int(x), VmValue::Int(lo), VmValue::Int(hi)) => {
                        if lo > hi {
                            return Err(EvalError::type_error(
                                "clamp() requires min <= max",
                                Some(span),
                            ));
                        }
                        Ok(VmValue::Int((*x).clamp(*lo, *hi)))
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
                        Ok(VmValue::Float(canonical_f64(xv.clamp(lov, hiv))))
                    }
                    _ => Err(EvalError::type_error(
                        "clamp() requires 3 numeric arguments",
                        Some(span),
                    )),
                }
            }
            MathBuiltin::Lerp => {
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
                        Ok(VmValue::Float(Self::checked_f64(
                            af + (bf - af) * t,
                            Some(span),
                        )?))
                    }
                    (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                        let [ax, ay] = self.scratch.vec2_arena[*ai as usize];
                        let [bx, by] = self.scratch.vec2_arena[*bi as usize];
                        let res = [
                            Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                            Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                        ];
                        Ok(self.scratch.push_vec2(res))
                    }
                    (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
                        let [ax, ay, az] = self.scratch.vec3_arena[*ai as usize];
                        let [bx, by, bz] = self.scratch.vec3_arena[*bi as usize];
                        let res = [
                            Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                            Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                            Self::checked_f64(az + (bz - az) * t, Some(span))?,
                        ];
                        Ok(self.scratch.push_vec3(res))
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
            MathBuiltin::LerpVec2 => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let VmValue::Vec2(ai) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "lerp_vec2() arg 1 must be vec2, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let VmValue::Vec2(bi) = args[1] else {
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
                let [ax, ay] = self.scratch.vec2_arena[ai as usize];
                let [bx, by] = self.scratch.vec2_arena[bi as usize];
                let res = [
                    Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                    Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                ];
                Ok(self.scratch.push_vec2(res))
            }
            MathBuiltin::LerpVec3 => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let VmValue::Vec3(ai) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "lerp_vec3() arg 1 must be vec3, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let VmValue::Vec3(bi) = args[1] else {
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
                let [ax, ay, az] = self.scratch.vec3_arena[ai as usize];
                let [bx, by, bz] = self.scratch.vec3_arena[bi as usize];
                let res = [
                    Self::checked_f64(ax + (bx - ax) * t, Some(span))?,
                    Self::checked_f64(ay + (by - ay) * t, Some(span))?,
                    Self::checked_f64(az + (bz - az) * t, Some(span))?,
                ];
                Ok(self.scratch.push_vec3(res))
            }
            MathBuiltin::Smoothstep => {
                let (edge0, edge1, x) = expect_3_nums(name, args, span)?;
                let value = if edge0 == edge1 {
                    if x < edge0 { 0.0 } else { 1.0 }
                } else {
                    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                };
                Ok(VmValue::Float(Self::checked_f64(value, Some(span))?))
            }
            MathBuiltin::EaseIn => {
                let t = expect_1_num(name, args, span)?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "ease_in() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let u = t.clamp(0.0, 1.0);
                Ok(VmValue::Float(Self::checked_f64(u * u, Some(span))?))
            }
            MathBuiltin::EaseOut => {
                let t = expect_1_num(name, args, span)?;
                if !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "ease_out() requires finite numeric argument",
                        Some(span),
                    ));
                }
                let u = t.clamp(0.0, 1.0);
                let inv = 1.0 - u;
                Ok(VmValue::Float(Self::checked_f64(
                    1.0 - inv * inv,
                    Some(span),
                )?))
            }
            MathBuiltin::EaseInOut => {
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
                Ok(VmValue::Float(Self::checked_f64(value, Some(span))?))
            }
            MathBuiltin::Sign => {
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
                Ok(VmValue::Float(Self::checked_f64(value, Some(span))?))
            }
            MathBuiltin::Wrap => {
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
                Ok(VmValue::Float(Self::checked_f64(r, Some(span))?))
            }
            MathBuiltin::MoveTowardAngle => {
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
                Ok(VmValue::Float(Self::checked_f64(next, Some(span))?))
            }
            MathBuiltin::InverseLerp => {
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
                Ok(VmValue::Float(Self::checked_f64(
                    (x - a) / span_len,
                    Some(span),
                )?))
            }
            MathBuiltin::Remap => {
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
                Ok(VmValue::Float(Self::checked_f64(result, Some(span))?))
            }
            MathBuiltin::Damp => {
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
                    return Ok(VmValue::Float(Self::checked_f64(current, Some(span))?));
                }
                let exponent = -rate * dt;
                let next = if !exponent.is_finite() || exponent <= -700.0 {
                    target
                } else {
                    let factor = 1.0 - libm::exp(exponent);
                    current + (target - current) * factor
                };
                Ok(VmValue::Float(Self::checked_f64(next, Some(span))?))
            }
            MathBuiltin::LerpAngle => {
                let (a, b, t) = expect_3_nums(name, args, span)?;
                if !a.is_finite() || !b.is_finite() || !t.is_finite() {
                    return Err(EvalError::non_finite(
                        "lerp_angle() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                let diff = shortest_angle_delta(a, b, name, span)?;
                Ok(VmValue::Float(Self::checked_f64(a + diff * t, Some(span))?))
            }
            MathBuiltin::PingPong => {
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
                Ok(VmValue::Float(Self::checked_f64(value, Some(span))?))
            }
            MathBuiltin::Fract => {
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
                Ok(VmValue::Float(Self::checked_f64(r, Some(span))?))
            }
            MathBuiltin::MoveTowardVec2 => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let VmValue::Vec2(ci) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "move_toward_vec2() current must be vec2, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let VmValue::Vec2(ti) = args[1] else {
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
                let [cx, cy] = self.scratch.vec2_arena[ci as usize];
                let [tx, ty] = self.scratch.vec2_arena[ti as usize];
                let dx = tx - cx;
                let dy = ty - cy;
                let dist = libm::sqrt(dx * dx + dy * dy);
                if !dist.is_finite() {
                    return Err(EvalError::non_finite(
                        "move_toward_vec2() produced non-finite distance",
                        Some(span),
                    ));
                }
                let res = if dist == 0.0 || dist <= max_delta {
                    [
                        Self::checked_f64(tx, Some(span))?,
                        Self::checked_f64(ty, Some(span))?,
                    ]
                } else if max_delta == 0.0 {
                    [
                        Self::checked_f64(cx, Some(span))?,
                        Self::checked_f64(cy, Some(span))?,
                    ]
                } else {
                    let scale = max_delta / dist;
                    [
                        Self::checked_f64(cx + dx * scale, Some(span))?,
                        Self::checked_f64(cy + dy * scale, Some(span))?,
                    ]
                };
                Ok(self.scratch.push_vec2(res))
            }
            MathBuiltin::MoveTowardVec3 => {
                if args.len() != 3 {
                    return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
                }
                let VmValue::Vec3(ci) = args[0] else {
                    return Err(EvalError::type_error(
                        format!(
                            "move_toward_vec3() current must be vec3, got {}",
                            args[0].type_name()
                        ),
                        Some(span),
                    ));
                };
                let VmValue::Vec3(ti) = args[1] else {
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
                let [cx, cy, cz] = self.scratch.vec3_arena[ci as usize];
                let [tx, ty, tz] = self.scratch.vec3_arena[ti as usize];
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
                let res = if dist == 0.0 || dist <= max_delta {
                    [
                        Self::checked_f64(tx, Some(span))?,
                        Self::checked_f64(ty, Some(span))?,
                        Self::checked_f64(tz, Some(span))?,
                    ]
                } else if max_delta == 0.0 {
                    [
                        Self::checked_f64(cx, Some(span))?,
                        Self::checked_f64(cy, Some(span))?,
                        Self::checked_f64(cz, Some(span))?,
                    ]
                } else {
                    let scale = max_delta / dist;
                    [
                        Self::checked_f64(cx + dx * scale, Some(span))?,
                        Self::checked_f64(cy + dy * scale, Some(span))?,
                        Self::checked_f64(cz + dz * scale, Some(span))?,
                    ]
                };
                Ok(self.scratch.push_vec3(res))
            }
            MathBuiltin::MoveToward => {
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
                        Ok(VmValue::Float(Self::checked_f64(next, Some(span))?))
                    }
                    (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                        let [ax, ay] = self.scratch.vec2_arena[*ai as usize];
                        let [bx, by] = self.scratch.vec2_arena[*bi as usize];
                        let dx = bx - ax;
                        let dy = by - ay;
                        let dist = libm::sqrt(dx * dx + dy * dy);
                        let res = if dist <= max_delta || dist == 0.0 {
                            [
                                Self::checked_f64(bx, Some(span))?,
                                Self::checked_f64(by, Some(span))?,
                            ]
                        } else {
                            let scale = max_delta / dist;
                            [
                                Self::checked_f64(ax + dx * scale, Some(span))?,
                                Self::checked_f64(ay + dy * scale, Some(span))?,
                            ]
                        };
                        Ok(self.scratch.push_vec2(res))
                    }
                    (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
                        let [ax, ay, az] = self.scratch.vec3_arena[*ai as usize];
                        let [bx, by, bz] = self.scratch.vec3_arena[*bi as usize];
                        let dx = bx - ax;
                        let dy = by - ay;
                        let dz = bz - az;
                        let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                        let res = if dist <= max_delta || dist == 0.0 {
                            [
                                Self::checked_f64(bx, Some(span))?,
                                Self::checked_f64(by, Some(span))?,
                                Self::checked_f64(bz, Some(span))?,
                            ]
                        } else {
                            let scale = max_delta / dist;
                            [
                                Self::checked_f64(ax + dx * scale, Some(span))?,
                                Self::checked_f64(ay + dy * scale, Some(span))?,
                                Self::checked_f64(az + dz * scale, Some(span))?,
                            ]
                        };
                        Ok(self.scratch.push_vec3(res))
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
            MathBuiltin::Floor => {
                let x = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    libm::floor(x),
                    Some(span),
                )?))
            }
            MathBuiltin::Ceil => {
                let x = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    libm::ceil(x),
                    Some(span),
                )?))
            }
            MathBuiltin::Round => {
                let x = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    libm::round(x),
                    Some(span),
                )?))
            }
            MathBuiltin::Vec2 => {
                let (x, y) = expect_2_nums(name, args, span)?;
                let res = [
                    Self::checked_f64(x, Some(span))?,
                    Self::checked_f64(y, Some(span))?,
                ];
                Ok(self.scratch.push_vec2(res))
            }
            MathBuiltin::Vec3 => {
                let (x, y, z) = expect_3_nums(name, args, span)?;
                let res = [
                    Self::checked_f64(x, Some(span))?,
                    Self::checked_f64(y, Some(span))?,
                    Self::checked_f64(z, Some(span))?,
                ];
                Ok(self.scratch.push_vec3(res))
            }
            MathBuiltin::Len => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    VmValue::Vec2(idx) => {
                        let [x, y] = self.scratch.vec2_arena[idx as usize];
                        Ok(VmValue::Float(Self::checked_f64(
                            libm::sqrt(x * x + y * y),
                            Some(span),
                        )?))
                    }
                    VmValue::Vec3(idx) => {
                        let [x, y, z] = self.scratch.vec3_arena[idx as usize];
                        Ok(VmValue::Float(Self::checked_f64(
                            libm::sqrt(x * x + y * y + z * z),
                            Some(span),
                        )?))
                    }
                    ref other => Err(EvalError::type_error(
                        format!("len() requires vec2 or vec3, got {}", other.type_name()),
                        Some(span),
                    )),
                }
            }
            MathBuiltin::Dot => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (args[0], args[1]) {
                    (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                        let [ax, ay] = self.scratch.vec2_arena[ai as usize];
                        let [bx, by] = self.scratch.vec2_arena[bi as usize];
                        Ok(VmValue::Float(Self::checked_f64(
                            ax * bx + ay * by,
                            Some(span),
                        )?))
                    }
                    (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
                        let [ax, ay, az] = self.scratch.vec3_arena[ai as usize];
                        let [bx, by, bz] = self.scratch.vec3_arena[bi as usize];
                        Ok(VmValue::Float(Self::checked_f64(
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
            MathBuiltin::Normalize => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    VmValue::Vec2(idx) => {
                        let [x, y] = self.scratch.vec2_arena[idx as usize];
                        let mag = libm::sqrt(x * x + y * y);
                        let res = if !mag.is_finite() || mag < 1e-6 {
                            [0.0, 0.0]
                        } else {
                            [
                                Self::checked_f64(x / mag, Some(span))?,
                                Self::checked_f64(y / mag, Some(span))?,
                            ]
                        };
                        Ok(self.scratch.push_vec2(res))
                    }
                    VmValue::Vec3(idx) => {
                        let [x, y, z] = self.scratch.vec3_arena[idx as usize];
                        let mag = libm::sqrt(x * x + y * y + z * z);
                        let res = if !mag.is_finite() || mag < 1e-6 {
                            [0.0, 0.0, 0.0]
                        } else {
                            [
                                Self::checked_f64(x / mag, Some(span))?,
                                Self::checked_f64(y / mag, Some(span))?,
                                Self::checked_f64(z / mag, Some(span))?,
                            ]
                        };
                        Ok(self.scratch.push_vec3(res))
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
            MathBuiltin::Distance2d => match args.len() {
                2 => match (args[0], args[1]) {
                    (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                        let [ax, az] = self.scratch.vec2_arena[ai as usize];
                        let [bx, bz] = self.scratch.vec2_arena[bi as usize];
                        Ok(VmValue::Float(Self::checked_f64(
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
                    Ok(VmValue::Float(Self::checked_f64(
                        libm::hypot(bx - ax, bz - az),
                        Some(span),
                    )?))
                }
                got => Err(EvalError::arity_error(name, "2 or 4", got, Some(span))),
            },
            MathBuiltin::DegToRad => {
                let deg = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    deg * (std::f64::consts::PI / 180.0),
                    Some(span),
                )?))
            }
            MathBuiltin::RadToDeg => {
                let rad = expect_1_num(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    rad * (180.0 / std::f64::consts::PI),
                    Some(span),
                )?))
            }
        }
    }
}
