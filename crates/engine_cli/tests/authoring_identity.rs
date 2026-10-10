//! Changing compiled authoring behavior invalidates observed authoring guards
//! even when registered schemas and executable simulation remain identical.
use engine_cli::{project::Project, store::catalog_revision};
use engine_core::EngineBuilder;
use engine_runtime::ApplicationFactory;
use serde_json::{Value, json};
use std::{fs, path::Path, thread};

const SCENE: &str = "main.scene.json";

fn original_application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&"1".repeat(64))?;
    builder.set_authoring_identity(&"2".repeat(64))?;
    Ok(builder)
}

fn changed_authoring_application() -> Result<EngineBuilder, String> {
    let mut builder = original_application()?;
    builder.set_authoring_identity(&"3".repeat(64))?;
    Ok(builder)
}

fn with_application<T: Send + 'static>(
    factory: ApplicationFactory,
    operation: impl FnOnce() -> T + Send + 'static,
) -> T {
    thread::spawn(move || {
        engine_runtime::install_application(factory).unwrap();
        operation()
    })
    .join()
    .unwrap()
}

fn observe(root: &Path) -> Value {
    Project::open(root)
        .unwrap()
        .query(serde_json::from_value(json!({"operation":"entities"})).unwrap())
        .unwrap()
}

#[test]
fn executable_authoring_changes_reject_previous_query_and_publication_guards() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_owned();
    let original_root = root.clone();
    let (page, request, runtime_catalog, schema_catalog) =
        with_application(original_application, move || {
            let project = Project::open(&original_root).unwrap();
            project.create_scene(SCENE, "empty").unwrap();
            let page = observe(&original_root);
            let guards = project
                .query(
                    serde_json::from_value(
                        json!({"operation":"guards","observation":page["observation"]}),
                    )
                    .unwrap(),
                )
                .unwrap();
            let mut candidate: Value =
                serde_json::from_slice(&fs::read(original_root.join(SCENE)).unwrap()).unwrap();
            candidate["label"] = json!("Reviewed before authoring changed");
            let request = json!({"operation":"apply","request_id":"old-authoring",
                "validation_catalog":guards["validation_catalog"],
                "read_set":guards["read_set"],"writes":{SCENE:candidate}});
            (
                page,
                request,
                engine_runtime::application_catalog().unwrap(),
                engine_runtime::application_registry().unwrap().catalog(),
            )
        });
    let before = fs::read(root.join(SCENE)).unwrap();
    let changed_root = root.clone();
    with_application(changed_authoring_application, move || {
        assert_eq!(
            engine_runtime::application_catalog().unwrap(),
            runtime_catalog
        );
        assert_eq!(
            engine_runtime::application_registry().unwrap().catalog(),
            schema_catalog
        );
        assert_ne!(
            page["observation"]["validation_catalog"],
            catalog_revision()
        );
        let current = observe(&changed_root);
        assert_eq!(
            page["observation"]["runtime_catalog"],
            current["observation"]["runtime_catalog"]
        );
        let project = Project::open(&changed_root).unwrap();
        let error = project
            .query(
                serde_json::from_value(
                    json!({"operation":"guards","observation":page["observation"]}),
                )
                .unwrap(),
            )
            .unwrap_err();
        assert_eq!(error.code, "stale_query_observation");
        let error = project
            .transaction(serde_json::from_value(request).unwrap())
            .unwrap_err();
        assert_eq!(error.code, "catalog_conflict");
    });
    assert_eq!(fs::read(root.join(SCENE)).unwrap(), before);
}

#[test]
fn bundled_validation_catalog_binds_target_contracts_and_preserves_schemas() {
    let mut catalog = engine_runtime::application_authoring_catalog().unwrap();
    let expected = engine_cli::store::digest(&serde_json::to_vec(&catalog).unwrap());
    assert_eq!(catalog_revision(), expected);
    // Typed adapter contracts affect which edits are valid, so bundled authoring
    // guards must include them even without a compiled project identity.
    let extensions = catalog
        .as_object_mut()
        .unwrap()
        .remove("extensions")
        .unwrap();
    assert!(!extensions.as_object().unwrap().is_empty());
    assert_eq!(
        catalog,
        engine_runtime::application_registry().unwrap().catalog()
    );
    assert_ne!(
        catalog_revision(),
        engine_cli::store::digest(&serde_json::to_vec(&catalog).unwrap())
    );
}
