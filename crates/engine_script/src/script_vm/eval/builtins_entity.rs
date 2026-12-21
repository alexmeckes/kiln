//! Entity identity, transform, hierarchy, spatial query, visibility, activation,
//! and dynamic primitive spawn/despawn builtins.

use super::expr::{
    expect_0, expect_1_num, expect_1_str, expect_3_nums, expect_opt_1_str_or_self,
    expect_vec3_or_3_nums,
};
use super::{EvalError, Evaluator, ScriptHost};
use crate::script_vm::parser::Span;
use crate::script_vm::{ScriptValue, canonical_f64};

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn try_call_entity_builtin(
        &mut self,
        name: &str,
        arg_base: usize,
        span: Span,
    ) -> Option<Result<ScriptValue, EvalError>> {
        let mut unknown = false;
        let res: Result<ScriptValue, EvalError> = (|| {
            let args = &self.scratch.arg_stack[arg_base..];
            match name {
                "entity_id" => {
                    expect_0(name, args, span)?;
                    Ok(ScriptValue::Str(self.host.entity_id().to_owned()))
                }
                "tick" => {
                    expect_0(name, args, span)?;
                    let tick = i64::try_from(self.host.tick())
                        .map_err(|_| EvalError::int_overflow(Some(span)))?;
                    Ok(ScriptValue::Int(tick))
                }
                "dt" => {
                    expect_0(name, args, span)?;
                    Ok(ScriptValue::Float(Self::checked_f64(
                        self.host.dt(),
                        Some(span),
                    )?))
                }
                "get_pos" => {
                    expect_0(name, args, span)?;
                    let [x, y, z] = self.host.get_pos();
                    Ok(ScriptValue::Vec3([
                        canonical_f64(x),
                        canonical_f64(y),
                        canonical_f64(z),
                    ]))
                }
                "get_pos_x" | "get_pos_y" | "get_pos_z" => {
                    let axis = match name {
                        "get_pos_x" => 0,
                        "get_pos_y" => 1,
                        _ => 2,
                    };
                    match args.len() {
                        0 => Ok(ScriptValue::Float(canonical_f64(self.host.get_pos()[axis]))),
                        1 => {
                            let id = args[0].as_str().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "{name}() entity_id must be str, got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            Ok(match self.host.get_entity_pos(id) {
                                Some(pos) => ScriptValue::Float(canonical_f64(pos[axis])),
                                None => ScriptValue::Null,
                            })
                        }
                        n => Err(EvalError::arity_error(name, "0 or 1", n, Some(span))),
                    }
                }
                "set_pos" => {
                    let pos = if args.len() == 2 {
                        let x = args[0].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("set_pos() x must be numeric, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let y = args[1].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("set_pos() y must be numeric, got {}", args[1].type_name()),
                                Some(span),
                            )
                        })?;
                        let cur = self.host.get_pos();
                        [x, y, cur[2]]
                    } else {
                        expect_vec3_or_3_nums(name, args, span)?
                    };
                    self.host
                        .set_pos(pos)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "translate" | "move_by" => {
                    let delta = if args.len() == 2 {
                        let dx = args[0].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("{name}() dx must be numeric, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let dy = args[1].as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("{name}() dy must be numeric, got {}", args[1].type_name()),
                                Some(span),
                            )
                        })?;
                        [dx, dy, 0.0]
                    } else {
                        expect_vec3_or_3_nums(name, args, span)?
                    };
                    self.host
                        .translate(delta)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "get_entity_pos" => {
                    let id = expect_1_str(name, args, span)?;
                    Ok(match self.host.get_entity_pos(id) {
                        Some([x, y, z]) => ScriptValue::Vec3([
                            canonical_f64(x),
                            canonical_f64(y),
                            canonical_f64(z),
                        ]),
                        None => ScriptValue::Null,
                    })
                }
                "set_entity_pos" => {
                    if args.len() != 2 && args.len() != 4 {
                        return Err(EvalError::arity_error(
                            name,
                            "2 or 4",
                            args.len(),
                            Some(span),
                        ));
                    }
                    let id = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_entity_pos() id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let pos = expect_vec3_or_3_nums(name, &args[1..], span)?;
                    let updated = self
                        .host
                        .set_entity_pos(id, pos)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Bool(updated))
                }
                "distance" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    match (&args[0], &args[1]) {
                        (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                            let dx = bx - ax;
                            let dy = by - ay;
                            Ok(ScriptValue::Float(Self::checked_f64(
                                libm::sqrt(dx * dx + dy * dy),
                                Some(span),
                            )?))
                        }
                        (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                            let dx = bx - ax;
                            let dy = by - ay;
                            let dz = bz - az;
                            Ok(ScriptValue::Float(Self::checked_f64(
                                libm::sqrt(dx * dx + dy * dy + dz * dz),
                                Some(span),
                            )?))
                        }
                        (ScriptValue::Str(id_a), ScriptValue::Str(id_b)) => {
                            match (
                                self.host.get_entity_pos(id_a),
                                self.host.get_entity_pos(id_b),
                            ) {
                                (Some([ax, ay, az]), Some([bx, by, bz])) => {
                                    let dx = bx - ax;
                                    let dy = by - ay;
                                    let dz = bz - az;
                                    Ok(ScriptValue::Float(Self::checked_f64(
                                        libm::sqrt(dx * dx + dy * dy + dz * dz),
                                        Some(span),
                                    )?))
                                }
                                _ => Ok(ScriptValue::Null),
                            }
                        }
                        (a, b) => Err(EvalError::type_error(
                            format!(
                                "distance() requires matching vec2, vec3, or entity id strings, got {} and {}",
                                a.type_name(),
                                b.type_name()
                            ),
                            Some(span),
                        )),
                    }
                }
                "find_nearest_entity" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let prefix = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "find_nearest_entity() prefix must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max_radius = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "find_nearest_entity() max_radius must be numeric, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if !max_radius.is_finite() || max_radius < 0.0 {
                        return Err(EvalError::non_finite(
                            "find_nearest_entity() max_radius must be finite and >= 0",
                            Some(span),
                        ));
                    }
                    Ok(match self.host.find_nearest_entity(prefix, max_radius) {
                        Some(found) => ScriptValue::Str(found),
                        None => ScriptValue::Null,
                    })
                }
                "entity_count" => {
                    expect_0(name, args, span)?;
                    let count = i64::try_from(self.host.entity_count())
                        .map_err(|_| EvalError::int_overflow(Some(span)))?;
                    Ok(ScriptValue::Int(count))
                }
                "count_entities_in_radius" => {
                    let (center, radius) = match args.len() {
                        2 => {
                            let ScriptValue::Vec3(pos) = args[0] else {
                                return Err(EvalError::type_error(
                                    format!(
                                        "count_entities_in_radius() 2-arg form requires (vec3, radius), got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                ));
                            };
                            let r = args[1].as_f64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "count_entities_in_radius() radius must be numeric, got {}",
                                        args[1].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            (pos, r)
                        }
                        4 => {
                            let (x, y, z) = expect_3_nums(name, &args[..3], span)?;
                            let r = args[3].as_f64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "count_entities_in_radius() radius must be numeric, got {}",
                                        args[3].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            ([x, y, z], r)
                        }
                        got => {
                            return Err(EvalError::arity_error(name, "2 or 4", got, Some(span)));
                        }
                    };
                    if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0
                    {
                        return Err(EvalError::non_finite(
                            "count_entities_in_radius() requires finite center and radius >= 0",
                            Some(span),
                        ));
                    }
                    let count = i64::try_from(self.host.count_entities_in_radius(center, radius))
                        .map_err(|_| EvalError::int_overflow(Some(span)))?;
                    Ok(ScriptValue::Int(count))
                }
                "find_entity_in_radius" => {
                    let (center, radius, index_val) = match args.len() {
                        3 => {
                            let ScriptValue::Vec3(pos) = args[0] else {
                                return Err(EvalError::type_error(
                                    format!(
                                        "find_entity_in_radius() 3-arg form requires (vec3, radius, index), got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                ));
                            };
                            let r = args[1].as_f64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "find_entity_in_radius() radius must be numeric, got {}",
                                        args[1].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            (pos, r, &args[2])
                        }
                        5 => {
                            let (x, y, z) = expect_3_nums(name, &args[..3], span)?;
                            let r = args[3].as_f64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "find_entity_in_radius() radius must be numeric, got {}",
                                        args[3].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            ([x, y, z], r, &args[4])
                        }
                        got => {
                            return Err(EvalError::arity_error(name, "3 or 5", got, Some(span)));
                        }
                    };
                    if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0
                    {
                        return Err(EvalError::non_finite(
                            "find_entity_in_radius() requires finite center and radius >= 0",
                            Some(span),
                        ));
                    }
                    let index = index_val.as_i64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "find_entity_in_radius() index must be int, got {}",
                                index_val.type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if index < 0 {
                        return Ok(ScriptValue::Null);
                    }
                    let Ok(idx) = usize::try_from(index) else {
                        return Ok(ScriptValue::Null);
                    };
                    Ok(match self.host.find_entity_in_radius(center, radius, idx) {
                        Some(found) => ScriptValue::Str(found),
                        None => ScriptValue::Null,
                    })
                }
                "find_entity_by_label" => {
                    let label = expect_1_str(name, args, span)?;
                    Ok(match self.host.find_entity_by_label(label) {
                        Some(found) => ScriptValue::Str(found),
                        None => ScriptValue::Null,
                    })
                }
                "get_label" => {
                    let id = expect_1_str(name, args, span)?;
                    Ok(match self.host.get_label(id) {
                        Some(label) => ScriptValue::Str(label),
                        None => ScriptValue::Null,
                    })
                }
                "get_parent" => {
                    let id = expect_opt_1_str_or_self(name, args, self.host.entity_id(), span)?;
                    Ok(match self.host.get_parent(id) {
                        Some(parent) => ScriptValue::Str(parent),
                        None => ScriptValue::Null,
                    })
                }
                "get_children_count" => {
                    let id = expect_opt_1_str_or_self(name, args, self.host.entity_id(), span)?;
                    let count = i64::try_from(self.host.get_children_count(id))
                        .map_err(|_| EvalError::int_overflow(Some(span)))?;
                    Ok(ScriptValue::Int(count))
                }
                "has_component" => {
                    let (entity_id, kind) = match args.len() {
                        1 => {
                            let kind = args[0].as_str().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "has_component() component kind must be str, got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            (self.host.entity_id(), kind)
                        }
                        2 => {
                            let id = args[0].as_str().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "has_component() entity_id must be str, got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            let kind = args[1].as_str().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "has_component() component kind must be str, got {}",
                                        args[1].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            (id, kind)
                        }
                        got => {
                            return Err(EvalError::arity_error(name, "1 or 2", got, Some(span)));
                        }
                    };
                    Ok(ScriptValue::Bool(self.host.has_component(entity_id, kind)))
                }
                "count_entities_with_component" => {
                    let kind = expect_1_str(name, args, span)?;
                    let count = i64::try_from(self.host.count_entities_with_component(kind))
                        .map_err(|_| EvalError::int_overflow(Some(span)))?;
                    Ok(ScriptValue::Int(count))
                }
                "find_nearest_with_component" => {
                    if args.is_empty() || args.len() > 2 {
                        return Err(EvalError::arity_error(
                            name,
                            "1 or 2",
                            args.len(),
                            Some(span),
                        ));
                    }
                    let kind = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "find_nearest_with_component() component kind must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max_dist = match args.get(1) {
                        None => None,
                        Some(val) => {
                            let d = val.as_f64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "find_nearest_with_component() max_dist must be numeric, got {}",
                                    val.type_name()
                                ),
                                Some(span),
                            )
                        })?;
                            if !d.is_finite() || d < 0.0 {
                                return Err(EvalError::type_error(
                                    "find_nearest_with_component() requires finite max_dist >= 0",
                                    Some(span),
                                ));
                            }
                            Some(d)
                        }
                    };
                    Ok(
                        match self.host.find_nearest_with_component(kind, max_dist) {
                            Some(found) => ScriptValue::Str(found),
                            None => ScriptValue::Null,
                        },
                    )
                }
                "get_entity_rotation" => {
                    let id = expect_1_str(name, args, span)?;
                    match self.host.get_entity_rotation(id) {
                        Some(yaw) => Ok(ScriptValue::Float(Self::checked_f64(yaw, Some(span))?)),
                        None => Ok(ScriptValue::Null),
                    }
                }
                "get_entity_scale" => {
                    let id = expect_1_str(name, args, span)?;
                    match self.host.get_entity_scale(id) {
                        Some([sx, sy, sz]) => Ok(ScriptValue::Vec3([
                            Self::checked_f64(sx, Some(span))?,
                            Self::checked_f64(sy, Some(span))?,
                            Self::checked_f64(sz, Some(span))?,
                        ])),
                        None => Ok(ScriptValue::Null),
                    }
                }
                "is_active" => {
                    let id = expect_opt_1_str_or_self(name, args, self.host.entity_id(), span)?;
                    Ok(ScriptValue::Bool(self.host.is_active(id)))
                }
                "distance_to" => {
                    let Some(cur) = self.host.get_entity_pos(self.host.entity_id()) else {
                        return Ok(ScriptValue::Float(-1.0));
                    };
                    let other = match args.len() {
                        1 => match &args[0] {
                            ScriptValue::Str(other_id) => {
                                let Some(pos) = self.host.get_entity_pos(other_id) else {
                                    return Ok(ScriptValue::Float(-1.0));
                                };
                                pos
                            }
                            ScriptValue::Vec3(pos) => *pos,
                            other => {
                                return Err(EvalError::type_error(
                                    format!(
                                        "distance_to() expected entity_id (str) or vec3, got {}",
                                        other.type_name()
                                    ),
                                    Some(span),
                                ));
                            }
                        },
                        3 => {
                            let (x, y, z) = expect_3_nums(name, args, span)?;
                            [x, y, z]
                        }
                        n => return Err(EvalError::arity_error(name, "1 or 3", n, Some(span))),
                    };
                    let dx = other[0] - cur[0];
                    let dy = other[1] - cur[1];
                    let dz = other[2] - cur[2];
                    let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                    Ok(ScriptValue::Float(Self::checked_f64(dist, Some(span))?))
                }
                "move_toward_entity" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let other_id = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "move_toward_entity() target entity_id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max_step = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "move_toward_entity() max_step must be numeric, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if !max_step.is_finite() || max_step < 0.0 {
                        return Err(EvalError::type_error(
                            "move_toward_entity() max_step must be finite and >= 0.0",
                            Some(span),
                        ));
                    }
                    let Some(cur) = self.host.get_entity_pos(self.host.entity_id()) else {
                        return Ok(ScriptValue::Bool(false));
                    };
                    let Some(target) = self.host.get_entity_pos(other_id) else {
                        return Ok(ScriptValue::Bool(false));
                    };
                    let dx = target[0] - cur[0];
                    let dy = target[1] - cur[1];
                    let dz = target[2] - cur[2];
                    let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
                    if !dist.is_finite() {
                        return Err(EvalError::non_finite(
                            "move_toward_entity() produced non-finite distance",
                            Some(span),
                        ));
                    }
                    const ARRIVE_EPS: f64 = 1e-5;
                    if dist <= ARRIVE_EPS {
                        return Ok(ScriptValue::Bool(true));
                    }
                    if max_step == 0.0 {
                        return Ok(ScriptValue::Bool(false));
                    }
                    if dist <= max_step {
                        self.host
                            .set_pos(target)
                            .map_err(|e| EvalError::host_error(e, Some(span)))?;
                        return Ok(ScriptValue::Bool(true));
                    }
                    let scale = max_step / dist;
                    let next = [
                        Self::checked_f64(cur[0] + dx * scale, Some(span))?,
                        Self::checked_f64(cur[1] + dy * scale, Some(span))?,
                        Self::checked_f64(cur[2] + dz * scale, Some(span))?,
                    ];
                    self.host
                        .set_pos(next)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    let rdx = target[0] - next[0];
                    let rdy = target[1] - next[1];
                    let rdz = target[2] - next[2];
                    let rem = libm::sqrt(rdx * rdx + rdy * rdy + rdz * rdz);
                    Ok(ScriptValue::Bool(rem <= ARRIVE_EPS))
                }
                "get_rotation" => {
                    expect_0(name, args, span)?;
                    Ok(ScriptValue::Float(Self::checked_f64(
                        self.host.get_rotation(),
                        Some(span),
                    )?))
                }
                "set_rotation" => {
                    let yaw = expect_1_num(name, args, span)?;
                    self.host
                        .set_rotation(yaw)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "set_rotation_euler" => {
                    let [rx, ry, rz] = expect_vec3_or_3_nums(name, args, span)?;
                    self.host
                        .set_rotation_euler(rx, ry, rz)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "look_at" => {
                    let target = expect_vec3_or_3_nums(name, args, span)?;
                    self.host
                        .look_at(target)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "get_scale" => {
                    expect_0(name, args, span)?;
                    let [sx, sy, sz] = self.host.get_scale();
                    Ok(ScriptValue::Vec3([
                        canonical_f64(sx),
                        canonical_f64(sy),
                        canonical_f64(sz),
                    ]))
                }
                "set_scale" => {
                    let scale = expect_vec3_or_3_nums(name, args, span)?;
                    self.host
                        .set_scale(scale)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "set_visible" => match args.len() {
                    1 => {
                        let visible = args[0].as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("set_visible() requires bool, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let id = self.host.entity_id().to_owned();
                        let updated = self
                            .host
                            .set_visible(&id, visible)
                            .map_err(|e| EvalError::host_error(e, Some(span)))?;
                        Ok(ScriptValue::Bool(updated))
                    }
                    2 => {
                        let id = args[0].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "set_visible() entity_id must be str, got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        let visible = args[1].as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "set_visible() visible must be bool, got {}",
                                    args[1].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        let updated = self
                            .host
                            .set_visible(id, visible)
                            .map_err(|e| EvalError::host_error(e, Some(span)))?;
                        Ok(ScriptValue::Bool(updated))
                    }
                    n => Err(EvalError::arity_error(name, "1 or 2", n, Some(span))),
                },
                "set_active" => match args.len() {
                    1 => {
                        let active = args[0].as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("set_active() requires bool, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        self.host
                            .set_active(active)
                            .map_err(|e| EvalError::host_error(e, Some(span)))?;
                        Ok(ScriptValue::Null)
                    }
                    2 => {
                        let id = args[0].as_str().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "set_active() entity_id must be str, got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        let active = args[1].as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "set_active() active must be bool, got {}",
                                    args[1].type_name()
                                ),
                                Some(span),
                            )
                        })?;
                        let updated = self
                            .host
                            .set_entity_active(id, active)
                            .map_err(|e| EvalError::host_error(e, Some(span)))?;
                        Ok(ScriptValue::Bool(updated))
                    }
                    n => Err(EvalError::arity_error(name, "1 or 2", n, Some(span))),
                },
                "spawn_primitive" => {
                    // Supports:
                    // - spawn_primitive(kind, vec3 [, label])
                    // - spawn_primitive(kind, x, y, z [, label [, r, g, b [, sx, sy, sz]]])
                    if args.len() < 2 {
                        return Err(EvalError::arity_error(
                            name,
                            "2, 3, 4, 5, 8, or 11",
                            args.len(),
                            Some(span),
                        ));
                    }
                    let kind = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "spawn_primitive() kind must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let (pos, label, color, scale) = if let ScriptValue::Vec3(pos) = args[1] {
                        if args.len() > 3 {
                            return Err(EvalError::arity_error(
                                name,
                                "2 or 3 with vec3 position",
                                args.len(),
                                Some(span),
                            ));
                        }
                        let label = if args.len() == 3 {
                            Some(args[2].as_str().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "spawn_primitive() label must be str, got {}",
                                        args[2].type_name()
                                    ),
                                    Some(span),
                                )
                            })?)
                        } else {
                            None
                        };
                        (pos, label, None, None)
                    } else {
                        if !matches!(args.len(), 4 | 5 | 8 | 11) {
                            return Err(EvalError::arity_error(
                                name,
                                "4, 5, 8, or 11",
                                args.len(),
                                Some(span),
                            ));
                        }
                        let num_at = |idx: usize, field: &str| -> Result<f64, EvalError> {
                            args[idx].as_f64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "spawn_primitive() {field} must be numeric, got {}",
                                        args[idx].type_name()
                                    ),
                                    Some(span),
                                )
                            })
                        };
                        let pos = [num_at(1, "x")?, num_at(2, "y")?, num_at(3, "z")?];
                        let label = if args.len() >= 5 {
                            Some(args[4].as_str().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "spawn_primitive() label must be str, got {}",
                                        args[4].type_name()
                                    ),
                                    Some(span),
                                )
                            })?)
                        } else {
                            None
                        };
                        let color = if args.len() >= 8 {
                            Some([num_at(5, "r")?, num_at(6, "g")?, num_at(7, "b")?])
                        } else {
                            None
                        };
                        let scale = if args.len() == 11 {
                            Some([num_at(8, "sx")?, num_at(9, "sy")?, num_at(10, "sz")?])
                        } else {
                            None
                        };
                        (pos, label, color, scale)
                    };
                    let uuid = self
                        .host
                        .spawn_primitive(kind, pos, label, color, scale)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Str(uuid))
                }
                "despawn_entity" => {
                    let id = expect_1_str(name, args, span)?;
                    let removed = self
                        .host
                        .despawn_entity(id)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Bool(removed))
                }
                "despawn_self" => {
                    expect_0(name, args, span)?;
                    self.host.despawn_self();
                    Ok(ScriptValue::Null)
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
