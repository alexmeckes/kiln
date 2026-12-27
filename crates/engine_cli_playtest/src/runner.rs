//! Parallel episode execution loop, deterministic per-seed worker dispatch,
//! win/loss/score evaluation, and per-tick spatial observation for `kiln playtest`.

use super::cli::{BotPolicyKind, PlaytestRequest, validate_request};
use super::config::{
    EpisodeSource, LossPointerKind, ResolvedConfig, project_plane, resolve_config, to_grid_cell,
};
use super::policies::BotEpisodeState;
use super::replay::{Recorder, Tape};
use super::telemetry::{
    ComparePlaytestReport, EpisodeOutcomeKind, PolicyPlaytestReport, aggregate_policy_report,
    compute_skill_spread,
};
use super::{DeterministicRng, STALL_DISTANCE_EPSILON};
use crate::CliError;
use engine_cli_sim::scenario::read_engine_pointer;
use engine_core::{Engine, FastSnapshot, Transform};
use engine_features::script_vm::{ScriptState, ScriptValue};
use engine_model::Scene;
use engine_model::parallel::ParallelPool;
use engine_runtime::{ApplicationFactory, Simulation};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub(super) struct EpisodeResult {
    pub(super) seed: u64,
    pub(super) outcome: EpisodeOutcomeKind,
    pub(super) ticks: u32,
    pub(super) final_score: Option<f64>,
    pub(super) fault: Option<String>,
    pub(super) longest_stall_ticks: u32,
    pub(super) visited_cells: BTreeMap<(i32, i32), u32>,
    pub(super) target_min_dist: Vec<f32>,
    pub(super) action_ticks: BTreeMap<String, u64>,
    pub(super) total_active_action_ticks: u64,
}

// ---------------------------------------------------------------------------
// Public Entrypoints
// ---------------------------------------------------------------------------

pub fn run_scene_playtest_with_factory(
    scene_path: &str,
    scene: &Scene,
    request: PlaytestRequest,
    factory: Option<ApplicationFactory>,
) -> Result<Value, CliError> {
    validate_request(&request)?;
    let factory = factory.or_else(engine_runtime::installed_application);
    let source = EpisodeSource::new(scene, factory).map_err(|error| {
        CliError::new(
            "playtest_init_failed",
            error,
            json!({ "scene": scene_path }),
        )
    })?;
    let resolved = resolve_config(scene_path, scene, &request, &source)?;

    let recorder = Recorder::new(&request);
    let mut report = if request.policy == BotPolicyKind::Compare {
        let compare_list = if request.compare_policies.is_empty() {
            vec![
                BotPolicyKind::Noop,
                BotPolicyKind::Random,
                BotPolicyKind::Explore,
                BotPolicyKind::GoalSeek,
            ]
        } else {
            let mut list = Vec::new();
            for p in &request.compare_policies {
                if *p == BotPolicyKind::Compare {
                    return Err(CliError::new(
                        "invalid_playtest_request",
                        "compare_policies cannot contain 'compare'",
                        json!({}),
                    ));
                }
                if !list.contains(p) {
                    list.push(*p);
                }
            }
            list
        };
        if let Some(policy) = request.replay_policy
            && !compare_list.contains(&policy)
        {
            return Err(CliError::new(
                "invalid_playtest_request",
                "replay_policy must be in compare_policies",
                json!({"replay_policy":policy,"compare_policies":compare_list}),
            ));
        }
        let policies =
            execute_compare_policies(&source, &resolved, &compare_list, recorder.as_ref())?;
        let skill_spread = compute_skill_spread(&policies);
        let workers_used = effective_worker_count(resolved.serial, resolved.runs);
        let compare_report = ComparePlaytestReport {
            passed: policies.values().all(|report| report.passed),
            scene: resolved.scene_path.clone(),
            policy: BotPolicyKind::Compare,
            runs_per_policy: resolved.runs,
            base_seed: resolved.seeds.first().copied().unwrap_or(request.seed),
            max_ticks: resolved.max_ticks,
            execution_mode: if resolved.serial || workers_used <= 1 {
                "serial".into()
            } else {
                "parallel".into()
            },
            workers_used,
            policies,
            skill_spread,
        };
        serde_json::to_value(&compare_report)
    } else {
        let report = execute_policy(&source, &resolved, request.policy, recorder.as_ref())?;
        serde_json::to_value(&report)
    }
    .map_err(crate::serialization_error)?;
    if let Some(recorder) = recorder {
        report["replay"] = recorder.finish(&resolved, scene, factory)?;
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Parallel Execution & Episode Runner
// ---------------------------------------------------------------------------

fn effective_worker_count(serial: bool, runs: usize) -> usize {
    if serial || runs <= 1 {
        1
    } else {
        ParallelPool::global().worker_count().min(runs)
    }
}

fn execute_policy(
    source: &EpisodeSource<'_>,
    config: &ResolvedConfig,
    policy: BotPolicyKind,
    recorder: Option<&Recorder>,
) -> Result<PolicyPlaytestReport, CliError> {
    let runs = config.runs;
    let slots: Mutex<Vec<Option<Result<EpisodeResult, String>>>> =
        Mutex::new((0..runs).map(|_| None).collect());

    let run_range = |range: std::ops::Range<usize>| {
        let mut local: Vec<(usize, Result<EpisodeResult, String>)> =
            Vec::with_capacity(range.len());
        let mut cached: Option<(u64, Simulation, FastSnapshot)> = None;
        for idx in range {
            let seed = config.seeds[idx];
            let res = match &mut cached {
                Some((cached_seed, sim, initial)) if *cached_seed == seed => sim
                    .engine_mut()
                    .fast_restore(initial)
                    .and_then(|()| run_episode_on_simulation(sim, config, policy, idx, recorder)),
                _ => match source.episode(seed, config.disable_presentation) {
                    Ok(mut sim) => {
                        let maybe_initial =
                            if idx + 1 < config.seeds.len() && config.seeds[idx + 1] == seed {
                                sim.engine().fast_snapshot().ok()
                            } else {
                                None
                            };
                        let outcome =
                            run_episode_on_simulation(&mut sim, config, policy, idx, recorder);
                        cached = maybe_initial.map(|snap| (seed, sim, snap));
                        outcome
                    }
                    Err(err) => Err(err),
                },
            };
            local.push((idx, res));
        }
        let mut guard = slots.lock().expect("playtest results mutex poisoned");
        for (idx, res) in local {
            guard[idx] = Some(res);
        }
    };

    let workers_used = effective_worker_count(config.serial, runs);
    if config.serial || workers_used <= 1 {
        run_range(0..runs);
    } else {
        // Use `engine_parallel::for_each_chunk` (re-exported via `engine_model::parallel`)
        // with min_chunk=1 so even small batches (e.g. 8-50 runs) parallelize cleanly.
        ParallelPool::global().for_each_chunk(runs, 1, run_range);
    }

    let raw_slots = slots.into_inner().expect("playtest results mutex poisoned");
    let mut episodes = Vec::with_capacity(runs);
    for slot in raw_slots {
        let ep = slot
            .expect("missing episode slot")
            .map_err(|error| CliError::new("playtest_episode_failed", error, json!({})))?;
        episodes.push(ep);
    }

    Ok(aggregate_policy_report(
        config,
        policy,
        workers_used,
        &episodes,
    ))
}

/// Execute multiple bot policies over the same seed set, building one [`Simulation`]
/// per seed and resetting authoritative world state between policies via
/// [`Engine::fast_snapshot`] / [`Engine::fast_restore`] (~8–160 µs in-place reset)
/// while producing 100% bit-identical telemetry and `state_hash()`.
fn execute_compare_policies(
    source: &EpisodeSource<'_>,
    config: &ResolvedConfig,
    compare_list: &[BotPolicyKind],
    recorder: Option<&Recorder>,
) -> Result<BTreeMap<String, PolicyPlaytestReport>, CliError> {
    type EpisodeSlot = Option<Result<EpisodeResult, String>>;
    let runs = config.runs;
    let policy_count = compare_list.len();
    let slots: Mutex<Vec<Vec<EpisodeSlot>>> = Mutex::new(
        (0..policy_count)
            .map(|_| (0..runs).map(|_| None).collect())
            .collect(),
    );

    let run_range = |range: std::ops::Range<usize>| {
        let mut local: Vec<(usize, usize, Result<EpisodeResult, String>)> =
            Vec::with_capacity(range.len() * policy_count);
        for idx in range {
            let seed = config.seeds[idx];
            let built = source
                .episode(seed, config.disable_presentation)
                .and_then(|sim| {
                    let initial = sim.engine().fast_snapshot()?;
                    Ok((sim, initial))
                });
            match built {
                Ok((mut sim, initial)) => {
                    for (p_idx, &policy) in compare_list.iter().enumerate() {
                        let res = if p_idx == 0 {
                            run_episode_on_simulation(&mut sim, config, policy, idx, recorder)
                        } else {
                            sim.engine_mut().fast_restore(&initial).and_then(|()| {
                                run_episode_on_simulation(&mut sim, config, policy, idx, recorder)
                            })
                        };
                        local.push((p_idx, idx, res));
                    }
                }
                Err(err) => {
                    for p_idx in 0..policy_count {
                        local.push((p_idx, idx, Err(err.clone())));
                    }
                }
            }
        }
        let mut guard = slots.lock().expect("playtest compare mutex poisoned");
        for (p_idx, idx, res) in local {
            guard[p_idx][idx] = Some(res);
        }
    };

    let workers_used = effective_worker_count(config.serial, runs);
    if config.serial || workers_used <= 1 {
        run_range(0..runs);
    } else {
        ParallelPool::global().for_each_chunk(runs, 1, run_range);
    }

    let raw_slots = slots.into_inner().expect("playtest compare mutex poisoned");
    let mut policies = BTreeMap::new();
    for (&policy, policy_slots) in compare_list.iter().zip(raw_slots) {
        let mut episodes = Vec::with_capacity(runs);
        for slot in policy_slots {
            let ep = slot
                .expect("missing compare episode slot")
                .map_err(|error| CliError::new("playtest_episode_failed", error, json!({})))?;
            episodes.push(ep);
        }
        let report = aggregate_policy_report(config, policy, workers_used, &episodes);
        policies.insert(policy.as_str().to_owned(), report);
    }
    Ok(policies)
}

// A game can return an arbitrary diagnostic for every seed. Do not retain
// the original allocation in the batch or repeat it in every outlier.
pub(super) fn bounded_fault(message: String) -> String {
    const LIMIT: usize = 2048;
    const SUFFIX: &str = "… [truncated]";
    if message.len() <= LIMIT {
        return message;
    }
    let end = message.floor_char_boundary(LIMIT - SUFFIX.len());
    format!("{}{SUFFIX}", &message[..end])
}

fn run_episode_on_simulation(
    sim: &mut Simulation,
    config: &ResolvedConfig,
    policy: BotPolicyKind,
    index: usize,
    recorder: Option<&Recorder>,
) -> Result<EpisodeResult, String> {
    let seed = config.seeds[index];
    let mut recording = recorder
        .filter(|r| r.records(policy, index))
        .map(|r| (r, Tape::default()));
    if let Some((_, tape)) = &mut recording {
        tape.observe(sim.engine())?;
    }
    let mut rng = DeterministicRng::from_seed(seed, policy.salt());
    let mut bot_state = BotEpisodeState::new(policy, config.hold_ticks);

    let mut visited_cells: HashMap<(i32, i32), u32> = HashMap::new();
    let mut target_min_dist: Vec<f32> = vec![f32::INFINITY; config.reach_targets.len()];
    let mut action_ticks: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_active_action_ticks: u64 = 0;

    let mut last_pos: Option<[f32; 2]> = None;
    let mut current_stall: u32 = 0;
    let mut longest_stall: u32 = 0;
    let mut final_score: Option<f64> = None;

    // Sample initial position & target distances at tick 0.
    let mut player_spatial = observe_spatial(
        sim.engine(),
        config,
        &mut visited_cells,
        &mut target_min_dist,
        &mut last_pos,
        &mut current_stall,
        &mut longest_stall,
    );

    let score_script_key = config
        .score_pointer
        .as_deref()
        .and_then(parse_script_global_pointer);
    let win_script_key = config
        .win_pointer
        .as_deref()
        .and_then(parse_script_global_pointer);
    let loss_script_key = config
        .loss_pointer
        .as_deref()
        .and_then(parse_script_global_pointer);

    let mut outcome = EpisodeOutcomeKind::Timeout;
    let mut ticks_completed: u32 = 0;
    let mut fault_msg: Option<String> = None;

    for tick in 0..config.max_ticks {
        let input = bot_state.prepare_input(
            tick,
            player_spatial,
            &visited_cells,
            sim.engine(),
            config,
            &mut rng,
        );
        if let Some((_, tape)) = &mut recording {
            tape.push(input)?;
        }
        for (name, val) in &input.actions {
            if val.abs() > 1e-4 {
                if let Some(count) = action_ticks.get_mut(name.as_str()) {
                    *count += 1;
                } else {
                    action_ticks.insert(name.clone(), 1);
                }
                total_active_action_ticks += 1;
            }
        }
        if let Err(err) = sim.engine_mut().step_reusing_input(input) {
            if let Some((_, tape)) = &mut recording {
                tape.failed_step();
            }
            ticks_completed = tick;
            outcome = EpisodeOutcomeKind::Fault;
            fault_msg = Some(err);
            break;
        }
        ticks_completed = tick + 1;
        if let Some((_, tape)) = &mut recording {
            tape.observe(sim.engine())?;
        }

        player_spatial = observe_spatial(
            sim.engine(),
            config,
            &mut visited_cells,
            &mut target_min_dist,
            &mut last_pos,
            &mut current_stall,
            &mut longest_stall,
        );

        let mut reader = TickPointerReader::default();
        if let Some(key) = score_script_key.as_deref() {
            if let Some(sv) = read_script_global(sim.engine(), key)
                && let Some(num) = sv.as_f64()
                && num.is_finite()
            {
                final_score = Some(num);
            }
        } else if let Some(score_ptr) = config.score_pointer.as_deref()
            && let Some(val) = reader.read(sim.engine(), score_ptr)?
            && let Some(num) = val.as_f64()
            && num.is_finite()
        {
            final_score = Some(num);
        }

        if let Some(key) = win_script_key.as_deref() {
            if let Some(sv) = read_script_global(sim.engine(), key)
                && matches_win_script_value(sv, config.win_value.as_ref())
            {
                outcome = EpisodeOutcomeKind::Win;
                break;
            }
        } else if let Some(win_ptr) = config.win_pointer.as_deref()
            && let Some(val) = reader.read(sim.engine(), win_ptr)?
            && matches_win_condition(&val, config.win_value.as_ref())
        {
            outcome = EpisodeOutcomeKind::Win;
            break;
        }

        if let Some(key) = loss_script_key.as_deref() {
            if let Some(sv) = read_script_global(sim.engine(), key)
                && matches_loss_script_value(
                    config.loss_pointer_kind,
                    sv,
                    config.loss_value.as_ref(),
                )
            {
                outcome = EpisodeOutcomeKind::Loss;
                break;
            }
        } else if let Some(loss_ptr) = config.loss_pointer.as_deref()
            && let Some(val) = reader.read(sim.engine(), loss_ptr)?
            && matches_loss_condition(config.loss_pointer_kind, &val, config.loss_value.as_ref())
        {
            outcome = EpisodeOutcomeKind::Loss;
            break;
        }
    }

    if outcome != EpisodeOutcomeKind::Fault
        && let Err(err) = sim.engine_mut().validate_full()
    {
        outcome = EpisodeOutcomeKind::Fault;
        fault_msg = Some(err);
    }
    if let (Some((_, tape)), Some(error)) = (&mut recording, &fault_msg) {
        // Compare the complete diagnostic, even if only its prefix fits the report.
        tape.fault_digest = Some(engine_cli_core::digest(error.as_bytes()));
    }

    let episode = EpisodeResult {
        seed,
        outcome,
        ticks: ticks_completed,
        final_score,
        fault: fault_msg.map(bounded_fault),
        longest_stall_ticks: longest_stall,
        visited_cells: visited_cells.into_iter().collect(),
        target_min_dist,
        action_ticks,
        total_active_action_ticks,
    };
    if let Some((recorder, tape)) = recording {
        recorder.consider(index, &episode, tape);
    }
    Ok(episode)
}

const SCRIPT_GLOBAL_PREFIX: &str = "/resources/engine.script_state@1/globals/";

fn parse_script_global_pointer(pointer: &str) -> Option<String> {
    let raw_key = pointer.strip_prefix(SCRIPT_GLOBAL_PREFIX)?;
    if raw_key.is_empty() || raw_key.contains('/') {
        return None;
    }
    Some(raw_key.replace("~1", "/").replace("~0", "~"))
}

fn read_script_global<'a>(engine: &'a Engine, key: &str) -> Option<&'a ScriptValue> {
    engine.world().resource::<ScriptState>()?.globals.get(key)
}

fn script_value_to_json(value: &ScriptValue) -> Value {
    match value {
        ScriptValue::Null => Value::Null,
        ScriptValue::Bool(b) => Value::Bool(*b),
        ScriptValue::Int(i) => Value::from(*i),
        ScriptValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        ScriptValue::Str(s) => Value::String(s.clone()),
        ScriptValue::Vec2(v) => json!([v[0], v[1]]),
        ScriptValue::Vec3(v) => json!([v[0], v[1], v[2]]),
    }
}

fn is_win_word(s: &str) -> bool {
    s.eq_ignore_ascii_case("win")
        || s.eq_ignore_ascii_case("won")
        || s.eq_ignore_ascii_case("victory")
        || s.eq_ignore_ascii_case("complete")
        || s.eq_ignore_ascii_case("completed")
        || s.eq_ignore_ascii_case("cleared")
        || s.eq_ignore_ascii_case("escaped")
}

fn is_loss_word(s: &str) -> bool {
    s.eq_ignore_ascii_case("loss")
        || s.eq_ignore_ascii_case("lost")
        || s.eq_ignore_ascii_case("lose")
        || s.eq_ignore_ascii_case("defeat")
        || s.eq_ignore_ascii_case("defeated")
        || s.eq_ignore_ascii_case("dead")
        || s.eq_ignore_ascii_case("fallen")
        || s.eq_ignore_ascii_case("game_over")
        || s.eq_ignore_ascii_case("failed")
}

#[inline]
fn is_numeric_loss(kind: LossPointerKind, value: f64) -> bool {
    match kind {
        LossPointerKind::Vital => value <= 0.0,
        LossPointerKind::Flag => value > 0.0,
        LossPointerKind::Other => false,
    }
}

fn matches_win_script_value(value: &ScriptValue, expected: Option<&Value>) -> bool {
    if let Some(exp) = expected {
        return script_value_to_json(value) == *exp;
    }
    match value {
        ScriptValue::Bool(b) => *b,
        ScriptValue::Str(s) => is_win_word(s),
        ScriptValue::Int(i) => *i > 0,
        ScriptValue::Float(f) => *f > 0.0,
        _ => false,
    }
}

fn matches_loss_script_value(
    kind: LossPointerKind,
    value: &ScriptValue,
    expected: Option<&Value>,
) -> bool {
    if let Some(exp) = expected {
        return script_value_to_json(value) == *exp;
    }
    match value {
        ScriptValue::Bool(b) => *b,
        ScriptValue::Str(s) => is_loss_word(s),
        ScriptValue::Int(i) => is_numeric_loss(kind, *i as f64),
        ScriptValue::Float(f) => is_numeric_loss(kind, *f),
        _ => false,
    }
}

/// Lightweight per-tick simulation state-change / divergence tracker backed by
/// O(dirty) 32-byte Merkle [`Engine::fast_state_hash`] (zero hex formatting, zero
/// full-world sequential SHA-256).
///
/// Use this for high-frequency local loop/divergence checks across thousands of
/// playtest ticks while preserving canonical [`Engine::state_hash`] for final
/// serialized receipts and cross-version determinism proofs.
#[derive(Clone, Debug, Default)]
pub struct PlaytestStateTracker {
    last_hash: Option<[u8; 32]>,
    observations: u64,
    changes: u64,
}

impl PlaytestStateTracker {
    /// Creates an empty tracker with no prior fingerprint.
    pub fn new() -> Self {
        Self::default()
    }

    /// Samples `engine.fast_state_hash()`, records whether the 32-byte Merkle
    /// fingerprint changed since the previous sample, and returns `(changed, hash)`.
    pub fn observe(&mut self, engine: &Engine) -> Result<(bool, [u8; 32]), String> {
        let hash = engine.fast_state_hash()?;
        let changed = self.last_hash.is_some_and(|prev| prev != hash);
        self.last_hash = Some(hash);
        self.observations = self.observations.saturating_add(1);
        if changed {
            self.changes = self.changes.saturating_add(1);
        }
        Ok((changed, hash))
    }

    /// Returns the most recently sampled 32-byte Merkle fingerprint, if any.
    pub fn last_hash(&self) -> Option<[u8; 32]> {
        self.last_hash
    }

    /// Total number of samples recorded via [`Self::observe`].
    pub fn observations(&self) -> u64 {
        self.observations
    }

    /// Number of transitions where the 32-byte Merkle fingerprint changed.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Resets the tracker for a fresh episode (e.g. after `Engine::fast_restore`).
    pub fn reset(&mut self) {
        self.last_hash = None;
        self.observations = 0;
        self.changes = 0;
    }
}

#[derive(Default)]
struct TickPointerReader {
    cached_hash: Option<String>,
    cached_resource: Option<(String, Option<Value>)>,
    cached_snapshot: Option<Value>,
}

impl TickPointerReader {
    fn read(&mut self, engine: &Engine, pointer: &str) -> Result<Option<Value>, String> {
        if let Some(rest) = pointer.strip_prefix("/resources/") {
            let (raw_res, sub) = match rest.find('/') {
                Some(idx) => (&rest[..idx], &rest[idx..]),
                None => (rest, ""),
            };
            let res_name = raw_res.replace("~1", "/").replace("~0", "~");
            let cached_matches = self
                .cached_resource
                .as_ref()
                .is_some_and(|(name, _)| *name == res_name);
            if !cached_matches {
                let res_val = match engine.world().checked_resource_json(&res_name) {
                    Ok(val) => Some(val),
                    Err(msg)
                        if msg.starts_with("Unknown resource ")
                            || msg.starts_with("Missing resource ") =>
                    {
                        None
                    }
                    Err(other) => return Err(other),
                };
                self.cached_resource = Some((res_name, res_val));
            }
            return Ok(self
                .cached_resource
                .as_ref()
                .and_then(|(_, opt)| opt.as_ref())
                .and_then(|v| {
                    if sub.is_empty() {
                        Some(v.clone())
                    } else {
                        v.pointer(sub).cloned()
                    }
                }));
        }
        match read_engine_pointer(engine, &mut self.cached_hash, pointer)? {
            Some(opt) => Ok(opt),
            None => {
                if self.cached_snapshot.is_none() {
                    let snap = engine.snapshot()?;
                    self.cached_snapshot =
                        Some(serde_json::to_value(&snap).map_err(|e| e.to_string())?);
                }
                Ok(self
                    .cached_snapshot
                    .as_ref()
                    .and_then(|val| val.pointer(pointer).cloned()))
            }
        }
    }
}

fn matches_win_condition(value: &Value, expected: Option<&Value>) -> bool {
    if let Some(exp) = expected {
        return value == exp;
    }
    match value {
        Value::Bool(b) => *b,
        Value::String(s) => is_win_word(s),
        Value::Number(n) => n.as_f64().is_some_and(|v| v > 0.0),
        _ => false,
    }
}

fn matches_loss_condition(kind: LossPointerKind, value: &Value, expected: Option<&Value>) -> bool {
    if let Some(exp) = expected {
        return value == exp;
    }
    match value {
        Value::Bool(b) => *b,
        Value::String(s) => is_loss_word(s),
        Value::Number(n) => n.as_f64().is_some_and(|v| is_numeric_loss(kind, v)),
        _ => false,
    }
}

fn observe_spatial(
    engine: &Engine,
    config: &ResolvedConfig,
    visited_cells: &mut HashMap<(i32, i32), u32>,
    target_min_dist: &mut [f32],
    last_pos: &mut Option<[f32; 2]>,
    current_stall: &mut u32,
    longest_stall: &mut u32,
) -> Option<((i32, i32), [f32; 2])> {
    let player_id = config.player_entity.as_deref()?;
    let tf = engine.world().get::<Transform>(player_id)?;
    let pos = tf.translation;
    if !pos.iter().all(|v| v.is_finite()) {
        return None;
    }
    let cell = to_grid_cell(pos, config.plane, config.cell_size);
    *visited_cells.entry(cell).or_insert(0) += 1;

    let plane_pos = project_plane(pos, config.plane);
    if let Some(prev) = *last_pos {
        let dx = plane_pos[0] - prev[0];
        let dy = plane_pos[1] - prev[1];
        if (dx * dx + dy * dy) < (STALL_DISTANCE_EPSILON * STALL_DISTANCE_EPSILON) {
            *current_stall = current_stall.saturating_add(1);
            if *current_stall > *longest_stall {
                *longest_stall = *current_stall;
            }
        } else {
            *current_stall = 0;
            *last_pos = Some(plane_pos);
        }
    } else {
        *last_pos = Some(plane_pos);
    }

    for (idx, target) in config.reach_targets.iter().enumerate() {
        let tpos = target
            .entity_id
            .as_deref()
            .and_then(|id| engine.world().get::<Transform>(id))
            .map(|t| t.translation)
            .unwrap_or(target.position);
        let tp = project_plane(tpos, config.plane);
        let dx = plane_pos[0] - tp[0];
        let dy = plane_pos[1] - tp[1];
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < target_min_dist[idx] {
            target_min_dist[idx] = dist;
        }
    }
    Some((cell, plane_pos))
}
