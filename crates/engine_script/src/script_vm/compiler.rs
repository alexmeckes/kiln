//! Compile-time lexical slot resolver, string literal interner, flat expression arena,
//! and pre-resolved builtin/function call targets for `engine.script@1`.
//!
//! Runs once per unique script source (inside `parse_program`) so steady-state tick
//! evaluation executes against dense `u16` local slots, contiguous `IRExpr` indices,
//! and `#[repr(u8)]` enum builtin dispatch with zero string lookups or literal clones.

use super::parser::{BinOp, Expr, FnDef, Span, Stmt, UnaryOp};
use super::{MAX_SAFE_INT, canonical_f64, is_finite_wire_f64};
use std::collections::HashMap;

/// Index into [`CompiledProgram::exprs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExprId(pub(crate) u32);

/// Pre-resolved `vec2`/`vec3` field accessor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    X,
    Y,
    Z,
    Unknown(u32),
}

/// Pre-resolved math builtin identifier (`builtins_math.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum MathBuiltin {
    Sin,
    Cos,
    Tan,
    Atan2,
    Sqrt,
    Abs,
    Min,
    Max,
    Clamp,
    Lerp,
    LerpVec2,
    LerpVec3,
    Smoothstep,
    EaseIn,
    EaseOut,
    EaseInOut,
    Sign,
    Wrap,
    MoveTowardAngle,
    InverseLerp,
    Remap,
    Damp,
    LerpAngle,
    PingPong,
    Fract,
    MoveTowardVec2,
    MoveTowardVec3,
    MoveToward,
    Floor,
    Ceil,
    Round,
    Vec2,
    Vec3,
    Len,
    Dot,
    Normalize,
    Distance2d,
    DegToRad,
    RadToDeg,
}

impl MathBuiltin {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "sin" => Self::Sin,
            "cos" => Self::Cos,
            "tan" => Self::Tan,
            "atan2" => Self::Atan2,
            "sqrt" => Self::Sqrt,
            "abs" => Self::Abs,
            "min" => Self::Min,
            "max" => Self::Max,
            "clamp" => Self::Clamp,
            "lerp" => Self::Lerp,
            "lerp_vec2" => Self::LerpVec2,
            "lerp_vec3" => Self::LerpVec3,
            "smoothstep" => Self::Smoothstep,
            "ease_in" => Self::EaseIn,
            "ease_out" => Self::EaseOut,
            "ease_in_out" => Self::EaseInOut,
            "sign" => Self::Sign,
            "wrap" => Self::Wrap,
            "move_toward_angle" => Self::MoveTowardAngle,
            "inverse_lerp" => Self::InverseLerp,
            "remap" => Self::Remap,
            "damp" => Self::Damp,
            "lerp_angle" => Self::LerpAngle,
            "ping_pong" => Self::PingPong,
            "fract" => Self::Fract,
            "move_toward_vec2" => Self::MoveTowardVec2,
            "move_toward_vec3" => Self::MoveTowardVec3,
            "move_toward" => Self::MoveToward,
            "floor" => Self::Floor,
            "ceil" => Self::Ceil,
            "round" => Self::Round,
            "vec2" => Self::Vec2,
            "vec3" => Self::Vec3,
            "len" => Self::Len,
            "dot" => Self::Dot,
            "normalize" => Self::Normalize,
            "distance_2d" => Self::Distance2d,
            "deg_to_rad" => Self::DegToRad,
            "rad_to_deg" => Self::RadToDeg,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Atan2 => "atan2",
            Self::Sqrt => "sqrt",
            Self::Abs => "abs",
            Self::Min => "min",
            Self::Max => "max",
            Self::Clamp => "clamp",
            Self::Lerp => "lerp",
            Self::LerpVec2 => "lerp_vec2",
            Self::LerpVec3 => "lerp_vec3",
            Self::Smoothstep => "smoothstep",
            Self::EaseIn => "ease_in",
            Self::EaseOut => "ease_out",
            Self::EaseInOut => "ease_in_out",
            Self::Sign => "sign",
            Self::Wrap => "wrap",
            Self::MoveTowardAngle => "move_toward_angle",
            Self::InverseLerp => "inverse_lerp",
            Self::Remap => "remap",
            Self::Damp => "damp",
            Self::LerpAngle => "lerp_angle",
            Self::PingPong => "ping_pong",
            Self::Fract => "fract",
            Self::MoveTowardVec2 => "move_toward_vec2",
            Self::MoveTowardVec3 => "move_toward_vec3",
            Self::MoveToward => "move_toward",
            Self::Floor => "floor",
            Self::Ceil => "ceil",
            Self::Round => "round",
            Self::Vec2 => "vec2",
            Self::Vec3 => "vec3",
            Self::Len => "len",
            Self::Dot => "dot",
            Self::Normalize => "normalize",
            Self::Distance2d => "distance_2d",
            Self::DegToRad => "deg_to_rad",
            Self::RadToDeg => "rad_to_deg",
        }
    }
}

/// Pre-resolved geometry builtin identifier (`builtins_geometry.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum GeometryBuiltin {
    VecLength,
    Reflect,
    AngleBetween,
    AngleDiff,
    PointInRect,
    PointInCircle,
    CirclesOverlap,
    AabbOverlap2d,
    ClosestPointOnSegment2d,
    RayHitsSphere,
    RayHitsAabb2d,
}

impl GeometryBuiltin {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "vec_length" => Self::VecLength,
            "reflect" => Self::Reflect,
            "angle_between" => Self::AngleBetween,
            "angle_diff" => Self::AngleDiff,
            "point_in_rect" => Self::PointInRect,
            "point_in_circle" => Self::PointInCircle,
            "circles_overlap" => Self::CirclesOverlap,
            "aabb_overlap_2d" => Self::AabbOverlap2d,
            "closest_point_on_segment_2d" => Self::ClosestPointOnSegment2d,
            "ray_hits_sphere" => Self::RayHitsSphere,
            "ray_hits_aabb_2d" => Self::RayHitsAabb2d,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::VecLength => "vec_length",
            Self::Reflect => "reflect",
            Self::AngleBetween => "angle_between",
            Self::AngleDiff => "angle_diff",
            Self::PointInRect => "point_in_rect",
            Self::PointInCircle => "point_in_circle",
            Self::CirclesOverlap => "circles_overlap",
            Self::AabbOverlap2d => "aabb_overlap_2d",
            Self::ClosestPointOnSegment2d => "closest_point_on_segment_2d",
            Self::RayHitsSphere => "ray_hits_sphere",
            Self::RayHitsAabb2d => "ray_hits_aabb_2d",
        }
    }
}

/// Pre-resolved entity builtin identifier (`builtins_entity.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum EntityBuiltin {
    EntityId,
    Tick,
    Dt,
    GetPos,
    GetPosX,
    GetPosY,
    GetPosZ,
    SetPos,
    Translate,
    MoveBy,
    GetEntityPos,
    SetEntityPos,
    Distance,
    FindNearestEntity,
    EntityCount,
    CountEntitiesInRadius,
    FindEntityInRadius,
    FindEntityByLabel,
    GetLabel,
    GetParent,
    GetChildrenCount,
    HasComponent,
    CountEntitiesWithComponent,
    FindNearestWithComponent,
    GetEntityRotation,
    GetEntityScale,
    IsActive,
    DistanceTo,
    MoveTowardEntity,
    GetRotation,
    SetRotation,
    SetRotationEuler,
    LookAt,
    GetScale,
    SetScale,
    SetVisible,
    SetActive,
    SpawnPrimitive,
    DespawnEntity,
    DespawnSelf,
}

impl EntityBuiltin {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "entity_id" => Self::EntityId,
            "tick" => Self::Tick,
            "dt" => Self::Dt,
            "get_pos" => Self::GetPos,
            "get_pos_x" => Self::GetPosX,
            "get_pos_y" => Self::GetPosY,
            "get_pos_z" => Self::GetPosZ,
            "set_pos" => Self::SetPos,
            "translate" => Self::Translate,
            "move_by" => Self::MoveBy,
            "get_entity_pos" => Self::GetEntityPos,
            "set_entity_pos" => Self::SetEntityPos,
            "distance" => Self::Distance,
            "find_nearest_entity" => Self::FindNearestEntity,
            "entity_count" => Self::EntityCount,
            "count_entities_in_radius" => Self::CountEntitiesInRadius,
            "find_entity_in_radius" => Self::FindEntityInRadius,
            "find_entity_by_label" => Self::FindEntityByLabel,
            "get_label" => Self::GetLabel,
            "get_parent" => Self::GetParent,
            "get_children_count" => Self::GetChildrenCount,
            "has_component" => Self::HasComponent,
            "count_entities_with_component" => Self::CountEntitiesWithComponent,
            "find_nearest_with_component" => Self::FindNearestWithComponent,
            "get_entity_rotation" => Self::GetEntityRotation,
            "get_entity_scale" => Self::GetEntityScale,
            "is_active" => Self::IsActive,
            "distance_to" => Self::DistanceTo,
            "move_toward_entity" => Self::MoveTowardEntity,
            "get_rotation" => Self::GetRotation,
            "set_rotation" => Self::SetRotation,
            "set_rotation_euler" => Self::SetRotationEuler,
            "look_at" => Self::LookAt,
            "get_scale" => Self::GetScale,
            "set_scale" => Self::SetScale,
            "set_visible" => Self::SetVisible,
            "set_active" => Self::SetActive,
            "spawn_primitive" => Self::SpawnPrimitive,
            "despawn_entity" => Self::DespawnEntity,
            "despawn_self" => Self::DespawnSelf,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::EntityId => "entity_id",
            Self::Tick => "tick",
            Self::Dt => "dt",
            Self::GetPos => "get_pos",
            Self::GetPosX => "get_pos_x",
            Self::GetPosY => "get_pos_y",
            Self::GetPosZ => "get_pos_z",
            Self::SetPos => "set_pos",
            Self::Translate => "translate",
            Self::MoveBy => "move_by",
            Self::GetEntityPos => "get_entity_pos",
            Self::SetEntityPos => "set_entity_pos",
            Self::Distance => "distance",
            Self::FindNearestEntity => "find_nearest_entity",
            Self::EntityCount => "entity_count",
            Self::CountEntitiesInRadius => "count_entities_in_radius",
            Self::FindEntityInRadius => "find_entity_in_radius",
            Self::FindEntityByLabel => "find_entity_by_label",
            Self::GetLabel => "get_label",
            Self::GetParent => "get_parent",
            Self::GetChildrenCount => "get_children_count",
            Self::HasComponent => "has_component",
            Self::CountEntitiesWithComponent => "count_entities_with_component",
            Self::FindNearestWithComponent => "find_nearest_with_component",
            Self::GetEntityRotation => "get_entity_rotation",
            Self::GetEntityScale => "get_entity_scale",
            Self::IsActive => "is_active",
            Self::DistanceTo => "distance_to",
            Self::MoveTowardEntity => "move_toward_entity",
            Self::GetRotation => "get_rotation",
            Self::SetRotation => "set_rotation",
            Self::SetRotationEuler => "set_rotation_euler",
            Self::LookAt => "look_at",
            Self::GetScale => "get_scale",
            Self::SetScale => "set_scale",
            Self::SetVisible => "set_visible",
            Self::SetActive => "set_active",
            Self::SpawnPrimitive => "spawn_primitive",
            Self::DespawnEntity => "despawn_entity",
            Self::DespawnSelf => "despawn_self",
        }
    }
}

/// Pre-resolved world/state/input/UI/audio builtin identifier (`builtins_world.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum WorldBuiltin {
    PlayCue,
    RandF32,
    RandRange,
    RandInt,
    CooldownReady,
    GetVar,
    GetVarOr,
    SetVar,
    GetGlobal,
    GameGet,
    SetGlobal,
    GameSet,
    GameAdd,
    Str,
    GetParam,
    ActionPressed,
    InputDown,
    InputPressed,
    IsPressed,
    GetInputAxis,
    InputAxis,
    ActionValue,
    EmitSignal,
    HasSignal,
    EmitEvent,
    SetColor,
    SetEmissive,
    SetSpriteTint,
    SetUiText,
    TriggerCameraShake,
}

impl WorldBuiltin {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "play_cue" => Self::PlayCue,
            "rand_f32" => Self::RandF32,
            "rand_range" => Self::RandRange,
            "rand_int" => Self::RandInt,
            "cooldown_ready" => Self::CooldownReady,
            "get_var" => Self::GetVar,
            "get_var_or" => Self::GetVarOr,
            "set_var" => Self::SetVar,
            "get_global" => Self::GetGlobal,
            "game_get" => Self::GameGet,
            "set_global" => Self::SetGlobal,
            "game_set" => Self::GameSet,
            "game_add" => Self::GameAdd,
            "str" => Self::Str,
            "get_param" => Self::GetParam,
            "action_pressed" => Self::ActionPressed,
            "input_down" => Self::InputDown,
            "input_pressed" => Self::InputPressed,
            "is_pressed" => Self::IsPressed,
            "get_input_axis" => Self::GetInputAxis,
            "input_axis" => Self::InputAxis,
            "action_value" => Self::ActionValue,
            "emit_signal" => Self::EmitSignal,
            "has_signal" => Self::HasSignal,
            "emit_event" => Self::EmitEvent,
            "set_color" => Self::SetColor,
            "set_emissive" => Self::SetEmissive,
            "set_sprite_tint" => Self::SetSpriteTint,
            "set_ui_text" => Self::SetUiText,
            "trigger_camera_shake" => Self::TriggerCameraShake,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::PlayCue => "play_cue",
            Self::RandF32 => "rand_f32",
            Self::RandRange => "rand_range",
            Self::RandInt => "rand_int",
            Self::CooldownReady => "cooldown_ready",
            Self::GetVar => "get_var",
            Self::GetVarOr => "get_var_or",
            Self::SetVar => "set_var",
            Self::GetGlobal => "get_global",
            Self::GameGet => "game_get",
            Self::SetGlobal => "set_global",
            Self::GameSet => "game_set",
            Self::GameAdd => "game_add",
            Self::Str => "str",
            Self::GetParam => "get_param",
            Self::ActionPressed => "action_pressed",
            Self::InputDown => "input_down",
            Self::InputPressed => "input_pressed",
            Self::IsPressed => "is_pressed",
            Self::GetInputAxis => "get_input_axis",
            Self::InputAxis => "input_axis",
            Self::ActionValue => "action_value",
            Self::EmitSignal => "emit_signal",
            Self::HasSignal => "has_signal",
            Self::EmitEvent => "emit_event",
            Self::SetColor => "set_color",
            Self::SetEmissive => "set_emissive",
            Self::SetSpriteTint => "set_sprite_tint",
            Self::SetUiText => "set_ui_text",
            Self::TriggerCameraShake => "trigger_camera_shake",
        }
    }
}

/// Pre-resolved call dispatch target for `IRExpr::Call`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallTarget {
    UserFn(u16),
    Math(MathBuiltin),
    Geometry(GeometryBuiltin),
    Entity(EntityBuiltin),
    World(WorldBuiltin),
    Unknown(u32),
}

/// Flat arena expression node with pre-resolved local slots, interned string literals,
/// pre-resolved field accessors, and enum-dispatched call targets.
#[derive(Clone, Debug)]
pub(crate) enum IRExpr {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(u32),
    Local {
        slot: u16,
        span: Span,
    },
    UnknownIdent {
        name_str: u32,
        span: Span,
    },
    /// Constant-folded unary negation of an int literal (charges exact 1 fuel at `span`).
    NegLitInt {
        value: i64,
        span: Span,
    },
    /// Constant-folded unary negation of a float literal (charges exact 1 fuel at `span`).
    NegLitFloat {
        value: f64,
        span: Span,
    },
    /// Constant-folded logical negation of a bool literal (charges exact 1 fuel at `span`).
    NotLitBool {
        value: bool,
        span: Span,
    },
    Unary {
        op: UnaryOp,
        expr: ExprId,
        span: Span,
    },
    Binary {
        op: BinOp,
        left: ExprId,
        right: ExprId,
        span: Span,
    },
    Field {
        target: ExprId,
        field: FieldKind,
        span: Span,
    },
    Call {
        target: CallTarget,
        arg_start: u32,
        arg_len: u16,
        span: Span,
    },
}

/// Compiled statement with slot-indexed local variables and arena expression IDs.
#[derive(Clone, Debug)]
pub(crate) enum IRStmt {
    Let {
        slot: u16,
        value: ExprId,
        span: Span,
    },
    Assign {
        slot: u16,
        value: ExprId,
        span: Span,
    },
    AssignUnknown {
        name_str: u32,
        value: ExprId,
        span: Span,
    },
    If {
        cond: ExprId,
        then_branch: Vec<IRStmt>,
        else_branch: Option<Vec<IRStmt>>,
        span: Span,
    },
    While {
        cond: ExprId,
        body: Vec<IRStmt>,
        span: Span,
    },
    ForRange {
        slot: u16,
        start: ExprId,
        end: ExprId,
        inclusive: bool,
        body: Vec<IRStmt>,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    Return(Option<ExprId>, Span),
    Expr(ExprId, Span),
}

/// Compiled user-defined function with fixed frame slot count.
#[derive(Clone, Debug)]
pub(crate) struct CompiledFn {
    pub(crate) name_str: u32,
    pub(crate) param_count: u16,
    pub(crate) slot_count: u16,
    pub(crate) body: Vec<IRStmt>,
    pub(crate) span: Span,
}

/// Pre-compiled representation attached to [`super::parser::Program`].
#[derive(Clone, Debug)]
pub(crate) struct CompiledProgram {
    pub(crate) strings: Vec<Box<str>>,
    pub(crate) exprs: Vec<IRExpr>,
    pub(crate) expr_spans: Vec<Span>,
    pub(crate) call_args: Vec<ExprId>,
    pub(crate) functions: Vec<CompiledFn>,
    pub(crate) on_tick_fn: Option<u16>,
    pub(crate) top_slot_count: u16,
    pub(crate) statements: Vec<IRStmt>,
    pub(crate) uses_params: bool,
}

impl CompiledProgram {
    #[inline]
    pub(crate) fn str_at(&self, idx: u32) -> &str {
        &self.strings[idx as usize]
    }

    #[inline]
    pub(crate) fn expr_span(&self, id: ExprId) -> Span {
        self.expr_spans[id.0 as usize]
    }
}

struct ScopeResolver {
    scopes: Vec<Vec<(String, u16)>>,
    next_slot: u16,
    max_slot: u16,
}

impl ScopeResolver {
    fn new() -> Self {
        Self {
            scopes: vec![Vec::new()],
            next_slot: 0,
            max_slot: 0,
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        if let Some(popped) = self.scopes.pop() {
            self.next_slot = self.next_slot.saturating_sub(popped.len() as u16);
        }
    }

    fn define(&mut self, name: &str) -> u16 {
        if let Some(current) = self.scopes.last() {
            for (existing, slot) in current.iter().rev() {
                if existing == name {
                    return *slot;
                }
            }
        }
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        if self.next_slot > self.max_slot {
            self.max_slot = self.next_slot;
        }
        if let Some(current) = self.scopes.last_mut() {
            current.push((name.to_owned(), slot));
        }
        slot
    }

    fn lookup(&self, name: &str) -> Option<u16> {
        for scope in self.scopes.iter().rev() {
            for (existing, slot) in scope.iter().rev() {
                if existing == name {
                    return Some(*slot);
                }
            }
        }
        None
    }
}

struct Compiler {
    strings: Vec<Box<str>>,
    string_map: HashMap<String, u32>,
    exprs: Vec<IRExpr>,
    expr_spans: Vec<Span>,
    call_args: Vec<ExprId>,
    fn_indices: HashMap<String, u16>,
    uses_params: bool,
}

impl Compiler {
    fn new(functions: &[FnDef]) -> Self {
        let mut fn_indices = HashMap::with_capacity(functions.len());
        for (idx, func) in functions.iter().enumerate() {
            fn_indices.insert(func.name.clone(), idx as u16);
        }
        Self {
            strings: Vec::new(),
            string_map: HashMap::new(),
            exprs: Vec::new(),
            expr_spans: Vec::new(),
            call_args: Vec::new(),
            fn_indices,
            uses_params: false,
        }
    }

    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&idx) = self.string_map.get(s) {
            return idx;
        }
        let idx = self.strings.len() as u32;
        self.strings.push(s.into());
        self.string_map.insert(s.to_owned(), idx);
        idx
    }

    fn push_expr(&mut self, expr: IRExpr, span: Span) -> ExprId {
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(expr);
        self.expr_spans.push(span);
        id
    }

    fn resolve_call_target(&mut self, callee: &str) -> CallTarget {
        if let Some(&fn_idx) = self.fn_indices.get(callee) {
            return CallTarget::UserFn(fn_idx);
        }
        if let Some(m) = MathBuiltin::from_name(callee) {
            return CallTarget::Math(m);
        }
        if let Some(g) = GeometryBuiltin::from_name(callee) {
            return CallTarget::Geometry(g);
        }
        if let Some(e) = EntityBuiltin::from_name(callee) {
            return CallTarget::Entity(e);
        }
        if let Some(w) = WorldBuiltin::from_name(callee) {
            if w == WorldBuiltin::GetParam {
                self.uses_params = true;
            }
            return CallTarget::World(w);
        }
        CallTarget::Unknown(self.intern(callee))
    }

    fn compile_expr(&mut self, expr: &Expr, scopes: &ScopeResolver) -> ExprId {
        let span = expr.span();
        match expr {
            Expr::Null(_) => self.push_expr(IRExpr::Null, span),
            Expr::Bool(b, _) => self.push_expr(IRExpr::Bool(*b), span),
            Expr::Int(i, _) => self.push_expr(IRExpr::Int(*i), span),
            Expr::Float(f, _) => self.push_expr(IRExpr::Float(canonical_f64(*f)), span),
            Expr::Str(s, _) => {
                let idx = self.intern(s);
                self.push_expr(IRExpr::Str(idx), span)
            }
            Expr::Ident(name, s) => match scopes.lookup(name) {
                Some(slot) => self.push_expr(IRExpr::Local { slot, span: *s }, *s),
                None => {
                    let name_str = self.intern(name);
                    self.push_expr(IRExpr::UnknownIdent { name_str, span: *s }, *s)
                }
            },
            Expr::Unary {
                op,
                expr: inner,
                span: s,
            } => {
                // Fold literal unary operations while preserving exact 1-fuel cost and span.
                match (*op, inner.as_ref()) {
                    (UnaryOp::Neg, Expr::Int(i, _)) => {
                        if let Some(neg) = i.checked_neg()
                            && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&neg)
                        {
                            return self.push_expr(
                                IRExpr::NegLitInt {
                                    value: neg,
                                    span: *s,
                                },
                                *s,
                            );
                        }
                    }
                    (UnaryOp::Neg, Expr::Float(f, _)) => {
                        let neg = -canonical_f64(*f);
                        if is_finite_wire_f64(neg) {
                            return self.push_expr(
                                IRExpr::NegLitFloat {
                                    value: canonical_f64(neg),
                                    span: *s,
                                },
                                *s,
                            );
                        }
                    }
                    (UnaryOp::Not, Expr::Bool(b, _)) => {
                        return self.push_expr(
                            IRExpr::NotLitBool {
                                value: !*b,
                                span: *s,
                            },
                            *s,
                        );
                    }
                    _ => {}
                }
                let inner_id = self.compile_expr(inner, scopes);
                self.push_expr(
                    IRExpr::Unary {
                        op: *op,
                        expr: inner_id,
                        span: *s,
                    },
                    *s,
                )
            }
            Expr::Binary {
                op,
                left,
                right,
                span: s,
            } => {
                let left_id = self.compile_expr(left, scopes);
                let right_id = self.compile_expr(right, scopes);
                self.push_expr(
                    IRExpr::Binary {
                        op: *op,
                        left: left_id,
                        right: right_id,
                        span: *s,
                    },
                    *s,
                )
            }
            Expr::Field {
                target,
                field,
                span: s,
            } => {
                let target_id = self.compile_expr(target, scopes);
                let field_kind = match field.as_str() {
                    "x" => FieldKind::X,
                    "y" => FieldKind::Y,
                    "z" => FieldKind::Z,
                    other => FieldKind::Unknown(self.intern(other)),
                };
                self.push_expr(
                    IRExpr::Field {
                        target: target_id,
                        field: field_kind,
                        span: *s,
                    },
                    *s,
                )
            }
            Expr::Call {
                callee,
                args,
                span: s,
            } => {
                let target = self.resolve_call_target(callee);
                // Compile args first into a small local Vec because nested calls also append to `self.call_args`.
                let mut compiled_args = Vec::with_capacity(args.len());
                for arg in args {
                    compiled_args.push(self.compile_expr(arg, scopes));
                }
                let arg_start = self.call_args.len() as u32;
                let arg_len = compiled_args.len() as u16;
                self.call_args.extend(compiled_args);
                self.push_expr(
                    IRExpr::Call {
                        target,
                        arg_start,
                        arg_len,
                        span: *s,
                    },
                    *s,
                )
            }
        }
    }

    fn compile_block(&mut self, stmts: &[Stmt], scopes: &mut ScopeResolver) -> Vec<IRStmt> {
        scopes.push_scope();
        let out = self.compile_stmts(stmts, scopes);
        scopes.pop_scope();
        out
    }

    fn compile_stmts(&mut self, stmts: &[Stmt], scopes: &mut ScopeResolver) -> Vec<IRStmt> {
        let mut out = Vec::with_capacity(stmts.len());
        for stmt in stmts {
            out.push(self.compile_stmt(stmt, scopes));
        }
        out
    }

    fn compile_stmt(&mut self, stmt: &Stmt, scopes: &mut ScopeResolver) -> IRStmt {
        match stmt {
            Stmt::Let { name, value, span } => {
                // Evaluate initializer in outer/current bindings BEFORE defining `name`
                // so `let x = x + 1;` reads the prior binding of `x` identically to runtime.
                let val_id = self.compile_expr(value, scopes);
                let slot = scopes.define(name);
                IRStmt::Let {
                    slot,
                    value: val_id,
                    span: *span,
                }
            }
            Stmt::Assign { name, value, span } => {
                let val_id = self.compile_expr(value, scopes);
                match scopes.lookup(name) {
                    Some(slot) => IRStmt::Assign {
                        slot,
                        value: val_id,
                        span: *span,
                    },
                    None => {
                        let name_str = self.intern(name);
                        IRStmt::AssignUnknown {
                            name_str,
                            value: val_id,
                            span: *span,
                        }
                    }
                }
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                let cond_id = self.compile_expr(cond, scopes);
                let then_ir = self.compile_block(then_branch, scopes);
                let else_ir = else_branch
                    .as_ref()
                    .map(|branch| self.compile_block(branch, scopes));
                IRStmt::If {
                    cond: cond_id,
                    then_branch: then_ir,
                    else_branch: else_ir,
                    span: *span,
                }
            }
            Stmt::While { cond, body, span } => {
                let cond_id = self.compile_expr(cond, scopes);
                let body_ir = self.compile_block(body, scopes);
                IRStmt::While {
                    cond: cond_id,
                    body: body_ir,
                    span: *span,
                }
            }
            Stmt::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
                span,
            } => {
                let start_id = self.compile_expr(start, scopes);
                let end_id = self.compile_expr(end, scopes);
                scopes.push_scope();
                let slot = scopes.define(var);
                let body_ir = self.compile_stmts(body, scopes);
                scopes.pop_scope();
                IRStmt::ForRange {
                    slot,
                    start: start_id,
                    end: end_id,
                    inclusive: *inclusive,
                    body: body_ir,
                    span: *span,
                }
            }
            Stmt::Break(span) => IRStmt::Break(*span),
            Stmt::Continue(span) => IRStmt::Continue(*span),
            Stmt::Return(expr, span) => {
                let expr_id = expr.as_ref().map(|e| self.compile_expr(e, scopes));
                IRStmt::Return(expr_id, *span)
            }
            Stmt::Expr(expr, span) => {
                let expr_id = self.compile_expr(expr, scopes);
                IRStmt::Expr(expr_id, *span)
            }
        }
    }
}

pub(crate) fn compile_program(functions: &[FnDef], statements: &[Stmt]) -> CompiledProgram {
    let mut compiler = Compiler::new(functions);
    let mut compiled_fns = Vec::with_capacity(functions.len());
    for func in functions {
        let mut fn_scopes = ScopeResolver::new();
        for param in &func.params {
            fn_scopes.define(param);
        }
        let body = compiler.compile_stmts(&func.body, &mut fn_scopes);
        let name_str = compiler.intern(&func.name);
        compiled_fns.push(CompiledFn {
            name_str,
            param_count: func.params.len() as u16,
            slot_count: fn_scopes.max_slot,
            body,
            span: func.span,
        });
    }

    let mut top_scopes = ScopeResolver::new();
    let compiled_stmts = compiler.compile_stmts(statements, &mut top_scopes);

    let on_tick_fn = if statements.is_empty() {
        compiler
            .fn_indices
            .get("on_tick")
            .copied()
            .filter(|&idx| compiled_fns[idx as usize].param_count == 0)
    } else {
        None
    };

    CompiledProgram {
        strings: compiler.strings,
        exprs: compiler.exprs,
        expr_spans: compiler.expr_spans,
        call_args: compiler.call_args,
        functions: compiled_fns,
        on_tick_fn,
        top_slot_count: top_scopes.max_slot,
        statements: compiled_stmts,
        uses_params: compiler.uses_params,
    }
}
