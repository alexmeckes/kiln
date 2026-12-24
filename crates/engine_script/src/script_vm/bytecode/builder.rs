//! Chunk builder (with peephole fuel coalescing and jump patching) and emitter state
//! for the bytecode compiler.

use super::opcodes::{FusedFuelSpans, Op, spans2};
use crate::script_vm::compiler::{
    CallTarget, CompiledProgram, EntityBuiltin, ExprId, IRExpr, MathBuiltin,
};
use crate::script_vm::parser::Span;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct CallSite {
    pub(super) target: CallTarget,
    pub(super) arg_start: u32,
    pub(super) arg_len: u16,
    pub(super) span: Span,
}

pub(super) struct LoopCtx {
    pub(super) is_for: bool,
    pub(super) continue_target: Option<u16>,
    pub(super) continue_patches: Vec<u16>,
    pub(super) break_patches: Vec<u16>,
}

pub(super) struct BytecodeEmitter<'a> {
    pub(super) ir: &'a CompiledProgram,
    pub(super) ints: Vec<i64>,
    pub(super) int_map: HashMap<i64, u16>,
    pub(super) floats: Vec<f64>,
    pub(super) float_map: HashMap<u64, u16>,
}

pub(super) struct ChunkBuilder {
    pub(super) ops: Vec<Op>,
    pub(super) spans: Vec<Span>,
    pub(super) fused_spans: Vec<FusedFuelSpans>,
    pub(super) loops: Vec<LoopCtx>,
    /// Highest ip targeted by a jump/label; prevents peephole fuel coalescing across CFG merges.
    pub(super) last_label_ip: u16,
}

impl ChunkBuilder {
    pub(super) fn new() -> Self {
        Self {
            ops: Vec::new(),
            spans: Vec::new(),
            fused_spans: Vec::new(),
            loops: Vec::new(),
            last_label_ip: 0,
        }
    }

    #[inline]
    pub(super) fn ip(&self) -> u16 {
        u16::try_from(self.ops.len()).expect("script bytecode chunk exceeds 65535 ops")
    }

    #[inline]
    pub(super) fn label(&mut self) -> u16 {
        let cur = self.ip();
        if cur > self.last_label_ip {
            self.last_label_ip = cur;
        }
        cur
    }

    #[inline]
    pub(super) fn emit(&mut self, op: Op, span: Span) -> u16 {
        // Peephole-coalesce consecutive `Fuel1` / `FuelN` checkpoints and `IncSlot`/`DecSlot` + `Jump`
        // when no jump lands between them.
        if !self.ops.is_empty() && self.ip() > self.last_label_ip {
            let last_idx = self.ops.len() - 1;
            if matches!(op, Op::Fuel1) {
                match self.ops[last_idx] {
                    Op::Fuel1 => {
                        let prev_span = self.spans[last_idx];
                        self.ops[last_idx] = Op::FuelN(2);
                        self.fused_spans.push(FusedFuelSpans {
                            op_ip: last_idx as u16,
                            spans: spans2(prev_span, span),
                        });
                        return last_idx as u16;
                    }
                    Op::FuelN(n) if n < 8 => {
                        self.ops[last_idx] = Op::FuelN(n + 1);
                        if let Some(entry) = self.fused_spans.last_mut()
                            && entry.op_ip == last_idx as u16
                        {
                            entry.spans[n as usize] = span;
                        }
                        return last_idx as u16;
                    }
                    _ => {}
                }
            } else if let Op::Jump(target) = op {
                match self.ops[last_idx] {
                    Op::IncSlot(slot, imm) => {
                        self.ops[last_idx] = Op::IncSlotJump { slot, imm, target };
                        return last_idx as u16;
                    }
                    Op::DecSlot(slot, imm) => {
                        self.ops[last_idx] = Op::DecSlotJump { slot, imm, target };
                        return last_idx as u16;
                    }
                    _ => {}
                }
            }
        }
        let idx = self.ip();
        self.ops.push(op);
        self.spans.push(span);
        idx
    }

    #[inline]
    pub(super) fn emit_fused(&mut self, op: Op, err_span: Span, fuel_spans: [Span; 8]) -> u16 {
        let idx = self.ip();
        self.ops.push(op);
        self.spans.push(err_span);
        self.fused_spans.push(FusedFuelSpans {
            op_ip: idx,
            spans: fuel_spans,
        });
        idx
    }

    pub(super) fn patch_jump(&mut self, op_idx: u16, target: u16) {
        if target > self.last_label_ip {
            self.last_label_ip = target;
        }
        match &mut self.ops[op_idx as usize] {
            Op::Jump(dst)
            | Op::JumpIfFalse(dst)
            | Op::JumpIfFalseWhile(dst)
            | Op::JumpIfSlotFalseFuel(_, dst)
            | Op::JumpIfSlotTrueFuel(_, dst)
            | Op::JumpIfSlotNull(_, dst)
            | Op::JumpIfSlotNotNull(_, dst)
            | Op::JumpIfNotCmp(_, dst)
            | Op::JumpIfNeSmallInt(_, dst)
            | Op::JumpIfEqSmallInt(_, dst)
            | Op::AndShortCircuit(dst)
            | Op::OrShortCircuit(dst) => *dst = target,
            Op::JumpIfNotCmpSlotSmallInt { target: dst, .. }
            | Op::JumpIfNotCmpSlotFloat { target: dst, .. }
            | Op::JumpIfNotCmpSlots { target: dst, .. }
            | Op::JumpIfSlotModNeZero { target: dst, .. }
            | Op::JumpIfSlotBitMaskNeZero { target: dst, .. }
            | Op::JumpIfNotCmpSlotStack { target: dst, .. }
            | Op::JumpIfCooldownNotReady { target: dst, .. }
            | Op::IncSlotJump { target: dst, .. }
            | Op::DecSlotJump { target: dst, .. } => *dst = target,
            Op::ForCheck { end_jump, .. } => *end_jump = target,
            other => panic!("cannot patch non-jump op {other:?}"),
        }
    }
}

#[inline]
pub(super) fn is_fast_entity0(b: EntityBuiltin) -> bool {
    matches!(
        b,
        EntityBuiltin::Tick
            | EntityBuiltin::Dt
            | EntityBuiltin::GetPos
            | EntityBuiltin::GetPosX
            | EntityBuiltin::GetPosY
            | EntityBuiltin::GetPosZ
            | EntityBuiltin::EntityId
            | EntityBuiltin::EntityCount
            | EntityBuiltin::GetRotation
            | EntityBuiltin::GetScale
            | EntityBuiltin::DespawnSelf
    )
}

#[inline]
pub(super) fn is_fast_math1(b: MathBuiltin) -> bool {
    matches!(
        b,
        MathBuiltin::Sin
            | MathBuiltin::Cos
            | MathBuiltin::Tan
            | MathBuiltin::Sqrt
            | MathBuiltin::Abs
            | MathBuiltin::Floor
            | MathBuiltin::Ceil
            | MathBuiltin::Round
            | MathBuiltin::EaseIn
            | MathBuiltin::EaseOut
            | MathBuiltin::EaseInOut
            | MathBuiltin::Sign
            | MathBuiltin::Fract
            | MathBuiltin::DegToRad
            | MathBuiltin::RadToDeg
    )
}

impl<'a> BytecodeEmitter<'a> {
    pub(super) fn new(ir: &'a CompiledProgram) -> Self {
        Self {
            ir,
            ints: Vec::new(),
            int_map: HashMap::new(),
            floats: Vec::new(),
            float_map: HashMap::new(),
        }
    }

    pub(super) fn intern_int(&mut self, v: i64) -> u16 {
        if let Some(&idx) = self.int_map.get(&v) {
            return idx;
        }
        let idx = u16::try_from(self.ints.len()).expect("too many int constants");
        self.ints.push(v);
        self.int_map.insert(v, idx);
        idx
    }

    pub(super) fn intern_float(&mut self, v: f64) -> u16 {
        let bits = v.to_bits();
        if let Some(&idx) = self.float_map.get(&bits) {
            return idx;
        }
        let idx = u16::try_from(self.floats.len()).expect("too many float constants");
        self.floats.push(v);
        self.float_map.insert(bits, idx);
        idx
    }

    #[inline]
    pub(super) fn is_zero_fuel_literal(&self, expr_id: ExprId) -> bool {
        matches!(
            self.ir.exprs[expr_id.0 as usize],
            IRExpr::Null | IRExpr::Bool(_) | IRExpr::Int(_) | IRExpr::Float(_) | IRExpr::Str(_)
        )
    }
}
