//! Retroactive causal provenance analyzer backing `kiln why`, MCP `kiln_why`,
//! and debugger `"operation": "explain"`.
//!
//! Given a scene (or scenario), a target tick `T`, and an RFC 6901 snapshot JSON
//! pointer `P`:
//! 1. Replays deterministically up to tick `T` with zero instrumentation.
//! 2. Checks whether `P` changed on tick `T`; if not, retroactively walks back
//!    within `--lookback` (default 120 ticks) to locate the exact transition tick
//!    `T_changed <= T` where `P` transitioned to its value at `T`.
//! 3. Restores the nearest sparse checkpoint before `T_changed`, runs a single
//!    instrumented [`Engine::step_causal`] pass on `T_changed`, and returns the
//!    structured causal chain (exact writer system/script/deferred_command/input,
//!    triggers, upstream state changes, multi-hop chain, and a concise summary).

use crate::{CliError, debug::types::*, scenario::PlaytestScenario};
use clap::Args;
use engine_core::{
    CausalBoundaryRecord, CausalDeferredCommand, CausalScriptExecution, CausalScriptMutation,
    CausalTickTrace, Checkpoint, Engine, EngineBuilder, FastSnapshot, InputState, Plugin,
    causal_trace::{optional_values_equal, parse_pointer_segments},
};
use engine_model::Scene;
use engine_runtime::Simulation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const DEFAULT_LOOKBACK: usize = 120;
pub const MAX_LOOKBACK: usize = 10_000;
pub const DEFAULT_DEPTH: usize = 2;
pub const MAX_DEPTH: usize = 8;
pub const DEFAULT_TIMEOUT_MS: u64 = 5_000;

pub fn default_lookback() -> usize {
    DEFAULT_LOOKBACK
}
pub fn default_depth() -> usize {
    DEFAULT_DEPTH
}
pub fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

#[derive(Clone, Debug, Args)]
pub struct WhyArgs {
    /// Project directory containing `engine.toml` or scene files (defaults to `.`).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene` if `--scenario` is omitted).
    #[arg(long)]
    pub scene: Option<String>,
    /// Project-relative scenario JSON path (provides scene, seed, actions, and default tick).
    #[arg(long)]
    pub scenario: Option<String>,
    /// Target input boundary. Defaults to the end of the scenario. Reports also show the actual simulation tick.
    #[arg(long)]
    pub tick: Option<u64>,
    /// RFC 6901 snapshot JSON pointer (e.g. `/scene/entities/<uuid>/components/engine.transform3d@1/translation/0` or `/resources/engine.script_state@1/globals/hp`).
    #[arg(long)]
    pub pointer: String,
    /// Optional RNG seed override (defaults to scenario seed or `1`).
    #[arg(long)]
    pub seed: Option<u64>,
    /// Maximum ticks to walk backward if `pointer` did not change on `tick` (default 120).
    #[arg(long, default_value_t = DEFAULT_LOOKBACK)]
    pub lookback: usize,
    /// Maximum causal hops to trace (default 2, range 1..=8).
    #[arg(long, default_value_t = DEFAULT_DEPTH)]
    pub depth: usize,
    /// Subprocess worker deadline in milliseconds when executing a built game binary.
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_MS)]
    pub timeout_ms: u64,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WhyRequest {
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub scenario: Option<String>,
    #[serde(default)]
    pub tick: Option<u64>,
    pub pointer: String,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default = "default_lookback")]
    pub lookback: usize,
    #[serde(default = "default_depth")]
    pub depth: usize,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

/// Serialized worker payload for running causal explanation inside a pinned game binary.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExplainWorkerRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playtest: Option<PlaytestScenario>,
    pub tick: u64,
    pub pointer: String,
    #[serde(default = "default_lookback")]
    pub lookback: usize,
    #[serde(default = "default_depth")]
    pub depth: usize,
}

pub fn validate_explain_params(
    pointer: &str,
    lookback: usize,
    depth: usize,
) -> Result<(), CliError> {
    if pointer.is_empty() {
        return Err(CliError::new(
            "invalid_why_options",
            "pointer must be a non-empty RFC 6901 JSON pointer (e.g. /resources/... or /scene/entities/...)",
            json!({ "pointer": pointer }),
        ));
    }
    parse_pointer_segments(pointer)
        .map_err(|msg| CliError::new("invalid_why_options", msg, json!({ "pointer": pointer })))?;
    if lookback > MAX_LOOKBACK {
        return Err(CliError::new(
            "invalid_why_options",
            format!("lookback must be <= {MAX_LOOKBACK}"),
            json!({ "lookback": lookback, "max_lookback": MAX_LOOKBACK }),
        ));
    }
    if !(1..=MAX_DEPTH).contains(&depth) {
        return Err(CliError::new(
            "invalid_why_options",
            format!("depth must be within 1..={MAX_DEPTH}"),
            json!({ "depth": depth, "range": [1, MAX_DEPTH] }),
        ));
    }
    Ok(())
}

/// Entrypoint invoked by `debug::worker::run` when `WorkerRequest.explain` is `Some`.
pub fn explain_worker(
    request: &WorkerRequest,
    explain: &ExplainWorkerRequest,
) -> Result<Value, CliError> {
    validate_explain_params(&explain.pointer, explain.lookback, explain.depth)?;
    if explain.tick > MAX_TICKS as u64 {
        return Err(crate::debug::error(
            "debug_limit",
            format!("Explain tick must be <= {MAX_TICKS}"),
        ));
    }
    let scene = Simulation::parse_scene(&request.scene.to_string())
        .map_err(|d| crate::debug::error("runtime_error", format!("{d:?}")))?;
    explain_recorded_scene(
        &scene,
        request.seed,
        &request.actions,
        request.device_inputs.as_deref(),
        explain.playtest.as_ref(),
        ExplainQuery {
            target_tick: explain.tick,
            pointer: &explain.pointer,
            lookback: explain.lookback,
            depth: explain.depth,
        },
    )
}

/// Target tick, pointer, and causal traversal bounds for a `why` explanation.
#[derive(Clone, Copy, Debug)]
pub struct ExplainQuery<'a> {
    pub target_tick: u64,
    pub pointer: &'a str,
    pub lookback: usize,
    pub depth: usize,
}

/// Run retroactive causal explanation in-process on an arbitrary parsed `Scene`.
/// Automatically enables `ScriptPlugin` when the scene contains `engine.script@1` entities
/// and no custom application factory is installed.
pub fn explain_scene_in_process(
    scene: &Scene,
    seed: u64,
    actions: &[InputState],
    device_inputs: Option<&[engine_features::InputSample]>,
    query: ExplainQuery<'_>,
) -> Result<Value, CliError> {
    explain_recorded_scene(scene, seed, actions, device_inputs, None, query)
}

/// Recorded controls and hashes use input boundaries. A checkpoint can start at
/// a nonzero tick and a paused input need not advance the simulation at all.
pub fn explain_recorded_scene(
    scene: &Scene,
    seed: u64,
    actions: &[InputState],
    device_inputs: Option<&[engine_features::InputSample]>,
    playtest: Option<&PlaytestScenario>,
    query: ExplainQuery<'_>,
) -> Result<Value, CliError> {
    if let Some(tape) = playtest
        && (device_inputs.is_some()
            || query.target_tick > actions.len() as u64
            || tape.checkpoint.as_ref().is_some_and(|cp| cp.seed != seed))
    {
        return Err(CliError::new(
            "invalid_playtest",
            "The requested seed or input boundary does not match the recording",
            json!({}),
        ));
    }
    let checkpoint = playtest.and_then(|tape| tape.checkpoint.as_ref());
    explain_with_closures(
        || {
            match checkpoint {
                Some(cp) => Simulation::from_checkpoint(scene.clone(), cp.clone()),
                None => Simulation::new(scene.clone(), seed),
            }
            .map(Simulation::into_engine)
        },
        ReplayInputs {
            actions,
            device_inputs,
            playtest,
        },
        query,
    )
}

/// Direct engine-level causal explainer for unit/integration tests and custom `EngineBuilder`s.
pub fn explain_with_engine_factory(
    build_initial: impl Fn() -> Result<Engine, String>,
    _restore_checkpoint: impl Fn(Checkpoint) -> Result<Engine, String>,
    actions: &[InputState],
    target_tick: u64,
    pointer: &str,
    lookback: usize,
    depth: usize,
) -> Result<Value, CliError> {
    validate_explain_params(pointer, lookback, depth)?;
    explain_with_closures(
        build_initial,
        ReplayInputs {
            actions,
            device_inputs: None,
            playtest: None,
        },
        ExplainQuery {
            target_tick,
            pointer,
            lookback,
            depth,
        },
    )
}

fn explain_with_closures(
    build_initial: impl Fn() -> Result<Engine, String>,
    inputs: ReplayInputs<'_>,
    query: ExplainQuery<'_>,
) -> Result<Value, CliError> {
    let ExplainQuery {
        target_tick,
        pointer,
        lookback,
        depth,
    } = query;
    let mut engine = build_initial().map_err(crate::runtime_error)?;
    inputs.boundary(&mut engine, 0)?;
    let initial_tick = engine.tick();
    let from_checkpoint = inputs.playtest.is_some_and(|t| t.checkpoint.is_some());

    if target_tick == 0 {
        let initial = engine
            .read_snapshot_pointer(pointer)
            .map_err(crate::runtime_error)?;
        let summary = format!(
            "Pointer {pointer} holds its initial value ({}) at tick {initial_tick}.",
            format_compact_value(initial.as_ref())
        );
        return Ok(json!({
            "status": "initial_state",
            "target_pointer": pointer,
            "requested_tick": initial_tick, "requested_boundary": 0, "initial_tick": initial_tick,
            "changed_at_tick": null,
            "before": initial,
            "after": initial,
            "writer": {
                "kind": if from_checkpoint { "initial_checkpoint" } else { "initial_scene" },
                "system": null,
                "step_index": null
            },
            "triggers": {
                "inputs": { "actions": {}, "messages": [], "gameplay_admitted": true },
                "events": [],
                "messages_emitted": [],
                "messages_consumed": [],
                "upstream_changes": []
            },
            "causal_chain": [],
            "summary": summary
        }));
    }

    let window_start = target_tick.saturating_sub(lookback as u64);
    let window_len = (target_tick - window_start) as usize;
    let stride = (window_len / 8).max(1) as u64;
    let pre_window_anchor = if depth >= 2 && window_start > 0 {
        Some(window_start.saturating_sub(8))
    } else {
        None
    };

    // 1. Replay uninstrumented from 0..window_start, optionally capturing one typed
    //    `FastSnapshot` 8 ticks before `window_start` so depth>=2 deferred-enqueuer
    //    rewinds also stay O(1) without rebuilding from tick 0.
    let mut sparse_snapshots: Vec<(u64, FastSnapshot)> = Vec::new();
    if pre_window_anchor == Some(0) {
        sparse_snapshots.push((0, engine.fast_snapshot().map_err(crate::runtime_error)?));
    }
    for tick_idx in 0..window_start as usize {
        inputs.step(&mut engine, tick_idx as u64)?;
        let current_tick = tick_idx as u64 + 1;
        if pre_window_anchor == Some(current_tick) && current_tick < window_start {
            sparse_snapshots.push((
                current_tick,
                engine.fast_snapshot().map_err(crate::runtime_error)?,
            ));
        }
    }

    // 2. Replay uninstrumented across [window_start..=target_tick], sampling only `pointer`
    //    and retaining ~10 sparse typed `FastSnapshot`s (~8-160 us each vs 13-19 ms JSON
    //    checkpoints) for O(1) in-place rewind to any transition tick.
    let mut sampled_values: Vec<Option<Value>> = Vec::with_capacity(window_len + 1);
    let window_start_tick = engine.tick();
    let initial_window_val = engine
        .read_snapshot_pointer(pointer)
        .map_err(crate::runtime_error)?;
    sampled_values.push(initial_window_val);
    sparse_snapshots.push((
        window_start,
        engine.fast_snapshot().map_err(crate::runtime_error)?,
    ));

    for tick_idx in window_start..target_tick {
        inputs.step(&mut engine, tick_idx)?;
        let current_tick = tick_idx + 1;
        let val = engine
            .read_snapshot_pointer(pointer)
            .map_err(crate::runtime_error)?;
        sampled_values.push(val);
        if current_tick < target_tick && (current_tick - window_start).is_multiple_of(stride) {
            sparse_snapshots.push((
                current_tick,
                engine.fast_snapshot().map_err(crate::runtime_error)?,
            ));
        }
    }

    let requested_tick = engine.tick();
    let target_value = sampled_values.last().cloned().flatten();

    // 3. Retroactively locate the exact most recent transition tick `t_changed <= target_tick`.
    let mut changed_at: Option<u64> = None;
    for offset in (1..=window_len).rev() {
        let prev = sampled_values[offset - 1].as_ref();
        let curr = sampled_values[offset].as_ref();
        if !optional_values_equal(prev, curr) {
            changed_at = Some(window_start + offset as u64);
            break;
        }
    }

    let Some(t_changed) = changed_at else {
        let status = if window_start == 0 {
            "unchanged_since_initial"
        } else {
            "unchanged_within_lookback"
        };
        let summary = if window_start == 0 {
            format!(
                "Pointer {pointer} never changed between tick {initial_tick} and tick {requested_tick} (value: {}).",
                format_compact_value(target_value.as_ref())
            )
        } else {
            format!(
                "Pointer {pointer} did not change between tick {window_start_tick} and tick {requested_tick} (value {}). Increase --lookback to search earlier inputs.",
                format_compact_value(target_value.as_ref())
            )
        };
        return Ok(json!({
            "status": status,
            "target_pointer": pointer,
            "requested_tick": requested_tick, "requested_boundary":target_tick, "initial_tick":initial_tick,
            "changed_at_tick": null,
            "lookback_window": [window_start_tick, requested_tick], "changed_at_boundary":null,
            "before": target_value,
            "after": target_value,
            "writer": null,
            "triggers": {
                "inputs": { "actions": {}, "messages": [], "gameplay_admitted": true },
                "events": [],
                "messages_emitted": [],
                "messages_consumed": [],
                "upstream_changes": []
            },
            "causal_chain": [],
            "summary": summary
        }));
    };

    // 4. Rewind in-place via nearest `FastSnapshot <= t_changed - 1` and run ONE causal step.
    let pre_change_tick = t_changed - 1;
    rewind_engine_to_tick(
        &mut engine,
        &build_initial,
        &sparse_snapshots,
        inputs,
        pre_change_tick,
    )?;
    // Event producers see the clock at step entry. Record it before stepping:
    // pauses and checkpoint starts make subtraction from the final tick unsafe.
    let step_start_tick = engine.tick();
    let input_at_change = inputs.at(&engine, pre_change_tick)?;
    let (step_res, trace) = engine.step_causal(input_at_change, pointer);
    step_res.map_err(crate::runtime_error)?;
    let changed_tick = engine.tick();
    inputs.boundary(&mut engine, t_changed)?;
    if inputs.playtest.is_some()
        && !optional_values_equal(trace.after.as_ref(), target_value.as_ref())
    {
        let controlled = engine
            .read_snapshot_pointer(pointer)
            .map_err(crate::runtime_error)?;
        if !optional_values_equal(controlled.as_ref(), target_value.as_ref())
            || !inputs
                .playtest
                .is_some_and(|t| t.pauses.iter().any(|p| u64::from(p.at) == t_changed))
        {
            return Err(CliError::new(
                "playtest_divergence",
                "Instrumented replay changed the observed value",
                json!({"input_boundary":t_changed,"tick":changed_tick,"expected":target_value,"actual":controlled}),
            ));
        }
        return Ok(json!({
            "status":"explained", "target_pointer":pointer,
            "requested_tick":requested_tick, "requested_boundary":target_tick, "initial_tick":initial_tick,
            "changed_at_tick":changed_tick, "changed_at_boundary":t_changed,
            "before":trace.after,"after":controlled,
            "writer":{"kind":"pause_control"},"causal_chain":[],
            "summary":format!("A pause control changed {pointer} at input boundary {t_changed} (tick {changed_tick}).")
        }));
    }

    // 5. Optionally trace one prior tick if the direct writer was a deferred command and depth >= 2.
    let mut deferred_enqueuer: Option<(u64, String, usize, Value)> = None;
    let writer_boundary = select_primary_writer(&trace);
    if depth >= 2
        && let Some(boundary) = writer_boundary
        && boundary.phase == "kernel.deferred_commands"
        && let Some(cmd) = match_deferred_command(&boundary.deferred_commands_applied, pointer)
        && pre_change_tick >= 1
    {
        deferred_enqueuer = find_deferred_enqueuer(
            &mut engine,
            &build_initial,
            &sparse_snapshots,
            inputs,
            pre_change_tick,
            cmd.command_id,
        )?;
    }

    let mut report = build_explanation_report(
        requested_tick,
        changed_tick,
        window_start_tick,
        depth,
        &trace,
        deferred_enqueuer,
    );
    report["requested_boundary"] = json!(target_tick);
    report["changed_at_boundary"] = json!(t_changed);
    report["before_input"] = json!({"boundary":pre_change_tick,"tick":step_start_tick});
    report["summary"] = json!(format!(
        "{}. This input starts at boundary {pre_change_tick} (tick {step_start_tick}) and ends at boundary {t_changed} (tick {changed_tick}).",
        report["summary"].as_str().unwrap_or_default()
    ));
    report["initial_tick"] = json!(initial_tick);
    Ok(report)
}

fn rewind_engine_to_tick(
    engine: &mut Engine,
    build_initial: &impl Fn() -> Result<Engine, String>,
    snapshots: &[(u64, FastSnapshot)],
    inputs: ReplayInputs<'_>,
    target_tick: u64,
) -> Result<(), CliError> {
    let best = snapshots.iter().rev().find(|(t, _)| *t <= target_tick);
    let start_tick = match best {
        Some((t, snap)) => {
            engine.fast_restore(snap).map_err(crate::runtime_error)?;
            *t
        }
        None => {
            *engine = build_initial().map_err(crate::runtime_error)?;
            inputs.boundary(engine, 0)?;
            0
        }
    };
    for tick_idx in start_tick..target_tick {
        inputs.step(engine, tick_idx)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ReplayInputs<'a> {
    playtest: Option<&'a PlaytestScenario>,
    actions: &'a [InputState],
    device_inputs: Option<&'a [engine_features::InputSample]>,
}

impl ReplayInputs<'_> {
    fn at(&self, engine: &Engine, index: u64) -> Result<InputState, CliError> {
        input_for_tick(
            engine.world(),
            self.device_inputs,
            self.actions,
            index as usize,
        )
    }

    fn boundary(&self, engine: &mut Engine, index: u64) -> Result<(), CliError> {
        if let Some(recording) = self.playtest
            && let Some(fault) = recording.apply_boundary(engine, index as u32)?
        {
            return Err(CliError::new(
                "playtest_divergence",
                "The recorded state first differs at this input boundary",
                fault,
            ));
        }
        Ok(())
    }

    fn step(&self, engine: &mut Engine, index: u64) -> Result<(), CliError> {
        let input = self.at(engine, index)?;
        engine.step(input).map_err(crate::runtime_error)?;
        self.boundary(engine, index + 1)
    }
}

fn find_deferred_enqueuer(
    engine: &mut Engine,
    build_initial: &impl Fn() -> Result<Engine, String>,
    snapshots: &[(u64, FastSnapshot)],
    inputs: ReplayInputs<'_>,
    search_up_to_tick: u64,
    command_id: u64,
) -> Result<Option<(u64, String, usize, Value)>, CliError> {
    // Walk back up to 8 ticks to find the tick & system that enqueued `command_id`.
    let earliest = search_up_to_tick.saturating_sub(8).max(1);
    for tick in (earliest..=search_up_to_tick).rev() {
        rewind_engine_to_tick(engine, build_initial, snapshots, inputs, tick - 1)?;
        let input = inputs.at(engine, tick - 1)?;
        let (res, trace) = engine.step_causal(input, "/resources/engine.deferred_commands@1");
        if res.is_err() {
            continue;
        }
        for b in &trace.boundaries {
            if let Some(enq) = b
                .deferred_commands_enqueued
                .iter()
                .find(|c| c.command_id == command_id)
            {
                return Ok(Some((
                    trace.tick_after,
                    b.name.clone(),
                    b.step_index,
                    json!({
                        "hop": 1,
                        "tick": trace.tick_after,
                        "input_boundary": tick,
                        "kind": "deferred_enqueue",
                        "system": b.name,
                        "step_index": b.step_index,
                        "command_id": enq.command_id,
                        "owner_entity": enq.owner_entity,
                        "owner_label": enq.owner_label,
                        "inputs": trace.input_frame.actions,
                    }),
                )));
            }
        }
    }
    Ok(None)
}

fn select_primary_writer(trace: &CausalTickTrace) -> Option<&CausalBoundaryRecord> {
    trace
        .boundaries
        .iter()
        .rev()
        .find(|b| b.target_change.as_ref().is_some_and(|d| d.changed))
}

fn pointer_matches(mutation_ptr: &str, target_ptr: &str) -> bool {
    if mutation_ptr == target_ptr {
        return true;
    }
    if let Some(rest) = target_ptr.strip_prefix(mutation_ptr)
        && rest.starts_with('/')
    {
        return true;
    }
    if let Some(rest) = mutation_ptr.strip_prefix(target_ptr)
        && rest.starts_with('/')
    {
        return true;
    }
    false
}

fn match_script_mutation<'a>(
    executions: &'a [CausalScriptExecution],
    target_ptr: &str,
) -> Option<(&'a CausalScriptExecution, &'a CausalScriptMutation)> {
    // Prefer the last matching script mutation in execution order (authoritative final write).
    for exec in executions.iter().rev() {
        for m in exec.mutations.iter().rev() {
            if pointer_matches(&m.pointer, target_ptr) {
                return Some((exec, m));
            }
        }
    }
    None
}

fn match_deferred_command<'a>(
    commands: &'a [CausalDeferredCommand],
    target_ptr: &str,
) -> Option<&'a CausalDeferredCommand> {
    let segs = parse_pointer_segments(target_ptr).ok()?;
    let target_entity = if segs.len() >= 3 && segs[0] == "scene" && segs[1] == "entities" {
        Some(segs[2].as_str())
    } else {
        None
    };
    let target_comp = if segs.len() >= 5 && segs[3] == "components" {
        Some(segs[4].as_str())
    } else {
        None
    };
    for cmd in commands.iter().rev() {
        if let Some(eid) = target_entity
            && (cmd.spawned.iter().any(|s| s == eid)
                || cmd.despawned.iter().any(|s| s == eid)
                || cmd.replaced.iter().any(|s| s == eid)
                || cmd
                    .inserted_components
                    .iter()
                    .any(|c| c.entity_id == eid && target_comp.is_none_or(|tc| tc == c.component))
                || cmd
                    .removed_components
                    .iter()
                    .any(|c| c.entity_id == eid && target_comp.is_none_or(|tc| tc == c.component)))
        {
            return Some(cmd);
        }
    }
    commands.last()
}

fn classify_deferred_action(cmd: &CausalDeferredCommand, target_ptr: &str) -> &'static str {
    if let Ok(segs) = parse_pointer_segments(target_ptr)
        && segs.len() >= 3
        && segs[0] == "scene"
        && segs[1] == "entities"
    {
        let eid = segs[2].as_str();
        if cmd.spawned.iter().any(|s| s == eid) {
            return "spawn";
        }
        if cmd.despawned.iter().any(|s| s == eid) {
            return "despawn";
        }
        if cmd.inserted_components.iter().any(|c| c.entity_id == eid) {
            return "insert_component";
        }
        if cmd.removed_components.iter().any(|c| c.entity_id == eid) {
            return "remove_component";
        }
        if cmd.replaced.iter().any(|s| s == eid) {
            return "replace";
        }
    }
    if !cmd.spawned.is_empty() {
        "spawn"
    } else if !cmd.despawned.is_empty() {
        "despawn"
    } else if !cmd.inserted_components.is_empty() {
        "insert_component"
    } else if !cmd.removed_components.is_empty() {
        "remove_component"
    } else {
        "replace"
    }
}

fn build_explanation_report(
    requested_tick: u64,
    changed_at_tick: u64,
    window_start: u64,
    depth: usize,
    trace: &CausalTickTrace,
    deferred_enqueuer: Option<(u64, String, usize, Value)>,
) -> Value {
    let all_writers: Vec<&CausalBoundaryRecord> = trace
        .boundaries
        .iter()
        .filter(|b| b.target_change.as_ref().is_some_and(|d| d.changed))
        .collect();
    let primary = all_writers.last().copied();

    let (writer_json, writer_desc) = match primary {
        Some(b) if b.phase == "kernel.deferred_commands" => {
            if let Some(cmd) =
                match_deferred_command(&b.deferred_commands_applied, &trace.target_pointer)
            {
                let action = classify_deferred_action(cmd, &trace.target_pointer);
                let owner_desc = cmd
                    .owner_label
                    .as_deref()
                    .map(|l| format!("'{l}' ({})", cmd.owner_entity))
                    .unwrap_or_else(|| cmd.owner_entity.clone());
                let w = json!({
                    "kind": "deferred_command",
                    "system": b.name,
                    "step_index": b.step_index,
                    "command_id": cmd.command_id,
                    "action": action,
                    "owner_entity": cmd.owner_entity,
                    "owner_label": cmd.owner_label,
                    "owner_generation": cmd.owner_generation,
                    "spawned": cmd.spawned,
                    "despawned": cmd.despawned,
                    "inserted_components": cmd.inserted_components,
                    "removed_components": cmd.removed_components,
                });
                let desc = format!(
                    "deferred_command #{} ({action}, owner {owner_desc})",
                    cmd.command_id
                );
                (w, desc)
            } else {
                (
                    json!({
                        "kind": "deferred_command",
                        "system": b.name,
                        "step_index": b.step_index,
                    }),
                    format!("system '{}'", b.name),
                )
            }
        }
        Some(b) if b.phase == "system" && !b.script_executions.is_empty() => {
            if let Some((exec, mut_rec)) =
                match_script_mutation(&b.script_executions, &trace.target_pointer)
            {
                let label_or_id = exec
                    .entity_label
                    .as_deref()
                    .map(|l| format!("entity '{l}' ({})", exec.entity_id))
                    .unwrap_or_else(|| format!("entity {}", exec.entity_id));
                let w = json!({
                    "kind": "script",
                    "system": b.name,
                    "step_index": b.step_index,
                    "script_entity": exec.entity_id,
                    "script_label": exec.entity_label,
                    "mutation_op": mut_rec.op,
                    "mutation_pointer": mut_rec.pointer,
                    "mutation_detail": mut_rec.detail,
                    "fuel_used": exec.fuel_used,
                    "declared_reads": b.declared_reads,
                    "declared_writes": b.declared_writes,
                });
                let desc = format!("system '{}' ({label_or_id}, op '{}')", b.name, mut_rec.op);
                (w, desc)
            } else {
                let w = json!({
                    "kind": "system",
                    "system": b.name,
                    "step_index": b.step_index,
                    "declared_reads": b.declared_reads,
                    "declared_writes": b.declared_writes,
                });
                (w, format!("system '{}'", b.name))
            }
        }
        Some(b) if b.phase == "system" => {
            let w = json!({
                "kind": "system",
                "system": b.name,
                "step_index": b.step_index,
                "declared_reads": b.declared_reads,
                "declared_writes": b.declared_writes,
            });
            (w, format!("system '{}'", b.name))
        }
        Some(b)
            if matches!(
                b.phase.as_str(),
                "kernel.input_admission" | "kernel.host_channels" | "kernel.input_contexts"
            ) =>
        {
            let w = json!({
                "kind": "kernel_input",
                "system": b.phase,
                "step_index": b.step_index,
            });
            (w, format!("kernel input phase '{}'", b.phase))
        }
        Some(b) => {
            let w = json!({
                "kind": "kernel",
                "system": b.phase,
                "step_index": b.step_index,
            });
            (w, format!("kernel phase '{}'", b.phase))
        }
        None => (
            json!({
                "kind": "kernel",
                "system": "kernel.step",
                "step_index": null,
            }),
            "kernel step transition".to_owned(),
        ),
    };

    // Collect triggers up to and including the primary writer boundary.
    let writer_idx = primary.map_or(trace.boundaries.len(), |b| b.step_index);
    let mut events = Vec::new();
    let mut messages_emitted = Vec::new();
    let mut messages_consumed = Vec::new();
    let mut upstream_changes = Vec::new();
    let read_set: BTreeSet<&str> = primary
        .map(|b| b.declared_reads.iter().map(String::as_str).collect())
        .unwrap_or_default();

    for b in &trace.boundaries {
        if b.step_index > writer_idx {
            break;
        }
        for ev in &b.events_emitted {
            events.push(json!({
                "system": b.name,
                "step_index": b.step_index,
                "kind": ev.kind,
                "entity_id": ev.entity_id,
                "other_id": ev.other_id,
                "message": ev.message,
            }));
        }
        for m in &b.messages_emitted {
            messages_emitted.push(json!({
                "system": b.name,
                "step_index": b.step_index,
                "channel": m.channel,
                "count": m.count,
                "sequences": m.sequences,
            }));
        }
        for m in &b.messages_consumed {
            messages_consumed.push(json!({
                "system": b.name,
                "step_index": b.step_index,
                "channel": m.channel,
                "count": m.count,
                "sequences": m.sequences,
            }));
        }
        if b.step_index < writer_idx {
            for change in &b.state_changes {
                let matches_read = read_set.is_empty() || read_set.contains(change.name.as_str());
                upstream_changes.push(json!({
                    "system": b.name,
                    "step_index": b.step_index,
                    "kind": change.kind,
                    "name": change.name,
                    "pointer": change.pointer,
                    "entity_id": change.entity_id,
                    "entity_label": change.entity_label,
                    "matches_declared_read": matches_read,
                }));
            }
        }
    }
    // Sort upstream changes with declared-read matches first while preserving step order.
    upstream_changes.sort_by_key(|v| {
        (
            !v["matches_declared_read"].as_bool().unwrap_or(false),
            v["step_index"].as_u64().unwrap_or(0),
        )
    });
    upstream_changes.truncate(32);

    // Construct multi-hop causal chain bounded by `depth`.
    let mut causal_chain = vec![json!({
        "hop": 0,
        "tick": changed_at_tick,
        "pointer": trace.target_pointer,
        "before": trace.before,
        "after": trace.after,
        "writer": writer_json,
    })];
    if depth >= 2 {
        if let Some((_, _, _, ref enq_hop)) = deferred_enqueuer {
            causal_chain.push(enq_hop.clone());
        } else if let Some(first_upstream) = upstream_changes.first() {
            causal_chain.push(json!({
                "hop": 1,
                "tick": changed_at_tick,
                "kind": "upstream_write",
                "system": first_upstream["system"],
                "step_index": first_upstream["step_index"],
                "pointer": first_upstream["pointer"],
                "name": first_upstream["name"],
                "matches_declared_read": first_upstream["matches_declared_read"],
            }));
        } else if !trace.input_frame.actions.is_empty() || !trace.input_frame.messages.is_empty() {
            causal_chain.push(json!({
                "hop": 1,
                "tick": changed_at_tick,
                "kind": "input_trigger",
                "actions": trace.input_frame.actions,
                "messages": trace.input_frame.messages,
            }));
        }
    }

    let input_clause = format_input_clause(&trace.input_frame.actions, &trace.input_frame.messages);
    let enq_clause = deferred_enqueuer
        .as_ref()
        .map(|(enq_tick, enq_sys, _, _)| {
            format!(" (enqueued at tick {enq_tick} by system '{enq_sys}')")
        })
        .unwrap_or_default();
    let walkback_clause = if changed_at_tick != requested_tick {
        format!(" (queried at tick {requested_tick})")
    } else {
        String::new()
    };
    let summary = format!(
        "Pointer {} changed {} -> {} at tick {}{walkback_clause} in {writer_desc}{enq_clause}{input_clause}",
        trace.target_pointer,
        format_compact_value(trace.before.as_ref()),
        format_compact_value(trace.after.as_ref()),
        changed_at_tick,
    );

    let all_writers_json: Vec<Value> = all_writers
        .iter()
        .map(|b| {
            json!({
                "phase": b.phase,
                "name": b.name,
                "step_index": b.step_index,
                "before": b.target_change.as_ref().and_then(|d| d.before.clone()),
                "after": b.target_change.as_ref().and_then(|d| d.after.clone()),
            })
        })
        .collect();

    json!({
        "status": "explained",
        "target_pointer": trace.target_pointer,
        "requested_tick": requested_tick,
        "changed_at_tick": changed_at_tick,
        "walkback_ticks": requested_tick.saturating_sub(changed_at_tick),
        "lookback_window": [window_start, requested_tick],
        "before": trace.before,
        "after": trace.after,
        "writer": writer_json,
        "all_writers_in_tick": all_writers_json,
        "triggers": {
            "inputs": trace.input_frame,
            "events": events,
            "messages_emitted": messages_emitted,
            "messages_consumed": messages_consumed,
            "upstream_changes": upstream_changes,
        },
        "causal_chain": causal_chain,
        "summary": summary,
    })
}

fn format_compact_value(val: Option<&Value>) -> String {
    match val {
        None => "absent".to_owned(),
        Some(v) => {
            let text = serde_json::to_string(v).unwrap_or_else(|_| "?".into());
            if text.len() > 80 {
                let mut end = 77;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}...", &text[..end])
            } else {
                text
            }
        }
    }
}

fn format_input_clause(
    actions: &BTreeMap<String, f32>,
    messages: &[engine_core::InputMessage],
) -> String {
    if actions.is_empty() && messages.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    if !actions.is_empty() {
        let items: Vec<String> = actions
            .iter()
            .take(6)
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        parts.push(format!("{{{}}}", items.join(", ")));
    }
    if !messages.is_empty() {
        let channels: Vec<&str> = messages
            .iter()
            .take(4)
            .map(|m| m.channel.as_str())
            .collect();
        parts.push(format!("messages [{}]", channels.join(", ")));
    }
    format!(" after input {}", parts.join(" + "))
}

fn input_for_tick(
    world: &engine_core::EngineWorld,
    device_inputs: Option<&[engine_features::InputSample]>,
    actions: &[InputState],
    tick_idx: usize,
) -> Result<InputState, CliError> {
    crate::scenario::device::input_at(world, device_inputs, actions, tick_idx)
}

pub fn resolve_scene_path(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_why_options",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }
    let manifest_path = project_root.join("engine.toml");
    if manifest_path.is_file() {
        let path = engine_cli_core::confined_path(project_root, "engine.toml", false)?;
        let raw = engine_cli_core::read_bounded(&path, engine_cli_core::MAX_DOCUMENT_BYTES)?;
        let text = std::str::from_utf8(&raw)
            .map_err(|err| CliError::new("invalid_manifest", err.to_string(), json!({})))?;
        if let Ok(parsed) = toml::from_str::<toml::Value>(text)
            && let Some(entry) = parsed.get("entry_scene").and_then(toml::Value::as_str)
            && !entry.trim().is_empty()
        {
            return Ok(entry.trim().to_owned());
        }
    }
    if project_root.join("scene.json").is_file() {
        return Ok("scene.json".to_owned());
    }
    Err(CliError::new(
        "missing_scene",
        "No --scene or --scenario provided and no entry_scene found in engine.toml",
        json!({
            "hint": "Pass --scene <relative-scene-path> or --scenario <relative-scenario-path>."
        }),
    ))
}

pub fn parse_scene_for_why(scene_text: &str) -> Result<Scene, CliError> {
    if let Ok(scene) = Simulation::parse_scene(scene_text) {
        return Ok(scene);
    }
    // Retry with ScriptTypesPlugin registered if the scene contains `engine.script@1`
    // and stock `Simulation::parse_scene` did not register it.
    let mut builder = EngineBuilder::new();
    engine_features::FeaturesPlugin
        .build(&mut builder)
        .map_err(crate::runtime_error)?;
    engine_features::ScriptTypesPlugin
        .build(&mut builder)
        .map_err(crate::runtime_error)?;
    Scene::from_json_with_registry(scene_text, builder.model_registry()).map_err(|diags| {
        CliError::new(
            "invalid_scene",
            format!("Failed to parse scene: {diags:?}"),
            json!({ "diagnostics": diags }),
        )
    })
}

#[cfg(test)]
mod fast_snapshot_tests {
    use super::*;
    use engine_core::{EngineWorld, SystemDescriptor, TickContext};

    #[derive(Clone, Default, Serialize, Deserialize)]
    struct Counter {
        value: i64,
    }

    #[test]
    fn fast_snapshot_why_rewind_traces_exact_writer_and_preserves_state_hash() {
        const RES: &str = "why_test.counter@1";
        let scene: Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e1000000-0000-4000-8000-000000000001",
            "label": "FastSnapshot Why Fixture",
            "entities": {}
        }))
        .unwrap();

        let build = {
            let scene = scene.clone();
            move || -> Result<Engine, String> {
                let mut builder = EngineBuilder::new();
                builder.add_plugin(engine_features::FeaturesPlugin)?;
                builder.register_resource(RES, Counter::default(), |_| Ok(()))?;
                builder.add_system(
                    SystemDescriptor::new("why_test.bump_on_tick_17"),
                    |world: &mut EngineWorld, ctx: &TickContext| {
                        if ctx.tick == 17 {
                            world
                                .resource_mut::<Counter>()
                                .ok_or("missing Counter")?
                                .value = 99;
                        }
                        Ok(())
                    },
                )?;
                builder.build(scene.clone(), 7)
            }
        };

        let report = explain_with_engine_factory(
            build.clone(),
            |_cp| unreachable!("FastSnapshot in-place rewind should not invoke JSON restore"),
            &[],
            40,
            "/resources/why_test.counter@1/value",
            40,
            2,
        )
        .unwrap();

        assert_eq!(report["status"], "explained");
        assert_eq!(report["changed_at_tick"], 18);
        assert_eq!(report["before"], 0);
        assert_eq!(report["after"], 99);
        assert_eq!(report["writer"]["system"], "why_test.bump_on_tick_17");

        // Verify FastSnapshot rewind reproduces exact state_hash() at tick 17.
        let mut engine = build().unwrap();
        let snap0 = engine.fast_snapshot().unwrap();
        for _ in 0..17 {
            engine.step(InputState::default()).unwrap();
        }
        let expected_hash = engine.state_hash().unwrap();
        for _ in 0..10 {
            engine.step(InputState::default()).unwrap();
        }
        engine.fast_restore(&snap0).unwrap();
        for _ in 0..17 {
            engine.step(InputState::default()).unwrap();
        }
        assert_eq!(engine.state_hash().unwrap(), expected_hash);
    }
}
