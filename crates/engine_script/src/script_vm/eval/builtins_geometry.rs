//! Deterministic 2D/3D geometry, overlap, segment projection, and raycast builtins.

use super::args::{expect_2_nums, expect_n_nums, shortest_angle_delta};
use super::{EvalError, Evaluator, ScriptHost, VmValue};
use crate::script_vm::compiler::GeometryBuiltin;
use crate::script_vm::parser::Span;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn call_geometry_builtin(
        &mut self,
        builtin: GeometryBuiltin,
        arg_base: usize,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        let name = builtin.name();
        let args = &self.scratch.arg_stack[arg_base..];
        match builtin {
            GeometryBuiltin::VecLength => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                let len = match args[0] {
                    VmValue::Vec2(idx) => {
                        let [x, y] = self.scratch.vec2_arena[idx as usize];
                        libm::sqrt(x * x + y * y)
                    }
                    VmValue::Vec3(idx) => {
                        let [x, y, z] = self.scratch.vec3_arena[idx as usize];
                        libm::sqrt(x * x + y * y + z * z)
                    }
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
                Ok(VmValue::Float(Self::checked_f64(len, Some(span))?))
            }
            GeometryBuiltin::Reflect => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (args[0], args[1]) {
                    (VmValue::Vec2(vi), VmValue::Vec2(ni)) => {
                        let [vx, vy] = self.scratch.vec2_arena[vi as usize];
                        let [nx, ny] = self.scratch.vec2_arena[ni as usize];
                        let nlen = libm::sqrt(nx * nx + ny * ny);
                        let res = if !nlen.is_finite() || nlen < 1e-6 {
                            [
                                Self::checked_f64(vx, Some(span))?,
                                Self::checked_f64(vy, Some(span))?,
                            ]
                        } else {
                            let (ux, uy) = (nx / nlen, ny / nlen);
                            let d = vx * ux + vy * uy;
                            [
                                Self::checked_f64(vx - 2.0 * d * ux, Some(span))?,
                                Self::checked_f64(vy - 2.0 * d * uy, Some(span))?,
                            ]
                        };
                        Ok(self.scratch.push_vec2(res))
                    }
                    (VmValue::Vec3(vi), VmValue::Vec3(ni)) => {
                        let [vx, vy, vz] = self.scratch.vec3_arena[vi as usize];
                        let [nx, ny, nz] = self.scratch.vec3_arena[ni as usize];
                        let nlen = libm::sqrt(nx * nx + ny * ny + nz * nz);
                        let res = if !nlen.is_finite() || nlen < 1e-6 {
                            [
                                Self::checked_f64(vx, Some(span))?,
                                Self::checked_f64(vy, Some(span))?,
                                Self::checked_f64(vz, Some(span))?,
                            ]
                        } else {
                            let (ux, uy, uz) = (nx / nlen, ny / nlen, nz / nlen);
                            let d = vx * ux + vy * uy + vz * uz;
                            [
                                Self::checked_f64(vx - 2.0 * d * ux, Some(span))?,
                                Self::checked_f64(vy - 2.0 * d * uy, Some(span))?,
                                Self::checked_f64(vz - 2.0 * d * uz, Some(span))?,
                            ]
                        };
                        Ok(self.scratch.push_vec3(res))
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
            GeometryBuiltin::AngleBetween => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let (dot, la, lb) = match (args[0], args[1]) {
                    (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                        let [ax, ay] = self.scratch.vec2_arena[ai as usize];
                        let [bx, by] = self.scratch.vec2_arena[bi as usize];
                        (
                            ax * bx + ay * by,
                            libm::sqrt(ax * ax + ay * ay),
                            libm::sqrt(bx * bx + by * by),
                        )
                    }
                    (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
                        let [ax, ay, az] = self.scratch.vec3_arena[ai as usize];
                        let [bx, by, bz] = self.scratch.vec3_arena[bi as usize];
                        (
                            ax * bx + ay * by + az * bz,
                            libm::sqrt(ax * ax + ay * ay + az * az),
                            libm::sqrt(bx * bx + by * by + bz * bz),
                        )
                    }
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
                    return Ok(VmValue::Float(0.0));
                }
                let cos_theta = (dot / (la * lb)).clamp(-1.0, 1.0);
                Ok(VmValue::Float(Self::checked_f64(
                    libm::acos(cos_theta),
                    Some(span),
                )?))
            }
            GeometryBuiltin::AngleDiff => {
                let (a, b) = expect_2_nums(name, args, span)?;
                if !a.is_finite() || !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "angle_diff() requires finite numeric arguments",
                        Some(span),
                    ));
                }
                let diff = shortest_angle_delta(a, b, name, span)?;
                Ok(VmValue::Float(Self::checked_f64(diff, Some(span))?))
            }
            GeometryBuiltin::PointInRect => {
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
                Ok(VmValue::Bool(
                    px >= rx && px <= rx_max && py >= ry && py <= ry_max,
                ))
            }
            GeometryBuiltin::PointInCircle => {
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
                Ok(VmValue::Bool(dist_sq <= r_sq))
            }
            GeometryBuiltin::CirclesOverlap => {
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
                Ok(VmValue::Bool(dist_sq <= r_sum_sq))
            }
            GeometryBuiltin::AabbOverlap2d => {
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
                Ok(VmValue::Bool(
                    ax <= b_max_x && a_max_x >= bx && ay <= b_max_y && a_max_y >= by,
                ))
            }
            GeometryBuiltin::ClosestPointOnSegment2d => {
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
                    let res = [
                        Self::checked_f64(ax, Some(span))?,
                        Self::checked_f64(ay, Some(span))?,
                    ];
                    return Ok(self.scratch.push_vec2(res));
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
                let res = [
                    Self::checked_f64(ax + abx * t, Some(span))?,
                    Self::checked_f64(ay + aby * t, Some(span))?,
                ];
                Ok(self.scratch.push_vec2(res))
            }
            GeometryBuiltin::RayHitsSphere => {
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
                    return Ok(VmValue::Float(0.0));
                }
                let b = ocx * ndx + ocy * ndy + ocz * ndz;
                if !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() projection overflowed finite f64",
                        Some(span),
                    ));
                }
                if b > 0.0 {
                    return Ok(VmValue::Float(-1.0));
                }
                let disc = b * b - c;
                if !disc.is_finite() {
                    return Err(EvalError::non_finite(
                        "ray_hits_sphere() discriminant overflowed finite f64",
                        Some(span),
                    ));
                }
                if disc < 0.0 {
                    return Ok(VmValue::Float(-1.0));
                }
                let t = (-b - libm::sqrt(disc)).max(0.0);
                Ok(VmValue::Float(Self::checked_f64(t, Some(span))?))
            }
            GeometryBuiltin::RayHitsAabb2d => {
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
                    return Ok(VmValue::Float(0.0));
                }
                let mut t_min = 0.0_f64;
                let mut t_max = f64::INFINITY;
                for (o, nd, lo, hi) in [(ox, ndx, min_x, max_x), (oy, ndy, min_y, max_y)] {
                    if nd == 0.0 {
                        if o < lo || o > hi {
                            return Ok(VmValue::Float(-1.0));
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
                            return Ok(VmValue::Float(-1.0));
                        }
                    }
                }
                if t_max < 0.0 {
                    return Ok(VmValue::Float(-1.0));
                }
                Ok(VmValue::Float(Self::checked_f64(
                    t_min.max(0.0),
                    Some(span),
                )?))
            }
        }
    }
}
