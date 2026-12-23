//! Iterative flat bytecode VM loop, super-instruction operator evaluation, fast-path
//! builtin dispatch, and argument validation helpers for `engine.script@1`.

use super::{CallFrame, EvalError, Evaluator, ForLoopState, ScriptHost, VmValue};
use crate::script_vm::bytecode::{BinKind, BytecodeChunk, CmpKind, Op};
use crate::script_vm::compiler::{EntityBuiltin, MathBuiltin, WorldBuiltin};
use crate::script_vm::parser::Span;
use crate::script_vm::{MAX_CALL_DEPTH, MAX_SCRIPT_STRING_BYTES, ScriptValue, canonical_f64};

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    pub(super) fn run_bytecode(
        &mut self,
        initial_fn: Option<u16>,
        initial_call_depth: usize,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        let program = self.program;
        let mut current_fn = initial_fn;
        let mut chunk = match current_fn {
            Some(idx) => &program.functions[idx as usize],
            None => &program.top,
        };
        let mut ip: usize = 0;
        let mut frame_base: usize = 0;
        let mut call_depth: usize = initial_call_depth;
        let mut fuel: u32 = *fuel_remaining;

        self.scratch
            .var_values
            .resize(chunk.slot_count as usize, VmValue::Null);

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

        let result: Result<VmValue, EvalError> = loop {
            let op_ip = ip;
            let op = chunk.ops[op_ip];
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
                        .push(VmValue::Int(program.ints[idx as usize]));
                }
                Op::PushFloat(idx) => {
                    self.scratch
                        .arg_stack
                        .push(VmValue::Float(program.floats[idx as usize]));
                }
                Op::PushLitStr(idx) => {
                    self.scratch.arg_stack.push(VmValue::LitStr(u32::from(idx)));
                }
                Op::NegLitInt(idx) => {
                    charge1!(op_ip);
                    self.scratch
                        .arg_stack
                        .push(VmValue::Int(program.ints[idx as usize]));
                }
                Op::NegLitFloat(idx) => {
                    charge1!(op_ip);
                    self.scratch
                        .arg_stack
                        .push(VmValue::Float(program.floats[idx as usize]));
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
                        VmValue::Int(program.ints[idx as usize]);
                }
                Op::StoreFloatFuel(slot, idx) => {
                    charge1!(op_ip);
                    self.scratch.var_values[frame_base + slot as usize] =
                        VmValue::Float(program.floats[idx as usize]);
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
                Op::BinSlotFloat {
                    kind,
                    slot,
                    float_idx,
                } => {
                    charge_n!(op_ip, 2);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    let rhs = VmValue::Float(program.floats[float_idx as usize]);
                    match eval_bin_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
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
                    let lhs = VmValue::Float(program.floats[float_idx as usize]);
                    let rhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => self.scratch.arg_stack.push(v),
                        Err(e) => break Err(e),
                    }
                }
                Op::BinSlotSmallInt { kind, slot, imm } => {
                    charge_n!(op_ip, 2);
                    let lhs = self.scratch.var_values[frame_base + slot as usize];
                    let rhs = VmValue::Int(i64::from(imm));
                    match eval_bin_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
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
                    match eval_bin_fast(
                        kind,
                        lv,
                        rv,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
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
                    let rhs = VmValue::Float(program.floats[float_idx as usize]);
                    match eval_bin_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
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
                    let lhs = VmValue::Float(program.floats[float_idx as usize]);
                    let rhs = self.scratch.var_values[frame_base + slot as usize];
                    match eval_bin_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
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
                    let rhs = VmValue::Int(i64::from(imm));
                    match eval_bin_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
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
                    match eval_bin_fast(
                        kind,
                        lv,
                        rv,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::AddStoreSlot(dst) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_add_fast(
                        lhs,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SubStoreSlot(dst) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_sub_fast(lhs, rhs, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::MulStoreSlot(dst) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_mul_fast(lhs, rhs, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::AddSlotStackTo { dst, lhs } => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    match eval_add_fast(
                        lv,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::SubSlotStackTo { dst, lhs } => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lv = self.scratch.var_values[frame_base + lhs as usize];
                    match eval_sub_fast(lv, rhs, chunk, op_ip) {
                        Ok(v) => self.scratch.var_values[frame_base + dst as usize] = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Pop => {
                    let _ = self.scratch.arg_stack.pop();
                }
                Op::Add => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs_slot = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_add_fast(
                        *lhs_slot,
                        rhs,
                        &program.strings,
                        &mut self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(v) => *lhs_slot = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Sub => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs_slot = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_sub_fast(*lhs_slot, rhs, chunk, op_ip) {
                        Ok(v) => *lhs_slot = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Mul => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs_slot = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_mul_fast(*lhs_slot, rhs, chunk, op_ip) {
                        Ok(v) => *lhs_slot = v,
                        Err(e) => break Err(e),
                    }
                }
                Op::Div => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs_slot = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_div_fast(*lhs_slot, rhs, chunk, op_ip) {
                        Ok(v) => *lhs_slot = v,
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
                    let lhs = self.scratch.arg_stack.last_mut().unwrap();
                    let eq = values_equal(lhs, &rhs, &program.strings, &self.scratch.owned_strings);
                    *lhs = VmValue::Bool(eq);
                }
                Op::Ne => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.last_mut().unwrap();
                    let eq = values_equal(lhs, &rhs, &program.strings, &self.scratch.owned_strings);
                    *lhs = VmValue::Bool(!eq);
                }
                Op::Lt => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_cmp_fast(
                        CmpKind::Lt,
                        *lhs,
                        rhs,
                        &program.strings,
                        &self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(b) => *lhs = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Le => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_cmp_fast(
                        CmpKind::Le,
                        *lhs,
                        rhs,
                        &program.strings,
                        &self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(b) => *lhs = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Gt => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_cmp_fast(
                        CmpKind::Gt,
                        *lhs,
                        rhs,
                        &program.strings,
                        &self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(b) => *lhs = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Ge => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_cmp_fast(
                        CmpKind::Ge,
                        *lhs,
                        rhs,
                        &program.strings,
                        &self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
                        Ok(b) => *lhs = VmValue::Bool(b),
                        Err(e) => break Err(e),
                    }
                }
                Op::Neg => {
                    let top = self.scratch.arg_stack.last_mut().unwrap();
                    match eval_neg_fast(*top, chunk, op_ip) {
                        Ok(v) => *top = v,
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
                    match (axis, v) {
                        (0, VmValue::Vec2([x, _]) | VmValue::Vec3([x, _, _])) => {
                            self.scratch.arg_stack.push(VmValue::Float(x));
                        }
                        (1, VmValue::Vec2([_, y]) | VmValue::Vec3([_, y, _])) => {
                            self.scratch.arg_stack.push(VmValue::Float(y));
                        }
                        (2, VmValue::Vec3([_, _, z])) => {
                            self.scratch.arg_stack.push(VmValue::Float(z));
                        }
                        _ => break Err(err_field_axis(v, axis, chunk, op_ip)),
                    }
                }
                Op::FieldX => {
                    let top = self.scratch.arg_stack.last_mut().unwrap();
                    match *top {
                        VmValue::Vec2([x, _]) | VmValue::Vec3([x, _, _]) => {
                            *top = VmValue::Float(x);
                        }
                        other => break Err(err_field_axis(other, 0, chunk, op_ip)),
                    }
                }
                Op::FieldY => {
                    let top = self.scratch.arg_stack.last_mut().unwrap();
                    match *top {
                        VmValue::Vec2([_, y]) | VmValue::Vec3([_, y, _]) => {
                            *top = VmValue::Float(y);
                        }
                        other => break Err(err_field_axis(other, 1, chunk, op_ip)),
                    }
                }
                Op::FieldZ => {
                    let top = self.scratch.arg_stack.last_mut().unwrap();
                    match *top {
                        VmValue::Vec3([_, _, z]) => {
                            *top = VmValue::Float(z);
                        }
                        other => break Err(err_field_axis(other, 2, chunk, op_ip)),
                    }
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
                Op::JumpIfNotCmp(kind, target) => {
                    let rhs = self.scratch.arg_stack.pop().unwrap();
                    let lhs = self.scratch.arg_stack.pop().unwrap();
                    match eval_cmp_fast(
                        kind,
                        lhs,
                        rhs,
                        &program.strings,
                        &self.scratch.owned_strings,
                        chunk,
                        op_ip,
                    ) {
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
                        // Safe without overflow: `ForCheck` guaranteed `current < end <= i64::MAX`.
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
                Op::CallGeometry(b, argc) | Op::CallGeometryFuel(b, argc) => {
                    if matches!(op, Op::CallGeometryFuel(..)) {
                        charge1!(op_ip);
                    }
                    let arg_base = self.scratch.arg_stack.len() - argc as usize;
                    match self.call_geometry_builtin(b, arg_base, chunk.spans[op_ip]) {
                        Ok(val) => {
                            self.scratch.arg_stack.truncate(arg_base);
                            self.scratch.arg_stack.push(val);
                        }
                        Err(e) => break Err(e),
                    }
                }
                Op::CallEntity(b, argc) | Op::CallEntityFuel(b, argc) => {
                    if matches!(op, Op::CallEntityFuel(..)) {
                        charge1!(op_ip);
                    }
                    let arg_base = self.scratch.arg_stack.len() - argc as usize;
                    match self.call_entity_builtin(b, arg_base, chunk.spans[op_ip]) {
                        Ok(val) => {
                            self.scratch.arg_stack.truncate(arg_base);
                            self.scratch.arg_stack.push(val);
                        }
                        Err(e) => break Err(e),
                    }
                }
                Op::CallWorld(b, argc) | Op::CallWorldFuel(b, argc) => {
                    if matches!(op, Op::CallWorldFuel(..)) {
                        charge1!(op_ip);
                    }
                    let arg_base = self.scratch.arg_stack.len() - argc as usize;
                    match self.call_world_builtin(b, arg_base, chunk.spans[op_ip]) {
                        Ok(val) => {
                            self.scratch.arg_stack.truncate(arg_base);
                            self.scratch.arg_stack.push(val);
                        }
                        Err(e) => break Err(e),
                    }
                }
                Op::CallEntity0Fuel(b) => {
                    charge1!(op_ip);
                    match self.exec_entity0(b, chunk.spans[op_ip]) {
                        Ok(val) => self.scratch.arg_stack.push(val),
                        Err(e) => break Err(e),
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
                    let key = program.str_at(key_idx);
                    let found = match wb {
                        WorldBuiltin::GetVar => self.host.get_var_lit(key_idx, key),
                        WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => {
                            self.host.get_global_lit(key_idx, key)
                        }
                        WorldBuiltin::GetVarOr => self.host.get_var_or_lit(key_idx, key),
                        WorldBuiltin::GetParam => self.host.get_param(key),
                        _ => unreachable!(),
                    };
                    if let Some(val) = found {
                        *self.scratch.arg_stack.last_mut().unwrap() =
                            VmValue::from_script(val, &mut self.scratch.owned_strings);
                    }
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
                Op::Return => {
                    let ret_val = self.scratch.arg_stack.pop().unwrap_or(VmValue::Null);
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
                        ip = frame.return_ip;
                        self.scratch.arg_stack.push(ret_val);
                    } else {
                        break Ok(ret_val);
                    }
                }
                Op::ReturnSlotFuel(slot) => {
                    charge_n!(op_ip, 2);
                    let ret_val = self.scratch.var_values[frame_base + slot as usize];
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
                        ip = frame.return_ip;
                        self.scratch.arg_stack.push(ret_val);
                    } else {
                        break Ok(ret_val);
                    }
                }
                Op::ReturnNull => {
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
                        ip = frame.return_ip;
                        self.scratch.arg_stack.push(VmValue::Null);
                    } else {
                        break Ok(VmValue::Null);
                    }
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

    /// In-place fast-path math execution for the hottest 1/2/3-arg math ops,
    /// falling back to `call_math_builtin` for less frequent builtins or errors.
    #[inline]
    fn exec_math_op(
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
                    self.scratch.arg_stack[arg_base] = VmValue::Vec2([cx, cy]);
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
                    self.scratch.arg_stack[arg_base] = VmValue::Vec3([cx, cy, cz]);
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
    fn exec_entity0(&mut self, b: EntityBuiltin, span: Span) -> Result<VmValue, EvalError> {
        Ok(match b {
            EntityBuiltin::Tick => {
                let t = i64::try_from(self.host.tick())
                    .map_err(|_| EvalError::int_overflow(Some(span)))?;
                VmValue::Int(t)
            }
            EntityBuiltin::Dt => VmValue::Float(Self::checked_f64(self.host.dt(), Some(span))?),
            EntityBuiltin::GetPos => {
                let [x, y, z] = self.host.get_pos();
                VmValue::Vec3([canonical_f64(x), canonical_f64(y), canonical_f64(z)])
            }
            EntityBuiltin::GetPosX => VmValue::Float(canonical_f64(self.host.get_pos()[0])),
            EntityBuiltin::GetPosY => VmValue::Float(canonical_f64(self.host.get_pos()[1])),
            EntityBuiltin::GetPosZ => VmValue::Float(canonical_f64(self.host.get_pos()[2])),
            EntityBuiltin::EntityId => self
                .scratch
                .push_owned_str(self.host.entity_id().to_owned()),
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
                VmValue::Vec3([canonical_f64(sx), canonical_f64(sy), canonical_f64(sz)])
            }
            EntityBuiltin::DespawnSelf => {
                self.host.despawn_self();
                VmValue::Null
            }
            _ => unreachable!(),
        })
    }

    #[inline(never)]
    fn exec_world_lit1(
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
                .host
                .get_var_lit(key_idx, key)
                .map_or(VmValue::Null, |v| {
                    VmValue::from_script(v, &mut self.scratch.owned_strings)
                }),
            WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => self
                .host
                .get_global_lit(key_idx, key)
                .map_or(VmValue::Null, |v| {
                    VmValue::from_script(v, &mut self.scratch.owned_strings)
                }),
            WorldBuiltin::GetParam => self.host.get_param(key).map_or(VmValue::Null, |v| {
                VmValue::from_script(v, &mut self.scratch.owned_strings)
            }),
            _ => unreachable!(),
        })
    }

    #[inline(never)]
    fn exec_world_set_lit2(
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
                let val =
                    top_val.to_script_canonical(&self.program.strings, &self.scratch.owned_strings);
                self.host
                    .set_var_lit(key_idx, key, val)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                self.scratch.arg_stack[top_idx] = VmValue::Null;
            }
            WorldBuiltin::SetGlobal | WorldBuiltin::GameSet => {
                let val =
                    top_val.to_script_canonical(&self.program.strings, &self.scratch.owned_strings);
                self.host
                    .set_global_lit(key_idx, key, val)
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                self.scratch.arg_stack[top_idx] = VmValue::Null;
            }
            WorldBuiltin::GameAdd => {
                let current = self
                    .host
                    .get_global_lit(key_idx, key)
                    .unwrap_or(ScriptValue::Int(0));
                let next = match (&current, top_val) {
                    (ScriptValue::Null, VmValue::Int(d)) => {
                        ScriptValue::Int(Self::checked_i64(Some(d), Some(span))?)
                    }
                    (ScriptValue::Null, VmValue::Float(d)) => {
                        ScriptValue::Float(Self::checked_f64(d, Some(span))?)
                    }
                    (ScriptValue::Int(c), VmValue::Int(d)) => {
                        ScriptValue::Int(Self::checked_i64(c.checked_add(d), Some(span))?)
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
                self.host
                    .set_global_lit(key_idx, key, next.clone())
                    .map_err(|e| EvalError::host_error(e, Some(span)))?;
                self.scratch.arg_stack[top_idx] =
                    VmValue::from_script(next, &mut self.scratch.owned_strings);
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[inline]
fn eval_bin_fast(
    kind: BinKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    owned: &mut Vec<String>,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match kind {
        BinKind::Add => eval_add_fast(lhs, rhs, strings, owned, chunk, op_ip),
        BinKind::Sub => eval_sub_fast(lhs, rhs, chunk, op_ip),
        BinKind::Mul => eval_mul_fast(lhs, rhs, chunk, op_ip),
        BinKind::Div => eval_div_fast(lhs, rhs, chunk, op_ip),
        BinKind::Rem => eval_rem_fast(lhs, rhs, chunk, op_ip),
        BinKind::Eq => Ok(VmValue::Bool(values_equal(&lhs, &rhs, strings, owned))),
        BinKind::Ne => Ok(VmValue::Bool(!values_equal(&lhs, &rhs, strings, owned))),
        BinKind::Lt => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Lt,
            lhs,
            rhs,
            strings,
            owned,
            chunk,
            op_ip,
        )?)),
        BinKind::Le => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Le,
            lhs,
            rhs,
            strings,
            owned,
            chunk,
            op_ip,
        )?)),
        BinKind::Gt => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Gt,
            lhs,
            rhs,
            strings,
            owned,
            chunk,
            op_ip,
        )?)),
        BinKind::Ge => Ok(VmValue::Bool(eval_cmp_fast(
            CmpKind::Ge,
            lhs,
            rhs,
            strings,
            owned,
            chunk,
            op_ip,
        )?)),
    }
}

#[inline]
fn eval_add_fast(
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    owned: &mut Vec<String>,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a + b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_add(b),
            chunk,
            op_ip,
        )?)),
        _ => eval_add_slow(lhs, rhs, strings, owned, chunk.spans[op_ip]),
    }
}

#[inline]
fn eval_sub_fast(
    lhs: VmValue,
    rhs: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a - b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_sub(b),
            chunk,
            op_ip,
        )?)),
        _ => eval_sub_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline]
fn eval_mul_fast(
    lhs: VmValue,
    rhs: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_free(a * b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(checked_i64_free(
            a.checked_mul(b),
            chunk,
            op_ip,
        )?)),
        (VmValue::Int(a), VmValue::Float(b)) => Ok(VmValue::Float(checked_f64_free(
            (a as f64) * b,
            chunk,
            op_ip,
        )?)),
        (VmValue::Float(a), VmValue::Int(b)) => Ok(VmValue::Float(checked_f64_free(
            a * (b as f64),
            chunk,
            op_ip,
        )?)),
        _ => eval_mul_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline]
fn eval_div_fast(
    lhs: VmValue,
    rhs: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Float(a), VmValue::Float(b)) => {
            if b == 0.0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Float(checked_f64_free(a / b, chunk, op_ip)?))
        }
        (VmValue::Int(a), VmValue::Int(b)) => {
            if b == 0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Int(checked_i64_free(
                a.checked_div(b),
                chunk,
                op_ip,
            )?))
        }
        _ => eval_div_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline]
fn eval_rem_fast(
    lhs: VmValue,
    rhs: VmValue,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Int(b)) => {
            if b == 0 {
                return Err(err_div_zero(chunk, op_ip));
            }
            Ok(VmValue::Int(checked_i64_free(
                a.checked_rem(b),
                chunk,
                op_ip,
            )?))
        }
        _ => eval_rem_slow(lhs, rhs, chunk.spans[op_ip]),
    }
}

#[inline]
fn eval_cmp_fast(
    kind: CmpKind,
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    owned: &[String],
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<bool, EvalError> {
    match (kind, lhs, rhs) {
        (CmpKind::Eq, _, _) => Ok(values_equal(&lhs, &rhs, strings, owned)),
        (CmpKind::Ne, _, _) => Ok(!values_equal(&lhs, &rhs, strings, owned)),
        (CmpKind::Lt, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_lt()),
        (CmpKind::Le, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_le()),
        (CmpKind::Gt, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_gt()),
        (CmpKind::Ge, VmValue::Float(a), VmValue::Float(b)) => Ok(a.total_cmp(&b).is_ge()),
        (CmpKind::Lt, VmValue::Int(a), VmValue::Int(b)) => Ok(a < b),
        (CmpKind::Le, VmValue::Int(a), VmValue::Int(b)) => Ok(a <= b),
        (CmpKind::Gt, VmValue::Int(a), VmValue::Int(b)) => Ok(a > b),
        (CmpKind::Ge, VmValue::Int(a), VmValue::Int(b)) => Ok(a >= b),
        _ => {
            let ord = compare_values(&lhs, &rhs, strings, owned, chunk.spans[op_ip])?;
            Ok(match kind {
                CmpKind::Lt => ord.is_lt(),
                CmpKind::Le => ord.is_le(),
                CmpKind::Gt => ord.is_gt(),
                CmpKind::Ge => ord.is_ge(),
                CmpKind::Eq | CmpKind::Ne => unreachable!(),
            })
        }
    }
}

#[inline]
fn eval_neg_fast(val: VmValue, chunk: &BytecodeChunk, op_ip: usize) -> Result<VmValue, EvalError> {
    match val {
        VmValue::Float(f) => Ok(VmValue::Float(checked_f64_free(-f, chunk, op_ip)?)),
        VmValue::Int(i) => Ok(VmValue::Int(checked_i64_free(
            i.checked_neg(),
            chunk,
            op_ip,
        )?)),
        _ => eval_neg_slow(val, chunk.spans[op_ip]),
    }
}

#[cold]
#[inline(never)]
fn eval_neg_slow(val: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match val {
        VmValue::Vec2([x, y]) => Ok(VmValue::Vec2([
            checked_f64_span(-x, span)?,
            checked_f64_span(-y, span)?,
        ])),
        VmValue::Vec3([x, y, z]) => Ok(VmValue::Vec3([
            checked_f64_span(-x, span)?,
            checked_f64_span(-y, span)?,
            checked_f64_span(-z, span)?,
        ])),
        other => Err(EvalError::type_error(
            format!("cannot negate value of type {}", other.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_add_slow(
    lhs: VmValue,
    rhs: VmValue,
    strings: &[Box<str>],
    owned: &mut Vec<String>,
    span: Span,
) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span((a as f64) + b, span)?))
        }
        (VmValue::Float(a), VmValue::Int(b)) => {
            Ok(VmValue::Float(checked_f64_span(a + (b as f64), span)?))
        }
        (a, b) if a.as_str(strings, owned).is_some() && b.as_str(strings, owned).is_some() => {
            let a_str = a.as_str(strings, owned).unwrap();
            let b_str = b.as_str(strings, owned).unwrap();
            let total = a_str.len() + b_str.len();
            if total > MAX_SCRIPT_STRING_BYTES {
                return Err(EvalError::host_error(
                    format!("string concatenation exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                    Some(span),
                ));
            }
            let mut out = String::with_capacity(total);
            out.push_str(a_str);
            out.push_str(b_str);
            let idx = u32::try_from(owned.len()).expect("owned string arena overflow");
            owned.push(out);
            Ok(VmValue::OwnedStr(idx))
        }
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
            checked_f64_span(ax + bx, span)?,
            checked_f64_span(ay + by, span)?,
        ])),
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
            checked_f64_span(ax + bx, span)?,
            checked_f64_span(ay + by, span)?,
            checked_f64_span(az + bz, span)?,
        ])),
        (a, b) => Err(EvalError::type_error(
            format!("cannot add {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_sub_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Int(a), VmValue::Float(b)) => {
            Ok(VmValue::Float(checked_f64_span((a as f64) - b, span)?))
        }
        (VmValue::Float(a), VmValue::Int(b)) => {
            Ok(VmValue::Float(checked_f64_span(a - (b as f64), span)?))
        }
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
            checked_f64_span(ax - bx, span)?,
            checked_f64_span(ay - by, span)?,
        ])),
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
            checked_f64_span(ax - bx, span)?,
            checked_f64_span(ay - by, span)?,
            checked_f64_span(az - bz, span)?,
        ])),
        (a, b) => Err(EvalError::type_error(
            format!("cannot subtract {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_mul_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
            checked_f64_span(ax * bx, span)?,
            checked_f64_span(ay * by, span)?,
        ])),
        (VmValue::Vec2([ax, ay]), scalar) | (scalar, VmValue::Vec2([ax, ay]))
            if scalar.as_f64().is_some() =>
        {
            let s = scalar.as_f64().unwrap();
            Ok(VmValue::Vec2([
                checked_f64_span(ax * s, span)?,
                checked_f64_span(ay * s, span)?,
            ]))
        }
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
            checked_f64_span(ax * bx, span)?,
            checked_f64_span(ay * by, span)?,
            checked_f64_span(az * bz, span)?,
        ])),
        (VmValue::Vec3([ax, ay, az]), scalar) | (scalar, VmValue::Vec3([ax, ay, az]))
            if scalar.as_f64().is_some() =>
        {
            let s = scalar.as_f64().unwrap();
            Ok(VmValue::Vec3([
                checked_f64_span(ax * s, span)?,
                checked_f64_span(ay * s, span)?,
                checked_f64_span(az * s, span)?,
            ]))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot multiply {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_div_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    match (lhs, rhs) {
        (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
            let denom = b.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Float(checked_f64_span(
                a.as_f64().unwrap() / denom,
                span,
            )?))
        }
        (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => {
            if bx == 0.0 || by == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec2([
                checked_f64_span(ax / bx, span)?,
                checked_f64_span(ay / by, span)?,
            ]))
        }
        (VmValue::Vec2([ax, ay]), scalar) if scalar.as_f64().is_some() => {
            let denom = scalar.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec2([
                checked_f64_span(ax / denom, span)?,
                checked_f64_span(ay / denom, span)?,
            ]))
        }
        (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => {
            if bx == 0.0 || by == 0.0 || bz == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec3([
                checked_f64_span(ax / bx, span)?,
                checked_f64_span(ay / by, span)?,
                checked_f64_span(az / bz, span)?,
            ]))
        }
        (VmValue::Vec3([ax, ay, az]), scalar) if scalar.as_f64().is_some() => {
            let denom = scalar.as_f64().unwrap();
            if denom == 0.0 {
                return Err(EvalError::div_by_zero(Some(span)));
            }
            Ok(VmValue::Vec3([
                checked_f64_span(ax / denom, span)?,
                checked_f64_span(ay / denom, span)?,
                checked_f64_span(az / denom, span)?,
            ]))
        }
        (a, b) => Err(EvalError::type_error(
            format!("cannot divide {} by {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[cold]
#[inline(never)]
fn eval_rem_slow(lhs: VmValue, rhs: VmValue, span: Span) -> Result<VmValue, EvalError> {
    if let (Some(af), Some(bf)) = (lhs.as_f64(), rhs.as_f64()) {
        if bf == 0.0 {
            return Err(EvalError::div_by_zero(Some(span)));
        }
        Ok(VmValue::Float(checked_f64_span(libm::fmod(af, bf), span)?))
    } else {
        Err(EvalError::type_error(
            format!(
                "cannot compute remainder of {} and {}",
                lhs.type_name(),
                rhs.type_name()
            ),
            Some(span),
        ))
    }
}

#[inline]
fn checked_f64_free(value: f64, chunk: &BytecodeChunk, op_ip: usize) -> Result<f64, EvalError> {
    if crate::script_vm::is_finite_wire_f64(value) {
        Ok(canonical_f64(value))
    } else {
        Err(err_non_finite(chunk, op_ip))
    }
}

#[inline]
fn checked_i64_free(
    value: Option<i64>,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> Result<i64, EvalError> {
    match value {
        Some(v)
            if (-crate::script_vm::MAX_SAFE_INT..=crate::script_vm::MAX_SAFE_INT).contains(&v) =>
        {
            Ok(v)
        }
        _ => Err(err_int_overflow(chunk, op_ip)),
    }
}

#[inline]
fn checked_f64_span(value: f64, span: Span) -> Result<f64, EvalError> {
    if crate::script_vm::is_finite_wire_f64(value) {
        Ok(canonical_f64(value))
    } else {
        Err(EvalError::non_finite(
            "floating-point result is NaN, infinite, or exceeds wire bounds",
            Some(span),
        ))
    }
}

// --- Outlined cold error constructors (keep `run_bytecode` I-cache dense!) ---

#[cold]
#[inline(never)]
fn err_fuel_single(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::fuel_exhausted(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
fn err_fuel_fused(chunk: &BytecodeChunk, op_ip: usize, rem_fuel: u32) -> EvalError {
    let key = op_ip as u16;
    let span = chunk
        .fused_spans
        .binary_search_by_key(&key, |entry| entry.op_ip)
        .map(|idx| chunk.fused_spans[idx].spans[rem_fuel as usize])
        .unwrap_or_else(|_| chunk.spans[op_ip]);
    EvalError::fuel_exhausted(Some(span))
}

#[cold]
#[inline(never)]
fn err_non_finite(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::non_finite(
        "floating-point result is NaN, infinite, or exceeds wire bounds",
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_int_overflow(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::int_overflow(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
fn err_div_zero(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::div_by_zero(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
fn err_call_depth(chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::call_depth(Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
fn err_fn_arity(
    name: &str,
    expected: usize,
    got: usize,
    chunk: &BytecodeChunk,
    op_ip: usize,
) -> EvalError {
    EvalError::arity_error(name, &expected.to_string(), got, Some(chunk.spans[op_ip]))
}

#[cold]
#[inline(never)]
fn err_not_type(val: VmValue, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::type_error(
        format!("operator '!' requires bool, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_field_axis(val: VmValue, axis: u8, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    let field = match axis {
        0 => "x",
        1 => "y",
        _ => "z",
    };
    EvalError::type_error(
        format!("value of type {} has no field '.{field}'", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_field_unknown(val: VmValue, name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::type_error(
        format!("value of type {} has no field '.{name}'", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_cond_type(kind: &str, val: VmValue, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::type_error(
        format!("'{kind}' condition must be bool, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_logic_type(op: &str, val: VmValue, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::type_error(
        format!("operator '{op}' requires bool, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_for_bound(which: &str, val: VmValue, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::type_error(
        format!("'for' range {which} must be int, got {}", val.type_name()),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_unknown_ident(name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_unknown_ident",
        format!("unknown variable '{name}'"),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_assign_unknown(name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_unknown_ident",
        format!("cannot assign to undeclared variable '{name}'"),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_unknown_fn(name: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_unknown_ident",
        format!("unknown function or builtin '{name}'"),
        Some(chunk.spans[op_ip]),
    )
}

#[cold]
#[inline(never)]
fn err_outside_loop(kind: &str, chunk: &BytecodeChunk, op_ip: usize) -> EvalError {
    EvalError::new(
        "script_control_flow",
        format!("'{kind}' used outside of a loop"),
        Some(chunk.spans[op_ip]),
    )
}

pub(super) fn values_equal(
    a: &VmValue,
    b: &VmValue,
    strings: &[Box<str>],
    owned: &[String],
) -> bool {
    match (*a, *b) {
        (VmValue::Null, VmValue::Null) => true,
        (VmValue::Bool(x), VmValue::Bool(y)) => x == y,
        (VmValue::Int(x), VmValue::Int(y)) => x == y,
        (VmValue::Float(x), VmValue::Float(y)) => x == y,
        (VmValue::Int(x), VmValue::Float(y)) => (x as f64) == y,
        (VmValue::Float(x), VmValue::Int(y)) => x == (y as f64),
        (VmValue::LitStr(x), VmValue::LitStr(y)) => x == y,
        (x, y) if x.as_str(strings, owned).is_some() && y.as_str(strings, owned).is_some() => {
            x.as_str(strings, owned) == y.as_str(strings, owned)
        }
        (VmValue::Vec2(x), VmValue::Vec2(y)) => x == y,
        (VmValue::Vec3(x), VmValue::Vec3(y)) => x == y,
        _ => false,
    }
}

pub(super) fn compare_values(
    a: &VmValue,
    b: &VmValue,
    strings: &[Box<str>],
    owned: &[String],
    span: Span,
) -> Result<std::cmp::Ordering, EvalError> {
    match (*a, *b) {
        (VmValue::Int(x), VmValue::Int(y)) => Ok(x.cmp(&y)),
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            Ok(x.as_f64().unwrap().total_cmp(&y.as_f64().unwrap()))
        }
        (x, y) if x.as_str(strings, owned).is_some() && y.as_str(strings, owned).is_some() => Ok(x
            .as_str(strings, owned)
            .unwrap()
            .cmp(y.as_str(strings, owned).unwrap())),
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[inline]
pub(super) fn expect_0(name: &str, args: &[VmValue], span: Span) -> Result<(), EvalError> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(EvalError::arity_error(name, "0", args.len(), Some(span)))
    }
}

#[inline]
pub(super) fn expect_1_num(name: &str, args: &[VmValue], span: Span) -> Result<f64, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires numeric argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

#[inline]
pub(super) fn expect_2_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<(f64, f64), EvalError> {
    if args.len() != 2 {
        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
    }
    let a = args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 1 must be numeric, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })?;
    let b = args[1].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 2 must be numeric, got {}",
                args[1].type_name()
            ),
            Some(span),
        )
    })?;
    Ok((a, b))
}

#[inline]
pub(super) fn expect_3_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<(f64, f64, f64), EvalError> {
    if args.len() != 3 {
        return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
    }
    let a = args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 1 must be numeric, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })?;
    let b = args[1].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 2 must be numeric, got {}",
                args[1].type_name()
            ),
            Some(span),
        )
    })?;
    let c = args[2].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 3 must be numeric, got {}",
                args[2].type_name()
            ),
            Some(span),
        )
    })?;
    Ok((a, b, c))
}

#[inline]
pub(super) fn expect_4_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<(f64, f64, f64, f64), EvalError> {
    if args.len() != 4 {
        return Err(EvalError::arity_error(name, "4", args.len(), Some(span)));
    }
    let mut out = [0.0; 4];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok((out[0], out[1], out[2], out[3]))
}

#[inline]
pub(super) fn expect_5_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<(f64, f64, f64, f64, f64), EvalError> {
    if args.len() != 5 {
        return Err(EvalError::arity_error(name, "5", args.len(), Some(span)));
    }
    let mut out = [0.0; 5];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok((out[0], out[1], out[2], out[3], out[4]))
}

#[inline]
pub(super) fn expect_n_nums<const N: usize>(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<[f64; N], EvalError> {
    if args.len() != N {
        return Err(EvalError::arity_error(
            name,
            &N.to_string(),
            args.len(),
            Some(span),
        ));
    }
    let mut out = [0.0; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok(out)
}

pub(super) fn shortest_angle_delta(
    current: f64,
    target: f64,
    name: &str,
    span: Span,
) -> Result<f64, EvalError> {
    const PI: f64 = std::f64::consts::PI;
    const TAU: f64 = std::f64::consts::TAU;
    let raw = target - current;
    if !raw.is_finite() {
        return Err(EvalError::non_finite(
            format!("{name}() angle difference overflowed finite f64"),
            Some(span),
        ));
    }
    let mut diff = raw - libm::floor((raw + PI) / TAU) * TAU;
    if diff <= -PI {
        diff += TAU;
    }
    if diff > PI {
        diff -= TAU;
    }
    Ok(diff)
}

#[inline]
pub(super) fn expect_vec3_or_3_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<[f64; 3], EvalError> {
    if args.len() == 1 {
        if let VmValue::Vec3(v) = args[0] {
            return Ok(v);
        }
        return Err(EvalError::type_error(
            format!(
                "{name}() single argument must be vec3, got {}",
                args[0].type_name()
            ),
            Some(span),
        ));
    }
    let (x, y, z) = expect_3_nums(name, args, span)?;
    Ok([x, y, z])
}

#[inline]
pub(super) fn expect_1_str<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    owned: &'a [String],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_str(strings, owned).ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires str argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

#[inline]
pub(super) fn expect_opt_1_str_or_self<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    owned: &'a [String],
    self_id: &'a str,
    span: Span,
) -> Result<&'a str, EvalError> {
    match args.len() {
        0 => Ok(self_id),
        1 => args[0].as_str(strings, owned).ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() entity_id must be str, got {}",
                    args[0].type_name()
                ),
                Some(span),
            )
        }),
        got => Err(EvalError::arity_error(name, "0 or 1", got, Some(span))),
    }
}

#[inline]
pub(super) fn expect_key_arg<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    owned: &'a [String],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.is_empty() || args.len() > 2 {
        return Err(EvalError::arity_error(
            name,
            "1 or 2",
            args.len(),
            Some(span),
        ));
    }
    args[0].as_str(strings, owned).ok_or_else(|| {
        EvalError::type_error(
            format!("{name}() key must be str, got {}", args[0].type_name()),
            Some(span),
        )
    })
}
