use engine_core::{Component, EngineBuilder, InputState, SystemDescriptor};
use engine_model::{Diagnostic, EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const ACTOR: &str = "73000000-0000-4000-8000-000000000001";
const OWNER: &str = "fixture.owner@1";
const DEPENDENT: &str = "fixture.dependent@1";

#[derive(Component, Clone, Serialize, Deserialize)]
struct Owner {
    enabled: bool,
}

#[derive(Component, Clone, Serialize, Deserialize)]
struct Dependent {
    enabled: bool,
}

#[derive(Component)]
struct Unregistered;

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Owner>(OWNER, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<Dependent>(DEPENDENT, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .model_registry_mut()
        .register_scene_validator("fixture.removal_dependency@1", |scene| {
            scene
                .entities
                .iter()
                .filter(|(_, entity)| {
                    entity.components.contains_key(DEPENDENT)
                        && !entity.components.contains_key(OWNER)
                })
                .map(|(id, _)| {
                    Diagnostic::new(
                        "fixture_dependency",
                        format!("/entities/{id}/components/{DEPENDENT}"),
                        "Dependent requires its owner",
                    )
                })
                .collect()
        })
        .unwrap();
    builder
}

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "73000000-0000-4000-8000-000000000000".into(),
        label: "Typed authority removal".into(),
        entities: BTreeMap::from([(
            ACTOR.into(),
            EntityDef {
                label: "Actor".into(),
                parent: None,
                components: BTreeMap::from([
                    (OWNER.into(), json!({"enabled": true})),
                    (DEPENDENT.into(), json!({"enabled": true})),
                ]),
            },
        )]),
    }
}

#[test]
fn coordinated_removal_preserves_entity_and_exact_checkpoint_continuation() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("fixture.release")
                .writes(OWNER)
                .writes(DEPENDENT),
            |world, context| {
                if context.tick != 0 {
                    return Ok(());
                }
                let before = world.scene()?;
                let epoch = world.presentation_epoch();
                assert!(
                    world
                        .remove_component::<Unregistered>(ACTOR)
                        .unwrap_err()
                        .contains("Unregistered")
                );
                assert!(world.remove_component::<Owner>("missing").is_err());
                assert_eq!(world.scene()?, before);
                assert_eq!(world.presentation_epoch(), epoch);

                // Intermediate dependency removal is allowed inside one system;
                // the complete released pair must be valid at the tick boundary.
                assert!(world.remove_component::<Owner>(ACTOR)?);
                assert!(world.remove_component::<Dependent>(ACTOR)?);
                assert!(world.contains(ACTOR));
                assert!(world.query::<Owner>().is_empty());
                assert!(world.query::<Dependent>().is_empty());
                assert_eq!(world.presentation_epoch(), epoch + 2);
                assert!(!world.remove_component::<Owner>(ACTOR)?);
                assert_eq!(world.presentation_epoch(), epoch + 2);
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(scene(), 17).unwrap();
    let initial = run.checkpoint().unwrap();
    run.advance(2, InputState::default()).unwrap();
    let expected = run.checkpoint().unwrap();
    assert!(expected.scene.entities[ACTOR].components.is_empty());
    run.restore(initial).unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), expected);
}

#[test]
fn incomplete_release_still_fails_complete_world_validation() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("fixture.incomplete_release").writes(OWNER),
            |world, _| world.remove_component::<Owner>(ACTOR).map(|_| ()),
        )
        .unwrap();
    let mut run = builder.build(scene(), 17).unwrap();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("Dependent requires its owner")
    );
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}
