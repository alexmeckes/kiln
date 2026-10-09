//! Authored queries are selected-application observations, not runtime startup.
//! These fixtures exercise projection and guarded inventory independently of the
//! query module's own parsing tests and transport adapters.
use engine_cli::{CliError, project::Project, query::QueryRequest};
use engine_core::{Component, EngineBuilder, SystemDescriptor};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap, fs, path::Path};

const DATA: &str = "fixture.query_data@1";
const TAG: &str = "fixture.query_tag@1";
const MAIN: &str = "main.scene.json";
const PREFAB: &str = "unused.prefab.json";
const RECIPE: &str = "asset-sources/query.asset.json";

thread_local! {
    static STARTUPS: Cell<u32> = const { Cell::new(0) };
    static CHANGED_CATALOG: Cell<bool> = const { Cell::new(false) };
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    payload: Value,
    asset: Option<String>,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tag {}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<Data>(
        DATA,
        json!({"description":"Arbitrary game-owned authored query payload"}),
        |_| Ok(()),
    )?;
    builder.register_component::<Tag>(TAG, json!({}), |_| Ok(()))?;
    builder.register_component_asset_references(
        DATA,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Audio,
            [AssetPathSegment::optional_field("asset")],
        )],
    )?;
    if CHANGED_CATALOG.with(Cell::get) {
        builder.register_component::<Extra>("fixture.query_extra@1", json!({}), |_| Ok(()))?;
    }
    builder.add_startup_system(SystemDescriptor::new("fixture.query_startup"), |_, _| {
        STARTUPS.with(|count| count.set(count.get() + 1));
        Ok(())
    })?;
    Ok(builder)
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
struct Extra {}

fn with_application(test: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        engine_runtime::install_application(application).unwrap();
        test();
    })
    .join()
    .unwrap();
}

fn entity_id(index: usize) -> String {
    format!("95000000-0000-4000-8000-{index:012}")
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn wave() -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(38u32.to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(4i16.to_le_bytes());
    bytes
}

struct Fixture {
    _directory: tempfile::TempDir,
    project: Project,
    asset: String,
}

impl Fixture {
    fn new(count: usize) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene(MAIN, "empty").unwrap();
        let asset = project.import_asset(&wave()).unwrap()["asset_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut scene = project.inspect(MAIN).unwrap()["scene"].clone();
        for index in 0..count {
            let payload = json!({
                "number":index,"null":null,"object":{"a/b~c":{"":17}},
                "numeric_object":{"n":1.0,"nested":[0.0,2.0]},"oversized":null
            });
            let mut components = json!({DATA:{"payload":payload,"asset":asset}});
            if index % 2 == 0 {
                components[TAG] = json!({});
            }
            scene["entities"][entity_id(index)] =
                json!({"label":format!("Entity {index:03}"),"parent":null,"components":components});
        }
        // Raw writes establish fixtures only; all observed mutations below use
        // public operations, except explicit external-change negative controls.
        write_json(&project.root().join(MAIN), &scene);
        Self {
            _directory: directory,
            project,
            asset,
        }
    }

    fn query(&self, request: Value) -> Result<Value, CliError> {
        let starts = STARTUPS.with(Cell::get);
        let result = self.project.query(QueryRequest::from_json(
            &serde_json::to_vec(&request).unwrap(),
        )?);
        assert_eq!(STARTUPS.with(Cell::get), starts, "Query ran game startup");
        result
    }

    fn add_prefab(&self) {
        self.project.prefab_operation("put", json!({
            "request_id":"query-prefab","path":PREFAB,"expected_revision":null,
            "template":{"schema_version":1,"id":entity_id(900),"label":"Query template",
                "entities":{entity_id(901):{"label":"Template entity","parent":null,
                    "components":{DATA:{"payload":{"number":123,"null":null},"asset":self.asset}}}}}
        })).unwrap();
    }

    fn add_recipe(&self) {
        fs::create_dir_all(self.project.root().join("sources")).unwrap();
        fs::write(self.project.root().join("sources/query.wav"), wave()).unwrap();
        let request = json!({"path":RECIPE,"expected_revision":null,"source_hash":self.asset,
            "track":{"id":entity_id(902),"label":"Query source","source_path":"sources/query.wav",
                "asset_id":self.asset,"importer":{"kind":"copy"},"bindings":[{
                    "kind":"reference","scene":MAIN,"entity_id":entity_id(0),"component":DATA,"field":"/asset"}]}});
        let prepared = self
            .project
            .asset_pipeline(
                serde_json::from_value(json!({
            "operation":"prepare","request":request}))
                .unwrap(),
            )
            .unwrap();
        assert_eq!(prepared["ready"], true);
        self.project
            .asset_pipeline(
                serde_json::from_value(json!({
            "operation":"apply","request_id":"query-adopt","request":request,
            "preparation_hash":prepared["preparation_hash"]}))
                .unwrap(),
            )
            .unwrap();
    }

    fn page_all(&self, mut request: Value, limit: usize) -> Vec<Value> {
        request["limit"] = json!(limit);
        let mut rows = Vec::new();
        let mut observation = None;
        loop {
            let page = self.query(request.clone()).unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() <= 64 * 1024);
            if let Some(expected) = &observation {
                assert_eq!(&page["observation"], expected);
            } else {
                observation = Some(page["observation"].clone());
            }
            rows.extend(page["rows"].as_array().unwrap().iter().cloned());
            if page["next_cursor"].is_null() {
                assert_eq!(page["matched_count"], rows.len());
                return rows;
            }
            assert!(!page["rows"].as_array().unwrap().is_empty());
            request["cursor"] = page["next_cursor"].clone();
        }
    }
}

#[test]
fn bundled_registry_queries_authored_transform_fields() {
    // A separate thread prevents selected custom factories from affecting this
    // test of the bundled registry.
    std::thread::spawn(|| {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene(MAIN, "empty").unwrap();
        let mut scene = project.inspect(MAIN).unwrap()["scene"].clone();
        scene["entities"][entity_id(0)] = json!({"label":"Bundled entity","parent":null,
            "components":{"engine.transform3d@1":{"translation":[1.0,2.0,3.0],
                "rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,1.0,1.0]}}});
        write_json(&project.root().join(MAIN), &scene);
        let result = project
            .query(
                QueryRequest::from_json(
                    &serde_json::to_vec(&json!({"operation":"entities",
            "filter":{"components":["engine.transform3d@1"],"predicates":[{
                "path":"/components/engine.transform3d@1/translation/0","op":"eq","value":1}]},
            "fields":["/label","/components/engine.transform3d@1/translation"]}))
                    .unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(result["matched_count"], 1);
        assert_eq!(result["rows"][0]["entity_id"], entity_id(0));
        assert_eq!(
            result["rows"][0]["fields"][1]["value"],
            json!([1.0, 2.0, 3.0])
        );
        assert!(!project.root().join(".engine/builds").exists());
    })
    .join()
    .unwrap();
}

#[test]
fn custom_predicates_project_missing_null_escaped_and_semantic_numeric_values() {
    with_application(|| {
        let fixture = Fixture::new(4);
        fixture.add_prefab();
        let number = format!("/components/{DATA}/payload/number");
        let null_path = format!("/components/{DATA}/payload/null");
        let missing = format!("/components/{DATA}/payload/missing");
        let escaped = format!("/components/{DATA}/payload/object/a~1b~0c/");
        let result = fixture
            .query(json!({"operation":"entities","filter":{
            "paths":[MAIN],"document_kind":"scene","components":[DATA,TAG],
            "predicates":[{"path":number,"op":"eq","value":2.0},
                {"path":null_path,"op":"exists"}]},"fields":[null_path,missing,escaped,"/parent"]}))
            .unwrap();
        assert_eq!(result["matched_count"], 1);
        let row = &result["rows"][0];
        assert_eq!(row["entity_id"], entity_id(2));
        assert_eq!(row["ownership"]["kind"], "local");
        assert_eq!(
            row["fields"][0],
            json!({"path":null_path,"exists":true,"value":null})
        );
        assert_eq!(
            row["fields"][1],
            json!({"path":missing,"exists":false,"value":null})
        );
        assert_eq!(
            row["fields"][2],
            json!({"path":escaped,"exists":true,"value":17})
        );
        assert_eq!(row["fields"][3]["exists"], true);
        assert!(
            row.get("components").is_none(),
            "Compact rows leaked full components"
        );

        for (path, expected) in [(null_path, 4), (missing, 0)] {
            let page = fixture
                .query(json!({"operation":"entities","filter":{"paths":[MAIN],
                "predicates":[{"path":path,"op":"eq","value":null}]}}))
                .unwrap();
            assert_eq!(page["matched_count"], expected);
        }
        let page = fixture
            .query(json!({"operation":"entities","filter":{"paths":[MAIN],
            "predicates":[{"path":format!("/components/{DATA}/payload/numeric_object"),
                "op":"eq","value":{"n":1,"nested":[-0.0,2]}}]}}))
            .unwrap();
        assert_eq!(
            page["matched_count"], 4,
            "Numeric equality must recurse through containers"
        );
        let prefab = fixture
            .query(json!({"operation":"entities","filter":{"document_kind":"prefab"}}))
            .unwrap();
        assert_eq!(prefab["matched_count"], 1);
        assert_eq!(prefab["rows"][0]["ownership"]["kind"], "prefab_source");
    });
}

#[test]
fn tiny_pages_equal_full_scan_and_consumers_match_declared_dependency_graph() {
    with_application(|| {
        let fixture = Fixture::new(29);
        fixture.add_prefab();
        fixture.add_recipe();
        for request in [
            json!({"operation":"entities","fields":["/label"]}),
            json!({"operation":"asset_consumers","asset_id":fixture.asset}),
        ] {
            let full = fixture.page_all(request.clone(), 100);
            assert_eq!(full.len(), 30);
            for limit in [1, 2, 7, 25] {
                assert_eq!(fixture.page_all(request.clone(), limit), full);
            }
        }
        let default = fixture.query(json!({"operation":"entities"})).unwrap();
        assert_eq!(default["rows"].as_array().unwrap().len(), 25);
        let consumers = fixture.page_all(
            json!({"operation":"asset_consumers","asset_id":fixture.asset}),
            2,
        );
        let graph = fixture
            .project
            .asset_pipeline(serde_json::from_value(json!({"operation":"inspect"})).unwrap())
            .unwrap();
        for (row, dependency) in consumers
            .iter()
            .zip(graph["dependencies"].as_array().unwrap())
        {
            for key in [
                "path",
                "document_id",
                "document_kind",
                "entity_id",
                "component",
                "field",
                "kind",
                "asset_id",
            ] {
                assert_eq!(row[key], dependency[key], "Mismatched consumer {key}");
            }
            assert!(row["document_revision"].is_string());
        }
        let guards = fixture
            .query(json!({"operation":"guards","observation":default["observation"]}))
            .unwrap();
        assert_eq!(guards["read_set"], graph["read_set"]);
        assert!(guards["read_set"].get(RECIPE).is_some());
        assert!(guards["read_set"].get(PREFAB).is_some());
        assert_eq!(guards["world_roots"], graph["world_roots"]);
        assert!(!fixture.project.root().join(".engine/builds").exists());
    });
}

#[test]
fn new_unmatched_scene_and_catalog_change_invalidate_tiny_page_observations() {
    with_application(|| {
        let fixture = Fixture::new(3);
        let request = json!({"operation":"entities","filter":{"paths":[MAIN]},"limit":1});
        let first = fixture.query(request.clone()).unwrap();
        let mut next = request.clone();
        next["cursor"] = first["next_cursor"].clone();
        fixture
            .project
            .create_scene("unrelated.scene.json", "empty")
            .unwrap();
        assert_eq!(
            fixture.query(next).unwrap_err().code,
            "stale_query_observation"
        );
        assert_eq!(
            fixture
                .query(json!({"operation":"guards","observation":first["observation"]}))
                .unwrap_err()
                .code,
            "stale_query_observation"
        );
        let fresh = fixture.query(request.clone()).unwrap();
        let mut next = request;
        next["cursor"] = fresh["next_cursor"].clone();
        CHANGED_CATALOG.with(|flag| flag.set(true));
        assert_eq!(
            fixture.query(next).unwrap_err().code,
            "stale_query_observation"
        );
        assert_eq!(
            fixture
                .query(json!({"operation":"guards","observation":fresh["observation"]}))
                .unwrap_err()
                .code,
            "stale_query_observation"
        );
        CHANGED_CATALOG.with(|flag| flag.set(false));
    });
}

#[test]
fn cursor_is_bound_to_filter_projection_and_project() {
    with_application(|| {
        let fixture = Fixture::new(3);
        let first = fixture
            .query(json!({"operation":"entities","limit":1,"fields":["/label"]}))
            .unwrap();
        for changed in [
            json!({"operation":"entities","limit":1,"fields":["/parent"],"cursor":first["next_cursor"]}),
            json!({"operation":"entities","limit":1,"fields":["/label"],"filter":{"components":[TAG]},"cursor":first["next_cursor"]}),
        ] {
            assert_eq!(
                fixture.query(changed).unwrap_err().code,
                "stale_query_cursor"
            );
        }
        let other = Fixture::new(3);
        assert_eq!(
            other
                .query(json!({"operation":"guards","observation":first["observation"]}))
                .unwrap_err()
                .code,
            "stale_query_observation"
        );
    });
}

#[test]
fn bounds_reject_oversized_selected_rows_instead_of_silently_skipping_them() {
    with_application(|| {
        let fixture = Fixture::new(3);
        let source = fixture.project.root().join(MAIN);
        let mut scene: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
        scene["entities"][entity_id(0)]["components"][DATA]["payload"]["oversized"] =
            json!("x".repeat(70 * 1024));
        write_json(&source, &scene);
        let oversized = json!({"operation":"entities","limit":1,
            "fields":[format!("/components/{DATA}/payload/oversized")]});
        assert_eq!(fixture.query(oversized).unwrap_err().code, "query_limit");
        assert_eq!(
            fixture
                .query(json!({"operation":"entities","limit":1,"fields":["/label"]}))
                .unwrap()["rows"][0]["entity_id"],
            entity_id(0)
        );
        scene["entities"][entity_id(0)]["components"][DATA]["payload"]["oversized"] = Value::Null;
        scene["entities"][entity_id(1)]["components"][DATA]["payload"]["oversized"] =
            json!("x".repeat(70 * 1024));
        write_json(&source, &scene);
        let request = json!({"operation":"entities","limit":100,
            "fields":[format!("/components/{DATA}/payload/oversized")]});
        let first = fixture.query(request.clone()).unwrap();
        assert_eq!(first["rows"].as_array().unwrap().len(), 1);
        assert_eq!(first["rows"][0]["entity_id"], entity_id(0));
        assert_eq!(first["matched_count"], 3);
        let mut next = request;
        next["cursor"] = first["next_cursor"].clone();
        assert_eq!(fixture.query(next).unwrap_err().code, "query_limit");
        scene["entities"][entity_id(0)]["components"][DATA]["payload"]["oversized"] =
            json!("x".repeat(24 * 1024));
        write_json(&source, &scene);
        assert_eq!(
            fixture
                .query(json!({"operation":"entities","limit":1,"fields":[
                "/components",format!("/components/{DATA}/payload"),
                format!("/components/{DATA}/payload/oversized")]}))
                .unwrap_err()
                .code,
            "query_limit",
            "Overlapping selected values must count each serialized copy toward the reply bound"
        );
        for invalid in [
            json!({"operation":"entities","limit":0}),
            json!({"operation":"entities","limit":101}),
            json!({"operation":"entities","fields":vec!["/label";33]}),
            json!({"operation":"entities","filter":{"predicates":vec![json!({"path":"/label","op":"exists"});17]}}),
        ] {
            assert_eq!(fixture.query(invalid).unwrap_err().code, "query_limit");
        }
        for invalid in [
            json!({"operation":"entities","fields":["/bad~2escape"]}),
            json!({"operation":"entities","filter":{"components":["missing.component@1"]}}),
            json!({"operation":"entities","filter":{"predicates":[{"path":"/label","op":"eq"}]}}),
            json!({"operation":"entities","filter":{"predicates":[{"path":"/label","op":"exists","value":null}]}}),
        ] {
            assert_eq!(fixture.query(invalid).unwrap_err().code, "invalid_query");
        }
    });
}

#[test]
fn queries_preserve_all_authored_bytes_even_when_projection_fails() {
    with_application(|| {
        let fixture = Fixture::new(3);
        fixture.add_prefab();
        fixture.add_recipe();
        let starts = STARTUPS.with(Cell::get);
        let paths = [MAIN, PREFAB, RECIPE, "sources/query.wav"];
        let before: BTreeMap<_, _> = paths
            .iter()
            .map(|path| (*path, fs::read(fixture.project.root().join(path)).unwrap()))
            .collect();
        let first = fixture
            .query(json!({"operation":"asset_consumers","asset_id":fixture.asset,"limit":1}))
            .unwrap();
        fixture
            .query(json!({"operation":"guards","observation":first["observation"]}))
            .unwrap();
        fixture
            .query(json!({"operation":"entities","fields":["/bad~3"]}))
            .unwrap_err();
        for (path, bytes) in before {
            assert_eq!(fs::read(fixture.project.root().join(path)).unwrap(), bytes);
        }
        assert_eq!(STARTUPS.with(Cell::get), starts);
    });
}
