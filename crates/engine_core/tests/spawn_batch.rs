use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use std::{cell::Cell, collections::BTreeMap};
const CHILD: &str = "72000000-0000-4000-8000-000000000001";
const PARENT: &str = "72000000-0000-4000-8000-000000000002";
fn definition(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Batch entity".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [1., 0., 0.],
                ..Default::default()
            }),
        )]),
    }
}
fn empty() -> Scene {
    Scene {
        schema_version: 1,
        id: "72000000-0000-4000-8000-000000000000".into(),
        label: "Batch test".into(),
        entities: BTreeMap::new(),
    }
}
fn verify_valid_and_invalid_batches(
    world: &mut EngineWorld,
    _: &TickContext,
) -> Result<(), String> {
    assert_eq!(world.presentation_epoch(), 0);
    world.spawn_batch(BTreeMap::new())?;
    assert_eq!(world.presentation_epoch(), 0);
    assert!(world.iter::<Transform>().next().is_none());
    // Child sorts before parent: group validation must not depend on insertion order.
    world.spawn_batch(BTreeMap::from([
        (CHILD.into(), definition(Some(PARENT))),
        (PARENT.into(), definition(None)),
    ]))?;
    assert_eq!(world.presentation_epoch(), 1);
    assert_eq!(
        world
            .iter::<Transform>()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        vec![CHILD, PARENT]
    );
    assert_eq!(world.query::<Transform>(), [CHILD, PARENT]);
    assert_eq!(world.iter_pair::<Transform, Transform>().count(), 2);
    assert_eq!(world.world_transform(CHILD)?.translation, [2., 0., 0.]);
    let before = world.scene()?;
    assert!(
        before
            .validate_with_registry(world.model_registry())
            .is_empty()
    );
    assert!(
        world
            .spawn_batch(BTreeMap::from([(PARENT.into(), definition(None))]))
            .is_err()
    );
    assert_eq!(world.scene()?, before);
    assert!(
        world
            .spawn_batch(BTreeMap::from([("not-a-uuid".into(), definition(None))]))
            .is_err()
    );
    assert_eq!(world.scene()?, before);
    assert_eq!(world.presentation_epoch(), 1);
    world.despawn(PARENT)?;
    assert!(world.iter::<Transform>().next().is_none());
    assert_eq!(world.presentation_epoch(), 2);
    assert!(
        world
            .spawn_batch(BTreeMap::from([
                (CHILD.into(), definition(Some(PARENT))),
                (PARENT.into(), definition(Some(CHILD)))
            ]))
            .is_err()
    );
    assert!(world.ids().is_empty());
    assert_eq!(world.presentation_epoch(), 2);
    assert!(world.despawn(PARENT).is_err());
    assert_eq!(world.presentation_epoch(), 2);
    Ok(())
}
#[test]
fn batches_validate_final_hierarchy_and_reject_collisions_ids_and_cycles_atomically() {
    let mut builder = EngineBuilder::new();
    builder
        .add_startup_system(
            SystemDescriptor::new("test.batch"),
            verify_valid_and_invalid_batches,
        )
        .unwrap();
    builder.build(empty(), 0).unwrap();
}
thread_local! { static DECODES: Cell<u32> = const { Cell::new(0) }; }
#[derive(Component, Clone, Debug, Serialize)]
struct FallibleCodec {
    value: u32,
}
impl<'de> Deserialize<'de> for FallibleCodec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Data {
            value: u32,
        }
        let data = Data::deserialize(deserializer)?;
        let count = DECODES.with(|n| {
            let count = n.get() + 1;
            n.set(count);
            count
        });
        // Fault injection: both model validations and the first ECS insert pass,
        // but the second ECS decode fails. Production codecs must be pure.
        if count == 4 {
            return Err(serde::de::Error::custom(
                "injected second insertion failure",
            ));
        }
        Ok(Self { value: data.value })
    }
}
fn verify_codec_rollback(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    DECODES.with(|n| n.set(0));
    let mut first = definition(None);
    first
        .components
        .insert("test.fallible@1".into(), json!({"value":1}));
    let before = world.scene()?;
    let result = world.spawn_batch(BTreeMap::from([
        (CHILD.into(), first.clone()),
        (PARENT.into(), first),
    ]));
    assert!(
        result
            .unwrap_err()
            .contains("injected second insertion failure")
    );
    assert_eq!(world.scene()?, before);
    assert!(world.query::<FallibleCodec>().is_empty());
    assert!(world.query::<Transform>().is_empty());
    assert_eq!(world.presentation_epoch(), 0);
    // Rolled-back IDs remain reusable.
    world.spawn(CHILD, definition(None))?;
    assert_eq!(world.presentation_epoch(), 1);
    Ok(())
}
#[test]
fn failed_second_runtime_codec_rolls_back_every_inserted_entity() {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<FallibleCodec>("test.fallible@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .add_startup_system(
            SystemDescriptor::new("test.codec_rollback"),
            verify_codec_rollback,
        )
        .unwrap();
    builder.build(empty(), 0).unwrap();
}

#[test]
fn only_committed_parent_changes_invalidate_presentation_history() {
    let mut builder = EngineBuilder::new();
    builder
        .add_startup_system(SystemDescriptor::new("test.reparent"), |world, _| {
            assert_eq!(world.presentation_epoch(), 0);
            let before = world.scene()?;
            world.set_parent(CHILD, None)?;
            assert_eq!(world.presentation_epoch(), 0, "No-op parent change");
            assert!(world.set_parent(CHILD, Some(CHILD)).is_err());
            assert!(world.set_parent(CHILD, Some("missing")).is_err());
            assert!(world.set_parent("missing", None).is_err());
            assert_eq!(world.presentation_epoch(), 0, "Rejected parent changes");
            assert_eq!(world.scene()?, before);

            world.set_parent(CHILD, Some(PARENT))?;
            assert_eq!(world.presentation_epoch(), 1);
            world.set_parent(CHILD, None)?;
            assert_eq!(world.presentation_epoch(), 2);
            assert_eq!(
                world.scene()?,
                before,
                "Final topology alone hides discontinuity"
            );
            Ok(())
        })
        .unwrap();
    let mut scene = empty();
    scene.entities = BTreeMap::from([
        (CHILD.into(), definition(None)),
        (PARENT.into(), definition(None)),
    ]);
    builder.build(scene, 0).unwrap();
}

#[test]
fn checked_batch_decode_failure_retains_live_entities_and_generation() {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<FallibleCodec>("test.fallible@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.checked_batch"), |w, _| {
            w.spawn(CHILD, definition(None))?;
            let before = w.scene()?;
            let generation = w.resource_json(engine_core::ENTITY_LIFECYCLE)?;
            let epoch = w.presentation_epoch();
            let mut replacement = definition(None);
            replacement
                .components
                .insert("test.fallible@1".into(), json!({"value":1}));
            DECODES.with(|n| n.set(0));
            let result = w.apply_entity_batch(engine_core::EntityBatch {
                replace: BTreeMap::from([(CHILD.into(), replacement.clone())]),
                spawn: BTreeMap::from([(PARENT.into(), replacement)]),
                ..Default::default()
            });
            assert!(
                result
                    .unwrap_err()
                    .contains("injected second insertion failure")
            );
            assert_eq!(w.scene()?, before);
            assert_eq!(w.resource_json(engine_core::ENTITY_LIFECYCLE)?, generation);
            assert_eq!(w.presentation_epoch(), epoch);
            assert!(w.query::<FallibleCodec>().is_empty());
            Ok(())
        })
        .unwrap();
    builder.build(empty(), 0).unwrap();
}
