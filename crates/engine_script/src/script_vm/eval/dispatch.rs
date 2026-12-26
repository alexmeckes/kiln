//! Fast-path world, entity, and math builtin dispatch helpers invoked by the
//! bytecode VM loop in [`super::expr`].

use super::ops::{checked_f64_free, checked_i64_free};
use super::{EvalError, Evaluator, ScriptHost, VmValue};
use crate::script_vm::bytecode::{BytecodeChunk, WorldGetKind, WorldSetKind};
use crate::script_vm::canonical_f64;
use crate::script_vm::compiler::{EntityBuiltin, MathBuiltin, WorldBuiltin};
use crate::script_vm::parser::Span;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    #[inline(never)]
    pub(super) fn read_world_lit_direct(
        &mut self,
        kind: WorldGetKind,
        key_idx: u16,
    ) -> Option<VmValue> {
        let key = self.program.str_at(key_idx);
        let start = self.scratch.str_arena.len();
        let tag = match kind {
            WorldGetKind::Var => {
                self.host
                    .read_var_lit_fast(key_idx, key, &mut self.scratch.str_arena)
            }
            WorldGetKind::Global => {
                self.host
                    .read_global_lit_fast(key_idx, key, &mut self.scratch.str_arena)
            }
            WorldGetKind::VarOr => {
                self.host
                    .read_var_or_lit_fast(key_idx, key, &mut self.scratch.str_arena)
            }
            WorldGetKind::Param => {
                self.host
                    .read_param_lit_fast(key_idx, key, &mut self.scratch.str_arena)
            }
        };
        tag.map(|t| VmValue::from_host_tag(t, start, self.scratch))
    }

    #[inline(always)]
    fn vm_to_non_str_tag(&self, val: VmValue) -> super::HostValueTag {
        match val {
            VmValue::Null => super::HostValueTag::Null,
            VmValue::Bool(b) => super::HostValueTag::Bool(b),
            VmValue::Int(i) => super::HostValueTag::Int(i),
            VmValue::Float(f) => super::HostValueTag::Float(canonical_f64(f)),
            VmValue::Vec2(idx) => {
                let [x, y] = self.scratch.vec2_arena[idx as usize];
                super::HostValueTag::Vec2([canonical_f64(x), canonical_f64(y)])
            }
            VmValue::Vec3(idx) => {
                let [x, y, z] = self.scratch.vec3_arena[idx as usize];
                super::HostValueTag::Vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)])
            }
            VmValue::LitStr(_) | VmValue::StaticStr(_) | VmValue::OwnedStr(_) => unreachable!(),
        }
    }

    #[inline(never)]
    pub(super) fn exec_world_set_val(
        &mut self,
        kind: WorldSetKind,
        key_idx: u16,
        val: VmValue,
        span: Span,
    ) -> Result<(), EvalError> {
        let key = self.program.str_at(key_idx);
        match kind {
            WorldSetKind::SetVar => {
                let res = if let Some(s) = val.as_str(
                    &self.program.strings,
                    &self.scratch.str_arena,
                    &self.scratch.str_spans,
                ) {
                    self.host.set_var_lit_str(key_idx, key, s)
                } else {
                    let tag = self.vm_to_non_str_tag(val);
                    self.host.set_var_lit_tag(key_idx, key, tag)
                };
                res.map_err(|e| EvalError::host_error(e, Some(span)))
            }
            WorldSetKind::SetGlobal => {
                let res = if let Some(s) = val.as_str(
                    &self.program.strings,
                    &self.scratch.str_arena,
                    &self.scratch.str_spans,
                ) {
                    self.host.set_global_lit_str(key_idx, key, s)
                } else {
                    let tag = self.vm_to_non_str_tag(val);
                    self.host.set_global_lit_tag(key_idx, key, tag)
                };
                res.map_err(|e| EvalError::host_error(e, Some(span)))
            }
            WorldSetKind::GameAdd => {
                let _ = self.exec_game_add_lit(key_idx, key, val, span, false)?;
                Ok(())
            }
        }
    }

    #[inline(never)]
    pub(super) fn exec_game_add_lit(
        &mut self,
        key_idx: u16,
        key: &str,
        delta: VmValue,
        span: Span,
        result_observed: bool,
    ) -> Result<VmValue, EvalError> {
        let delta_tag = match delta {
            VmValue::Int(d) => Some(super::HostValueTag::Int(d)),
            VmValue::Float(d) => Some(super::HostValueTag::Float(d)),
            _ => None,
        };
        if let Some(dt) = delta_tag
            && let Some(next_tag) = self
                .host
                .game_add_fast(Some(key_idx), key, dt, result_observed)
                .map_err(|e| EvalError::host_error(e, Some(span)))?
        {
            return Ok(match next_tag {
                super::HostValueTag::Int(v) => VmValue::Int(v),
                super::HostValueTag::Float(v) => VmValue::Float(v),
                _ => VmValue::Null,
            });
        }
        self.scratch.tmp_str.clear();
        let current = self
            .host
            .read_global_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
            .unwrap_or(super::HostValueTag::Int(0));
        let (next_tag, next_vm) = match (current, delta) {
            (super::HostValueTag::Null, VmValue::Int(d)) => {
                let v = Self::checked_i64(Some(d), Some(span))?;
                (super::HostValueTag::Int(v), VmValue::Int(v))
            }
            (super::HostValueTag::Null, VmValue::Float(d)) => {
                let v = Self::checked_f64(d, Some(span))?;
                (super::HostValueTag::Float(v), VmValue::Float(v))
            }
            (super::HostValueTag::Int(c), VmValue::Int(d)) => {
                let v = Self::checked_i64(c.checked_add(d), Some(span))?;
                (super::HostValueTag::Int(v), VmValue::Int(v))
            }
            (super::HostValueTag::Int(c), VmValue::Float(d)) => {
                let v = Self::checked_f64((c as f64) + d, Some(span))?;
                (super::HostValueTag::Float(v), VmValue::Float(v))
            }
            (super::HostValueTag::Float(c), VmValue::Int(d)) => {
                let v = Self::checked_f64(c + (d as f64), Some(span))?;
                (super::HostValueTag::Float(v), VmValue::Float(v))
            }
            (super::HostValueTag::Float(c), VmValue::Float(d)) => {
                let v = Self::checked_f64(c + d, Some(span))?;
                (super::HostValueTag::Float(v), VmValue::Float(v))
            }
            (c, d) => {
                let c_name = match c {
                    super::HostValueTag::Null => "null",
                    super::HostValueTag::Bool(_) => "bool",
                    super::HostValueTag::Int(_) => "int",
                    super::HostValueTag::Float(_) => "float",
                    super::HostValueTag::StrInBuf => "str",
                    super::HostValueTag::Vec2(_) => "vec2",
                    super::HostValueTag::Vec3(_) => "vec3",
                };
                return Err(EvalError::type_error(
                    format!(
                        "game_add() requires numeric state and delta, got {c_name} and {}",
                        d.type_name()
                    ),
                    Some(span),
                ));
            }
        };
        self.host
            .set_global_lit_tag(key_idx, key, next_tag)
            .map_err(|e| EvalError::host_error(e, Some(span)))?;
        Ok(next_vm)
    }

    #[inline(never)]
    pub(super) fn exec_entity_pop(
        &mut self,
        b: EntityBuiltin,
        argc: usize,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let arg_base = self.scratch.arg_stack.len() - argc;
        match (b, argc) {
            (EntityBuiltin::SetPos, 3) => {
                if let (Some(x), Some(y), Some(z)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                ) {
                    self.scratch.arg_stack.truncate(arg_base);
                    return self
                        .host
                        .set_pos([x, y, z])
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])));
                }
            }
            (EntityBuiltin::SetRotation, 1) => {
                if let Some(yaw) = self.scratch.arg_stack[arg_base].as_f64() {
                    self.scratch.arg_stack.truncate(arg_base);
                    return self
                        .host
                        .set_rotation(yaw)
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])));
                }
            }
            (EntityBuiltin::Translate | EntityBuiltin::MoveBy, 3) => {
                if let (Some(dx), Some(dy), Some(dz)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                ) {
                    self.scratch.arg_stack.truncate(arg_base);
                    return self
                        .host
                        .translate([dx, dy, dz])
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])));
                }
            }
            (EntityBuiltin::SetScale, 3) => {
                if let (Some(sx), Some(sy), Some(sz)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                ) {
                    self.scratch.arg_stack.truncate(arg_base);
                    return self
                        .host
                        .set_scale([sx, sy, sz])
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])));
                }
            }
            _ => {}
        }
        self.call_entity_builtin(b, arg_base, chunk.spans[op_ip])?;
        self.scratch.arg_stack.truncate(arg_base);
        Ok(())
    }

    #[inline(never)]
    pub(super) fn exec_world_pop(
        &mut self,
        b: WorldBuiltin,
        argc: usize,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let arg_base = self.scratch.arg_stack.len() - argc;
        match (b, argc) {
            (WorldBuiltin::SetEmissive, 3) => {
                if let (Some(r), Some(g), Some(bl)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                ) && r.is_finite()
                    && g.is_finite()
                    && bl.is_finite()
                {
                    self.scratch.arg_stack.truncate(arg_base);
                    let rgb = [
                        canonical_f64(r.clamp(0.0, 10.0)),
                        canonical_f64(g.clamp(0.0, 10.0)),
                        canonical_f64(bl.clamp(0.0, 10.0)),
                    ];
                    let _ = self
                        .host
                        .set_emissive(rgb)
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])))?;
                    return Ok(());
                }
            }
            (WorldBuiltin::SetColor, 3) => {
                if let (Some(r), Some(g), Some(bl)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                ) && r.is_finite()
                    && g.is_finite()
                    && bl.is_finite()
                {
                    self.scratch.arg_stack.truncate(arg_base);
                    let rgb = [
                        canonical_f64(r.clamp(0.0, 1.0)),
                        canonical_f64(g.clamp(0.0, 1.0)),
                        canonical_f64(bl.clamp(0.0, 1.0)),
                    ];
                    let _ = self
                        .host
                        .set_color(rgb)
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])))?;
                    return Ok(());
                }
            }
            (WorldBuiltin::SetSpriteTint, 4) => {
                if let (Some(r), Some(g), Some(bl), Some(a)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                    self.scratch.arg_stack[arg_base + 3].as_f64(),
                ) && r.is_finite()
                    && g.is_finite()
                    && bl.is_finite()
                    && a.is_finite()
                {
                    self.scratch.arg_stack.truncate(arg_base);
                    let rgba = [
                        canonical_f64(r.clamp(0.0, 1.0)),
                        canonical_f64(g.clamp(0.0, 1.0)),
                        canonical_f64(bl.clamp(0.0, 1.0)),
                        canonical_f64(a.clamp(0.0, 1.0)),
                    ];
                    let _ = self
                        .host
                        .set_sprite_tint(rgba)
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])))?;
                    return Ok(());
                }
            }
            (WorldBuiltin::GameAdd, 2) => {
                let first = self.scratch.arg_stack[arg_base];
                let delta = self.scratch.arg_stack[arg_base + 1];
                let delta_tag = match delta {
                    VmValue::Int(d) => Some(super::HostValueTag::Int(d)),
                    VmValue::Float(d) => Some(super::HostValueTag::Float(d)),
                    _ => None,
                };
                if let Some(dt) = delta_tag
                    && let Some(key) = first.as_str(
                        &self.program.strings,
                        &self.scratch.str_arena,
                        &self.scratch.str_spans,
                    )
                {
                    let lit_idx = match first {
                        VmValue::LitStr(idx) => u16::try_from(idx).ok(),
                        _ => None,
                    };
                    if self
                        .host
                        .game_add_fast(lit_idx, key, dt, false)
                        .map_err(|e| EvalError::host_error(e, Some(chunk.spans[op_ip])))?
                        .is_some()
                    {
                        self.scratch.arg_stack.truncate(arg_base);
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
        self.call_world_builtin(b, arg_base, chunk.spans[op_ip])?;
        self.scratch.arg_stack.truncate(arg_base);
        Ok(())
    }

    #[inline(never)]
    pub(super) fn exec_math1_val(
        &mut self,
        b: MathBuiltin,
        arg: VmValue,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<VmValue, EvalError> {
        match b {
            MathBuiltin::Sin => {
                if let Some(v) = arg.as_f64() {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::sin(v),
                        chunk,
                        op_ip,
                    )?));
                }
            }
            MathBuiltin::Cos => {
                if let Some(v) = arg.as_f64() {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::cos(v),
                        chunk,
                        op_ip,
                    )?));
                }
            }
            MathBuiltin::Sqrt => {
                if let Some(v) = arg.as_f64()
                    && v >= 0.0
                {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::sqrt(v),
                        chunk,
                        op_ip,
                    )?));
                }
            }
            MathBuiltin::Abs => match arg {
                VmValue::Float(f) => {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::fabs(f),
                        chunk,
                        op_ip,
                    )?));
                }
                VmValue::Int(i) => {
                    return Ok(VmValue::Int(checked_i64_free(
                        i.checked_abs(),
                        chunk,
                        op_ip,
                    )?));
                }
                _ => {}
            },
            MathBuiltin::Floor => {
                if let Some(v) = arg.as_f64() {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::floor(v),
                        chunk,
                        op_ip,
                    )?));
                }
            }
            MathBuiltin::Ceil => {
                if let Some(v) = arg.as_f64() {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::ceil(v),
                        chunk,
                        op_ip,
                    )?));
                }
            }
            MathBuiltin::Round => {
                if let Some(v) = arg.as_f64() {
                    return Ok(VmValue::Float(checked_f64_free(
                        libm::round(v),
                        chunk,
                        op_ip,
                    )?));
                }
            }
            _ => {}
        }
        let arg_base = self.scratch.arg_stack.len();
        self.scratch.arg_stack.push(arg);
        let res = self.call_math_builtin(b, arg_base, chunk.spans[op_ip]);
        self.scratch.arg_stack.truncate(arg_base);
        res
    }

    /// In-place fast-path math execution for the hottest 1/2/3-arg math ops,
    /// falling back to `call_math_builtin` for less frequent builtins or errors.
    #[inline(never)]
    pub(super) fn exec_math_op(
        &mut self,
        b: MathBuiltin,
        argc: usize,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let len = self.scratch.arg_stack.len();
        let arg_base = len - argc;
        match (b, argc) {
            (MathBuiltin::Clamp, 3) => match (
                self.scratch.arg_stack[arg_base],
                self.scratch.arg_stack[arg_base + 1],
                self.scratch.arg_stack[arg_base + 2],
            ) {
                (VmValue::Float(v), VmValue::Float(lo), VmValue::Float(hi)) if lo <= hi => {
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] =
                        VmValue::Float(canonical_f64(v.clamp(lo, hi)));
                    return Ok(());
                }
                (VmValue::Int(v), VmValue::Int(lo), VmValue::Int(hi)) if lo <= hi => {
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = VmValue::Int(v.clamp(lo, hi));
                    return Ok(());
                }
                _ => {}
            },
            (MathBuiltin::Sin, 1) => {
                if let Some(v) = self.scratch.arg_stack[arg_base].as_f64() {
                    let res = checked_f64_free(libm::sin(v), chunk, op_ip)?;
                    self.scratch.arg_stack[arg_base] = VmValue::Float(res);
                    return Ok(());
                }
            }
            (MathBuiltin::Cos, 1) => {
                if let Some(v) = self.scratch.arg_stack[arg_base].as_f64() {
                    let res = checked_f64_free(libm::cos(v), chunk, op_ip)?;
                    self.scratch.arg_stack[arg_base] = VmValue::Float(res);
                    return Ok(());
                }
            }
            (MathBuiltin::Abs, 1) => match self.scratch.arg_stack[arg_base] {
                VmValue::Float(f) => {
                    let res = checked_f64_free(libm::fabs(f), chunk, op_ip)?;
                    self.scratch.arg_stack[arg_base] = VmValue::Float(res);
                    return Ok(());
                }
                VmValue::Int(i) => {
                    let res = checked_i64_free(i.checked_abs(), chunk, op_ip)?;
                    self.scratch.arg_stack[arg_base] = VmValue::Int(res);
                    return Ok(());
                }
                _ => {}
            },
            (MathBuiltin::Sqrt, 1) => {
                if let Some(v) = self.scratch.arg_stack[arg_base].as_f64()
                    && v >= 0.0
                {
                    let res = checked_f64_free(libm::sqrt(v), chunk, op_ip)?;
                    self.scratch.arg_stack[arg_base] = VmValue::Float(res);
                    return Ok(());
                }
            }
            (MathBuiltin::Min, 2) => match (
                self.scratch.arg_stack[arg_base],
                self.scratch.arg_stack[arg_base + 1],
            ) {
                (VmValue::Float(a), VmValue::Float(b_val)) => {
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] =
                        VmValue::Float(canonical_f64(if a <= b_val { a } else { b_val }));
                    return Ok(());
                }
                (VmValue::Int(a), VmValue::Int(b_val)) => {
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = VmValue::Int(a.min(b_val));
                    return Ok(());
                }
                _ => {}
            },
            (MathBuiltin::Max, 2) => match (
                self.scratch.arg_stack[arg_base],
                self.scratch.arg_stack[arg_base + 1],
            ) {
                (VmValue::Float(a), VmValue::Float(b_val)) => {
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] =
                        VmValue::Float(canonical_f64(if a >= b_val { a } else { b_val }));
                    return Ok(());
                }
                (VmValue::Int(a), VmValue::Int(b_val)) => {
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = VmValue::Int(a.max(b_val));
                    return Ok(());
                }
                _ => {}
            },
            (MathBuiltin::Vec2, 2) => {
                if let (Some(x), Some(y)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                ) {
                    let cx = checked_f64_free(x, chunk, op_ip)?;
                    let cy = checked_f64_free(y, chunk, op_ip)?;
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = self.scratch.push_vec2([cx, cy]);
                    return Ok(());
                }
            }
            (MathBuiltin::Vec3, 3) => {
                if let (Some(x), Some(y), Some(z)) = (
                    self.scratch.arg_stack[arg_base].as_f64(),
                    self.scratch.arg_stack[arg_base + 1].as_f64(),
                    self.scratch.arg_stack[arg_base + 2].as_f64(),
                ) {
                    let cx = checked_f64_free(x, chunk, op_ip)?;
                    let cy = checked_f64_free(y, chunk, op_ip)?;
                    let cz = checked_f64_free(z, chunk, op_ip)?;
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = self.scratch.push_vec3([cx, cy, cz]);
                    return Ok(());
                }
            }
            _ => {}
        }
        let val = self.call_math_builtin(b, arg_base, chunk.spans[op_ip])?;
        self.scratch.arg_stack.truncate(arg_base);
        self.scratch.arg_stack.push(val);
        Ok(())
    }

    #[inline(never)]
    pub(super) fn exec_entity0(
        &mut self,
        b: EntityBuiltin,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        Ok(match b {
            EntityBuiltin::Tick => {
                let t = i64::try_from(self.host.tick())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                VmValue::Int(t)
            }
            EntityBuiltin::Dt => VmValue::Float(Self::checked_f64(self.host.dt(), Some(span))?),
            EntityBuiltin::GetPos => {
                let [x, y, z] = self.host.get_pos();
                self.scratch
                    .push_vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)])
            }
            EntityBuiltin::GetPosX => VmValue::Float(canonical_f64(self.host.get_pos()[0])),
            EntityBuiltin::GetPosY => VmValue::Float(canonical_f64(self.host.get_pos()[1])),
            EntityBuiltin::GetPosZ => VmValue::Float(canonical_f64(self.host.get_pos()[2])),
            EntityBuiltin::EntityId => self.scratch.push_str_copy(self.host.entity_id()),
            EntityBuiltin::EntityCount => {
                let c = i64::try_from(self.host.entity_count())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                VmValue::Int(c)
            }
            EntityBuiltin::GetRotation => {
                VmValue::Float(Self::checked_f64(self.host.get_rotation(), Some(span))?)
            }
            EntityBuiltin::GetScale => {
                let [sx, sy, sz] = self.host.get_scale();
                self.scratch
                    .push_vec3([canonical_f64(sx), canonical_f64(sy), canonical_f64(sz)])
            }
            EntityBuiltin::DespawnSelf => {
                self.host.despawn_self();
                VmValue::Null
            }
            _ => unreachable!(),
        })
    }

    #[inline(never)]
    pub(super) fn exec_world_lit1(
        &mut self,
        wb: WorldBuiltin,
        key_idx: u16,
        key: &str,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        Ok(match wb {
            WorldBuiltin::ActionPressed | WorldBuiltin::InputDown => {
                VmValue::Bool(self.host.action_pressed(key))
            }
            WorldBuiltin::InputPressed => VmValue::Bool(self.host.input_pressed(key)),
            WorldBuiltin::IsPressed => VmValue::Bool(self.host.action_value(key) > 0.5),
            WorldBuiltin::ActionValue => {
                VmValue::Float(Self::checked_f64(self.host.action_value(key), Some(span))?)
            }
            WorldBuiltin::HasSignal => VmValue::Bool(self.host.has_signal(key)),
            WorldBuiltin::EmitSignal => {
                self.host
                    .emit_signal(key)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                VmValue::Null
            }
            WorldBuiltin::PlayCue => {
                self.host
                    .play_cue(key)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                VmValue::Null
            }
            WorldBuiltin::GetVar => self
                .read_world_lit_direct(WorldGetKind::Var, key_idx)
                .unwrap_or(VmValue::Null),
            WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => self
                .read_world_lit_direct(WorldGetKind::Global, key_idx)
                .unwrap_or(VmValue::Null),
            WorldBuiltin::GetParam => self
                .read_world_lit_direct(WorldGetKind::Param, key_idx)
                .unwrap_or(VmValue::Null),
            _ => unreachable!(),
        })
    }

    #[inline(never)]
    pub(super) fn exec_world_set_lit2(
        &mut self,
        wb: WorldBuiltin,
        key_idx: u16,
        key: &str,
        span: Span,
    ) -> Result<(), EvalError> {
        let top_idx = self.scratch.arg_stack.len() - 1;
        let top_val = self.scratch.arg_stack[top_idx];
        match wb {
            WorldBuiltin::SetVar => {
                self.exec_world_set_val(WorldSetKind::SetVar, key_idx, top_val, span)?;
                self.scratch.arg_stack[top_idx] = VmValue::Null;
            }
            WorldBuiltin::SetGlobal | WorldBuiltin::GameSet => {
                self.exec_world_set_val(WorldSetKind::SetGlobal, key_idx, top_val, span)?;
                self.scratch.arg_stack[top_idx] = VmValue::Null;
            }
            WorldBuiltin::GameAdd => {
                let ret = self.exec_game_add_lit(key_idx, key, top_val, span, true)?;
                self.scratch.arg_stack[top_idx] = ret;
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}
