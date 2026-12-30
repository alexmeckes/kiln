//! Optional authored visual cases and automatic screen evidence for failures.
//! The actor is always the same selected runtime as the gameplay proof.
use super::*;
use crate::scenario::{self, PreparedScenario, ScenarioRequest, ScenarioSource};
use engine_cli_core::{confined_path, digest, read_bounded};
use std::{cell::Cell, fs};
#[cfg(feature = "native-capture")]
mod capture;
mod contract;
mod evidence;
#[cfg(feature = "native-capture")]
mod measure;
mod schema;

use contract::*;
pub use contract::{Review, VisualPlan};
pub(super) use schema::schema;

impl Project {
    pub fn visual_frame(&self, id: &str) -> Result<Vec<u8>, CliError> {
        let bytes = evidence::png(self.root(), id)?;
        // Pinned files may come from a checkout. A matching content digest
        // alone cannot tell Studio or an MCP client whether the PNG decodes.
        let image =
            crate::image_diff::decode_png_rgba(&bytes).map_err(|_| evidence::conflict(id))?;
        validate_size([image.width, image.height]).map_err(|_| evidence::conflict(id))?;
        Ok(bytes)
    }

    pub fn visual_review(&self, id: &str) -> Result<Value, CliError> {
        evidence::review(self.root(), id)
    }
}

fn authored(project: &Project) -> Result<Option<Vec<u8>>, CliError> {
    let path = confined_path(project.root(), POLICY, true)?;
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => read_bounded(&path, MAX_REQUEST as u64).map(Some),
        Ok(_) => Err(invalid("checks/visual.json must be a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CliError::io(&path, e)),
    }
}

#[derive(Default)]
pub(super) struct Policy {
    pub plan: Option<VisualPlan>,
    pub id: Option<String>,
    pub inline: Option<VisualPlan>,
    file: Option<String>,
    observed: bool,
    strips: Cell<usize>,
}

impl Policy {
    pub fn observe(project: &Project, request: &Request) -> Result<Self, CliError> {
        let inline = match request {
            Request::Check(p) => p.visual.clone(),
            Request::Repair(r) => r.visual.clone(),
            _ => return Ok(Self::default()),
        };
        Self::read(project, inline)
    }
    fn read(project: &Project, inline: Option<VisualPlan>) -> Result<Self, CliError> {
        let bytes = authored(project)?;
        let file = bytes.as_deref().map(digest);
        let plan = if let Some(bytes) = bytes {
            if inline.is_some() {
                return Err(invalid(
                    "The project has checks/visual.json. Omit inline visual overrides.",
                ));
            }
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| invalid("checks/visual.json requires UTF-8"))?;
            let value = engine_model::parse_unique_json(text, MAX_REQUEST)
                .map_err(|e| invalid(&format!("Invalid checks/visual.json: {e}")))?;
            Some(
                serde_json::from_value::<VisualPlan>(value)
                    .map_err(|e| invalid(&format!("Invalid checks/visual.json: {e}")))?,
            )
        } else {
            inline.clone()
        };
        let id = if let Some(plan) = &plan {
            plan.validate()?;
            if json_byte_len(plan)? > MAX_REQUEST {
                return Err(invalid("Expanded visual policy exceeds 1 MiB"));
            }
            Some(json_digest(&(&file, plan))?)
        } else {
            None
        };
        let policy = Self {
            plan,
            inline,
            id,
            file,
            observed: true,
            strips: Cell::new(0),
        };
        policy.verify(project)?;
        Ok(policy)
    }

    pub fn verify(&self, project: &Project) -> Result<(), CliError> {
        if self.observed && self.file != authored(project)?.as_deref().map(digest) {
            return Err(CliError::new(
                "visual_policy_conflict",
                "Visual requirements changed during verification",
                json!({}),
            ));
        }
        if let Some(policy) = &self.plan {
            for case in &policy.cases {
                if let Some(b) = &case.baseline {
                    evidence::Record::load(project.root(), &b.id)?;
                }
            }
        }
        Ok(())
    }
}

// Absence of an authored policy is not permission to publish a visible
// change unseen. Treat custom application startup and opaque scripts as visual.
// Only data-only scripted fixtures are eligible for a gameplay-only preview.
pub(super) fn player_facing(scene: &engine_model::Scene) -> bool {
    engine_runtime::has_application()
        || scene.entities.values().any(|e| {
            e.components
                .iter()
                .any(|(kind, value)| match kind.as_str() {
                    "engine.transform3d@1"
                    | "engine.transform2d@1"
                    | "engine.camera2d@1"
                    | "engine.world@1"
                    | "engine.input_map@1" => false,
                    engine_features::script_vm::SCRIPT => value
                        .get("source")
                        .and_then(Value::as_str)
                        .and_then(|source| engine_features::script_vm::analyze_effects(source).ok())
                        .is_none_or(|fx| {
                            fx.opaque
                                || ["visual", "ui", "camera"]
                                    .iter()
                                    .any(|s| fx.writes.contains(*s))
                        }),
                    _ => true,
                })
        })
}

#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub project: &'a Project,
    pub runtime: &'a str,
    pub policy: &'a Policy,
}

impl<'a> From<&'a Batch<'_>> for Source<'a> {
    fn from(batch: &'a Batch) -> Self {
        Self {
            project: batch.project,
            runtime: &batch.runtime,
            policy: &batch.policy,
        }
    }
}

/// Direct exploration shares the prepared scene, without enrolling unrelated
/// declared tests or executing gameplay twice to find the failure.
pub(crate) fn exploration(
    project: &Project,
    build: Option<&Value>,
    prepared: &PreparedScenario,
    result: &mut Value,
) -> Result<(), CliError> {
    if !result["counterexample"].is_object() {
        return Ok(());
    }
    let policy = Policy::read(project, None)?;
    if policy.plan.is_none()
        && !matches!(prepared.source(),ScenarioSource::Scene(scene) if player_facing(scene))
    {
        return Ok(());
    }
    let runtime = crate::verification::incremental::runtime_identity(project, build)?;
    attach(
        Source {
            project,
            runtime: &runtime,
            policy: &policy,
        },
        prepared,
        result,
    )?;
    policy.verify(project)
}

pub(super) fn run(
    batch: Source<'_>,
    policy: &VisualPlan,
    case: &VisualCase,
    prepared: &PreparedScenario,
    expected: Option<(u32, &str)>,
) -> Result<Value, CliError> {
    #[cfg(feature = "native-capture")]
    {
        capture::run(batch, policy, case, prepared, expected)
    }
    #[cfg(not(feature = "native-capture"))]
    {
        let _ = (
            batch.project,
            batch.runtime,
            policy,
            case,
            prepared,
            expected,
        );
        Err(CliError::new(
            "native_capture_unavailable",
            "Visual checks require native-capture in the executing CLI or selected native application",
            json!({"hint":"Enable engine_cli/native-capture and rebuild the selected executable."}),
        ))
    }
}

/// A passing gameplay search can still leave the screen broken. Use the
/// first actual checkpoint failure as evidence, preserving the gameplay
/// verdict and rerunning the complete policy against every proposed change.
pub(super) fn check_original(batch: &mut Batch) -> Result<Value, CliError> {
    let Some(plan) = batch.policy.plan.clone() else {
        return Ok(json!({"status":"unchecked"}));
    };
    let mut cases = vec![];
    for case in &plan.cases {
        let prepared = batch.prepare(&case.scenario(batch)?)?;
        let report = run((&*batch).into(), &plan, case, &prepared, None)?;
        batch
            .preview_frames
            .insert(case.name.clone(), report.clone());
        if report["passed"] != true {
            return Ok(json!({"status":"failed","failure":report}));
        }
        cases.push(report);
    }
    Ok(json!({"status":if cases.is_empty() {"unchecked"} else {"passed"},"cases":cases}))
}

/// A reduced witness stops at the violation. An explicitly marked neutral
/// follow-up is context, never part of the verified tape. A faulting input
/// has no completed image, so show the last reproducible state instead.
pub(super) struct Witness {
    case: VisualCase,
    boundary: u32,
    expected: String,
    fault: bool,
}

impl Witness {
    pub fn new(witness: &Value) -> Result<Self, CliError> {
        let mut request: ScenarioRequest = serde_json::from_value(witness["replay"].clone())
            .map_err(crate::serialization_error)?;
        let boundary = request.ticks;
        let fault = witness["input_boundary"].as_u64() != Some(u64::from(boundary));
        let expected = witness["verified"]["final_state_hash"]
            .as_str()
            .ok_or_else(|| invalid("No verified state for visual replay"))?
            .to_owned();
        if !fault && boundary < 3600 {
            request.actions.push(engine_core::InputState::default());
            request.ticks += 1;
        }
        request.checkpoint_at = None;
        if let Some(p) = &mut request.playtest {
            p.hashes = None;
        }
        request.assertions = vec![scenario::Assertion {
            path: "/fault".into(),
            op: scenario::Operator::Eq,
            value: Some(Value::Null),
            other: None,
            numeric: None,
        }];
        scenario::validate_request(&request)?;
        let case = VisualCase {
            name: "witness".into(),
            scenario: Tape::Inline(Box::new(request)),
            viewport: None,
            checkpoints: vec![Checkpoint {
                name: if fault { "last_valid" } else { "failure" }.into(),
                at: Some(boundary),
                when: None,
                rules: vec![],
            }],
            rules: vec![],
            baseline: None,
        };
        Ok(Self {
            case,
            boundary,
            expected,
            fault,
        })
    }
    pub fn tape(&self) -> &ScenarioRequest {
        let Tape::Inline(tape) = &self.case.scenario else {
            unreachable!()
        };
        tape
    }
    pub fn capture(
        &self,
        batch: Source<'_>,
        prepared: &PreparedScenario,
        original: bool,
    ) -> Result<Value, CliError> {
        let mut copy = prepared.clone();
        copy.request = self.tape().clone();
        let policy = batch.policy.plan.as_ref().cloned().unwrap_or_default();
        let expected = original.then_some((self.boundary, self.expected.as_str()));
        let mut report = run(batch, &policy, &self.case, &copy, expected)?;
        report["context"] = json!(if self.fault {
            "last_valid_before_fault"
        } else if self.boundary == self.tape().ticks {
            "tape_limit"
        } else {
            "one_neutral_input_after_witness"
        });
        Ok(report)
    }
}

pub(super) fn attach(
    batch: Source<'_>,
    prepared: &PreparedScenario,
    result: &mut Value,
) -> Result<(), CliError> {
    if !result["counterexample"].is_object() {
        return Ok(());
    }
    if let Some(visual) = result
        .pointer("/repair/verification/visual/original")
        .cloned()
    {
        result["counterexample"]["visual"] = visual;
        return Ok(());
    }
    if batch.policy.plan.is_none()
        && !matches!(prepared.source(), ScenarioSource::Scene(scene) if player_facing(scene))
    {
        return Ok(());
    }
    let count = batch.policy.strips.get();
    if count >= 8 {
        result["counterexample"]["visual"] = json!({"status":"not_captured","reason":"batch_limit","hint":"Run the failing case alone."});
        return Ok(());
    }
    batch.policy.strips.set(count + 1);
    // Keep the verified gameplay counterexample even if its extended
    // recording cannot be prepared or rendered.
    let capture = Witness::new(&result["counterexample"])
        .and_then(|witness| witness.capture(batch, prepared, true));
    result["counterexample"]["visual"] = match capture {
        Ok(report) => report,
        Err(e) => {
            json!({"status":"unavailable","passed":false,"error":crate::regression_suite::bound_diagnostic(e)})
        }
    };
    Ok(())
}

/// Recheck retained proof before a watch can reuse it. A removed image
/// triggers fresh capture. Altered bytes at the same digest fail closed.
pub(super) fn verify_cached(project: &Project, row: &Value) -> Result<(), CliError> {
    let root = project.root();
    let check = |report: &Value| -> Result<(), CliError> {
        if let Some(id) = report["evidence_id"].as_str() {
            evidence::Record::load(root, id)?;
        }
        Ok(())
    };
    let heatmaps = |comparison: &Value| -> Result<(), CliError> {
        for frame in comparison["frames"].as_array().into_iter().flatten() {
            if let Some(id) = frame["heatmap"]["png_sha256"].as_str() {
                evidence::png(root, id)?;
            }
        }
        Ok(())
    };
    let result = &row["result"];
    if result["schema"] == "kiln.visual.check@1" {
        check(result)?;
        heatmaps(&result["baseline"])?;
    }
    check(&result["counterexample"]["visual"])?;
    if let Some(id) = result["repair"]["visual_review"]["evidence_id"].as_str() {
        let report = evidence::review(root, id)?;
        if let Some(failure) = report["comparison"]["failure_evidence_id"].as_str() {
            evidence::Record::load(root, failure)?;
            heatmaps(&result["repair"]["original_visual"]["baseline"])?;
        }
        check(&report["original"])?;
        check(&report["candidate"])?;
        heatmaps(&report["original"]["baseline"])?;
        heatmaps(&report["candidate"]["baseline"])?;
        heatmaps(&report["comparison"])?;
        for case in report["cases"].as_array().into_iter().flatten() {
            check(case)?;
            check(&case["comparison"])?;
            heatmaps(&case["comparison"])?;
            heatmaps(&case["baseline"])?;
        }
    }
    Ok(())
}

pub(super) fn save_review(project: &Project, report: &Value) -> Result<String, CliError> {
    let record = json!({"schema":"kiln.visual.review@1", "visual":report});
    let bytes = serde_json::to_vec(&record).map_err(crate::serialization_error)?;
    evidence::store(project.root(), &bytes, "review.json")
}

/// For authored routes, show what the unedited game looked like at
/// the candidate's exact inputs. An event may have moved or become reachable
/// only after the fix. Do not claim it happened in the unedited game, or
/// change the separate comparison against the author's pinned baseline.
pub(super) fn original_at_candidate_inputs(
    source: Source<'_>,
    plan: &VisualPlan,
    case: &VisualCase,
    before: &PreparedScenario,
    candidate: &Value,
) -> Result<Value, CliError> {
    let mut aligned = case.clone();
    aligned.baseline = None;
    aligned.rules.clear();
    for (i, point) in aligned.checkpoints.iter_mut().enumerate() {
        let at = candidate["checkpoints"][i]["at"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| invalid("Missing candidate checkpoint input"))?;
        point.at = Some(at);
        point.when = None;
        point.rules.clear();
    }
    let mut original = run(source, plan, &aligned, before, None)?;
    original["context"] = json!("candidate_input_boundaries");
    Ok(original)
}

pub(super) fn compare(
    project: &Project,
    original: &Value,
    candidate: &Value,
) -> Result<Value, CliError> {
    let Some(original_id) = original["evidence_id"].as_str() else {
        return Ok(json!({"comparable":false, "reason":"missing_original_frames"}));
    };
    let Some(candidate_id) = candidate["evidence_id"].as_str() else {
        return Ok(json!({"comparable":false, "reason":"missing_candidate_frames"}));
    };
    let root = project.root();
    let mut diff = evidence::Record::load(root, candidate_id)?.compare(
        root,
        &evidence::Record::load(root, original_id)?,
        &crate::image_diff::ImageDiffOptions::default(),
    )?;
    if original["context"] == "candidate_input_boundaries" {
        diff["basis"] = original["context"].clone();
        diff["evidence_id"] = original["evidence_id"].clone();
    }
    Ok(diff)
}
