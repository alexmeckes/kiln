//! Typed unboxed register bytecode tier (`RegChunk` / `RegOp`) with monomorphic
//! `f64`/`i64`/`bool` fast-path ops and hoisted basic-block fuel checks.
//!
//! Compiled once at parse time from each [`BytecodeChunk`]. Hot arithmetic,
//! comparisons, locals, loops, branches, and literal-key host ops execute directly
//! on unboxed `f64`/`i64`/`bool` register banks with a single [`RegOp::BlockFuel`]
//! check per basic block. On fuel exhaustion, type-guard mismatch, or any runtime
//! error, the VM refunds the unexecuted suffix of the hoisted block, materializes
//! the register frame back to `var_values`, and cold-replays the exact failing step
//! in the reference bytecode evaluator for 100% bit-exact spans, messages, and fuel.

use super::opcodes::{BinKind, BytecodeChunk, CmpKind, Op, WorldGetKind, WorldSetKind};
use crate::script_vm::compiler::{EntityBuiltin, MathBuiltin};

/// Unboxed register bank classification for a bytecode local slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum RegKind {
    Float = 0,
    Int = 1,
    Bool = 2,
    Any = 3,
}

/// Compile-time mapping from a bytecode local slot index to its typed register bank + index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SlotMapping {
    pub(crate) kind: RegKind,
    pub(crate) reg: u16,
}

/// Cold side-table metadata aligned 1:1 with [`RegChunk::ops`].
///
/// Never touched on the hot execution path; read only on fuel exhaustion, runtime
/// errors, or monomorphic type-guard deoptimization to cold-replay the exact failing
/// instruction in the reference bytecode VM.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RegOpCold {
    /// Stack-depth-0 bytecode IP in [`BytecodeChunk::ops`] corresponding to this op's statement/step.
    pub(crate) bc_ip: u16,
    /// Hoisted fuel remaining in the enclosing basic block BEFORE this op executes.
    /// Adding this back to `fuel` restores the exact fuel budget right before `bc_ip`.
    pub(crate) fuel_refund_before: u16,
}

/// Compact 8-byte typed unboxed register instruction (`Copy`, zero heap pointers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegOp {
    /// Hoisted basic-block fuel check: subtracts `cost` once at block entry.
    /// On `fuel < cost`, cold-replays from `bc_ip` with exact per-op accounting.
    BlockFuel {
        cost: u16,
        bc_ip: u16,
    },

    // --- Unboxed f64 ops ---
    LoadConstF64 {
        dst: u16,
        c: u16,
    },
    CopyF64 {
        dst: u16,
        src: u16,
    },
    AddF64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    SubF64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    MulF64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    DivF64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    AddF64Const {
        dst: u8,
        src: u8,
        c: u16,
    },
    SubF64Const {
        dst: u8,
        src: u8,
        c: u16,
    },
    MulF64Const {
        dst: u8,
        src: u8,
        c: u16,
    },
    DivF64Const {
        dst: u8,
        src: u8,
        c: u16,
    },
    ConstSubF64 {
        dst: u8,
        c: u16,
        src: u8,
    },
    ConstDivF64 {
        dst: u8,
        c: u16,
        src: u8,
    },
    /// Monomorphic mixed `i64 <Add|Sub|Mul|Div> f64_const -> f64`.
    BinI64F64Const {
        kind: BinKind,
        dst_f: u8,
        src_i: u8,
        c: u16,
    },
    AddMulF64 {
        dst: u8,
        acc: u8,
        a: u8,
        b: u8,
    },
    SubMulF64 {
        dst: u8,
        acc: u8,
        a: u8,
        b: u8,
    },
    AddMulF64Const {
        dst: u8,
        acc: u8,
        src: u8,
        c: u16,
    },
    SubMulF64Const {
        dst: u8,
        acc: u8,
        src: u8,
        c: u16,
    },
    SumSqF64 {
        dst: u8,
        x: u8,
        y: u8,
    },
    Math1F64 {
        builtin: MathBuiltin,
        dst: u16,
        src: u16,
    },
    CmpF64 {
        kind: CmpKind,
        dst_b: u8,
        a: u8,
        b: u8,
    },
    CmpF64Const {
        kind: CmpKind,
        dst_b: u8,
        a: u8,
        c: u16,
    },
    JumpIfNotCmpF64 {
        kind: CmpKind,
        a: u8,
        b: u8,
        target: u16,
    },
    JumpIfNotCmpF64Const {
        kind: CmpKind,
        a: u8,
        c: u16,
        target: u16,
    },

    // --- Unboxed i64 ops ---
    LoadConstI64 {
        dst: u16,
        c: u16,
    },
    ImmSubI64 {
        dst: u8,
        src: u8,
        imm: i16,
    },
    CopyI64 {
        dst: u16,
        src: u16,
    },
    AddI64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    SubI64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    MulI64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    DivI64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    RemI64 {
        dst: u8,
        a: u8,
        b: u8,
    },
    AddI64Imm {
        dst: u8,
        src: u8,
        imm: i16,
    },
    SubI64Imm {
        dst: u8,
        src: u8,
        imm: i16,
    },
    MulI64Imm {
        dst: u8,
        src: u8,
        imm: i16,
    },
    RemI64Imm {
        dst: u8,
        src: u8,
        imm: i16,
    },
    IncI64Jump {
        reg: u16,
        imm: i16,
        target: u16,
    },
    DecI64Jump {
        reg: u16,
        imm: i16,
        target: u16,
    },
    AbsI64 {
        dst: u16,
        src: u16,
    },
    CmpI64 {
        kind: CmpKind,
        dst_b: u8,
        a: u8,
        b: u8,
    },
    CmpI64Imm {
        kind: CmpKind,
        dst_b: u8,
        a: u8,
        imm: i16,
    },
    JumpIfNotCmpI64 {
        kind: CmpKind,
        a: u8,
        b: u8,
        target: u16,
    },
    JumpIfNotCmpI64Imm {
        kind: CmpKind,
        a: u8,
        imm: i16,
        target: u16,
    },
    JumpIfBitMaskNeZeroI64 {
        reg: u16,
        mask: i16,
        target: u16,
    },
    JumpIfModNeZeroI64 {
        reg: u16,
        divisor: i16,
        target: u16,
    },
    ForInitConst {
        start: i16,
        end: i16,
        inclusive: bool,
    },
    ForCheckI64 {
        reg: u16,
        end_jump: u16,
    },
    ForStepI64 {
        reg: u16,
        body_start: u16,
    },
    ForCheckAny {
        reg: u16,
        end_jump: u16,
    },
    ForStepAny {
        reg: u16,
        body_start: u16,
    },
    JumpIfBitMaskNeZeroAny {
        reg: u16,
        mask: i16,
        target: u16,
    },
    JumpIfModNeZeroAny {
        reg: u16,
        divisor: i16,
        target: u16,
    },
    ForPop,

    // --- Unboxed bool ops ---
    LoadBool {
        dst: u16,
        val: bool,
    },
    CopyBool {
        dst: u16,
        src: u16,
    },
    JumpIfFalseBool {
        reg: u16,
        target: u16,
    },
    JumpIfTrueBool {
        reg: u16,
        target: u16,
    },

    // --- Boxed Any slot ops ---
    LoadNullAny {
        dst: u16,
    },
    LoadLitStrAny {
        dst: u16,
        str_idx: u16,
    },
    CopyAny {
        dst: u16,
        src: u16,
    },
    JumpIfAnyNull {
        reg: u16,
        target: u16,
    },
    JumpIfAnyNotNull {
        reg: u16,
        target: u16,
    },

    // --- Typed host / entity / world fast-path ops ---
    GetDtF64 {
        dst: u16,
    },
    GetTickI64 {
        dst: u16,
    },
    GetPosAxisF64 {
        axis: u8,
        dst: u16,
    },
    GetRotationF64 {
        dst: u16,
    },
    GetPosAny {
        dst: u16,
    },
    FieldAnyToF64 {
        axis: u8,
        dst_f: u16,
        src_any: u16,
    },
    LoadWorldGetF64 {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        default_c: u16,
    },
    LoadWorldGetI64 {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        default_imm: i16,
    },
    LoadWorldGetBool {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        default_b: bool,
    },
    StoreWorldSetF64 {
        kind: WorldSetKind,
        key_idx: u16,
        src: u16,
    },
    StoreWorldSetI64 {
        kind: WorldSetKind,
        key_idx: u16,
        src: u16,
    },
    StoreWorldSetBool {
        kind: WorldSetKind,
        key_idx: u16,
        src: u16,
    },
    StoreWorldSetAny {
        kind: WorldSetKind,
        key_idx: u16,
        src: u16,
    },
    StoreWorldSetConstI64 {
        kind: WorldSetKind,
        key_idx: u16,
        imm: i16,
    },
    StoreWorldSetConstF64 {
        kind: WorldSetKind,
        key_idx: u16,
        c: u16,
    },
    StoreWorldSetConstBool {
        kind: WorldSetKind,
        key_idx: u16,
        val: bool,
    },
    JumpIfCooldownNotReady {
        key_idx: u16,
        interval: u16,
        target: u16,
    },
    FindByLabelLit {
        dst_any: u16,
        label_idx: u16,
    },
    FindNearestLit {
        dst_any: u8,
        prefix_idx: u16,
        radius_c: u16,
    },

    // --- Control flow & hybrid bytecode statement fallback ---
    Jump(u16),
    ReturnNull,
    ReturnF64(u16),
    ReturnI64(u16),
    ReturnBool(u16),
    ReturnAny(u16),
    /// Execute a stack-depth-0 bytecode subrange `[start_ip..end_ip)` directly in the
    /// reference bytecode evaluator (with its own exact fuel accounting).
    ExecBcRange {
        start_ip: u16,
        end_ip: u16,
    },
}

/// Compiled typed unboxed register chunk attached to a [`BytecodeChunk`].
#[derive(Clone, Debug)]
pub(crate) struct RegChunk {
    pub(crate) ops: Vec<RegOp>,
    pub(crate) cold: Vec<RegOpCold>,
    pub(crate) slot_map: Vec<SlotMapping>,
    pub(crate) f64_count: u16,
    pub(crate) i64_count: u16,
    pub(crate) bool_count: u16,
    pub(crate) any_count: u16,
    #[cfg(test)]
    pub(crate) hoisted_block_count: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InferType {
    Unassigned,
    Float,
    Int,
    Bool,
    Any,
}

impl InferType {
    #[inline]
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unassigned, x) | (x, Self::Unassigned) => x,
            (a, b) if a == b => a,
            _ => Self::Any,
        }
    }

    #[inline]
    fn into_reg_kind(self) -> RegKind {
        match self {
            Self::Float => RegKind::Float,
            Self::Int => RegKind::Int,
            Self::Bool => RegKind::Bool,
            Self::Unassigned | Self::Any => RegKind::Any,
        }
    }
}

/// Exact static fuel cost of a bytecode `Op`, matching `eval/expr.rs`.
/// Returns `None` for conditional-fuel loop ops (`ForCheck`, `ForStep`).
pub(crate) fn bytecode_op_static_fuel(op: Op) -> Option<u16> {
    Some(match op {
        Op::ForCheck { .. } | Op::ForStep { .. } => return None,
        Op::Fuel1
        | Op::NegLitInt(_)
        | Op::NegLitFloat(_)
        | Op::NotLitBool(_)
        | Op::LoadSlot(_)
        | Op::StoreNullFuel(_)
        | Op::StoreBoolFuel(..)
        | Op::StoreIntFuel(..)
        | Op::StoreFloatFuel(..)
        | Op::StoreLitStrFuel(..)
        | Op::ForInitConst { .. }
        | Op::UnknownIdent(_)
        | Op::CallUserFnFuel(..)
        | Op::CallMathFuel(..)
        | Op::CallGeometryFuel(..)
        | Op::CallEntityFuel(..)
        | Op::CallWorldFuel(..)
        | Op::CallUnknownFuel(..)
        | Op::CallEntity0Fuel(_)
        | Op::CallWorldLit1Fuel(..)
        | Op::CallWorldGetLit2Fuel(..)
        | Op::CallWorldSetLit2Fuel(..)
        | Op::PushWorldGetLitFloat { .. }
        | Op::PushWorldGetLitSmallInt { .. }
        | Op::PushWorldGetLitBool { .. } => 1,
        Op::FuelN(n) => u16::from(n),
        Op::StoreCopySlotFuel(..)
        | Op::BinSlotFloat { .. }
        | Op::BinFloatSlot { .. }
        | Op::BinSlotSmallInt { .. }
        | Op::FieldSlot { .. }
        | Op::JumpIfSlotFalseFuel(..)
        | Op::JumpIfCooldownNotReady { .. }
        | Op::CallUserFnToFuel { .. }
        | Op::CallMath1Slot(..)
        | Op::CallEntityPopFuel(..)
        | Op::CallWorldPopFuel(..)
        | Op::StoreEntity0Fuel(..)
        | Op::StoreFindByLabelLit { .. }
        | Op::StoreFindNearestLit { .. }
        | Op::StoreInputAxisLit { .. }
        | Op::StoreWorldGetLitSmallInt { .. }
        | Op::StoreWorldGetLitFloat { .. }
        | Op::StoreWorldGetLitBool { .. }
        | Op::StoreWorldGetLitStr { .. }
        | Op::StoreWorldGetLitNull { .. }
        | Op::WorldSetLitSmallInt { .. }
        | Op::WorldSetLitFloat { .. }
        | Op::WorldSetLitBool { .. }
        | Op::ReturnSlotFuel(_) => 2,
        Op::BinSlots { .. }
        | Op::IncSlot(..)
        | Op::DecSlot(..)
        | Op::IncSlotJump { .. }
        | Op::DecSlotJump { .. }
        | Op::StoreBinSlotFloat { .. }
        | Op::StoreBinFloatSlot { .. }
        | Op::StoreBinSlotSmallInt { .. }
        | Op::StoreBinSmallIntSlot { .. }
        | Op::StoreFieldSlot { .. }
        | Op::JumpIfSlotTrueFuel(..)
        | Op::JumpIfSlotNull(..)
        | Op::JumpIfSlotNotNull(..)
        | Op::JumpIfNotCmpSlotSmallInt { .. }
        | Op::JumpIfNotCmpSlotFloat { .. }
        | Op::CallUserFn2Slots { .. }
        | Op::StoreMath1Slot { .. }
        | Op::PushTickTimesDtFuel
        | Op::WorldSetLitSlot { .. } => 3,
        Op::StoreBinSlots { .. }
        | Op::JumpIfNotCmpSlots { .. }
        | Op::JumpIfSlotModNeZero { .. }
        | Op::JumpIfSlotBitMaskNeZero { .. }
        | Op::CallUserFn2SlotsTo { .. }
        | Op::CallUserFn3Slots { .. }
        | Op::ReturnVec2Slots(..) => 4,
        Op::AddMulSlotFloatTo { .. }
        | Op::SubMulSlotFloatTo { .. }
        | Op::CallUserFn3SlotsTo { .. } => 5,
        Op::AddMulSlotsTo { .. } | Op::SubMulSlotsTo { .. } => 6,
        Op::SumSqSlotsTo { .. } => 8,
        _ => 0,
    })
}

/// Net stack depth change (`arg_stack.len()` after - before) for a single bytecode `Op`.
fn op_stack_delta(op: Op) -> i32 {
    match op {
        Op::PushNull
        | Op::PushBool(_)
        | Op::PushSmallInt(_)
        | Op::PushInt(_)
        | Op::PushFloat(_)
        | Op::PushLitStr(_)
        | Op::NegLitInt(_)
        | Op::NegLitFloat(_)
        | Op::NotLitBool(_)
        | Op::LoadSlot(_)
        | Op::BinSlotFloat { .. }
        | Op::BinFloatSlot { .. }
        | Op::BinSlotSmallInt { .. }
        | Op::BinSlots { .. }
        | Op::FieldSlot { .. }
        | Op::CallUserFn2Slots { .. }
        | Op::CallUserFn3Slots { .. }
        | Op::CallMath1Slot(..)
        | Op::CallEntity0Fuel(_)
        | Op::PushTickTimesDtFuel
        | Op::CallWorldLit1Fuel(..)
        | Op::PushWorldGetLitFloat { .. }
        | Op::PushWorldGetLitSmallInt { .. }
        | Op::PushWorldGetLitBool { .. } => 1,

        Op::StoreSlot(_)
        | Op::Pop
        | Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div
        | Op::Rem
        | Op::Eq
        | Op::Ne
        | Op::Lt
        | Op::Le
        | Op::Gt
        | Op::Ge
        | Op::AddSlotStackTo { .. }
        | Op::SubSlotStackTo { .. }
        | Op::MulSlotStackTo { .. }
        | Op::JumpIfFalse(_)
        | Op::JumpIfFalseWhile(_)
        | Op::JumpIfNotCmpSlotStack { .. }
        | Op::JumpIfNeSmallInt(..)
        | Op::JumpIfEqSmallInt(..)
        | Op::WorldSetLitPop(..)
        | Op::Return
        | Op::AssignUnknown(_) => -1,

        Op::AddStoreSlot(_)
        | Op::SubStoreSlot(_)
        | Op::MulStoreSlot(_)
        | Op::JumpIfNotCmp(..)
        | Op::ForInit(_) => -2,

        Op::CallUserFn(_, argc)
        | Op::CallUserFnFuel(_, argc)
        | Op::CallMath(_, argc)
        | Op::CallMathFuel(_, argc)
        | Op::CallGeometry(_, argc)
        | Op::CallGeometryFuel(_, argc)
        | Op::CallEntity(_, argc)
        | Op::CallEntityFuel(_, argc)
        | Op::CallWorld(_, argc)
        | Op::CallWorldFuel(_, argc)
        | Op::CallUnknown(_, argc)
        | Op::CallUnknownFuel(_, argc) => 1 - i32::from(argc),

        Op::CallUserFnTo { argc, .. }
        | Op::CallUserFnToFuel { argc, .. }
        | Op::CallEntityPop(_, argc)
        | Op::CallEntityPopFuel(_, argc)
        | Op::CallWorldPop(_, argc)
        | Op::CallWorldPopFuel(_, argc) => -i32::from(argc),

        _ => 0,
    }
}

/// Extract jump target IP (if any) of a bytecode `Op`.
fn op_jump_target(op: Op) -> Option<u16> {
    match op {
        Op::Jump(t)
        | Op::JumpIfFalse(t)
        | Op::JumpIfFalseWhile(t)
        | Op::JumpIfSlotFalseFuel(_, t)
        | Op::JumpIfSlotTrueFuel(_, t)
        | Op::JumpIfSlotNull(_, t)
        | Op::JumpIfSlotNotNull(_, t)
        | Op::JumpIfNotCmp(_, t)
        | Op::JumpIfNeSmallInt(_, t)
        | Op::JumpIfEqSmallInt(_, t)
        | Op::AndShortCircuit(t)
        | Op::OrShortCircuit(t) => Some(t),
        Op::JumpIfNotCmpSlotSmallInt { target, .. }
        | Op::JumpIfNotCmpSlotFloat { target, .. }
        | Op::JumpIfNotCmpSlots { target, .. }
        | Op::JumpIfSlotModNeZero { target, .. }
        | Op::JumpIfSlotBitMaskNeZero { target, .. }
        | Op::JumpIfNotCmpSlotStack { target, .. }
        | Op::JumpIfCooldownNotReady { target, .. }
        | Op::IncSlotJump { target, .. }
        | Op::DecSlotJump { target, .. } => Some(target),
        Op::ForCheck { end_jump, .. } => Some(end_jump),
        Op::ForStep { body_start, .. } => Some(body_start),
        _ => None,
    }
}

fn infer_bin_type(kind: BinKind, a: InferType, b: InferType) -> InferType {
    match kind {
        BinKind::Eq | BinKind::Ne | BinKind::Lt | BinKind::Le | BinKind::Gt | BinKind::Ge => {
            InferType::Bool
        }
        BinKind::Add | BinKind::Sub | BinKind::Mul | BinKind::Div => match (a, b) {
            (InferType::Float, InferType::Float)
            | (InferType::Float, InferType::Int)
            | (InferType::Int, InferType::Float) => InferType::Float,
            (InferType::Int, InferType::Int) => InferType::Int,
            _ => InferType::Any,
        },
        BinKind::Rem => match (a, b) {
            (InferType::Int, InferType::Int) => InferType::Int,
            _ => InferType::Any,
        },
    }
}

fn infer_slot_types(chunk: &BytecodeChunk) -> Vec<InferType> {
    let n_slots = chunk.slot_count as usize;
    let mut types = vec![InferType::Unassigned; n_slots];
    for t in types.iter_mut().take(chunk.param_count as usize) {
        *t = InferType::Any;
    }

    for _pass in 0..4 {
        let mut changed = false;
        macro_rules! join_slot {
            ($slot:expr, $ty:expr) => {{
                let idx = ($slot) as usize;
                let next = types[idx].join($ty);
                if next != types[idx] {
                    types[idx] = next;
                    changed = true;
                }
            }};
        }

        for &op in &chunk.ops {
            match op {
                Op::StoreFloatFuel(s, _) | Op::StoreFieldSlot { dst: s, .. } => {
                    join_slot!(s, InferType::Float)
                }
                Op::StoreInputAxisLit { dst, .. } => join_slot!(u16::from(dst), InferType::Float),
                Op::StoreIntFuel(s, _)
                | Op::ForCheck { slot: s, .. }
                | Op::ForStep { slot: s, .. } => join_slot!(s, InferType::Int),
                Op::StoreBoolFuel(s, _) => join_slot!(s, InferType::Bool),
                Op::StoreNullFuel(s)
                | Op::StoreLitStrFuel(s, _)
                | Op::StoreFindByLabelLit { dst: s, .. } => join_slot!(s, InferType::Any),
                Op::StoreWorldGetLitStr { dst, .. }
                | Op::StoreWorldGetLitNull { dst, .. }
                | Op::StoreFindNearestLit { dst, .. } => join_slot!(u16::from(dst), InferType::Any),
                Op::StoreCopySlotFuel(dst, src) => {
                    let st = types[src as usize];
                    join_slot!(dst, st);
                }
                Op::StoreWorldGetLitFloat { dst, .. } => {
                    join_slot!(u16::from(dst), InferType::Float)
                }
                Op::StoreWorldGetLitSmallInt { dst, .. } => {
                    join_slot!(u16::from(dst), InferType::Int)
                }
                Op::StoreWorldGetLitBool { dst, .. } => {
                    join_slot!(u16::from(dst), InferType::Bool)
                }
                Op::StoreEntity0Fuel(b, dst) => {
                    let ty = match b {
                        EntityBuiltin::Dt
                        | EntityBuiltin::GetPosX
                        | EntityBuiltin::GetPosY
                        | EntityBuiltin::GetPosZ
                        | EntityBuiltin::GetRotation => InferType::Float,
                        EntityBuiltin::Tick | EntityBuiltin::EntityCount => InferType::Int,
                        _ => InferType::Any,
                    };
                    join_slot!(dst, ty);
                }
                Op::StoreMath1Slot { builtin, dst, slot } => {
                    let ty = match builtin {
                        MathBuiltin::Abs => match types[slot as usize] {
                            InferType::Int => InferType::Int,
                            InferType::Float => InferType::Float,
                            _ => InferType::Any,
                        },
                        MathBuiltin::Sin
                        | MathBuiltin::Cos
                        | MathBuiltin::Tan
                        | MathBuiltin::Sqrt
                        | MathBuiltin::Floor
                        | MathBuiltin::Ceil
                        | MathBuiltin::Round
                        | MathBuiltin::EaseIn
                        | MathBuiltin::EaseOut
                        | MathBuiltin::EaseInOut
                        | MathBuiltin::Sign
                        | MathBuiltin::Fract
                        | MathBuiltin::DegToRad
                        | MathBuiltin::RadToDeg => InferType::Float,
                        _ => InferType::Any,
                    };
                    join_slot!(dst, ty);
                }
                Op::IncSlot(s, _)
                | Op::DecSlot(s, _)
                | Op::IncSlotJump { slot: s, .. }
                | Op::DecSlotJump { slot: s, .. } => {
                    let ty = match types[s as usize] {
                        InferType::Int => InferType::Int,
                        InferType::Float => InferType::Float,
                        InferType::Unassigned => InferType::Unassigned,
                        _ => InferType::Any,
                    };
                    join_slot!(s, ty);
                }
                Op::StoreBinSlotFloat {
                    kind, dst, slot, ..
                }
                | Op::StoreBinFloatSlot {
                    kind, dst, slot, ..
                } => {
                    let st = types[slot as usize];
                    let ty = if st == InferType::Unassigned {
                        InferType::Unassigned
                    } else {
                        infer_bin_type(kind, st, InferType::Float)
                    };
                    join_slot!(dst, ty);
                }
                Op::StoreBinSlotSmallInt {
                    kind, dst, slot, ..
                }
                | Op::StoreBinSmallIntSlot {
                    kind, dst, slot, ..
                } => {
                    let st = types[slot as usize];
                    let ty = if st == InferType::Unassigned {
                        InferType::Unassigned
                    } else {
                        infer_bin_type(kind, st, InferType::Int)
                    };
                    join_slot!(dst, ty);
                }
                Op::StoreBinSlots {
                    kind,
                    dst,
                    lhs,
                    rhs,
                } => {
                    let lt = types[lhs as usize];
                    let rt = types[rhs as usize];
                    let ty = if lt == InferType::Unassigned || rt == InferType::Unassigned {
                        InferType::Unassigned
                    } else {
                        infer_bin_type(kind, lt, rt)
                    };
                    join_slot!(dst, ty);
                }
                Op::AddMulSlotFloatTo {
                    dst, acc, mul_slot, ..
                }
                | Op::SubMulSlotFloatTo {
                    dst, acc, mul_slot, ..
                } => {
                    let at = types[acc as usize];
                    let mt = types[mul_slot as usize];
                    let ty = match (at, mt) {
                        (InferType::Float, InferType::Float)
                        | (InferType::Float, InferType::Int)
                        | (InferType::Int, InferType::Float)
                        | (InferType::Int, InferType::Int) => InferType::Float,
                        (InferType::Unassigned, _) | (_, InferType::Unassigned) => {
                            InferType::Unassigned
                        }
                        _ => InferType::Any,
                    };
                    join_slot!(u16::from(dst), ty);
                }
                Op::AddMulSlotsTo {
                    dst,
                    acc,
                    mul_lhs,
                    mul_rhs,
                }
                | Op::SubMulSlotsTo {
                    dst,
                    acc,
                    mul_lhs,
                    mul_rhs,
                } => {
                    let at = types[acc as usize];
                    let lt = types[mul_lhs as usize];
                    let rt = types[mul_rhs as usize];
                    let ty = if at == InferType::Float
                        && lt == InferType::Float
                        && rt == InferType::Float
                    {
                        InferType::Float
                    } else if at == InferType::Int && lt == InferType::Int && rt == InferType::Int {
                        InferType::Int
                    } else if at == InferType::Unassigned
                        || lt == InferType::Unassigned
                        || rt == InferType::Unassigned
                    {
                        InferType::Unassigned
                    } else {
                        InferType::Any
                    };
                    join_slot!(u16::from(dst), ty);
                }
                Op::SumSqSlotsTo { dst, x, y } => {
                    let xt = types[x as usize];
                    let yt = types[y as usize];
                    let ty = if xt == InferType::Float && yt == InferType::Float {
                        InferType::Float
                    } else if xt == InferType::Unassigned || yt == InferType::Unassigned {
                        InferType::Unassigned
                    } else {
                        InferType::Any
                    };
                    join_slot!(u16::from(dst), ty);
                }
                // Stack-based stores: conservatively mark Any so `ExecBcRange` reload never mismatches.
                Op::StoreSlot(s)
                | Op::AddStoreSlot(s)
                | Op::SubStoreSlot(s)
                | Op::MulStoreSlot(s)
                | Op::AddSlotStackTo { dst: s, .. }
                | Op::SubSlotStackTo { dst: s, .. }
                | Op::MulSlotStackTo { dst: s, .. }
                | Op::CallUserFnTo { dst: s, .. }
                | Op::CallUserFnToFuel { dst: s, .. } => join_slot!(s, InferType::Any),
                Op::CallUserFn2SlotsTo { dst, .. } | Op::CallUserFn3SlotsTo { dst, .. } => {
                    join_slot!(u16::from(dst), InferType::Any);
                }
                _ => {}
            }
        }
        if !changed {
            break;
        }
    }
    types
}

/// Intermediate lowered op before basic-block fuel hoisting and jump patching.
struct PreRegOp {
    op: RegOp,
    bc_ip: u16,
    /// Bytecode jump target IP (if this op is a jump/branch/ForCheck/ForStep).
    bc_target: Option<u16>,
    /// Exact static fuel cost of this op (0 for `ForCheckI64`/`ForStepI64`/`ExecBcRange`).
    fuel_cost: u16,
    /// True iff this op cannot be folded into a hoisted `BlockFuel` (e.g. `ForCheck`, `ForStep`, `ExecBcRange`).
    is_barrier: bool,
    /// True iff control flow may leave or return at this op (ends the current hoisted basic block).
    ends_block: bool,
}

fn is_reg_math1_f64(b: MathBuiltin) -> bool {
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
    )
}

/// Try to lower a single stack-depth-0 bytecode op into a monomorphic typed `RegOp`.
fn lower_single_op(op: Op, bc_ip: u16, slot_map: &[SlotMapping]) -> Option<PreRegOp> {
    let fuel_cost = bytecode_op_static_fuel(op).unwrap_or(0);
    let sm = |s: u16| slot_map[s as usize];
    let u8_reg = |r: u16| u8::try_from(r).ok();

    let (reg_op, bc_target, is_barrier, ends_block) = match op {
        Op::StoreFloatFuel(s, c) if sm(s).kind == RegKind::Float => (
            RegOp::LoadConstF64 { dst: sm(s).reg, c },
            None,
            false,
            false,
        ),
        Op::StoreIntFuel(s, c) if sm(s).kind == RegKind::Int => (
            RegOp::LoadConstI64 { dst: sm(s).reg, c },
            None,
            false,
            false,
        ),
        Op::StoreBoolFuel(s, val) if sm(s).kind == RegKind::Bool => (
            RegOp::LoadBool {
                dst: sm(s).reg,
                val,
            },
            None,
            false,
            false,
        ),
        Op::StoreNullFuel(s) if sm(s).kind == RegKind::Any => {
            (RegOp::LoadNullAny { dst: sm(s).reg }, None, false, false)
        }
        Op::StoreLitStrFuel(s, str_idx) if sm(s).kind == RegKind::Any => (
            RegOp::LoadLitStrAny {
                dst: sm(s).reg,
                str_idx,
            },
            None,
            false,
            false,
        ),
        Op::StoreCopySlotFuel(dst, src) => match (sm(dst), sm(src)) {
            (
                SlotMapping {
                    kind: RegKind::Float,
                    reg: d,
                },
                SlotMapping {
                    kind: RegKind::Float,
                    reg: s,
                },
            ) => (RegOp::CopyF64 { dst: d, src: s }, None, false, false),
            (
                SlotMapping {
                    kind: RegKind::Int,
                    reg: d,
                },
                SlotMapping {
                    kind: RegKind::Int,
                    reg: s,
                },
            ) => (RegOp::CopyI64 { dst: d, src: s }, None, false, false),
            (
                SlotMapping {
                    kind: RegKind::Bool,
                    reg: d,
                },
                SlotMapping {
                    kind: RegKind::Bool,
                    reg: s,
                },
            ) => (RegOp::CopyBool { dst: d, src: s }, None, false, false),
            (
                SlotMapping {
                    kind: RegKind::Any,
                    reg: d,
                },
                SlotMapping {
                    kind: RegKind::Any,
                    reg: s,
                },
            ) => (RegOp::CopyAny { dst: d, src: s }, None, false, false),
            _ => return None,
        },
        Op::IncSlot(slot, imm) if sm(slot).kind == RegKind::Int => {
            let r = u8_reg(sm(slot).reg)?;
            (
                RegOp::AddI64Imm {
                    dst: r,
                    src: r,
                    imm,
                },
                None,
                false,
                false,
            )
        }
        Op::DecSlot(slot, imm) if sm(slot).kind == RegKind::Int => {
            let r = u8_reg(sm(slot).reg)?;
            (
                RegOp::SubI64Imm {
                    dst: r,
                    src: r,
                    imm,
                },
                None,
                false,
                false,
            )
        }
        Op::IncSlotJump { slot, imm, target } if sm(slot).kind == RegKind::Int => (
            RegOp::IncI64Jump {
                reg: sm(slot).reg,
                imm,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::DecSlotJump { slot, imm, target } if sm(slot).kind == RegKind::Int => (
            RegOp::DecI64Jump {
                reg: sm(slot).reg,
                imm,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::StoreBinSlotFloat {
            kind,
            dst,
            slot,
            float_idx,
        } => {
            let dm = sm(dst);
            let sm_src = sm(slot);
            let d = u8_reg(dm.reg)?;
            let s = u8_reg(sm_src.reg)?;
            if sm_src.kind == RegKind::Int
                && dm.kind == RegKind::Float
                && matches!(
                    kind,
                    BinKind::Add | BinKind::Sub | BinKind::Mul | BinKind::Div
                )
            {
                return Some(PreRegOp {
                    op: RegOp::BinI64F64Const {
                        kind,
                        dst_f: d,
                        src_i: s,
                        c: float_idx,
                    },
                    bc_ip,
                    bc_target: None,
                    fuel_cost,
                    is_barrier: false,
                    ends_block: false,
                });
            }
            if sm_src.kind != RegKind::Float {
                return None;
            }
            let rop = match (kind, dm.kind) {
                (BinKind::Add, RegKind::Float) => RegOp::AddF64Const {
                    dst: d,
                    src: s,
                    c: float_idx,
                },
                (BinKind::Sub, RegKind::Float) => RegOp::SubF64Const {
                    dst: d,
                    src: s,
                    c: float_idx,
                },
                (BinKind::Mul, RegKind::Float) => RegOp::MulF64Const {
                    dst: d,
                    src: s,
                    c: float_idx,
                },
                (BinKind::Div, RegKind::Float) => RegOp::DivF64Const {
                    dst: d,
                    src: s,
                    c: float_idx,
                },
                (BinKind::Eq, RegKind::Bool) => RegOp::CmpF64Const {
                    kind: CmpKind::Eq,
                    dst_b: d,
                    a: s,
                    c: float_idx,
                },
                (BinKind::Ne, RegKind::Bool) => RegOp::CmpF64Const {
                    kind: CmpKind::Ne,
                    dst_b: d,
                    a: s,
                    c: float_idx,
                },
                (BinKind::Lt, RegKind::Bool) => RegOp::CmpF64Const {
                    kind: CmpKind::Lt,
                    dst_b: d,
                    a: s,
                    c: float_idx,
                },
                (BinKind::Le, RegKind::Bool) => RegOp::CmpF64Const {
                    kind: CmpKind::Le,
                    dst_b: d,
                    a: s,
                    c: float_idx,
                },
                (BinKind::Gt, RegKind::Bool) => RegOp::CmpF64Const {
                    kind: CmpKind::Gt,
                    dst_b: d,
                    a: s,
                    c: float_idx,
                },
                (BinKind::Ge, RegKind::Bool) => RegOp::CmpF64Const {
                    kind: CmpKind::Ge,
                    dst_b: d,
                    a: s,
                    c: float_idx,
                },
                _ => return None,
            };
            (rop, None, false, false)
        }
        Op::StoreBinFloatSlot {
            kind,
            dst,
            float_idx,
            slot,
        } => {
            let dm = sm(dst);
            let sm_src = sm(slot);
            if sm_src.kind != RegKind::Float || dm.kind != RegKind::Float {
                return None;
            }
            let d = u8_reg(dm.reg)?;
            let s = u8_reg(sm_src.reg)?;
            let rop = match kind {
                BinKind::Add => RegOp::AddF64Const {
                    dst: d,
                    src: s,
                    c: float_idx,
                },
                BinKind::Mul => RegOp::MulF64Const {
                    dst: d,
                    src: s,
                    c: float_idx,
                },
                BinKind::Sub => RegOp::ConstSubF64 {
                    dst: d,
                    c: float_idx,
                    src: s,
                },
                BinKind::Div => RegOp::ConstDivF64 {
                    dst: d,
                    c: float_idx,
                    src: s,
                },
                _ => return None,
            };
            (rop, None, false, false)
        }
        Op::StoreBinSlotSmallInt {
            kind,
            dst,
            slot,
            imm,
        } => {
            let dm = sm(dst);
            let sm_src = sm(slot);
            if sm_src.kind != RegKind::Int {
                return None;
            }
            let d = u8_reg(dm.reg)?;
            let s = u8_reg(sm_src.reg)?;
            let rop = match (kind, dm.kind) {
                (BinKind::Add, RegKind::Int) => RegOp::AddI64Imm {
                    dst: d,
                    src: s,
                    imm,
                },
                (BinKind::Sub, RegKind::Int) => RegOp::SubI64Imm {
                    dst: d,
                    src: s,
                    imm,
                },
                (BinKind::Mul, RegKind::Int) => RegOp::MulI64Imm {
                    dst: d,
                    src: s,
                    imm,
                },
                (BinKind::Rem, RegKind::Int) => RegOp::RemI64Imm {
                    dst: d,
                    src: s,
                    imm,
                },
                (BinKind::Eq, RegKind::Bool) => RegOp::CmpI64Imm {
                    kind: CmpKind::Eq,
                    dst_b: d,
                    a: s,
                    imm,
                },
                (BinKind::Ne, RegKind::Bool) => RegOp::CmpI64Imm {
                    kind: CmpKind::Ne,
                    dst_b: d,
                    a: s,
                    imm,
                },
                (BinKind::Lt, RegKind::Bool) => RegOp::CmpI64Imm {
                    kind: CmpKind::Lt,
                    dst_b: d,
                    a: s,
                    imm,
                },
                (BinKind::Le, RegKind::Bool) => RegOp::CmpI64Imm {
                    kind: CmpKind::Le,
                    dst_b: d,
                    a: s,
                    imm,
                },
                (BinKind::Gt, RegKind::Bool) => RegOp::CmpI64Imm {
                    kind: CmpKind::Gt,
                    dst_b: d,
                    a: s,
                    imm,
                },
                (BinKind::Ge, RegKind::Bool) => RegOp::CmpI64Imm {
                    kind: CmpKind::Ge,
                    dst_b: d,
                    a: s,
                    imm,
                },
                _ => return None,
            };
            (rop, None, false, false)
        }
        Op::StoreBinSmallIntSlot {
            kind,
            dst,
            imm,
            slot,
        } => {
            let dm = sm(dst);
            let sm_src = sm(slot);
            if sm_src.kind != RegKind::Int || dm.kind != RegKind::Int {
                return None;
            }
            let d = u8_reg(dm.reg)?;
            let s = u8_reg(sm_src.reg)?;
            let rop = match kind {
                BinKind::Add => RegOp::AddI64Imm {
                    dst: d,
                    src: s,
                    imm,
                },
                BinKind::Mul => RegOp::MulI64Imm {
                    dst: d,
                    src: s,
                    imm,
                },
                BinKind::Sub => RegOp::ImmSubI64 {
                    dst: d,
                    src: s,
                    imm,
                },
                _ => return None,
            };
            (rop, None, false, false)
        }
        Op::StoreBinSlots {
            kind,
            dst,
            lhs,
            rhs,
        } => {
            let dm = sm(dst);
            let lm = sm(lhs);
            let rm = sm(rhs);
            let d = u8_reg(dm.reg)?;
            let a = u8_reg(lm.reg)?;
            let b = u8_reg(rm.reg)?;
            let rop = match (kind, dm.kind, lm.kind, rm.kind) {
                (BinKind::Add, RegKind::Float, RegKind::Float, RegKind::Float) => {
                    RegOp::AddF64 { dst: d, a, b }
                }
                (BinKind::Sub, RegKind::Float, RegKind::Float, RegKind::Float) => {
                    RegOp::SubF64 { dst: d, a, b }
                }
                (BinKind::Mul, RegKind::Float, RegKind::Float, RegKind::Float) => {
                    RegOp::MulF64 { dst: d, a, b }
                }
                (BinKind::Div, RegKind::Float, RegKind::Float, RegKind::Float) => {
                    RegOp::DivF64 { dst: d, a, b }
                }
                (BinKind::Add, RegKind::Int, RegKind::Int, RegKind::Int) => {
                    RegOp::AddI64 { dst: d, a, b }
                }
                (BinKind::Sub, RegKind::Int, RegKind::Int, RegKind::Int) => {
                    RegOp::SubI64 { dst: d, a, b }
                }
                (BinKind::Mul, RegKind::Int, RegKind::Int, RegKind::Int) => {
                    RegOp::MulI64 { dst: d, a, b }
                }
                (BinKind::Div, RegKind::Int, RegKind::Int, RegKind::Int) => {
                    RegOp::DivI64 { dst: d, a, b }
                }
                (BinKind::Rem, RegKind::Int, RegKind::Int, RegKind::Int) => {
                    RegOp::RemI64 { dst: d, a, b }
                }
                (BinKind::Eq, RegKind::Bool, RegKind::Float, RegKind::Float) => RegOp::CmpF64 {
                    kind: CmpKind::Eq,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Ne, RegKind::Bool, RegKind::Float, RegKind::Float) => RegOp::CmpF64 {
                    kind: CmpKind::Ne,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Lt, RegKind::Bool, RegKind::Float, RegKind::Float) => RegOp::CmpF64 {
                    kind: CmpKind::Lt,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Le, RegKind::Bool, RegKind::Float, RegKind::Float) => RegOp::CmpF64 {
                    kind: CmpKind::Le,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Gt, RegKind::Bool, RegKind::Float, RegKind::Float) => RegOp::CmpF64 {
                    kind: CmpKind::Gt,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Ge, RegKind::Bool, RegKind::Float, RegKind::Float) => RegOp::CmpF64 {
                    kind: CmpKind::Ge,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Eq, RegKind::Bool, RegKind::Int, RegKind::Int) => RegOp::CmpI64 {
                    kind: CmpKind::Eq,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Ne, RegKind::Bool, RegKind::Int, RegKind::Int) => RegOp::CmpI64 {
                    kind: CmpKind::Ne,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Lt, RegKind::Bool, RegKind::Int, RegKind::Int) => RegOp::CmpI64 {
                    kind: CmpKind::Lt,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Le, RegKind::Bool, RegKind::Int, RegKind::Int) => RegOp::CmpI64 {
                    kind: CmpKind::Le,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Gt, RegKind::Bool, RegKind::Int, RegKind::Int) => RegOp::CmpI64 {
                    kind: CmpKind::Gt,
                    dst_b: d,
                    a,
                    b,
                },
                (BinKind::Ge, RegKind::Bool, RegKind::Int, RegKind::Int) => RegOp::CmpI64 {
                    kind: CmpKind::Ge,
                    dst_b: d,
                    a,
                    b,
                },
                _ => return None,
            };
            (rop, None, false, false)
        }
        Op::AddMulSlotFloatTo {
            dst,
            acc,
            mul_slot,
            float_idx,
        } => {
            let dm = sm(u16::from(dst));
            let am = sm(u16::from(acc));
            let mm = sm(u16::from(mul_slot));
            if dm.kind != RegKind::Float || am.kind != RegKind::Float || mm.kind != RegKind::Float {
                return None;
            }
            (
                RegOp::AddMulF64Const {
                    dst: u8_reg(dm.reg)?,
                    acc: u8_reg(am.reg)?,
                    src: u8_reg(mm.reg)?,
                    c: float_idx,
                },
                None,
                false,
                false,
            )
        }
        Op::SubMulSlotFloatTo {
            dst,
            acc,
            mul_slot,
            float_idx,
        } => {
            let dm = sm(u16::from(dst));
            let am = sm(u16::from(acc));
            let mm = sm(u16::from(mul_slot));
            if dm.kind != RegKind::Float || am.kind != RegKind::Float || mm.kind != RegKind::Float {
                return None;
            }
            (
                RegOp::SubMulF64Const {
                    dst: u8_reg(dm.reg)?,
                    acc: u8_reg(am.reg)?,
                    src: u8_reg(mm.reg)?,
                    c: float_idx,
                },
                None,
                false,
                false,
            )
        }
        Op::AddMulSlotsTo {
            dst,
            acc,
            mul_lhs,
            mul_rhs,
        } => {
            let dm = sm(u16::from(dst));
            let am = sm(u16::from(acc));
            let lm = sm(u16::from(mul_lhs));
            let rm = sm(u16::from(mul_rhs));
            if dm.kind != RegKind::Float
                || am.kind != RegKind::Float
                || lm.kind != RegKind::Float
                || rm.kind != RegKind::Float
            {
                return None;
            }
            (
                RegOp::AddMulF64 {
                    dst: u8_reg(dm.reg)?,
                    acc: u8_reg(am.reg)?,
                    a: u8_reg(lm.reg)?,
                    b: u8_reg(rm.reg)?,
                },
                None,
                false,
                false,
            )
        }
        Op::SubMulSlotsTo {
            dst,
            acc,
            mul_lhs,
            mul_rhs,
        } => {
            let dm = sm(u16::from(dst));
            let am = sm(u16::from(acc));
            let lm = sm(u16::from(mul_lhs));
            let rm = sm(u16::from(mul_rhs));
            if dm.kind != RegKind::Float
                || am.kind != RegKind::Float
                || lm.kind != RegKind::Float
                || rm.kind != RegKind::Float
            {
                return None;
            }
            (
                RegOp::SubMulF64 {
                    dst: u8_reg(dm.reg)?,
                    acc: u8_reg(am.reg)?,
                    a: u8_reg(lm.reg)?,
                    b: u8_reg(rm.reg)?,
                },
                None,
                false,
                false,
            )
        }
        Op::SumSqSlotsTo { dst, x, y } => {
            let dm = sm(u16::from(dst));
            let xm = sm(u16::from(x));
            let ym = sm(u16::from(y));
            if dm.kind != RegKind::Float || xm.kind != RegKind::Float || ym.kind != RegKind::Float {
                return None;
            }
            (
                RegOp::SumSqF64 {
                    dst: u8_reg(dm.reg)?,
                    x: u8_reg(xm.reg)?,
                    y: u8_reg(ym.reg)?,
                },
                None,
                false,
                false,
            )
        }
        Op::StoreMath1Slot { builtin, dst, slot } => {
            let dm = sm(dst);
            let sm_src = sm(slot);
            if dm.kind == RegKind::Float
                && sm_src.kind == RegKind::Float
                && is_reg_math1_f64(builtin)
            {
                (
                    RegOp::Math1F64 {
                        builtin,
                        dst: dm.reg,
                        src: sm_src.reg,
                    },
                    None,
                    false,
                    false,
                )
            } else if builtin == MathBuiltin::Abs
                && dm.kind == RegKind::Int
                && sm_src.kind == RegKind::Int
            {
                (
                    RegOp::AbsI64 {
                        dst: dm.reg,
                        src: sm_src.reg,
                    },
                    None,
                    false,
                    false,
                )
            } else {
                return None;
            }
        }
        Op::StoreFieldSlot { axis, dst, slot }
            if sm(dst).kind == RegKind::Float && sm(slot).kind == RegKind::Any =>
        {
            (
                RegOp::FieldAnyToF64 {
                    axis,
                    dst_f: sm(dst).reg,
                    src_any: sm(slot).reg,
                },
                None,
                false,
                false,
            )
        }
        Op::StoreEntity0Fuel(b, dst) => {
            let dm = sm(dst);
            let rop = match (b, dm.kind) {
                (EntityBuiltin::Dt, RegKind::Float) => RegOp::GetDtF64 { dst: dm.reg },
                (EntityBuiltin::Tick, RegKind::Int) => RegOp::GetTickI64 { dst: dm.reg },
                (EntityBuiltin::GetPosX, RegKind::Float) => RegOp::GetPosAxisF64 {
                    axis: 0,
                    dst: dm.reg,
                },
                (EntityBuiltin::GetPosY, RegKind::Float) => RegOp::GetPosAxisF64 {
                    axis: 1,
                    dst: dm.reg,
                },
                (EntityBuiltin::GetPosZ, RegKind::Float) => RegOp::GetPosAxisF64 {
                    axis: 2,
                    dst: dm.reg,
                },
                (EntityBuiltin::GetRotation, RegKind::Float) => {
                    RegOp::GetRotationF64 { dst: dm.reg }
                }
                (EntityBuiltin::GetPos, RegKind::Any) => RegOp::GetPosAny { dst: dm.reg },
                _ => return None,
            };
            (rop, None, false, false)
        }
        Op::StoreWorldGetLitFloat {
            kind,
            dst,
            key_idx,
            float_idx,
        } if sm(u16::from(dst)).kind == RegKind::Float => (
            RegOp::LoadWorldGetF64 {
                kind,
                dst: u8_reg(sm(u16::from(dst)).reg)?,
                key_idx,
                default_c: float_idx,
            },
            None,
            false,
            false,
        ),
        Op::StoreWorldGetLitSmallInt {
            kind,
            dst,
            key_idx,
            imm,
        } if sm(u16::from(dst)).kind == RegKind::Int => (
            RegOp::LoadWorldGetI64 {
                kind,
                dst: u8_reg(sm(u16::from(dst)).reg)?,
                key_idx,
                default_imm: imm,
            },
            None,
            false,
            false,
        ),
        Op::StoreWorldGetLitBool {
            kind,
            dst,
            key_idx,
            def,
        } if sm(u16::from(dst)).kind == RegKind::Bool => (
            RegOp::LoadWorldGetBool {
                kind,
                dst: u8_reg(sm(u16::from(dst)).reg)?,
                key_idx,
                default_b: def,
            },
            None,
            false,
            false,
        ),
        Op::WorldSetLitSlot {
            kind,
            key_idx,
            slot,
        } => {
            let sm_src = sm(slot);
            let rop = match sm_src.kind {
                RegKind::Float => RegOp::StoreWorldSetF64 {
                    kind,
                    key_idx,
                    src: sm_src.reg,
                },
                RegKind::Int => RegOp::StoreWorldSetI64 {
                    kind,
                    key_idx,
                    src: sm_src.reg,
                },
                RegKind::Bool => RegOp::StoreWorldSetBool {
                    kind,
                    key_idx,
                    src: sm_src.reg,
                },
                RegKind::Any => RegOp::StoreWorldSetAny {
                    kind,
                    key_idx,
                    src: sm_src.reg,
                },
            };
            (rop, None, false, false)
        }
        Op::WorldSetLitSmallInt { kind, key_idx, imm } => (
            RegOp::StoreWorldSetConstI64 { kind, key_idx, imm },
            None,
            false,
            false,
        ),
        Op::WorldSetLitFloat {
            kind,
            key_idx,
            float_idx,
        } => (
            RegOp::StoreWorldSetConstF64 {
                kind,
                key_idx,
                c: float_idx,
            },
            None,
            false,
            false,
        ),
        Op::WorldSetLitBool { kind, key_idx, val } => (
            RegOp::StoreWorldSetConstBool { kind, key_idx, val },
            None,
            false,
            false,
        ),
        Op::StoreFindByLabelLit { dst, label_idx } if sm(dst).kind == RegKind::Any => (
            RegOp::FindByLabelLit {
                dst_any: sm(dst).reg,
                label_idx,
            },
            None,
            false,
            false,
        ),
        Op::StoreFindNearestLit {
            dst,
            prefix_idx,
            radius_idx,
        } if sm(u16::from(dst)).kind == RegKind::Any => (
            RegOp::FindNearestLit {
                dst_any: u8_reg(sm(u16::from(dst)).reg)?,
                prefix_idx,
                radius_c: radius_idx,
            },
            None,
            false,
            false,
        ),
        Op::Jump(target) => (RegOp::Jump(0), Some(target), false, true),
        Op::JumpIfSlotFalseFuel(slot, target) if sm(slot).kind == RegKind::Bool => (
            RegOp::JumpIfFalseBool {
                reg: sm(slot).reg,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::JumpIfSlotTrueFuel(slot, target) if sm(slot).kind == RegKind::Bool => (
            RegOp::JumpIfTrueBool {
                reg: sm(slot).reg,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::JumpIfSlotNull(slot, target) if sm(slot).kind == RegKind::Any => (
            RegOp::JumpIfAnyNull {
                reg: sm(slot).reg,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::JumpIfSlotNotNull(slot, target) if sm(slot).kind == RegKind::Any => (
            RegOp::JumpIfAnyNotNull {
                reg: sm(slot).reg,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::JumpIfNotCmpSlotSmallInt {
            kind,
            slot,
            imm,
            target,
        } if sm(slot).kind == RegKind::Int => (
            RegOp::JumpIfNotCmpI64Imm {
                kind,
                a: u8_reg(sm(slot).reg)?,
                imm,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::JumpIfNotCmpSlotFloat {
            kind,
            slot,
            float_idx,
            target,
        } if sm(slot).kind == RegKind::Float => (
            RegOp::JumpIfNotCmpF64Const {
                kind,
                a: u8_reg(sm(slot).reg)?,
                c: float_idx,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::JumpIfNotCmpSlots {
            kind,
            lhs,
            rhs,
            target,
        } => {
            let lm = sm(u16::from(lhs));
            let rm = sm(u16::from(rhs));
            let a = u8_reg(lm.reg)?;
            let b = u8_reg(rm.reg)?;
            let rop = match (lm.kind, rm.kind) {
                (RegKind::Float, RegKind::Float) => RegOp::JumpIfNotCmpF64 {
                    kind,
                    a,
                    b,
                    target: 0,
                },
                (RegKind::Int, RegKind::Int) => RegOp::JumpIfNotCmpI64 {
                    kind,
                    a,
                    b,
                    target: 0,
                },
                _ => return None,
            };
            (rop, Some(target), false, true)
        }
        Op::JumpIfSlotBitMaskNeZero { slot, mask, target } => match sm(slot) {
            SlotMapping {
                kind: RegKind::Int,
                reg,
            } => (
                RegOp::JumpIfBitMaskNeZeroI64 {
                    reg,
                    mask,
                    target: 0,
                },
                Some(target),
                false,
                true,
            ),
            SlotMapping {
                kind: RegKind::Any,
                reg,
            } => (
                RegOp::JumpIfBitMaskNeZeroAny {
                    reg,
                    mask,
                    target: 0,
                },
                Some(target),
                false,
                true,
            ),
            _ => return None,
        },
        Op::JumpIfSlotModNeZero {
            slot,
            divisor,
            target,
        } => match sm(slot) {
            SlotMapping {
                kind: RegKind::Int,
                reg,
            } => (
                RegOp::JumpIfModNeZeroI64 {
                    reg,
                    divisor,
                    target: 0,
                },
                Some(target),
                false,
                true,
            ),
            SlotMapping {
                kind: RegKind::Any,
                reg,
            } => (
                RegOp::JumpIfModNeZeroAny {
                    reg,
                    divisor,
                    target: 0,
                },
                Some(target),
                false,
                true,
            ),
            _ => return None,
        },
        Op::JumpIfCooldownNotReady {
            key_idx,
            interval,
            target,
        } => (
            RegOp::JumpIfCooldownNotReady {
                key_idx,
                interval,
                target: 0,
            },
            Some(target),
            false,
            true,
        ),
        Op::ForInitConst {
            start,
            end,
            inclusive,
        } => (
            RegOp::ForInitConst {
                start,
                end,
                inclusive,
            },
            None,
            false,
            true,
        ),
        Op::ForCheck { slot, end_jump } => match sm(slot) {
            SlotMapping {
                kind: RegKind::Int,
                reg,
            } => (
                RegOp::ForCheckI64 { reg, end_jump: 0 },
                Some(end_jump),
                true,
                true,
            ),
            SlotMapping {
                kind: RegKind::Any,
                reg,
            } => (
                RegOp::ForCheckAny { reg, end_jump: 0 },
                Some(end_jump),
                true,
                true,
            ),
            _ => return None,
        },
        Op::ForStep {
            slot, body_start, ..
        } => match sm(slot) {
            SlotMapping {
                kind: RegKind::Int,
                reg,
            } => (
                RegOp::ForStepI64 { reg, body_start: 0 },
                Some(body_start),
                true,
                true,
            ),
            SlotMapping {
                kind: RegKind::Any,
                reg,
            } => (
                RegOp::ForStepAny { reg, body_start: 0 },
                Some(body_start),
                true,
                true,
            ),
            _ => return None,
        },
        Op::ForPop => (RegOp::ForPop, None, false, true),
        Op::ReturnNull => (RegOp::ReturnNull, None, false, true),
        Op::ReturnSlotFuel(s) => {
            let rop = match sm(s) {
                SlotMapping {
                    kind: RegKind::Float,
                    reg,
                } => RegOp::ReturnF64(reg),
                SlotMapping {
                    kind: RegKind::Int,
                    reg,
                } => RegOp::ReturnI64(reg),
                SlotMapping {
                    kind: RegKind::Bool,
                    reg,
                } => RegOp::ReturnBool(reg),
                SlotMapping {
                    kind: RegKind::Any,
                    reg,
                } => RegOp::ReturnAny(reg),
            };
            (rop, None, false, true)
        }
        _ => return None,
    };

    Some(PreRegOp {
        op: reg_op,
        bc_ip,
        bc_target,
        fuel_cost,
        is_barrier,
        ends_block,
    })
}

fn patch_reg_jump(op: &mut RegOp, target: u16) {
    match op {
        RegOp::Jump(dst)
        | RegOp::IncI64Jump { target: dst, .. }
        | RegOp::DecI64Jump { target: dst, .. }
        | RegOp::JumpIfNotCmpF64 { target: dst, .. }
        | RegOp::JumpIfNotCmpF64Const { target: dst, .. }
        | RegOp::JumpIfNotCmpI64 { target: dst, .. }
        | RegOp::JumpIfNotCmpI64Imm { target: dst, .. }
        | RegOp::JumpIfBitMaskNeZeroI64 { target: dst, .. }
        | RegOp::JumpIfModNeZeroI64 { target: dst, .. }
        | RegOp::JumpIfBitMaskNeZeroAny { target: dst, .. }
        | RegOp::JumpIfModNeZeroAny { target: dst, .. }
        | RegOp::JumpIfFalseBool { target: dst, .. }
        | RegOp::JumpIfTrueBool { target: dst, .. }
        | RegOp::JumpIfAnyNull { target: dst, .. }
        | RegOp::JumpIfAnyNotNull { target: dst, .. }
        | RegOp::JumpIfCooldownNotReady { target: dst, .. }
        | RegOp::ForCheckI64 { end_jump: dst, .. }
        | RegOp::ForStepI64 {
            body_start: dst, ..
        }
        | RegOp::ForCheckAny { end_jump: dst, .. }
        | RegOp::ForStepAny {
            body_start: dst, ..
        } => *dst = target,
        other => panic!("cannot patch non-jump RegOp {other:?}"),
    }
}

/// Compile a [`BytecodeChunk`] into a typed unboxed [`RegChunk`] with monomorphic
/// `f64`/`i64`/`bool` registers and hoisted basic-block fuel checks.
///
/// Returns `None` if the chunk has unsupported control flow (e.g. non-stack-0 jump
/// targets from complex short-circuit expressions) or no unboxed/hoisted benefit.
pub(crate) fn compile_reg_chunk(chunk: &BytecodeChunk) -> Option<RegChunk> {
    let n_ops = chunk.ops.len();
    if n_ops == 0 || n_ops > (u16::MAX as usize) || chunk.slot_count > 128 {
        return None;
    }

    // 1. Identify all jump targets and compute abstract stack depth across the chunk.
    let mut is_bc_target = vec![false; n_ops];
    for &op in &chunk.ops {
        if let Some(t) = op_jump_target(op) {
            let ti = t as usize;
            if ti >= n_ops {
                return None;
            }
            is_bc_target[ti] = true;
        }
    }

    // Compute exact stack depth before each bytecode IP.
    // Any short-circuit or non-stack-0 jump target cleanly disqualifies the chunk from RegChunk.
    let mut stack_depth_before = vec![0i32; n_ops];
    let mut depth = 0i32;
    for (ip, &op) in chunk.ops.iter().enumerate() {
        if is_bc_target[ip] && depth != 0 {
            return None;
        }
        if matches!(op, Op::AndShortCircuit(_) | Op::OrShortCircuit(_)) {
            return None;
        }
        stack_depth_before[ip] = depth;
        depth += op_stack_delta(op);
        if depth < 0 {
            return None;
        }
        if matches!(
            op,
            Op::Jump(_)
                | Op::Return
                | Op::ReturnNull
                | Op::ReturnSlotFuel(_)
                | Op::ReturnVec2Slots(..)
        ) {
            depth = 0;
        }
    }

    // 2. Infer monomorphic slot types and assign unboxed register banks.
    let inferred = infer_slot_types(chunk);
    let mut slot_map = Vec::with_capacity(chunk.slot_count as usize);
    let mut f64_count = 0u16;
    let mut i64_count = 0u16;
    let mut bool_count = 0u16;
    let mut any_count = 0u16;
    for ty in inferred {
        let kind = ty.into_reg_kind();
        let reg = match kind {
            RegKind::Float => {
                let r = f64_count;
                f64_count += 1;
                r
            }
            RegKind::Int => {
                let r = i64_count;
                i64_count += 1;
                r
            }
            RegKind::Bool => {
                let r = bool_count;
                bool_count += 1;
                r
            }
            RegKind::Any => {
                let r = any_count;
                any_count += 1;
                r
            }
        };
        slot_map.push(SlotMapping { kind, reg });
    }

    // 3. Lower bytecode ops into PreRegOps, grouping unlowered stack-depth-0 statements
    //    into `ExecBcRange { start_ip, end_ip }` barriers.
    let mut pre_ops: Vec<PreRegOp> = Vec::with_capacity(n_ops);
    let mut bc_to_pre: Vec<Option<usize>> = vec![None; n_ops];
    let mut lowered_typed_ops = 0usize;

    let mut ip = 0usize;
    while ip < n_ops {
        let op = chunk.ops[ip];
        if stack_depth_before[ip] == 0
            && op_stack_delta(op) == 0
            && let Some(lowered) = lower_single_op(op, ip as u16, &slot_map)
        {
            bc_to_pre[ip] = Some(pre_ops.len());
            if !matches!(lowered.op, RegOp::Jump(_) | RegOp::ReturnNull) {
                lowered_typed_ops += 1;
            }
            pre_ops.push(lowered);
            ip += 1;
            continue;
        }

        // Fall back for this single statement/expression sequence up to the next
        // stack-depth-0 boundary. If the sequence contains any jump, return, or loop op
        // that cannot be enclosed in a straight-line `ExecBcRange`, bail out cleanly to
        // reference bytecode for this chunk.
        let start_ip = ip;
        let mut cur = ip;
        loop {
            let cur_op = chunk.ops[cur];
            // A jump/return/for-op inside an unlowered subrange cannot be safely run as a
            // straight-line `ExecBcRange` (it could exit the range or jump to a target).
            if op_jump_target(cur_op).is_some()
                || matches!(
                    cur_op,
                    Op::Return
                        | Op::ReturnNull
                        | Op::ReturnSlotFuel(_)
                        | Op::ReturnVec2Slots(..)
                        | Op::ForInit(_)
                        | Op::ForInitConst { .. }
                        | Op::ForCheck { .. }
                        | Op::ForStep { .. }
                        | Op::ForPop
                        | Op::BreakOutsideLoop
                        | Op::ContinueOutsideLoop
                )
            {
                return None;
            }
            cur += 1;
            if cur >= n_ops {
                break;
            }
            if is_bc_target[cur] {
                if stack_depth_before[cur] != 0 {
                    return None;
                }
                break;
            }
            if stack_depth_before[cur] == 0 {
                break;
            }
        }
        bc_to_pre[start_ip] = Some(pre_ops.len());
        pre_ops.push(PreRegOp {
            op: RegOp::ExecBcRange {
                start_ip: start_ip as u16,
                end_ip: cur as u16,
            },
            bc_ip: start_ip as u16,
            bc_target: None,
            fuel_cost: 0,
            is_barrier: true,
            ends_block: true,
        });
        ip = cur;
    }

    if lowered_typed_ops == 0 {
        return None;
    }

    // Verify every bytecode jump target resolves to a valid pre_op leader.
    let mut is_pre_leader = vec![false; pre_ops.len()];
    for p in &pre_ops {
        if let Some(bc_t) = p.bc_target {
            let pre_t = bc_to_pre[bc_t as usize]?;
            is_pre_leader[pre_t] = true;
        }
    }

    // 4. Hoist basic-block fuel checks: emit ONE `RegOp::BlockFuel { cost, bc_ip }` at the
    //    entry of each straight-line non-barrier basic block with `cost > 0`, and populate
    //    exact `fuel_refund_before` for every op inside the block.
    let mut ops: Vec<RegOp> = Vec::with_capacity(pre_ops.len() + 16);
    let mut cold: Vec<RegOpCold> = Vec::with_capacity(pre_ops.len() + 16);
    let mut pre_to_final: Vec<u16> = vec![0; pre_ops.len()];
    let mut jump_patches: Vec<(usize, usize)> = Vec::new();
    #[cfg(test)]
    let mut hoisted_block_count = 0usize;

    let mut i = 0usize;
    while i < pre_ops.len() {
        if pre_ops[i].is_barrier {
            let final_ip = u16::try_from(ops.len()).ok()?;
            pre_to_final[i] = final_ip;
            if let Some(bc_t) = pre_ops[i].bc_target {
                let pre_t = bc_to_pre[bc_t as usize]?;
                jump_patches.push((ops.len(), pre_t));
            }
            ops.push(pre_ops[i].op);
            cold.push(RegOpCold {
                bc_ip: pre_ops[i].bc_ip,
                fuel_refund_before: 0,
            });
            i += 1;
            continue;
        }

        // Accumulate maximal straight-line non-barrier basic block `pre_ops[block_start..block_end]`.
        let block_start = i;
        let mut block_end = i;
        let mut block_fuel: u32 = 0;
        while block_end < pre_ops.len() {
            if block_end > block_start && is_pre_leader[block_end] {
                break;
            }
            if pre_ops[block_end].is_barrier {
                break;
            }
            let next_fuel = block_fuel + u32::from(pre_ops[block_end].fuel_cost);
            if next_fuel > u32::from(u16::MAX) {
                break;
            }
            block_fuel = next_fuel;
            let ends = pre_ops[block_end].ends_block;
            block_end += 1;
            if ends {
                break;
            }
        }

        let block_entry_final = u16::try_from(ops.len()).ok()?;
        let total_cost = block_fuel as u16;
        if total_cost > 0 {
            #[cfg(test)]
            {
                hoisted_block_count += 1;
            }
            ops.push(RegOp::BlockFuel {
                cost: total_cost,
                bc_ip: pre_ops[block_start].bc_ip,
            });
            cold.push(RegOpCold {
                bc_ip: pre_ops[block_start].bc_ip,
                fuel_refund_before: 0,
            });
        }

        let mut remaining_in_block = total_cost;
        for j in block_start..block_end {
            // Jump targets to `block_start` must land on `BlockFuel` (block entry)!
            pre_to_final[j] = if j == block_start {
                block_entry_final
            } else {
                u16::try_from(ops.len()).ok()?
            };
            if let Some(bc_t) = pre_ops[j].bc_target {
                let pre_t = bc_to_pre[bc_t as usize]?;
                jump_patches.push((ops.len(), pre_t));
            }
            ops.push(pre_ops[j].op);
            cold.push(RegOpCold {
                bc_ip: pre_ops[j].bc_ip,
                fuel_refund_before: remaining_in_block,
            });
            remaining_in_block -= pre_ops[j].fuel_cost;
        }
        debug_assert_eq!(remaining_in_block, 0);
        i = block_end;
    }

    // 5. Patch all register jump targets to final IPs (landing on `BlockFuel` at block entry).
    for (final_op_idx, pre_target) in jump_patches {
        let target_ip = pre_to_final[pre_target];
        patch_reg_jump(&mut ops[final_op_idx], target_ip);
    }

    Some(RegChunk {
        ops,
        cold,
        slot_map,
        f64_count,
        i64_count,
        bool_count,
        any_count,
        #[cfg(test)]
        hoisted_block_count,
    })
}
