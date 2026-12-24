//! Entity identity, transform, hierarchy, spatial query, visibility, activation,
//! and dynamic primitive spawn/despawn builtins.

use super::args::{
    expect_0, expect_1_num, expect_1_str, expect_3_nums, expect_opt_1_str_or_self,
    expect_vec3_or_3_nums,
};
use super::{EvalError, Evaluator, ScriptHost, VmValue};
use crate::script_vm::canonical_f64;
use crate::script_vm::compiler::EntityBuiltin;
use crate::script_vm::parser::Span;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn call_entity_builtin(
        &mut self,
        builtin: EntityBuiltin,
        arg_base: usize,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        let name = builtin.name();
        let strings = &self.program.strings;
        let args = &self.scratch.arg_stack[arg_base..];
        let str_arena = self.scratch.str_arena.as_str();
        let str_spans = self.scratch.str_spans.as_slice();
        match builtin {
            EntityBuiltin::EntityId => {
                expect_0(name, args, span)?;
                Ok(self.scratch.push_str_copy(self.host.entity_id()))
            }
            EntityBuiltin::Tick => {
                expect_0(name, args, span)?;
                let tick = i64::try_from(self.host.tick())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(VmValue::Int(tick))
            }
            EntityBuiltin::Dt => {
                expect_0(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    self.host.dt(),
                    Some(span),
                )?))
            }
            EntityBuiltin::GetPos => {
                expect_0(name, args, span)?;
                let [x, y, z] = self.host.get_pos();
                Ok(self
                    .scratch
                    .push_vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)]))
            }
            EntityBuiltin::GetPosX | EntityBuiltin::GetPosY | EntityBuiltin::GetPosZ => {
                let axis = match builtin {
                    EntityBuiltin::GetPosX => 0,
                    EntityBuiltin::GetPosY => 1,
                    _ => 2,
                };
                match args.len() {
                    0 => Ok(VmValue::Float(canonical_f64(self.host.get_pos()[axis]))),
                    1 => {
                        let id =
                            args[0]
                                .as_str(strings, str_arena, str_spans)
                                .ok_or_else(|| {
                                    EvalError::type_error(
                                        format!(
                                            "{name}() entity_id must be str, got {}",
                                            args[0].type_name()
                                        ),
                                        Some(span),
                                    )
                                })?;
                        Ok(match self.host.get_entity_pos(id) {
                            Some(pos) => VmValue::Float(canonical_f64(pos[axis])),
                            None => VmValue::Null,
                        })
                    }
                    n => Err(EvalError::arity_error(name, "0 or 1", n, Some(span))),
                }
            }
            EntityBuiltin::SetPos => {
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
                    expect_vec3_or_3_nums(name, args, &self.scratch.vec3_arena, span)?
                };
                self.host
                    .set_pos(pos)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            EntityBuiltin::Translate | EntityBuiltin::MoveBy => {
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
                    expect_vec3_or_3_nums(name, args, &self.scratch.vec3_arena, span)?
                };
                self.host
                    .translate(delta)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            EntityBuiltin::GetEntityPos => {
                let id = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                Ok(match self.host.get_entity_pos(id) {
                    Some([x, y, z]) => self.scratch.push_vec3([
                        canonical_f64(x),
                        canonical_f64(y),
                        canonical_f64(z),
                    ]),
                    None => VmValue::Null,
                })
            }
            EntityBuiltin::SetEntityPos => {
                if args.len() != 2 && args.len() != 4 {
                    return Err(EvalError::arity_error(
                        name,
                        "2 or 4",
                        args.len(),
                        Some(span),
                    ));
                }
                let id = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_entity_pos() id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                let pos = expect_vec3_or_3_nums(name, &args[1..], &self.scratch.vec3_arena, span)?;
                let updated = self
                    .host
                    .set_entity_pos(id, pos)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(updated))
            }
            EntityBuiltin::Distance => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                match (args[0], args[1]) {
                    (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                        let [ax, ay] = self.scratch.vec2_arena[ai as usize];
                        let [bx, by] = self.scratch.vec2_arena[bi as usize];
                        let dx = bx - ax;
                        let dy = by - ay;
                        Ok(VmValue::Float(Self::checked_f64(
                            libm::sqrt(dx * dx + dy * dy),
                            Some(span),
                        )?))
                    }
                    (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
                        let [ax, ay, az] = self.scratch.vec3_arena[ai as usize];
                        let [bx, by, bz] = self.scratch.vec3_arena[bi as usize];
                        let dx = bx - ax;
                        let dy = by - ay;
                        let dz = bz - az;
                        Ok(VmValue::Float(Self::checked_f64(
                            libm::sqrt(dx * dx + dy * dy + dz * dz),
                            Some(span),
                        )?))
                    }
                    (a, b)
                        if a.as_str(strings, str_arena, str_spans).is_some()
                            && b.as_str(strings, str_arena, str_spans).is_some() =>
                    {
                        let id_a = a.as_str(strings, str_arena, str_spans).unwrap();
                        let id_b = b.as_str(strings, str_arena, str_spans).unwrap();
                        match (
                            self.host.get_entity_pos(id_a),
                            self.host.get_entity_pos(id_b),
                        ) {
                            (Some([ax, ay, az]), Some([bx, by, bz])) => {
                                let dx = bx - ax;
                                let dy = by - ay;
                                let dz = bz - az;
                                Ok(VmValue::Float(Self::checked_f64(
                                    libm::sqrt(dx * dx + dy * dy + dz * dz),
                                    Some(span),
                                )?))
                            }
                            _ => Ok(VmValue::Null),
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
            EntityBuiltin::FindNearestEntity => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let prefix = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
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
                self.scratch.tmp_str.clear();
                if self
                    .host
                    .copy_nearest_entity(prefix, max_radius, &mut self.scratch.tmp_str)
                {
                    let start = self.scratch.str_arena.len();
                    self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                    Ok(self.scratch.finish_arena_str(start))
                } else {
                    Ok(VmValue::Null)
                }
            }
            EntityBuiltin::EntityCount => {
                expect_0(name, args, span)?;
                let count = i64::try_from(self.host.entity_count())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(VmValue::Int(count))
            }
            EntityBuiltin::CountEntitiesInRadius => {
                let (center, radius) = match args.len() {
                    2 => {
                        let VmValue::Vec3(pi) = args[0] else {
                            return Err(EvalError::type_error(
                                format!(
                                    "count_entities_in_radius() 2-arg form requires (vec3, radius), got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            ));
                        };
                        let pos = self.scratch.vec3_arena[pi as usize];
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
                if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0 {
                    return Err(EvalError::non_finite(
                        "count_entities_in_radius() requires finite center and radius >= 0",
                        Some(span),
                    ));
                }
                let count = i64::try_from(self.host.count_entities_in_radius(center, radius))
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(VmValue::Int(count))
            }
            EntityBuiltin::FindEntityInRadius => {
                let (center, radius, index_val) = match args.len() {
                    3 => {
                        let VmValue::Vec3(pi) = args[0] else {
                            return Err(EvalError::type_error(
                                format!(
                                    "find_entity_in_radius() 3-arg form requires (vec3, radius, index), got {}",
                                    args[0].type_name()
                                ),
                                Some(span),
                            ));
                        };
                        let pos = self.scratch.vec3_arena[pi as usize];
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
                if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() || radius < 0.0 {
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
                    return Ok(VmValue::Null);
                }
                let Ok(idx) = usize::try_from(index) else {
                    return Ok(VmValue::Null);
                };
                let start = self.scratch.str_arena.len();
                if self
                    .host
                    .copy_entity_in_radius(center, radius, idx, &mut self.scratch.str_arena)
                {
                    Ok(self.scratch.finish_arena_str(start))
                } else {
                    Ok(VmValue::Null)
                }
            }
            EntityBuiltin::FindEntityByLabel => {
                let label = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                self.scratch.tmp_str.clear();
                if self
                    .host
                    .copy_entity_by_label(label, &mut self.scratch.tmp_str)
                {
                    let start = self.scratch.str_arena.len();
                    self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                    Ok(self.scratch.finish_arena_str(start))
                } else {
                    Ok(VmValue::Null)
                }
            }
            EntityBuiltin::GetLabel => {
                let id = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                self.scratch.tmp_str.clear();
                if self.host.copy_label(id, &mut self.scratch.tmp_str) {
                    let start = self.scratch.str_arena.len();
                    self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                    Ok(self.scratch.finish_arena_str(start))
                } else {
                    Ok(VmValue::Null)
                }
            }
            EntityBuiltin::GetParent => {
                let id = expect_opt_1_str_or_self(
                    name,
                    args,
                    strings,
                    str_arena,
                    str_spans,
                    self.host.entity_id(),
                    span,
                )?;
                self.scratch.tmp_str.clear();
                if self.host.copy_parent(id, &mut self.scratch.tmp_str) {
                    let start = self.scratch.str_arena.len();
                    self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                    Ok(self.scratch.finish_arena_str(start))
                } else {
                    Ok(VmValue::Null)
                }
            }
            EntityBuiltin::GetChildrenCount => {
                let id = expect_opt_1_str_or_self(
                    name,
                    args,
                    strings,
                    str_arena,
                    str_spans,
                    self.host.entity_id(),
                    span,
                )?;
                let count = i64::try_from(self.host.get_children_count(id))
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(VmValue::Int(count))
            }
            EntityBuiltin::HasComponent => {
                let (entity_id, kind) =
                    match args.len() {
                        1 => {
                            let kind = args[0].as_str(strings, str_arena, str_spans).ok_or_else(
                                || {
                                    EvalError::type_error(
                                        format!(
                                            "has_component() component kind must be str, got {}",
                                            args[0].type_name()
                                        ),
                                        Some(span),
                                    )
                                },
                            )?;
                            (self.host.entity_id(), kind)
                        }
                        2 => {
                            let id =
                                args[0]
                                    .as_str(strings, str_arena, str_spans)
                                    .ok_or_else(|| {
                                        EvalError::type_error(
                                            format!(
                                                "has_component() entity_id must be str, got {}",
                                                args[0].type_name()
                                            ),
                                            Some(span),
                                        )
                                    })?;
                            let kind = args[1].as_str(strings, str_arena, str_spans).ok_or_else(
                                || {
                                    EvalError::type_error(
                                        format!(
                                            "has_component() component kind must be str, got {}",
                                            args[1].type_name()
                                        ),
                                        Some(span),
                                    )
                                },
                            )?;
                            (id, kind)
                        }
                        got => {
                            return Err(EvalError::arity_error(name, "1 or 2", got, Some(span)));
                        }
                    };
                Ok(VmValue::Bool(self.host.has_component(entity_id, kind)))
            }
            EntityBuiltin::CountEntitiesWithComponent => {
                let kind = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                let count = i64::try_from(self.host.count_entities_with_component(kind))
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                Ok(VmValue::Int(count))
            }
            EntityBuiltin::FindNearestWithComponent => {
                if args.is_empty() || args.len() > 2 {
                    return Err(EvalError::arity_error(
                        name,
                        "1 or 2",
                        args.len(),
                        Some(span),
                    ));
                }
                let kind = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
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
                self.scratch.tmp_str.clear();
                if self
                    .host
                    .copy_nearest_with_component(kind, max_dist, &mut self.scratch.tmp_str)
                {
                    let start = self.scratch.str_arena.len();
                    self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                    Ok(self.scratch.finish_arena_str(start))
                } else {
                    Ok(VmValue::Null)
                }
            }
            EntityBuiltin::GetEntityRotation => {
                let id = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                match self.host.get_entity_rotation(id) {
                    Some(yaw) => Ok(VmValue::Float(Self::checked_f64(yaw, Some(span))?)),
                    None => Ok(VmValue::Null),
                }
            }
            EntityBuiltin::GetEntityScale => {
                let id = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                match self.host.get_entity_scale(id) {
                    Some([sx, sy, sz]) => {
                        let res = [
                            Self::checked_f64(sx, Some(span))?,
                            Self::checked_f64(sy, Some(span))?,
                            Self::checked_f64(sz, Some(span))?,
                        ];
                        Ok(self.scratch.push_vec3(res))
                    }
                    None => Ok(VmValue::Null),
                }
            }
            EntityBuiltin::IsActive => {
                let id = expect_opt_1_str_or_self(
                    name,
                    args,
                    strings,
                    str_arena,
                    str_spans,
                    self.host.entity_id(),
                    span,
                )?;
                Ok(VmValue::Bool(self.host.is_active(id)))
            }
            EntityBuiltin::DistanceTo => {
                let Some(cur) = self.host.get_entity_pos(self.host.entity_id()) else {
                    return Ok(VmValue::Float(-1.0));
                };
                let other = match args.len() {
                    1 => match &args[0] {
                        other if other.as_str(strings, str_arena, str_spans).is_some() => {
                            let other_id = other.as_str(strings, str_arena, str_spans).unwrap();
                            let Some(pos) = self.host.get_entity_pos(other_id) else {
                                return Ok(VmValue::Float(-1.0));
                            };
                            pos
                        }
                        VmValue::Vec3(pi) => self.scratch.vec3_arena[*pi as usize],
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
                Ok(VmValue::Float(Self::checked_f64(dist, Some(span))?))
            }
            EntityBuiltin::MoveTowardEntity => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let other_id = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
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
                    return Ok(VmValue::Bool(false));
                };
                let Some(target) = self.host.get_entity_pos(other_id) else {
                    return Ok(VmValue::Bool(false));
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
                    return Ok(VmValue::Bool(true));
                }
                if max_step == 0.0 {
                    return Ok(VmValue::Bool(false));
                }
                if dist <= max_step {
                    self.host
                        .set_pos(target)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    return Ok(VmValue::Bool(true));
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
                Ok(VmValue::Bool(rem <= ARRIVE_EPS))
            }
            EntityBuiltin::GetRotation => {
                expect_0(name, args, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    self.host.get_rotation(),
                    Some(span),
                )?))
            }
            EntityBuiltin::SetRotation => {
                let yaw = expect_1_num(name, args, span)?;
                self.host
                    .set_rotation(yaw)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            EntityBuiltin::SetRotationEuler => {
                let [rx, ry, rz] =
                    expect_vec3_or_3_nums(name, args, &self.scratch.vec3_arena, span)?;
                self.host
                    .set_rotation_euler(rx, ry, rz)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            EntityBuiltin::LookAt => {
                let target = expect_vec3_or_3_nums(name, args, &self.scratch.vec3_arena, span)?;
                self.host
                    .look_at(target)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            EntityBuiltin::GetScale => {
                expect_0(name, args, span)?;
                let [sx, sy, sz] = self.host.get_scale();
                Ok(self.scratch.push_vec3([
                    canonical_f64(sx),
                    canonical_f64(sy),
                    canonical_f64(sz),
                ]))
            }
            EntityBuiltin::SetScale => {
                let scale = expect_vec3_or_3_nums(name, args, &self.scratch.vec3_arena, span)?;
                self.host
                    .set_scale(scale)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            EntityBuiltin::SetVisible => match args.len() {
                1 => {
                    let visible = args[0].as_bool().ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_visible() requires bool, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    self.scratch.key_buf.clear();
                    self.scratch.key_buf.push_str(self.host.entity_id());
                    let updated = self
                        .host
                        .set_visible(self.scratch.key_buf.as_str(), visible)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(VmValue::Bool(updated))
                }
                2 => {
                    let id = args[0]
                        .as_str(strings, str_arena, str_spans)
                        .ok_or_else(|| {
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
                    Ok(VmValue::Bool(updated))
                }
                n => Err(EvalError::arity_error(name, "1 or 2", n, Some(span))),
            },
            EntityBuiltin::SetActive => match args.len() {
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
                    Ok(VmValue::Null)
                }
                2 => {
                    let id = args[0]
                        .as_str(strings, str_arena, str_spans)
                        .ok_or_else(|| {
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
                    Ok(VmValue::Bool(updated))
                }
                n => Err(EvalError::arity_error(name, "1 or 2", n, Some(span))),
            },
            EntityBuiltin::SpawnPrimitive => {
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
                let kind = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "spawn_primitive() kind must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                let (pos, label, color, scale) =
                    if let VmValue::Vec3(pi) = args[1] {
                        let pos = self.scratch.vec3_arena[pi as usize];
                        if args.len() > 3 {
                            return Err(EvalError::arity_error(
                                name,
                                "2 or 3 with vec3 position",
                                args.len(),
                                Some(span),
                            ));
                        }
                        let label = if args.len() == 3 {
                            Some(args[2].as_str(strings, str_arena, str_spans).ok_or_else(
                                || {
                                    EvalError::type_error(
                                        format!(
                                            "spawn_primitive() label must be str, got {}",
                                            args[2].type_name()
                                        ),
                                        Some(span),
                                    )
                                },
                            )?)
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
                            Some(args[4].as_str(strings, str_arena, str_spans).ok_or_else(
                                || {
                                    EvalError::type_error(
                                        format!(
                                            "spawn_primitive() label must be str, got {}",
                                            args[4].type_name()
                                        ),
                                        Some(span),
                                    )
                                },
                            )?)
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
                Ok(self.scratch.push_owned_str(uuid))
            }
            EntityBuiltin::DespawnEntity => {
                let id = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                let removed = self
                    .host
                    .despawn_entity(id)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(removed))
            }
            EntityBuiltin::DespawnSelf => {
                expect_0(name, args, span)?;
                self.host.despawn_self();
                Ok(VmValue::Null)
            }
        }
    }
}
