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

pub(crate) use opcodes::{
    BinKind, BytecodeChunk, BytecodeProgram, CmpKind, Op, WorldGetKind, WorldSetKind,
};

use crate::script_vm::compiler::CompiledProgram;
use crate::script_vm::parser::Span;
use builder::{BytecodeEmitter, ChunkBuilder};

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
    }
}
