//! Public prefab authoring preserves source pins, original observations, and
//! semantic parameter intent while keeping preparation read-only.
use engine_cli::project::Project;
use serde_json::{Value, json};
use std::fs;

const BASE: &str = "prefabs/base.prefab.json";
const VARIANT: &str = "prefabs/variant.prefab.json";
const BASE_ID: &str = "ba000000-0000-4000-8000-000000000001";
const VARIANT_ID: &str = "ba000000-0000-4000-8000-000000000002";
const ENTITY: &str = "ba000000-0000-4000-8000-000000000003";
const INSTANCE: &str = "ba000000-0000-4000-8000-000000000004";
const SHAPE: &str = "engine.shape@1";

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    (directory, project)
}
fn flat(label: &str) -> Value {
    json!({"schema_version":1,"id":BASE_ID,"label":label,"entities":{ENTITY:{"label":"Object","parent":null,"components":{
        "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
        SHAPE:{"kind":"sphere","color":[1,1,1]}}}}})
}
fn put(project: &Project, path: &str, source: Value, revision: Value, request_id: &str) -> Value {
    project.prefab_operation("put", json!({"request_id":request_id,"path":path,"expected_revision":revision,"template":source})).unwrap()
}
fn variant(base_revision: &Value) -> Value {
    json!({"schema_version":1,"id":VARIANT_ID,"label":"Configurable variant","entities":{},"composition":{
        "base":{"path":BASE,"revision":base_revision},"parameters":{"red":{"kind":"number","default":0.5,"minimum":0,"maximum":1,
            "bindings":[{"entity":ENTITY,"component":SHAPE,"path":"/color/0"}]}}
    }})
}
fn inspect(project: &Project, source: &str) -> Value {
    project
        .prefab_operation("inspect", json!({"source":source}))
        .unwrap()
}
fn scene_revision(project: &Project) -> Value {
    project.inspect("scene.json").unwrap()["document_revision"].clone()
}
fn publish(project: &Project, prepared: &Value, request_id: &str) -> Value {
    let mut arguments = prepared["publication"]["arguments"].clone();
    arguments["request_id"] = json!(request_id);
    project
        .prefab_operation(
            prepared["publication"]["operation"].as_str().unwrap(),
            arguments,
        )
        .unwrap()
}
fn prepared_instance(project: &Project) -> Value {
    let observed = inspect(project, VARIANT);
    project.prefab_operation("prepare", json!({"action":"instantiate","source":VARIANT,"observation":observed["observation"],
        "scene":"scene.json","document_revision":scene_revision(project),"instance":{"id":INSTANCE,"template_id":VARIANT_ID},"parameters":{"red":0.8}})).unwrap()
}

#[test]
fn source_preparation_instance_parameters_and_provenance_use_original_guards() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    let candidate = variant(&base["revision"]);
    let observed = project
        .prefab_operation("inspect", json!({"source":VARIANT,"candidate":candidate}))
        .unwrap();
    assert!(!project.root().join(VARIANT).exists());
    let prepared = project.prefab_operation("prepare", json!({"action":"source","source":VARIANT,"candidate":candidate,"observation":observed["observation"]})).unwrap();
    assert_eq!(prepared["executed"], false);
    assert!(!project.root().join(VARIANT).exists());
    let variant_receipt = publish(&project, &prepared, "variant");
    assert!(
        project
            .root()
            .join(format!(
                ".engine/prefabs/sources/{}.json",
                variant_receipt["revision"].as_str().unwrap()
            ))
            .exists()
    );
    assert!(
        project
            .root()
            .join(format!(
                ".engine/prefabs/{}.json",
                variant_receipt["resolved_revision"].as_str().unwrap()
            ))
            .exists()
    );
    let before = scene_revision(&project);
    let instance = prepared_instance(&project);
    assert_eq!(scene_revision(&project), before);
    let receipt = publish(&project, &instance, "instance");
    let child = receipt["prefab"]["entity_map"][ENTITY].as_str().unwrap();
    let authored = project.inspect("scene.json").unwrap();
    assert_eq!(authored["scene"], instance["candidate_scene"]);
    assert_eq!(
        authored["scene"]["entities"][child]["components"][SHAPE]["color"][0],
        0.8
    );
    let inspected = project
        .prefab_operation(
            "inspect",
            json!({"source":VARIANT,"scene":"scene.json","instance_id":INSTANCE}),
        )
        .unwrap();
    assert_eq!(inspected["instance"]["parameters"]["red"], 0.8);
    assert!(
        inspected["provenance"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["origins"]
                .as_array()
                .unwrap()
                .iter()
                .any(|origin| origin["stage"] == "parameter_argument"))
    );
    let change = project.prefab_operation("prepare", json!({"action":"set_parameters","source":VARIANT,"observation":inspected["observation"],
        "scene":"scene.json","document_revision":authored["document_revision"],"instance_id":INSTANCE,"parameters":{"red":0.2}})).unwrap();
    let changed = publish(&project, &change, "parameters");
    assert_eq!(publish(&project, &change, "parameters"), changed);
    assert_eq!(
        project.inspect("scene.json").unwrap()["scene"]["entities"][child]["components"][SHAPE]["color"]
            [0],
        0.2
    );
}

#[test]
fn dependency_pins_survive_source_changes_and_prepared_publication_rejects_byte_changes() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Original base"), Value::Null, "base");
    put(
        &project,
        VARIANT,
        variant(&base["revision"]),
        Value::Null,
        "variant",
    );
    let prepared = prepared_instance(&project);
    let original = fs::read(project.root().join(BASE)).unwrap();
    let mut spelling_change = original.clone();
    spelling_change.push(b'\n');
    fs::write(project.root().join(BASE), spelling_change).unwrap();
    let mut args = prepared["publication"]["arguments"].clone();
    args["request_id"] = json!("stale");
    assert_eq!(
        project
            .prefab_operation("instantiate", args)
            .unwrap_err()
            .code,
        "prefab_conflict"
    );
    fs::write(project.root().join(BASE), original).unwrap();
    put(
        &project,
        BASE,
        flat("New base"),
        base["revision"].clone(),
        "base-new",
    );
    let observed = inspect(&project, VARIANT);
    assert_eq!(
        observed["dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == BASE)
            .unwrap()["revision"],
        base["revision"]
    );
    assert_eq!(
        observed["observation"]["read_guards"][BASE]["revision"],
        engine_cli::store::digest(&fs::read(project.root().join(BASE)).unwrap())
    );
    assert!(
        publish(&project, &prepared_instance(&project), "fresh-instance")["transaction_id"]
            .is_string()
    );
}

#[test]
fn parameter_rebase_rebinds_names_and_rejects_unknown_or_out_of_range_arguments() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    let old = put(
        &project,
        VARIANT,
        variant(&base["revision"]),
        Value::Null,
        "variant",
    );
    let receipt = publish(&project, &prepared_instance(&project), "instance");
    let child = receipt["prefab"]["entity_map"][ENTITY].as_str().unwrap();
    let mut next = variant(&base["revision"]);
    next["composition"]["parameters"]["red"]["bindings"][0]["path"] = json!("/color/1");
    put(
        &project,
        VARIANT,
        next,
        old["revision"].clone(),
        "variant-next",
    );
    let observed = inspect(&project, VARIANT);
    let prepared=project.prefab_operation("prepare",json!({"action":"rebase","source":VARIANT,"observation":observed["observation"],"scene":"scene.json","document_revision":scene_revision(&project),"instance_id":INSTANCE})).unwrap();
    publish(&project, &prepared, "rebase");
    assert_eq!(
        project.inspect("scene.json").unwrap()["scene"]["entities"][child]["components"][SHAPE]["color"],
        json!([1, 0.8, 1])
    );
    for parameters in [json!({"missing":0.1}), json!({"red":2})] {
        assert!(project.prefab_operation("set_parameters",json!({"request_id":"bad","source":VARIANT,"scene":"scene.json","expected_revision":scene_revision(&project),"instance_id":INSTANCE,"parameters":parameters})).is_err());
    }
}

#[test]
fn forged_or_incomplete_observations_cannot_publish_prepared_sources() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    let candidate = variant(&base["revision"]);
    let inspected = project
        .prefab_operation("inspect", json!({"source":VARIANT,"candidate":candidate}))
        .unwrap();
    let mut different_candidate = candidate.clone();
    different_candidate["label"] = json!("Changed between pages");
    assert_eq!(
        project
            .prefab_operation(
                "inspect",
                json!({"source":VARIANT,"candidate":different_candidate,
        "observation":inspected["observation"],"after":"/entities","limit":1})
            )
            .unwrap_err()
            .code,
        "prefab_conflict"
    );
    let mut observation = inspected["observation"].clone();
    observation["read_guards"]
        .as_object_mut()
        .unwrap()
        .remove(BASE);
    assert_eq!(project.prefab_operation("prepare",json!({"action":"source","source":VARIANT,"candidate":candidate,"observation":observation})).unwrap_err().code,"prefab_conflict");
    assert!(
        project
            .prefab_operation(
                "inspect",
                json!({"source":BASE,"after":"/entities","limit":1})
            )
            .is_err()
    );
    assert!(
        project
            .prefab_operation("inspect", json!({"source":BASE,"limit":129}))
            .is_err()
    );
    let bytes = fs::read(project.root().join(BASE)).unwrap();
    let mut duplicate = String::from_utf8(bytes).unwrap();
    duplicate = duplicate.replacen("{", "{\"label\":\"Duplicate\",", 1);
    fs::write(project.root().join(BASE), duplicate).unwrap();
    assert!(
        project
            .prefab_operation("inspect", json!({"source":BASE}))
            .is_err()
    );
}

#[test]
fn archived_dependency_is_read_only_and_symlink_archives_are_rejected() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    put(
        &project,
        VARIANT,
        variant(&base["revision"]),
        Value::Null,
        "variant",
    );
    fs::remove_file(project.root().join(BASE)).unwrap();
    let observed = inspect(&project, VARIANT);
    assert_eq!(
        observed["observation"]["read_guards"][BASE]["revision"],
        Value::Null
    );
    #[cfg(unix)]
    {
        let original = project.root().join(".engine/prefabs/sources");
        let renamed = project.root().join(".engine/prefabs/sources-original");
        fs::rename(&original, &renamed).unwrap();
        std::os::unix::fs::symlink(&renamed, &original).unwrap();
        assert_eq!(
            project
                .prefab_operation("inspect", json!({"source":VARIANT}))
                .unwrap_err()
                .code,
            "prefab_archive_corrupt"
        );
    }
}

#[test]
fn inspection_and_preparation_have_cli_http_mcp_parity() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::Duration,
    };
    let (directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    put(
        &project,
        VARIANT,
        variant(&base["revision"]),
        Value::Null,
        "variant",
    );
    let arguments = json!({"source":VARIANT,"limit":2});
    let expected = project
        .prefab_operation("inspect", arguments.clone())
        .unwrap();
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_prefab_inspect","arguments":arguments}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    let mut full_mcp =
        engine_cli::mcp::McpAdapter::new_with_options(directory.path(), directory.path(), false)
            .unwrap();
    full_mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    full_mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = full_mcp
        .handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .unwrap();
    for operation in ["inspect", "prepare", "preview", "set_parameters"] {
        let name = format!("kiln_prefab_{operation}");
        let tool = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        assert_eq!(
            tool["annotations"]["readOnlyHint"],
            operation != "set_parameters"
        );
    }
    let request = directory.path().join("request.json");
    fs::write(&request, serde_json::to_vec(&arguments).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["prefab", "inspect", "--project"])
        .arg(directory.path())
        .arg("--request")
        .arg(&request)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"],
        expected
    );
    let server =
        engine_cli::service::ProjectService::bind(directory.path(), directory.path(), 0).unwrap();
    let address = server.address();
    let thread = std::thread::spawn(move || server.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(&arguments).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/prefabs/inspect HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(thread.join().unwrap());
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let decoded = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut rest = body;
        let mut result = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let count = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                break;
            }
            result.push_str(&data[..count]);
            rest = &data[count + 2..];
        }
        result
    } else {
        body.to_owned()
    };
    assert_eq!(
        serde_json::from_str::<Value>(&decoded).unwrap()["result"],
        expected
    );
}

#[test]
fn rebase_requires_old_only_dependency_guards_and_preserves_them_until_publication() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    let old = put(
        &project,
        VARIANT,
        variant(&base["revision"]),
        Value::Null,
        "variant",
    );
    publish(&project, &prepared_instance(&project), "instance");
    let mut replacement = variant(&base["revision"]);
    replacement["composition"]
        .as_object_mut()
        .unwrap()
        .remove("base");
    replacement["entities"] = flat("Own entities")["entities"].clone();
    put(
        &project,
        VARIANT,
        replacement,
        old["revision"].clone(),
        "without-base",
    );
    let current = inspect(&project, VARIANT);
    let prepare = |observation: Value| json!({"action":"rebase","source":VARIANT,"observation":observation,"scene":"scene.json","document_revision":scene_revision(&project),"instance_id":INSTANCE});
    assert!(current["observation"]["read_guards"].get(BASE).is_none());
    assert_eq!(
        project
            .prefab_operation("prepare", prepare(current["observation"].clone()))
            .unwrap_err()
            .code,
        "prefab_conflict"
    );
    let instance = project
        .prefab_operation(
            "inspect",
            json!({"source":VARIANT,"scene":"scene.json","instance_id":INSTANCE}),
        )
        .unwrap();
    assert!(instance["observation"]["read_guards"].get(BASE).is_some());
    let prepared = project
        .prefab_operation("prepare", prepare(instance["observation"].clone()))
        .unwrap();
    let mut bytes = fs::read(project.root().join(BASE)).unwrap();
    bytes.push(b'\n');
    fs::write(project.root().join(BASE), bytes).unwrap();
    let mut args = prepared["publication"]["arguments"].clone();
    args["request_id"] = json!("stale-old-base");
    assert_eq!(
        project.prefab_operation("rebase", args).unwrap_err().code,
        "prefab_conflict"
    );
}

#[test]
fn capturing_a_composed_group_bakes_values_without_ownership_metadata() {
    let (_directory, project) = fixture();
    let base = put(&project, BASE, flat("Base"), Value::Null, "base");
    put(
        &project,
        VARIANT,
        variant(&base["revision"]),
        Value::Null,
        "variant",
    );
    publish(&project, &prepared_instance(&project), "instance");
    let captured = project.prefab_operation("capture", json!({"request_id":"capture-composed", "path":"prefabs/captured.prefab.json", "expected_revision":null,
        "scene":"scene.json", "expected_scene_revision":scene_revision(&project), "entity_ids":[INSTANCE],
        "template_id":"ba000000-0000-4000-8000-000000000099", "label":"Baked assembly"})).unwrap();
    assert_eq!(captured["entity_count"], 2);
    assert!(captured["template"].get("composition").is_none());
    for entity in captured["template"]["entities"]
        .as_object()
        .unwrap()
        .values()
    {
        assert!(
            entity["components"]
                .get("engine.prefab_instance@1")
                .is_none()
        );
        assert!(
            entity["components"]
                .get("engine.prefab_composition@1")
                .is_none()
        );
    }
}
