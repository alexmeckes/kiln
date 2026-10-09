//! Operation-level character reimport regressions use the licensed GLB fixture,
//! authored local overlays and the same guarded preparation/publication API.
use engine_cli::{CliError, project::Project, store::digest};
use serde_json::{Value, json};
use std::fs;

const GLB: &[u8] = include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb");
const SCENE: &str = "98000000-0000-4000-8000-000000000001";
const ROOT: &str = "98000000-0000-4000-8000-000000000002";
const ANCHOR: &str = "98000000-0000-4000-8000-000000000003";
const RECIPE: &str = "98000000-0000-4000-8000-000000000004";
const ART_ANCHOR: &str = "98000000-0000-4000-8000-000000000005";
const SECOND_ART_ANCHOR: &str = "98000000-0000-4000-8000-000000000006";
const SCENE_PATH: &str = "main.scene.json";
const SOURCE_PATH: &str = "sources/character.glb";
const RECIPE_PATH: &str = "asset-sources/character.asset.json";

struct Fixture {
    _directory: tempfile::TempDir,
    project: Project,
    initial: Value,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let asset = project.import_asset(GLB).unwrap();
        let inspected = engine_assets::CharacterAsset::parse(GLB).unwrap();
        let clips = json!({
            "locomotion":{"source":inspected.clips[0].name,"looped":true},
            "idle":{"source":null,"looped":true}
        });
        let fragment = project
            .character(
                serde_json::from_value(json!({
                    "operation":"prepare","asset_id":asset["asset_id"],"root_id":ROOT,
                    "clips":clips,"autoplay":null
                }))
                .unwrap(),
            )
            .unwrap();
        let mut scene = json!({"schema_version":1,"id":SCENE,"label":"Authored character", "entities":fragment["entities"]});
        scene["entities"][ANCHOR] = json!({"label":"Art anchor","parent":null,
            "components":{"engine.transform3d@1":engine_core::Transform::default()}});
        scene["entities"][ROOT]["parent"] = json!(ANCHOR);
        scene["entities"][ROOT]["label"] = json!("Player art");
        scene["entities"][ROOT]["components"]["engine.transform3d@1"] = json!({
            "translation":[3.25,0.5,-2.0],"rotation":[0.0,0.0,0.0,1.0],"scale":[0.75,0.75,0.75]
        });
        // A game-authored alias is deliberately absent from the import recipe.
        let authored_clip =
            scene["entities"][ROOT]["components"]["engine.rig@1"]["clips"]["idle"].clone();
        scene["entities"][ROOT]["components"]["engine.rig@1"]["clips"]["authored_pulse"] =
            authored_clip;
        let model = engine_runtime::parse_scene(&scene.to_string()).unwrap();
        project.validate_assets(&model).unwrap();
        fs::write(
            project.root().join(SCENE_PATH),
            serde_json::to_vec_pretty(&scene).unwrap(),
        )
        .unwrap();
        fs::create_dir(project.root().join("sources")).unwrap();
        fs::write(project.root().join(SOURCE_PATH), GLB).unwrap();
        let initial = json!({"path":RECIPE_PATH,"expected_revision":null,"source_hash":asset["asset_id"],"track":{
            "id":RECIPE,"label":"Player character","source_path":SOURCE_PATH,"asset_id":asset["asset_id"],
            "importer":{"kind":"character","clips":clips,"autoplay":null},
            "bindings":[{"kind":"character","scene":SCENE_PATH,"root_id":ROOT}]
        }});
        Self {
            _directory: directory,
            project,
            initial,
        }
    }

    fn call(&self, request: Value) -> Result<Value, CliError> {
        self.project
            .asset_pipeline(serde_json::from_value(request).unwrap())
    }

    fn prepare(&self, request: &Value) -> Result<Value, CliError> {
        self.call(json!({"operation":"prepare","request":request}))
    }

    fn publish(&self, request: &Value, plan: &Value, id: &str) -> Value {
        self.call(
            json!({"operation":"apply","request_id":id,"request":request,
            "preparation_hash":plan["preparation_hash"]}),
        )
        .unwrap()
    }

    fn adopt(&self) {
        let plan = self.prepare(&self.initial).unwrap();
        assert_eq!(plan["ready"], true);
        self.publish(&self.initial, &plan, "adopt-character");
    }

    fn scene(&self) -> Value {
        serde_json::from_slice(&fs::read(self.project.root().join(SCENE_PATH)).unwrap()).unwrap()
    }

    fn write_scene(&self, scene: &Value) {
        let model = engine_runtime::parse_scene(&scene.to_string()).unwrap();
        self.project.validate_assets(&model).unwrap();
        fs::write(
            self.project.root().join(SCENE_PATH),
            serde_json::to_vec_pretty(scene).unwrap(),
        )
        .unwrap();
    }

    fn changed_source(&self, bytes: &[u8]) -> Value {
        fs::write(self.project.root().join(SOURCE_PATH), bytes).unwrap();
        let observation = self
            .call(json!({"operation":"inspect","path":RECIPE_PATH}))
            .unwrap();
        json!({"path":RECIPE_PATH,"expected_revision":observation["read_set"][RECIPE_PATH]["revision"],
            "source_hash":observation["source"]["hash"]})
    }
}

fn change_glb_json(change: impl FnOnce(&mut Value)) -> Vec<u8> {
    let json_length = u32::from_le_bytes(GLB[12..16].try_into().unwrap()) as usize;
    let mut value: Value = serde_json::from_slice(&GLB[20..20 + json_length]).unwrap();
    change(&mut value);
    let mut json = serde_json::to_vec(&value).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let remaining_chunks = &GLB[20 + json_length..];
    let mut result = b"glTF".to_vec();
    result.extend(2_u32.to_le_bytes());
    result.extend(((20 + json.len() + remaining_chunks.len()) as u32).to_le_bytes());
    result.extend((json.len() as u32).to_le_bytes());
    result.extend(0x4e4f_534a_u32.to_le_bytes());
    result.extend(json);
    result.extend(remaining_chunks);
    // Changes below must be valid source assets, not parser-error substitutes.
    engine_assets::CharacterAsset::parse(&result).unwrap();
    result
}

fn material_variant() -> Vec<u8> {
    change_glb_json(|value| {
        value["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"] =
            json!([0.15, 0.3, 0.85, 1.0]);
    })
}

fn mesh_entity(scene: &Value) -> String {
    scene["entities"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, entity)| entity["components"].get("engine.skin@1").is_some())
        .map(|(id, _)| id.clone())
        .unwrap()
}

fn source_root_entity(scene: &Value) -> String {
    scene["entities"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, entity)| {
            entity["parent"] == ROOT && entity["components"].get("engine.joint@1").is_some()
        })
        .map(|(id, _)| id.clone())
        .unwrap()
}

fn insert_art_anchor(scene: &mut Value, id: &str, parent: &str) {
    scene["entities"][id] = json!({"label":"Authored feet alignment","parent":parent,
        "components":{"engine.transform3d@1":{"translation":[0.0,-0.15,0.0],
            "rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,1.0,1.0]}}});
}

#[test]
fn transform_only_art_anchors_preserve_imported_parent_identity_and_survive_reimport() {
    let fixture = Fixture::new();
    let mut authored = fixture.scene();
    let node = source_root_entity(&authored);
    insert_art_anchor(&mut authored, ART_ANCHOR, ROOT);
    insert_art_anchor(&mut authored, SECOND_ART_ANCHOR, ART_ANCHOR);
    authored["entities"][&node]["parent"] = json!(SECOND_ART_ANCHOR);
    fixture.write_scene(&authored);
    fixture.adopt();
    assert_eq!(fixture.scene(), authored);

    let replacement = material_variant();
    let request = fixture.changed_source(&replacement);
    let plan = fixture.prepare(&request).unwrap();
    assert_eq!(plan["ready"], true);
    fixture.publish(&request, &plan, "update-with-art-anchors");
    let record: Value =
        serde_json::from_slice(&fs::read(fixture.project.root().join(RECIPE_PATH)).unwrap())
            .unwrap();
    let generated = record["generated"][0].as_object().unwrap();
    assert!(!generated.contains_key(ART_ANCHOR));
    assert!(!generated.contains_key(SECOND_ART_ANCHOR));
    assert_eq!(generated[&node]["parent"], ROOT);
    for entity in authored["entities"].as_object_mut().unwrap().values_mut() {
        if let Some(mesh) = entity["components"].get_mut("engine.mesh@1") {
            mesh["asset"] = json!(digest(&replacement));
        }
    }
    assert_eq!(fixture.scene(), authored);
}

#[test]
fn art_anchor_exception_rejects_intervening_imported_nodes_and_physics_authority() {
    for physical_anchor in [false, true] {
        let fixture = Fixture::new();
        let mut authored = fixture.scene();
        if physical_anchor {
            let node = source_root_entity(&authored);
            insert_art_anchor(&mut authored, ART_ANCHOR, ROOT);
            authored["entities"][ART_ANCHOR]["components"]["engine.rigid_body@1"] = json!({
                "kind":"kinematic","mass":1.0,"restitution":0.0,"friction":0.5,
                "velocity":[0.0,0.0,0.0],"gravity_scale":0.0
            });
            authored["entities"][ART_ANCHOR]["components"]["engine.collider@1"] = json!({
                "shape":"sphere","sensor":false
            });
            authored["entities"][&node]["parent"] = json!(ART_ANCHOR);
        } else {
            // Sibling-to-sibling reparenting is a valid acyclic hierarchy, but
            // reaches the expected parent through another imported joint.
            let parsed = engine_assets::CharacterAsset::parse(GLB).unwrap();
            let (first, sibling) = parsed
                .nodes
                .iter()
                .find_map(|node| {
                    node.parent.and_then(|parent| {
                        parsed
                            .nodes
                            .iter()
                            .find(|other| other.index != node.index && other.parent == Some(parent))
                            .map(|other| (node.index, other.index))
                    })
                })
                .unwrap();
            let node = engine_cli::character::node_id(ROOT, first).unwrap();
            let sibling = engine_cli::character::node_id(ROOT, sibling).unwrap();
            authored["entities"][&node]["parent"] = json!(sibling);
        }
        fixture.write_scene(&authored);
        let error = fixture.prepare(&fixture.initial).unwrap_err();
        assert_eq!(error.code, "asset_binding_mismatch");
        assert_eq!(error.details["path"], "/parent");
        assert_eq!(fixture.scene(), authored);
        assert!(!fixture.project.root().join(RECIPE_PATH).exists());
    }
}

#[test]
fn cyclic_art_anchors_are_rejected_before_recipe_adoption() {
    let fixture = Fixture::new();
    let mut authored = fixture.scene();
    let node = source_root_entity(&authored);
    insert_art_anchor(&mut authored, ART_ANCHOR, SECOND_ART_ANCHOR);
    insert_art_anchor(&mut authored, SECOND_ART_ANCHOR, ART_ANCHOR);
    authored["entities"][&node]["parent"] = json!(ART_ANCHOR);
    let bytes = serde_json::to_vec_pretty(&authored).unwrap();
    fs::write(fixture.project.root().join(SCENE_PATH), &bytes).unwrap();
    let error = fixture.prepare(&fixture.initial).unwrap_err();
    assert_eq!(error.code, "asset_inventory_invalid_document");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "hierarchy_cycle")
    );
    assert_eq!(
        fs::read(fixture.project.root().join(SCENE_PATH)).unwrap(),
        bytes
    );
    assert!(!fixture.project.root().join(RECIPE_PATH).exists());
}

#[test]
fn copy_recipe_cannot_bypass_indexed_character_palette_compatibility() {
    let fixture = Fixture::new();
    let reordered = change_glb_json(|value| {
        value["skins"][0]["joints"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1)
    });
    let original = fixture.scene();
    let mesh = mesh_entity(&original);
    let mut request = fixture.initial.clone();
    request["track"]["importer"] = json!({"kind":"copy"});
    request["track"]["bindings"] = json!([{"kind":"reference","scene":SCENE_PATH,
        "entity_id":mesh,"component":"engine.mesh@1","field":"/asset"}]);
    request["source_hash"] = json!(digest(&reordered));
    fs::write(fixture.project.root().join(SOURCE_PATH), &reordered).unwrap();
    let error = fixture.prepare(&request).unwrap_err();
    assert_eq!(error.code, "asset_character_recipe_required");
    assert_eq!(fixture.scene(), original);
    assert!(!fixture.project.root().join(RECIPE_PATH).exists());
    assert!(fixture.project.asset_bytes(&digest(&reordered)).is_err());
}

#[test]
fn initial_character_adoption_rejects_an_unrelated_mesh_and_reordered_local_palette() {
    for palette in [false, true] {
        let fixture = Fixture::new();
        let mut local = fixture.scene();
        let mesh = mesh_entity(&local);
        let expected_path = if palette {
            local["entities"][&mesh]["components"]["engine.skin@1"]["joints"]
                .as_array_mut()
                .unwrap()
                .swap(0, 1);
            "/components/engine.skin@1"
        } else {
            let unrelated = fixture.project.import_asset(&material_variant()).unwrap();
            local["entities"][&mesh]["components"]["engine.mesh@1"]["asset"] =
                unrelated["asset_id"].clone();
            "/components/engine.mesh@1"
        };
        // Both are ordinary valid scenes; only adoption's provenance check rejects.
        fixture.write_scene(&local);
        let error = fixture.prepare(&fixture.initial).unwrap_err();
        assert_eq!(error.code, "asset_binding_mismatch");
        assert_eq!(error.details["path"], expected_path);
        assert_eq!(fixture.scene(), local);
        assert!(!fixture.project.root().join(RECIPE_PATH).exists());
    }
}

#[test]
fn compatible_reimport_updates_source_and_preserves_authored_clip_root_and_entity_ids() {
    let fixture = Fixture::new();
    let original = fixture.scene();
    fixture.adopt();
    let replacement = material_variant();
    assert_ne!(
        engine_assets::CharacterAsset::parse(GLB)
            .unwrap()
            .primitives[0]
            .material
            .color,
        engine_assets::CharacterAsset::parse(&replacement)
            .unwrap()
            .primitives[0]
            .material
            .color
    );
    let request = fixture.changed_source(&replacement);
    let plan = fixture.prepare(&request).unwrap();
    assert_eq!(plan["ready"], true);
    assert_eq!(fixture.scene(), original);
    let new_id = digest(&replacement);
    assert!(fixture.project.asset_bytes(&new_id).is_err());
    let receipt = fixture.publish(&request, &plan, "update-character");
    assert_eq!(receipt["status"], "committed");
    let mut expected = original;
    for entity in expected["entities"].as_object_mut().unwrap().values_mut() {
        if let Some(mesh) = entity["components"].get_mut("engine.mesh@1") {
            mesh["asset"] = json!(new_id);
        }
    }
    assert_eq!(fixture.scene(), expected);
    assert_eq!(fixture.project.asset_bytes(&new_id).unwrap(), replacement);
    let record: Value =
        serde_json::from_slice(&fs::read(fixture.project.root().join(RECIPE_PATH)).unwrap())
            .unwrap();
    assert_eq!(record["asset_id"], new_id);
    assert!(
        record["generated"][0][ROOT]["components"]["engine.rig@1"]["clips"]
            .get("authored_pulse")
            .is_none()
    );
    assert_eq!(
        fixture.publish(&request, &plan, "update-character"),
        receipt
    );
}

#[test]
fn changed_node_identity_palette_and_missing_selected_clip_reject_without_publication() {
    let fixture = Fixture::new();
    fixture.adopt();
    let original = fs::read(fixture.project.root().join(SCENE_PATH)).unwrap();
    let original_recipe = fs::read(fixture.project.root().join(RECIPE_PATH)).unwrap();
    let replacements = [
        (
            change_glb_json(|value| value["nodes"][0]["name"] = json!("renamed_source_node")),
            "asset_character_topology_changed",
        ),
        (
            change_glb_json(|value| {
                value["skins"][0]["joints"]
                    .as_array_mut()
                    .unwrap()
                    .swap(0, 1)
            }),
            "asset_character_topology_changed",
        ),
        (
            change_glb_json(|value| value["animations"][0]["name"] = json!("renamed_source_clip")),
            "character_invalid",
        ),
    ];
    for (replacement, expected_code) in replacements {
        let request = fixture.changed_source(&replacement);
        let error = fixture.prepare(&request).unwrap_err();
        assert_eq!(error.code, expected_code);
        assert_eq!(
            fs::read(fixture.project.root().join(SCENE_PATH)).unwrap(),
            original
        );
        assert_eq!(
            fs::read(fixture.project.root().join(RECIPE_PATH)).unwrap(),
            original_recipe
        );
        assert!(fixture.project.asset_bytes(&digest(&replacement)).is_err());
    }
}
