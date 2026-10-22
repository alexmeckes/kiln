use engine_core::atomic_commands::{AtomicCommandBatch, AtomicCommandsPlugin};
use engine_core::deferred_commands::{
    DEFERRED_COMMANDS, DeferredCancellation, DeferredCommandId, DeferredCommandsPlugin,
    DeferredOutcome,
};
use engine_core::messages::{Message, SubscriptionId};
use engine_core::scopes::OwnershipScopesPlugin;
use engine_core::{
    Component, Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform,
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
const OWNER: &str = "ac800000-0000-4000-8000-000000000001";
const TARGET: &str = "ac800000-0000-4000-8000-000000000002";
const OTHER: &str = "ac800000-0000-4000-8000-000000000003";
const CHILD: &str = "ac800000-0000-4000-8000-000000000004";
const VALUE: &str = "test.atomic_component@1";
const EXTRA: &str = "test.atomic_extra@1";
const LINKS: &str = "test.atomic_links@1";
const FUNDS: &str = "test.atomic_funds@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Value {
    amount: u32,
}
fn valid_value(value: &Value) -> Result<(), String> {
    if value.amount <= 100 {
        Ok(())
    } else {
        Err("Value limit".into())
    }
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Extra {
    amount: u32,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Links {
    target: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Funds {
    amount: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Notice {
    value: u32,
}
impl Message for Notice {
    const NAME: &'static str = "test.atomic_component_notice@1";
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Component owner".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    let mut target = entity();
    target
        .components
        .insert(VALUE.into(), json!(Value { amount: 1 }));
    target
        .components
        .insert(EXTRA.into(), json!(Extra { amount: 2 }));
    Scene {
        schema_version: 1,
        id: "ac800000-0000-4000-8000-000000000000".into(),
        label: "Atomic components".into(),
        entities: BTreeMap::from([
            (OWNER.into(), entity()),
            (TARGET.into(), target),
            (OTHER.into(), entity()),
        ]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.add_plugin(AtomicCommandsPlugin).unwrap();
    b.register_component::<Value>(VALUE, json!({}), valid_value)
        .unwrap();
    b.register_component::<Extra>(EXTRA, json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<Links>(LINKS, json!({"entity_references":["/target"]}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<Value>().unwrap();
    b.enable_atomic_component::<Extra>().unwrap();
    b.enable_atomic_component::<Links>().unwrap();
    b.register_resource(FUNDS, Funds { amount: 10 }, |_| Ok(()))
        .unwrap();
    b.enable_atomic_resource::<Funds>().unwrap();
    b.register_message::<Notice>().unwrap();
    b.enable_atomic_message::<Notice>().unwrap();
    b.enable_player_controls("pause").unwrap();
    b
}
fn engine() -> Engine {
    builder().build(scene(), 23).unwrap()
}
fn queue(engine: &mut Engine, batch: AtomicCommandBatch) -> DeferredCommandId {
    let mut ticket = None;
    *engine = engine
        .edited_candidate(|world| {
            ticket = Some(world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?);
            Ok(())
        })
        .unwrap();
    ticket.unwrap()
}
fn step(engine: &mut Engine) {
    engine.step(InputState::default()).unwrap();
}
fn mixed(world: &EngineWorld) -> AtomicCommandBatch {
    let mut batch = AtomicCommandBatch::new(EntityBatch {
        spawn: BTreeMap::from([(CHILD.into(), entity())]),
        ..Default::default()
    });
    batch
        .compare_exchange_resource(
            world,
            &world.observe_atomic_resource::<Funds>().unwrap(),
            Funds { amount: 7 },
        )
        .unwrap();
    batch.publish_message(world, Notice { value: 3 }).unwrap();
    batch
}
fn reader(engine: &mut Engine) -> SubscriptionId {
    let mut reader = None;
    *engine = engine
        .edited_candidate(|world| {
            reader = Some(world.subscribe_messages::<Notice>(None)?);
            Ok(())
        })
        .unwrap();
    reader.unwrap()
}
fn unchanged_mixed(engine: &Engine, reader: SubscriptionId) {
    assert!(!engine.world().contains(CHILD));
    assert_eq!(engine.world().resource::<Funds>().unwrap().amount, 10);
    assert!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .is_empty()
    );
}
fn observed<T: Component>(
    world: &EngineWorld,
    target: &str,
) -> engine_core::atomic_commands::AtomicComponentObservation<T> {
    world
        .observe_atomic_component(&world.entity_lifetime(target).unwrap())
        .unwrap()
}
#[test]
fn component_replacement_preserves_independent_motion_components_label_and_parent() {
    let mut engine = engine();
    let mut batch = AtomicCommandBatch::default();
    batch
        .replace_component(
            engine.world(),
            &observed::<Value>(engine.world(), TARGET),
            Value { amount: 8 },
        )
        .unwrap();
    let ticket = queue(&mut engine, batch);
    engine = engine
        .edited_candidate(|world| {
            world.get_mut::<Transform>(TARGET).unwrap().translation[0] = 4.;
            world.get_mut::<Extra>(TARGET).unwrap().amount = 9;
            let mut replacement = world.scene()?.entities[TARGET].clone();
            replacement.label = "Changed after capture".into();
            replacement.parent = Some(OTHER.into());
            world.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(TARGET.into(), replacement)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = builder().restore_checkpoint(scene(), saved).unwrap();
    step(&mut engine);
    step(&mut restored);
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 8);
    assert_eq!(engine.world().get::<Extra>(TARGET).unwrap().amount, 9);
    assert_eq!(
        engine.world().get::<Transform>(TARGET).unwrap().translation[0],
        4.
    );
    assert_eq!(engine.world().label(TARGET), Some("Changed after capture"));
    assert_eq!(engine.world().parent(TARGET), Some(OTHER));
    assert_eq!(engine.world().entity_generation(TARGET), Some(0));
    assert_eq!(
        engine.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn insert_replace_remove_require_exact_presence_and_duplicate_pairs_are_atomic() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            let present = observed::<Value>(world, TARGET);
            let absent = observed::<Value>(world, OTHER);
            assert_eq!(present.component_name(), VALUE);
            assert_eq!(present.target(), &world.entity_lifetime(TARGET).unwrap());
            assert!(present.value().is_some());
            assert!(absent.value().is_none());
            let mut batch = AtomicCommandBatch::default();
            assert!(
                batch
                    .insert_component(world, &present, Value { amount: 5 })
                    .is_err()
            );
            assert!(
                batch
                    .replace_component(world, &absent, Value { amount: 5 })
                    .is_err()
            );
            assert!(batch.remove_component(world, &absent).is_err());
            assert!(batch.required_write_names().next().is_none());
            batch.insert_component(world, &absent, Value { amount: 5 })?;
            let saved = serde_json::to_value(&batch).unwrap();
            assert!(
                batch
                    .insert_component(world, &absent, Value { amount: 6 })
                    .is_err()
            );
            assert_eq!(serde_json::to_value(&batch).unwrap(), saved);
            batch.remove_component(world, &present)?;
            world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert!(engine.world().get::<Value>(TARGET).is_none());
    assert_eq!(engine.world().get::<Value>(OTHER).unwrap().amount, 5);
}
#[test]
fn conflicting_components_reject_the_complete_mixed_batch_and_later_tickets_continue() {
    let mut engine = engine();
    let reader = reader(&mut engine);
    let mut first = mixed(engine.world());
    first
        .replace_component(
            engine.world(),
            &observed::<Value>(engine.world(), TARGET),
            Value { amount: 5 },
        )
        .unwrap();
    let mut second = mixed(engine.world());
    second.entities = EntityBatch::default();
    second
        .replace_component(
            engine.world(),
            &observed::<Value>(engine.world(), TARGET),
            Value { amount: 7 },
        )
        .unwrap();
    let first = queue(&mut engine, first);
    let second = queue(&mut engine, second);
    let mut later = AtomicCommandBatch::default();
    later
        .insert_component(
            engine.world(),
            &observed::<Value>(engine.world(), OTHER),
            Value { amount: 9 },
        )
        .unwrap();
    let later = queue(&mut engine, later);
    step(&mut engine);
    assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 5);
    assert_eq!(engine.world().get::<Value>(OTHER).unwrap().amount, 9);
    assert_eq!(engine.world().resource::<Funds>().unwrap().amount, 7);
    assert_eq!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        engine.world().deferred_receipt(first).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert!(matches!(
        engine.world().deferred_receipt(second).unwrap().outcome,
        DeferredOutcome::Rejected { .. }
    ));
    assert_eq!(
        engine.world().deferred_receipt(later).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn newly_present_or_changed_component_rejects_without_other_effects() {
    for inserted in [true, false] {
        let mut engine = engine();
        let reader = reader(&mut engine);
        let target = if inserted { OTHER } else { TARGET };
        let mut batch = mixed(engine.world());
        let expected = observed::<Value>(engine.world(), target);
        if inserted {
            batch
                .insert_component(engine.world(), &expected, Value { amount: 8 })
                .unwrap();
        } else {
            batch
                .replace_component(engine.world(), &expected, Value { amount: 8 })
                .unwrap();
        }
        let ticket = queue(&mut engine, batch);
        engine = engine
            .edited_candidate(|world| {
                world.insert(target, Value { amount: 4 })?;
                Ok(())
            })
            .unwrap();
        // A stale component preimage is legitimate saved pending work.
        engine = engine
            .restored_candidate(engine.checkpoint().unwrap())
            .unwrap();
        step(&mut engine);
        unchanged_mixed(&engine, reader);
        assert_eq!(engine.world().get::<Value>(target).unwrap().amount, 4);
        assert!(matches!(
            engine.world().deferred_receipt(ticket).unwrap().outcome,
            DeferredOutcome::Rejected { .. }
        ));
    }
}
#[test]
fn component_target_and_declared_reference_recycling_cancel_old_work() {
    for reference in [false, true] {
        let mut engine = engine();
        let reader = reader(&mut engine);
        let mut batch = mixed(engine.world());
        if reference {
            batch
                .insert_component(
                    engine.world(),
                    &observed::<Links>(engine.world(), TARGET),
                    Links {
                        target: Some(OTHER.into()),
                    },
                )
                .unwrap();
        } else {
            batch
                .replace_component(
                    engine.world(),
                    &observed::<Value>(engine.world(), TARGET),
                    Value { amount: 8 },
                )
                .unwrap();
        }
        let ticket = queue(&mut engine, batch);
        let recycled = if reference { OTHER } else { TARGET };
        engine = engine
            .edited_candidate(|world| {
                world.despawn(recycled)?;
                world.spawn(recycled, entity())?;
                Ok(())
            })
            .unwrap();
        engine = engine
            .restored_candidate(engine.checkpoint().unwrap())
            .unwrap();
        step(&mut engine);
        unchanged_mixed(&engine, reader);
        assert_eq!(
            engine.world().deferred_receipt(ticket).unwrap().outcome,
            DeferredOutcome::Cancelled {
                reason: DeferredCancellation::TargetExpired
            }
        );
        assert!(engine.world().get::<Links>(TARGET).is_none());
    }
}
#[test]
fn typed_reference_removal_repairs_a_structural_destruction_atomically() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            world.insert(
                TARGET,
                Links {
                    target: Some(OTHER.into()),
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let destruction = EntityBatch {
                despawn: BTreeSet::from([OTHER.into()]),
                ..Default::default()
            };
            let before = world.resource_json(DEFERRED_COMMANDS).unwrap();
            assert!(
                world
                    .defer_atomic_batch(&owner, AtomicCommandBatch::new(destruction.clone()))
                    .is_err()
            );
            assert_eq!(world.resource_json(DEFERRED_COMMANDS).unwrap(), before);
            let mut batch = AtomicCommandBatch::new(destruction);
            batch.remove_component(world, &observed::<Links>(world, TARGET))?;
            world.defer_atomic_batch(&owner, batch)?;
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert!(!engine.world().contains(OTHER));
    assert!(engine.world().get::<Links>(TARGET).is_none());
    assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 1);
}
#[test]
fn removed_required_reference_is_rejected_at_complete_candidate_admission() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            let mut batch = AtomicCommandBatch::default();
            batch.insert_component(
                world,
                &observed::<Links>(world, TARGET),
                Links {
                    target: Some(CHILD.into()),
                },
            )?;
            let before = world.resource_json(DEFERRED_COMMANDS).unwrap();
            assert!(
                world
                    .defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)
                    .is_err()
            );
            assert_eq!(world.resource_json(DEFERRED_COMMANDS).unwrap(), before);
            Ok(())
        })
        .unwrap();
    assert!(engine.world().get::<Links>(TARGET).is_none());
}
#[test]
fn scope_cancellation_and_pause_never_publish_component_work_early() {
    for cancel in [false, true] {
        let mut engine = engine();
        let mut ticket = None;
        engine = engine
            .edited_candidate(|world| {
                let owner = world.entity_lifetime(OWNER).unwrap();
                let scope = world.create_scope(&owner, None)?;
                let mut batch = AtomicCommandBatch::default();
                batch.replace_component(
                    world,
                    &observed::<Value>(world, TARGET),
                    Value { amount: 8 },
                )?;
                ticket = Some(world.defer_scoped_atomic_batch(&scope, batch)?);
                if cancel {
                    world.cancel_scope(&scope)?;
                }
                Ok(())
            })
            .unwrap();
        engine.set_player_paused(true).unwrap();
        let saved = engine.checkpoint().unwrap();
        engine = engine.restored_candidate(saved).unwrap();
        step(&mut engine);
        assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 1);
        engine.set_player_paused(false).unwrap();
        step(&mut engine);
        if cancel {
            assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 1);
            assert_eq!(
                engine
                    .world()
                    .deferred_receipt(ticket.unwrap())
                    .unwrap()
                    .outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::Explicit
                }
            );
        } else {
            assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 8);
        }
    }
}
#[test]
fn complete_entity_overlap_is_rejected_and_does_not_consume_a_ticket() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            for remove in [false, true] {
                let entities = if remove {
                    EntityBatch {
                        despawn: BTreeSet::from([TARGET.into()]),
                        ..Default::default()
                    }
                } else {
                    EntityBatch {
                        replace: BTreeMap::from([(
                            TARGET.into(),
                            world.scene()?.entities[TARGET].clone(),
                        )]),
                        ..Default::default()
                    }
                };
                let mut batch = AtomicCommandBatch::new(entities);
                batch.replace_component(
                    world,
                    &observed::<Value>(world, TARGET),
                    Value { amount: 8 },
                )?;
                let before = world.resource_json(DEFERRED_COMMANDS).unwrap();
                assert!(
                    world
                        .defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)
                        .is_err()
                );
                assert_eq!(world.resource_json(DEFERRED_COMMANDS).unwrap(), before);
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 1);
}
#[derive(Clone, Serialize, Deserialize, Default)]
struct Rows {
    seen: Vec<String>,
}
#[test]
fn component_membership_journals_and_cached_queries_refresh_after_publication() {
    use engine_core::change_tracking::{ChangeKind, ChangeTrackingPlugin};
    use engine_core::typed_queries::Read;
    let mut b = builder();
    b.add_plugin(ChangeTrackingPlugin::with_capacity(256))
        .unwrap();
    b.register_resource("test.atomic_component_rows@1", Rows::default(), |_| Ok(()))
        .unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("atomic.component_query"),
        |world, tick| {
            let mut seen = vec![];
            world.for_each_cached_typed::<Read<Value>, ()>(|id, _| {
                seen.push(id.into());
                Ok(())
            })?;
            world.resource_mut::<Rows>().unwrap().seen = seen;
            if tick.tick == 0 {
                let mut batch = AtomicCommandBatch::default();
                batch.remove_component(world, &observed::<Value>(world, TARGET))?;
                batch.insert_component(
                    world,
                    &observed::<Value>(world, OTHER),
                    Value { amount: 9 },
                )?;
                world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 23).unwrap();
    step(&mut engine);
    assert_eq!(
        engine.world().resource::<Rows>().unwrap().seen,
        vec![TARGET]
    );
    let revision = engine.world().change_revision().unwrap();
    step(&mut engine);
    assert_eq!(engine.world().resource::<Rows>().unwrap().seen, vec![OTHER]);
    let changes = engine.world().changes_since(revision).unwrap().records;
    assert!(
        changes
            .iter()
            .any(|r| r.entity_id.as_deref() == Some(TARGET)
                && r.change
                    == ChangeKind::ComponentRemoved {
                        component: VALUE.into()
                    })
    );
    assert!(changes.iter().any(|r| r.entity_id.as_deref() == Some(OTHER)
        && r.change
            == ChangeKind::ComponentAdded {
                component: VALUE.into()
            }));
    assert_eq!(
        engine.world().get::<Transform>(TARGET).unwrap(),
        &Transform::default()
    );
    assert_eq!(
        engine.world().get::<Transform>(OTHER).unwrap(),
        &Transform::default()
    );
}
const HANDLES: &str = "test.atomic_component_handles@1";
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    present: engine_core::atomic_commands::AtomicComponentObservation<Value>,
    absent: engine_core::atomic_commands::AtomicComponentObservation<Value>,
    extra: engine_core::atomic_commands::AtomicComponentObservation<Extra>,
    owner: engine_core::deferred_commands::EntityLifetime,
    scope: engine_core::scopes::ScopeId,
    batch: AtomicCommandBatch,
}
fn checked_builder() -> EngineBuilder {
    let mut b = builder();
    b.register_resource(HANDLES, None::<Handles>, |_| Ok(()))
        .unwrap();
    b
}
fn install_handles(engine: &mut Engine) {
    *engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            let present = observed::<Value>(world, TARGET);
            let mut batch = AtomicCommandBatch::default();
            batch.replace_component(world, &present, Value { amount: 8 })?;
            let handles = Handles {
                present,
                absent: observed::<Value>(world, OTHER),
                extra: observed::<Extra>(world, TARGET),
                owner,
                scope,
                batch,
            };
            *world.resource_mut::<Option<Handles>>().unwrap() = Some(handles);
            Ok(())
        })
        .unwrap();
}
#[test]
fn checked_typed_observation_capture_and_submission_require_explicit_component_permissions() {
    use engine_core::system_access::{COMMANDS, ENTITIES};
    let mut b = builder();
    b.add_checked_system(
        engine_core::SystemDescriptor::new("atomic.checked_components")
            .writes(COMMANDS)
            .reads(ENTITIES)
            .writes(VALUE)
            .writes(EXTRA),
        |world, tick| {
            if tick.tick == 0 {
                let target = world.entity_lifetime(TARGET)?.unwrap();
                let other = world.entity_lifetime(OTHER)?.unwrap();
                let owner = world.entity_lifetime(OWNER)?.unwrap();
                let present = world.observe_atomic_component::<Value>(&target)?;
                let absent = world.observe_atomic_component::<Extra>(&other)?;
                let removed = world.observe_atomic_component::<Extra>(&target)?;
                let mut batch = AtomicCommandBatch::default();
                world.replace_atomic_component(&mut batch, &present, Value { amount: 8 })?;
                world.insert_atomic_component(&mut batch, &absent, Extra { amount: 9 })?;
                world.remove_atomic_component(&mut batch, &removed)?;
                world.defer_atomic_batch(&owner, batch)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 23).unwrap();
    step(&mut engine);
    assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 1);
    step(&mut engine);
    assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 8);
    assert!(engine.world().get::<Extra>(TARGET).is_none());
    assert_eq!(engine.world().get::<Extra>(OTHER).unwrap().amount, 9);
}
#[test]
fn ignored_checked_component_denials_latch_before_capture_and_prebuilt_submission() {
    use engine_core::SystemDescriptor;
    use engine_core::system_access::{COMMANDS, CheckedSystemFn, ENTITIES, SCOPES};
    let cases: Vec<(SystemDescriptor, CheckedSystemFn, &str)> = vec![
        (
            SystemDescriptor::new("atomic.component_no_read")
                .reads(HANDLES)
                .reads(ENTITIES),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = w.observe_atomic_component::<Value>(h.present.target());
                Ok(())
            },
            "undeclared read of test.atomic_component@1",
        ),
        (
            SystemDescriptor::new("atomic.component_no_entities")
                .reads(HANDLES)
                .reads(VALUE),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = w.observe_atomic_component::<Value>(h.present.target());
                Ok(())
            },
            "undeclared read of $entities",
        ),
        (
            SystemDescriptor::new("atomic.component_no_replace")
                .reads(HANDLES)
                .reads(VALUE),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut b = AtomicCommandBatch::default();
                let _ = w.replace_atomic_component(&mut b, &h.present, Value { amount: 8 });
                assert!(b.required_write_names().next().is_none());
                Ok(())
            },
            "undeclared write of test.atomic_component@1",
        ),
        (
            SystemDescriptor::new("atomic.component_no_insert")
                .reads(HANDLES)
                .reads(VALUE),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut b = AtomicCommandBatch::default();
                let _ = w.insert_atomic_component(&mut b, &h.absent, Value { amount: 8 });
                assert!(b.required_write_names().next().is_none());
                Ok(())
            },
            "undeclared write of test.atomic_component@1",
        ),
        (
            SystemDescriptor::new("atomic.component_no_remove")
                .reads(HANDLES)
                .reads(EXTRA),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut b = AtomicCommandBatch::default();
                let _ = w.remove_atomic_component(&mut b, &h.extra);
                assert!(b.required_write_names().next().is_none());
                Ok(())
            },
            "undeclared write of test.atomic_extra@1",
        ),
        (
            SystemDescriptor::new("atomic.component_no_submit_write")
                .reads(HANDLES)
                .reads(ENTITIES)
                .writes(COMMANDS),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = w.defer_atomic_batch(&h.owner, h.batch);
                Ok(())
            },
            "undeclared write of test.atomic_component@1",
        ),
        (
            SystemDescriptor::new("atomic.component_no_scoped_write")
                .reads(HANDLES)
                .reads(ENTITIES)
                .reads(SCOPES)
                .writes(COMMANDS),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = w.defer_scoped_atomic_batch(&h.scope, h.batch);
                Ok(())
            },
            "undeclared write of test.atomic_component@1",
        ),
    ];
    for (descriptor, callback, expected) in cases {
        let mut b = checked_builder();
        b.add_checked_system(descriptor, callback).unwrap();
        let mut engine = b.build(scene(), 23).unwrap();
        install_handles(&mut engine);
        let before = engine.world().resource_json(DEFERRED_COMMANDS).unwrap();
        let error = engine.step(Default::default()).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(
            engine.world().resource_json(DEFERRED_COMMANDS).unwrap(),
            before
        );
        assert_eq!(engine.world().get::<Value>(TARGET).unwrap().amount, 1);
        assert!(engine.checkpoint().is_err());
    }
}
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct Nullable(Option<u32>);
#[test]
fn present_null_is_distinct_from_absence_and_typed_observations_reject_rebinding() {
    let mut b = builder();
    b.register_component::<Nullable>("test.atomic_nullable@1", json!({}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<Nullable>().unwrap();
    let mut engine = b.build(scene(), 23).unwrap();
    engine = engine
        .edited_candidate(|world| {
            world.insert(TARGET, Nullable(None))?;
            let present = observed::<Nullable>(world, TARGET);
            let absent = observed::<Nullable>(world, OTHER);
            assert_eq!(present.value(), Some(&serde_json::Value::Null));
            assert_eq!(absent.value(), None);
            assert_ne!(
                serde_json::to_value(&present).unwrap(),
                serde_json::to_value(&absent).unwrap()
            );
            let wrong: engine_core::atomic_commands::AtomicComponentObservation<Extra> =
                serde_json::from_value(
                    serde_json::to_value(observed::<Value>(world, TARGET)).unwrap(),
                )
                .unwrap();
            assert!(
                AtomicCommandBatch::default()
                    .replace_component(world, &wrong, Extra { amount: 8 })
                    .is_err()
            );
            let expected = observed::<Value>(world, TARGET);
            let mut wire = serde_json::to_value(&expected).unwrap();
            wire["scene_id"] = json!("ac800000-0000-4000-8000-000000000099");
            let foreign = serde_json::from_value(wire).unwrap();
            assert!(
                AtomicCommandBatch::default()
                    .replace_component(world, &foreign, Value { amount: 8 })
                    .is_err()
            );
            let mut batch = AtomicCommandBatch::default();
            batch.remove_component(world, &present)?;
            batch.insert_component(world, &absent, Nullable(None))?;
            world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert!(engine.world().get::<Nullable>(TARGET).is_none());
    assert!(engine.world().get::<Nullable>(OTHER).unwrap().0.is_none());
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct Blob {
    data: String,
}
#[test]
fn component_operation_and_value_byte_bounds_leave_capture_and_queue_unchanged() {
    let mut b = builder();
    b.register_component::<Blob>("test.atomic_component_blob@1", json!({}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<Blob>().unwrap();
    let mut engine = b.build(scene(), 23).unwrap();
    engine = engine
        .edited_candidate(|world| {
            let absent = observed::<Blob>(world, TARGET);
            let mut batch = AtomicCommandBatch::default();
            let before = serde_json::to_value(&batch).unwrap();
            assert!(
                batch
                    .insert_component(
                        world,
                        &absent,
                        Blob {
                            data: "a".repeat(64 * 1024)
                        }
                    )
                    .is_err()
            );
            assert_eq!(serde_json::to_value(&batch).unwrap(), before);
            for index in 0..129 {
                let id = format!("ac800000-0000-4000-8001-{index:012}");
                world.spawn(&id, entity())?;
                let expected = observed::<Value>(world, &id);
                let before = serde_json::to_value(&batch).unwrap();
                let result = batch.insert_component(world, &expected, Value { amount: 1 });
                if index < 128 {
                    result?;
                } else {
                    assert!(result.is_err());
                    assert_eq!(serde_json::to_value(&batch).unwrap(), before);
                }
            }
            world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    engine = engine.restored_candidate(saved).unwrap();
    step(&mut engine);
    assert_eq!(engine.world().query::<Value>().len(), 129);
}
#[test]
fn unused_component_lane_keeps_existing_atomic_batch_and_pending_wire_unchanged() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            let batch = AtomicCommandBatch::default();
            assert!(
                serde_json::to_value(&batch)
                    .unwrap()
                    .get("components")
                    .is_none()
            );
            world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
            assert!(
                world.resource_json(DEFERRED_COMMANDS)?["pending"]["1"]["atomic"]
                    .get("components")
                    .is_none()
            );
            Ok(())
        })
        .unwrap();
    assert!(engine.checkpoint().is_ok());
}
fn rehash(checkpoint: &mut engine_core::Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}
#[test]
fn malformed_saved_component_values_bindings_and_endpoint_guards_are_rejected_atomically() {
    let mut engine = engine();
    let mut batch = AtomicCommandBatch::default();
    batch
        .replace_component(
            engine.world(),
            &observed::<Value>(engine.world(), TARGET),
            Value { amount: 8 },
        )
        .unwrap();
    batch
        .insert_component(
            engine.world(),
            &observed::<Links>(engine.world(), TARGET),
            Links {
                target: Some(OTHER.into()),
            },
        )
        .unwrap();
    queue(&mut engine, batch);
    let saved = engine.checkpoint().unwrap();
    for (path, value) in [
        (
            "/pending/1/atomic/components/0/component",
            json!("test.not_enabled@1"),
        ),
        (
            "/pending/1/atomic/components/0/replacement/value/amount",
            json!(101),
        ),
        (
            "/pending/1/atomic/components/0/expected/value/amount",
            json!(101),
        ),
        (
            "/pending/1/atomic/components/0/expected",
            json!({"presence":"present"}),
        ),
        (
            "/pending/1/atomic/components/0/replacement",
            json!({"presence":"absent","value":null}),
        ),
        ("/pending/1/atomic/components/0/target/generation", json!(1)),
        (
            "/pending/1/atomic/components/0/target/entity_id",
            json!("not-a-uuid"),
        ),
    ] {
        let mut forged = saved.clone();
        *forged
            .resources
            .get_mut(DEFERRED_COMMANDS)
            .unwrap()
            .pointer_mut(path)
            .unwrap() = value;
        rehash(&mut forged);
        assert!(
            engine.restored_candidate(forged).is_err(),
            "accepted {path}"
        );
        assert_eq!(engine.checkpoint().unwrap(), saved);
    }
    for id in [TARGET, OTHER] {
        let mut forged = saved.clone();
        forged.resources.get_mut(DEFERRED_COMMANDS).unwrap()["pending"]["1"]["guards"]
            .as_object_mut()
            .unwrap()
            .remove(id);
        rehash(&mut forged);
        assert!(
            engine.restored_candidate(forged).is_err(),
            "accepted missing guard {id}"
        );
        assert_eq!(engine.checkpoint().unwrap(), saved);
    }
    let mut duplicate = saved.clone();
    let components=duplicate.resources.get_mut(DEFERRED_COMMANDS).unwrap()["pending"]["1"]["atomic"]["components"].as_array_mut().unwrap();
    components.push(components[0].clone());
    rehash(&mut duplicate);
    assert!(engine.restored_candidate(duplicate).is_err());
    assert_eq!(engine.checkpoint().unwrap(), saved);
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct FloatComponent {
    integral: f32,
    fractional: f32,
}
#[derive(Clone, Serialize, Deserialize)]
struct FloatResource {
    amount: f64,
}
#[derive(Clone, Serialize, Deserialize)]
struct FloatMessage {
    amount: f32,
}
impl Message for FloatMessage {
    const NAME: &'static str = "test.atomic_float_message@1";
    fn validate(&self) -> Result<(), String> {
        if self.amount.is_finite() {
            Ok(())
        } else {
            Err("Nonfinite amount".into())
        }
    }
}
fn float_builder() -> EngineBuilder {
    let mut b = builder();
    b.register_component::<FloatComponent>("test.atomic_float_component@1", json!({}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<FloatComponent>().unwrap();
    b.register_resource(
        "test.atomic_float_resource@1",
        FloatResource { amount: 1.0 },
        |_| Ok(()),
    )
    .unwrap();
    b.enable_atomic_resource::<FloatResource>().unwrap();
    b.register_message::<FloatMessage>().unwrap();
    b.enable_atomic_message::<FloatMessage>().unwrap();
    b
}
// JSON.stringify emits integer spellings for exact integral floats and erases
// signed zero. Apply that transformation to every nested saved JSON number.
fn browser_numbers(value: &mut serde_json::Value) -> (usize, usize) {
    match value {
        serde_json::Value::Number(number) if number.is_f64() => {
            let number = number.as_f64().unwrap();
            if number.fract() == 0.0 {
                let negative_zero = usize::from(number == 0.0 && number.is_sign_negative());
                *value = json!(number as i64);
                (1, negative_zero)
            } else {
                (0, 0)
            }
        }
        serde_json::Value::Array(values) => values
            .iter_mut()
            .map(browser_numbers)
            .fold((0, 0), |sum, count| (sum.0 + count.0, sum.1 + count.1)),
        serde_json::Value::Object(values) => values
            .values_mut()
            .map(browser_numbers)
            .fold((0, 0), |sum, count| (sum.0 + count.0, sum.1 + count.1)),
        _ => (0, 0),
    }
}
#[test]
fn browser_number_normalization_preserves_pending_atomic_inputs_and_fractional_conflicts() {
    let mut engine = float_builder().build(scene(), 23).unwrap();
    let mut reader = None;
    let mut ticket = None;
    engine = engine
        .edited_candidate(|world| {
            world.insert(
                TARGET,
                FloatComponent {
                    integral: 1.0,
                    fractional: 0.25,
                },
            )?;
            world.get_mut::<Transform>(OTHER).unwrap().translation = [1.0, 0.25, -0.0];
            reader = Some(world.subscribe_messages::<FloatMessage>(None)?);
            let mut replacement = world.scene()?.entities[OTHER].clone();
            replacement.label = "Published together".into();
            let mut batch = AtomicCommandBatch::new(EntityBatch {
                replace: BTreeMap::from([(OTHER.into(), replacement)]),
                ..Default::default()
            });
            batch.replace_component(
                world,
                &observed::<FloatComponent>(world, TARGET),
                FloatComponent {
                    integral: 2.0,
                    fractional: 0.5,
                },
            )?;
            batch.compare_exchange_resource(
                world,
                &world.observe_atomic_resource::<FloatResource>()?,
                FloatResource { amount: 2.0 },
            )?;
            batch.publish_message(world, FloatMessage { amount: 3.0 })?;
            ticket = Some(world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?);
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut wire = serde_json::to_value(&saved).unwrap();
    let (rewritten, negative_zero) = browser_numbers(&mut wire);
    assert!(rewritten > 0 && negative_zero > 0);
    assert_eq!(wire["checksum"], json!(saved.checksum));
    let normalized: engine_core::Checkpoint = serde_json::from_value(wire).unwrap();
    // Do not recompute or replace the saved checksum: the same semantic save
    // must be accepted after an ordinary JavaScript JSON round trip.
    assert_eq!(normalized.checksum, saved.checksum);
    assert_eq!(
        engine_core::canonical_hash(&normalized).unwrap(),
        engine_core::canonical_hash(&saved).unwrap()
    );
    let mut restored = float_builder()
        .restore_checkpoint(scene(), normalized)
        .unwrap();
    let mut fractional = restored
        .edited_candidate(|world| {
            world.get_mut::<FloatComponent>(TARGET).unwrap().fractional = 0.375;
            Ok(())
        })
        .unwrap();
    for _ in 0..3 {
        step(&mut engine);
        step(&mut restored);
        assert_eq!(
            engine_core::canonical_hash(&engine.checkpoint().unwrap()).unwrap(),
            engine_core::canonical_hash(&restored.checkpoint().unwrap()).unwrap()
        );
    }
    assert_eq!(
        restored
            .world()
            .get::<FloatComponent>(TARGET)
            .unwrap()
            .integral,
        2.0
    );
    assert_eq!(
        restored
            .world()
            .get::<FloatComponent>(TARGET)
            .unwrap()
            .fractional,
        0.5
    );
    assert_eq!(
        restored.world().resource::<FloatResource>().unwrap().amount,
        2.0
    );
    assert_eq!(restored.world().label(OTHER), Some("Published together"));
    assert_eq!(
        restored
            .world()
            .read_messages::<FloatMessage>(reader.unwrap(), 128)
            .unwrap()[0]
            .payload
            .amount,
        3.0
    );
    step(&mut fractional);
    assert!(matches!(
        fractional
            .world()
            .deferred_receipt(ticket.unwrap())
            .unwrap()
            .outcome,
        DeferredOutcome::Rejected { .. }
    ));
    assert_eq!(
        fractional
            .world()
            .get::<FloatComponent>(TARGET)
            .unwrap()
            .integral,
        1.0
    );
    assert_eq!(
        fractional
            .world()
            .get::<FloatComponent>(TARGET)
            .unwrap()
            .fractional,
        0.375
    );
    assert_eq!(
        fractional
            .world()
            .resource::<FloatResource>()
            .unwrap()
            .amount,
        1.0
    );
    assert_eq!(fractional.world().label(OTHER), Some("Component owner"));
    assert!(
        fractional
            .world()
            .read_messages::<FloatMessage>(reader.unwrap(), 128)
            .unwrap()
            .is_empty()
    );
}
