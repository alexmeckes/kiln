use super::*;
use crate::{asset_pipeline::graph, query, store::catalog_revision};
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
        self.project
            .prepare_change_overlay(&catalog_revision(), reads, writes, &[], observation)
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
                value.as_ref().map(|v| crate::wire_value(v).unwrap()),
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
    let overlay = super::PreparedChangeOverlay {
        before: std::collections::BTreeMap::from([
            ("scene.json".into(), Some(bytes.clone())),
            ("new.json".into(), None),
        ]),
        after: std::collections::BTreeMap::from([("scene.json".into(), Some(bytes.clone()))]),
        validated_worlds: serde_json::json!([]),
    };
    let mut wire = serde_json::to_value(&overlay).unwrap();
    assert!(wire["before"]["scene.json"].is_string());
    let decoded: super::PreparedChangeOverlay = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(decoded.before, overlay.before);
    assert_eq!(decoded.after, overlay.after);
    wire["before"]["scene.json"] = serde_json::json!(bytes);
    let legacy: super::PreparedChangeOverlay = serde_json::from_value(wire).unwrap();
    assert_eq!(legacy.before, overlay.before);
    assert_eq!(legacy.after, overlay.after);
}
