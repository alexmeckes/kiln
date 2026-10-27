//! BigNum scenario assertions, UI text, discovery and request schemas through a fixture application.
use engine_cli::{discovery::DiscoveryRequest, project::Project, scenario};
use engine_core::numeric::{BIGNUM_TYPE, BigNum};
use engine_core::{EngineBuilder, SystemDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const UI: &str = "d8000000-0000-4000-8000-000000000001";
const SCENE: &str = "d8000000-0000-4000-8000-000000000002";
const GOLD: &str = "/resources/fixture.wallet@1/gold";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Wallet {
    gold: BigNum,
}

// BigNum has no Default (EI-042), so the state struct spells it out.
impl Default for Wallet {
    fn default() -> Self {
        Wallet {
            gold: BigNum::parse_lenient("1e300").unwrap(),
        }
    }
}

fn plain_application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.register_resource("fixture.wallet@1", Wallet::default(), |_| Ok(()))?;
    // Multiply by 1.5 each tick: 1e300 reaches exactly 5.0625e300 after four.
    builder.add_system(
        SystemDescriptor::new("fixture.grow").before("features.ui"),
        |world, _| {
            let wallet = world.resource_mut::<Wallet>().unwrap();
            wallet.gold = wallet.gold.mul_f64(1.5).map_err(|e| e.to_string())?;
            Ok(())
        },
    )?;
    Ok(builder)
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = plain_application()?;
    builder.enable_big_numbers();
    Ok(builder)
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("web")).unwrap();
    let project = Project::open(directory.path()).unwrap();
    let scene = json!({"schema_version":1,"id":SCENE,"label":"Numeric scenario fixture","entities":{
        UI:{"label":"Hoard label","parent":null,"components":{
            "engine.ui@1":{"kind":"text","text":"Authored placeholder","rect":[0,0,200,40],"binding":{"resource":"fixture.wallet@1","pointer":"/gold","format":"Hoard {value:big}"}},
            "engine.ui_text@1":{}
        }}
    }});
    std::fs::write(directory.path().join("main.scene.json"), scene.to_string()).unwrap();
    (directory, project)
}

fn with_application(factory: fn() -> Result<EngineBuilder, String>, test: fn(Project)) {
    // Application installation is thread-local; leave other test registries alone.
    std::thread::spawn(move || {
        engine_runtime::install_application(factory).unwrap();
        let (_directory, project) = fixture();
        test(project);
    })
    .join()
    .unwrap();
}

fn request(assertions: Value) -> Value {
    json!({"path":"main.scene.json","ticks":4,"actions":[],"assertions":assertions,
        "ui_observations":[
            {"at":1,"viewport":[400,300],"assertions":[
                {"path":format!("/elements/{UI}/text/plain_text"),"op":"eq","value":"Hoard 1.5dk"}]},
            {"at":4,"viewport":[400,300],"assertions":[
                {"path":format!("/elements/{UI}/text/plain_text"),"op":"eq","value":"Hoard 5.06dk"}]}]})
}

fn run(project: &Project, request: Value) -> Result<Value, engine_cli::CliError> {
    project.scenario(serde_json::from_value(request).unwrap())
}

fn big(op: &str, value: Value) -> Value {
    json!({"path":GOLD,"op":op,"value":value,"numeric":"big"})
}

#[test]
fn big_assertions_compare_values_exactly_and_ui_text_follows_the_notation() {
    with_application(application, |project| {
        let passing = [
            big("eq", json!("5.0625e300")),
            big("eq", json!("50.625E299")),
            big("gt", json!("5e300")),
            big("lte", json!("5.0625e300")),
            big("gte", json!(0)),
        ];
        let result = run(&project, request(json!(passing))).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        // The final state is canonical text, and the UI shows it floored.
        assert_eq!(
            result["snapshot"]["resources"]["fixture.wallet@1"],
            json!({"gold":"5.0625e300"})
        );
        assert_eq!(result["ui_observation_summary"]["passed"], 2);
        for (row, expected) in result["assertions"]
            .as_array()
            .unwrap()
            .iter()
            .zip(&passing)
        {
            assert_eq!(row["numeric"], "big");
            assert_eq!(row["expected"], expected["value"]);
            assert_eq!(row["actual"], "5.0625e300");
        }

        let failing = [
            big("lt", json!("5.0625e300")),
            json!({"path":"/scene/label","op":"gte","value":0,"numeric":"big"}),
            json!({"path":"/tick","op":"eq","value":4}),
        ];
        let result = run(&project, request(json!(failing))).unwrap();
        let rows = result["assertions"].as_array().unwrap();
        assert_eq!(result["passed"], false);
        assert_eq!(rows[0]["passed"], false);
        assert_eq!(rows[1]["passed"], false);
        assert_eq!(rows[1]["numeric"], "big");
        // Requests without the field keep today's rows.
        assert_eq!(rows[2]["passed"], true);
        assert!(rows[2].get("numeric").is_none());
    });
}

#[test]
fn invalid_big_assertions_are_rejected_before_startup() {
    with_application(application, |project| {
        for assertion in [
            json!({"path":GOLD,"op":"exists","numeric":"big"}),
            big("eq", json!(true)),
            big("eq", json!(-1)),
            big("eq", json!("abc")),
            big("gt", json!("1e99999999999999999999")),
            json!({"path":GOLD,"op":"eq","numeric":"big"}),
        ] {
            let error = run(&project, request(json!([assertion.clone()]))).unwrap_err();
            assert_eq!(error.code, "invalid_assertion", "{assertion}: {error:?}");
        }
    });
}

#[test]
fn numeric_types_are_discoverable_only_when_enabled() {
    fn discover(project: &Project, request: Value) -> Value {
        project
            .discover(DiscoveryRequest::from_json(&serde_json::to_vec(&request).unwrap()).unwrap())
            .unwrap()
    }
    with_application(application, |project| {
        let listed = discover(&project, json!({"operation":"list","kind":"numeric_type"}));
        assert_eq!(listed["matched_count"], 1);
        assert_eq!(listed["rows"][0]["name"], BIGNUM_TYPE);
        let schema = discover(
            &project,
            json!({"operation":"get","kind":"numeric_type","name":BIGNUM_TYPE,"pointer":"/schema"}),
        );
        assert_eq!(
            schema["value"],
            serde_json::from_str::<Value>(BigNum::JSON_SCHEMA).unwrap()
        );
        let found = discover(&project, json!({"operation":"list","search":"big"}));
        assert!(
            found["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| { row["kind"] == "numeric_type" && row["name"] == BIGNUM_TYPE })
        );
    });
    with_application(plain_application, |project| {
        let listed = discover(&project, json!({"operation":"list","kind":"numeric_type"}));
        assert_eq!(listed["matched_count"], 0);
    });
}

#[test]
fn request_schemas_declare_the_numeric_mode_and_the_discovery_kind() {
    let assertions = &scenario::request_schema()["properties"]["assertions"]["items"];
    assert_eq!(assertions["properties"]["numeric"]["enum"], json!(["big"]));
    assert!(
        assertions["allOf"]
            .to_string()
            .contains(r#""required":["numeric"]"#)
    );
    let kinds = &engine_cli::discovery::request_schema()["oneOf"][0]["properties"]["kind"];
    assert!(kinds.to_string().contains("numeric_type"));
}
