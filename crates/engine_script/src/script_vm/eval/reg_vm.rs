//! Typed unboxed register VM evaluator (`f64`/`i64`/`bool` register banks) with
//! monomorphic fast-path opcodes and hoisted basic-block fuel checks.
//!
//! On fuel exhaustion inside a hoisted block, runtime error (`div_by_zero`, `non_finite`,
//! `int_overflow`, `host_error`), or type-guard mismatch, the evaluator refunds the
//! unexecuted suffix of the hoisted block, materializes the live register frame into
//! `scratch.var_values`, and cold-replays from the exact failing bytecode IP in the
//! reference evaluator (`run_bytecode_resume`) so error codes, spans, messages, and
//! fuel limits remain 100% bit-identical.

use super::{EvalError, Evaluator, ForLoopState, HostValueTag, ScriptHost, VmValue};
use crate::script_vm::bytecode::{
    BinKind, CmpKind, RegChunk, RegKind, RegOp, WorldGetKind, WorldSetKind,
};
use crate::script_vm::compiler::MathBuiltin;
use crate::script_vm::{MAX_SAFE_INT, canonical_f64, is_finite_wire_f64};

const MAX_SAFE_U64_SPAN: u64 = (MAX_SAFE_INT as u64) * 2;

#[inline(always)]
fn in_safe_i64(v: i64) -> bool {
    (v.wrapping_add(MAX_SAFE_INT) as u64) <= MAX_SAFE_U64_SPAN
}

#[inline(always)]
fn cmp_f64(kind: CmpKind, a: f64, b: f64) -> bool {
    match kind {
        CmpKind::Eq => a == b,
        CmpKind::Ne => a != b,
        CmpKind::Lt => a < b,
        CmpKind::Le => a <= b,
        CmpKind::Gt => a > b,
        CmpKind::Ge => a >= b,
    }
}

#[inline(always)]
fn cmp_i64(kind: CmpKind, a: i64, b: i64) -> bool {
    match kind {
        CmpKind::Eq => a == b,
        CmpKind::Ne => a != b,
        CmpKind::Lt => a < b,
        CmpKind::Le => a <= b,
        CmpKind::Gt => a > b,
        CmpKind::Ge => a >= b,
    }
}

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    /// Materialize the typed unboxed register banks into `scratch.var_values[0..slot_count]`.
    #[inline]
    fn materialize_regs_to_vars(&mut self, reg_chunk: &RegChunk) {
        let slot_count = reg_chunk.slot_map.len();
        self.scratch.var_values.resize(slot_count, VmValue::Null);
        for (slot, mapping) in reg_chunk.slot_map.iter().enumerate() {
            let r = mapping.reg as usize;
            self.scratch.var_values[slot] = match mapping.kind {
                RegKind::Float => VmValue::Float(self.scratch.reg_f64[r]),
                RegKind::Int => VmValue::Int(self.scratch.reg_i64[r]),
                RegKind::Bool => VmValue::Bool(self.scratch.reg_bool[r]),
                RegKind::Any => self.scratch.reg_any[r],
            };
        }
    }

    /// Reload `scratch.var_values[0..slot_count]` back into typed unboxed register banks.
    /// Returns `false` if any slot no longer matches its monomorphic `RegKind` (triggers clean deopt).
    #[inline]
    fn reload_vars_to_regs(&mut self, reg_chunk: &RegChunk) -> bool {
        for (slot, mapping) in reg_chunk.slot_map.iter().enumerate() {
            let r = mapping.reg as usize;
            let v = self.scratch.var_values[slot];
            match (mapping.kind, v) {
                (RegKind::Float, VmValue::Float(f)) => self.scratch.reg_f64[r] = f,
                (RegKind::Int, VmValue::Int(i)) => self.scratch.reg_i64[r] = i,
                (RegKind::Bool, VmValue::Bool(b)) => self.scratch.reg_bool[r] = b,
                (RegKind::Any, other) => self.scratch.reg_any[r] = other,
                _ => return false,
            }
        }
        true
    }

    #[cold]
    #[inline(never)]
    fn cold_replay_at_reg_ip(
        &mut self,
        current_fn: Option<u16>,
        reg_chunk: &RegChunk,
        reg_ip: usize,
        initial_call_depth: usize,
        fuel: u32,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        let meta = reg_chunk.cold[reg_ip];
        let mut restored_fuel = fuel.saturating_add(u32::from(meta.fuel_refund_before));
        self.materialize_regs_to_vars(reg_chunk);
        let res = self.run_bytecode_resume(
            current_fn,
            meta.bc_ip as usize,
            0,
            initial_call_depth,
            &mut restored_fuel,
        );
        *fuel_remaining = restored_fuel;
        res
    }

    #[cold]
    #[inline(never)]
    fn cold_replay_at_bc_ip(
        &mut self,
        current_fn: Option<u16>,
        reg_chunk: &RegChunk,
        bc_ip: u16,
        initial_call_depth: usize,
        mut fuel: u32,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        self.materialize_regs_to_vars(reg_chunk);
        let res =
            self.run_bytecode_resume(current_fn, bc_ip as usize, 0, initial_call_depth, &mut fuel);
        *fuel_remaining = fuel;
        res
    }

    /// Execute a compiled [`RegChunk`] on unboxed `f64`/`i64`/`bool` register banks with
    /// hoisted basic-block fuel checks and exact cold-replay parity.
    pub(super) fn run_reg_chunk(
        &mut self,
        current_fn: Option<u16>,
        reg_chunk: &RegChunk,
        initial_call_depth: usize,
        fuel_remaining: &mut u32,
    ) -> Result<VmValue, EvalError> {
        let program = self.program;
        let ints = program.ints.as_slice();
        let floats = program.floats.as_slice();
        let ops = reg_chunk.ops.as_slice();

        self.scratch.reg_f64.clear();
        self.scratch
            .reg_f64
            .resize(reg_chunk.f64_count as usize, 0.0);
        self.scratch.reg_i64.clear();
        self.scratch.reg_i64.resize(reg_chunk.i64_count as usize, 0);
        self.scratch.reg_bool.clear();
        self.scratch
            .reg_bool
            .resize(reg_chunk.bool_count as usize, false);
        self.scratch.reg_any.clear();
        self.scratch
            .reg_any
            .resize(reg_chunk.any_count as usize, VmValue::Null);

        let mut fuel: u32 = *fuel_remaining;
        let mut ip: usize = 0;

        macro_rules! deopt_here {
            ($op_ip:expr) => {
                return self.cold_replay_at_reg_ip(
                    current_fn,
                    reg_chunk,
                    $op_ip,
                    initial_call_depth,
                    fuel,
                    fuel_remaining,
                )
            };
        }

        loop {
            let op_ip = ip;
            let op = ops[op_ip];
            ip = op_ip + 1;

            match op {
                RegOp::BlockFuel { cost, bc_ip } => {
                    let c = u32::from(cost);
                    if fuel < c {
                        return self.cold_replay_at_bc_ip(
                            current_fn,
                            reg_chunk,
                            bc_ip,
                            initial_call_depth,
                            fuel,
                            fuel_remaining,
                        );
                    }
                    fuel -= c;
                }

                // --- Unboxed f64 ops ---
                RegOp::LoadConstF64 { dst, c } => {
                    self.scratch.reg_f64[dst as usize] = floats[c as usize];
                }
                RegOp::CopyF64 { dst, src } => {
                    self.scratch.reg_f64[dst as usize] = self.scratch.reg_f64[src as usize];
                }
                RegOp::AddF64 { dst, a, b } => {
                    let v = self.scratch.reg_f64[a as usize] + self.scratch.reg_f64[b as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::SubF64 { dst, a, b } => {
                    let v = self.scratch.reg_f64[a as usize] - self.scratch.reg_f64[b as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::MulF64 { dst, a, b } => {
                    let v = self.scratch.reg_f64[a as usize] * self.scratch.reg_f64[b as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::DivF64 { dst, a, b } => {
                    let rhs = self.scratch.reg_f64[b as usize];
                    if rhs == 0.0 {
                        deopt_here!(op_ip);
                    }
                    let v = self.scratch.reg_f64[a as usize] / rhs;
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::AddF64Const { dst, src, c } => {
                    let v = self.scratch.reg_f64[src as usize] + floats[c as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::SubF64Const { dst, src, c } => {
                    let v = self.scratch.reg_f64[src as usize] - floats[c as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::MulF64Const { dst, src, c } => {
                    let v = self.scratch.reg_f64[src as usize] * floats[c as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::DivF64Const { dst, src, c } => {
                    let rhs = floats[c as usize];
                    if rhs == 0.0 {
                        deopt_here!(op_ip);
                    }
                    let v = self.scratch.reg_f64[src as usize] / rhs;
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::ConstSubF64 { dst, c, src } => {
                    let v = floats[c as usize] - self.scratch.reg_f64[src as usize];
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::ConstDivF64 { dst, c, src } => {
                    let rhs = self.scratch.reg_f64[src as usize];
                    if rhs == 0.0 {
                        deopt_here!(op_ip);
                    }
                    let v = floats[c as usize] / rhs;
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(v);
                }
                RegOp::BinI64F64Const {
                    kind,
                    dst_f,
                    src_i,
                    c,
                } => {
                    let a = self.scratch.reg_i64[src_i as usize] as f64;
                    let b = floats[c as usize];
                    let v = match kind {
                        BinKind::Add => a + b,
                        BinKind::Sub => a - b,
                        BinKind::Mul => a * b,
                        BinKind::Div => {
                            if b == 0.0 {
                                deopt_here!(op_ip);
                            }
                            a / b
                        }
                        _ => deopt_here!(op_ip),
                    };
                    if !is_finite_wire_f64(v) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst_f as usize] = canonical_f64(v);
                }
                RegOp::AddMulF64 { dst, acc, a, b } => {
                    let prod = self.scratch.reg_f64[a as usize] * self.scratch.reg_f64[b as usize];
                    if !is_finite_wire_f64(prod) {
                        deopt_here!(op_ip);
                    }
                    let sum = self.scratch.reg_f64[acc as usize] + canonical_f64(prod);
                    if !is_finite_wire_f64(sum) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(sum);
                }
                RegOp::SubMulF64 { dst, acc, a, b } => {
                    let prod = self.scratch.reg_f64[a as usize] * self.scratch.reg_f64[b as usize];
                    if !is_finite_wire_f64(prod) {
                        deopt_here!(op_ip);
                    }
                    let diff = self.scratch.reg_f64[acc as usize] - canonical_f64(prod);
                    if !is_finite_wire_f64(diff) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(diff);
                }
                RegOp::AddMulF64Const { dst, acc, src, c } => {
                    let prod = self.scratch.reg_f64[src as usize] * floats[c as usize];
                    if !is_finite_wire_f64(prod) {
                        deopt_here!(op_ip);
                    }
                    let sum = self.scratch.reg_f64[acc as usize] + canonical_f64(prod);
                    if !is_finite_wire_f64(sum) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(sum);
                }
                RegOp::SubMulF64Const { dst, acc, src, c } => {
                    let prod = self.scratch.reg_f64[src as usize] * floats[c as usize];
                    if !is_finite_wire_f64(prod) {
                        deopt_here!(op_ip);
                    }
                    let diff = self.scratch.reg_f64[acc as usize] - canonical_f64(prod);
                    if !is_finite_wire_f64(diff) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(diff);
                }
                RegOp::SumSqF64 { dst, x, y } => {
                    let fx = self.scratch.reg_f64[x as usize];
                    let fy = self.scratch.reg_f64[y as usize];
                    let x2 = fx * fx;
                    if !is_finite_wire_f64(x2) {
                        deopt_here!(op_ip);
                    }
                    let y2 = fy * fy;
                    if !is_finite_wire_f64(y2) {
                        deopt_here!(op_ip);
                    }
                    let sum = canonical_f64(x2) + canonical_f64(y2);
                    if !is_finite_wire_f64(sum) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(sum);
                }
                RegOp::Math1F64 { builtin, dst, src } => {
                    let x = self.scratch.reg_f64[src as usize];
                    let out = match builtin {
                        MathBuiltin::Sin => libm::sin(x),
                        MathBuiltin::Cos => libm::cos(x),
                        MathBuiltin::Tan => libm::tan(x),
                        MathBuiltin::Sqrt => {
                            if x < 0.0 {
                                deopt_here!(op_ip);
                            }
                            libm::sqrt(x)
                        }
                        MathBuiltin::Abs => libm::fabs(x),
                        MathBuiltin::Floor => libm::floor(x),
                        MathBuiltin::Ceil => libm::ceil(x),
                        MathBuiltin::Round => libm::round(x),
                        _ => deopt_here!(op_ip),
                    };
                    if !is_finite_wire_f64(out) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(out);
                }
                RegOp::CmpF64 { kind, dst_b, a, b } => {
                    self.scratch.reg_bool[dst_b as usize] = cmp_f64(
                        kind,
                        self.scratch.reg_f64[a as usize],
                        self.scratch.reg_f64[b as usize],
                    );
                }
                RegOp::CmpF64Const { kind, dst_b, a, c } => {
                    self.scratch.reg_bool[dst_b as usize] =
                        cmp_f64(kind, self.scratch.reg_f64[a as usize], floats[c as usize]);
                }
                RegOp::JumpIfNotCmpF64 { kind, a, b, target } => {
                    if !cmp_f64(
                        kind,
                        self.scratch.reg_f64[a as usize],
                        self.scratch.reg_f64[b as usize],
                    ) {
                        ip = target as usize;
                    }
                }
                RegOp::JumpIfNotCmpF64Const { kind, a, c, target } => {
                    if !cmp_f64(kind, self.scratch.reg_f64[a as usize], floats[c as usize]) {
                        ip = target as usize;
                    }
                }

                // --- Unboxed i64 ops ---
                RegOp::LoadConstI64 { dst, c } => {
                    self.scratch.reg_i64[dst as usize] = ints[c as usize];
                }
                RegOp::ImmSubI64 { dst, src, imm } => {
                    match i64::from(imm).checked_sub(self.scratch.reg_i64[src as usize]) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::CopyI64 { dst, src } => {
                    self.scratch.reg_i64[dst as usize] = self.scratch.reg_i64[src as usize];
                }
                RegOp::AddI64 { dst, a, b } => {
                    match self.scratch.reg_i64[a as usize]
                        .checked_add(self.scratch.reg_i64[b as usize])
                    {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::SubI64 { dst, a, b } => {
                    match self.scratch.reg_i64[a as usize]
                        .checked_sub(self.scratch.reg_i64[b as usize])
                    {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::MulI64 { dst, a, b } => {
                    match self.scratch.reg_i64[a as usize]
                        .checked_mul(self.scratch.reg_i64[b as usize])
                    {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::DivI64 { dst, a, b } => {
                    let rhs = self.scratch.reg_i64[b as usize];
                    if rhs == 0 {
                        deopt_here!(op_ip);
                    }
                    match self.scratch.reg_i64[a as usize].checked_div(rhs) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::RemI64 { dst, a, b } => {
                    let rhs = self.scratch.reg_i64[b as usize];
                    if rhs == 0 {
                        deopt_here!(op_ip);
                    }
                    match self.scratch.reg_i64[a as usize].checked_rem(rhs) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::AddI64Imm { dst, src, imm } => {
                    match self.scratch.reg_i64[src as usize].checked_add(i64::from(imm)) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::SubI64Imm { dst, src, imm } => {
                    match self.scratch.reg_i64[src as usize].checked_sub(i64::from(imm)) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::MulI64Imm { dst, src, imm } => {
                    match self.scratch.reg_i64[src as usize].checked_mul(i64::from(imm)) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::RemI64Imm { dst, src, imm } => {
                    let rhs = i64::from(imm);
                    if rhs == 0 {
                        deopt_here!(op_ip);
                    }
                    match self.scratch.reg_i64[src as usize].checked_rem(rhs) {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::IncI64Jump { reg, imm, target } => {
                    match self.scratch.reg_i64[reg as usize].checked_add(i64::from(imm)) {
                        Some(v) if in_safe_i64(v) => {
                            self.scratch.reg_i64[reg as usize] = v;
                            ip = target as usize;
                        }
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::DecI64Jump { reg, imm, target } => {
                    match self.scratch.reg_i64[reg as usize].checked_sub(i64::from(imm)) {
                        Some(v) if in_safe_i64(v) => {
                            self.scratch.reg_i64[reg as usize] = v;
                            ip = target as usize;
                        }
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::AbsI64 { dst, src } => {
                    match self.scratch.reg_i64[src as usize].checked_abs() {
                        Some(v) if in_safe_i64(v) => self.scratch.reg_i64[dst as usize] = v,
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::CmpI64 { kind, dst_b, a, b } => {
                    self.scratch.reg_bool[dst_b as usize] = cmp_i64(
                        kind,
                        self.scratch.reg_i64[a as usize],
                        self.scratch.reg_i64[b as usize],
                    );
                }
                RegOp::CmpI64Imm {
                    kind,
                    dst_b,
                    a,
                    imm,
                } => {
                    self.scratch.reg_bool[dst_b as usize] =
                        cmp_i64(kind, self.scratch.reg_i64[a as usize], i64::from(imm));
                }
                RegOp::JumpIfNotCmpI64 { kind, a, b, target } => {
                    if !cmp_i64(
                        kind,
                        self.scratch.reg_i64[a as usize],
                        self.scratch.reg_i64[b as usize],
                    ) {
                        ip = target as usize;
                    }
                }
                RegOp::JumpIfNotCmpI64Imm {
                    kind,
                    a,
                    imm,
                    target,
                } => {
                    if !cmp_i64(kind, self.scratch.reg_i64[a as usize], i64::from(imm)) {
                        ip = target as usize;
                    }
                }
                RegOp::JumpIfBitMaskNeZeroI64 { reg, mask, target } => {
                    if (self.scratch.reg_i64[reg as usize] & i64::from(mask)) != 0 {
                        ip = target as usize;
                    }
                }
                RegOp::JumpIfModNeZeroI64 {
                    reg,
                    divisor,
                    target,
                } => {
                    if self.scratch.reg_i64[reg as usize] % i64::from(divisor) != 0 {
                        ip = target as usize;
                    }
                }
                RegOp::ForInitConst {
                    start,
                    end,
                    inclusive,
                } => {
                    self.scratch.for_stack.push(ForLoopState {
                        current: i64::from(start),
                        end: i64::from(end),
                        inclusive,
                    });
                }
                RegOp::ForCheckI64 { reg, end_jump } => {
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
                        if fuel == 0 {
                            deopt_here!(op_ip);
                        }
                        fuel -= 1;
                        self.scratch.reg_i64[reg as usize] = state.current;
                    }
                }
                RegOp::ForStepI64 { reg, body_start } => {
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
                            if fuel == 0 {
                                deopt_here!(op_ip);
                            }
                            fuel -= 1;
                            state.current = next;
                            self.scratch.reg_i64[reg as usize] = next;
                            ip = body_start as usize;
                        } else {
                            let _ = self.scratch.for_stack.pop();
                        }
                    }
                }
                RegOp::ForCheckAny { reg, end_jump } => {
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
                        if fuel == 0 {
                            deopt_here!(op_ip);
                        }
                        fuel -= 1;
                        self.scratch.reg_any[reg as usize] = VmValue::Int(state.current);
                    }
                }
                RegOp::ForStepAny { reg, body_start } => {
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
                            if fuel == 0 {
                                deopt_here!(op_ip);
                            }
                            fuel -= 1;
                            state.current = next;
                            self.scratch.reg_any[reg as usize] = VmValue::Int(next);
                            ip = body_start as usize;
                        } else {
                            let _ = self.scratch.for_stack.pop();
                        }
                    }
                }
                RegOp::JumpIfBitMaskNeZeroAny { reg, mask, target } => {
                    match self.scratch.reg_any[reg as usize] {
                        VmValue::Int(a) => {
                            if (a & i64::from(mask)) != 0 {
                                ip = target as usize;
                            }
                        }
                        _ => deopt_here!(op_ip),
                    }
                }
                RegOp::JumpIfModNeZeroAny {
                    reg,
                    divisor,
                    target,
                } => match self.scratch.reg_any[reg as usize] {
                    VmValue::Int(a) => {
                        if a % i64::from(divisor) != 0 {
                            ip = target as usize;
                        }
                    }
                    _ => deopt_here!(op_ip),
                },
                RegOp::ForPop => {
                    let _ = self.scratch.for_stack.pop();
                }

                // --- Unboxed bool ops ---
                RegOp::LoadBool { dst, val } => {
                    self.scratch.reg_bool[dst as usize] = val;
                }
                RegOp::CopyBool { dst, src } => {
                    self.scratch.reg_bool[dst as usize] = self.scratch.reg_bool[src as usize];
                }
                RegOp::JumpIfFalseBool { reg, target } => {
                    if !self.scratch.reg_bool[reg as usize] {
                        ip = target as usize;
                    }
                }
                RegOp::JumpIfTrueBool { reg, target } => {
                    if self.scratch.reg_bool[reg as usize] {
                        ip = target as usize;
                    }
                }

                // --- Boxed Any slot ops ---
                RegOp::LoadNullAny { dst } => {
                    self.scratch.reg_any[dst as usize] = VmValue::Null;
                }
                RegOp::LoadLitStrAny { dst, str_idx } => {
                    self.scratch.reg_any[dst as usize] = VmValue::LitStr(u32::from(str_idx));
                }
                RegOp::CopyAny { dst, src } => {
                    self.scratch.reg_any[dst as usize] = self.scratch.reg_any[src as usize];
                }
                RegOp::JumpIfAnyNull { reg, target } => {
                    if matches!(self.scratch.reg_any[reg as usize], VmValue::Null) {
                        ip = target as usize;
                    }
                }
                RegOp::JumpIfAnyNotNull { reg, target } => {
                    if !matches!(self.scratch.reg_any[reg as usize], VmValue::Null) {
                        ip = target as usize;
                    }
                }

                // --- Typed host / entity / world fast-path ops ---
                RegOp::GetDtF64 { dst } => {
                    let dt = self.host.dt();
                    if !is_finite_wire_f64(dt) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(dt);
                }
                RegOp::GetTickI64 { dst } => {
                    let Ok(t) = i64::try_from(self.host.tick()) else {
                        deopt_here!(op_ip);
                    };
                    self.scratch.reg_i64[dst as usize] = t;
                }
                RegOp::GetPosAxisF64 { axis, dst } => {
                    let pos = self.host.get_pos();
                    self.scratch.reg_f64[dst as usize] = canonical_f64(pos[axis as usize]);
                }
                RegOp::GetRotationF64 { dst } => {
                    let r = self.host.get_rotation();
                    if !is_finite_wire_f64(r) {
                        deopt_here!(op_ip);
                    }
                    self.scratch.reg_f64[dst as usize] = canonical_f64(r);
                }
                RegOp::GetPosAny { dst } => {
                    let [x, y, z] = self.host.get_pos();
                    self.scratch.reg_any[dst as usize] = self.scratch.push_vec3([
                        canonical_f64(x),
                        canonical_f64(y),
                        canonical_f64(z),
                    ]);
                }
                RegOp::FieldAnyToF64 {
                    axis,
                    dst_f,
                    src_any,
                } => {
                    let v = self.scratch.reg_any[src_any as usize];
                    let out = match (axis, v) {
                        (0, VmValue::Vec2(i)) => self.scratch.vec2_arena[i as usize][0],
                        (1, VmValue::Vec2(i)) => self.scratch.vec2_arena[i as usize][1],
                        (0, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][0],
                        (1, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][1],
                        (2, VmValue::Vec3(i)) => self.scratch.vec3_arena[i as usize][2],
                        _ => deopt_here!(op_ip),
                    };
                    self.scratch.reg_f64[dst_f as usize] = out;
                }
                RegOp::LoadWorldGetF64 {
                    kind,
                    dst,
                    key_idx,
                    default_c,
                } => {
                    let key = program.str_at(key_idx);
                    self.scratch.tmp_str.clear();
                    let tag = match kind {
                        WorldGetKind::Var => {
                            self.host
                                .read_var_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::Global => {
                            self.host
                                .read_global_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::VarOr => {
                            self.host
                                .read_var_or_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::Param => {
                            self.host
                                .read_param_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                    };
                    match tag {
                        None => self.scratch.reg_f64[dst as usize] = floats[default_c as usize],
                        Some(HostValueTag::Float(f)) => self.scratch.reg_f64[dst as usize] = f,
                        Some(_) => deopt_here!(op_ip),
                    }
                }
                RegOp::LoadWorldGetI64 {
                    kind,
                    dst,
                    key_idx,
                    default_imm,
                } => {
                    let key = program.str_at(key_idx);
                    self.scratch.tmp_str.clear();
                    let tag = match kind {
                        WorldGetKind::Var => {
                            self.host
                                .read_var_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::Global => {
                            self.host
                                .read_global_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::VarOr => {
                            self.host
                                .read_var_or_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::Param => {
                            self.host
                                .read_param_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                    };
                    match tag {
                        None => self.scratch.reg_i64[dst as usize] = i64::from(default_imm),
                        Some(HostValueTag::Int(i)) => self.scratch.reg_i64[dst as usize] = i,
                        Some(_) => deopt_here!(op_ip),
                    }
                }
                RegOp::LoadWorldGetBool {
                    kind,
                    dst,
                    key_idx,
                    default_b,
                } => {
                    let key = program.str_at(key_idx);
                    self.scratch.tmp_str.clear();
                    let tag = match kind {
                        WorldGetKind::Var => {
                            self.host
                                .read_var_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::Global => {
                            self.host
                                .read_global_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::VarOr => {
                            self.host
                                .read_var_or_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                        WorldGetKind::Param => {
                            self.host
                                .read_param_lit_fast(key_idx, key, &mut self.scratch.tmp_str)
                        }
                    };
                    match tag {
                        None => self.scratch.reg_bool[dst as usize] = default_b,
                        Some(HostValueTag::Bool(b)) => self.scratch.reg_bool[dst as usize] = b,
                        Some(_) => deopt_here!(op_ip),
                    }
                }
                RegOp::StoreWorldSetF64 { kind, key_idx, src } => {
                    let v = self.scratch.reg_f64[src as usize];
                    let key = program.str_at(key_idx);
                    let ok = match kind {
                        WorldSetKind::SetVar => self
                            .host
                            .set_var_lit_tag(key_idx, key, HostValueTag::Float(canonical_f64(v)))
                            .is_ok(),
                        WorldSetKind::SetGlobal => self
                            .host
                            .set_global_lit_tag(key_idx, key, HostValueTag::Float(canonical_f64(v)))
                            .is_ok(),
                        WorldSetKind::GameAdd => self
                            .exec_world_set_val(
                                WorldSetKind::GameAdd,
                                key_idx,
                                VmValue::Float(v),
                                Default::default(),
                            )
                            .is_ok(),
                    };
                    if !ok {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::StoreWorldSetI64 { kind, key_idx, src } => {
                    let v = self.scratch.reg_i64[src as usize];
                    let key = program.str_at(key_idx);
                    let ok = match kind {
                        WorldSetKind::SetVar => self
                            .host
                            .set_var_lit_tag(key_idx, key, HostValueTag::Int(v))
                            .is_ok(),
                        WorldSetKind::SetGlobal => self
                            .host
                            .set_global_lit_tag(key_idx, key, HostValueTag::Int(v))
                            .is_ok(),
                        WorldSetKind::GameAdd => self
                            .exec_world_set_val(
                                WorldSetKind::GameAdd,
                                key_idx,
                                VmValue::Int(v),
                                Default::default(),
                            )
                            .is_ok(),
                    };
                    if !ok {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::StoreWorldSetBool { kind, key_idx, src } => {
                    let v = self.scratch.reg_bool[src as usize];
                    let key = program.str_at(key_idx);
                    let ok = match kind {
                        WorldSetKind::SetVar => self
                            .host
                            .set_var_lit_tag(key_idx, key, HostValueTag::Bool(v))
                            .is_ok(),
                        WorldSetKind::SetGlobal => self
                            .host
                            .set_global_lit_tag(key_idx, key, HostValueTag::Bool(v))
                            .is_ok(),
                        WorldSetKind::GameAdd => false,
                    };
                    if !ok {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::StoreWorldSetAny { kind, key_idx, src } => {
                    let v = self.scratch.reg_any[src as usize];
                    if self
                        .exec_world_set_val(kind, key_idx, v, Default::default())
                        .is_err()
                    {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::StoreWorldSetConstI64 { kind, key_idx, imm } => {
                    let v = i64::from(imm);
                    let key = program.str_at(key_idx);
                    let ok = match kind {
                        WorldSetKind::SetVar => self
                            .host
                            .set_var_lit_tag(key_idx, key, HostValueTag::Int(v))
                            .is_ok(),
                        WorldSetKind::SetGlobal => self
                            .host
                            .set_global_lit_tag(key_idx, key, HostValueTag::Int(v))
                            .is_ok(),
                        WorldSetKind::GameAdd => self
                            .exec_world_set_val(
                                WorldSetKind::GameAdd,
                                key_idx,
                                VmValue::Int(v),
                                Default::default(),
                            )
                            .is_ok(),
                    };
                    if !ok {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::StoreWorldSetConstF64 { kind, key_idx, c } => {
                    let v = floats[c as usize];
                    let key = program.str_at(key_idx);
                    let ok = match kind {
                        WorldSetKind::SetVar => self
                            .host
                            .set_var_lit_tag(key_idx, key, HostValueTag::Float(canonical_f64(v)))
                            .is_ok(),
                        WorldSetKind::SetGlobal => self
                            .host
                            .set_global_lit_tag(key_idx, key, HostValueTag::Float(canonical_f64(v)))
                            .is_ok(),
                        WorldSetKind::GameAdd => self
                            .exec_world_set_val(
                                WorldSetKind::GameAdd,
                                key_idx,
                                VmValue::Float(v),
                                Default::default(),
                            )
                            .is_ok(),
                    };
                    if !ok {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::StoreWorldSetConstBool { kind, key_idx, val } => {
                    let key = program.str_at(key_idx);
                    let ok = match kind {
                        WorldSetKind::SetVar => self
                            .host
                            .set_var_lit_tag(key_idx, key, HostValueTag::Bool(val))
                            .is_ok(),
                        WorldSetKind::SetGlobal => self
                            .host
                            .set_global_lit_tag(key_idx, key, HostValueTag::Bool(val))
                            .is_ok(),
                        WorldSetKind::GameAdd => false,
                    };
                    if !ok {
                        deopt_here!(op_ip);
                    }
                }
                RegOp::JumpIfCooldownNotReady {
                    key_idx,
                    interval,
                    target,
                } => {
                    let cd_name = program.str_at(key_idx);
                    match self
                        .host
                        .cooldown_ready_fast(Some(key_idx), cd_name, u64::from(interval))
                    {
                        Ok(Some(true)) => {}
                        Ok(Some(false)) => ip = target as usize,
                        Ok(None) | Err(_) => deopt_here!(op_ip),
                    }
                }
                RegOp::FindByLabelLit { dst_any, label_idx } => {
                    let label = program.str_at(label_idx);
                    let start = self.scratch.str_arena.len();
                    self.scratch.reg_any[dst_any as usize] = if self
                        .host
                        .copy_entity_by_label(label, &mut self.scratch.str_arena)
                    {
                        self.scratch.finish_arena_str(start)
                    } else {
                        VmValue::Null
                    };
                }
                RegOp::FindNearestLit {
                    dst_any,
                    prefix_idx,
                    radius_c,
                } => {
                    let prefix = program.str_at(prefix_idx);
                    let radius = floats[radius_c as usize];
                    let start = self.scratch.str_arena.len();
                    self.scratch.reg_any[dst_any as usize] = if self.host.copy_nearest_entity(
                        prefix,
                        radius,
                        &mut self.scratch.str_arena,
                    ) {
                        self.scratch.finish_arena_str(start)
                    } else {
                        VmValue::Null
                    };
                }

                // --- Control flow & hybrid bytecode statement fallback ---
                RegOp::Jump(target) => {
                    ip = target as usize;
                }
                RegOp::ReturnNull => {
                    *fuel_remaining = fuel;
                    return Ok(VmValue::Null);
                }
                RegOp::ReturnF64(reg) => {
                    *fuel_remaining = fuel;
                    return Ok(VmValue::Float(self.scratch.reg_f64[reg as usize]));
                }
                RegOp::ReturnI64(reg) => {
                    *fuel_remaining = fuel;
                    return Ok(VmValue::Int(self.scratch.reg_i64[reg as usize]));
                }
                RegOp::ReturnBool(reg) => {
                    *fuel_remaining = fuel;
                    return Ok(VmValue::Bool(self.scratch.reg_bool[reg as usize]));
                }
                RegOp::ReturnAny(reg) => {
                    *fuel_remaining = fuel;
                    return Ok(self.scratch.reg_any[reg as usize]);
                }
                RegOp::ExecBcRange { start_ip, end_ip } => {
                    self.materialize_regs_to_vars(reg_chunk);
                    if let Err(err) = self.run_bytecode_subrange(
                        current_fn,
                        start_ip as usize,
                        end_ip as usize,
                        0,
                        initial_call_depth,
                        &mut fuel,
                    ) {
                        *fuel_remaining = fuel;
                        return Err(err);
                    }
                    if !self.reload_vars_to_regs(reg_chunk) {
                        return self.cold_replay_at_bc_ip(
                            current_fn,
                            reg_chunk,
                            end_ip,
                            initial_call_depth,
                            fuel,
                            fuel_remaining,
                        );
                    }
                }
            }
        }
    }
}
