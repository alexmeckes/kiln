//! Cross-scene prefab rollout stays a reviewed candidate until tested publication.
use engine_cli::{
    changes::ChangeRequest, mcp::McpAdapter, project::Project, service::ProjectService,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::Command,
    time::Duration,
};

const SOURCE: &str = "prefabs/marker.prefab.json";
const TEMPLATE: &str = "a1000000-0000-4000-8000-000000000001";
const CHILD: &str = "a1000000-0000-4000-8000-000000000002";
const LEAF: &str = "a1000000-0000-4000-8000-000000000003";
const SCENES: [&str; 2] = ["first.scene.json", "second.scene.json"];
const INSTANCES: [&str; 2] = [
    "a2000000-0000-4000-8000-000000000001",
    "a2000000-0000-4000-8000-000000000002",
];
const TRANSFORM: &str = "engine.transform3d@1";

fn template(updated: bool) -> Value {
    json!({"schema_version":1,"id":TEMPLATE,"label":"Reusable marker","entities":{
        CHILD:{"label":if updated {"Updated child"} else {"Original child"},"parent":null,
            "components":{TRANSFORM:{"translation":if updated {[9,2,0]} else {[1,0,0]},
                "rotation":[0,0,0,1],"scale":[1,1,1]}}},
        LEAF:{"label":"Leaf","parent":CHILD,"components":{TRANSFORM:{
            "translation":[0,1,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}
    }})
}

fn cli(root: &Path, arguments: &[&str], request: &Value) -> Value {
    // Request files must not become part of the observed authored inventory.
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("request.json");
    fs::write(&path, serde_json::to_vec(request).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(arguments)
        .arg("--project")
        .arg(root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}; stderr {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.success(), reply["ok"] == true, "{reply}");
    reply
}

fn result(reply: Value) -> Value {
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].clone()
}

struct Fixture {
    directory: tempfile::TempDir,
    children: [String; 2],
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join("web")).unwrap();
        let project = Project::open(directory.path()).unwrap();
        for scene in SCENES {
            project.create_scene(scene, "empty").unwrap();
        }
        let mut fixture = Self {
            directory,
            children: [String::new(), String::new()],
        };
        fixture.put("initial-source", template(false));
        for (index, instance) in INSTANCES.iter().enumerate() {
            let receipt = fixture.instantiate(index, instance, &format!("instance-{index}"));
            fixture.children[index] = receipt["prefab"]["entity_map"][CHILD]
                .as_str()
                .unwrap()
                .into();
        }
        fixture.put("updated-source", template(true));
        fixture
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn project(&self) -> Project {
        Project::open(self.root()).unwrap()
    }

    fn inspect(&self, index: usize) -> Value {
        self.project().inspect(SCENES[index]).unwrap()
    }

    fn put(&self, request_id: &str, template: Value) -> Value {
        let sources = result(cli(self.root(), &["prefab", "list"], &json!({})));
        let revision = sources["prefabs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["path"] == SOURCE)
            .map(|source| source["revision"].clone())
            .unwrap_or(Value::Null);
        result(cli(
            self.root(),
            &["prefab", "put"],
            &json!({
                "request_id":request_id,"path":SOURCE,"expected_revision":revision,"template":template
            }),
        ))
    }

    fn instantiate(&self, index: usize, instance_id: &str, request_id: &str) -> Value {
        let overrides = if index == 0 {
            json!([{"op":"set_property","entity":CHILD,"component":TRANSFORM,
                "path":"/translation/0","value":7}])
        } else {
            json!([{"op":"set_label","entity":CHILD,"label":"Private child"},
                {"op":"set_label","entity":LEAF,"label":"Private leaf"}])
        };
        result(cli(
            self.root(),
            &["prefab", "instantiate"],
            &json!({
                "request_id":request_id,"scene":SCENES[index],
                "expected_revision":self.inspect(index)["document_revision"],"source":SOURCE,
                "instance":{"id":instance_id,"template_id":TEMPLATE,
                    "transform":{"translation":[index * 10,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                    "overrides":overrides}
            }),
        ))
    }

    fn observation(&self) -> Value {
        result(cli(
            self.root(),
            &["query"],
            &json!({"operation":"entities"}),
        ))["observation"]
            .clone()
    }

    fn prepare_request(&self, request_id: &str) -> Value {
        // A cold CLI worker starts for each side of each scene. Give the
        // rollout assertions the same budget as the other publication tests.
        let cases: Vec<_> = SCENES.iter().enumerate().map(|(index, scene)| json!({
            "name":format!("scene-{index}"),"timeout_ms":30000,"scenario":{"path":scene,"ticks":1,"assertions":[{
                "path":format!("/scene/entities/{}/components/{TRANSFORM}/translation/1",self.children[index]),
                "op":"eq","value":2
            }]}
        })).collect();
        json!({"operation":"prepare_prefab_rebase","request_id":request_id,
            "observation":self.observation(),"source":SOURCE,"cases":cases})
    }

    fn change(&self, request: &Value) -> Value {
        cli(self.root(), &["change"], request)
    }

    fn source_bytes(&self) -> BTreeMap<String, Vec<u8>> {
        SCENES
            .into_iter()
            .chain([SOURCE])
            .map(|path| (path.to_owned(), fs::read(self.root().join(path)).unwrap()))
            .collect()
    }

    fn edit_child_label(&self, index: usize) {
        let inspected = self.inspect(index);
        let scene = &inspected["scene"];
        result(cli(
            self.root(),
            &["apply", SCENES[index]],
            &json!({
                "protocol_version":"1.0","request_id":"untracked-child-edit","method":"project.apply",
                "params":{"documents":{inspected["document_id"].as_str().unwrap():inspected["document_revision"]},
                    "validation_catalog":inspected["validation_catalog"],"operations":[{
                        "op":"entity.rename","document_id":inspected["document_id"],"entity_id":self.children[index],
                        "expected":scene["entities"][&self.children[index]]["label"],"value":"Untracked child"
                    }]}
            }),
        ));
    }
}

fn mcp(root: &Path, request: &Value) -> Value {
    let mut adapter = McpAdapter::new(root, &root.join("web")).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"engine_change","arguments":{"request":request}}}))
        .unwrap()["result"]["structuredContent"]
        .clone()
}

fn http(root: &Path, request: &Value) -> (u16, Value) {
    let service = ProjectService::bind(root, &root.join("web"), 0).unwrap();
    let address = service.address();
    let server = std::thread::spawn(move || service.serve_one(Duration::from_secs(10)).unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = serde_json::to_vec(request).unwrap();
    write!(stream, "POST /api/change HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(server.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

#[test]
fn rollout_preserves_overrides_and_publishes_only_the_exact_tested_scene_group() {
    let fixture = Fixture::new();
    let before = fixture.source_bytes();
    let request = fixture.prepare_request("prepare-rollout");
    let candidate = result(fixture.change(&request));
    assert_eq!(candidate["prefab_rebase"]["matched_instances"], 2);
    assert_eq!(candidate["prefab_rebase"]["rebased_instances"], 2);
    assert_eq!(candidate["prefab_rebase"]["changed_scenes"], 2);
    assert_eq!(
        fixture.source_bytes(),
        before,
        "Preparation must not publish scenes"
    );

    // Retries through other transports recover the CLI's exact pinned candidate.
    assert_eq!(result(mcp(fixture.root(), &request)), candidate);
    assert_eq!(
        http(fixture.root(), &request),
        (200, json!({"ok":true,"result":candidate}))
    );
    // Preparation pins resolved writes. Later evaluation/publication must not
    // rebase again or reopen the old template archive to reconstruct them.
    let old_scene: Value = serde_json::from_slice(&before[SCENES[0]]).unwrap();
    let old_revision = old_scene["entities"][INSTANCES[0]]["components"]
        ["engine.prefab_instance@1"]["template_revision"]
        .as_str()
        .unwrap();
    fs::remove_file(
        fixture
            .root()
            .join(format!(".engine/prefabs/{old_revision}.json")),
    )
    .unwrap();
    let evaluated = result(fixture.change(&json!({"operation":"evaluate",
        "candidate_id":candidate["candidate_id"],"request_id":"evaluate-rollout"})));
    assert_eq!(evaluated["passed"], true, "{evaluated}");
    for case in evaluated["cases"].as_array().unwrap() {
        assert_eq!(
            case["baseline"]["passed"], false,
            "Baseline still has the old Y value"
        );
        assert_eq!(case["candidate"]["passed"], true);
    }
    let bundle = result(fixture.change(&json!({"operation":"bundle",
        "candidate_id":candidate["candidate_id"],"evaluation_id":evaluated["evaluation_id"]})));
    let artifact: Value =
        serde_json::from_slice(&fs::read(bundle["artifact"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(
        engine_core::canonical_hash(&artifact["candidate"]["prefab_rebase"]).unwrap(),
        candidate["prefab_rebase"]["full_report_sha256"]
            .as_str()
            .unwrap()
    );
    for (index, case) in artifact["evaluation"]["evidence"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let scene = &case["candidate"]["result"]["snapshot"]["scene"];
        let child = &scene["entities"][&fixture.children[index]];
        assert_eq!(
            engine_core::canonical_hash(&child["components"][TRANSFORM]["translation"]).unwrap(),
            engine_core::canonical_hash(&if index == 0 {
                json!([7, 2, 0])
            } else {
                json!([9, 2, 0])
            })
            .unwrap()
        );
        assert_eq!(
            child["label"],
            if index == 0 {
                "Updated child"
            } else {
                "Private child"
            }
        );
        assert_eq!(
            scene["entities"][INSTANCES[index]]["components"][TRANSFORM]["translation"][0].as_f64(),
            Some((index * 10) as f64)
        );
    }
    assert_eq!(
        fixture.source_bytes(),
        before,
        "Evaluation must not publish scenes"
    );
    let publish = json!({"operation":"publish","request_id":"publish-rollout",
        "candidate_id":candidate["candidate_id"],"evaluation_id":evaluated["evaluation_id"]});
    let published = result(fixture.change(&publish));
    assert_eq!(result(fixture.change(&publish)), published);
    assert_eq!(
        fs::read(fixture.root().join(SOURCE)).unwrap(),
        before[SOURCE]
    );
    for path in SCENES {
        assert_eq!(
            fs::read_to_string(fixture.root().join(path)).unwrap(),
            artifact["candidate"]["overlay"]["after"][path]
                .as_str()
                .unwrap()
        );
    }
    let guards = result(cli(
        fixture.root(),
        &["query"],
        &json!({"operation":"guards","observation":fixture.observation()}),
    ));
    let undo = result(cli(
        fixture.root(),
        &["transact"],
        &json!({"operation":"undo",
        "request_id":"undo-rollout","transaction_id":published["transaction"]["transaction_id"],
        "validation_catalog":guards["validation_catalog"],"read_set":guards["read_set"],"world_roots":guards["world_roots"]}),
    ));
    assert_eq!(undo["status"], "committed");
    assert_eq!(
        fixture.source_bytes(),
        before,
        "Grouped undo restores exact pre-rollout bytes"
    );
    assert_eq!(
        result(fixture.change(&request)),
        candidate,
        "Exact prepare retry remains historical"
    );
}

#[test]
fn original_observation_and_publication_guards_reject_source_or_instance_changes() {
    for change in ["source", "instance"] {
        let fixture = Fixture::new();
        let request = fixture.prepare_request("prepare-stale");
        let candidate = result(fixture.change(&request));
        let evaluated = result(fixture.change(&json!({"operation":"evaluate",
            "candidate_id":candidate["candidate_id"],"request_id":"evaluate-stale"})));
        assert_eq!(evaluated["passed"], true, "{evaluated}");
        if change == "source" {
            let mut changed = template(true);
            changed["label"] = json!("New source revision");
            fixture.put("late-source", changed);
        } else {
            fixture.instantiate(1, "a2000000-0000-4000-8000-000000000003", "late-instance");
        }
        let after_external_change = fixture.source_bytes();
        let mut stale_prepare = request.clone();
        stale_prepare["request_id"] = json!("new-request-old-observation");
        let rejected = fixture.change(&stale_prepare);
        assert_eq!(rejected["error"]["code"], "stale_query_observation");
        assert_eq!(mcp(fixture.root(), &stale_prepare), rejected);
        assert_eq!(http(fixture.root(), &stale_prepare), (409, rejected));
        let rejected = fixture.change(&json!({"operation":"publish","request_id":"publish-stale",
            "candidate_id":candidate["candidate_id"],"evaluation_id":evaluated["evaluation_id"]}));
        assert_eq!(rejected["error"]["code"], "stale_query_observation");
        assert_eq!(fixture.source_bytes(), after_external_change);
        assert_eq!(
            result(fixture.change(&request)),
            candidate,
            "Retry cannot replace the pinned candidate"
        );
    }
}

#[test]
fn conflicts_in_one_instance_abort_the_complete_rollout_even_if_it_is_current() {
    for already_current in [false, true] {
        let fixture = Fixture::new();
        if already_current {
            result(cli(
                fixture.root(),
                &["prefab", "rebase"],
                &json!({
                    "request_id":"rebase-second","scene":SCENES[1],"source":SOURCE,
                    "instance_id":INSTANCES[1],"expected_revision":fixture.inspect(1)["document_revision"]
                }),
            ));
        }
        fixture.edit_child_label(1);
        let before = fixture.source_bytes();
        let request = fixture.prepare_request("conflicting-rollout");
        let rejected = fixture.change(&request);
        assert_eq!(rejected["error"]["code"], "change_prefab_conflict");
        assert!(
            rejected["error"]["details"]["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|conflict| conflict["code"] == "prefab_local_edit")
        );
        if !already_current {
            assert_eq!(mcp(fixture.root(), &request), rejected);
            assert_eq!(http(fixture.root(), &request), (409, rejected));
        }
        assert_eq!(fixture.source_bytes(), before);
    }
    let fixture = Fixture::new();
    let mut removed = template(true);
    removed["entities"].as_object_mut().unwrap().remove(LEAF);
    fixture.put("removed-override-target", removed);
    let before = fixture.source_bytes();
    let rejected = fixture.change(&fixture.prepare_request("stale-override-rollout"));
    assert_eq!(rejected["error"]["code"], "change_prefab_conflict");
    assert!(
        rejected["error"]["details"]["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|conflict| conflict["code"] == "stale_prefab_override")
    );
    assert_eq!(fixture.source_bytes(), before);
}

#[test]
fn rollout_request_schema_rejects_caller_supplied_writes_and_incomplete_requests() {
    let fixture = Fixture::new();
    let request = fixture.prepare_request("schema-rollout");
    let schema = engine_cli::changes::request_schema();
    let variant = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|variant| variant["properties"]["operation"]["const"] == "prepare_prefab_rebase")
        .unwrap();
    assert_eq!(variant["additionalProperties"], false);
    assert!(ChangeRequest::from_json(&serde_json::to_vec(&request).unwrap()).is_ok());
    for field in ["writes", "read_set", "world_roots", "ignored"] {
        let mut invalid = request.clone();
        invalid[field] = json!({});
        assert!(ChangeRequest::from_json(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
    for field in ["source", "observation", "request_id"] {
        let mut invalid = request.clone();
        invalid.as_object_mut().unwrap().remove(field);
        assert!(ChangeRequest::from_json(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
}

#[test]
fn legacy_source_aliases_cannot_silently_exclude_a_linked_instance() {
    let fixture = Fixture::new();
    let alias_instance = "a2000000-0000-4000-8000-000000000004";
    // New composed contracts require canonical paths. Historical flat links
    // still need complete-selection diagnostics instead of silent exclusion.
    let rejected_alias = cli(
        fixture.root(),
        &["prefab", "instantiate"],
        &json!({"request_id":"new-alias-instance","scene":SCENES[1],
            "expected_revision":fixture.inspect(1)["document_revision"],
            "source":"prefabs//marker.prefab.json",
            "instance":{"id":alias_instance,"template_id":TEMPLATE}}),
    );
    assert_eq!(rejected_alias["ok"], false);
    result(cli(
        fixture.root(),
        &["prefab", "instantiate"],
        &json!({"request_id":"legacy-alias-instance","scene":SCENES[1],
            "expected_revision":fixture.inspect(1)["document_revision"],
            "source":SOURCE,
            "instance":{"id":alias_instance,"template_id":TEMPLATE}}),
    ));
    let path = fixture.root().join(SCENES[1]);
    let mut historical: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let components = historical["entities"][alias_instance]["components"]
        .as_object_mut()
        .unwrap();
    components.remove("engine.prefab_composition@1");
    components.get_mut("engine.prefab_instance@1").unwrap()["source"] =
        json!("prefabs//marker.prefab.json");
    fs::write(path, serde_json::to_vec_pretty(&historical).unwrap()).unwrap();
    let before = fixture.source_bytes();
    let rejected = fixture.change(&fixture.prepare_request("ambiguous-source-rollout"));
    assert_eq!(rejected["error"]["code"], "change_prefab_conflict");
    assert!(
        rejected["error"]["details"]["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|conflict| conflict["scene"] == SCENES[1]
                && conflict["instance_id"] == alias_instance)
    );
    assert_eq!(fixture.source_bytes(), before);
}

fn put_composed_source(fixture: &Fixture, path: &str, candidate: Value, request_id: &str) -> Value {
    let inspection = result(cli(
        fixture.root(),
        &["prefab", "inspect"],
        &json!({"source":path,"candidate":candidate}),
    ));
    result(cli(
        fixture.root(),
        &["prefab", "put"],
        &json!({
            "request_id":request_id,"path":path,"expected_revision":inspection["observation"]["source_revision"],
            "template":candidate,"observation":inspection["observation"]
        }),
    ))
}

#[test]
fn composed_consumers_publish_exact_evaluated_writes_and_guard_live_dependency_changes() {
    const ROOM: &str = "prefabs/room.prefab.json";
    const ROOM_ID: &str = "a3000000-0000-4000-8000-000000000001";
    const SLOT: &str = "a3000000-0000-4000-8000-000000000002";
    let fixture = Fixture::new();
    let revision = result(cli(
        fixture.root(),
        &["prefab", "inspect"],
        &json!({"source":SOURCE}),
    ))["source_revision"]
        .clone();
    let mut room = json!({"schema_version":1,"id":ROOM_ID,"label":"Nested room","entities":{},
        "composition":{"nested":[{"id":SLOT,"source":{"path":SOURCE,"revision":revision}}],
            "parameters":{"height":{"kind":"number","default":1,"bindings":[{
                "entity":SLOT,"component":TRANSFORM,"path":"/translation/1"}]}}}});
    put_composed_source(&fixture, ROOM, room.clone(), "put-nested-room");
    let mut nested_children = Vec::new();
    for (index, path) in SCENES.iter().enumerate() {
        let observation = result(cli(
            fixture.root(),
            &["prefab", "inspect"],
            &json!({"source":ROOM}),
        ))["observation"]
            .clone();
        let instance = format!("a4000000-0000-4000-8000-{:012x}", index + 1);
        let receipt = result(cli(
            fixture.root(),
            &["prefab", "instantiate"],
            &json!({
                "request_id":format!("nested-room-{index}"),"scene":path,"expected_revision":fixture.inspect(index)["document_revision"],
                "source":ROOM,"instance":{"id":instance,"template_id":ROOM_ID,"overrides":[{
                    "op":"set_label","entity":SLOT,"label":"Explicit nested slot"}]},
                "parameters":{"height":7},"observation":observation
            }),
        ));
        let local = engine_features::prefab_entity_id(TEMPLATE, SLOT, CHILD).unwrap();
        nested_children.push(
            receipt["prefab"]["entity_map"][local]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let mut next_child = template(true);
    next_child["entities"][CHILD]["components"][TRANSFORM]["translation"][1] = json!(3);
    fixture.put("new-child-for-rooms", next_child.clone());
    room["composition"]["nested"][0]["source"]["revision"] = result(cli(
        fixture.root(),
        &["prefab", "inspect"],
        &json!({"source":SOURCE}),
    ))["source_revision"]
        .clone();
    put_composed_source(&fixture, ROOM, room, "repin-room-child");
    let before = fixture.source_bytes();
    let cases: Vec<_> = SCENES.iter().enumerate().map(|(index,path)| json!({
        "name":format!("nested-{index}"),"timeout_ms":30000,"scenario":{"path":path,"ticks":1,"assertions":[
            {"path":format!("/scene/entities/{}/components/{TRANSFORM}/translation/1",fixture.children[index]),"op":"eq","value":3},
            {"path":format!("/scene/entities/{}/components/{TRANSFORM}/translation/1",nested_children[index]),"op":"eq","value":3}
        ]}
    })).collect();
    let request = json!({"operation":"prepare_prefab_rebase","request_id":"prepare-composed-rollout",
        "observation":fixture.observation(),"source":SOURCE,"cases":cases});
    let candidate = result(fixture.change(&request));
    assert_eq!(candidate["prefab_rebase"]["matched_instances"], 4);
    assert_eq!(candidate["prefab_rebase"]["changed_scenes"], 2);
    let evaluated = result(fixture.change(
        &json!({"operation":"evaluate","request_id":"evaluate-composed-rollout",
        "candidate_id":candidate["candidate_id"]}),
    ));
    assert_eq!(evaluated["passed"], true, "{evaluated}");
    let publish = json!({"operation":"publish","request_id":"publish-composed-rollout",
        "candidate_id":candidate["candidate_id"],"evaluation_id":evaluated["evaluation_id"]});
    let published = result(fixture.change(&publish));
    assert_eq!(result(fixture.change(&publish)), published);
    assert_eq!(
        result(fixture.change(&request)),
        candidate,
        "Prepare retries retain original source closure and writes"
    );
    for index in 0..2 {
        let scene = &fixture.inspect(index)["scene"];
        let instance = format!("a4000000-0000-4000-8000-{:012x}", index + 1);
        let metadata = &scene["entities"][&instance]["components"]["engine.prefab_composition@1"];
        assert_eq!(metadata["parameters"], json!({"height":7}));
        assert_eq!(metadata["overrides"].as_array().unwrap().len(), 1);
    }
    let guards = result(cli(
        fixture.root(),
        &["query"],
        &json!({"operation":"guards","observation":fixture.observation()}),
    ));
    let undo = result(cli(
        fixture.root(),
        &["transact"],
        &json!({"operation":"undo","request_id":"undo-composed-rollout",
        "transaction_id":published["transaction"]["transaction_id"],"validation_catalog":guards["validation_catalog"],
        "read_set":guards["read_set"],"world_roots":guards["world_roots"]}),
    ));
    assert_eq!(undo["status"], "committed");
    assert_eq!(fixture.source_bytes(), before);

    let mut stale_request = request;
    stale_request["request_id"] = json!("prepare-composed-stale");
    stale_request["observation"] = fixture.observation();
    let stale = result(fixture.change(&stale_request));
    let evaluated = result(fixture.change(
        &json!({"operation":"evaluate","request_id":"evaluate-composed-stale",
        "candidate_id":stale["candidate_id"]}),
    ));
    next_child["label"] = json!("Changed while parent remains pinned");
    fixture.put("dependency-change-after-evaluation", next_child);
    let unchanged_scenes: Vec<_> = SCENES
        .iter()
        .map(|path| fs::read(fixture.root().join(path)).unwrap())
        .collect();
    let rejected = fixture.change(
        &json!({"operation":"publish","request_id":"publish-composed-stale",
        "candidate_id":stale["candidate_id"],"evaluation_id":evaluated["evaluation_id"]}),
    );
    assert_eq!(rejected["error"]["code"], "stale_query_observation");
    for (path, before) in SCENES.iter().zip(unchanged_scenes) {
        assert_eq!(fs::read(fixture.root().join(path)).unwrap(), before);
    }
}
