//! Counterexample-guided repair of one explicitly scoped, existing field.
//! Preview and publish both start from scratch. The preview ID binds the
//! request, observations, exact proposed bytes, runtime and passing evidence.
mod agent;
mod candidate;

use super::*;
use crate::{
    asset_pipeline::graph::{self, AssetGraph},
    query::{self, ProjectObservation},
    scenario::{self, Assertion, Operator, explore},
    transaction::{self, TransactionRequest},
};
use candidate::Candidate;
use engine_cli_core::digest;

const MAX_VALUE: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Repair {
    pub check: ExploreRequest,
    pub target: Target,
    #[serde(default)]
    pub proposals: Vec<Value>,
    #[serde(default = "default_attempts")]
    pub max_attempts: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<visual::VisualPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish: Option<Publish>,
}

fn default_attempts() -> usize {
    8
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub entity: String,
    pub component: String,
    pub pointer: String,
}

impl Target {
    fn snapshot_path(&self) -> String {
        format!(
            "/scene/entities/{}/components/{}{}",
            self.entity,
            token(&self.component),
            self.pointer
        )
    }

    fn is_script(&self) -> bool {
        self.component == engine_features::script_vm::SCRIPT && self.pointer == "/source"
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    pub preview_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_review: Option<visual::Review>,
}

fn missing_target() -> CliError {
    invalid("The target must identify one existing scalar field in the exploration scene")
}

fn stale() -> CliError {
    CliError::new(
        "stale_repair",
        "The verified repair differs from the preview. Inspect a fresh preview before publishing.",
        json!({}),
    )
}

fn scalar(value: &Value) -> bool {
    value.is_number() || value.is_boolean() || value.is_string()
}

impl Repair {
    pub(super) fn automatic(check: ExploreRequest, target: Target) -> Self {
        Self {
            check,
            target,
            proposals: vec![],
            max_attempts: default_attempts(),
            visual: None,
            publish: None,
        }
    }

    pub(super) fn validate(&self) -> Result<(), CliError> {
        explore::validate(&self.check)?;
        if let Some(policy) = &self.visual {
            policy.validate()?;
        }
        let target = &self.target;
        if !engine_model::is_canonical_uuid(&target.entity)
            || target.component.is_empty()
            || target.component.len() > 256
            || !target.pointer.starts_with('/')
            || target.pointer.len() > 512
        {
            return Err(missing_target());
        }
        scenario::validate_assertions(&[Assertion {
            path: target.pointer.clone(),
            op: Operator::Exists,
            value: None,
            other: None,
            numeric: None,
        }])?;
        if !(1..=16).contains(&self.max_attempts) || self.proposals.len() > self.max_attempts {
            return Err(invalid(
                "Expected 1..16 attempts and no more proposals than attempts",
            ));
        }
        for value in &self.proposals {
            if !scalar(value) || json_byte_len(value)? > MAX_VALUE {
                return Err(invalid("Each proposal must be a scalar of at most 64 KiB"));
            }
        }
        if let Some(publish) = &self.publish {
            crate::store::check_request_id(&publish.request_id)?;
            if let Some(review) = &publish.visual_review {
                review.validate()?;
            }
            if publish.preview_id.len() != 64
                || !publish
                    .preview_id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            {
                return Err(invalid("Supply the exact preview_id from a passing repair"));
            }
        }
        Ok(())
    }

    fn context_digest(&self) -> Result<String, CliError> {
        json_digest(&("kiln.loop.repair@1", self))
    }

    pub(super) fn replay(&self, project: &Project) -> Result<Option<Value>, CliError> {
        let Some(publish) = &self.publish else {
            return Ok(None);
        };
        // Only an explicit publish request can finish a prior durable
        // decision. This operation is independent of build selection, and
        // releases the journal lock before any worker dispatch.
        let receipt = project.transaction_replay(&publish.request_id, &self.context_digest()?)?;
        Ok(receipt.map(|receipt| {
            json!({
                "schema":"kiln.loop.repair@1","status":"published","published":true,
                "replayed":true,"passed":true,"preview_id":publish.preview_id,"receipt":receipt,
                "full_acceptance":false,"visual_review":publish.visual_review,
            })
        }))
    }

    pub(super) fn run(&self, batch: &mut Batch) -> Result<Value, CliError> {
        if let Some(result) = self.replay(batch.project)? {
            return Ok(result);
        }
        let case = batch.prepare(&self.check.scenario)?;
        let mut original = batch.explore(case.clone(), self.check.clone())?;
        visual::attach(visual::Source::from(&*batch), &case, &mut original)?;
        self.evaluate_search(batch, &case, &original)
    }

    /// Consume the same verified witness produced by a watched search,
    /// without trusting a caller-supplied failure or repeating the search.
    pub(super) fn evaluate_search(
        &self,
        batch: &mut Batch,
        case: &scenario::PreparedScenario,
        original: &Value,
    ) -> Result<Value, CliError> {
        let mut report = json!({"schema":"kiln.loop.repair@1","passed":false,"published":false,
            "full_acceptance":false,"target":self.target,"original":original,"attempts":[]});
        let visuals = if original["passed"] == true {
            visual::check_original(batch)?
        } else {
            Value::Null
        };
        let failure = &visuals["failure"];
        if original["verdict"] != "counterexample" && !failure.is_object() {
            if self.publish.is_some() {
                return Err(stale());
            }
            batch.verify()?;
            report["status"] = json!(if original["passed"] == true {
                "no_failure"
            } else {
                "inconclusive"
            });
            report["passed"] = original["passed"].clone();
            report["visual"] = visuals;
            return bound_report(report);
        }
        if failure.is_object() {
            report["original_visual"] = failure.clone();
            if failure["path"] != self.check.scenario.path || !failure["evidence_id"].is_string() {
                if self.publish.is_some() {
                    return Err(stale());
                }
                batch.verify()?;
                report["status"] = json!("visual_failure");
                report["hint"] =
                    json!("Use a check on the failing scene with a reachable visual checkpoint.");
                return bound_report(report);
            }
        }
        let graph = graph::observe(batch.project)?;
        let observation = query::observe_identity(batch.project, &graph)?;
        let path = &self.check.scenario.path;
        let guard = graph.read_set.get(path).ok_or_else(missing_target)?;
        if case.identity()["document_revision"].as_str() != guard.revision.as_deref() {
            return Err(stale());
        }
        let current = graph
            .scenes
            .get(path)
            .and_then(|scene| scene.entities.get(&self.target.entity))
            .and_then(|entity| entity.components.get(&self.target.component))
            .and_then(|component| component.pointer(&self.target.pointer))
            .filter(|v| scalar(v))
            .ok_or_else(missing_target)?
            .clone();
        if json_byte_len(&current)? > MAX_VALUE {
            return Err(missing_target());
        }
        report["before"] = current.clone();
        report["document_revision"] = json!(guard.revision);
        let witness = &original["counterexample"];
        let (basis, regression) = if failure.is_object() {
            (Basis::Visual(failure), self.check.scenario.clone())
        } else {
            (
                Basis::Gameplay(witness),
                serde_json::from_value(witness["regression"].clone())
                    .map_err(crate::serialization_error)?,
            )
        };
        let mut agent = agent::Agent::new(self, &current, &witness["detail"])?;
        if let Basis::Visual(frame) = basis {
            agent.screen(&current, frame)?;
        }
        let context = Context {
            batch,
            repair: self,
            case,
            basis,
            graph,
            observation,
        };
        for _ in 0..self.max_attempts {
            let Some((origin, value)) = agent.next() else {
                break;
            };
            let mut attempt = json!({"origin":origin,"value_digest":json_digest(&value)?});
            let evaluation = Candidate::admit(&context, &value).and_then(|candidate| {
                let result = candidate.test(&context, &regression)?;
                Ok((candidate, result))
            });
            match evaluation {
                Ok((candidate, result)) if result["passed"] == true => {
                    attempt["passed"] = json!(true);
                    report["attempts"].as_array_mut().unwrap().push(attempt);
                    report["after"] = value;
                    report["verification"] = result;
                    return context.finish(candidate, report);
                }
                Ok((_, result)) => {
                    agent.learn(&value, &result["failure"])?;
                    attempt["passed"] = json!(false);
                    attempt["stage"] = result["stage"].clone();
                    if result["stage"] == "visual" {
                        report["visual_failure"] = result["visual"].clone();
                    }
                    if json_byte_len(&result)? <= 16 * 1024 {
                        attempt["evidence"] = result;
                    } else {
                        attempt["evidence"] = json!({"truncated":true,"case":result["case"],"verdict":result["verdict"]});
                    }
                }
                Err(error)
                    if error.code.starts_with("visual_")
                        || error.code == "native_capture_unavailable" =>
                {
                    return Err(error);
                }
                Err(error) => {
                    attempt["passed"] = json!(false);
                    attempt["stage"] = json!("validation");
                    attempt["error"] =
                        wire_value(&crate::regression_suite::bound_diagnostic(error))?;
                }
            }
            report["attempts"].as_array_mut().unwrap().push(attempt);
        }
        if self.publish.is_some() {
            return Err(stale());
        }
        batch.verify()?;
        query::require_observation(
            batch.project,
            &graph::observe(batch.project)?,
            &context.observation,
        )?;
        report["status"] = json!("unresolved");
        report["hint"] = json!(
            "Inspect original.counterexample or original_visual and attempts. Supply new scalar proposals for the scoped target."
        );
        bound_report(report)
    }
}

#[derive(Clone, Copy)]
enum Basis<'a> {
    Gameplay(&'a Value),
    Visual(&'a Value),
}

struct Context<'a, 'b> {
    batch: &'a Batch<'b>,
    repair: &'a Repair,
    case: &'a scenario::PreparedScenario,
    basis: Basis<'a>,
    graph: AssetGraph,
    observation: ProjectObservation,
}

impl Context<'_, '_> {
    fn overlay(
        &self,
        writes: &BTreeMap<String, Option<engine_model::Scene>>,
    ) -> Result<transaction::PreparedChangeOverlay, CliError> {
        self.batch.project.prepare_change_overlay(
            &self.observation.validation_catalog,
            &self.graph.read_set,
            writes,
            &self.graph.world_roots,
            &self.observation,
        )
    }

    fn finish(self, candidate: Candidate, mut report: Value) -> Result<Value, CliError> {
        let project = self.batch.project;
        let path = &self.repair.check.scenario.path;
        let bytes = candidate.overlay.after[path]
            .as_ref()
            .ok_or_else(missing_target)?;
        let mut request = self.repair.clone();
        let publish = request.publish.take();
        let preview_id = json_digest(&(
            "kiln.repair.preview@1",
            &request,
            &self.observation,
            &self.graph.read_set,
            &self.batch.runtime,
            &self.batch.suite.suite_id,
            &self.batch.policy.id,
            digest(bytes),
            &report["verification"],
            &report["original"]["counterexample"]["verified"],
        ))?;
        if publish.as_ref().is_some_and(|p| p.preview_id != preview_id) {
            return Err(stale());
        }
        let evidence = report["verification"]["visual"]["evidence_id"]
            .as_str()
            .map(str::to_owned);
        let review = publish.as_ref().and_then(|p| p.visual_review.as_ref());
        if publish.is_some() && evidence.is_some() && review.is_none() {
            return Err(CliError::new(
                "visual_review_required",
                "Inspect the matching original and proposed frames, then supply publish.visual_review",
                json!({"preview_id":preview_id,"evidence_id":evidence}),
            ));
        }
        if let Some(review) = review
            && Some(&review.evidence_id) != evidence.as_ref()
        {
            return Err(stale());
        }
        let pending = evidence.is_some() && review.is_none();
        report["passed"] = json!(!pending);
        report["preview_id"] = json!(preview_id);
        report["status"] = json!(if pending {
            "review_required"
        } else {
            "verified_preview"
        });
        report["visual_review"] = if pending {
            json!({"status":"required","evidence_id":evidence,
                "hint":"Inspect verification.visual.original and candidate at matching inputs, plus any case evidence. Supply reviewer, notes, approved=true and this evidence_id in publish.visual_review."})
        } else if let Some(review) = review {
            wire_value(review)?
        } else {
            json!({"status":"unchecked","scope":"gameplay_only"})
        };
        // Reserve room for the full receipt before the durable decision.
        if json_byte_len(&report)? > MAX_REPORT - transaction::MAX_RECEIPT_BYTES - 4096 {
            return Err(invalid(
                "Repair evidence is too large. Reduce the exploration tape.",
            ));
        }
        let _selection = if publish.is_some() {
            Some(engine_cli_toolchain::guard_build_selection(project.root())?)
        } else {
            None
        };
        self.batch.verify()?;
        let _guard = project.observation_guard()?;
        let admitted = self.overlay(&candidate.writes)?;
        if candidate.overlay.before != admitted.before || candidate.overlay.after != admitted.after
        {
            return Err(stale());
        }
        candidate.verify_assets(project)?;
        self.batch.verify_sources()?;
        if let Some(publish) = publish {
            if let Some(selected) = self.batch.build {
                let current = toolchain::observe_current_native_build(project.root())?;
                if selected["build_id"] != current["build_id"]
                    || selected["native"] != current["native"]
                {
                    return Err(stale());
                }
            }
            let writes =
                BTreeMap::from([(path.clone(), Some(wire_value(&candidate.writes[path])?))]);
            let receipt = transaction::transaction_current_application(
                project,
                TransactionRequest::ApplyContent {
                    request_id: publish.request_id,
                    validation_catalog: self.observation.validation_catalog.clone(),
                    read_set: self.graph.read_set,
                    writes,
                    world_roots: self.graph.world_roots,
                    request_context_digest: Some(self.repair.context_digest()?),
                    query_observation: Some(self.observation),
                },
            )?;
            report["status"] = json!("published");
            report["published"] = json!(true);
            report["replayed"] = json!(false);
            report["receipt"] = receipt;
        }
        Ok(report)
    }
}
