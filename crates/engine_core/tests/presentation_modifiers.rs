use engine_core::{EngineBuilder, EngineWorld, InputState, RenderEntity};
use engine_model::{EntityDef, Scene};
use std::collections::BTreeMap;
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "99000000-0000-4000-8000-000000000000".into(),
        label: "Projection".into(),
        entities: BTreeMap::from([(
            "99000000-0000-4000-8000-000000000001".into(),
            EntityDef {
                label: "Original".into(),
                parent: None,
                components: BTreeMap::new(),
            },
        )]),
    }
}
fn prefix(_world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    entities[0].label = format!("prefix {}", entities[0].label);
    Ok(())
}
fn suffix(_world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    entities[0].label.push_str(" suffix");
    Ok(())
}
fn fail_after_start(world: &EngineWorld, _entities: &mut [RenderEntity]) -> Result<(), String> {
    if world.tick() > 0 {
        Err("projection failure".into())
    } else {
        Ok(())
    }
}
#[test]
fn modifiers_are_named_catalogued_ordered_and_preserved_in_preview_and_restore() {
    let mut builder = EngineBuilder::new();
    builder
        .add_presentation_modifier("z.suffix@1", suffix)
        .unwrap();
    builder
        .add_presentation_modifier("a.prefix@1", prefix)
        .unwrap();
    assert!(
        builder
            .add_presentation_modifier("a.prefix@1", prefix)
            .is_err()
    );
    assert_eq!(
        builder.catalog()["presentation_modifiers"],
        serde_json::json!(["a.prefix@1", "z.suffix@1"])
    );
    let mut run = builder.clone().build(scene(), 0).unwrap();
    assert_eq!(run.presentation()[0].label, "prefix Original suffix");
    assert_eq!(
        run.world()
            .scene()
            .unwrap()
            .entities
            .values()
            .next()
            .unwrap()
            .label,
        "Original"
    );
    let cp = run.checkpoint().unwrap();
    run.step(InputState::default()).unwrap();
    run.restore(cp).unwrap();
    assert_eq!(run.presentation()[0].label, "prefix Original suffix");
    let preview = builder.for_preview().build(scene(), 0).unwrap();
    assert_eq!(preview.presentation()[0].label, "prefix Original suffix");
}
#[test]
fn projection_errors_quarantine_stepping_and_reject_candidates() {
    let mut builder = EngineBuilder::new();
    builder
        .add_presentation_modifier("test.failure@1", fail_after_start)
        .unwrap();
    let mut run = builder.build(scene(), 0).unwrap();
    let cp = run.checkpoint().unwrap();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("test.failure@1")
    );
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
    run.restore(cp).unwrap();
    assert_eq!(run.tick(), 0);
}
