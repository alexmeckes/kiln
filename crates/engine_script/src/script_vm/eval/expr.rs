//! Iterative flat bytecode VM dispatch loop for `engine.script@1`.

use super::args::values_equal;
use super::errors::{
    err_assign_unknown, err_call_depth, err_cond_type, err_field_axis, err_field_unknown,
    err_fn_arity, err_for_bound, err_fuel_fused, err_fuel_single, err_logic_type, err_non_finite,
    err_non_finite_fused_slot, err_not_type, err_outside_loop, err_unknown_fn, err_unknown_ident,
    fused_span_at,
};
use super::ops::{
    checked_f64_free, checked_i64_free, eval_add_fast, eval_bin_f64_val, eval_bin_fast,
    eval_bin_val_f64, eval_bin_val_i64, eval_cmp_fast, eval_cmp_val_f64, eval_cmp_val_i64,
    eval_div_fast, eval_mul_fast, eval_mul_fast_with_span, eval_neg_fast, eval_rem_fast,
    eval_sub_fast,
};
use super::{CallFrame, EvalError, Evaluator, ForLoopState, ScriptHost, VmValue};
use crate::script_vm::bytecode::{BytecodeChunk, CmpKind, Op, WorldGetKind};
use crate::script_vm::compiler::{EntityBuiltin, GeometryBuiltin, WorldBuiltin};
use crate::script_vm::{MAX_CALL_DEPTH, ScriptValue, canonical_f64, is_finite_wire_f64};
use std::fmt::Write as _;

const RET_TO_STACK: u16 = u16::MAX;

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    #[cold]
    #[inline(never)]
    fn exec_add_mul_slow(
        &mut self,
        av: VmValue,
        ml: VmValue,
        mr: VmValue,
        is_sub: bool,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<VmValue, EvalError> {
        let prod = eval_mul_fast_with_span(ml, mr, self.scratch, fused_span_at(chunk, op_ip, 3))?;
        if is_sub {
            eval_sub_fast(av, prod, self.scratch, chunk, op_ip)
        } else {
            eval_add_fast(av, prod, &self.program.strings, self.scratch, chunk, op_ip)
        }
    }

    #[cold]
    #[inline(never)]
    fn exec_sum_sq_slow(
        &mut self,
        vx: VmValue,
        vy: VmValue,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<VmValue, EvalError> {
        let x2 = eval_mul_fast_with_span(vx, vx, self.scratch, fused_span_at(chunk, op_ip, 2))?;
        let y2 = eval_mul_fast_with_span(vy, vy, self.scratch, fused_span_at(chunk, op_ip, 5))?;
        eval_add_fast(x2, y2, &self.program.strings, self.scratch, chunk, op_ip)
    }

    #[cold]
    #[inline(never)]
    fn exec_mod_jump_slow(
        &mut self,
        other: VmValue,
        divisor: i64,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<bool, EvalError> {
        let rem = eval_rem_fast(other, VmValue::Int(divisor), chunk, op_ip)?;
        Ok(!values_equal(
            &rem,
            &VmValue::Int(0),
            &self.program.strings,
            self.scratch,
        ))
    }

    #[cold]
    #[inline(never)]
    fn exec_cooldown_fallback(
        &mut self,
        cd_name: &str,
        interval_u64: u64,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<bool, EvalError> {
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
                current_tick.saturating_sub(last as u64) >= interval_u64
            }
            _ => true,
        };
        if ready
            && let Err(e) = self
                .host
                .set_global(key, ScriptValue::Int(current_tick as i64))
        {
            return Err(EvalError::host_error(e, Some(chunk.spans[op_ip])));
        }
        Ok(ready)
    }

    #[inline(never)]
    fn exec_call_geometry_op(
        &mut self,
        b: GeometryBuiltin,
        argc: usize,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let arg_base = self.scratch.arg_stack.len() - argc;
        let val = self.call_geometry_builtin(b, arg_base, chunk.spans[op_ip])?;
        self.scratch.arg_stack.truncate(arg_base);
        self.scratch.arg_stack.push(val);
        Ok(())
    }

    #[inline(never)]
    fn exec_call_entity_op(
        &mut self,
        b: EntityBuiltin,
        argc: usize,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let arg_base = self.scratch.arg_stack.len() - argc;
        if b == EntityBuiltin::Distance && argc == 2 {
            match (
                self.scratch.arg_stack[arg_base],
                self.scratch.arg_stack[arg_base + 1],
            ) {
                (VmValue::Vec3(ai), VmValue::Vec3(bi)) => {
                    let [ax, ay, az] = self.scratch.vec3_arena[ai as usize];
                    let [bx, by, bz] = self.scratch.vec3_arena[bi as usize];
                    let dx = bx - ax;
                    let dy = by - ay;
                    let dz = bz - az;
                    let d =
                        checked_f64_free(libm::sqrt(dx * dx + dy * dy + dz * dz), chunk, op_ip)?;
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = VmValue::Float(d);
                    return Ok(());
                }
                (VmValue::Vec2(ai), VmValue::Vec2(bi)) => {
                    let [ax, ay] = self.scratch.vec2_arena[ai as usize];
                    let [bx, by] = self.scratch.vec2_arena[bi as usize];
                    let dx = bx - ax;
                    let dy = by - ay;
                    let d = checked_f64_free(libm::sqrt(dx * dx + dy * dy), chunk, op_ip)?;
                    self.scratch.arg_stack.truncate(arg_base + 1);
                    self.scratch.arg_stack[arg_base] = VmValue::Float(d);
                    return Ok(());
                }
                _ => {}
            }
        }
        let val = self.call_entity_builtin(b, arg_base, chunk.spans[op_ip])?;
        self.scratch.arg_stack.truncate(arg_base);
        self.scratch.arg_stack.push(val);
        Ok(())
    }

    #[inline(never)]
    fn exec_call_world_op(
        &mut self,
        b: WorldBuiltin,
        argc: usize,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let arg_base = self.scratch.arg_stack.len() - argc;
        let val = self.call_world_builtin(b, arg_base, chunk.spans[op_ip])?;
        self.scratch.arg_stack.truncate(arg_base);
        self.scratch.arg_stack.push(val);
        Ok(())
    }

    #[inline(never)]
    fn exec_push_tick_times_dt(
        &mut self,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let Ok(t) = i64::try_from(self.host.tick()) else {
            return Err(EvalError::int_overflow(Some(fused_span_at(
                chunk, op_ip, 1,
            ))));
        };
        let dt = self.host.dt();
        if !is_finite_wire_f64(dt) {
            return Err(err_non_finite_fused_slot(chunk, op_ip, 2));
        }
        let prod = (t as f64) * canonical_f64(dt);
        let v = checked_f64_free(prod, chunk, op_ip)?;
        self.scratch.arg_stack.push(VmValue::Float(v));
        Ok(())
    }

    #[inline(never)]
    fn exec_store_find_by_label(&mut self, frame_base: usize, dst: u16, label_idx: u16) {
        let label = self.program.str_at(label_idx);
        let start = self.scratch.str_arena.len();
        let val = if self
            .host
            .copy_entity_by_label(label, &mut self.scratch.str_arena)
        {
            self.scratch.finish_arena_str(start)
        } else {
            VmValue::Null
        };
        self.scratch.var_values[frame_base + dst as usize] = val;
    }

    #[inline(never)]
    fn exec_store_find_nearest(
        &mut self,
        frame_base: usize,
        dst: u8,
        prefix_idx: u16,
        radius: f64,
    ) {
        let prefix = self.program.str_at(prefix_idx);
        let start = self.scratch.str_arena.len();
        let val = if self
            .host
            .copy_nearest_entity(prefix, radius, &mut self.scratch.str_arena)
        {
            self.scratch.finish_arena_str(start)
        } else {
            VmValue::Null
        };
        self.scratch.var_values[frame_base + dst as usize] = val;
    }

    #[inline(never)]
    fn exec_store_input_axis(
        &mut self,
        frame_base: usize,
        dst: u8,
        neg_str: u16,
        pos_str: u16,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<(), EvalError> {
        let axis = (self.host.action_value(self.program.str_at(pos_str))
            - self.host.action_value(self.program.str_at(neg_str)))
        .clamp(-1.0, 1.0);
        let v = checked_f64_free(axis, chunk, op_ip)?;
        self.scratch.var_values[frame_base + dst as usize] = VmValue::Float(v);
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn exec_return_vec2_slow(
        &mut self,
        vx: VmValue,
        vy: VmValue,
        chunk: &BytecodeChunk,
        op_ip: usize,
    ) -> Result<VmValue, EvalError> {
        let Some(x) = vx.as_f64() else {
            return Err(EvalError::type_error(
                format!("vec2() arg 1 must be numeric, got {}", vx.type_name()),
                Some(chunk.spans[op_ip]),
            ));
        };
        let Some(y) = vy.as_f64() else {
            return Err(EvalError::type_error(
                format!("vec2() arg 2 must be numeric, got {}", vy.type_name()),
                Some(chunk.spans[op_ip]),
            ));
        };
        let cx = checked_f64_free(x, chunk, op_ip)?;
        let cy = checked_f64_free(y, chunk, op_ip)?;
        Ok(self.scratch.push_vec2([cx, cy]))
    }

    pub(super) fn run_bytecode(
        &mut self,
        initial_fn: Option<u16>,
        initial_call_depth: usize,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        let chunk = match initial_fn {
            Some(idx) => &self.program.functions[idx as usize],
            None => &self.program.top,
        };
        self.scratch
            .var_values
            .resize(chunk.slot_count as usize, VmValue::Null);
        self.run_bytecode_inner::<false>(
            initial_fn,
            0,
            0,
            initial_call_depth,
            usize::MAX,
            0,
            fuel_remaining,
        )
    }

    pub(super) fn run_bytecode_resume(
        &mut self,
        initial_fn: Option<u16>,
        start_ip: usize,
        initial_frame_base: usize,
        initial_call_depth: usize,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        self.run_bytecode_inner::<false>(
            initial_fn,
            start_ip,
            initial_frame_base,
            initial_call_depth,
            usize::MAX,
            0,
            fuel_remaining,
        )
    }

    pub(super) fn run_bytecode_subrange(
        &mut self,
        current_fn: Option<u16>,
        start_ip: usize,
        end_ip: usize,
        frame_base: usize,
        call_depth: usize,
        fuel_remaining: &mut u32,
    ) -> Result<(), EvalError> {
        let stop_frame_depth = self.scratch.call_frames.len();
        self.run_bytecode_inner::<true>(
            current_fn,
            start_ip,
            frame_base,
            call_depth,
            end_ip,
            stop_frame_depth,
            fuel_remaining,
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_bytecode_inner<const HAS_STOP: bool>(
        &mut self,
        initial_fn: Option<u16>,
        start_ip: usize,
        initial_frame_base: usize,
        initial_call_depth: usize,
        stop_ip: usize,
        stop_frame_depth: usize,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        let program = self.program;
        let strings = program.strings.as_slice();
        let ints = program.ints.as_slice();
        let floats = program.floats.as_slice();
        let mut current_fn = initial_fn;
        let mut chunk = match current_fn {
            Some(idx) => &program.functions[idx as usize],
            None => &program.top,
        };
        let mut ops = chunk.ops.as_slice();
        let mut ip: usize = start_ip;
        let mut frame_base: usize = initial_frame_base;
        let mut call_depth: usize = initial_call_depth;
        let mut fuel: u32 = *fuel_remaining;

        macro_rules! charge1 {
            ($op_ip:expr) => {{
                if fuel == 0 {
                    *fuel_remaining = 0;
                    return Err(err_fuel_single(chunk, $op_ip));
                }
                fuel -= 1;
            }};
        }

        macro_rules! charge_n {
            ($op_ip:expr, $n:expr) => {{
                let cost: u32 = $n;
                if fuel < cost {
                    *fuel_remaining = 0;
                    return Err(err_fuel_fused(chunk, $op_ip, fuel));
                }
                fuel -= cost;
            }};
        }

        macro_rules! return_value {
            ($ret_val:expr) => {{
                let ret_val = $ret_val;
                if let Some(frame) = self.scratch.call_frames.pop() {
                    self.scratch.var_values.truncate(frame.saved_vars_len);
                    self.scratch.for_stack.truncate(frame.saved_for_len);
                    frame_base = frame.saved_frame_base;
                    call_depth -= 1;
                    current_fn = frame.caller_fn;
                    chunk = match current_fn {
                        Some(idx) => &program.functions[idx as usize],
                        None => &program.top,
                    };
                    ops = chunk.ops.as_slice();
                    ip = frame.return_ip;
                    if frame.ret_slot == RET_TO_STACK {
                        self.scratch.arg_stack.push(ret_val);
                    } else {
                        self.scratch.var_values[frame_base + frame.ret_slot as usize] = ret_val;
                    }
                } else {
                    break Ok(ret_val);
                }
            }};
        }

        let result: Result<VmValue, EvalError> = loop {
            if HAS_STOP && ip == stop_ip && self.scratch.call_frames.len() == stop_frame_depth {
                break Ok(VmValue::Null);
            }
            let op_ip = ip;
            let op = ops[op_ip];
            ip = op_ip + 1;

            match op {
                Op::Fuel1 => {
                    charge1!(op_ip);
                }
                Op::FuelN(n) => {
                    charge_n!(op_ip, u32::from(n));
                }
                Op::PushNull => {
                    self.scratch.arg_stack.push(VmValue::Null);
                }
                Op::PushBool(b) => {
                    self.scratch.arg_stack.push(VmValue::Bool(b));
                }
                Op::PushSmallInt(i) => {
                    self.scratch.arg_stack.push(VmValue::Int(i64::from(i)));
                }
                Op::PushInt(idx) => {
                    self.scratch
                        .arg_stack
                        .push(VmValue::Int(ints[idx as usize]));
                }
                Op::PushFloat(idx) => {
                    self.scratch
                        .arg_stack
                        .push(VmValue::Float(floats[idx as usize]));
                }
                Op::PushLitStr(idx) => {
                    self.scratch.arg_stack.push(VmValue::LitStr(u32::from(idx)));
                }
                Op::NegLitInt(idx) => {
                    charge1!(op_ip);
                    self.scratch
                        .arg_stack
                        .push(VmValue::Int(ints[idx as usize]));
                }
                Op::NegLitFloat(idx) => {
                    charge1!(op_ip);
                    self.scratch
                        .arg_stack
                        .push(VmValue::Float(floats[idx as usize]));
                }
                Op::NotLitBool(b) => {
                    charge1!(op_ip);
                    self.scratch.arg_stack.push(VmValue::Bool(b));
                }
                Op::LoadSlot(slot) => {
                    charge1!(op_ip);
                    let val = self.scratch.var_values[frame_base + slot as usize];
                    self.scratch.arg_stack.push(val);
                }
                Op::StoreSlot(slot) => {
                    let val = self.scratch.arg_stack.pop().unwrap_or(VmValue::Null);
                    self.scratch.var_values[frame_base + slot as usize] = val;
                }
                Op::StoreNullFuel(slot) => {
                    charge1!(op_ip);
                    self.scratch.var_values[frame_base + slot as usize] = VmValue::Null;
                }
                Op::StoreBoolFuel(slot, b) => {
                    charge1!(op_ip);
                    self.scratch.var_values[frame_base + slot as usize] = VmValue::Bool(b);
                }
                Op::StoreIntFuel(slot, idx) => {
                    charge1!(op_ip);
                    self.scratch.var_values[frame_base + slot as usize] =
                        VmValue::Int(ints[idx as usize]);
                }
                Op::StoreFloatFuel(slot, idx) => {
                    charge1!(op_ip);
                    self.scratch.var_values[frame_base + slot as usize] =
                        VmValue::Float(floats[idx as usize]);
                }
                Op::StoreLitStrFuel(slot, idx) => {
                    charge1!(op_ip);
                    self.scratch.var_values[frame_base + slot as usize] =
                        VmValue::LitStr(u32::from(idx));
                }
                Op::StoreCopySlotFuel(dst, src) => {
                    charge_n!(op_ip, 2);
                    let val = self.scratch.var_values[frame_base + src as usize];
                    self.scratch.var_values[frame_base + dst as usize] = val;
                }
                Op::IncSlot(slot, imm) => {
                    charge_n!(op_ip, 3);
                    let idx = frame_base + slot as usize;
                    let slot_ref = &mut self.scratch.var_values[idx];
                    match *slot_ref {
                        VmValue::Int(a) => {
                            match checked_i64_free(a.checked_add(i64::from(imm)), chunk, op_ip) {
                                Ok(v) => *slot_ref = VmValue::Int(v),
                                Err(e) => break Err(e),
                            }
                        }
                        lhs => match eval_add_fast(
                            lhs,
                            VmValue::Int(i64::from(imm)),
                            strings,
                            self.scratch,
                            chunk,
                            op_ip,
                        ) {
                            Ok(v) => self.scratch.var_values[idx] = v,
                            Err(e) => break Err(e),
                        },
                    }
                }
                Op::DecSlot(slot, imm) => {
                    charge_n!(op_ip, 3);
                    let idx = frame_base + slot as usize;
                    let slot_ref = &mut self.scratch.var_values[idx];
                    match *slot_ref {
                        VmValue::Int(a) => {
                            match checked_i64_free(a.checked_sub(i64::from(imm)), chunk, op_ip) {
                                Ok(v) => *slot_ref = VmValue::Int(v),
                                Err(e) => break Err(e),
                            }
                        }
                        lhs => match eval_sub_fast(
                            lhs,
                            VmValue::Int(i64::from(imm)),
                            self.scratch,
                            chunk,
                            op_ip,
                        ) {
                            Ok(v) => self.scratch.var_values[idx] = v,
                            Err(e) => break Err(e),
                        },
                    }
                }
                Op::IncSlotJump { slot, imm, target } => {
                    charge_n!(op_ip, 3);
                    let idx = frame_base + slot as usize;
                    let slot_ref = &mut self.scratch.var_values[idx];
                    match *slot_ref {
                        VmValue::Int(a) => {
                            match checked_i64_free(a.checked_add(i64::from(imm)), chunk, op_ip) {
                                Ok(v) => {
                                    *slot_ref = VmValue::Int(v);
                                    ip = target as usize;
                                }
                                Err(e) => break Err(e),
                            }
                        }
                        lhs => match eval_add_fast(
                            lhs,
                            VmValue::Int(i64::from(imm)),
                            strings,
                            self.scratch,
                            chunk,
                            op_ip,
                        ) {
                            Ok(v) => {
                                self.scratch.var_values[idx] = v;
                                ip = target as usize;
                            }
                            Err(e) => break Err(e),
                        },
                    }
                }
                Op::DecSlotJump { slot, imm, target } => {
                    charge_n!(op_ip, 3);
                    let idx = frame_base + slot as usize;
                    let slot_ref = &mut self.scratch.var_values[idx];
                    match *slot_ref {
                        VmValue::Int(a) => {
                            match checked_i64_free(a.checked_sub(i64::from(imm)), chunk, op_ip) {
                                Ok(v) => {
                                    *slot_ref = VmValue::Int(v);
                                    ip = target as usize;
                                }
                                Err(e) => break Err(e),
                            }
                        }
                        lhs => match eval_sub_fast(
                            lhs,
                            VmValue::Int(i64::from(imm)),
                            self.scratch,
                            chunk,
                            op_ip,
                        ) {
                            Ok(v) => {
                                self.scratch.var_values[idx] = v;
                                ip = target as usize;
                            }
                            Err(e) => break Err(e),
                        },
                    }
                }
                Op::BinSlotFloat {
                    kind,
                    slot,
                    float_idx,
                } => {
                    charge_n!(op_ip, 2);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    let rhs = floats[float_idx as usize];
                    match eval_bin_val_f64(kind, lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.arg_stack.push(v),
                        Err(e) => break Err(e),
                    }
                }
                Op::BinFloatSlot {
                    kind,
                    float_idx,
                    slot,
                } => {
                    charge_n!(op_ip, 2);
                    let lhs = floats[float_idx as usize];
                    let rhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_f64_val(kind, lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.arg_stack.push(v),
                        Err(e) => break Err(e),
                    }
                }
                Op::BinSlotSmallInt { kind, slot, imm } => {
                    charge_n!(op_ip, 2);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_val_i64(
                        kind,
                        lhs,
                        i64::from(imm),
                        strings,
                        self.scratch,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => self.scratch.arg_stack.push(v),
                        Err(e) => break Err(e),
                    }
                }
                Op::BinSlots { kind, lhs, rhs } => {
                    charge_n!(op_ip, 3);
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    let rv = self.scratch.var_values[frame_base + rhs as usize];
                    match eval_bin_fast(kind, lv, rv, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.arg_stack.push(v),
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreBinSlotFloat {
                    kind,
                    dst,
                    slot,
                    float_idx,
                } => {
                    charge_n!(op_ip, 3);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    let rhs = floats[float_idx as usize];
                    match eval_bin_val_f64(kind, lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreBinFloatSlot {
                    kind,
                    dst,
                    float_idx,
                    slot,
                } => {
                    charge_n!(op_ip, 3);
                    let lhs = floats[float_idx as usize];
                    let rhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_f64_val(kind, lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreBinSlotSmallInt {
                    kind,
                    dst,
                    slot,
                    imm,
                } => {
                    charge_n!(op_ip, 3);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_val_i64(
                        kind,
                        lhs,
                        i64::from(imm),
                        strings,
                        self.scratch,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreBinSmallIntSlot {
                    kind,
                    dst,
                    imm,
                    slot,
                } => {
                    charge_n!(op_ip, 3);
                    let lv = VmValue::Int(i64::from(imm));
                    let rv = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_fast(kind, lv, rv, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreBinSlots {
                    kind,
                    dst,
                    lhs,
                    rhs,
                } => {
                    charge_n!(op_ip, 4);
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    let rv = self.scratch.var_values[frame_base + rhs as usize];
                    match eval_bin_fast(kind, lv, rv, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::AddMulSlotFloatTo {
                    dst,
                    acc,
                    mul_slot,
                    float_idx,
                } => {
                    charge_n!(op_ip, 5);
                    let av = self.scratch.var_values[frame_base + acc as usize];
                    let mv = self.scratch.var_values[frame_base + mul_slot as usize];
                    let f = floats[float_idx as usize];
                    if let (VmValue::Float(a), VmValue::Float(m)) = (av, mv) {
                        let prod = m * f;
                        if is_finite_wire_f64(prod) {
                            let sum = a + canonical_f64(prod);
                            if is_finite_wire_f64(sum) {
                                self.scratch.var_values[frame_base + dst as usize] =
                                    VmValue::Float(canonical_f64(sum));
                                continue;
                            }
                            break Err(err_non_finite(chunk, op_ip));
                        }
                        break Err(err_non_finite_fused_slot(chunk, op_ip, 3));
                    }
                    match self.exec_add_mul_slow(av, mv, VmValue::Float(f), false, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SubMulSlotFloatTo {
                    dst,
                    acc,
                    mul_slot,
                    float_idx,
                } => {
                    charge_n!(op_ip, 5);
                    let av = self.scratch.var_values[frame_base + acc as usize];
                    let mv = self.scratch.var_values[frame_base + mul_slot as usize];
                    let f = floats[float_idx as usize];
                    if let (VmValue::Float(a), VmValue::Float(m)) = (av, mv) {
                        let prod = m * f;
                        if is_finite_wire_f64(prod) {
                            let diff = a - canonical_f64(prod);
                            if is_finite_wire_f64(diff) {
                                self.scratch.var_values[frame_base + dst as usize] =
                                    VmValue::Float(canonical_f64(diff));
                                continue;
                            }
                            break Err(err_non_finite(chunk, op_ip));
                        }
                        break Err(err_non_finite_fused_slot(chunk, op_ip, 3));
                    }
                    match self.exec_add_mul_slow(av, mv, VmValue::Float(f), true, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::AddMulSlotsTo {
                    dst,
                    acc,
                    mul_lhs,
                    mul_rhs,
                } => {
                    charge_n!(op_ip, 6);
                    let vars = &mut self.scratch.var_values[frame_base..];
                    let av = vars[acc as usize];
                    let lv = vars[mul_lhs as usize];
                    let rv = vars[mul_rhs as usize];
                    if let (VmValue::Float(a), VmValue::Float(ml), VmValue::Float(mr)) =
                        (av, lv, rv)
                    {
                        let prod = ml * mr;
                        if is_finite_wire_f64(prod) {
                            let sum = a + canonical_f64(prod);
                            if is_finite_wire_f64(sum) {
                                vars[dst as usize] = VmValue::Float(canonical_f64(sum));
                                continue;
                            }
                            break Err(err_non_finite(chunk, op_ip));
                        }
                        break Err(err_non_finite_fused_slot(chunk, op_ip, 3));
                    }
                    match self.exec_add_mul_slow(av, lv, rv, false, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SubMulSlotsTo {
                    dst,
                    acc,
                    mul_lhs,
                    mul_rhs,
                } => {
                    charge_n!(op_ip, 6);
                    let vars = &mut self.scratch.var_values[frame_base..];
                    let av = vars[acc as usize];
                    let lv = vars[mul_lhs as usize];
                    let rv = vars[mul_rhs as usize];
                    if let (VmValue::Float(a), VmValue::Float(ml), VmValue::Float(mr)) =
                        (av, lv, rv)
                    {
                        let prod = ml * mr;
                        if is_finite_wire_f64(prod) {
                            let diff = a - canonical_f64(prod);
                            if is_finite_wire_f64(diff) {
                                vars[dst as usize] = VmValue::Float(canonical_f64(diff));
                                continue;
                            }
                            break Err(err_non_finite(chunk, op_ip));
                        }
                        break Err(err_non_finite_fused_slot(chunk, op_ip, 3));
                    }
                    match self.exec_add_mul_slow(av, lv, rv, true, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SumSqSlotsTo { dst, x, y } => {
                    charge_n!(op_ip, 8);
                    let vars = &mut self.scratch.var_values[frame_base..];
                    let vx = vars[x as usize];
                    let vy = vars[y as usize];
                    if let (VmValue::Float(fx), VmValue::Float(fy)) = (vx, vy) {
                        let x2 = fx * fx;
                        if !is_finite_wire_f64(x2) {
                            break Err(err_non_finite_fused_slot(chunk, op_ip, 2));
                        }
                        let y2 = fy * fy;
                        if !is_finite_wire_f64(y2) {
                            break Err(err_non_finite_fused_slot(chunk, op_ip, 5));
                        }
                        let sum = canonical_f64(x2) + canonical_f64(y2);
                        if !is_finite_wire_f64(sum) {
                            break Err(err_non_finite(chunk, op_ip));
                        }
                        vars[dst as usize] = VmValue::Float(canonical_f64(sum));
                        continue;
                    }
                    match self.exec_sum_sq_slow(vx, vy, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::AddStoreSlot(dst) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_add_fast(lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SubStoreSlot(dst) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_sub_fast(lhs, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::MulStoreSlot(dst) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_mul_fast(lhs, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::AddSlotStackTo { dst, lhs } => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    match eval_add_fast(lv, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SubSlotStackTo { dst, lhs } => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    match eval_sub_fast(lv, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::MulSlotStackTo { dst, lhs } => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    match eval_mul_fast(lv, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Pop => {
                    let _ = self.scratch.arg_stack.pop();
                }
                Op::Add => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_add_fast(lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(v) => *self.scratch.arg_stack.last_mut().unwrap() = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Sub => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_sub_fast(lhs, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => *self.scratch.arg_stack.last_mut().unwrap() = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Mul => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_mul_fast(lhs, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => *self.scratch.arg_stack.last_mut().unwrap() = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Div => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_div_fast(lhs, rhs, self.scratch, chunk, op_ip) {
                        Ok(v) => *self.scratch.arg_stack.last_mut().unwrap() = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Rem => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs_slot = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_rem_fast(*lhs_slot, rhs, chunk, op_ip) {
                        Ok(v) => *lhs_slot = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Eq => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    let eq = values_equal(&lhs, &rhs, strings, self.scratch);
                    *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Bool(eq);
                }
                Op::Ne => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    let eq = values_equal(&lhs, &rhs, strings, self.scratch);
                    *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Bool(!eq);
                }
                Op::Lt => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_cmp_fast(CmpKind::Lt, lhs, rhs, strings, self.scratch, chunk, op_ip)
                    {
                        Ok(b) => *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Le => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_cmp_fast(CmpKind::Le, lhs, rhs, strings, self.scratch, chunk, op_ip)
                    {
                        Ok(b) => *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Gt => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_cmp_fast(CmpKind::Gt, lhs, rhs, strings, self.scratch, chunk, op_ip)
                    {
                        Ok(b) => *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Ge => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = *self.scratch.arg_stack.last().unwrap();
                    match eval_cmp_fast(CmpKind::Ge, lhs, rhs, strings, self.scratch, chunk, op_ip)
                    {
                        Ok(b) => *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Neg => {
                    let top = *self.scratch.arg_stack.last().unwrap();
                    match eval_neg_fast(top, self.scratch, chunk, op_ip) {
                        Ok(v) => *self.scratch.arg_stack.last_mut().unwrap() = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Not => {
                    let top = self.scratch.arg_stack.last_mut().unwrap();
                    match *top {
                        VmValue::Bool(b) => *top = VmValue::Bool(!b),
                        other => break Err(err_not_type(other, chunk, op_ip)),
                    }
                }
                Op::FieldSlot { axis, slot } => {
                    charge_n!(op_ip, 2);
                    let v = self.scratch.var_values[frame_base + slot as usize];
                    let out = match (axis, v) {
                        (0, VmValue::Vec2(i)) => self.scratch.vec2_arena[i as usize][0],
                        (1, VmValue::Vec2(i)) => self.scratch.vec2_arena[i as usize][1],
                        (0, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][0],
                        (1, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][1],
                        (2, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][2],
                        _ => break Err(err_field_axis(v, axis, chunk, op_ip)),
                    };
                    self.scratch.arg_stack.push(VmValue::Float(out));
                }
                Op::StoreFieldSlot { axis, dst, slot } => {
                    charge_n!(op_ip, 3);
                    let v = self.scratch.var_values[frame_base + slot as usize];
                    let out = match (axis, v) {
                        (0, VmValue::Vec2(i)) => self.scratch.vec2_arena[i as usize][0],
                        (1, VmValue::Vec2(i)) => self.scratch.vec2_arena[i as usize][1],
                        (0, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][0],
                        (1, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][1],
                        (2, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][2],
                        _ => break Err(err_field_axis(v, axis, chunk, op_ip)),
                    };
                    self.scratch.var_values[frame_base + dst as usize] = VmValue::Float(out);
                }
                Op::FieldX => {
                    let top = *self.scratch.arg_stack.last().unwrap();
                    let x = match top {
                        VmValue::Vec2(i) => self.scratch.vec2_arena[i as usize][0],
                        VmValue::Vec3(i) => self.scratch.vec3_arena[i as usize][0],
                        other => break Err(err_field_axis(other, 0, chunk, op_ip)),
                    };
                    *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Float(x);
                }
                Op::FieldY => {
                    let top = *self.scratch.arg_stack.last().unwrap();
                    let y = match top {
                        VmValue::Vec2(i) => self.scratch.vec2_arena[i as usize][1],
                        VmValue::Vec3(i) => self.scratch.vec3_arena[i as usize][1],
                        other => break Err(err_field_axis(other, 1, chunk, op_ip)),
                    };
                    *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Float(y);
                }
                Op::FieldZ => {
                    let top = *self.scratch.arg_stack.last().unwrap();
                    let z = match top {
                        VmValue::Vec3(i) => self.scratch.vec3_arena[i as usize][2],
                        other => break Err(err_field_axis(other, 2, chunk, op_ip)),
                    };
                    *self.scratch.arg_stack.last_mut().unwrap() = VmValue::Float(z);
                }
                Op::FieldUnknown(name_idx) => {
                    let top = *self.scratch.arg_stack.last().unwrap();
                    break Err(err_field_unknown(
                        top,
                        program.str_at(name_idx),
                        chunk,
                        op_ip,
                    ));
                }
                Op::Jump(target) => {
                    ip = target as usize;
                }
                Op::JumpIfFalse(target) => match self.scratch.arg_stack.pop().unwrap() {
                    VmValue::Bool(true) => {}
                    VmValue::Bool(false) => ip = target as usize,
                    other => break Err(err_cond_type("if", other, chunk, op_ip)),
                },
                Op::JumpIfFalseWhile(target) => match self.scratch.arg_stack.pop().unwrap() {
                    VmValue::Bool(true) => {}
                    VmValue::Bool(false) => ip = target as usize,
                    other => break Err(err_cond_type("while", other, chunk, op_ip)),
                },
                Op::JumpIfSlotFalseFuel(slot, target) => {
                    charge_n!(op_ip, 2);
                    match self.scratch.var_values[frame_base + slot as usize] {
                        VmValue::Bool(true) => {}
                        VmValue::Bool(false) => ip = target as usize,
                        other => break Err(err_cond_type("if", other, chunk, op_ip)),
                    }
                }
                Op::JumpIfSlotTrueFuel(slot, target) => {
                    charge_n!(op_ip, 3);
                    match self.scratch.var_values[frame_base + slot as usize] {
                        VmValue::Bool(false) => {}
                        VmValue::Bool(true) => ip = target as usize,
                        other => break Err(err_not_type(other, chunk, op_ip)),
                    }
                }
                Op::JumpIfSlotNull(slot, target) => {
                    charge_n!(op_ip, 3);
                    if matches!(
                        self.scratch.var_values[frame_base + slot as usize],
                        VmValue::Null
                    ) {
                        ip = target as usize;
                    }
                }
                Op::JumpIfSlotNotNull(slot, target) => {
                    charge_n!(op_ip, 3);
                    if !matches!(
                        self.scratch.var_values[frame_base + slot as usize],
                        VmValue::Null
                    ) {
                        ip = target as usize;
                    }
                }
                Op::JumpIfNotCmpSlotSmallInt {
                    kind,
                    slot,
                    imm,
                    target,
                } => {
                    charge_n!(op_ip, 3);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_cmp_val_i64(kind, lhs, i64::from(imm), chunk, op_ip) {
                        Ok(true) => {}
                        Ok(false) => ip = target as usize,
                        Err(e) => break Err(e),
                    }
                }
                Op::JumpIfNotCmpSlotFloat {
                    kind,
                    slot,
                    float_idx,
                    target,
                } => {
                    charge_n!(op_ip, 3);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    let rhs = floats[float_idx as usize];
                    match eval_cmp_val_f64(kind, lhs, rhs, chunk, op_ip) {
                        Ok(true) => {}
                        Ok(false) => ip = target as usize,
                        Err(e) => break Err(e),
                    }
                }
                Op::JumpIfNotCmpSlots {
                    kind,
                    lhs,
                    rhs,
                    target,
                } => {
                    charge_n!(op_ip, 4);
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    let rv = self.scratch.var_values[frame_base + rhs as usize];
                    match eval_cmp_fast(kind, lv, rv, strings, self.scratch, chunk, op_ip) {
                        Ok(true) => {}
                        Ok(false) => ip = target as usize,
                        Err(e) => break Err(e),
                    }
                }
                Op::JumpIfSlotModNeZero {
                    slot,
                    divisor,
                    target,
                } => {
                    charge_n!(op_ip, 4);
                    let lv = self.scratch.var_values[frame_base + slot as usize];
                    match lv {
                        VmValue::Int(a) => {
                            if a % i64::from(divisor) != 0 {
                                ip = target as usize;
                            }
                        }
                        other => {
                            match self.exec_mod_jump_slow(other, i64::from(divisor), chunk, op_ip) {
                                Ok(true) => ip = target as usize,
                                Ok(false) => {}
                                Err(e) => break Err(e),
                            }
                        }
                    }
                }
                Op::JumpIfSlotBitMaskNeZero { slot, mask, target } => {
                    charge_n!(op_ip, 4);
                    let lv = self.scratch.var_values[frame_base + slot as usize];
                    match lv {
                        VmValue::Int(a) => {
                            if (a & i64::from(mask)) != 0 {
                                ip = target as usize;
                            }
                        }
                        other => {
                            match self.exec_mod_jump_slow(other, i64::from(mask) + 1, chunk, op_ip)
                            {
                                Ok(true) => ip = target as usize,
                                Ok(false) => {}
                                Err(e) => break Err(e),
                            }
                        }
                    }
                }
                Op::JumpIfNotCmpSlotStack { kind, lhs, target } => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    match eval_cmp_fast(kind, lv, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(true) => {}
                        Ok(false) => ip = target as usize,
                        Err(e) => break Err(e),
                    }
                }
                Op::JumpIfCooldownNotReady {
                    key_idx,
                    interval,
                    target,
                } => {
                    charge_n!(op_ip, 2);
                    let cd_name = program.str_at(key_idx);
                    let interval_u64 = u64::from(interval);
                    let ready =
                        match self
                            .host
                            .cooldown_ready_fast(Some(key_idx), cd_name, interval_u64)
                        {
                            Ok(Some(r)) => r,
                            Ok(None) => {
                                match self.exec_cooldown_fallback(
                                    cd_name,
                                    interval_u64,
                                    chunk,
                                    op_ip,
                                ) {
                                    Ok(r) => r,
                                    Err(e) => break Err(e),
                                }
                            }
                            Err(e) => {
                                break Err(EvalError::host_error(e, Some(chunk.spans[op_ip])));
                            }
                        };
                    if !ready {
                        ip = target as usize;
                    }
                }
                Op::JumpIfNotCmp(kind, target) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_cmp_fast(kind, lhs, rhs, strings, self.scratch, chunk, op_ip) {
                        Ok(true) => {}
                        Ok(false) => ip = target as usize,
                        Err(e) => break Err(e),
                    }
                }
                Op::JumpIfNeSmallInt(imm, target) => {
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    let eq = match lhs {
                        VmValue::Int(a) => a == i64::from(imm),
                        VmValue::Float(a) => a == f64::from(imm),
                        _ => false,
                    };
                    if !eq {
                        ip = target as usize;
                    }
                }
                Op::JumpIfEqSmallInt(imm, target) => {
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    let eq = match lhs {
                        VmValue::Int(a) => a == i64::from(imm),
                        VmValue::Float(a) => a == f64::from(imm),
                        _ => false,
                    };
                    if eq {
                        ip = target as usize;
                    }
                }
                Op::AndShortCircuit(target) => match *self.scratch.arg_stack.last().unwrap() {
                    VmValue::Bool(false) => ip = target as usize,
                    VmValue::Bool(true) => {
                        let _ = self.scratch.arg_stack.pop();
                    }
                    other => break Err(err_logic_type("&&", other, chunk, op_ip)),
                },
                Op::AndFinish => match *self.scratch.arg_stack.last().unwrap() {
                    VmValue::Bool(_) => {}
                    other => break Err(err_logic_type("&&", other, chunk, op_ip)),
                },
                Op::OrShortCircuit(target) => match *self.scratch.arg_stack.last().unwrap() {
                    VmValue::Bool(true) => ip = target as usize,
                    VmValue::Bool(false) => {
                        let _ = self.scratch.arg_stack.pop();
                    }
                    other => break Err(err_logic_type("||", other, chunk, op_ip)),
                },
                Op::OrFinish => match *self.scratch.arg_stack.last().unwrap() {
                    VmValue::Bool(_) => {}
                    other => break Err(err_logic_type("||", other, chunk, op_ip)),
                },
                Op::CheckForStart => {
                    let len = self.scratch.arg_stack.len();
                    let start_val = self.scratch.arg_stack[len - 2];
                    if start_val.as_i64().is_none() {
                        break Err(err_for_bound("start", start_val, chunk, op_ip));
                    }
                }
                Op::ForInit(inclusive) => {
                    let end_val = self.scratch.arg_stack.pop().unwrap();
                    let start_val = self.scratch.arg_stack.pop().unwrap();
                    let start_i = start_val.as_i64().unwrap();
                    let Some(end_i) = end_val.as_i64() else {
                        break Err(err_for_bound("end", end_val, chunk, op_ip));
                    };
                    self.scratch.for_stack.push(ForLoopState {
                        current: start_i,
                        end: end_i,
                        inclusive,
                    });
                }
                Op::ForInitConst {
                    start,
                    end,
                    inclusive,
                } => {
                    charge1!(op_ip);
                    self.scratch.for_stack.push(ForLoopState {
                        current: i64::from(start),
                        end: i64::from(end),
                        inclusive,
                    });
                }
                Op::ForCheck { slot, end_jump } => {
                    let state = *self.scratch.for_stack.last().unwrap();
                    let in_range = if state.inclusive {
                        state.current <= state.end
                    } else {
                        state.current < state.end
                    };
                    if !in_range {
                        let _ = self.scratch.for_stack.pop();
                        ip = end_jump as usize;
                    } else {
                        charge1!(op_ip);
                        self.scratch.var_values[frame_base + slot as usize] =
                            VmValue::Int(state.current);
                    }
                }
                Op::ForStep {
                    slot,
                    body_start,
                    check_ip,
                } => {
                    let state = self.scratch.for_stack.last_mut().unwrap();
                    if state.current == state.end {
                        let _ = self.scratch.for_stack.pop();
                    } else {
                        let next = state.current + 1;
                        let in_range = if state.inclusive {
                            next <= state.end
                        } else {
                            next < state.end
                        };
                        if in_range {
                            charge1!(check_ip as usize);
                            state.current = next;
                            self.scratch.var_values[frame_base + slot as usize] =
                                VmValue::Int(next);
                            ip = body_start as usize;
                        } else {
                            let _ = self.scratch.for_stack.pop();
                        }
                    }
                }
                Op::ForPop => {
                    let _ = self.scratch.for_stack.pop();
                }
                Op::CallUserFn2Slots { fn_idx, arg0, arg1 } => {
                    charge_n!(op_ip, 3);
                    if call_depth >= MAX_CALL_DEPTH {
                        break Err(err_call_depth(chunk, op_ip));
                    }
                    let callee = &program.functions[fn_idx as usize];
                    let v0 = self.scratch.var_values[frame_base + arg0 as usize];
                    let v1 = self.scratch.var_values[frame_base + arg1 as usize];
                    let saved_vars_len = self.scratch.var_values.len();
                    self.scratch.call_frames.push(CallFrame {
                        caller_fn: current_fn,
                        return_ip: ip,
                        saved_frame_base: frame_base,
                        saved_vars_len,
                        saved_for_len: self.scratch.for_stack.len(),
                        ret_slot: RET_TO_STACK,
                    });
                    call_depth += 1;
                    frame_base = saved_vars_len;
                    self.scratch.var_values.push(v0);
                    self.scratch.var_values.push(v1);
                    if callee.slot_count > 2 {
                        self.scratch
                            .var_values
                            .resize(saved_vars_len + callee.slot_count as usize, VmValue::Null);
                    }
                    current_fn = Some(fn_idx);
                    chunk = callee;
                    ops = chunk.ops.as_slice();
                    ip = 0;
                }
                Op::CallUserFn2SlotsTo {
                    fn_idx,
                    dst,
                    arg0,
                    arg1,
                } => {
                    charge_n!(op_ip, 4);
                    if call_depth >= MAX_CALL_DEPTH {
                        break Err(err_call_depth(chunk, op_ip));
                    }
                    let callee = &program.functions[fn_idx as usize];
                    let v0 = self.scratch.var_values[frame_base + arg0 as usize];
                    let v1 = self.scratch.var_values[frame_base + arg1 as usize];
                    let saved_vars_len = self.scratch.var_values.len();
                    self.scratch.call_frames.push(CallFrame {
                        caller_fn: current_fn,
                        return_ip: ip,
                        saved_frame_base: frame_base,
                        saved_vars_len,
                        saved_for_len: self.scratch.for_stack.len(),
                        ret_slot: u16::from(dst),
                    });
                    call_depth += 1;
                    frame_base = saved_vars_len;
                    self.scratch.var_values.push(v0);
                    self.scratch.var_values.push(v1);
                    if callee.slot_count > 2 {
                        self.scratch
                            .var_values
                            .resize(saved_vars_len + callee.slot_count as usize, VmValue::Null);
                    }
                    current_fn = Some(u16::from(fn_idx));
                    chunk = callee;
                    ops = chunk.ops.as_slice();
                    ip = 0;
                }
                Op::CallUserFn3Slots {
                    fn_idx,
                    arg0,
                    arg1,
                    arg2,
                } => {
                    charge_n!(op_ip, 4);
                    if call_depth >= MAX_CALL_DEPTH {
                        break Err(err_call_depth(chunk, op_ip));
                    }
                    let callee = &program.functions[fn_idx as usize];
                    let v0 = self.scratch.var_values[frame_base + arg0 as usize];
                    let v1 = self.scratch.var_values[frame_base + arg1 as usize];
                    let v2 = self.scratch.var_values[frame_base + arg2 as usize];
                    let saved_vars_len = self.scratch.var_values.len();
                    self.scratch.call_frames.push(CallFrame {
                        caller_fn: current_fn,
                        return_ip: ip,
                        saved_frame_base: frame_base,
                        saved_vars_len,
                        saved_for_len: self.scratch.for_stack.len(),
                        ret_slot: RET_TO_STACK,
                    });
                    call_depth += 1;
                    frame_base = saved_vars_len;
                    self.scratch.var_values.push(v0);
                    self.scratch.var_values.push(v1);
                    self.scratch.var_values.push(v2);
                    if callee.slot_count > 3 {
                        self.scratch
                            .var_values
                            .resize(saved_vars_len + callee.slot_count as usize, VmValue::Null);
                    }
                    current_fn = Some(fn_idx);
                    chunk = callee;
                    ops = chunk.ops.as_slice();
                    ip = 0;
                }
                Op::CallUserFn3SlotsTo {
                    fn_idx,
                    dst,
                    arg0,
                    arg1,
                    arg2,
                } => {
                    charge_n!(op_ip, 5);
                    if call_depth >= MAX_CALL_DEPTH {
                        break Err(err_call_depth(chunk, op_ip));
                    }
                    let callee = &program.functions[fn_idx as usize];
                    let v0 = self.scratch.var_values[frame_base + arg0 as usize];
                    let v1 = self.scratch.var_values[frame_base + arg1 as usize];
                    let v2 = self.scratch.var_values[frame_base + arg2 as usize];
                    let saved_vars_len = self.scratch.var_values.len();
                    self.scratch.call_frames.push(CallFrame {
                        caller_fn: current_fn,
                        return_ip: ip,
                        saved_frame_base: frame_base,
                        saved_vars_len,
                        saved_for_len: self.scratch.for_stack.len(),
                        ret_slot: u16::from(dst),
                    });
                    call_depth += 1;
                    frame_base = saved_vars_len;
                    self.scratch.var_values.push(v0);
                    self.scratch.var_values.push(v1);
                    self.scratch.var_values.push(v2);
                    if callee.slot_count > 3 {
                        self.scratch
                            .var_values
                            .resize(saved_vars_len + callee.slot_count as usize, VmValue::Null);
                    }
                    current_fn = Some(u16::from(fn_idx));
                    chunk = callee;
                    ops = chunk.ops.as_slice();
                    ip = 0;
                }
                Op::CallUserFn(fn_idx, argc) | Op::CallUserFnFuel(fn_idx, argc) => {
                    if matches!(op, Op::CallUserFnFuel(..)) {
                        charge1!(op_ip);
                    }
                    let callee = &program.functions[fn_idx as usize];
                    let arg_count = argc as usize;
                    let param_count = callee.param_count as usize;
                    if arg_count != param_count {
                        break Err(err_fn_arity(
                            program.str_at(callee.name_str as u16),
                            param_count,
                            arg_count,
                            chunk,
                            op_ip,
                        ));
                    }
                    if call_depth >= MAX_CALL_DEPTH {
                        break Err(err_call_depth(chunk, op_ip));
                    }
                    let saved_vars_len = self.scratch.var_values.len();
                    self.scratch.call_frames.push(CallFrame {
                        caller_fn: current_fn,
                        return_ip: ip,
                        saved_frame_base: frame_base,
                        saved_vars_len,
                        saved_for_len: self.scratch.for_stack.len(),
                        ret_slot: RET_TO_STACK,
                    });
                    call_depth += 1;
                    frame_base = saved_vars_len;
                    let arg_base = self.scratch.arg_stack.len() - arg_count;
                    self.scratch
                        .var_values
                        .extend_from_slice(&self.scratch.arg_stack[arg_base..]);
                    self.scratch.arg_stack.truncate(arg_base);
                    if callee.slot_count as usize > param_count {
                        self.scratch
                            .var_values
                            .resize(saved_vars_len + callee.slot_count as usize, VmValue::Null);
                    }
                    current_fn = Some(fn_idx);
                    chunk = callee;
                    ops = chunk.ops.as_slice();
                    ip = 0;
                }
                Op::CallUserFnTo { fn_idx, argc, dst }
                | Op::CallUserFnToFuel { fn_idx, argc, dst } => {
                    if matches!(op, Op::CallUserFnToFuel { .. }) {
                        charge_n!(op_ip, 2);
                    }
                    if call_depth >= MAX_CALL_DEPTH {
                        break Err(err_call_depth(chunk, op_ip));
                    }
                    let callee = &program.functions[fn_idx as usize];
                    let arg_count = argc as usize;
                    let param_count = callee.param_count as usize;
                    let saved_vars_len = self.scratch.var_values.len();
                    self.scratch.call_frames.push(CallFrame {
                        caller_fn: current_fn,
                        return_ip: ip,
                        saved_frame_base: frame_base,
                        saved_vars_len,
                        saved_for_len: self.scratch.for_stack.len(),
                        ret_slot: dst,
                    });
                    call_depth += 1;
                    frame_base = saved_vars_len;
                    let arg_base = self.scratch.arg_stack.len() - arg_count;
                    self.scratch
                        .var_values
                        .extend_from_slice(&self.scratch.arg_stack[arg_base..]);
                    self.scratch.arg_stack.truncate(arg_base);
                    if callee.slot_count as usize > param_count {
                        self.scratch
                            .var_values
                            .resize(saved_vars_len + callee.slot_count as usize, VmValue::Null);
                    }
                    current_fn = Some(fn_idx);
                    chunk = callee;
                    ops = chunk.ops.as_slice();
                    ip = 0;
                }
                Op::CallMath(b, argc) | Op::CallMathFuel(b, argc) => {
                    if matches!(op, Op::CallMathFuel(..)) {
                        charge1!(op_ip);
                    }
                    if let Err(e) = self.exec_math_op(b, argc as usize, chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::CallMath1Slot(b, slot) => {
                    charge_n!(op_ip, 2);
                    let arg = self.scratch.var_values[frame_base + slot as usize];
                    match self.exec_math1_val(b, arg, chunk, op_ip) {
                        Ok(val) => self.scratch.arg_stack.push(val),
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreMath1Slot { builtin, dst, slot } => {
                    charge_n!(op_ip, 3);
                    let arg = self.scratch.var_values[frame_base + slot as usize];
                    match self.exec_math1_val(builtin, arg, chunk, op_ip) {
                        Ok(val) => self.scratch.var_values[frame_base + dst as usize] = val,
                        Err(e) => break Err(e),
                    }
                }
                Op::CallGeometry(b, argc) | Op::CallGeometryFuel(b, argc) => {
                    if matches!(op, Op::CallGeometryFuel(..)) {
                        charge1!(op_ip);
                    }
                    if let Err(e) = self.exec_call_geometry_op(b, argc as usize, chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::CallEntity(b, argc) | Op::CallEntityFuel(b, argc) => {
                    if matches!(op, Op::CallEntityFuel(..)) {
                        charge1!(op_ip);
                    }
                    if let Err(e) = self.exec_call_entity_op(b, argc as usize, chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::CallEntityPop(b, argc) | Op::CallEntityPopFuel(b, argc) => {
                    if matches!(op, Op::CallEntityPopFuel(..)) {
                        charge_n!(op_ip, 2);
                    }
                    if let Err(e) = self.exec_entity_pop(b, argc as usize, chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::CallWorld(b, argc) | Op::CallWorldFuel(b, argc) => {
                    if matches!(op, Op::CallWorldFuel(..)) {
                        charge1!(op_ip);
                    }
                    if let Err(e) = self.exec_call_world_op(b, argc as usize, chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::CallWorldPop(b, argc) | Op::CallWorldPopFuel(b, argc) => {
                    if matches!(op, Op::CallWorldPopFuel(..)) {
                        charge_n!(op_ip, 2);
                    }
                    if let Err(e) = self.exec_world_pop(b, argc as usize, chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::CallEntity0Fuel(b) => {
                    charge1!(op_ip);
                    match self.exec_entity0(b, chunk.spans[op_ip]) {
                        Ok(val) => self.scratch.arg_stack.push(val),
                        Err(e) => break Err(e),
                    }
                }
                Op::StoreEntity0Fuel(b, dst) => {
                    charge_n!(op_ip, 2);
                    match self.exec_entity0(b, chunk.spans[op_ip]) {
                        Ok(val) => self.scratch.var_values[frame_base + dst as usize] = val,
                        Err(e) => break Err(e),
                    }
                }
                Op::PushTickTimesDtFuel => {
                    charge_n!(op_ip, 3);
                    if let Err(e) = self.exec_push_tick_times_dt(chunk, op_ip) {
                        break Err(e);
                    }
                }
                Op::StoreFindByLabelLit { dst, label_idx } => {
                    charge_n!(op_ip, 2);
                    self.exec_store_find_by_label(frame_base, dst, label_idx);
                }
                Op::StoreFindNearestLit {
                    dst,
                    prefix_idx,
                    radius_idx,
                } => {
                    charge_n!(op_ip, 2);
                    self.exec_store_find_nearest(
                        frame_base,
                        dst,
                        prefix_idx,
                        floats[radius_idx as usize],
                    );
                }
                Op::StoreInputAxisLit {
                    dst,
                    neg_str,
                    pos_str,
                } => {
                    charge_n!(op_ip, 2);
                    if let Err(e) =
                        self.exec_store_input_axis(frame_base, dst, neg_str, pos_str, chunk, op_ip)
                    {
                        break Err(e);
                    }
                }
                Op::CallWorldLit1Fuel(wb, key_idx) => {
                    charge1!(op_ip);
                    match self.exec_world_lit1(
                        wb,
                        key_idx,
                        program.str_at(key_idx),
                        chunk.spans[op_ip],
                    ) {
                        Ok(val) => self.scratch.arg_stack.push(val),
                        Err(e) => break Err(e),
                    }
                }
                Op::CallWorldGetLit2(wb, key_idx) | Op::CallWorldGetLit2Fuel(wb, key_idx) => {
                    if matches!(op, Op::CallWorldGetLit2Fuel(..)) {
                        charge1!(op_ip);
                    }
                    let kind = match wb {
                        WorldBuiltin::GetVar => WorldGetKind::Var,
                        WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => WorldGetKind::Global,
                        WorldBuiltin::GetVarOr => WorldGetKind::VarOr,
                        WorldBuiltin::GetParam => WorldGetKind::Param,
                        _ => unreachable!(),
                    };
                    if let Some(val) = self.read_world_lit_direct(kind, key_idx) {
                        *self.scratch.arg_stack.last_mut().unwrap() = val;
                    }
                }
                Op::PushWorldGetLitFloat {
                    kind,
                    key_idx,
                    float_idx,
                } => {
                    charge1!(op_ip);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Float(floats[float_idx as usize]));
                    self.scratch.arg_stack.push(val);
                }
                Op::PushWorldGetLitSmallInt { kind, key_idx, imm } => {
                    charge1!(op_ip);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Int(i64::from(imm)));
                    self.scratch.arg_stack.push(val);
                }
                Op::PushWorldGetLitBool { kind, key_idx, def } => {
                    charge1!(op_ip);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Bool(def));
                    self.scratch.arg_stack.push(val);
                }
                Op::StoreWorldGetLitSmallInt {
                    kind,
                    dst,
                    key_idx,
                    imm,
                } => {
                    charge_n!(op_ip, 2);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Int(i64::from(imm)));
                    self.scratch.var_values[frame_base + dst as usize] = val;
                }
                Op::StoreWorldGetLitFloat {
                    kind,
                    dst,
                    key_idx,
                    float_idx,
                } => {
                    charge_n!(op_ip, 2);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Float(floats[float_idx as usize]));
                    self.scratch.var_values[frame_base + dst as usize] = val;
                }
                Op::StoreWorldGetLitBool {
                    kind,
                    dst,
                    key_idx,
                    def,
                } => {
                    charge_n!(op_ip, 2);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Bool(def));
                    self.scratch.var_values[frame_base + dst as usize] = val;
                }
                Op::StoreWorldGetLitStr {
                    kind,
                    dst,
                    key_idx,
                    def_str,
                } => {
                    charge_n!(op_ip, 2);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::LitStr(u32::from(def_str)));
                    self.scratch.var_values[frame_base + dst as usize] = val;
                }
                Op::StoreWorldGetLitNull { kind, dst, key_idx } => {
                    charge_n!(op_ip, 2);
                    let val = self
                        .read_world_lit_direct(kind, key_idx)
                        .unwrap_or(VmValue::Null);
                    self.scratch.var_values[frame_base + dst as usize] = val;
                }
                Op::CallWorldSetLit2(wb, key_idx) | Op::CallWorldSetLit2Fuel(wb, key_idx) => {
                    if matches!(op, Op::CallWorldSetLit2Fuel(..)) {
                        charge1!(op_ip);
                    }
                    if let Err(e) = self.exec_world_set_lit2(
                        wb,
                        key_idx,
                        program.str_at(key_idx),
                        chunk.spans[op_ip],
                    ) {
                        break Err(e);
                    }
                }
                Op::WorldSetLitSlot {
                    kind,
                    key_idx,
                    slot,
                } => {
                    charge_n!(op_ip, 3);
                    let val = self.scratch.var_values[frame_base + slot as usize];
                    if let Err(e) = self.exec_world_set_val(kind, key_idx, val, chunk.spans[op_ip])
                    {
                        break Err(e);
                    }
                }
                Op::WorldSetLitSmallInt { kind, key_idx, imm } => {
                    charge_n!(op_ip, 2);
                    if let Err(e) = self.exec_world_set_val(
                        kind,
                        key_idx,
                        VmValue::Int(i64::from(imm)),
                        chunk.spans[op_ip],
                    ) {
                        break Err(e);
                    }
                }
                Op::WorldSetLitFloat {
                    kind,
                    key_idx,
                    float_idx,
                } => {
                    charge_n!(op_ip, 2);
                    if let Err(e) = self.exec_world_set_val(
                        kind,
                        key_idx,
                        VmValue::Float(floats[float_idx as usize]),
                        chunk.spans[op_ip],
                    ) {
                        break Err(e);
                    }
                }
                Op::WorldSetLitBool { kind, key_idx, val } => {
                    charge_n!(op_ip, 2);
                    if let Err(e) = self.exec_world_set_val(
                        kind,
                        key_idx,
                        VmValue::Bool(val),
                        chunk.spans[op_ip],
                    ) {
                        break Err(e);
                    }
                }
                Op::WorldSetLitPop(kind, key_idx) => {
                    let val = self.scratch.arg_stack.pop().unwrap();
                    if let Err(e) = self.exec_world_set_val(kind, key_idx, val, chunk.spans[op_ip])
                    {
                        break Err(e);
                    }
                }
                Op::Return => {
                    let ret_val = self.scratch.arg_stack.pop().unwrap_or(VmValue::Null);
                    return_value!(ret_val);
                }
                Op::ReturnSlotFuel(slot) => {
                    charge_n!(op_ip, 2);
                    let ret_val = self.scratch.var_values[frame_base + slot as usize];
                    return_value!(ret_val);
                }
                Op::ReturnVec2Slots(sx, sy) => {
                    charge_n!(op_ip, 4);
                    let vx = self.scratch.var_values[frame_base + sx as usize];
                    let vy = self.scratch.var_values[frame_base + sy as usize];
                    let ret_val = if let (VmValue::Float(x), VmValue::Float(y)) = (vx, vy) {
                        self.scratch.push_vec2([x, y])
                    } else {
                        match self.exec_return_vec2_slow(vx, vy, chunk, op_ip) {
                            Ok(v) => v,
                            Err(e) => break Err(e),
                        }
                    };
                    return_value!(ret_val);
                }
                Op::ReturnNull => {
                    return_value!(VmValue::Null);
                }
                Op::UnknownIdent(name_str) => {
                    charge1!(op_ip);
                    break Err(err_unknown_ident(program.str_at(name_str), chunk, op_ip));
                }
                Op::AssignUnknown(name_str) => {
                    let _ = self.scratch.arg_stack.pop();
                    break Err(err_assign_unknown(program.str_at(name_str), chunk, op_ip));
                }
                Op::CallUnknown(name_idx, _) | Op::CallUnknownFuel(name_idx, _) => {
                    if matches!(op, Op::CallUnknownFuel(..)) {
                        charge1!(op_ip);
                    }
                    break Err(err_unknown_fn(program.str_at(name_idx), chunk, op_ip));
                }
                Op::BreakOutsideLoop => {
                    break Err(err_outside_loop("break", chunk, op_ip));
                }
                Op::ContinueOutsideLoop => {
                    break Err(err_outside_loop("continue", chunk, op_ip));
                }
            }
        };

        *fuel_remaining = fuel;
        result
    }
}
