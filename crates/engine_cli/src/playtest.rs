//! Parallel deterministic bot playtest harness (`kiln playtest` / `kiln_playtest`).
//!
//! Runs `N` seeded episodes in parallel across CPU cores via `engine_model::parallel::ParallelPool::for_each_chunk`
//! while aggregating results in strict seed order so reports are bit-for-bit identical regardless
//! of thread count. Produces actionable "proxies for fun" telemetry: outcome rates, pacing
//! percentiles, spatial coverage & unreachable-area detection, action entropy & dominant-strategy
//! warnings, skill differentiation (`compare` mode), and reproducible outlier seeds.

use crate::CliError;
use crate::project::Project;
use crate::scenario::read_engine_pointer;
use crate::store::SceneStore;
use clap::{Args, ValueEnum};
use engine_core::{Engine, InputState, Transform};
use engine_model::Scene;
use engine_model::parallel::ParallelPool;
use engine_runtime::{ApplicationFactory, Simulation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MAX_PLAYTEST_RUNS: usize = 10_000;
pub const MAX_PLAYTEST_TICKS: u32 = 100_000;
pub const DEFAULT_PLAYTEST_RUNS: usize = 50;
pub const DEFAULT_PLAYTEST_TICKS: u32 = 600;
pub const DEFAULT_HOLD_TICKS: u32 = 6;
pub const DEFAULT_CELL_SIZE: f32 = 2.0;

const INSTANT_DEATH_TICKS: u32 = 60;
const DOMINANT_ACTION_THRESHOLD: f64 = 0.75;
const PASSIVE_WIN_THRESHOLD: f64 = 0.20;
const HEATMAP_TOP_CELLS: usize = 8;
const DEFAULT_GOAL_INTERACT_RADIUS: f32 = 2.2;
const DEFAULT_HAZARD_AVOID_RADIUS: f32 = 4.0;
const STALL_DISTANCE_EPSILON: f32 = 0.15;

// ---------------------------------------------------------------------------
// CLI & Request Types
// ---------------------------------------------------------------------------

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum BotPolicyKind {
    Noop,
    #[default]
    Random,
    Explore,
    GoalSeek,
    Weighted,
    Compare,
}

impl BotPolicyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Noop => "noop",
            Self::Random => "random",
            Self::Explore => "explore",
            Self::GoalSeek => "goal_seek",
            Self::Weighted => "weighted",
            Self::Compare => "compare",
        }
    }

    fn salt(self) -> u64 {
        match self {
            Self::Noop => 0x1111_2222_3333_4444,
            Self::Random => 0x5555_6666_7777_8888,
            Self::Explore => 0x9999_aaaa_bbbb_cccc,
            Self::GoalSeek => 0xdddd_eeee_ffff_0001,
            Self::Weighted => 0x1357_9bdf_2468_ace0,
            Self::Compare => 0x0fed_cba9_8765_4321,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum SpatialPlane {
    #[default]
    Auto,
    Xy,
    Xz,
}

impl SpatialPlane {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Xy => "xy",
            Self::Xz => "xz",
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct PlaytestArgs {
    /// Project directory containing `engine.toml` or scene files (defaults to `.`).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene`).
    #[arg(long)]
    pub scene: Option<String>,
    /// Optional JSON request file overriding options.
    #[arg(long, alias = "request-json")]
    pub request: Option<PathBuf>,
    /// Bot policy (`noop`, `random`, `explore`, `goal_seek`, `weighted`, `compare`).
    #[arg(long, value_enum, default_value_t = BotPolicyKind::Random)]
    pub policy: BotPolicyKind,
    /// Number of deterministic seeded episodes to run (1..=10000).
    #[arg(long, default_value_t = DEFAULT_PLAYTEST_RUNS)]
    pub runs: usize,
    /// Maximum fixed ticks per episode (1..=100000).
    #[arg(long, default_value_t = DEFAULT_PLAYTEST_TICKS)]
    pub max_ticks: u32,
    /// Starting seed; episode `i` uses `seed + i`.
    #[arg(long, default_value_t = 1)]
    pub seed: u64,
    /// Number of ticks to hold each sampled bot decision (1..=600).
    #[arg(long, default_value_t = DEFAULT_HOLD_TICKS)]
    pub hold_ticks: u32,
    /// Spatial grid cell size in world units for coverage & explore tracking.
    #[arg(long, default_value_t = DEFAULT_CELL_SIZE)]
    pub cell_size: f32,
    /// Movement/coverage plane (`auto`, `xy`, `xz`).
    #[arg(long, value_enum, default_value_t = SpatialPlane::Auto)]
    pub plane: SpatialPlane,
    /// RFC 6901 JSON pointer indicating a win state (e.g. `/resources/game.state@1/phase`).
    #[arg(long)]
    pub win_pointer: Option<String>,
    /// Optional exact JSON value expected at `--win-pointer` to count as a win.
    #[arg(long)]
    pub win_value: Option<String>,
    /// RFC 6901 JSON pointer indicating a loss/death state.
    #[arg(long)]
    pub loss_pointer: Option<String>,
    /// Optional exact JSON value expected at `--loss-pointer` to count as a loss.
    #[arg(long)]
    pub loss_value: Option<String>,
    /// Optional RFC 6901 JSON pointer to a numeric score value.
    #[arg(long)]
    pub score_pointer: Option<String>,
    /// Optional player entity UUID or exact label for spatial/goal tracking.
    #[arg(long)]
    pub player_entity: Option<String>,
    /// Optional comma-separated logical action names to restrict bot inputs.
    #[arg(long)]
    pub actions: Option<String>,
    /// Optional JSON object mapping action names to weights (for `--policy weighted`).
    #[arg(long)]
    pub weights: Option<String>,
    /// Force single-threaded execution (produces bit-identical output to parallel mode).
    #[arg(long)]
    pub serial: bool,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ActionWeightSpec {
    Scalar(f32),
    Detailed {
        weight: f32,
        #[serde(default)]
        value: Option<f32>,
        #[serde(default)]
        hold_ticks: Option<u32>,
    },
}

impl ActionWeightSpec {
    fn weight(&self) -> f32 {
        match self {
            Self::Scalar(w) => *w,
            Self::Detailed { weight, .. } => *weight,
        }
    }

    fn value(&self) -> Option<f32> {
        match self {
            Self::Scalar(_) => None,
            Self::Detailed { value, .. } => *value,
        }
    }

    fn hold_ticks(&self) -> Option<u32> {
        match self {
            Self::Scalar(_) => None,
            Self::Detailed { hold_ticks, .. } => *hold_ticks,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TargetPointSpec {
    pub label: String,
    pub position: [f32; 3],
    #[serde(default)]
    pub radius: Option<f32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaytestRequest {
    /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene`).
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub policy: BotPolicyKind,
    #[serde(default = "default_runs")]
    pub runs: usize,
    #[serde(default = "default_max_ticks")]
    pub max_ticks: u32,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default)]
    pub seeds: Option<Vec<u64>>,
    #[serde(default = "default_hold_ticks")]
    pub hold_ticks: u32,
    #[serde(default = "default_cell_size")]
    pub cell_size: f32,
    #[serde(default)]
    pub plane: SpatialPlane,
    #[serde(default)]
    pub win_pointer: Option<String>,
    #[serde(default)]
    pub win_value: Option<Value>,
    #[serde(default)]
    pub loss_pointer: Option<String>,
    #[serde(default)]
    pub loss_value: Option<Value>,
    #[serde(default)]
    pub score_pointer: Option<String>,
    #[serde(default)]
    pub player_entity: Option<String>,
    #[serde(default)]
    pub goal_entities: Vec<String>,
    #[serde(default)]
    pub hazard_entities: Vec<String>,
    #[serde(default)]
    pub target_points: Vec<TargetPointSpec>,
    #[serde(default)]
    pub reach_radius: Option<f32>,
    #[serde(default)]
    pub actions: Option<Vec<String>>,
    #[serde(default)]
    pub weights: BTreeMap<String, ActionWeightSpec>,
    #[serde(default)]
    pub compare_policies: Vec<BotPolicyKind>,
    #[serde(default)]
    pub serial: bool,
}

fn default_runs() -> usize {
    DEFAULT_PLAYTEST_RUNS
}
fn default_max_ticks() -> u32 {
    DEFAULT_PLAYTEST_TICKS
}
fn default_seed() -> u64 {
    1
}
fn default_hold_ticks() -> u32 {
    DEFAULT_HOLD_TICKS
}
fn default_cell_size() -> f32 {
    DEFAULT_CELL_SIZE
}

impl Default for PlaytestRequest {
    fn default() -> Self {
        Self {
            scene: None,
            policy: BotPolicyKind::Random,
            runs: DEFAULT_PLAYTEST_RUNS,
            max_ticks: DEFAULT_PLAYTEST_TICKS,
            seed: 1,
            seeds: None,
            hold_ticks: DEFAULT_HOLD_TICKS,
            cell_size: DEFAULT_CELL_SIZE,
            plane: SpatialPlane::Auto,
            win_pointer: None,
            win_value: None,
            loss_pointer: None,
            loss_value: None,
            score_pointer: None,
            player_entity: None,
            goal_entities: Vec::new(),
            hazard_entities: Vec::new(),
            target_points: Vec::new(),
            reach_radius: None,
            actions: None,
            weights: BTreeMap::new(),
            compare_policies: Vec::new(),
            serial: false,
        }
    }
}

impl PlaytestRequest {
    pub fn from_cli_args(args: &PlaytestArgs) -> Result<Self, CliError> {
        let mut req = if let Some(path) = &args.request {
            let bytes = crate::read_request_bytes(path, crate::store::MAX_DOCUMENT_BYTES)?;
            serde_json::from_slice::<PlaytestRequest>(&bytes).map_err(|error| {
                CliError::new(
                    "invalid_playtest_request",
                    error.to_string(),
                    json!({ "path": path }),
                )
            })?
        } else {
            PlaytestRequest {
                scene: args.scene.clone(),
                policy: args.policy,
                runs: args.runs,
                max_ticks: args.max_ticks,
                seed: args.seed,
                seeds: None,
                hold_ticks: args.hold_ticks,
                cell_size: args.cell_size,
                plane: args.plane,
                win_pointer: args.win_pointer.clone(),
                win_value: args
                    .win_value
                    .as_deref()
                    .map(crate::set::parse_json_value)
                    .transpose()?,
                loss_pointer: args.loss_pointer.clone(),
                loss_value: args
                    .loss_value
                    .as_deref()
                    .map(crate::set::parse_json_value)
                    .transpose()?,
                score_pointer: args.score_pointer.clone(),
                player_entity: args.player_entity.clone(),
                goal_entities: Vec::new(),
                hazard_entities: Vec::new(),
                target_points: Vec::new(),
                reach_radius: None,
                actions: args.actions.as_deref().map(parse_csv_actions),
                weights: parse_weights_arg(args.weights.as_deref())?,
                compare_policies: Vec::new(),
                serial: args.serial,
            }
        };
        if args.request.is_some() {
            if let Some(scene) = &args.scene {
                req.scene = Some(scene.clone());
            }
            if args.serial {
                req.serial = true;
            }
        }
        Ok(req)
    }
}

fn parse_csv_actions(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_weights_arg(raw: Option<&str>) -> Result<BTreeMap<String, ActionWeightSpec>, CliError> {
    let Some(raw) = raw else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_str::<BTreeMap<String, ActionWeightSpec>>(raw).map_err(|error| {
        CliError::new(
            "invalid_playtest_weights",
            format!("Invalid --weights JSON object: {error}"),
            json!({ "weights": raw }),
        )
    })
}

// ---------------------------------------------------------------------------
// Deterministic Seeded PRNG (SplitMix64 -> Xoshiro128**)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Pure deterministic `xoshiro128**` PRNG — zero OS entropy, zero float drift.
#[derive(Clone, Debug)]
struct DeterministicRng {
    s: [u32; 4],
}

impl DeterministicRng {
    fn from_seed(seed: u64, salt: u64) -> Self {
        let mut sm = SplitMix64::new(seed ^ salt);
        let a = sm.next_u64();
        let b = sm.next_u64();
        let mut s = [a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32];
        if s == [0, 0, 0, 0] {
            s[0] = 0x9e37_79b9;
        }
        Self { s }
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 9;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(11);
        result
    }

    /// Uniform float in `[0.0, 1.0)`.
    #[inline]
    fn next_f32(&mut self) -> f32 {
        ((self.next_u32() >> 8) as f32) * (1.0 / 16_777_216.0)
    }

    #[inline]
    fn gen_range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u32() as usize) % upper
    }
}

// ---------------------------------------------------------------------------
// Action Space & Scene Introspection
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ActionSpec {
    name: String,
    minimum: f32,
    maximum: f32,
    default: f32,
}

impl ActionSpec {
    fn is_bipolar(&self) -> bool {
        self.minimum < 0.0 && self.maximum > 0.0
    }
}

#[derive(Clone, Debug)]
struct ReachTarget {
    entity_id: Option<String>,
    label: String,
    position: [f32; 3],
    radius: f32,
}

#[derive(Clone, Debug)]
struct ResolvedConfig {
    scene_path: String,
    runs: usize,
    seeds: Vec<u64>,
    max_ticks: u32,
    hold_ticks: u32,
    cell_size: f32,
    plane: SpatialPlane,
    actions: Vec<ActionSpec>,
    player_entity: Option<String>,
    goal_entities: Vec<String>,
    hazard_entities: Vec<String>,
    reach_targets: Vec<ReachTarget>,
    reference_cell_count: usize,
    win_pointer: Option<String>,
    win_value: Option<Value>,
    loss_pointer: Option<String>,
    loss_value: Option<Value>,
    score_pointer: Option<String>,
    weights: BTreeMap<String, ActionWeightSpec>,
    serial: bool,
}

// ---------------------------------------------------------------------------
// Episode Outcomes & Report Structures
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeOutcomeKind {
    Win,
    Loss,
    Timeout,
    Fault,
}

#[derive(Clone, Debug)]
struct EpisodeResult {
    seed: u64,
    outcome: EpisodeOutcomeKind,
    ticks: u32,
    final_score: Option<f64>,
    fault: Option<String>,
    longest_stall_ticks: u32,
    visited_cells: BTreeMap<(i32, i32), u32>,
    target_min_dist: Vec<f32>,
    action_ticks: BTreeMap<String, u64>,
    total_active_action_ticks: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PercentileStats {
    pub count: usize,
    pub min: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub p90: f64,
    pub max: f64,
    pub mean: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutcomeSummary {
    pub wins: usize,
    pub losses: usize,
    pub timeouts: usize,
    pub faults: usize,
    pub win_rate: f64,
    pub loss_rate: f64,
    pub timeout_rate: f64,
    pub fault_rate: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HeatmapCell {
    pub cell: [i32; 2],
    pub visits: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UnreachableArea {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub label: String,
    pub position: [f32; 3],
    pub reach_radius: f64,
    pub min_distance_seen: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpatialReport {
    pub plane: String,
    pub cell_size: f64,
    pub visited_cells: usize,
    pub reference_cells: usize,
    pub coverage_ratio: f64,
    pub heatmap_top_cells: Vec<HeatmapCell>,
    pub unreachable_areas: Vec<UnreachableArea>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DominantStrategyWarning {
    pub action: String,
    pub share: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PacingWarning {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub details: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StrategyReport {
    pub action_frequencies: BTreeMap<String, f64>,
    pub winning_action_frequencies: BTreeMap<String, f64>,
    pub action_entropy: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dominant_strategy: Option<DominantStrategyWarning>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReplaySpec {
    pub scene: String,
    pub policy: BotPolicyKind,
    pub seed: u64,
    pub max_ticks: u32,
    pub hold_ticks: u32,
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutlierSeed {
    pub seed: u64,
    pub outcome: EpisodeOutcomeKind,
    pub ticks: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stall_ticks: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
    pub replay: ReplaySpec,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutlierSeeds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fastest_win: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fastest_death: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highest_score: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longest_stall: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_fault: Option<OutlierSeed>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PolicyPlaytestReport {
    pub scene: String,
    pub policy: BotPolicyKind,
    pub runs: usize,
    pub base_seed: u64,
    pub max_ticks: u32,
    pub hold_ticks: u32,
    pub execution_mode: String,
    pub workers_used: usize,
    pub actions_used: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_entity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub win_pointer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loss_pointer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_pointer: Option<String>,
    pub outcomes: OutcomeSummary,
    pub completion_ticks: Option<PercentileStats>,
    pub time_to_first_death: Option<PercentileStats>,
    pub survival_ticks: PercentileStats,
    pub score_stats: Option<PercentileStats>,
    pub spatial: SpatialReport,
    pub strategy: StrategyReport,
    pub pacing_warnings: Vec<PacingWarning>,
    pub outliers: OutlierSeeds,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillSpread {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_random_win_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_noop_win_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_random_survival_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_random_score_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explore_vs_random_coverage_delta: Option<f64>,
    pub purposeful_outperforms_random: bool,
    pub warnings: Vec<PacingWarning>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ComparePlaytestReport {
    pub scene: String,
    pub policy: BotPolicyKind,
    pub runs_per_policy: usize,
    pub base_seed: u64,
    pub max_ticks: u32,
    pub execution_mode: String,
    pub workers_used: usize,
    pub policies: BTreeMap<String, PolicyPlaytestReport>,
    pub skill_spread: SkillSpread,
}

// ---------------------------------------------------------------------------
// Public Entrypoints
// ---------------------------------------------------------------------------

pub fn run_project_playtest(
    project: &Project,
    request: PlaytestRequest,
) -> Result<Value, CliError> {
    validate_request(&request)?;
    let scene_path = resolve_scene_path(project.root(), request.scene.as_deref())?;
    let _guard = project.observation_guard()?;
    let full_path = project.scene_path(&scene_path)?;
    let store = SceneStore::open_for_observation(&full_path)?;
    let mut loaded = store.read_scene_model()?;
    project.hydrate_scene_rigs(&mut loaded.model)?;
    let factory = engine_runtime::installed_application();
    run_scene_playtest_with_factory(&scene_path, &loaded.model, request, factory)
}

pub fn run_scene_playtest_with_factory(
    scene_path: &str,
    scene: &Scene,
    request: PlaytestRequest,
    factory: Option<ApplicationFactory>,
) -> Result<Value, CliError> {
    validate_request(&request)?;
    let resolved = resolve_config(scene_path, scene, &request, factory)?;

    if request.policy == BotPolicyKind::Compare {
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
        let mut policies = BTreeMap::new();
        for policy in compare_list {
            let report = execute_policy(scene, &resolved, policy, factory)?;
            policies.insert(policy.as_str().to_owned(), report);
        }
        let skill_spread = compute_skill_spread(&policies);
        let workers_used = effective_worker_count(resolved.serial, resolved.runs);
        let compare_report = ComparePlaytestReport {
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
        return serde_json::to_value(&compare_report).map_err(crate::serialization_error);
    }

    let report = execute_policy(scene, &resolved, request.policy, factory)?;
    serde_json::to_value(&report).map_err(crate::serialization_error)
}

// ---------------------------------------------------------------------------
// Validation & Configuration Resolution
// ---------------------------------------------------------------------------

fn validate_request(request: &PlaytestRequest) -> Result<(), CliError> {
    let run_count = request.seeds.as_ref().map_or(request.runs, Vec::len);
    if run_count == 0 || run_count > MAX_PLAYTEST_RUNS {
        return Err(CliError::new(
            "invalid_playtest_request",
            format!("runs must be in 1..={MAX_PLAYTEST_RUNS}, got {run_count}"),
            json!({ "runs": run_count }),
        ));
    }
    if request.max_ticks == 0 || request.max_ticks > MAX_PLAYTEST_TICKS {
        return Err(CliError::new(
            "invalid_playtest_request",
            format!(
                "max_ticks must be in 1..={MAX_PLAYTEST_TICKS}, got {}",
                request.max_ticks
            ),
            json!({ "max_ticks": request.max_ticks }),
        ));
    }
    if request.hold_ticks == 0 || request.hold_ticks > 600 {
        return Err(CliError::new(
            "invalid_playtest_request",
            format!("hold_ticks must be in 1..=600, got {}", request.hold_ticks),
            json!({ "hold_ticks": request.hold_ticks }),
        ));
    }
    if !request.cell_size.is_finite() || request.cell_size <= 0.0 || request.cell_size > 10_000.0 {
        return Err(CliError::new(
            "invalid_playtest_request",
            format!(
                "cell_size must be finite and in (0, 10000], got {}",
                request.cell_size
            ),
            json!({ "cell_size": request.cell_size }),
        ));
    }
    for (name, ptr) in [
        ("win_pointer", request.win_pointer.as_deref()),
        ("loss_pointer", request.loss_pointer.as_deref()),
        ("score_pointer", request.score_pointer.as_deref()),
    ] {
        if let Some(p) = ptr
            && !p.starts_with('/')
        {
            return Err(CliError::new(
                "invalid_playtest_request",
                format!("{name} must be an RFC 6901 JSON pointer starting with '/'"),
                json!({ name: p }),
            ));
        }
    }
    for (action, spec) in &request.weights {
        let w = spec.weight();
        if !w.is_finite() || w < 0.0 {
            return Err(CliError::new(
                "invalid_playtest_request",
                format!("weight for action '{action}' must be finite and >= 0"),
                json!({ "action": action, "weight": w }),
            ));
        }
        if let Some(v) = spec.value()
            && !v.is_finite()
        {
            return Err(CliError::new(
                "invalid_playtest_request",
                format!("value for weighted action '{action}' must be finite"),
                json!({ "action": action }),
            ));
        }
        if let Some(h) = spec.hold_ticks()
            && (h == 0 || h > 600)
        {
            return Err(CliError::new(
                "invalid_playtest_request",
                format!("hold_ticks for weighted action '{action}' must be in 1..=600"),
                json!({ "action": action, "hold_ticks": h }),
            ));
        }
    }
    if let Some(radius) = request.reach_radius
        && (!radius.is_finite() || radius <= 0.0)
    {
        return Err(CliError::new(
            "invalid_playtest_request",
            "reach_radius must be finite and > 0",
            json!({ "reach_radius": radius }),
        ));
    }
    Ok(())
}

fn resolve_scene_path(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_playtest_request",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }
    let manifest_path = project_root.join("engine.toml");
    if manifest_path.is_file() {
        let raw =
            fs::read_to_string(&manifest_path).map_err(|err| CliError::io(&manifest_path, err))?;
        if let Ok(parsed) = toml::from_str::<toml::Value>(&raw)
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
        "No --scene provided and no entry_scene found in engine.toml",
        json!({ "hint": "Pass --scene <relative-scene-path> (for example --scene scenes/main.scene.json)." }),
    ))
}

fn build_simulation(
    scene: &Scene,
    seed: u64,
    factory: Option<ApplicationFactory>,
) -> Result<Simulation, String> {
    let mut sim = match factory {
        Some(f) => Simulation::from_builder(f()?, scene.clone(), seed)?,
        None => Simulation::new(scene.clone(), seed)?,
    };
    sim.engine_mut().set_parallel_systems(false);
    Ok(sim)
}

fn resolve_config(
    scene_path: &str,
    scene: &Scene,
    request: &PlaytestRequest,
    factory: Option<ApplicationFactory>,
) -> Result<ResolvedConfig, CliError> {
    let seeds: Vec<u64> = match &request.seeds {
        Some(explicit) => explicit.clone(),
        None => (0..request.runs)
            .map(|i| request.seed.wrapping_add(i as u64))
            .collect(),
    };
    let probe_seed = seeds.first().copied().unwrap_or(1);
    let probe = build_simulation(scene, probe_seed, factory).map_err(|error| {
        CliError::new(
            "playtest_init_failed",
            error,
            json!({ "scene": scene_path }),
        )
    })?;
    let engine = probe.engine();
    let catalog = engine.catalog();

    // 1. Discover action space from catalog + scene input maps.
    let mut action_map: BTreeMap<String, ActionSpec> = BTreeMap::new();
    if let Some(actions_obj) = catalog.get("actions").and_then(Value::as_object) {
        for (name, desc) in actions_obj {
            // Skip system meta-controls like pause/restart unless explicitly requested.
            let minimum = desc.get("minimum").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let maximum = desc.get("maximum").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            let default = desc.get("default").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            action_map.insert(
                name.clone(),
                ActionSpec {
                    name: name.clone(),
                    minimum,
                    maximum,
                    default,
                },
            );
        }
    }
    for entity in scene.entities.values() {
        if let Some(imap) = entity.components.get("engine.input_map@1")
            && let Some(bindings) = imap.get("bindings").and_then(Value::as_array)
        {
            for binding in bindings {
                if let Some(name) = binding.get("action").and_then(Value::as_str) {
                    action_map.entry(name.to_owned()).or_insert_with(|| {
                        let scale = binding.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
                        let is_axis = scale < 0.0
                            || name.contains("move_")
                            || name.contains("axis")
                            || name == "aim"
                            || name == "orbit";
                        ActionSpec {
                            name: name.to_owned(),
                            minimum: if is_axis { -1.0 } else { 0.0 },
                            maximum: 1.0,
                            default: 0.0,
                        }
                    });
                }
            }
        }
    }

    let actions: Vec<ActionSpec> = if let Some(explicit) = &request.actions {
        let mut out = Vec::new();
        for name in explicit {
            if let Some(spec) = action_map.get(name) {
                out.push(spec.clone());
            } else {
                let is_axis = name.contains("move_") || name == "aim" || name == "orbit";
                out.push(ActionSpec {
                    name: name.clone(),
                    minimum: if is_axis { -1.0 } else { 0.0 },
                    maximum: 1.0,
                    default: 0.0,
                });
            }
        }
        out
    } else {
        let mut filtered: Vec<ActionSpec> = action_map
            .values()
            .filter(|a| !matches!(a.name.as_str(), "pause" | "restart" | "quit"))
            .cloned()
            .collect();
        if filtered.is_empty() {
            filtered = action_map.values().cloned().collect();
        }
        filtered
    };

    // 2. Determine spatial plane (XY for 2D scenes, XZ for 3D scenes).
    let plane = resolve_plane(request.plane, scene, &actions);

    // 3. Resolve player, goal, hazard entities and reachability targets.
    let player_entity = resolve_player_entity(scene, engine, request.player_entity.as_deref())?;
    let (goal_entities, hazard_entities) = resolve_goals_and_hazards(
        scene,
        player_entity.as_deref(),
        &request.goal_entities,
        &request.hazard_entities,
    );

    let reach_radius = request
        .reach_radius
        .unwrap_or_else(|| request.cell_size.max(2.5));
    let reach_targets = build_reach_targets(
        scene,
        player_entity.as_deref(),
        &goal_entities,
        &request.target_points,
        reach_radius,
    );
    let reference_cell_count = compute_reference_cell_count(scene, plane, request.cell_size);

    // 4. Auto-detect outcome/score pointers when omitted.
    let (auto_win, auto_loss, auto_score) = detect_default_pointers(engine);
    let win_pointer = request.win_pointer.clone().or(auto_win);
    let loss_pointer = request.loss_pointer.clone().or(auto_loss);
    let score_pointer = request.score_pointer.clone().or(auto_score);

    Ok(ResolvedConfig {
        scene_path: scene_path.to_owned(),
        runs: seeds.len(),
        seeds,
        max_ticks: request.max_ticks,
        hold_ticks: request.hold_ticks,
        cell_size: request.cell_size,
        plane,
        actions,
        player_entity,
        goal_entities,
        hazard_entities,
        reach_targets,
        reference_cell_count,
        win_pointer,
        win_value: request.win_value.clone(),
        loss_pointer,
        loss_value: request.loss_value.clone(),
        score_pointer,
        weights: request.weights.clone(),
        serial: request.serial,
    })
}

fn resolve_plane(requested: SpatialPlane, scene: &Scene, actions: &[ActionSpec]) -> SpatialPlane {
    if requested != SpatialPlane::Auto {
        return requested;
    }
    let has_2d_components = scene.entities.values().any(|e| {
        e.components.keys().any(|k| {
            k.contains("2d@")
                || k.contains("sprite")
                || k.contains("tilemap")
                || k.contains("grid_map")
        })
    });
    let has_move_y = actions.iter().any(|a| a.name == "move_y");
    let has_move_z = actions.iter().any(|a| a.name == "move_z");
    if has_move_z && !has_move_y {
        SpatialPlane::Xz
    } else if has_2d_components || has_move_y {
        SpatialPlane::Xy
    } else {
        SpatialPlane::Xz
    }
}

fn resolve_entity_ref(scene: &Scene, query: &str) -> Option<String> {
    if scene.entities.contains_key(query) {
        return Some(query.to_owned());
    }
    let mut matches: Vec<&String> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.label.eq_ignore_ascii_case(query))
        .map(|(id, _)| id)
        .collect();
    matches.sort();
    matches.first().map(|id| (*id).clone())
}

fn resolve_player_entity(
    scene: &Scene,
    engine: &Engine,
    explicit: Option<&str>,
) -> Result<Option<String>, CliError> {
    if let Some(q) = explicit {
        return resolve_entity_ref(scene, q).map(Some).ok_or_else(|| {
            CliError::new(
                "unknown_player_entity",
                format!("Player entity '{q}' was not found in scene"),
                json!({ "player_entity": q }),
            )
        });
    }
    let mut candidates: Vec<(u8, String)> = Vec::new();
    for (id, entity) in &scene.entities {
        let label = entity.label.to_ascii_lowercase();
        let has_transform = entity.components.contains_key("engine.transform3d@1")
            || engine.world().get::<Transform>(id).is_some();
        if !has_transform {
            continue;
        }
        let score = if label.contains("player")
            || label.contains("hero")
            || label.contains("runner")
            || label.contains("marble")
            || label.contains("launcher")
            || entity
                .components
                .contains_key("engine.character_controller@1")
            || entity.components.contains_key("engine.character_motor2d@1")
        {
            0
        } else if label.contains("actor") || label.contains("character") || label.contains("ship") {
            1
        } else {
            continue;
        };
        candidates.push((score, id.clone()));
    }
    candidates.sort();
    Ok(candidates.into_iter().next().map(|(_, id)| id))
}

fn is_goal_label(label: &str) -> bool {
    const GOAL_WORDS: &[&str] = &[
        "goal",
        "objective",
        "relay",
        "crystal",
        "beacon",
        "coin",
        "prism",
        "pickup",
        "target",
        "gate",
        "extract",
        "exit",
        "finish",
        "flag",
        "gem",
        "star",
        "orb",
        "checkpoint",
    ];
    GOAL_WORDS.iter().any(|w| label.contains(w))
}

fn is_hazard_label(label: &str) -> bool {
    const HAZARD_WORDS: &[&str] = &[
        "hazard", "enemy", "drone", "sentinel", "spike", "trap", "lava", "pit", "turret", "boss",
        "guard", "sentry", "swarm", "laser", "bomb",
    ];
    HAZARD_WORDS.iter().any(|w| label.contains(w))
}

fn resolve_goals_and_hazards(
    scene: &Scene,
    player_id: Option<&str>,
    explicit_goals: &[String],
    explicit_hazards: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut goals = Vec::new();
    if !explicit_goals.is_empty() {
        for g in explicit_goals {
            if let Some(id) = resolve_entity_ref(scene, g)
                && !goals.contains(&id)
            {
                goals.push(id);
            }
        }
    } else {
        for (id, entity) in &scene.entities {
            if Some(id.as_str()) == player_id {
                continue;
            }
            if !entity.components.contains_key("engine.transform3d@1") {
                continue;
            }
            let lower = entity.label.to_ascii_lowercase();
            if is_goal_label(&lower) && !is_hazard_label(&lower) {
                goals.push(id.clone());
            }
        }
    }
    goals.sort();

    let mut hazards = Vec::new();
    if !explicit_hazards.is_empty() {
        for h in explicit_hazards {
            if let Some(id) = resolve_entity_ref(scene, h)
                && !hazards.contains(&id)
            {
                hazards.push(id);
            }
        }
    } else {
        for (id, entity) in &scene.entities {
            if Some(id.as_str()) == player_id {
                continue;
            }
            if !entity.components.contains_key("engine.transform3d@1") {
                continue;
            }
            let lower = entity.label.to_ascii_lowercase();
            if is_hazard_label(&lower) {
                hazards.push(id.clone());
            }
        }
    }
    hazards.sort();
    (goals, hazards)
}

fn extract_scene_translation(entity: &engine_model::EntityDef) -> Option<[f32; 3]> {
    let t = entity
        .components
        .get("engine.transform3d@1")?
        .get("translation")?
        .as_array()?;
    if t.len() != 3 {
        return None;
    }
    let x = t[0].as_f64()? as f32;
    let y = t[1].as_f64()? as f32;
    let z = t[2].as_f64()? as f32;
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Some([x, y, z])
    } else {
        None
    }
}

fn build_reach_targets(
    scene: &Scene,
    player_id: Option<&str>,
    goal_entities: &[String],
    explicit_points: &[TargetPointSpec],
    default_radius: f32,
) -> Vec<ReachTarget> {
    let mut targets = Vec::new();
    for pt in explicit_points {
        targets.push(ReachTarget {
            entity_id: None,
            label: pt.label.clone(),
            position: pt.position,
            radius: pt.radius.unwrap_or(default_radius),
        });
    }
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    for id in goal_entities {
        if let Some(entity) = scene.entities.get(id)
            && let Some(pos) = extract_scene_translation(entity)
        {
            seen_ids.insert(id.clone());
            targets.push(ReachTarget {
                entity_id: Some(id.clone()),
                label: if entity.label.is_empty() {
                    id.clone()
                } else {
                    entity.label.clone()
                },
                position: pos,
                radius: default_radius,
            });
        }
    }
    // Also include authored navmesh region centroids if present in the scene.
    for (id, entity) in &scene.entities {
        if Some(id.as_str()) == player_id || seen_ids.contains(id) {
            continue;
        }
        if let Some(nav) = entity.components.get("engine.navigation_mesh@1")
            && let Some(verts) = nav.get("vertices").and_then(Value::as_array)
            && !verts.is_empty()
        {
            // Pick up to 4 extremal navmesh corners as reachability probes.
            let mut parsed: Vec<[f32; 3]> = Vec::new();
            for v in verts {
                if let Some(arr) = v.as_array()
                    && arr.len() == 3
                    && let (Some(x), Some(y), Some(z)) =
                        (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
                {
                    parsed.push([x as f32, y as f32, z as f32]);
                }
            }
            if !parsed.is_empty() {
                let mut sum = [0.0f64; 3];
                for p in &parsed {
                    sum[0] += f64::from(p[0]);
                    sum[1] += f64::from(p[1]);
                    sum[2] += f64::from(p[2]);
                }
                let n = parsed.len() as f64;
                targets.push(ReachTarget {
                    entity_id: Some(id.clone()),
                    label: format!("navmesh:{}", entity.label),
                    position: [
                        (sum[0] / n) as f32,
                        (sum[1] / n) as f32,
                        (sum[2] / n) as f32,
                    ],
                    radius: default_radius.max(3.0),
                });
            }
        }
    }
    targets
}

fn project_plane(pos: [f32; 3], plane: SpatialPlane) -> [f32; 2] {
    match plane {
        SpatialPlane::Xy => [pos[0], pos[1]],
        SpatialPlane::Xz | SpatialPlane::Auto => [pos[0], pos[2]],
    }
}

fn to_grid_cell(pos: [f32; 3], plane: SpatialPlane, cell_size: f32) -> (i32, i32) {
    let p = project_plane(pos, plane);
    let cx = (p[0] / cell_size).floor() as i32;
    let cy = (p[1] / cell_size).floor() as i32;
    (cx, cy)
}

fn compute_reference_cell_count(scene: &Scene, plane: SpatialPlane, cell_size: f32) -> usize {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for entity in scene.entities.values() {
        if let Some(pos) = extract_scene_translation(entity) {
            let p = project_plane(pos, plane);
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
            any = true;
        }
    }
    if !any {
        return 1;
    }
    let cx_min = (min_x / cell_size).floor() as i64;
    let cx_max = (max_x / cell_size).floor() as i64;
    let cy_min = (min_y / cell_size).floor() as i64;
    let cy_max = (max_y / cell_size).floor() as i64;
    let w = (cx_max - cx_min + 1).clamp(1, 256) as usize;
    let h = (cy_max - cy_min + 1).clamp(1, 256) as usize;
    (w * h).max(1)
}

fn escape_pointer_segment(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

fn detect_default_pointers(engine: &Engine) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(snap) = engine.snapshot() else {
        return (None, None, None);
    };
    let Ok(snap_val) = serde_json::to_value(&snap) else {
        return (None, None, None);
    };
    let Some(resources) = snap_val.get("resources").and_then(Value::as_object) else {
        return (None, None, None);
    };
    let mut win_ptr = None;
    let mut loss_ptr = None;
    let mut score_ptr = None;
    for (res_name, res_val) in resources {
        if res_name.starts_with("engine.") {
            continue;
        }
        let Some(obj) = res_val.as_object() else {
            continue;
        };
        let base = format!("/resources/{}", escape_pointer_segment(res_name));
        if win_ptr.is_none() {
            for key in ["phase", "completed", "victory", "won", "state"] {
                if obj.contains_key(key) {
                    win_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
        if loss_ptr.is_none() {
            for key in [
                "phase",
                "defeated",
                "game_over",
                "player_health",
                "health",
                "hp",
                "player_shields",
                "lives",
            ] {
                if obj.contains_key(key) {
                    loss_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
        if score_ptr.is_none() {
            for key in ["score", "points", "kills", "relays", "attuned_crystals"] {
                if obj.get(key).is_some_and(Value::is_number) {
                    score_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
    }
    (win_ptr, loss_ptr, score_ptr)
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
    scene: &Scene,
    config: &ResolvedConfig,
    policy: BotPolicyKind,
    factory: Option<ApplicationFactory>,
) -> Result<PolicyPlaytestReport, CliError> {
    let runs = config.runs;
    let slots: Mutex<Vec<Option<Result<EpisodeResult, String>>>> =
        Mutex::new((0..runs).map(|_| None).collect());

    let run_range = |range: std::ops::Range<usize>| {
        let mut local: Vec<(usize, Result<EpisodeResult, String>)> =
            Vec::with_capacity(range.len());
        for idx in range {
            let seed = config.seeds[idx];
            let res = run_single_episode(scene, config, policy, seed, factory);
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

fn run_single_episode(
    scene: &Scene,
    config: &ResolvedConfig,
    policy: BotPolicyKind,
    seed: u64,
    factory: Option<ApplicationFactory>,
) -> Result<EpisodeResult, String> {
    let mut sim = build_simulation(scene, seed, factory)?;
    let mut rng = DeterministicRng::from_seed(seed, policy.salt());
    let mut bot_state = BotEpisodeState::new(config.hold_ticks);

    let mut visited_cells: BTreeMap<(i32, i32), u32> = BTreeMap::new();
    let mut target_min_dist: Vec<f32> = vec![f32::INFINITY; config.reach_targets.len()];
    let mut action_ticks: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_active_action_ticks: u64 = 0;

    let mut last_pos: Option<[f32; 2]> = None;
    let mut current_stall: u32 = 0;
    let mut longest_stall: u32 = 0;
    let mut final_score: Option<f64> = None;

    // Sample initial position & target distances at tick 0.
    observe_spatial(
        sim.engine(),
        config,
        &mut visited_cells,
        &mut target_min_dist,
        &mut last_pos,
        &mut current_stall,
        &mut longest_stall,
    );

    let mut outcome = EpisodeOutcomeKind::Timeout;
    let mut ticks_completed: u32 = 0;
    let mut fault_msg: Option<String> = None;

    for tick in 0..config.max_ticks {
        let input = bot_state.next_input(policy, tick, sim.engine(), config, &mut rng);
        for (name, val) in &input.actions {
            if val.abs() > 1e-4 {
                *action_ticks.entry(name.clone()).or_insert(0) += 1;
                total_active_action_ticks += 1;
            }
        }
        if let Err(err) = sim.engine_mut().step(input) {
            ticks_completed = tick + 1;
            outcome = EpisodeOutcomeKind::Fault;
            fault_msg = Some(err);
            break;
        }
        ticks_completed = tick + 1;

        observe_spatial(
            sim.engine(),
            config,
            &mut visited_cells,
            &mut target_min_dist,
            &mut last_pos,
            &mut current_stall,
            &mut longest_stall,
        );

        let mut cached_hash = None;
        if let Some(score_ptr) = config.score_pointer.as_deref()
            && let Some(val) = read_pointer_fast(sim.engine(), &mut cached_hash, score_ptr)?
            && let Some(num) = val.as_f64()
            && num.is_finite()
        {
            final_score = Some(num);
        }

        if let Some(win_ptr) = config.win_pointer.as_deref()
            && let Some(val) = read_pointer_fast(sim.engine(), &mut cached_hash, win_ptr)?
            && matches_win_condition(&val, config.win_value.as_ref())
        {
            outcome = EpisodeOutcomeKind::Win;
            break;
        }

        if let Some(loss_ptr) = config.loss_pointer.as_deref()
            && let Some(val) = read_pointer_fast(sim.engine(), &mut cached_hash, loss_ptr)?
            && matches_loss_condition(loss_ptr, &val, config.loss_value.as_ref())
        {
            outcome = EpisodeOutcomeKind::Loss;
            break;
        }
    }

    Ok(EpisodeResult {
        seed,
        outcome,
        ticks: ticks_completed,
        final_score,
        fault: fault_msg,
        longest_stall_ticks: longest_stall,
        visited_cells,
        target_min_dist,
        action_ticks,
        total_active_action_ticks,
    })
}

fn read_pointer_fast(
    engine: &Engine,
    cached_hash: &mut Option<String>,
    pointer: &str,
) -> Result<Option<Value>, String> {
    match read_engine_pointer(engine, cached_hash, pointer)? {
        Some(opt) => Ok(opt),
        None => {
            let snap = engine.snapshot()?;
            let val = serde_json::to_value(&snap).map_err(|e| e.to_string())?;
            Ok(val.pointer(pointer).cloned())
        }
    }
}

fn matches_win_condition(value: &Value, expected: Option<&Value>) -> bool {
    if let Some(exp) = expected {
        return value == exp;
    }
    match value {
        Value::Bool(b) => *b,
        Value::String(s) => {
            let lower = s.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "win" | "won" | "victory" | "complete" | "completed" | "cleared"
            )
        }
        Value::Number(n) => n.as_f64().is_some_and(|v| v > 0.0),
        _ => false,
    }
}

fn matches_loss_condition(pointer: &str, value: &Value, expected: Option<&Value>) -> bool {
    if let Some(exp) = expected {
        return value == exp;
    }
    match value {
        Value::Bool(b) => *b,
        Value::String(s) => {
            let lower = s.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "loss" | "lost" | "lose" | "defeat" | "defeated" | "dead" | "game_over" | "failed"
            )
        }
        Value::Number(n) => {
            let lower = pointer.to_ascii_lowercase();
            let is_vital = lower.ends_with("/hp")
                || lower.ends_with("/health")
                || lower.ends_with("/player_health")
                || lower.ends_with("/lives")
                || lower.ends_with("/shields")
                || lower.ends_with("/player_shields");
            is_vital && n.as_f64().is_some_and(|v| v <= 0.0)
        }
        _ => false,
    }
}

fn observe_spatial(
    engine: &Engine,
    config: &ResolvedConfig,
    visited_cells: &mut BTreeMap<(i32, i32), u32>,
    target_min_dist: &mut [f32],
    last_pos: &mut Option<[f32; 2]>,
    current_stall: &mut u32,
    longest_stall: &mut u32,
) {
    let Some(player_id) = config.player_entity.as_deref() else {
        return;
    };
    let Some(tf) = engine.world().get::<Transform>(player_id) else {
        return;
    };
    let pos = tf.translation;
    if !pos.iter().all(|v| v.is_finite()) {
        return;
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
}

// ---------------------------------------------------------------------------
// Bot Decision Policies
// ---------------------------------------------------------------------------

struct BotEpisodeState {
    hold_ticks: u32,
    remaining_hold: u32,
    cached_input: InputState,
    local_visits: BTreeMap<(i32, i32), u32>,
    last_cell: Option<(i32, i32)>,
}

impl BotEpisodeState {
    fn new(hold_ticks: u32) -> Self {
        Self {
            hold_ticks: hold_ticks.max(1),
            remaining_hold: 0,
            cached_input: InputState::default(),
            local_visits: BTreeMap::new(),
            last_cell: None,
        }
    }

    fn next_input(
        &mut self,
        policy: BotPolicyKind,
        tick: u32,
        engine: &Engine,
        config: &ResolvedConfig,
        rng: &mut DeterministicRng,
    ) -> InputState {
        if policy == BotPolicyKind::Noop || config.actions.is_empty() {
            return InputState::default();
        }
        // Track player cell visits for `explore` and `goal_seek` fallback.
        if let Some(pid) = config.player_entity.as_deref()
            && let Some(tf) = engine.world().get::<Transform>(pid)
        {
            let cell = to_grid_cell(tf.translation, config.plane, config.cell_size);
            *self.local_visits.entry(cell).or_insert(0) += 1;
            if self.last_cell != Some(cell) {
                self.last_cell = Some(cell);
                if matches!(policy, BotPolicyKind::Explore | BotPolicyKind::GoalSeek) {
                    // Re-evaluate promptly upon entering a new grid cell.
                    self.remaining_hold = 0;
                }
            }
        }

        if self.remaining_hold > 0 {
            self.remaining_hold -= 1;
            return self.cached_input.clone();
        }

        let (input, hold) = match policy {
            BotPolicyKind::Noop | BotPolicyKind::Compare => {
                (InputState::default(), self.hold_ticks)
            }
            BotPolicyKind::Random => (sample_random_input(&config.actions, rng), self.hold_ticks),
            BotPolicyKind::Weighted => sample_weighted_input(config, rng, self.hold_ticks),
            BotPolicyKind::Explore => (
                sample_explore_input(engine, config, &self.local_visits, rng),
                self.hold_ticks,
            ),
            BotPolicyKind::GoalSeek => (
                sample_goal_seek_input(tick, engine, config, &self.local_visits, rng),
                self.hold_ticks.min(4).max(1),
            ),
        };
        self.cached_input = input.clone();
        self.remaining_hold = hold.saturating_sub(1);
        input
    }
}

fn sample_random_input(actions: &[ActionSpec], rng: &mut DeterministicRng) -> InputState {
    let mut map = BTreeMap::new();
    for action in actions {
        let value = if action.is_bipolar() {
            match rng.gen_range(3) {
                0 => action.minimum,
                1 => action.default,
                _ => action.maximum,
            }
        } else if rng.gen_range(2) == 1 {
            action.maximum
        } else {
            action.default
        };
        if value.abs() > 1e-6 || value != action.default {
            map.insert(action.name.clone(), value);
        }
    }
    InputState {
        actions: map,
        messages: Vec::new(),
    }
}

fn sample_weighted_input(
    config: &ResolvedConfig,
    rng: &mut DeterministicRng,
    default_hold: u32,
) -> (InputState, u32) {
    if config.weights.is_empty() {
        return (sample_random_input(&config.actions, rng), default_hold);
    }
    let mut candidates: Vec<(&str, &ActionWeightSpec, Option<&ActionSpec>)> = Vec::new();
    let mut total_weight = 0.0f64;
    for (name, spec) in &config.weights {
        let w = f64::from(spec.weight());
        if w > 0.0 {
            let meta = config.actions.iter().find(|a| a.name == *name);
            candidates.push((name.as_str(), spec, meta));
            total_weight += w;
        }
    }
    if candidates.is_empty() || total_weight <= 0.0 {
        return (InputState::default(), default_hold);
    }
    let mut pick = f64::from(rng.next_f32()) * total_weight;
    let mut chosen = candidates[0];
    for c in &candidates {
        let w = f64::from(c.1.weight());
        if pick < w {
            chosen = *c;
            break;
        }
        pick -= w;
    }
    let (name, spec, meta) = chosen;
    let value = match spec.value() {
        Some(v) => match meta {
            Some(m) => v.clamp(m.minimum, m.maximum),
            None => v,
        },
        None => match meta {
            Some(m) if m.is_bipolar() => {
                if rng.gen_range(2) == 0 {
                    m.minimum
                } else {
                    m.maximum
                }
            }
            Some(m) => m.maximum,
            None => 1.0,
        },
    };
    let mut map = BTreeMap::new();
    map.insert(name.to_owned(), value);
    let hold = spec.hold_ticks().unwrap_or(default_hold);
    (
        InputState {
            actions: map,
            messages: Vec::new(),
        },
        hold,
    )
}

const COMPASS_8: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

fn sample_explore_input(
    engine: &Engine,
    config: &ResolvedConfig,
    visits: &BTreeMap<(i32, i32), u32>,
    rng: &mut DeterministicRng,
) -> InputState {
    let Some(pid) = config.player_entity.as_deref() else {
        return sample_random_input(&config.actions, rng);
    };
    let Some(tf) = engine.world().get::<Transform>(pid) else {
        return sample_random_input(&config.actions, rng);
    };
    let cell = to_grid_cell(tf.translation, config.plane, config.cell_size);

    let mut best_dir = [1.0f32, 0.0f32];
    let mut best_score = f32::NEG_INFINITY;
    for (dx, dy) in COMPASS_8 {
        let n1 = (cell.0 + dx, cell.1 + dy);
        let n2 = (cell.0 + dx * 2, cell.1 + dy * 2);
        let v1 = visits.get(&n1).copied().unwrap_or(0);
        let v2 = visits.get(&n2).copied().unwrap_or(0);
        let novelty = (if v1 == 0 {
            2.0
        } else {
            1.0 / (1.0 + v1 as f32)
        }) + 0.5
            * (if v2 == 0 {
                1.5
            } else {
                1.0 / (1.0 + v2 as f32)
            });
        let jitter = rng.next_f32() * 0.25;
        let score = novelty + jitter;
        if score > best_score {
            best_score = score;
            let len = ((dx * dx + dy * dy) as f32).sqrt();
            best_dir = [dx as f32 / len, dy as f32 / len];
        }
    }

    let mut input = steer_vector_to_input(best_dir, config, false, false, rng);
    // Periodically trigger secondary actions (jump/dash/interact/attack) to unlock doors/ledges.
    if rng.gen_range(5) == 0 {
        trigger_secondary_action(&config.actions, &mut input.actions, rng);
    }
    input
}

fn sample_goal_seek_input(
    tick: u32,
    engine: &Engine,
    config: &ResolvedConfig,
    visits: &BTreeMap<(i32, i32), u32>,
    rng: &mut DeterministicRng,
) -> InputState {
    let Some(pid) = config.player_entity.as_deref() else {
        return sample_random_input(&config.actions, rng);
    };
    let Some(player_tf) = engine.world().get::<Transform>(pid) else {
        return sample_random_input(&config.actions, rng);
    };
    let player_p = project_plane(player_tf.translation, config.plane);

    // Find nearest active goal entity (or fallback to unvisited explicit target points).
    let mut nearest_goal: Option<([f32; 2], f32)> = None;
    for gid in &config.goal_entities {
        let Some(view) = engine.world().entity_view(gid) else {
            continue;
        };
        if !view.is_active() {
            continue;
        }
        let Some(gtf) = view.get::<Transform>() else {
            continue;
        };
        let gp = project_plane(gtf.translation, config.plane);
        let dx = gp[0] - player_p[0];
        let dy = gp[1] - player_p[1];
        let d = (dx * dx + dy * dy).sqrt();
        if nearest_goal.is_none_or(|(_, best)| d < best) {
            nearest_goal = Some((gp, d));
        }
    }
    if nearest_goal.is_none() {
        for target in &config.reach_targets {
            if target.entity_id.is_none() {
                let tp = project_plane(target.position, config.plane);
                let dx = tp[0] - player_p[0];
                let dy = tp[1] - player_p[1];
                let d = (dx * dx + dy * dy).sqrt();
                if d > target.radius * 0.6 && nearest_goal.is_none_or(|(_, best)| d < best) {
                    nearest_goal = Some((tp, d));
                }
            }
        }
    }

    // Compute attraction + hazard repulsion.
    let mut steer = [0.0f32, 0.0f32];
    let near_goal = if let Some((gp, dist)) = nearest_goal {
        if dist > 1e-4 {
            steer[0] += (gp[0] - player_p[0]) / dist;
            steer[1] += (gp[1] - player_p[1]) / dist;
        }
        dist <= DEFAULT_GOAL_INTERACT_RADIUS
    } else {
        return sample_explore_input(engine, config, visits, rng);
    };

    let mut near_hazard = false;
    for hid in &config.hazard_entities {
        let Some(view) = engine.world().entity_view(hid) else {
            continue;
        };
        if !view.is_active() {
            continue;
        }
        let Some(htf) = view.get::<Transform>() else {
            continue;
        };
        let hp = project_plane(htf.translation, config.plane);
        let dx = player_p[0] - hp[0];
        let dy = player_p[1] - hp[1];
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < DEFAULT_HAZARD_AVOID_RADIUS {
            near_hazard = true;
            let safe_d = dist.max(0.25);
            let strength = (DEFAULT_HAZARD_AVOID_RADIUS / safe_d) * 1.4;
            steer[0] += (dx / safe_d) * strength;
            steer[1] += (dy / safe_d) * strength;
        }
    }

    // Add tiny deterministic tie-break jitter so symmetric obstacles don't deadlock bots.
    steer[0] += (rng.next_f32() - 0.5) * 0.12;
    steer[1] += (rng.next_f32() - 0.5) * 0.12;
    let mag = (steer[0] * steer[0] + steer[1] * steer[1]).sqrt();
    let dir = if mag > 1e-4 {
        [steer[0] / mag, steer[1] / mag]
    } else {
        [1.0, 0.0]
    };

    let want_interact = near_goal && (tick % 2 == 0);
    let want_evade = near_hazard && (tick % 3 == 0);
    steer_vector_to_input(dir, config, want_interact, want_evade, rng)
}

fn steer_vector_to_input(
    dir: [f32; 2],
    config: &ResolvedConfig,
    want_interact: bool,
    want_evade: bool,
    rng: &mut DeterministicRng,
) -> InputState {
    let mut map = BTreeMap::new();
    let mut mapped_movement = false;

    for action in &config.actions {
        let name = action.name.as_str();
        match name {
            "move_x" | "aim" | "steer" => {
                let v = dir[0].clamp(action.minimum, action.maximum);
                if v.abs() > 0.05 {
                    map.insert(action.name.clone(), quantize_axis(v));
                }
                mapped_movement = true;
            }
            "move_y" if config.plane == SpatialPlane::Xy => {
                let v = dir[1].clamp(action.minimum, action.maximum);
                if v.abs() > 0.05 {
                    map.insert(action.name.clone(), quantize_axis(v));
                }
                mapped_movement = true;
            }
            "move_z" if config.plane != SpatialPlane::Xy => {
                let v = dir[1].clamp(action.minimum, action.maximum);
                if v.abs() > 0.05 {
                    map.insert(action.name.clone(), quantize_axis(v));
                }
                mapped_movement = true;
            }
            "move_right" | "cursor_right" | "right" => {
                if dir[0] > 0.25 {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "move_left" | "cursor_left" | "left" => {
                if dir[0] < -0.25 {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "move_up" | "cursor_up" | "up" | "forward" => {
                if dir[1] > 0.25 {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "move_down" | "cursor_down" | "down" | "backward" => {
                if dir[1] < -0.25 {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "interact" | "confirm" | "launch" | "fire" | "use" if want_interact => {
                map.insert(action.name.clone(), action.maximum);
            }
            "dash" | "jump" | "sprint" | "pulse_nova" | "attack" if want_evade => {
                map.insert(action.name.clone(), action.maximum);
            }
            _ => {}
        }
    }

    if !mapped_movement {
        return sample_random_input(&config.actions, rng);
    }

    InputState {
        actions: map,
        messages: Vec::new(),
    }
}

fn trigger_secondary_action(
    actions: &[ActionSpec],
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    let secondaries: Vec<&ActionSpec> = actions
        .iter()
        .filter(|a| {
            !matches!(
                a.name.as_str(),
                "move_x"
                    | "move_y"
                    | "move_z"
                    | "move_left"
                    | "move_right"
                    | "move_up"
                    | "move_down"
                    | "cursor_left"
                    | "cursor_right"
                    | "cursor_up"
                    | "cursor_down"
                    | "orbit"
            )
        })
        .collect();
    if secondaries.is_empty() {
        return;
    }
    let chosen = secondaries[rng.gen_range(secondaries.len())];
    map.insert(chosen.name.clone(), chosen.maximum);
}

#[inline]
fn quantize_axis(v: f32) -> f32 {
    // Clean 1/16th steps keep replays compact and deterministic.
    (v * 16.0).round() / 16.0
}

// ---------------------------------------------------------------------------
// Telemetry Aggregation & "Proxies for Fun" Heuristics
// ---------------------------------------------------------------------------

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn percentile_stats(values: &[f64]) -> Option<PercentileStats> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let pct = |p: f64| -> f64 {
        if n == 1 {
            return sorted[0];
        }
        let pos = p * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let frac = pos - lo as f64;
        sorted[lo] + (sorted[hi] - sorted[lo]) * frac
    };
    let mean = sorted.iter().sum::<f64>() / n as f64;
    Some(PercentileStats {
        count: n,
        min: round4(sorted[0]),
        p25: round4(pct(0.25)),
        median: round4(pct(0.50)),
        p75: round4(pct(0.75)),
        p90: round4(pct(0.90)),
        max: round4(sorted[n - 1]),
        mean: round4(mean),
    })
}

/// Deterministic normalized Shannon entropy in `[0.0, 1.0]` over an action distribution.
fn normalized_shannon_entropy(freq: &BTreeMap<String, f64>, action_space_size: usize) -> f64 {
    let k = action_space_size.max(freq.len());
    if k <= 1 || freq.is_empty() {
        return 0.0;
    }
    let mut h = 0.0f64;
    for &p in freq.values() {
        if p > 0.0 {
            h -= p * p.log2();
        }
    }
    let max_h = (k as f64).log2();
    if max_h <= 0.0 {
        0.0
    } else {
        round4((h / max_h).clamp(0.0, 1.0))
    }
}

fn aggregate_policy_report(
    config: &ResolvedConfig,
    policy: BotPolicyKind,
    workers_used: usize,
    episodes: &[EpisodeResult],
) -> PolicyPlaytestReport {
    let runs = episodes.len();
    let runs_f = runs.max(1) as f64;

    let mut wins = 0usize;
    let mut losses = 0usize;
    let mut timeouts = 0usize;
    let mut faults = 0usize;

    let mut win_ticks: Vec<f64> = Vec::new();
    let mut death_ticks: Vec<f64> = Vec::new();
    let mut all_ticks: Vec<f64> = Vec::with_capacity(runs);
    let mut scores: Vec<f64> = Vec::new();

    let mut global_cells: BTreeMap<(i32, i32), u64> = BTreeMap::new();
    let mut global_target_min: Vec<f32> = vec![f32::INFINITY; config.reach_targets.len()];
    let mut total_actions: BTreeMap<String, u64> = BTreeMap::new();
    let mut winning_actions: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_action_sum: u64 = 0;
    let mut winning_action_sum: u64 = 0;

    let mut fastest_win: Option<&EpisodeResult> = None;
    let mut fastest_death: Option<&EpisodeResult> = None;
    let mut highest_score: Option<&EpisodeResult> = None;
    let mut longest_stall: Option<&EpisodeResult> = None;
    let mut first_fault: Option<&EpisodeResult> = None;

    for ep in episodes {
        all_ticks.push(f64::from(ep.ticks));
        if let Some(s) = ep.final_score {
            scores.push(s);
            if highest_score.is_none_or(|best| s > best.final_score.unwrap_or(f64::NEG_INFINITY)) {
                highest_score = Some(ep);
            }
        }
        if ep.longest_stall_ticks > 0
            && longest_stall.is_none_or(|best| ep.longest_stall_ticks > best.longest_stall_ticks)
        {
            longest_stall = Some(ep);
        }
        match ep.outcome {
            EpisodeOutcomeKind::Win => {
                wins += 1;
                win_ticks.push(f64::from(ep.ticks));
                if fastest_win.is_none_or(|best| ep.ticks < best.ticks) {
                    fastest_win = Some(ep);
                }
                for (a, &c) in &ep.action_ticks {
                    *winning_actions.entry(a.clone()).or_insert(0) += c;
                    winning_action_sum += c;
                }
            }
            EpisodeOutcomeKind::Loss => {
                losses += 1;
                death_ticks.push(f64::from(ep.ticks));
                if fastest_death.is_none_or(|best| ep.ticks < best.ticks) {
                    fastest_death = Some(ep);
                }
            }
            EpisodeOutcomeKind::Timeout => {
                timeouts += 1;
            }
            EpisodeOutcomeKind::Fault => {
                faults += 1;
                death_ticks.push(f64::from(ep.ticks));
                if first_fault.is_none() {
                    first_fault = Some(ep);
                }
            }
        }
        for (&cell, &cnt) in &ep.visited_cells {
            *global_cells.entry(cell).or_insert(0) += u64::from(cnt);
        }
        for (i, &d) in ep.target_min_dist.iter().enumerate() {
            if d < global_target_min[i] {
                global_target_min[i] = d;
            }
        }
        for (a, &c) in &ep.action_ticks {
            *total_actions.entry(a.clone()).or_insert(0) += c;
        }
        total_action_sum += ep.total_active_action_ticks;
    }

    let win_rate = round4(wins as f64 / runs_f);
    let loss_rate = round4(losses as f64 / runs_f);
    let timeout_rate = round4(timeouts as f64 / runs_f);
    let fault_rate = round4(faults as f64 / runs_f);

    let completion_ticks = percentile_stats(&win_ticks);
    let time_to_first_death = percentile_stats(&death_ticks);
    let survival_ticks = percentile_stats(&all_ticks).unwrap_or(PercentileStats {
        count: 0,
        min: 0.0,
        p25: 0.0,
        median: 0.0,
        p75: 0.0,
        p90: 0.0,
        max: 0.0,
        mean: 0.0,
    });
    let score_stats = percentile_stats(&scores);

    // Spatial report & unreachable areas
    let mut ranked_cells: Vec<((i32, i32), u64)> =
        global_cells.iter().map(|(&c, &v)| (c, v)).collect();
    ranked_cells.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let heatmap_top_cells = ranked_cells
        .into_iter()
        .take(HEATMAP_TOP_CELLS)
        .map(|((cx, cy), visits)| HeatmapCell {
            cell: [cx, cy],
            visits,
        })
        .collect();

    let mut unreachable_areas = Vec::new();
    for (idx, target) in config.reach_targets.iter().enumerate() {
        let min_d = global_target_min[idx];
        if !min_d.is_finite() || min_d > target.radius {
            unreachable_areas.push(UnreachableArea {
                entity_id: target.entity_id.clone(),
                label: target.label.clone(),
                position: target.position,
                reach_radius: round4(f64::from(target.radius)),
                min_distance_seen: min_d.is_finite().then(|| round4(f64::from(min_d))),
            });
        }
    }

    let visited_cells = global_cells.len();
    let coverage_ratio =
        round4((visited_cells as f64 / config.reference_cell_count.max(1) as f64).clamp(0.0, 1.0));
    let spatial = SpatialReport {
        plane: config.plane.as_str().to_owned(),
        cell_size: round4(f64::from(config.cell_size)),
        visited_cells,
        reference_cells: config.reference_cell_count,
        coverage_ratio,
        heatmap_top_cells,
        unreachable_areas,
    };

    // Action frequencies, Shannon entropy & dominant strategy detection
    let action_frequencies: BTreeMap<String, f64> = if total_action_sum > 0 {
        total_actions
            .iter()
            .map(|(k, &v)| (k.clone(), round4(v as f64 / total_action_sum as f64)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let winning_action_frequencies: BTreeMap<String, f64> = if winning_action_sum > 0 {
        winning_actions
            .iter()
            .map(|(k, &v)| (k.clone(), round4(v as f64 / winning_action_sum as f64)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let action_entropy = normalized_shannon_entropy(&action_frequencies, config.actions.len());

    let mut dominant_strategy = None;
    if policy == BotPolicyKind::Noop && win_rate > PASSIVE_WIN_THRESHOLD {
        dominant_strategy = Some(DominantStrategyWarning {
            action: "noop".into(),
            share: 1.0,
            reason: format!(
                "Passive noop policy won {:.1}% of runs (> {:.0}% threshold); game may complete without player input.",
                win_rate * 100.0,
                PASSIVE_WIN_THRESHOLD * 100.0
            ),
        });
    } else if wins > 0 && config.actions.len() >= 2 {
        if let Some((top_action, &top_share)) = winning_action_frequencies
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
            && top_share > DOMINANT_ACTION_THRESHOLD
        {
            dominant_strategy = Some(DominantStrategyWarning {
                action: top_action.clone(),
                share: top_share,
                reason: format!(
                    "Single action '{top_action}' accounted for {:.1}% of winning inputs (> {:.0}% threshold).",
                    top_share * 100.0,
                    DOMINANT_ACTION_THRESHOLD * 100.0
                ),
            });
        }
    }

    // Pacing & balance warnings
    let mut pacing_warnings = Vec::new();
    if faults > 0 {
        pacing_warnings.push(PacingWarning {
            code: "runtime_faults".into(),
            severity: "error".into(),
            message: format!("{faults}/{runs} runs terminated with a runtime fault."),
            details: json!({ "faults": faults, "fault_rate": fault_rate }),
        });
    }
    if let Some(death) = &time_to_first_death
        && death.min < f64::from(INSTANT_DEATH_TICKS)
    {
        pacing_warnings.push(PacingWarning {
            code: "instant_death".into(),
            severity: "warning".into(),
            message: format!(
                "Fastest death occurred at tick {:.0} (< {INSTANT_DEATH_TICKS} ticks / 1s); check spawn safety or early hazard timing.",
                death.min
            ),
            details: json!({
                "min_death_ticks": death.min,
                "median_death_ticks": death.median,
                "threshold_ticks": INSTANT_DEATH_TICKS
            }),
        });
    }
    if wins > 0 && losses == 0 && faults == 0 {
        pacing_warnings.push(PacingWarning {
            code: "zero_tension".into(),
            severity: "warning".into(),
            message: format!(
                "Zero deaths across all {runs} runs ({wins} wins); difficulty or failure pressure may be too low."
            ),
            details: json!({ "wins": wins, "losses": losses }),
        });
    }
    if timeouts == runs && runs > 0 {
        pacing_warnings.push(PacingWarning {
            code: "all_timeout".into(),
            severity: "warning".into(),
            message: format!(
                "100% of runs ({runs}/{runs}) timed out at {} ticks without winning or losing.",
                config.max_ticks
            ),
            details: json!({ "max_ticks": config.max_ticks }),
        });
    }
    if let Some(dom) = &dominant_strategy {
        pacing_warnings.push(PacingWarning {
            code: if policy == BotPolicyKind::Noop {
                "passive_win".into()
            } else {
                "dominant_strategy".into()
            },
            severity: "warning".into(),
            message: dom.reason.clone(),
            details: json!({ "action": dom.action, "share": dom.share }),
        });
    }
    if !spatial.unreachable_areas.is_empty() {
        pacing_warnings.push(PacingWarning {
            code: "unreachable_areas".into(),
            severity: "warning".into(),
            message: format!(
                "{} authored target area(s) were never approached across all {runs} runs.",
                spatial.unreachable_areas.len()
            ),
            details: json!({
                "count": spatial.unreachable_areas.len(),
                "labels": spatial.unreachable_areas.iter().map(|u| &u.label).collect::<Vec<_>>()
            }),
        });
    }

    let action_names: Vec<String> = config.actions.iter().map(|a| a.name.clone()).collect();
    let to_outlier = |ep: &EpisodeResult, include_stall: bool| OutlierSeed {
        seed: ep.seed,
        outcome: ep.outcome,
        ticks: ep.ticks,
        score: ep.final_score.map(round4),
        stall_ticks: include_stall.then_some(ep.longest_stall_ticks),
        fault: ep.fault.clone(),
        replay: ReplaySpec {
            scene: config.scene_path.clone(),
            policy,
            seed: ep.seed,
            max_ticks: config.max_ticks,
            hold_ticks: config.hold_ticks,
            actions: action_names.clone(),
        },
    };

    PolicyPlaytestReport {
        scene: config.scene_path.clone(),
        policy,
        runs,
        base_seed: config.seeds.first().copied().unwrap_or(1),
        max_ticks: config.max_ticks,
        hold_ticks: config.hold_ticks,
        execution_mode: if config.serial || workers_used <= 1 {
            "serial".into()
        } else {
            "parallel".into()
        },
        workers_used,
        actions_used: action_names.clone(),
        player_entity: config.player_entity.clone(),
        win_pointer: config.win_pointer.clone(),
        loss_pointer: config.loss_pointer.clone(),
        score_pointer: config.score_pointer.clone(),
        outcomes: OutcomeSummary {
            wins,
            losses,
            timeouts,
            faults,
            win_rate,
            loss_rate,
            timeout_rate,
            fault_rate,
        },
        completion_ticks,
        time_to_first_death,
        survival_ticks,
        score_stats,
        spatial,
        strategy: StrategyReport {
            action_frequencies,
            winning_action_frequencies,
            action_entropy,
            dominant_strategy,
        },
        pacing_warnings,
        outliers: OutlierSeeds {
            fastest_win: fastest_win.map(|e| to_outlier(e, false)),
            fastest_death: fastest_death.map(|e| to_outlier(e, false)),
            highest_score: highest_score.map(|e| to_outlier(e, false)),
            longest_stall: longest_stall.map(|e| to_outlier(e, true)),
            first_fault: first_fault.map(|e| to_outlier(e, false)),
        },
    }
}

fn compute_skill_spread(policies: &BTreeMap<String, PolicyPlaytestReport>) -> SkillSpread {
    let noop = policies.get("noop");
    let random = policies.get("random");
    let explore = policies.get("explore");
    let goal_seek = policies.get("goal_seek");

    let goal_seek_vs_random_win_delta = match (goal_seek, random) {
        (Some(g), Some(r)) => Some(round4(g.outcomes.win_rate - r.outcomes.win_rate)),
        _ => None,
    };
    let goal_seek_vs_noop_win_delta = match (goal_seek, noop) {
        (Some(g), Some(n)) => Some(round4(g.outcomes.win_rate - n.outcomes.win_rate)),
        _ => None,
    };
    let goal_seek_vs_random_survival_delta = match (goal_seek, random) {
        (Some(g), Some(r)) => Some(round4(g.survival_ticks.median - r.survival_ticks.median)),
        _ => None,
    };
    let goal_seek_vs_random_score_delta = match (goal_seek, random) {
        (Some(g), Some(r)) => match (&g.score_stats, &r.score_stats) {
            (Some(gs), Some(rs)) => Some(round4(gs.mean - rs.mean)),
            _ => None,
        },
        _ => None,
    };
    let explore_vs_random_coverage_delta = match (explore, random) {
        (Some(e), Some(r)) => Some(round4(e.spatial.coverage_ratio - r.spatial.coverage_ratio)),
        _ => None,
    };

    let purposeful_outperforms_random = goal_seek_vs_random_win_delta.is_some_and(|d| d > 0.05)
        || goal_seek_vs_random_score_delta.is_some_and(|d| d > 0.05)
        || goal_seek_vs_random_survival_delta.is_some_and(|d| d > 15.0)
        || (goal_seek.is_some()
            && random.is_some()
            && goal_seek.unwrap().outcomes.win_rate > 0.0
            && goal_seek
                .unwrap()
                .completion_ticks
                .as_ref()
                .zip(random.unwrap().completion_ticks.as_ref())
                .is_some_and(|(gt, rt)| gt.median + 5.0 < rt.median));

    let mut warnings = Vec::new();
    if let (Some(g), Some(r)) = (goal_seek, random)
        && !purposeful_outperforms_random
    {
        warnings.push(PacingWarning {
            code: "low_skill_spread".into(),
            severity: "warning".into(),
            message: format!(
                "Goal-seeking play (win_rate={:.2}, median_survival={:.0}) did not meaningfully outperform random mashing (win_rate={:.2}, median_survival={:.0}).",
                g.outcomes.win_rate,
                g.survival_ticks.median,
                r.outcomes.win_rate,
                r.survival_ticks.median
            ),
            details: json!({
                "goal_seek_win_rate": g.outcomes.win_rate,
                "random_win_rate": r.outcomes.win_rate,
                "win_delta": goal_seek_vs_random_win_delta,
                "score_delta": goal_seek_vs_random_score_delta,
                "survival_delta": goal_seek_vs_random_survival_delta
            }),
        });
    }
    if let Some(n) = noop
        && n.outcomes.win_rate > PASSIVE_WIN_THRESHOLD
    {
        warnings.push(PacingWarning {
            code: "passive_win".into(),
            severity: "warning".into(),
            message: format!(
                "Noop baseline won {:.1}% of runs; passive players can win without engaging.",
                n.outcomes.win_rate * 100.0
            ),
            details: json!({ "noop_win_rate": n.outcomes.win_rate }),
        });
    }

    SkillSpread {
        goal_seek_vs_random_win_delta,
        goal_seek_vs_noop_win_delta,
        goal_seek_vs_random_survival_delta,
        goal_seek_vs_random_score_delta,
        explore_vs_random_coverage_delta,
        purposeful_outperforms_random,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// MCP Schema Helper
// ---------------------------------------------------------------------------

pub(crate) fn mcp_properties() -> Value {
    json!({
        "scene": { "type": "string", "description": "Optional project-relative scene path (defaults to engine.toml entry_scene)" },
        "policy": { "type": "string", "enum": ["noop", "random", "explore", "goal_seek", "weighted", "compare"] },
        "runs": { "type": "integer", "minimum": 1, "maximum": MAX_PLAYTEST_RUNS },
        "max_ticks": { "type": "integer", "minimum": 1, "maximum": MAX_PLAYTEST_TICKS },
        "seed": { "type": "integer", "minimum": 0 },
        "hold_ticks": { "type": "integer", "minimum": 1, "maximum": 600 },
        "win_pointer": { "type": "string", "description": "RFC 6901 pointer for win state" },
        "loss_pointer": { "type": "string", "description": "RFC 6901 pointer for loss state" },
        "score_pointer": { "type": "string", "description": "RFC 6901 pointer for numeric score" },
        "player_entity": { "type": "string", "description": "Player entity UUID or exact label" },
        "actions": { "type": "array", "items": { "type": "string" } },
        "weights": { "type": "object", "description": "Action weights for weighted policy" },
        "config": {
            "type": "object",
            "description": "Optional advanced fields: seeds, cell_size, plane, win_value, loss_value, goal_entities, hazard_entities, target_points, reach_radius, compare_policies, serial"
        }
    })
}

pub(crate) fn parse_mcp_request(mut args: Value) -> Result<PlaytestRequest, CliError> {
    if let Some(obj) = args.as_object_mut()
        && let Some(extra) = obj.remove("config")
    {
        let extra_obj = extra.as_object().ok_or_else(|| {
            CliError::new(
                "invalid_playtest_request",
                "config must be a JSON object",
                json!({}),
            )
        })?;
        for (k, v) in extra_obj {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    serde_json::from_value(args).map_err(crate::serialization_error)
}

// ---------------------------------------------------------------------------
// Unit & Integration Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
    use engine_model::{EntityDef, Scene};
    use std::time::Instant;

    const PLAYER_ID: &str = "10000000-0000-4000-8000-000000000001";
    const GOAL_ID: &str = "10000000-0000-4000-8000-000000000002";
    const HAZARD_ID: &str = "10000000-0000-4000-8000-000000000003";
    const UNREACHABLE_ID: &str = "10000000-0000-4000-8000-000000000004";
    const STATE_RES: &str = "test_arena.state@1";

    #[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct TestArenaState {
        phase: String,
        score: u32,
        hp: u32,
        ticks: u32,
    }

    struct MiniArenaPlugin;
    impl Plugin for MiniArenaPlugin {
        fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
            builder.register_resource(
                STATE_RES,
                TestArenaState {
                    phase: "playing".into(),
                    score: 0,
                    hp: 3,
                    ticks: 0,
                },
                |_| Ok(()),
            )?;
            builder.register_action("move_x", "Move X", -1.0, 1.0)?;
            builder.register_action("move_y", "Move Y", -1.0, 1.0)?;
            builder.register_action("dash", "Dash burst", 0.0, 1.0)?;
            builder.register_action("interact", "Collect goal", 0.0, 1.0)?;
            builder.add_system(
                SystemDescriptor::new("test_arena.step")
                    .writes(STATE_RES)
                    .writes("engine.transform3d@1"),
                step_mini_arena,
            )?;
            Ok(())
        }
    }

    fn step_mini_arena(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let state = world
            .resource::<TestArenaState>()
            .ok_or("missing state")?
            .clone();
        if state.phase != "playing" {
            return Ok(());
        }
        let mx = ctx.input.action("move_x");
        let my = ctx.input.action("move_y");
        let dash_mul = if ctx.input.action("dash") > 0.5 {
            1.6
        } else {
            1.0
        };
        let speed = 0.25 * dash_mul;

        let mut p = world
            .get::<Transform>(PLAYER_ID)
            .ok_or("missing player")?
            .translation;
        p[0] = (p[0] + mx * speed).clamp(-10.0, 10.0);
        p[1] = (p[1] + my * speed).clamp(-10.0, 10.0);
        world
            .get_mut::<Transform>(PLAYER_ID)
            .ok_or("missing player mut")?
            .translation = p;

        // Hazard patrols gently along Y near x = 2.0
        let mut h = world
            .get::<Transform>(HAZARD_ID)
            .ok_or("missing hazard")?
            .translation;
        let phase_t = ((ctx.tick % 40) as f32 / 20.0) - 1.0;
        h[1] = phase_t * 1.5;
        world
            .get_mut::<Transform>(HAZARD_ID)
            .ok_or("missing hazard mut")?
            .translation = h;

        let g = world
            .get::<Transform>(GOAL_ID)
            .ok_or("missing goal")?
            .translation;

        let dist_goal = ((p[0] - g[0]).powi(2) + (p[1] - g[1]).powi(2)).sqrt();
        let dist_haz = ((p[0] - h[0]).powi(2) + (p[1] - h[1]).powi(2)).sqrt();

        let st = world
            .resource_mut::<TestArenaState>()
            .ok_or("missing state mut")?;
        st.ticks += 1;
        // Score rewards progress toward the goal
        let progress_pts = (10.0 - dist_goal).max(0.0) as u32;
        if progress_pts > st.score {
            st.score = progress_pts;
        }
        if dist_haz < 1.1 {
            st.hp = 0;
            st.phase = "defeated".into();
        } else if dist_goal < 1.3 {
            st.score += 100;
            st.phase = "victory".into();
        }
        Ok(())
    }

    fn mini_arena_factory() -> Result<EngineBuilder, String> {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(MiniArenaPlugin)?;
        Ok(builder)
    }

    fn make_entity(label: &str, pos: [f32; 3]) -> EntityDef {
        let mut components = BTreeMap::new();
        components.insert(
            "engine.transform3d@1".into(),
            json!({
                "translation": pos,
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            }),
        );
        EntityDef {
            label: label.into(),
            parent: None,
            components,
        }
    }

    fn mini_arena_scene() -> Scene {
        let mut entities = BTreeMap::new();
        entities.insert(PLAYER_ID.into(), make_entity("player", [-4.0, 0.0, 0.0]));
        entities.insert(GOAL_ID.into(), make_entity("crystal_goal", [6.0, 0.0, 0.0]));
        entities.insert(
            HAZARD_ID.into(),
            make_entity("sentinel_hazard", [2.0, 0.0, 0.0]),
        );
        entities.insert(
            UNREACHABLE_ID.into(),
            make_entity("secret_vault_goal", [35.0, 35.0, 0.0]),
        );
        Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000099".into(),
            label: "Mini Arena".into(),
            entities,
        }
    }

    #[test]
    fn parallel_and_serial_playtest_are_bit_for_bit_identical() {
        let scene = mini_arena_scene();
        let base_req = PlaytestRequest {
            policy: BotPolicyKind::Random,
            runs: 32,
            max_ticks: 80,
            seed: 42,
            hold_ticks: 4,
            plane: SpatialPlane::Xy,
            goal_entities: vec![GOAL_ID.into()],
            hazard_entities: vec![HAZARD_ID.into()],
            serial: false,
            ..Default::default()
        };
        let mut serial_req = base_req.clone();
        serial_req.serial = true;

        let parallel_val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            base_req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let serial_val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            serial_req,
            Some(mini_arena_factory),
        )
        .unwrap();

        let mut p_norm = parallel_val.clone();
        let mut s_norm = serial_val.clone();
        // execution_mode & workers_used are expected to reflect parallel vs serial;
        // every telemetry number, seed, outlier, and spatial cell must match bit-for-bit.
        p_norm.as_object_mut().unwrap().remove("execution_mode");
        p_norm.as_object_mut().unwrap().remove("workers_used");
        s_norm.as_object_mut().unwrap().remove("execution_mode");
        s_norm.as_object_mut().unwrap().remove("workers_used");

        assert_eq!(
            serde_json::to_string(&p_norm).unwrap(),
            serde_json::to_string(&s_norm).unwrap()
        );
    }

    #[test]
    fn compare_mode_shows_skill_spread_and_unreachable_area() {
        let scene = mini_arena_scene();
        let req = PlaytestRequest {
            policy: BotPolicyKind::Compare,
            runs: 24,
            max_ticks: 140,
            seed: 100,
            hold_ticks: 5,
            cell_size: 2.0,
            plane: SpatialPlane::Xy,
            goal_entities: vec![GOAL_ID.into()],
            hazard_entities: vec![HAZARD_ID.into()],
            target_points: vec![TargetPointSpec {
                label: "locked_chamber".into(),
                position: [35.0, 35.0, 0.0],
                radius: Some(2.5),
            }],
            ..Default::default()
        };
        let val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let report: ComparePlaytestReport = serde_json::from_value(val).unwrap();
        assert!(report.policies.contains_key("noop"));
        assert!(report.policies.contains_key("random"));
        assert!(report.policies.contains_key("explore"));
        assert!(report.policies.contains_key("goal_seek"));

        let noop = &report.policies["noop"];
        let random = &report.policies["random"];
        let explore = &report.policies["explore"];
        let goal_seek = &report.policies["goal_seek"];

        // Noop never reaches the goal and times out.
        assert_eq!(noop.outcomes.wins, 0);
        assert_eq!(noop.outcomes.timeouts, 24);
        assert!(noop.pacing_warnings.iter().any(|w| w.code == "all_timeout"));

        // GoalSeek steers around the hazard to the crystal goal and outperforms random!
        assert!(
            goal_seek.outcomes.win_rate > random.outcomes.win_rate,
            "expected goal_seek ({}) > random ({})",
            goal_seek.outcomes.win_rate,
            random.outcomes.win_rate
        );
        assert!(report.skill_spread.purposeful_outperforms_random);
        assert!(report.skill_spread.goal_seek_vs_random_win_delta.unwrap() > 0.0);

        // Explore covers more spatial cells than noop.
        assert!(explore.spatial.visited_cells > noop.spatial.visited_cells);

        // Locked chamber at (35, 35) is beyond the [-10, 10] arena clamp -> flagged unreachable.
        assert!(
            goal_seek
                .spatial
                .unreachable_areas
                .iter()
                .any(|u| u.label == "locked_chamber")
        );
        assert!(
            goal_seek
                .pacing_warnings
                .iter()
                .any(|w| w.code == "unreachable_areas")
        );

        // Fastest win outlier carries a valid reproducible replay spec.
        let fastest = goal_seek
            .outliers
            .fastest_win
            .as_ref()
            .expect("fastest_win");
        assert_eq!(fastest.outcome, EpisodeOutcomeKind::Win);
        assert_eq!(fastest.replay.policy, BotPolicyKind::GoalSeek);
    }

    #[test]
    fn weighted_policy_triggers_dominant_strategy_warning() {
        let mut scene = mini_arena_scene();
        // Move hazard out of the way (x = -9.0) so pressing only move_x=+1 wins every time.
        scene.entities.insert(
            HAZARD_ID.into(),
            make_entity("sentinel_hazard", [-9.0, 9.0, 0.0]),
        );
        let mut weights = BTreeMap::new();
        weights.insert(
            "move_x".into(),
            ActionWeightSpec::Detailed {
                weight: 10.0,
                value: Some(1.0),
                hold_ticks: Some(4),
            },
        );
        let req = PlaytestRequest {
            policy: BotPolicyKind::Weighted,
            runs: 12,
            max_ticks: 100,
            seed: 7,
            plane: SpatialPlane::Xy,
            goal_entities: vec![GOAL_ID.into()],
            hazard_entities: vec![HAZARD_ID.into()],
            weights,
            ..Default::default()
        };
        let val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
        assert_eq!(report.outcomes.wins, 12);
        assert_eq!(report.outcomes.losses, 0);
        assert!(report.strategy.dominant_strategy.is_some());
        assert_eq!(
            report.strategy.dominant_strategy.as_ref().unwrap().action,
            "move_x"
        );
        assert!(
            report
                .pacing_warnings
                .iter()
                .any(|w| w.code == "dominant_strategy")
        );
        assert!(
            report
                .pacing_warnings
                .iter()
                .any(|w| w.code == "zero_tension")
        );
    }

    #[test]
    fn instant_death_warning_fires_when_spawn_hits_hazard() {
        let mut scene = mini_arena_scene();
        // Place player right next to the hazard for instant death (< 60 ticks).
        scene
            .entities
            .insert(PLAYER_ID.into(), make_entity("player", [2.0, 0.2, 0.0]));
        let req = PlaytestRequest {
            policy: BotPolicyKind::Noop,
            runs: 8,
            max_ticks: 120,
            seed: 1,
            plane: SpatialPlane::Xy,
            goal_entities: vec![GOAL_ID.into()],
            hazard_entities: vec![HAZARD_ID.into()],
            ..Default::default()
        };
        let val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
        assert_eq!(report.outcomes.losses, 8);
        assert!(report.time_to_first_death.as_ref().unwrap().min < 60.0);
        assert!(
            report
                .pacing_warnings
                .iter()
                .any(|w| w.code == "instant_death")
        );
        assert!(report.outliers.fastest_death.is_some());
    }

    #[test]
    fn two_hundred_parallel_runs_execute_under_one_second() {
        let scene = mini_arena_scene();
        let req = PlaytestRequest {
            policy: BotPolicyKind::Random,
            runs: 200,
            max_ticks: 60,
            seed: 1,
            hold_ticks: 6,
            plane: SpatialPlane::Xy,
            goal_entities: vec![GOAL_ID.into()],
            hazard_entities: vec![HAZARD_ID.into()],
            ..Default::default()
        };
        let start = Instant::now();
        let val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let elapsed = start.elapsed();
        let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
        assert_eq!(report.runs, 200);
        assert!(
            elapsed.as_secs_f64() < 1.0,
            "expected 200 parallel runs < 1.0s, took {:.3}s",
            elapsed.as_secs_f64()
        );
    }

    #[test]
    fn shannon_entropy_bounds_and_uniformity() {
        let mut uniform = BTreeMap::new();
        uniform.insert("a".into(), 0.25);
        uniform.insert("b".into(), 0.25);
        uniform.insert("c".into(), 0.25);
        uniform.insert("d".into(), 0.25);
        assert!((normalized_shannon_entropy(&uniform, 4) - 1.0).abs() < 1e-3);

        let mut single = BTreeMap::new();
        single.insert("a".into(), 1.0);
        assert_eq!(normalized_shannon_entropy(&single, 4), 0.0);
    }

    #[test]
    fn passive_win_warning_fires_when_noop_wins_above_threshold() {
        let mut scene = mini_arena_scene();
        // Spawn player right on top of the goal so noop wins automatically.
        scene
            .entities
            .insert(PLAYER_ID.into(), make_entity("player", [6.0, 0.0, 0.0]));
        let req = PlaytestRequest {
            policy: BotPolicyKind::Noop,
            runs: 6,
            max_ticks: 30,
            seed: 1,
            plane: SpatialPlane::Xy,
            goal_entities: vec![GOAL_ID.into()],
            hazard_entities: vec![HAZARD_ID.into()],
            ..Default::default()
        };
        let val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
        assert_eq!(report.outcomes.wins, 6);
        assert!(report.strategy.dominant_strategy.is_some());
        assert_eq!(
            report.strategy.dominant_strategy.as_ref().unwrap().action,
            "noop"
        );
        assert!(
            report
                .pacing_warnings
                .iter()
                .any(|w| w.code == "passive_win")
        );
    }

    #[test]
    fn validation_rejects_out_of_bounds_options() {
        let bad_runs = PlaytestRequest {
            runs: 0,
            ..Default::default()
        };
        assert_eq!(
            validate_request(&bad_runs).unwrap_err().code,
            "invalid_playtest_request"
        );

        let bad_ptr = PlaytestRequest {
            win_pointer: Some("no_leading_slash".into()),
            ..Default::default()
        };
        assert_eq!(
            validate_request(&bad_ptr).unwrap_err().code,
            "invalid_playtest_request"
        );

        let bad_cell = PlaytestRequest {
            cell_size: -1.0,
            ..Default::default()
        };
        assert_eq!(
            validate_request(&bad_cell).unwrap_err().code,
            "invalid_playtest_request"
        );
    }

    #[test]
    fn cli_and_mcp_kiln_playtest_and_engine_alias_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let scenes_dir = dir.path().join("scenes");
        fs::create_dir_all(&scenes_dir).unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"PlaytestFixture\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        let scene = engine_legacy::sample_scene();
        fs::write(
            scenes_dir.join("main.scene.json"),
            serde_json::to_vec_pretty(&scene).unwrap(),
        )
        .unwrap();

        // 1. CLI execution via `execute(Command::Playtest(...))`
        let cli_val = crate::execute(crate::Cli {
            command: crate::Command::Playtest(Box::new(PlaytestArgs {
                project: dir.path().to_path_buf(),
                scene: None,
                request: None,
                policy: BotPolicyKind::Random,
                runs: 8,
                max_ticks: 20,
                seed: 5,
                hold_ticks: 4,
                cell_size: 2.0,
                plane: SpatialPlane::Auto,
                win_pointer: None,
                win_value: None,
                loss_pointer: None,
                loss_value: None,
                score_pointer: None,
                player_entity: None,
                actions: None,
                weights: None,
                serial: false,
                compact: true,
            })),
        })
        .unwrap();
        assert_eq!(cli_val["runs"], 8);
        assert_eq!(cli_val["policy"], "random");
        assert_eq!(cli_val["scene"], "scenes/main.scene.json");

        // 2. MCP `kiln_playtest` and backwards-compatible `engine_playtest` alias
        let mut adapter = crate::mcp::McpAdapter::new(dir.path(), dir.path()).unwrap();
        let _init = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "1.0" }
                }
            }))
            .unwrap();
        assert!(
            adapter
                .handle(json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized"
                }))
                .is_none()
        );

        let kiln_resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "kiln_playtest",
                    "arguments": {
                        "policy": "compare",
                        "runs": 4,
                        "max_ticks": 15,
                        "seed": 11
                    }
                }
            }))
            .unwrap();
        assert_eq!(kiln_resp["result"]["structuredContent"]["ok"], true);
        let kiln_body = &kiln_resp["result"]["structuredContent"]["result"];
        assert_eq!(kiln_body["policy"], "compare");
        assert_eq!(kiln_body["runs_per_policy"], 4);
        assert!(kiln_body["policies"]["goal_seek"].is_object());
        assert!(kiln_body["skill_spread"].is_object());

        let alias_resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "engine_playtest",
                    "arguments": {
                        "policy": "compare",
                        "runs": 4,
                        "max_ticks": 15,
                        "seed": 11
                    }
                }
            }))
            .unwrap();
        assert_eq!(
            kiln_resp["result"]["structuredContent"],
            alias_resp["result"]["structuredContent"]
        );
    }
}
