//! Operation-local reuse of validated source models, never runtime state.
use super::{PreparedScenario, ScenarioMode, ScenarioRequest, validate_request};
use crate::{CliError, project::Project, store::SceneStore};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

impl PreparedScenario {
    /// All cases retain their own seed, tape, assertions and restore request.
    /// Reuse is scoped to this admission and keyed by mode plus authored path;
    /// aliases may do extra work but cannot borrow a different source's guards.
    pub(crate) fn observe_batch(
        project: &Project,
        requests: impl IntoIterator<Item = ScenarioRequest>,
    ) -> Result<Vec<Self>, CliError> {
        let _guard = project.observation_guard()?;
        let mut sources = BTreeMap::<(ScenarioMode, String), usize>::new();
        let mut prepared: Vec<Self> = Vec::new();
        for request in requests {
            validate_request(&request)?;
            let key = (request.mode, request.path.clone());
            let scenario = if let Some(index) = sources.get(&key) {
                let original = &prepared[*index];
                Self {
                    project: original.project.clone(),
                    request,
                    source: original.source.clone(),
                    metadata: original.metadata.clone(),
                    validation: engine_core::ValidationPolicy::Full,
                }
            } else {
                let original = Self::observe_validated_locked(project, request)?;
                sources.insert(key, prepared.len());
                original
            };
            prepared.push(scenario);
        }
        Ok(prepared)
    }

    /// Reread each distinct original observation at every boundary. A scene's
    /// exact bytes already passed validation; unchanged bytes need no new
    /// factory/catalog work. Sessions deliberately retain full graph and asset
    /// validation, since their admission also observes external asset payloads.
    pub(crate) fn verify_batch_sources(
        project: &Project,
        prepared: &[Self],
    ) -> Result<(), CliError> {
        let _guard = project.observation_guard()?;
        let mut seen_sources = BTreeSet::<usize>::new();
        let mut checked = BTreeSet::new();
        for original in prepared {
            // Fast-path: cases that share the exact same Arc<ScenarioSource>
            // from observe_batch also share identical (mode, path, metadata).
            // Independently prepared observations have distinct Arc pointers and
            // still flow through (mode, path, identity) deduplication.
            if !seen_sources.insert(std::sync::Arc::as_ptr(&original.source) as usize) {
                continue;
            }
            // Include the identity: independently prepared, conflicting versions
            // of one path must never hide each other behind deduplication.
            let key = (
                original.request.mode,
                &original.request.path,
                original.identity().to_string(),
            );
            if !checked.insert(key) {
                continue;
            }
            let current = match original.request.mode {
                ScenarioMode::Scene => (|| {
                    let path = project.scene_path(&original.request.path)?;
                    let store = SceneStore::open_for_observation(&path)?;
                    Ok(json!({"document_revision":store.read_revision()?}))
                })(),
                ScenarioMode::Session => Self::observe(project, original.request.clone())
                    .map(|current| current.metadata),
            }.map_err(|cause: CliError| CliError::new(
                "test_source_conflict", "Scenario sources no longer match the original preparation",
                json!({"path":original.request.path,"expected":original.identity(),"cause":cause}),
            ))?;
            let matches = match original.request.mode {
                ScenarioMode::Scene => {
                    current["document_revision"] == original.metadata["document_revision"]
                }
                ScenarioMode::Session => &current == original.identity(),
            };
            if !matches {
                return Err(CliError::new(
                    "test_source_conflict",
                    "Scenario sources changed; rerun the complete test suite",
                    json!({"path":original.request.path,"expected":original.identity(),"actual":current}),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Arc};

    fn scene(id: &str) -> serde_json::Value {
        json!({"schema_version":1,"id":id,"label":"Original","entities":{}})
    }

    fn request(path: &str) -> ScenarioRequest {
        serde_json::from_value(json!({"path":path,"ticks":2,"seed":3,"checkpoint_at":1,
            "assertions":[{"path":"/tick","op":"eq","value":2}]}))
        .unwrap()
    }

    #[test]
    fn reuse_keeps_case_inputs_and_runtimes_independent_and_expires_after_admission() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.scene.json");
        let mut value = scene(&uuid::Uuid::new_v4().to_string());
        fs::write(&path, value.to_string()).unwrap();
        let project = Project::open(directory.path()).unwrap();
        let first = request("main.scene.json");
        let mut second = first.clone();
        second.seed = 71;
        second.ticks = 3;
        second.assertions[0].value = Some(json!(3));
        second.checkpoint_at = Some(2);
        let batch =
            PreparedScenario::observe_batch(&project, [first.clone(), second, first.clone()])
                .unwrap();
        assert!(Arc::ptr_eq(&batch[0].source, &batch[1].source));
        assert_eq!(batch[1].request.seed, 71);
        let result = batch[0].execute_selected().unwrap();
        let second_result = batch[1].execute_selected().unwrap();
        assert_eq!(result["passed"], true);
        assert_eq!(second_result["passed"], true);
        assert_eq!(second_result["continuation"]["passed"], true);
        assert_eq!(result, batch[2].execute_selected().unwrap());
        PreparedScenario::verify_batch_sources(&project, &batch).unwrap();
        let mut invalid = first.clone();
        invalid.checkpoint_at = Some(9);
        assert_eq!(
            PreparedScenario::observe_batch(&project, [first.clone(), invalid])
                .err()
                .unwrap()
                .code,
            "checkpoint_boundary"
        );
        value["label"] = json!("Next admission");
        fs::write(&path, value.to_string()).unwrap();
        assert_eq!(
            PreparedScenario::verify_batch_sources(&project, &batch)
                .unwrap_err()
                .code,
            "test_source_conflict"
        );
        let new_batch = PreparedScenario::observe_batch(&project, [first]).unwrap();
        assert_ne!(batch[0].identity(), new_batch[0].identity());
        assert!(!Arc::ptr_eq(&batch[0].source, &new_batch[0].source));
        // Deduplication cannot hide independently observed versions of one path.
        assert!(
            PreparedScenario::verify_batch_sources(
                &project,
                &[new_batch[0].clone(), batch[0].clone()]
            )
            .is_err()
        );
    }

    #[test]
    fn mixed_sources_reject_changed_malformed_missing_and_pending_documents() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        for path in ["first.scene.json", "second.scene.json"] {
            fs::write(
                directory.path().join(path),
                scene(&uuid::Uuid::new_v4().to_string()).to_string(),
            )
            .unwrap();
        }
        let batch = PreparedScenario::observe_batch(
            &project,
            [
                request("first.scene.json"),
                request("second.scene.json"),
                request("first.scene.json"),
            ],
        )
        .unwrap();
        assert!(!Arc::ptr_eq(&batch[0].source, &batch[1].source));
        assert!(Arc::ptr_eq(&batch[0].source, &batch[2].source));
        let path = directory.path().join("second.scene.json");
        let bytes = fs::read(&path).unwrap();
        for changed in [b"{bad".to_vec(), [bytes.clone(), b" ".to_vec()].concat()] {
            fs::write(&path, changed).unwrap();
            assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
        }
        fs::remove_file(&path).unwrap();
        assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
        fs::write(&path, &bytes).unwrap();
        PreparedScenario::verify_batch_sources(&project, &batch).unwrap();
        let canonical = path.canonicalize().unwrap();
        let pending = directory
            .path()
            .join(".engine/scenes")
            .join(crate::store::digest(canonical.to_str().unwrap().as_bytes()))
            .join("pending.json");
        fs::write(pending, b"{}").unwrap();
        let error = PreparedScenario::verify_batch_sources(&project, &batch).unwrap_err();
        assert_eq!(error.details["cause"]["code"], "pending_recovery");
    }

    #[cfg(unix)]
    #[test]
    fn unchanged_bytes_cannot_bypass_symlink_confinement() {
        let directory = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.scene.json");
        let bytes = scene(&uuid::Uuid::new_v4().to_string()).to_string();
        fs::write(&path, &bytes).unwrap();
        let project = Project::open(directory.path()).unwrap();
        let batch =
            PreparedScenario::observe_batch(&project, [request("main.scene.json")]).unwrap();
        let target = external.path().join("same.scene.json");
        fs::write(&target, &bytes).unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
        assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
    }

    #[test]
    fn shared_session_preparation_still_rechecks_unvisited_members() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let root_id = uuid::Uuid::new_v4().to_string();
        let member_id = uuid::Uuid::new_v4().to_string();
        let mut root = scene(&root_id);
        root["entities"][uuid::Uuid::new_v4().to_string()] = json!({"label":"World","parent":null,"components":{
            engine_features::WORLD:{"entry_scene":root_id,"scenes":{
                root_id.clone():{"path":"root.scene.json"},member_id.clone():{"path":"member.scene.json"}},
                "transitions":{uuid::Uuid::new_v4().to_string():{"label":"Go","from":root_id,"to":member_id}}}
        }});
        fs::write(directory.path().join("root.scene.json"), root.to_string()).unwrap();
        let path = directory.path().join("member.scene.json");
        let mut member = scene(&member_id);
        fs::write(&path, member.to_string()).unwrap();
        let mut case = request("root.scene.json");
        case.mode = ScenarioMode::Session;
        let batch = PreparedScenario::observe_batch(&project, [case.clone(), case]).unwrap();
        assert!(Arc::ptr_eq(&batch[0].source, &batch[1].source));
        PreparedScenario::verify_batch_sources(&project, &batch).unwrap();
        member["label"] = json!("Changed unvisited scene");
        fs::write(&path, member.to_string()).unwrap();
        assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
        fs::remove_file(path).unwrap();
        assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
    }
}
