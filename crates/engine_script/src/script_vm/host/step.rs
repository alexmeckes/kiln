//! Fixed-tick `step_scripts` system loop and reusable thread-local scratch buffers.

use super::cache::{GLOBAL_TL_HITS, TL_SCRIPT_CACHE, get_or_compile_script_global};
use super::stores::{DenseEntityVarsStore, DenseGlobalsStore, PooledLabelCache, VarInterner};
use super::world_host::WorldScriptHost;
use crate::script_vm::eval::{EvalScratch, evaluate_program_with_scratch};
use crate::script_vm::parser::Program;
use crate::script_vm::{
    MAX_SCRIPT_ENTITIES, MAX_SCRIPT_ERRORS, MAX_SCRIPT_FUEL, MAX_SCRIPT_SIGNALS,
    MAX_SCRIPT_STRING_BYTES, MIN_SCRIPT_FUEL, SCRIPT, ScriptComponent, ScriptErrorReceipt,
    ScriptState,
};
use engine_core::{EngineWorld, EntityHandle, TickContext, activation::Activation};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering;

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

#[derive(Default)]
struct ScriptStepScratch {
    entity_handles: Vec<EntityHandle>,
    cur_entity_id: String,
    compiled: Vec<Option<(Arc<Program>, u32)>>,
    ran_flags: Vec<bool>,
    ran_despawned_ids: Vec<String>,
    active_signals: Vec<String>,
    event_buf: String,
    label_cache: RefCell<PooledLabelCache>,
    radius_matches: RefCell<Vec<(f64, EntityHandle)>>,
    var_interner: VarInterner,
    dense_globals: DenseGlobalsStore,
    dense_entity_vars: DenseEntityVarsStore,
    eval_scratch: EvalScratch,
    causal_scratch: Option<Box<crate::script_vm::causal::CausalScratch>>,
}

impl ScriptStepScratch {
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
        self.label_cache.borrow_mut().cap();
        {
            let mut rm = self.radius_matches.borrow_mut();
            rm.clear();
            if rm.capacity() > 128 {
                rm.shrink_to_fit();
            }
        }
        self.var_interner.maybe_reset_if_oversized();
        self.dense_globals.cap();
        self.dense_entity_vars.cap();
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

pub(super) fn step_scripts(world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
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

        let has_activation = world.has_activation_overrides();

        let step_result = (|| -> Result<(), String> {
            state.last_events.clear();
            state.last_cues.clear();
            state.last_errors.clear();

            scratch.active_signals.clear();
            scratch.active_signals.append(&mut state.signals);
            scratch.active_signals.append(&mut state.next_tick_signals);

            // Populate dense handle-keyed globals & cooldowns store once for this tick.
            scratch
                .dense_globals
                .load_from_state(world, &state, &mut scratch.var_interner);

            let entity_count = scratch.entity_handles.len();
            scratch.ran_flags.clear();
            scratch.ran_flags.resize(entity_count, false);
            scratch.ran_despawned_ids.clear();
            scratch.label_cache.borrow_mut().clear();

            let is_causal = world.is_causal_recording();
            if is_causal {
                scratch
                    .causal_scratch
                    .get_or_insert_with(|| {
                        Box::new(crate::script_vm::causal::CausalScratch::default())
                    })
                    .begin_tick();
            }

            let prev_fuel_len = state.last_fuel_used.len();
            let mut updated_existing_fuel = 0usize;
            let mut tl_hits = 0u64;
            let interner_epoch = scratch.var_interner.epoch;

            for idx in 0..entity_count {
                let handle = scratch.entity_handles[idx];
                let Some(id_str) = world.entity_id(handle) else {
                    continue;
                };
                if has_activation {
                    if world
                        .get_by_handle::<Activation>(handle)
                        .is_some_and(|a| !a.enabled)
                    {
                        continue;
                    }
                    if world.parent_by_handle(handle).is_some() && !world.is_entity_active(id_str) {
                        continue;
                    }
                }
                scratch.cur_entity_id.clear();
                scratch.cur_entity_id.push_str(id_str);
                let (program, lit_var_ids, fuel_limit) = {
                    let Some(component) = world.get_by_handle::<ScriptComponent>(handle) else {
                        continue;
                    };
                    if !component.enabled {
                        continue;
                    }
                    let (program, lit_var_ids) = if let Some(hit) = TL_SCRIPT_CACHE
                        .try_with(|cell| {
                            let mut tl = cell.borrow_mut();
                            tl.sync_generation();
                            tl.lookup_handle_hit(handle, &component.source, interner_epoch)
                        })
                        .ok()
                        .flatten()
                    {
                        tl_hits += 1;
                        hit
                    } else if let Some((src, compiled)) = TL_SCRIPT_CACHE
                        .try_with(|cell| {
                            let mut tl = cell.borrow_mut();
                            tl.sync_generation();
                            tl.cache
                                .lookup_hit(scratch.cur_entity_id.as_str(), &component.source)
                        })
                        .ok()
                        .flatten()
                    {
                        tl_hits += 1;
                        let lit_ids = scratch
                            .var_interner
                            .intern_program_strings(&compiled.bytecode.strings);
                        let _ = TL_SCRIPT_CACHE.try_with(|cell| {
                            let mut tl = cell.borrow_mut();
                            tl.insert_handle_slot(
                                handle,
                                src,
                                Arc::clone(&compiled),
                                interner_epoch,
                                Arc::clone(&lit_ids),
                            );
                        });
                        (compiled, lit_ids)
                    } else {
                        let (owned_source, compiled) = get_or_compile_script_global(
                            scratch.cur_entity_id.as_str(),
                            &component.source,
                        )?;
                        let lit_ids = scratch
                            .var_interner
                            .intern_program_strings(&compiled.bytecode.strings);
                        let _ = TL_SCRIPT_CACHE.try_with(|cell| {
                            let mut tl = cell.borrow_mut();
                            tl.sync_generation();
                            tl.cache.insert_compiled(
                                scratch.cur_entity_id.as_str(),
                                Arc::clone(&owned_source),
                                &compiled,
                            );
                            tl.insert_handle_slot(
                                handle,
                                owned_source,
                                Arc::clone(&compiled),
                                interner_epoch,
                                Arc::clone(&lit_ids),
                            );
                        });
                        (compiled, lit_ids)
                    };
                    let fuel_limit = component.fuel_limit.clamp(MIN_SCRIPT_FUEL, MAX_SCRIPT_FUEL);
                    (program, lit_var_ids, fuel_limit)
                };
                scratch.ran_flags[idx] = true;
                let entity_id = scratch.cur_entity_id.as_str();
                if is_causal && let Some(causal) = scratch.causal_scratch.as_deref_mut() {
                    causal.capture(world, &state, entity_id);
                }

                let mut host = WorldScriptHost {
                    world,
                    tick,
                    entity_handle: handle,
                    entity_id,
                    lit_var_ids: &lit_var_ids,
                    active_signals: scratch.active_signals.as_slice(),
                    label_cache: &scratch.label_cache,
                    radius_matches: &scratch.radius_matches,
                    event_buf: &mut scratch.event_buf,
                    state: &mut state,
                    interner: &mut scratch.var_interner,
                    dense_globals: &mut scratch.dense_globals,
                    dense_entity_vars: &mut scratch.dense_entity_vars,
                    has_activation,
                    despawn_requested: false,
                };

                let eval_result = evaluate_program_with_scratch(
                    &program,
                    &mut host,
                    fuel_limit,
                    &mut scratch.eval_scratch,
                );
                let despawn_requested = host.despawn_requested;

                // Flush this entity's dirty dense vars back to canonical `state.entity_vars`.
                scratch.dense_entity_vars.flush_and_clear(
                    entity_id,
                    &mut state,
                    &scratch.var_interner,
                );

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
                if let Some(slot) = state.last_fuel_used.get_mut(entity_id) {
                    *slot = fuel_used;
                    updated_existing_fuel += 1;
                } else {
                    state.last_fuel_used.insert(entity_id.to_owned(), fuel_used);
                }

                if despawn_requested && world.contains_handle(handle) {
                    scratch.dense_globals.flush_cooldowns_for_handle(
                        handle,
                        entity_id,
                        &mut state,
                        &scratch.var_interner,
                    );
                    world.despawn(entity_id)?;
                    state.entity_vars.remove(entity_id);
                    scratch.label_cache.borrow_mut().clear();
                    scratch.ran_despawned_ids.push(entity_id.to_owned());
                }

                if is_causal && let Some(causal) = scratch.causal_scratch.as_deref_mut() {
                    // Ensure causal snapshot sees flushed globals for this entity if recording.
                    scratch
                        .dense_globals
                        .flush_and_clear(world, &mut state, &scratch.var_interner);
                    let record = causal.finish(
                        world,
                        &state,
                        entity_id,
                        fuel_used,
                        script_error,
                        despawn_requested,
                    );
                    world.record_script_execution(record);
                    scratch
                        .dense_globals
                        .load_from_state(world, &state, &mut scratch.var_interner);
                }
            }

            // Flush all dirty globals & handle-keyed cooldowns back to canonical `state.globals`.
            scratch
                .dense_globals
                .flush_and_clear(world, &mut state, &scratch.var_interner);

            if tl_hits > 0 {
                GLOBAL_TL_HITS.fetch_add(tl_hits, Ordering::Relaxed);
            }

            // Remove stale `last_fuel_used` entries only when a previously active script did
            // not execute this tick (preserving zero-alloc steady-state in-place updates).
            if updated_existing_fuel < prev_fuel_len {
                let handles = &scratch.entity_handles;
                let ran = &scratch.ran_flags;
                let despawned = &scratch.ran_despawned_ids;
                state.last_fuel_used.retain(|k, _| {
                    if despawned.iter().any(|d| d == k) {
                        return true;
                    }
                    let Some(h) = world.entity_handle(k) else {
                        return false;
                    };
                    handles
                        .binary_search_by(|&cand| {
                            world.entity_id(cand).unwrap_or("").cmp(k.as_str())
                        })
                        .is_ok_and(|pos| handles[pos] == h && ran[pos])
                });
            }

            // Current-tick signals were moved into `active_signals` and consumed;
            // `next_tick_signals` stay queued for next tick.
            Ok(())
        })();

        // Ensure dense stores are always cleared even if an early error occurred.
        scratch
            .dense_globals
            .flush_and_clear(world, &mut state, &scratch.var_interner);

        *world
            .resource_mut::<ScriptState>()
            .ok_or("ScriptState resource missing")? = state;
        step_result
    })
}
