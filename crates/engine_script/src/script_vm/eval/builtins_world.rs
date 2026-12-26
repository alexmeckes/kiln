//! Deterministic RNG, cooldowns, persistent variables, game blackboard globals,
//! inputs, signals, events, audio cues, visual styling, HUD text, and camera shake builtins.

use super::args::{expect_1_num, expect_1_str, expect_3_nums, expect_4_nums, expect_key_arg};
use super::{
    EvalError, Evaluator, ScriptHost, StaticStrId, VmValue, deterministic_rand_f32, splitmix64_mix,
};
use crate::script_vm::compiler::WorldBuiltin;
use crate::script_vm::parser::Span;
use crate::script_vm::{
    MAX_SAFE_INT, MAX_SCRIPT_STRING_BYTES, ScriptValue, canonical_f64, is_valid_script_name,
};
use std::fmt::Write as _;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn call_world_builtin(
        &mut self,
        builtin: WorldBuiltin,
        arg_base: usize,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        let name = builtin.name();
        let strings = &self.program.strings;
        let args = &self.scratch.arg_stack[arg_base..];
        let str_arena = self.scratch.str_arena.as_str();
        let str_spans = self.scratch.str_spans.as_slice();
        match builtin {
            WorldBuiltin::PlayCue => {
                let cue = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                self.host
                    .play_cue(cue)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            WorldBuiltin::RandF32 => match args.len() {
                0 => Ok(VmValue::Float(Self::checked_f64(
                    self.host.next_rand_f32(),
                    Some(span),
                )?)),
                1 => {
                    let seed = args[0].as_i64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("rand_f32() seed must be int, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    Ok(VmValue::Float(deterministic_rand_f32(
                        seed as u64,
                        self.host.tick(),
                    )))
                }
                n => Err(EvalError::arity_error(name, "0 or 1", n, Some(span))),
            },
            WorldBuiltin::RandRange => match args.len() {
                2 => {
                    let min = args[0].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() min must be numeric, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() max must be numeric, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if !min.is_finite() || !max.is_finite() || min > max {
                        return Err(EvalError::type_error(
                            "rand_range() requires finite min <= max",
                            Some(span),
                        ));
                    }
                    let t = self.host.next_rand_f32();
                    Ok(VmValue::Float(Self::checked_f64(
                        min + t * (max - min),
                        Some(span),
                    )?))
                }
                3 => {
                    let seed = args[0].as_i64().ok_or_else(|| {
                        EvalError::type_error(
                            format!("rand_range() seed must be int, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let min = args[1].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() min must be numeric, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let max = args[2].as_f64().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "rand_range() max must be numeric, got {}",
                                args[2].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    if !min.is_finite() || !max.is_finite() || min > max {
                        return Err(EvalError::type_error(
                            "rand_range() requires finite min <= max",
                            Some(span),
                        ));
                    }
                    let t = deterministic_rand_f32(seed as u64, self.host.tick());
                    Ok(VmValue::Float(Self::checked_f64(
                        min + t * (max - min),
                        Some(span),
                    )?))
                }
                n => Err(EvalError::arity_error(name, "2 or 3", n, Some(span))),
            },
            WorldBuiltin::RandInt => {
                let (seed_u64, min, max) = match args.len() {
                    2 => {
                        let min = args[0].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() min must be int, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let max = args[1].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() max must be int, got {}", args[1].type_name()),
                                Some(span),
                            )
                        })?;
                        let mut h = 0xcbf2_9ce4_8422_2325u64;
                        for &b in self.host.entity_id().as_bytes() {
                            h = (h ^ u64::from(b)).wrapping_mul(0x1000_0000_01b3);
                        }
                        self.rng_counter = self.rng_counter.wrapping_add(1);
                        let seed = h ^ self.rng_counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                        (seed, min, max)
                    }
                    3 => {
                        let seed = args[0].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() seed must be int, got {}", args[0].type_name()),
                                Some(span),
                            )
                        })?;
                        let min = args[1].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() min must be int, got {}", args[1].type_name()),
                                Some(span),
                            )
                        })?;
                        let max = args[2].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!("rand_int() max must be int, got {}", args[2].type_name()),
                                Some(span),
                            )
                        })?;
                        (seed as u64, min, max)
                    }
                    got => {
                        return Err(EvalError::arity_error(name, "2 or 3", got, Some(span)));
                    }
                };
                if !(-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&min)
                    || !(-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&max)
                {
                    return Err(EvalError::int_overflow(Some(span)));
                }
                if min > max {
                    return Err(EvalError::type_error(
                        "rand_int() requires min <= max",
                        Some(span),
                    ));
                }
                if min == max {
                    return Ok(VmValue::Int(min));
                }
                let span_u64 = (i128::from(max) - i128::from(min)) as u64;
                let mix = splitmix64_mix(seed_u64, self.host.tick());
                let offset = mix % (span_u64 + 1);
                let rolled = (i128::from(min) + i128::from(offset)) as i64;
                Ok(VmValue::Int(rolled))
            }
            WorldBuiltin::CooldownReady => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let cd_name = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "cooldown_ready() name must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                if !is_valid_script_name(cd_name) {
                    return Err(EvalError::type_error(
                        "cooldown_ready() name must be 1..=64 printable bytes",
                        Some(span),
                    ));
                }
                let interval = args[1].as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "cooldown_ready() interval_ticks must be int, got {}",
                            args[1].type_name()
                        ),
                        Some(span),
                    )
                })?;
                if interval < 0 {
                    return Err(EvalError::type_error(
                        "cooldown_ready() interval_ticks must be >= 0",
                        Some(span),
                    ));
                }
                let lit_idx = match args[0] {
                    VmValue::LitStr(idx) => u16::try_from(idx).ok(),
                    _ => None,
                };
                if let Some(ready) = self
                    .host
                    .cooldown_ready_fast(lit_idx, cd_name, interval as u64)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?
                {
                    return Ok(VmValue::Bool(ready));
                }
                // Reuse scratch key buffer to avoid per-call heap allocation.
                self.scratch.key_buf.clear();
                let _ = write!(
                    &mut self.scratch.key_buf,
                    "__cd:{}:{cd_name}",
                    self.host.entity_id()
                );
                let key = self.scratch.key_buf.as_str();
                let current_tick = self.host.tick();
                let ready = match self.host.get_global(key) {
                    Some(ScriptValue::Int(last)) if last >= 0 => {
                        current_tick.saturating_sub(last as u64) >= interval as u64
                    }
                    _ => true,
                };
                if ready {
                    self.host
                        .set_global(key, ScriptValue::Int(current_tick as i64))
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(VmValue::Bool(true))
                } else {
                    Ok(VmValue::Bool(false))
                }
            }
            WorldBuiltin::GetVar => {
                let key = expect_key_arg(name, args, strings, str_arena, str_spans, span)?;
                let default_val = args.get(1).copied().unwrap_or(VmValue::Null);
                let first = args[0];
                self.scratch.tmp_str.clear();
                let tag = if let VmValue::LitStr(idx) = first
                    && let Ok(lit_idx) = u16::try_from(idx)
                {
                    self.host
                        .read_var_lit_fast(lit_idx, key, &mut self.scratch.tmp_str)
                } else {
                    self.host.get_var(key).map(|v| {
                        super::HostValueTag::from_script_into(v, &mut self.scratch.tmp_str)
                    })
                };
                if let Some(tag) = tag {
                    Ok(match tag {
                        super::HostValueTag::StrInBuf => {
                            let start = self.scratch.str_arena.len();
                            self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                            self.scratch.finish_arena_str(start)
                        }
                        other => VmValue::from_host_tag(other, 0, self.scratch),
                    })
                } else {
                    Ok(default_val)
                }
            }
            WorldBuiltin::GetVarOr => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!("get_var_or() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                let default_val = args[1];
                let first = args[0];
                self.scratch.tmp_str.clear();
                let tag = if let VmValue::LitStr(idx) = first
                    && let Ok(lit_idx) = u16::try_from(idx)
                {
                    self.host
                        .read_var_or_lit_fast(lit_idx, key, &mut self.scratch.tmp_str)
                } else {
                    self.host
                        .get_global(key)
                        .or_else(|| self.host.get_var(key))
                        .map(|v| {
                            super::HostValueTag::from_script_into(v, &mut self.scratch.tmp_str)
                        })
                };
                if let Some(tag) = tag {
                    Ok(match tag {
                        super::HostValueTag::StrInBuf => {
                            let start = self.scratch.str_arena.len();
                            self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                            self.scratch.finish_arena_str(start)
                        }
                        other => VmValue::from_host_tag(other, 0, self.scratch),
                    })
                } else {
                    Ok(default_val)
                }
            }
            WorldBuiltin::SetVar => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_var() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                let res = if let VmValue::LitStr(idx) = args[0]
                    && let Ok(lit_idx) = u16::try_from(idx)
                {
                    if let Some(s) = args[1].as_str(strings, str_arena, str_spans) {
                        self.host.set_var_lit_str(lit_idx, key, s)
                    } else {
                        let val = args[1].to_script_canonical(strings, self.scratch);
                        self.host.set_var_lit(lit_idx, key, val)
                    }
                } else {
                    let val = args[1].to_script_canonical(strings, self.scratch);
                    self.host.set_var(key, val)
                };
                res.map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => {
                let key = expect_key_arg(name, args, strings, str_arena, str_spans, span)?;
                let default_val = args.get(1).copied().unwrap_or(VmValue::Null);
                let first = args[0];
                self.scratch.tmp_str.clear();
                let tag = if let VmValue::LitStr(idx) = first
                    && let Ok(lit_idx) = u16::try_from(idx)
                {
                    self.host
                        .read_global_lit_fast(lit_idx, key, &mut self.scratch.tmp_str)
                } else {
                    self.host.get_global(key).map(|v| {
                        super::HostValueTag::from_script_into(v, &mut self.scratch.tmp_str)
                    })
                };
                if let Some(tag) = tag {
                    Ok(match tag {
                        super::HostValueTag::StrInBuf => {
                            let start = self.scratch.str_arena.len();
                            self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                            self.scratch.finish_arena_str(start)
                        }
                        other => VmValue::from_host_tag(other, 0, self.scratch),
                    })
                } else {
                    Ok(default_val)
                }
            }
            WorldBuiltin::SetGlobal | WorldBuiltin::GameSet => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!("{name}() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                let res = if let VmValue::LitStr(idx) = args[0]
                    && let Ok(lit_idx) = u16::try_from(idx)
                {
                    if let Some(s) = args[1].as_str(strings, str_arena, str_spans) {
                        self.host.set_global_lit_str(lit_idx, key, s)
                    } else {
                        let val = args[1].to_script_canonical(strings, self.scratch);
                        self.host.set_global_lit(lit_idx, key, val)
                    }
                } else {
                    let val = args[1].to_script_canonical(strings, self.scratch);
                    self.host.set_global(key, val)
                };
                res.map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            WorldBuiltin::GameAdd => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!("game_add() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                let delta_tag = match args[1] {
                    VmValue::Int(d) => Some(super::HostValueTag::Int(d)),
                    VmValue::Float(d) => Some(super::HostValueTag::Float(d)),
                    _ => None,
                };
                if let Some(dt) = delta_tag {
                    let lit_idx = match args[0] {
                        VmValue::LitStr(idx) => u16::try_from(idx).ok(),
                        _ => None,
                    };
                    if let Some(next_tag) = self
                        .host
                        .game_add_fast(lit_idx, key, dt, true)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?
                    {
                        return Ok(match next_tag {
                            super::HostValueTag::Int(v) => VmValue::Int(v),
                            super::HostValueTag::Float(v) => VmValue::Float(v),
                            _ => VmValue::Null,
                        });
                    }
                }
                let current = self.host.get_global(key).unwrap_or(ScriptValue::Int(0));
                let next = match (&current, &args[1]) {
                    (ScriptValue::Null, VmValue::Int(d)) => {
                        ScriptValue::Int(Self::checked_i64(Some(*d), Some(span))?)
                    }
                    (ScriptValue::Null, VmValue::Float(d)) => {
                        ScriptValue::Float(Self::checked_f64(*d, Some(span))?)
                    }
                    (ScriptValue::Int(c), VmValue::Int(d)) => {
                        ScriptValue::Int(Self::checked_i64(c.checked_add(*d), Some(span))?)
                    }
                    (c, d) if c.as_f64().is_some() && d.as_f64().is_some() => ScriptValue::Float(
                        Self::checked_f64(c.as_f64().unwrap() + d.as_f64().unwrap(), Some(span))?,
                    ),
                    (c, d) => {
                        return Err(EvalError::type_error(
                            format!(
                                "game_add() requires numeric state and delta, got {} and {}",
                                c.type_name(),
                                d.type_name()
                            ),
                            Some(span),
                        ));
                    }
                };
                let ret = match next {
                    ScriptValue::Int(v) => VmValue::Int(v),
                    ScriptValue::Float(v) => VmValue::Float(v),
                    _ => unreachable!(),
                };
                self.host
                    .set_global(key, next)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(ret)
            }
            WorldBuiltin::Str => {
                if args.len() != 1 {
                    return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                }
                match args[0] {
                    VmValue::Null => Ok(VmValue::StaticStr(StaticStrId::Null)),
                    VmValue::Bool(true) => Ok(VmValue::StaticStr(StaticStrId::True)),
                    VmValue::Bool(false) => Ok(VmValue::StaticStr(StaticStrId::False)),
                    VmValue::LitStr(idx) => {
                        if strings[idx as usize].len() > MAX_SCRIPT_STRING_BYTES {
                            return Err(EvalError::host_error(
                                format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                                Some(span),
                            ));
                        }
                        Ok(VmValue::LitStr(idx))
                    }
                    VmValue::StaticStr(id) => Ok(VmValue::StaticStr(id)),
                    VmValue::OwnedStr(idx) => {
                        let (_, len) = str_spans[idx as usize];
                        if len as usize > MAX_SCRIPT_STRING_BYTES {
                            return Err(EvalError::host_error(
                                format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                                Some(span),
                            ));
                        }
                        Ok(VmValue::OwnedStr(idx))
                    }
                    VmValue::Int(i) => {
                        let start = self.scratch.str_arena.len();
                        let _ = write!(&mut self.scratch.str_arena, "{i}");
                        if self.scratch.str_arena.len() - start > MAX_SCRIPT_STRING_BYTES {
                            self.scratch.str_arena.truncate(start);
                            return Err(EvalError::host_error(
                                format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                                Some(span),
                            ));
                        }
                        Ok(self.scratch.finish_arena_str(start))
                    }
                    VmValue::Float(f) => {
                        let start = self.scratch.str_arena.len();
                        let _ = write!(&mut self.scratch.str_arena, "{}", canonical_f64(f));
                        if self.scratch.str_arena.len() - start > MAX_SCRIPT_STRING_BYTES {
                            self.scratch.str_arena.truncate(start);
                            return Err(EvalError::host_error(
                                format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                                Some(span),
                            ));
                        }
                        Ok(self.scratch.finish_arena_str(start))
                    }
                    VmValue::Vec2(idx) => {
                        let [x, y] = self.scratch.vec2_arena[idx as usize];
                        let start = self.scratch.str_arena.len();
                        let _ = write!(
                            &mut self.scratch.str_arena,
                            "({}, {})",
                            canonical_f64(x),
                            canonical_f64(y)
                        );
                        if self.scratch.str_arena.len() - start > MAX_SCRIPT_STRING_BYTES {
                            self.scratch.str_arena.truncate(start);
                            return Err(EvalError::host_error(
                                format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                                Some(span),
                            ));
                        }
                        Ok(self.scratch.finish_arena_str(start))
                    }
                    VmValue::Vec3(idx) => {
                        let [x, y, z] = self.scratch.vec3_arena[idx as usize];
                        let start = self.scratch.str_arena.len();
                        let _ = write!(
                            &mut self.scratch.str_arena,
                            "({}, {}, {})",
                            canonical_f64(x),
                            canonical_f64(y),
                            canonical_f64(z)
                        );
                        if self.scratch.str_arena.len() - start > MAX_SCRIPT_STRING_BYTES {
                            self.scratch.str_arena.truncate(start);
                            return Err(EvalError::host_error(
                                format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                                Some(span),
                            ));
                        }
                        Ok(self.scratch.finish_arena_str(start))
                    }
                }
            }
            WorldBuiltin::GetParam => {
                let key = expect_key_arg(name, args, strings, str_arena, str_spans, span)?;
                let default_val = args.get(1).copied().unwrap_or(VmValue::Null);
                self.scratch.tmp_str.clear();
                if let Some(tag) = self.host.read_param_fast(key, &mut self.scratch.tmp_str) {
                    Ok(match tag {
                        super::HostValueTag::StrInBuf => {
                            let start = self.scratch.str_arena.len();
                            self.scratch.str_arena.push_str(&self.scratch.tmp_str);
                            self.scratch.finish_arena_str(start)
                        }
                        other => VmValue::from_host_tag(other, 0, self.scratch),
                    })
                } else {
                    Ok(default_val)
                }
            }
            WorldBuiltin::ActionPressed | WorldBuiltin::InputDown => {
                let key = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                Ok(VmValue::Bool(self.host.action_pressed(key)))
            }
            WorldBuiltin::InputPressed => {
                let key = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                Ok(VmValue::Bool(self.host.input_pressed(key)))
            }
            WorldBuiltin::IsPressed => {
                let key = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                Ok(VmValue::Bool(self.host.action_value(key) > 0.5))
            }
            WorldBuiltin::GetInputAxis | WorldBuiltin::InputAxis => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let neg = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "get_input_axis() neg_action must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                let pos = args[1]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "get_input_axis() pos_action must be str, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                let axis =
                    (self.host.action_value(pos) - self.host.action_value(neg)).clamp(-1.0, 1.0);
                Ok(VmValue::Float(Self::checked_f64(axis, Some(span))?))
            }
            WorldBuiltin::ActionValue => {
                let key = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                Ok(VmValue::Float(Self::checked_f64(
                    self.host.action_value(key),
                    Some(span),
                )?))
            }
            WorldBuiltin::EmitSignal => {
                let key = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                self.host
                    .emit_signal(key)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            WorldBuiltin::HasSignal => {
                let key = expect_1_str(name, args, strings, str_arena, str_spans, span)?;
                Ok(VmValue::Bool(self.host.has_signal(key)))
            }
            WorldBuiltin::EmitEvent => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let key = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!("emit_event() name must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                let val = args[1].to_script_canonical(strings, self.scratch);
                self.host
                    .emit_event(key, val)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Null)
            }
            WorldBuiltin::SetColor => {
                let (r, g, b) = expect_3_nums(name, args, span)?;
                if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "set_color() requires finite RGB components",
                        Some(span),
                    ));
                }
                let rgb = [
                    canonical_f64(r.clamp(0.0, 1.0)),
                    canonical_f64(g.clamp(0.0, 1.0)),
                    canonical_f64(b.clamp(0.0, 1.0)),
                ];
                let updated = self
                    .host
                    .set_color(rgb)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(updated))
            }
            WorldBuiltin::SetEmissive => {
                let (r, g, b) = expect_3_nums(name, args, span)?;
                if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                    return Err(EvalError::non_finite(
                        "set_emissive() requires finite RGB components",
                        Some(span),
                    ));
                }
                let rgb = [
                    canonical_f64(r.clamp(0.0, 10.0)),
                    canonical_f64(g.clamp(0.0, 10.0)),
                    canonical_f64(b.clamp(0.0, 10.0)),
                ];
                let updated = self
                    .host
                    .set_emissive(rgb)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(updated))
            }
            WorldBuiltin::SetSpriteTint => {
                let (r, g, b, a) = expect_4_nums(name, args, span)?;
                if !r.is_finite() || !g.is_finite() || !b.is_finite() || !a.is_finite() {
                    return Err(EvalError::non_finite(
                        "set_sprite_tint() requires finite RGBA components",
                        Some(span),
                    ));
                }
                let rgba = [
                    canonical_f64(r.clamp(0.0, 1.0)),
                    canonical_f64(g.clamp(0.0, 1.0)),
                    canonical_f64(b.clamp(0.0, 1.0)),
                    canonical_f64(a.clamp(0.0, 1.0)),
                ];
                let updated = self
                    .host
                    .set_sprite_tint(rgba)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(updated))
            }
            WorldBuiltin::SetUiText => {
                if args.len() != 2 {
                    return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                }
                let target_id = args[0]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_ui_text() entity_id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                let text = args[1]
                    .as_str(strings, str_arena, str_spans)
                    .ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_ui_text() text must be str, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                if text.len() > MAX_SCRIPT_STRING_BYTES
                    || text
                        .chars()
                        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
                {
                    return Err(EvalError::type_error(
                        format!(
                            "set_ui_text() text must be <= {MAX_SCRIPT_STRING_BYTES} bytes of valid text without control characters"
                        ),
                        Some(span),
                    ));
                }
                let updated = self
                    .host
                    .set_ui_text(target_id, text)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(updated))
            }
            WorldBuiltin::TriggerCameraShake => {
                let intensity = expect_1_num(name, args, span)?;
                if !intensity.is_finite() {
                    return Err(EvalError::non_finite(
                        "trigger_camera_shake() intensity must be finite",
                        Some(span),
                    ));
                }
                if intensity < 0.0 {
                    return Err(EvalError::type_error(
                        "trigger_camera_shake() intensity must be >= 0",
                        Some(span),
                    ));
                }
                let clamped = canonical_f64(intensity.clamp(0.0, 1.0));
                let updated = self
                    .host
                    .trigger_camera_shake(clamped)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                Ok(VmValue::Bool(updated))
            }
        }
    }
}
