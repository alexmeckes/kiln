//! Validate exact transaction bytes before simulation. All tests, including
//! sessions containing the edited scene, read from the same immutable overlay.
use super::*;
use crate::scenario::{
    AssetBytesLoader, PreparedScenario, ScenarioMode, ScenarioRequest, ScenarioSource,
};
use engine_cli_core::digest;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

pub(super) struct Candidate {
    pub writes: BTreeMap<String, Option<engine_model::Scene>>,
    pub overlay: transaction::PreparedChangeOverlay,
    pub assets: Arc<Mutex<BTreeSet<String>>>,
}

impl Candidate {
    pub fn admit(context: &Context, value: &Value) -> Result<Self, CliError> {
        let path = &context.repair.check.scenario.path;
        let mut scene = context.graph.scenes[path].clone();
        let target = &context.repair.target;
        let component = scene
            .entities
            .get_mut(&target.entity)
            .and_then(|entity| entity.components.get_mut(&target.component))
            .ok_or_else(missing_target)?;
        *component
            .pointer_mut(&target.pointer)
            .ok_or_else(missing_target)? = value.clone();
        let writes = BTreeMap::from([(path.clone(), Some(scene))]);
        let overlay = context.overlay(&writes)?;
        Ok(Self {
            writes,
            overlay,
            assets: Arc::default(),
        })
    }

    pub fn verify_assets(&self, project: &Project) -> Result<(), CliError> {
        for id in self.assets.lock().unwrap().iter() {
            project.verify_asset_unchanged(id)?;
        }
        Ok(())
    }

    fn hydrate(&self, project: &Project, scene: &mut engine_model::Scene) -> Result<(), CliError> {
        let mut ids = project.observe_assets(scene)?;
        let _guard = project.observation_guard()?;
        project.observe_rigs_locked(scene, &mut ids)?;
        self.assets.lock().unwrap().extend(ids);
        Ok(())
    }

    fn prepare(
        &self,
        project: &Project,
        case: &ScenarioRequest,
    ) -> Result<PreparedScenario, CliError> {
        self.prepare_documents(project, case, &self.overlay.after)
    }

    fn prepare_documents(
        &self,
        project: &Project,
        case: &ScenarioRequest,
        documents: &BTreeMap<String, Option<Vec<u8>>>,
    ) -> Result<PreparedScenario, CliError> {
        let source = match case.mode {
            ScenarioMode::Scene => {
                let mut scene = transaction::pinned_scene(documents, &case.path)?;
                self.hydrate(project, &mut scene)?;
                ScenarioSource::Scene(scene)
            }
            ScenarioMode::Session => {
                let mut world = transaction::pinned_world(documents, &case.path)?;
                for scene in world.scenes.values_mut() {
                    self.hydrate(project, scene)?;
                }
                ScenarioSource::Session(world)
            }
        };
        let bytes = documents[&case.path].as_ref().ok_or_else(missing_target)?;
        let reader = project.clone();
        let seen = self.assets.clone();
        let loader: AssetBytesLoader = Arc::new(move |id| {
            let bytes = reader.asset_bytes(id)?;
            seen.lock().unwrap().insert(id.into());
            Ok(bytes)
        });
        PreparedScenario::from_pinned_source(case.clone(), source, digest(bytes), loader)
    }

    fn replay(prepared: &PreparedScenario, target: &Target) -> Result<Value, CliError> {
        if !target.is_script() {
            return prepared.execute_compact_default();
        }
        // A declared route can extend beyond the search or enter another scene.
        // Keep the authored assertions unchanged, including the full rule budget.
        let mut error = None;
        let mut result = prepared.execute_compact_if_passing_observed(&mut |at, runtime| {
            if error.is_none() {
                error = script_error(runtime, at, Some(&target.entity));
            }
            Ok(())
        })?;
        if let Some(error) = error {
            result["passed"] = json!(false);
            result["fault"] = json!({"script_error":error});
        }
        Ok(result)
    }

    pub fn test(&self, context: &Context, regression: &ScenarioRequest) -> Result<Value, CliError> {
        let project = context.batch.project;
        let prepared = self.prepare(project, regression)?;
        let target = &context.repair.target;
        let result = Self::replay(&prepared, target)?;
        if result["passed"] != true {
            return Ok(rejected("regression", check::failure(&result)));
        }

        let mut search = context.repair.check.clone();
        if target.is_script() {
            // A proposal must not make a gameplay check pass by aborting its
            // script. Preserve all user predicates and add a VM health check.
            guard_script(&mut search.scenario)?;
        }
        let proof = explore::run_prepared(prepared.clone(), search.clone())?;
        if proof["passed"] != true {
            let mut evidence = rejected("search", proof["counterexample"]["detail"].clone());
            evidence["verdict"] = proof["verdict"].clone();
            evidence["stats"] = proof["stats"].clone();
            evidence["regression"] = proof["counterexample"]["regression"].clone();
            return Ok(evidence);
        }
        // Search follows logical inputs, while ordinary replay also proves the
        // original checkpoint, save continuation and optional pinned hashes.
        if matches!(search.search, explore::Search::Replay {}) {
            let mut original = prepared;
            original.request = context.repair.check.scenario.clone();
            let result = Self::replay(&original, target)?;
            if result["passed"] != true {
                return Ok(rejected("original", check::failure(&result)));
            }
        }
        let mut cases = vec![];
        for item in &context.batch.suite.scenarios {
            let case = self.prepare(project, &item.request)?;
            let result = Self::replay(&case, target)?;
            if result["passed"] != true {
                let mut evidence = rejected("suite", check::failure(&result));
                evidence["case"] = json!(item.path());
                return Ok(evidence);
            }
            cases.push(json!({"path":item.path(),"state_hash":result["state_hash"],
                "continuation":result["continuation"]["passed"]}));
        }
        let mut verified = json!({"passed":true, "regression_passed":true,"verdict":proof["verdict"],
            "stats":proof["stats"],"declared":cases,"suite_id":context.batch.suite.suite_id});
        if let Some(visual) = self.inspect(context)? {
            if visual["passed"] != true {
                return Ok(
                    json!({"passed":false,"stage":"visual","failure":{"reason":"visual_check_failed"},"visual":visual}),
                );
            }
            verified["visual"] = visual;
        }
        Ok(verified)
    }

    fn inspect(&self, context: &Context) -> Result<Option<Value>, CliError> {
        let batch = context.batch;
        let path = &context.repair.check.scenario.path;
        if batch.policy.plan.is_none()
            && !visual::player_facing(&context.graph.scenes[path])
            && !self.writes[path]
                .as_ref()
                .is_some_and(visual::player_facing)
        {
            return Ok(None);
        }
        let mut cases = vec![];
        let mut primary = None;
        if let Some(plan) = &batch.policy.plan {
            for case in &plan.cases {
                let tape = case.scenario(batch)?;
                let prepared = self.prepare(batch.project, &tape)?;
                let mut result = visual::run(batch.into(), plan, case, &prepared, None)?;
                let failure = match context.basis {
                    Basis::Visual(original) if original["case"] == result["case"] => Some(original),
                    _ => None,
                };
                // Reuse the failure only when all events still occur at the
                // same inputs. Keep a rejected candidate's diagnostics intact.
                if let Some(original) = failure
                    && (result["passed"] != true
                        || (0..case.checkpoints.len()).all(|i| {
                            original["checkpoints"][i]["at"] == result["checkpoints"][i]["at"]
                        }))
                {
                    primary = Some((original.clone(), result));
                    continue;
                }
                if result["passed"] == true {
                    let before =
                        self.prepare_documents(batch.project, &tape, &self.overlay.before)?;
                    let aligned = visual::original_at_candidate_inputs(
                        batch.into(),
                        plan,
                        case,
                        &before,
                        &result,
                    )?;
                    if failure.is_some() {
                        primary = Some((aligned, result));
                        continue;
                    }
                    result["comparison"] = visual::compare(batch.project, &aligned, &result)?;
                }
                cases.push(result);
            }
        }
        let (original, candidate) = match context.basis {
            Basis::Gameplay(proof) => {
                let witness = visual::Witness::new(proof)?;
                let original = if proof["visual"]["evidence_id"].is_string() {
                    proof["visual"].clone()
                } else {
                    witness.capture(batch.into(), context.case, true)?
                };
                let prepared = self.prepare(batch.project, witness.tape())?;
                (original, witness.capture(batch.into(), &prepared, false)?)
            }
            Basis::Visual(_) => {
                primary.ok_or_else(|| invalid("Visual case missing from the candidate policy"))?
            }
        };
        // Equal and changed images both need review. Only the author's
        // separate baseline policy can require particular pixel tolerances.
        let mut diff = visual::compare(batch.project, &original, &candidate)?;
        if let Basis::Visual(failure) = context.basis
            && diff["basis"] == "candidate_input_boundaries"
        {
            // The full failure remains in original_visual. Bind its actual
            // event timing to the approval as well as the aligned frame pair.
            diff["failure_evidence_id"] = failure["evidence_id"].clone();
        }
        let passed = diff["comparable"] == true
            && candidate["passed"] == true
            && cases
                .iter()
                .all(|r| r["passed"] == true && r["comparison"]["comparable"] == true);
        let mut report = json!({"passed":passed,"original":original,"candidate":candidate,
            "comparison":diff,"cases":cases,"policy_id":batch.policy.id});
        report["evidence_id"] = json!(visual::save_review(batch.project, &report)?);
        Ok(Some(report))
    }
}

fn rejected(stage: &str, failure: Value) -> Value {
    json!({"passed":false,"stage":stage,"failure":failure})
}

fn guard_script(case: &mut ScenarioRequest) -> Result<(), CliError> {
    if case.ticks == 0 {
        return Ok(());
    }
    let mut rule: crate::scenario::Invariant = serde_json::from_value(json!({
        "name":"repair_script_health","from":1,
        "check":{"path":"/resources/engine.script_state@1/last_errors","op":"eq","value":[]}
    }))
    .map_err(crate::serialization_error)?;
    if case.invariants.iter().any(|existing| {
        existing.when.is_none()
            && existing.from <= 1
            && json!(&existing.check) == json!(&rule.check)
    }) {
        return Ok(());
    }
    while case
        .invariants
        .iter()
        .any(|existing| existing.name == rule.name)
    {
        rule.name.push('_');
    }
    case.invariants.push(rule);
    crate::scenario::validate_request(case)
}
