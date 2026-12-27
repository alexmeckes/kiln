//! CLI flags, JSON/MCP request types, and input validation for `kiln playtest`.

use super::{
    DEFAULT_CELL_SIZE, DEFAULT_HOLD_TICKS, DEFAULT_PLAYTEST_RUNS, DEFAULT_PLAYTEST_TICKS,
    MAX_PLAYTEST_RUNS, MAX_PLAYTEST_TICKS,
};
use crate::CliError;
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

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

    pub(super) fn salt(self) -> u64 {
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
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Xy => "xy",
            Self::Xz => "xz",
        }
    }
}

/// A single episode, chosen in input order on ties, to keep as a scenario.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ReplaySelector {
    First,
    FastestWin,
    FastestDeath,
    HighestScore,
    LongestStall,
    FirstFault,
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
    /// Keep one resolved input tape and verify it against a fresh scenario.
    #[arg(long, value_enum)]
    pub replay: Option<ReplaySelector>,
    /// Select a single policy for replay in compare mode.
    #[arg(long, value_enum)]
    pub replay_policy: Option<BotPolicyKind>,
    /// Write the verified scenario to a new project-relative .scenario.json file.
    #[arg(long)]
    pub replay_out: Option<String>,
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
    pub(super) fn weight(&self) -> f32 {
        match self {
            Self::Scalar(w) => *w,
            Self::Detailed { weight, .. } => *weight,
        }
    }

    pub(super) fn value(&self) -> Option<f32> {
        match self {
            Self::Scalar(_) => None,
            Self::Detailed { value, .. } => *value,
        }
    }

    pub(super) fn hold_ticks(&self) -> Option<u32> {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplaySelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_policy: Option<BotPolicyKind>,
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
            replay: None,
            replay_policy: None,
            serial: false,
        }
    }
}

impl PlaytestRequest {
    pub fn from_cli_args(args: &PlaytestArgs) -> Result<Self, CliError> {
        let mut req = if let Some(path) = &args.request {
            let bytes =
                engine_cli_core::read_request_bytes(path, engine_cli_core::MAX_DOCUMENT_BYTES)?;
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
                    .map(engine_cli_core::parse_json_value)
                    .transpose()?,
                loss_pointer: args.loss_pointer.clone(),
                loss_value: args
                    .loss_value
                    .as_deref()
                    .map(engine_cli_core::parse_json_value)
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
                replay: None,
                replay_policy: None,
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
        req.replay = args.replay.or(req.replay);
        req.replay_policy = args.replay_policy.or(req.replay_policy);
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
// Validation & Configuration Resolution
// ---------------------------------------------------------------------------

pub fn validate_request(request: &PlaytestRequest) -> Result<(), CliError> {
    if request.replay.is_some() && request.max_ticks > super::MAX_REPLAY_TICKS {
        return Err(CliError::new(
            "playtest_replay_limit",
            "Recording accepts up to 3600 ticks. Lower max_ticks or omit replay to run a longer batch.",
            json!({"max_ticks":request.max_ticks,"limit":super::MAX_REPLAY_TICKS}),
        ));
    }
    if request.replay_policy.is_some()
        != (request.replay.is_some() && request.policy == BotPolicyKind::Compare)
        || request.replay_policy == Some(BotPolicyKind::Compare)
    {
        return Err(CliError::new(
            "invalid_playtest_request",
            "Set replay_policy to one participating policy when recording a compare batch. Omit it otherwise.",
            json!({"policy":request.policy,"replay_policy":request.replay_policy}),
        ));
    }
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

// ---------------------------------------------------------------------------
// MCP Schema Helper
// ---------------------------------------------------------------------------

pub fn mcp_properties() -> Value {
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
        "replay": {"type":"string","enum":["first","fastest_win","fastest_death","highest_score","longest_stall","first_fault"]},
        "replay_policy": {"type":"string","enum":["noop","random","explore","goal_seek","weighted"]},
        "config": {
            "type": "object",
            "description": "Optional advanced fields: seeds, cell_size, plane, win_value, loss_value, goal_entities, hazard_entities, target_points, reach_radius, compare_policies, serial"
        }
    })
}

pub fn parse_mcp_request(mut args: Value) -> Result<PlaytestRequest, CliError> {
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
