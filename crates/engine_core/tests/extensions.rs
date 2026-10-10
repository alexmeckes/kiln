use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_model::Scene;
use serde_json::json;
use std::sync::Arc;

struct Service {
    value: u32,
    callback: Arc<dyn Fn(u32) -> u32 + Send + Sync>,
}

fn builder(version: u32) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_extension(
            "test.service@1",
            json!({"version":version}),
            Service {
                value: 17,
                callback: Arc::new(|value| value + 2),
            },
        )
        .unwrap();
    builder
}

fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"92100000-0000-4000-8000-000000000001","label":"Immutable services","entities":{}})).unwrap()
}

#[test]
fn descriptors_bind_identity_and_code_survives_restore_without_serialization() {
    let mut application = builder(1);
    assert_eq!(application.extension::<Service>().unwrap().value, 17);
    assert_eq!(
        application.authoring_catalog()["extensions"]["test.service@1"]["version"],
        1
    );
    application
        .add_startup_system(
            SystemDescriptor::new("test.service.start"),
            |world: &mut EngineWorld, _: &TickContext| {
                let service = world.extension::<Service>().unwrap();
                assert_eq!((service.callback)(service.value), 19);
                Ok(())
            },
        )
        .unwrap();
    let engine = application.clone().build(scene(), 1).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let restored = application.restore_checkpoint(scene(), checkpoint).unwrap();
    assert_eq!(
        (restored.world().extension::<Service>().unwrap().callback)(2),
        4
    );
    let incompatible = builder(2).build(scene(), 1).unwrap();
    assert_ne!(restored.catalog_hash(), incompatible.catalog_hash());
}

#[test]
fn duplicate_names_types_and_unbounded_descriptors_are_rejected() {
    let mut builder = builder(1);
    assert!(
        builder
            .register_extension("test.service@1", json!({}), 10_u32)
            .is_err()
    );
    assert!(
        builder
            .register_extension(
                "test.other@1",
                json!({}),
                Service {
                    value: 0,
                    callback: Arc::new(|v| v)
                }
            )
            .is_err()
    );
    assert!(
        builder
            .register_extension("test.long@1", json!("x".repeat(65536)), 10_u32)
            .is_err()
    );
    assert!(
        EngineBuilder::new()
            .authoring_catalog()
            .get("extensions")
            .is_none()
    );
}
