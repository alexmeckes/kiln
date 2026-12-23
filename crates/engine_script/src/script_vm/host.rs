//! Engine host bindings, `ScriptPlugin`/`ScriptTypesPlugin`, validation, and
//! compiled AST cache for `engine.script@1`.

use super::eval::{EvalScratch, HostValueTag, ScriptHost, evaluate_program_with_scratch};
use super::parser::{Program, parse_program};
use super::{
    DEFAULT_SCRIPT_ACTION_THRESHOLD, DEFAULT_SCRIPT_FUEL, MAX_DRY_RUN_TICKS, MAX_SCRIPT_CUES,
    MAX_SCRIPT_ENTITIES, MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_ERRORS,
    MAX_SCRIPT_EVENTS, MAX_SCRIPT_FUEL, MAX_SCRIPT_GLOBALS, MAX_SCRIPT_NAME_BYTES,
    MAX_SCRIPT_PARAMS, MAX_SCRIPT_POSITION_ABS, MAX_SCRIPT_SCALE, MAX_SCRIPT_SIGNALS,
    MAX_SCRIPT_SOURCE_BYTES, MAX_SCRIPT_SPAWN_ENTITIES, MAX_SCRIPT_STRING_BYTES, MIN_SCRIPT_FUEL,
    MIN_SCRIPT_SCALE, SCRIPT, SCRIPT_STATE, ScriptComponent, ScriptCueRequest, ScriptDryRunReport,
    ScriptErrorReceipt, ScriptEvent, ScriptState, ScriptValue, canonical_f64, is_valid_script_name,
    is_valid_script_string, validate_script_value,
};
use engine_audio::audio_mixer::{AudioMixer, AudioPlayOptions};
use engine_core::{
    EngineBuilder, EngineWorld, EntityHandle, InputState, Material, Plugin, Presentation, Shape,
    Sprite, SystemDescriptor, TickContext, Transform,
    activation::{ACTIVATION, Activation, ActivationPlugin},
    random::RandomStream,
};
use engine_model::{EntityDef, Scene};
use engine_ui::ui::{UiElement, UiState};
use engine_ui::ui_text::{UiText, UiTextSpan};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const COMPILED_CACHE_CAPACITY: usize = 256;

static CACHE_GENERATION: AtomicU64 = AtomicU64::new(0);
static GLOBAL_TL_HITS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct HandleCachedScript {
    source: Arc<str>,
    program: Arc<Program>,
    interner_epoch: u64,
    lit_var_ids: Arc<[u16]>,
}

#[derive(Default)]
struct ThreadLocalScriptCache {
    generation: u64,
    cache: CompiledScriptCache,
    /// O(1) dense `EntityHandle::index()` cache bypassing UUID string hashing on steady-state ticks.
    handle_slots: Vec<Option<HandleCachedScript>>,
}

impl ThreadLocalScriptCache {
    #[inline]
    fn sync_generation(&mut self) {
        let current_gen = CACHE_GENERATION.load(Ordering::Relaxed);
        if self.generation != current_gen {
            self.cache.clear();
            self.handle_slots.clear();
            self.generation = current_gen;
        }
    }

    #[inline]
    fn lookup_handle_hit(
        &self,
        handle: EntityHandle,
        source: &str,
        interner_epoch: u64,
    ) -> Option<(Arc<Program>, Arc<[u16]>)> {
        let slot = self.handle_slots.get(handle.index())?.as_ref()?;
        if slot.interner_epoch == interner_epoch
            && slot.source.len() == source.len()
            && slot.source.as_ref() == source
        {
            Some((Arc::clone(&slot.program), Arc::clone(&slot.lit_var_ids)))
        } else {
            None
        }
    }

    #[inline]
    fn has_valid_handle_source(&self, handle: EntityHandle, source: &str) -> bool {
        self.handle_slots
            .get(handle.index())
            .and_then(Option::as_ref)
            .is_some_and(|slot| slot.source.len() == source.len() && slot.source.as_ref() == source)
    }

    fn insert_handle_slot(
        &mut self,
        handle: EntityHandle,
        source: Arc<str>,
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
        self.handle_slots[idx] = Some(HandleCachedScript {
            source,
            program,
            interner_epoch,
            lit_var_ids,
        });
    }
}

thread_local! {
    static TL_SCRIPT_CACHE: RefCell<ThreadLocalScriptCache> =
        RefCell::new(ThreadLocalScriptCache::default());
}

#[derive(Clone)]
struct CachedScript {
    source: Arc<str>,
    program: Arc<Program>,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct CompiledScriptCache {
    entries: HashMap<String, CachedScript>,
    valid_sources: HashSet<Arc<str>>,
    clock: u64,
    hits: u64,
    misses: u64,
}

impl CompiledScriptCache {
    fn has_valid_cached_source(&self, entity_id: &str, source: &str) -> bool {
        self.entries
            .get(entity_id)
            .is_some_and(|entry| entry.source.as_ref() == source)
    }

    fn is_known_valid_source(&self, source: &str) -> bool {
        self.valid_sources.contains(source)
    }

    fn record_valid_source(&mut self, source: Arc<str>) {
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
        self.valid_sources.clear();
        self.clock = 0;
        self.hits = 0;
        self.misses = 0;
    }

    fn lookup_hit(&mut self, entity_id: &str, source: &str) -> Option<(Arc<str>, Arc<Program>)> {
        let next_clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(entity_id)
            && entry.source.len() == source.len()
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

    fn insert_compiled(&mut self, entity_id: &str, source: Arc<str>, program: &Arc<Program>) {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        self.record_valid_source(Arc::clone(&source));
        // Replace any previous cached revision for this entity (hot-reload invalidation).
        if let Some(existing) = self.entries.get_mut(entity_id) {
            existing.source = source;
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

fn cache_lock() -> &'static Mutex<CompiledScriptCache> {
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

fn get_or_compile_script_global(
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
    }

    let program = Arc::new(parse_program(source).map_err(|err| err.to_string())?);
    let owned_source: Arc<str> = Arc::from(source);
    let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert_compiled(entity_id, Arc::clone(&owned_source), &program);
    Ok((owned_source, program))
}

#[inline]
fn canonical_f32(n: f32) -> f32 {
    if n == 0.0 { 0.0 } else { n }
}

#[inline]
fn transform_yaw(t: &Transform) -> f64 {
    let [x, y, z, w] = [
        f64::from(t.rotation[0]),
        f64::from(t.rotation[1]),
        f64::from(t.rotation[2]),
        f64::from(t.rotation[3]),
    ];
    canonical_f64(libm::atan2(
        2.0 * (w * y + x * z),
        1.0 - 2.0 * (y * y + z * z),
    ))
}

#[inline]
fn transform_scale(t: &Transform) -> [f64; 3] {
    [
        canonical_f64(f64::from(t.scale[0])),
        canonical_f64(f64::from(t.scale[1])),
        canonical_f64(f64::from(t.scale[2])),
    ]
}

fn validate_script_component_metadata(component: &ScriptComponent) -> Result<(), String> {
    if component.source.len() > MAX_SCRIPT_SOURCE_BYTES {
        return Err(format!(
            "Script source exceeds maximum of {MAX_SCRIPT_SOURCE_BYTES} bytes"
        ));
    }
    if !(MIN_SCRIPT_FUEL..=MAX_SCRIPT_FUEL).contains(&component.fuel_limit) {
        return Err(format!(
            "Script fuel_limit {} must be within {MIN_SCRIPT_FUEL}..={MAX_SCRIPT_FUEL}",
            component.fuel_limit
        ));
    }
    if component.params.len() > MAX_SCRIPT_PARAMS {
        return Err(format!(
            "Script params exceed maximum of {MAX_SCRIPT_PARAMS} entries"
        ));
    }
    for (name, value) in &component.params {
        if !is_valid_script_name(name) {
            return Err(format!(
                "Script parameter name '{name}' must be 1..={MAX_SCRIPT_NAME_BYTES} printable bytes"
            ));
        }
        validate_script_value(value).map_err(|err| format!("Script parameter '{name}': {err}"))?;
    }
    Ok(())
}

/// Validate an authored [`ScriptComponent`] including bounded source length, fuel range,
/// parameter bounds, and compile-time syntax parsing with `line:col` diagnostics.
pub fn validate_script_component(component: &ScriptComponent) -> Result<(), String> {
    validate_script_component_metadata(component)?;
    if TL_SCRIPT_CACHE
        .try_with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.sync_generation();
            tl.cache.is_known_valid_source(&component.source)
        })
        .unwrap_or(false)
    {
        return Ok(());
    }
    {
        let guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_known_valid_source(&component.source) {
            let owned: Arc<str> = Arc::from(component.source.as_str());
            let _ = TL_SCRIPT_CACHE.try_with(|cell| {
                let mut tl = cell.borrow_mut();
                tl.sync_generation();
                tl.cache.record_valid_source(owned);
            });
            return Ok(());
        }
    }
    parse_program(&component.source).map_err(|err| err.to_string())?;
    let owned: Arc<str> = Arc::from(component.source.as_str());
    let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.record_valid_source(Arc::clone(&owned));
    let _ = TL_SCRIPT_CACHE.try_with(|cell| {
        let mut tl = cell.borrow_mut();
        tl.sync_generation();
        tl.cache.record_valid_source(owned);
    });
    Ok(())
}

fn script_value_live_eligible(value: &ScriptValue) -> bool {
    const SAFE_WIRE_F64: f64 = super::MAX_SAFE_INT as f64;
    match value {
        ScriptValue::Null | ScriptValue::Bool(_) | ScriptValue::Str(_) => true,
        ScriptValue::Int(n) => n.abs() <= super::MAX_SAFE_INT,
        ScriptValue::Float(f) => f.is_finite() && f.abs() <= SAFE_WIRE_F64,
        ScriptValue::Vec2([x, y]) => {
            x.is_finite() && y.is_finite() && x.abs() <= SAFE_WIRE_F64 && y.abs() <= SAFE_WIRE_F64
        }
        ScriptValue::Vec3([x, y, z]) => {
            x.is_finite()
                && y.is_finite()
                && z.is_finite()
                && x.abs() <= SAFE_WIRE_F64
                && y.abs() <= SAFE_WIRE_F64
                && z.abs() <= SAFE_WIRE_F64
        }
    }
}

fn script_component_live_eligible(component: &ScriptComponent) -> bool {
    let ScriptComponent {
        enabled: _,
        source: _,
        fuel_limit: _,
        params,
    } = component;
    params.values().all(script_value_live_eligible)
}

fn script_state_live_eligible(state: &ScriptState) -> bool {
    const SAFE_U64: u64 = super::MAX_SAFE_INT as u64;
    state.rng.is_none()
        && state.spawn_seq <= SAFE_U64
        && state
            .entity_vars
            .values()
            .all(|vars| vars.values().all(script_value_live_eligible))
        && state.globals.values().all(script_value_live_eligible)
        && state
            .last_events
            .iter()
            .all(|e| e.tick <= SAFE_U64 && script_value_live_eligible(&e.value))
        && state.last_cues.iter().all(|c| c.tick <= SAFE_U64)
        && state.last_errors.iter().all(|e| e.tick <= SAFE_U64)
}

/// Validate the checkpointed [`ScriptState`] world resource against bounded capacities
/// and deterministic wire value invariants.
pub fn validate_script_state(state: &ScriptState) -> Result<(), String> {
    if state.entity_vars.len() > MAX_SCRIPT_ENTITIES_WITH_VARS {
        return Err(format!(
            "ScriptState entity_vars exceeds maximum of {MAX_SCRIPT_ENTITIES_WITH_VARS} entities"
        ));
    }
    for (entity_id, vars) in &state.entity_vars {
        if !engine_model::is_canonical_uuid(entity_id) {
            return Err(format!(
                "ScriptState entity_vars key '{entity_id}' is not a canonical UUID"
            ));
        }
        if vars.len() > MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "ScriptState entity_vars for '{entity_id}' exceeds maximum of {MAX_SCRIPT_ENTITY_VARS} variables"
            ));
        }
        for (name, value) in vars {
            if !is_valid_script_name(name) {
                return Err(format!(
                    "ScriptState entity var '{name}' on '{entity_id}' has invalid name"
                ));
            }
            validate_script_value(value)
                .map_err(|err| format!("ScriptState entity var '{entity_id}.{name}': {err}"))?;
        }
    }
    if state.globals.len() > MAX_SCRIPT_GLOBALS {
        return Err(format!(
            "ScriptState globals exceeds maximum of {MAX_SCRIPT_GLOBALS} entries"
        ));
    }
    for (name, value) in &state.globals {
        if !super::is_valid_global_key(name) {
            return Err(format!("ScriptState global '{name}' has invalid name"));
        }
        validate_script_value(value)
            .map_err(|err| format!("ScriptState global '{name}': {err}"))?;
    }
    if state.signals.len() > MAX_SCRIPT_SIGNALS {
        return Err(format!(
            "ScriptState signals exceeds maximum of {MAX_SCRIPT_SIGNALS} entries"
        ));
    }
    for signal in &state.signals {
        if !is_valid_script_name(signal) {
            return Err("ScriptState signals contains an invalid signal name".into());
        }
    }
    if state.next_tick_signals.len() > MAX_SCRIPT_SIGNALS {
        return Err(format!(
            "ScriptState next_tick_signals exceeds maximum of {MAX_SCRIPT_SIGNALS} entries"
        ));
    }
    for signal in &state.next_tick_signals {
        if !is_valid_script_name(signal) {
            return Err("ScriptState next_tick_signals contains an invalid signal name".into());
        }
    }
    if state.last_fuel_used.len() > MAX_SCRIPT_ENTITIES {
        return Err(format!(
            "ScriptState last_fuel_used exceeds maximum of {MAX_SCRIPT_ENTITIES} entries"
        ));
    }
    for (entity_id, fuel) in &state.last_fuel_used {
        if !engine_model::is_canonical_uuid(entity_id) {
            return Err(format!(
                "ScriptState last_fuel_used key '{entity_id}' is not a canonical UUID"
            ));
        }
        if *fuel > MAX_SCRIPT_FUEL {
            return Err(format!(
                "ScriptState last_fuel_used for '{entity_id}' exceeds {MAX_SCRIPT_FUEL}"
            ));
        }
    }
    if state.last_events.len() > MAX_SCRIPT_EVENTS {
        return Err(format!(
            "ScriptState last_events exceeds maximum of {MAX_SCRIPT_EVENTS} entries"
        ));
    }
    for event in &state.last_events {
        if !engine_model::is_canonical_uuid(&event.entity_id) || !is_valid_script_name(&event.name)
        {
            return Err(
                "ScriptState last_events contains an invalid entity_id or event name".into(),
            );
        }
        validate_script_value(&event.value)?;
    }
    if state.last_cues.len() > MAX_SCRIPT_CUES {
        return Err(format!(
            "ScriptState last_cues exceeds maximum of {MAX_SCRIPT_CUES} entries"
        ));
    }
    for req in &state.last_cues {
        if !engine_model::is_canonical_uuid(&req.entity_id) || !is_valid_script_name(&req.cue) {
            return Err("ScriptState last_cues contains an invalid entity_id or cue name".into());
        }
    }
    if state.last_errors.len() > MAX_SCRIPT_ERRORS {
        return Err(format!(
            "ScriptState last_errors exceeds maximum of {MAX_SCRIPT_ERRORS} entries"
        ));
    }
    for err in &state.last_errors {
        if !engine_model::is_canonical_uuid(&err.entity_id)
            || !is_valid_script_name(&err.code)
            || !is_valid_script_string(&err.message)
        {
            return Err("ScriptState last_errors contains an invalid error receipt".into());
        }
    }
    Ok(())
}

/// Queue a named signal for next-tick delivery to all scripts (`has_signal(name)`).
pub fn emit_script_signal(world: &mut EngineWorld, name: impl Into<String>) -> Result<(), String> {
    let name = name.into();
    if !is_valid_script_name(&name) {
        return Err("Invalid script signal name".into());
    }
    let state = world
        .resource_mut::<ScriptState>()
        .ok_or("ScriptState resource is not registered; install ScriptPlugin")?;
    if state.next_tick_signals.len() >= MAX_SCRIPT_SIGNALS {
        return Err(format!(
            "ScriptState next_tick_signals capacity ({MAX_SCRIPT_SIGNALS}) exceeded"
        ));
    }
    state.next_tick_signals.push(name);
    Ok(())
}

/// Set a shared global variable in [`ScriptState`].
pub fn set_script_global(
    world: &mut EngineWorld,
    name: impl Into<String>,
    value: ScriptValue,
) -> Result<(), String> {
    let name = name.into();
    if !is_valid_script_name(&name) {
        return Err("Invalid script global name".into());
    }
    let value = value.canonicalize();
    validate_script_value(&value)?;
    let state = world
        .resource_mut::<ScriptState>()
        .ok_or("ScriptState resource is not registered; install ScriptPlugin")?;
    if !state.globals.contains_key(&name) && state.globals.len() >= MAX_SCRIPT_GLOBALS {
        return Err(format!(
            "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
        ));
    }
    state.globals.insert(name, value);
    Ok(())
}

fn script_component_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "description": "Fuel-bounded, deterministic hot-reloadable entity script evaluated in ascending entity UUID order.",
        "required": ["source"],
        "additionalProperties": false,
        "properties": {
            "enabled": { "type": "boolean", "default": true },
            "source": { "type": "string", "maxLength": MAX_SCRIPT_SOURCE_BYTES },
            "fuel_limit": {
                "type": "integer",
                "minimum": MIN_SCRIPT_FUEL,
                "maximum": MAX_SCRIPT_FUEL,
                "default": DEFAULT_SCRIPT_FUEL
            },
            "params": {
                "type": "object",
                "maxProperties": MAX_SCRIPT_PARAMS,
                "default": {},
                "description": "Typed parameter overrides (null | bool | int | float | string | vec2 | vec3)"
            }
        }
    })
}

/// Registers `engine.script@1` and `engine.script_state@1` schemas and syntax validators
/// without installing the runtime tick system.
pub struct ScriptTypesPlugin;

impl Plugin for ScriptTypesPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        if !b.catalog()["components"]
            .as_object()
            .is_some_and(|c| c.contains_key(ACTIVATION))
        {
            b.add_plugin(ActivationPlugin)?;
        }
        b.register_component::<ScriptComponent>(
            SCRIPT,
            script_component_schema(),
            validate_script_component,
        )?;
        b.enable_runtime_component_validation::<ScriptComponent>(
            SCRIPT,
            script_component_live_eligible,
        )?;
        b.enable_runtime_component_hash::<ScriptComponent>(SCRIPT)?;
        b.register_resource(SCRIPT_STATE, ScriptState::default(), validate_script_state)?;
        b.enable_runtime_resource_hash::<ScriptState>(SCRIPT_STATE, script_state_live_eligible)?;
        Ok(())
    }
}

/// Opt-in zero-dependency, fuel-bounded deterministic scripting VM plugin (`engine.script@1`).
///
/// Installs [`ScriptTypesPlugin`] plus the fixed-tick `features.script_vm` system and
/// restore validator without altering `FeaturesPlugin`'s default catalog hash.
pub struct ScriptPlugin;

impl Plugin for ScriptPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        b.add_plugin(ScriptTypesPlugin)?;
        b.add_system(
            SystemDescriptor::new("features.script_vm")
                .reads(SCRIPT)
                .reads(ACTIVATION)
                .writes(SCRIPT_STATE)
                .writes(engine_model::TRANSFORM),
            step_scripts,
        )?;
        b.add_restore_validator(validate_scripts_world);
        Ok(())
    }
}

fn validate_scripts_world(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<ScriptComponent>() {
        let mut count = 0usize;
        let mut uncached: Vec<(&str, &str)> = Vec::new();
        let _ = TL_SCRIPT_CACHE.try_with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.sync_generation();
            for (handle, script) in world.iter_handles::<ScriptComponent>() {
                count += 1;
                if count > MAX_SCRIPT_ENTITIES {
                    return;
                }
                if tl.has_valid_handle_source(handle, &script.source) {
                    continue;
                }
                let id = world.entity_id(handle).unwrap_or("");
                if !tl.cache.has_valid_cached_source(id, &script.source)
                    && !tl.cache.is_known_valid_source(&script.source)
                {
                    uncached.push((id, script.source.as_str()));
                }
            }
        });
        if count > MAX_SCRIPT_ENTITIES {
            return Err(format!(
                "Scene exceeds maximum of {MAX_SCRIPT_ENTITIES} entities with {SCRIPT}"
            ));
        }
        for (_, script) in world.iter_handles::<ScriptComponent>() {
            validate_script_component_metadata(script)?;
        }
        if !uncached.is_empty() {
            let cache = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
            for (id, source) in uncached {
                if !cache.has_valid_cached_source(id, source)
                    && !cache.is_known_valid_source(source)
                {
                    parse_program(source).map_err(|err| err.to_string())?;
                }
            }
        }
    }
    if let Some(state) = world.resource::<ScriptState>() {
        validate_script_state(state)?;
    }
    Ok(())
}

/// Sentinel indicating a string literal could not be interned into a dense `u16` VarId.
const INVALID_VAR_ID: u16 = u16::MAX;
const MAX_INTERNED_VARS: usize = 4_096;

/// Thread-local variable/global/cooldown name interner mapping strings to compact `u16` IDs.
#[derive(Default)]
struct VarInterner {
    names: Vec<Arc<str>>,
    valid_names: Vec<bool>,
    valid_global_keys: Vec<bool>,
    is_cd_prefix: Vec<bool>,
    lookup: HashMap<Arc<str>, u16>,
    epoch: u64,
}

impl VarInterner {
    #[inline]
    fn get(&self, name: &str) -> Option<u16> {
        self.lookup.get(name).copied()
    }

    fn intern(&mut self, name: &str) -> u16 {
        if let Some(&id) = self.lookup.get(name) {
            return id;
        }
        if self.names.len() >= (INVALID_VAR_ID as usize) {
            return INVALID_VAR_ID;
        }
        let id = self.names.len() as u16;
        let arc: Arc<str> = Arc::from(name);
        self.names.push(Arc::clone(&arc));
        self.valid_names.push(is_valid_script_name(name));
        self.valid_global_keys
            .push(super::is_valid_global_key(name));
        self.is_cd_prefix.push(name.starts_with("__cd:"));
        self.lookup.insert(arc, id);
        id
    }

    fn intern_program_strings(&mut self, strings: &[Box<str>]) -> Arc<[u16]> {
        let mut ids = Vec::with_capacity(strings.len());
        for s in strings {
            ids.push(self.intern(s));
        }
        Arc::from(ids)
    }

    fn maybe_reset_if_oversized(&mut self) {
        if self.names.len() > MAX_INTERNED_VARS {
            self.names.clear();
            self.valid_names.clear();
            self.valid_global_keys.clear();
            self.is_cd_prefix.clear();
            self.lookup.clear();
            self.epoch = self.epoch.wrapping_add(1);
        }
    }
}

/// Compact `Copy` scalar slot backing [`DenseGlobalsStore`] and [`DenseEntityVarsStore`].
///
/// String payloads live in a parallel pooled `Vec<String>` whose heap buffers are retained
/// across ticks so loading, reading, updating, and flushing string variables does zero heap
/// allocations in steady state.
#[derive(Clone, Copy, Debug, Default)]
enum DenseVal {
    #[default]
    Empty,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Vec2([f64; 2]),
    Vec3([f64; 3]),
    Str,
}

impl DenseVal {
    #[inline]
    fn is_empty(self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn bit_eq_scalar(self, other: Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Vec2([ax, ay]), Self::Vec2([bx, by])) => {
                ax.to_bits() == bx.to_bits() && ay.to_bits() == by.to_bits()
            }
            (Self::Vec3([ax, ay, az]), Self::Vec3([bx, by, bz])) => {
                ax.to_bits() == bx.to_bits()
                    && ay.to_bits() == by.to_bits()
                    && az.to_bits() == bz.to_bits()
            }
            _ => false,
        }
    }

    #[inline]
    fn to_script(self, str_buf: &str) -> ScriptValue {
        match self {
            Self::Empty | Self::Null => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(b),
            Self::Int(i) => ScriptValue::Int(i),
            Self::Float(f) => ScriptValue::Float(f),
            Self::Vec2(v) => ScriptValue::Vec2(v),
            Self::Vec3(v) => ScriptValue::Vec3(v),
            Self::Str => ScriptValue::Str(str_buf.to_owned()),
        }
    }

    #[inline]
    fn read_into(self, str_buf: &str, out_str: &mut String) -> Option<HostValueTag> {
        match self {
            Self::Empty => None,
            Self::Null => Some(HostValueTag::Null),
            Self::Bool(b) => Some(HostValueTag::Bool(b)),
            Self::Int(i) => Some(HostValueTag::Int(i)),
            Self::Float(f) => Some(HostValueTag::Float(f)),
            Self::Vec2(v) => Some(HostValueTag::Vec2(v)),
            Self::Vec3(v) => Some(HostValueTag::Vec3(v)),
            Self::Str => {
                out_str.push_str(str_buf);
                Some(HostValueTag::StrInBuf)
            }
        }
    }

    #[inline]
    fn write_to_script_slot(self, str_buf: &str, slot: &mut ScriptValue) {
        match self {
            Self::Str => {
                if let ScriptValue::Str(dst) = slot {
                    dst.clear();
                    dst.push_str(str_buf);
                } else {
                    *slot = ScriptValue::Str(str_buf.to_owned());
                }
            }
            other => *slot = other.to_script(str_buf),
        }
    }

    #[inline]
    fn load_from_script(val: &ScriptValue, str_buf: &mut String) -> Self {
        match val {
            ScriptValue::Null => Self::Null,
            ScriptValue::Bool(b) => Self::Bool(*b),
            ScriptValue::Int(i) => Self::Int(*i),
            ScriptValue::Float(f) => Self::Float(*f),
            ScriptValue::Vec2(v) => Self::Vec2(*v),
            ScriptValue::Vec3(v) => Self::Vec3(*v),
            ScriptValue::Str(s) => {
                str_buf.clear();
                str_buf.push_str(s);
                Self::Str
            }
        }
    }
}

/// Per-tick dense shadow of `ScriptState::globals` + handle-keyed cooldown table.
///
/// Populated once per tick before scripted entities run and flushed back in-place at the
/// end of the tick so `ScriptState` serialization & `state_hash()` remain 100% bit-identical.
#[derive(Default)]
struct DenseGlobalsStore {
    /// Non-cooldown globals indexed by `VarId(u16)`.
    slots: Vec<DenseVal>,
    /// Pooled string backing buffers parallel to `slots` (never dropped across ticks).
    str_bufs: Vec<String>,
    loaded_ids: Vec<u16>,
    dirty_ids: Vec<u16>,
    dirty_flags: Vec<bool>,
    /// Live-entity cooldowns indexed by `EntityHandle::index()` -> `Vec<(cd_var_id, last_tick)>`.
    cooldowns_by_handle: Vec<Vec<(u16, i64)>>,
    cooldown_handles_used: Vec<usize>,
    dirty_cooldowns: Vec<(EntityHandle, u16, i64)>,
    /// Exact key count matching `ScriptState::globals.len()` for capacity enforcement.
    total_count: usize,
    cd_key_buf: String,
}

impl DenseGlobalsStore {
    fn ensure_var_capacity(&mut self, len: usize) {
        if self.slots.len() < len {
            self.slots.resize(len, DenseVal::Empty);
        }
        if self.str_bufs.len() < len {
            self.str_bufs.resize_with(len, String::new);
        }
        if self.dirty_flags.len() < len {
            self.dirty_flags.resize(len, false);
        }
    }

    fn load_from_state(
        &mut self,
        world: &EngineWorld,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) {
        self.total_count = state.globals.len();
        if state.globals.is_empty() {
            return;
        }
        let mut last_cd: Option<(&str, u16)> = None;
        for (key, val) in &state.globals {
            if let Some(rest) = key.strip_prefix("__cd:")
                && let Some((uuid, cd_name)) = rest.split_once(':')
                && let Some(handle) = world.entity_handle(uuid)
                && let ScriptValue::Int(last) = *val
                && last >= 0
            {
                let cd_id = if let Some((cached_name, cached_id)) = last_cd
                    && cached_name == cd_name
                {
                    cached_id
                } else {
                    let id = interner.intern(cd_name);
                    last_cd = Some((cd_name, id));
                    id
                };
                if cd_id != INVALID_VAR_ID {
                    let h_idx = handle.index();
                    if self.cooldowns_by_handle.len() <= h_idx {
                        self.cooldowns_by_handle.resize_with(h_idx + 1, Vec::new);
                    }
                    let list = &mut self.cooldowns_by_handle[h_idx];
                    if list.is_empty() {
                        self.cooldown_handles_used.push(h_idx);
                    }
                    list.push((cd_id, last));
                    continue;
                }
            }
            let var_id = interner.intern(key);
            if var_id != INVALID_VAR_ID {
                self.ensure_var_capacity(var_id as usize + 1);
                let idx = var_id as usize;
                if self.slots[idx].is_empty() {
                    self.loaded_ids.push(var_id);
                }
                self.slots[idx] = DenseVal::load_from_script(val, &mut self.str_bufs[idx]);
            }
        }
    }

    #[inline]
    fn get_by_id(&self, var_id: u16) -> Option<ScriptValue> {
        let idx = var_id as usize;
        let slot = *self.slots.get(idx)?;
        if slot.is_empty() {
            None
        } else {
            Some(slot.to_script(self.str_bufs[idx].as_str()))
        }
    }

    #[inline]
    fn read_by_id_into(&self, var_id: u16, out_str: &mut String) -> Option<HostValueTag> {
        let idx = var_id as usize;
        let slot = *self.slots.get(idx)?;
        slot.read_into(self.str_bufs[idx].as_str(), out_str)
    }

    fn set_by_id(
        &mut self,
        var_id: u16,
        value: ScriptValue,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_global_keys[idx] {
            return Err(format!(
                "Invalid global variable name '{}'",
                interner.names[idx]
            ));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        self.ensure_var_capacity(idx + 1);
        let was_empty = self.slots[idx].is_empty();
        if was_empty {
            if self.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.total_count += 1;
            self.loaded_ids.push(var_id);
        } else {
            match &value {
                ScriptValue::Str(s) => {
                    if matches!(self.slots[idx], DenseVal::Str) && self.str_bufs[idx] == *s {
                        return Ok(());
                    }
                }
                other => {
                    let next = match *other {
                        ScriptValue::Null => DenseVal::Null,
                        ScriptValue::Bool(b) => DenseVal::Bool(b),
                        ScriptValue::Int(i) => DenseVal::Int(i),
                        ScriptValue::Float(f) => DenseVal::Float(f),
                        ScriptValue::Vec2(v) => DenseVal::Vec2(v),
                        ScriptValue::Vec3(v) => DenseVal::Vec3(v),
                        ScriptValue::Str(_) => unreachable!(),
                    };
                    if self.slots[idx].bit_eq_scalar(next) {
                        return Ok(());
                    }
                }
            }
        }
        self.slots[idx] = DenseVal::load_from_script(&value, &mut self.str_bufs[idx]);
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    fn set_str_by_id(
        &mut self,
        var_id: u16,
        val: &str,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_global_keys[idx] {
            return Err(format!(
                "Invalid global variable name '{}'",
                interner.names[idx]
            ));
        }
        if !is_valid_script_string(val) {
            return Err(format!(
                "Script string must be at most {MAX_SCRIPT_STRING_BYTES} printable bytes"
            ));
        }
        self.ensure_var_capacity(idx + 1);
        if self.slots[idx].is_empty() {
            if self.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.total_count += 1;
            self.loaded_ids.push(var_id);
        } else if matches!(self.slots[idx], DenseVal::Str) && self.str_bufs[idx] == val {
            return Ok(());
        }
        self.str_bufs[idx].clear();
        self.str_bufs[idx].push_str(val);
        self.slots[idx] = DenseVal::Str;
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    fn cooldown_ready(
        &mut self,
        handle: EntityHandle,
        cd_id: u16,
        current_tick: u64,
        interval: u64,
    ) -> Result<bool, String> {
        let h_idx = handle.index();
        if let Some(list) = self.cooldowns_by_handle.get_mut(h_idx)
            && let Some(entry) = list.iter_mut().find(|(id, _)| *id == cd_id)
        {
            if current_tick.saturating_sub(entry.1 as u64) >= interval {
                let next = current_tick as i64;
                entry.1 = next;
                self.dirty_cooldowns.push((handle, cd_id, next));
                return Ok(true);
            }
            return Ok(false);
        }
        // First time this entity triggers this cooldown -> inserts a new global key.
        if self.total_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.total_count += 1;
        if self.cooldowns_by_handle.len() <= h_idx {
            self.cooldowns_by_handle.resize_with(h_idx + 1, Vec::new);
        }
        let list = &mut self.cooldowns_by_handle[h_idx];
        if list.is_empty() {
            self.cooldown_handles_used.push(h_idx);
        }
        let next = current_tick as i64;
        list.push((cd_id, next));
        self.dirty_cooldowns.push((handle, cd_id, next));
        Ok(true)
    }

    fn flush_cooldowns_for_handle(
        &mut self,
        target: EntityHandle,
        uuid: &str,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        use std::fmt::Write as _;
        let mut write_idx = 0usize;
        for read_idx in 0..self.dirty_cooldowns.len() {
            let entry = self.dirty_cooldowns[read_idx];
            if entry.0 == target {
                let cd_name = interner.names[entry.1 as usize].as_ref();
                self.cd_key_buf.clear();
                let _ = write!(&mut self.cd_key_buf, "__cd:{uuid}:{cd_name}");
                let val = ScriptValue::Int(entry.2);
                if let Some(slot) = state.globals.get_mut(self.cd_key_buf.as_str()) {
                    *slot = val;
                } else {
                    state.globals.insert(self.cd_key_buf.clone(), val);
                }
            } else {
                self.dirty_cooldowns[write_idx] = entry;
                write_idx += 1;
            }
        }
        self.dirty_cooldowns.truncate(write_idx);
        if let Some(list) = self.cooldowns_by_handle.get_mut(target.index()) {
            list.clear();
        }
    }

    fn flush_and_clear(
        &mut self,
        world: &EngineWorld,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        use std::fmt::Write as _;
        for &var_id in &self.dirty_ids {
            let idx = var_id as usize;
            self.dirty_flags[idx] = false;
            let val = self.slots[idx];
            if !val.is_empty() {
                let name = interner.names[idx].as_ref();
                let str_buf = self.str_bufs[idx].as_str();
                if let Some(slot) = state.globals.get_mut(name) {
                    val.write_to_script_slot(str_buf, slot);
                } else {
                    state
                        .globals
                        .insert(name.to_owned(), val.to_script(str_buf));
                }
            }
        }
        self.dirty_ids.clear();

        for &(handle, cd_id, last_tick) in &self.dirty_cooldowns {
            if let Some(uuid) = world.entity_id(handle) {
                let cd_name = interner.names[cd_id as usize].as_ref();
                self.cd_key_buf.clear();
                let _ = write!(&mut self.cd_key_buf, "__cd:{uuid}:{cd_name}");
                let val = ScriptValue::Int(last_tick);
                if let Some(slot) = state.globals.get_mut(self.cd_key_buf.as_str()) {
                    *slot = val;
                } else {
                    state.globals.insert(self.cd_key_buf.clone(), val);
                }
            }
        }
        self.dirty_cooldowns.clear();

        for &var_id in &self.loaded_ids {
            self.slots[var_id as usize] = DenseVal::Empty;
        }
        self.loaded_ids.clear();

        for &h_idx in &self.cooldown_handles_used {
            self.cooldowns_by_handle[h_idx].clear();
        }
        self.cooldown_handles_used.clear();
        self.total_count = 0;
    }

    fn cap(&mut self) {
        if self.cooldowns_by_handle.len() > 2_048 {
            self.cooldowns_by_handle.truncate(2_048);
            self.cooldowns_by_handle.shrink_to_fit();
        }
        if self.cd_key_buf.capacity() > 160 {
            self.cd_key_buf.clear();
            self.cd_key_buf.shrink_to_fit();
        }
        for s in &mut self.str_bufs {
            if s.capacity() > MAX_SCRIPT_STRING_BYTES {
                s.clear();
                s.shrink_to_fit();
            }
        }
    }
}

/// Per-entity dense `entity_vars` scratch indexed by `VarId(u16)`.
/// Lazily loaded once per entity on first `get_var`/`set_var` and flushed in-place on exit.
#[derive(Default)]
struct DenseEntityVarsStore {
    loaded: bool,
    existed_in_state: bool,
    var_count: usize,
    slots: Vec<DenseVal>,
    str_bufs: Vec<String>,
    loaded_ids: Vec<u16>,
    dirty_ids: Vec<u16>,
    dirty_flags: Vec<bool>,
}

impl DenseEntityVarsStore {
    fn ensure_capacity(&mut self, len: usize) {
        if self.slots.len() < len {
            self.slots.resize(len, DenseVal::Empty);
        }
        if self.str_bufs.len() < len {
            self.str_bufs.resize_with(len, String::new);
        }
        if self.dirty_flags.len() < len {
            self.dirty_flags.resize(len, false);
        }
    }

    #[inline]
    fn ensure_loaded(&mut self, entity_id: &str, state: &ScriptState, interner: &mut VarInterner) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Some(map) = state.entity_vars.get(entity_id) {
            self.existed_in_state = true;
            self.var_count = map.len();
            for (k, v) in map {
                let id = interner.intern(k);
                if id != INVALID_VAR_ID {
                    self.ensure_capacity(id as usize + 1);
                    let idx = id as usize;
                    if self.slots[idx].is_empty() {
                        self.loaded_ids.push(id);
                    }
                    self.slots[idx] = DenseVal::load_from_script(v, &mut self.str_bufs[idx]);
                }
            }
        } else {
            self.existed_in_state = false;
            self.var_count = 0;
        }
    }

    #[inline]
    fn get_by_id(&self, var_id: u16) -> Option<ScriptValue> {
        let idx = var_id as usize;
        let slot = *self.slots.get(idx)?;
        if slot.is_empty() {
            None
        } else {
            Some(slot.to_script(self.str_bufs[idx].as_str()))
        }
    }

    #[inline]
    fn read_by_id_into(&self, var_id: u16, out_str: &mut String) -> Option<HostValueTag> {
        let idx = var_id as usize;
        let slot = *self.slots.get(idx)?;
        slot.read_into(self.str_bufs[idx].as_str(), out_str)
    }

    fn set_by_id(
        &mut self,
        entity_id: &str,
        var_id: u16,
        value: ScriptValue,
        entities_with_vars_len: usize,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        self.ensure_capacity(idx + 1);
        if self.slots[idx].is_empty() {
            if !self.existed_in_state
                && self.var_count == 0
                && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
            {
                return Err(format!(
                    "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
                ));
            }
            if self.var_count >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
                ));
            }
            self.var_count += 1;
            self.loaded_ids.push(var_id);
        } else {
            match &value {
                ScriptValue::Str(s) => {
                    if matches!(self.slots[idx], DenseVal::Str) && self.str_bufs[idx] == *s {
                        return Ok(());
                    }
                }
                other => {
                    let next = match *other {
                        ScriptValue::Null => DenseVal::Null,
                        ScriptValue::Bool(b) => DenseVal::Bool(b),
                        ScriptValue::Int(i) => DenseVal::Int(i),
                        ScriptValue::Float(f) => DenseVal::Float(f),
                        ScriptValue::Vec2(v) => DenseVal::Vec2(v),
                        ScriptValue::Vec3(v) => DenseVal::Vec3(v),
                        ScriptValue::Str(_) => unreachable!(),
                    };
                    if self.slots[idx].bit_eq_scalar(next) {
                        return Ok(());
                    }
                }
            }
        }
        self.slots[idx] = DenseVal::load_from_script(&value, &mut self.str_bufs[idx]);
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    fn set_str_by_id(
        &mut self,
        entity_id: &str,
        var_id: u16,
        val: &str,
        entities_with_vars_len: usize,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        if !is_valid_script_string(val) {
            return Err(format!(
                "Script string must be at most {MAX_SCRIPT_STRING_BYTES} printable bytes"
            ));
        }
        self.ensure_capacity(idx + 1);
        if self.slots[idx].is_empty() {
            if !self.existed_in_state
                && self.var_count == 0
                && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
            {
                return Err(format!(
                    "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
                ));
            }
            if self.var_count >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
                ));
            }
            self.var_count += 1;
            self.loaded_ids.push(var_id);
        } else if matches!(self.slots[idx], DenseVal::Str) && self.str_bufs[idx] == val {
            return Ok(());
        }
        self.str_bufs[idx].clear();
        self.str_bufs[idx].push_str(val);
        self.slots[idx] = DenseVal::Str;
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    fn flush_and_clear(
        &mut self,
        entity_id: &str,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        if !self.loaded {
            return;
        }
        if !self.dirty_ids.is_empty() {
            if let Some(vars) = state.entity_vars.get_mut(entity_id) {
                for &var_id in &self.dirty_ids {
                    let idx = var_id as usize;
                    self.dirty_flags[idx] = false;
                    let val = self.slots[idx];
                    if !val.is_empty() {
                        let name = interner.names[idx].as_ref();
                        let str_buf = self.str_bufs[idx].as_str();
                        if let Some(slot) = vars.get_mut(name) {
                            val.write_to_script_slot(str_buf, slot);
                        } else {
                            vars.insert(name.to_owned(), val.to_script(str_buf));
                        }
                    }
                }
            } else {
                let mut vars = BTreeMap::new();
                for &var_id in &self.dirty_ids {
                    let idx = var_id as usize;
                    self.dirty_flags[idx] = false;
                    let val = self.slots[idx];
                    if !val.is_empty() {
                        let name = interner.names[idx].as_ref();
                        let str_buf = self.str_bufs[idx].as_str();
                        vars.insert(name.to_owned(), val.to_script(str_buf));
                    }
                }
                state.entity_vars.insert(entity_id.to_owned(), vars);
            }
            self.dirty_ids.clear();
        }
        for &var_id in &self.loaded_ids {
            self.slots[var_id as usize] = DenseVal::Empty;
        }
        self.loaded_ids.clear();
        self.loaded = false;
        self.existed_in_state = false;
        self.var_count = 0;
    }

    fn cap(&mut self) {
        for s in &mut self.str_bufs {
            if s.capacity() > MAX_SCRIPT_STRING_BYTES {
                s.clear();
                s.shrink_to_fit();
            }
        }
    }
}

/// Pooled per-tick label->handle lookup cache that retains `String` key buffers across ticks.
#[derive(Default)]
struct PooledLabelCache {
    entries: Vec<(String, Option<EntityHandle>)>,
    len: usize,
}

impl PooledLabelCache {
    #[inline]
    fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    fn get(&self, label: &str) -> Option<Option<EntityHandle>> {
        self.entries[..self.len]
            .iter()
            .find(|(k, _)| k.as_str() == label)
            .map(|(_, h)| *h)
    }

    fn insert(&mut self, label: &str, handle: Option<EntityHandle>) {
        if self.len >= 64 {
            return;
        }
        if self.len < self.entries.len() {
            let slot = &mut self.entries[self.len];
            slot.0.clear();
            slot.0.push_str(label);
            slot.1 = handle;
        } else {
            self.entries.push((label.to_owned(), handle));
        }
        self.len += 1;
    }

    fn cap(&mut self) {
        self.len = 0;
        if self.entries.len() > 64 {
            self.entries.truncate(64);
            self.entries.shrink_to_fit();
        }
        for (k, _) in &mut self.entries {
            if k.capacity() > 128 {
                k.clear();
                k.shrink_to_fit();
            }
        }
    }
}

struct WorldScriptHost<'a> {
    world: &'a mut EngineWorld,
    tick: &'a TickContext,
    entity_handle: EntityHandle,
    entity_id: &'a str,
    lit_var_ids: &'a [u16],
    active_signals: &'a [String],
    label_cache: &'a RefCell<PooledLabelCache>,
    radius_matches: &'a RefCell<Vec<(f64, EntityHandle)>>,
    event_buf: &'a mut String,
    state: &'a mut ScriptState,
    interner: &'a mut VarInterner,
    dense_globals: &'a mut DenseGlobalsStore,
    dense_entity_vars: &'a mut DenseEntityVarsStore,
    has_activation: bool,
    despawn_requested: bool,
}

fn deterministic_spawn_uuid(seed: u64, seq: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"kiln-script-spawn-v1");
    hasher.update(seed.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set RFC 4122 v4 version and variant bits so `is_canonical_uuid` always passes.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

fn normalize_primitive_kind(kind: &str) -> Result<&'static str, String> {
    match kind {
        "box" | "cube" => Ok("box"),
        "sphere" => Ok("sphere"),
        "capsule" => Ok("capsule"),
        "cylinder" => Ok("cylinder"),
        "ring" => Ok("ring"),
        other => Err(format!(
            "Unsupported primitive kind '{other}'; expected box, sphere, capsule, cylinder, or ring"
        )),
    }
}

impl WorldScriptHost<'_> {
    #[inline]
    fn is_entity_active_fast(&self, id: &str) -> bool {
        !self.has_activation || self.world.is_entity_active(id)
    }

    #[inline]
    fn is_handle_active_fast(&self, handle: EntityHandle) -> bool {
        if !self.has_activation {
            return true;
        }
        if self
            .world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| !a.enabled)
        {
            return false;
        }
        if self.world.parent_by_handle(handle).is_none() {
            return true;
        }
        self.world
            .entity_id(handle)
            .is_some_and(|id| self.world.is_entity_active(id))
    }

    #[inline]
    fn find_nearest_entity_handle(
        &self,
        name_prefix: &str,
        max_radius: f64,
    ) -> Option<EntityHandle> {
        let [ox, oy, oz] = self.get_pos();
        let mut best: Option<(f64, EntityHandle)> = None;
        for (handle, t) in self.world.iter_handles::<Transform>() {
            if handle == self.entity_handle {
                continue;
            }
            let dx = f64::from(t.translation[0]) - ox;
            if dx.abs() > max_radius {
                continue;
            }
            let dy = f64::from(t.translation[1]) - oy;
            if dy.abs() > max_radius {
                continue;
            }
            let dz = f64::from(t.translation[2]) - oz;
            if dz.abs() > max_radius {
                continue;
            }
            if !name_prefix.is_empty() {
                let label_match = self
                    .world
                    .label_by_handle(handle)
                    .is_some_and(|label| label.starts_with(name_prefix));
                if !label_match
                    && !self
                        .world
                        .entity_id(handle)
                        .is_some_and(|id| id.starts_with(name_prefix))
                {
                    continue;
                }
            }
            if !self.is_handle_active_fast(handle) {
                continue;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || dist > max_radius {
                continue;
            }
            // Ascending UUID iteration order guarantees deterministic lexicographic tie-breaking.
            let is_closer = match best {
                None => true,
                Some((best_dist, _)) => dist < best_dist,
            };
            if is_closer {
                best = Some((dist, handle));
            }
        }
        best.map(|(_, h)| h)
    }

    #[inline]
    fn find_entity_by_label_handle(&self, label: &str) -> Option<EntityHandle> {
        if label.is_empty() {
            return None;
        }
        let mut cache = self.label_cache.borrow_mut();
        if let Some(cached_handle) = cache.get(label) {
            return cached_handle.filter(|&h| self.world.contains_handle(h));
        }
        let found = self
            .world
            .handles()
            .iter()
            .copied()
            .find(|&h| self.world.label_by_handle(h) == Some(label));
        cache.insert(label, found);
        found
    }

    fn find_nearest_with_component_handle(
        &self,
        kind: &str,
        max_dist: Option<f64>,
    ) -> Option<EntityHandle> {
        if kind.is_empty() {
            return None;
        }
        if let Some(limit) = max_dist
            && (!limit.is_finite() || limit < 0.0)
        {
            return None;
        }
        let [ox, oy, oz] = self.get_pos();
        let mut best: Option<(f64, EntityHandle)> = None;
        for (handle, t) in self.world.iter_handles::<Transform>() {
            if handle == self.entity_handle {
                continue;
            }
            let dx = f64::from(t.translation[0]) - ox;
            let dy = f64::from(t.translation[1]) - oy;
            let dz = f64::from(t.translation[2]) - oz;
            if let Some(limit) = max_dist
                && (dx.abs() > limit || dy.abs() > limit || dz.abs() > limit)
            {
                continue;
            }
            let Some(id) = self.world.entity_id(handle) else {
                continue;
            };
            if !self.world.has_component_named(id, kind) || !self.is_handle_active_fast(handle) {
                continue;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || max_dist.is_some_and(|limit| dist > limit) {
                continue;
            }
            let is_closer = match best {
                None => true,
                Some((best_dist, _)) => dist < best_dist,
            };
            if is_closer {
                best = Some((dist, handle));
            }
        }
        best.map(|(_, h)| h)
    }

    fn find_entity_in_radius_handle(
        &self,
        center: [f64; 3],
        radius: f64,
        index: usize,
    ) -> Option<EntityHandle> {
        let mut matches = self.radius_matches.borrow_mut();
        matches.clear();
        for (handle, t) in self.world.iter_handles::<Transform>() {
            if handle == self.entity_handle {
                continue;
            }
            let dx = f64::from(t.translation[0]) - center[0];
            if dx.abs() > radius {
                continue;
            }
            let dy = f64::from(t.translation[1]) - center[1];
            if dy.abs() > radius {
                continue;
            }
            let dz = f64::from(t.translation[2]) - center[2];
            if dz.abs() > radius {
                continue;
            }
            if !self.is_handle_active_fast(handle) {
                continue;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius && self.world.entity_id(handle).is_some() {
                matches.push((dist, handle));
            }
        }
        matches.sort_by(|(da, ha), (db, hb)| {
            da.total_cmp(db).then_with(|| {
                self.world
                    .entity_id(*ha)
                    .unwrap_or("")
                    .cmp(self.world.entity_id(*hb).unwrap_or(""))
            })
        });
        matches.get(index).map(|(_, h)| *h)
    }

    #[inline]
    fn resolve_handle(&self, id: &str) -> Option<EntityHandle> {
        if id == self.entity_id {
            Some(self.entity_handle)
        } else {
            self.world.entity_handle(id)
        }
    }

    fn get_cd_global_fallback(&self, key: &str) -> Option<ScriptValue> {
        if let Some(rest) = key.strip_prefix("__cd:")
            && let Some((uuid, cd_name)) = rest.split_once(':')
            && let Some(handle) = self.world.entity_handle(uuid)
            && let Some(cd_id) = self.interner.get(cd_name)
            && let Some(list) = self.dense_globals.cooldowns_by_handle.get(handle.index())
            && let Some(&(_, last)) = list.iter().find(|(id, _)| *id == cd_id)
        {
            return Some(ScriptValue::Int(last));
        }
        self.state.globals.get(key).cloned()
    }
}

impl ScriptHost for WorldScriptHost<'_> {
    fn entity_id(&self) -> &str {
        self.entity_id
    }

    fn tick(&self) -> u64 {
        self.tick.tick
    }

    fn dt(&self) -> f64 {
        f64::from(self.tick.dt)
    }

    fn get_pos(&self) -> [f64; 3] {
        self.world
            .get_by_handle::<Transform>(self.entity_handle)
            .map(|t| {
                [
                    canonical_f64(f64::from(t.translation[0])),
                    canonical_f64(f64::from(t.translation[1])),
                    canonical_f64(f64::from(t.translation[2])),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0])
    }

    fn set_pos(&mut self, pos: [f64; 3]) -> Result<(), String> {
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "set_pos coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let next = [
            canonical_f32(pos[0] as f32),
            canonical_f32(pos[1] as f32),
            canonical_f32(pos[2] as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Transform>(self.entity_handle) {
            if existing.translation.map(f32::to_bits) == next.map(f32::to_bits) {
                return Ok(());
            }
        } else {
            return Err(format!(
                "set_pos requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        }
        if let Some(transform) = self
            .world
            .get_mut_by_handle::<Transform>(self.entity_handle)
        {
            transform.translation = next;
        }
        Ok(())
    }

    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String> {
        if !delta
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "translate delta must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let current = self
            .world
            .get_by_handle::<Transform>(self.entity_handle)
            .ok_or_else(|| {
                format!(
                    "translate requires {} on entity {}",
                    engine_model::TRANSFORM,
                    self.entity_id
                )
            })?
            .translation;
        let mut next = [0.0_f32; 3];
        for ((dst, cur), d) in next.iter_mut().zip(current).zip(delta) {
            let val = f64::from(cur) + d;
            if !val.is_finite() || val.abs() > MAX_SCRIPT_POSITION_ABS {
                return Err(format!(
                    "translate produced out-of-bounds transform (limit +/-{MAX_SCRIPT_POSITION_ABS})"
                ));
            }
            *dst = canonical_f32(val as f32);
        }
        if let Some(transform) = self
            .world
            .get_mut_by_handle::<Transform>(self.entity_handle)
        {
            transform.translation = next;
        }
        Ok(())
    }

    fn get_entity_pos(&self, id: &str) -> Option<[f64; 3]> {
        let handle = self.resolve_handle(id)?;
        self.world.get_by_handle::<Transform>(handle).map(|t| {
            [
                canonical_f64(f64::from(t.translation[0])),
                canonical_f64(f64::from(t.translation[1])),
                canonical_f64(f64::from(t.translation[2])),
            ]
        })
    }

    fn set_entity_pos(&mut self, id: &str, pos: [f64; 3]) -> Result<bool, String> {
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "set_entity_pos coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let Some(handle) = self.resolve_handle(id) else {
            return Ok(false);
        };
        let next = [
            canonical_f32(pos[0] as f32),
            canonical_f32(pos[1] as f32),
            canonical_f32(pos[2] as f32),
        ];
        let Some(existing) = self.world.get_by_handle::<Transform>(handle) else {
            return Ok(false);
        };
        if existing.translation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(true);
        }
        if let Some(transform) = self.world.get_mut_by_handle::<Transform>(handle) {
            transform.translation = next;
        }
        Ok(true)
    }

    fn find_nearest_entity(&self, name_prefix: &str, max_radius: f64) -> Option<String> {
        self.find_nearest_entity_handle(name_prefix, max_radius)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_nearest_entity(&self, name_prefix: &str, max_radius: f64, out: &mut String) -> bool {
        if let Some(id) = self
            .find_nearest_entity_handle(name_prefix, max_radius)
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn entity_count(&self) -> usize {
        self.world.iter_handles::<Transform>().count()
    }

    fn count_entities_in_radius(&self, center: [f64; 3], radius: f64) -> usize {
        let mut count = 0usize;
        for (handle, t) in self.world.iter_handles::<Transform>() {
            if handle == self.entity_handle {
                continue;
            }
            let dx = f64::from(t.translation[0]) - center[0];
            if dx.abs() > radius {
                continue;
            }
            let dy = f64::from(t.translation[1]) - center[1];
            if dy.abs() > radius {
                continue;
            }
            let dz = f64::from(t.translation[2]) - center[2];
            if dz.abs() > radius {
                continue;
            }
            if !self.is_handle_active_fast(handle) {
                continue;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius {
                count += 1;
            }
        }
        count
    }

    fn find_entity_in_radius(&self, center: [f64; 3], radius: f64, index: usize) -> Option<String> {
        self.find_entity_in_radius_handle(center, radius, index)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_entity_in_radius(
        &self,
        center: [f64; 3],
        radius: f64,
        index: usize,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self
            .find_entity_in_radius_handle(center, radius, index)
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn find_entity_by_label(&self, label: &str) -> Option<String> {
        self.find_entity_by_label_handle(label)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_entity_by_label(&self, label: &str, out: &mut String) -> bool {
        if let Some(id) = self
            .find_entity_by_label_handle(label)
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn get_label(&self, entity_id: &str) -> Option<String> {
        let handle = self.resolve_handle(entity_id)?;
        self.world
            .label_by_handle(handle)
            .filter(|label| !label.is_empty())
            .map(str::to_owned)
    }

    fn copy_label(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(label) = self
            .resolve_handle(entity_id)
            .and_then(|h| self.world.label_by_handle(h))
            .filter(|label| !label.is_empty())
        {
            out.push_str(label);
            true
        } else {
            false
        }
    }

    fn get_parent(&self, entity_id: &str) -> Option<String> {
        let handle = self.resolve_handle(entity_id)?;
        self.world.parent_by_handle(handle).map(str::to_owned)
    }

    fn copy_parent(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(parent) = self
            .resolve_handle(entity_id)
            .and_then(|h| self.world.parent_by_handle(h))
        {
            out.push_str(parent);
            true
        } else {
            false
        }
    }

    fn get_children_count(&self, entity_id: &str) -> usize {
        if self.resolve_handle(entity_id).is_none() {
            return 0;
        }
        self.world.children(entity_id).len()
    }

    fn has_component(&self, entity_id: &str, kind: &str) -> bool {
        if entity_id.is_empty() || kind.is_empty() {
            return false;
        }
        self.world.has_component_named(entity_id, kind)
    }

    fn count_entities_with_component(&self, kind: &str) -> usize {
        if kind.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for &handle in self.world.handles() {
            let Some(id) = self.world.entity_id(handle) else {
                continue;
            };
            if !self.is_entity_active_fast(id) {
                continue;
            }
            if self.world.has_component_named(id, kind) {
                count += 1;
            }
        }
        count
    }

    fn find_nearest_with_component(&self, kind: &str, max_dist: Option<f64>) -> Option<String> {
        self.find_nearest_with_component_handle(kind, max_dist)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_nearest_with_component(
        &self,
        kind: &str,
        max_dist: Option<f64>,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self
            .find_nearest_with_component_handle(kind, max_dist)
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn get_entity_rotation(&self, entity_id: &str) -> Option<f64> {
        let handle = self.resolve_handle(entity_id)?;
        self.world
            .get_by_handle::<Transform>(handle)
            .map(transform_yaw)
    }

    fn get_entity_scale(&self, entity_id: &str) -> Option<[f64; 3]> {
        let handle = self.resolve_handle(entity_id)?;
        self.world
            .get_by_handle::<Transform>(handle)
            .map(transform_scale)
    }

    fn is_active(&self, entity_id: &str) -> bool {
        let Some(handle) = self.resolve_handle(entity_id) else {
            return false;
        };
        self.is_handle_active_fast(handle)
    }

    fn get_rotation(&self) -> f64 {
        self.world
            .get_by_handle::<Transform>(self.entity_handle)
            .map(transform_yaw)
            .unwrap_or(0.0)
    }

    fn set_rotation(&mut self, yaw_rad: f64) -> Result<(), String> {
        if !yaw_rad.is_finite() {
            return Err("set_rotation yaw must be finite".into());
        }
        let half = yaw_rad * 0.5;
        let next = [
            0.0,
            canonical_f32(libm::sin(half) as f32),
            0.0,
            canonical_f32(libm::cos(half) as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Transform>(self.entity_handle) {
            if existing.rotation.map(f32::to_bits) == next.map(f32::to_bits) {
                return Ok(());
            }
        } else {
            return Err(format!(
                "set_rotation requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        }
        if let Some(transform) = self
            .world
            .get_mut_by_handle::<Transform>(self.entity_handle)
        {
            transform.rotation = next;
        }
        Ok(())
    }

    fn set_rotation_euler(&mut self, rx: f64, ry: f64, rz: f64) -> Result<(), String> {
        if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() {
            return Err("set_rotation_euler angles must be finite".into());
        }
        if self
            .world
            .get_by_handle::<Transform>(self.entity_handle)
            .is_none()
        {
            return Err(format!(
                "set_rotation_euler requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        }
        let (sx, cx) = (libm::sin(rx * 0.5), libm::cos(rx * 0.5));
        let (sy, cy) = (libm::sin(ry * 0.5), libm::cos(ry * 0.5));
        let (sz, cz) = (libm::sin(rz * 0.5), libm::cos(rz * 0.5));
        let qx = sx * cy * cz - cx * sy * sz;
        let qy = cx * sy * cz + sx * cy * sz;
        let qz = cx * cy * sz - sx * sy * cz;
        let qw = cx * cy * cz + sx * sy * sz;
        let norm = libm::sqrt(qx * qx + qy * qy + qz * qz + qw * qw);
        if norm == 0.0 || !norm.is_finite() {
            return Err("set_rotation_euler produced degenerate quaternion".into());
        }
        let next = [
            canonical_f32((qx / norm) as f32),
            canonical_f32((qy / norm) as f32),
            canonical_f32((qz / norm) as f32),
            canonical_f32((qw / norm) as f32),
        ];
        if let Some(transform) = self
            .world
            .get_mut_by_handle::<Transform>(self.entity_handle)
        {
            transform.rotation = next;
        }
        Ok(())
    }

    fn look_at(&mut self, target: [f64; 3]) -> Result<(), String> {
        if !target
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "look_at target coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let translation = self
            .world
            .get_by_handle::<Transform>(self.entity_handle)
            .ok_or_else(|| {
                format!(
                    "look_at requires {} on entity {}",
                    engine_model::TRANSFORM,
                    self.entity_id
                )
            })?
            .translation;
        let dx = target[0] - f64::from(translation[0]);
        let dy = target[1] - f64::from(translation[1]);
        let dz = target[2] - f64::from(translation[2]);
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if !dist_sq.is_finite() || dist_sq < 1e-12 {
            // Zero-distance or degenerate target: leave rotation unchanged cleanly.
            return Ok(());
        }
        let inv_dist = 1.0 / libm::sqrt(dist_sq);
        let fwd = [dx * inv_dist, dy * inv_dist, dz * inv_dist];
        // Right-handed -Z forward basis: local +Z opposes target direction.
        let z_axis = [-fwd[0], -fwd[1], -fwd[2]];
        let up_ref = if libm::fabs(fwd[1]) > 0.9999 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let rx = up_ref[1] * z_axis[2] - up_ref[2] * z_axis[1];
        let ry = up_ref[2] * z_axis[0] - up_ref[0] * z_axis[2];
        let rz = up_ref[0] * z_axis[1] - up_ref[1] * z_axis[0];
        let r_len = libm::sqrt(rx * rx + ry * ry + rz * rz);
        if !r_len.is_finite() || r_len < 1e-12 {
            return Ok(());
        }
        let x_axis = [rx / r_len, ry / r_len, rz / r_len];
        let y_axis = [
            z_axis[1] * x_axis[2] - z_axis[2] * x_axis[1],
            z_axis[2] * x_axis[0] - z_axis[0] * x_axis[2],
            z_axis[0] * x_axis[1] - z_axis[1] * x_axis[0],
        ];

        // Columns: x_axis = (m00, m10, m20), y_axis = (m01, m11, m21), z_axis = (m02, m12, m22).
        let (m00, m10, m20) = (x_axis[0], x_axis[1], x_axis[2]);
        let (m01, m11, m21) = (y_axis[0], y_axis[1], y_axis[2]);
        let (m02, m12, m22) = (z_axis[0], z_axis[1], z_axis[2]);
        let trace = m00 + m11 + m22;
        let (qx, qy, qz, qw) = if trace > 0.0 {
            let s = 2.0 * libm::sqrt(trace + 1.0);
            ((m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s)
        } else if m00 > m11 && m00 > m22 {
            let s = 2.0 * libm::sqrt(1.0 + m00 - m11 - m22);
            (0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s)
        } else if m11 > m22 {
            let s = 2.0 * libm::sqrt(1.0 + m11 - m00 - m22);
            ((m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s)
        } else {
            let s = 2.0 * libm::sqrt(1.0 + m22 - m00 - m11);
            ((m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s)
        };
        let norm = libm::sqrt(qx * qx + qy * qy + qz * qz + qw * qw);
        if !norm.is_finite() || norm < 1e-12 {
            return Ok(());
        }
        let next = [
            canonical_f32((qx / norm) as f32),
            canonical_f32((qy / norm) as f32),
            canonical_f32((qz / norm) as f32),
            canonical_f32((qw / norm) as f32),
        ];
        if let Some(transform) = self
            .world
            .get_mut_by_handle::<Transform>(self.entity_handle)
        {
            transform.rotation = next;
        }
        Ok(())
    }

    fn get_scale(&self) -> [f64; 3] {
        self.world
            .get_by_handle::<Transform>(self.entity_handle)
            .map(transform_scale)
            .unwrap_or([1.0, 1.0, 1.0])
    }

    fn set_scale(&mut self, scale: [f64; 3]) -> Result<(), String> {
        if !scale
            .iter()
            .all(|v| v.is_finite() && (MIN_SCRIPT_SCALE..=MAX_SCRIPT_SCALE).contains(v))
        {
            return Err(format!(
                "set_scale components must be finite within {MIN_SCRIPT_SCALE}..={MAX_SCRIPT_SCALE}"
            ));
        }
        let next = [
            canonical_f32(scale[0] as f32),
            canonical_f32(scale[1] as f32),
            canonical_f32(scale[2] as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Transform>(self.entity_handle) {
            if existing.scale.map(f32::to_bits) == next.map(f32::to_bits) {
                return Ok(());
            }
        } else {
            return Err(format!(
                "set_scale requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        }
        if let Some(transform) = self
            .world
            .get_mut_by_handle::<Transform>(self.entity_handle)
        {
            transform.scale = next;
        }
        Ok(())
    }

    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        if self.dense_entity_vars.loaded {
            let var_id = self.interner.get(key)?;
            return self.dense_entity_vars.get_by_id(var_id);
        }
        self.state
            .entity_vars
            .get(self.entity_id)
            .and_then(|vars| vars.get(key))
            .cloned()
    }

    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        self.dense_entity_vars
            .ensure_loaded(self.entity_id, self.state, self.interner);
        let var_id = self.interner.intern(key);
        if var_id != INVALID_VAR_ID {
            return self.dense_entity_vars.set_by_id(
                self.entity_id,
                var_id,
                value,
                self.state.entity_vars.len(),
                self.interner,
            );
        }
        // Fallback only if interner hit 65,535 distinct names.
        if !is_valid_script_name(key) {
            return Err(format!("Invalid entity variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if let Some(vars) = self.state.entity_vars.get_mut(self.entity_id) {
            if let Some(slot) = vars.get_mut(key) {
                *slot = value;
                return Ok(());
            }
            if vars.len() >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {}",
                    self.entity_id
                ));
            }
            vars.insert(key.to_owned(), value);
            return Ok(());
        }
        if self.state.entity_vars.len() >= MAX_SCRIPT_ENTITIES_WITH_VARS {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        let mut vars = BTreeMap::new();
        vars.insert(key.to_owned(), value);
        self.state
            .entity_vars
            .insert(self.entity_id.to_owned(), vars);
        Ok(())
    }

    fn get_var_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.dense_entity_vars
            .ensure_loaded(self.entity_id, self.state, self.interner);
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.dense_entity_vars.get_by_id(var_id);
        }
        self.get_var(key)
    }

    fn set_var_lit(&mut self, lit_idx: u16, key: &str, value: ScriptValue) -> Result<(), String> {
        self.dense_entity_vars
            .ensure_loaded(self.entity_id, self.state, self.interner);
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.dense_entity_vars.set_by_id(
                self.entity_id,
                var_id,
                value,
                self.state.entity_vars.len(),
                self.interner,
            );
        }
        self.set_var(key, value)
    }

    fn read_var_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.dense_entity_vars
            .ensure_loaded(self.entity_id, self.state, self.interner);
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.dense_entity_vars.read_by_id_into(var_id, out_str);
        }
        self.get_var(key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    fn set_var_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        self.dense_entity_vars
            .ensure_loaded(self.entity_id, self.state, self.interner);
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.dense_entity_vars.set_str_by_id(
                self.entity_id,
                var_id,
                val,
                self.state.entity_vars.len(),
                self.interner,
            );
        }
        self.set_var(key, ScriptValue::Str(val.to_owned()))
    }

    fn get_global(&self, key: &str) -> Option<ScriptValue> {
        if key.starts_with("__cd:") {
            return self.get_cd_global_fallback(key);
        }
        if let Some(var_id) = self.interner.get(key) {
            return self.dense_globals.get_by_id(var_id);
        }
        None
    }

    fn set_global(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        if key.starts_with("__cd:") {
            if !super::is_valid_global_key(key) {
                return Err(format!("Invalid global variable name '{key}'"));
            }
            let value = value.canonicalize();
            validate_script_value(&value)?;
            if let Some(rest) = key.strip_prefix("__cd:")
                && let Some((uuid, cd_name)) = rest.split_once(':')
                && let Some(handle) = self.world.entity_handle(uuid)
                && let ScriptValue::Int(last) = value
                && last >= 0
            {
                let cd_id = self.interner.intern(cd_name);
                if cd_id != INVALID_VAR_ID {
                    let h_idx = handle.index();
                    if let Some(list) = self.dense_globals.cooldowns_by_handle.get_mut(h_idx)
                        && let Some(entry) = list.iter_mut().find(|(id, _)| *id == cd_id)
                    {
                        entry.1 = last;
                        self.dense_globals
                            .dirty_cooldowns
                            .push((handle, cd_id, last));
                        return Ok(());
                    }
                    if self.dense_globals.total_count >= MAX_SCRIPT_GLOBALS {
                        return Err(format!(
                            "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                        ));
                    }
                    self.dense_globals.total_count += 1;
                    if self.dense_globals.cooldowns_by_handle.len() <= h_idx {
                        self.dense_globals
                            .cooldowns_by_handle
                            .resize_with(h_idx + 1, Vec::new);
                    }
                    let list = &mut self.dense_globals.cooldowns_by_handle[h_idx];
                    if list.is_empty() {
                        self.dense_globals.cooldown_handles_used.push(h_idx);
                    }
                    list.push((cd_id, last));
                    self.dense_globals
                        .dirty_cooldowns
                        .push((handle, cd_id, last));
                    return Ok(());
                }
            }
            if let Some(slot) = self.state.globals.get_mut(key) {
                *slot = value;
                return Ok(());
            }
            if self.dense_globals.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.dense_globals.total_count += 1;
            self.state.globals.insert(key.to_owned(), value);
            return Ok(());
        }
        let var_id = self.interner.intern(key);
        if var_id != INVALID_VAR_ID {
            return self.dense_globals.set_by_id(var_id, value, self.interner);
        }
        if !super::is_valid_global_key(key) {
            return Err(format!("Invalid global variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if let Some(slot) = self.state.globals.get_mut(key) {
            *slot = value;
            return Ok(());
        }
        if self.dense_globals.total_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.dense_globals.total_count += 1;
        self.state.globals.insert(key.to_owned(), value);
        Ok(())
    }

    fn get_global_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.get_by_id(var_id);
        }
        self.get_global(key)
    }

    fn set_global_lit(
        &mut self,
        lit_idx: u16,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.set_by_id(var_id, value, self.interner);
        }
        self.set_global(key, value)
    }

    fn get_var_or_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            if let Some(val) = self.dense_globals.get_by_id(var_id) {
                return Some(val);
            }
            self.dense_entity_vars
                .ensure_loaded(self.entity_id, self.state, self.interner);
            return self.dense_entity_vars.get_by_id(var_id);
        }
        self.get_global(key).or_else(|| self.get_var(key))
    }

    fn read_global_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.read_by_id_into(var_id, out_str);
        }
        self.get_global(key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    fn set_global_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.set_str_by_id(var_id, val, self.interner);
        }
        self.set_global(key, ScriptValue::Str(val.to_owned()))
    }

    fn read_var_or_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            if let Some(tag) = self.dense_globals.read_by_id_into(var_id, out_str) {
                return Some(tag);
            }
            self.dense_entity_vars
                .ensure_loaded(self.entity_id, self.state, self.interner);
            return self.dense_entity_vars.read_by_id_into(var_id, out_str);
        }
        self.get_global(key)
            .or_else(|| self.get_var(key))
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    fn cooldown_ready_fast(
        &mut self,
        lit_idx: Option<u16>,
        cd_name: &str,
        interval: u64,
    ) -> Result<Option<bool>, String> {
        let cd_id = if let Some(idx) = lit_idx
            && let Some(&id) = self.lit_var_ids.get(idx as usize)
            && id != INVALID_VAR_ID
        {
            id
        } else {
            self.interner.intern(cd_name)
        };
        if cd_id == INVALID_VAR_ID {
            return Ok(None);
        }
        let ready = self.dense_globals.cooldown_ready(
            self.entity_handle,
            cd_id,
            self.tick.tick,
            interval,
        )?;
        Ok(Some(ready))
    }

    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .cloned()
    }

    fn read_param_fast(&self, key: &str, out_str: &mut String) -> Option<HostValueTag> {
        self.world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .map(|v| HostValueTag::from_script_ref_into(v, out_str))
    }

    fn action_pressed(&self, name: &str) -> bool {
        self.tick.input.actions.get(name).copied().unwrap_or(0.0) >= DEFAULT_SCRIPT_ACTION_THRESHOLD
    }

    fn action_value(&self, name: &str) -> f64 {
        canonical_f64(f64::from(
            self.tick.input.actions.get(name).copied().unwrap_or(0.0),
        ))
    }

    fn input_pressed(&self, name: &str) -> bool {
        self.world.action_pressed(&self.tick.input, name)
    }

    fn next_rand_f32(&mut self) -> f64 {
        const SCRIPT_RNG_DOMAIN: u64 = 0x5343_5249_5054_524E;
        let seed = self.world.seed() ^ SCRIPT_RNG_DOMAIN;
        let stream = self
            .state
            .rng
            .get_or_insert_with(|| RandomStream::seeded(seed));
        canonical_f64(f64::from(stream.unit_f32()))
    }

    fn emit_signal(&mut self, name: &str) -> Result<(), String> {
        if !is_valid_script_name(name) {
            return Err(format!("Invalid signal name '{name}'"));
        }
        if self.state.next_tick_signals.len() >= MAX_SCRIPT_SIGNALS {
            return Err(format!(
                "ScriptState next_tick_signals capacity ({MAX_SCRIPT_SIGNALS}) exceeded"
            ));
        }
        self.state.next_tick_signals.push(name.to_owned());
        Ok(())
    }

    fn has_signal(&self, name: &str) -> bool {
        self.active_signals.iter().any(|s| s == name)
    }

    fn emit_event(&mut self, name: &str, value: ScriptValue) -> Result<(), String> {
        use std::fmt::Write as _;
        if !is_valid_script_name(name) {
            return Err(format!("Invalid event name '{name}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        self.event_buf.clear();
        let _ = write!(&mut self.event_buf, "{name}=");
        match &value {
            ScriptValue::Null => self.event_buf.push_str("null"),
            ScriptValue::Bool(true) => self.event_buf.push_str("true"),
            ScriptValue::Bool(false) => self.event_buf.push_str("false"),
            ScriptValue::Int(i) => {
                let _ = write!(&mut self.event_buf, "{i}");
            }
            _ => {
                let value_text = serde_json::to_string(&value).unwrap_or_else(|_| "null".into());
                self.event_buf.push_str(&value_text);
            }
        }
        self.world.emit(
            "script.event",
            self.entity_id,
            None,
            self.event_buf.as_str(),
        );
        if self.state.last_events.len() == MAX_SCRIPT_EVENTS {
            self.state.last_events.remove(0);
        }
        self.state.last_events.push(ScriptEvent {
            tick: self.tick.tick,
            entity_id: self.entity_id.to_owned(),
            name: name.to_owned(),
            value,
        });
        Ok(())
    }

    fn play_cue(&mut self, cue: &str) -> Result<(), String> {
        if !is_valid_script_name(cue) {
            return Err(format!("Invalid audio cue name '{cue}'"));
        }
        if self.state.last_cues.len() == MAX_SCRIPT_CUES {
            self.state.last_cues.remove(0);
        }
        self.state.last_cues.push(ScriptCueRequest {
            entity_id: self.entity_id.to_owned(),
            cue: cue.to_owned(),
            tick: self.tick.tick,
        });
        // Dispatch to an active registered AudioMixer if present without hard-requiring AudioPlugin.
        if self.world.has_component_type::<AudioMixer>() {
            let mixer_match =
                self.world
                    .iter_handles::<AudioMixer>()
                    .find_map(|(handle, mixer)| {
                        if !self.is_handle_active_fast(handle) {
                            return None;
                        }
                        let sound_cue = mixer.cues.get(cue)?;
                        let id = self.world.entity_id(handle)?;
                        Some((id.to_owned(), sound_cue.spatial.is_some()))
                    });
            if let Some((mixer_id, is_spatial)) = mixer_match {
                let options = AudioPlayOptions {
                    position: is_spatial.then(|| {
                        self.world
                            .get_by_handle::<Transform>(self.entity_handle)
                            .map_or([0.0; 3], |t| t.translation)
                    }),
                    gain: 1.0,
                };
                let _ = engine_audio::audio_mixer::play_cue(self.world, &mixer_id, cue, options);
            }
        }
        Ok(())
    }

    fn set_color(&mut self, color: [f64; 3]) -> Result<bool, String> {
        if !color.iter().all(|v| v.is_finite()) {
            return Err("set_color RGB components must be finite".into());
        }
        let rgb = [
            canonical_f32(color[0].clamp(0.0, 1.0) as f32),
            canonical_f32(color[1].clamp(0.0, 1.0) as f32),
            canonical_f32(color[2].clamp(0.0, 1.0) as f32),
        ];
        let rgb_bits = rgb.map(f32::to_bits);
        let mut updated = false;
        if let Some(existing) = self.world.get_by_handle::<Shape>(self.entity_handle) {
            if existing.color.map(f32::to_bits) != rgb_bits
                && let Some(shape) = self.world.get_mut_by_handle::<Shape>(self.entity_handle)
            {
                shape.color = rgb;
            }
            updated = true;
        }
        if let Some(existing) = self.world.get_by_handle::<Material>(self.entity_handle) {
            if existing.color.map(f32::to_bits) != rgb_bits
                && let Some(material) = self.world.get_mut_by_handle::<Material>(self.entity_handle)
            {
                material.color = rgb;
            }
            updated = true;
        }
        Ok(updated)
    }

    fn set_emissive(&mut self, emissive: [f64; 3]) -> Result<bool, String> {
        if !emissive.iter().all(|v| v.is_finite()) {
            return Err("set_emissive RGB components must be finite".into());
        }
        let rgb = [
            canonical_f32(emissive[0].clamp(0.0, 10.0) as f32),
            canonical_f32(emissive[1].clamp(0.0, 10.0) as f32),
            canonical_f32(emissive[2].clamp(0.0, 10.0) as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Material>(self.entity_handle) {
            if existing.emissive.map(f32::to_bits) == rgb.map(f32::to_bits) {
                return Ok(true);
            }
            if let Some(material) = self.world.get_mut_by_handle::<Material>(self.entity_handle) {
                material.emissive = rgb;
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn set_sprite_tint(&mut self, tint: [f64; 4]) -> Result<bool, String> {
        if !tint.iter().all(|v| v.is_finite()) {
            return Err("set_sprite_tint RGBA components must be finite".into());
        }
        let rgba = [
            canonical_f32(tint[0].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[1].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[2].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[3].clamp(0.0, 1.0) as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Sprite>(self.entity_handle) {
            if existing.tint.map(f32::to_bits) == rgba.map(f32::to_bits) {
                return Ok(true);
            }
            if let Some(sprite) = self.world.get_mut_by_handle::<Sprite>(self.entity_handle) {
                sprite.tint = rgba;
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn set_ui_text(&mut self, entity_id: &str, text: &str) -> Result<bool, String> {
        if text.len() > MAX_SCRIPT_STRING_BYTES
            || text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
        {
            return Err(format!(
                "set_ui_text content must be <= {MAX_SCRIPT_STRING_BYTES} bytes of valid text"
            ));
        }
        let Some(handle) = (!entity_id.is_empty())
            .then(|| self.resolve_handle(entity_id))
            .flatten()
        else {
            return Ok(false);
        };
        if !self.is_handle_active_fast(handle) {
            return Ok(false);
        }
        let mut updated = false;
        let has_ui_element = self.world.has_component_type::<UiElement>()
            && self.world.get_by_handle::<UiElement>(handle).is_some();
        if self.world.has_component_type::<UiText>()
            && let Some(existing) = self.world.get_by_handle::<UiText>(handle)
        {
            if let Some(first) = existing.spans.first() {
                if existing.spans.len() == 1 && first.binding.is_none() && first.text == text {
                    updated = true;
                } else if let Some(ui_text) = self.world.get_mut_by_handle::<UiText>(handle)
                    && let Some(first_mut) = ui_text.spans.first_mut()
                {
                    first_mut.text.clear();
                    first_mut.text.push_str(text);
                    first_mut.binding = None;
                    ui_text.spans.truncate(1);
                    updated = true;
                }
            } else if !has_ui_element
                && let Some(ui_text) = self.world.get_mut_by_handle::<UiText>(handle)
            {
                ui_text.spans.push(UiTextSpan {
                    text: text.to_owned(),
                    binding: None,
                    color: None,
                    font_size: None,
                    bold: false,
                    italic: false,
                    underline: false,
                });
                updated = true;
            }
        }
        if has_ui_element && let Some(existing) = self.world.get_by_handle::<UiElement>(handle) {
            if existing.text != text
                && let Some(element) = self.world.get_mut_by_handle::<UiElement>(handle)
            {
                element.text.clear();
                element.text.push_str(text);
            }
            if self.world.has_component_type::<UiState>()
                && let Some(existing_state) = self.world.get_by_handle::<UiState>(handle)
                && existing_state.text != text
                && let Some(state) = self.world.get_mut_by_handle::<UiState>(handle)
            {
                state.text.clear();
                state.text.push_str(text);
            }
            updated = true;
        }
        Ok(updated)
    }

    fn trigger_camera_shake(&mut self, intensity: f64) -> Result<bool, String> {
        if !intensity.is_finite() || intensity < 0.0 {
            return Err("trigger_camera_shake intensity must be finite and >= 0".into());
        }
        let amount = canonical_f32(intensity.clamp(0.0, 1.0) as f32);
        if amount <= 0.0 {
            return Ok(false);
        }
        let count = crate::trigger_camera_shakes(self.world, amount);
        Ok(count > 0)
    }

    fn set_active(&mut self, active: bool) -> Result<(), String> {
        if self
            .world
            .get_by_handle::<Activation>(self.entity_handle)
            .is_some_and(|a| a.enabled == active)
        {
            return Ok(());
        }
        self.world.set_entity_active(self.entity_id, active)
    }

    fn set_entity_active(&mut self, entity_id: &str, active: bool) -> Result<bool, String> {
        let Some(handle) = (!entity_id.is_empty())
            .then(|| self.resolve_handle(entity_id))
            .flatten()
        else {
            return Ok(false);
        };
        if self
            .world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| a.enabled == active)
        {
            return Ok(true);
        }
        self.world.set_entity_active(entity_id, active)?;
        Ok(true)
    }

    fn set_visible(&mut self, entity_id: &str, visible: bool) -> Result<bool, String> {
        let Some(handle) = (!entity_id.is_empty())
            .then(|| self.resolve_handle(entity_id))
            .flatten()
        else {
            return Ok(false);
        };
        if let Some(existing) = self.world.get_by_handle::<Presentation>(handle) {
            if existing.active != visible
                && let Some(pres) = self.world.get_mut_by_handle::<Presentation>(handle)
            {
                pres.active = visible;
            }
        } else {
            self.world.insert(
                entity_id,
                Presentation {
                    active: visible,
                    role: "object".into(),
                },
            )?;
        }
        if self.world.has_component_type::<UiElement>()
            && let Some(existing) = self.world.get_by_handle::<UiElement>(handle)
        {
            if existing.visible != visible
                && let Some(element) = self.world.get_mut_by_handle::<UiElement>(handle)
            {
                element.visible = visible;
            }
            if self.world.has_component_type::<UiState>()
                && let Some(existing_state) = self.world.get_by_handle::<UiState>(handle)
                && existing_state.visible != visible
                && let Some(state) = self.world.get_mut_by_handle::<UiState>(handle)
            {
                state.visible = visible;
            }
        }
        Ok(true)
    }

    fn spawn_primitive(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        label: Option<&str>,
        color: Option<[f64; 3]>,
        scale: Option<[f64; 3]>,
    ) -> Result<String, String> {
        let shape_kind = normalize_primitive_kind(kind)?;
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "spawn_primitive coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let rgb = match color {
            Some(c) => {
                if !c.iter().all(|v| v.is_finite()) {
                    return Err("spawn_primitive color components must be finite".into());
                }
                [
                    canonical_f32(c[0].clamp(0.0, 1.0) as f32),
                    canonical_f32(c[1].clamp(0.0, 1.0) as f32),
                    canonical_f32(c[2].clamp(0.0, 1.0) as f32),
                ]
            }
            None => [0.85, 0.85, 0.9],
        };
        let sc = match scale {
            Some(s) => {
                if !s
                    .iter()
                    .all(|v| v.is_finite() && (MIN_SCRIPT_SCALE..=MAX_SCRIPT_SCALE).contains(v))
                {
                    return Err(format!(
                        "spawn_primitive scale must be finite within {MIN_SCRIPT_SCALE}..={MAX_SCRIPT_SCALE}"
                    ));
                }
                [
                    canonical_f32(s[0] as f32),
                    canonical_f32(s[1] as f32),
                    canonical_f32(s[2] as f32),
                ]
            }
            None => [1.0, 1.0, 1.0],
        };
        let label_str = match label {
            Some(raw) => {
                if raw.len() > engine_model::MAX_LABEL_CHARS || raw.chars().any(char::is_control) {
                    return Err(format!(
                        "spawn_primitive label must be <= {} printable bytes",
                        engine_model::MAX_LABEL_CHARS
                    ));
                }
                raw.to_owned()
            }
            None => format!("spawned_{shape_kind}"),
        };
        if self.world.entity_count() >= engine_model::MAX_ENTITIES
            || self.world.iter_handles::<Transform>().count() >= MAX_SCRIPT_SPAWN_ENTITIES
        {
            return Err(format!(
                "spawn_primitive entity limit ({MAX_SCRIPT_SPAWN_ENTITIES}) exceeded"
            ));
        }
        let seed = self.world.seed();
        let mut uuid = String::new();
        for _ in 0..8 {
            let seq = self.state.spawn_seq;
            self.state.spawn_seq = seq.wrapping_add(1);
            let candidate = deterministic_spawn_uuid(seed, seq);
            if !self.world.contains(&candidate) {
                uuid = candidate;
                break;
            }
        }
        if uuid.is_empty() {
            return Err("spawn_primitive failed to allocate a unique deterministic UUID".into());
        }
        let transform = Transform {
            translation: [
                canonical_f32(pos[0] as f32),
                canonical_f32(pos[1] as f32),
                canonical_f32(pos[2] as f32),
            ],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: sc,
        };
        let shape = Shape {
            kind: shape_kind.to_owned(),
            color: rgb,
        };
        let pres = Presentation {
            active: true,
            role: "object".into(),
        };
        let entity = EntityDef {
            label: label_str,
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(transform)),
                (engine_model::SHAPE.into(), json!(shape)),
                ("engine.presentation@1".into(), json!(pres)),
            ]),
        };
        self.world.spawn(&uuid, entity)?;
        // Invalidate per-tick label cache so same-tick `find_entity_by_label` sees this spawn.
        self.label_cache.borrow_mut().clear();
        Ok(uuid)
    }

    fn despawn_entity(&mut self, entity_id: &str) -> Result<bool, String> {
        if entity_id.is_empty() {
            return Ok(false);
        }
        if entity_id == self.entity_id {
            self.despawn_requested = true;
            return Ok(true);
        }
        let Some(target_handle) = self.world.entity_handle(entity_id) else {
            return Ok(false);
        };
        self.dense_globals.flush_cooldowns_for_handle(
            target_handle,
            entity_id,
            self.state,
            self.interner,
        );
        self.world.despawn(entity_id)?;
        self.state.entity_vars.remove(entity_id);
        self.label_cache.borrow_mut().clear();
        Ok(true)
    }

    fn despawn_self(&mut self) {
        self.despawn_requested = true;
    }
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
    causal_scratch: Option<Box<super::causal::CausalScratch>>,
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

fn step_scripts(world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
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
                    .get_or_insert_with(|| Box::new(super::causal::CausalScratch::default()))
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

/// Validate a script source and optionally execute up to `MAX_DRY_RUN_TICKS` (120)
/// deterministic fixed ticks in an isolated in-memory world without booting a game.
pub fn dry_run_script(
    source: &str,
    params: BTreeMap<String, ScriptValue>,
    fuel_limit: u32,
    ticks: u32,
) -> ScriptDryRunReport {
    const DRY_RUN_SCENE_ID: &str = "d2000000-0000-4000-8000-000000000000";
    const DRY_RUN_ENTITY_ID: &str = "d2000000-0000-4000-8000-000000000001";

    let source_bytes = source.len();
    let mut report = ScriptDryRunReport {
        valid: false,
        diagnostics: Vec::new(),
        source_bytes,
        fuel_limit,
        ticks_run: 0,
        total_fuel_used: 0,
        max_tick_fuel: 0,
        events: Vec::new(),
        signals: Vec::new(),
        cues: Vec::new(),
        vars: BTreeMap::new(),
        final_pos: [0.0, 0.0, 0.0],
    };

    if ticks > MAX_DRY_RUN_TICKS {
        report.diagnostics.push(format!(
            "dry_run_ticks {ticks} exceeds maximum of {MAX_DRY_RUN_TICKS}"
        ));
        return report;
    }

    let component = ScriptComponent {
        enabled: true,
        source: source.to_owned(),
        fuel_limit,
        params,
    };
    if let Err(err) = validate_script_component(&component) {
        report.diagnostics.push(err);
        return report;
    }
    if ticks == 0 {
        report.valid = true;
        return report;
    }

    let scene = Scene {
        schema_version: 1,
        id: DRY_RUN_SCENE_ID.into(),
        label: "Script dry-run scene".into(),
        entities: BTreeMap::from([(
            DRY_RUN_ENTITY_ID.into(),
            EntityDef {
                label: "DryRunScript".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (SCRIPT.into(), json!(component)),
                ]),
            },
        )]),
    };

    let mut builder = EngineBuilder::new();
    if let Err(err) = builder.add_plugin(ScriptPlugin) {
        report.diagnostics.push(err);
        return report;
    }
    let mut engine = match builder.build(scene, 1) {
        Ok(engine) => engine,
        Err(err) => {
            report.diagnostics.push(err);
            return report;
        }
    };

    let mut had_runtime_error = false;
    for _ in 0..ticks {
        if let Err(err) = engine.step(InputState::default()) {
            report.diagnostics.push(err);
            had_runtime_error = true;
            break;
        }
        report.ticks_run += 1;
        if let Some(state) = engine.world().resource::<ScriptState>() {
            let tick_fuel = state
                .last_fuel_used
                .get(DRY_RUN_ENTITY_ID)
                .copied()
                .unwrap_or(0);
            report.total_fuel_used += u64::from(tick_fuel);
            report.max_tick_fuel = report.max_tick_fuel.max(tick_fuel);
            for event in &state.last_events {
                if report.events.len() < MAX_SCRIPT_EVENTS {
                    report.events.push(event.clone());
                }
            }
            for cue in &state.last_cues {
                if report.cues.len() < MAX_SCRIPT_CUES {
                    report.cues.push(cue.clone());
                }
            }
            for sig in &state.next_tick_signals {
                if report.signals.len() < MAX_SCRIPT_SIGNALS {
                    report.signals.push(sig.clone());
                }
            }
            if !state.last_errors.is_empty() {
                had_runtime_error = true;
                for err in &state.last_errors {
                    report
                        .diagnostics
                        .push(format!("tick {}: [{}] {}", err.tick, err.code, err.message));
                }
                break;
            }
        }
    }

    if let Some(state) = engine.world().resource::<ScriptState>()
        && let Some(vars) = state.entity_vars.get(DRY_RUN_ENTITY_ID)
    {
        report.vars = vars.clone();
    }
    if let Some(t) = engine.world().get::<Transform>(DRY_RUN_ENTITY_ID) {
        report.final_pos = [
            canonical_f64(f64::from(t.translation[0])),
            canonical_f64(f64::from(t.translation[1])),
            canonical_f64(f64::from(t.translation[2])),
        ];
    }
    report.valid = !had_runtime_error && report.diagnostics.is_empty();
    report
}
