use engine_core::atomic_commands::{AtomicCommandBatch, AtomicCommandsPlugin};
use engine_core::deferred_commands::{
    DEFERRED_COMMANDS, DeferredCancellation, DeferredCommandId, DeferredCommandsPlugin,
    DeferredOutcome, MAX_DEFERRED_COMMANDS,
};
use engine_core::messages::{Message, SubscriptionId};
use engine_core::scopes::OwnershipScopesPlugin;
use engine_core::{Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const OWNER: &str = "ac700000-0000-4000-8000-000000000001";
const TARGET: &str = "ac700000-0000-4000-8000-000000000002";
const CHILD: &str = "ac700000-0000-4000-8000-000000000003";
const CREDITS: &str = "test.atomic_credits@1";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Credits {
    amount: u32,
}
fn validate_credits(value: &Credits) -> Result<(), String> {
    if value.amount <= 100 {
        Ok(())
    } else {
        Err("Credit limit".into())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Notice {
    value: u32,
}
impl Message for Notice {
    const NAME: &'static str = "test.atomic_notice@1";
    fn validate(&self) -> Result<(), String> {
        if self.value <= 100 {
            Ok(())
        } else {
            Err("Notice limit".into())
        }
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Atomic owner".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "ac700000-0000-4000-8000-000000000000".into(),
        label: "Atomic commands".into(),
        entities: BTreeMap::from([(OWNER.into(), entity()), (TARGET.into(), entity())]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.add_plugin(AtomicCommandsPlugin).unwrap();
    b.register_resource(CREDITS, Credits { amount: 10 }, validate_credits)
        .unwrap();
    b.enable_atomic_resource::<Credits>().unwrap();
    b.register_message::<Notice>().unwrap();
    b.enable_atomic_message::<Notice>().unwrap();
    b.enable_player_controls("pause").unwrap();
    b
}
fn engine() -> (Engine, SubscriptionId) {
    let mut engine = builder().build(scene(), 19).unwrap();
    let mut reader = None;
    engine = engine
        .edited_candidate(|world| {
            reader = Some(world.subscribe_messages::<Notice>(None)?);
            Ok(())
        })
        .unwrap();
    (engine, reader.unwrap())
}
fn spawn() -> EntityBatch {
    EntityBatch {
        spawn: BTreeMap::from([(CHILD.into(), entity())]),
        ..Default::default()
    }
}
fn full_batch(world: &EngineWorld) -> AtomicCommandBatch {
    let mut batch = AtomicCommandBatch::new(spawn());
    batch
        .compare_exchange_resource(
            world,
            &world.observe_atomic_resource::<Credits>().unwrap(),
            Credits { amount: 7 },
        )
        .unwrap();
    batch.publish_message(world, Notice { value: 3 }).unwrap();
    batch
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
fn credits(engine: &Engine) -> u32 {
    engine.world().resource::<Credits>().unwrap().amount
}
fn assert_unpublished(engine: &Engine, reader: SubscriptionId) {
    assert_eq!(credits(engine), 10);
    assert!(!engine.world().contains(CHILD));
    assert!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn resource_entity_and_message_publish_together_and_restore_exactly_once() {
    let (mut engine, reader) = engine();
    let batch = full_batch(engine.world());
    let ticket = queue(&mut engine, batch);
    assert_unpublished(&engine, reader);
    let saved = engine.checkpoint().unwrap();
    let mut restored = builder()
        .restore_checkpoint(scene(), saved.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    for _ in 0..3 {
        step(&mut engine);
        step(&mut restored);
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(credits(&engine), 7);
    assert_eq!(engine.world().entity_generation(CHILD), Some(1));
    assert_eq!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .iter()
            .map(|m| (m.sequence, m.payload.value))
            .collect::<Vec<_>>(),
        vec![(1, 3)]
    );
    assert_eq!(
        engine.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn stale_compare_exchange_rejects_all_effects_and_later_ticket_continues() {
    let (mut engine, reader) = engine();
    let first = full_batch(engine.world());
    let mut second = full_batch(engine.world());
    second.entities = EntityBatch::default();
    let first_id = queue(&mut engine, first);
    let second_id = queue(&mut engine, second);
    let mut later = AtomicCommandBatch::default();
    later
        .publish_message(engine.world(), Notice { value: 8 })
        .unwrap();
    let later_id = queue(&mut engine, later);
    step(&mut engine);
    assert_eq!(credits(&engine), 7);
    assert_eq!(
        engine.world().deferred_receipt(first_id).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert!(matches!(
        engine.world().deferred_receipt(second_id).unwrap().outcome,
        DeferredOutcome::Rejected { .. }
    ));
    assert_eq!(
        engine.world().deferred_receipt(later_id).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert_eq!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .iter()
            .map(|m| m.payload.value)
            .collect::<Vec<_>>(),
        vec![3, 8]
    );
}
#[test]
fn changed_resource_rejects_without_publishing_entity_or_message() {
    let (mut engine, reader) = engine();
    let batch = full_batch(engine.world());
    let ticket = queue(&mut engine, batch);
    engine = engine
        .edited_candidate(|world| {
            world.resource_mut::<Credits>().unwrap().amount = 9;
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert_eq!(credits(&engine), 9);
    assert!(!engine.world().contains(CHILD));
    assert!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        engine.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Rejected { .. }
    ));
}
#[test]
fn message_capacity_is_rechecked_before_any_structural_or_resource_publication() {
    let (mut engine, reader) = engine();
    let batch = full_batch(engine.world());
    let ticket = queue(&mut engine, batch);
    engine = engine
        .edited_candidate(|world| {
            world.publish_message_batch(&vec![Notice { value: 1 }; 128])?;
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert_eq!(credits(&engine), 10);
    assert!(!engine.world().contains(CHILD));
    assert_eq!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .len(),
        128
    );
    assert!(matches!(
        engine.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Rejected { .. }
    ));
}
#[test]
fn invalid_capture_and_admission_leave_queue_and_ticket_serial_unchanged() {
    let (mut engine, reader) = engine();
    engine = engine
        .edited_candidate(|world| {
            let before = world.resource_json(DEFERRED_COMMANDS).unwrap();
            let mut invalid = AtomicCommandBatch::default();
            assert!(
                invalid
                    .compare_exchange_resource(
                        world,
                        &world.observe_atomic_resource::<Credits>()?,
                        Credits { amount: 101 }
                    )
                    .is_err()
            );
            assert!(
                invalid
                    .publish_message(world, Notice { value: 101 })
                    .is_err()
            );
            let mut missing = AtomicCommandBatch::new(EntityBatch {
                despawn: BTreeSet::from([CHILD.into()]),
                ..Default::default()
            });
            missing.publish_message(world, Notice { value: 2 })?;
            assert!(
                world
                    .defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), missing)
                    .is_err()
            );
            assert_eq!(world.resource_json(DEFERRED_COMMANDS).unwrap(), before);
            Ok(())
        })
        .unwrap();
    assert_unpublished(&engine, reader);
    let batch = full_batch(engine.world());
    let id = queue(&mut engine, batch);
    assert_eq!(serde_json::to_value(id).unwrap(), json!(1));
}
#[test]
fn scope_cancellation_and_paused_owner_recycle_preserve_terminal_receipts() {
    for cancel in [true, false] {
        let (mut engine, reader) = engine();
        let mut ticket = None;
        engine = engine
            .edited_candidate(|world| {
                let owner = world.entity_lifetime(OWNER).unwrap();
                let scope = world.create_scope(&owner, None)?;
                ticket = Some(world.defer_scoped_atomic_batch(&scope, full_batch(world))?);
                if cancel {
                    world.cancel_scope(&scope)?;
                }
                Ok(())
            })
            .unwrap();
        engine.set_player_paused(true).unwrap();
        if !cancel {
            engine = engine
                .edited_candidate(|world| {
                    world.despawn(OWNER)?;
                    world.spawn(OWNER, entity())?;
                    Ok(())
                })
                .unwrap();
        }
        step(&mut engine);
        assert_unpublished(&engine, reader);
        assert_eq!(
            engine
                .world()
                .deferred_receipt(ticket.unwrap())
                .unwrap()
                .outcome,
            DeferredOutcome::Cancelled {
                reason: if cancel {
                    DeferredCancellation::Explicit
                } else {
                    DeferredCancellation::OwnerExpired
                }
            }
        );
        let saved = engine.checkpoint().unwrap();
        assert_eq!(
            engine
                .restored_candidate(saved.clone())
                .unwrap()
                .checkpoint()
                .unwrap(),
            saved
        );
        engine.set_player_paused(false).unwrap();
        step(&mut engine);
        assert_unpublished(&engine, reader);
    }
}
#[test]
fn queue_capacity_is_shared_with_ordinary_deferred_commands() {
    let (mut engine, _) = engine();
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            for _ in 0..MAX_DEFERRED_COMMANDS {
                world.defer_atomic_batch(&owner, AtomicCommandBatch::default())?;
            }
            let before = world.resource_json(DEFERRED_COMMANDS).unwrap();
            assert!(
                world
                    .defer_entity_batch(&owner, EntityBatch::default())
                    .is_err()
            );
            assert!(
                world
                    .defer_atomic_batch(&owner, AtomicCommandBatch::default())
                    .is_err()
            );
            assert_eq!(world.resource_json(DEFERRED_COMMANDS).unwrap(), before);
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert_eq!(
        engine.world().deferred_receipts().count(),
        MAX_DEFERRED_COMMANDS
    );
}
#[test]
fn retained_target_preimages_and_incarnations_cannot_overwrite_later_edits() {
    for recycle in [false, true] {
        let (mut engine, reader) = engine();
        let mut batch = full_batch(engine.world());
        batch.entities = EntityBatch {
            replace: BTreeMap::from([(TARGET.into(), entity())]),
            ..Default::default()
        };
        let ticket = queue(&mut engine, batch);
        engine = engine
            .edited_candidate(|world| {
                if recycle {
                    world.despawn(TARGET)?;
                    world.spawn(TARGET, entity())?;
                } else {
                    world.get_mut::<Transform>(TARGET).unwrap().translation[0] = 2.;
                }
                Ok(())
            })
            .unwrap();
        // Historical guards are restored without repinning to the changed source.
        let saved = engine.checkpoint().unwrap();
        engine = builder().restore_checkpoint(scene(), saved).unwrap();
        step(&mut engine);
        assert_unpublished(&engine, reader);
        let outcome = &engine.world().deferred_receipt(ticket).unwrap().outcome;
        if recycle {
            assert_eq!(
                outcome,
                &DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::TargetExpired
                }
            );
        } else {
            assert!(matches!(outcome, DeferredOutcome::Rejected { .. }));
            assert_eq!(
                engine.world().get::<Transform>(TARGET).unwrap().translation[0],
                2.
            );
        }
    }
}
#[test]
fn exact_resource_value_cas_allows_aba_but_rejects_foreign_or_retyped_observations() {
    let (mut engine, reader) = engine();
    let observed = engine.world().observe_atomic_resource::<Credits>().unwrap();
    engine = engine
        .edited_candidate(|world| {
            world.resource_mut::<Credits>().unwrap().amount = 2;
            world.resource_mut::<Credits>().unwrap().amount = 10;
            let mut batch = AtomicCommandBatch::default();
            batch.compare_exchange_resource(world, &observed, Credits { amount: 6 })?;
            let mut foreign = serde_json::to_value(&observed).unwrap();
            foreign["scene_id"] = json!("ac700000-0000-4000-8000-000000000099");
            let foreign = serde_json::from_value(foreign).unwrap();
            assert!(
                AtomicCommandBatch::default()
                    .compare_exchange_resource(world, &foreign, Credits { amount: 1 })
                    .is_err()
            );
            let mut wrong = serde_json::to_value(&observed).unwrap();
            wrong["resource"] = json!(Notice::NAME);
            let wrong = serde_json::from_value(wrong).unwrap();
            assert!(
                AtomicCommandBatch::default()
                    .compare_exchange_resource(world, &wrong, Credits { amount: 1 })
                    .is_err()
            );
            world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert_eq!(credits(&engine), 6);
    assert!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn publication_limit_and_grouped_channel_capacity_are_atomic() {
    let (mut engine, reader) = engine();
    engine = engine
        .edited_candidate(|world| {
            let mut batch = AtomicCommandBatch::default();
            for _ in 0..engine_core::atomic_commands::MAX_ATOMIC_PUBLICATIONS {
                batch.publish_message(world, Notice { value: 1 })?;
            }
            let before = serde_json::to_value(&batch).unwrap();
            assert!(batch.publish_message(world, Notice { value: 2 }).is_err());
            assert_eq!(serde_json::to_value(&batch).unwrap(), before);
            world.publish_message_batch(&vec![Notice { value: 3 }; 65])?;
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
    step(&mut engine);
    assert_eq!(
        engine
            .world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .len(),
        65
    );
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
fn rehashed_malformed_saved_operations_are_rejected_without_publication() {
    let (mut engine, _) = engine();
    let batch = full_batch(engine.world());
    queue(&mut engine, batch);
    let saved = engine.checkpoint().unwrap();
    for (path, replacement) in [
        ("/pending/1/atomic/messages/0/payload/value", json!(101)),
        (
            "/pending/1/atomic/messages/0/channel",
            json!("test.unregistered@1"),
        ),
        (
            "/pending/1/atomic/resources/0/replacement/amount",
            json!(101),
        ),
        (
            "/pending/1/atomic/resources/0/resource",
            json!(DEFERRED_COMMANDS),
        ),
        ("/pending/1/atomic/sources", json!({OWNER:entity()})),
    ] {
        let mut forged = saved.clone();
        *forged
            .resources
            .get_mut(DEFERRED_COMMANDS)
            .unwrap()
            .pointer_mut(path)
            .unwrap() = replacement;
        rehash(&mut forged);
        assert!(
            engine.restored_candidate(forged).is_err(),
            "accepted {path}"
        );
        assert_eq!(engine.checkpoint().unwrap(), saved);
    }
}
const HANDLES: &str = "test.atomic_handles@1";
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    batch: AtomicCommandBatch,
    owner: engine_core::deferred_commands::EntityLifetime,
    scope: engine_core::scopes::ScopeId,
    observed: engine_core::atomic_commands::AtomicResourceObservation<Credits>,
}
fn install_handles(engine: &mut Engine) {
    *engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            let handles = Handles {
                batch: full_batch(world),
                owner,
                scope,
                observed: world.observe_atomic_resource::<Credits>()?,
            };
            *world.resource_mut::<Option<Handles>>().unwrap() = Some(handles);
            Ok(())
        })
        .unwrap();
}
fn checked_builder() -> EngineBuilder {
    let mut b = builder();
    b.register_resource(HANDLES, None::<Handles>, |_| Ok(()))
        .unwrap();
    b
}
#[test]
fn checked_capture_and_submission_apply_with_complete_explicit_permissions() {
    use engine_core::system_access::{COMMANDS, ENTITIES};
    let mut b = builder();
    b.add_checked_system(
        engine_core::SystemDescriptor::new("atomic.checked")
            .writes(COMMANDS)
            .reads(ENTITIES)
            .writes(CREDITS)
            .writes(Notice::NAME),
        |world, tick| {
            if tick.tick == 0 {
                let observed = world.observe_atomic_resource::<Credits>()?;
                let mut batch = AtomicCommandBatch::new(spawn());
                world.compare_exchange_atomic_resource(
                    &mut batch,
                    &observed,
                    Credits { amount: 7 },
                )?;
                world.publish_atomic_message(&mut batch, Notice { value: 3 })?;
                world.defer_atomic_batch(&world.entity_lifetime(OWNER)?.unwrap(), batch)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 19).unwrap();
    let mut reader = None;
    engine = engine
        .edited_candidate(|world| {
            reader = Some(world.subscribe_messages::<Notice>(None)?);
            Ok(())
        })
        .unwrap();
    step(&mut engine);
    assert_unpublished(&engine, reader.unwrap());
    step(&mut engine);
    assert_eq!(credits(&engine), 7);
    assert!(engine.world().contains(CHILD));
    assert_eq!(
        engine
            .world()
            .read_messages::<Notice>(reader.unwrap(), 128)
            .unwrap()[0]
            .payload
            .value,
        3
    );
}
#[test]
fn checked_ignored_denials_latch_before_capture_or_admission_even_for_prebuilt_batches() {
    use engine_core::SystemDescriptor;
    use engine_core::system_access::{COMMANDS, CheckedSystemFn, ENTITIES, SCOPES};
    let cases: Vec<(SystemDescriptor, CheckedSystemFn, &str)> = vec![
        (
            SystemDescriptor::new("atomic.no_observe"),
            |world, _| {
                let _ = world.observe_atomic_resource::<Credits>();
                Ok(())
            },
            "undeclared read of test.atomic_credits@1",
        ),
        (
            SystemDescriptor::new("atomic.no_capture_write")
                .reads(HANDLES)
                .reads(CREDITS),
            |world, _| {
                let handles = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut batch = AtomicCommandBatch::default();
                let _ = world.compare_exchange_atomic_resource(
                    &mut batch,
                    &handles.observed,
                    Credits { amount: 7 },
                );
                assert!(batch.required_write_names().next().is_none());
                Ok(())
            },
            "undeclared write of test.atomic_credits@1",
        ),
        (
            SystemDescriptor::new("atomic.no_message_capture"),
            |world, _| {
                let mut batch = AtomicCommandBatch::default();
                let _ = world.publish_atomic_message(&mut batch, Notice { value: 3 });
                assert!(batch.required_write_names().next().is_none());
                Ok(())
            },
            "undeclared write of test.atomic_notice@1",
        ),
        (
            SystemDescriptor::new("atomic.no_commands")
                .reads(HANDLES)
                .reads(ENTITIES)
                .writes(CREDITS)
                .writes(Notice::NAME),
            |world, _| {
                let h = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = world.defer_atomic_batch(&h.owner, h.batch);
                Ok(())
            },
            "undeclared write of $commands",
        ),
        (
            SystemDescriptor::new("atomic.no_entities")
                .reads(HANDLES)
                .writes(COMMANDS)
                .writes(CREDITS)
                .writes(Notice::NAME),
            |world, _| {
                let h = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = world.defer_atomic_batch(&h.owner, h.batch);
                Ok(())
            },
            "undeclared read of $entities",
        ),
        (
            SystemDescriptor::new("atomic.no_resource")
                .reads(HANDLES)
                .writes(COMMANDS)
                .reads(ENTITIES)
                .writes(Notice::NAME),
            |world, _| {
                let h = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = world.defer_atomic_batch(&h.owner, h.batch);
                Ok(())
            },
            "undeclared write of test.atomic_credits@1",
        ),
        (
            SystemDescriptor::new("atomic.no_channel")
                .reads(HANDLES)
                .writes(COMMANDS)
                .reads(ENTITIES)
                .writes(CREDITS),
            |world, _| {
                let h = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = world.defer_atomic_batch(&h.owner, h.batch);
                Ok(())
            },
            "undeclared write of test.atomic_notice@1",
        ),
        (
            SystemDescriptor::new("atomic.no_scope")
                .reads(HANDLES)
                .writes(COMMANDS)
                .reads(ENTITIES)
                .writes(CREDITS)
                .writes(Notice::NAME),
            |world, _| {
                let h = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = world.defer_scoped_atomic_batch(&h.scope, h.batch);
                Ok(())
            },
            "undeclared read of $scopes",
        ),
        (
            SystemDescriptor::new("atomic.scoped_no_channel")
                .reads(HANDLES)
                .writes(COMMANDS)
                .reads(ENTITIES)
                .reads(SCOPES)
                .writes(CREDITS),
            |world, _| {
                let h = world
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let _ = world.defer_scoped_atomic_batch(&h.scope, h.batch);
                Ok(())
            },
            "undeclared write of test.atomic_notice@1",
        ),
    ];
    for (descriptor, callback, expected) in cases {
        let mut b = checked_builder();
        b.add_checked_system(descriptor, callback).unwrap();
        let mut engine = b.build(scene(), 19).unwrap();
        // Handles contain prebuilt typed effects; submission still checks all permissions.
        engine = engine
            .edited_candidate(|world| {
                world.subscribe_messages::<Notice>(None)?;
                Ok(())
            })
            .unwrap();
        install_handles(&mut engine);
        let before = engine.world().resource_json(DEFERRED_COMMANDS).unwrap();
        let error = engine.step(Default::default()).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(
            engine.world().resource_json(DEFERRED_COMMANDS).unwrap(),
            before
        );
        assert_eq!(credits(&engine), 10);
        assert!(!engine.world().contains(CHILD));
        assert!(engine.checkpoint().is_err());
    }
}
#[test]
fn domain_journal_records_only_successful_atomic_publication() {
    use engine_core::change_tracking::{ChangeKind, ChangeTrackingPlugin};
    for conflict in [false, true] {
        let mut b = builder();
        b.add_plugin(ChangeTrackingPlugin::with_capacity(256))
            .unwrap();
        let mut engine = b.build(scene(), 19).unwrap();
        engine = engine
            .edited_candidate(|world| {
                world.subscribe_messages::<Notice>(None)?;
                let batch = full_batch(world);
                world.defer_atomic_batch(&world.entity_lifetime(OWNER).unwrap(), batch)?;
                if conflict {
                    world.resource_mut::<Credits>().unwrap().amount = 9;
                }
                Ok(())
            })
            .unwrap();
        let revision = engine.world().change_revision().unwrap();
        step(&mut engine);
        let changes = engine.world().changes_since(revision).unwrap().records;
        let resource_count = |name: &str| {
            changes.iter().filter(|entry|matches!(&entry.change,ChangeKind::ResourceChanged{resource} if resource==name)).count()
        };
        assert_eq!(resource_count(CREDITS), usize::from(!conflict));
        // The channel's ordinary boundary always advances. A successful atomic
        // publication adds exactly one additional channel mutation observation.
        assert_eq!(resource_count(Notice::NAME), 1 + usize::from(!conflict));
        assert_eq!(
            changes
                .iter()
                .any(|entry| entry.entity_id.as_deref() == Some(CHILD)
                    && entry.change == ChangeKind::EntityAdded),
            !conflict
        );
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Blob {
    data: String,
}
#[test]
fn resource_value_and_aggregate_queue_byte_bounds_include_complete_atomic_payloads() {
    let mut b = builder();
    b.register_resource(
        "test.atomic_blob@1",
        Blob {
            data: "a".repeat(30_000),
        },
        |_| Ok(()),
    )
    .unwrap();
    b.enable_atomic_resource::<Blob>().unwrap();
    let mut engine = b.build(scene(), 19).unwrap();
    engine = engine
        .edited_candidate(|world| {
            let observed = world.observe_atomic_resource::<Blob>()?;
            let mut batch = AtomicCommandBatch::default();
            let before = serde_json::to_value(&batch).unwrap();
            assert!(
                batch
                    .compare_exchange_resource(
                        world,
                        &observed,
                        Blob {
                            data: "b"
                                .repeat(engine_core::atomic_commands::MAX_ATOMIC_RESOURCE_BYTES)
                        }
                    )
                    .is_err()
            );
            assert_eq!(serde_json::to_value(&batch).unwrap(), before);
            batch.compare_exchange_resource(
                world,
                &observed,
                Blob {
                    data: "a".repeat(30_000),
                },
            )?;
            let owner = world.entity_lifetime(OWNER).unwrap();
            let mut accepted = 0;
            loop {
                let before = world.resource_json(DEFERRED_COMMANDS).unwrap();
                if world.defer_atomic_batch(&owner, batch.clone()).is_err() {
                    assert_eq!(world.resource_json(DEFERRED_COMMANDS).unwrap(), before);
                    assert!(accepted > 0 && accepted < MAX_DEFERRED_COMMANDS);
                    assert!(
                        serde_json::to_vec(&before["pending"]).unwrap().len()
                            <= engine_core::deferred_commands::MAX_DEFERRED_BYTES
                    );
                    break;
                }
                accepted += 1;
            }
            let ticket = world.defer_atomic_batch(&owner, AtomicCommandBatch::default())?;
            assert_eq!(serde_json::to_value(ticket).unwrap(), json!(accepted + 1));
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    assert_eq!(
        engine
            .restored_candidate(saved.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
}
