use engine_core::{EngineBuilder, InputState};
use engine_model::Scene;
use std::collections::BTreeMap;

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "db000000-0000-4000-8000-000000000001".into(),
        label: "Identity boundary".into(),
        entities: BTreeMap::new(),
    }
}

fn builder(simulation: char, authoring: char) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .set_application_identity(&simulation.to_string().repeat(64))
        .unwrap()
        .set_authoring_identity(&authoring.to_string().repeat(64))
        .unwrap();
    builder
}

#[test]
fn authoring_identity_changes_guards_without_entering_runtime_or_checkpoints() {
    let original = builder('1', '2');
    let changed = builder('1', '3');
    assert_ne!(original.authoring_catalog(), changed.authoring_catalog());
    assert_eq!(original.catalog(), changed.catalog());
    assert_eq!(
        original.clone().for_preview().authoring_catalog(),
        original.authoring_catalog()
    );

    let mut running = original.build(scene(), 7).unwrap();
    running.advance(3, InputState::default()).unwrap();
    let checkpoint = running.checkpoint().unwrap();
    let mut restored = changed
        .restore_checkpoint(scene(), checkpoint.clone())
        .unwrap();
    running.advance(4, InputState::default()).unwrap();
    restored.advance(4, InputState::default()).unwrap();
    assert_eq!(running.snapshot().unwrap(), restored.snapshot().unwrap());

    assert!(
        builder('4', '3')
            .restore_checkpoint(scene(), checkpoint)
            .is_err(),
        "A simulation identity change still rejects exact checkpoint reuse"
    );
}

#[test]
fn legacy_catalogs_keep_their_shape_and_authoring_identity_requires_a_digest() {
    let mut legacy = EngineBuilder::new();
    assert_eq!(
        legacy.authoring_catalog(),
        legacy.model_registry().catalog()
    );
    legacy.set_application_identity(&"1".repeat(64)).unwrap();
    assert_eq!(
        legacy.authoring_catalog(),
        legacy.model_registry().catalog()
    );
    for invalid in ["", "ab", &"A".repeat(64), &"g".repeat(64)] {
        assert!(legacy.set_authoring_identity(invalid).is_err());
    }
    assert_eq!(
        legacy.authoring_catalog(),
        legacy.model_registry().catalog()
    );
}
