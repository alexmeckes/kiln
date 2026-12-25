//! End-to-end authoring, query, transaction, and changes integration tests
//! (moved out of `engine_cli --lib` to keep the lib test binary lean).

mod content_tests {

    use engine_cli::content::*;
    use engine_cli::project::Project;
    use engine_cli::store::digest;
    use engine_features::PrefabTemplate;
    use engine_model::Scene;

    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;

    use engine_core::Transform;
    use engine_model::EntityDef;
    const TEMPLATE: &str = "81000000-0000-4000-8000-000000000000";
    const CHILD: &str = "81000000-0000-4000-8000-000000000001";
    const INSTANCE: &str = "82000000-0000-4000-8000-000000000001";
    const SOURCE: &str = "prefabs/object.prefab.json";
    fn template(label: &str) -> PrefabTemplate {
        PrefabTemplate {
            schema_version: 1,
            id: TEMPLATE.into(),
            label: label.into(),
            entities: BTreeMap::from([(
                CHILD.into(),
                EntityDef {
                    label: "Child".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            )]),
        }
    }
    fn project() -> (tempfile::TempDir, Project) {
        let temp = tempfile::tempdir().unwrap();
        let project = Project::open(temp.path()).unwrap();
        project.create_scene("scene.json", "empty").unwrap();
        (temp, project)
    }
    fn put(id: &str, expected: Option<&str>, template: PrefabTemplate) -> Value {
        json!({"request_id":id,"path":SOURCE,"expected_revision":expected,"template":template})
    }
    fn revision(project: &Project) -> String {
        project.inspect("scene.json").unwrap()["document_revision"]
            .as_str()
            .unwrap()
            .into()
    }
    fn record_path(project: &Project, id: &str) -> PathBuf {
        project
            .root()
            .join(".engine/prefabs/requests")
            .join(format!("{}.json", digest(id.as_bytes())))
    }
    fn unfinish(project: &Project, id: &str) {
        let path = record_path(project, id);
        let mut record: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record.result = None;
        record.save(&path, false).unwrap();
    }
    #[test]
    fn source_guards_and_completed_retry_preserve_external_edits() {
        let (_temp, project) = project();
        let request = put("put-a", None, template("A"));
        let receipt = project.prefab_operation("put", request.clone()).unwrap();
        assert_eq!(
            project.prefab_operation("list", json!({})).unwrap()["prefabs"][0]["revision"],
            receipt["revision"]
        );
        fs::write(
            project.root().join(SOURCE),
            template_bytes(&template("External")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            project.prefab_operation("put", request.clone()).unwrap(),
            receipt
        );
        assert_eq!(
            read_template(&project.root().join(SOURCE)).unwrap().label,
            "External"
        );
        assert_eq!(
            project
                .prefab_operation("put", put("put-a", None, template("Different")))
                .unwrap_err()
                .code,
            "request_id_conflict"
        );
        assert_eq!(
            project
                .prefab_operation(
                    "put",
                    put("put-b", receipt["revision"].as_str(), template("B"))
                )
                .unwrap_err()
                .code,
            "prefab_conflict"
        );
        assert!(!record_path(&project, "put-b").exists());
        let mut missing = request;
        missing.as_object_mut().unwrap().remove("expected_revision");
        assert_eq!(
            project.prefab_operation("put", missing).unwrap_err().code,
            "invalid_prefab_request"
        );
    }
    #[test]
    fn source_decision_recovers_before_or_after_publication_but_rejects_third_value() {
        let (_temp, project) = project();
        let request = put("recover", None, template("Initial"));
        let receipt = project.prefab_operation("put", request.clone()).unwrap();
        unfinish(&project, "recover");
        fs::remove_file(project.root().join(SOURCE)).unwrap();
        assert_eq!(
            project.prefab_operation("put", request.clone()).unwrap(),
            receipt
        );
        unfinish(&project, "recover");
        assert_eq!(
            project.prefab_operation("put", request.clone()).unwrap(),
            receipt
        );
        unfinish(&project, "recover");
        let external = template_bytes(&template("Third value")).unwrap();
        fs::write(project.root().join(SOURCE), &external).unwrap();
        assert_eq!(
            project.prefab_operation("put", request).unwrap_err().code,
            "prefab_recovery_conflict"
        );
        assert_eq!(fs::read(project.root().join(SOURCE)).unwrap(), external);
    }
    #[test]
    fn ui_subtree_capture_is_closed_guarded_and_remapped() {
        let (_temp, project) = project();
        let outer = "84000000-0000-4000-8000-000000000001";
        let root = "84000000-0000-4000-8000-000000000002";
        let child = "84000000-0000-4000-8000-000000000003";
        let leaf = "84000000-0000-4000-8000-000000000004";
        let spatial = "84000000-0000-4000-8000-000000000005";
        let scene_path = project.root().join("scene.json");
        let mut scene: Scene = serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
        for (id, parent) in [
            (outer, None),
            (root, Some(outer)),
            (child, Some(root)),
            (leaf, Some(child)),
        ] {
            let layout = engine_features::UiLayout {
                parent: parent.map(str::to_owned),
                ..Default::default()
            };
            scene.entities.insert(
                id.into(),
                EntityDef {
                    label: id.into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_features::UI.into(),
                            json!(engine_features::UiElement::default()),
                        ),
                        (engine_features::UI_LAYOUT.into(), json!(layout)),
                    ]),
                },
            );
        }
        scene.entities.insert(
            spatial.into(),
            EntityDef {
                label: "Attached spatial entity".into(),
                parent: Some(child.into()),
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform::default()),
                )]),
            },
        );
        fs::write(&scene_path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let mut request = json!({"request_id":"ui-capture","path":SOURCE,"expected_revision":null,
            "scene":"scene.json","expected_scene_revision":revision(&project),"entity_ids":[root],
            "hierarchy":"ui","template_id":TEMPLATE,"label":"UI group"});
        let receipt = project
            .prefab_operation("capture", request.clone())
            .unwrap();
        let entities = receipt["template"]["entities"].as_object().unwrap();
        assert_eq!(entities.len(), 4);
        assert!(!entities.contains_key(outer));
        assert_eq!(
            entities[root]["components"][engine_features::UI_LAYOUT]["parent"],
            Value::Null
        );
        assert_eq!(
            entities[child]["components"][engine_features::UI_LAYOUT]["parent"],
            root
        );
        let instance = project.prefab_operation("instantiate", json!({
            "request_id":"ui-instance","scene":"scene.json","expected_revision":revision(&project),
            "source":SOURCE,"instance":{"id":INSTANCE,"template_id":TEMPLATE}
        })).unwrap();
        let map = &instance["prefab"]["entity_map"];
        let observed = project.inspect("scene.json").unwrap();
        assert_eq!(
            observed["scene"]["entities"][map[child].as_str().unwrap()]["components"]
                [engine_features::UI_LAYOUT]["parent"],
            map[root]
        );
        // A completed retry retains its decision despite the later scene edit;
        // a new request must reconsider the original scene guard.
        assert_eq!(
            project
                .prefab_operation("capture", request.clone())
                .unwrap(),
            receipt
        );
        request["request_id"] = json!("ui-stale");
        assert_eq!(
            project
                .prefab_operation("capture", request)
                .unwrap_err()
                .code,
            "prefab_conflict"
        );
    }

    #[test]
    fn ui_capture_rejects_unselected_external_parent_and_legacy_stays_transform_only() {
        let (_temp, project) = project();
        let other = "85000000-0000-4000-8000-000000000001";
        let scene_path = project.root().join("scene.json");
        let mut scene: Scene = serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
        for (id, transform_parent, ui_parent) in [(CHILD, None, None), (other, None, Some(CHILD))] {
            scene.entities.insert(
                id.into(),
                EntityDef {
                    label: id.into(),
                    parent: transform_parent,
                    components: BTreeMap::from([
                        (
                            engine_features::UI.into(),
                            json!(engine_features::UiElement::default()),
                        ),
                        (
                            engine_features::UI_LAYOUT.into(),
                            json!(engine_features::UiLayout {
                                parent: ui_parent.map(str::to_owned),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        fs::write(&scene_path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let mut request = json!({"request_id":"legacy-capture","path":SOURCE,"expected_revision":null,
            "scene":"scene.json","expected_scene_revision":revision(&project),"entity_ids":[CHILD],
            "template_id":TEMPLATE,"label":"Legacy"});
        let receipt = project
            .prefab_operation("capture", request.clone())
            .unwrap();
        assert_eq!(
            receipt["template"]["entities"].as_object().unwrap().len(),
            1
        );
        // A spatial descendant whose UI parent is outside the selected group
        // must not silently lose that separate hierarchy relationship.
        request["request_id"] = json!("ui-external-reference");
        request["path"] = json!("prefabs/rejected.prefab.json");
        request["entity_ids"] = json!([other]);
        request["hierarchy"] = json!("ui");
        let external = "85000000-0000-4000-8000-000000000002";
        let mut external_entity = scene.entities[other].clone();
        external_entity.parent = None;
        external_entity
            .components
            .get_mut(engine_features::UI_LAYOUT)
            .unwrap()["parent"] = Value::Null;
        scene.entities.insert(external.into(), external_entity);
        scene
            .entities
            .get_mut(other)
            .unwrap()
            .components
            .get_mut(engine_features::UI_LAYOUT)
            .unwrap()["parent"] = Value::Null;
        scene.entities.get_mut(other).unwrap().parent = None;
        scene.entities.get_mut(CHILD).unwrap().parent = Some(other.into());
        scene
            .entities
            .get_mut(CHILD)
            .unwrap()
            .components
            .get_mut(engine_features::UI_LAYOUT)
            .unwrap()["parent"] = json!(external);
        fs::write(&scene_path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        request["expected_scene_revision"] = json!(revision(&project));
        let error = project.prefab_operation("capture", request).unwrap_err();
        assert_eq!(error.code, "prefab_validation");
        assert!(!project.root().join("prefabs/rejected.prefab.json").exists());
        assert_eq!(
            prefab_operation_schema("capture")["properties"]["hierarchy"]["enum"],
            json!(["transform", "ui"])
        );
    }

    #[test]
    fn instantiate_rebase_capture_and_undo_use_guarded_scene_receipts() {
        let (_temp, project) = project();
        let source = project
            .prefab_operation("put", put("source-a", None, template("A")))
            .unwrap();
        let request = json!({"request_id":"instance-a","scene":"scene.json","expected_revision":revision(&project),"source":SOURCE,"instance":{"id":INSTANCE,"template_id":TEMPLATE,"transform":{"translation":[3,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"overrides":[{"op":"set_property","entity":CHILD,"component":"engine.transform3d@1","path":"/translation/0","value":7}]}});
        let receipt = project
            .prefab_operation("instantiate", request.clone())
            .unwrap();
        let child = receipt["prefab"]["entity_map"][CHILD]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(receipt["status"], "committed");
        let mut next = template("B");
        next.entities.get_mut(CHILD).unwrap().label = "Updated child".into();
        next.entities
            .get_mut(CHILD)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([9, 2, 0]);
        project
            .prefab_operation("put", put("source-b", source["revision"].as_str(), next))
            .unwrap();
        let rebase=project.prefab_operation("rebase",json!({"request_id":"rebase-a","scene":"scene.json","expected_revision":revision(&project),"source":SOURCE,"instance_id":INSTANCE})).unwrap();
        let snapshot = project.inspect("scene.json").unwrap();
        assert_eq!(
            snapshot["scene"]["entities"][&child]["label"],
            "Updated child"
        );
        assert_eq!(
            snapshot["scene"]["entities"][&child]["components"]["engine.transform3d@1"]["translation"],
            json!([7, 2, 0])
        );
        assert_eq!(
            snapshot["scene"]["entities"][INSTANCE]["components"]["engine.transform3d@1"]["translation"],
            json!([3., 0., 0.])
        );
        unfinish(&project, "instance-a");
        assert_eq!(
            project.prefab_operation("instantiate", request).unwrap(),
            receipt
        );
        let capture = json!({"request_id":"capture-a","path":"prefabs/captured.prefab.json","expected_revision":null,"scene":"scene.json","expected_scene_revision":revision(&project),"entity_ids":[child],"template_id":"83000000-0000-4000-8000-000000000000","label":"Captured"});
        let captured = project
            .prefab_operation("capture", capture.clone())
            .unwrap();
        assert_eq!(
            captured["template"]["entities"][&child]["parent"],
            Value::Null
        );
        assert_eq!(
            captured["template"]["entities"][&child]["components"]["engine.transform3d@1"]["translation"],
            json!([10., 2., 0.])
        );
        let undo = project
            .undo(
                "scene.json",
                rebase["transaction_id"].as_str().unwrap(),
                "undo-rebase".into(),
            )
            .unwrap();
        assert_eq!(undo["status"], "committed");
        // A completed capture retry returns its original observation after the source scene changes.
        assert_eq!(
            project
                .prefab_operation("capture", capture.clone())
                .unwrap(),
            captured
        );
        let mut stale = capture;
        stale["request_id"] = json!("stale-capture");
        stale["path"] = json!("prefabs/stale.prefab.json");
        assert_eq!(
            project.prefab_operation("capture", stale).unwrap_err().code,
            "prefab_conflict"
        );
    }
    #[test]
    fn invalid_parent_and_symlink_fail_before_scene_decision() {
        let (_temp, project) = project();
        project
            .prefab_operation("put", put("source", None, template("A")))
            .unwrap();
        let request = json!({"request_id":"bad-parent","scene":"scene.json","expected_revision":revision(&project),"source":SOURCE,"instance":{"id":INSTANCE,"template_id":TEMPLATE,"parent":"84000000-0000-4000-8000-000000000000"}});
        assert_eq!(
            project
                .prefab_operation("instantiate", request)
                .unwrap_err()
                .code,
            "prefab_validation"
        );
        assert!(!record_path(&project, "bad-parent").exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                project.root().join(SOURCE),
                project.root().join("linked.prefab.json"),
            )
            .unwrap();
            let mut request = put("symlink", None, template("A"));
            request["path"] = json!("linked.prefab.json");
            assert!(project.prefab_operation("put", request).is_err());
        }
    }
}

mod ui_tests {
    use engine_cli::project::Project;
    use engine_cli::store::SceneStore;
    use engine_cli::ui::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    use std::fs;
    use uuid::Uuid;

    #[test]
    fn final_batch_guards_recheck_all_source_documents_without_readmission() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let mut queries = Vec::new();
        for scene in ["first.scene.json", "second.scene.json"] {
            let path = directory.path().join(scene);
            let document =
                json!({"schema_version":1,"id":Uuid::new_v4(),"label":scene,"entities":{}});
            fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            let revision = SceneStore::open_for_observation(&path)
                .unwrap()
                .read_scene()
                .unwrap()
                .document_revision;
            queries.push(UiBatchItem {
                query: UiQueryRequest {
                    device: None,
                    scene: scene.into(),
                    viewport: [390., 844.],
                    scroll: BTreeMap::new(),
                    input: None,
                    entity_ids: Vec::new(),
                    diagnostics_only: false,
                },
                document_revision: Some(revision),
            });
        }
        // Repeated viewports retain their own original guards as well.
        queries.push(queries[0].clone());
        let request = UiBatchRequest {
            queries,
            validation_catalog: Some(engine_cli::store::catalog_revision()),
        };
        project.verify_ui_batch_documents(&request).unwrap();
        // Invalid direct source edits must be reported as changed exact bytes,
        // rather than rerunning validation or accepting the earlier admission.
        fs::write(directory.path().join("second.scene.json"), "invalid scene").unwrap();
        let error = project.verify_ui_batch_documents(&request).unwrap_err();
        assert_eq!(error.code, "ui_batch_scene_changed");
        assert_eq!(error.details["index"], 1);
        assert_eq!(error.details["scene"], "second.scene.json");
    }
}

mod query_tests {

    use engine_cli::project::Project;
    use engine_cli::query::validation;
    use engine_cli::query::*;

    use engine_model::EntityDef;
    use serde_json::json;

    #[test]
    fn include_metadata_false_omits_prose_and_unregistered_component_returns_suggestions() {
        let dir = tempfile::tempdir().unwrap();
        let scene_dir = dir.path().join("scenes");
        std::fs::create_dir_all(&scene_dir).unwrap();
        std::fs::write(
            scene_dir.join("main.scene.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "id": "11111111-1111-4111-8111-111111111111",
                "label": "Main",
                "entities": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let project = Project::open(dir.path()).unwrap();

        let with_meta = QueryRequest::from_json(br#"{"operation":"entities"}"#).unwrap();
        let without_meta =
            QueryRequest::from_json(br#"{"operation":"entities","include_metadata":false}"#)
                .unwrap();
        assert_eq!(
            validation::selection_hash(&with_meta).unwrap(),
            validation::selection_hash(&without_meta).unwrap()
        );
        let full = project.query(with_meta).unwrap();
        assert!(full.get("coverage").is_some());
        assert!(full.get("limits").is_some());
        let slim = project.query(without_meta).unwrap();
        assert!(slim.get("coverage").is_none());
        assert!(slim.get("limits").is_none());

        let bad = QueryRequest::from_json(
            br#"{"operation":"entities","filter":{"components":["engine.transfom3d@1"]}}"#,
        )
        .unwrap();
        let err = project.query(bad).unwrap_err();
        assert_eq!(err.code, "invalid_query");
        let suggestions = err.details["suggestions"].as_array().unwrap();
        assert!(!suggestions.is_empty());
        assert_eq!(suggestions[0], "engine.transform3d@1");
    }

    #[test]
    fn resolve_entity_pointer_matches_serde_value_pointer_for_all_paths() {
        let mut components = std::collections::BTreeMap::new();
        components.insert(
            "engine.transform3d@1".to_owned(),
            json!({"translation": [1.0, 2.0, 3.0], "scale": [1.0, 1.0, 1.0]}),
        );
        components.insert("game/custom~tag@1".to_owned(), json!({"flag": true}));
        let entity = EntityDef {
            label: "Hero".to_owned(),
            parent: Some("11111111-1111-4111-8111-111111111111".to_owned()),
            components,
        };
        let oracle = serde_json::to_value(&entity).unwrap();
        for pointer in [
            "/label",
            "/parent",
            "/label/sub",
            "/parent/sub",
            "/components/engine.transform3d@1",
            "/components/engine.transform3d@1/translation/1",
            "/components/engine.transform3d@1/missing",
            "/components/game~1custom~0tag@1/flag",
            "/components/absent@1",
            "/components",
            "",
        ] {
            let actual = match resolve_entity_pointer(&entity, pointer) {
                EntityPointer::Borrowed(opt) => opt.cloned(),
                EntityPointer::Owned(opt) => opt,
                EntityPointer::Fallback => oracle.pointer(pointer).cloned(),
            };
            assert_eq!(
                actual.as_ref(),
                oracle.pointer(pointer),
                "pointer={pointer}"
            );
        }
    }
}

mod transaction_tests {
    use engine_cli::CliError;

    use engine_cli::transaction::journal::*;
    use engine_cli::transaction::validation::*;
    use engine_cli::transaction::*;
    use uuid::Uuid;
    // Recovery fixtures call the same stage/decision functions as production, then
    // stop at exact publication boundaries. Direct writes below simulate crashes or
    // noncooperating editors; normal edits use Project operations.

    use engine_cli::transaction::{DocumentGuard, TransactionRequest, validation};
    use engine_cli::{
        project::Project,
        store::{atomic_write, catalog_revision, digest},
    };
    use engine_model::Scene;
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, fs, sync::mpsc, time::Duration};

    const A: &str = "scenes/a.scene.json";
    const B: &str = "scenes/b.scene.json";
    const META: &str = "eb000000-0000-4000-8000-000000000001";
    const EDGE: &str = "eb000000-0000-4000-8000-000000000002";
    const ANCHOR: &str = "eb000000-0000-4000-8000-000000000003";

    struct Fixture {
        _directory: tempfile::TempDir,
        project: Project,
    }
    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let project = Project::open(directory.path()).unwrap();
            for path in [A, B] {
                project.create_scene(path, "empty").unwrap();
            }
            Self {
                _directory: directory,
                project,
            }
        }
        fn bytes(&self, path: &str) -> Vec<u8> {
            fs::read(self.project.root().join(path)).unwrap()
        }
        fn scene(&self, path: &str) -> Scene {
            serde_json::from_slice(&self.bytes(path)).unwrap()
        }
        fn guards(&self) -> BTreeMap<String, DocumentGuard> {
            [A, B]
                .into_iter()
                .map(|path| {
                    (
                        path.into(),
                        DocumentGuard {
                            document_id: self.scene(path).id,
                            revision: Some(digest(&self.bytes(path))),
                        },
                    )
                })
                .collect()
        }
        fn request(&self, id: &str) -> TransactionRequest {
            let writes = [A, B]
                .into_iter()
                .map(|path| {
                    let mut scene = self.scene(path);
                    scene.label = format!("Updated {path}");
                    (path.into(), Some(scene))
                })
                .collect();
            TransactionRequest::Apply {
                request_id: id.into(),
                validation_catalog: catalog_revision(),
                read_set: self.guards(),
                writes,
                world_roots: vec![],
                query_observation: None,
            }
        }
        fn apply(&self, value: Value) -> Result<Value, engine_cli::CliError> {
            self.project
                .transaction(serde_json::from_value(value).unwrap())
        }
        fn decide(&self, id: &str) -> (StoredDecision, Vec<validation::StagedDocument>) {
            self.decide_request(self.request(id))
        }
        fn decide_request(
            &self,
            request: TransactionRequest,
        ) -> (StoredDecision, Vec<validation::StagedDocument>) {
            let hash = digest(&serde_json::to_vec(&request).unwrap());
            let TransactionRequest::Apply {
                request_id,
                validation_catalog,
                read_set,
                writes,
                world_roots,
                ..
            } = request
            else {
                unreachable!()
            };
            let writes = writes
                .into_iter()
                .map(|(path, scene)| {
                    (
                        path,
                        scene.map(|s| s.to_pretty_json().unwrap().into_bytes()),
                    )
                })
                .collect();
            let documents =
                validation::stage(&self.project, &validation_catalog, &read_set, writes).unwrap();
            let stored = decide(
                &self.project,
                request_id,
                hash,
                validation_catalog,
                &documents,
                world_roots,
                Publication::default(),
            )
            .unwrap();
            (stored, documents)
        }
    }

    #[test]
    fn query_guard_is_admission_only_and_durable_recovery_keeps_historical_retry() {
        let fixture = Fixture::new();
        let lock = fixture.project.authored_guard().unwrap();
        let graph = engine_cli::asset_pipeline::graph::observe(&fixture.project).unwrap();
        let observation = engine_cli::query::observe_identity(&fixture.project, &graph).unwrap();
        validate_query_read_set(&fixture.project, Some(&observation), &fixture.guards()).unwrap();
        let mut request = fixture.request("query-interrupted");
        if let TransactionRequest::Apply {
            query_observation, ..
        } = &mut request
        {
            *query_observation = Some(observation);
        }
        let original = engine_cli::wire_value(&request).unwrap();
        let before = fixture.bytes(A);
        let (stored, documents) = fixture.decide_request(request);
        // Simulate an external new document after the durable decision. Recovery is
        // completion of that decision, not admission of a new query-derived edit.
        let mut late = fixture.scene(A);
        late.id = Uuid::new_v4().to_string();
        fs::write(
            fixture.project.root().join("late.scene.json"),
            late.to_pretty_json().unwrap(),
        )
        .unwrap();
        drop(lock);
        let query = serde_json::from_value(json!({"operation":"entities"})).unwrap();
        assert_eq!(
            fixture.project.query(query).unwrap_err().code,
            "pending_recovery"
        );
        assert_eq!(fixture.bytes(A), before);
        fixture.apply(json!({"operation":"recover"})).unwrap();
        for document in documents {
            assert_eq!(fixture.bytes(&document.path), document.after.unwrap());
        }
        let receipt = fixture.apply(original.clone()).unwrap();
        assert_eq!(
            receipt["transaction_id"],
            stored.decision.receipt.transaction_id
        );
        let mut new_attempt = original;
        new_attempt["request_id"] = json!("new-query-edit");
        assert_eq!(
            fixture.apply(new_attempt).unwrap_err().code,
            "stale_query_observation"
        );
    }

    #[test]
    fn group_retry_stale_guards_and_guarded_undo_preserve_exact_bytes() {
        let fixture = Fixture::new();
        let before = [fixture.bytes(A), fixture.bytes(B)];
        let request = serde_json::to_value(fixture.request("edit")).unwrap();
        let receipt = fixture.apply(request.clone()).unwrap();
        assert_eq!(receipt["status"], "committed");
        assert_eq!(fixture.apply(request.clone()).unwrap(), receipt);
        let mut reused = request.clone();
        reused["writes"][A]["label"] = json!("different");
        assert_eq!(
            fixture.apply(reused).unwrap_err().code,
            "request_id_conflict"
        );
        let mut stale = request;
        stale["request_id"] = json!("stale");
        assert_eq!(fixture.apply(stale).unwrap_err().code, "revision_conflict");
        let undo = json!({"operation":"undo","request_id":"undo","transaction_id":receipt["transaction_id"],"validation_catalog":catalog_revision(),"read_set":fixture.guards()});
        let undone = fixture.apply(undo.clone()).unwrap();
        assert_eq!(fixture.apply(undo).unwrap(), undone);
        assert_eq!([fixture.bytes(A), fixture.bytes(B)], before);
        assert_eq!(
            fixture
                .apply(json!({"operation":"status","request_id":"edit"}))
                .unwrap(),
            receipt
        );
    }

    #[test]
    fn recovery_completes_before_partial_and_after_publication_boundaries() {
        for count in 0..=2 {
            let fixture = Fixture::new();
            let guard = fixture.project.authored_guard().unwrap();
            let (stored, documents) = fixture.decide("interrupted");
            for document in documents.iter().take(count) {
                atomic_write(
                    &fixture.project.root().join(&document.path),
                    document.after.as_ref().unwrap(),
                )
                .unwrap();
            }
            if count == 2 {
                // Crash after the commit marker, before the request index or clearing pending.
                let pointer = DecisionPointer {
                    transaction_id: stored.decision.receipt.transaction_id.clone(),
                    checksum: stored.checksum.clone(),
                };
                publish_marker(
                    &group(&fixture.project, &pointer.transaction_id)
                        .unwrap()
                        .join("committed.json"),
                    &encode(&pointer).unwrap(),
                )
                .unwrap();
            }
            drop(guard);
            // Both scene checks and full inspections must finish a pending publication.
            let include_runtime = count != 1;
            let inspection = fixture
                .project
                .inspect_with_runtime(A, include_runtime)
                .unwrap();
            assert_eq!(inspection.get("runtime_catalog").is_some(), include_runtime);
            assert_eq!(inspection["document_revision"], digest(&fixture.bytes(A)));
            assert_eq!(inspection["scene"]["label"], format!("Updated {A}"));
            for document in documents {
                assert_eq!(fixture.bytes(&document.path), document.after.unwrap());
            }
            assert!(!has_pending(&fixture.project).unwrap());
            assert_eq!(
                fixture
                    .apply(json!({"operation":"status","request_id":"interrupted"}))
                    .unwrap()["transaction_id"],
                stored.decision.receipt.transaction_id
            );
        }
    }

    #[test]
    fn a_late_third_value_is_checked_before_any_remaining_document_is_written() {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let guard = fixture.project.authored_guard().unwrap();
        let (_, documents) = fixture.decide("conflict");
        let mut external = fixture.scene(B);
        external.label = "external editor".into();
        let external = external.to_pretty_json().unwrap().into_bytes();
        fs::write(fixture.project.root().join(B), &external).unwrap();
        drop(guard);
        assert_eq!(
            fixture.project.inspect(A).unwrap_err().code,
            "reconciliation_required"
        );
        assert_eq!(
            fixture.bytes(A),
            before,
            "recovery must not publish A before detecting B's conflict"
        );
        assert_eq!(fixture.bytes(B), external);
        assert!(has_pending(&fixture.project).unwrap());
        // Explicit reconciliation to a recorded before value permits normal recovery.
        fs::write(
            fixture.project.root().join(B),
            documents[1].before.as_ref().unwrap(),
        )
        .unwrap();
        fixture.apply(json!({"operation":"recover"})).unwrap();
        assert_eq!(
            fixture.bytes(A),
            documents[0].after.as_ref().unwrap().clone()
        );
    }

    #[test]
    fn observation_refuses_pending_without_recovery_and_readers_wait_for_complete_group() {
        let fixture = Fixture::new();
        let before = fixture.bytes(B);
        let guard = fixture.project.authored_guard().unwrap();
        let (_, documents) = fixture.decide("reader");
        atomic_write(
            &fixture.project.root().join(A),
            documents[0].after.as_ref().unwrap(),
        )
        .unwrap();
        let project = fixture.project.clone();
        let (started, start) = mpsc::channel();
        let (done, receive) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            let observed = project.observation_guard();
            done.send(observed.err().map(|error| error.code)).unwrap();
        });
        start.recv().unwrap();
        assert!(
            receive.recv_timeout(Duration::from_millis(50)).is_err(),
            "another thread cannot inherit this thread's guard"
        );
        drop(guard);
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(3)).unwrap(),
            Some("pending_recovery".into())
        );
        worker.join().unwrap();
        assert_eq!(fixture.bytes(B), before);
        assert!(has_pending(&fixture.project).unwrap());
        let descriptions = fixture.project.describe().unwrap();
        assert!(
            descriptions["scenes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|scene| scene["label"].as_str().unwrap().starts_with("Updated"))
        );
    }

    #[test]
    fn archived_bytes_are_verified_but_roll_forward_does_not_readmit_the_decision() {
        for corrupt_bytes in [false, true] {
            let fixture = Fixture::new();
            let before = fixture.bytes(A);
            let guard = fixture.project.authored_guard().unwrap();
            let (mut stored, _) = fixture.decide("corrupt");
            let directory =
                group(&fixture.project, &stored.decision.receipt.transaction_id).unwrap();
            if corrupt_bytes {
                fs::write(snapshot_path(&directory, 1, false), b"corrupt").unwrap();
            } else {
                stored.decision.receipt.validation_catalog = "0".repeat(64);
                stored.checksum = digest(&encode(&stored.decision).unwrap());
                atomic_write(&directory.join("decision.json"), &encode(&stored).unwrap()).unwrap();
                atomic_write(
                    &pending(&fixture.project),
                    &encode(&DecisionPointer {
                        transaction_id: stored.decision.receipt.transaction_id.clone(),
                        checksum: stored.checksum.clone(),
                    })
                    .unwrap(),
                )
                .unwrap();
            }
            drop(guard);
            if corrupt_bytes {
                assert_eq!(
                    fixture.project.inspect(A).unwrap_err().code,
                    "transaction_corrupt"
                );
                assert_eq!(fixture.bytes(A), before);
            } else {
                fixture.project.inspect(A).unwrap();
                let receipt = fixture
                    .apply(json!({"operation":"status","request_id":"corrupt"}))
                    .unwrap();
                assert_eq!(
                    receipt["validation_catalog"],
                    "0".repeat(64),
                    "recovery preserves the recorded admission"
                );
                let mut next = serde_json::to_value(fixture.request("new-edit")).unwrap();
                next["validation_catalog"] = json!("0".repeat(64));
                assert_eq!(
                    fixture.apply(next).unwrap_err().code,
                    "catalog_conflict",
                    "a new edit must use the current catalog"
                );
            }
        }
    }

    #[test]
    fn final_world_can_add_member_and_edge_together_and_undo_creation() {
        let fixture = Fixture::new();
        let hub_id = fixture.scene(A).id;
        let new_id = uuid::Uuid::new_v4().to_string();
        let new_path = "scenes/new/mission.scene.json";
        let mut hub = serde_json::to_value(fixture.scene(A)).unwrap();
        hub["entities"][META] = json!({"label":"Campaign","parent":null,"components":{
            "engine.world@1":{"entry_scene":hub_id,"scenes":{hub_id.clone():{"path":A},new_id.clone():{"path":new_path}},"transitions":{EDGE:{"label":"Go","from":hub_id,"to":new_id,"entry_anchor":ANCHOR}}}
        }});
        let member = json!({"schema_version":1,"id":new_id,"label":"New mission","entities":{ANCHOR:{"label":"Arrival","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}}});
        let mut guards = fixture.guards();
        guards.remove(B);
        guards.insert(
            new_path.into(),
            DocumentGuard {
                document_id: new_id.clone(),
                revision: None,
            },
        );
        let request = json!({"operation":"apply","request_id":"add-world","validation_catalog":catalog_revision(),"read_set":guards,"writes":{A:hub,new_path:member},"world_roots":[A]});
        let receipt = fixture.apply(request).unwrap();
        assert_eq!(receipt["validated_worlds"].as_array().unwrap().len(), 1);
        assert_eq!(
            fixture
                .project
                .world(serde_json::from_value(json!({"path":A})).unwrap())
                .unwrap()["scenes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        for path in [A, new_path] {
            let observed = fixture.project.inspect(path).unwrap();
            guards.insert(
                path.into(),
                DocumentGuard {
                    document_id: observed["document_id"].as_str().unwrap().into(),
                    revision: Some(observed["document_revision"].as_str().unwrap().into()),
                },
            );
        }
        fixture.apply(json!({"operation":"undo","request_id":"undo-world","transaction_id":receipt["transaction_id"],"validation_catalog":catalog_revision(),"read_set":guards})).unwrap();
        assert!(!fixture.project.root().join(new_path).exists());
        assert!(fixture.scene(A).entities.is_empty());
    }

    #[test]
    fn missing_world_dependency_bad_anchor_asset_or_document_id_rejects_without_writes() {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let mut request = serde_json::to_value(fixture.request("invalid-world")).unwrap();
        let hub = fixture.scene(A).id;
        let mission = fixture.scene(B).id;
        request["writes"][A]["entities"][META] = json!({"label":"Campaign","parent":null,"components":{"engine.world@1":{
            "entry_scene":hub,"scenes":{hub.clone():{"path":A},mission.clone():{"path":B}},"transitions":{EDGE:{"label":"Go","from":hub,"to":mission,"entry_anchor":ANCHOR}}
        }}});
        assert_eq!(
            fixture.apply(request.clone()).unwrap_err().code,
            "world_invalid"
        );
        request["read_set"].as_object_mut().unwrap().remove(B);
        request["writes"].as_object_mut().unwrap().remove(B);
        assert_eq!(
            fixture.apply(request).unwrap_err().code,
            "read_set_incomplete"
        );
        let mut bad = serde_json::to_value(fixture.request("bad-id")).unwrap();
        bad["writes"][A]["id"] = json!(uuid::Uuid::new_v4().to_string());
        assert_eq!(
            fixture.apply(bad).unwrap_err().code,
            "document_identity_conflict"
        );
        let mut bad = serde_json::to_value(fixture.request("bad-asset")).unwrap();
        bad["writes"][A]["entities"][META] = json!({"label":"Mesh","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.mesh@1":{"asset":"a".repeat(64)}}});
        assert_eq!(fixture.apply(bad).unwrap_err().code, "asset_not_found");
        assert_eq!(fixture.bytes(A), before);
        assert!(!has_pending(&fixture.project).unwrap());
    }

    #[test]
    fn unchanged_dependencies_are_guarded_during_recovery() {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let guard = fixture.project.authored_guard().unwrap();
        let mut scene = fixture.scene(A);
        scene.label = "new".into();
        let documents = validation::stage(
            &fixture.project,
            &catalog_revision(),
            &fixture.guards(),
            BTreeMap::from([(A.into(), Some(scene.to_pretty_json().unwrap().into_bytes()))]),
        )
        .unwrap();
        decide(
            &fixture.project,
            "readonly-conflict".into(),
            "f".repeat(64),
            catalog_revision(),
            &documents,
            vec![],
            Publication::default(),
        )
        .unwrap();
        let mut external = fixture.scene(B);
        external.label = "external".into();
        fs::write(
            fixture.project.root().join(B),
            external.to_pretty_json().unwrap(),
        )
        .unwrap();
        drop(guard);
        assert_eq!(
            fixture.project.inspect(A).unwrap_err().code,
            "reconciliation_required"
        );
        assert_eq!(fixture.bytes(A), before);
    }

    #[test]
    fn bounded_request_and_read_set_reject_before_any_decision() {
        let fixture = Fixture::new();
        let mut request = serde_json::to_value(fixture.request("large")).unwrap();
        request["writes"][A]["label"] =
            json!("x".repeat(engine_cli::transaction::MAX_REQUEST_BYTES));
        assert_eq!(
            fixture.apply(request).unwrap_err().code,
            "transaction_limit"
        );
        let mut request = serde_json::to_value(fixture.request("many")).unwrap();
        for index in 0..engine_cli::transaction::MAX_DOCUMENTS {
            request["read_set"][format!("scene-{index}.scene.json")] =
                json!({"document_id":uuid::Uuid::new_v4().to_string(),"revision":null});
        }
        assert_eq!(
            fixture.apply(request).unwrap_err().code,
            "transaction_limit"
        );
        assert!(!has_pending(&fixture.project).unwrap());
    }

    #[test]
    fn aliases_are_rejected_before_a_delete_can_publish() {
        for alias in ["scenes//a.scene.json", "scenes/A.scene.json"] {
            let fixture = Fixture::new();
            let before = fixture.bytes(A);
            let observed = fixture.project.inspect(A).unwrap();
            let request = json!({"operation":"apply","request_id":"aliases","validation_catalog":catalog_revision(),
            "read_set":{A:{"document_id":observed["document_id"],"revision":observed["document_revision"]},alias:{"document_id":observed["document_id"],"revision":observed["document_revision"]}},
            "writes":{A:null,alias:observed["scene"]}});
            let error = fixture.apply(request).unwrap_err();
            assert!(
                matches!(
                    error.code.as_str(),
                    "invalid_scene_path" | "document_path_alias"
                ),
                "{error:?}"
            );
            assert_eq!(fixture.bytes(A), before);
            assert!(!has_pending(&fixture.project).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn physical_file_aliases_are_rejected_and_existing_unicode_paths_work() {
        let fixture = Fixture::new();
        let alias = "scenes/alias.scene.json";
        fs::hard_link(
            fixture.project.root().join(A),
            fixture.project.root().join(alias),
        )
        .unwrap();
        let mut reads = fixture.guards();
        reads.insert(alias.into(), reads[A].clone());
        let mut request = serde_json::to_value(fixture.request("hardlink")).unwrap();
        request["read_set"] = json!(reads);
        assert_eq!(
            fixture.apply(request).unwrap_err().code,
            "document_path_alias"
        );
        let unicode = "scenes/世界.scene.json";
        fixture.project.create_scene(unicode, "empty").unwrap();
        let observed = fixture.project.inspect(unicode).unwrap();
        let mut scene = observed["scene"].clone();
        scene["label"] = json!("Unicode remains editable");
        fixture.apply(json!({"operation":"apply","request_id":"unicode","validation_catalog":catalog_revision(),"read_set":{unicode:{"document_id":observed["document_id"],"revision":observed["document_revision"]}},"writes":{unicode:scene}})).unwrap();
        assert_eq!(fixture.scene(unicode).label, "Unicode remains editable");
    }

    #[test]
    fn a_prior_single_scene_journal_and_group_journal_keep_distinct_retry_receipts() {
        let fixture = Fixture::new();
        let observed = fixture.project.inspect(A).unwrap();
        let mut scene = observed["scene"].clone();
        scene["label"] = json!("Single edit");
        let request = json!({"protocol_version":"1.0","request_id":"same-id","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":catalog_revision(),"operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]}});
        let single = fixture
            .project
            .apply(A, serde_json::from_value(request.clone()).unwrap())
            .unwrap();
        let group = fixture
            .project
            .transaction(fixture.request("same-id"))
            .unwrap();
        assert_ne!(single["transaction_id"], group["transaction_id"]);
        assert_eq!(
            fixture
                .project
                .apply(A, serde_json::from_value(request).unwrap())
                .unwrap(),
            single
        );
        assert_eq!(
            fixture
                .apply(json!({"operation":"status","request_id":"same-id"}))
                .unwrap(),
            group
        );
        assert!(fixture.scene(A).label.starts_with("Updated"));
    }

    #[test]
    fn already_published_recovery_repeats_file_and_ancestor_barriers_before_receipts() {
        let fixture = Fixture::new();
        let guard = fixture.project.authored_guard().unwrap();
        let (stored, documents) = fixture.decide("barrier");
        for document in &documents {
            // Deliberately no sync: this models interruption after a visible write.
            fs::write(
                fixture.project.root().join(&document.path),
                document.after.as_ref().unwrap(),
            )
            .unwrap();
        }
        let mut visited = Vec::new();
        let error = finish_with_sync(&fixture.project, &stored, &documents, |path| {
            visited.push(path.to_path_buf());
            if path == fixture.project.root().join("scenes") {
                Err(engine_cli::CliError::new(
                    "injected_sync_failure",
                    "Durability barrier failed",
                    json!({}),
                ))
            } else {
                sync_path(path)
            }
        })
        .unwrap_err();
        assert_eq!(error.code, "injected_sync_failure");
        assert!(visited.contains(&fixture.project.root().join(A)));
        assert!(visited.contains(&fixture.project.root().join(B)));
        assert!(has_pending(&fixture.project).unwrap());
        assert!(
            !group(&fixture.project, &stored.decision.receipt.transaction_id)
                .unwrap()
                .join("committed.json")
                .exists()
        );
        drop(guard);
        fixture
            .project
            .transaction(TransactionRequest::Recover {})
            .unwrap();
        assert!(!has_pending(&fixture.project).unwrap());
    }

    #[test]
    fn deleted_documents_still_sync_parent_and_creation_ancestors() {
        let fixture = Fixture::new();
        let guard = fixture.project.authored_guard().unwrap();
        let new_path = "scenes/deep/nested/new.scene.json";
        let mut guards = fixture.guards();
        let mut created = fixture.scene(B);
        created.id = uuid::Uuid::new_v4().to_string();
        guards.insert(
            new_path.into(),
            DocumentGuard {
                document_id: created.id.clone(),
                revision: None,
            },
        );
        let documents = validation::stage(
            &fixture.project,
            &catalog_revision(),
            &guards,
            BTreeMap::from([
                (A.into(), None),
                (
                    new_path.into(),
                    Some(created.to_pretty_json().unwrap().into_bytes()),
                ),
            ]),
        )
        .unwrap();
        let stored = decide(
            &fixture.project,
            "create-delete".into(),
            "f".repeat(64),
            catalog_revision(),
            &documents,
            vec![],
            Publication::default(),
        )
        .unwrap();
        fs::remove_file(fixture.project.root().join(A)).unwrap();
        fs::create_dir_all(fixture.project.root().join("scenes/deep/nested")).unwrap();
        fs::write(
            fixture.project.root().join(new_path),
            created.to_pretty_json().unwrap(),
        )
        .unwrap();
        let mut visited = Vec::new();
        finish_with_sync(&fixture.project, &stored, &documents, |path| {
            visited.push(path.to_path_buf());
            sync_path(path)
        })
        .unwrap();
        for path in ["scenes/deep/nested", "scenes/deep", "scenes", ""] {
            assert!(
                visited.contains(&fixture.project.root().join(path)),
                "ancestor {path} was not synced"
            );
        }
        assert!(
            !visited.contains(&fixture.project.root().join(A)),
            "deleted inode must not be opened"
        );
        drop(guard);
    }

    #[test]
    fn neutral_recovery_and_status_work_when_the_game_manifest_is_broken() {
        let fixture = Fixture::new();
        let guard = fixture.project.authored_guard().unwrap();
        fixture.decide("broken-game");
        fs::write(
            fixture.project.root().join("engine.toml"),
            "not valid TOML !",
        )
        .unwrap();
        drop(guard);
        fixture
            .project
            .transaction(TransactionRequest::Recover {})
            .unwrap();
        let receipt = fixture
            .project
            .transaction(TransactionRequest::Status {
                request_id: "broken-game".into(),
            })
            .unwrap();
        assert_eq!(receipt["status"], "committed");
        assert!(fixture.scene(A).label.starts_with("Updated"));
        assert!(
            !fixture
                .project
                .root()
                .join(".engine/build-status.json")
                .exists()
        );
    }

    const RECIPE: &str = "asset-sources/texture.asset.json";
    const RECIPE_ID: &str = "ea000000-0000-4000-8000-000000000001";
    const PREFAB: &str = "prefabs/object.prefab.json";
    const PREFAB_ID: &str = "ea000000-0000-4000-8000-000000000002";

    fn recipe(label: &str) -> Value {
        let hash = "a".repeat(64);
        json!({"format":"engine-asset-recipe","version":1,"id":RECIPE_ID,"label":label,
        "source_path":"sources/texture.png","source_hash":hash,"asset_id":hash,
        "importer":{"kind":"copy"},"bindings":[{"kind":"reference","scene":A,
            "entity_id":META,"component":"engine.sprite@1","field":"/texture"}],"generated":[hash]})
    }

    fn mixed_request(fixture: &Fixture, request_id: &str) -> TransactionRequest {
        let mut read_set = fixture.guards();
        read_set.insert(
            RECIPE.into(),
            DocumentGuard {
                document_id: RECIPE_ID.into(),
                revision: None,
            },
        );
        let mut scene = fixture.scene(A);
        scene.label = "Updated with tracked recipe".into();
        TransactionRequest::ApplyContent {
            request_id: request_id.into(),
            validation_catalog: catalog_revision(),
            read_set,
            writes: BTreeMap::from([
                (A.into(), Some(json!(scene))),
                (RECIPE.into(), Some(recipe("Texture"))),
            ]),
            world_roots: vec![],
            request_context_digest: Some("c".repeat(64)),
            query_observation: None,
        }
    }

    fn decide_mixed(fixture: &Fixture, request_id: &str) -> (StoredDecision, Vec<StagedDocument>) {
        let request = mixed_request(fixture, request_id);
        let digest = digest(&encode(&request).unwrap());
        let TransactionRequest::ApplyContent {
            request_id,
            validation_catalog,
            read_set,
            writes,
            world_roots,
            request_context_digest,
            ..
        } = request
        else {
            unreachable!()
        };
        let documents = validation::stage_content(
            &fixture.project,
            &validation_catalog,
            &read_set,
            document::encode_writes(&writes).unwrap(),
        )
        .unwrap();
        let stored = decide(
            &fixture.project,
            request_id,
            digest,
            validation_catalog,
            &documents,
            world_roots,
            Publication {
                content: true,
                request_context_digest,
                undo_of: None,
            },
        )
        .unwrap();
        (stored, documents)
    }

    #[test]
    fn mixed_recipe_scene_publication_retry_replay_and_grouped_undo_are_one_decision() {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let request = serde_json::to_value(mixed_request(&fixture, "mixed")).unwrap();
        let receipt = fixture.apply(request.clone()).unwrap();
        assert_eq!(receipt["kind"], "apply_content");
        assert_eq!(receipt["request_context_digest"], "c".repeat(64));
        let recipe_receipt = receipt["documents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|document| document["path"] == RECIPE)
            .unwrap();
        assert!(recipe_receipt["scene_revision"].is_null());
        assert_eq!(fixture.apply(request.clone()).unwrap(), receipt);
        assert_eq!(
            fixture
                .project
                .transaction_replay("mixed", &"c".repeat(64))
                .unwrap(),
            Some(receipt.clone())
        );
        assert_eq!(
            fixture
                .project
                .transaction_replay("mixed", &"d".repeat(64))
                .unwrap_err()
                .code,
            "request_id_conflict"
        );
        let mut changed = request.clone();
        changed["writes"][RECIPE]["label"] = json!("Different proposal");
        assert_eq!(
            fixture.apply(changed).unwrap_err().code,
            "request_id_conflict"
        );
        let mut stale = request;
        stale["request_id"] = json!("stale-mixed");
        assert_eq!(fixture.apply(stale).unwrap_err().code, "revision_conflict");
        let mut guards = fixture.guards();
        guards.insert(
            RECIPE.into(),
            DocumentGuard {
                document_id: RECIPE_ID.into(),
                revision: Some(digest(&fixture.bytes(RECIPE))),
            },
        );
        fixture.apply(json!({"operation":"undo","request_id":"undo-mixed","transaction_id":receipt["transaction_id"],"validation_catalog":catalog_revision(),"read_set":guards})).unwrap();
        assert_eq!(fixture.bytes(A), before);
        assert!(!fixture.project.root().join(RECIPE).exists());
        // Committed retry must not re-plan/reapply after a later guarded undo.
        assert_eq!(
            fixture
                .project
                .transaction_replay("mixed", &"c".repeat(64))
                .unwrap(),
            Some(receipt)
        );
        assert!(!fixture.project.root().join(RECIPE).exists());
    }

    #[test]
    fn mixed_recovery_finishes_before_partial_or_complete_publication() {
        for published in 0..=2 {
            let fixture = Fixture::new();
            let guard = fixture.project.authored_guard().unwrap();
            let (stored, documents) = decide_mixed(&fixture, "mixed-crash");
            for document in documents
                .iter()
                .filter(|document| document.write)
                .take(published)
            {
                let path = fixture.project.root().join(&document.path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                atomic_write(&path, document.after.as_ref().unwrap()).unwrap();
            }
            // Neutral recovery must not attempt to compile a now-broken application.
            fs::write(
                fixture.project.root().join("engine.toml"),
                "not a valid manifest",
            )
            .unwrap();
            drop(guard);
            let replay = fixture
                .project
                .transaction_replay("mixed-crash", &"c".repeat(64))
                .unwrap()
                .unwrap();
            assert_eq!(
                replay["transaction_id"],
                stored.decision.receipt.transaction_id
            );
            for document in documents {
                assert_eq!(fixture.bytes(&document.path), document.after.unwrap());
            }
            assert!(!has_pending(&fixture.project).unwrap());
        }
    }

    #[test]
    fn mixed_recovery_detects_a_late_scene_third_value_before_publishing_the_recipe() {
        let fixture = Fixture::new();
        let guard = fixture.project.authored_guard().unwrap();
        let (_, documents) = decide_mixed(&fixture, "mixed-third-value");
        let mut outside = fixture.scene(B);
        outside.label = "External edit to unchanged dependency".into();
        fs::write(
            fixture.project.root().join(B),
            outside.to_pretty_json().unwrap(),
        )
        .unwrap();
        drop(guard);
        assert_eq!(
            fixture
                .project
                .transaction_replay("mixed-third-value", &"c".repeat(64))
                .unwrap_err()
                .code,
            "reconciliation_required"
        );
        assert!(!fixture.project.root().join(RECIPE).exists());
        let original = documents
            .iter()
            .find(|document| document.path == A)
            .unwrap();
        assert_eq!(fixture.bytes(A), *original.before.as_ref().unwrap());
        assert!(has_pending(&fixture.project).unwrap());
    }

    #[test]
    fn mixed_readonly_prefab_guards_are_validated_but_never_writable() {
        let fixture = Fixture::new();
        // Seed a real template through the existing public prefab operation.
        let template = json!({"schema_version":1,"id":PREFAB_ID,"label":"Dependency","entities":{
            META:{"label":"Object","parent":null,"components":{}}
        }});
        fixture.project.prefab_operation("put",json!({"request_id":"seed-prefab","path":PREFAB,"expected_revision":null,"template":template})).unwrap();
        let mut request = serde_json::to_value(mixed_request(&fixture, "mixed-prefab")).unwrap();
        request["read_set"][PREFAB] =
            json!({"document_id":PREFAB_ID,"revision":digest(&fixture.bytes(PREFAB))});
        let mut forbidden = request.clone();
        forbidden["writes"][PREFAB] = template;
        assert_eq!(fixture.apply(forbidden).unwrap_err().code, "document_scope");
        let receipt = fixture.apply(request).unwrap();
        let dependency = receipt["documents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|document| document["path"] == PREFAB)
            .unwrap();
        assert_eq!(dependency["write"], false);
        assert!(dependency["scene_revision"].is_null());
    }

    #[test]
    fn mixed_groups_keep_complete_world_validation_and_recipe_path_scope() {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let mut request = serde_json::to_value(mixed_request(&fixture, "mixed-world")).unwrap();
        let hub = fixture.scene(A).id;
        let mission = fixture.scene(B).id;
        request["writes"][A]["entities"][META] = json!({"label":"World","parent":null,"components":{"engine.world@1":{
            "entry_scene":hub,"scenes":{hub.clone():{"path":A},mission.clone():{"path":B}},
            "transitions":{EDGE:{"label":"Go","from":hub,"to":mission}}
        }}});
        let mut incomplete = request.clone();
        incomplete["read_set"].as_object_mut().unwrap().remove(B);
        assert_eq!(
            fixture.apply(incomplete).unwrap_err().code,
            "read_set_incomplete"
        );
        assert_eq!(fixture.bytes(A), before);
        assert!(!fixture.project.root().join(RECIPE).exists());
        let mut outside = request.clone();
        let guard = outside["read_set"]
            .as_object_mut()
            .unwrap()
            .remove(RECIPE)
            .unwrap();
        let candidate = outside["writes"]
            .as_object_mut()
            .unwrap()
            .remove(RECIPE)
            .unwrap();
        outside["read_set"]["sources/texture.asset.json"] = guard;
        outside["writes"]["sources/texture.asset.json"] = candidate;
        assert_eq!(
            fixture.apply(outside).unwrap_err().code,
            "invalid_document_path"
        );
        let receipt = fixture.apply(request).unwrap();
        assert_eq!(receipt["validated_worlds"].as_array().unwrap().len(), 1);
        assert_eq!(receipt["validated_worlds"][0]["world_id"], hub);
    }

    fn preflight_import(
        fixture: &Fixture,
        request: &TransactionRequest,
    ) -> Result<Value, CliError> {
        let TransactionRequest::ApplyContent {
            validation_catalog,
            read_set,
            writes,
            world_roots,
            ..
        } = request
        else {
            unreachable!()
        };
        fixture.project.validate_import_transaction(
            validation_catalog,
            read_set,
            writes,
            world_roots,
            |scene| fixture.project.validate_assets(scene),
        )
    }

    #[test]
    fn import_preflight_never_recovers_pending_group_or_scene_decisions() {
        for group_pending in [false, true] {
            let fixture = Fixture::new();
            let original = fixture.bytes(A);
            let request = mixed_request(&fixture, "preflight");
            let guard = fixture.project.authored_guard().unwrap();
            let pending_path = if group_pending {
                decide_mixed(&fixture, "pending-import");
                pending(&fixture.project)
            } else {
                let scene_path = fixture.project.root().join(A);
                let history = scene_path
                    .parent()
                    .unwrap()
                    .join(".engine/scenes")
                    .join(digest(scene_path.to_str().unwrap().as_bytes()));
                let pending_path = history.join("pending.json");
                fs::write(&pending_path, "pending-scene-sentinel").unwrap();
                pending_path
            };
            let pending_bytes = fs::read(&pending_path).unwrap();
            drop(guard);
            assert_eq!(
                preflight_import(&fixture, &request).unwrap_err().code,
                "pending_recovery"
            );
            assert_eq!(fs::read(pending_path).unwrap(), pending_bytes);
            assert_eq!(fixture.bytes(A), original);
            assert!(!fixture.project.root().join(RECIPE).exists());
        }
    }

    #[test]
    fn import_preflight_checks_path_count_request_and_staged_byte_bounds() {
        let fixture = Fixture::new();
        let original = fixture.bytes(A);
        let base = serde_json::to_value(mixed_request(&fixture, "preflight-bounds")).unwrap();
        for (case, expected) in [
            ("alias", "document_path_alias"),
            ("count", "transaction_limit"),
            ("request", "transaction_limit"),
            ("ascii", "invalid_scene_path"),
        ] {
            let mut request = base.clone();
            match case {
                "alias" => {
                    request["read_set"]["scenes/A.scene.json"] = request["read_set"][A].clone()
                }
                "count" => {
                    for index in 0..engine_cli::transaction::MAX_DOCUMENTS {
                        request["read_set"][format!("scenes/{index}.scene.json")] = json!({
                            "document_id":uuid::Uuid::new_v4().to_string(),"revision":null
                        });
                    }
                }
                "request" => {
                    request["writes"][A]["label"] =
                        json!("x".repeat(engine_cli::transaction::MAX_REQUEST_BYTES))
                }
                "ascii" => {
                    let writes = request["writes"].as_object_mut().unwrap();
                    let recipe = writes.remove(RECIPE).unwrap();
                    writes.insert("asset-sources/世界.asset.json".into(), recipe);
                    let guards = request["read_set"].as_object_mut().unwrap();
                    let guard = guards.remove(RECIPE).unwrap();
                    guards.insert("asset-sources/世界.asset.json".into(), guard);
                }
                _ => unreachable!(),
            }
            let request = serde_json::from_value(request).unwrap();
            assert_eq!(
                preflight_import(&fixture, &request).unwrap_err().code,
                expected,
                "{case}"
            );
        }

        // Unchanged dependencies count both their before and after bytes. Their
        // whitespace is insignificant to JSON but remains real journal storage.
        let mut request = base;
        for index in 0..9 {
            let path = format!("scenes/large-{index}.scene.json");
            let mut scene = fixture.scene(B);
            scene.id = uuid::Uuid::new_v4().to_string();
            let bytes = format!(
                "{}{}",
                " ".repeat(4 * 1024 * 1024),
                scene.to_pretty_json().unwrap()
            );
            fs::write(fixture.project.root().join(&path), &bytes).unwrap();
            request["read_set"][&path] =
                json!({"document_id":scene.id,"revision":digest(bytes.as_bytes())});
        }
        let request = serde_json::from_value(request).unwrap();
        let error = preflight_import(&fixture, &request).unwrap_err();
        assert_eq!(error.code, "transaction_limit");
        assert!(error.message.contains("Combined before/after"));
        assert_eq!(fixture.bytes(A), original);
        assert!(!fixture.project.root().join(RECIPE).exists());
        assert!(!has_pending(&fixture.project).unwrap());
    }

    #[test]
    fn import_preflight_checks_prefab_assets_with_the_detached_resolver() {
        let fixture = Fixture::new();
        let template = json!({"schema_version":1,"id":PREFAB_ID,"label":"Dependency","entities":{
            META:{"label":"Object","parent":null,"components":{}}
        }});
        fixture.project.prefab_operation("put",json!({"request_id":"preflight-prefab","path":PREFAB,"expected_revision":null,"template":template})).unwrap();
        let TransactionRequest::ApplyContent {
            validation_catalog,
            mut read_set,
            writes,
            world_roots,
            ..
        } = mixed_request(&fixture, "preflight-prefab")
        else {
            unreachable!()
        };
        read_set.insert(
            PREFAB.into(),
            DocumentGuard {
                document_id: PREFAB_ID.into(),
                revision: Some(digest(&fixture.bytes(PREFAB))),
            },
        );
        let error = fixture
            .project
            .validate_import_transaction(
                &validation_catalog,
                &read_set,
                &writes,
                &world_roots,
                |scene| {
                    if scene.id == PREFAB_ID {
                        Err(CliError::new(
                            "detached_asset_failure",
                            "Prefab asset check sentinel",
                            json!({}),
                        ))
                    } else {
                        fixture.project.validate_assets(scene)
                    }
                },
            )
            .unwrap_err();
        assert_eq!(error.code, "detached_asset_failure");
        let worlds = fixture
            .project
            .validate_import_transaction(
                &validation_catalog,
                &read_set,
                &writes,
                &world_roots,
                |scene| fixture.project.validate_assets(scene),
            )
            .unwrap();
        assert_eq!(worlds, json!([]));
        assert!(!has_pending(&fixture.project).unwrap());
        assert!(!fixture.project.root().join(RECIPE).exists());
    }
}

mod transaction_candidate_tests {
    use engine_cli::CliError;
    use engine_cli::project::Project;
    use engine_cli::query::ProjectObservation;
    use engine_cli::transaction::candidate::*;
    use engine_cli::transaction::*;
    use engine_model::Scene;
    use serde_json::json;
    use std::collections::BTreeMap;

    use engine_cli::{asset_pipeline::graph, query, store::catalog_revision};
    use std::fs;

    const MAIN: &str = "main.scene.json";
    const OTHER: &str = "other.scene.json";
    const PREFAB: &str = "shared.prefab.json";
    const RECIPE: &str = "asset-sources/shared.asset.json";
    const ENTITY: &str = "75000000-0000-4000-8000-000000000001";

    struct Fixture {
        _directory: tempfile::TempDir,
        project: Project,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let project = Project::open(directory.path()).unwrap();
            for path in [MAIN, OTHER] {
                project.create_scene(path, "empty").unwrap();
            }
            Self {
                _directory: directory,
                project,
            }
        }

        fn scene(&self, path: &str) -> Scene {
            serde_json::from_slice(&self.bytes(path)).unwrap()
        }

        fn bytes(&self, path: &str) -> Vec<u8> {
            fs::read(self.project.root().join(path)).unwrap()
        }

        fn observe(&self) -> (ProjectObservation, BTreeMap<String, DocumentGuard>) {
            let observed = graph::observe(&self.project).unwrap();
            (
                query::observe_identity(&self.project, &observed).unwrap(),
                observed.read_set,
            )
        }

        fn writes(&self) -> BTreeMap<String, Option<Scene>> {
            let mut scene = self.scene(MAIN);
            scene.label = "Reviewed candidate".into();
            BTreeMap::from([(MAIN.into(), Some(scene))])
        }

        fn prepare(
            &self,
            observation: &ProjectObservation,
            reads: &BTreeMap<String, DocumentGuard>,
            writes: &BTreeMap<String, Option<Scene>>,
        ) -> Result<PreparedChangeOverlay, CliError> {
            self.project.prepare_change_overlay(
                &catalog_revision(),
                reads,
                writes,
                &[],
                observation,
            )
        }
    }

    #[test]
    fn preparation_pins_all_source_kinds_and_matches_exact_publication_bytes() {
        let fixture = Fixture::new();
        fixture.project.prefab_operation("put", json!({"request_id":"prefab","path":PREFAB,
        "expected_revision":null,"template":{"schema_version":1,"id":"75000000-0000-4000-8000-000000000002",
        "label":"Unrelated prefab","entities":{ENTITY:{"label":"Template","parent":null,"components":{}}}}})).unwrap();
        // A fixture recipe has no runtime authority; its exact source is still a
        // consumed read even when no candidate edits its declared consumer.
        let recipe = json!({"format":"engine-asset-recipe","version":1,
        "id":"75000000-0000-4000-8000-000000000003","label":"Shared source",
        "source_path":"sources/sound.wav","source_hash":"0".repeat(64),"asset_id":"0".repeat(64),
        "importer":{"kind":"copy"},"bindings":[{"kind":"reference","scene":MAIN,
        "entity_id":ENTITY,"component":"engine.audio_source@1","field":"/asset"}],
        "generated":["0".repeat(64)]});
        fs::create_dir_all(fixture.project.root().join("asset-sources")).unwrap();
        fs::write(
            fixture.project.root().join(RECIPE),
            serde_json::to_vec_pretty(&recipe).unwrap(),
        )
        .unwrap();
        let (observation, reads) = fixture.observe();
        let writes = fixture.writes();
        let overlay = fixture.prepare(&observation, &reads, &writes).unwrap();
        assert_eq!(overlay.before.len(), 4);
        assert_eq!(overlay.after.len(), 4);
        for path in [MAIN, OTHER, PREFAB, RECIPE] {
            assert_eq!(overlay.before[path].as_ref().unwrap(), &fixture.bytes(path));
        }
        for path in [OTHER, PREFAB, RECIPE] {
            assert_eq!(overlay.before[path], overlay.after[path]);
        }
        assert_ne!(overlay.before[MAIN], overlay.after[MAIN]);
        let values = writes
            .iter()
            .map(|(path, value)| {
                (
                    path.clone(),
                    value.as_ref().map(|v| engine_cli::wire_value(v).unwrap()),
                )
            })
            .collect();
        fixture
            .project
            .transaction(TransactionRequest::ApplyContent {
                request_id: "publish-candidate".into(),
                validation_catalog: catalog_revision(),
                read_set: reads,
                writes: values,
                world_roots: vec![],
                request_context_digest: Some("1".repeat(64)),
                query_observation: Some(observation),
            })
            .unwrap();
        assert_eq!(overlay.after[MAIN].as_ref().unwrap(), &fixture.bytes(MAIN));
    }

    #[test]
    fn preparation_rejects_incomplete_reads_stale_inventory_and_prefab_writes() {
        let fixture = Fixture::new();
        let (observation, reads) = fixture.observe();
        let writes = fixture.writes();
        let mut incomplete = reads.clone();
        incomplete.remove(OTHER);
        assert_eq!(
            fixture
                .prepare(&observation, &incomplete, &writes)
                .unwrap_err()
                .code,
            "query_read_set_incomplete"
        );
        let mut invalid_writes = writes.clone();
        invalid_writes.insert(PREFAB.into(), Some(fixture.scene(MAIN)));
        assert_eq!(
            fixture
                .prepare(&observation, &reads, &invalid_writes)
                .unwrap_err()
                .code,
            "invalid_scene_path"
        );
        fixture
            .project
            .create_scene("new.scene.json", "empty")
            .unwrap();
        assert_eq!(
            fixture
                .prepare(&observation, &reads, &writes)
                .unwrap_err()
                .code,
            "stale_query_observation"
        );
        assert_ne!(fixture.scene(MAIN).label, "Reviewed candidate");
    }

    #[test]
    fn explicit_creation_and_deletion_keep_absence_and_never_touch_authored_files() {
        let fixture = Fixture::new();
        let (observation, mut reads) = fixture.observe();
        let path = "new.scene.json";
        let mut created = fixture.scene(MAIN);
        created.id = "75000000-0000-4000-8000-000000000004".into();
        reads.insert(
            path.into(),
            DocumentGuard {
                document_id: created.id.clone(),
                revision: None,
            },
        );
        let writes = BTreeMap::from([(path.into(), Some(created)), (OTHER.into(), None)]);
        let overlay = fixture.prepare(&observation, &reads, &writes).unwrap();
        assert!(overlay.before[path].is_none());
        assert!(overlay.after[path].is_some());
        assert!(overlay.before[OTHER].is_some());
        assert!(overlay.after[OTHER].is_none());
        assert!(!fixture.project.root().join(path).exists());
        assert!(fixture.project.root().join(OTHER).exists());
        assert_eq!(
            pinned_scene(&overlay.before, path).unwrap_err().code,
            "change_scene_absent"
        );
        assert_eq!(
            pinned_scene(&overlay.after, OTHER).unwrap_err().code,
            "change_scene_absent"
        );
        assert_eq!(
            pinned_scene(&overlay.after, path).unwrap().id,
            reads[path].document_id
        );
    }

    #[test]
    fn candidate_world_uses_pinned_members_and_rejects_deleted_dependencies() {
        let fixture = Fixture::new();
        let (observation, reads) = fixture.observe();
        let mut scene = fixture.scene(MAIN);
        let other_id = fixture.scene(OTHER).id;
        scene.entities.insert(ENTITY.into(), serde_json::from_value(json!({
        "label":"World","parent":null,"components":{"engine.world@1":{
            "entry_scene":scene.id,"scenes":{scene.id.clone():{"path":MAIN},other_id.clone():{"path":OTHER}},
            "transitions":{"75000000-0000-4000-8000-000000000005":{"label":"Travel","from":scene.id,"to":other_id}}
        }}})).unwrap());
        let mut writes = BTreeMap::from([(MAIN.into(), Some(scene))]);
        let overlay = fixture.prepare(&observation, &reads, &writes).unwrap();
        assert_eq!(overlay.validated_worlds.as_array().unwrap().len(), 1);
        let bundle = pinned_world(&overlay.after, MAIN).unwrap();
        assert_eq!(bundle.scenes.len(), 2);
        // Later filesystem changes cannot alter the candidate bundle already pinned.
        fs::remove_file(fixture.project.root().join(OTHER)).unwrap();
        assert_eq!(
            pinned_world(&overlay.after, MAIN)
                .unwrap()
                .revision()
                .unwrap(),
            bundle.revision().unwrap()
        );
        fs::write(
            fixture.project.root().join(OTHER),
            overlay.before[OTHER].as_ref().unwrap(),
        )
        .unwrap();
        writes.insert(OTHER.into(), None);
        assert_eq!(
            fixture
                .prepare(&observation, &reads, &writes)
                .unwrap_err()
                .code,
            "read_set_incomplete"
        );
    }

    #[test]
    fn preparation_refuses_pending_recovery_without_reading_or_finishing_it() {
        let fixture = Fixture::new();
        let (observation, reads) = fixture.observe();
        let writes = fixture.writes();
        let before = fixture.bytes(MAIN);
        let history = fixture.project.root().join(".engine/transactions");
        fs::create_dir_all(&history).unwrap();
        let pending = history.join("pending.json");
        fs::write(&pending, b"an interrupted decision marker").unwrap();
        assert_eq!(
            fixture
                .prepare(&observation, &reads, &writes)
                .unwrap_err()
                .code,
            "pending_recovery"
        );
        assert_eq!(
            fs::read(&pending).unwrap(),
            b"an interrupted decision marker"
        );
        assert_eq!(fixture.bytes(MAIN), before);
    }

    #[test]
    fn preparation_applies_publication_asset_and_identity_admission() {
        let fixture = Fixture::new();
        let (observation, reads) = fixture.observe();
        let before = fixture.bytes(MAIN);
        let mut scene = fixture.scene(MAIN);
        scene.entities.insert(
            ENTITY.into(),
            serde_json::from_value(json!({"label":"Mesh","parent":null,"components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.mesh@1":{"asset":"a".repeat(64)}
            }}))
            .unwrap(),
        );
        let mut writes = BTreeMap::from([(MAIN.into(), Some(scene))]);
        assert_eq!(
            fixture
                .prepare(&observation, &reads, &writes)
                .unwrap_err()
                .code,
            "asset_not_found"
        );
        let candidate = writes.get_mut(MAIN).unwrap().as_mut().unwrap();
        candidate.id = "75000000-0000-4000-8000-000000000006".into();
        assert_eq!(
            fixture
                .prepare(&observation, &reads, &writes)
                .unwrap_err()
                .code,
            "document_identity_conflict"
        );
        assert_eq!(fixture.bytes(MAIN), before);
    }
    #[test]
    fn pinned_sources_preserve_exact_utf8_and_read_legacy_byte_arrays() {
        let bytes = "{\n  \"label\": \"Café 🪐\"\n}\r\n".as_bytes().to_vec();
        let overlay = engine_cli::transaction::PreparedChangeOverlay {
            before: std::collections::BTreeMap::from([
                ("scene.json".into(), Some(bytes.clone())),
                ("new.json".into(), None),
            ]),
            after: std::collections::BTreeMap::from([("scene.json".into(), Some(bytes.clone()))]),
            validated_worlds: serde_json::json!([]),
        };
        let mut wire = serde_json::to_value(&overlay).unwrap();
        assert!(wire["before"]["scene.json"].is_string());
        let decoded: engine_cli::transaction::PreparedChangeOverlay =
            serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(decoded.before, overlay.before);
        assert_eq!(decoded.after, overlay.after);
        wire["before"]["scene.json"] = serde_json::json!(bytes);
        let legacy: engine_cli::transaction::PreparedChangeOverlay =
            serde_json::from_value(wire).unwrap();
        assert_eq!(legacy.before, overlay.before);
        assert_eq!(legacy.after, overlay.after);
    }
}

mod changes_prefab_tests {
    use engine_cli::CliError;
    use engine_cli::asset_pipeline::graph;
    use engine_cli::changes::prefab::*;

    use engine_cli::project::Project;
    use engine_cli::query::ProjectObservation;
    use engine_cli::store::digest;
    use engine_features::{
        PREFAB_COMPOSITION, PREFAB_INSTANCE, PrefabCompositionLink, PrefabLink, PrefabTemplate,
        ResolvedPrefab, prefab_revision,
    };
    use engine_model::{Diagnostic, Scene};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;

    use engine_core::{Component, EngineBuilder, Transform};
    use engine_features::{FeaturesTypesPlugin, PrefabInstance, PrefabOverride, expand_prefab};
    use engine_model::EntityDef;

    const SOURCE: &str = "prefabs/object.prefab.json";
    const FIRST_SCENE: &str = "scenes/first.scene.json";
    const SECOND_SCENE: &str = "scenes/second.scene.json";
    const TEMPLATE: &str = "81000000-0000-4000-8000-000000000000";
    const ROOT: &str = "81000000-0000-4000-8000-000000000001";
    const CHILD: &str = "81000000-0000-4000-8000-000000000002";
    const ADDED: &str = "81000000-0000-4000-8000-000000000003";
    const EXTERNAL: &str = "84000000-0000-4000-8000-000000000000";

    #[derive(Component, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Target {
        target: String,
    }

    fn application() -> Result<EngineBuilder, String> {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesTypesPlugin)?;
        builder.register_component::<Target>(
        "test.target@1",
        json!({"fields":{"target":{"type":"string","format":"uuid"}},"entity_references":["/target"]}),
        |value| uuid::Uuid::parse_str(&value.target).map(|_|()).map_err(|error|error.to_string()),
    )?;
        Ok(builder)
    }

    fn entity(label: &str, parent: Option<&str>) -> EntityDef {
        EntityDef {
            label: label.into(),
            parent: parent.map(str::to_owned),
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform::default()),
            )]),
        }
    }

    fn original() -> PrefabTemplate {
        let mut root = entity("Root", None);
        root.components
            .insert("test.target@1".into(), json!({"target":CHILD}));
        PrefabTemplate {
            schema_version: 1,
            id: TEMPLATE.into(),
            label: "Template".into(),
            entities: BTreeMap::from([
                (ROOT.into(), root),
                (CHILD.into(), entity("Child", Some(ROOT))),
            ]),
        }
    }

    fn scene(template: &PrefabTemplate) -> Scene {
        Scene {
            schema_version: template.schema_version,
            id: template.id.clone(),
            label: template.label.clone(),
            entities: template.entities.clone(),
        }
    }

    fn instance(index: usize) -> PrefabInstance {
        PrefabInstance {
            id: format!("82000000-0000-4000-8000-{index:012x}"),
            template_id: TEMPLATE.into(),
            parent: None,
            transform: Transform {
                translation: [9., 0., 0.],
                ..Default::default()
            },
            source: Some(SOURCE.into()),
            overrides: vec![
                PrefabOverride::SetProperty {
                    entity: ROOT.into(),
                    component: "engine.transform3d@1".into(),
                    path: "/translation/0".into(),
                    value: json!(5),
                },
                PrefabOverride::SetLabel {
                    entity: CHILD.into(),
                    label: "Explicit child label".into(),
                },
            ],
        }
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        project: Project,
        old: PrefabTemplate,
        new: PrefabTemplate,
    }

    impl Fixture {
        fn new(old_count: usize, current_count: usize) -> Self {
            Self::with_application(old_count, current_count, application)
        }

        fn with_application(
            old_count: usize,
            current_count: usize,
            factory: fn() -> Result<EngineBuilder, String>,
        ) -> Self {
            engine_runtime::install_application(factory).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let project = Project::open(directory.path()).unwrap();
            let old = original();
            let mut new = old.clone();
            new.entities
                .get_mut(ROOT)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["translation"][1] = json!(2);
            new.entities.get_mut(CHILD).unwrap().label = "Inherited new child label".into();
            new.entities
                .insert(ADDED.into(), entity("Added", Some(ROOT)));
            let fixture = Self {
                _directory: directory,
                project,
                old,
                new,
            };
            fixture.write(SOURCE, &scene(&fixture.new));
            fixture.write(FIRST_SCENE, &fixture.instances(&fixture.old, old_count, 0));
            fixture.write(
                SECOND_SCENE,
                &fixture.instances(&fixture.new, current_count, 1),
            );
            if old_count > 0 {
                fixture.archive(&fixture.old);
            }
            fixture
        }

        fn instances(&self, template: &PrefabTemplate, count: usize, scene_index: usize) -> Scene {
            let registry = engine_runtime::application_registry().unwrap();
            let mut entities = BTreeMap::new();
            for index in 0..count {
                let request = instance(index + scene_index * 1000);
                let expanded = expand_prefab(template, &request, &registry).unwrap();
                entities.extend(expanded.entities);
            }
            Scene {
                schema_version: 1,
                id: format!("83000000-0000-4000-8000-{scene_index:012x}"),
                label: "Scene".into(),
                entities,
            }
        }

        fn write(&self, relative: &str, scene: &Scene) {
            let path = self.project.root().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, scene.to_pretty_json().unwrap()).unwrap();
        }

        fn read(&self, path: &str) -> Scene {
            serde_json::from_slice(&fs::read(self.project.root().join(path)).unwrap()).unwrap()
        }

        fn archive_path(&self, template: &PrefabTemplate) -> std::path::PathBuf {
            self.project
                .root()
                .join(".engine/prefabs")
                .join(format!("{}.json", prefab_revision(template)))
        }

        fn archive(&self, template: &PrefabTemplate) {
            let path = self.archive_path(template);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, scene(template).to_pretty_json().unwrap()).unwrap();
        }

        fn observation(&self) -> ProjectObservation {
            engine_cli::query::observe_identity(
                &self.project,
                &graph::observe(&self.project).unwrap(),
            )
            .unwrap()
        }

        fn prepare(&self) -> Result<PreparedPrefabRebase, CliError> {
            prepare(&self.project, &self.observation(), SOURCE)
        }

        fn source_bytes(&self) -> Vec<Vec<u8>> {
            [SOURCE, FIRST_SCENE, SECOND_SCENE]
                .iter()
                .map(|path| fs::read(self.project.root().join(path)).unwrap())
                .collect()
        }
    }

    fn has_conflict(error: &CliError, code: &str) -> bool {
        error.code == "change_prefab_conflict"
            && error.details["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|cause| cause["code"] == code)
    }

    #[test]
    fn mixed_revisions_preserve_overrides_anchors_references_and_unrelated_data() {
        let fixture = Fixture::new(2, 1);
        let mut before = fixture.read(FIRST_SCENE);
        let id = instance(0).id;
        let link: PrefabLink =
            serde_json::from_value(before.entities[&id].components[PREFAB_INSTANCE].clone())
                .unwrap();
        let generated_child = link.entity_map[CHILD].clone();
        let anchor = before.entities.get_mut(&id).unwrap();
        anchor.label = "Placed anchor".into();
        anchor.parent = Some(EXTERNAL.into());
        anchor
            .components
            .insert("test.target@1".into(), json!({"target":generated_child}));
        let mut unrelated = entity("Unrelated", None);
        unrelated
            .components
            .insert("test.target@1".into(), json!({"target":generated_child}));
        before.entities.insert(EXTERNAL.into(), unrelated);
        fixture.write(FIRST_SCENE, &before);
        let before = fixture.read(FIRST_SCENE);
        let source_bytes = fixture.source_bytes();
        let prepared = fixture.prepare().unwrap();
        assert_eq!(
            fixture.source_bytes(),
            source_bytes,
            "preparation is source read-only"
        );
        assert_eq!(prepared.read_set.len(), 3);
        assert_eq!(prepared.writes.len(), 1);
        let after = prepared.writes[FIRST_SCENE].as_ref().unwrap();
        let mut old_anchor = before.entities[&id].clone();
        let mut new_anchor = after.entities[&id].clone();
        old_anchor.components.remove(PREFAB_INSTANCE);
        new_anchor.components.remove(PREFAB_INSTANCE);
        assert_eq!(old_anchor, new_anchor);
        assert_eq!(after.entities[EXTERNAL], before.entities[EXTERNAL]);
        assert_eq!(
            after.entities[&generated_child].label,
            "Explicit child label"
        );
        assert_eq!(
            after.entities[&link.entity_map[ROOT]].components["test.target@1"]["target"],
            generated_child
        );
        assert_eq!(
            after.entities[&link.entity_map[ROOT]].components["engine.transform3d@1"]["translation"],
            json!([5, 2, 0])
        );
        let report = prepared.report.summary();
        assert_eq!(report["matched_instances"], 3);
        assert_eq!(report["rebased_instances"], 2);
        assert_eq!(report["current_instances"], 1);
        assert_eq!(report["instances"][0]["entities_added"], 1);
        assert_eq!(report["instances"][0]["entities_changed"], 1);
        assert_eq!(report["instances"][0]["overrides"], 2);
        assert_eq!(
            report["instances"][0]["previous_document_revision"],
            digest(&fs::read(fixture.archive_path(&fixture.old)).unwrap())
        );
        assert_eq!(report["instances"][2]["anchor_changed"], false);
        assert!(
            !fixture.archive_path(&fixture.new).exists(),
            "preparation never archives the current source"
        );
    }

    #[test]
    fn missing_corrupt_and_wrong_template_archives_reject_every_write() {
        let fixture = Fixture::new(2, 1);
        let before = fixture.source_bytes();
        let archive = fixture.archive_path(&fixture.old);
        fs::remove_file(&archive).unwrap();
        let error = fixture.prepare().unwrap_err();
        assert_eq!(error.code, "change_prefab_conflict");
        assert_eq!(error.details["conflict_count"], 2);
        assert!(!archive.exists());
        fs::write(&archive, scene(&fixture.new).to_pretty_json().unwrap()).unwrap();
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "prefab_archive_corrupt"
        ));
        let mut other = fixture.old.clone();
        other.id = "85000000-0000-4000-8000-000000000000".into();
        fixture.archive(&other);
        let mut authored = fixture.read(FIRST_SCENE);
        for entity in authored.entities.values_mut() {
            if let Some(link) = entity.components.get_mut(PREFAB_INSTANCE) {
                link["template_revision"] = json!(prefab_revision(&other));
            }
        }
        fixture.write(FIRST_SCENE, &authored);
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "stale_prefab_base"
        ));
        assert_eq!(fixture.source_bytes()[0], before[0]);
    }

    #[test]
    fn current_instances_are_checked_for_untracked_edits() {
        let fixture = Fixture::new(0, 1);
        let mut current = fixture.read(SECOND_SCENE);
        let id = instance(1000).id;
        let link: PrefabLink =
            serde_json::from_value(current.entities[&id].components[PREFAB_INSTANCE].clone())
                .unwrap();
        current
            .entities
            .get_mut(&link.entity_map[CHILD])
            .unwrap()
            .label = "Untracked change".into();
        fixture.write(SECOND_SCENE, &current);
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "prefab_local_edit"
        ));
        assert!(!fixture.project.root().join(".engine/prefabs").exists());
    }

    #[test]
    fn missing_override_targets_and_dangling_custom_references_are_conflicts() {
        let mut fixture = Fixture::new(1, 0);
        fixture.new.entities.remove(CHILD);
        fixture
            .new
            .entities
            .get_mut(ROOT)
            .unwrap()
            .components
            .remove("test.target@1");
        fixture.write(SOURCE, &scene(&fixture.new));
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "stale_prefab_override"
        ));

        let registry = engine_runtime::application_registry().unwrap();
        let mut request = instance(0);
        request
            .overrides
            .retain(|item| !matches!(item, PrefabOverride::SetLabel { .. }));
        let expansion = expand_prefab(&fixture.old, &request, &registry).unwrap();
        let child = expansion.entity_map[CHILD].clone();
        let mut authored = fixture.read(FIRST_SCENE);
        authored.entities = expansion.entities;
        let mut external = entity("External reference", None);
        external
            .components
            .insert("test.target@1".into(), json!({"target":child}));
        authored.entities.insert(EXTERNAL.into(), external);
        fixture.write(FIRST_SCENE, &authored);
        let error = fixture.prepare().unwrap_err();
        assert_eq!(error.code, "change_prefab_conflict");
        assert!(
            error.details["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|cause| cause["path"].as_str().unwrap().contains("test.target"))
        );
    }

    #[test]
    fn no_instances_and_semantically_current_instances_are_explicit_noops() {
        let fixture = Fixture::new(0, 0);
        assert_eq!(
            fixture.prepare().unwrap_err().details["reason"],
            "no_instances"
        );
        fixture.write(SECOND_SCENE, &fixture.instances(&fixture.new, 1, 1));
        assert_eq!(
            fixture.prepare().unwrap_err().details["reason"],
            "already_current"
        );
        let mut source = scene(&fixture.new);
        source
            .entities
            .get_mut(ROOT)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"][1] = json!(2.0);
        assert_eq!(
            prefab_revision(&fixture.new),
            prefab_revision(&template(&source))
        );
        // Use serde directly: Scene::to_pretty_json canonicalizes number spellings.
        let exact_before = fs::read(fixture.project.root().join(SOURCE)).unwrap();
        fs::write(
            fixture.project.root().join(SOURCE),
            serde_json::to_vec_pretty(&source).unwrap(),
        )
        .unwrap();
        assert_ne!(
            fs::read(fixture.project.root().join(SOURCE)).unwrap(),
            exact_before
        );
        assert_eq!(
            fixture.prepare().unwrap_err().details["reason"],
            "already_current"
        );
        assert!(!fixture.project.root().join(".engine/prefabs").exists());
    }

    #[test]
    fn stale_observations_alias_requests_and_ambiguous_links_never_retarget() {
        let fixture = Fixture::new(1, 0);
        let observed = fixture.observation();
        assert_eq!(
            prepare(&fixture.project, &observed, "prefabs//object.prefab.json")
                .unwrap_err()
                .code,
            "invalid_prefab_source"
        );
        let mut authored = fixture.read(FIRST_SCENE);
        let id = instance(0).id;
        authored
            .entities
            .get_mut(&id)
            .unwrap()
            .components
            .get_mut(PREFAB_INSTANCE)
            .unwrap()["source"] = json!("prefabs//object.prefab.json");
        fixture.write(FIRST_SCENE, &authored);
        assert_eq!(
            prepare(&fixture.project, &observed, SOURCE)
                .unwrap_err()
                .code,
            "stale_query_observation"
        );
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "ambiguous_prefab_source"
        ));
        authored
            .entities
            .get_mut(&id)
            .unwrap()
            .components
            .get_mut(PREFAB_INSTANCE)
            .unwrap()["source"] = Value::Null;
        fixture.write(FIRST_SCENE, &authored);
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "ambiguous_prefab_source"
        ));
    }

    #[test]
    fn instance_and_archive_budgets_are_admitted_before_expensive_work() {
        let fixture = Fixture::new(MAX_INSTANCES + 1, 0);
        fs::remove_file(fixture.archive_path(&fixture.old)).unwrap();
        assert_eq!(fixture.prepare().unwrap_err().code, "change_limit");
        fixture.archive(&fixture.old);
        let registry = engine_runtime::application_registry().unwrap();
        let revision = prefab_revision(&fixture.old);
        let mut cache = Archives::default();
        assert!(
            cache
                .get(fixture.project.root(), &revision, &registry)
                .unwrap()
                .is_ok()
        );
        let bytes = cache.bytes;
        fs::remove_file(fixture.archive_path(&fixture.old)).unwrap();
        assert!(
            cache
                .get(fixture.project.root(), &revision, &registry)
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            cache.bytes, bytes,
            "shared baselines are read and decoded once"
        );
        fixture.archive(&fixture.old);
        let mut full = Archives {
            bytes: MAX_ARCHIVE_BYTES - 1,
            ..Default::default()
        };
        assert_eq!(
            full.get(fixture.project.root(), &revision, &registry)
                .err()
                .unwrap()
                .code,
            "change_limit"
        );
    }

    #[test]
    fn conflicts_and_summaries_disclose_bounded_coverage() {
        let fixture = Fixture::new(33, 0);
        fs::remove_file(fixture.archive_path(&fixture.old)).unwrap();
        let error = fixture.prepare().unwrap_err();
        assert_eq!(error.details["conflict_count"], 33);
        assert_eq!(error.details["retained_conflicts"], 32);
        assert_eq!(error.details["omitted_conflicts"], 1);
        assert_eq!(error.details["truncated"], true);
        fixture.archive(&fixture.old);
        let mut prepared = fixture.prepare().unwrap();
        let summary = prepared.report.summary();
        assert_eq!(summary["instances"].as_array().unwrap().len(), 32);
        assert_eq!(summary["omitted_instances"], 1);
        assert_eq!(
            summary["full_report_sha256"],
            engine_core::canonical_hash(&serde_json::to_value(&prepared.report).unwrap()).unwrap()
        );
        for row in &mut prepared.report.instances {
            row.scene = "\u{1}".repeat(1024);
        }
        let summary = prepared.report.summary();
        assert!(summary["instances"].as_array().unwrap().len() < MAX_RETAINED_ROWS);
        assert_eq!(summary["truncated"], true);
        assert!(serde_json::to_vec(&summary).unwrap().len() < MAX_SUMMARY_INSTANCE_BYTES + 4096);

        let huge = CliError::new(
            "large",
            "\u{0}".repeat(300000),
            json!({"diagnostics":["x".repeat(300000)]}),
        );
        let cause = Cause::error(&huge);
        assert!(cause.truncated && cause.details_omitted);
        assert_eq!(
            cause.original_sha256,
            digest(&serde_json::to_vec(&huge).unwrap())
        );
        let mut conflicts = Conflicts::default();
        for _ in 0..33 {
            conflicts.push(&"\u{0}".repeat(1024), &instance(0).id, cause.clone());
        }
        let error = conflicts.require_empty(SOURCE).unwrap_err();
        let encoded = serde_json::to_vec(&json!({"content":[{"type":"text","text":serde_json::to_string(&error).unwrap()}],"structuredContent":error})).unwrap();
        assert!(encoded.len() < engine_cli::changes::MAX_REPORT_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn archive_files_and_ancestors_cannot_be_symlinks() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new(1, 0);
        let archive = fixture.archive_path(&fixture.old);
        let bytes = fs::read(&archive).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("archive.json");
        fs::write(&target, &bytes).unwrap();
        fs::remove_file(&archive).unwrap();
        symlink(&target, &archive).unwrap();
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "prefab_archive_corrupt"
        ));
        fs::remove_file(&archive).unwrap();
        let history = archive.parent().unwrap();
        fs::remove_dir(history).unwrap();
        fs::write(outside.path().join(archive.file_name().unwrap()), &bytes).unwrap();
        symlink(outside.path(), history).unwrap();
        assert!(has_conflict(
            &fixture.prepare().unwrap_err(),
            "prefab_archive_corrupt"
        ));
        assert_eq!(fs::read(target).unwrap(), bytes);
    }

    const ROOM_SOURCE: &str = "prefabs/room.prefab.json";
    const VARIANT_SOURCE: &str = "prefabs/variant.prefab.json";
    const ROOM_TEMPLATE: &str = "86000000-0000-4000-8000-000000000000";
    const ROOM_ROOT: &str = "86000000-0000-4000-8000-000000000001";
    const NESTED_SLOT: &str = "86000000-0000-4000-8000-000000000002";
    const VARIANT_TEMPLATE: &str = "87000000-0000-4000-8000-000000000000";

    fn source_revision(source: &engine_features::PrefabSource) -> String {
        engine_features::prefab_source_revision(source).unwrap()
    }

    fn room_source(child: &engine_features::PrefabSource) -> engine_features::PrefabSource {
        serde_json::from_value(json!({"schema_version":1,"id":ROOM_TEMPLATE,"label":"Room",
        "entities":{ROOM_ROOT:entity("Room root",None)},"composition":{
            "nested":[{"id":NESTED_SLOT,"source":{"path":SOURCE,"revision":source_revision(child)},
                "parent":ROOM_ROOT}],
            "parameters":{"offset":{"kind":"number","default":0,"minimum":0,"maximum":20,
                "bindings":[{"entity":ROOM_ROOT,"component":"engine.transform3d@1","path":"/translation/0"}]}}
        }})).unwrap()
    }

    fn variant_source(room: &engine_features::PrefabSource) -> engine_features::PrefabSource {
        serde_json::from_value(json!({"schema_version":1,"id":VARIANT_TEMPLATE,"label":"Room variant",
        "entities":{},"composition":{"base":{"path":ROOM_SOURCE,"revision":source_revision(room)}}})).unwrap()
    }

    fn resolve_sources(sources: &[(&str, &engine_features::PrefabSource)]) -> ResolvedPrefab {
        let pinned = sources
            .iter()
            .map(|(path, source)| {
                (
                    path.to_string(),
                    engine_features::PinnedPrefabSource {
                        revision: source_revision(source),
                        source: (*source).clone(),
                    },
                )
            })
            .collect();
        engine_features::resolve_prefab(
            VARIANT_SOURCE,
            &pinned,
            &engine_runtime::application_registry().unwrap(),
        )
        .unwrap()
    }

    fn write_source(fixture: &Fixture, path: &str, source: &engine_features::PrefabSource) {
        fs::write(
            fixture.project.root().join(path),
            serde_json::to_vec_pretty(source).unwrap(),
        )
        .unwrap();
    }

    fn archive_source(fixture: &Fixture, source: &engine_features::PrefabSource) {
        let directory = fixture.project.root().join(".engine/prefabs/sources");
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join(format!("{}.json", source_revision(source))),
            serde_json::to_vec_pretty(source).unwrap(),
        )
        .unwrap();
    }

    struct CompositionFixture {
        fixture: Fixture,
        child: engine_features::PrefabSource,
        room: engine_features::PrefabSource,
        variant: engine_features::PrefabSource,
    }

    impl CompositionFixture {
        fn new() -> Self {
            let fixture = Fixture::new(0, 0);
            let child = fixture.old.clone().into();
            let room = room_source(&child);
            let variant = variant_source(&room);
            let resolved = resolve_sources(&[
                (SOURCE, &child),
                (ROOM_SOURCE, &room),
                (VARIANT_SOURCE, &variant),
            ]);
            for (path, source) in [
                (SOURCE, &child),
                (ROOM_SOURCE, &room),
                (VARIANT_SOURCE, &variant),
            ] {
                write_source(&fixture, path, source);
                archive_source(&fixture, source);
            }
            let instance = PrefabInstance {
                id: instance(0).id,
                template_id: VARIANT_TEMPLATE.into(),
                parent: None,
                transform: Transform::default(),
                source: Some(VARIANT_SOURCE.into()),
                overrides: vec![PrefabOverride::SetLabel {
                    entity: ROOM_ROOT.into(),
                    label: "Explicit room name".into(),
                }],
            };
            let expanded = engine_features::expand_resolved_prefab(
                &resolved,
                &instance,
                &BTreeMap::from([("offset".into(), json!(7))]),
                &engine_runtime::application_registry().unwrap(),
            )
            .unwrap();
            let mut authored = fixture.read(FIRST_SCENE);
            authored.entities = expanded.expansion.entities;
            fixture.write(FIRST_SCENE, &authored);
            Self {
                fixture,
                child,
                room,
                variant,
            }
        }

        fn repin_child(
            &self,
        ) -> (
            engine_features::PrefabSource,
            engine_features::PrefabSource,
            engine_features::PrefabSource,
        ) {
            let child = self.fixture.new.clone().into();
            let room = room_source(&child);
            let variant = variant_source(&room);
            for (path, source) in [
                (SOURCE, &child),
                (ROOM_SOURCE, &room),
                (VARIANT_SOURCE, &variant),
            ] {
                write_source(&self.fixture, path, source);
            }
            (child, room, variant)
        }
    }

    #[test]
    fn child_updates_do_not_silently_advance_transitive_parent_pins() {
        let fixture = CompositionFixture::new();
        write_source(
            &fixture.fixture,
            SOURCE,
            &fixture.fixture.new.clone().into(),
        );
        let before = fs::read(fixture.fixture.project.root().join(FIRST_SCENE)).unwrap();
        let error = fixture.fixture.prepare().unwrap_err();
        assert_eq!(error.code, "change_prefab_noop");
        assert_eq!(error.details["reason"], "pinned_dependencies_unchanged");
        let row = &error.details["prefab_rebase"]["instances"][0];
        assert_eq!(row["selection"], "recorded_and_current_dependency");
        assert_eq!(row["root_source"], VARIANT_SOURCE);
        assert_eq!(
            row["selected_dependency_revisions_before"],
            json!([source_revision(&fixture.child)])
        );
        assert_eq!(
            row["selected_dependency_revisions_before"],
            row["selected_dependency_revisions_after"]
        );
        assert_eq!(
            fs::read(fixture.fixture.project.root().join(FIRST_SCENE)).unwrap(),
            before
        );
    }

    #[test]
    fn transitive_rollout_preserves_parameters_explicit_overrides_and_complete_guards() {
        let fixture = CompositionFixture::new();
        let before = fixture.fixture.read(FIRST_SCENE);
        let (child, _, _) = fixture.repin_child();
        let prepared = fixture.fixture.prepare().unwrap();
        assert_eq!(
            prepared.read_set.len(),
            5,
            "All three sources and both scenes remain guarded"
        );
        assert_eq!(prepared.writes.len(), 1);
        let after = prepared.writes[FIRST_SCENE].as_ref().unwrap();
        let id = instance(0).id;
        let before_link: PrefabLink =
            serde_json::from_value(before.entities[&id].components[PREFAB_INSTANCE].clone())
                .unwrap();
        let after_link: PrefabLink =
            serde_json::from_value(after.entities[&id].components[PREFAB_INSTANCE].clone())
                .unwrap();
        for (local, world) in &before_link.entity_map {
            assert_eq!(after_link.entity_map[local], *world);
        }
        let root = &after.entities[&after_link.entity_map[ROOM_ROOT]];
        assert_eq!(root.label, "Explicit room name");
        assert_eq!(root.components["engine.transform3d@1"]["translation"][0], 7);
        let metadata: PrefabCompositionLink =
            serde_json::from_value(after.entities[&id].components[PREFAB_COMPOSITION].clone())
                .unwrap();
        assert_eq!(
            metadata.parameters,
            BTreeMap::from([("offset".into(), json!(7))])
        );
        assert_eq!(metadata.overrides.len(), 1);
        let report = prepared.report.summary();
        let row = &report["instances"][0];
        assert_eq!(report["matched_instances"], 1);
        assert_eq!(row["entities_added"], 1);
        assert_eq!(row["parameters"], 1);
        assert_eq!(
            row["overrides"], 1,
            "Generated parameter writes are not explicit overrides"
        );
        assert_eq!(
            row["selected_dependency_revisions_after"],
            json!([source_revision(&child)])
        );
        assert_eq!(row["previous_document_revision"], Value::Null);
    }

    #[test]
    fn recorded_closure_selects_removed_dependencies_and_rejects_changed_parameter_contracts() {
        let fixture = CompositionFixture::new();
        let mut room = fixture.room.clone();
        room.composition.as_mut().unwrap().nested.clear();
        let variant = variant_source(&room);
        write_source(&fixture.fixture, ROOM_SOURCE, &room);
        write_source(&fixture.fixture, VARIANT_SOURCE, &variant);
        let prepared = fixture.fixture.prepare().unwrap();
        let row = &prepared.report.summary()["instances"][0];
        assert_eq!(row["selection"], "recorded_dependency");
        assert_eq!(row["selected_dependency_revisions_after"], json!([]));
        assert!(row["entities_removed"].as_u64().unwrap() >= 3);

        room.composition.as_mut().unwrap().parameters.clear();
        write_source(&fixture.fixture, ROOM_SOURCE, &room);
        write_source(&fixture.fixture, VARIANT_SOURCE, &variant_source(&room));
        let error = fixture.fixture.prepare().unwrap_err();
        assert_eq!(error.code, "change_prefab_conflict");
        assert!(
            error.details["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|error| error["code"].as_str().unwrap().contains("parameter")),
            "{error:?}"
        );
    }

    #[test]
    fn changed_dependency_stales_original_observation_and_lost_pinned_history_never_rebases() {
        let fixture = CompositionFixture::new();
        let observed = fixture.fixture.observation();
        fixture.repin_child();
        assert_eq!(
            prepare(&fixture.fixture.project, &observed, SOURCE)
                .unwrap_err()
                .code,
            "stale_query_observation"
        );
        let archive = fixture.fixture.project.root().join(format!(
            ".engine/prefabs/sources/{}.json",
            source_revision(&fixture.variant)
        ));
        fs::remove_file(&archive).unwrap();
        let before = fs::read(fixture.fixture.project.root().join(FIRST_SCENE)).unwrap();
        let error = fixture.fixture.prepare().unwrap_err();
        assert_eq!(error.code, "change_prefab_conflict");
        assert_eq!(
            fs::read(fixture.fixture.project.root().join(FIRST_SCENE)).unwrap(),
            before
        );
        assert!(!archive.exists(), "Preparation must not recreate history");
    }

    fn matching_generations_application() -> Result<EngineBuilder, String> {
        let mut builder = application()?;
        builder.model_registry_mut().register_scene_validator(
            "test.prefab_generation",
            |scene| {
                let generations: std::collections::BTreeSet<_> = scene
                    .entities
                    .values()
                    .filter_map(|entity| entity.components.get(PREFAB_INSTANCE))
                    .filter_map(|link| link.get("template_revision").and_then(Value::as_str))
                    .collect();
                if generations.len() > 1 {
                    vec![Diagnostic::new(
                        "mixed_prefab_generations",
                        "/entities",
                        "Placed instances must share a generation",
                    )]
                } else {
                    Vec::new()
                }
            },
        )?;
        Ok(builder)
    }

    #[test]
    fn independent_roots_validate_after_the_complete_scene_is_assembled() {
        let fixture = Fixture::with_application(2, 0, matching_generations_application);
        let prepared = fixture.prepare().unwrap();
        let after = prepared.writes[FIRST_SCENE].as_ref().unwrap();
        for entity in after.entities.values() {
            if let Some(link) = entity.components.get(PREFAB_INSTANCE) {
                assert_eq!(link["template_revision"], prefab_revision(&fixture.new));
            }
        }
        assert_eq!(prepared.report.summary()["rebased_instances"], 2);
    }

    #[test]
    fn historical_flat_reports_keep_their_exact_semantic_identity() {
        let fixture = Fixture::new(1, 0);
        let prepared = fixture.prepare().unwrap();
        let mut historical = serde_json::to_value(&prepared.report).unwrap();
        for row in historical["instances"].as_array_mut().unwrap() {
            for field in [
                "root_source",
                "previous_source_revision",
                "source_revision",
                "selection",
                "dependencies_before",
                "dependencies_after",
                "selected_dependency_revisions_before",
                "selected_dependency_revisions_after",
                "parameters",
            ] {
                row.as_object_mut().unwrap().remove(field);
            }
        }
        let decoded: PrefabRebaseReport = serde_json::from_value(historical.clone()).unwrap();
        assert_eq!(
            engine_core::canonical_hash(&decoded).unwrap(),
            engine_core::canonical_hash(&historical).unwrap()
        );
        assert_eq!(serde_json::to_value(decoded).unwrap(), historical);
    }

    #[test]
    fn current_closure_selects_legacy_instances_that_gain_a_nested_dependency() {
        let fixture = Fixture::new(0, 0);
        let child: engine_features::PrefabSource = fixture.new.clone().into();
        let flat_room = PrefabTemplate {
            schema_version: 1,
            id: ROOM_TEMPLATE.into(),
            label: "Room".into(),
            entities: BTreeMap::from([(ROOM_ROOT.into(), entity("Room root", None))]),
        };
        fixture.archive(&flat_room);
        let instance = PrefabInstance {
            id: instance(0).id,
            template_id: ROOM_TEMPLATE.into(),
            parent: None,
            transform: Transform::default(),
            source: Some(ROOM_SOURCE.into()),
            overrides: vec![PrefabOverride::SetLabel {
                entity: ROOM_ROOT.into(),
                label: "Legacy room override".into(),
            }],
        };
        let expansion = expand_prefab(
            &flat_room,
            &instance,
            &engine_runtime::application_registry().unwrap(),
        )
        .unwrap();
        let original_map = expansion.entity_map.clone();
        let mut authored = fixture.read(FIRST_SCENE);
        authored.entities = expansion.entities;
        fixture.write(FIRST_SCENE, &authored);
        write_source(&fixture, ROOM_SOURCE, &room_source(&child));
        let prepared = fixture.prepare().unwrap();
        let after = prepared.writes[FIRST_SCENE].as_ref().unwrap();
        let link: PrefabLink = serde_json::from_value(
            after.entities[&instance.id].components[PREFAB_INSTANCE].clone(),
        )
        .unwrap();
        assert_eq!(link.entity_map[ROOM_ROOT], original_map[ROOM_ROOT]);
        assert_eq!(
            after.entities[&link.entity_map[ROOM_ROOT]].label,
            "Legacy room override"
        );
        assert!(
            after.entities[&instance.id]
                .components
                .contains_key(PREFAB_COMPOSITION)
        );
        let row = &prepared.report.summary()["instances"][0];
        assert_eq!(row["selection"], "current_dependency");
        assert_eq!(row["selected_dependency_revisions_before"], json!([]));
        assert_eq!(
            row["selected_dependency_revisions_after"],
            json!([source_revision(&child)])
        );
    }
}

mod changes_coordinator_tests {

    use engine_cli::changes::record::*;
    use engine_cli::changes::*;
    use engine_cli::project::Project;

    use engine_cli::store::digest;
    use engine_cli::transaction::TransactionRequest;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    // Coordinator crashes never repeat admitted callbacks or hide a durable source
    // transaction behind failures in the auxiliary experiment receipt store.

    use engine_cli::{store::catalog_revision, transaction::DocumentGuard};
    use std::fs;

    const SCENE: &str = "main.scene.json";

    fn fixture() -> (tempfile::TempDir, Project) {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene(SCENE, "empty").unwrap();
        (directory, project)
    }

    #[test]
    fn selected_application_pin_requires_the_executing_authoring_worker() {
        require_current_application(&std::env::current_exe().unwrap()).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let selected = directory.path().join("newly-selected-worker");
        fs::write(&selected, b"a different compiled application").unwrap();
        assert_eq!(
            require_current_application(&selected).unwrap_err().code,
            "change_build_conflict"
        );
    }

    fn publish_request() -> ChangeRequest {
        ChangeRequest::Publish {
            candidate_id: "1".repeat(64),
            evaluation_id: "2".repeat(64),
            request_id: "committed-publish".into(),
        }
    }

    fn committed(project: &Project) -> Value {
        let bytes = fs::read(project.root().join(SCENE)).unwrap();
        let mut scene: engine_model::Scene = serde_json::from_slice(&bytes).unwrap();
        scene.label = "Published candidate".into();
        project
            .transaction(TransactionRequest::ApplyContent {
                request_id: "committed-publish".into(),
                validation_catalog: catalog_revision(),
                read_set: BTreeMap::from([(
                    SCENE.into(),
                    DocumentGuard {
                        document_id: scene.id.clone(),
                        revision: Some(digest(&bytes)),
                    },
                )]),
                writes: BTreeMap::from([(
                    SCENE.into(),
                    Some(engine_cli::wire_value(&scene).unwrap()),
                )]),
                world_roots: vec![],
                request_context_digest: Some(
                    engine_core::canonical_hash(&publish_request()).unwrap(),
                ),
                query_observation: None,
            })
            .unwrap()
    }

    fn externally_change_scene(project: &Project) -> Vec<u8> {
        let path = project.root().join(SCENE);
        let mut scene: engine_model::Scene =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        scene.label = "Later unrelated edit".into();
        let bytes = serde_json::to_vec_pretty(&scene).unwrap();
        fs::write(path, &bytes).unwrap();
        bytes
    }

    #[test]
    fn full_auxiliary_store_retains_committed_publication_and_exact_transaction_replay() {
        let (_directory, project) = fixture();
        let receipt = committed(&project);
        let expected = publication(&"1".repeat(64), &"2".repeat(64), receipt.clone());
        {
            let records = Records::open(project.root()).unwrap();
            for index in 0..512 {
                fs::write(records.path("bundles", &format!("filler-{index}")), b"{}").unwrap();
            }
            let result = record_publication(
                &records,
                "committed-publish",
                &engine_core::canonical_hash(&publish_request()).unwrap(),
                expected.clone(),
            );
            assert_eq!(result["status"], "published");
            assert_eq!(result["transaction"], receipt);
            assert_eq!(
                result["receipt_recording"]["cause"]["code"],
                "change_storage_limit"
            );
        }
        let later = externally_change_scene(&project);
        let retry = project.change(publish_request()).unwrap();
        assert_eq!(retry["status"], "published");
        assert_eq!(retry["transaction"], receipt);
        assert_eq!(fs::read(project.root().join(SCENE)).unwrap(), later);
        for entry in fs::read_dir(project.root().join(".engine/changes/bundles")).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        assert_eq!(project.change(publish_request()).unwrap(), expected);
        assert_eq!(project.change(publish_request()).unwrap(), expected);
    }

    #[test]
    fn corrupt_auxiliary_receipt_cannot_hide_a_committed_transaction_or_change_its_context() {
        let (_directory, project) = fixture();
        let receipt = committed(&project);
        {
            let records = Records::open(project.root()).unwrap();
            fs::write(
                records.path("receipts", &digest(b"committed-publish")),
                b"{}",
            )
            .unwrap();
        }
        let later = externally_change_scene(&project);
        let retry = project.change(publish_request()).unwrap();
        assert_eq!(retry["status"], "published");
        assert_eq!(retry["transaction"], receipt);
        assert_eq!(
            retry["receipt_recording"]["cause"]["code"],
            "change_corrupt"
        );
        assert_eq!(fs::read(project.root().join(SCENE)).unwrap(), later);
        let altered = ChangeRequest::Publish {
            candidate_id: "3".repeat(64),
            evaluation_id: "2".repeat(64),
            request_id: "committed-publish".into(),
        };
        assert_eq!(
            project.change(altered).unwrap_err().code,
            "request_id_conflict"
        );
    }

    #[test]
    fn interrupted_evaluation_retry_returns_admission_without_loading_or_running_candidate() {
        let (_directory, project) = fixture();
        let request = ChangeRequest::Evaluate {
            candidate_id: "4".repeat(64),
            request_id: "interrupted".into(),
        };
        let hash = engine_core::canonical_hash(&request).unwrap();
        let admission = evaluation_admission(&"4".repeat(64), "interrupted");
        {
            let records = Records::open(project.root()).unwrap();
            records
                .save_receipt("interrupted", &hash, &admission)
                .unwrap();
        }
        // There is intentionally no candidate artifact or executable. Re-entering
        // evaluation would fail its lookup; a replay returns the recorded admission.
        assert_eq!(project.change(request).unwrap(), admission);
        let records = Records::open(project.root()).unwrap();
        let completed = json!({"candidate_id":"4".repeat(64),"status":"failed","passed":false,
        "interrupted":false,"failure":{"code":"change_evidence_limit"}});
        records
            .finish_evaluation("interrupted", &hash, &admission, &completed)
            .unwrap();
        assert_eq!(
            records.receipt("interrupted", &hash).unwrap(),
            Some(completed)
        );
        assert_eq!(
            records
                .finish_evaluation("interrupted", &hash, &admission, &json!({}))
                .unwrap_err()
                .code,
            "change_corrupt"
        );
    }

    #[test]
    fn full_store_preserves_evaluation_admission_and_corrupt_receipt_shapes_are_rejected() {
        let (_directory, project) = fixture();
        let records = Records::open(project.root()).unwrap();
        let hash = "a".repeat(64);
        let admission = evaluation_admission(&"4".repeat(64), "interrupted");
        records
            .save_receipt("interrupted", &hash, &admission)
            .unwrap();
        for index in 0..511 {
            fs::write(records.path("bundles", &format!("filler-{index}")), b"{}").unwrap();
        }
        assert_eq!(
            records
                .finish_evaluation("interrupted", &hash, &admission, &json!({"passed":true}))
                .unwrap_err()
                .code,
            "change_storage_limit"
        );
        assert_eq!(
            records.receipt("interrupted", &hash).unwrap(),
            Some(admission)
        );
        let payload = json!({"request_digest":hash});
        let malformed =
            json!({"sha256":digest(&serde_json::to_vec(&payload).unwrap()),"payload":payload});
        fs::write(
            records.path("receipts", &digest(b"malformed")),
            serde_json::to_vec(&malformed).unwrap(),
        )
        .unwrap();
        assert_eq!(
            records.receipt("malformed", &hash).unwrap_err().code,
            "change_corrupt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_pin_retry_finishes_permissions_after_an_interrupted_copy() {
        use std::os::unix::fs::PermissionsExt;
        let (_directory, project) = fixture();
        let records = Records::open(project.root()).unwrap();
        let source = project.root().join("source-executable");
        fs::write(&source, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
        let (pinned, _) = records.pin_executable(&source).unwrap();
        fs::set_permissions(&pinned, fs::Permissions::from_mode(0o600)).unwrap();
        records.pin_executable(&source).unwrap();
        assert_eq!(
            fs::metadata(pinned).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

mod changes_suite_coordinator_tests {

    use engine_cli::changes::types::*;
    use engine_cli::changes::*;
    use engine_cli::project::Project;

    use engine_cli::transaction::PreparedChangeOverlay;
    use serde_json::json;
    use std::collections::BTreeMap;

    // The coordinator cannot replace project regressions with caller-selected
    // checks, refresh their observations, or reread live tests during evaluation.

    use engine_cli::{query::ProjectObservation, transaction::DocumentGuard};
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
        let manifest = engine_cli::toolchain::Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "Suite coordinator".into(),
            entry_scene: SCENE.into(),
            game_crate: "game".into(),
            engine_path: "../..".into(),
            engine_git: None,
            tests: paths,
            build: Default::default(),
            limits: Default::default(),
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
}

mod changes_jobs_tests {
    use engine_cli::CliError;
    use engine_cli::changes::jobs::storage;
    use engine_cli::changes::jobs::*;
    use engine_cli::changes::record::*;

    use engine_cli::changes::{Candidate, ChangeRequest, Evaluation};
    use engine_cli::project::Project;
    use engine_cli::store::digest;

    use serde_json::{Value, json};

    // Durable controls fence delayed runners; recovery reuses committed evidence
    // without invoking a worker for a side whose outcome is already known or lost.

    use engine_cli::{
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
                project_id: engine_cli::changes::project_id(&project),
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
            project_id: engine_cli::changes::project_id(project),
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
        let result =
            engine_cli::changes::run_job_worker(fixture.project.root(), &fixture.job_id, 1)
                .unwrap();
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
        let result =
            engine_cli::changes::run_job_worker(fixture.project.root(), &fixture.job_id, 1)
                .unwrap();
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
        let result =
            engine_cli::changes::run_job_worker(fixture.project.root(), &fixture.job_id, 1)
                .unwrap();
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
        let result =
            engine_cli::changes::run_job_worker(fixture.project.root(), &fixture.job_id, 1)
                .unwrap();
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
        let result =
            engine_cli::changes::run_job_worker(fixture.project.root(), &fixture.job_id, 1)
                .unwrap();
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
                    fs::remove_file(
                        records.path("runs", &job.runs[1].as_ref().unwrap().artifact_id),
                    )
                    .unwrap();
                } else {
                    // Same candidate, wrong side: an authentic blob must still be
                    // authenticated against the particular slot being finalized.
                    job.runs[1].as_mut().unwrap().artifact_id =
                        job.runs[0].as_ref().unwrap().artifact_id.clone();
                }
            });
            assert!(
                engine_cli::changes::run_job_worker(fixture.project.root(), &fixture.job_id, 1)
                    .is_err()
            );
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
        use engine_cli::debug::process::{WorkerControl, invoke_controlled};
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
}

mod changes_suite_tests {
    use engine_cli::CliError;

    use engine_cli::changes::suite::*;

    use engine_cli::regression_suite::bound_diagnostic;

    use serde_json::json;

    use std::path::Path;

    use engine_cli::{
        regression_suite::{MAX_DIAGNOSTIC_BYTES, MAX_SUITE_BYTES},
        store::digest,
        toolchain::Manifest,
    };
    use serde_json::Value;
    use std::fs;

    fn fixture(tests: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("tests")).unwrap();
        write_manifest(root.path(), tests);
        for path in tests {
            fs::write(root.path().join(path), scenario(2).to_string()).unwrap();
        }
        root
    }

    fn write_manifest(root: &Path, tests: &[&str]) {
        let manifest = Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "Suite fixture".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: "../..".into(),
            engine_git: None,
            tests: tests.iter().map(|path| (*path).into()).collect(),
            build: Default::default(),
            limits: Default::default(),
        };
        fs::write(
            root.join("engine.toml"),
            toml::to_string(&manifest).unwrap(),
        )
        .unwrap();
    }

    fn scenario(ticks: u32) -> Value {
        json!({"path":"main.scene.json","ticks":ticks,"assertions":[{"path":"/tick","op":"eq","value":ticks}]})
    }

    #[test]
    fn discovery_is_read_only_compact_and_binds_the_canonical_project() {
        let root = fixture(&["tests/first.json", "tests/second.json"]);
        let pin = observe(root.path()).unwrap();
        let summary = pin.summary();
        assert_eq!(summary["case_count"], 2);
        assert_eq!(summary["total_ticks"], 4);
        assert_eq!(summary["cases"][0]["name"], "project/1");
        assert_eq!(summary["cases"][0]["path"], "tests/first.json");
        assert!(summary["cases"][0].get("actions").is_none());
        assert!(!root.path().join(".engine").exists());
        assert_eq!(
            observe(&root.path().join(".")).unwrap().suite_id,
            pin.suite_id
        );
        let other = fixture(&["tests/first.json", "tests/second.json"]);
        assert_ne!(observe(other.path()).unwrap().suite_id, pin.suite_id);
        pin.verify_current(root.path()).unwrap();
    }

    #[test]
    fn exact_bytes_order_and_manifest_absence_participate_in_identity() {
        let root = fixture(&["tests/first.json", "tests/second.json"]);
        let original = observe(root.path()).unwrap();
        fs::write(
            root.path().join("tests/first.json"),
            format!("{}\n", scenario(2)),
        )
        .unwrap();
        let whitespace = observe(root.path()).unwrap();
        assert_ne!(original.suite_id, whitespace.suite_id);
        assert_eq!(
            original.verify_current(root.path()).unwrap_err().code,
            "change_suite_conflict"
        );
        write_manifest(root.path(), &["tests/second.json", "tests/first.json"]);
        let reordered = observe(root.path()).unwrap();
        assert_ne!(whitespace.suite_id, reordered.suite_id);
        let manifest_path = root.path().join("engine.toml");
        let source = fs::read_to_string(&manifest_path).unwrap();
        fs::write(&manifest_path, format!("{source}\n# retained comment\n")).unwrap();
        assert_ne!(observe(root.path()).unwrap().suite_id, reordered.suite_id);
        fs::remove_file(manifest_path).unwrap();
        let legacy = observe(root.path()).unwrap();
        assert_eq!(legacy.summary()["mode"], "legacy");
        assert!(legacy.cases(5000).unwrap().is_empty());
        write_manifest(root.path(), &[]);
        let empty = observe(root.path()).unwrap();
        assert_ne!(legacy.suite_id, empty.suite_id);
        assert_eq!(empty.summary()["mode"], "project");
        assert!(empty.cases(5000).unwrap().is_empty());
    }

    #[test]
    fn invalid_current_sources_are_conflicts_and_never_refreshed_pins() {
        let root = fixture(&["tests/case.json"]);
        let pin = observe(root.path()).unwrap();
        let original_id = pin.suite_id.clone();
        fs::write(root.path().join("tests/case.json"), "{").unwrap();
        let error = pin.verify_current(root.path()).unwrap_err();
        assert_eq!(error.code, "change_suite_conflict");
        assert_eq!(error.details["cause"]["code"], "invalid_change_suite");
        fs::remove_file(root.path().join("tests/case.json")).unwrap();
        assert_eq!(
            pin.verify_current(root.path()).unwrap_err().code,
            "change_suite_conflict"
        );
        assert_eq!(pin.suite_id, original_id);
    }

    #[test]
    fn diagnostic_bounds_preserve_successful_pins_and_ordinary_errors_exactly() {
        let root = fixture(&["tests/case.json"]);
        assert_eq!(
            serde_json::to_vec(&observe_sources(root.path()).unwrap()).unwrap(),
            serde_json::to_vec(&observe(root.path()).unwrap()).unwrap(),
        );
        fs::write(root.path().join("tests/case.json"), "{").unwrap();
        let original = observe_sources(root.path()).unwrap_err();
        let project = engine_cli::project::Project::open(root.path()).unwrap();
        let error = project
            .change(engine_cli::changes::ChangeRequest::Suite)
            .unwrap_err();
        assert_eq!(
            serde_json::to_vec(&error).unwrap(),
            serde_json::to_vec(&original).unwrap(),
        );
        assert!(!root.path().join(".engine").exists());
    }

    #[test]
    fn oversized_source_diagnostics_are_bounded_through_public_and_mcp_discovery() {
        for source_kind in [
            "scenario_key",
            "manifest_key",
            "declared_path",
            "scene_path",
        ] {
            let root = fixture(&["tests/case.json"]);
            let pin = observe(root.path()).unwrap();
            let large_token = "x".repeat(300_000);
            match source_kind {
                "scenario_key" => {
                    let mut value = scenario(2);
                    value[format!("unexpected_{large_token}")] = Value::Null;
                    fs::write(root.path().join("tests/case.json"), value.to_string()).unwrap();
                }
                "manifest_key" => {
                    let path = root.path().join("engine.toml");
                    let original = fs::read_to_string(&path).unwrap();
                    fs::write(
                        path,
                        format!("{original}\nunexpected_{large_token} = true\n"),
                    )
                    .unwrap();
                }
                "declared_path" => write_manifest(root.path(), &[&format!("../{large_token}")]),
                "scene_path" => {
                    let mut value = scenario(2);
                    value["path"] = json!(format!("../{large_token}"));
                    fs::write(root.path().join("tests/case.json"), value.to_string()).unwrap();
                }
                _ => unreachable!(),
            }
            let original = observe_sources(root.path()).unwrap_err();
            let original_bytes = serde_json::to_vec(&original).unwrap();
            assert!(
                original_bytes.len() > engine_cli::changes::MAX_REPORT_BYTES,
                "{source_kind}"
            );

            let project = engine_cli::project::Project::open(root.path()).unwrap();
            let error = project
                .change(engine_cli::changes::ChangeRequest::Suite)
                .unwrap_err();
            assert_eq!(error.code, original.code);
            assert_eq!(error.message, original.message);
            assert_eq!(error.details["truncated"], true);
            assert_eq!(error.details["original_bytes"], original_bytes.len());
            assert_eq!(error.details["original_sha256"], digest(&original_bytes));
            if matches!(source_kind, "scenario_key" | "manifest_key") {
                assert_eq!(error.details["path"], original.details["path"]);
            }
            assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_DIAGNOSTIC_BYTES);
            let envelope = json!({"ok":false,"error":error});
            assert!(
                serde_json::to_vec_pretty(&envelope).unwrap().len()
                    < engine_cli::changes::MAX_REPORT_BYTES
            );

            let mut mcp = engine_cli::mcp::McpAdapter::new(root.path(), root.path()).unwrap();
            mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                "params":{"protocolVersion":"2025-11-25"}}))
                .unwrap();
            mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            let reply = mcp
                .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"engine_change","arguments":{"request":{"operation":"suite"}}}}))
                .unwrap();
            assert_eq!(reply["result"]["isError"], true);
            assert_eq!(reply["result"]["structuredContent"], envelope);
            assert!(
                serde_json::to_vec(&reply).unwrap().len() <= engine_cli::changes::MAX_REPORT_BYTES
            );

            let conflict = pin.verify_current(root.path()).unwrap_err();
            assert_eq!(conflict.code, "change_suite_conflict");
            assert_eq!(conflict.details["cause"], envelope["error"]);
            assert!(
                serde_json::to_vec(&conflict).unwrap().len()
                    <= engine_cli::changes::MAX_REPORT_BYTES
            );
            assert!(!root.path().join(".engine").exists());
        }
    }

    #[test]
    fn oversized_diagnostic_fields_stay_bounded_after_unicode_and_json_escaping() {
        for character in ['界', '🦀', '\0', '"', '\\'] {
            let text = character.to_string().repeat(300_000);
            let path = "\0".repeat(1024);
            let original = CliError::new(&text, &text, json!({"path":path}));
            let original_bytes = serde_json::to_vec(&original).unwrap();
            let error = bound_diagnostic(original);
            assert_eq!(error.code, text.chars().take(128).collect::<String>());
            assert_eq!(error.message, text.chars().take(1024).collect::<String>());
            assert_eq!(error.details["path"], path);
            assert_eq!(error.details["truncated"], true);
            assert_eq!(error.details["original_bytes"], original_bytes.len());
            assert_eq!(error.details["original_sha256"], digest(&original_bytes));
            assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_DIAGNOSTIC_BYTES);
        }
    }

    #[test]
    fn strict_scenario_parsing_rejects_duplicates_unknown_fields_and_invalid_inputs() {
        let root = fixture(&["tests/case.json"]);
        let path = root.path().join("tests/case.json");
        for source in [
            r#"{"path":"main.scene.json","ticks":1,"ticks":2,"assertions":[{"path":"/tick","op":"eq","value":1}]}"#.to_owned(),
            { let mut value = scenario(2); value["unknown"] = json!(true); value.to_string() },
            { let mut value = scenario(2); value["assertions"] = json!([]); value.to_string() },
            { let mut value = scenario(2); value["seed"] = json!(u64::from(u32::MAX) + 1); value.to_string() },
            { let mut value = scenario(0); value["actions"] = json!([{"actions":{}}]); value.to_string() },
            { let mut value = scenario(2); value["path"] = json!("./main.scene.json"); value.to_string() },
        ] {
            fs::write(&path, source).unwrap();
            assert!(observe(root.path()).is_err());
        }
    }

    #[test]
    fn declared_assertions_reject_json_numbers_outside_the_wire_contract() {
        let root = fixture(&["tests/case.json"]);
        let path = root.path().join("tests/case.json");
        for operand in ["9007199254740993", "1e20"] {
            // Both operands are valid JSON and fit serde_json's representation,
            // but cannot enter the engine's exact native/Wasm numeric contract.
            let mut value = scenario(2);
            value["assertions"][0]["value"] = serde_json::from_str(operand).unwrap();
            fs::write(&path, value.to_string()).unwrap();
            let error = observe(root.path()).unwrap_err();
            assert_eq!(error.code, "invalid_change", "operand {operand}: {error:?}");
            assert!(!root.path().join(".engine").exists());
        }
    }

    #[test]
    fn declared_cases_and_ticks_are_never_silently_truncated() {
        let paths = (0..9)
            .map(|index| format!("tests/{index}.json"))
            .collect::<Vec<_>>();
        let refs = paths.iter().map(String::as_str).collect::<Vec<_>>();
        let root = fixture(&refs);
        assert_eq!(observe(root.path()).unwrap_err().code, "change_suite_limit");
        write_manifest(root.path(), &["tests/0.json"]);
        fs::write(
            root.path().join("tests/0.json"),
            scenario(10_001).to_string(),
        )
        .unwrap();
        assert_eq!(observe(root.path()).unwrap_err().code, "change_tick_limit");
        write_manifest(
            root.path(),
            &["tests/0.json", "tests/1.json", "tests/2.json"],
        );
        for index in 0..3 {
            fs::write(
                root.path().join(format!("tests/{index}.json")),
                scenario(10_000).to_string(),
            )
            .unwrap();
        }
        assert_eq!(observe(root.path()).unwrap_err().code, "change_tick_limit");
    }

    #[test]
    fn deadlines_do_not_change_the_observed_suite_or_its_assertions() {
        let root = fixture(&["tests/case.json"]);
        let pin = observe(root.path()).unwrap();
        let default = pin.cases(5000).unwrap();
        let long = pin.cases(300_000).unwrap();
        assert_eq!(default[0].timeout_ms, 5000);
        assert_eq!(long[0].timeout_ms, 300_000);
        assert_eq!(
            serde_json::to_value(&default[0].scenario).unwrap(),
            serde_json::to_value(&long[0].scenario).unwrap()
        );
        assert!(pin.cases(99).is_err());
        assert!(pin.cases(300_001).is_err());
        assert_eq!(pin.suite_id, observe(root.path()).unwrap().suite_id);
    }

    #[test]
    fn aliases_duplicate_paths_and_non_files_are_rejected() {
        let root = fixture(&["tests/case.json"]);
        for paths in [
            vec!["tests/case.json", "tests/case.json"],
            vec!["tests//case.json"],
            vec!["tests/./case.json"],
            vec!["../case.json"],
            vec!["tests"],
        ] {
            write_manifest(root.path(), &paths);
            assert!(observe(root.path()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_sources_and_manifest_are_rejected() {
        let root = fixture(&["tests/case.json"]);
        std::os::unix::fs::symlink("case.json", root.path().join("tests/link.json")).unwrap();
        write_manifest(root.path(), &["tests/link.json"]);
        assert!(observe(root.path()).is_err());
        fs::rename(
            root.path().join("engine.toml"),
            root.path().join("real.toml"),
        )
        .unwrap();
        std::os::unix::fs::symlink("real.toml", root.path().join("engine.toml")).unwrap();
        assert!(observe(root.path()).is_err());
    }

    #[test]
    fn complete_identity_payload_is_bounded_including_json_escaping() {
        let root = fixture(&["tests/case.json"]);
        // Source bytes fit the raw budget, while JSON's required escaping of
        // repeated newlines makes the pinned identity exceed its own budget.
        let source = format!("{}{}", scenario(2), "\n".repeat(MAX_SUITE_BYTES / 2));
        fs::write(root.path().join("tests/case.json"), source).unwrap();
        assert_eq!(observe(root.path()).unwrap_err().code, "change_suite_limit");
        fs::write(
            root.path().join("tests/case.json"),
            vec![b' '; MAX_SUITE_BYTES + 1],
        )
        .unwrap();
        assert_eq!(observe(root.path()).unwrap_err().code, "size_limit");
    }
}

mod asset_pipeline_graph_tests {
    use engine_cli::asset_pipeline::graph::*;
    use engine_cli::project::Project;
    use engine_cli::store::digest;
    use engine_model::Scene;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use engine_model::EntityDef;

    const DOCUMENT: &str = "97000000-0000-4000-8000-000000000001";
    const ENTITY: &str = "97000000-0000-4000-8000-000000000002";
    const TEMPLATE: &str = "97000000-0000-4000-8000-000000000003";
    const INSTANCE: &str = "97000000-0000-4000-8000-000000000004";

    fn scene(id: &str) -> Scene {
        Scene {
            schema_version: 1,
            id: id.into(),
            label: "Asset graph fixture".into(),
            entities: BTreeMap::new(),
        }
    }

    fn entity(components: Value) -> EntityDef {
        let mut components: BTreeMap<String, Value> = serde_json::from_value(components).unwrap();
        components.insert(
            "engine.transform3d@1".into(),
            json!(engine_core::Transform::default()),
        );
        EntityDef {
            label: "Asset consumer".into(),
            parent: None,
            components,
        }
    }

    fn write(directory: &Path, path: &str, scene: &Scene) {
        let destination = directory.join(path);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(destination, scene.to_pretty_json().unwrap()).unwrap();
    }

    #[test]
    fn indexes_inactive_scenes_and_dormant_particles_audio_and_prefabs() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let texture = "a".repeat(64);
        let audio = "b".repeat(64);
        let mut dormant = scene(DOCUMENT);
        dormant.entities.insert(
            ENTITY.into(),
            entity(json!({
                "engine.transform3d@1":{},
                "engine.sprite@1":{"texture":texture},
                "engine.particle_emitter@1":{"autoplay":false,"rate_per_second":0,"burst":0,
                    "texture":{"asset":texture,"columns":1,"rows":1,"frame_ticks":1}},
                "engine.audio_mixer@1":{"buses":{"master":{}},"cues":{"sleep~/cue":{
                    "bus":"master","variants":[{"asset":audio,"duration_ticks":60}]}}}
            })),
        );
        write(directory.path(), "scenes/inactive.scene.json", &dormant);
        let mut template = scene(TEMPLATE);
        template.entities.insert(
            ENTITY.into(),
            entity(json!({
                "engine.transform3d@1":{},"engine.sprite@1":{"texture":texture}
            })),
        );
        write(directory.path(), "content/props.prefab.json", &template);
        let graph = observe(&project).unwrap();
        assert_eq!(graph.read_set.len(), 2);
        assert_eq!(graph.scenes.len(), 1);
        assert_eq!(graph.dependencies.len(), 4);
        assert!(
            graph
                .dependencies
                .iter()
                .any(|dependency| dependency.field == "/texture/asset")
        );
        assert!(
            graph
                .dependencies
                .iter()
                .any(|dependency| dependency.field == "/cues/sleep~0~1cue/variants/0/asset")
        );
        assert!(
            graph
                .dependencies
                .iter()
                .any(|dependency| dependency.document_kind == "prefab")
        );
        // Missing immutable blobs remain visible as dependencies for repair.
        assert!(!directory.path().join("assets").exists());
    }

    #[test]
    fn inventories_new_documents_and_exact_byte_changes_but_not_exported_copies() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        write(directory.path(), "scene.json", &scene(DOCUMENT));
        let first = observe(&project).unwrap();
        fs::write(
            directory.path().join("notes.txt"),
            "not an authored consumer",
        )
        .unwrap();
        write(
            directory.path(),
            "test-results/copied.scene.json",
            &scene(DOCUMENT),
        );
        write(
            directory.path(),
            "exports/game/scene.json",
            &scene(DOCUMENT),
        );
        write(directory.path(), "published/scene.json", &scene(DOCUMENT));
        fs::write(
            directory.path().join("published/export-manifest.json"),
            "{}",
        )
        .unwrap();
        assert_eq!(
            first.inventory_hash,
            observe(&project).unwrap().inventory_hash
        );
        write(directory.path(), "scenes/new.scene.json", &scene(TEMPLATE));
        let added = observe(&project).unwrap();
        assert_ne!(first.inventory_hash, added.inventory_hash);
        let path = directory.path().join("scene.json");
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b'\n');
        fs::write(path, bytes).unwrap();
        assert_ne!(
            added.inventory_hash,
            observe(&project).unwrap().inventory_hash
        );
    }

    #[test]
    fn linked_prefab_children_are_reported_as_owned() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let child = engine_features::prefab_entity_id(TEMPLATE, INSTANCE, ENTITY).unwrap();
        let mut content = scene(DOCUMENT);
        content.entities.insert(INSTANCE.into(), entity(json!({"engine.transform3d@1":{},
            "engine.prefab_instance@1":{"template_id":TEMPLATE,"template_revision":"c".repeat(64),
                "instance_id":INSTANCE,"source":"content/props.prefab.json","entity_map":{ENTITY:child},"overrides":[]}
        })));
        let mut sprite =
            entity(json!({"engine.transform3d@1":{},"engine.sprite@1":{"texture":"a".repeat(64)}}));
        sprite.parent = Some(INSTANCE.into());
        content.entities.insert(child.clone(), sprite);
        write(directory.path(), "scene.json", &content);
        let graph = observe(&project).unwrap();
        assert_eq!(graph.dependencies.len(), 1);
        assert_eq!(graph.dependencies[0].entity_id, child);
        assert!(graph.dependencies[0].prefab_linked);
    }

    #[test]
    fn recipe_creation_and_byte_revision_participate_in_inventory() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        write(directory.path(), "scene.json", &scene(DOCUMENT));
        let initial = observe(&project).unwrap();
        let recipe = json!({"format":"engine-asset-recipe","version":1,"id":TEMPLATE,
            "label":"Tracked atlas","source_path":"content/atlas.png",
            "source_hash":"a".repeat(64),"asset_id":"a".repeat(64),"importer":{"kind":"copy"},
            "bindings":[{"kind":"reference","scene":"scene.json","entity_id":ENTITY,
                "component":"engine.sprite@1","field":"/texture"}],"generated":["a".repeat(64)]});
        let folder = directory.path().join("asset-sources");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("atlas.asset.json");
        let bytes = serde_json::to_vec(&recipe).unwrap();
        fs::write(&path, &bytes).unwrap();
        let adopted = observe(&project).unwrap();
        assert_ne!(initial.inventory_hash, adopted.inventory_hash);
        assert_eq!(
            adopted.read_set["asset-sources/atlas.asset.json"].document_id,
            TEMPLATE
        );
        assert_eq!(
            adopted.read_set["asset-sources/atlas.asset.json"].revision,
            Some(digest(&bytes))
        );
        assert!(adopted.dependencies.is_empty());
        fs::write(&path, serde_json::to_vec_pretty(&recipe).unwrap()).unwrap();
        assert_ne!(
            adopted.inventory_hash,
            observe(&project).unwrap().inventory_hash
        );
        fs::write(&path, "{}").unwrap();
        assert_eq!(
            observe(&project).unwrap_err().code,
            "asset_inventory_invalid_document"
        );
    }

    #[test]
    fn rejects_invalid_documents_and_duplicate_identities() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        write(directory.path(), "scene.json", &scene(DOCUMENT));
        fs::write(directory.path().join("broken.scene.json"), "{bad json}").unwrap();
        assert_eq!(
            observe(&project).unwrap_err().code,
            "asset_inventory_invalid_document"
        );
        write(directory.path(), "broken.scene.json", &scene(DOCUMENT));
        assert_eq!(
            observe(&project).unwrap_err().code,
            "document_identity_conflict"
        );
    }

    #[test]
    fn observation_does_not_recover_a_pending_scene_decision() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        write(directory.path(), "scene.json", &scene(DOCUMENT));
        observe(&project).unwrap();
        let path = project.root().join("scene.json");
        let before = fs::read(&path).unwrap();
        let pending = project
            .root()
            .join(".engine/scenes")
            .join(digest(path.to_str().unwrap().as_bytes()))
            .join("pending.json");
        fs::write(&pending, "pending-decision-sentinel").unwrap();
        assert_eq!(observe(&project).unwrap_err().code, "pending_recovery");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            fs::read_to_string(pending).unwrap(),
            "pending-decision-sentinel"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_authored_paths_instead_of_hiding_dependencies() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        write(directory.path(), "scene.json", &scene(DOCUMENT));
        std::os::unix::fs::symlink("scene.json", directory.path().join("alias.scene.json"))
            .unwrap();
        assert_eq!(
            observe(&project).unwrap_err().code,
            "asset_inventory_symlink"
        );
    }
}
