use engine_core::deferred_commands::{
    DeferredCancellation, DeferredCommandsPlugin, DeferredOutcome,
};
use engine_core::messages::Message;
use engine_core::scopes::{OWNERSHIP_SCOPES, OwnershipScopesPlugin};
use engine_core::time::{
    PausePolicy, TIME_DOMAINS, TimeDomain, TimePlugin, TimerCancellation, TimerOutcome,
};
use engine_core::{EngineBuilder, EntityBatch, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const OWNER: &str = "ad500000-0000-4000-8000-000000000001";
const SCOPED_CHILD: &str = "ad500000-0000-4000-8000-000000000002";
const LOOSE_CHILD: &str = "ad500000-0000-4000-8000-000000000003";
#[derive(Clone, Serialize, Deserialize)]
struct Notice {
    value: u32,
}
impl Message for Notice {
    const NAME: &'static str = "test.scope_notice@1";
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Scope adapter".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "ad500000-0000-4000-8000-000000000000".into(),
        label: "Scope adapters".into(),
        entities: BTreeMap::from([(OWNER.into(), entity())]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "independent".into(),
            pause_policy: PausePolicy::Independent,
            scale: 1024,
        }],
    })
    .unwrap();
    b.register_message::<Notice>().unwrap();
    b
}
fn spawn(id: &str) -> EntityBatch {
    EntityBatch {
        spawn: BTreeMap::from([(id.into(), entity())]),
        ..Default::default()
    }
}
#[test]
fn scope_cancel_keeps_accumulated_firings_and_release_waits_for_observation() {
    let mut engine = builder().build(scene(), 3).unwrap();
    let mut handles = None;
    engine = engine
        .edited_candidate(|world| {
            let scope = world.create_scope(&world.entity_lifetime(OWNER).unwrap(), None)?;
            let timer = world.start_scoped_timer("independent", 1, Some(1), &scope)?;
            handles = Some((scope, timer));
            Ok(())
        })
        .unwrap();
    let (scope, timer) = handles.unwrap();
    engine.advance(2, Default::default()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            assert!(world.cancel_scope(&scope)?);
            let observation = world.timer(timer).unwrap();
            assert_eq!(observation.scope.as_ref(), Some(&scope));
            assert_eq!(observation.pending_firings, 2);
            assert_eq!(
                observation.outcome,
                TimerOutcome::Cancelled {
                    reason: TimerCancellation::Explicit
                }
            );
            assert!(world.release_scope(&scope).is_err());
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = builder()
        .restore_checkpoint(scene(), saved.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    restored = restored
        .edited_candidate(|world| {
            assert_eq!(
                world.take_timer_observation(timer).unwrap().pending_firings,
                2
            );
            assert!(world.release_scope(&scope)?);
            Ok(())
        })
        .unwrap();
    assert!(
        restored
            .world()
            .scope_observation(&scope)
            .unwrap()
            .is_none()
    );
}
#[test]
fn subscription_cancel_preserves_publication_for_an_unrelated_reader() {
    let mut engine = builder().build(scene(), 4).unwrap();
    let mut handles = None;
    engine = engine
        .edited_candidate(|world| {
            let scope = world.create_scope(&world.entity_lifetime(OWNER).unwrap(), None)?;
            let scoped = world.subscribe_scoped_messages::<Notice>(&scope)?;
            let loose = world.subscribe_messages::<Notice>(None)?;
            world.publish_message(Notice { value: 7 })?;
            assert!(world.cancel_scope(&scope)?);
            assert!(world.read_messages::<Notice>(scoped, 128).is_err());
            assert!(world.release_scope(&scope)?);
            handles = Some(loose);
            Ok(())
        })
        .unwrap();
    let loose = handles.unwrap();
    engine.step(Default::default()).unwrap();
    let messages = engine.world().read_messages::<Notice>(loose, 128).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].payload.value, 7);
    let saved = engine.checkpoint().unwrap();
    assert_eq!(
        builder()
            .restore_checkpoint(scene(), saved.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
}
#[test]
fn cancelled_deferred_receipts_outlive_released_scope_without_cancelling_unscoped_work() {
    let mut engine = builder().build(scene(), 5).unwrap();
    let mut handle = None;
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            let scoped = world.defer_scoped_entity_batch(&scope, spawn(SCOPED_CHILD))?;
            world.defer_entity_batch(&owner, spawn(LOOSE_CHILD))?;
            assert!(world.cancel_scope(&scope)?);
            assert_eq!(
                world.deferred_receipt(scoped).unwrap().outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::Explicit
                }
            );
            assert!(world.release_scope(&scope)?);
            handle = Some(scoped);
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = builder()
        .restore_checkpoint(scene(), saved.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    engine.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert!(!engine.world().contains(SCOPED_CHILD));
    assert!(engine.world().contains(LOOSE_CHILD));
    let receipt = engine.world().deferred_receipt(handle.unwrap()).unwrap();
    assert!(
        serde_json::to_value(receipt)
            .unwrap()
            .get("scope")
            .is_none()
    );
}
#[test]
fn rejected_scoped_admissions_consume_no_adapter_serial_and_unscoped_wire_stays_unchanged() {
    let mut engine = builder().build(scene(), 6).unwrap();
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            assert!(world.cancel_scope(&scope)?);
            let names = [
                TIME_DOMAINS,
                engine_core::deferred_commands::DEFERRED_COMMANDS,
                Notice::NAME,
                OWNERSHIP_SCOPES,
            ];
            let before: Vec<_> = names
                .iter()
                .map(|name| world.resource_json(name).unwrap())
                .collect();
            assert!(
                world
                    .start_scoped_timer("independent", 1, None, &scope)
                    .is_err()
            );
            assert!(world.subscribe_scoped_messages::<Notice>(&scope).is_err());
            assert!(
                world
                    .defer_scoped_entity_batch(&scope, spawn(SCOPED_CHILD))
                    .is_err()
            );
            assert_eq!(
                before,
                names
                    .iter()
                    .map(|name| world.resource_json(name).unwrap())
                    .collect::<Vec<_>>()
            );
            let timer = world.start_timer("independent", 1, None, Some(&owner))?;
            assert!(
                serde_json::to_value(world.timer(timer).unwrap())
                    .unwrap()
                    .get("scope")
                    .is_none()
            );
            world.subscribe_messages::<Notice>(Some(&owner))?;
            world.defer_entity_batch(&owner, spawn(LOOSE_CHILD))?;
            let channel = world.resource_json(Notice::NAME).unwrap();
            assert!(
                channel["subscriptions"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|s| s.get("scope").is_none())
            );
            let queue = world
                .resource_json(engine_core::deferred_commands::DEFERRED_COMMANDS)
                .unwrap();
            assert!(
                queue["pending"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|c| c.get("scope").is_none())
            );
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    assert_eq!(
        builder()
            .restore_checkpoint(scene(), saved.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
}

#[test]
fn same_flush_owner_destruction_cancels_later_scoped_work_before_other_boundaries() {
    use engine_core::scopes::{ScopeCancellation, ScopeStatus};
    use std::collections::BTreeSet;
    const OTHER_OWNER: &str = "ad500000-0000-4000-8000-000000000004";
    let mut source = scene();
    source.entities.insert(OTHER_OWNER.into(), entity());
    let mut engine = builder().build(source.clone(), 7).unwrap();
    let mut handles = None;
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let other = world.entity_lifetime(OTHER_OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            let sibling = world.create_scope(&other, None)?;
            let timer = world.start_scoped_timer("independent", 1, None, &scope)?;
            let sibling_timer = world.start_scoped_timer("independent", 1, None, &sibling)?;
            let reader = world.subscribe_scoped_messages::<Notice>(&scope)?;
            let sibling_reader = world.subscribe_scoped_messages::<Notice>(&sibling)?;
            world.publish_message(Notice { value: 17 })?;
            let destruction = world.defer_entity_batch(
                &other,
                EntityBatch {
                    despawn: BTreeSet::from([OWNER.into()]),
                    ..Default::default()
                },
            )?;
            let cancelled = world.defer_scoped_entity_batch(&scope, spawn(SCOPED_CHILD))?;
            let unaffected = world.defer_scoped_entity_batch(&sibling, spawn(LOOSE_CHILD))?;
            handles = Some((
                scope,
                sibling,
                timer,
                sibling_timer,
                reader,
                sibling_reader,
                destruction,
                cancelled,
                unaffected,
            ));
            Ok(())
        })
        .unwrap();
    let (
        scope,
        sibling,
        timer,
        sibling_timer,
        reader,
        sibling_reader,
        destruction,
        cancelled,
        unaffected,
    ) = handles.unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = builder().restore_checkpoint(source, saved).unwrap();
    engine.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let world = engine.world();
    assert!(!world.contains(OWNER));
    assert!(!world.contains(SCOPED_CHILD));
    assert!(world.contains(LOOSE_CHILD));
    assert_eq!(
        world.deferred_receipt(destruction).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert_eq!(
        world.deferred_receipt(cancelled).unwrap().outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::OwnerExpired
        }
    );
    assert_eq!(
        world.deferred_receipt(unaffected).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert_eq!(
        world.timer(timer).unwrap().outcome,
        TimerOutcome::Cancelled {
            reason: TimerCancellation::OwnerExpired
        }
    );
    assert_eq!(world.timer(timer).unwrap().pending_firings, 0);
    assert_eq!(
        world.timer(sibling_timer).unwrap().outcome,
        TimerOutcome::Completed
    );
    assert_eq!(world.timer(sibling_timer).unwrap().pending_firings, 1);
    assert!(world.read_messages::<Notice>(reader, 128).is_err());
    let deliveries = world.read_messages::<Notice>(sibling_reader, 128).unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].payload.value, 17);
    assert_eq!(
        world.scope_observation(&scope).unwrap().unwrap().status,
        ScopeStatus::Cancelled {
            reason: ScopeCancellation::OwnerExpired
        }
    );
    assert_eq!(
        world.scope_observation(&sibling).unwrap().unwrap().status,
        ScopeStatus::Active
    );
}

#[derive(Clone, Serialize, Deserialize)]
struct Blob {
    text: String,
}
impl Message for Blob {
    const NAME: &'static str = "test.scope_blob@1";
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}
#[test]
fn scoped_subscription_preflights_its_complete_byte_envelope_before_consuming_a_serial() {
    const CHANNEL_BYTES: usize = 512 * 1024;
    let mut factory = builder();
    factory.register_message::<Blob>().unwrap();
    let mut engine = factory.build(scene(), 8).unwrap();
    engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            world.subscribe_messages::<Blob>(None)?;
            world.publish_message_batch(&vec![
                Blob {
                    text: "x".repeat(4080)
                };
                126
            ])?;
            let base = world.resource_json(Blob::NAME).unwrap();
            let wire_size = |wire: &serde_json::Value| serde_json::to_vec(wire).unwrap().len();
            // Both the final message and later cursor remain three-digit serials.
            // Measure the ordinary owned-reader overhead independently of scope.
            let mut owned_probe = base.clone();
            owned_probe["subscription_serial"] = json!(2);
            owned_probe["subscriptions"]["2"] = json!({"owner":owner,"cursor":126,"paused":false});
            let owned_bytes = wire_size(&owned_probe) - wire_size(&base);
            let scope_bytes = serde_json::to_vec(&scope).unwrap().len() + ",\"scope\":".len();
            let remaining = owned_bytes + scope_bytes / 2;
            let mut empty_message_probe = base.clone();
            empty_message_probe["serial"] = json!(127);
            empty_message_probe["messages"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "sequence":127,"payload":{"text":""},"boundary":1,
                }));
            let filler = CHANNEL_BYTES - remaining - wire_size(&empty_message_probe);
            assert!(filler <= 4080);
            world.publish_message(Blob {
                text: "x".repeat(filler),
            })?;
            let before = world.resource_json(Blob::NAME).unwrap();
            assert_eq!(wire_size(&before), CHANNEL_BYTES - remaining);
            assert!(world.subscribe_scoped_messages::<Blob>(&scope).is_err());
            assert_eq!(world.resource_json(Blob::NAME).unwrap(), before);
            // The same owner without scope metadata still fits and gets serial2,
            // proving rejection neither consumes a serial nor comes from its owner.
            let accepted = world.subscribe_messages::<Blob>(Some(&owner))?;
            assert_eq!(serde_json::to_value(accepted).unwrap(), json!(2));
            assert!(wire_size(&world.resource_json(Blob::NAME).unwrap()) <= CHANNEL_BYTES);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        engine.world().resource_json(Blob::NAME).unwrap()["subscription_serial"],
        json!(2)
    );
}
