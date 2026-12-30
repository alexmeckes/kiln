//! Flat bytecode compiler for `engine.script@1`.
//!
//! Compiles a [`CompiledProgram`] once at parse time into contiguous [`BytecodeChunk`]s
//! (`Vec<Op>` with parallel cold `Vec<Span>` and cold `fused_spans` tables) so steady-state
//! tick execution runs in a single non-recursive iterative loop over compact 8-byte
//! instructions with direct-slot arithmetic/store super-instructions, compare-and-branch
//! fusion, fast direct-slot user calls, fused literal-key host ops, and automatic peephole
//! fuel coalescing. Preserves 100% bit-exact fuel accounting, spans, error codes, and
//! determinism.

mod builder;
mod emit_expr;
mod emit_stmt;
mod opcodes;
pub(crate) mod reg_tier;

pub(crate) use opcodes::{
    BinKind, BytecodeChunk, BytecodeProgram, CmpKind, Op, ScriptPurity, WorldGetKind, WorldSetKind,
};
pub(crate) use reg_tier::{RegChunk, RegKind, RegOp, compile_reg_chunk};

use crate::script_vm::compiler::{CompiledProgram, EntityBuiltin, WorldBuiltin};
use crate::script_vm::parser::Span;
use builder::{BytecodeEmitter, ChunkBuilder};

fn classify_entity_builtin(purity: &mut ScriptPurity, builtin: EntityBuiltin, argc: u8) {
    match builtin {
        EntityBuiltin::EntityId
        | EntityBuiltin::Tick
        | EntityBuiltin::Dt
        | EntityBuiltin::GetPos
        | EntityBuiltin::Distance
        | EntityBuiltin::GetRotation
        | EntityBuiltin::GetScale => {}
        EntityBuiltin::EntityCount
        | EntityBuiltin::GetLabel
        | EntityBuiltin::GetParent
        | EntityBuiltin::GetChildrenCount
        | EntityBuiltin::HasComponent
        | EntityBuiltin::CountEntitiesWithComponent
        | EntityBuiltin::IsActive => purity.reads_entity_metadata = true,
        EntityBuiltin::GetPosX | EntityBuiltin::GetPosY | EntityBuiltin::GetPosZ => {
            if argc > 0 {
                purity.reads_other_transform = true;
            }
        }
        EntityBuiltin::FindEntityByLabel => {
            purity.uses_label_index = true;
        }
        EntityBuiltin::SetPos
        | EntityBuiltin::Translate
        | EntityBuiltin::MoveBy
        | EntityBuiltin::SetRotation
        | EntityBuiltin::SetRotationEuler
        | EntityBuiltin::LookAt
        | EntityBuiltin::SetScale => {
            purity.writes_own_transform = true;
        }
        EntityBuiltin::GetEntityPos
        | EntityBuiltin::DistanceTo
        | EntityBuiltin::GetEntityRotation
        | EntityBuiltin::GetEntityScale => {
            purity.reads_other_transform = true;
        }
        EntityBuiltin::FindNearestEntity
        | EntityBuiltin::CountEntitiesInRadius
        | EntityBuiltin::FindEntityInRadius
        | EntityBuiltin::FindNearestWithComponent => {
            purity.reads_other_transform = true;
            purity.uses_spatial_index = true;
        }
        EntityBuiltin::MoveTowardEntity => {
            purity.writes_own_transform = true;
            purity.reads_other_transform = true;
        }
        EntityBuiltin::SetEntityPos
        | EntityBuiltin::SetVisible
        | EntityBuiltin::SetActive
        | EntityBuiltin::SpawnPrimitive
        | EntityBuiltin::DespawnEntity
        | EntityBuiltin::DespawnSelf => {
            purity.self_only = false;
        }
    }
}

fn classify_world_builtin(
    purity: &mut ScriptPurity,
    builtin: WorldBuiltin,
    argc: u8,
    lit_key: Option<&str>,
) {
    match builtin {
        WorldBuiltin::GetVar
        | WorldBuiltin::SetVar
        | WorldBuiltin::Str
        | WorldBuiltin::GetParam
        | WorldBuiltin::ActionPressed
        | WorldBuiltin::InputDown
        | WorldBuiltin::InputPressed
        | WorldBuiltin::IsPressed
        | WorldBuiltin::GetInputAxis
        | WorldBuiltin::InputAxis
        | WorldBuiltin::ActionValue
        | WorldBuiltin::HasSignal
        | WorldBuiltin::RandInt => {}
        WorldBuiltin::GetVarOr | WorldBuiltin::GetGlobal | WorldBuiltin::GameGet => {
            purity.reads_globals = true;
            if lit_key.is_none_or(|k| k.starts_with("__cd:")) {
                purity.reads_cd_global = true;
            }
        }
        WorldBuiltin::CooldownReady => {
            purity.writes_cooldown = true;
            purity.reads_globals = true;
        }
        WorldBuiltin::RandF32 => {
            // 0-arg rand_f32() advances shared `ScriptState::rng`; 1-arg is pure stateless.
            if argc == 0 {
                purity.self_only = false;
            }
        }
        WorldBuiltin::RandRange => {
            // 2-arg rand_range(min, max) advances shared `ScriptState::rng`; 3-arg is pure stateless.
            if argc == 2 {
                purity.self_only = false;
            }
        }
        WorldBuiltin::PlayCue | WorldBuiltin::EmitSignal | WorldBuiltin::EmitEvent => {
            purity.emits_ordered_outputs = true;
        }
        WorldBuiltin::SetColor | WorldBuiltin::SetEmissive | WorldBuiltin::SetSpriteTint => {
            purity.writes_visual = true;
        }
        WorldBuiltin::GameAdd => {
            purity.writes_game_add = true;
            purity.reads_globals = true;
            if lit_key.is_none_or(|k| k.starts_with("__cd:")) {
                purity.reads_cd_global = true;
            }
        }
        WorldBuiltin::SetGlobal
        | WorldBuiltin::GameSet
        | WorldBuiltin::SetUiText
        | WorldBuiltin::TriggerCameraShake => {
            purity.self_only = false;
        }
    }
}

fn classify_chunk(purity: &mut ScriptPurity, ops: &[Op], strings: &[Box<str>]) {
    for &op in ops {
        match op {
            Op::CallEntity(b, argc)
            | Op::CallEntityFuel(b, argc)
            | Op::CallEntityPop(b, argc)
            | Op::CallEntityPopFuel(b, argc) => classify_entity_builtin(purity, b, argc),
            Op::CallEntity0Fuel(b) | Op::StoreEntity0Fuel(b, _) => {
                classify_entity_builtin(purity, b, 0)
            }
            Op::StoreFindByLabelLit { .. } => {
                purity.uses_label_index = true;
            }
            Op::StoreFindNearestLit { .. } => {
                purity.reads_other_transform = true;
                purity.uses_spatial_index = true;
            }
            Op::JumpIfCooldownNotReady { .. } => {
                purity.writes_cooldown = true;
                purity.reads_globals = true;
            }
            Op::CallWorld(wb, argc)
            | Op::CallWorldFuel(wb, argc)
            | Op::CallWorldPop(wb, argc)
            | Op::CallWorldPopFuel(wb, argc) => classify_world_builtin(purity, wb, argc, None),
            Op::CallWorldLit1Fuel(wb, key_idx) => {
                let key = strings.get(key_idx as usize).map(|s| s.as_ref());
                classify_world_builtin(purity, wb, 1, key);
            }
            Op::CallWorldGetLit2(wb, key_idx)
            | Op::CallWorldGetLit2Fuel(wb, key_idx)
            | Op::CallWorldSetLit2(wb, key_idx)
            | Op::CallWorldSetLit2Fuel(wb, key_idx) => {
                let key = strings.get(key_idx as usize).map(|s| s.as_ref());
                classify_world_builtin(purity, wb, 2, key);
            }
            Op::PushWorldGetLitFloat { kind, key_idx, .. }
            | Op::PushWorldGetLitSmallInt { kind, key_idx, .. }
            | Op::PushWorldGetLitBool { kind, key_idx, .. }
            | Op::StoreWorldGetLitSmallInt { kind, key_idx, .. }
            | Op::StoreWorldGetLitFloat { kind, key_idx, .. }
            | Op::StoreWorldGetLitBool { kind, key_idx, .. }
            | Op::StoreWorldGetLitStr { kind, key_idx, .. }
            | Op::StoreWorldGetLitNull { kind, key_idx, .. } => {
                if matches!(kind, WorldGetKind::Global | WorldGetKind::VarOr) {
                    purity.reads_globals = true;
                    if strings
                        .get(key_idx as usize)
                        .is_none_or(|k| k.starts_with("__cd:"))
                    {
                        purity.reads_cd_global = true;
                    }
                }
            }
            Op::WorldSetLitSlot { kind, key_idx, .. }
            | Op::WorldSetLitSmallInt { kind, key_idx, .. }
            | Op::WorldSetLitFloat { kind, key_idx, .. }
            | Op::WorldSetLitBool { kind, key_idx, .. }
            | Op::WorldSetLitPop(kind, key_idx) => match kind {
                WorldSetKind::SetVar => {}
                WorldSetKind::GameAdd => {
                    purity.writes_game_add = true;
                    purity.reads_globals = true;
                    if strings
                        .get(key_idx as usize)
                        .is_none_or(|k| k.starts_with("__cd:"))
                    {
                        purity.reads_cd_global = true;
                    }
                }
                WorldSetKind::SetGlobal => {
                    purity.self_only = false;
                }
            },
            _ => {}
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
        let mut bc_chunk = BytecodeChunk {
            ops: chunk.ops,
            spans: chunk.spans,
            fused_spans: chunk.fused_spans,
            reg: None,
            slot_count: func.slot_count,
            param_count: func.param_count,
            name_str: func.name_str,
        };
        bc_chunk.reg = compile_reg_chunk(&bc_chunk);
        functions.push(bc_chunk);
    }

    let mut top_chunk = ChunkBuilder::new();
    emitter.emit_stmts(&ir.statements, &mut top_chunk);
    top_chunk.emit(Op::ReturnNull, Span::default());

    let mut purity = ScriptPurity {
        self_only: true,
        ..ScriptPurity::default()
    };
    classify_chunk(&mut purity, &top_chunk.ops, &ir.strings);
    for func in &functions {
        classify_chunk(&mut purity, &func.ops, &ir.strings);
    }

    let mut top_bc = BytecodeChunk {
        ops: top_chunk.ops,
        spans: top_chunk.spans,
        fused_spans: top_chunk.fused_spans,
        reg: None,
        slot_count: ir.top_slot_count,
        param_count: 0,
        name_str: 0,
    };
    top_bc.reg = compile_reg_chunk(&top_bc);

    // A short instruction stream can still do substantial work in a loop,
    // a user function or a world query. Exclude those cases conservatively.
    let short_local_program = purity.self_only
        && functions.is_empty()
        && top_bc.ops.len() <= 64
        && !purity.uses_spatial_index
        && !purity.uses_label_index
        && !top_bc.ops.iter().any(|op| {
            matches!(
                op,
                Op::ForStep { .. } | Op::Jump(_) | Op::IncSlotJump { .. } | Op::DecSlotJump { .. }
            )
        });
    BytecodeProgram {
        strings: ir.strings.clone(),
        ints: emitter.ints,
        floats: emitter.floats,
        functions,
        top: top_bc,
        has_top_statements: !ir.statements.is_empty(),
        short_local_program,
        on_tick_fn: ir.on_tick_fn,
        purity,
    }
}

#[test]
fn small_batch_hint_keeps_loops_functions_and_world_queries_parallel() {
    let short = |source| {
        crate::script_vm::parse_program(source)
            .unwrap()
            .bytecode
            .short_local_program
    };
    assert!(short("translate(sin(tick() * dt()), 0.0, 0.0);"));
    assert!(!short("for i in 0..100 { translate(1.0, 0.0, 0.0); }"));
    assert!(!short("let i = 0; while i < 100 { i = i + 1; }"));
    assert!(!short("fn f(x) { return sin(x); } let y = f(dt());"));
    assert!(!short("let n = count_entities_in_radius(get_pos(), 5.0);"));
    assert!(!short(r#"let id = find_entity_by_label("Player");"#));
    assert!(!short(&"translate(1.0, 0.0, 0.0);".repeat(80)));
}
