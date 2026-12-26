//! Fixed-tick `step_scripts` system loop, parallel `SelfOnly` script batch execution,
//! and reusable thread-local scratch buffers.

use super::cache::{
    GLOBAL_TL_HITS, HandleCachedScript, TL_SCRIPT_CACHE, current_cache_generation,
    get_or_compile_script_global,
};
use super::parallel_host::{
    CooldownWriteKey, ParallelBatchItem, ParallelEntityOutput, ParallelScriptHost, VarWriteKey,
};
use super::stores::{
    DenseGlobalsStore, DenseParamsStore, EntityVarsShadow, INVALID_VAR_ID, ScriptLabelIndex,
    ScriptSpatialIndex, ScriptStateWarmKey, VarInterner, fx_hash_bytes,
};
use super::world_host::WorldScriptHost;
use crate::script_vm::eval::{EvalScratch, evaluate_program_with_scratch};
use crate::script_vm::parser::Program;
use crate::script_vm::{
    MAX_SCRIPT_ENTITIES, MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ERRORS, MAX_SCRIPT_FUEL,
    MAX_SCRIPT_GLOBALS, MAX_SCRIPT_SIGNALS, MAX_SCRIPT_STRING_BYTES, MIN_SCRIPT_FUEL, SCRIPT,
    ScriptComponent, ScriptErrorReceipt, ScriptState,
};
use engine_core::{EngineWorld, EntityHandle, TickContext, Transform, activation::Activation};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Minimum contiguous `SelfOnly` active scripts before fanning out across `engine_model::parallel`.
const PARALLEL_SELF_ONLY_THRESHOLD: usize = 8;

fn sanitize_error_message(message: &str) -> String {
    let mut out = String::with_capacity(message.len().min(MAX_SCRIPT_STRING_BYTES));
    for ch in message.chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > MAX_SCRIPT_STRING_BYTES {
            break;
        }
        out.push(safe);
    }
    out
}

const MAX_SCRIPT_SCRATCH_ENTITIES_CAP: usize = MAX_SCRIPT_ENTITIES * 2;
const MAX_STEP_HANDLE_SLOTS: usize = 16_384;

#[derive(Default)]
struct ScriptStepScratch {
    entity_handles: Vec<EntityHandle>,
    cur_entity_id: String,
    compiled: Vec<Option<(Arc<Program>, u32)>>,
    handle_slots_gen: u64,
    handle_slots: Vec<Option<HandleCachedScript>>,
    ran_flags: Vec<bool>,
    ran_fuel: Vec<u32>,
    ran_despawned_ids: Vec<String>,
    active_signals: Vec<String>,
    event_buf: String,
    label_index: RefCell<ScriptLabelIndex>,
    spatial_index: RefCell<ScriptSpatialIndex>,
    radius_matches: RefCell<Vec<(f64, EntityHandle)>>,
    var_interner: VarInterner,
    dense_globals: DenseGlobalsStore,
    entity_vars_shadow: EntityVarsShadow,
    dense_params: DenseParamsStore,
    eval_scratch: EvalScratch,
    causal_scratch: Option<Box<crate::script_vm::causal::CausalScratch>>,
}

fn insert_handle_slot_into(
    handle_slots: &mut Vec<Option<HandleCachedScript>>,
    handle: EntityHandle,
    source: Arc<str>,
    source_ptr: usize,
    program: Arc<Program>,
    interner_epoch: u64,
    lit_var_ids: Arc<[u16]>,
) {
    let idx = handle.index();
    if idx >= MAX_STEP_HANDLE_SLOTS {
        return;
    }
    if handle_slots.len() <= idx {
        handle_slots.resize(idx + 1, None);
    }
    let source_len = source.len();
    let source_hash = fx_hash_bytes(source.as_bytes());
    handle_slots[idx] = Some(HandleCachedScript {
        source,
        source_hash,
        source_len,
        source_ptr,
        program,
        interner_epoch,
        lit_var_ids,
    });
}

impl ScriptStepScratch {
    #[inline]
    fn sync_handle_slots_gen(&mut self) {
        let cur_gen = current_cache_generation();
        if self.handle_slots_gen != cur_gen {
            self.handle_slots.clear();
            self.handle_slots_gen = cur_gen;
        }
    }

    fn reset_and_cap(&mut self) {
        self.entity_handles.clear();
        if self.entity_handles.capacity() > MAX_SCRIPT_SCRATCH_ENTITIES_CAP {
            self.entity_handles.shrink_to_fit();
        }
        self.cur_entity_id.clear();
        if self.cur_entity_id.capacity() > 64 {
            self.cur_entity_id.shrink_to_fit();
        }
        self.compiled.clear();
        if self.compiled.capacity() > MAX_SCRIPT_SCRATCH_ENTITIES_CAP {
            self.compiled.shrink_to_fit();
        }
        self.ran_flags.clear();
        if self.ran_flags.capacity() > MAX_SCRIPT_SCRATCH_ENTITIES_CAP {
            self.ran_flags.shrink_to_fit();
        }
        self.ran_fuel.clear();
        if self.ran_fuel.capacity() > MAX_SCRIPT_SCRATCH_ENTITIES_CAP {
            self.ran_fuel.shrink_to_fit();
        }
        self.ran_despawned_ids.clear();
        if self.ran_despawned_ids.capacity() > 32 {
            self.ran_despawned_ids.shrink_to_fit();
        }
        self.active_signals.clear();
        if self.active_signals.capacity() > MAX_SCRIPT_SIGNALS {
            self.active_signals.shrink_to_fit();
        }
        self.event_buf.clear();
        if self.event_buf.capacity() > 512 {
            self.event_buf.shrink_to_fit();
        }
        self.label_index.borrow_mut().cap();
        self.spatial_index.borrow_mut().cap();
        {
            let mut rm = self.radius_matches.borrow_mut();
            rm.clear();
            if rm.capacity() > 128 {
                rm.shrink_to_fit();
            }
        }
        let prev_epoch = self.var_interner.epoch;
        self.var_interner.maybe_reset_if_oversized();
        if self.var_interner.epoch != prev_epoch {
            self.dense_globals.invalidate_and_clear();
            self.entity_vars_shadow.invalidate_all();
        }
        self.dense_globals.cap();
        self.entity_vars_shadow.cap();
        self.dense_params.cap();
        self.eval_scratch.clear_and_cap();
        if let Some(causal) = &mut self.causal_scratch {
            causal.reset_and_cap();
        }
    }
}

thread_local! {
    static SCRIPT_STEP_SCRATCH: std::cell::RefCell<ScriptStepScratch> =
        std::cell::RefCell::new(ScriptStepScratch::default());
}

fn with_script_step_scratch<R>(f: impl FnOnce(&mut ScriptStepScratch) -> R) -> R {
    let mut scratch = SCRIPT_STEP_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = SCRIPT_STEP_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptStepScratchCaps {
    pub entity_ids_cap: usize,
    pub compiled_cap: usize,
    pub ran_flags_cap: usize,
    pub eval_caps: (usize, usize, usize),
}

#[doc(hidden)]
pub fn script_step_scratch_caps() -> ScriptStepScratchCaps {
    SCRIPT_STEP_SCRATCH.with(|cell| {
        let s = cell.borrow();
        ScriptStepScratchCaps {
            entity_ids_cap: s.entity_handles.capacity(),
            compiled_cap: s.compiled.capacity(),
            ran_flags_cap: s.ran_flags.capacity(),
            eval_caps: s.eval_scratch.capacities(),
        }
    })
}

type ResolvedScript = (Arc<str>, Arc<Program>, Arc<[u16]>);
type ActiveScriptEntry = (u32, Arc<Program>, Arc<[u16]>);
type PendingScriptEntry = (usize, EntityHandle, u32, Arc<Program>, Arc<[u16]>);

/// Resolve an uncached script (cold path: cache miss or hot-reload) and populate both
/// `TL_SCRIPT_CACHE` and the per-thread `ScriptStepScratch::handle_slots` table.
#[cold]
#[inline(never)]
fn resolve_script_miss(
    handle: EntityHandle,
    entity_id: &str,
    source: &str,
    source_ptr: usize,
    interner_epoch: u64,
    interner: &mut VarInterner,
    tl_hits: &mut u64,
) -> Result<ResolvedScript, String> {
    if let Some((src, compiled)) = TL_SCRIPT_CACHE
        .try_with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.sync_generation();
            tl.cache.lookup_hit(entity_id, source)
        })
        .ok()
        .flatten()
    {
        *tl_hits += 1;
        let lit_ids = interner.intern_program_strings(&compiled.bytecode.strings);
        let _ = TL_SCRIPT_CACHE.try_with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.insert_handle_slot(
                handle,
                Arc::clone(&src),
                source_ptr,
                Arc::clone(&compiled),
                interner_epoch,
                Arc::clone(&lit_ids),
            );
        });
        return Ok((src, compiled, lit_ids));
    }
    let (owned_source, compiled) = get_or_compile_script_global(entity_id, source)?;
    let lit_ids = interner.intern_program_strings(&compiled.bytecode.strings);
    let _ = TL_SCRIPT_CACHE.try_with(|cell| {
        let mut tl = cell.borrow_mut();
        tl.sync_generation();
        tl.cache
            .insert_compiled(entity_id, Arc::clone(&owned_source), &compiled);
        tl.insert_handle_slot(
            handle,
            Arc::clone(&owned_source),
            source_ptr,
            Arc::clone(&compiled),
            interner_epoch,
            Arc::clone(&lit_ids),
        );
    });
    Ok((owned_source, compiled, lit_ids))
}

/// Fast compiled-script slot check: matches `(interner_epoch, source_len, source_hash)`
/// and skips full byte-by-byte `memcmp` whenever `source_ptr` is unchanged; verifies
/// exact byte equality once when `source_ptr` moves (e.g. restore/reallocation).
#[inline]
fn check_handle_slot_hit(
    handle_slots: &mut [Option<HandleCachedScript>],
    handle: EntityHandle,
    interner_epoch: u64,
    source: &str,
) -> bool {
    let src_bytes = source.as_bytes();
    let src_len = src_bytes.len();
    let src_ptr = src_bytes.as_ptr() as usize;
    let src_hash = fx_hash_bytes(src_bytes);
    if let Some(Some(slot)) = handle_slots.get_mut(handle.index())
        && slot.interner_epoch == interner_epoch
        && slot.source_len == src_len
        && slot.source_hash == src_hash
    {
        if slot.source_ptr == src_ptr {
            return true;
        }
        if slot.source.as_bytes() == src_bytes {
            slot.source_ptr = src_ptr;
            return true;
        }
    }
    false
}

/// Ensure the active script component on `handle` is compiled and cached in `handle_slots`,
/// returning `Some((fuel_limit, program, lit_var_ids))` or `None` if inactive/disabled.
fn resolve_active_entity_script(
    world: &EngineWorld,
    handle: EntityHandle,
    has_activation: bool,
    interner_epoch: u64,
    scratch: &mut ScriptStepScratch,
    tl_hits: &mut u64,
) -> Result<Option<ActiveScriptEntry>, String> {
    let Some(id_str) = world.entity_id(handle) else {
        return Ok(None);
    };
    if has_activation {
        if world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| !a.enabled)
        {
            return Ok(None);
        }
        if world.parent_by_handle(handle).is_some() && !world.is_entity_active(id_str) {
            return Ok(None);
        }
    }
    let Some(component) = world.get_by_handle::<ScriptComponent>(handle) else {
        return Ok(None);
    };
    if !component.enabled {
        return Ok(None);
    }
    let fuel_limit = component.fuel_limit.clamp(MIN_SCRIPT_FUEL, MAX_SCRIPT_FUEL);
    if check_handle_slot_hit(
        &mut scratch.handle_slots,
        handle,
        interner_epoch,
        &component.source,
    ) {
        *tl_hits += 1;
        let slot = scratch.handle_slots[handle.index()].as_ref().unwrap();
        return Ok(Some((
            fuel_limit,
            Arc::clone(&slot.program),
            Arc::clone(&slot.lit_var_ids),
        )));
    }
    let source_ptr = component.source.as_ptr() as usize;
    let (owned_source, program, lit_var_ids) = resolve_script_miss(
        handle,
        id_str,
        &component.source,
        source_ptr,
        interner_epoch,
        &mut scratch.var_interner,
        tl_hits,
    )?;
    insert_handle_slot_into(
        &mut scratch.handle_slots,
        handle,
        owned_source,
        source_ptr,
        Arc::clone(&program),
        interner_epoch,
        Arc::clone(&lit_var_ids),
    );
    Ok(Some((fuel_limit, program, lit_var_ids)))
}

/// Update `state.last_fuel_used` in lockstep when all live keys match in ascending order
/// (zero `BTreeMap` lookups in steady state), falling back to exact map updates otherwise.
fn sync_last_fuel_used(
    world: &EngineWorld,
    state: &mut ScriptState,
    handles: &[EntityHandle],
    ran: &[bool],
    ran_fuel: &[u32],
    ran_count: usize,
    despawned: &[String],
) {
    if despawned.is_empty() && state.last_fuel_used.len() == ran_count {
        let mut all_matched = true;
        let mut iter = state.last_fuel_used.iter_mut();
        for idx in 0..handles.len() {
            if !ran[idx] {
                continue;
            }
            let Some(id) = world.entity_id(handles[idx]) else {
                all_matched = false;
                break;
            };
            let Some((k, slot)) = iter.next() else {
                all_matched = false;
                break;
            };
            if k.as_str() != id {
                all_matched = false;
                break;
            }
            *slot = ran_fuel[idx];
        }
        if all_matched && iter.next().is_none() {
            return;
        }
    }

    let prev_fuel_len = state.last_fuel_used.len();
    let mut updated_existing_fuel = 0usize;
    for idx in 0..handles.len() {
        if !ran[idx] {
            continue;
        }
        let Some(entity_id) = world.entity_id(handles[idx]) else {
            continue;
        };
        if let Some(slot) = state.last_fuel_used.get_mut(entity_id) {
            *slot = ran_fuel[idx];
            updated_existing_fuel += 1;
        } else {
            state
                .last_fuel_used
                .insert(entity_id.to_owned(), ran_fuel[idx]);
        }
    }
    if updated_existing_fuel < prev_fuel_len {
        state.last_fuel_used.retain(|k, _| {
            if despawned.iter().any(|d| d == k) {
                return true;
            }
            let Some(h) = world.entity_handle(k) else {
                return false;
            };
            handles
                .binary_search_by(|&cand| world.entity_id(cand).unwrap_or("").cmp(k.as_str()))
                .is_ok_and(|pos| handles[pos] == h && ran[pos])
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_single_sequential(
    world: &mut EngineWorld,
    tick: &TickContext,
    state: &mut ScriptState,
    scratch: &mut ScriptStepScratch,
    idx: usize,
    handle: EntityHandle,
    fuel_limit: u32,
    program: &Program,
    lit_var_ids: &[u16],
    has_activation: &mut bool,
    is_causal: bool,
    ran_count: &mut usize,
) -> Result<(), String> {
    let Some(id_str) = world.entity_id(handle) else {
        return Ok(());
    };
    scratch.cur_entity_id.clear();
    scratch.cur_entity_id.push_str(id_str);
    if let Some(component) = world.get_by_handle::<ScriptComponent>(handle) {
        if component.params.is_empty() {
            scratch.dense_params.clear();
        } else {
            scratch
                .dense_params
                .load_from_map(&component.params, &mut scratch.var_interner);
        }
    }

    scratch.ran_flags[idx] = true;
    *ran_count += 1;
    let entity_id = scratch.cur_entity_id.as_str();
    if is_causal && let Some(causal) = scratch.causal_scratch.as_deref_mut() {
        causal.capture(world, state, entity_id);
    }

    let cached_transform = world.get_by_handle::<Transform>(handle).cloned();
    let (eval_result, despawn_requested) = {
        let mut host = WorldScriptHost {
            world,
            tick,
            entity_handle: handle,
            entity_id,
            entity_handles: scratch.entity_handles.as_slice(),
            lit_var_ids,
            active_signals: scratch.active_signals.as_slice(),
            label_index: &scratch.label_index,
            spatial_index: &scratch.spatial_index,
            radius_matches: &scratch.radius_matches,
            event_buf: &mut scratch.event_buf,
            state,
            interner: &mut scratch.var_interner,
            dense_globals: &mut scratch.dense_globals,
            entity_vars_shadow: &mut scratch.entity_vars_shadow,
            dense_params: &scratch.dense_params,
            cached_transform,
            transform_dirty: false,
            translation_dirty: false,
            has_activation: *has_activation,
            despawn_requested: false,
        };
        let res = evaluate_program_with_scratch(
            program,
            &mut host,
            fuel_limit,
            &mut scratch.eval_scratch,
        );
        host.flush_transform();
        // This script may have created the world's first `Activation` override.
        *has_activation = host.has_activation;
        (res, host.despawn_requested)
    };

    // Flush ONLY dirty entity vars for this entity back to canonical `state.entity_vars`.
    scratch
        .entity_vars_shadow
        .flush_entity_dirty(handle, entity_id, state, &scratch.var_interner);

    let (fuel_used, script_error) = match eval_result {
        Ok(outcome) => (outcome.fuel_used, None),
        Err((err, fuel_used)) => {
            let msg = sanitize_error_message(&err.to_string());
            if state.last_errors.len() == MAX_SCRIPT_ERRORS {
                state.last_errors.remove(0);
            }
            state.last_errors.push(ScriptErrorReceipt {
                tick: tick.tick,
                entity_id: entity_id.to_owned(),
                code: err.code.to_owned(),
                message: msg.clone(),
            });
            (fuel_used, Some(msg))
        }
    };
    scratch.ran_fuel[idx] = fuel_used;

    if despawn_requested && world.contains_handle(handle) {
        let old_label = world.label_by_handle(handle).map(str::to_owned);
        if let Some(slot) = state.last_fuel_used.get_mut(entity_id) {
            *slot = fuel_used;
        } else {
            state.last_fuel_used.insert(entity_id.to_owned(), fuel_used);
        }
        if scratch.dense_globals.loaded {
            scratch.dense_globals.flush_cooldowns_for_handle(
                handle,
                entity_id,
                state,
                &scratch.var_interner,
            );
        }
        world.despawn(entity_id)?;
        state.entity_vars.remove(entity_id);
        scratch.entity_vars_shadow.invalidate_handle(handle);
        scratch.spatial_index.borrow_mut().remove(handle);
        scratch
            .label_index
            .borrow_mut()
            .on_despawn(world, handle, old_label.as_deref());
        scratch.ran_despawned_ids.push(entity_id.to_owned());
    }

    if is_causal && let Some(causal) = scratch.causal_scratch.as_deref_mut() {
        scratch
            .dense_globals
            .flush_and_clear(world, state, &scratch.var_interner);
        let record = causal.finish(
            world,
            state,
            entity_id,
            fuel_used,
            script_error,
            despawn_requested,
        );
        world.record_script_execution(record);
    }
    Ok(())
}

/// Execute a contiguous batch of `SelfOnly` scripts in parallel via
/// `engine_model::parallel::try_for_each_chunk_mut` and commit in strict ascending UUID order.
#[allow(clippy::too_many_arguments)]
fn execute_parallel_self_only_batch(
    world: &mut EngineWorld,
    tick: &TickContext,
    state: &mut ScriptState,
    scratch: &mut ScriptStepScratch,
    batch: &[ParallelBatchItem],
    batch_uses_spatial: bool,
    batch_uses_label: bool,
    batch_reads_globals: bool,
    mut has_activation: bool,
    ran_count: &mut usize,
) -> Result<(), String> {
    if batch_uses_spatial {
        scratch.spatial_index.borrow_mut().ensure_built(world, 8.0);
    }
    if batch_uses_label {
        scratch.label_index.borrow_mut().ensure_built(world);
    }
    if batch_reads_globals {
        scratch.dense_globals.ensure_loaded(
            world,
            &scratch.entity_handles,
            state,
            &mut scratch.var_interner,
        );
    }

    let mut outputs: Vec<ParallelEntityOutput> = Vec::with_capacity(batch.len());
    for item in batch {
        let cached_transform = world.get_by_handle::<Transform>(item.handle).cloned();
        let entity_id = world.entity_id(item.handle).unwrap_or("");
        let existed_in_entity_vars = scratch
            .entity_vars_shadow
            .get_loaded_bucket(item.handle)
            .map(|b| b.existed_in_state)
            .unwrap_or_else(|| state.entity_vars.contains_key(entity_id));
        outputs.push(ParallelEntityOutput::new(
            item.handle,
            cached_transform,
            existed_in_entity_vars,
        ));
    }

    {
        let world_ref: &EngineWorld = &*world;
        let state_ref: &ScriptState = &*state;
        let spatial_guard = scratch.spatial_index.borrow();
        let label_guard = scratch.label_index.borrow();
        let spatial_ref = spatial_guard.is_built().then_some(&*spatial_guard);
        let label_ref = batch_uses_label.then_some(&*label_guard);
        let dense_globals_ref = &scratch.dense_globals;
        let interner_ref = &scratch.var_interner;
        let entity_vars_shadow_ref = &scratch.entity_vars_shadow;
        let active_signals = scratch.active_signals.as_slice();
        let workers = engine_model::parallel::worker_count().max(1);
        let min_chunk = (batch.len() / workers).max(2);

        engine_model::parallel::try_for_each_chunk_mut(
            &mut outputs,
            min_chunk,
            |chunk_offset, chunk| -> Result<(), String> {
                let mut eval_scratch = EvalScratch::default();
                let radius_matches = RefCell::new(Vec::new());
                for (local_i, out) in chunk.iter_mut().enumerate() {
                    let item = &batch[chunk_offset + local_i];
                    let entity_id = world_ref.entity_id(item.handle).unwrap_or("");
                    let initial_bucket = entity_vars_shadow_ref.get_loaded_bucket(item.handle);
                    let initial_map = if initial_bucket.is_some() {
                        None
                    } else {
                        state_ref.entity_vars.get(entity_id)
                    };
                    let initial_var_count = initial_bucket
                        .map(super::stores::EntityVarBucket::var_count)
                        .or_else(|| initial_map.map(std::collections::BTreeMap::len))
                        .unwrap_or(0);
                    let mut host = ParallelScriptHost {
                        world: world_ref,
                        tick,
                        entity_handle: item.handle,
                        entity_id,
                        lit_var_ids: item.lit_var_ids.as_ref(),
                        active_signals,
                        spatial_index: spatial_ref,
                        label_index: label_ref,
                        dense_globals: dense_globals_ref,
                        interner: interner_ref,
                        state: state_ref,
                        initial_bucket,
                        initial_map,
                        has_activation,
                        radius_matches: &radius_matches,
                        output: out,
                        initial_var_count,
                        added_var_count: 0,
                        added_cooldown_count: 0,
                    };
                    let res = evaluate_program_with_scratch(
                        &item.program,
                        &mut host,
                        item.fuel_limit,
                        &mut eval_scratch,
                    );
                    out.eval_result = Some(res);
                }
                Ok(())
            },
        )?;
    }

    // Commit outputs strictly in ascending UUID order (identical to sequential execution).
    for (batch_pos, mut out) in outputs.into_iter().enumerate() {
        let item = &batch[batch_pos];
        let handle = out.handle;
        let entity_id = world.entity_id(handle).unwrap_or("").to_owned();

        // Guard against exact capacity-boundary races when multiple parallel entities add
        // brand-new entity_vars entries or brand-new cooldown keys in the same batch.
        let adds_new_entity_var_entry = !out.existed_in_entity_vars
            && !out.var_writes.is_empty()
            && !state.entity_vars.contains_key(&entity_id);
        let new_cooldown_count = out.cooldown_writes.iter().filter(|w| w.is_new_key).count();
        let crosses_entity_var_cap =
            adds_new_entity_var_entry && state.entity_vars.len() >= MAX_SCRIPT_ENTITIES_WITH_VARS;
        let crosses_global_cap = new_cooldown_count > 0
            && scratch.dense_globals.total_count + new_cooldown_count > MAX_SCRIPT_GLOBALS;

        if crosses_entity_var_cap || crosses_global_cap {
            execute_single_sequential(
                world,
                tick,
                state,
                scratch,
                item.entity_idx,
                item.handle,
                item.fuel_limit,
                &item.program,
                &item.lit_var_ids,
                &mut has_activation,
                false,
                ran_count,
            )?;
            continue;
        }

        // 1. Commit transform mutation (if any) & update spatial index incrementally.
        if out.transform_dirty
            && let (Some(cached), Some(dst)) = (
                out.cached_transform.as_ref(),
                world.get_mut_by_handle::<Transform>(handle),
            )
        {
            dst.translation = cached.translation;
            dst.rotation = cached.rotation;
            dst.scale = cached.scale;
            if out.translation_dirty {
                scratch
                    .spatial_index
                    .borrow_mut()
                    .update_pos(handle, cached.translation);
            }
        }

        // 2. Commit dirty entity variable writes into shadow + canonical `state.entity_vars`.
        if !out.var_writes.is_empty() {
            for w in out.var_writes.drain(..) {
                let var_id = match w.key {
                    VarWriteKey::Interned(id) => id,
                    VarWriteKey::Dynamic(name) => scratch.var_interner.intern(&name),
                };
                if var_id != INVALID_VAR_ID {
                    let val = w.value.to_script(w.str_val.as_str());
                    let _ = scratch.entity_vars_shadow.set_by_id(
                        handle,
                        &entity_id,
                        var_id,
                        val,
                        state,
                        &mut scratch.var_interner,
                    );
                } else {
                    scratch.entity_vars_shadow.has_unshadowed_writes = true;
                }
            }
            scratch.entity_vars_shadow.flush_entity_dirty(
                handle,
                &entity_id,
                state,
                &scratch.var_interner,
            );
        }

        // 3. Commit dirty cooldown writes into `dense_globals`.
        if !out.cooldown_writes.is_empty() {
            scratch.dense_globals.ensure_loaded(
                world,
                &scratch.entity_handles,
                state,
                &mut scratch.var_interner,
            );
            for w in out.cooldown_writes.drain(..) {
                let cd_id = match w.key {
                    CooldownWriteKey::Interned(id) => id,
                    CooldownWriteKey::Dynamic(name) => scratch.var_interner.intern(&name),
                };
                if cd_id != INVALID_VAR_ID {
                    let _ = scratch
                        .dense_globals
                        .apply_cooldown_write(handle, cd_id, w.last_tick);
                } else {
                    scratch.dense_globals.has_unshadowed_writes = true;
                }
            }
        }

        // 4. Record fuel & error receipt in strict ascending UUID order.
        scratch.ran_flags[item.entity_idx] = true;
        *ran_count += 1;
        let fuel_used = match out.eval_result.take().unwrap() {
            Ok(outcome) => outcome.fuel_used,
            Err((err, fuel_used)) => {
                let msg = sanitize_error_message(&err.to_string());
                if state.last_errors.len() == MAX_SCRIPT_ERRORS {
                    state.last_errors.remove(0);
                }
                state.last_errors.push(ScriptErrorReceipt {
                    tick: tick.tick,
                    entity_id,
                    code: err.code.to_owned(),
                    message: msg,
                });
                fuel_used
            }
        };
        scratch.ran_fuel[item.entity_idx] = fuel_used;
    }

    Ok(())
}

pub(super) fn step_scripts(world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
    step_scripts_impl(world, tick, true)
}

#[cfg(test)]
pub(super) fn step_scripts_sequential_for_test(
    world: &mut EngineWorld,
    tick: &TickContext,
) -> Result<(), String> {
    step_scripts_impl(world, tick, false)
}

fn step_scripts_impl(
    world: &mut EngineWorld,
    tick: &TickContext,
    allow_parallel: bool,
) -> Result<(), String> {
    with_script_step_scratch(|scratch| {
        scratch.entity_handles.clear();
        if world.has_component_type::<ScriptComponent>() {
            for (handle, _) in world.iter_handles::<ScriptComponent>() {
                scratch.entity_handles.push(handle);
            }
        }
        if scratch.entity_handles.len() > MAX_SCRIPT_ENTITIES {
            return Err(format!(
                "Scene exceeds maximum of {MAX_SCRIPT_ENTITIES} entities with {SCRIPT}"
            ));
        }

        if scratch.entity_handles.is_empty() {
            let state = world
                .resource::<ScriptState>()
                .ok_or("ScriptState resource missing")?;
            if state.signals.is_empty()
                && state.next_tick_signals.is_empty()
                && state.last_fuel_used.is_empty()
                && state.last_events.is_empty()
                && state.last_cues.is_empty()
                && state.last_errors.is_empty()
            {
                return Ok(());
            }
        }

        let is_causal = world.is_causal_recording();
        let pre_warm_key = ScriptStateWarmKey::capture(world, scratch.var_interner.epoch);
        if is_causal {
            scratch.dense_globals.invalidate_and_clear();
            scratch.entity_vars_shadow.invalidate_all();
        } else {
            scratch.dense_globals.sync_warm_key(pre_warm_key);
            scratch.entity_vars_shadow.sync_warm_key(pre_warm_key);
        }

        let mut state = {
            let res = world
                .resource_mut::<ScriptState>()
                .ok_or("ScriptState resource missing")?;
            if res.signals.len() + res.next_tick_signals.len() > MAX_SCRIPT_SIGNALS {
                return Err(format!(
                    "ScriptState signals capacity ({MAX_SCRIPT_SIGNALS}) exceeded"
                ));
            }
            std::mem::take(res)
        };

        let mut has_activation = world.has_activation_overrides();

        let step_result = (|| -> Result<(), String> {
            state.last_events.clear();
            state.last_cues.clear();
            state.last_errors.clear();

            scratch.active_signals.clear();
            scratch.active_signals.append(&mut state.signals);
            scratch.active_signals.append(&mut state.next_tick_signals);

            let entity_count = scratch.entity_handles.len();
            scratch.ran_flags.clear();
            scratch.ran_flags.resize(entity_count, false);
            scratch.ran_fuel.clear();
            scratch.ran_fuel.resize(entity_count, 0);
            scratch.ran_despawned_ids.clear();
            scratch.label_index.borrow_mut().clear();
            scratch.spatial_index.borrow_mut().clear();

            if is_causal {
                scratch
                    .causal_scratch
                    .get_or_insert_with(|| {
                        Box::new(crate::script_vm::causal::CausalScratch::default())
                    })
                    .begin_tick();
            }

            // Sync cache generation ONCE per tick (zero per-entity TLS/atomic/RefCell checks).
            scratch.sync_handle_slots_gen();

            let mut tl_hits = 0u64;
            let mut ran_count = 0usize;
            let interner_epoch = scratch.var_interner.epoch;
            let can_parallel = allow_parallel
                && !is_causal
                && entity_count >= PARALLEL_SELF_ONLY_THRESHOLD
                && engine_model::parallel::worker_count() > 1;

            if can_parallel {
                let mut parallel_batch: Vec<ParallelBatchItem> = Vec::new();
                let mut pending: Option<PendingScriptEntry> = None;
                let mut idx = 0usize;
                while idx < entity_count || pending.is_some() {
                    let (cur_idx, handle, fuel_limit, program, lit_var_ids) =
                        if let Some(item) = pending.take() {
                            item
                        } else {
                            let handle = scratch.entity_handles[idx];
                            let cur_idx = idx;
                            idx += 1;
                            let Some((fuel_limit, program, lit_var_ids)) =
                                resolve_active_entity_script(
                                    world,
                                    handle,
                                    has_activation,
                                    interner_epoch,
                                    scratch,
                                    &mut tl_hits,
                                )?
                            else {
                                continue;
                            };
                            (cur_idx, handle, fuel_limit, program, lit_var_ids)
                        };

                    let purity = program.bytecode.purity;
                    if !purity.self_only {
                        execute_single_sequential(
                            world,
                            tick,
                            &mut state,
                            scratch,
                            cur_idx,
                            handle,
                            fuel_limit,
                            &program,
                            &lit_var_ids,
                            &mut has_activation,
                            false,
                            &mut ran_count,
                        )?;
                        continue;
                    }

                    // Accumulate a maximal hazard-free contiguous `SelfOnly` batch.
                    parallel_batch.clear();
                    let mut batch_wrote_transform = purity.writes_own_transform;
                    let mut batch_wrote_cooldown = purity.writes_cooldown;
                    let mut batch_uses_spatial = purity.uses_spatial_index;
                    let mut batch_uses_label = purity.uses_label_index;
                    let mut batch_reads_globals = purity.reads_globals;
                    parallel_batch.push(ParallelBatchItem {
                        entity_idx: cur_idx,
                        handle,
                        fuel_limit,
                        program,
                        lit_var_ids,
                    });

                    while idx < entity_count {
                        let next_handle = scratch.entity_handles[idx];
                        let next_idx = idx;
                        idx += 1;
                        let Some((n_fuel, n_prog, n_lits)) = resolve_active_entity_script(
                            world,
                            next_handle,
                            has_activation,
                            interner_epoch,
                            scratch,
                            &mut tl_hits,
                        )?
                        else {
                            continue;
                        };
                        let np = n_prog.bytecode.purity;
                        if !np.self_only
                            || (batch_wrote_transform && np.reads_other_transform)
                            || (batch_wrote_cooldown && np.reads_cd_global)
                        {
                            pending = Some((next_idx, next_handle, n_fuel, n_prog, n_lits));
                            break;
                        }
                        batch_wrote_transform |= np.writes_own_transform;
                        batch_wrote_cooldown |= np.writes_cooldown;
                        batch_uses_spatial |= np.uses_spatial_index;
                        batch_uses_label |= np.uses_label_index;
                        batch_reads_globals |= np.reads_globals;
                        parallel_batch.push(ParallelBatchItem {
                            entity_idx: next_idx,
                            handle: next_handle,
                            fuel_limit: n_fuel,
                            program: n_prog,
                            lit_var_ids: n_lits,
                        });
                    }

                    if parallel_batch.len() >= PARALLEL_SELF_ONLY_THRESHOLD {
                        execute_parallel_self_only_batch(
                            world,
                            tick,
                            &mut state,
                            scratch,
                            &parallel_batch,
                            batch_uses_spatial,
                            batch_uses_label,
                            batch_reads_globals,
                            has_activation,
                            &mut ran_count,
                        )?;
                    } else {
                        for item in &parallel_batch {
                            execute_single_sequential(
                                world,
                                tick,
                                &mut state,
                                scratch,
                                item.entity_idx,
                                item.handle,
                                item.fuel_limit,
                                &item.program,
                                &item.lit_var_ids,
                                &mut has_activation,
                                false,
                                &mut ran_count,
                            )?;
                        }
                    }
                }
            } else {
                for idx in 0..entity_count {
                    let handle = scratch.entity_handles[idx];
                    let Some((fuel_limit, program, lit_var_ids)) = resolve_active_entity_script(
                        world,
                        handle,
                        has_activation,
                        interner_epoch,
                        scratch,
                        &mut tl_hits,
                    )?
                    else {
                        continue;
                    };
                    execute_single_sequential(
                        world,
                        tick,
                        &mut state,
                        scratch,
                        idx,
                        handle,
                        fuel_limit,
                        &program,
                        &lit_var_ids,
                        &mut has_activation,
                        is_causal,
                        &mut ran_count,
                    )?;
                }
            }

            // Flush ONLY dirty globals & cooldowns back to canonical `state.globals`.
            scratch
                .dense_globals
                .flush_dirty_to_state(world, &mut state, &scratch.var_interner);

            if tl_hits > 0 {
                GLOBAL_TL_HITS.fetch_add(tl_hits, Ordering::Relaxed);
            }

            sync_last_fuel_used(
                world,
                &mut state,
                &scratch.entity_handles,
                &scratch.ran_flags,
                &scratch.ran_fuel,
                ran_count,
                &scratch.ran_despawned_ids,
            );

            // Current-tick signals were moved into `active_signals` and consumed;
            // `next_tick_signals` stay queued for next tick.
            Ok(())
        })();

        if step_result.is_err() || is_causal {
            scratch
                .dense_globals
                .flush_and_clear(world, &mut state, &scratch.var_interner);
            scratch.entity_vars_shadow.invalidate_all();
        }

        *world
            .resource_mut::<ScriptState>()
            .ok_or("ScriptState resource missing")? = state;

        if step_result.is_ok() && !is_causal {
            let post_warm_key = ScriptStateWarmKey::capture(world, scratch.var_interner.epoch);
            if scratch.dense_globals.has_unshadowed_writes {
                scratch.dense_globals.invalidate_and_clear();
            } else if scratch.dense_globals.loaded {
                scratch.dense_globals.warm_key = post_warm_key;
            }
            if scratch.entity_vars_shadow.has_unshadowed_writes {
                scratch.entity_vars_shadow.invalidate_all();
            } else {
                scratch.entity_vars_shadow.warm_key = post_warm_key;
            }
        }
        step_result
    })
}

#[cfg(test)]
mod p2_parity_tests {
    use super::*;
    use crate::script_vm::host::{ScriptPlugin, ScriptTypesPlugin, set_script_global};
    use crate::script_vm::{SCRIPT_STATE, ScriptValue};
    use engine_core::{EngineBuilder, InputState, Plugin, Shape, SystemDescriptor};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn make_uuid(group: u16, idx: usize) -> String {
        format!("c200{group:04x}-0000-4000-8000-{idx:012x}")
    }

    /// Brute-force reference matching the original linear `iter_handles::<Transform>()` scan.
    fn brute_find_nearest(
        world: &EngineWorld,
        self_id: &str,
        prefix: &str,
        max_radius: f64,
    ) -> Option<String> {
        let origin = world.get::<Transform>(self_id).unwrap().translation;
        let [ox, oy, oz] = [
            f64::from(origin[0]),
            f64::from(origin[1]),
            f64::from(origin[2]),
        ];
        let mut best: Option<(f64, String)> = None;
        for (h, t) in world.iter_handles::<Transform>() {
            let id = world.entity_id(h).unwrap();
            if id == self_id || !world.is_entity_active(id) {
                continue;
            }
            if !prefix.is_empty() {
                let lm = world
                    .label_by_handle(h)
                    .is_some_and(|l| l.starts_with(prefix));
                if !lm && !id.starts_with(prefix) {
                    continue;
                }
            }
            let dx = f64::from(t.translation[0]) - ox;
            let dy = f64::from(t.translation[1]) - oy;
            let dz = f64::from(t.translation[2]) - oz;
            if dx.abs() > max_radius || dy.abs() > max_radius || dz.abs() > max_radius {
                continue;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || dist > max_radius {
                continue;
            }
            if best.as_ref().is_none_or(|(bd, _)| dist < *bd) {
                best = Some((dist, id.to_owned()));
            }
        }
        best.map(|(_, id)| id)
    }

    fn brute_in_radius(
        world: &EngineWorld,
        self_id: &str,
        center: [f64; 3],
        radius: f64,
    ) -> Vec<String> {
        let mut out: Vec<(f64, String)> = Vec::new();
        for (h, t) in world.iter_handles::<Transform>() {
            let id = world.entity_id(h).unwrap();
            if id == self_id || !world.is_entity_active(id) {
                continue;
            }
            let dx = f64::from(t.translation[0]) - center[0];
            let dy = f64::from(t.translation[1]) - center[1];
            let dz = f64::from(t.translation[2]) - center[2];
            if dx.abs() > radius || dy.abs() > radius || dz.abs() > radius {
                continue;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius {
                out.push((dist, id.to_owned()));
            }
        }
        out.sort_by(|(da, ia), (db, ib)| da.total_cmp(db).then_with(|| ia.cmp(ib)));
        out.into_iter().map(|(_, id)| id).collect()
    }

    #[test]
    fn spatial_and_label_index_match_bruteforce_with_ties_many_labels_and_mid_tick_mutations() {
        let mut entities = BTreeMap::new();
        // 80 labeled targets (> 64 to exercise unbounded label map) including exact distance ties
        // and duplicate labels (where lowest UUID must win).
        for i in 0..80usize {
            let label = if i == 75 || i == 5 {
                "dup_label".to_owned()
            } else {
                format!("target_{i:03}")
            };
            // Place i=10 and i=11 at exact equal distance from origin (5.0m) to test UUID tie-breaking.
            let pos = if i == 10 {
                [5.0, 0.0, 0.0]
            } else if i == 11 {
                [-5.0, 0.0, 0.0]
            } else if i == 12 {
                [0.0, 0.0, 5.0]
            } else {
                [
                    (i % 10) as f32 * 3.0 - 15.0,
                    0.0,
                    (i / 10) as f32 * 3.0 - 12.0,
                ]
            };
            let mut comps = BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: pos,
                    ..Default::default()
                }),
            )]);
            if i % 3 == 0 {
                comps.insert(
                    engine_model::SHAPE.into(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [1.0, 1.0, 1.0],
                    }),
                );
            }
            entities.insert(
                make_uuid(2, i),
                EntityDef {
                    label,
                    parent: None,
                    components: comps,
                },
            );
        }

        // Script 1 (lowest UUID): queries BEFORE mutating, then moves target_010, spawns a closer
        // entity with label "spawned_near", despawns target_011, and queries AGAIN in the same tick!
        let probe_a_id = make_uuid(1, 0);
        let probe_b_id = make_uuid(1, 1);
        let t10_id = make_uuid(2, 10);
        let t11_id = make_uuid(2, 11);
        let probe_a_src = format!(
            r#"
            let n0 = find_nearest_entity("target_", 6.0);
            let c0 = count_entities_in_radius(vec3(0.0, 0.0, 0.0), 6.0);
            let r0 = find_entity_in_radius(vec3(0.0, 0.0, 0.0), 6.0, 0);
            let r1 = find_entity_in_radius(vec3(0.0, 0.0, 0.0), 6.0, 1);
            let s0 = find_nearest_with_component("engine.shape@1", 10.0);
            let s_unbounded = find_nearest_with_component("engine.shape@1");
            let l79 = find_entity_by_label("target_079");
            let ldup = find_entity_by_label("dup_label");
            set_var("n0", n0);
            set_var("c0", c0);
            set_var("r0", r0);
            set_var("r1", r1);
            set_var("s0", s0);
            set_var("s_unbounded", s_unbounded);
            set_var("l79", l79);
            set_var("ldup", ldup);

            // Mid-tick mutations: move t10 far away, despawn t11, spawn a close box at (1,0,0)!
            if tick() == 0 {{
                set_entity_pos("{t10_id}", 80.0, 0.0, 0.0);
                despawn_entity("{t11_id}");
                let sp = spawn_primitive("box", vec3(1.0, 0.0, 0.0), "spawned_near");
                set_var("spawned_id", sp);
                set_var("find_spawned_label", find_entity_by_label("spawned_near"));
                set_var("find_after_mut", find_nearest_entity("", 6.0));
                set_var("count_after_mut", count_entities_in_radius(vec3(0.0, 0.0, 0.0), 6.0));
            }}
            "#
        );
        entities.insert(
            probe_a_id.clone(),
            EntityDef {
                label: "ProbeA".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        SCRIPT.into(),
                        json!(ScriptComponent {
                            source: probe_a_src,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
        // Script 2 runs right after Script 1 in the SAME tick and must see Script 1's mutations!
        let probe_b_src = r#"
            set_var("nearest_b", find_nearest_entity("", 6.0));
            set_var("count_b", count_entities_in_radius(vec3(0.0, 0.0, 0.0), 6.0));
            set_var("in_rad_0", find_entity_in_radius(vec3(0.0, 0.0, 0.0), 6.0, 0));
            set_var("label_sp", find_entity_by_label("spawned_near"));
            set_var("label_78", find_entity_by_label("target_078"));
        "#;
        entities.insert(
            probe_b_id.clone(),
            EntityDef {
                label: "ProbeB".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        SCRIPT.into(),
                        json!(ScriptComponent {
                            source: probe_b_src.into(),
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );

        let scene = Scene {
            schema_version: 1,
            id: make_uuid(0, 0),
            label: "Spatial and label index parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ScriptPlugin).unwrap();
        let mut engine = builder.build(scene, 77).unwrap();

        // Capture expected pre-mutation brute-force results before tick 0.
        let expected_n0 = brute_find_nearest(engine.world(), &probe_a_id, "target_", 6.0);
        let expected_r_pre = brute_in_radius(engine.world(), &probe_a_id, [0.0, 0.0, 0.0], 6.0);

        engine.step(InputState::default()).unwrap();

        let state = engine.world().resource::<ScriptState>().unwrap();
        let vars_a = &state.entity_vars[&probe_a_id];
        let vars_b = &state.entity_vars[&probe_b_id];

        assert_eq!(vars_a["n0"].as_str(), expected_n0.as_deref());
        assert_eq!(vars_a["c0"].as_i64(), Some(expected_r_pre.len() as i64));
        assert_eq!(
            vars_a["r0"].as_str(),
            expected_r_pre.first().map(String::as_str)
        );
        assert_eq!(
            vars_a["r1"].as_str(),
            expected_r_pre.get(1).map(String::as_str)
        );
        assert_eq!(vars_a["l79"].as_str(), Some(make_uuid(2, 79).as_str()));
        // Duplicate label must resolve to lowest UUID (i=5, not i=75).
        assert_eq!(vars_a["ldup"].as_str(), Some(make_uuid(2, 5).as_str()));

        let spawned_id = vars_a["spawned_id"].as_str().unwrap().to_owned();
        assert_eq!(
            vars_a["find_spawned_label"].as_str(),
            Some(spawned_id.as_str())
        );
        assert_eq!(vars_b["label_sp"].as_str(), Some(spawned_id.as_str()));
        assert_eq!(vars_b["label_78"].as_str(), Some(make_uuid(2, 78).as_str()));

        // Verify post-mutation spatial index results match brute-force linear scan on the world!
        let expected_nearest_b = brute_find_nearest(engine.world(), &probe_b_id, "", 6.0);
        let expected_rad_b = brute_in_radius(engine.world(), &probe_b_id, [0.0, 0.0, 0.0], 6.0);
        assert_eq!(vars_b["nearest_b"].as_str(), expected_nearest_b.as_deref());
        assert_eq!(
            vars_b["count_b"].as_i64(),
            Some(expected_rad_b.len() as i64)
        );
        assert_eq!(
            vars_b["in_rad_0"].as_str(),
            expected_rad_b.first().map(String::as_str)
        );
    }

    #[test]
    fn first_set_active_skips_entities_in_a_later_parallel_batch() {
        let entity = |source: String, parent: Option<String>| EntityDef {
            label: "E".into(),
            parent,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (
                    SCRIPT.into(),
                    json!(ScriptComponent {
                        source,
                        ..Default::default()
                    }),
                ),
            ]),
        };
        let (off, child) = (make_uuid(2, 0), make_uuid(2, 1));
        let mut entities = BTreeMap::from([(
            make_uuid(1, 0),
            entity(format!("set_active(\"{off}\", false);"), None),
        )]);
        for i in 0..2 * PARALLEL_SELF_ONLY_THRESHOLD {
            entities.insert(
                make_uuid(2, i),
                entity(
                    "set_var(\"runs\", get_var(\"runs\", 0) + 1);".into(),
                    (i == 1).then(|| off.clone()),
                ),
            );
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ScriptPlugin).unwrap();
        let mut engine = builder
            .build(
                Scene {
                    schema_version: 1,
                    id: make_uuid(0, 1),
                    label: "First override".into(),
                    entities,
                },
                1,
            )
            .unwrap();
        engine.step(InputState::default()).unwrap();
        let state = engine.world().resource::<ScriptState>().unwrap();
        assert!(state.last_errors.is_empty(), "{:?}", state.last_errors);
        for i in 0..2 * PARALLEL_SELF_ONLY_THRESHOLD {
            let id = make_uuid(2, i);
            let ran = state.entity_vars.contains_key(&id);
            assert_eq!(ran, id != off && id != child, "{id}");
        }
    }

    #[test]
    fn parallel_self_only_script_batches_match_sequential_bit_exact() {
        let mut entities = BTreeMap::new();

        // Batch 1 (16 entities): `SelfOnly` pure movers writing own transform + vars + cooldowns + reading global/param.
        let mover_src = r#"
            let speed = get_param("speed", 1.5);
            let bonus = get_global("global_bonus", 0.0);
            let c = get_var("steps", 0) + 1;
            set_var("steps", c);
            if cooldown_ready("pulse", 3) {
                set_var("pulses", get_var("pulses", 0) + 1);
            }
            let p = get_pos();
            set_pos(p.x + (speed + bonus) * dt(), p.y, p.z + sin(c * 0.25) * 0.1);
            set_rotation(c * 0.05);
        "#;
        for i in 0..16usize {
            entities.insert(
                make_uuid(1, i),
                EntityDef {
                    label: format!("Mover_{i:02}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [i as f32 * 2.0, 0.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                source: mover_src.into(),
                                params: BTreeMap::from([(
                                    "speed".into(),
                                    ScriptValue::Float(1.0 + i as f64 * 0.2),
                                )]),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }

        // Batch 2 (12 entities): `SelfOnly` spatial + label observers immediately following movers
        // (must split after Batch 1 because Batch 1 wrote transforms and Batch 2 reads other transforms!).
        let observer_src = r#"
            let near = find_nearest_entity("Mover_", 12.0);
            let cnt = count_entities_in_radius(get_pos(), 10.0);
            let lbl = find_entity_by_label("Mover_05");
            set_var("near", near);
            set_var("cnt", cnt);
            set_var("lbl", lbl);
            if tick() == 4 && get_param("trigger_err", false) {
                let bad = 1 / 0;
                set_var("never", bad);
            }
        "#;
        for i in 0..12usize {
            entities.insert(
                make_uuid(2, i),
                EntityDef {
                    label: format!("Observer_{i:02}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [i as f32 * 2.5, 0.0, 3.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                source: observer_src.into(),
                                params: BTreeMap::from([(
                                    "trigger_err".into(),
                                    ScriptValue::Bool(i % 4 == 0),
                                )]),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }

        // Intervening WorldMutating script (modifies global + emits event).
        entities.insert(
            make_uuid(3, 0),
            EntityDef {
                label: "Coordinator".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        SCRIPT.into(),
                        json!(ScriptComponent {
                            source: r#"
                                let n = get_global("global_bonus", 0.0) + 0.25;
                                set_global("global_bonus", n);
                                emit_event("tick_bonus", n);
                            "#
                            .into(),
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );

        // Batch 3 (12 entities): second `SelfOnly` batch reading the global written by Coordinator!
        let follower_src = r#"
            let b = get_global("global_bonus", 0.0);
            let prev = get_var("acc", 0.0);
            set_var("acc", prev + b);
            translate(0.0, 0.0, b * dt());
        "#;
        for i in 0..12usize {
            entities.insert(
                make_uuid(4, i),
                EntityDef {
                    label: format!("Follower_{i:02}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [i as f32, 0.0, -4.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                source: follower_src.into(),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: make_uuid(0, 1),
            label: "Parallel SelfOnly vs Sequential Parity".into(),
            entities,
        };

        let mut par_builder = EngineBuilder::new();
        par_builder.add_plugin(ScriptPlugin).unwrap();
        let mut par_engine = par_builder.build(scene.clone(), 123).unwrap();

        let mut seq_builder = EngineBuilder::new();
        ScriptTypesPlugin.build(&mut seq_builder).unwrap();
        seq_builder
            .add_system(
                SystemDescriptor::new("script.step")
                    .writes(SCRIPT_STATE)
                    .reads(SCRIPT),
                step_scripts_sequential_for_test,
            )
            .unwrap();
        let mut seq_engine = seq_builder.build(scene, 123).unwrap();

        for tick in 0..10 {
            // Exercise external `set_script_global` invalidation mid-run on tick 6!
            if tick == 6 {
                par_engine = par_engine
                    .edited_candidate(|w| {
                        set_script_global(w, "global_bonus", ScriptValue::Float(5.0))
                    })
                    .unwrap();
                seq_engine = seq_engine
                    .edited_candidate(|w| {
                        set_script_global(w, "global_bonus", ScriptValue::Float(5.0))
                    })
                    .unwrap();
            }
            // Exercise hot-reload source edit mid-run on tick 8!
            if tick == 8 {
                let target_id = make_uuid(4, 3);
                let new_src = r#"
                    let b = get_global("global_bonus", 0.0);
                    set_var("acc", get_var("acc", 0.0) + b * 2.0);
                    translate(0.0, 0.1, 0.0);
                "#;
                par_engine = par_engine
                    .edited_candidate(|w| {
                        w.get_mut::<ScriptComponent>(&target_id).unwrap().source = new_src.into();
                        Ok(())
                    })
                    .unwrap();
                seq_engine = seq_engine
                    .edited_candidate(|w| {
                        w.get_mut::<ScriptComponent>(&target_id).unwrap().source = new_src.into();
                        Ok(())
                    })
                    .unwrap();
            }
            par_engine.step(InputState::default()).unwrap();
            seq_engine.step(InputState::default()).unwrap();
            assert_eq!(
                par_engine.state_hash().unwrap(),
                seq_engine.state_hash().unwrap(),
                "parallel SelfOnly diverged from sequential at tick {tick}"
            );
        }

        // Verify checkpoint + restore preserves exact state hash after warm shadow invalidation.
        let cp_par = par_engine.checkpoint().unwrap();
        let cp_seq = seq_engine.checkpoint().unwrap();
        par_engine.restore(cp_par).unwrap();
        seq_engine.restore(cp_seq).unwrap();
        for tick in 10..14 {
            par_engine.step(InputState::default()).unwrap();
            seq_engine.step(InputState::default()).unwrap();
            assert_eq!(
                par_engine.state_hash().unwrap(),
                seq_engine.state_hash().unwrap(),
                "post-restore parallel SelfOnly diverged at tick {tick}"
            );
        }
    }
}
