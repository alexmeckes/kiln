//! Opt-in causal provenance recording for a single fixed simulation tick.
//!
//! Disabled by default (`EngineWorld::causal_recorder` is `None`), adding zero
//! overhead and zero impact on `state_hash()`, checkpoints, or snapshots.
//! When enabled via [`Engine::step_causal`], every kernel boundary and scheduled
//! system executes serially in exact deterministic registration order and records
//! before/after diffs on the target snapshot pointer, emitted events, typed
//! message activity, deferred command enqueue/flush operations, script VM
//! entity executions, and upstream component/resource changes.

use crate::*;

const MAX_STATE_CHANGES_PER_BOUNDARY: usize = 32;
const MAX_FULL_DIFF_ENTITIES: usize = 256;

/// Active non-zero inputs and messages applied to a traced tick.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CausalInputFrame {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<InputMessage>,
    pub gameplay_admitted: bool,
}

/// Before/after diff of a watched RFC 6901 snapshot JSON pointer across one boundary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PointerDiff {
    pub pointer: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub changed: bool,
}

/// Typed message channel activity observed during a boundary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CausalMessageActivity {
    pub channel: String,
    pub kind: String,
    pub sequences: Vec<u64>,
    pub count: usize,
}

/// Entity + component target affected by a deferred command or state write.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CausalComponentRef {
    pub entity_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_label: Option<String>,
    pub component: String,
}

/// Deferred command enqueued or applied during a boundary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CausalDeferredCommand {
    pub command_id: u64,
    pub owner_entity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_label: Option<String>,
    pub owner_generation: u64,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub despawned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inserted_components: Vec<CausalComponentRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_components: Vec<CausalComponentRef>,
}

/// Individual mutation executed by an `engine.script@1` host call.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CausalScriptMutation {
    pub op: String,
    pub pointer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Per-entity execution trace emitted by `features.script_vm` during causal recording.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CausalScriptExecution {
    pub entity_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_label: Option<String>,
    pub fuel_used: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutations: Vec<CausalScriptMutation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Compact record of an upstream component, resource, or structural change within a boundary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CausalStateChange {
    pub kind: String,
    pub pointer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_label: Option<String>,
    pub name: String,
}

/// One ordered execution boundary inside a single traced tick.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CausalBoundaryRecord {
    pub step_index: usize,
    pub phase: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_writes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_change: Option<PointerDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events_emitted: Vec<GameEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages_emitted: Vec<CausalMessageActivity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages_consumed: Vec<CausalMessageActivity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred_commands_enqueued: Vec<CausalDeferredCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred_commands_applied: Vec<CausalDeferredCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script_executions: Vec<CausalScriptExecution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state_changes: Vec<CausalStateChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
}

/// Complete opt-in causal trace for one fixed simulation tick.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CausalTickTrace {
    pub tick_before: u64,
    pub tick_after: u64,
    pub target_pointer: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub changed: bool,
    pub input_frame: CausalInputFrame,
    pub boundaries: Vec<CausalBoundaryRecord>,
}

/// Ephemeral per-boundary accumulator attached to `EngineWorld` ONLY during `Engine::step_causal`.
#[derive(Clone, Debug, Default)]
pub(crate) struct ActiveCausalRecorder {
    pub(crate) messages_emitted: Vec<CausalMessageActivity>,
    pub(crate) messages_consumed: Vec<CausalMessageActivity>,
    pub(crate) deferred_commands_enqueued: Vec<CausalDeferredCommand>,
    pub(crate) deferred_commands_applied: Vec<CausalDeferredCommand>,
    pub(crate) script_executions: Vec<CausalScriptExecution>,
}

impl ActiveCausalRecorder {
    pub(crate) fn clear_boundary(&mut self) {
        self.messages_emitted.clear();
        self.messages_consumed.clear();
        self.deferred_commands_enqueued.clear();
        self.deferred_commands_applied.clear();
        self.script_executions.clear();
    }
}

/// Compare two optional JSON values with Kiln's numeric semantics (`0 == 0.0`).
pub fn optional_values_equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => crate::system_watch::equal_value(a, b),
        _ => false,
    }
}

/// Escape one RFC 6901 JSON pointer segment (`~` -> `~0`, `/` -> `~1`).
pub fn escape_pointer_segment(segment: &str) -> String {
    if !segment.contains('~') && !segment.contains('/') {
        return segment.to_owned();
    }
    let mut out = String::with_capacity(segment.len() + 4);
    for ch in segment.chars() {
        match ch {
            '~' => out.push_str("~0"),
            '/' => out.push_str("~1"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_pointer_segment(segment: &str) -> Result<String, String> {
    if !segment.contains('~') {
        return Ok(segment.to_owned());
    }
    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' {
            match chars.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                _ => {
                    return Err(format!(
                        "Invalid RFC 6901 escape in pointer segment '{segment}'"
                    ));
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// Parse an RFC 6901 JSON pointer into unescaped path segments.
pub fn parse_pointer_segments(pointer: &str) -> Result<Vec<String>, String> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    if !pointer.starts_with('/') {
        return Err(format!(
            "JSON pointer '{pointer}' must be empty or start with '/'"
        ));
    }
    pointer[1..]
        .split('/')
        .map(unescape_pointer_segment)
        .collect()
}

fn join_subpointer(segments: &[String]) -> String {
    if segments.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for seg in segments {
        out.push('/');
        out.push_str(&escape_pointer_segment(seg));
    }
    out
}

/// Read an arbitrary RFC 6901 snapshot JSON pointer directly from `EngineWorld`
/// without serializing the entire world on targeted component/resource paths.
pub fn read_snapshot_pointer(world: &EngineWorld, pointer: &str) -> Result<Option<Value>, String> {
    let segments = parse_pointer_segments(pointer)?;
    if segments.is_empty() {
        return Ok(None);
    }
    match segments[0].as_str() {
        "tick" if segments.len() == 1 => Ok(Some(json!(world.tick))),
        "seed" if segments.len() == 1 => Ok(Some(json!(world.seed))),
        "events" => {
            let encoded = serde_json::to_value(&world.events).map_err(|e| e.to_string())?;
            let sub = join_subpointer(&segments[1..]);
            Ok(encoded.pointer(&sub).cloned())
        }
        "resources" => {
            if segments.len() == 1 {
                let resources = world.resource_values()?;
                return Ok(Some(
                    serde_json::to_value(&resources).map_err(|e| e.to_string())?,
                ));
            }
            let res_name = &segments[1];
            let Some(binding) = world.registry.resources.get(res_name) else {
                return Ok(None);
            };
            let Some(resource) = world.resources.get(res_name) else {
                return Ok(None);
            };
            let encoded = (binding.encode)(resource.as_ref())?;
            let sub = join_subpointer(&segments[2..]);
            Ok(encoded.pointer(&sub).cloned())
        }
        "scene" => {
            if segments.len() == 1 {
                let scene = world.scene()?;
                return Ok(Some(
                    serde_json::to_value(&scene).map_err(|e| e.to_string())?,
                ));
            }
            match segments[1].as_str() {
                "schema_version" if segments.len() == 2 => Ok(Some(json!(1u32))),
                "id" if segments.len() == 2 => Ok(Some(json!(world.scene_id))),
                "label" if segments.len() == 2 => Ok(Some(json!(world.scene_label))),
                "entities" => {
                    if segments.len() == 2 {
                        let scene = world.scene()?;
                        return Ok(Some(
                            serde_json::to_value(&scene.entities).map_err(|e| e.to_string())?,
                        ));
                    }
                    let entity_id = &segments[2];
                    let Some(meta) = world.entities.get(entity_id) else {
                        return Ok(None);
                    };
                    if segments.len() == 3 {
                        let def = encode_single_entity(world, meta)?;
                        return Ok(Some(serde_json::to_value(&def).map_err(|e| e.to_string())?));
                    }
                    match segments[3].as_str() {
                        "label" if segments.len() == 4 => Ok(Some(json!(meta.label))),
                        "parent" if segments.len() == 4 => Ok(Some(match &meta.parent {
                            Some(parent) => json!(parent),
                            None => Value::Null,
                        })),
                        "components" => {
                            if segments.len() == 4 {
                                let def = encode_single_entity(world, meta)?;
                                return Ok(Some(
                                    serde_json::to_value(&def.components)
                                        .map_err(|e| e.to_string())?,
                                ));
                            }
                            let comp_name = &segments[4];
                            let value =
                                if let Some(binding) = world.registry.components.get(comp_name) {
                                    (binding.encode)(&world.ecs, meta.entity)?
                                } else {
                                    None
                                };
                            let Some(encoded) = value else {
                                return Ok(None);
                            };
                            let sub = join_subpointer(&segments[5..]);
                            Ok(encoded.pointer(&sub).cloned())
                        }
                        _ => Ok(None),
                    }
                }
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

fn encode_single_entity(world: &EngineWorld, meta: &EntityMeta) -> Result<EntityDef, String> {
    let mut components = BTreeMap::new();
    for (name, binding) in &world.registry.components {
        if let Some(value) = (binding.encode)(&world.ecs, meta.entity)? {
            components.insert(name.clone(), value);
        }
    }
    Ok(EntityDef {
        label: meta.label.clone(),
        parent: meta.parent.clone(),
        components,
    })
}

/// Read an arbitrary RFC 6901 snapshot JSON pointer from `Engine` (including
/// `/fault`, `/scene_revision`, `/state_hash`, `/entities/...`, and all world paths).
pub fn read_engine_snapshot_pointer(
    engine: &Engine,
    pointer: &str,
) -> Result<Option<Value>, String> {
    let segments = parse_pointer_segments(pointer)?;
    if segments.is_empty() {
        let snap = engine.snapshot()?;
        return Ok(Some(
            serde_json::to_value(&snap).map_err(|e| e.to_string())?,
        ));
    }
    match segments[0].as_str() {
        "fault" if segments.len() == 1 => Ok(Some(match &engine.fault {
            Some(f) => json!(f),
            None => Value::Null,
        })),
        "scene_revision" if segments.len() == 1 => Ok(Some(json!(engine.source_revision))),
        "state_hash" if segments.len() == 1 => Ok(Some(json!(engine.state_hash()?))),
        "entities" => {
            let presentation =
                serde_json::to_value(engine.presentation()).map_err(|e| e.to_string())?;
            let sub = join_subpointer(&segments[1..]);
            Ok(presentation.pointer(&sub).cloned())
        }
        _ => read_snapshot_pointer(&engine.world, pointer),
    }
}

/// Lightweight state baseline captured per boundary during `Engine::step_causal`
/// to detect upstream component/resource/structural changes without touching `bevy_ecs` ticks.
#[derive(Default)]
struct StateBaseline {
    resources: BTreeMap<String, Value>,
    entities: BTreeMap<String, BTreeMap<String, Value>>,
    full_entity_scan: bool,
    tracked_entities: BTreeSet<String>,
}

impl StateBaseline {
    fn capture(world: &EngineWorld, target_entity: Option<&str>) -> Self {
        let full_entity_scan = world.entities.len() <= MAX_FULL_DIFF_ENTITIES;
        let mut tracked_entities = BTreeSet::new();
        if let Some(id) = target_entity {
            tracked_entities.insert(id.to_owned());
        }
        let resources = snapshot_resources(world);
        let entities = snapshot_entities(world, full_entity_scan, &tracked_entities);
        Self {
            resources,
            entities,
            full_entity_scan,
            tracked_entities,
        }
    }

    fn diff_and_update(&mut self, world: &EngineWorld) -> Vec<CausalStateChange> {
        let mut changes = Vec::new();
        let next_resources = snapshot_resources(world);
        for (name, next_val) in &next_resources {
            let changed = self
                .resources
                .get(name)
                .is_none_or(|prev| !crate::system_watch::equal_value(prev, next_val));
            if changed && changes.len() < MAX_STATE_CHANGES_PER_BOUNDARY {
                changes.push(CausalStateChange {
                    kind: "resource".into(),
                    pointer: format!("/resources/{}", escape_pointer_segment(name)),
                    entity_id: None,
                    entity_label: None,
                    name: name.clone(),
                });
            }
        }
        self.resources = next_resources;

        let next_entities = snapshot_entities(world, self.full_entity_scan, &self.tracked_entities);
        // Detect spawned / modified entities and components
        for (entity_id, next_comps) in &next_entities {
            let label = world.label(entity_id).map(str::to_owned);
            match self.entities.get(entity_id) {
                None => {
                    if changes.len() < MAX_STATE_CHANGES_PER_BOUNDARY {
                        changes.push(CausalStateChange {
                            kind: "entity_spawned".into(),
                            pointer: format!(
                                "/scene/entities/{}",
                                escape_pointer_segment(entity_id)
                            ),
                            entity_id: Some(entity_id.clone()),
                            entity_label: label,
                            name: entity_id.clone(),
                        });
                    }
                }
                Some(prev_comps) => {
                    for (comp_name, next_val) in next_comps {
                        let changed = prev_comps
                            .get(comp_name)
                            .is_none_or(|prev| !crate::system_watch::equal_value(prev, next_val));
                        if changed && changes.len() < MAX_STATE_CHANGES_PER_BOUNDARY {
                            changes.push(CausalStateChange {
                                kind: "component".into(),
                                pointer: format!(
                                    "/scene/entities/{}/components/{}",
                                    escape_pointer_segment(entity_id),
                                    escape_pointer_segment(comp_name)
                                ),
                                entity_id: Some(entity_id.clone()),
                                entity_label: label.clone(),
                                name: comp_name.clone(),
                            });
                        }
                    }
                    for comp_name in prev_comps.keys() {
                        if !next_comps.contains_key(comp_name)
                            && changes.len() < MAX_STATE_CHANGES_PER_BOUNDARY
                        {
                            changes.push(CausalStateChange {
                                kind: "component_removed".into(),
                                pointer: format!(
                                    "/scene/entities/{}/components/{}",
                                    escape_pointer_segment(entity_id),
                                    escape_pointer_segment(comp_name)
                                ),
                                entity_id: Some(entity_id.clone()),
                                entity_label: label.clone(),
                                name: comp_name.clone(),
                            });
                        }
                    }
                }
            }
        }
        // Detect despawned entities
        for entity_id in self.entities.keys() {
            if !next_entities.contains_key(entity_id)
                && changes.len() < MAX_STATE_CHANGES_PER_BOUNDARY
            {
                changes.push(CausalStateChange {
                    kind: "entity_despawned".into(),
                    pointer: format!("/scene/entities/{}", escape_pointer_segment(entity_id)),
                    entity_id: Some(entity_id.clone()),
                    entity_label: None,
                    name: entity_id.clone(),
                });
            }
        }
        self.entities = next_entities;
        changes
    }
}

fn snapshot_resources(world: &EngineWorld) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for (name, binding) in &world.registry.resources {
        if let Some(res) = world.resources.get(name)
            && let Ok(val) = (binding.encode)(res.as_ref())
        {
            out.insert(name.clone(), val);
        }
    }
    out
}

fn snapshot_entities(
    world: &EngineWorld,
    full_scan: bool,
    tracked: &BTreeSet<String>,
) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    if full_scan {
        for (id, meta) in &world.entities {
            if let Ok(def) = encode_single_entity(world, meta) {
                out.insert(id.clone(), def.components);
            }
        }
    } else {
        for id in tracked {
            if let Some(meta) = world.entities.get(id)
                && let Ok(def) = encode_single_entity(world, meta)
            {
                out.insert(id.clone(), def.components);
            }
        }
    }
    out
}

fn target_entity_from_pointer(pointer: &str) -> Option<String> {
    let segs = parse_pointer_segments(pointer).ok()?;
    if segs.len() >= 3 && segs[0] == "scene" && segs[1] == "entities" {
        Some(segs[2].clone())
    } else {
        None
    }
}

/// Orchestrates opt-in causal boundary collection across a single `Engine::step_inner`.
pub(crate) struct CausalStepCollector {
    tick_before: u64,
    target_pointer: String,
    tick_initial_value: Option<Value>,
    current_value: Option<Value>,
    input_frame: CausalInputFrame,
    baseline: StateBaseline,
    boundaries: Vec<CausalBoundaryRecord>,
}

impl CausalStepCollector {
    pub(crate) fn begin(engine: &mut Engine, target_pointer: &str, input: &InputState) -> Self {
        let tick_before = engine.world.tick;
        let initial = read_engine_snapshot_pointer(engine, target_pointer)
            .ok()
            .flatten();
        let target_entity = target_entity_from_pointer(target_pointer);
        let baseline = StateBaseline::capture(&engine.world, target_entity.as_deref());
        let actions: BTreeMap<String, f32> = input
            .actions
            .iter()
            .filter(|(_, v)| **v != 0.0)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        engine.world.causal_recorder = Some(ActiveCausalRecorder::default());
        Self {
            tick_before,
            target_pointer: target_pointer.to_owned(),
            tick_initial_value: initial.clone(),
            current_value: initial,
            input_frame: CausalInputFrame {
                actions,
                messages: input.messages.clone(),
                gameplay_admitted: true,
            },
            baseline,
            boundaries: Vec::new(),
        }
    }

    pub(crate) fn set_gameplay_admitted(&mut self, admitted: bool) {
        self.input_frame.gameplay_admitted = admitted;
    }

    pub(crate) fn prepare_boundary(&mut self, world: &mut EngineWorld) {
        if let Some(rec) = &mut world.causal_recorder {
            rec.clear_boundary();
        }
        world.trace_events = Some(Vec::new());
        world.trace_events_dropped = 0;
    }

    pub(crate) fn record_kernel_boundary(
        &mut self,
        world: &mut EngineWorld,
        phase: &str,
        fault: Option<String>,
    ) {
        let after = read_snapshot_pointer(world, &self.target_pointer)
            .ok()
            .flatten();
        let changed = !optional_values_equal(self.current_value.as_ref(), after.as_ref());
        let events_emitted = world.trace_events.take().unwrap_or_default();
        let (msgs_out, msgs_in, def_enq, def_app, scripts) = drain_recorder(world);
        let state_changes = self.baseline.diff_and_update(world);
        let has_activity = changed
            || !events_emitted.is_empty()
            || !msgs_out.is_empty()
            || !msgs_in.is_empty()
            || !def_enq.is_empty()
            || !def_app.is_empty()
            || !scripts.is_empty()
            || !state_changes.is_empty()
            || fault.is_some();
        if has_activity {
            let step_index = self.boundaries.len();
            let before = std::mem::replace(&mut self.current_value, after.clone());
            self.boundaries.push(CausalBoundaryRecord {
                step_index,
                phase: phase.to_owned(),
                name: phase.to_owned(),
                declared_reads: Vec::new(),
                declared_writes: Vec::new(),
                target_change: Some(PointerDiff {
                    pointer: self.target_pointer.clone(),
                    before,
                    after,
                    changed,
                }),
                events_emitted,
                messages_emitted: msgs_out,
                messages_consumed: msgs_in,
                deferred_commands_enqueued: def_enq,
                deferred_commands_applied: def_app,
                script_executions: scripts,
                state_changes,
                fault,
            });
        }
    }

    pub(crate) fn record_system_boundary(
        &mut self,
        world: &mut EngineWorld,
        descriptor: &SystemDescriptor,
        events_emitted: Vec<GameEvent>,
        fault: Option<String>,
    ) {
        let after = read_snapshot_pointer(world, &self.target_pointer)
            .ok()
            .flatten();
        let changed = !optional_values_equal(self.current_value.as_ref(), after.as_ref());
        let (msgs_out, msgs_in, def_enq, def_app, scripts) = drain_recorder(world);
        let state_changes = self.baseline.diff_and_update(world);
        let step_index = self.boundaries.len();
        let before = std::mem::replace(&mut self.current_value, after.clone());
        self.boundaries.push(CausalBoundaryRecord {
            step_index,
            phase: "system".into(),
            name: descriptor.name.clone(),
            declared_reads: descriptor.reads.clone(),
            declared_writes: descriptor.writes.clone(),
            target_change: Some(PointerDiff {
                pointer: self.target_pointer.clone(),
                before,
                after,
                changed,
            }),
            events_emitted,
            messages_emitted: msgs_out,
            messages_consumed: msgs_in,
            deferred_commands_enqueued: def_enq,
            deferred_commands_applied: def_app,
            script_executions: scripts,
            state_changes,
            fault,
        });
    }

    pub(crate) fn finish(self, engine: &mut Engine) -> CausalTickTrace {
        engine.world.causal_recorder = None;
        engine.world.trace_events = None;
        let final_value = read_engine_snapshot_pointer(engine, &self.target_pointer)
            .ok()
            .flatten();
        let changed =
            !optional_values_equal(self.tick_initial_value.as_ref(), final_value.as_ref());
        CausalTickTrace {
            tick_before: self.tick_before,
            tick_after: engine.world.tick,
            target_pointer: self.target_pointer,
            before: self.tick_initial_value,
            after: final_value,
            changed,
            input_frame: self.input_frame,
            boundaries: self.boundaries,
        }
    }
}

fn drain_recorder(
    world: &mut EngineWorld,
) -> (
    Vec<CausalMessageActivity>,
    Vec<CausalMessageActivity>,
    Vec<CausalDeferredCommand>,
    Vec<CausalDeferredCommand>,
    Vec<CausalScriptExecution>,
) {
    if let Some(rec) = &mut world.causal_recorder {
        (
            std::mem::take(&mut rec.messages_emitted),
            std::mem::take(&mut rec.messages_consumed),
            std::mem::take(&mut rec.deferred_commands_enqueued),
            std::mem::take(&mut rec.deferred_commands_applied),
            std::mem::take(&mut rec.script_executions),
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
    }
}
