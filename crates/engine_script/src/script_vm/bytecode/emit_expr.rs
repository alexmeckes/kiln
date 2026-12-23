//! Expression and fused call-site super-instruction bytecode emission.

use super::builder::{BytecodeEmitter, CallSite, ChunkBuilder, is_fast_entity0, is_fast_math1};
use super::opcodes::{BinKind, Op, WorldGetKind, WorldSetKind, spans2, spans3, spans4, spans5};
use crate::script_vm::compiler::{
    CallTarget, EntityBuiltin, ExprId, FieldKind, IRExpr, WorldBuiltin,
};
use crate::script_vm::parser::{BinOp, Span, UnaryOp};

impl<'a> BytecodeEmitter<'a> {
    /// Try to emit a direct-to-slot super-instruction for `let dst = call(...);` / `dst = call(...);`.
    pub(super) fn try_emit_store_call(
        &mut self,
        dst: u16,
        stmt_span: Span,
        call: CallSite,
        out: &mut ChunkBuilder,
    ) -> bool {
        let CallSite {
            target,
            arg_start,
            arg_len,
            span: call_span,
        } = call;
        let start = arg_start as usize;
        let len = arg_len as usize;
        let args = &self.ir.call_args[start..start + len];

        match target {
            CallTarget::UserFn(fn_idx) => {
                let expected = self.ir.functions[fn_idx as usize].param_count as usize;
                if len != expected {
                    return false;
                }
                if len == 2
                    && fn_idx <= 255
                    && dst <= 255
                    && let (
                        IRExpr::Local { slot: a0, span: s0 },
                        IRExpr::Local { slot: a1, span: s1 },
                    ) = (
                        self.ir.exprs[args[0].0 as usize],
                        self.ir.exprs[args[1].0 as usize],
                    )
                    && a0 <= 255
                    && a1 <= 255
                {
                    out.emit_fused(
                        Op::CallUserFn2SlotsTo {
                            fn_idx: fn_idx as u8,
                            dst: dst as u8,
                            arg0: a0 as u8,
                            arg1: a1 as u8,
                        },
                        call_span,
                        spans4(stmt_span, call_span, s0, s1),
                    );
                    return true;
                }
                if len == 3
                    && fn_idx <= 255
                    && dst <= 255
                    && let (
                        IRExpr::Local { slot: a0, span: s0 },
                        IRExpr::Local { slot: a1, span: s1 },
                        IRExpr::Local { slot: a2, span: s2 },
                    ) = (
                        self.ir.exprs[args[0].0 as usize],
                        self.ir.exprs[args[1].0 as usize],
                        self.ir.exprs[args[2].0 as usize],
                    )
                    && a0 <= 255
                    && a1 <= 255
                    && a2 <= 255
                {
                    out.emit_fused(
                        Op::CallUserFn3SlotsTo {
                            fn_idx: fn_idx as u8,
                            dst: dst as u8,
                            arg0: a0 as u8,
                            arg1: a1 as u8,
                            arg2: a2 as u8,
                        },
                        call_span,
                        spans5(stmt_span, call_span, s0, s1, s2),
                    );
                    return true;
                }
                let all_lit = args.iter().all(|&a| self.is_zero_fuel_literal(a));
                let argc = u8::try_from(len).expect("call argument count exceeds 255");
                if all_lit {
                    for &arg in args {
                        self.emit_expr(arg, out);
                    }
                    out.emit_fused(
                        Op::CallUserFnToFuel { fn_idx, argc, dst },
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                } else {
                    out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, call_span));
                    for &arg in args {
                        self.emit_expr(arg, out);
                    }
                    out.emit(Op::CallUserFnTo { fn_idx, argc, dst }, call_span);
                }
                true
            }
            CallTarget::Math(mb) if len == 1 && is_fast_math1(mb) => {
                if let IRExpr::Local {
                    slot: src,
                    span: src_span,
                } = self.ir.exprs[args[0].0 as usize]
                {
                    out.emit_fused(
                        Op::StoreMath1Slot {
                            builtin: mb,
                            dst,
                            slot: src,
                        },
                        call_span,
                        spans3(stmt_span, call_span, src_span),
                    );
                    return true;
                }
                false
            }
            CallTarget::Entity(eb) if len == 0 && is_fast_entity0(eb) => {
                out.emit_fused(
                    Op::StoreEntity0Fuel(eb, dst),
                    call_span,
                    spans2(stmt_span, call_span),
                );
                true
            }
            CallTarget::Entity(EntityBuiltin::FindEntityByLabel) if len == 1 => {
                if let IRExpr::Str(label_str) = self.ir.exprs[args[0].0 as usize]
                    && let Ok(label_idx) = u16::try_from(label_str)
                {
                    out.emit_fused(
                        Op::StoreFindByLabelLit { dst, label_idx },
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                    return true;
                }
                false
            }
            CallTarget::Entity(EntityBuiltin::FindNearestEntity) if len == 2 && dst <= 255 => {
                if let (IRExpr::Str(prefix_str), IRExpr::Float(radius)) = (
                    self.ir.exprs[args[0].0 as usize],
                    self.ir.exprs[args[1].0 as usize],
                ) && radius.is_finite()
                    && radius >= 0.0
                    && let Ok(prefix_idx) = u16::try_from(prefix_str)
                {
                    let radius_idx = self.intern_float(radius);
                    out.emit_fused(
                        Op::StoreFindNearestLit {
                            dst: dst as u8,
                            prefix_idx,
                            radius_idx,
                        },
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                    return true;
                }
                false
            }
            CallTarget::World(WorldBuiltin::GetInputAxis | WorldBuiltin::InputAxis)
                if len == 2 && dst <= 255 =>
            {
                if let (IRExpr::Str(neg_s), IRExpr::Str(pos_s)) = (
                    self.ir.exprs[args[0].0 as usize],
                    self.ir.exprs[args[1].0 as usize],
                ) && let (Ok(neg_str), Ok(pos_str)) =
                    (u16::try_from(neg_s), u16::try_from(pos_s))
                {
                    out.emit_fused(
                        Op::StoreInputAxisLit {
                            dst: dst as u8,
                            neg_str,
                            pos_str,
                        },
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                    return true;
                }
                false
            }
            CallTarget::World(wb)
                if dst <= 255
                    && len == 2
                    && let Some(kind) = WorldGetKind::from_world(wb)
                    && let IRExpr::Str(key_str) = self.ir.exprs[args[0].0 as usize]
                    && let Ok(key_idx) = u16::try_from(key_str) =>
            {
                let dst8 = dst as u8;
                match self.ir.exprs[args[1].0 as usize] {
                    IRExpr::Int(i) if i16::try_from(i).is_ok() => {
                        out.emit_fused(
                            Op::StoreWorldGetLitSmallInt {
                                kind,
                                dst: dst8,
                                key_idx,
                                imm: i as i16,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    IRExpr::Float(f) => {
                        let float_idx = self.intern_float(f);
                        out.emit_fused(
                            Op::StoreWorldGetLitFloat {
                                kind,
                                dst: dst8,
                                key_idx,
                                float_idx,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    IRExpr::Bool(def) => {
                        out.emit_fused(
                            Op::StoreWorldGetLitBool {
                                kind,
                                dst: dst8,
                                key_idx,
                                def,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    IRExpr::Str(def_s) if u16::try_from(def_s).is_ok() => {
                        out.emit_fused(
                            Op::StoreWorldGetLitStr {
                                kind,
                                dst: dst8,
                                key_idx,
                                def_str: def_s as u16,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    IRExpr::Null => {
                        out.emit_fused(
                            Op::StoreWorldGetLitNull {
                                kind,
                                dst: dst8,
                                key_idx,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Try to emit a statement-position call super-instruction that avoids dummy result push + `Pop`.
    pub(super) fn try_emit_expr_stmt_call(
        &mut self,
        stmt_span: Span,
        target: CallTarget,
        arg_start: u32,
        arg_len: u16,
        call_span: Span,
        out: &mut ChunkBuilder,
    ) -> bool {
        let start = arg_start as usize;
        let len = arg_len as usize;
        let args = &self.ir.call_args[start..start + len];

        match target {
            CallTarget::World(wb)
                if len == 2
                    && let Some(kind) = WorldSetKind::from_world(wb)
                    && let IRExpr::Str(key_str) = self.ir.exprs[args[0].0 as usize]
                    && let Ok(key_idx) = u16::try_from(key_str) =>
            {
                match self.ir.exprs[args[1].0 as usize] {
                    IRExpr::Local {
                        slot,
                        span: slot_span,
                    } => {
                        out.emit_fused(
                            Op::WorldSetLitSlot {
                                kind,
                                key_idx,
                                slot,
                            },
                            call_span,
                            spans3(stmt_span, call_span, slot_span),
                        );
                        true
                    }
                    IRExpr::Int(i) if i16::try_from(i).is_ok() => {
                        out.emit_fused(
                            Op::WorldSetLitSmallInt {
                                kind,
                                key_idx,
                                imm: i as i16,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    IRExpr::Float(f) => {
                        let float_idx = self.intern_float(f);
                        out.emit_fused(
                            Op::WorldSetLitFloat {
                                kind,
                                key_idx,
                                float_idx,
                            },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    IRExpr::Bool(val) => {
                        out.emit_fused(
                            Op::WorldSetLitBool { kind, key_idx, val },
                            call_span,
                            spans2(stmt_span, call_span),
                        );
                        true
                    }
                    _ => {
                        out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, call_span));
                        self.emit_expr(args[1], out);
                        out.emit(Op::WorldSetLitPop(kind, key_idx), call_span);
                        true
                    }
                }
            }
            CallTarget::Entity(eb) => {
                let all_lit = args.iter().all(|&a| self.is_zero_fuel_literal(a));
                let argc = u8::try_from(len).expect("call argument count exceeds 255");
                if all_lit {
                    for &arg in args {
                        self.emit_expr(arg, out);
                    }
                    out.emit_fused(
                        Op::CallEntityPopFuel(eb, argc),
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                } else {
                    out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, call_span));
                    for &arg in args {
                        self.emit_expr(arg, out);
                    }
                    out.emit(Op::CallEntityPop(eb, argc), call_span);
                }
                true
            }
            CallTarget::World(wb) => {
                let all_lit = args.iter().all(|&a| self.is_zero_fuel_literal(a));
                let argc = u8::try_from(len).expect("call argument count exceeds 255");
                if all_lit {
                    for &arg in args {
                        self.emit_expr(arg, out);
                    }
                    out.emit_fused(
                        Op::CallWorldPopFuel(wb, argc),
                        call_span,
                        spans2(stmt_span, call_span),
                    );
                } else {
                    out.emit_fused(Op::FuelN(2), stmt_span, spans2(stmt_span, call_span));
                    for &arg in args {
                        self.emit_expr(arg, out);
                    }
                    out.emit(Op::CallWorldPop(wb, argc), call_span);
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn emit_expr(&mut self, expr_id: ExprId, out: &mut ChunkBuilder) {
        let span = self.ir.expr_span(expr_id);
        match self.ir.exprs[expr_id.0 as usize] {
            IRExpr::Null => {
                out.emit(Op::PushNull, span);
            }
            IRExpr::Bool(b) => {
                out.emit(Op::PushBool(b), span);
            }
            IRExpr::Int(i) => {
                if let Ok(small) = i16::try_from(i) {
                    out.emit(Op::PushSmallInt(small), span);
                } else {
                    let idx = self.intern_int(i);
                    out.emit(Op::PushInt(idx), span);
                }
            }
            IRExpr::Float(f) => {
                let idx = self.intern_float(f);
                out.emit(Op::PushFloat(idx), span);
            }
            IRExpr::Str(str_idx) => {
                let s = u16::try_from(str_idx).expect("string pool overflow");
                out.emit(Op::PushLitStr(s), span);
            }
            IRExpr::Local { slot, span: s } => {
                out.emit(Op::LoadSlot(slot), s);
            }
            IRExpr::UnknownIdent { name_str, span: s } => {
                let idx = u16::try_from(name_str).expect("string pool overflow");
                out.emit(Op::UnknownIdent(idx), s);
            }
            IRExpr::NegLitInt { value, span: s } => {
                let idx = self.intern_int(value);
                out.emit(Op::NegLitInt(idx), s);
            }
            IRExpr::NegLitFloat { value, span: s } => {
                let idx = self.intern_float(value);
                out.emit(Op::NegLitFloat(idx), s);
            }
            IRExpr::NotLitBool { value, span: s } => {
                out.emit(Op::NotLitBool(value), s);
            }
            IRExpr::Unary { op, expr, span: s } => {
                out.emit(Op::Fuel1, s);
                self.emit_expr(expr, out);
                match op {
                    UnaryOp::Neg => out.emit(Op::Neg, s),
                    UnaryOp::Not => out.emit(Op::Not, s),
                };
            }
            IRExpr::Binary {
                op,
                left,
                right,
                span: s,
            } => match op {
                BinOp::And => {
                    out.emit(Op::Fuel1, s);
                    self.emit_expr(left, out);
                    let sc = out.emit(Op::AndShortCircuit(0), self.ir.expr_span(left));
                    self.emit_expr(right, out);
                    out.emit(Op::AndFinish, self.ir.expr_span(right));
                    let end = out.label();
                    out.patch_jump(sc, end);
                }
                BinOp::Or => {
                    out.emit(Op::Fuel1, s);
                    self.emit_expr(left, out);
                    let sc = out.emit(Op::OrShortCircuit(0), self.ir.expr_span(left));
                    self.emit_expr(right, out);
                    out.emit(Op::OrFinish, self.ir.expr_span(right));
                    let end = out.label();
                    out.patch_jump(sc, end);
                }
                _ => {
                    // Special pattern: `tick() * dt()` (hot across nearly every game script).
                    if matches!(op, BinOp::Mul)
                        && let (
                            IRExpr::Call {
                                target: CallTarget::Entity(EntityBuiltin::Tick),
                                arg_len: 0,
                                span: tick_span,
                                ..
                            },
                            IRExpr::Call {
                                target: CallTarget::Entity(EntityBuiltin::Dt),
                                arg_len: 0,
                                span: dt_span,
                                ..
                            },
                        ) = (
                            self.ir.exprs[left.0 as usize],
                            self.ir.exprs[right.0 as usize],
                        )
                    {
                        out.emit_fused(Op::PushTickTimesDtFuel, s, spans3(s, tick_span, dt_span));
                        return;
                    }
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
                            IRExpr::Local {
                                slot: b,
                                span: b_span,
                            },
                        ) => {
                            out.emit_fused(
                                Op::BinSlots {
                                    kind,
                                    lhs: a,
                                    rhs: b,
                                },
                                s,
                                spans3(s, a_span, b_span),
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
                                Op::BinSlotFloat {
                                    kind,
                                    slot: a,
                                    float_idx,
                                },
                                s,
                                spans2(s, a_span),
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
                                Op::BinFloatSlot {
                                    kind,
                                    float_idx,
                                    slot: b,
                                },
                                s,
                                spans2(s, b_span),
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
                                Op::BinSlotSmallInt {
                                    kind,
                                    slot: a,
                                    imm: i as i16,
                                },
                                s,
                                spans2(s, a_span),
                            );
                        }
                        _ => {
                            out.emit(Op::Fuel1, s);
                            self.emit_expr(left, out);
                            self.emit_expr(right, out);
                            let op_code = match op {
                                BinOp::Add => Op::Add,
                                BinOp::Sub => Op::Sub,
                                BinOp::Mul => Op::Mul,
                                BinOp::Div => Op::Div,
                                BinOp::Rem => Op::Rem,
                                BinOp::Eq => Op::Eq,
                                BinOp::Ne => Op::Ne,
                                BinOp::Lt => Op::Lt,
                                BinOp::Le => Op::Le,
                                BinOp::Gt => Op::Gt,
                                BinOp::Ge => Op::Ge,
                                BinOp::And | BinOp::Or => unreachable!(),
                            };
                            out.emit(op_code, s);
                        }
                    }
                }
            },
            IRExpr::Field {
                target,
                field,
                span: s,
            } => {
                if let IRExpr::Local {
                    slot,
                    span: slot_span,
                } = self.ir.exprs[target.0 as usize]
                {
                    let axis = match field {
                        FieldKind::X => Some(0),
                        FieldKind::Y => Some(1),
                        FieldKind::Z => Some(2),
                        FieldKind::Unknown(_) => None,
                    };
                    if let Some(axis) = axis {
                        out.emit_fused(Op::FieldSlot { axis, slot }, s, spans2(s, slot_span));
                        return;
                    }
                }
                out.emit(Op::Fuel1, s);
                self.emit_expr(target, out);
                match field {
                    FieldKind::X => out.emit(Op::FieldX, s),
                    FieldKind::Y => out.emit(Op::FieldY, s),
                    FieldKind::Z => out.emit(Op::FieldZ, s),
                    FieldKind::Unknown(idx) => {
                        let str_idx = u16::try_from(idx).expect("string pool overflow");
                        out.emit(Op::FieldUnknown(str_idx), s)
                    }
                };
            }
            IRExpr::Call {
                target,
                arg_start,
                arg_len,
                span: s,
            } => {
                let start = arg_start as usize;
                let len = arg_len as usize;
                let args = &self.ir.call_args[start..start + len];

                // Fast path 0: direct-slot 2-arg and 3-arg user function calls (zero arg_stack traffic).
                if let CallTarget::UserFn(fn_idx) = target {
                    let expected = self.ir.functions[fn_idx as usize].param_count as usize;
                    if len == 2
                        && expected == 2
                        && let (
                            IRExpr::Local { slot: a0, span: s0 },
                            IRExpr::Local { slot: a1, span: s1 },
                        ) = (
                            self.ir.exprs[args[0].0 as usize],
                            self.ir.exprs[args[1].0 as usize],
                        )
                    {
                        out.emit_fused(
                            Op::CallUserFn2Slots {
                                fn_idx,
                                arg0: a0,
                                arg1: a1,
                            },
                            s,
                            spans3(s, s0, s1),
                        );
                        return;
                    }
                    if len == 3
                        && expected == 3
                        && let (
                            IRExpr::Local { slot: a0, span: s0 },
                            IRExpr::Local { slot: a1, span: s1 },
                            IRExpr::Local { slot: a2, span: s2 },
                        ) = (
                            self.ir.exprs[args[0].0 as usize],
                            self.ir.exprs[args[1].0 as usize],
                            self.ir.exprs[args[2].0 as usize],
                        )
                        && a0 <= 255
                        && a1 <= 255
                        && a2 <= 255
                    {
                        out.emit_fused(
                            Op::CallUserFn3Slots {
                                fn_idx,
                                arg0: a0 as u8,
                                arg1: a1 as u8,
                                arg2: a2 as u8,
                            },
                            s,
                            spans4(s, s0, s1, s2),
                        );
                        return;
                    }
                }

                // Fast path 0b: unary math builtin on a single local slot (`sin(t)`, `cos(t)`, `sqrt(d2)`, `abs(x)`).
                if len == 1
                    && let CallTarget::Math(mb) = target
                    && is_fast_math1(mb)
                    && let IRExpr::Local {
                        slot,
                        span: slot_span,
                    } = self.ir.exprs[args[0].0 as usize]
                {
                    out.emit_fused(Op::CallMath1Slot(mb, slot), s, spans2(s, slot_span));
                    return;
                }

                // Fast path 1: 0-arg entity builtins (`tick()`, `dt()`, `get_pos()`, `entity_id()`, ...)
                if len == 0
                    && let CallTarget::Entity(b) = target
                    && is_fast_entity0(b)
                {
                    out.emit(Op::CallEntity0Fuel(b), s);
                    return;
                }

                // Fast path 2: World builtins with a compile-time literal string key (arg 0).
                if let CallTarget::World(wb) = target
                    && let Some(&first_arg) = args.first()
                    && let IRExpr::Str(key_str) = self.ir.exprs[first_arg.0 as usize]
                {
                    let key_idx = u16::try_from(key_str).expect("string pool overflow");
                    match (wb, len) {
                        (
                            WorldBuiltin::ActionPressed
                            | WorldBuiltin::InputDown
                            | WorldBuiltin::InputPressed
                            | WorldBuiltin::IsPressed
                            | WorldBuiltin::ActionValue
                            | WorldBuiltin::HasSignal
                            | WorldBuiltin::EmitSignal
                            | WorldBuiltin::PlayCue
                            | WorldBuiltin::GetVar
                            | WorldBuiltin::GetGlobal
                            | WorldBuiltin::GameGet
                            | WorldBuiltin::GetParam,
                            1,
                        ) => {
                            out.emit(Op::CallWorldLit1Fuel(wb, key_idx), s);
                            return;
                        }
                        (
                            WorldBuiltin::GetVar
                            | WorldBuiltin::GetGlobal
                            | WorldBuiltin::GameGet
                            | WorldBuiltin::GetVarOr
                            | WorldBuiltin::GetParam,
                            2,
                        ) => {
                            let kind = WorldGetKind::from_world(wb).unwrap();
                            let def_arg = args[1];
                            match self.ir.exprs[def_arg.0 as usize] {
                                IRExpr::Float(f) => {
                                    let float_idx = self.intern_float(f);
                                    out.emit(
                                        Op::PushWorldGetLitFloat {
                                            kind,
                                            key_idx,
                                            float_idx,
                                        },
                                        s,
                                    );
                                    return;
                                }
                                IRExpr::Int(i) if i16::try_from(i).is_ok() => {
                                    out.emit(
                                        Op::PushWorldGetLitSmallInt {
                                            kind,
                                            key_idx,
                                            imm: i as i16,
                                        },
                                        s,
                                    );
                                    return;
                                }
                                IRExpr::Bool(def) => {
                                    out.emit(Op::PushWorldGetLitBool { kind, key_idx, def }, s);
                                    return;
                                }
                                _ => {}
                            }
                            if self.is_zero_fuel_literal(def_arg) {
                                self.emit_expr(def_arg, out);
                                out.emit(Op::CallWorldGetLit2Fuel(wb, key_idx), s);
                            } else {
                                out.emit(Op::Fuel1, s);
                                self.emit_expr(def_arg, out);
                                out.emit(Op::CallWorldGetLit2(wb, key_idx), s);
                            }
                            return;
                        }
                        (
                            WorldBuiltin::SetVar
                            | WorldBuiltin::SetGlobal
                            | WorldBuiltin::GameSet
                            | WorldBuiltin::GameAdd,
                            2,
                        ) => {
                            let val_arg = args[1];
                            if self.is_zero_fuel_literal(val_arg) {
                                self.emit_expr(val_arg, out);
                                out.emit(Op::CallWorldSetLit2Fuel(wb, key_idx), s);
                            } else {
                                out.emit(Op::Fuel1, s);
                                self.emit_expr(val_arg, out);
                                out.emit(Op::CallWorldSetLit2(wb, key_idx), s);
                            }
                            return;
                        }
                        _ => {}
                    }
                }

                // General call: if all args are zero-fuel infallible literals, fuse 1-fuel into Call*Fuel.
                let all_lit = args.iter().all(|&a| self.is_zero_fuel_literal(a));
                if !all_lit {
                    out.emit(Op::Fuel1, s);
                }
                for &arg in args {
                    self.emit_expr(arg, out);
                }
                let argc = u8::try_from(len).expect("call argument count exceeds 255");
                let op = match (target, all_lit) {
                    (CallTarget::UserFn(idx), false) => Op::CallUserFn(idx, argc),
                    (CallTarget::UserFn(idx), true) => Op::CallUserFnFuel(idx, argc),
                    (CallTarget::Math(b), false) => Op::CallMath(b, argc),
                    (CallTarget::Math(b), true) => Op::CallMathFuel(b, argc),
                    (CallTarget::Geometry(b), false) => Op::CallGeometry(b, argc),
                    (CallTarget::Geometry(b), true) => Op::CallGeometryFuel(b, argc),
                    (CallTarget::Entity(b), false) => Op::CallEntity(b, argc),
                    (CallTarget::Entity(b), true) => Op::CallEntityFuel(b, argc),
                    (CallTarget::World(b), false) => Op::CallWorld(b, argc),
                    (CallTarget::World(b), true) => Op::CallWorldFuel(b, argc),
                    (CallTarget::Unknown(idx), false) => {
                        let s_idx = u16::try_from(idx).expect("string pool overflow");
                        Op::CallUnknown(s_idx, argc)
                    }
                    (CallTarget::Unknown(idx), true) => {
                        let s_idx = u16::try_from(idx).expect("string pool overflow");
                        Op::CallUnknownFuel(s_idx, argc)
                    }
                };
                out.emit(op, s);
            }
        }
    }
}
