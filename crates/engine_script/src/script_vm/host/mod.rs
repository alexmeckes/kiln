//! Engine host bindings, `ScriptPlugin`/`ScriptTypesPlugin`, validation, and
//! compiled AST cache for `engine.script@1`.

mod cache;
mod parallel_host;
mod step;
mod stores;
mod world_host;
mod world_host_ops;

#[cfg(test)]
pub(crate) use cache::{
    CACHE_CLEAR_TEST_LOCK, CompiledScriptCache, cached_program_arc, cached_program_ptr,
};
pub use cache::{ScriptCacheStats, clear_compiled_script_cache, compiled_script_cache_stats};
pub use step::{ScriptStepScratchCaps, script_step_scratch_caps};

use cache::{TL_SCRIPT_CACHE, cache_lock};
use step::step_scripts;

use super::parser::parse_program;
use super::{
    DEFAULT_SCRIPT_FUEL, MAX_DRY_RUN_TICKS, MAX_SCRIPT_CUES, MAX_SCRIPT_ENTITIES,
    MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_ERRORS, MAX_SCRIPT_EVENTS,
    MAX_SCRIPT_FUEL, MAX_SCRIPT_GLOBALS, MAX_SCRIPT_NAME_BYTES, MAX_SCRIPT_PARAMS,
    MAX_SCRIPT_SIGNALS, MAX_SCRIPT_SOURCE_BYTES, MIN_SCRIPT_FUEL, SCRIPT, SCRIPT_STATE,
    ScriptComponent, ScriptDryRunReport, ScriptState, ScriptValue, canonical_f64,
    is_valid_script_name, is_valid_script_string, validate_script_value,
};
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, Plugin, SystemDescriptor, Transform,
    activation::{ACTIVATION, ActivationPlugin},
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;

#[inline]
pub(super) fn canonical_f32(n: f32) -> f32 {
    if n == 0.0 { 0.0 } else { n }
}

#[inline]
pub(super) fn transform_yaw(t: &Transform) -> f64 {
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
pub(super) fn transform_scale(t: &Transform) -> [f64; 3] {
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
            .iter_rows_dense()
            .iter()
            .all(|row| row.var_vals.iter().all(script_value_live_eligible))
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
    if state.entity_vars.row_count() > MAX_SCRIPT_ENTITIES_WITH_VARS {
        return Err(format!(
            "ScriptState entity_vars exceeds maximum of {MAX_SCRIPT_ENTITIES_WITH_VARS} entities"
        ));
    }
    for row in state.entity_vars.iter_rows_dense() {
        let entity_id = row.entity_id.as_str();
        if !engine_model::is_canonical_uuid(entity_id) {
            return Err(format!(
                "ScriptState entity_vars key '{entity_id}' is not a canonical UUID"
            ));
        }
        if row.len() > MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "ScriptState entity_vars for '{entity_id}' exceeds maximum of {MAX_SCRIPT_ENTITY_VARS} variables"
            ));
        }
        for (name, value) in row.iter() {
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
        if !b.model_registry().contains(ACTIVATION) {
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
        // input_pressed() depends on the last gameplay tick even when the
        // current script state has no other trace of the held button.
        b.enable_action_edges()?;
        b.add_system(
            SystemDescriptor::new("features.script_vm")
                .reads(SCRIPT)
                .reads(ACTIVATION)
                .reads(engine_core::PREVIOUS_ACTIONS)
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

    let component = ScriptComponent {
        enabled: true,
        source: source.to_owned(),
        fuel_limit,
        params,
    };
    let scene = Scene {
        schema_version: 1,
        id: DRY_RUN_SCENE_ID.into(),
        label: "Script dry-run scene".into(),
        entities: BTreeMap::from([(
            DRY_RUN_ENTITY_ID.into(),
            EntityDef {
                label: "DryRunScript".into(),
                parent: None,
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!(Transform::default()),
                )]),
            },
        )]),
    };

    SceneScriptChecker::new(&scene).check(DRY_RUN_ENTITY_ID, component, ticks)
}

/// Independent script checks for one immutable scene. The shared template has no
/// scripts. Each check installs only its target in a private, validated world.
pub struct SceneScriptChecker<'a> {
    scene: &'a Scene,
    template: Option<Result<Engine, String>>,
}

impl<'a> SceneScriptChecker<'a> {
    pub fn new(scene: &'a Scene) -> Self {
        Self {
            scene,
            template: None,
        }
    }

    fn isolated_engine(&mut self, id: &str, script: ScriptComponent) -> Result<Engine, String> {
        // Compiled access includes indirect calls and fused label lookups.
        // A local script need not clone a large level just to move itself.
        let (_, program) = cache::get_or_compile_script_global(id, &script.source)?;
        let access = program.bytecode.purity;
        if access.self_only
            && !access.reads_other_transform
            && !access.reads_entity_metadata
            && !access.uses_label_index
        {
            return build_script_scene(self.scene, Some((id, &script)));
        }
        let template = self
            .template
            .get_or_insert_with(|| build_script_scene(self.scene, None));
        template
            .as_ref()
            .map_err(Clone::clone)?
            .edited_candidate(|world| world.insert(id, script))
    }

    /// Validate even disabled scripts. A zero tick budget skips world construction.
    pub fn check(
        &mut self,
        entity_id: &str,
        mut component: ScriptComponent,
        ticks: u32,
    ) -> ScriptDryRunReport {
        component.enabled = true;
        let mut report = ScriptDryRunReport {
            effects: None,
            valid: false,
            diagnostics: Vec::new(),
            source_bytes: component.source.len(),
            fuel_limit: component.fuel_limit,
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

        match validate_script_component_metadata(&component)
            .and_then(|()| super::analyze_effects(&component.source).map_err(|err| err.to_string()))
        {
            Ok(effects) => report.effects = Some(effects),
            Err(err) => {
                report.diagnostics.push(err);
                return report;
            }
        }
        if ticks == 0 {
            report.valid = true;
            return report;
        }

        let mut engine = match self.isolated_engine(entity_id, component) {
            Ok(engine) => engine,
            Err(err) => {
                report.diagnostics.push(err);
                return report;
            }
        };

        profile_script(&mut engine, entity_id, ticks, &mut report);
        report
    }
}

fn profile_script(
    engine: &mut Engine,
    entity_id: &str,
    ticks: u32,
    report: &mut ScriptDryRunReport,
) {
    for _ in 0..ticks {
        if let Err(err) = engine.step(InputState::default()) {
            report.diagnostics.push(err);
            break;
        }
        report.ticks_run += 1;
        if let Some(state) = engine.world().resource::<ScriptState>() {
            let tick_fuel = state.last_fuel_used.get(entity_id).copied().unwrap_or(0);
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
        && let Some(vars) = state.entity_vars.get(entity_id)
    {
        report.vars = vars.clone();
    }
    if let Some(t) = engine.world().get::<Transform>(entity_id) {
        report.final_pos = [
            canonical_f64(f64::from(t.translation[0])),
            canonical_f64(f64::from(t.translation[1])),
            canonical_f64(f64::from(t.translation[2])),
        ];
    }
    report.valid = report.diagnostics.is_empty();
}

fn build_script_scene(
    scene: &Scene,
    local: Option<(&str, &ScriptComponent)>,
) -> Result<Engine, String> {
    use engine_ui::{
        UI,
        ui::{UiElement, validate_ui},
        ui_text::{UI_TEXT, UiText, validate_ui_text},
    };

    let mut view = Scene {
        schema_version: scene.schema_version,
        id: scene.id.clone(),
        label: scene.label.clone(),
        entities: BTreeMap::new(),
    };
    let mut include = |id: &str, entity: &EntityDef| {
        let mut components = BTreeMap::new();
        for kind in [engine_model::TRANSFORM, UI, UI_TEXT] {
            if let Some(value) = entity.components.get(kind) {
                components.insert(kind.into(), value.clone());
            }
        }
        if let Some((_, script)) = local {
            components.insert(SCRIPT.into(), json!(script));
        }
        view.entities.insert(
            id.to_owned(),
            EntityDef {
                label: entity.label.clone(),
                parent: if local.is_some() {
                    None
                } else {
                    entity.parent.clone()
                },
                components,
            },
        );
    };
    if let Some((id, _)) = local {
        let target = scene
            .entities
            .get(id)
            .ok_or_else(|| format!("missing script entity {id}"))?;
        include(id, target);
    } else {
        for (id, entity) in &scene.entities {
            include(id, entity);
        }
    }

    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin)?;
    builder.register_component::<UiElement>(UI, json!({}), validate_ui)?;
    builder.register_component::<UiText>(UI_TEXT, json!({}), validate_ui_text)?;
    builder.build(view, 1)
}
