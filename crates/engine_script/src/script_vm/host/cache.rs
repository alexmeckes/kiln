//! Process-local and thread-local compiled script AST caches for `engine.script@1`.

use super::stores::{FxBuildHasher, fx_hash_bytes};
use crate::script_vm::parser::{Program, parse_program};
use engine_core::EntityHandle;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const COMPILED_CACHE_CAPACITY: usize = 256;

static CACHE_GENERATION: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_TL_HITS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(crate) static CACHE_CLEAR_TEST_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[cfg(test)]
thread_local! {
    pub(super) static TL_SOURCE_HASH_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Clone)]
pub(super) struct HandleCachedScript {
    pub(super) source: Arc<str>,
    pub(super) source_hash: u64,
    pub(super) source_len: usize,
    pub(super) source_ptr: usize,
    pub(super) handle: EntityHandle,
    pub(super) world_instance_id: u64,
    pub(super) world_swap_epoch: u64,
    pub(super) component_changed_tick: u32,
    pub(super) program: Arc<Program>,
    pub(super) interner_epoch: u64,
    pub(super) lit_var_ids: Arc<[u16]>,
}

#[inline]
pub(super) fn current_cache_generation() -> u64 {
    CACHE_GENERATION.load(Ordering::Relaxed)
}

#[derive(Default)]
pub(super) struct ThreadLocalScriptCache {
    generation: u64,
    pub(super) cache: CompiledScriptCache,
    /// O(1) dense `EntityHandle::index()` cache bypassing UUID string hashing on steady-state ticks.
    handle_slots: Vec<Option<HandleCachedScript>>,
}

impl ThreadLocalScriptCache {
    #[inline]
    pub(super) fn sync_generation(&mut self) {
        let current_gen = CACHE_GENERATION.load(Ordering::Relaxed);
        if self.generation != current_gen {
            self.cache.clear();
            self.handle_slots.clear();
            self.generation = current_gen;
        }
    }

    #[inline]
    pub(super) fn has_valid_handle_source(&self, handle: EntityHandle, source: &str) -> bool {
        self.handle_slots
            .get(handle.index())
            .and_then(Option::as_ref)
            .is_some_and(|slot| slot.source.len() == source.len() && slot.source.as_ref() == source)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_handle_slot(
        &mut self,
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
        if idx >= 16_384 {
            return;
        }
        if self.handle_slots.len() <= idx {
            self.handle_slots.resize(idx + 1, None);
        }
        let source_len = source.len();
        let source_hash = fx_hash_bytes(source.as_bytes());
        self.handle_slots[idx] = Some(HandleCachedScript {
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
}

thread_local! {
    pub(super) static TL_SCRIPT_CACHE: RefCell<ThreadLocalScriptCache> =
        RefCell::new(ThreadLocalScriptCache::default());
}

#[derive(Clone)]
struct CachedScript {
    source: Arc<str>,
    source_hash: u64,
    program: Arc<Program>,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct CompiledScriptCache {
    entries: HashMap<String, CachedScript, FxBuildHasher>,
    by_source: HashMap<Arc<str>, Arc<Program>, FxBuildHasher>,
    valid_sources: HashSet<Arc<str>, FxBuildHasher>,
    clock: u64,
    hits: u64,
    misses: u64,
}

impl CompiledScriptCache {
    pub(super) fn has_valid_cached_source(&self, entity_id: &str, source: &str) -> bool {
        self.entries
            .get(entity_id)
            .is_some_and(|entry| entry.source.as_ref() == source)
    }

    pub(super) fn is_known_valid_source(&self, source: &str) -> bool {
        self.valid_sources.contains(source)
    }

    pub(super) fn record_valid_source(&mut self, source: Arc<str>) {
        if self.valid_sources.len() >= COMPILED_CACHE_CAPACITY
            && !self.valid_sources.contains(source.as_ref())
        {
            self.valid_sources.clear();
            for entry in self.entries.values() {
                if self.valid_sources.len() < COMPILED_CACHE_CAPACITY {
                    self.valid_sources.insert(Arc::clone(&entry.source));
                }
            }
        }
        if self.valid_sources.len() < COMPILED_CACHE_CAPACITY {
            self.valid_sources.insert(source);
        }
    }

    fn stats(&self) -> ScriptCacheStats {
        ScriptCacheStats {
            entries: self.entries.len(),
            hits: self.hits,
            misses: self.misses,
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.by_source.clear();
        self.valid_sources.clear();
        self.clock = 0;
        self.hits = 0;
        self.misses = 0;
    }

    #[inline]
    pub(super) fn lookup_by_source(&self, source: &str) -> Option<(Arc<str>, Arc<Program>)> {
        self.by_source
            .get_key_value(source)
            .map(|(k, v)| (Arc::clone(k), Arc::clone(v)))
    }

    pub(super) fn lookup_hit(
        &mut self,
        entity_id: &str,
        source: &str,
    ) -> Option<(Arc<str>, Arc<Program>)> {
        let next_clock = self.clock.wrapping_add(1);
        let src_hash = fx_hash_bytes(source.as_bytes());
        if let Some(entry) = self.entries.get_mut(entity_id)
            && entry.source.len() == source.len()
            && entry.source_hash == src_hash
            && entry.source.as_ref() == source
        {
            entry.last_used = next_clock;
            let src = Arc::clone(&entry.source);
            let program = Arc::clone(&entry.program);
            self.clock = next_clock;
            self.hits += 1;
            return Some((src, program));
        }
        None
    }

    pub(super) fn insert_compiled(
        &mut self,
        entity_id: &str,
        source: Arc<str>,
        program: &Arc<Program>,
    ) {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        let source_hash = fx_hash_bytes(source.as_bytes());
        self.record_valid_source(Arc::clone(&source));
        if self.by_source.len() >= COMPILED_CACHE_CAPACITY
            && !self.by_source.contains_key(source.as_ref())
        {
            self.by_source.clear();
            for entry in self.entries.values() {
                if self.by_source.len() < COMPILED_CACHE_CAPACITY {
                    self.by_source
                        .insert(Arc::clone(&entry.source), Arc::clone(&entry.program));
                }
            }
        }
        if self.by_source.len() < COMPILED_CACHE_CAPACITY {
            self.by_source
                .entry(Arc::clone(&source))
                .or_insert_with(|| Arc::clone(program));
        }
        // Replace any previous cached revision for this entity (hot-reload invalidation).
        if let Some(existing) = self.entries.get_mut(entity_id) {
            existing.source = source;
            existing.source_hash = source_hash;
            existing.program = Arc::clone(program);
            existing.last_used = stamp;
        } else {
            if self.entries.len() >= COMPILED_CACHE_CAPACITY
                && let Some(evict_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(k, v)| (v.last_used, k.as_str()))
                    .map(|(k, _)| k.clone())
            {
                self.entries.remove(&evict_key);
            }
            self.entries.insert(
                entity_id.to_owned(),
                CachedScript {
                    source,
                    source_hash,
                    program: Arc::clone(program),
                    last_used: stamp,
                },
            );
        }
        self.misses += 1;
    }

    #[cfg(test)]
    pub(crate) fn cached_ptr(&self, entity_id: &str) -> Option<usize> {
        self.entries
            .get(entity_id)
            .map(|entry| Arc::as_ptr(&entry.program) as usize)
    }

    #[cfg(test)]
    pub(crate) fn get_or_compile_local(
        &mut self,
        entity_id: &str,
        source: &str,
    ) -> Result<Arc<Program>, String> {
        if let Some((_, program)) = self.lookup_hit(entity_id, source) {
            return Ok(program);
        }
        let program = Arc::new(parse_program(source).map_err(|err| err.to_string())?);
        self.insert_compiled(entity_id, Arc::from(source), &program);
        Ok(program)
    }

    #[cfg(test)]
    pub(crate) fn local_stats(&self) -> ScriptCacheStats {
        self.stats()
    }
}

/// Diagnostic counters for the process-local compiled script AST cache.
/// Host-only telemetry; never checkpointed or included in world hashes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptCacheStats {
    pub entries: usize,
    pub hits: u64,
    pub misses: u64,
}

pub(super) fn cache_lock() -> &'static Mutex<CompiledScriptCache> {
    static CACHE: OnceLock<Mutex<CompiledScriptCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(CompiledScriptCache::default()))
}

/// Inspect current process-local compiled script AST cache counters.
pub fn compiled_script_cache_stats() -> ScriptCacheStats {
    let guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut stats = guard.stats();
    stats.hits = stats
        .hits
        .saturating_add(GLOBAL_TL_HITS.load(Ordering::Relaxed));
    stats
}

/// Clear the process-local compiled script AST cache (useful for isolated tests).
pub fn clear_compiled_script_cache() {
    let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
    GLOBAL_TL_HITS.store(0, Ordering::Relaxed);
    CACHE_GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn cached_program_ptr(entity_id: &str) -> Option<usize> {
    let guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.cached_ptr(entity_id)
}

#[cfg(test)]
pub(crate) fn cached_program_arc(entity_id: &str) -> Option<Arc<Program>> {
    let guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.entries.get(entity_id).map(|e| Arc::clone(&e.program))
}

pub(super) fn get_or_compile_script_global(
    entity_id: &str,
    source: &str,
) -> Result<(Arc<str>, Arc<Program>), String> {
    {
        let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
        let next_clock = guard.clock.wrapping_add(1);
        if let Some(entry) = guard.entries.get_mut(entity_id)
            && entry.source.len() == source.len()
            && entry.source.as_ref() == source
        {
            entry.last_used = next_clock;
            let src = Arc::clone(&entry.source);
            let program = Arc::clone(&entry.program);
            guard.clock = next_clock;
            guard.hits += 1;
            return Ok((src, program));
        }
        if let Some((shared_src, shared_prog)) = guard.lookup_by_source(source) {
            guard.insert_compiled(entity_id, Arc::clone(&shared_src), &shared_prog);
            return Ok((shared_src, shared_prog));
        }
    }

    let program = Arc::new(parse_program(source).map_err(|err| err.to_string())?);
    let owned_source: Arc<str> = Arc::from(source);
    let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert_compiled(entity_id, Arc::clone(&owned_source), &program);
    Ok((owned_source, program))
}
