//! Declared tests keep their exact tape, assertions and continuation. Separate
//! probes vary only logical inputs, and check invariants, never end goals.
use super::*;
use crate::scenario::{
    Assertion, Operator, PreparedScenario, ScenarioMode, ScenarioRequest,
    explore::{self, Limits, Search},
};
use engine_core::InputState;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plan {
    pub declared: bool,
    pub probes: u32,
    pub checks: Vec<ExploreRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_repair: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual: Option<visual::VisualPlan>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            declared: true,
            probes: 4,
            checks: vec![],
            preview_repair: None,
            visual: None,
        }
    }
}

impl Plan {
    pub(super) fn validate(&self) -> Result<(), CliError> {
        if let Some(plan) = &self.visual {
            plan.validate()?;
        }
        if self.probes > 8 || self.checks.len() > 16 {
            return Err(invalid(
                "Use 0..8 probes, up to 16 searches, and at least one test source",
            ));
        }
        if let Some(target) = &self.preview_repair {
            let [check] = self.checks.as_slice() else {
                return Err(invalid(
                    "preview_repair requires exactly one explicit check",
                ));
            };
            Repair::automatic(check.clone(), target.clone()).validate()?;
        }
        let mut steps = 0u64;
        for request in &self.checks {
            explore::validate(request)?;
            steps += u64::from(request.limits.max_steps);
        }
        if steps > 500_000 {
            return Err(invalid(
                "Combined explicit search budgets exceed 500000 steps",
            ));
        }
        Ok(())
    }

    pub(super) fn run(self, batch: &mut Batch, prior: &Prior) -> Result<Value, CliError> {
        let mut rows = Rows::default();
        if self.declared {
            for index in 0..batch.suite.scenarios.len() {
                let item = &batch.suite.scenarios[index];
                let path = item.path().to_string();
                let revision = item.revision().to_string();
                let case = item.request.clone();
                let prepared = batch.prepare(&case)?;
                let probe = probe(&case, self.probes);
                let (digest, reusable) = batch.stamp(&case, &revision)?;
                let skipped = if self.probes > 0 && probe.is_none() {
                    Some(
                        "requires a short logical tape with invariants and at least one non-idle input",
                    )
                } else {
                    None
                };
                rows.push(
                    prior,
                    format!("test/{path}"),
                    &case,
                    digest,
                    reusable,
                    || declared(batch, prepared, skipped),
                )?;
                if let Some(request) = probe {
                    rows.search(
                        batch,
                        prior,
                        format!("probe/{path}"),
                        request,
                        Some(&revision),
                        None,
                    )?;
                }
            }
        }
        for (index, request) in self.checks.into_iter().enumerate() {
            rows.search(
                batch,
                prior,
                format!("check/{}", index + 1),
                request,
                None,
                self.preview_repair.as_ref(),
            )?;
        }
        if let Some(plan) = batch.policy.plan.clone() {
            for visual in &plan.cases {
                let case = visual.scenario(batch)?;
                let prepared = batch.prepare(&case)?;
                let (digest, reusable) = batch.stamp(&case, &(visual, &batch.suite.suite_id))?;
                rows.push(
                    prior,
                    format!("visual/{}", visual.name),
                    &case,
                    digest,
                    reusable,
                    || {
                        if let Some(report) = batch.preview_frames.remove(&visual.name) {
                            return Ok(report);
                        }
                        visual::run(
                            visual::Source::from(&*batch),
                            &plan,
                            visual,
                            &prepared,
                            None,
                        )
                    },
                )?;
            }
        }
        if rows.cases.is_empty() {
            return Err(invalid(if self.declared {
                "Declare tests in engine.toml or supply gameplay or visual checks"
            } else {
                "No checks selected. Add checkpoints to checks/visual.json or supply explicit checks."
            }));
        }
        let mut result = json!({
            "schema":"kiln.loop.check@1","full_acceptance":false,
            "visual_policy_id":batch.policy.id,
            "suite_id":batch.suite.suite_id,"runtime":batch.runtime,
            "executed":rows.executed,"unchanged":rows.cases.len()-rows.executed,
            "cases":rows.cases,
        });
        if prior.is_empty() {
            summarize(&mut result);
        }
        Ok(result)
    }
}

/// A rule on one authored route may be intentionally false on another.
/// Keep those leads visible without calling them declared test failures.
pub(super) fn summarize(report: &mut Value) {
    let cases = report["cases"].as_array().unwrap();
    let mut failed = vec![];
    let mut findings = vec![];
    let mut incomplete = vec![];
    let mut declared = 0;
    let mut declared_failed = 0;
    for case in cases {
        let id = case["id"].as_str().unwrap_or_default();
        let test = id.starts_with("test/");
        declared += usize::from(test);
        if case["result"]["passed"] == true {
            continue;
        }
        declared_failed += usize::from(test);
        if case["result"]["verdict"] == "inconclusive" {
            incomplete.push(id);
        } else if id.starts_with("probe/") {
            findings.push(id);
        } else {
            failed.push(id);
        }
    }
    let status = if !failed.is_empty() {
        "failed"
    } else if !incomplete.is_empty() {
        "inconclusive"
    } else if !findings.is_empty() {
        "findings"
    } else {
        "passed"
    };
    let summary = json!({"declared":declared,"declared_failed":declared_failed,
        "failures":failed,"probe_findings":findings,"inconclusive":incomplete});
    let visual: Vec<_> = cases
        .iter()
        .filter(|r| r["id"].as_str().is_some_and(|s| s.starts_with("visual/")))
        .collect();
    let visual_status = if visual.is_empty() {
        "unchecked"
    } else if visual.iter().all(|r| r["result"]["passed"] == true) {
        "passed"
    } else {
        "failed"
    };
    let coverage = json!({"status":visual_status,"cases":visual.len(),
        "counterexamples":cases.iter().filter(|r|r["result"]["counterexample"]["visual"]["evidence_id"].is_string()).count()});
    report["visual"] = coverage;
    report["summary"] = summary;
    report["status"] = json!(status);
    report["passed"] = json!(status == "passed");
}

#[derive(Default)]
struct Rows {
    cases: Vec<Value>,
    executed: usize,
    bytes: usize,
}

impl Rows {
    fn search(
        &mut self,
        batch: &mut Batch,
        prior: &Prior,
        id: String,
        request: ExploreRequest,
        revision: Option<&str>,
        preview: Option<&Target>,
    ) -> Result<(), CliError> {
        let case = request.scenario.clone();
        let prepared = batch.prepare(&case)?;
        // A verified preview consumes the complete inventory and suite, even
        // when its trigger is scoped to a single scene.
        let basis = if let Some(target) = preview {
            let graph = crate::asset_pipeline::graph::observe(batch.project)?;
            Some(json_digest(&(
                target,
                &batch.suite.suite_id,
                &graph.inventory_hash,
                &graph.read_set,
            ))?)
        } else {
            None
        };
        let (digest, reusable) = batch.stamp(&case, &(&request, revision, basis))?;
        self.push(prior, id, &case, digest, reusable, || {
            let mut result = batch.explore(prepared.clone(), request.clone())?;
            if let Some(target) = preview
                && (result["verdict"] == "counterexample"
                    || (result["passed"] == true
                        && batch
                            .policy
                            .plan
                            .as_ref()
                            .is_some_and(|p| !p.cases.is_empty())))
            {
                let mut repair = Repair::automatic(request.clone(), target.clone());
                repair.visual = batch.policy.inline.clone();
                let mut report = repair.evaluate_search(batch, &prepared, &result)?;
                if report["status"] != "no_failure" {
                    report.as_object_mut().unwrap().remove("original");
                    result["repair"] = report;
                }
            }
            visual::attach((&*batch).into(), &prepared, &mut result)?;
            if result["passed"] == false || result["repair"].is_object() {
                result["check"] = wire_value(&request)?;
            }
            Ok(result)
        })
    }

    fn push(
        &mut self,
        prior: &Prior,
        id: String,
        case: &ScenarioRequest,
        digest: String,
        reusable: bool,
        run: impl FnOnce() -> Result<Value, CliError>,
    ) -> Result<(), CliError> {
        let unchanged = reusable && prior.get(&id) == Some(&digest);
        let mut row = json!({"id":id,"path":case.path,"dependency_digest":digest,
            "status":if unchanged {"unchanged"} else {"executed"}});
        if !unchanged {
            self.executed += 1;
            let result = run()?;
            row["result"] = if self.bytes + json_byte_len(&result)? > MAX_REPORT - 512 * 1024 {
                json!({"passed":result["passed"],"verdict":result["verdict"],
                    "truncated":true,"hint":"Run this case separately for the full evidence."})
            } else {
                result
            };
        }
        self.bytes += json_byte_len(&row)?;
        self.cases.push(row);
        Ok(())
    }
}

fn declared(
    batch: &Batch,
    case: PreparedScenario,
    skipped: Option<&str>,
) -> Result<Value, CliError> {
    let result = case.execute_compact_default()?;
    let mut row = json!({"passed":result["passed"],"state_hash":result["state_hash"],
        "verdict":if result["passed"] == true {"passed"} else {"failed"}});
    if let Some(reason) = skipped {
        row["probe_skipped"] = json!(reason);
    }
    if result["passed"] != true {
        row["failure"] = failure(&result);
        let check = ExploreRequest {
            scenario: case.request.clone(),
            search: Search::default(),
            limits: Limits::default(),
        };
        if explore::validate(&check).is_ok() {
            let mut evidence = batch.explore(case.clone(), check.clone())?;
            visual::attach(batch.into(), &case, &mut evidence)?;
            if evidence.get("counterexample").is_some() {
                evidence["failure"] = row["failure"].take();
                evidence["check"] = wire_value(&check)?;
                return Ok(evidence);
            }
        }
    }
    Ok(row)
}

pub(super) fn failure(result: &Value) -> Value {
    if !result["fault"].is_null() {
        return json!({"fault":result["fault"]});
    }
    if !result["invariants"]["first_failure"].is_null() {
        return result["invariants"]["first_failure"].clone();
    }
    if let Some(row) = result["assertions"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["passed"] != true))
    {
        return json!({"assertion":row});
    }
    json!({"continuation_passed":result["continuation"]["passed"],"passed":false})
}

fn probe(case: &ScenarioRequest, runs: u32) -> Option<ExploreRequest> {
    if runs == 0
        || case.invariants.is_empty()
        || case.mode != ScenarioMode::Scene
        || case.ticks > 3600
        || case.device_inputs.is_some()
        || case.platform.is_some()
        || case.playtest.is_some()
        || !case.ui_observations.is_empty()
    {
        return None;
    }
    let mut choices = vec![InputState::default()];
    for frame in &case.actions {
        if !choices.contains(frame) {
            choices.push(frame.clone());
            if choices.len() == 16 {
                break;
            }
        }
    }
    if choices.len() == 1 {
        return None;
    }
    let mut scenario = case.clone();
    scenario.actions.clear();
    scenario.checkpoint_at = None;
    scenario.response = None;
    scenario.assertions = vec![Assertion {
        path: "/fault".into(),
        op: Operator::Eq,
        value: Some(Value::Null),
        other: None,
        numeric: None,
    }];
    let request = ExploreRequest {
        scenario,
        search: Search::Random {
            choices,
            runs,
            seed: case.seed,
        },
        limits: Limits {
            max_states: runs * (case.ticks + 1),
            max_steps: (runs * case.ticks).max(1),
            max_shrinks: 32,
        },
    };
    explore::validate(&request).ok().map(|_| request)
}
