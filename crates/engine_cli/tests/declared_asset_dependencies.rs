//! Independent game-owned dependencies exercise project operations without
//! teaching the CLI the fixture's component name or schema. The fake web files
//! establish package contents only; browser execution has a separate proof.
use engine_cli::{CliError, project::Project};
use engine_core::{Component, EngineBuilder, SystemDescriptor};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap, fs, path::Path};

const MEDIA: &str = "fixture.media@1";
const ENTITY: &str = "94000000-0000-4000-8000-000000000001";
const PREFAB: &str = "94000000-0000-4000-8000-000000000002";
const RECIPE: &str = "94000000-0000-4000-8000-000000000003";
const RECIPE_PATH: &str = "asset-sources/dormant.asset.json";
const ESCAPED_FIELD: &str = "/choices/boss~1phase~02/asset";
const UNDECLARED_HASH: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";

thread_local! {
    static STARTUPS: Cell<u32> = const { Cell::new(0) };
    // Tests can change one declaration while source documents stay byte-identical.
    static OPTIONAL_KIND: Cell<AssetKind> = const { Cell::new(AssetKind::Audio) };
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Variant {
    asset: String,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Media {
    optional_sound: Option<String>,
    variants: Vec<Variant>,
    choices: BTreeMap<String, Variant>,
    ordinary_hash: String,
    tuning: u32,
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<Media>(
        MEDIA,
        json!({"description":"Game-owned dormant media"}),
        |_| Ok(()),
    )?;
    builder.register_component_asset_references(
        MEDIA,
        vec![
            AssetReferenceDeclaration::new(
                OPTIONAL_KIND.with(Cell::get),
                [AssetPathSegment::optional_field("optional_sound")],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Audio,
                [
                    AssetPathSegment::field("variants"),
                    AssetPathSegment::array_items(4),
                    AssetPathSegment::field("asset"),
                ],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Audio,
                [
                    AssetPathSegment::field("choices"),
                    AssetPathSegment::object_values(4),
                    AssetPathSegment::field("asset"),
                ],
            ),
        ],
    )?;
    builder.add_startup_system(SystemDescriptor::new("fixture.start"), |_, _| {
        STARTUPS.with(|count| count.set(count.get() + 1));
        Ok(())
    })?;
    Ok(builder)
}

fn with_application(test: impl FnOnce() + Send + 'static) {
    // Application factories are thread-local and install once. Each test owns a
    // fresh thread, independent of the Rust harness's worker reuse.
    std::thread::spawn(move || {
        engine_runtime::install_application(application).unwrap();
        test();
    })
    .join()
    .unwrap();
}

fn wave(sample: i16) -> Vec<u8> {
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
    bytes.extend(sample.to_le_bytes());
    bytes
}

struct Fixture {
    _directory: tempfile::TempDir,
    project: Project,
    assets: [String; 3],
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene("main.scene.json", "empty").unwrap();
        let assets = [1, 2, 3].map(|sample| {
            project.import_asset(&wave(sample)).unwrap()["asset_id"]
                .as_str()
                .unwrap()
                .to_owned()
        });
        let fixture = Self {
            _directory: directory,
            project,
            assets,
        };
        fixture.edit("create-media", json!({"op":"entity.create","entity_id":ENTITY,"entity":{
            "label":"Unused media configuration","parent":null,"components":{MEDIA:fixture.media()}
        }})).unwrap();
        fs::create_dir(fixture.project.root().join("sources")).unwrap();
        fs::write(fixture.project.root().join("sources/dormant.wav"), wave(3)).unwrap();
        fixture
    }

    fn media(&self) -> Value {
        json!({"optional_sound":null,"variants":[{"asset":self.assets[0]},{"asset":self.assets[1]}],
            "choices":{"boss/phase~2":{"asset":self.assets[2]}},"ordinary_hash":UNDECLARED_HASH,"tuning":17})
    }

    fn inspect(&self) -> Value {
        self.project.inspect("main.scene.json").unwrap()
    }

    fn edit(&self, id: &str, mut operation: Value) -> Result<Value, CliError> {
        let observed = self.inspect();
        operation["document_id"] = observed["document_id"].clone();
        self.project.apply("main.scene.json", serde_json::from_value(json!({
            "protocol_version":"1.0","request_id":id,"method":"project.apply","params":{
                "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
                "validation_catalog":engine_cli::store::catalog_revision(),"operations":[operation]
            }
        })).unwrap())
    }

    fn set(
        &self,
        id: &str,
        pointer: &str,
        expected: Value,
        value: Value,
    ) -> Result<Value, CliError> {
        self.edit(id, json!({"op":"component.set","entity_id":ENTITY,"component":MEDIA,"pointer":pointer,"expected":expected,"value":value}))
    }

    fn pipeline(&self, request: Value) -> Result<Value, CliError> {
        let startups = STARTUPS.with(Cell::get);
        let result = self
            .project
            .asset_pipeline(serde_json::from_value(request).unwrap());
        assert_eq!(
            STARTUPS.with(Cell::get),
            startups,
            "Asset operations must not execute gameplay startup"
        );
        result
    }

    fn adoption(&self) -> Value {
        json!({"path":RECIPE_PATH,"expected_revision":null,"source_hash":self.assets[2],"track":{
            "id":RECIPE,"label":"Dormant map choice","source_path":"sources/dormant.wav","asset_id":self.assets[2],"importer":{"kind":"copy"},
            "bindings":[{"kind":"reference","scene":"main.scene.json","entity_id":ENTITY,"component":MEDIA,"field":ESCAPED_FIELD}]
        }})
    }

    fn prepare(&self, request: &Value) -> Value {
        self.pipeline(json!({"operation":"prepare","request":request}))
            .unwrap()
    }

    fn publish(&self, id: &str, request: &Value, prepared: &Value) -> Result<Value, CliError> {
        self.pipeline(json!({"operation":"apply","request_id":id,"request":request,"preparation_hash":prepared["preparation_hash"]}))
    }
}

fn write_fake_web(root: &Path) {
    fs::create_dir_all(root.join("pkg")).unwrap();
    for name in [
        "player.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
    ] {
        fs::write(root.join(name), "fixture").unwrap();
    }
    fs::write(root.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
}

#[test]
fn custom_collections_are_inspected_and_dormant_assets_are_exported() {
    with_application(|| {
        let fixture = Fixture::new();
        let prefab_asset = fixture.project.import_asset(&wave(4)).unwrap()["asset_id"].clone();
        let mut prefab_media = fixture.media();
        prefab_media["optional_sound"] = prefab_asset.clone();
        fixture.project.prefab_operation("put", json!({
            "request_id":"prefab-source","path":"dormant.prefab.json","expected_revision":null,
            "template":{"schema_version":1,"id":PREFAB,"label":"Dormant template","entities":{
                ENTITY:{"label":"Template media","parent":null,"components":{MEDIA:prefab_media}}
            }}
        })).unwrap();
        let graph = fixture.pipeline(json!({"operation":"inspect"})).unwrap();
        let references = graph["dependencies"].as_array().unwrap();
        let main: Vec<_> = references
            .iter()
            .filter(|reference| reference["path"] == "main.scene.json")
            .collect();
        assert_eq!(main.len(), 3);
        assert!(
            main.iter()
                .any(|reference| reference["field"] == ESCAPED_FIELD
                    && reference["asset_id"] == fixture.assets[2])
        );
        assert!(
            main.iter()
                .any(|reference| reference["field"] == "/variants/1/asset")
        );
        assert!(
            references
                .iter()
                .any(|reference| reference["document_kind"] == "prefab"
                    && reference["field"] == "/optional_sound"
                    && reference["asset_id"] == prefab_asset)
        );
        assert!(
            !references
                .iter()
                .any(|reference| reference["asset_id"] == UNDECLARED_HASH)
        );
        assert!(graph["read_set"].get("dormant.prefab.json").is_some());
        let startups = STARTUPS.with(Cell::get);

        let web = tempfile::tempdir().unwrap();
        write_fake_web(web.path());
        let output = fixture.project.root().join("exports/dormant");
        let exported = fixture
            .project
            .export("main.scene.json", web.path(), &output)
            .unwrap();
        let exported_ids = exported["manifest"]["assets"].as_array().unwrap();
        assert_eq!(exported_ids.len(), 3);
        for id in &fixture.assets {
            assert!(exported_ids.contains(&json!(id)));
            assert!(output.join("assets").join(id).is_file());
        }
        assert!(!exported_ids.contains(&prefab_asset));
        assert!(!exported_ids.contains(&json!(UNDECLARED_HASH)));
        // Export creates a runtime for its catalog. That startup deliberately
        // never consumes any media, so package inclusion is statically declared.
        assert_eq!(STARTUPS.with(Cell::get), startups + 1);
    });
}

#[test]
fn guarded_edits_reject_missing_and_wrong_kind_custom_assets_at_exact_addresses() {
    with_application(|| {
        let fixture = Fixture::new();
        let before = fixture.inspect();
        let missing = fixture
            .set(
                "missing",
                ESCAPED_FIELD,
                json!(fixture.assets[2]),
                json!(UNDECLARED_HASH),
            )
            .unwrap_err();
        assert_eq!(missing.code, "asset_not_found");
        assert_eq!(missing.details["reference"]["field"], ESCAPED_FIELD);
        assert_eq!(missing.details["reference"]["component"], MEDIA);
        assert_eq!(missing.details["reference"]["entity_id"], ENTITY);
        assert_eq!(
            missing.details["reference"]["path"],
            format!("/entities/{ENTITY}/components/{MEDIA}{ESCAPED_FIELD}")
        );

        let texture = fixture
            .project
            .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
            .unwrap();
        let wrong_kind = fixture
            .set(
                "wrong-kind",
                ESCAPED_FIELD,
                json!(fixture.assets[2]),
                texture["asset_id"].clone(),
            )
            .unwrap_err();
        assert_eq!(wrong_kind.code, "asset_kind_mismatch");
        assert_eq!(wrong_kind.details["field"], ESCAPED_FIELD);
        assert_eq!(wrong_kind.details["expected"], "audio");
        assert_eq!(wrong_kind.details["actual"], "texture");
        assert_eq!(fixture.inspect(), before);
    });
}

#[test]
fn custom_map_reimport_preserves_unrelated_fields_and_original_guards() {
    with_application(|| {
        let fixture = Fixture::new();
        let adoption = fixture.adoption();
        let prepared = fixture.prepare(&adoption);
        assert_eq!(prepared["ready"], true);
        fixture
            .publish("adopt-custom", &adoption, &prepared)
            .unwrap();

        fs::write(fixture.project.root().join("sources/dormant.wav"), wave(20)).unwrap();
        let observed = fixture
            .pipeline(json!({"operation":"inspect","path":RECIPE_PATH}))
            .unwrap();
        let request = json!({"path":RECIPE_PATH,"expected_revision":observed["read_set"][RECIPE_PATH]["revision"],"source_hash":observed["source"]["hash"]});
        let stale = fixture.prepare(&request);
        fixture
            .set("authored-tuning", "/tuning", json!(17), json!(23))
            .unwrap();
        let before = fixture.inspect()["scene"].clone();
        assert_eq!(
            fixture
                .publish("stale-custom", &request, &stale)
                .unwrap_err()
                .code,
            "asset_preparation_conflict"
        );
        assert_eq!(fixture.inspect()["scene"], before);
        assert!(
            fixture
                .project
                .asset_bytes(observed["source"]["hash"].as_str().unwrap())
                .is_err()
        );

        let current = fixture.prepare(&request);
        let receipt = fixture
            .publish("reimport-custom", &request, &current)
            .unwrap();
        let mut expected = before;
        *expected["entities"][ENTITY]["components"][MEDIA]
            .pointer_mut(ESCAPED_FIELD)
            .unwrap() = current["source_hash"].clone();
        assert_eq!(fixture.inspect()["scene"], expected);
        assert_eq!(
            fixture
                .publish("reimport-custom", &request, &current)
                .unwrap(),
            receipt
        );

        // An already decided retry returns its historical receipt even when the
        // source changes again; it does not rerun the importer or refresh guards.
        fs::write(fixture.project.root().join("sources/dormant.wav"), wave(21)).unwrap();
        assert_eq!(
            fixture
                .publish("reimport-custom", &request, &current)
                .unwrap(),
            receipt
        );
        assert_eq!(fixture.inspect()["scene"], expected);
    });
}

#[test]
fn changed_declarations_invalidate_preparation_but_committed_retries_stay_historical() {
    with_application(|| {
        let fixture = Fixture::new();
        let request = fixture.adoption();
        let prepared = fixture.prepare(&request);
        let original_catalog = engine_cli::store::catalog_revision();
        let original_bytes = fs::read(fixture.project.root().join("main.scene.json")).unwrap();

        // The optional value is null, so both contracts admit this exact scene.
        // Only declaration identity changes; a valid new catalog cannot silently
        // replace the one whose preparation the caller reviewed.
        OPTIONAL_KIND.with(|kind| kind.set(AssetKind::Texture));
        assert_ne!(engine_cli::store::catalog_revision(), original_catalog);
        assert_eq!(
            fixture
                .publish("stale-catalog", &request, &prepared)
                .unwrap_err()
                .code,
            "asset_preparation_conflict"
        );
        assert!(!fixture.project.root().join(RECIPE_PATH).exists());
        assert_eq!(
            fs::read(fixture.project.root().join("main.scene.json")).unwrap(),
            original_bytes
        );

        OPTIONAL_KIND.with(|kind| kind.set(AssetKind::Audio));
        let receipt = fixture
            .publish("committed-catalog", &request, &prepared)
            .unwrap();
        OPTIONAL_KIND.with(|kind| kind.set(AssetKind::Texture));
        assert_eq!(
            fixture
                .publish("committed-catalog", &request, &prepared)
                .unwrap(),
            receipt
        );
    });
}
