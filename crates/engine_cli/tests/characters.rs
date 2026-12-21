use engine_cli::{character::CharacterRequest, project::Project};
use serde_json::json;

const ROOT: &str = "fa000000-0000-4000-8000-000000000001";

#[test]
fn mcp_discovers_and_executes_the_same_read_only_character_contract() {
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let asset = project
        .import_asset(include_bytes!(
            "../../../test-assets/characters/Fox/Fox.glb"
        ))
        .unwrap();
    let mut adapter =
        engine_cli::mcp::McpAdapter::new_with_surface(folder.path(), folder.path(), true, true)
            .unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    assert!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "kiln_character")
    );
    let request = json!({"operation":"inspect","asset_id":asset["asset_id"]});
    let expected = project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let response = adapter.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_character","arguments":{"request":request}}})).unwrap();
    assert_eq!(response["result"]["structuredContent"]["ok"], true);
    assert_eq!(response["result"]["structuredContent"]["result"], expected);
}

#[test]
fn preparation_defers_game_wide_invariants_to_the_merged_scene() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.model_registry_mut().register_scene_validator(
            "fixture.requires_player",
            |scene| {
                if scene
                    .entities
                    .contains_key("fa000000-0000-4000-8000-000000000099")
                {
                    vec![]
                } else {
                    vec![engine_model::Diagnostic::new(
                        "player_required",
                        "/entities",
                        "Full game requires its player",
                    )]
                }
            },
        )?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let asset = project
        .import_asset(include_bytes!(
            "../../../test-assets/characters/CesiumMan/CesiumMan.glb"
        ))
        .unwrap();
    let prepared = project
        .character(
            serde_json::from_value(
                json!({"operation":"prepare","asset_id":asset["asset_id"],"root_id":ROOT}),
            )
            .unwrap(),
        )
        .unwrap();
    let fragment = json!({"schema_version":1,"id":"fa000000-0000-4000-8000-000000000002","label":"Fixture","entities":prepared["entities"]});
    let errors = engine_runtime::parse_scene(&fragment.to_string()).unwrap_err();
    assert!(
        errors.iter().any(|e| e.code == "player_required"),
        "Whole-scene validation must still reject the incomplete scene"
    );
}

#[test]
fn real_characters_prepare_stable_inspectable_bindings_and_reject_wrong_palettes() {
    for bytes in [
        include_bytes!("../../../test-assets/characters/Fox/Fox.glb").as_slice(),
        include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb").as_slice(),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let project = Project::open(folder.path()).unwrap();
        let asset_id = project.import_asset(bytes).unwrap()["asset_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let inspection = project
            .character(CharacterRequest::Inspect {
                asset_id: asset_id.clone(),
            })
            .unwrap();
        assert_eq!(inspection["summary"]["skins"], 1);
        assert!(
            !inspection["summary"]["clips"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let request = json!({"operation":"prepare","asset_id":asset_id,"root_id":ROOT});
        let prepared = project
            .character(serde_json::from_value(request.clone()).unwrap())
            .unwrap();
        assert_eq!(
            prepared,
            project
                .character(serde_json::from_value(request).unwrap())
                .unwrap()
        );
        assert!(
            !folder.path().join("scene.json").exists(),
            "Preparation must remain read-only"
        );
        let value = json!({"schema_version":1,"id":"fa000000-0000-4000-8000-000000000002","label":"Character","entities":prepared["entities"]});
        let mut scene = engine_runtime::parse_scene(&value.to_string()).unwrap();
        project.validate_assets(&scene).unwrap();
        let mut run = engine_runtime::Simulation::new(scene.clone(), 1).unwrap();
        for _ in 0..25 {
            run.step(Default::default()).unwrap();
        }
        let palette = run.presentation().into_iter().find_map(|e| e.skin).unwrap();
        assert!(palette.joint_world_matrices.len() > 10);
        let mesh = scene
            .entities
            .values_mut()
            .find(|e| e.components.contains_key("engine.skin@1"))
            .unwrap();
        mesh.components.get_mut("engine.skin@1").unwrap()["joints"]
            .as_array_mut()
            .unwrap()
            .pop();
        let error = project.validate_assets(&scene).unwrap_err();
        assert_eq!(error.code, "character_invalid");
    }
}

#[test]
fn missing_clip_and_malformed_glb_have_structured_diagnostics() {
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let asset = project
        .import_asset(include_bytes!(
            "../../../test-assets/characters/Fox/Fox.glb"
        ))
        .unwrap();
    let error = project
        .character(
            serde_json::from_value(json!({
                "operation":"prepare","asset_id":asset["asset_id"],"root_id":ROOT,
                "clips":{"run":{"source":"missing","looped":true}}
            }))
            .unwrap(),
        )
        .unwrap_err();
    assert_eq!(error.code, "character_invalid");
    assert_eq!(error.details["clip"], "missing");
    assert!(
        error.details["available"]
            .as_array()
            .unwrap()
            .contains(&json!("Run"))
    );
    let errors = engine_assets::CharacterAsset::parse(b"invalid").unwrap_err();
    assert!(!errors[0].code.is_empty());
    assert_eq!(
        errors[0].path, "",
        "The empty JSON pointer identifies the malformed root container"
    );
}

#[allow(dead_code)]
#[path = "../../engine_assets/tests/support/mod.rs"]
mod morph_fixture;
#[test]
fn morph_preparation_preserves_aliases_defaults_and_validates_exact_asset_target_count() {
    let mut f = morph_fixture::Fixture::new();
    let delta = f.floats(&[0., 0., 1., 0., 0., 1., 0., 0., 1.], 3, "VEC3");
    f.document["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":delta}]);
    f.document["meshes"][0]["weights"] = json!([0.25]);
    let times = f.floats(&[0., 1.], 2, "SCALAR");
    let values = f.floats(&[0., 1.], 2, "SCALAR");
    f.document["animations"] = json!([{"name":"Face","channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],"samplers":[{"input":times,"output":values,"interpolation":"LINEAR"}]}]);
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let asset = project.import_asset(&f.bytes()).unwrap();
    let request = json!({"operation":"prepare","asset_id":asset["asset_id"],"root_id":ROOT,"clips":{"smile":{"source":"Face","looped":true}},"autoplay":"smile"});
    let prepared = project
        .character(serde_json::from_value(request).unwrap())
        .unwrap();
    let mut scene:engine_model::Scene=serde_json::from_value(json!({"schema_version":1,"id":"fa000000-0000-4000-8000-000000000002","label":"Morph import","entities":prepared["entities"]})).unwrap();
    project.validate_assets(&scene).unwrap();
    let mesh = scene
        .entities
        .iter()
        .find(|(_, e)| e.components.contains_key(engine_core::MORPH_WEIGHTS))
        .map(|(id, _)| id.clone())
        .unwrap();
    assert_eq!(
        scene.entities[&mesh].components[engine_core::MORPH_WEIGHTS]["weights"],
        json!([0.25])
    );
    assert_eq!(
        scene.entities[&mesh].components[engine_features::MORPH_ANIMATION]["autoplay"],
        "smile"
    );
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let mut engine = builder.build(scene.clone(), 7).unwrap();
    engine.advance(30, Default::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<engine_core::MorphWeights>(&mesh)
            .unwrap()
            .weights,
        vec![0.5]
    );
    scene
        .entities
        .get_mut(&mesh)
        .unwrap()
        .components
        .get_mut(engine_core::MORPH_WEIGHTS)
        .unwrap()["weights"] = json!([0., 0.]);
    assert!(project.validate_assets(&scene).is_err());
    assert!(!folder.path().join("scene.json").exists());
}
