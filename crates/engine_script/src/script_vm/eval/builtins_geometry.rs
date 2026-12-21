//! Deterministic 2D/3D geometry, overlap, segment projection, and raycast builtins.

use super::expr::{expect_2_nums, expect_n_nums, shortest_angle_delta};
use super::{EvalError, Evaluator, ScriptHost};
use crate::script_vm::ScriptValue;
use crate::script_vm::parser::Span;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn try_call_geometry_builtin(
        &mut self,
        name: &str,
        arg_base: usize,
        span: Span,
    ) -> Option<Result<ScriptValue, EvalError>> {
        let mut unknown = false;
        let res: Result<ScriptValue, EvalError> = (|| {
            let args = &self.scratch.arg_stack[arg_base..];
            match name {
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
                _ => {
                    unknown = true;
                    Ok(ScriptValue::Null)
                }
            }
        })();
        if unknown { None } else { Some(res) }
    }
}
