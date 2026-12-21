//! Deterministic RNG, cooldowns, persistent variables, game blackboard globals,
//! inputs, signals, events, audio cues, visual styling, HUD text, and camera shake builtins.

use super::expr::{
    expect_1_num, expect_1_str, expect_3_nums, expect_4_nums, expect_key_and_opt_default,
};
use super::{EvalError, Evaluator, ScriptHost, deterministic_rand_f32, splitmix64_mix};
use crate::script_vm::parser::Span;
use crate::script_vm::{
    MAX_SAFE_INT, MAX_SCRIPT_STRING_BYTES, ScriptValue, canonical_f64, is_valid_script_name,
};

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn try_call_world_builtin(
        &mut self,
        name: &str,
        arg_base: usize,
        span: Span,
    ) -> Option<Result<ScriptValue, EvalError>> {
        let mut unknown = false;
        let res: Result<ScriptValue, EvalError> = (|| {
            let args = &self.scratch.arg_stack[arg_base..];
            match name {
                "play_cue" => {
                    let cue = expect_1_str(name, args, span)?;
                    self.host
                        .play_cue(cue)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "rand_f32" => match args.len() {
                    0 => Ok(ScriptValue::Float(Self::checked_f64(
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
                        Ok(ScriptValue::Float(deterministic_rand_f32(
                            seed as u64,
                            self.host.tick(),
                        )))
                    }
                    n => Err(EvalError::arity_error(name, "0 or 1", n, Some(span))),
                },
                "rand_range" => match args.len() {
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
                        Ok(ScriptValue::Float(Self::checked_f64(
                            min + t * (max - min),
                            Some(span),
                        )?))
                    }
                    3 => {
                        let seed = args[0].as_i64().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "rand_range() seed must be int, got {}",
                                    args[0].type_name()
                                ),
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
                        Ok(ScriptValue::Float(Self::checked_f64(
                            min + t * (max - min),
                            Some(span),
                        )?))
                    }
                    n => Err(EvalError::arity_error(name, "2 or 3", n, Some(span))),
                },
                "rand_int" => {
                    let (seed_u64, min, max) = match args.len() {
                        2 => {
                            let min = args[0].as_i64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "rand_int() min must be int, got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            let max = args[1].as_i64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "rand_int() max must be int, got {}",
                                        args[1].type_name()
                                    ),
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
                                    format!(
                                        "rand_int() seed must be int, got {}",
                                        args[0].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            let min = args[1].as_i64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "rand_int() min must be int, got {}",
                                        args[1].type_name()
                                    ),
                                    Some(span),
                                )
                            })?;
                            let max = args[2].as_i64().ok_or_else(|| {
                                EvalError::type_error(
                                    format!(
                                        "rand_int() max must be int, got {}",
                                        args[2].type_name()
                                    ),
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
                        return Ok(ScriptValue::Int(min));
                    }
                    let span_u64 = (i128::from(max) - i128::from(min)) as u64;
                    let mix = splitmix64_mix(seed_u64, self.host.tick());
                    let offset = mix % (span_u64 + 1);
                    let rolled = (i128::from(min) + i128::from(offset)) as i64;
                    Ok(ScriptValue::Int(rolled))
                }
                "cooldown_ready" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let cd_name = args[0].as_str().ok_or_else(|| {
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
                    let key = format!("__cd:{}:{cd_name}", self.host.entity_id());
                    let current_tick = self.host.tick();
                    let ready = match self.host.get_global(&key) {
                        Some(ScriptValue::Int(last)) if last >= 0 => {
                            current_tick.saturating_sub(last as u64) >= interval as u64
                        }
                        _ => true,
                    };
                    if ready {
                        self.host
                            .set_global(&key, ScriptValue::Int(current_tick as i64))
                            .map_err(|e| EvalError::host_error(e, Some(span)))?;
                        Ok(ScriptValue::Bool(true))
                    } else {
                        Ok(ScriptValue::Bool(false))
                    }
                }
                "get_var" => {
                    let (key, default) = expect_key_and_opt_default(name, args, span)?;
                    Ok(self.host.get_var(key).unwrap_or(default))
                }
                "get_var_or" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let key = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!("get_var_or() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let default = args[1].clone();
                    Ok(self
                        .host
                        .get_global(key)
                        .or_else(|| self.host.get_var(key))
                        .unwrap_or(default))
                }
                "set_var" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let key = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!("set_var() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    self.host
                        .set_var(key, args[1].clone().canonicalize())
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "get_global" | "game_get" => {
                    let (key, default) = expect_key_and_opt_default(name, args, span)?;
                    Ok(self.host.get_global(key).unwrap_or(default))
                }
                "set_global" | "game_set" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let key = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!("{name}() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    self.host
                        .set_global(key, args[1].clone().canonicalize())
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "game_add" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let key = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!("game_add() key must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    let current = self.host.get_global(key).unwrap_or(ScriptValue::Int(0));
                    let next = match (&current, &args[1]) {
                        (ScriptValue::Null, ScriptValue::Int(d)) => {
                            ScriptValue::Int(Self::checked_i64(Some(*d), Some(span))?)
                        }
                        (ScriptValue::Null, ScriptValue::Float(d)) => {
                            ScriptValue::Float(Self::checked_f64(*d, Some(span))?)
                        }
                        (ScriptValue::Int(c), ScriptValue::Int(d)) => {
                            ScriptValue::Int(Self::checked_i64(c.checked_add(*d), Some(span))?)
                        }
                        (c, d) if c.as_f64().is_some() && d.as_f64().is_some() => {
                            ScriptValue::Float(Self::checked_f64(
                                c.as_f64().unwrap() + d.as_f64().unwrap(),
                                Some(span),
                            )?)
                        }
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
                    self.host
                        .set_global(key, next.clone())
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(next)
                }
                "str" => {
                    if args.len() != 1 {
                        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
                    }
                    let text = match &args[0] {
                        ScriptValue::Null => "null".to_owned(),
                        ScriptValue::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
                        ScriptValue::Int(i) => i.to_string(),
                        ScriptValue::Float(f) => format!("{}", canonical_f64(*f)),
                        ScriptValue::Str(s) => s.clone(),
                        ScriptValue::Vec2([x, y]) => {
                            format!("({}, {})", canonical_f64(*x), canonical_f64(*y))
                        }
                        ScriptValue::Vec3([x, y, z]) => format!(
                            "({}, {}, {})",
                            canonical_f64(*x),
                            canonical_f64(*y),
                            canonical_f64(*z)
                        ),
                    };
                    if text.len() > MAX_SCRIPT_STRING_BYTES {
                        return Err(EvalError::host_error(
                            format!("str() output exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                            Some(span),
                        ));
                    }
                    Ok(ScriptValue::Str(text))
                }
                "get_param" => {
                    let (key, default) = expect_key_and_opt_default(name, args, span)?;
                    Ok(self.host.get_param(key).unwrap_or(default))
                }
                "action_pressed" | "input_down" => {
                    let key = expect_1_str(name, args, span)?;
                    Ok(ScriptValue::Bool(self.host.action_pressed(key)))
                }
                "input_pressed" => {
                    let key = expect_1_str(name, args, span)?;
                    Ok(ScriptValue::Bool(self.host.input_pressed(key)))
                }
                "is_pressed" => {
                    let key = expect_1_str(name, args, span)?;
                    Ok(ScriptValue::Bool(self.host.action_value(key) > 0.5))
                }
                "get_input_axis" | "input_axis" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let neg = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "get_input_axis() neg_action must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let pos = args[1].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "get_input_axis() pos_action must be str, got {}",
                                args[1].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let axis = (self.host.action_value(pos) - self.host.action_value(neg))
                        .clamp(-1.0, 1.0);
                    Ok(ScriptValue::Float(Self::checked_f64(axis, Some(span))?))
                }
                "action_value" => {
                    let key = expect_1_str(name, args, span)?;
                    Ok(ScriptValue::Float(Self::checked_f64(
                        self.host.action_value(key),
                        Some(span),
                    )?))
                }
                "emit_signal" => {
                    let key = expect_1_str(name, args, span)?;
                    self.host
                        .emit_signal(key)
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "has_signal" => {
                    let key = expect_1_str(name, args, span)?;
                    Ok(ScriptValue::Bool(self.host.has_signal(key)))
                }
                "emit_event" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let key = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!("emit_event() name must be str, got {}", args[0].type_name()),
                            Some(span),
                        )
                    })?;
                    self.host
                        .emit_event(key, args[1].clone().canonicalize())
                        .map_err(|e| EvalError::host_error(e, Some(span)))?;
                    Ok(ScriptValue::Null)
                }
                "set_color" => {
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
                    Ok(ScriptValue::Bool(updated))
                }
                "set_emissive" => {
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
                    Ok(ScriptValue::Bool(updated))
                }
                "set_sprite_tint" => {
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
                    Ok(ScriptValue::Bool(updated))
                }
                "set_ui_text" => {
                    if args.len() != 2 {
                        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
                    }
                    let target_id = args[0].as_str().ok_or_else(|| {
                        EvalError::type_error(
                            format!(
                                "set_ui_text() entity_id must be str, got {}",
                                args[0].type_name()
                            ),
                            Some(span),
                        )
                    })?;
                    let text = args[1].as_str().ok_or_else(|| {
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
                    Ok(ScriptValue::Bool(updated))
                }
                "trigger_camera_shake" => {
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
                    Ok(ScriptValue::Bool(updated))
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
