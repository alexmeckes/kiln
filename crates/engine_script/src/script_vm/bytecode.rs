//! Flat bytecode compiler for `engine.script@1`.
//!
//! Compiles a [`CompiledProgram`] once at parse time into contiguous [`BytecodeChunk`]s
//! (`Vec<Op>` with parallel cold `Vec<Span>` and cold `fused_spans` tables) so steady-state
//! tick execution runs in a single non-recursive iterative loop over compact 8-byte
//! instructions with direct-slot arithmetic/store super-instructions, compare-and-branch
//! fusion, fast direct-slot user calls, and fused literal-key builtin ops. Preserves 100%
//! bit-exact fuel accounting, spans, error codes, and determinism.

use super::compiler::{
    CallTarget, CompiledProgram, EntityBuiltin, ExprId, FieldKind, GeometryBuiltin, IRExpr, IRStmt,
    MathBuiltin, WorldBuiltin,
};
use super::parser::{BinOp, Span, UnaryOp};
use std::collections::HashMap;

/// Binary operator selector for fused direct-slot super-instructions (1 byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BinKind {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Div = 3,
    Rem = 4,
    Eq = 5,
    Ne = 6,
    Lt = 7,
    Le = 8,
    Gt = 9,
    Ge = 10,
}

impl BinKind {
    #[inline]
    fn from_binop(op: BinOp) -> Option<Self> {
        match op {
            BinOp::Add => Some(Self::Add),
            BinOp::Sub => Some(Self::Sub),
            BinOp::Mul => Some(Self::Mul),
            BinOp::Div => Some(Self::Div),
            BinOp::Rem => Some(Self::Rem),
            BinOp::Eq => Some(Self::Eq),
            BinOp::Ne => Some(Self::Ne),
            BinOp::Lt => Some(Self::Lt),
            BinOp::Le => Some(Self::Le),
            BinOp::Gt => Some(Self::Gt),
            BinOp::Ge => Some(Self::Ge),
            BinOp::And | BinOp::Or => None,
        }
    }
}

/// Comparison selector for fused compare-and-branch ops (1 byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CmpKind {
    Eq = 0,
    Ne = 1,
    Lt = 2,
    Le = 3,
    Gt = 4,
    Ge = 5,
}

impl CmpKind {
    #[inline]
    fn from_binop(op: BinOp) -> Option<Self> {
        match op {
            BinOp::Eq => Some(Self::Eq),
            BinOp::Ne => Some(Self::Ne),
            BinOp::Lt => Some(Self::Lt),
            BinOp::Le => Some(Self::Le),
            BinOp::Gt => Some(Self::Gt),
            BinOp::Ge => Some(Self::Ge),
            _ => None,
        }
    }
}

/// Cold per-op exact fuel-exhaustion spans for multi-fuel super-instructions.
///
/// Only binary-searched on the fatal `script_fuel_exhausted` error path so the
/// hot dispatch loop pays zero cache/memory overhead while preserving 100%
/// bit-exact `EvalError::span` parity.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FusedFuelSpans {
    pub(crate) op_ip: u16,
    pub(crate) spans: [Span; 4],
}

/// Compact bytecode instruction (8 bytes, `Copy`, zero heap pointers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    // 0-fuel literal pushes
    PushNull,
    PushBool(bool),
    PushSmallInt(i16),
    PushInt(u16),
    PushFloat(u16),
    PushLitStr(u16),

    // 1-fuel folded literal unary ops
    NegLitInt(u16),
    NegLitFloat(u16),
    NotLitBool(bool),

    // Local slot access (frame-relative u16)
    LoadSlot(u16),
    StoreSlot(u16),

    // Fused 1-fuel literal assignments (`let x = <lit>;` / `x = <lit>;`)
    StoreNullFuel(u16),
    StoreBoolFuel(u16, bool),
    StoreIntFuel(u16, u16),
    StoreFloatFuel(u16, u16),
    StoreLitStrFuel(u16, u16),
    /// 2-fuel `dst = src` direct copy (stmt + ident).
    StoreCopySlotFuel(u16, u16),

    // Fused direct-slot expression super-instructions (push result; zero stack pop!)
    /// 2-fuel `slot <kind> floats[float_idx]`.
    BinSlotFloat {
        kind: BinKind,
        slot: u16,
        float_idx: u16,
    },
    /// 2-fuel `floats[float_idx] <kind> slot`.
    BinFloatSlot {
        kind: BinKind,
        float_idx: u16,
        slot: u16,
    },
    /// 2-fuel `slot <kind> Int(imm)`.
    BinSlotSmallInt {
        kind: BinKind,
        slot: u16,
        imm: i16,
    },
    /// 3-fuel `lhs <kind> rhs`.
    BinSlots {
        kind: BinKind,
        lhs: u16,
        rhs: u16,
    },

    // Fused direct-to-slot statement super-instructions (ZERO arg_stack traffic!)
    /// 3-fuel `dst = slot <kind> floats[float_idx]`.
    StoreBinSlotFloat {
        kind: BinKind,
        dst: u16,
        slot: u16,
        float_idx: u16,
    },
    /// 3-fuel `dst = floats[float_idx] <kind> slot`.
    StoreBinFloatSlot {
        kind: BinKind,
        dst: u16,
        float_idx: u16,
        slot: u16,
    },
    /// 3-fuel `dst = slot <kind> Int(imm)`.
    StoreBinSlotSmallInt {
        kind: BinKind,
        dst: u16,
        slot: u16,
        imm: i16,
    },
    /// 4-fuel `dst = lhs <kind> rhs`.
    StoreBinSlots {
        kind: BinKind,
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    /// 0-fuel pop rhs & lhs from stack, add/sub/mul, write directly to `dst`.
    AddStoreSlot(u16),
    SubStoreSlot(u16),
    MulStoreSlot(u16),
    /// 0-fuel pop rhs from stack, compute `var[lhs] +/- rhs`, write directly to `dst`.
    AddSlotStackTo {
        dst: u16,
        lhs: u16,
    },
    SubSlotStackTo {
        dst: u16,
        lhs: u16,
    },

    // Unknown identifier / assignment error preservation
    UnknownIdent(u16),
    AssignUnknown(u16),

    // Stack & explicit fuel checkpoints
    Pop,
    Fuel1,
    /// Coalesced multi-fuel checkpoint (2..=4 fuel, exact spans in cold `fused_spans`).
    FuelN(u8),

    // Unary & binary operators (0 fuel; fuel charged before evaluating operands)
    Neg,
    Not,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,

    // Vector field access
    FieldX,
    FieldY,
    FieldZ,
    FieldUnknown(u16),
    /// 2-fuel direct `slot.x` (axis=0), `slot.y` (axis=1), `slot.z` (axis=2) without copying Vec3.
    FieldSlot {
        axis: u8,
        slot: u16,
    },

    // Control flow
    Jump(u16),
    JumpIfFalse(u16),
    JumpIfFalseWhile(u16),
    /// 2-fuel `if slot { ... }` (stmt + ident), jumping to `target` if false.
    JumpIfSlotFalseFuel(u16, u16),
    /// 0-fuel pop rhs & lhs, compare with `kind`, jump to `target` if false.
    JumpIfNotCmp(CmpKind, u16),
    /// 0-fuel pop lhs, jump to `target` if `lhs != Int(imm)`.
    JumpIfNeSmallInt(i16, u16),
    /// 0-fuel pop lhs, jump to `target` if `lhs == Int(imm)`.
    JumpIfEqSmallInt(i16, u16),
    AndShortCircuit(u16),
    AndFinish,
    OrShortCircuit(u16),
    OrFinish,

    // ForRange loop instructions
    CheckForStart,
    ForInit(bool),
    ForCheck {
        slot: u16,
        end_jump: u16,
    },
    /// Fused increment + range check + fuel charge + slot write + backward jump!
    /// Falls through to `ip + 1` on loop exit.
    ForStep {
        slot: u16,
        body_start: u16,
        check_ip: u16,
    },
    ForPop,

    // Calls
    CallUserFn(u16, u8),
    CallUserFnFuel(u16, u8),
    /// 3-fuel direct call to 2-param user function with 2 local-slot args (zero `arg_stack`!).
    CallUserFn2Slots {
        fn_idx: u16,
        arg0: u16,
        arg1: u16,
    },
    /// 4-fuel direct call to 3-param user function with 3 local-slot args (zero `arg_stack`!).
    CallUserFn3Slots {
        fn_idx: u16,
        arg0: u8,
        arg1: u8,
        arg2: u8,
    },
    CallMath(MathBuiltin, u8),
    CallMathFuel(MathBuiltin, u8),
    CallGeometry(GeometryBuiltin, u8),
    CallGeometryFuel(GeometryBuiltin, u8),
    CallEntity(EntityBuiltin, u8),
    CallEntityFuel(EntityBuiltin, u8),
    CallWorld(WorldBuiltin, u8),
    CallWorldFuel(WorldBuiltin, u8),
    CallUnknown(u16, u8),
    CallUnknownFuel(u16, u8),

    // Fast-path 1-fuel zero-arg entity builtins (`tick()`, `dt()`, `get_pos()`, etc.)
    CallEntity0Fuel(EntityBuiltin),

    // Fast-path world builtins with a compile-time literal string key
    CallWorldLit1Fuel(WorldBuiltin, u16),
    CallWorldGetLit2(WorldBuiltin, u16),
    CallWorldGetLit2Fuel(WorldBuiltin, u16),
    CallWorldSetLit2(WorldBuiltin, u16),
    CallWorldSetLit2Fuel(WorldBuiltin, u16),

    // Return & compile-time-invalid loop control flow
    Return,
    ReturnNull,
    /// 2-fuel `return slot;` (stmt + ident).
    ReturnSlotFuel(u16),
    BreakOutsideLoop,
    ContinueOutsideLoop,
}

/// One compiled bytecode chunk (either top-level script or a single user function).
#[derive(Clone, Debug)]
pub(crate) struct BytecodeChunk {
    pub(crate) ops: Vec<Op>,
    /// Parallel to `ops`; read only on cold error paths so `ops` stays cache-dense.
    pub(crate) spans: Vec<Span>,
    /// Cold sorted side-table mapping `op_ip` -> exact per-step fuel spans for fused ops.
    pub(crate) fused_spans: Vec<FusedFuelSpans>,
    pub(crate) slot_count: u16,
    pub(crate) param_count: u16,
    pub(crate) name_str: u32,
}

/// Complete compiled bytecode module attached to [`super::parser::Program`].
#[derive(Clone, Debug)]
pub(crate) struct BytecodeProgram {
    pub(crate) strings: Vec<Box<str>>,
    pub(crate) ints: Vec<i64>,
    pub(crate) floats: Vec<f64>,
    pub(crate) functions: Vec<BytecodeChunk>,
    pub(crate) top: BytecodeChunk,
    pub(crate) has_top_statements: bool,
    pub(crate) on_tick_fn: Option<u16>,
    pub(crate) uses_params: bool,
}

impl BytecodeProgram {
    #[inline]
    pub(crate) fn str_at(&self, idx: u16) -> &str {
        &self.strings[idx as usize]
    }
}

struct LoopCtx {
    is_for: bool,
    continue_target: Option<u16>,
    continue_patches: Vec<u16>,
    break_patches: Vec<u16>,
}

struct BytecodeEmitter<'a> {
    ir: &'a CompiledProgram,
    ints: Vec<i64>,
    int_map: HashMap<i64, u16>,
    floats: Vec<f64>,
    float_map: HashMap<u64, u16>,
}

struct ChunkBuilder {
    ops: Vec<Op>,
    spans: Vec<Span>,
    fused_spans: Vec<FusedFuelSpans>,
    loops: Vec<LoopCtx>,
}

impl ChunkBuilder {
    fn new() -> Self {
        Self {
            ops: Vec::new(),
            spans: Vec::new(),
            fused_spans: Vec::new(),
            loops: Vec::new(),
        }
    }

    #[inline]
    fn ip(&self) -> u16 {
        u16::try_from(self.ops.len()).expect("script bytecode chunk exceeds 65535 ops")
    }

    #[inline]
    fn emit(&mut self, op: Op, span: Span) -> u16 {
        let idx = self.ip();
        self.ops.push(op);
        self.spans.push(span);
        idx
    }

    #[inline]
    fn emit_fused(&mut self, op: Op, err_span: Span, fuel_spans: [Span; 4]) -> u16 {
        let idx = self.emit(op, err_span);
        self.fused_spans.push(FusedFuelSpans {
            op_ip: idx,
            spans: fuel_spans,
        });
        idx
    }

    fn patch_jump(&mut self, op_idx: u16, target: u16) {
        match &mut self.ops[op_idx as usize] {
            Op::Jump(dst)
            | Op::JumpIfFalse(dst)
            | Op::JumpIfFalseWhile(dst)
            | Op::JumpIfSlotFalseFuel(_, dst)
            | Op::JumpIfNotCmp(_, dst)
            | Op::JumpIfNeSmallInt(_, dst)
            | Op::JumpIfEqSmallInt(_, dst)
            | Op::AndShortCircuit(dst)
            | Op::OrShortCircuit(dst) => *dst = target,
            Op::ForCheck { end_jump, .. } => *end_jump = target,
            other => panic!("cannot patch non-jump op {other:?}"),
        }
    }
}

impl<'a> BytecodeEmitter<'a> {
    fn new(ir: &'a CompiledProgram) -> Self {
        Self {
            ir,
            ints: Vec::new(),
            int_map: HashMap::new(),
            floats: Vec::new(),
            float_map: HashMap::new(),
        }
    }

    fn intern_int(&mut self, v: i64) -> u16 {
        if let Some(&idx) = self.int_map.get(&v) {
            return idx;
        }
        let idx = u16::try_from(self.ints.len()).expect("too many int constants");
        self.ints.push(v);
        self.int_map.insert(v, idx);
        idx
    }

    fn intern_float(&mut self, v: f64) -> u16 {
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
    fn is_zero_fuel_literal(&self, expr_id: ExprId) -> bool {
        matches!(
            self.ir.exprs[expr_id.0 as usize],
            IRExpr::Null | IRExpr::Bool(_) | IRExpr::Int(_) | IRExpr::Float(_) | IRExpr::Str(_)
        )
    }

    fn emit_stmts(&mut self, stmts: &[IRStmt], out: &mut ChunkBuilder) {
        for stmt in stmts {
            self.emit_stmt(stmt, out);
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
                            [stmt_span, src_span, Span::default(), Span::default()],
                        );
                    }
                    IRExpr::Binary {
                        op,
                        left,
                        right,
                        span: op_span,
                    } if BinKind::from_binop(op).is_some() => {
                        let kind = BinKind::from_binop(op).unwrap();
                        match (
                            &self.ir.exprs[left.0 as usize],
                            &self.ir.exprs[right.0 as usize],
                        ) {
                            (
                                &IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                &IRExpr::Local {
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
                                    [stmt_span, op_span, a_span, b_span],
                                );
                            }
                            (
                                &IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                &IRExpr::Float(f),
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
                                    [stmt_span, op_span, a_span, Span::default()],
                                );
                            }
                            (
                                &IRExpr::Float(f),
                                &IRExpr::Local {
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
                                    [stmt_span, op_span, b_span, Span::default()],
                                );
                            }
                            (
                                &IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                &IRExpr::Int(i),
                            ) if i16::try_from(i).is_ok() => {
                                out.emit_fused(
                                    Op::StoreBinSlotSmallInt {
                                        kind,
                                        dst,
                                        slot: a,
                                        imm: i as i16,
                                    },
                                    op_span,
                                    [stmt_span, op_span, a_span, Span::default()],
                                );
                            }
                            (
                                &IRExpr::Local {
                                    slot: a,
                                    span: a_span,
                                },
                                _,
                            ) if matches!(op, BinOp::Add | BinOp::Sub) => {
                                // `dst = a +/- <rhs>`: charge stmt + op + a upfront (a is a valid slot and immutable across rhs).
                                out.emit_fused(
                                    Op::FuelN(3),
                                    stmt_span,
                                    [stmt_span, op_span, a_span, Span::default()],
                                );
                                self.emit_expr(right, out);
                                let store_op = match op {
                                    BinOp::Add => Op::AddSlotStackTo { dst, lhs: a },
                                    BinOp::Sub => Op::SubSlotStackTo { dst, lhs: a },
                                    _ => unreachable!(),
                                };
                                out.emit(store_op, op_span);
                            }
                            _ if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                                out.emit_fused(
                                    Op::FuelN(2),
                                    stmt_span,
                                    [stmt_span, op_span, Span::default(), Span::default()],
                                );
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
                let jump_else = match self.ir.exprs[cond.0 as usize] {
                    IRExpr::Local {
                        slot,
                        span: slot_span,
                    } => out.emit_fused(
                        Op::JumpIfSlotFalseFuel(slot, 0),
                        slot_span,
                        [stmt_span, slot_span, Span::default(), Span::default()],
                    ),
                    IRExpr::Binary {
                        op: op @ (BinOp::Eq | BinOp::Ne),
                        left,
                        right,
                        span: op_span,
                    } if matches!(self.ir.exprs[right.0 as usize], IRExpr::Int(i) if i16::try_from(i).is_ok()) =>
                    {
                        let IRExpr::Int(i) = self.ir.exprs[right.0 as usize] else {
                            unreachable!()
                        };
                        out.emit_fused(
                            Op::FuelN(2),
                            stmt_span,
                            [stmt_span, op_span, Span::default(), Span::default()],
                        );
                        self.emit_expr(left, out);
                        if matches!(op, BinOp::Eq) {
                            out.emit(Op::JumpIfNeSmallInt(i as i16, 0), op_span)
                        } else {
                            out.emit(Op::JumpIfEqSmallInt(i as i16, 0), op_span)
                        }
                    }
                    IRExpr::Binary {
                        op,
                        left,
                        right,
                        span: op_span,
                    } if CmpKind::from_binop(op).is_some() => {
                        let cmp = CmpKind::from_binop(op).unwrap();
                        out.emit_fused(
                            Op::FuelN(2),
                            stmt_span,
                            [stmt_span, op_span, Span::default(), Span::default()],
                        );
                        self.emit_expr(left, out);
                        self.emit_expr(right, out);
                        out.emit(Op::JumpIfNotCmp(cmp, 0), op_span)
                    }
                    _ => {
                        out.emit(Op::Fuel1, stmt_span);
                        self.emit_expr(*cond, out);
                        let cond_span = self.ir.expr_span(*cond);
                        out.emit(Op::JumpIfFalse(0), cond_span)
                    }
                };
                self.emit_stmts(then_branch, out);
                if let Some(else_stmts) = else_branch {
                    let jump_end = out.emit(Op::Jump(0), stmt_span);
                    let else_ip = out.ip();
                    out.patch_jump(jump_else, else_ip);
                    self.emit_stmts(else_stmts, out);
                    let end_ip = out.ip();
                    out.patch_jump(jump_end, end_ip);
                } else {
                    let end_ip = out.ip();
                    out.patch_jump(jump_else, end_ip);
                }
            }
            IRStmt::While { cond, body, span } => {
                out.emit(Op::Fuel1, *span);
                let loop_start = out.ip();
                out.emit(Op::Fuel1, *span);
                self.emit_expr(*cond, out);
                let cond_span = self.ir.expr_span(*cond);
                let jump_end = out.emit(Op::JumpIfFalseWhile(0), cond_span);
                out.loops.push(LoopCtx {
                    is_for: false,
                    continue_target: Some(loop_start),
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });
                self.emit_stmts(body, out);
                out.emit(Op::Jump(loop_start), *span);
                let loop_end = out.ip();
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
                out.emit(Op::Fuel1, *span);
                self.emit_expr(*start, out);
                self.emit_expr(*end, out);
                out.emit(Op::CheckForStart, self.ir.expr_span(*start));
                out.emit(Op::ForInit(*inclusive), self.ir.expr_span(*end));

                let check_ip = out.emit(
                    Op::ForCheck {
                        slot: *slot,
                        end_jump: 0,
                    },
                    *span,
                );
                let body_start = out.ip();
                out.loops.push(LoopCtx {
                    is_for: true,
                    continue_target: None,
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });
                self.emit_stmts(body, out);
                let step_label = out.ip();
                out.emit(
                    Op::ForStep {
                        slot: *slot,
                        body_start,
                        check_ip,
                    },
                    *span,
                );
                let loop_end = out.ip();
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
                        out.emit_fused(
                            Op::ReturnSlotFuel(slot),
                            *span,
                            [*span, slot_span, Span::default(), Span::default()],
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
                out.emit(Op::Fuel1, *span);
                self.emit_expr(*expr, out);
                out.emit(Op::Pop, *span);
            }
        }
    }

    fn emit_expr(&mut self, expr_id: ExprId, out: &mut ChunkBuilder) {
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
                    let end = out.ip();
                    out.patch_jump(sc, end);
                }
                BinOp::Or => {
                    out.emit(Op::Fuel1, s);
                    self.emit_expr(left, out);
                    let sc = out.emit(Op::OrShortCircuit(0), self.ir.expr_span(left));
                    self.emit_expr(right, out);
                    out.emit(Op::OrFinish, self.ir.expr_span(right));
                    let end = out.ip();
                    out.patch_jump(sc, end);
                }
                _ => {
                    let kind = BinKind::from_binop(op).unwrap();
                    match (
                        &self.ir.exprs[left.0 as usize],
                        &self.ir.exprs[right.0 as usize],
                    ) {
                        (
                            &IRExpr::Local {
                                slot: a,
                                span: a_span,
                            },
                            &IRExpr::Local {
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
                                [s, a_span, b_span, Span::default()],
                            );
                        }
                        (
                            &IRExpr::Local {
                                slot: a,
                                span: a_span,
                            },
                            &IRExpr::Float(f),
                        ) => {
                            let float_idx = self.intern_float(f);
                            out.emit_fused(
                                Op::BinSlotFloat {
                                    kind,
                                    slot: a,
                                    float_idx,
                                },
                                s,
                                [s, a_span, Span::default(), Span::default()],
                            );
                        }
                        (
                            &IRExpr::Float(f),
                            &IRExpr::Local {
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
                                [s, b_span, Span::default(), Span::default()],
                            );
                        }
                        (
                            &IRExpr::Local {
                                slot: a,
                                span: a_span,
                            },
                            &IRExpr::Int(i),
                        ) if i16::try_from(i).is_ok() => {
                            out.emit_fused(
                                Op::BinSlotSmallInt {
                                    kind,
                                    slot: a,
                                    imm: i as i16,
                                },
                                s,
                                [s, a_span, Span::default(), Span::default()],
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
                        out.emit_fused(
                            Op::FieldSlot { axis, slot },
                            s,
                            [s, slot_span, Span::default(), Span::default()],
                        );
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
                            &IRExpr::Local { slot: a0, span: s0 },
                            &IRExpr::Local { slot: a1, span: s1 },
                        ) = (
                            &self.ir.exprs[args[0].0 as usize],
                            &self.ir.exprs[args[1].0 as usize],
                        )
                    {
                        out.emit_fused(
                            Op::CallUserFn2Slots {
                                fn_idx,
                                arg0: a0,
                                arg1: a1,
                            },
                            s,
                            [s, s0, s1, Span::default()],
                        );
                        return;
                    }
                    if len == 3
                        && expected == 3
                        && let (
                            &IRExpr::Local { slot: a0, span: s0 },
                            &IRExpr::Local { slot: a1, span: s1 },
                            &IRExpr::Local { slot: a2, span: s2 },
                        ) = (
                            &self.ir.exprs[args[0].0 as usize],
                            &self.ir.exprs[args[1].0 as usize],
                            &self.ir.exprs[args[2].0 as usize],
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
                            [s, s0, s1, s2],
                        );
                        return;
                    }
                }

                // Fast path 1: 0-arg entity builtins (`tick()`, `dt()`, `get_pos()`, `entity_id()`, ...)
                if len == 0
                    && let CallTarget::Entity(
                        b @ (EntityBuiltin::Tick
                        | EntityBuiltin::Dt
                        | EntityBuiltin::GetPos
                        | EntityBuiltin::GetPosX
                        | EntityBuiltin::GetPosY
                        | EntityBuiltin::GetPosZ
                        | EntityBuiltin::EntityId
                        | EntityBuiltin::EntityCount
                        | EntityBuiltin::GetRotation
                        | EntityBuiltin::GetScale
                        | EntityBuiltin::DespawnSelf),
                    ) = target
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
                            let def_arg = args[1];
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

pub(crate) fn compile_bytecode(ir: &CompiledProgram) -> BytecodeProgram {
    let mut emitter = BytecodeEmitter::new(ir);
    let mut functions = Vec::with_capacity(ir.functions.len());
    for func in &ir.functions {
        let mut chunk = ChunkBuilder::new();
        emitter.emit_stmts(&func.body, &mut chunk);
        chunk.emit(Op::ReturnNull, func.span);
        functions.push(BytecodeChunk {
            ops: chunk.ops,
            spans: chunk.spans,
            fused_spans: chunk.fused_spans,
            slot_count: func.slot_count,
            param_count: func.param_count,
            name_str: func.name_str,
        });
    }

    let mut top_chunk = ChunkBuilder::new();
    emitter.emit_stmts(&ir.statements, &mut top_chunk);
    top_chunk.emit(Op::ReturnNull, Span::default());

    BytecodeProgram {
        strings: ir.strings.clone(),
        ints: emitter.ints,
        floats: emitter.floats,
        functions,
        top: BytecodeChunk {
            ops: top_chunk.ops,
            spans: top_chunk.spans,
            fused_spans: top_chunk.fused_spans,
            slot_count: ir.top_slot_count,
            param_count: 0,
            name_str: 0,
        },
        has_top_statements: !ir.statements.is_empty(),
        on_tick_fn: ir.on_tick_fn,
        uses_params: ir.uses_params,
    }
}
