//! Compare continuations of one observed scenario without exposing save data to callers.
//! The scenario file and input boundary identify the prefix. Every alternative
//! restores its own exact checkpoint and uses the ordinary scenario driver.
use crate::{
    CliError,
    playtest::BatchSource,
    project::Project,
    scenario::{
        self, Assertion, Operator, PlaytestScenario, PreparedScenario, ScenarioMode,
        ScenarioRequest, ScenarioResponse, ScenarioRuntime,
    },
    store::{MAX_DOCUMENT_BYTES, digest, read_bounded},
};
use engine_core::InputState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_REQUEST_BYTES: u64 = 64 * 1024;
const MAX_CANDIDATES: usize = 16;
const MAX_STEPS: u32 = 3600;
const MAX_REPORT_BYTES: usize = 64 * 1024;
const MAX_REPLAY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchRequest {
    pub scenario: String,
    pub at: u32,
    pub candidates: Vec<Candidate>,
    #[serde(default)]
    pub observe: Vec<String>,
    #[serde(default)]
    pub expected_state_hash: Option<String>,
    #[serde(default)]
    pub replay: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: String,
    pub actions: BTreeMap<String, f32>,
    #[serde(default = "one")]
    pub ticks: u32,
    #[serde(default)]
    pub then: Vec<Step>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub actions: BTreeMap<String, f32>,
    #[serde(default = "one")]
    pub ticks: u32,
}

fn one() -> u32 {
    1
}

impl Candidate {
    fn steps(&self) -> impl Iterator<Item = (&BTreeMap<String, f32>, u32)> {
        std::iter::once((&self.actions, self.ticks))
            .chain(self.then.iter().map(|s| (&s.actions, s.ticks)))
    }

    fn frames(&self) -> Vec<InputState> {
        self.steps()
            .flat_map(|(actions, ticks)| {
                std::iter::repeat_n(
                    InputState {
                        actions: actions.clone(),
                        messages: vec![],
                    },
                    ticks as usize,
                )
            })
            .collect()
    }
}

fn invalid(message: impl Into<String>) -> CliError {
    CliError::new(
        "invalid_branch",
        message,
        json!({
            "working_example": crate::self_teach::working_example_for_operation("branch", None),
            "cli_example": crate::self_teach::cli_example_for_command("branch")
        }),
    )
}

// Both the saved tape and the candidate request contain action maps. A duplicate
// key must not silently select the last value and change the experiment.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, CliError> {
    let text = std::str::from_utf8(bytes).map_err(|e| invalid(e.to_string()))?;
    let value = engine_model::parse_unique_json(text, bytes.len()).map_err(invalid)?;
    serde_json::from_value(value).map_err(|e| invalid(e.to_string()))
}

impl BranchRequest {
    /// The HTTP host applies its smaller simulation budget before dispatch.
    pub(crate) fn validate(&self, max_inputs: u32) -> Result<(), CliError> {
        if crate::store::json_byte_len(self)? > MAX_REQUEST_BYTES as usize {
            return Err(invalid("Branch requests must fit in 64 KiB"));
        }
        if self.scenario.is_empty()
            || self.candidates.is_empty()
            || self.candidates.len() > MAX_CANDIDATES
        {
            return Err(invalid(
                "Provide a project-relative scenario and 1–16 alternatives",
            ));
        }
        ScenarioResponse::Compact {
            paths: self.observe.clone(),
        }
        .validate()?;
        let mut ids = BTreeSet::new();
        let mut total = self.at;
        for candidate in &self.candidates {
            if candidate.id.trim().is_empty()
                || candidate.id.len() > 96
                || candidate.id.chars().any(char::is_control)
                || !ids.insert(&candidate.id)
            {
                return Err(invalid(
                    "Candidate IDs must be distinct, nonempty and at most 96 bytes",
                ));
            }
            let mut ticks = 0u32;
            let mut bytes = 0usize;
            for (actions, hold) in candidate.steps() {
                ticks = ticks.saturating_add(hold);
                if hold == 0
                    || ticks > MAX_STEPS
                    || actions.len() > 128
                    || actions
                        .iter()
                        .any(|(k, v)| k.is_empty() || k.len() > 96 || !v.is_finite())
                {
                    return Err(invalid(
                        "Use positive holds totaling at most 3600 inputs per candidate, with up to 128 finite named actions per step",
                    ));
                }
                bytes += (crate::store::json_byte_len(actions)? + 32) * hold as usize;
                if bytes > 16 * 1024 * 1024 {
                    return Err(invalid("Expanded candidate exceeds 16 MiB"));
                }
            }
            total = total.saturating_add(ticks);
            if self.replay.as_ref() == Some(&candidate.id) {
                total = total.saturating_add(self.at).saturating_add(ticks);
            }
        }
        if total > max_inputs {
            return Err(invalid(format!(
                "Combined prefix, alternatives and optional replay exceed {max_inputs} inputs"
            )));
        }
        if self.replay.as_ref().is_some_and(|id| !ids.contains(id)) {
            return Err(invalid("replay must name one of the candidates"));
        }
        Ok(())
    }
}

impl Project {
    pub fn branch(&self, request: BranchRequest) -> Result<Value, CliError> {
        self.branch_with_inputs(request, engine_cli_core::fs::InputScope::Project)
    }

    pub(crate) fn branch_with_inputs(
        &self,
        request: BranchRequest,
        inputs: engine_cli_core::fs::InputScope,
    ) -> Result<Value, CliError> {
        request.validate(100_000)?;
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "branch",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        let read_tape_locked = || {
            let path = inputs.resolve(self.root(), &request.scenario)?;
            read_bounded(&path, MAX_DOCUMENT_BYTES)
        };
        let bytes = {
            let _guard = self.observation_guard()?;
            read_tape_locked()?
        };
        let tape: ScenarioRequest = decode(&bytes)?;
        if tape.mode != ScenarioMode::Scene
            || tape.platform.is_some()
            || tape.device_inputs.is_some()
        {
            return Err(invalid(
                "Branching needs a single scene with logical actions. Resolve device or platform inputs to a scenario first.",
            ));
        }
        if request.at > tape.ticks {
            return Err(invalid(format!(
                "at is an input boundary from 0 through {}",
                tape.ticks
            )));
        }
        let (source, scene) = BatchSource::observe(self, Some(&tape.path))?;
        let prepared = PreparedScenario::from_observed_scene(self, tape, scene)?;
        let mut report = compare(prepared, &request)?;
        // Verify the scenario, scene, manifest and assets in the same observation.
        let _guard = self.observation_guard()?;
        source.verify(self)?;
        if read_tape_locked()? != bytes {
            return Err(CliError::new(
                "branch_source_conflict",
                "The scenario changed during comparison. Run it again.",
                json!({"scenario":request.scenario}),
            ));
        }
        report["scenario_revision"] = json!(digest(&bytes));
        Ok(report)
    }
}

/// A branch checks execution. The original assertions supply default observations.
fn compare(mut prepared: PreparedScenario, request: &BranchRequest) -> Result<Value, CliError> {
    prepared.enable_repeated_starts();
    let tape = &mut prepared.request;
    let mut paths = request.observe.clone();
    if paths.is_empty() {
        for assertion in &tape.assertions {
            if paths.len() < 8 && assertion.path.len() <= 1024 && !paths.contains(&assertion.path) {
                paths.push(assertion.path.clone());
            }
        }
    }
    tape.response = Some(ScenarioResponse::Compact { paths });
    tape.assertions = vec![Assertion {
        path: "/tick".into(),
        op: Operator::Exists,
        value: None,
        other: None,
        numeric: None,
    }];
    tape.ticks = request.at;
    tape.actions.truncate(request.at as usize);
    tape.checkpoint_at = None;
    tape.ui_observations.clear();
    // An authored invariant can already have failed at the fork, or start
    // beyond the candidate's new horizon. Never retime it onto a suffix.
    let ignored_invariants = tape.invariants.len();
    tape.invariants.clear();
    if let Some(recording) = &mut tape.playtest {
        recording.pauses.retain(|p| p.at <= request.at);
        if let Some(hashes) = &mut recording.hashes {
            hashes.truncate(request.at as usize + 1);
        }
    }
    let mut checkpoint = None;
    let start = prepared.execute_selected_observed(&mut |boundary, runtime| {
        if boundary == request.at
            && let ScenarioRuntime::Scene(sim) = runtime
        {
            checkpoint = Some(sim.engine().checkpoint().map_err(crate::runtime_error)?);
        }
        Ok(())
    })?;
    let Some(checkpoint) = checkpoint.filter(|_| start["passed"] == true) else {
        return Err(CliError::new(
            "branch_prefix_failed",
            "The original inputs could not reach the requested checkpoint",
            json!({"at":request.at, "fault":start["fault"]}),
        ));
    };
    if let Some(expected) = &request.expected_state_hash
        && start["state_hash"] != *expected
    {
        return Err(CliError::new(
            "branch_state_conflict",
            "The checkpoint differs from the expected state",
            json!({"at":request.at, "expected":expected, "actual":start["state_hash"]}),
        ));
    }
    let mut report = json!({
        "passed":true, "scenario":request.scenario, "path":prepared.request.path,
        "seed":prepared.request.seed, "at":request.at,
        "document_revision":start["document_revision"], "scene_revision":start["scene_revision"],
        "checkpoint":summary(&start), "candidates":[],
        "scope":"Execution only. Compare fields for gameplay outcomes. Original end assertions are not applied."
    });
    if ignored_invariants != 0 {
        report["ignored_invariants"] = json!(ignored_invariants);
        report["scope"] = json!(
            "Execution only. Original end assertions and invariants are excluded. Use explore to test alternative inputs against invariants."
        );
    }
    // Move the prefix out once. Only the chosen replay needs it again.
    let prefix = std::mem::take(&mut prepared.request.actions);
    let recording = prepared.request.playtest.replace(PlaytestScenario {
        checkpoint: Some(checkpoint),
        hashes: None,
        pauses: Vec::new(),
    });
    let run = |prepared: &mut PreparedScenario, candidate: &Candidate| {
        prepared.request.actions = candidate.frames();
        prepared.request.ticks = prepared.request.actions.len() as u32;
        prepared.execute_selected_observed(&mut |boundary, runtime| {
            if boundary == 0
                && runtime.state_hash().map_err(crate::runtime_error)? != start["state_hash"]
            {
                return Err(CliError::new(
                    "branch_restore_mismatch",
                    "Restoring the checkpoint changed its state",
                    json!({"id":candidate.id}),
                ));
            }
            Ok(())
        })
    };
    // Application factories are thread-local. Only bundled scenes can use
    // the shared pool. Bound concurrent world copies and retain input order.
    let count = request.candidates.len();
    let results: Vec<Value> = if engine_runtime::has_application() || count == 1 {
        request
            .candidates
            .iter()
            .map(|c| run(&mut prepared, c))
            .collect::<Result<_, _>>()?
    } else {
        engine_model::parallel::try_map_chunks(count, count.div_ceil(4), |range| {
            let mut local = prepared.clone();
            request.candidates[range]
                .iter()
                .map(|c| run(&mut local, c))
                .collect::<Result<Vec<_>, _>>()
        })?
        .into_iter()
        .flatten()
        .collect()
    };
    let mut replay = None;
    let mut outcomes = Vec::with_capacity(count);
    for (candidate, outcome) in request.candidates.iter().zip(results) {
        let mut row = summary(&outcome);
        row["id"] = json!(candidate.id);
        row["inputs"] = json!(candidate.steps().map(|(_, ticks)| ticks).sum::<u32>());
        if outcome["passed"] != true {
            report["passed"] = json!(false);
        } else if request.replay.as_ref() == Some(&candidate.id) {
            replay = Some((candidate, outcome));
        }
        outcomes.push(row);
    }
    report["candidates"] = Value::Array(outcomes);
    if crate::store::json_byte_len(&report)? + 128 > MAX_REPORT_BYTES {
        return Err(invalid(
            "Comparison exceeds 64 KiB. Request fewer candidates or narrower observation paths.",
        ));
    }
    if let Some((candidate, outcome)) = replay {
        report["replay"] =
            verified_replay(prepared, prefix, recording, candidate, &outcome, request.at)?;
    }
    Ok(report)
}

fn summary(result: &Value) -> Value {
    let mut row = json!({"passed":result["passed"], "tick":result["tick"], "state_hash":result["state_hash"], "fields":result["fields"]});
    if !result["fault"].is_null() {
        row["fault"] = result["fault"].clone();
    }
    if result["response"]["truncated"] == true {
        row["truncated"] = json!(true);
    }
    row
}

fn equals(path: &str, value: &Value) -> Assertion {
    Assertion {
        path: path.to_owned(),
        op: Operator::Eq,
        value: Some(value.clone()),
        other: None,
        numeric: None,
    }
}

/// Do not merge across a new message. A hold sends the first frame's messages
/// once. Use the exact float bits so signed zero survives input round-trips.
fn compact_holds(frames: &[InputState]) -> Result<Value, CliError> {
    let mut holds = Vec::new();
    for run in frames.chunk_by(|prev, next| {
        next.messages.is_empty()
            && prev.actions.len() == next.actions.len()
            && prev
                .actions
                .iter()
                .zip(&next.actions)
                .all(|((a, x), (b, y))| a == b && x.to_bits() == y.to_bits())
    }) {
        let mut row = crate::wire_value(&run[0])?;
        if run.len() > 1 {
            row["hold"] = json!(run.len());
        }
        holds.push(row);
    }
    Ok(Value::Array(holds))
}

fn verified_replay(
    mut prepared: PreparedScenario,
    mut prefix: Vec<InputState>,
    mut recording: Option<PlaytestScenario>,
    candidate: &Candidate,
    outcome: &Value,
    at: u32,
) -> Result<Value, CliError> {
    prefix.resize_with(at as usize, InputState::default);
    prefix.extend(candidate.frames());
    // The old suffix is gone. Preserve its recording's initial save and prefix
    // pause controls, but never assert hashes from the abandoned future.
    if let Some(recording) = &mut recording {
        recording.hashes = None;
    }
    let tape = &mut prepared.request;
    tape.playtest = recording.filter(|r| r.checkpoint.is_some() || !r.pauses.is_empty());
    tape.ticks = prefix.len() as u32;
    tape.actions.clear();
    // Replay pins exact state and also explains *which* observed outcomes changed.
    // A field omitted by compact response limits is never mistaken for null.
    tape.assertions.clear();
    let mut seen = BTreeSet::from(["/state_hash"]);
    for field in outcome["fields"].as_array().into_iter().flatten() {
        if let (Some(path), Some(value)) = (field["path"].as_str(), field.get("value"))
            && field["exists"] == true
            && seen.insert(path)
        {
            tape.assertions.push(equals(path, value));
        }
    }
    tape.assertions
        .push(equals("/state_hash", &outcome["state_hash"]));
    tape.checkpoint_at = Some(at);
    let mut scenario = crate::wire_value(&*tape)?;
    scenario["actions"] = compact_holds(&prefix)?;
    if crate::store::json_byte_len(&scenario)? > MAX_REPLAY_BYTES {
        return Err(invalid(
            "The selected replay exceeds 1 MiB. Omit replay to compare without an input tape.",
        ));
    }
    prepared.request =
        serde_json::from_value(scenario.clone()).map_err(crate::serialization_error)?;
    scenario::validate_request(&prepared.request)?;
    let check = prepared.execute_selected()?;
    if check["passed"] != true || check["continuation"]["passed"] != true {
        return Err(CliError::new(
            "branch_replay_diverged",
            "The selected input tape failed fresh replay or checkpoint continuation",
            json!({"id":candidate.id,"fault":check["fault"]}),
        ));
    }
    Ok(json!({"id":candidate.id,"verified":true,"scenario":scenario}))
}

pub fn request_schema() -> Value {
    let actions = json!({
        "type":"object","maxProperties":128,"additionalProperties":{"type":"number"},
        "description":"Simultaneous logical actions. Use {} for idle. See discover kind action."
    });
    let ticks = json!({"type":"integer","minimum":1,"maximum":MAX_STEPS,"default":1});
    json!({
        "type":"object","additionalProperties":false,
        "description":"Fork a scenario at one checkpoint, compare alternative inputs, and optionally verify a replay. Runs the prefix once. Original end assertions supply default observations, not win conditions. Limited to 100000 total inputs including replay (HTTP 10000), 64 KiB per request and comparison, 1 MiB optional replay.",
        "required":["scenario","at","candidates"],
        "properties":{
            "scenario":{"type":"string","minLength":1,"description":"Project-relative single-scene .scenario.json with logical inputs."},
            "at":{"type":"integer","minimum":0,"maximum":100000,"description":"Keep this many original input frames. 0 means the initial state."},
            "expected_state_hash":{"type":"string","description":"Optional checkpoint.state_hash from an earlier comparison. Rejects a changed starting state."},
            "observe":{"type":"array","maxItems":32,"items":{"type":"string","maxLength":1024},"description":"Snapshot JSON pointers to compare. Defaults to the first eight distinct assertion paths."},
            "candidates":{"type":"array","minItems":1,"maxItems":MAX_CANDIDATES,"items":{
                "type":"object","additionalProperties":false,"required":["id","actions"],
                "properties":{
                    "id":{"type":"string","minLength":1,"maxLength":96},
                    "actions":actions,"ticks":ticks,
                    "then":{"type":"array","description":"Additional input holds in order. At most 3600 frames per candidate including the first hold.",
                        "items":{"type":"object","additionalProperties":false,"required":["actions"],"properties":{"actions":actions,"ticks":ticks}}}
                }
            }},
            "replay":{"type":"string","description":"Candidate ID to verify independently. Save replay.scenario as a regression test with observed field assertions and the final state hash."}
        },
        "examples":[crate::self_teach::working_example_for_operation("branch",None)]
    })
}

#[cfg(test)]
#[test]
fn holds_preserve_message_boundaries_and_signed_zero() {
    let frame = json!({"actions":{"x":0.0},"messages":[{
        "channel":"test.edit@1", "entity":"70000000-0000-4000-8000-000000000001",
        "payload":{"value":1}
    }]});
    let frames: Vec<InputState> = serde_json::from_value(json!([
        frame, {"actions":{"x":0.0}}, frame, {"actions":{"x":-0.0}}
    ]))
    .unwrap();
    let holds = compact_holds(&frames).unwrap();
    assert_eq!(holds.as_array().unwrap().len(), 3);
    assert_eq!(holds[0]["hold"], 2);
    let decoded: ScenarioRequest = serde_json::from_value(json!({
        "path":"scene.json","ticks":4,"actions":holds,"assertions":[]
    }))
    .unwrap();
    assert_eq!(decoded.actions, frames);
    assert!(decoded.actions[3].actions["x"].is_sign_negative());
}
