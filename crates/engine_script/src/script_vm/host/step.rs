//! Fixed-tick `step_scripts` system loop, parallel `SelfOnly` script batch execution,
//! and reusable thread-local scratch buffers.

#[cfg(test)]
use super::cache::TL_SOURCE_HASH_CALLS;
use super::cache::{
    GLOBAL_TL_HITS, HandleCachedScript, TL_SCRIPT_CACHE, current_cache_generation,
    get_or_compile_script_global,
};
use super::parallel_host::{
    CooldownWriteKey, ParallelBatchItem, ParallelEntityOutput, ParallelReadFootprint,
    ParallelScriptHost, ParallelSnapshot, SpatialQueryFilter, VarWriteKey, apply_game_add_tag,
};
use super::stores::{
    DenseGlobalsStore, DenseParamsStore, EntityVarsShadow, INVALID_VAR_ID, ScriptLabelIndex,
    ScriptSpatialIndex, ScriptStateWarmKey, VarInterner, fx_hash_bytes,
};
use super::world_host::WorldScriptHost;
use crate::script_vm::eval::{EvalScratch, HostValueTag, evaluate_program_with_scratch};
use crate::script_vm::parser::Program;
use crate::script_vm::{
    MAX_SCRIPT_CUES, MAX_SCRIPT_ENTITIES, MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ERRORS,
    MAX_SCRIPT_EVENTS, MAX_SCRIPT_FUEL, MAX_SCRIPT_GLOBALS, MAX_SCRIPT_SIGNALS,
    MAX_SCRIPT_STRING_BYTES, MIN_SCRIPT_FUEL, SCRIPT, ScriptComponent, ScriptCueRequest,
    ScriptErrorReceipt, ScriptEvent, ScriptState, ScriptValue,
};
use engine_audio::audio_mixer::{AudioMixer, AudioPlayOptions};
use engine_core::{
    EngineWorld, EntityHandle, Material, Shape, Sprite, TickContext, Transform,
    activation::Activation,
};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Minimum contiguous parallel-eligible active scripts before fanning out across `engine_model::parallel`.
const PARALLEL_SELF_ONLY_THRESHOLD: usize = 8;

#[cfg(test)]
thread_local! {
    pub(crate) static TL_PARALLEL_BATCH_COUNT: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
    pub(crate) static TL_PARALLEL_ENTITIES_COMMITTED: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

#[derive(Default)]
struct WorkerParallelScratch {
    eval_scratch: EvalScratch,
    radius_matches: RefCell<Vec<(f64, EntityHandle)>>,
    read_footprint: RefCell<ParallelReadFootprint>,
}

impl WorkerParallelScratch {
    fn clear_and_cap(&mut self) {
        self.eval_scratch.clear_and_cap();
        {
            let mut rm = self.radius_matches.borrow_mut();
            rm.clear();
            if rm.capacity() > 128 {
                rm.shrink_to_fit();
            }
        }
        self.read_footprint.borrow_mut().cap();
    }
}

thread_local! {
    static WORKER_PARALLEL_SCRATCH: RefCell<WorkerParallelScratch> =
        RefCell::new(WorkerParallelScratch::default());
}

fn with_worker_parallel_scratch<R>(f: impl FnOnce(&mut WorkerParallelScratch) -> R) -> R {
    let mut scratch = WORKER_PARALLEL_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.clear_and_cap();
    let _ = WORKER_PARALLEL_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[derive(Clone, Copy)]
struct MovedEntity {
    handle: EntityHandle,
    old_pos: [f32; 3],
    new_pos: [f32; 3],
    translation_changed: bool,
}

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
    parallel_batch: Vec<ParallelBatchItem>,
    parallel_outputs: Vec<ParallelEntityOutput>,
    moved_handles: Vec<MovedEntity>,
    moved_handle_bits: Vec<bool>,
    mutated_globals: Vec<u16>,
    mutated_global_flags: Vec<bool>,
    mutated_dynamic_globals: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn insert_handle_slot_into(
    handle_slots: &mut Vec<Option<HandleCachedScript>>,
    handle: EntityHandle,
    source: Arc<str>,
    source_ptr: usize,
    world_instance_id: u64,
    world_swap_epoch: u64,
    component_changed_tick: u32,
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
    #[cfg(test)]
    TL_SOURCE_HASH_CALLS.with(|c| c.set(c.get() + 1));
    let source_hash = fx_hash_bytes(source.as_bytes());
    handle_slots[idx] = Some(HandleCachedScript {
        source,
        source_hash,
        source_len,
        source_ptr,
        handle,
        world_instance_id,
        world_swap_epoch,
        component_changed_tick,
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
        self.parallel_batch.clear();
        if self.parallel_batch.capacity() > MAX_SCRIPT_SCRATCH_ENTITIES_CAP {
            self.parallel_batch.shrink_to_fit();
        }
        for out in &mut self.parallel_outputs {
            out.clear_and_cap();
        }
        if self.parallel_outputs.len() > MAX_SCRIPT_ENTITIES {
            self.parallel_outputs.truncate(MAX_SCRIPT_ENTITIES);
            self.parallel_outputs.shrink_to_fit();
        }
        for moved in self.moved_handles.drain(..) {
            if let Some(slot) = self.moved_handle_bits.get_mut(moved.handle.index()) {
                *slot = false;
            }
        }
        for var_id in self.mutated_globals.drain(..) {
            if let Some(slot) = self.mutated_global_flags.get_mut(var_id as usize) {
                *slot = false;
            }
        }
        self.mutated_dynamic_globals.clear();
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
#[allow(clippy::too_many_arguments)]
fn resolve_script_miss(
    handle: EntityHandle,
    entity_id: &str,
    source: &str,
    source_ptr: usize,
    world_instance_id: u64,
    world_swap_epoch: u64,
    component_changed_tick: u32,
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
                world_instance_id,
                world_swap_epoch,
                component_changed_tick,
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
            world_instance_id,
            world_swap_epoch,
            component_changed_tick,
            Arc::clone(&compiled),
            interner_epoch,
            Arc::clone(&lit_ids),
        );
    });
    Ok((owned_source, compiled, lit_ids))
}

/// Zero-hash steady-state compiled-script cache validation keyed on
/// `(world_instance_id, world_swap_epoch, handle, component_changed_tick, source_ptr, source_len)`.
///
/// Only hashes the UTF-8 source bytes on first encounter, component mutation, world swap,
/// or same-tick edits (`component_changed_tick == ecs_change_tick`), eliminating full
/// per-tick UTF-8 `fx_hash_bytes` scanning across unchanged scripts.
#[inline]
#[allow(clippy::too_many_arguments)]
fn check_handle_slot_hit(
    handle_slots: &mut [Option<HandleCachedScript>],
    handle: EntityHandle,
    world_instance_id: u64,
    world_swap_epoch: u64,
    ecs_change_tick: u32,
    component_changed_tick: u32,
    interner_epoch: u64,
    source: &str,
) -> bool {
    let Some(Some(slot)) = handle_slots.get_mut(handle.index()) else {
        return false;
    };
    if slot.interner_epoch != interner_epoch {
        return false;
    }
    let src_bytes = source.as_bytes();
    let src_len = src_bytes.len();
    if slot.source_len != src_len {
        return false;
    }
    let src_ptr = src_bytes.as_ptr() as usize;

    // Steady-state O(1) fast path: component has not been mutated since cached,
    // handle generation & world epochs match, and source slice address/length match.
    if slot.world_instance_id == world_instance_id
        && slot.world_swap_epoch == world_swap_epoch
        && slot.handle == handle
        && slot.source_ptr == src_ptr
        && slot.component_changed_tick == component_changed_tick
        && component_changed_tick != ecs_change_tick
    {
        return true;
    }

    // Cold path: component mutated, world swapped/restored, or same-tick mutation.
    // Re-hash & verify source bytes; refresh metadata without recompiling if unchanged.
    #[cfg(test)]
    TL_SOURCE_HASH_CALLS.with(|c| c.set(c.get() + 1));
    let src_hash = fx_hash_bytes(src_bytes);
    if slot.source_hash == src_hash && slot.source.as_bytes() == src_bytes {
        slot.source_ptr = src_ptr;
        slot.handle = handle;
        slot.world_instance_id = world_instance_id;
        slot.world_swap_epoch = world_swap_epoch;
        slot.component_changed_tick = component_changed_tick;
        return true;
    }
    false
}

/// Ensure the active script component on `handle` is compiled and cached in `handle_slots`,
/// returning `Some((fuel_limit, program, lit_var_ids))` or `None` if inactive/disabled.
#[allow(clippy::too_many_arguments)]
fn resolve_active_entity_script(
    world: &EngineWorld,
    handle: EntityHandle,
    has_activation: bool,
    world_instance_id: u64,
    world_swap_epoch: u64,
    ecs_change_tick: u32,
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
    let component_changed_tick = world
        .component_last_changed_by_handle::<ScriptComponent>(handle)
        .unwrap_or(ecs_change_tick);
    if check_handle_slot_hit(
        &mut scratch.handle_slots,
        handle,
        world_instance_id,
        world_swap_epoch,
        ecs_change_tick,
        component_changed_tick,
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
        world_instance_id,
        world_swap_epoch,
        component_changed_tick,
        interner_epoch,
        &mut scratch.var_interner,
        tl_hits,
    )?;
    insert_handle_slot_into(
        &mut scratch.handle_slots,
        handle,
        owned_source,
        source_ptr,
        world_instance_id,
        world_swap_epoch,
        component_changed_tick,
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
        state.entity_vars.remove_entity(Some(handle), entity_id);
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

#[inline]
fn point_within_radius_aabb(pos: [f32; 3], center: [f64; 3], radius: f64) -> bool {
    if radius.is_infinite() {
        return true;
    }
    (f64::from(pos[0]) - center[0]).abs() <= radius
        && (f64::from(pos[1]) - center[1]).abs() <= radius
        && (f64::from(pos[2]) - center[2]).abs() <= radius
}

#[inline]
fn is_handle_active_for_commit(
    world: &EngineWorld,
    handle: EntityHandle,
    has_activation: bool,
) -> bool {
    if !has_activation {
        return true;
    }
    if world
        .get_by_handle::<Activation>(handle)
        .is_some_and(|a| !a.enabled)
    {
        return false;
    }
    if world.parent_by_handle(handle).is_none() {
        return true;
    }
    world
        .entity_id(handle)
        .is_some_and(|id| world.is_entity_active(id))
}

#[inline]
fn record_moved_entity(
    moved_handles: &mut Vec<MovedEntity>,
    moved_handle_bits: &mut Vec<bool>,
    handle: EntityHandle,
    old_pos: [f32; 3],
    new_pos: [f32; 3],
    translation_changed: bool,
) {
    let h_idx = handle.index();
    if moved_handle_bits.len() <= h_idx {
        moved_handle_bits.resize(h_idx + 1, false);
    }
    moved_handle_bits[h_idx] = true;
    moved_handles.push(MovedEntity {
        handle,
        old_pos,
        new_pos,
        translation_changed,
    });
}

#[inline]
fn mark_mutated_global_id(
    mutated_globals: &mut Vec<u16>,
    mutated_global_flags: &mut Vec<bool>,
    var_id: u16,
) {
    let idx = var_id as usize;
    if mutated_global_flags.len() <= idx {
        mutated_global_flags.resize(idx + 1, false);
    }
    if !mutated_global_flags[idx] {
        mutated_global_flags[idx] = true;
        mutated_globals.push(var_id);
    }
}

/// Check whether `out`'s read footprint or buffered writes conflict with any earlier
/// entity's mutations in the same parallel wave.
fn parallel_output_has_conflict(
    world: &EngineWorld,
    state: &ScriptState,
    scratch: &ScriptStepScratch,
    out: &ParallelEntityOutput,
    entity_id: &str,
    any_cooldown_written: bool,
) -> bool {
    let fp = &out.read_footprint;

    // 1. Direct transform reads (`get_entity_pos`/`rotation`/`scale`/`distance_to`/`move_toward_entity`).
    if !scratch.moved_handles.is_empty() {
        for &h in &fp.read_transform_handles {
            if scratch
                .moved_handle_bits
                .get(h.index())
                .copied()
                .unwrap_or(false)
            {
                return true;
            }
        }
        // 2. Spatial query footprints vs earlier moved entities.
        for q in &fp.spatial_queries {
            for m in &scratch.moved_handles {
                if !m.translation_changed || m.handle == out.handle {
                    continue;
                }
                let matches_filter = match &q.filter {
                    SpatialQueryFilter::Any => true,
                    SpatialQueryFilter::NamePrefix(prefix) => {
                        world
                            .label_by_handle(m.handle)
                            .is_some_and(|l| l.starts_with(prefix.as_str()))
                            || world
                                .entity_id(m.handle)
                                .is_some_and(|id| id.starts_with(prefix.as_str()))
                    }
                    SpatialQueryFilter::Component(kind) => world
                        .entity_id(m.handle)
                        .is_some_and(|id| world.has_component_named(id, kind)),
                };
                if matches_filter
                    && (point_within_radius_aabb(m.old_pos, q.center, q.radius)
                        || point_within_radius_aabb(m.new_pos, q.center, q.radius))
                {
                    return true;
                }
            }
        }
    }

    // 3. Cooldown global reads vs earlier cooldown writes.
    if fp.read_cd_global && any_cooldown_written {
        return true;
    }

    // 4. Global reads (including `game_add` with observed result) vs earlier `game_add` mutations.
    for &var_id in &fp.read_globals {
        if scratch
            .mutated_global_flags
            .get(var_id as usize)
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
    }
    if !scratch.mutated_dynamic_globals.is_empty() {
        for name in &fp.read_dynamic_globals {
            if scratch.mutated_dynamic_globals.iter().any(|k| k == name) {
                return true;
            }
        }
    }

    // 5. Capacity-boundary guards (`entity_vars`, `globals`, `next_tick_signals`).
    let adds_new_entity_var_entry = !out.existed_in_entity_vars
        && !out.var_writes.is_empty()
        && !state
            .entity_vars
            .contains_entity_dense(out.handle, entity_id);
    if adds_new_entity_var_entry && state.entity_vars.row_count() >= MAX_SCRIPT_ENTITIES_WITH_VARS {
        return true;
    }
    let new_cooldown_count = out.cooldown_writes.iter().filter(|w| w.is_new_key).count();
    let new_game_add_count = out.game_add_deltas.iter().filter(|w| w.is_new_key).count();
    if (new_cooldown_count + new_game_add_count) > 0
        && scratch.dense_globals.total_count + new_cooldown_count + new_game_add_count
            > MAX_SCRIPT_GLOBALS
    {
        return true;
    }
    if !out.emitted_signals.is_empty()
        && state.next_tick_signals.len() + out.emitted_signals.len() > MAX_SCRIPT_SIGNALS
    {
        return true;
    }

    // 6. Validate `game_add` numeric arithmetic against current cumulative global values
    //    before mutating any state so overflow/non-finite replays cleanly sequentially.
    if !out.game_add_deltas.is_empty() {
        let mut dummy = String::new();
        for (idx, w) in out.game_add_deltas.iter().enumerate() {
            let (var_id, key_str) = match &w.key {
                VarWriteKey::Interned(id) => {
                    (Some(*id), scratch.var_interner.names[*id as usize].as_ref())
                }
                VarWriteKey::Dynamic(name) => (scratch.var_interner.get(name), name.as_str()),
            };
            let mut cur = if scratch.dense_globals.loaded
                && let Some(id) = var_id
            {
                dummy.clear();
                scratch
                    .dense_globals
                    .read_by_id_into(id, &mut dummy)
                    .unwrap_or(HostValueTag::Int(0))
            } else if let Some(v) = state.globals.get(key_str) {
                dummy.clear();
                HostValueTag::from_script_ref_into(v, &mut dummy)
            } else {
                HostValueTag::Int(0)
            };
            // Account for any earlier delta on the same key within this same entity.
            for prev in &out.game_add_deltas[..idx] {
                let same = match (&prev.key, &w.key) {
                    (VarWriteKey::Interned(a), VarWriteKey::Interned(b)) => a == b,
                    (VarWriteKey::Dynamic(a), VarWriteKey::Dynamic(b)) => a == b,
                    _ => false,
                };
                if same {
                    let Some(next) = apply_game_add_tag(cur, prev.delta) else {
                        return true;
                    };
                    cur = next;
                }
            }
            if apply_game_add_tag(cur, w.delta).is_none() {
                return true;
            }
        }
    }

    false
}

/// Execute a contiguous batch of parallel-eligible scripts against a read-only
/// [`ParallelSnapshot`] via `engine_model::parallel::try_for_each_chunk_mut` and commit
/// outputs in strict ascending UUID order with exact conflict validation.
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

    #[cfg(test)]
    TL_PARALLEL_BATCH_COUNT.with(|c| c.set(c.get() + 1));

    // Reuse pooled `ParallelEntityOutput` slots across ticks (zero Vec reallocations in steady state).
    let mut outputs = std::mem::take(&mut scratch.parallel_outputs);
    if outputs.len() < batch.len() {
        outputs.reserve(batch.len() - outputs.len());
    }
    for (i, item) in batch.iter().enumerate() {
        let cached_transform = world.get_by_handle::<Transform>(item.handle).cloned();
        let entity_id = world.entity_id(item.handle).unwrap_or("");
        let existed_in_entity_vars = scratch
            .entity_vars_shadow
            .get_loaded_bucket(item.handle)
            .map(|b| b.existed_in_state)
            .unwrap_or_else(|| {
                state
                    .entity_vars
                    .contains_entity_dense(item.handle, entity_id)
            });
        if i < outputs.len() {
            outputs[i].reset(item.handle, cached_transform, existed_in_entity_vars);
        } else {
            outputs.push(ParallelEntityOutput::new(
                item.handle,
                cached_transform,
                existed_in_entity_vars,
            ));
        }
    }

    let par_result = {
        let spatial_guard = scratch.spatial_index.borrow();
        let label_guard = scratch.label_index.borrow();
        let snapshot = ParallelSnapshot {
            world: &*world,
            tick,
            active_signals: scratch.active_signals.as_slice(),
            spatial_index: spatial_guard.is_built().then_some(&*spatial_guard),
            label_index: batch_uses_label.then_some(&*label_guard),
            dense_globals: &scratch.dense_globals,
            interner: &scratch.var_interner,
            state: &*state,
            entity_vars_shadow: &scratch.entity_vars_shadow,
            has_activation,
        };
        let snapshot_ref = &snapshot;
        // A fan-out for a handful of simple movers costs more than the work,
        // especially inside a parallel playtest. One chunk keeps the same
        // snapshot, evaluation, conflict checks and ordered output commit.
        let min_chunk = if batch.len() <= 24
            && batch
                .iter()
                .all(|item| item.program.bytecode.short_local_program)
        {
            batch.len()
        } else {
            let workers = engine_model::parallel::worker_count().max(1);
            (batch.len() / workers).max(2)
        };

        engine_model::parallel::try_for_each_chunk_mut(
            &mut outputs[..batch.len()],
            min_chunk,
            |chunk_offset, chunk| -> Result<(), String> {
                with_worker_parallel_scratch(|worker_scratch| {
                    for (local_i, out) in chunk.iter_mut().enumerate() {
                        let item = &batch[chunk_offset + local_i];
                        let entity_id = snapshot_ref.world.entity_id(item.handle).unwrap_or("");
                        let initial_bucket = snapshot_ref
                            .entity_vars_shadow
                            .get_loaded_bucket(item.handle);
                        let initial_row = if initial_bucket.is_some() {
                            None
                        } else {
                            snapshot_ref
                                .state
                                .entity_vars
                                .get_row(item.handle, entity_id)
                        };
                        let initial_var_count = initial_bucket
                            .map(super::stores::EntityVarBucket::var_count)
                            .or_else(|| {
                                initial_row.map(crate::script_vm::dense_vars::DenseEntityRow::len)
                            })
                            .unwrap_or(0);
                        worker_scratch.read_footprint.borrow_mut().clear();
                        let mut host = ParallelScriptHost {
                            snapshot: snapshot_ref,
                            entity_handle: item.handle,
                            entity_id,
                            lit_var_ids: item.lit_var_ids.as_ref(),
                            initial_bucket,
                            initial_row,
                            radius_matches: &worker_scratch.radius_matches,
                            read_footprint: &worker_scratch.read_footprint,
                            output: out,
                            initial_var_count,
                            added_var_count: 0,
                            added_global_count: 0,
                        };
                        let res = evaluate_program_with_scratch(
                            &item.program,
                            &mut host,
                            item.fuel_limit,
                            &mut worker_scratch.eval_scratch,
                        );
                        std::mem::swap(
                            &mut out.read_footprint,
                            &mut *worker_scratch.read_footprint.borrow_mut(),
                        );
                        out.eval_result = Some(res);
                    }
                    Ok(())
                })
            },
        )
    };

    if let Err(err) = par_result {
        scratch.parallel_outputs = outputs;
        return Err(err);
    }

    // Reset per-wave conflict tracking tables (retaining allocated capacities).
    for moved in scratch.moved_handles.drain(..) {
        if let Some(slot) = scratch.moved_handle_bits.get_mut(moved.handle.index()) {
            *slot = false;
        }
    }
    for var_id in scratch.mutated_globals.drain(..) {
        if let Some(slot) = scratch.mutated_global_flags.get_mut(var_id as usize) {
            *slot = false;
        }
    }
    scratch.mutated_dynamic_globals.clear();
    let mut any_cooldown_written = false;

    // Commit outputs strictly in ascending UUID order (100% bit-identical to sequential execution).
    let commit_result = (|| -> Result<(), String> {
        for (batch_pos, out) in outputs[..batch.len()].iter_mut().enumerate() {
            let item = &batch[batch_pos];
            let handle = out.handle;
            scratch.cur_entity_id.clear();
            if let Some(id) = world.entity_id(handle) {
                scratch.cur_entity_id.push_str(id);
            }

            if parallel_output_has_conflict(
                world,
                state,
                scratch,
                out,
                scratch.cur_entity_id.as_str(),
                any_cooldown_written,
            ) {
                let pre_t = world.get_by_handle::<Transform>(handle).cloned();
                let pre_dirty_globals_len = scratch.dense_globals.dirty_ids.len();
                let pre_dirty_cd_len = scratch.dense_globals.dirty_cooldowns.len();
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
                let post_t = world.get_by_handle::<Transform>(handle);
                if let (Some(before), Some(after)) = (pre_t.as_ref(), post_t) {
                    let trans_changed =
                        before.translation.map(f32::to_bits) != after.translation.map(f32::to_bits);
                    let any_changed = trans_changed
                        || before.rotation.map(f32::to_bits) != after.rotation.map(f32::to_bits)
                        || before.scale.map(f32::to_bits) != after.scale.map(f32::to_bits);
                    if any_changed {
                        record_moved_entity(
                            &mut scratch.moved_handles,
                            &mut scratch.moved_handle_bits,
                            handle,
                            before.translation,
                            after.translation,
                            trans_changed,
                        );
                    }
                }
                if scratch.dense_globals.dirty_cooldowns.len() > pre_dirty_cd_len {
                    any_cooldown_written = true;
                }
                if scratch.dense_globals.dirty_ids.len() > pre_dirty_globals_len {
                    for idx in pre_dirty_globals_len..scratch.dense_globals.dirty_ids.len() {
                        let var_id = scratch.dense_globals.dirty_ids[idx];
                        mark_mutated_global_id(
                            &mut scratch.mutated_globals,
                            &mut scratch.mutated_global_flags,
                            var_id,
                        );
                    }
                }
                continue;
            }

            #[cfg(test)]
            TL_PARALLEL_ENTITIES_COMMITTED.with(|c| c.set(c.get() + 1));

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
                record_moved_entity(
                    &mut scratch.moved_handles,
                    &mut scratch.moved_handle_bits,
                    handle,
                    out.initial_translation,
                    cached.translation,
                    out.translation_dirty,
                );
            }

            // 2. Commit visual writes (`set_color`, `set_emissive`, `set_sprite_tint`).
            if let Some(rgb) = out.color_write {
                let rgb_bits = rgb.map(f32::to_bits);
                if let Some(existing) = world.get_by_handle::<Shape>(handle)
                    && existing.color.map(f32::to_bits) != rgb_bits
                    && let Some(shape) = world.get_mut_by_handle::<Shape>(handle)
                {
                    shape.color = rgb;
                }
                if let Some(existing) = world.get_by_handle::<Material>(handle)
                    && existing.color.map(f32::to_bits) != rgb_bits
                    && let Some(material) = world.get_mut_by_handle::<Material>(handle)
                {
                    material.color = rgb;
                }
            }
            if let Some(rgb) = out.emissive_write
                && let Some(existing) = world.get_by_handle::<Material>(handle)
                && existing.emissive.map(f32::to_bits) != rgb.map(f32::to_bits)
                && let Some(material) = world.get_mut_by_handle::<Material>(handle)
            {
                material.emissive = rgb;
            }
            if let Some(rgba) = out.sprite_tint_write
                && let Some(existing) = world.get_by_handle::<Sprite>(handle)
                && existing.tint.map(f32::to_bits) != rgba.map(f32::to_bits)
                && let Some(sprite) = world.get_mut_by_handle::<Sprite>(handle)
            {
                sprite.tint = rgba;
            }

            // 3. Commit dirty entity variable writes into shadow + dense `state.entity_vars`.
            if !out.var_writes.is_empty() {
                let entity_id = scratch.cur_entity_id.as_str();
                for w in out.var_writes.drain(..) {
                    let var_id = match w.key {
                        VarWriteKey::Interned(id) => id,
                        VarWriteKey::Dynamic(name) => scratch.var_interner.intern(&name),
                    };
                    if var_id != INVALID_VAR_ID {
                        let _ = scratch.entity_vars_shadow.set_dense_val_by_id(
                            handle,
                            entity_id,
                            var_id,
                            w.value,
                            w.str_val.as_str(),
                            state,
                            &mut scratch.var_interner,
                        );
                    } else {
                        scratch.entity_vars_shadow.has_unshadowed_writes = true;
                    }
                }
                scratch.entity_vars_shadow.flush_entity_dirty(
                    handle,
                    entity_id,
                    state,
                    &scratch.var_interner,
                );
            }

            // 4. Commit dirty cooldown writes into `dense_globals`.
            if !out.cooldown_writes.is_empty() {
                any_cooldown_written = true;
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
                        let _ =
                            scratch
                                .dense_globals
                                .apply_cooldown_write(handle, cd_id, w.last_tick);
                    } else {
                        scratch.dense_globals.has_unshadowed_writes = true;
                    }
                }
            }

            // 5. Commit buffered `game_add` deltas in exact canonical entity order.
            if !out.game_add_deltas.is_empty() {
                scratch.dense_globals.ensure_loaded(
                    world,
                    &scratch.entity_handles,
                    state,
                    &mut scratch.var_interner,
                );
                let mut dummy = String::new();
                for w in out.game_add_deltas.drain(..) {
                    let (var_id, dynamic_name) = match w.key {
                        VarWriteKey::Interned(id) => (id, None),
                        VarWriteKey::Dynamic(name) => {
                            let id = scratch.var_interner.intern(&name);
                            if id != INVALID_VAR_ID {
                                (id, None)
                            } else {
                                (INVALID_VAR_ID, Some(name))
                            }
                        }
                    };
                    if var_id != INVALID_VAR_ID {
                        dummy.clear();
                        let cur = scratch
                            .dense_globals
                            .read_by_id_into(var_id, &mut dummy)
                            .unwrap_or(HostValueTag::Int(0));
                        let next =
                            apply_game_add_tag(cur, w.delta).expect("pre-validated game_add");
                        let _ = scratch.dense_globals.set_tag_by_id(
                            var_id,
                            next,
                            &scratch.var_interner,
                        );
                        mark_mutated_global_id(
                            &mut scratch.mutated_globals,
                            &mut scratch.mutated_global_flags,
                            var_id,
                        );
                    } else if let Some(name) = dynamic_name {
                        scratch.dense_globals.has_unshadowed_writes = true;
                        dummy.clear();
                        let cur = state
                            .globals
                            .get(&name)
                            .map(|v| HostValueTag::from_script_ref_into(v, &mut dummy))
                            .unwrap_or(HostValueTag::Int(0));
                        let next =
                            apply_game_add_tag(cur, w.delta).expect("pre-validated game_add");
                        if !state.globals.contains_key(&name) {
                            scratch.dense_globals.total_count += 1;
                        }
                        state.globals.insert(name.clone(), next.into_script());
                        if !scratch.mutated_dynamic_globals.iter().any(|k| k == &name) {
                            scratch.mutated_dynamic_globals.push(name);
                        }
                    }
                }
            }

            // 6. Commit ordered emitted events, audio cues, and next-tick signals.
            if !out.emitted_events.is_empty() {
                use std::fmt::Write as _;
                let entity_id = scratch.cur_entity_id.as_str();
                for ev in out.emitted_events.drain(..) {
                    scratch.event_buf.clear();
                    let _ = write!(&mut scratch.event_buf, "{}=", ev.name);
                    match &ev.value {
                        ScriptValue::Null => scratch.event_buf.push_str("null"),
                        ScriptValue::Bool(true) => scratch.event_buf.push_str("true"),
                        ScriptValue::Bool(false) => scratch.event_buf.push_str("false"),
                        ScriptValue::Int(i) => {
                            let _ = write!(&mut scratch.event_buf, "{i}");
                        }
                        _ => {
                            let value_text =
                                serde_json::to_string(&ev.value).unwrap_or_else(|_| "null".into());
                            scratch.event_buf.push_str(&value_text);
                        }
                    }
                    world.emit("script.event", entity_id, None, scratch.event_buf.as_str());
                    if state.last_events.len() == MAX_SCRIPT_EVENTS {
                        state.last_events.remove(0);
                    }
                    state.last_events.push(ScriptEvent {
                        tick: tick.tick,
                        entity_id: entity_id.to_owned(),
                        name: ev.name,
                        value: ev.value,
                    });
                }
            }

            if !out.emitted_cues.is_empty() {
                let entity_id = scratch.cur_entity_id.as_str();
                for cue_req in out.emitted_cues.drain(..) {
                    if state.last_cues.len() == MAX_SCRIPT_CUES {
                        state.last_cues.remove(0);
                    }
                    state.last_cues.push(ScriptCueRequest {
                        entity_id: entity_id.to_owned(),
                        cue: cue_req.cue.clone(),
                        tick: tick.tick,
                    });
                    if world.has_component_type::<AudioMixer>() {
                        let mixer_match =
                            world.iter_handles::<AudioMixer>().find_map(|(mh, mixer)| {
                                if !is_handle_active_for_commit(world, mh, has_activation) {
                                    return None;
                                }
                                let sound_cue = mixer.cues.get(&cue_req.cue)?;
                                let id = world.entity_id(mh)?;
                                Some((id.to_owned(), sound_cue.spatial.is_some()))
                            });
                        if let Some((mixer_id, is_spatial)) = mixer_match {
                            let options = AudioPlayOptions {
                                position: is_spatial.then_some(cue_req.pos),
                                gain: 1.0,
                            };
                            let _ = engine_audio::audio_mixer::play_cue(
                                world,
                                &mixer_id,
                                &cue_req.cue,
                                options,
                            );
                        }
                    }
                }
            }

            if !out.emitted_signals.is_empty() {
                state.next_tick_signals.append(&mut out.emitted_signals);
            }

            // 7. Record fuel & error receipt in strict ascending UUID order.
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
                        entity_id: scratch.cur_entity_id.clone(),
                        code: err.code.to_owned(),
                        message: msg,
                    });
                    fuel_used
                }
            };
            scratch.ran_fuel[item.entity_idx] = fuel_used;
        }
        Ok(())
    })();

    scratch.parallel_outputs = outputs;
    commit_result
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
        let world_instance_id = world.world_instance_id();
        let world_swap_epoch = world.world_swap_epoch();
        let ecs_change_tick = world.ecs_change_tick();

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
                let mut parallel_batch = std::mem::take(&mut scratch.parallel_batch);
                let mut pending: Option<PendingScriptEntry> = None;
                let mut idx = 0usize;
                let par_loop_res = (|| -> Result<(), String> {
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
                                        world_instance_id,
                                        world_swap_epoch,
                                        ecs_change_tick,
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

                        // Accumulate a maximal contiguous parallel-eligible batch (including
                        // Sense+Move AI crowds, visual writes, ordered events/cues/signals, and `game_add`).
                        parallel_batch.clear();
                        let mut batch_uses_spatial = purity.uses_spatial_index;
                        let mut batch_uses_label = purity.uses_label_index;
                        let mut batch_reads_globals =
                            purity.reads_globals || purity.writes_game_add;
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
                                world_instance_id,
                                world_swap_epoch,
                                ecs_change_tick,
                                interner_epoch,
                                scratch,
                                &mut tl_hits,
                            )?
                            else {
                                continue;
                            };
                            let np = n_prog.bytecode.purity;
                            if !np.self_only {
                                pending = Some((next_idx, next_handle, n_fuel, n_prog, n_lits));
                                break;
                            }
                            batch_uses_spatial |= np.uses_spatial_index;
                            batch_uses_label |= np.uses_label_index;
                            batch_reads_globals |= np.reads_globals || np.writes_game_add;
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
                    Ok(())
                })();
                parallel_batch.clear();
                scratch.parallel_batch = parallel_batch;
                par_loop_res?;
            } else {
                for idx in 0..entity_count {
                    let handle = scratch.entity_handles[idx];
                    let Some((fuel_limit, program, lit_var_ids)) = resolve_active_entity_script(
                        world,
                        handle,
                        has_activation,
                        world_instance_id,
                        world_swap_epoch,
                        ecs_change_tick,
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
            .enable_action_edges()
            .unwrap()
            .add_system(
                SystemDescriptor::new("features.script_vm")
                    .reads(SCRIPT)
                    .reads(engine_core::activation::ACTIVATION)
                    .reads(engine_core::PREVIOUS_ACTIONS)
                    .writes(SCRIPT_STATE)
                    .writes(engine_model::TRANSFORM),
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

    #[test]
    fn sense_move_ai_crowd_visual_writes_events_cues_and_game_add_parallel_parity() {
        let mut entities = BTreeMap::new();

        // Entity 0: Player moving smoothly (writes global `player_tick` so runs before AI crowd).
        entities.insert(
            make_uuid(1, 0),
            EntityDef {
                label: "Player".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.5, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        SCRIPT.into(),
                        json!(ScriptComponent {
                            source: r#"
                                let t = tick() * dt();
                                set_pos(sin(t) * 6.0, 0.5, cos(t) * 6.0);
                                game_set("player_tick", tick());
                            "#
                            .into(),
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );

        // 24 Sense+Move AI agents with Material + Shape + Sprite, visual writes, events, cues,
        // signals, and `game_add` deltas (both int and float!).
        let ai_crowd_src = r#"
            let p_id = find_nearest_entity("Player", 50.0);
            let p_lbl = find_entity_by_label("Player");
            let steps = get_var("steps", 0) + 1;
            set_var("steps", steps);
            if p_id != null {
                let ppos = get_entity_pos(p_id);
                let me = get_pos();
                let dx = ppos.x - me.x;
                let dz = ppos.z - me.z;
                let spd = get_param("speed", 1.5);
                set_pos(me.x + dx * dt() * spd * 0.1, me.y, me.z + dz * dt() * spd * 0.1);
                set_rotation(atan2(dx, dz));
                set_emissive(0.2 + sin(steps * 0.2) * 0.1, 0.8, 1.0);
                set_color(0.3, 0.6, clamp(steps * 0.05, 0.0, 1.0));
                set_sprite_tint(1.0, 0.9, 0.8, 0.95);
                game_add("crowd_steps", 1);
                game_add("crowd_energy", 0.125);
                if steps % 4 == 0 {
                    emit_event("ai_pulse", steps);
                    play_cue("ai_step");
                    emit_signal("crowd_active");
                }
            }
            let _ = p_lbl;
        "#;
        for i in 0..24usize {
            let mut comps = BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [(i % 6) as f32 * 3.0 - 7.5, 0.5, (i / 6) as f32 * 3.0 - 4.5,],
                    ..Default::default()
                }),
            )]);
            if i % 2 == 0 {
                comps.insert(
                    engine_model::SHAPE.into(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.5, 0.5, 0.5],
                    }),
                );
                comps.insert(
                    "engine.material@1".into(),
                    json!({
                        "color": [0.5, 0.5, 0.5],
                        "metallic": 0.1,
                        "roughness": 0.5,
                        "emissive": [0.0, 0.0, 0.0],
                    }),
                );
            } else {
                comps.insert(
                    "engine.sprite@1".into(),
                    json!({
                        "texture": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        "tint": [1.0, 1.0, 1.0, 1.0],
                    }),
                );
            }
            comps.insert(
                SCRIPT.into(),
                json!(ScriptComponent {
                    source: ai_crowd_src.into(),
                    params: BTreeMap::from([(
                        "speed".into(),
                        ScriptValue::Float(1.0 + i as f64 * 0.05),
                    )]),
                    ..Default::default()
                }),
            );
            entities.insert(
                make_uuid(2, i),
                EntityDef {
                    label: format!("AI_Agent_{i:02}"),
                    parent: None,
                    components: comps,
                },
            );
        }

        // 12 mutually-sensing Flock agents that query OTHER moving Flock agents in radius
        // to exercise conflict detection + selective sequential replay for 100% bit-exact parity.
        let flock_src = r#"
            let neighbor = find_nearest_entity("Flock_", 3.5);
            let local_cnt = count_entities_in_radius(get_pos(), 4.0);
            set_var("local_cnt", local_cnt);
            if neighbor != null {
                let npos = get_entity_pos(neighbor);
                let me = get_pos();
                translate((me.x - npos.x) * 0.01, 0.0, (me.z - npos.z) * 0.01);
                set_emissive(1.0, 0.3, 0.1);
                game_add("flock_repels", 1);
            } else {
                translate(0.02, 0.0, 0.0);
            }
        "#;
        for i in 0..12usize {
            entities.insert(
                make_uuid(3, i),
                EntityDef {
                    label: format!("Flock_{i:02}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [
                                    20.0 + (i % 4) as f32 * 2.0,
                                    0.5,
                                    (i / 4) as f32 * 2.0
                                ],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [0.4, 0.4, 0.4],
                                "metallic": 0.1,
                                "roughness": 0.5,
                                "emissive": [0.0, 0.0, 0.0],
                            }),
                        ),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                source: flock_src.into(),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: make_uuid(0, 99),
            label: "Sense+Move AI Crowd Parallel Parity".into(),
            entities,
        };

        let mut par_builder = EngineBuilder::new();
        par_builder.add_plugin(ScriptPlugin).unwrap();
        let mut par_engine = par_builder.build(scene.clone(), 42).unwrap();

        let mut seq_builder = EngineBuilder::new();
        ScriptTypesPlugin.build(&mut seq_builder).unwrap();
        seq_builder
            .enable_action_edges()
            .unwrap()
            .add_system(
                SystemDescriptor::new("features.script_vm")
                    .reads(SCRIPT)
                    .reads(engine_core::activation::ACTIVATION)
                    .reads(engine_core::PREVIOUS_ACTIONS)
                    .writes(SCRIPT_STATE)
                    .writes(engine_model::TRANSFORM),
                step_scripts_sequential_for_test,
            )
            .unwrap();
        let mut seq_engine = seq_builder.build(scene, 42).unwrap();

        TL_PARALLEL_BATCH_COUNT.with(|c| c.set(0));
        TL_PARALLEL_ENTITIES_COMMITTED.with(|c| c.set(0));

        for tick in 0..12 {
            par_engine.step(InputState::default()).unwrap();
            seq_engine.step(InputState::default()).unwrap();
            assert_eq!(
                par_engine.state_hash().unwrap(),
                seq_engine.state_hash().unwrap(),
                "Sense+Move AI crowd parallel diverged from sequential at tick {tick}"
            );
        }

        if engine_model::parallel::worker_count() > 1 {
            let batches = TL_PARALLEL_BATCH_COUNT.with(std::cell::Cell::get);
            let committed = TL_PARALLEL_ENTITIES_COMMITTED.with(std::cell::Cell::get);
            assert!(
                batches >= 12,
                "expected Sense+Move AI crowd to execute on parallel path every tick, got {batches} batches"
            );
            assert!(
                committed >= 24 * 12,
                "expected all 24 AI_Agent entities to commit directly from parallel wave every tick, got {committed}"
            );
        }

        let par_state = par_engine.world().resource::<ScriptState>().unwrap();
        let seq_state = seq_engine.world().resource::<ScriptState>().unwrap();
        assert!(
            par_state.last_errors.is_empty(),
            "{:?}",
            par_state.last_errors
        );
        assert_eq!(
            par_state.globals.get("crowd_steps"),
            Some(&ScriptValue::Int(24 * 12))
        );
        assert_eq!(
            par_state.globals.get("crowd_energy"),
            Some(&ScriptValue::Float(24.0 * 12.0 * 0.125))
        );
        assert_eq!(par_state, seq_state);
        assert_eq!(
            par_engine.checkpoint().unwrap(),
            seq_engine.checkpoint().unwrap()
        );
    }

    #[test]
    fn steady_state_ticks_skip_source_rehashing_and_recompile_on_edit() {
        let mut entities = BTreeMap::new();
        let src_v1 = r#"
            let n = get_var("n", 0) + 1;
            set_var("n", n);
            set_var("tag", 10);
        "#;
        for i in 0..16usize {
            entities.insert(
                make_uuid(5, i),
                EntityDef {
                    label: format!("Cached_{i:02}"),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                source: src_v1.into(),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: make_uuid(0, 100),
            label: "Zero-Hash Cache Validation".into(),
            entities,
        };
        const TARGET_ID: &str = "c2000005-0000-4000-8000-000000000000";
        const SRC_V2: &str = r#"
            let n = get_var("n", 0) + 1;
            set_var("n", n);
            set_var("tag", 777);
        "#;
        let target_id = make_uuid(5, 0);
        assert_eq!(target_id, TARGET_ID);
        fn edit_script_in_place(world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
            if tick.tick == 12 {
                world.get_mut::<ScriptComponent>(TARGET_ID).unwrap().source = SRC_V2.into();
            }
            Ok(())
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ScriptPlugin).unwrap();
        // Register a test system that mutates entity 0's `ScriptComponent::source` IN PLACE
        // on tick 12 (same `world_instance_id`, same `world_swap_epoch`) to prove pure
        // `component_last_changed_by_handle` detection!
        builder
            .add_system(
                SystemDescriptor::new("test.in_place_script_edit")
                    .writes(SCRIPT)
                    .before("features.script_vm"),
                edit_script_in_place,
            )
            .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();

        let _cache_read_guard = super::super::cache::CACHE_CLEAR_TEST_LOCK
            .read()
            .unwrap_or_else(|e| e.into_inner());
        // Ticks 0..2 compile & enter steady-state.
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();

        // Ticks 2..12: steady-state ticks must skip full UTF-8 source hashing completely!
        TL_SOURCE_HASH_CALLS.with(|c| c.set(0));
        for _ in 2..12 {
            engine.step(InputState::default()).unwrap();
        }
        assert_eq!(
            TL_SOURCE_HASH_CALLS.with(std::cell::Cell::get),
            0,
            "steady-state ticks must skip full UTF-8 fx_hash_bytes source hashing"
        );

        // Tick 12 mutates entity 0's source in-place -> must detect change tick immediately and recompile.
        engine.step(InputState::default()).unwrap();
        assert!(
            TL_SOURCE_HASH_CALLS.with(std::cell::Cell::get) >= 1,
            "mutated ScriptComponent must re-hash and recompile immediately"
        );
        {
            let st = engine.world().resource::<ScriptState>().unwrap();
            assert_eq!(st.entity_vars[&target_id]["tag"], ScriptValue::Int(777));
            assert_eq!(
                st.entity_vars[&make_uuid(5, 1)]["tag"],
                ScriptValue::Int(10)
            );
        }

        // Also test same-length in-place mutation via `edited_candidate` (same byte length as `SRC_V2`).
        let src_v3 = SRC_V2.replace("777", "888");
        assert_eq!(src_v3.len(), SRC_V2.len());
        engine = engine
            .edited_candidate(|w| {
                w.get_mut::<ScriptComponent>(&target_id).unwrap().source = src_v3.clone();
                Ok(())
            })
            .unwrap();
        TL_SOURCE_HASH_CALLS.with(|c| c.set(0));
        engine.step(InputState::default()).unwrap();
        assert!(
            TL_SOURCE_HASH_CALLS.with(std::cell::Cell::get) >= 1,
            "same-length mutated ScriptComponent must re-hash and recompile immediately"
        );
        {
            let st = engine.world().resource::<ScriptState>().unwrap();
            assert_eq!(st.entity_vars[&target_id]["tag"], ScriptValue::Int(888));
        }

        // Subsequent steady-state ticks return to zero UTF-8 source hashing!
        engine.step(InputState::default()).unwrap();
        TL_SOURCE_HASH_CALLS.with(|c| c.set(0));
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
        }
        assert_eq!(
            TL_SOURCE_HASH_CALLS.with(std::cell::Cell::get),
            0,
            "post-edit steady-state ticks must resume zero source hashing"
        );
    }

    #[test]
    fn dense_entity_vars_lazy_materialization_and_canonical_checkpoint_parity() {
        let mut entities = BTreeMap::new();
        let src = r#"
            let c = get_var("counter", 0) + 1;
            set_var("counter", c);
            set_var("neg_zero", -0.0);
            set_var("ratio", c * 0.25);
            set_var("flag", c % 2 == 0);
            set_var("label_str", "ok_" + str(c));
            set_var("v2", vec2(c * 1.0, -0.0));
            set_var("v3", vec3(1.0, 2.0, c * 0.5));
        "#;
        for i in 0..10usize {
            entities.insert(
                make_uuid(6, i),
                EntityDef {
                    label: format!("Dense_{i:02}"),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                source: src.into(),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: make_uuid(0, 101),
            label: "Dense EntityVars Canonical Parity".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ScriptPlugin).unwrap();
        let mut engine = builder.build(scene.clone(), 11).unwrap();

        for _ in 0..10 {
            engine.step(InputState::default()).unwrap();
        }

        // Simulation must NOT have materialized BTreeMap before checkpoint/hash/inspection.
        {
            let st = engine.world().resource::<ScriptState>().unwrap();
            assert!(
                !st.entity_vars.is_materialized(),
                "steady-state simulation must keep entity_vars in dense storage without BTreeMap materialization"
            );
        }

        // Build expected canonical BTreeMap independently and assert byte-exact JSON equality.
        let mut expected: BTreeMap<String, BTreeMap<String, ScriptValue>> = BTreeMap::new();
        for i in 0..10usize {
            expected.insert(
                make_uuid(6, i),
                BTreeMap::from([
                    ("counter".into(), ScriptValue::Int(10)),
                    ("flag".into(), ScriptValue::Bool(true)),
                    ("label_str".into(), ScriptValue::Str("ok_10".into())),
                    ("neg_zero".into(), ScriptValue::Float(0.0)),
                    ("ratio".into(), ScriptValue::Float(2.5)),
                    ("v2".into(), ScriptValue::Vec2([10.0, 0.0])),
                    ("v3".into(), ScriptValue::Vec3([1.0, 2.0, 5.0])),
                ]),
            );
        }
        let actual_json = serde_json::to_string(
            &engine
                .world()
                .resource::<ScriptState>()
                .unwrap()
                .entity_vars,
        )
        .unwrap();
        let expected_json = serde_json::to_string(&expected).unwrap();
        assert_eq!(actual_json, expected_json);

        // Verify checkpoint save -> restore -> step preserves bit-exact hash.
        let cp = engine.checkpoint().unwrap();
        let mut restored = {
            let mut b = EngineBuilder::new();
            b.add_plugin(ScriptPlugin).unwrap();
            b.build(scene, 11).unwrap()
        };
        restored.restore(cp).unwrap();
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(engine.state_hash().unwrap(), restored.state_hash().unwrap());
        }
    }
}
