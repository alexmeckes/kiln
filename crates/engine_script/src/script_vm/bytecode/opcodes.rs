//! Compact 8-byte bytecode instruction set (`Op`), operator selectors, and chunk
//! containers for `engine.script@1`.

use crate::script_vm::compiler::{EntityBuiltin, GeometryBuiltin, MathBuiltin, WorldBuiltin};
use crate::script_vm::parser::{BinOp, Span};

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
    pub(super) fn from_binop(op: BinOp) -> Option<Self> {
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
    pub(super) fn from_binop(op: BinOp) -> Option<Self> {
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

/// Compact 1-byte selector for fused literal-key host read super-instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum WorldGetKind {
    Var = 0,
    Global = 1,
    VarOr = 2,
    Param = 3,
}

impl WorldGetKind {
    #[inline]
    pub(super) fn from_world(wb: WorldBuiltin) -> Option<Self> {
        match wb {
            WorldBuiltin::GetVar => Some(Self::Var),
            WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => Some(Self::Global),
            WorldBuiltin::GetVarOr => Some(Self::VarOr),
            WorldBuiltin::GetParam => Some(Self::Param),
            _ => None,
        }
    }
}

/// Compact 1-byte selector for fused literal-key host write super-instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum WorldSetKind {
    SetVar = 0,
    SetGlobal = 1,
    GameAdd = 2,
}

impl WorldSetKind {
    #[inline]
    pub(super) fn from_world(wb: WorldBuiltin) -> Option<Self> {
        match wb {
            WorldBuiltin::SetVar => Some(Self::SetVar),
            WorldBuiltin::SetGlobal | WorldBuiltin::GameSet => Some(Self::SetGlobal),
            WorldBuiltin::GameAdd => Some(Self::GameAdd),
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
    pub(crate) spans: [Span; 8],
}

#[inline]
pub(super) fn spans2(s0: Span, s1: Span) -> [Span; 8] {
    [
        s0,
        s1,
        Span::default(),
        Span::default(),
        Span::default(),
        Span::default(),
        Span::default(),
        Span::default(),
    ]
}

#[inline]
pub(super) fn spans3(s0: Span, s1: Span, s2: Span) -> [Span; 8] {
    [
        s0,
        s1,
        s2,
        Span::default(),
        Span::default(),
        Span::default(),
        Span::default(),
        Span::default(),
    ]
}

#[inline]
pub(super) fn spans4(s0: Span, s1: Span, s2: Span, s3: Span) -> [Span; 8] {
    [
        s0,
        s1,
        s2,
        s3,
        Span::default(),
        Span::default(),
        Span::default(),
        Span::default(),
    ]
}

#[inline]
pub(super) fn spans5(s0: Span, s1: Span, s2: Span, s3: Span, s4: Span) -> [Span; 8] {
    [
        s0,
        s1,
        s2,
        s3,
        s4,
        Span::default(),
        Span::default(),
        Span::default(),
    ]
}

#[inline]
pub(super) fn spans6(s0: Span, s1: Span, s2: Span, s3: Span, s4: Span, s5: Span) -> [Span; 8] {
    [s0, s1, s2, s3, s4, s5, Span::default(), Span::default()]
}

#[inline]
pub(super) fn spans8(spans: [Span; 8]) -> [Span; 8] {
    spans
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
    /// 3-fuel `slot = slot + Int(imm)`.
    IncSlot(u16, i16),
    /// 3-fuel `slot = slot - Int(imm)`.
    DecSlot(u16, i16),
    /// 3-fuel `slot = slot + Int(imm); jump target` (peephole-fused loop back-edge).
    IncSlotJump {
        slot: u16,
        imm: i16,
        target: u16,
    },
    /// 3-fuel `slot = slot - Int(imm); jump target` (peephole-fused loop back-edge).
    DecSlotJump {
        slot: u16,
        imm: i16,
        target: u16,
    },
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
    /// 3-fuel `dst = Int(imm) <kind> slot`.
    StoreBinSmallIntSlot {
        kind: BinKind,
        dst: u16,
        imm: i16,
        slot: u16,
    },
    /// 4-fuel `dst = lhs <kind> rhs`.
    StoreBinSlots {
        kind: BinKind,
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    /// 5-fuel `dst = acc + (mul_slot * floats[float_idx])` (exact two-step IEEE 754 rounding).
    AddMulSlotFloatTo {
        dst: u8,
        acc: u8,
        mul_slot: u8,
        float_idx: u16,
    },
    /// 5-fuel `dst = acc - (mul_slot * floats[float_idx])` (exact two-step IEEE 754 rounding).
    SubMulSlotFloatTo {
        dst: u8,
        acc: u8,
        mul_slot: u8,
        float_idx: u16,
    },
    /// 6-fuel `dst = acc + (mul_lhs * mul_rhs)` (exact two-step IEEE 754 rounding).
    AddMulSlotsTo {
        dst: u8,
        acc: u8,
        mul_lhs: u8,
        mul_rhs: u8,
    },
    /// 6-fuel `dst = acc - (mul_lhs * mul_rhs)` (exact two-step IEEE 754 rounding).
    SubMulSlotsTo {
        dst: u8,
        acc: u8,
        mul_lhs: u8,
        mul_rhs: u8,
    },
    /// 8-fuel `dst = (x * x) + (y * y)` (exact IEEE 754 rounding).
    SumSqSlotsTo {
        dst: u8,
        x: u8,
        y: u8,
    },
    /// 0-fuel pop rhs & lhs from stack, add/sub/mul, write directly to `dst`.
    AddStoreSlot(u16),
    SubStoreSlot(u16),
    MulStoreSlot(u16),
    /// 0-fuel pop rhs from stack, compute `var[lhs] (+|-|*) rhs`, write directly to `dst`.
    AddSlotStackTo {
        dst: u16,
        lhs: u16,
    },
    SubSlotStackTo {
        dst: u16,
        lhs: u16,
    },
    MulSlotStackTo {
        dst: u16,
        lhs: u16,
    },

    // Unknown identifier / assignment error preservation
    UnknownIdent(u16),
    AssignUnknown(u16),

    // Stack & explicit fuel checkpoints
    Pop,
    Fuel1,
    /// Coalesced multi-fuel checkpoint (2..=6 fuel, exact spans in cold `fused_spans`).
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
    /// 3-fuel direct `dst = slot.{x,y,z}` (zero arg_stack traffic).
    StoreFieldSlot {
        axis: u8,
        dst: u16,
        slot: u16,
    },

    // Control flow
    Jump(u16),
    JumpIfFalse(u16),
    JumpIfFalseWhile(u16),
    /// 2-fuel `if slot { ... }` (stmt + ident), jumping to `target` if false.
    JumpIfSlotFalseFuel(u16, u16),
    /// 3-fuel `if !slot { ... }` (stmt + `!` + ident), jumping to `target` if true.
    JumpIfSlotTrueFuel(u16, u16),
    /// 3-fuel `if slot != null { ... }` (stmt + `!=` + ident), jumping to `target` if null.
    JumpIfSlotNull(u16, u16),
    /// 3-fuel `if slot == null { ... }` (stmt + `==` + ident), jumping to `target` if not null.
    JumpIfSlotNotNull(u16, u16),
    /// 3-fuel `if slot <kind> Int(imm) { ... }`, jumping to `target` if false.
    JumpIfNotCmpSlotSmallInt {
        kind: CmpKind,
        slot: u16,
        imm: i16,
        target: u16,
    },
    /// 3-fuel `if slot <kind> floats[float_idx] { ... }`, jumping to `target` if false.
    JumpIfNotCmpSlotFloat {
        kind: CmpKind,
        slot: u16,
        float_idx: u16,
        target: u16,
    },
    /// 4-fuel `if lhs <kind> rhs { ... }`, jumping to `target` if false.
    JumpIfNotCmpSlots {
        kind: CmpKind,
        lhs: u8,
        rhs: u8,
        target: u16,
    },
    /// 4-fuel `if slot % divisor == 0 { ... }` (`divisor > 0`), jumping to `target` if `!= 0`.
    JumpIfSlotModNeZero {
        slot: u16,
        divisor: i16,
        target: u16,
    },
    /// 4-fuel `if slot % (mask + 1) == 0 { ... }` for power-of-2 divisor, jumping if `(slot & mask) != 0`.
    JumpIfSlotBitMaskNeZero {
        slot: u16,
        mask: i16,
        target: u16,
    },
    /// 0-fuel pop rhs, compare `var[lhs] <kind> rhs`, jump to `target` if false.
    JumpIfNotCmpSlotStack {
        kind: CmpKind,
        lhs: u16,
        target: u16,
    },
    /// 2-fuel `if cooldown_ready(lit_key, imm_interval) { ... }`, jumping if not ready.
    JumpIfCooldownNotReady {
        key_idx: u16,
        interval: u16,
        target: u16,
    },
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
    /// 1-fuel `for i in start..end` / `start..=end` with constant `i16` bounds.
    ForInitConst {
        start: i16,
        end: i16,
        inclusive: bool,
    },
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
    /// 0-fuel user call whose return value writes directly to `dst` in caller frame.
    CallUserFnTo {
        fn_idx: u16,
        argc: u8,
        dst: u16,
    },
    /// 2-fuel (`stmt + call`) user call with all-literal args writing return directly to `dst`.
    CallUserFnToFuel {
        fn_idx: u16,
        argc: u8,
        dst: u16,
    },
    /// 3-fuel direct call to 2-param user function with 2 local-slot args (zero `arg_stack`!).
    CallUserFn2Slots {
        fn_idx: u16,
        arg0: u16,
        arg1: u16,
    },
    /// 4-fuel `dst = fn(arg0, arg1)` direct-slot call & return write (zero `arg_stack`!).
    CallUserFn2SlotsTo {
        fn_idx: u8,
        dst: u8,
        arg0: u8,
        arg1: u8,
    },
    /// 4-fuel direct call to 3-param user function with 3 local-slot args (zero `arg_stack`!).
    CallUserFn3Slots {
        fn_idx: u16,
        arg0: u8,
        arg1: u8,
        arg2: u8,
    },
    /// 5-fuel `dst = fn(arg0, arg1, arg2)` direct-slot call & return write (zero `arg_stack`!).
    CallUserFn3SlotsTo {
        fn_idx: u8,
        dst: u8,
        arg0: u8,
        arg1: u8,
        arg2: u8,
    },
    CallMath(MathBuiltin, u8),
    CallMathFuel(MathBuiltin, u8),
    /// 2-fuel unary math builtin on a local slot (`sin(x)`, `cos(x)`, `sqrt(x)`, `abs(x)`).
    CallMath1Slot(MathBuiltin, u16),
    /// 3-fuel `dst = math1(slot)` (zero `arg_stack`!).
    StoreMath1Slot {
        builtin: MathBuiltin,
        dst: u16,
        slot: u16,
    },
    CallGeometry(GeometryBuiltin, u8),
    CallGeometryFuel(GeometryBuiltin, u8),
    CallEntity(EntityBuiltin, u8),
    CallEntityFuel(EntityBuiltin, u8),
    /// Statement-position entity call that discards its return value without pushing/popping.
    CallEntityPop(EntityBuiltin, u8),
    CallEntityPopFuel(EntityBuiltin, u8),
    CallWorld(WorldBuiltin, u8),
    CallWorldFuel(WorldBuiltin, u8),
    /// Statement-position world call that discards its return value without pushing/popping.
    CallWorldPop(WorldBuiltin, u8),
    CallWorldPopFuel(WorldBuiltin, u8),
    CallUnknown(u16, u8),
    CallUnknownFuel(u16, u8),

    // Fast-path entity builtins
    CallEntity0Fuel(EntityBuiltin),
    /// 2-fuel `dst = entity0()` (`let p = get_pos();`, `let px = get_pos_x();`, etc.).
    StoreEntity0Fuel(EntityBuiltin, u16),
    /// 3-fuel `tick() * dt()` fused push.
    PushTickTimesDtFuel,
    /// 2-fuel `dst = find_entity_by_label(lit_label)` directly into `dst`.
    StoreFindByLabelLit {
        dst: u16,
        label_idx: u16,
    },
    /// 2-fuel `dst = find_nearest_entity(lit_prefix, finite_nonneg_float)` directly into `dst`.
    StoreFindNearestLit {
        dst: u8,
        prefix_idx: u16,
        radius_idx: u16,
    },

    // Fast-path world builtins with compile-time literal string key(s)
    CallWorldLit1Fuel(WorldBuiltin, u16),
    CallWorldGetLit2(WorldBuiltin, u16),
    CallWorldGetLit2Fuel(WorldBuiltin, u16),
    CallWorldSetLit2(WorldBuiltin, u16),
    CallWorldSetLit2Fuel(WorldBuiltin, u16),
    /// 1-fuel expression push `get_var/game_get/get_var_or/get_param(lit_key, lit_default)`.
    PushWorldGetLitFloat {
        kind: WorldGetKind,
        key_idx: u16,
        float_idx: u16,
    },
    PushWorldGetLitSmallInt {
        kind: WorldGetKind,
        key_idx: u16,
        imm: i16,
    },
    PushWorldGetLitBool {
        kind: WorldGetKind,
        key_idx: u16,
        def: bool,
    },
    /// 2-fuel statement `dst = get_var/game_get/get_var_or/get_param(lit_key, lit_default)`.
    StoreWorldGetLitSmallInt {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        imm: i16,
    },
    StoreWorldGetLitFloat {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        float_idx: u16,
    },
    StoreWorldGetLitBool {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        def: bool,
    },
    StoreWorldGetLitStr {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
        def_str: u16,
    },
    StoreWorldGetLitNull {
        kind: WorldGetKind,
        dst: u8,
        key_idx: u16,
    },
    /// 3-fuel statement `set_var/game_set/game_add(lit_key, slot);` (zero `arg_stack`!).
    WorldSetLitSlot {
        kind: WorldSetKind,
        key_idx: u16,
        slot: u16,
    },
    /// 2-fuel statement `set_var/game_set/game_add(lit_key, Int(imm));`.
    WorldSetLitSmallInt {
        kind: WorldSetKind,
        key_idx: u16,
        imm: i16,
    },
    /// 2-fuel statement `set_var/game_set/game_add(lit_key, floats[float_idx]);`.
    WorldSetLitFloat {
        kind: WorldSetKind,
        key_idx: u16,
        float_idx: u16,
    },
    /// 2-fuel statement `set_var/game_set/game_add(lit_key, bool);`.
    WorldSetLitBool {
        kind: WorldSetKind,
        key_idx: u16,
        val: bool,
    },
    /// 0-fuel statement `set_var/game_set/game_add(lit_key, <stack_top>);` (pops val, no push).
    WorldSetLitPop(WorldSetKind, u16),
    /// 2-fuel statement `dst = input_axis(lit_neg, lit_pos);` (zero `arg_stack`!).
    StoreInputAxisLit {
        dst: u8,
        neg_str: u16,
        pos_str: u16,
    },

    // Return & compile-time-invalid loop control flow
    Return,
    ReturnNull,
    /// 2-fuel `return slot;` (stmt + ident).
    ReturnSlotFuel(u16),
    /// 4-fuel `return vec2(x_slot, y_slot);` (stmt + call + x + y).
    ReturnVec2Slots(u16, u16),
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
    /// Optional compiled typed unboxed register tier with hoisted basic-block fuel checks.
    pub(crate) reg: Option<super::reg_tier::RegChunk>,
    pub(crate) slot_count: u16,
    pub(crate) param_count: u16,
    pub(crate) name_str: u32,
}

/// Compile-time purity and hazard classification for deterministic parallel
/// script batch execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptPurity {
    /// True iff the script can execute against a read-only `ParallelSnapshot` and buffer
    /// its outputs (`Transform`, `entity_vars`, cooldowns, visual writes, ordered
    /// events/cues/signals, and `game_add` deltas) for deterministic canonical commit.
    pub(crate) self_only: bool,
    /// True iff the script may mutate its own `Transform` (`set_pos`, `translate`, etc.).
    pub(crate) writes_own_transform: bool,
    /// True iff the script may read another entity's `Transform` (including spatial queries).
    pub(crate) reads_other_transform: bool,
    /// True iff the script invokes `cooldown_ready`.
    pub(crate) writes_cooldown: bool,
    /// True iff the script may read `"__cd:*"` global keys (or dynamic global keys).
    pub(crate) reads_cd_global: bool,
    /// True iff the script invokes a spatial index query (`find_nearest*`, `*_in_radius`).
    pub(crate) uses_spatial_index: bool,
    /// True iff the script invokes `find_entity_by_label`.
    pub(crate) uses_label_index: bool,
    /// Queries of IDs, counts, hierarchy or components may need peer entities in a dry run.
    pub(crate) reads_entity_metadata: bool,
    /// True iff the script may read from `DenseGlobalsStore` (globals or cooldowns).
    pub(crate) reads_globals: bool,
    /// True iff the script writes its own visual components (`set_emissive`, `set_color`, `set_sprite_tint`).
    pub(crate) writes_visual: bool,
    /// True iff the script emits ordered events, audio cues, or next-tick signals.
    pub(crate) emits_ordered_outputs: bool,
    /// True iff the script accumulates numeric deltas via `game_add`.
    pub(crate) writes_game_add: bool,
}

/// Complete compiled bytecode module attached to [`crate::script_vm::parser::Program`].
#[derive(Clone, Debug)]
pub(crate) struct BytecodeProgram {
    pub(crate) strings: Vec<Box<str>>,
    pub(crate) ints: Vec<i64>,
    pub(crate) floats: Vec<f64>,
    pub(crate) functions: Vec<BytecodeChunk>,
    pub(crate) top: BytecodeChunk,
    pub(crate) has_top_statements: bool,
    /// Scheduling hint only. Evaluation and fuel accounting are unchanged.
    pub(crate) short_local_program: bool,
    pub(crate) on_tick_fn: Option<u16>,
    pub(crate) purity: ScriptPurity,
}

impl BytecodeProgram {
    #[inline]
    pub(crate) fn str_at(&self, idx: u16) -> &str {
        &self.strings[idx as usize]
    }
}
