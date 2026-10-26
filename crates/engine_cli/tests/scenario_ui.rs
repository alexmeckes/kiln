use engine_cli::{project::Project, scenario::ScenarioRequest};
use engine_core::{EngineBuilder, SystemDescriptor};
use engine_features::{UiElement, UiState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::Cell;

const UI: &str = "d7000000-0000-4000-8000-000000000001";
const SCENE: &str = "d7000000-0000-4000-8000-000000000002";
const WORLD: &str = "d7000000-0000-4000-8000-000000000003";
thread_local! {static STARTUPS: Cell<u32> = const {Cell::new(0)};}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Counter {
    steps: u32,
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.enable_player_controls("pause")?;
    builder.register_action("press", "Fixture button", 0., 1.)?;
    builder.register_action("fail", "Fixture failure", 0., 1.)?;
    builder.register_resource("fixture.counter@1", Counter::default(), |_| Ok(()))?;
    builder.add_startup_system(
        SystemDescriptor::new("fixture.ready").after("features.initialize"),
        |world, _| {
            STARTUPS.set(STARTUPS.get() + 1);
            world.insert(
                UI,
                UiState {
                    text: "Ready".into(),
                    visible: true,
                },
            )
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("fixture.count").before("features.ui"),
        |world, context| {
            if context.input.action("fail") > 0. {
                return Err("Fixture step failed".into());
            }
            let steps = {
                let counter = world.resource_mut::<Counter>().unwrap();
                counter.steps += 1;
                counter.steps
            };
            world.get_mut::<UiElement>(UI).unwrap().visible = steps < 2;
            Ok(())
        },
    )?;
    Ok(builder)
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    let scene = json!({"schema_version":1,"id":SCENE,"label":"UI scenario fixture","entities":{
        UI:{"label":"Bound button","parent":null,"components":{
            "engine.ui@1":{"kind":"button","text":"Authored placeholder","rect":[0,0,100,40],"action":"press","binding":{"resource":"fixture.counter@1","pointer":"/steps","format":"Steps {value}"}},
            "engine.ui_text@1":{}
        }},
        WORLD:{"label":"World","parent":null,"components":{"engine.world@1":{"entry_scene":SCENE,"scenes":{SCENE:{"path":"main.scene.json"}},"transitions":{}}}}
    }});
    std::fs::write(directory.path().join("main.scene.json"), scene.to_string()).unwrap();
    (directory, project)
}

fn observation(at: u32, text: &str, visible: bool, viewport: [u32; 2]) -> Value {
    json!({"at":at,"viewport":viewport,"assertions":[
        {"path":format!("/elements/{UI}/text/plain_text"),"op":"eq","value":text},
        {"path":format!("/elements/{UI}/visible"),"op":"eq","value":visible},
        {"path":format!("/elements/{UI}/interactive"),"op":"eq","value":visible},
        {"path":format!("/elements/{UI}/clip/2"),"op":"eq","value":100}
    ]})
}
fn request() -> Value {
    json!({"path":"main.scene.json","ticks":4,"checkpoint_at":2,"actions":[{"actions":{}},{"actions":{}},{"actions":{}},{"actions":{}}],
        "playtest":{"pauses":[{"at":1,"paused":true},{"at":3,"paused":false}]},
        "assertions":[{"path":"/tick","op":"eq","value":2}],
        "ui_observations":[observation(4,"Steps 2",false,[1280,720]),observation(0,"Ready",true,[390,844]),observation(2,"Steps 1",true,[844,390]),observation(1,"Steps 1",true,[390,844]),observation(3,"Steps 1",true,[1280,720])]})
}
fn run(project: &Project, request: Value) -> Value {
    project
        .scenario(serde_json::from_value(request).unwrap())
        .unwrap()
}

#[test]
fn live_ui_observations_keep_boundary_order_pause_restore_and_authoritative_state() {
    std::thread::spawn(|| {
        engine_runtime::install_application(application).unwrap();
        let (directory, project) = fixture();
        let source = std::fs::read(directory.path().join("main.scene.json")).unwrap();
        let authored = project
            .ui_layout(
                serde_json::from_value(json!({"scene":"main.scene.json","viewport":[390,844]}))
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            authored["layout"]["elements"][UI]["text"]["plain_text"],
            "Authored placeholder"
        );
        let request = request();
        let result = run(&project, request.clone());
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(
            result["ui_observation_summary"],
            json!({"requested":5,"observed":5,"passed":5,"failed":0,"missing":0})
        );
        for (index, (at, tick)) in [(4, 2), (0, 0), (2, 1), (1, 1), (3, 1)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(result["ui_observations"][index]["index"], index);
            assert_eq!(result["ui_observations"][index]["at"], at);
            assert_eq!(result["ui_observations"][index]["tick"], tick);
        }
        assert_eq!(result["continuation"]["ui_observations_match"], true);
        assert_eq!(
            result["continuation"]["restored_ui_observation_summary"]["requested"],
            3
        );
        assert_eq!(
            result["continuation"]["restored_ui_observations"][1]["at"],
            2
        );
        let mut legacy = request.clone();
        legacy.as_object_mut().unwrap().remove("ui_observations");
        let without = run(&project, legacy);
        assert_eq!(result["snapshot"], without["snapshot"]);
        assert_eq!(
            result["continuation"]["save"],
            without["continuation"]["save"]
        );
        assert_eq!(
            result["continuation"]["restored_snapshot"],
            without["continuation"]["restored_snapshot"]
        );
        assert!(without.get("ui_observations").is_none());
        assert_eq!(
            std::fs::read(directory.path().join("main.scene.json")).unwrap(),
            source
        );
        let mut compact_request = request.clone();
        compact_request["response"] = json!({"mode":"compact"});
        let compact = run(&project, compact_request);
        assert_eq!(compact["passed"], true);
        assert_eq!(
            compact["ui_observation_summary"],
            result["ui_observation_summary"]
        );
        assert_eq!(compact["continuation"]["ui_observations_match"], true);
        assert!(compact["ui_observations"][0].get("layout").is_none());
        let mut fail = request;
        fail["ui_observations"][2]["assertions"][0]["value"] = json!("Wrong");
        fail["response"] = json!({"mode":"compact"});
        let failed = run(&project, fail);
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["ui_observation_summary"]["failed"], 1);
        assert_eq!(
            failed["ui_observations"][2]["assertions"][0]["passed"],
            false
        );
        assert_eq!(
            failed["ui_observations"][2]["assertions"][0]["actual"],
            "Steps 1"
        );
        assert_eq!(failed["continuation"]["passed"], false);
        assert_eq!(failed["continuation"]["ui_observations_match"], true);
    })
    .join()
    .unwrap();
}

#[test]
fn session_observations_read_active_runtime_and_restore_boundary_zero() {
    std::thread::spawn(|| {
        engine_runtime::install_application(application).unwrap();
        let (_directory, project) = fixture();
        let request = json!({"path":"main.scene.json","mode":"session","ticks":1,"checkpoint_at":0,
            "assertions":[{"path":"/session_tick","op":"eq","value":1}],
            "ui_observations":[observation(1,"Steps 1",true,[390,844]),observation(0,"Ready",true,[1280,720])]});
        let result = run(&project, request);
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(result["continuation"]["ui_observations_match"], true);
        assert_eq!(result["continuation"]["restored_ui_observation_summary"]["requested"], 2);
        assert_eq!(result["ui_observations"][0]["tick"], 1);
    }).join().unwrap();
}

#[test]
fn invalid_observations_reject_before_startup_and_faults_disclose_missing_evidence() {
    std::thread::spawn(|| {
        engine_runtime::install_application(application).unwrap();
        let (_directory, project) = fixture();
        let base = request();
        let mut invalids = vec![];
        // Use a representably out-of-bounds f32; 1_000_000_001 rounds to the
        // valid endpoint 1_000_000_000 before request validation.
        for (field, value) in [("at",json!(5)),("viewport",json!([0,720])),("viewport",json!([1280,32769])),("scroll",json!({UI:[0,1_100_000_000]})),("assertions",json!([]))] {
            let mut invalid = base.clone(); invalid["ui_observations"][0][field] = value; invalids.push(invalid);
        }
        let mut invalid = base.clone(); invalid["ui_observations"] = json!(vec![observation(0,"Ready",true,[390,844]);17]); invalids.push(invalid);
        let mut invalid = base.clone(); invalid["ui_observations"] = json!(vec![json!({"at":0,"viewport":[390,844],"assertions":vec![json!({"path":"/viewport","op":"exists"});65]});2]); invalids.push(invalid);
        let mut invalid = base.clone(); invalid["ui_observations"][0]["assertions"][0]["value"] = json!("x".repeat(65536)); invalids.push(invalid);
        for invalid in invalids {
            let request: ScenarioRequest = serde_json::from_value(invalid).unwrap();
            assert!(project.scenario(request).is_err());
        }
        let profile: engine_cli::profile::ProfileRequest = serde_json::from_value(json!({"scenario":base})).unwrap();
        assert_eq!(profile.validate().unwrap_err().code,"profile_ui_observations");
        assert_eq!(STARTUPS.get(), 0);
        let failure = run(&project,json!({"path":"main.scene.json","ticks":3,"actions":[{"actions":{"fail":1}}],
            "assertions":[{"path":"/tick","op":"exists"}],
            "ui_observations":[observation(0,"Ready",true,[390,844]),observation(2,"Steps 2",false,[390,844])]}));
        assert_eq!(failure["passed"], false);
        assert_eq!(failure["ui_observation_summary"], json!({"requested":2,"observed":1,"passed":1,"failed":0,"missing":1}));
    }).join().unwrap();
}
