//! Engine host bindings, `ScriptPlugin`/`ScriptTypesPlugin`, validation, and
//! compiled AST cache for `engine.script@1`.

use super::eval::{ScriptHost, evaluate_program};
use super::parser::{Program, parse_program};
use super::{
    DEFAULT_SCRIPT_ACTION_THRESHOLD, DEFAULT_SCRIPT_FUEL, MAX_SCRIPT_ENTITIES,
    MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_ERRORS, MAX_SCRIPT_EVENTS,
    MAX_SCRIPT_FUEL, MAX_SCRIPT_GLOBALS, MAX_SCRIPT_NAME_BYTES, MAX_SCRIPT_PARAMS,
    MAX_SCRIPT_POSITION_ABS, MAX_SCRIPT_SIGNALS, MAX_SCRIPT_SOURCE_BYTES, MAX_SCRIPT_STRING_BYTES,
    MIN_SCRIPT_FUEL, SCRIPT, SCRIPT_STATE, ScriptComponent, ScriptErrorReceipt, ScriptEvent,
    ScriptState, ScriptValue, canonical_f64, is_valid_script_name, is_valid_script_string,
    validate_script_value,
};
use engine_core::{
    EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform,
    activation::{ACTIVATION, ActivationPlugin},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const COMPILED_CACHE_CAPACITY: usize = 256;

#[derive(Clone)]
struct CachedScript {
    entity_id: String,
    source_hash: [u8; 32],
    source: Arc<str>,
    program: Arc<Program>,
}

#[derive(Default)]
struct CompiledScriptCache {
    entries: Vec<CachedScript>,
    hits: u64,
    misses: u64,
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
    ScriptCacheStats {
        entries: guard.entries.len(),
        hits: guard.hits,
        misses: guard.misses,
    }
}

/// Clear the process-local compiled script AST cache (useful for isolated tests).
pub fn clear_compiled_script_cache() {
    let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.entries.clear();
    guard.hits = 0;
    guard.misses = 0;
}

#[cfg(test)]
pub(crate) fn cached_program_ptr(entity_id: &str) -> Option<usize> {
    let guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entries
        .iter()
        .find(|entry| entry.entity_id == entity_id)
        .map(|entry| Arc::as_ptr(&entry.program) as usize)
}

fn sha256_bytes(source: &str) -> [u8; 32] {
    let digest = Sha256::digest(source.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn get_or_compile_script(entity_id: &str, source: &str) -> Result<Arc<Program>, String> {
    let source_hash = sha256_bytes(source);
    {
        let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.entries.iter().position(|entry| {
            entry.entity_id == entity_id
                && entry.source_hash == source_hash
                && entry.source.as_ref() == source
        }) {
            let last = guard.entries.len() - 1;
            if pos != last {
                let entry = guard.entries.remove(pos);
                guard.entries.push(entry);
            }
            guard.hits += 1;
            return Ok(Arc::clone(&guard.entries[last].program));
        }
    }

    let program = Arc::new(parse_program(source).map_err(|err| err.to_string())?);
    let owned_source: Arc<str> = Arc::from(source);
    let mut guard = cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    // Replace any previous cached revision for this entity (hot-reload invalidation).
    if let Some(old_pos) = guard
        .entries
        .iter()
        .position(|entry| entry.entity_id == entity_id)
    {
        guard.entries.remove(old_pos);
    }
    if guard.entries.len() >= COMPILED_CACHE_CAPACITY {
        guard.entries.remove(0);
    }
    guard.entries.push(CachedScript {
        entity_id: entity_id.to_owned(),
        source_hash,
        source: owned_source,
        program: Arc::clone(&program),
    });
    guard.misses += 1;
    Ok(program)
}

#[inline]
fn canonical_f32(n: f32) -> f32 {
    if n == 0.0 { 0.0 } else { n }
}

/// Validate an authored [`ScriptComponent`] including bounded source length, fuel range,
/// parameter bounds, and compile-time syntax parsing with `line:col` diagnostics.
pub fn validate_script_component(component: &ScriptComponent) -> Result<(), String> {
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
    parse_program(&component.source).map_err(|err| err.to_string())?;
    Ok(())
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
        if !is_valid_script_name(name) {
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
        b.register_resource(SCRIPT_STATE, ScriptState::default(), validate_script_state)?;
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
    let ids = world.query::<ScriptComponent>();
    if ids.len() > MAX_SCRIPT_ENTITIES {
        return Err(format!(
            "Scene exceeds maximum of {MAX_SCRIPT_ENTITIES} entities with {SCRIPT}"
        ));
    }
    for id in &ids {
        if let Some(script) = world.get::<ScriptComponent>(id) {
            validate_script_component(script)?;
        }
    }
    if let Some(state) = world.resource::<ScriptState>() {
        validate_script_state(state)?;
    }
    Ok(())
}

struct WorldScriptHost<'a> {
    world: &'a mut EngineWorld,
    tick: &'a TickContext,
    entity_id: &'a str,
    params: &'a BTreeMap<String, ScriptValue>,
    active_signals: &'a [String],
    state: &'a mut ScriptState,
    despawn_requested: bool,
}

impl ScriptHost for WorldScriptHost<'_> {
    fn tick(&self) -> u64 {
        self.tick.tick
    }

    fn dt(&self) -> f64 {
        f64::from(self.tick.dt)
    }

    fn get_pos(&self) -> [f64; 3] {
        self.world
            .get::<Transform>(self.entity_id)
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
        let mut transform = self
            .world
            .get::<Transform>(self.entity_id)
            .ok_or_else(|| {
                format!(
                    "set_pos requires {} on entity {}",
                    engine_model::TRANSFORM,
                    self.entity_id
                )
            })?
            .clone();
        transform.translation = [
            canonical_f32(pos[0] as f32),
            canonical_f32(pos[1] as f32),
            canonical_f32(pos[2] as f32),
        ];
        self.world.insert(self.entity_id, transform)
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
        let mut transform = self
            .world
            .get::<Transform>(self.entity_id)
            .ok_or_else(|| {
                format!(
                    "translate requires {} on entity {}",
                    engine_model::TRANSFORM,
                    self.entity_id
                )
            })?
            .clone();
        for (axis, d) in transform.translation.iter_mut().zip(delta) {
            let next = f64::from(*axis) + d;
            if !next.is_finite() || next.abs() > MAX_SCRIPT_POSITION_ABS {
                return Err(format!(
                    "translate produced out-of-bounds transform (limit +/-{MAX_SCRIPT_POSITION_ABS})"
                ));
            }
            *axis = canonical_f32(next as f32);
        }
        self.world.insert(self.entity_id, transform)
    }

    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        self.state
            .entity_vars
            .get(self.entity_id)
            .and_then(|vars| vars.get(key))
            .cloned()
    }

    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        if !is_valid_script_name(key) {
            return Err(format!("Invalid entity variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if !self.state.entity_vars.contains_key(self.entity_id)
            && self.state.entity_vars.len() >= MAX_SCRIPT_ENTITIES_WITH_VARS
        {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        let vars = self
            .state
            .entity_vars
            .entry(self.entity_id.to_owned())
            .or_default();
        if !vars.contains_key(key) && vars.len() >= MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {}",
                self.entity_id
            ));
        }
        vars.insert(key.to_owned(), value);
        Ok(())
    }

    fn get_global(&self, key: &str) -> Option<ScriptValue> {
        self.state.globals.get(key).cloned()
    }

    fn set_global(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        if !is_valid_script_name(key) {
            return Err(format!("Invalid global variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if !self.state.globals.contains_key(key) && self.state.globals.len() >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.state.globals.insert(key.to_owned(), value);
        Ok(())
    }

    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.params.get(key).cloned()
    }

    fn action_pressed(&self, name: &str) -> bool {
        self.tick.input.actions.get(name).copied().unwrap_or(0.0) >= DEFAULT_SCRIPT_ACTION_THRESHOLD
    }

    fn action_value(&self, name: &str) -> f64 {
        canonical_f64(f64::from(
            self.tick.input.actions.get(name).copied().unwrap_or(0.0),
        ))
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
        if !is_valid_script_name(name) {
            return Err(format!("Invalid event name '{name}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        let value_text = serde_json::to_string(&value).unwrap_or_else(|_| "null".into());
        self.world.emit(
            "script.event",
            self.entity_id,
            None,
            &format!("{name}={value_text}"),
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

    fn set_active(&mut self, active: bool) -> Result<(), String> {
        self.world.set_entity_active(self.entity_id, active)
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

fn step_scripts(world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
    let entity_ids = world.query::<ScriptComponent>();
    if entity_ids.len() > MAX_SCRIPT_ENTITIES {
        return Err(format!(
            "Scene exceeds maximum of {MAX_SCRIPT_ENTITIES} entities with {SCRIPT}"
        ));
    }

    let mut state = world
        .resource::<ScriptState>()
        .ok_or("ScriptState resource missing")?
        .clone();
    state.last_fuel_used.clear();
    state.last_events.clear();
    state.last_errors.clear();

    let promoted = std::mem::take(&mut state.next_tick_signals);
    if state.signals.len() + promoted.len() > MAX_SCRIPT_SIGNALS {
        return Err(format!(
            "ScriptState signals capacity ({MAX_SCRIPT_SIGNALS}) exceeded"
        ));
    }
    state.signals.extend(promoted);
    let active_signals = state.signals.clone();

    for entity_id in entity_ids {
        if !world.contains(&entity_id) || !world.is_entity_active(&entity_id) {
            continue;
        }
        let Some(component) = world.get::<ScriptComponent>(&entity_id).cloned() else {
            continue;
        };
        if !component.enabled {
            continue;
        }

        let program = get_or_compile_script(&entity_id, &component.source)?;
        let fuel_limit = component.fuel_limit.clamp(MIN_SCRIPT_FUEL, MAX_SCRIPT_FUEL);

        let mut host = WorldScriptHost {
            world,
            tick,
            entity_id: &entity_id,
            params: &component.params,
            active_signals: &active_signals,
            state: &mut state,
            despawn_requested: false,
        };

        let despawn_requested = match evaluate_program(&program, &mut host, fuel_limit) {
            Ok(outcome) => {
                let despawn = host.despawn_requested;
                state
                    .last_fuel_used
                    .insert(entity_id.clone(), outcome.fuel_used);
                despawn
            }
            Err((err, fuel_used)) => {
                let despawn = host.despawn_requested;
                state.last_fuel_used.insert(entity_id.clone(), fuel_used);
                if state.last_errors.len() == MAX_SCRIPT_ERRORS {
                    state.last_errors.remove(0);
                }
                state.last_errors.push(ScriptErrorReceipt {
                    tick: tick.tick,
                    entity_id: entity_id.clone(),
                    code: err.code.to_owned(),
                    message: sanitize_error_message(&err.to_string()),
                });
                despawn
            }
        };

        if despawn_requested && world.contains(&entity_id) {
            world.despawn(&entity_id)?;
            state.entity_vars.remove(&entity_id);
        }
    }

    // Current-tick signals are consumed; next_tick_signals stay queued for next tick.
    state.signals.clear();

    *world
        .resource_mut::<ScriptState>()
        .ok_or("ScriptState resource missing")? = state;
    Ok(())
}
