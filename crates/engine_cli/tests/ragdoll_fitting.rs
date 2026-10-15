#[allow(dead_code)]
#[path = "../../engine_physics/examples/support/physical_characters.rs"]
mod fixture;
use engine_cli::project::Project;
use serde_json::json;
#[test]
fn public_fitting_preserves_original_guards_and_publishes_one_closed_group() {
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let mut source = fixture::scene();
    for id in [
        fixture::BODY_A,
        fixture::BODY_B,
        fixture::JOINT_ID,
        fixture::CAR,
    ] {
        source.entities.remove(id);
    }
    source
        .entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .remove(engine_physics::RAGDOLL);
    let path = folder.path().join("rig.scene.json");
    std::fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
    let observed = project.inspect("rig.scene.json").unwrap();
    let before = std::fs::read(&path).unwrap();
    let request = json!({"operation":"fit_ragdoll","scene":"rig.scene.json","rig":fixture::RIG_ID,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    let prepared = project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(
        prepared,
        project
            .character(serde_json::from_value(request.clone()).unwrap())
            .unwrap()
    );
    let apply = json!({"protocol_version":"1.0","request_id":"fit-ragdoll-publish","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":prepared["operations"]}});
    let published = project
        .apply(
            "rig.scene.json",
            serde_json::from_value(apply.clone()).unwrap(),
        )
        .unwrap();
    let retried = project
        .apply("rig.scene.json", serde_json::from_value(apply).unwrap())
        .unwrap();
    assert_eq!(published, retried);
    let stale = project
        .character(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(stale.code, "ragdoll_fit_conflict");
    let current = project.inspect("rig.scene.json").unwrap();
    let before = std::fs::read(&path).unwrap();
    let bad = json!({"protocol_version":"1.0","request_id":"bad-fitted-ragdoll","method":"project.apply","params":{"documents":{current["document_id"].as_str().unwrap():current["document_revision"]},"validation_catalog":current["validation_catalog"],"operations":[{"op":"component.set","document_id":current["document_id"],"entity_id":fixture::RIG_ID,"component":engine_physics::RAGDOLL,"pointer":"/constraints","expected":prepared["preparation"]["ragdoll"]["constraints"],"value":[]}]}});
    assert!(
        project
            .apply("rig.scene.json", serde_json::from_value(bad).unwrap())
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
