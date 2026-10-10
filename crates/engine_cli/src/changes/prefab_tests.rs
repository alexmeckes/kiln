use super::*;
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
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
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
        crate::query::observe_identity(&self.project, &graph::observe(&self.project).unwrap())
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
        serde_json::from_value(before.entities[&id].components[PREFAB_INSTANCE].clone()).unwrap();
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
        serde_json::from_value(current.entities[&id].components[PREFAB_INSTANCE].clone()).unwrap();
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
    assert!(encoded.len() < super::super::MAX_REPORT_BYTES);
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
        serde_json::from_value(before.entities[&id].components[PREFAB_INSTANCE].clone()).unwrap();
    let after_link: PrefabLink =
        serde_json::from_value(after.entities[&id].components[PREFAB_INSTANCE].clone()).unwrap();
    for (local, world) in &before_link.entity_map {
        assert_eq!(after_link.entity_map[local], *world);
    }
    let root = &after.entities[&after_link.entity_map[ROOM_ROOT]];
    assert_eq!(root.label, "Explicit room name");
    assert_eq!(root.components["engine.transform3d@1"]["translation"][0], 7);
    let metadata: PrefabCompositionLink =
        serde_json::from_value(after.entities[&id].components[PREFAB_COMPOSITION].clone()).unwrap();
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
    builder
        .model_registry_mut()
        .register_scene_validator("test.prefab_generation", |scene| {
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
        })?;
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
    let link: PrefabLink =
        serde_json::from_value(after.entities[&instance.id].components[PREFAB_INSTANCE].clone())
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
