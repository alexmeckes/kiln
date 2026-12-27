//! Backwards-compatible re-export facade over [`engine_cli_sim::scenario`] plus
//! the [`ScenarioProjectHost`] implementation for [`crate::project::Project`].

pub use engine_cli_sim::scenario::*;

use crate::{CliError, project::Project, store::SceneStore};
use serde_json::{Value, json};
use std::sync::Arc;

impl ScenarioProjectHost for Project {
    fn asset_loader(&self) -> AssetBytesLoader {
        let project = self.clone();
        Arc::new(move |id: &str| project.asset_bytes(id))
    }

    fn observation_guard_box(&self) -> Result<Box<dyn std::any::Any>, CliError> {
        Ok(Box::new(self.observation_guard()?))
    }

    fn authored_guard_box(&self) -> Result<Box<dyn std::any::Any>, CliError> {
        Ok(Box::new(self.authored_guard()?))
    }

    fn load_scenario_source_locked(
        &self,
        request: &ScenarioRequest,
        observation_only: bool,
    ) -> Result<(ScenarioSource, Value), CliError> {
        match request.mode {
            ScenarioMode::Scene => {
                let path = self.scene_path(&request.path)?;
                let store = if observation_only {
                    SceneStore::open_for_observation(&path)?
                } else {
                    SceneStore::open(&path)?
                };
                let mut loaded = store.read_scene_model()?;
                let metadata = json!({
                    "document_revision": loaded.document_revision,
                    "scene_revision": loaded.model.revision(),
                });
                self.hydrate_scene_rigs(&mut loaded.model)?;
                Ok((ScenarioSource::Scene(loaded.model), metadata))
            }
            ScenarioMode::Session => {
                let mut world = if observation_only {
                    self.observe_world(&request.path)?
                } else {
                    self.resolve_world(&request.path)?
                };
                let graph = world.report(&request.path)?;
                let metadata = json!({
                    "mode": "session",
                    "document_revision": graph["document_revision"],
                    "world_id": graph["world_id"],
                    "world_revision": graph["world_revision"],
                    "scenes": graph["scenes"],
                });
                self.hydrate_world_rigs(&mut world.bundle)?;
                Ok((ScenarioSource::Session(world.bundle), metadata))
            }
        }
    }

    fn current_source_identity(&self, request: &ScenarioRequest) -> Result<Value, CliError> {
        match request.mode {
            ScenarioMode::Scene => {
                let path = self.scene_path(&request.path)?;
                let store = SceneStore::open_for_observation(&path)?;
                Ok(json!({"document_revision": store.read_revision()?}))
            }
            ScenarioMode::Session => PreparedScenario::observe(self, request.clone())
                .map(|current| current.identity().clone()),
        }
    }
}

#[cfg(test)]
#[path = "scenario_tests.rs"]
mod tests;

#[cfg(all(test, feature = "full-cli"))]
mod preparation_tests {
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
        assert!(Arc::ptr_eq(batch[0].source_arc(), batch[1].source_arc()));
        assert_eq!(batch[1].request.seed, 71);
        let result = batch[0].execute_selected().unwrap();
        let second_result = batch[1].execute_selected().unwrap();
        assert_eq!(result["passed"], true);
        assert_eq!(second_result["passed"], true);
        assert_eq!(second_result["continuation"]["passed"], true);
        assert_eq!(result, batch[2].execute_selected().unwrap());
        // An independently admitted reference must agree on the whole report,
        // including checkpoint continuation, hashes and assertion rows.
        for (case, expected) in batch.iter().zip([result, second_result]) {
            let fresh = PreparedScenario::observe(&project, case.request.clone()).unwrap();
            assert_eq!(fresh.execute_selected().unwrap(), expected);
        }
        let mut invalid_seed = first.clone();
        invalid_seed.seed = u64::from(u32::MAX) + 1;
        let mixed =
            PreparedScenario::observe_batch(&project, [invalid_seed, first.clone()]).unwrap();
        assert!(mixed[0].execute_selected().is_err());
        assert_eq!(mixed[1].execute_selected().unwrap()["passed"], true);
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
        assert!(!Arc::ptr_eq(
            batch[0].source_arc(),
            new_batch[0].source_arc()
        ));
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
        assert!(!Arc::ptr_eq(batch[0].source_arc(), batch[1].source_arc()));
        assert!(Arc::ptr_eq(batch[0].source_arc(), batch[2].source_arc()));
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
        assert!(Arc::ptr_eq(batch[0].source_arc(), batch[1].source_arc()));
        PreparedScenario::verify_batch_sources(&project, &batch).unwrap();
        member["label"] = json!("Changed unvisited scene");
        fs::write(&path, member.to_string()).unwrap();
        assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
        fs::remove_file(path).unwrap();
        assert!(PreparedScenario::verify_batch_sources(&project, &batch).is_err());
    }
}
