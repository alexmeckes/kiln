//! Bounded, deterministic search over ordinary Kiln scenario inputs. Search
//! never mutates a project. Every witness leaves through the scenario driver.
use super::*;
use std::collections::{BTreeSet, VecDeque};

mod evidence;
mod reduce;
mod search;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Search {
    Replay {},
    Exhaustive {
        choices: Vec<InputState>,
    },
    Random {
        choices: Vec<InputState>,
        runs: u32,
        seed: u64,
    },
}

impl Default for Search {
    fn default() -> Self {
        Self::Replay {}
    }
}

impl Search {
    fn choices(&self) -> Option<&[InputState]> {
        match self {
            Self::Replay {} => None,
            Self::Random { choices, .. } | Self::Exhaustive { choices } => Some(choices),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Unique (depth, state) pairs in BFS, observed boundaries otherwise.
    pub max_states: u32,
    /// Includes every prefix reconstruction during search.
    pub max_steps: u32,
    /// Zero disables reduction. Independent of the search budget.
    pub max_shrinks: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_states: 4096,
            max_steps: 16384,
            max_shrinks: 128,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExploreRequest {
    pub scenario: ScenarioRequest,
    #[serde(default)]
    pub search: Search,
    #[serde(default)]
    pub limits: Limits,
}

fn invalid(reason: &str) -> CliError {
    CliError::new("invalid_exploration", reason, json!({}))
}

pub fn validate(request: &ExploreRequest) -> Result<(), CliError> {
    let case = &request.scenario;
    validate_request(case)?;
    if case.mode != ScenarioMode::Scene
        || case.device_inputs.is_some()
        || case.platform.is_some()
        || !case.ui_observations.is_empty()
        || case.response.is_some()
        || case.ticks > 3600
    {
        return Err(invalid(
            "Exploration accepts logical single-scene scenarios up to 3600 inputs without UI, platform or response selection",
        ));
    }
    let l = request.limits;
    if !(1..=32768).contains(&l.max_states)
        || !(1..=100000).contains(&l.max_steps)
        || l.max_shrinks > 1024
    {
        return Err(invalid(
            "Expected max_states 1..32768, max_steps 1..100000 and max_shrinks 0..1024",
        ));
    }
    if crate::store::json_byte_len(request)? > 512 * 1024 {
        return Err(invalid("Expanded exploration request exceeds 512 KiB"));
    }
    if let Some(choices) = request.search.choices() {
        if !case.actions.is_empty() || case.playtest.is_some() || case.checkpoint_at.is_some() {
            return Err(invalid(
                "Generated searches supply their own inputs and checkpoints",
            ));
        }
        if !(1..=16).contains(&choices.len()) {
            return Err(invalid(
                "Supply 1..16 distinct logical input choices (include idle explicitly)",
            ));
        }
        for (i, choice) in choices.iter().enumerate() {
            validate_scenario_input_state(choice).map_err(|e| invalid(&e))?;
            if choices[..i].contains(choice) {
                return Err(invalid("Input choices must be distinct"));
            }
            if (crate::store::json_byte_len(choice)? + 1) * case.ticks as usize > 256 * 1024 {
                return Err(invalid("A generated input tape could exceed 256 KiB"));
            }
        }
    }
    match request.search {
        Search::Random { runs, .. } if !(1..=1024).contains(&runs) => {
            Err(invalid("Expected 1..1024 random runs"))
        }
        Search::Exhaustive { .. } if case.ticks > 64 => {
            Err(invalid("Exhaustive depth is limited to 64 inputs"))
        }
        _ => Ok(()),
    }
}

pub fn request_schema() -> Value {
    let mut scenario = super::request_schema();
    for key in ["device_inputs", "ui_observations", "response", "platform"] {
        scenario["properties"].as_object_mut().unwrap().remove(key);
    }
    scenario["properties"]["mode"] = json!({"const":"scene"});
    scenario["properties"]["ticks"]["maximum"] = json!(3600);
    let mut choices = engine_cli_core::input_frames_schema(16);
    choices["description"] = json!("Distinct registered input frames. Include idle explicitly.");
    choices["minItems"] = json!(1);
    choices["uniqueItems"] = json!(true);
    choices["items"]["properties"]["actions"]["additionalProperties"] = json!({"type":"number"});
    json!({"type":"object","additionalProperties":false,"required":["scenario"],"properties":{
        "scenario":scenario,
        "search":{"description":"Replay the supplied tape (default), exhaustively check through depth <=64, or sample fixed-seed random tapes. Generated searches take no actions, playtest or checkpoint_at in scenario.",
        "oneOf":[
            {"type":"object","required":["kind"],"additionalProperties":false,"properties":{"kind":{"const":"replay"}}},
            {"type":"object","required":["kind","choices"],"additionalProperties":false,
                "properties":{"kind":{"const":"exhaustive"},"choices":choices}},
            {"type":"object","required":["kind","choices","runs","seed"],"additionalProperties":false,
                "properties":{"kind":{"const":"random"},"choices":choices,"runs":{"type":"integer","minimum":1,"maximum":1024},"seed":{"type":"integer","minimum":0}}}
        ]},
        "limits":{"type":"object","additionalProperties":false,"properties":{
            "max_states":{"type":"integer","minimum":1,"maximum":32768,"default":4096},
            "max_steps":{"type":"integer","minimum":1,"maximum":100000,"default":16384},
            "max_shrinks":{"type":"integer","minimum":0,"maximum":1024,"default":128}
        }}
    }})
}

#[derive(Default, Serialize)]
struct Stats {
    states: u32,
    steps: u32,
    merged: u32,
    invariant_checks: u32,
    completed_tapes: u32,
    deepest_boundary: u32,
    exhausted: Option<&'static str>,
}

#[derive(Clone)]
struct Tape {
    frames: Vec<InputState>,
    pauses: Vec<PlaytestPause>,
}

impl Tape {
    fn prefix(&self, n: usize) -> Self {
        Self {
            frames: self.frames[..n].to_vec(),
            pauses: self
                .pauses
                .iter()
                .filter(|p| p.at as usize <= n)
                .cloned()
                .collect(),
        }
    }
}

struct Witness {
    tape: Tape,
    failure: Failure,
}

#[derive(Clone)]
enum Failure {
    Invariant(Value),
    Assertion(usize, Value),
    Fault(Value),
}

impl Failure {
    fn kind(&self) -> &'static str {
        match self {
            Self::Invariant(_) => "invariant",
            Self::Assertion(_, _) => "assertion",
            Self::Fault(_) => "fault",
        }
    }

    fn matches(&self, other: &Self) -> bool {
        let same_operands = |a: &Value, b: &Value| {
            ["path", "op", "actual_exists", "other_exists"]
                .iter()
                .all(|k| a[*k] == b[*k])
        };
        match (self, other) {
            (Self::Fault(a), Self::Fault(b)) => a == b,
            (Self::Invariant(a), Self::Invariant(b)) => {
                a["name"] == b["name"]
                    && a["phase"] == b["phase"]
                    && same_operands(&a["assertion"], &b["assertion"])
            }
            (Self::Assertion(i, a), Self::Assertion(j, b)) => i == j && same_operands(a, b),
            _ => false,
        }
    }
}

pub fn run(
    project: &impl ScenarioProjectHost,
    request: ExploreRequest,
    loaded: crate::store::LoadedSceneModel,
) -> Result<Value, CliError> {
    validate(&request)?;
    let ExploreRequest {
        scenario,
        search,
        limits,
    } = request;
    search_prepared(
        PreparedScenario::from_observed_scene(project, scenario, loaded)?,
        search,
        limits,
    )
}

/// Explore a source already pinned for a batch, including an unpublished edit.
/// Only the immutable source is shared. Each search starts a fresh simulation.
pub fn run_prepared(
    mut case: PreparedScenario,
    request: ExploreRequest,
) -> Result<Value, CliError> {
    validate(&request)?;
    if case.request.path != request.scenario.path
        || !matches!(case.source(), ScenarioSource::Scene(_))
    {
        return Err(invalid(
            "The prepared scene must match the exploration request",
        ));
    }
    case.request = request.scenario;
    case.set_validation(ValidationPolicy::Full);
    search_prepared(case, request.search, request.limits)
}

fn search_prepared(
    mut case: PreparedScenario,
    search: Search,
    limits: Limits,
) -> Result<Value, CliError> {
    case.batch_scene = Some(Arc::default());
    let mut stats = Stats::default();
    let witness = search::find(&case, &search, limits, &mut stats)?;
    let verdict = if witness.is_some() {
        "counterexample"
    } else if stats.exhausted.is_some() {
        "inconclusive"
    } else {
        match search {
            Search::Exhaustive { .. } => "bounded_safe",
            Search::Random { .. } => "sampled",
            Search::Replay {} => "replayed",
        }
    };
    let mut report = json!({"schema":"kiln.exploration@1","verdict":verdict,
        "passed":witness.is_none() && stats.exhausted.is_none(),
        "depth":case.request.ticks, "seed":case.request.seed, "search":search,
        "limits":limits, "stats":stats});
    if let Some(witness) = witness {
        let (reduced, reduction) = reduce::shrink(&case, &search, limits, witness)?;
        report["reduction"] = reduction;
        report["counterexample"] = evidence::verify(&case, reduced)?;
    }
    if response::encoded_bytes(&report)? > 2 * 1024 * 1024 {
        return Err(invalid(
            "Exploration evidence exceeds 2 MiB. Reduce the request size.",
        ));
    }
    Ok(report)
}
