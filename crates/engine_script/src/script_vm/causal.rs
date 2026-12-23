//! Opt-in per-entity causal provenance recording for `engine.script@1`.
//!
//! Only executes when `world.is_causal_recording()` is `true` (during `Engine::step_causal`),
//! adding zero overhead and zero state-hash impact on normal ticks. Captures exact before/after
//! diffs across `ScriptState` (`globals`, `entity_vars`, signals, events, cues) and entity
//! components/lifecycle so `kiln why` attributes mutations to the exact script entity and label.
//!
//! Scratch buffers live in [`CausalScratch`] (lazily allocated inside `ScriptStepScratch` only
//! when causal recording is enabled) so multi-entity causal ticks reuse diff tables, world
//! snapshots, and pointer-formatting buffers instead of reallocating per entity.

use super::{ScriptState, ScriptValue};
use engine_core::{
    CausalScriptExecution, CausalScriptMutation, EngineWorld, causal_trace::escape_pointer_segment,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_SCRIPT_DIFF_ENTITIES: usize = 256;
const MAX_MUTATIONS_PER_SCRIPT: usize = 64;

/// Reusable scratch storage for causal provenance recording.
///
/// Allocated lazily only when `world.is_causal_recording()` is `true`, keeping
/// steady-state non-causal ticks at zero overhead.
#[derive(Default)]
pub(crate) struct CausalScratch {
    entity_label: Option<String>,
    before_globals: BTreeMap<String, ScriptValue>,
    before_entity_vars: BTreeMap<String, BTreeMap<String, ScriptValue>>,
    signals_len: usize,
    events_len: usize,
    cues_len: usize,
    before_world_entities: BTreeMap<String, Value>,
    after_world_entities: BTreeMap<String, Value>,
    var_entity_keys: Vec<String>,
    full_world_scan: bool,
    has_carried_world_snapshot: bool,
}

impl CausalScratch {
    /// Reset per-tick carry-over state before iterating scripted entities.
    pub(crate) fn begin_tick(&mut self) {
        self.has_carried_world_snapshot = false;
        self.before_world_entities.clear();
        self.after_world_entities.clear();
    }

    /// Clear transient entries at the end of a tick while retaining vector capacities.
    pub(crate) fn reset_and_cap(&mut self) {
        self.entity_label = None;
        self.before_globals.clear();
        self.before_entity_vars.clear();
        self.before_world_entities.clear();
        self.after_world_entities.clear();
        self.var_entity_keys.clear();
        if self.var_entity_keys.capacity() > 64 {
            self.var_entity_keys.shrink_to_fit();
        }
        self.has_carried_world_snapshot = false;
    }

    pub(crate) fn capture(&mut self, world: &EngineWorld, state: &ScriptState, entity_id: &str) {
        self.entity_label = world.label(entity_id).map(str::to_owned);
        let full_world_scan = world.entity_count() <= MAX_SCRIPT_DIFF_ENTITIES;
        if !(full_world_scan && self.has_carried_world_snapshot && self.full_world_scan) {
            snapshot_world_entities_into(
                world,
                entity_id,
                full_world_scan,
                &mut self.before_world_entities,
            );
        }
        self.full_world_scan = full_world_scan;
        self.has_carried_world_snapshot = false;

        self.before_globals.clear();
        for (k, v) in &state.globals {
            self.before_globals.insert(k.clone(), v.clone());
        }
        self.before_entity_vars.clear();
        for (eid, vars) in &state.entity_vars {
            self.before_entity_vars.insert(eid.clone(), vars.clone());
        }
        self.signals_len = state.next_tick_signals.len();
        self.events_len = state.last_events.len();
        self.cues_len = state.last_cues.len();
    }

    pub(crate) fn finish(
        &mut self,
        world: &EngineWorld,
        state: &ScriptState,
        entity_id: &str,
        fuel_used: u32,
        error: Option<String>,
        despawn_requested: bool,
    ) -> CausalScriptExecution {
        let mut mutations = Vec::new();

        // 1. Diff ScriptState::globals
        for (key, after_val) in &state.globals {
            let before_val = self.before_globals.get(key);
            if before_val != Some(after_val) && mutations.len() < MAX_MUTATIONS_PER_SCRIPT {
                mutations.push(CausalScriptMutation {
                    op: "set_global".into(),
                    pointer: format!(
                        "/resources/engine.script_state@1/globals/{}",
                        escape_pointer_segment(key)
                    ),
                    before: before_val.and_then(|v| serde_json::to_value(v).ok()),
                    after: serde_json::to_value(after_val).ok(),
                    detail: Some(format!("global '{key}'")),
                });
            }
        }
        for (key, before_val) in &self.before_globals {
            if !state.globals.contains_key(key) && mutations.len() < MAX_MUTATIONS_PER_SCRIPT {
                mutations.push(CausalScriptMutation {
                    op: "remove_global".into(),
                    pointer: format!(
                        "/resources/engine.script_state@1/globals/{}",
                        escape_pointer_segment(key)
                    ),
                    before: serde_json::to_value(before_val).ok(),
                    after: None,
                    detail: Some(format!("removed global '{key}'")),
                });
            }
        }

        // 2. Diff ScriptState::entity_vars using sorted, deduplicated pooled Vec instead of BTreeSet.
        self.var_entity_keys.clear();
        for eid in self.before_entity_vars.keys() {
            self.var_entity_keys.push(eid.clone());
        }
        for eid in state.entity_vars.keys() {
            if !self.before_entity_vars.contains_key(eid) {
                self.var_entity_keys.push(eid.clone());
            }
        }
        if despawn_requested
            && !self.before_entity_vars.contains_key(entity_id)
            && !state.entity_vars.contains_key(entity_id)
        {
            self.var_entity_keys.push(entity_id.to_owned());
        }
        self.var_entity_keys.sort();
        self.var_entity_keys.dedup();

        let empty = BTreeMap::new();
        for eid in &self.var_entity_keys {
            let before_map = self.before_entity_vars.get(eid.as_str());
            let after_map = state.entity_vars.get(eid.as_str());
            if before_map == after_map {
                continue;
            }
            let bmap = before_map.unwrap_or(&empty);
            let amap = after_map.unwrap_or(&empty);
            for (key, after_val) in amap {
                let before_val = bmap.get(key);
                if before_val != Some(after_val) && mutations.len() < MAX_MUTATIONS_PER_SCRIPT {
                    mutations.push(CausalScriptMutation {
                        op: "set_var".into(),
                        pointer: format!(
                            "/resources/engine.script_state@1/entity_vars/{}/{}",
                            escape_pointer_segment(eid),
                            escape_pointer_segment(key)
                        ),
                        before: before_val.and_then(|v| serde_json::to_value(v).ok()),
                        after: serde_json::to_value(after_val).ok(),
                        detail: Some(format!("var '{key}' on {eid}")),
                    });
                }
            }
            for (key, before_val) in bmap {
                if !amap.contains_key(key) && mutations.len() < MAX_MUTATIONS_PER_SCRIPT {
                    mutations.push(CausalScriptMutation {
                        op: "remove_var".into(),
                        pointer: format!(
                            "/resources/engine.script_state@1/entity_vars/{}/{}",
                            escape_pointer_segment(eid),
                            escape_pointer_segment(key)
                        ),
                        before: serde_json::to_value(before_val).ok(),
                        after: None,
                        detail: Some(format!("removed var '{key}' on {eid}")),
                    });
                }
            }
        }

        // 3. Signals, events, audio cues emitted by this entity
        if state.next_tick_signals.len() > self.signals_len {
            for sig in &state.next_tick_signals[self.signals_len..] {
                if mutations.len() >= MAX_MUTATIONS_PER_SCRIPT {
                    break;
                }
                mutations.push(CausalScriptMutation {
                    op: "emit_signal".into(),
                    pointer: "/resources/engine.script_state@1/next_tick_signals".into(),
                    before: None,
                    after: Some(json!(sig)),
                    detail: Some(format!("signal '{sig}'")),
                });
            }
        }
        if state.last_events.len() > self.events_len {
            for ev in &state.last_events[self.events_len..] {
                if mutations.len() >= MAX_MUTATIONS_PER_SCRIPT {
                    break;
                }
                mutations.push(CausalScriptMutation {
                    op: "emit_event".into(),
                    pointer: "/resources/engine.script_state@1/last_events".into(),
                    before: None,
                    after: serde_json::to_value(ev).ok(),
                    detail: Some(format!("event '{}'", ev.name)),
                });
            }
        }
        if state.last_cues.len() > self.cues_len {
            for cue in &state.last_cues[self.cues_len..] {
                if mutations.len() >= MAX_MUTATIONS_PER_SCRIPT {
                    break;
                }
                mutations.push(CausalScriptMutation {
                    op: "play_cue".into(),
                    pointer: "/resources/engine.script_state@1/last_cues".into(),
                    before: None,
                    after: Some(json!(cue.cue)),
                    detail: Some(format!("cue '{}'", cue.cue)),
                });
            }
        }

        // 4. Diff world entities & components mutated by this script
        snapshot_world_entities_into(
            world,
            entity_id,
            self.full_world_scan,
            &mut self.after_world_entities,
        );
        for (eid, after_def) in &self.after_world_entities {
            if mutations.len() >= MAX_MUTATIONS_PER_SCRIPT {
                break;
            }
            match self.before_world_entities.get(eid) {
                None => {
                    mutations.push(CausalScriptMutation {
                        op: "spawn_entity".into(),
                        pointer: format!("/scene/entities/{}", escape_pointer_segment(eid)),
                        before: None,
                        after: Some(after_def.clone()),
                        detail: after_def
                            .get("label")
                            .and_then(Value::as_str)
                            .map(|l| format!("spawned '{l}'")),
                    });
                }
                Some(before_def) if before_def != after_def => {
                    diff_entity_components(eid, before_def, after_def, &mut mutations);
                }
                _ => {}
            }
        }
        for (eid, before_def) in &self.before_world_entities {
            if mutations.len() >= MAX_MUTATIONS_PER_SCRIPT {
                break;
            }
            if !self.after_world_entities.contains_key(eid) {
                mutations.push(CausalScriptMutation {
                    op: if eid == entity_id && despawn_requested {
                        "despawn_self".into()
                    } else {
                        "despawn_entity".into()
                    },
                    pointer: format!("/scene/entities/{}", escape_pointer_segment(eid)),
                    before: Some(before_def.clone()),
                    after: None,
                    detail: before_def
                        .get("label")
                        .and_then(Value::as_str)
                        .map(|l| format!("despawned '{l}'")),
                });
            }
        }

        // Carry the post-entity full world snapshot forward as the next entity's pre-snapshot,
        // halving world snapshot reads on multi-entity causal ticks.
        if self.full_world_scan {
            std::mem::swap(
                &mut self.before_world_entities,
                &mut self.after_world_entities,
            );
            self.after_world_entities.clear();
            self.has_carried_world_snapshot = true;
        }

        CausalScriptExecution {
            entity_id: entity_id.to_owned(),
            entity_label: self.entity_label.take(),
            fuel_used,
            mutations,
            error,
        }
    }
}

fn snapshot_world_entities_into(
    world: &EngineWorld,
    entity_id: &str,
    full_scan: bool,
    out: &mut BTreeMap<String, Value>,
) {
    out.clear();
    if full_scan {
        if let Ok(Some(Value::Object(map))) = world.read_snapshot_pointer("/scene/entities") {
            for (id, val) in map {
                out.insert(id, val);
            }
        }
    } else if let Ok(Some(val)) = world.read_snapshot_pointer(&format!(
        "/scene/entities/{}",
        escape_pointer_segment(entity_id)
    )) {
        out.insert(entity_id.to_owned(), val);
    }
}

fn diff_entity_components(
    entity_id: &str,
    before_def: &Value,
    after_def: &Value,
    out: &mut Vec<CausalScriptMutation>,
) {
    let before_comps = before_def.get("components").and_then(Value::as_object);
    let after_comps = after_def.get("components").and_then(Value::as_object);
    if let (Some(b), Some(a)) = (before_comps, after_comps) {
        for (comp, aval) in a {
            if out.len() >= MAX_MUTATIONS_PER_SCRIPT {
                break;
            }
            let bval = b.get(comp);
            if bval == Some(aval) {
                continue;
            }
            let comp_ptr = format!(
                "/scene/entities/{}/components/{}",
                escape_pointer_segment(entity_id),
                escape_pointer_segment(comp)
            );
            // Emit field-level diffs when both before and after are JSON objects (e.g. transform3d.translation).
            if let (Some(Value::Object(bo)), Some(Value::Object(ao))) = (bval, Some(aval)) {
                let mut pushed_field = false;
                for (field, af) in ao {
                    if out.len() >= MAX_MUTATIONS_PER_SCRIPT {
                        break;
                    }
                    let bf = bo.get(field);
                    if bf != Some(af) {
                        out.push(CausalScriptMutation {
                            op: infer_component_op(comp, Some(field)),
                            pointer: format!("{comp_ptr}/{}", escape_pointer_segment(field)),
                            before: bf.cloned(),
                            after: Some(af.clone()),
                            detail: Some(format!("{comp}.{field}")),
                        });
                        pushed_field = true;
                    }
                }
                if !pushed_field {
                    out.push(CausalScriptMutation {
                        op: infer_component_op(comp, None),
                        pointer: comp_ptr,
                        before: bval.cloned(),
                        after: Some(aval.clone()),
                        detail: Some(comp.clone()),
                    });
                }
            } else {
                out.push(CausalScriptMutation {
                    op: infer_component_op(comp, None),
                    pointer: comp_ptr,
                    before: bval.cloned(),
                    after: Some(aval.clone()),
                    detail: Some(comp.clone()),
                });
            }
        }
    }
}

fn infer_component_op(component: &str, field: Option<&str>) -> String {
    match (component, field) {
        ("engine.transform3d@1", Some("translation")) => "set_pos".into(),
        ("engine.transform3d@1", Some("rotation")) => "set_rotation".into(),
        ("engine.transform3d@1", Some("scale")) => "set_scale".into(),
        ("engine.material@1", Some("emissive")) => "set_emissive".into(),
        ("engine.material@1" | "engine.shape@1", Some("color")) => "set_color".into(),
        ("engine.sprite@1", Some("tint")) => "set_sprite_tint".into(),
        ("engine.activation@1", _) => "set_active".into(),
        ("engine.ui_text@1" | "engine.ui_element@1", _) => "set_ui_text".into(),
        _ => "mutate_component".into(),
    }
}
