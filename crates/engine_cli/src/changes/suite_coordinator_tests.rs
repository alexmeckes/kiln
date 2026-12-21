//! The coordinator cannot replace project regressions with caller-selected
//! checks, refresh their observations, or reread live tests during evaluation.
use super::*;
use crate::{query::ProjectObservation, transaction::DocumentGuard};
use std::fs;

const SCENE: &str = "main.scene.json";

fn fixture(ticks: &[u32]) -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    fs::create_dir(project.root().join("tests")).unwrap();
    let paths = ticks
        .iter()
        .enumerate()
        .map(|(index, ticks)| {
            let path = format!("tests/{index}.scenario.json");
            fs::write(
                project.root().join(&path),
                serde_json::to_vec(&case("fixture", *ticks).scenario).unwrap(),
            )
            .unwrap();
            path
        })
        .collect();
    let manifest = crate::toolchain::Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: "Suite coordinator".into(),
        entry_scene: SCENE.into(),
        game_crate: "game".into(),
        engine_path: "../..".into(),
        engine_git: None,
        tests: paths,
        build: Default::default(),
    };
    fs::write(
        project.root().join("engine.toml"),
        toml::to_string(&manifest).unwrap(),
    )
    .unwrap();
    (directory, project)
}

fn case(name: &str, ticks: u32) -> EvaluationCase {
    serde_json::from_value(json!({
        "name":name,"scenario":{"path":SCENE,"ticks":ticks,
        "assertions":[{"path":"/tick","op":"eq","value":ticks}]},
    }))
    .unwrap()
}

fn selection(pin: &suite::SuitePin) -> SuiteSelection {
    SuiteSelection {
        suite_id: pin.suite_id.clone(),
        timeout_ms: 5000,
    }
}

fn observation() -> ProjectObservation {
    ProjectObservation {
        project_id: "1".repeat(64),
        inventory_hash: "2".repeat(64),
        validation_catalog: "3".repeat(64),
        runtime_catalog: "4".repeat(64),
    }
}

#[test]
fn manifest_preparation_requires_the_observed_suite_including_empty_declarations() {
    for ticks in [vec![2], vec![]] {
        let (_directory, project) = fixture(&ticks);
        assert_eq!(
            prepare_suite(&project, None).unwrap_err().code,
            "change_suite_required"
        );
        let pin = suite::observe(project.root()).unwrap();
        let observed = selection(&pin);
        assert_eq!(
            prepare_suite(&project, Some(&observed)).unwrap().suite_id,
            pin.suite_id
        );
        let mismatched = SuiteSelection {
            suite_id: "0".repeat(64),
            ..observed
        };
        assert_eq!(
            prepare_suite(&project, Some(&mismatched)).unwrap_err().code,
            "change_suite_conflict"
        );
    }
}

#[test]
fn publication_rejects_test_edits_and_deletions_without_relying_on_build_status() {
    let (_directory, project) = fixture(&[2]);
    let pin = suite::observe(project.root()).unwrap();
    let selected = selection(&pin);
    fs::create_dir_all(project.root().join(".engine")).unwrap();
    let build_path = project.root().join(".engine/build-status.json");
    let build_bytes = br#"{"status":"ready","stale":false,"build_id":"unchanged"}"#;
    fs::write(&build_path, build_bytes).unwrap();
    verify_suite(&project, Some(&pin)).unwrap();
    let test_path = project.root().join("tests/0.scenario.json");
    fs::write(
        &test_path,
        serde_json::to_vec(&case("replacement", 3).scenario).unwrap(),
    )
    .unwrap();
    assert_eq!(
        verify_suite(&project, Some(&pin)).unwrap_err().code,
        "change_suite_conflict"
    );
    assert_eq!(
        prepare_suite(&project, Some(&selected)).unwrap_err().code,
        "change_suite_conflict"
    );
    fs::remove_file(&test_path).unwrap();
    assert_eq!(
        verify_suite(&project, Some(&pin)).unwrap_err().code,
        "change_suite_conflict"
    );
    assert_eq!(fs::read(build_path).unwrap(), build_bytes);
}

#[test]
fn all_declared_cases_precede_additions_and_share_the_same_hard_bounds() {
    let (_directory, project) = fixture(&[2, 3]);
    let pin = suite::observe(project.root()).unwrap();
    let mut selected = selection(&pin);
    selected.timeout_ms = 300_000;
    let additional = case("preview", 4);
    let combined = combined_cases(&pin, Some(&selected), &[additional]).unwrap();
    assert_eq!(
        combined
            .iter()
            .map(|case| case.name.as_str())
            .collect::<Vec<_>>(),
        ["project/1", "project/2", "preview"]
    );
    assert_eq!(
        combined
            .iter()
            .map(|case| case.scenario.ticks)
            .collect::<Vec<_>>(),
        [2, 3, 4]
    );
    assert_eq!(combined[0].timeout_ms, 300_000);
    assert_eq!(combined[2].timeout_ms, 5000);
    assert_eq!(
        combined_cases(&pin, Some(&selected), &[case("project/1", 2)])
            .unwrap_err()
            .code,
        "change_case_name"
    );
    let too_many = (0..7)
        .map(|index| case(&format!("extra/{index}"), 0))
        .collect::<Vec<_>>();
    assert_eq!(
        combined_cases(&pin, Some(&selected), &too_many)
            .unwrap_err()
            .code,
        "change_case_limit"
    );
    assert_eq!(
        combined_cases(&pin, Some(&selected), &too_many[..6])
            .unwrap()
            .len(),
        8
    );
    assert_eq!(
        combined_cases(
            &pin,
            Some(&selected),
            &[case("long/1", 10_000), case("long/2", 10_000)]
        )
        .unwrap_err()
        .code,
        "change_tick_limit"
    );
}

#[test]
fn mandatory_case_scenes_cannot_escape_the_original_read_set() {
    let (_directory, project) = fixture(&[2]);
    let pin = suite::observe(project.root()).unwrap();
    let cases = combined_cases(&pin, Some(&selection(&pin)), &[]).unwrap();
    let failure = require_case_guards(&cases, &BTreeMap::new()).unwrap_err();
    assert_eq!(failure.code, "invalid_change");
    assert_eq!(failure.details["case"], "project/1");
    assert_eq!(failure.details["path"], SCENE);
    let guards = BTreeMap::from([(
        SCENE.into(),
        DocumentGuard {
            document_id: "10000000-0000-4000-8000-000000000001".into(),
            revision: Some("1".repeat(64)),
        },
    )]);
    require_case_guards(&cases, &guards).unwrap();
}

#[test]
fn retained_candidate_cases_use_pinned_inputs_after_the_live_suite_changes() {
    let (_directory, project) = fixture(&[2]);
    let pin = suite::observe(project.root()).unwrap();
    let observed = observation();
    let candidate = Candidate {
        version: 2,
        project_id: project_id(&project),
        build: BuildPin {
            build_id: "5".repeat(64),
            executable: "unused-worker".into(),
            executable_hash: "6".repeat(64),
            web_root: None,
        },
        request: ChangeRequest::Prepare {
            request_id: "pin-regressions".into(),
            validation_catalog: observed.validation_catalog.clone(),
            observation: observed,
            read_set: BTreeMap::new(),
            writes: BTreeMap::new(),
            world_roots: Vec::new(),
            cases: vec![case("preview", 4)],
            suite: Some(selection(&pin)),
        },
        overlay: PreparedChangeOverlay {
            before: BTreeMap::new(),
            after: BTreeMap::new(),
            validated_worlds: json!([]),
        },
        regression_suite: Some(pin),
        prefab_rebase: None,
    };
    let retained: Candidate =
        serde_json::from_slice(&serde_json::to_vec(&candidate).unwrap()).unwrap();
    fs::write(
        project.root().join("tests/0.scenario.json"),
        serde_json::to_vec(&case("replacement", 27).scenario).unwrap(),
    )
    .unwrap();
    let effective = candidate_cases(&retained).unwrap();
    assert_eq!(effective.len(), 2);
    assert_eq!(effective[0].scenario.ticks, 2);
    assert_eq!(effective[0].scenario.assertions[0].value, Some(json!(2)));
    assert_eq!(effective[1].scenario.ticks, 4);
    assert_eq!(
        verify_suite(&project, retained.regression_suite.as_ref())
            .unwrap_err()
            .code,
        "change_suite_conflict"
    );
}

#[test]
fn manual_legacy_cases_remain_available_without_weakening_manifest_policy() {
    let (_directory, project) = fixture(&[]);
    let manifest_pin = suite::observe(project.root()).unwrap();
    assert_eq!(
        verify_suite(&project, None).unwrap_err().code,
        "change_suite_required"
    );
    fs::remove_file(project.root().join("engine.toml")).unwrap();
    let legacy = prepare_suite(&project, None).unwrap();
    assert!(!legacy.is_manifest());
    assert_eq!(
        combined_cases(&legacy, None, &[]).unwrap_err().code,
        "change_case_limit"
    );
    assert_eq!(
        combined_cases(&legacy, None, &[case("manual", 2)])
            .unwrap()
            .len(),
        1
    );
    verify_suite(&project, None).unwrap();
    assert_eq!(
        verify_suite(&project, Some(&manifest_pin))
            .unwrap_err()
            .code,
        "change_suite_conflict"
    );
}

#[test]
fn old_normalized_prepare_payloads_keep_their_exact_request_digest() {
    // This is the normalized version-1 wire shape, including every default
    // that the old request serializer emitted. New optional suite metadata must
    // not alter the digest used to recover already-recorded request receipts.
    let original = json!({
        "operation":"prepare","request_id":"old-request",
        "observation":observation(),"validation_catalog":"3".repeat(64),
        "read_set":{(SCENE):{"document_id":"10000000-0000-4000-8000-000000000001","revision":"7".repeat(64)}},
        "writes":{(SCENE):null},"world_roots":[],
        "cases":[{"name":"original","scenario":{"path":SCENE,"mode":"scene","ticks":0,
            "seed":1,"actions":[],"assertions":[{"path":"/tick","op":"eq","value":0}]},
            "invariants":[],"timeout_ms":5000}],
    });
    let request = ChangeRequest::from_json(&serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), original);
    assert_eq!(
        engine_core::canonical_hash(&request).unwrap(),
        engine_core::canonical_hash(&original).unwrap()
    );
}
