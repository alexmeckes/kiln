//! Statement and fused compare-and-branch bytecode emission.

use super::builder::{BytecodeEmitter, CallSite, ChunkBuilder, LoopCtx};
use super::opcodes::{BinKind, CmpKind, Op, spans2, spans3, spans4, spans5, spans6, spans8};
use crate::script_vm::compiler::{
    CallTarget, ExprId, FieldKind, IRExpr, IRStmt, MathBuiltin, WorldBuiltin,
};
use crate::script_vm::is_valid_script_name;
use crate::script_vm::parser::{BinOp, Span, UnaryOp};

impl<'a> BytecodeEmitter<'a> {
    pub(super) fn emit_stmts(&mut self, stmts: &[IRStmt], out: &mut ChunkBuilder) {
        for stmt in stmts {
            self.emit_stmt(stmt, out);
        }
    }

    /// Emit a compare-and-branch condition for `if` or `while`, returning the jump op index to patch.
    fn emit_cond_jump(
        &mut self,
        cond: ExprId,
        stmt_span: Span,
        is_while: bool,
        out: &mut ChunkBuilder,
    ) -> u16 {
        match self.ir.exprs[cond.0 as usize] {
            IRExpr::Local {
                slot,
                span: slot_span,
            } if !is_while => out.emit_fused(
                Op::JumpIfSlotFalseFuel(slot, 0),
                slot_span,
                spans2(stmt_span, slot_span),
            ),
            IRExpr::Unary {
                op: UnaryOp::Not,
                expr: inner,
                span: not_span,
            } if !is_while
                && let IRExpr::Local {
                    slot,
                    span: slot_span,
                } = self.ir.exprs[inner.0 as usize] =>
            {
                out.emit_fused(
                    Op::JumpIfSlotTrueFuel(slot, 0),
                    not_span,
                    spans3(stmt_span, not_span, slot_span),
                )
            }
            IRExpr::Call {
                target: CallTarget::World(WorldBuiltin::CooldownReady),
                arg_start,
                arg_len: 2,
                span: call_span,
            } => {
                let start = arg_start as usize;
                let args = &self.ir.call_args[start..start + 2];
                if let (IRExpr::Str(key_str), IRExpr::Int(interval)) = (
                    self.ir.exprs[args[0].0 as usize],
                    self.ir.exprs[args[1].0 as usize],
                ) && let Ok(key_idx) = u16::try_from(key_str)
                    && let Ok(interval_u16) = u16::try_from(interval)
                    && is_valid_script_name(&self.ir.strings[key_idx as usize])
                {
                    return out.emit_fused(
                        Op::JumpIfCooldownNotReady {
                            key_idx,
                            interval: interval_u16,
                            target: 0,
                        },
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                }
                out.emit(Op::Fuel1, stmt_span);
                self.emit_expr(cond, out);
                let cond_span = self.ir.expr_span(cond);
                if is_while {
                    out.emit(Op::JumpIfFalseWhile(0), cond_span)
                } else {
                    out.emit(Op::JumpIfFalse(0), cond_span)
                }
            }
            IRExpr::Binary {
                op,
                left,
                right,
                span: op_span,
            } if CmpKind::from_binop(op).is_some() => {
                let cmp = CmpKind::from_binop(op).unwrap();
                match (
                    self.ir.exprs[left.0 as usize],
                    self.ir.exprs[right.0 as usize],
                ) {
                    (
                        IRExpr::Local {
                            slot,
                            span: slot_span,
                        },
                        IRExpr::Null,
                    ) if matches!(op, BinOp::Ne | BinOp::Eq) => {
                        let jump_op = if matches!(op, BinOp::Ne) {
                            Op::JumpIfSlotNull(slot, 0)
                        } else {
                            Op::JumpIfSlotNotNull(slot, 0)
                        };
                        out.emit_fused(jump_op, op_span, spans3(stmt_span, op_span, slot_span))
                    }
                    (
                        IRExpr::Local {
                            slot,
                            span: slot_span,
                        },
                        IRExpr::Int(i),
                    ) if i16::try_from(i).is_ok() => out.emit_fused(
                        Op::JumpIfNotCmpSlotSmallInt {
                            kind: cmp,
                            slot,
                            imm: i as i16,
                            target: 0,
                        },
                        op_span,
                        spans3(stmt_span, op_span, slot_span),
                    ),
                    (
                        IRExpr::Local {
                            slot,
                            span: slot_span,
                        },
                        IRExpr::Float(f),
                    ) => {
                        let float_idx = self.intern_float(f);
                        out.emit_fused(
                            Op::JumpIfNotCmpSlotFloat {
                                kind: cmp,
                                slot,
                                float_idx,
                                target: 0,
                            },
                            op_span,
                            spans3(stmt_span, op_span, slot_span),
                        )
                    }
                    (
                        IRExpr::Local {
                            slot: lhs,
                            span: lhs_span,
                        },
                        IRExpr::Local {
                            slot: rhs,
                            span: rhs_span,
                        },
                    ) if lhs <= 255 && rhs <= 255 => out.emit_fused(
                        Op::JumpIfNotCmpSlots {
                            kind: cmp,
                            lhs: lhs as u8,
                            rhs: rhs as u8,
                            target: 0,
                        },
                        op_span,
                        spans4(stmt_span, op_span, lhs_span, rhs_span),
                    ),
                    (
                        IRExpr::Binary {
                            op: BinOp::Rem,
                            left: rem_lhs,
                            right: rem_rhs,
                            span: rem_span,
                        },
                        IRExpr::Int(0),
                    ) if matches!(op, BinOp::Eq)
                        && let (
                            IRExpr::Local {
                                slot,
                                span: slot_span,
                            },
                            IRExpr::Int(div),
                        ) = (
                            self.ir.exprs[rem_lhs.0 as usize],
                            self.ir.exprs[rem_rhs.0 as usize],
                        )
                        && div > 0
                        && i16::try_from(div).is_ok() =>
                    {
                        let op_jump = if (div & (div - 1)) == 0 {
                            Op::JumpIfSlotBitMaskNeZero {
                                slot,
                                mask: (div - 1) as i16,
                                target: 0,
                            }
                        } else {
                            Op::JumpIfSlotModNeZero {
                                slot,
                                divisor: div as i16,
                                target: 0,
                            }
                        };
                        out.emit_fused(
                            op_jump,
                            rem_span,
                            spans4(stmt_span, op_span, rem_span, slot_span),
                        )
                    }
                    (
                        IRExpr::Local {
                            slot: lhs,
                            span: lhs_span,
                        },
                        _,
                    ) => {
                        out.emit_fused(
                            Op::FuelN(3),
                            stmt_span,
                            spans3(stmt_span, op_span, lhs_span),
                        );
                        self.emit_expr(right, out);
                        out.emit(
                            Op::JumpIfNotCmpSlotStack {
                                kind: cmp,
                                lhs,
                                target: 0,
                            },
                            op_span,
                        )
                    }
                    (_, IRExpr::Int(i))
                        if matches!(op, BinOp::Eq | BinOp::Ne) && i16::try_from(i).is_ok() =>
                    {
                        out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, op_span));
                        self.emit_expr(left, out);
                        if matches!(op, BinOp::Eq) {
                            out.emit(Op::JumpIfNeSmallInt(i as i16, 0), op_span)
                        } else {
                            out.emit(Op::JumpIfEqSmallInt(i as i16, 0), op_span)
                        }
                    }
                    _ => {
                        out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, op_span));
                        self.emit_expr(left, out);
                        self.emit_expr(right, out);
                        out.emit(Op::JumpIfNotCmp(cmp, 0), op_span)
                    }
                }
            }
            _ => {
                out.emit(Op::Fuel1, stmt_span);
                self.emit_expr(cond, out);
                let cond_span = self.ir.expr_span(cond);
                if is_while {
                    out.emit(Op::JumpIfFalseWhile(0), cond_span)
                } else {
                    out.emit(Op::JumpIfFalse(0), cond_span)
                }
            }
        }
    }

    fn emit_stmt(&mut self, stmt: &IRStmt, out: &mut ChunkBuilder) {
        match stmt {
            IRStmt::Let { slot, value, span } | IRStmt::Assign { slot, value, span } => {
                let dst = *slot;
                let stmt_span = *span;
                match self.ir.exprs[value.0 as usize] {
                    IRExpr::Null => {
                        out.emit(Op::StoreNullFuel(dst), stmt_span);
                    }
                    IRExpr::Bool(b) => {
                        out.emit(Op::StoreBoolFuel(dst, b), stmt_span);
                    }
                    IRExpr::Int(i) => {
                        let idx = self.intern_int(i);
                        out.emit(Op::StoreIntFuel(dst, idx), stmt_span);
                    }
                    IRExpr::Float(f) => {
                        let idx = self.intern_float(f);
                        out.emit(Op::StoreFloatFuel(dst, idx), stmt_span);
                    }
                    IRExpr::Str(str_idx) => {
                        let s = u16::try_from(str_idx).expect("string pool overflow");
                        out.emit(Op::StoreLitStrFuel(dst, s), stmt_span);
                    }
                    IRExpr::Local {
                        slot: src,
                        span: src_span,
                    } => {
                        out.emit_fused(
                            Op::StoreCopySlotFuel(dst, src),
                            stmt_span,
                            spans2(stmt_span, src_span),
                        );
                    }
                    IRExpr::Field {
                        target,
                        field,
                        span: field_span,
                    } if let IRExpr::Local {
                        slot: src,
                        span: src_span,
                    } = self.ir.exprs[target.0 as usize]
                        && let Some(axis) = match field {
                            FieldKind::X => Some(0),
                            FieldKind::Y => Some(1),
                            FieldKind::Z => Some(2),
                            FieldKind::Unknown(_) => None,
                        } =>
                    {
                        out.emit_fused(
                            Op::StoreFieldSlot {
                                axis,
                                dst,
                                slot: src,
                            },
                            field_span,
                            spans3(stmt_span, field_span, src_span),
                        );
                    }
                    IRExpr::Call {
                        target,
                        arg_start,
                        arg_len,
                        span: call_span,
                    } if self.try_emit_store_call(
                        dst,
                        stmt_span,
                        CallSite {
                            target,
                            arg_start,
                            arg_len,
                            span: call_span,
                        },
                        out,
                    ) => {}
                    IRExpr::Binary {
                        op,
                        left,
                        right,
                        span: op_span,
                    } if BinKind::from_binop(op).is_some() => {
                        let kind = BinKind::from_binop(op).unwrap();
                        match (
                            self.ir.exprs[left.0 as usize],
                            self.ir.exprs[right.0 as usize],
                        ) {
                            (
                                IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                IRExpr::Int(i),
                            ) if a == dst
                                && matches!(op, BinOp::Add | BinOp::Sub)
                                && i16::try_from(i).is_ok() =>
                            {
                                let inc_op = if matches!(op, BinOp::Add) {
                                    Op::IncSlot(dst, i as i16)
                                } else {
                                    Op::DecSlot(dst, i as i16)
                                };
                                out.emit_fused(inc_op, op_span, spans3(stmt_span, op_span, a_span));
                            }
                            (
                                IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                IRExpr::Local {
                                    slot: b,
                                    span: b_span,
                                },
                            ) => {
                                out.emit_fused(
                                    Op::StoreBinSlots {
                                        kind,
                                        dst,
                                        lhs: a,
                                        rhs: b,
                                    },
                                    op_span,
                                    spans4(stmt_span, op_span, a_span, b_span),
                                );
                            }
                            (
                                IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                IRExpr::Float(f),
                            ) => {
                                let float_idx = self.intern_float(f);
                                out.emit_fused(
                                    Op::StoreBinSlotFloat {
                                        kind,
                                        dst,
                                        slot: a,
                                        float_idx,
                                    },
                                    op_span,
                                    spans3(stmt_span, op_span, a_span),
                                );
                            }
                            (
                                IRExpr::Float(f),
                                IRExpr::Local {
                                    slot: b,
                                    span: b_span,
                                },
                            ) => {
                                let float_idx = self.intern_float(f);
                                out.emit_fused(
                                    Op::StoreBinFloatSlot {
                                        kind,
                                        dst,
                                        float_idx,
                                        slot: b,
                                    },
                                    op_span,
                                    spans3(stmt_span, op_span, b_span),
                                );
                            }
                            (
                                IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                IRExpr::Int(i),
                            ) if i16::try_from(i).is_ok() => {
                                out.emit_fused(
                                    Op::StoreBinSlotSmallInt {
                                        kind,
                                        dst,
                                        slot: a,
                                        imm: i as i16,
                                    },
                                    op_span,
                                    spans3(stmt_span, op_span, a_span),
                                );
                            }
                            (
                                IRExpr::Int(i),
                                IRExpr::Local {
                                    slot: b,
                                    span: b_span,
                                },
                            ) if i16::try_from(i).is_ok() => {
                                out.emit_fused(
                                    Op::StoreBinSmallIntSlot {
                                        kind,
                                        dst,
                                        imm: i as i16,
                                        slot: b,
                                    },
                                    op_span,
                                    spans3(stmt_span, op_span, b_span),
                                );
                            }
                            (
                                IRExpr::Local {
                                    slot: acc,
                                    span: acc_span,
                                },
                                IRExpr::Binary {
                                    op: BinOp::Mul,
                                    left: mul_l,
                                    right: mul_r,
                                    span: mul_span,
                                },
                            ) if matches!(op, BinOp::Add | BinOp::Sub)
                                && dst <= 255
                                && acc <= 255
                                && let (
                                    IRExpr::Local {
                                        slot: m_slot,
                                        span: m_span,
                                    },
                                    IRExpr::Float(f),
                                ) = (
                                    self.ir.exprs[mul_l.0 as usize],
                                    self.ir.exprs[mul_r.0 as usize],
                                )
                                && m_slot <= 255 =>
                            {
                                let float_idx = self.intern_float(f);
                                let fma_op = if matches!(op, BinOp::Add) {
                                    Op::AddMulSlotFloatTo {
                                        dst: dst as u8,
                                        acc: acc as u8,
                                        mul_slot: m_slot as u8,
                                        float_idx,
                                    }
                                } else {
                                    Op::SubMulSlotFloatTo {
                                        dst: dst as u8,
                                        acc: acc as u8,
                                        mul_slot: m_slot as u8,
                                        float_idx,
                                    }
                                };
                                out.emit_fused(
                                    fma_op,
                                    op_span,
                                    spans5(stmt_span, op_span, acc_span, mul_span, m_span),
                                );
                            }
                            (
                                IRExpr::Local {
                                    slot: acc,
                                    span: acc_span,
                                },
                                IRExpr::Binary {
                                    op: BinOp::Mul,
                                    left: mul_l,
                                    right: mul_r,
                                    span: mul_span,
                                },
                            ) if matches!(op, BinOp::Add | BinOp::Sub)
                                && dst <= 255
                                && acc <= 255
                                && let (
                                    IRExpr::Local {
                                        slot: ml_slot,
                                        span: ml_span,
                                    },
                                    IRExpr::Local {
                                        slot: mr_slot,
                                        span: mr_span,
                                    },
                                ) = (
                                    self.ir.exprs[mul_l.0 as usize],
                                    self.ir.exprs[mul_r.0 as usize],
                                )
                                && ml_slot <= 255
                                && mr_slot <= 255 =>
                            {
                                let fma_op = if matches!(op, BinOp::Add) {
                                    Op::AddMulSlotsTo {
                                        dst: dst as u8,
                                        acc: acc as u8,
                                        mul_lhs: ml_slot as u8,
                                        mul_rhs: mr_slot as u8,
                                    }
                                } else {
                                    Op::SubMulSlotsTo {
                                        dst: dst as u8,
                                        acc: acc as u8,
                                        mul_lhs: ml_slot as u8,
                                        mul_rhs: mr_slot as u8,
                                    }
                                };
                                out.emit_fused(
                                    fma_op,
                                    op_span,
                                    spans6(
                                        stmt_span, op_span, acc_span, mul_span, ml_span, mr_span,
                                    ),
                                );
                            }
                            (
                                IRExpr::Binary {
                                    op: BinOp::Mul,
                                    left: l1,
                                    right: r1,
                                    span: m1_span,
                                },
                                IRExpr::Binary {
                                    op: BinOp::Mul,
                                    left: l2,
                                    right: r2,
                                    span: m2_span,
                                },
                            ) if matches!(op, BinOp::Add)
                                && dst <= 255
                                && let (
                                    IRExpr::Local {
                                        slot: x1,
                                        span: sx1,
                                    },
                                    IRExpr::Local {
                                        slot: x2,
                                        span: sx2,
                                    },
                                    IRExpr::Local {
                                        slot: y1,
                                        span: sy1,
                                    },
                                    IRExpr::Local {
                                        slot: y2,
                                        span: sy2,
                                    },
                                ) = (
                                    self.ir.exprs[l1.0 as usize],
                                    self.ir.exprs[r1.0 as usize],
                                    self.ir.exprs[l2.0 as usize],
                                    self.ir.exprs[r2.0 as usize],
                                )
                                && x1 == x2
                                && y1 == y2
                                && x1 <= 255
                                && y1 <= 255 =>
                            {
                                out.emit_fused(
                                    Op::SumSqSlotsTo {
                                        dst: dst as u8,
                                        x: x1 as u8,
                                        y: y1 as u8,
                                    },
                                    op_span,
                                    spans8([
                                        stmt_span, op_span, m1_span, sx1, sx2, m2_span, sy1, sy2,
                                    ]),
                                );
                            }
                            (
                                IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                _,
                            ) if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                                out.emit_fused(
                                    Op::FuelN(3),
                                    stmt_span,
                                    spans3(stmt_span, op_span, a_span),
                                );
                                self.emit_expr(right, out);
                                let store_op = match op {
                                    BinOp::Add => Op::AddSlotStackTo { dst, lhs: a },
                                    BinOp::Sub => Op::SubSlotStackTo { dst, lhs: a },
                                    BinOp::Mul => Op::MulSlotStackTo { dst, lhs: a },
                                    _ => unreachable!(),
                                };
                                out.emit(store_op, op_span);
                            }
                            _ if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                                out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, op_span));
                                self.emit_expr(left, out);
                                self.emit_expr(right, out);
                                let store_op = match op {
                                    BinOp::Add => Op::AddStoreSlot(dst),
                                    BinOp::Sub => Op::SubStoreSlot(dst),
                                    BinOp::Mul => Op::MulStoreSlot(dst),
                                    _ => unreachable!(),
                                };
                                out.emit(store_op, op_span);
                            }
                            _ => {
                                out.emit(Op::Fuel1, stmt_span);
                                self.emit_expr(*value, out);
                                out.emit(Op::StoreSlot(dst), stmt_span);
                            }
                        }
                    }
                    _ => {
                        out.emit(Op::Fuel1, stmt_span);
                        self.emit_expr(*value, out);
                        out.emit(Op::StoreSlot(dst), stmt_span);
                    }
                }
            }
            IRStmt::AssignUnknown {
                name_str,
                value,
                span,
            } => {
                out.emit(Op::Fuel1, *span);
                self.emit_expr(*value, out);
                let s = u16::try_from(*name_str).expect("string pool overflow");
                out.emit(Op::AssignUnknown(s), *span);
            }
            IRStmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                let stmt_span = *span;
                let jump_else = self.emit_cond_jump(*cond, stmt_span, false, out);
                self.emit_stmts(then_branch, out);
                if let Some(else_stmts) = else_branch {
                    let jump_end = out.emit(Op::Jump(0), stmt_span);
                    let else_ip = out.label();
                    out.patch_jump(jump_else, else_ip);
                    self.emit_stmts(else_stmts, out);
                    let end_ip = out.label();
                    out.patch_jump(jump_end, end_ip);
                } else {
                    let end_ip = out.label();
                    out.patch_jump(jump_else, end_ip);
                }
            }
            IRStmt::While { cond, body, span } => {
                out.emit(Op::Fuel1, *span);
                let loop_start = out.label();
                let jump_end = self.emit_cond_jump(*cond, *span, true, out);
                out.loops.push(LoopCtx {
                    is_for: false,
                    continue_target: Some(loop_start),
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });
                self.emit_stmts(body, out);
                out.emit(Op::Jump(loop_start), *span);
                let loop_end = out.label();
                out.patch_jump(jump_end, loop_end);
                let ctx = out.loops.pop().unwrap();
                for brk in ctx.break_patches {
                    out.patch_jump(brk, loop_end);
                }
            }
            IRStmt::ForRange {
                slot,
                start,
                end,
                inclusive,
                body,
                span,
            } => {
                if let (IRExpr::Int(s), IRExpr::Int(e)) = (
                    self.ir.exprs[start.0 as usize],
                    self.ir.exprs[end.0 as usize],
                ) && let (Ok(s16), Ok(e16)) = (i16::try_from(s), i16::try_from(e))
                {
                    out.emit(
                        Op::ForInitConst {
                            start: s16,
                            end: e16,
                            inclusive: *inclusive,
                        },
                        *span,
                    );
                } else {
                    out.emit(Op::Fuel1, *span);
                    self.emit_expr(*start, out);
                    self.emit_expr(*end, out);
                    out.emit(Op::CheckForStart, self.ir.expr_span(*start));
                    out.emit(Op::ForInit(*inclusive), self.ir.expr_span(*end));
                }

                let check_ip = out.emit(
                    Op::ForCheck {
                        slot: *slot,
                        end_jump: 0,
                    },
                    *span,
                );
                let body_start = out.label();
                out.loops.push(LoopCtx {
                    is_for: true,
                    continue_target: None,
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });
                self.emit_stmts(body, out);
                let step_label = out.label();
                out.emit(
                    Op::ForStep {
                        slot: *slot,
                        body_start,
                        check_ip,
                    },
                    *span,
                );
                let loop_end = out.label();
                out.patch_jump(check_ip, loop_end);
                let ctx = out.loops.pop().unwrap();
                for cont in ctx.continue_patches {
                    out.patch_jump(cont, step_label);
                }
                for brk in ctx.break_patches {
                    out.patch_jump(brk, loop_end);
                }
            }
            IRStmt::Break(span) => {
                out.emit(Op::Fuel1, *span);
                if let Some(ctx) = out.loops.last_mut() {
                    let is_for = ctx.is_for;
                    if is_for {
                        out.emit(Op::ForPop, *span);
                    }
                    let j = out.emit(Op::Jump(0), *span);
                    out.loops.last_mut().unwrap().break_patches.push(j);
                } else {
                    out.emit(Op::BreakOutsideLoop, *span);
                }
            }
            IRStmt::Continue(span) => {
                out.emit(Op::Fuel1, *span);
                if let Some(ctx) = out.loops.last() {
                    if let Some(target) = ctx.continue_target {
                        out.emit(Op::Jump(target), *span);
                    } else {
                        let j = out.emit(Op::Jump(0), *span);
                        out.loops.last_mut().unwrap().continue_patches.push(j);
                    }
                } else {
                    out.emit(Op::ContinueOutsideLoop, *span);
                }
            }
            IRStmt::Return(expr, span) => match expr {
                Some(e) => match self.ir.exprs[e.0 as usize] {
                    IRExpr::Local {
                        slot,
                        span: slot_span,
                    } => {
                        out.emit_fused(Op::ReturnSlotFuel(slot), *span, spans2(*span, slot_span));
                    }
                    IRExpr::Call {
                        target: CallTarget::Math(MathBuiltin::Vec2),
                        arg_start,
                        arg_len: 2,
                        span: call_span,
                    } if let (
                        IRExpr::Local {
                            slot: sx,
                            span: spx,
                        },
                        IRExpr::Local {
                            slot: sy,
                            span: spy,
                        },
                    ) = (
                        self.ir.exprs[self.ir.call_args[arg_start as usize].0 as usize],
                        self.ir.exprs[self.ir.call_args[arg_start as usize + 1].0 as usize],
                    ) =>
                    {
                        out.emit_fused(
                            Op::ReturnVec2Slots(sx, sy),
                            call_span,
                            spans4(*span, call_span, spx, spy),
                        );
                    }
                    _ => {
                        out.emit(Op::Fuel1, *span);
                        self.emit_expr(*e, out);
                        out.emit(Op::Return, *span);
                    }
                },
                None => {
                    out.emit(Op::Fuel1, *span);
                    out.emit(Op::ReturnNull, *span);
                }
            },
            IRStmt::Expr(expr, span) => {
                if let IRExpr::Call {
                    target,
                    arg_start,
                    arg_len,
                    span: call_span,
                } = self.ir.exprs[expr.0 as usize]
                    && self
                        .try_emit_expr_stmt_call(*span, target, arg_start, arg_len, call_span, out)
                {
                    return;
                }
                out.emit(Op::Fuel1, *span);
                self.emit_expr(*expr, out);
                out.emit(Op::Pop, *span);
            }
        }
    }
}
