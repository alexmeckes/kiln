//! Durable controls fence delayed runners; recovery reuses committed evidence
//! without invoking a worker for a side whose outcome is already known or lost.
use super::*;
use crate::{
    changes::{BuildPin, EvaluationCase, evaluation::RunEvidence, suite},
    debug::{types::WorkerRequest, worker},
    query::ProjectObservation,
    transaction::PreparedChangeOverlay,
};
use std::{fs, time::Instant};

const SCENE: &str = "main.scene.json";

struct Fixture {
    _directory: tempfile::TempDir,
    project: Project,
    candidate_id: String,
    job_id: String,
    scene: Value,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene(SCENE, "empty").unwrap();
        let source = fs::read(project.root().join(SCENE)).unwrap();
        let scene = serde_json::from_slice(&source).unwrap();
        let case: EvaluationCase = serde_json::from_value(json!({
            "name":"startup","scenario":{"path":SCENE,"ticks":0,
                "assertions":[{"path":"/tick","op":"eq","value":0}]},
        }))
        .unwrap();
        let candidate = Candidate {
            version: 3,
            project_id: super::super::project_id(&project),
            build: BuildPin {
                build_id: "1".repeat(64),
                // A recovered completed side must never attempt to execute it.
                executable: project.root().join("must-not-execute-missing-worker"),
                executable_hash: "2".repeat(64),
                web_root: None,
            },
            request: ChangeRequest::Prepare {
                request_id: "fixture-prepare".into(),
                observation: ProjectObservation {
                    project_id: "3".repeat(64),
                    inventory_hash: "4".repeat(64),
                    validation_catalog: "5".repeat(64),
                    runtime_catalog: "6".repeat(64),
                },
                validation_catalog: "5".repeat(64),
                read_set: Default::default(),
                writes: Default::default(),
                world_roots: Vec::new(),
                cases: vec![case],
                suite: None,
            },
            overlay: PreparedChangeOverlay {
                before: [(SCENE.into(), Some(source.clone()))].into(),
                after: [(SCENE.into(), Some(source))].into(),
                validated_worlds: json!([]),
            },
            regression_suite: Some(suite::observe(project.root()).unwrap()),
            prefab_rebase: None,
        };
        let records = Records::open(project.root()).unwrap();
        let candidate_id = records.save("plans", &candidate).unwrap();
        let job_id = digest(b"fixture-job");
        let mut job = empty_job(&project, &candidate_id, &job_id);
        let request = ChangeRequest::JobStart {
            candidate_id: candidate_id.clone(),
            request_id: "fixture-start".into(),
        };
        accept(
            &mut job,
            "fixture-start",
            &engine_core::canonical_hash(&request).unwrap(),
        );
        storage::create_lease(&records, &job_id).unwrap();
        storage::save(&records, &job, true).unwrap();
        drop(records);
        Self {
            _directory: directory,
            project,
            candidate_id,
            job_id,
            scene,
        }
    }

    fn change(&self, request: ChangeRequest) -> Result<Value, CliError> {
        self.project.change(request)
    }

    fn status(&self) -> Value {
        self.change(ChangeRequest::JobStatus {
            job_id: self.job_id.clone(),
        })
        .unwrap()
    }

    fn update(&self, edit: impl FnOnce(&Records, &mut Job)) {
        let records = Records::open(self.project.root()).unwrap();
        let mut job = storage::load(&records, &self.job_id).unwrap();
        edit(&records, &mut job);
        storage::save(&records, &job, false).unwrap();
    }

    fn successful_run(&self) -> RunEvidence {
        let request: WorkerRequest = serde_json::from_value(json!({
            "pin_world":null,"mode":"scene","world":null,"session_save":null,
            "scene":self.scene,"seed":1,"checkpoint":null,"actions":[],"ticks":0,
            "assertions":[],"watch":[],"replay_hashes":null,"baseline_hash":null,
        }))
        .unwrap();
        let serialized = serde_json::to_vec(&request).unwrap();
        let output = worker::run(request).unwrap();
        assert!(output.failure.is_none());
        assert_eq!(output.advanced, 0);
        RunEvidence {
            passed: true,
            wall_time_ms: 1,
            request: Some(serde_json::from_slice(&serialized).unwrap()),
            result: Some(output),
            failure: None,
            endpoint_assertions: vec![json!({"path":"/tick","passed":true})],
        }
    }

    fn retain(&self, records: &Records, job: &mut Job, index: usize) {
        let run = self.successful_run();
        let artifact = json!({"candidate_id":self.candidate_id,"index":index,"run":run});
        let id = records.save("runs", &artifact).unwrap();
        job.retained_bytes += serde_json::to_vec(&artifact).unwrap().len() as u64;
        job.runs[index] = Some(CompletedRun {
            artifact_id: id,
            passed: true,
            advanced_ticks: 0,
            interrupted: false,
        });
    }
}

fn empty_job(project: &Project, candidate_id: &str, job_id: &str) -> Job {
    Job {
        version: 1,
        job_id: job_id.into(),
        project_id: super::super::project_id(project),
        candidate_id: candidate_id.into(),
        generation: 1,
        state: State::Queued,
        cases: vec![Case {
            name: "startup".into(),
            ticks: 0,
        }],
        runs: vec![None, None],
        active: None,
        retained_bytes: 0,
        evaluation_id: None,
        result: None,
        failure: None,
        controls: Vec::new(),
    }
}

fn active(index: usize) -> ActiveRun {
    ActiveRun {
        index,
        started_ms: now_ms(),
        process_id: None,
        worker_elapsed_ms: 0,
    }
}

#[test]
fn control_receipts_survive_later_generations_and_reject_payload_reuse() {
    let fixture = Fixture::new();
    let request = || ChangeRequest::JobCancel {
        job_id: fixture.job_id.clone(),
        generation: 1,
        request_id: "cancel-once".into(),
    };
    let receipt = fixture.change(request()).unwrap();
    assert_eq!(receipt["generation"], 2);
    assert_eq!(receipt["status"], "cancelled");
    fixture.update(|_, job| {
        job.generation = 3;
        job.state = State::Queued;
        accept(job, "later-resume", &"a".repeat(64));
    });
    assert_eq!(fixture.change(request()).unwrap(), receipt);
    assert_eq!(fixture.status()["generation"], 3);
    assert_eq!(fixture.status()["status"], "queued");
    let reused = ChangeRequest::JobCancel {
        job_id: fixture.job_id.clone(),
        generation: 3,
        request_id: "cancel-once".into(),
    };
    assert_eq!(
        fixture.change(reused).unwrap_err().code,
        "request_id_conflict"
    );
    let stale = ChangeRequest::JobCancel {
        job_id: fixture.job_id.clone(),
        generation: 1,
        request_id: "stale-cancel".into(),
    };
    assert_eq!(
        fixture.change(stale).unwrap_err().code,
        "change_job_conflict"
    );
    assert_eq!(fixture.status()["generation"], 3);
}

#[test]
fn status_and_cancel_do_not_wait_for_the_lifetime_lease() {
    let fixture = Fixture::new();
    fixture.update(|_, job| {
        job.state = State::Running;
        job.active = Some(active(0));
    });
    let records = Records::open(fixture.project.root()).unwrap();
    let lease = storage::try_lease(&records, &fixture.job_id)
        .unwrap()
        .unwrap();
    drop(records);
    let started = Instant::now();
    let status = fixture.status();
    assert_eq!(status["runner_active"], true);
    assert_eq!(status["status"], "running");
    let receipt = fixture
        .change(ChangeRequest::JobCancel {
            job_id: fixture.job_id.clone(),
            generation: 1,
            request_id: "cancel-active".into(),
        })
        .unwrap();
    assert_eq!(receipt["status"], "cancelling");
    let resume = ChangeRequest::JobResume {
        job_id: fixture.job_id.clone(),
        generation: 2,
        request_id: "resume-too-early".into(),
    };
    assert_eq!(
        fixture.change(resume).unwrap_err().code,
        "change_job_conflict"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    drop(lease);
    assert_eq!(fixture.status()["status"], "interrupted");
}

#[test]
fn delayed_runner_is_fenced_before_loading_the_candidate_or_running_callbacks() {
    let fixture = Fixture::new();
    fixture.update(|_, job| {
        job.generation = 2;
        accept(job, "resume-generation-2", &"b".repeat(64));
    });
    // Missing candidate data would fail admission if the obsolete child were
    // permitted to proceed past its generation fence.
    let records = Records::open(fixture.project.root()).unwrap();
    fs::remove_file(records.path("plans", &fixture.candidate_id)).unwrap();
    drop(records);
    let result = run_job_worker(fixture.project.root(), &fixture.job_id, 1).unwrap();
    assert_eq!(result["status"], "superseded");
    assert_eq!(fixture.status()["generation"], 2);
    assert_eq!(fixture.status()["progress"]["completed_runs"], 0);
}

#[test]
fn a_duplicate_runner_cannot_enter_while_an_owner_holds_the_lease() {
    let fixture = Fixture::new();
    let records = Records::open(fixture.project.root()).unwrap();
    let lease = storage::try_lease(&records, &fixture.job_id)
        .unwrap()
        .unwrap();
    fs::remove_file(records.path("plans", &fixture.candidate_id)).unwrap();
    drop(records);
    let result = run_job_worker(fixture.project.root(), &fixture.job_id, 1).unwrap();
    assert_eq!(result["status"], "superseded");
    drop(lease);
}

#[test]
fn recovery_finalizes_committed_sides_without_executing_the_missing_worker() {
    let fixture = Fixture::new();
    fixture.update(|records, job| {
        fixture.retain(records, job, 0);
        fixture.retain(records, job, 1);
    });
    let result = run_job_worker(fixture.project.root(), &fixture.job_id, 1).unwrap();
    assert_eq!(result["status"], "completed");
    assert_eq!(result["result"]["passed"], true);
    assert_eq!(result["result"]["interrupted"], false);
    assert_eq!(result["progress"]["completed_runs"], 2);
    assert_eq!(fixture.status()["evaluation_id"], result["evaluation_id"]);
    let records = Records::open(fixture.project.root()).unwrap();
    let evaluation: Evaluation = records
        .load("evaluations", result["evaluation_id"].as_str().unwrap())
        .unwrap();
    assert!(evaluation.evidence.candidate_passed());
}

#[test]
fn lost_candidate_admission_becomes_failure_and_is_never_reexecuted() {
    let fixture = Fixture::new();
    fixture.update(|records, job| {
        fixture.retain(records, job, 0);
        job.active = Some(active(1));
    });
    let result = run_job_worker(fixture.project.root(), &fixture.job_id, 1).unwrap();
    assert_eq!(result["status"], "completed");
    assert_eq!(result["result"]["passed"], false);
    assert_eq!(result["result"]["interrupted"], true);
    assert_eq!(result["progress"]["interrupted_runs"], 1);
    let records = Records::open(fixture.project.root()).unwrap();
    let job = storage::load(&records, &fixture.job_id).unwrap();
    let artifact: Value = records
        .load("runs", &job.runs[1].as_ref().unwrap().artifact_id)
        .unwrap();
    assert_eq!(artifact["run"]["failure"]["kind"], "change_interrupted");
    assert_eq!(artifact["run"]["failure"]["execution_outcome"], "unknown");
    assert!(artifact["run"]["request"].is_null());
}

#[test]
fn lost_baseline_is_disclosed_without_relabeling_a_passing_candidate() {
    let fixture = Fixture::new();
    fixture.update(|records, job| {
        fixture.retain(records, job, 1);
        job.active = Some(active(0));
    });
    let result = run_job_worker(fixture.project.root(), &fixture.job_id, 1).unwrap();
    assert_eq!(result["result"]["passed"], true);
    assert_eq!(result["result"]["interrupted"], true);
    assert_eq!(result["result"]["cases"][0]["baseline"]["passed"], false);
    assert_eq!(result["result"]["cases"][0]["candidate"]["passed"], true);
}

#[test]
fn swapped_or_missing_side_evidence_cannot_produce_an_evaluation() {
    for remove in [false, true] {
        let fixture = Fixture::new();
        fixture.update(|records, job| {
            fixture.retain(records, job, 0);
            fixture.retain(records, job, 1);
            if remove {
                fs::remove_file(records.path("runs", &job.runs[1].as_ref().unwrap().artifact_id))
                    .unwrap();
            } else {
                // Same candidate, wrong side: an authentic blob must still be
                // authenticated against the particular slot being finalized.
                job.runs[1].as_mut().unwrap().artifact_id =
                    job.runs[0].as_ref().unwrap().artifact_id.clone();
            }
        });
        assert!(run_job_worker(fixture.project.root(), &fixture.job_id, 1).is_err());
        let status = fixture.status();
        assert_eq!(status["status"], "failed");
        assert!(status["evaluation_id"].is_null());
    }
}

#[test]
fn corrupt_job_shape_and_oversized_journals_fail_without_replacing_valid_state() {
    let fixture = Fixture::new();
    let records = Records::open(fixture.project.root()).unwrap();
    let path = records.path("jobs", &fixture.job_id);
    let original = fs::read(&path).unwrap();
    fs::write(&path, b"{}").unwrap();
    assert_eq!(
        storage::load(&records, &fixture.job_id).err().unwrap().code,
        "change_job_corrupt"
    );
    fs::write(&path, &original).unwrap();
    let mut job = storage::load(&records, &fixture.job_id).unwrap();
    job.runs.pop();
    storage::save(&records, &job, false).unwrap();
    assert_eq!(
        storage::load(&records, &fixture.job_id).err().unwrap().code,
        "change_job_corrupt"
    );
    fs::write(&path, &original).unwrap();
    let mut job = storage::load(&records, &fixture.job_id).unwrap();
    job.failure = Some(json!({"oversized":"x".repeat(256 * 1024)}));
    assert_eq!(
        storage::save(&records, &job, false).unwrap_err().code,
        "change_job_limit"
    );
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn job_artifacts_count_toward_the_shared_store_budget() {
    let fixture = Fixture::new();
    let records = Records::open(fixture.project.root()).unwrap();
    let journal = records.path("jobs", &fixture.job_id);
    let original = fs::read(&journal).unwrap();
    let overflow = records.path("runs", &digest(b"storage-budget-witness"));
    fs::File::create(&overflow)
        .unwrap()
        .set_len(1024 * 1024 * 1024)
        .unwrap();
    let job = storage::load(&records, &fixture.job_id).unwrap();
    assert_eq!(
        storage::save(&records, &job, false).unwrap_err().code,
        "change_storage_limit"
    );
    assert_eq!(fs::read(journal).unwrap(), original);
    fs::remove_file(overflow).unwrap();
}

#[test]
fn queued_jobs_reserve_capacity_and_cancelled_jobs_release_it() {
    let fixture = Fixture::new();
    let records = Records::open(fixture.project.root()).unwrap();
    let second_id = digest(b"second-job");
    let mut second = empty_job(&fixture.project, &fixture.candidate_id, &second_id);
    accept(&mut second, "second-start", &"f".repeat(64));
    storage::create_lease(&records, &second_id).unwrap();
    storage::save(&records, &second, true).unwrap();
    assert_eq!(
        require_capacity(&records, None).unwrap_err().code,
        "change_job_limit"
    );
    require_capacity(&records, Some(&fixture.job_id)).unwrap();
    second.state = State::Cancelled;
    storage::save(&records, &second, false).unwrap();
    require_capacity(&records, None).unwrap();
}

#[test]
fn progress_observation_never_waits_behind_the_record_lock() {
    let fixture = Fixture::new();
    let owner = Records::open(fixture.project.root()).unwrap();
    let started = Instant::now();
    assert!(Records::try_open(fixture.project.root()).unwrap().is_none());
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    drop(owner);
    assert!(Records::try_open(fixture.project.root()).unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn worker_deadline_remains_effective_while_progress_storage_is_contended() {
    use crate::debug::process::{WorkerControl, invoke_controlled};
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let executable = fixture.project.root().join("hanging-worker");
    let program = b"#!/bin/sh\nwhile :; do :; done\n";
    fs::write(&executable, program).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let request: WorkerRequest = serde_json::from_value(json!({
        "pin_world":null,"mode":"scene","world":null,"session_save":null,
        "scene":{},"seed":1,"checkpoint":null,"actions":[],"ticks":0,
        "assertions":[],"watch":[],"replay_hashes":null,"baseline_hash":null,
    }))
    .unwrap();
    let owner = Records::open(fixture.project.root()).unwrap();
    let started = Instant::now();
    let mut observed_elapsed = 0;
    let result = invoke_controlled(
        &executable,
        &digest(program),
        &request,
        250,
        5000,
        &mut |progress| {
            assert!(Records::try_open(fixture.project.root())?.is_none());
            observed_elapsed = observed_elapsed.max(progress.elapsed_ms);
            Ok(WorkerControl::Continue)
        },
    );
    assert_eq!(result.unwrap_err().code, "debug_timeout");
    assert!(observed_elapsed >= 100);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    drop(owner);
    assert!(Records::try_open(fixture.project.root()).unwrap().is_some());
}
