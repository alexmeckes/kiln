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
use std::collections::BTreeMap;
const OWNER: &str = "ac900000-0000-4000-8000-000000000001";
const TARGET: &str = "ac900000-0000-4000-8000-000000000002";
const EFFECT: &str = "ac900000-0000-4000-8000-000000000003";
const OTHER: &str = "ac900000-0000-4000-8000-000000000004";
const CHILD: &str = "ac900000-0000-4000-8000-000000000005";
const DEPENDENCY: &str = "test.atomic_dependency@1";
const COUNTER: &str = "test.atomic_counter@1";
const FLAG: &str = "test.atomic_flag@1";
const APPLIED: &str = "test.atomic_applied@1";
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    value: f64,
}
#[derive(Clone, Serialize, Deserialize)]
struct Counter {
    value: u32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Flag {
    value: u32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct Applied {
    value: u32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct Nullable(Option<u32>);
#[derive(Component, Clone, Serialize, Deserialize)]
struct Link {
    target: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Notice {
    value: u32,
}
impl Message for Notice {
    const NAME: &'static str = "test.atomic_guard_notice@1";
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Guard owner".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    let mut target = entity();
    target
        .components
        .insert(FLAG.into(), json!(Flag { value: 1 }));
    let mut effect = entity();
    effect
        .components
        .insert(APPLIED.into(), json!(Applied { value: 0 }));
    Scene {
        schema_version: 1,
        id: "ac900000-0000-4000-8000-000000000000".into(),
        label: "Atomic read guards".into(),
        entities: BTreeMap::from([
            (OWNER.into(), entity()),
            (TARGET.into(), target),
            (EFFECT.into(), effect),
            (OTHER.into(), entity()),
        ]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.add_plugin(AtomicCommandsPlugin).unwrap();
    b.register_resource(DEPENDENCY, Dependency { value: 1.0 }, |_| Ok(()))
        .unwrap();
    b.enable_atomic_resource::<Dependency>().unwrap();
    b.register_resource(COUNTER, Counter { value: 0 }, |_| Ok(()))
        .unwrap();
    b.enable_atomic_resource::<Counter>().unwrap();
    b.register_component::<Flag>(FLAG, json!({}), |v| {
        if v.value <= 100 {
            Ok(())
        } else {
            Err("Flag limit".into())
        }
    })
    .unwrap();
    b.enable_atomic_component::<Flag>().unwrap();
    b.register_component::<Applied>(APPLIED, json!({}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<Applied>().unwrap();
    b.register_component::<Nullable>("test.atomic_guard_nullable@1", json!({}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<Nullable>().unwrap();
    b.register_component::<Link>(
        "test.atomic_guard_link@1",
        json!({"entity_references":["/target"]}),
        |_| Ok(()),
    )
    .unwrap();
    b.enable_atomic_component::<Link>().unwrap();
    b.register_message::<Notice>().unwrap();
    b.enable_atomic_message::<Notice>().unwrap();
    b.enable_player_controls("pause").unwrap();
    b
}
fn engine() -> (Engine, SubscriptionId) {
    let mut e = builder().build(scene(), 29).unwrap();
    let mut reader = None;
    e = e
        .edited_candidate(|w| {
            reader = Some(w.subscribe_messages::<Notice>(None)?);
            Ok(())
        })
        .unwrap();
    (e, reader.unwrap())
}
fn observed<T: Component>(
    w: &EngineWorld,
    id: &str,
) -> engine_core::atomic_commands::AtomicComponentObservation<T> {
    w.observe_atomic_component(&w.entity_lifetime(id).unwrap())
        .unwrap()
}
fn guarded(w: &EngineWorld) -> AtomicCommandBatch {
    let mut b = AtomicCommandBatch::default();
    b.guard_resource(w, &w.observe_atomic_resource::<Dependency>().unwrap())
        .unwrap();
    b.guard_component(w, &observed::<Flag>(w, TARGET)).unwrap();
    b
}
fn mixed(w: &EngineWorld) -> AtomicCommandBatch {
    let mut b = guarded(w);
    b.entities.spawn.insert(CHILD.into(), entity());
    b.compare_exchange_resource(
        w,
        &w.observe_atomic_resource::<Counter>().unwrap(),
        Counter { value: 1 },
    )
    .unwrap();
    b.replace_component(w, &observed::<Applied>(w, EFFECT), Applied { value: 1 })
        .unwrap();
    b.publish_message(w, Notice { value: 1 }).unwrap();
    b
}
fn queue(e: &mut Engine, b: AtomicCommandBatch) -> DeferredCommandId {
    let mut id = None;
    *e = e
        .edited_candidate(|w| {
            id = Some(w.defer_atomic_batch(&w.entity_lifetime(OWNER).unwrap(), b)?);
            Ok(())
        })
        .unwrap();
    id.unwrap()
}
fn step(e: &mut Engine) {
    e.step(InputState::default()).unwrap();
}
fn unchanged(e: &Engine, reader: SubscriptionId) {
    assert!(!e.world().contains(CHILD));
    assert_eq!(e.world().resource::<Counter>().unwrap().value, 0);
    assert_eq!(e.world().get::<Applied>(EFFECT).unwrap().value, 0);
    assert!(
        e.world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn unchanged_read_dependencies_allow_mixed_effects_and_preserve_unrelated_edits() {
    let (mut e, reader) = engine();
    let b = mixed(e.world());
    let id = queue(&mut e, b);
    e = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 4.;
            let mut target = w.scene()?.entities[TARGET].clone();
            target.label = "Unrelated edit".into();
            target.parent = Some(OTHER.into());
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(TARGET.into(), target)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    let cp = e.checkpoint().unwrap();
    let mut restored = builder().restore_checkpoint(scene(), cp).unwrap();
    for _ in 0..3 {
        step(&mut e);
        step(&mut restored);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(e.world().contains(CHILD));
    assert_eq!(e.world().resource::<Counter>().unwrap().value, 1);
    assert_eq!(e.world().get::<Applied>(EFFECT).unwrap().value, 1);
    assert_eq!(
        e.world()
            .read_messages::<Notice>(reader, 128)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(e.world().get::<Flag>(TARGET).unwrap().value, 1);
    assert_eq!(e.world().label(TARGET), Some("Unrelated edit"));
    assert_eq!(e.world().parent(TARGET), Some(OTHER));
    assert_eq!(
        e.world().get::<Transform>(TARGET).unwrap().translation[0],
        4.
    );
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn stale_read_dependency_rejects_admission_without_a_ticket_or_any_effect() {
    for resource in [false, true] {
        let (mut e, reader) = engine();
        let b = mixed(e.world());
        e = e
            .edited_candidate(|w| {
                if resource {
                    w.resource_mut::<Dependency>().unwrap().value = 1.25;
                } else {
                    w.get_mut::<Flag>(TARGET).unwrap().value = 2;
                }
                let before = w.resource_json(DEFERRED_COMMANDS)?;
                assert!(
                    w.defer_atomic_batch(&w.entity_lifetime(OWNER).unwrap(), b)
                        .is_err()
                );
                assert_eq!(w.resource_json(DEFERRED_COMMANDS)?, before);
                let id = w.defer_atomic_batch(
                    &w.entity_lifetime(OWNER).unwrap(),
                    AtomicCommandBatch::default(),
                )?;
                assert_eq!(serde_json::to_value(id).unwrap(), json!(1));
                Ok(())
            })
            .unwrap();
        unchanged(&e, reader);
    }
}
#[test]
fn stale_saved_guards_reject_the_whole_batch_and_do_not_block_later_tickets() {
    for resource in [false, true] {
        let (mut e, reader) = engine();
        let b = mixed(e.world());
        let id = queue(&mut e, b);
        e = e
            .edited_candidate(|w| {
                if resource {
                    w.resource_mut::<Dependency>().unwrap().value = 1.25;
                } else {
                    w.get_mut::<Flag>(TARGET).unwrap().value = 2;
                }
                let mut later = AtomicCommandBatch::default();
                later.insert_component(w, &observed::<Applied>(w, OTHER), Applied { value: 9 })?;
                w.defer_atomic_batch(&w.entity_lifetime(OWNER).unwrap(), later)?;
                Ok(())
            })
            .unwrap();
        let cp = e.checkpoint().unwrap();
        e = builder().restore_checkpoint(scene(), cp.clone()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), cp);
        step(&mut e);
        unchanged(&e, reader);
        assert!(matches!(
            e.world().deferred_receipt(id).unwrap().outcome,
            DeferredOutcome::Rejected { .. }
        ));
        assert_eq!(e.world().get::<Applied>(OTHER).unwrap().value, 9);
    }
}
#[test]
fn guard_only_success_does_not_publish_domain_data_or_domain_journal_changes() {
    use engine_core::change_tracking::{ChangeKind, ChangeTrackingPlugin};
    let mut b = builder();
    b.add_plugin(ChangeTrackingPlugin::with_capacity(128))
        .unwrap();
    let mut e = b.build(scene(), 29).unwrap();
    let b = guarded(e.world());
    let id = queue(&mut e, b);
    let before = e.world().scene().unwrap();
    let dependency = e.world().resource_json(DEPENDENCY).unwrap();
    let counter = e.world().resource_json(COUNTER).unwrap();
    let revision = e.world().change_revision().unwrap();
    step(&mut e);
    assert_eq!(e.world().scene().unwrap(), before);
    assert_eq!(e.world().resource_json(DEPENDENCY).unwrap(), dependency);
    assert_eq!(e.world().resource_json(COUNTER).unwrap(), counter);
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Applied
    );
    let records = e.world().changes_since(revision).unwrap().records;
    assert!(records.iter().all(|r| r.entity_id.is_none()));
    assert!(!records.iter().any(|r|matches!(&r.change,ChangeKind::ResourceChanged{resource} if resource==DEPENDENCY||resource==COUNTER)));
}
#[test]
fn read_guards_distinguish_absence_from_present_null() {
    for changed in [false, true] {
        let (mut e, _) = engine();
        e = e
            .edited_candidate(|w| {
                w.insert(TARGET, Nullable(None))?;
                Ok(())
            })
            .unwrap();
        let mut b = AtomicCommandBatch::default();
        b.guard_component(e.world(), &observed::<Nullable>(e.world(), TARGET))
            .unwrap();
        b.guard_component(e.world(), &observed::<Nullable>(e.world(), OTHER))
            .unwrap();
        let id = queue(&mut e, b);
        if changed {
            e = e
                .edited_candidate(|w| {
                    w.insert(OTHER, Nullable(None))?;
                    Ok(())
                })
                .unwrap();
        }
        step(&mut e);
        if changed {
            assert!(matches!(
                e.world().deferred_receipt(id).unwrap().outcome,
                DeferredOutcome::Rejected { .. }
            ));
        } else {
            assert_eq!(
                e.world().deferred_receipt(id).unwrap().outcome,
                DeferredOutcome::Applied
            );
        }
        assert!(e.world().get::<Nullable>(TARGET).unwrap().0.is_none());
    }
}
#[test]
fn component_guard_checks_prebatch_state_for_whole_entity_replace_and_despawn() {
    for remove in [false, true] {
        let (mut e, _) = engine();
        let mut b = guarded(e.world());
        if remove {
            b.entities.despawn.insert(TARGET.into());
        } else {
            let mut replacement = e.world().scene().unwrap().entities[TARGET].clone();
            replacement.label = "Guarded replacement".into();
            replacement
                .components
                .insert(FLAG.into(), json!(Flag { value: 8 }));
            b.entities.replace.insert(TARGET.into(), replacement);
        }
        let id = queue(&mut e, b);
        step(&mut e);
        assert_eq!(
            e.world().deferred_receipt(id).unwrap().outcome,
            DeferredOutcome::Applied
        );
        if remove {
            assert!(!e.world().contains(TARGET));
        } else {
            assert_eq!(e.world().get::<Flag>(TARGET).unwrap().value, 8);
            assert_eq!(e.world().label(TARGET), Some("Guarded replacement"));
        }
    }
}
#[test]
fn historical_guarded_reference_pins_only_its_component_owner() {
    let (mut e, _) = engine();
    e = e
        .edited_candidate(|w| {
            w.insert(
                TARGET,
                Link {
                    target: Some(OTHER.into()),
                },
            )?;
            Ok(())
        })
        .unwrap();
    let mut b = AtomicCommandBatch::default();
    b.guard_component(e.world(), &observed::<Link>(e.world(), TARGET))
        .unwrap();
    let id = queue(&mut e, b);
    assert!(
        e.world().resource_json(DEFERRED_COMMANDS).unwrap()["pending"]["1"]["guards"]
            .get(OTHER)
            .is_none()
    );
    e = e
        .edited_candidate(|w| {
            w.despawn(OTHER)?;
            w.spawn(OTHER, entity())?;
            Ok(())
        })
        .unwrap();
    e = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    step(&mut e);
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert_eq!(
        e.world().get::<Link>(TARGET).unwrap().target.as_deref(),
        Some(OTHER)
    );
}
#[test]
fn read_dependency_target_and_owner_recycle_cancel_without_publishing() {
    for owner in [false, true] {
        let (mut e, reader) = engine();
        let b = mixed(e.world());
        let id = queue(&mut e, b);
        let recycled = if owner { OWNER } else { TARGET };
        e = e
            .edited_candidate(|w| {
                w.despawn(recycled)?;
                w.spawn(recycled, scene().entities[recycled].clone())?;
                Ok(())
            })
            .unwrap();
        e = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
        step(&mut e);
        unchanged(&e, reader);
        assert_eq!(
            e.world().deferred_receipt(id).unwrap().outcome,
            DeferredOutcome::Cancelled {
                reason: if owner {
                    DeferredCancellation::OwnerExpired
                } else {
                    DeferredCancellation::TargetExpired
                }
            }
        );
    }
}
#[test]
fn pause_freezes_guarded_work_and_scope_cancellation_settles_it_without_effects() {
    for cancel in [false, true] {
        let (mut e, reader) = engine();
        let mut id = None;
        e = e
            .edited_candidate(|w| {
                let scope = w.create_scope(&w.entity_lifetime(OWNER).unwrap(), None)?;
                id = Some(w.defer_scoped_atomic_batch(&scope, mixed(w))?);
                if cancel {
                    w.cancel_scope(&scope)?;
                }
                Ok(())
            })
            .unwrap();
        e.set_player_paused(true).unwrap();
        let saved = e.checkpoint().unwrap();
        e = e.restored_candidate(saved).unwrap();
        step(&mut e);
        unchanged(&e, reader);
        e.set_player_paused(false).unwrap();
        step(&mut e);
        if cancel {
            unchanged(&e, reader);
            assert_eq!(
                e.world().deferred_receipt(id.unwrap()).unwrap().outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::Explicit
                }
            );
        } else {
            assert_eq!(
                e.world().deferred_receipt(id.unwrap()).unwrap().outcome,
                DeferredOutcome::Applied
            );
        }
    }
}
static TARGET_HOOKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[derive(Component, Clone, Serialize, Deserialize)]
#[component(on_insert = count_target_insert)]
struct Hooked;
fn count_target_insert(_: bevy_ecs::world::DeferredWorld, _: bevy_ecs::lifecycle::HookContext) {
    TARGET_HOOKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}
#[test]
fn guard_only_execution_does_not_rebuild_entities_or_invoke_unrelated_target_hooks() {
    let mut b = builder();
    b.register_component::<Hooked>("test.atomic_guard_hooked@1", json!({}), |_| Ok(()))
        .unwrap();
    let mut s = scene();
    s.entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .insert("test.atomic_guard_hooked@1".into(), json!(Hooked));
    let mut e = b.build(s, 29).unwrap();
    let b = guarded(e.world());
    let id = queue(&mut e, b);
    let count = TARGET_HOOKS.load(std::sync::atomic::Ordering::SeqCst);
    step(&mut e);
    assert_eq!(
        TARGET_HOOKS.load(std::sync::atomic::Ordering::SeqCst),
        count
    );
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn duplicate_guards_and_guard_write_overlap_reject_in_both_construction_orders() {
    let (e, _) = engine();
    let w = e.world();
    let r = w.observe_atomic_resource::<Dependency>().unwrap();
    let c = observed::<Flag>(w, TARGET);
    for write_first in [false, true] {
        let mut b = AtomicCommandBatch::default();
        if write_first {
            b.compare_exchange_resource(w, &r, Dependency { value: 2.0 })
                .unwrap();
        } else {
            b.guard_resource(w, &r).unwrap();
        }
        let before = serde_json::to_value(&b).unwrap();
        assert!(b.guard_resource(w, &r).is_err());
        assert_eq!(serde_json::to_value(&b).unwrap(), before);
        assert!(
            b.compare_exchange_resource(w, &r, Dependency { value: 2.0 })
                .is_err()
        );
        assert_eq!(serde_json::to_value(&b).unwrap(), before);
        let mut b = AtomicCommandBatch::default();
        if write_first {
            b.replace_component(w, &c, Flag { value: 2 }).unwrap();
        } else {
            b.guard_component(w, &c).unwrap();
        }
        let before = serde_json::to_value(&b).unwrap();
        assert!(b.guard_component(w, &c).is_err());
        assert_eq!(serde_json::to_value(&b).unwrap(), before);
        assert!(b.replace_component(w, &c, Flag { value: 2 }).is_err());
        assert_eq!(serde_json::to_value(&b).unwrap(), before);
    }
}
#[test]
fn component_guard_and_write_capacity_is_shared_and_rejection_is_atomic() {
    let (mut e, _) = engine();
    e = e
        .edited_candidate(|w| {
            let mut b = AtomicCommandBatch::default();
            for index in 0..129 {
                let id = format!("ac900000-0000-4000-8001-{index:012}");
                w.spawn(&id, entity())?;
                let expected = observed::<Flag>(w, &id);
                let before = serde_json::to_value(&b).unwrap();
                if index < 128 {
                    if index % 2 == 0 {
                        b.guard_component(w, &expected)?;
                    } else {
                        b.insert_component(w, &expected, Flag { value: 2 })?;
                    }
                } else {
                    assert!(b.guard_component(w, &expected).is_err());
                    assert_eq!(serde_json::to_value(&b).unwrap(), before);
                    assert!(b.insert_component(w, &expected, Flag { value: 2 }).is_err());
                    assert_eq!(serde_json::to_value(&b).unwrap(), before);
                }
            }
            w.defer_atomic_batch(&w.entity_lifetime(OWNER).unwrap(), b)?;
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    e = e.restored_candidate(saved).unwrap();
    step(&mut e);
    assert_eq!(e.world().query::<Flag>().len(), 65);
}
fn rehash(cp: &mut engine_core::Checkpoint) {
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
}
#[test]
fn malformed_saved_read_guards_are_rejected_without_refreshing_or_publication() {
    let (mut e, _) = engine();
    let b = guarded(e.world());
    queue(&mut e, b);
    let saved = e.checkpoint().unwrap();
    for (path, value) in [
        (
            "/pending/1/atomic/resource_guards/0/resource",
            json!(DEFERRED_COMMANDS),
        ),
        (
            "/pending/1/atomic/resource_guards/0/expected/value",
            json!("not-a-number"),
        ),
        (
            "/pending/1/atomic/component_guards/0/component",
            json!("test.not_enabled@1"),
        ),
        (
            "/pending/1/atomic/component_guards/0/expected/value/value",
            json!(101),
        ),
        (
            "/pending/1/atomic/component_guards/0/expected",
            json!({"presence":"absent","value":null}),
        ),
        (
            "/pending/1/atomic/component_guards/0/target/generation",
            json!(1),
        ),
        (
            "/pending/1/atomic/component_guards/0/target/entity_id",
            json!("invalid"),
        ),
    ] {
        let mut bad = saved.clone();
        *bad.resources
            .get_mut(DEFERRED_COMMANDS)
            .unwrap()
            .pointer_mut(path)
            .unwrap() = value;
        rehash(&mut bad);
        assert!(e.restored_candidate(bad).is_err(), "accepted {path}");
        assert_eq!(e.checkpoint().unwrap(), saved);
    }
    let mut missing = saved.clone();
    missing.resources.get_mut(DEFERRED_COMMANDS).unwrap()["pending"]["1"]["guards"]
        .as_object_mut()
        .unwrap()
        .remove(TARGET);
    rehash(&mut missing);
    assert!(e.restored_candidate(missing).is_err());
    for lane in ["component_guards", "resource_guards"] {
        let mut bad = saved.clone();
        let items = bad.resources.get_mut(DEFERRED_COMMANDS).unwrap()["pending"]["1"]["atomic"]
            [lane]
            .as_array_mut()
            .unwrap();
        items.push(items[0].clone());
        rehash(&mut bad);
        assert!(e.restored_candidate(bad).is_err());
        assert_eq!(e.checkpoint().unwrap(), saved);
    }
}
const HANDLES: &str = "test.atomic_guard_handles@1";
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    resource: engine_core::atomic_commands::AtomicResourceObservation<Dependency>,
    component: engine_core::atomic_commands::AtomicComponentObservation<Flag>,
    batch: AtomicCommandBatch,
    owner: engine_core::deferred_commands::EntityLifetime,
    scope: engine_core::scopes::ScopeId,
}
fn checked_builder() -> EngineBuilder {
    let mut b = builder();
    b.register_resource(HANDLES, None::<Handles>, |_| Ok(()))
        .unwrap();
    b
}
fn install_handles(e: &mut Engine) {
    *e = e
        .edited_candidate(|w| {
            let owner = w.entity_lifetime(OWNER).unwrap();
            let scope = w.create_scope(&owner, None)?;
            let h = Handles {
                resource: w.observe_atomic_resource::<Dependency>()?,
                component: observed::<Flag>(w, TARGET),
                batch: guarded(w),
                owner,
                scope,
            };
            *w.resource_mut::<Option<Handles>>().unwrap() = Some(h);
            Ok(())
        })
        .unwrap();
}
#[test]
fn checked_read_only_dependencies_allow_separate_write_effects_without_dependency_writes() {
    use engine_core::system_access::{COMMANDS, ENTITIES};
    let mut b = builder();
    b.add_checked_system(
        engine_core::SystemDescriptor::new("atomic.read_dependencies")
            .reads(DEPENDENCY)
            .reads(FLAG)
            .reads(ENTITIES)
            .writes(COUNTER)
            .writes(APPLIED)
            .writes(Notice::NAME)
            .writes(COMMANDS),
        |w, tick| {
            if tick.tick == 0 {
                let mut b = AtomicCommandBatch::default();
                w.guard_atomic_resource(&mut b, &w.observe_atomic_resource::<Dependency>()?)?;
                w.guard_atomic_component(
                    &mut b,
                    &w.observe_atomic_component::<Flag>(&w.entity_lifetime(TARGET)?.unwrap())?,
                )?;
                w.compare_exchange_atomic_resource(
                    &mut b,
                    &w.observe_atomic_resource::<Counter>()?,
                    Counter { value: 1 },
                )?;
                w.replace_atomic_component(
                    &mut b,
                    &w.observe_atomic_component::<Applied>(&w.entity_lifetime(EFFECT)?.unwrap())?,
                    Applied { value: 1 },
                )?;
                w.publish_atomic_message(&mut b, Notice { value: 1 })?;
                w.defer_atomic_batch(&w.entity_lifetime(OWNER)?.unwrap(), b)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 29).unwrap();
    e = e
        .edited_candidate(|w| {
            w.subscribe_messages::<Notice>(None)?;
            Ok(())
        })
        .unwrap();
    step(&mut e);
    step(&mut e);
    assert_eq!(e.world().resource::<Counter>().unwrap().value, 1);
    assert_eq!(e.world().get::<Applied>(EFFECT).unwrap().value, 1);
    assert_eq!(e.world().get::<Flag>(TARGET).unwrap().value, 1);
    assert_eq!(e.world().resource::<Dependency>().unwrap().value, 1.0);
}
#[test]
fn checked_ignored_read_guard_errors_and_prebuilt_batch_bypasses_latch() {
    use engine_core::SystemDescriptor;
    use engine_core::system_access::{COMMANDS, CheckedSystemFn, ENTITIES, SCOPES};
    let cases: Vec<(SystemDescriptor, CheckedSystemFn, &str)> = vec![
        (
            SystemDescriptor::new("atomic.no_resource_guard_read").reads(HANDLES),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut b = AtomicCommandBatch::default();
                let _ = w.guard_atomic_resource(&mut b, &h.resource);
                assert!(b.required_read_names().next().is_none());
                Ok(())
            },
            "undeclared read of test.atomic_dependency@1",
        ),
        (
            SystemDescriptor::new("atomic.no_component_guard_read")
                .reads(HANDLES)
                .reads(ENTITIES),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut b = AtomicCommandBatch::default();
                let _ = w.guard_atomic_component(&mut b, &h.component);
                assert!(b.required_read_names().next().is_none());
                Ok(())
            },
            "undeclared read of test.atomic_flag@1",
        ),
        (
            SystemDescriptor::new("atomic.no_component_guard_identity")
                .reads(HANDLES)
                .reads(FLAG),
            |w, _| {
                let h = w
                    .resource::<Option<Handles>>()?
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                let mut b = AtomicCommandBatch::default();
                let _ = w.guard_atomic_component(&mut b, &h.component);
                assert!(b.required_read_names().next().is_none());
                Ok(())
            },
            "undeclared read of $entities",
        ),
        (
            SystemDescriptor::new("atomic.prebuilt_no_resource_read")
                .reads(HANDLES)
                .reads(ENTITIES)
                .reads(FLAG)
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
            "undeclared read of test.atomic_dependency@1",
        ),
        (
            SystemDescriptor::new("atomic.prebuilt_no_component_read")
                .reads(HANDLES)
                .reads(ENTITIES)
                .reads(DEPENDENCY)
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
            "undeclared read of test.atomic_flag@1",
        ),
        (
            SystemDescriptor::new("atomic.scoped_prebuilt_no_component_read")
                .reads(HANDLES)
                .reads(ENTITIES)
                .reads(SCOPES)
                .reads(DEPENDENCY)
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
            "undeclared read of test.atomic_flag@1",
        ),
    ];
    for (descriptor, callback, expected) in cases {
        let mut b = checked_builder();
        b.add_checked_system(descriptor, callback).unwrap();
        let mut e = b.build(scene(), 29).unwrap();
        install_handles(&mut e);
        let before = e.world().resource_json(DEFERRED_COMMANDS).unwrap();
        let error = e.step(Default::default()).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(e.world().resource_json(DEFERRED_COMMANDS).unwrap(), before);
        assert_eq!(e.world().get::<Flag>(TARGET).unwrap().value, 1);
        assert!(e.checkpoint().is_err());
    }
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct FloatGuard {
    value: f32,
}
fn float_builder() -> EngineBuilder {
    let mut b = builder();
    b.register_component::<FloatGuard>("test.atomic_read_float@1", json!({}), |_| Ok(()))
        .unwrap();
    b.enable_atomic_component::<FloatGuard>().unwrap();
    b
}
fn browser_numbers(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Number(n) if n.is_f64() && n.as_f64().unwrap().fract() == 0.0 => {
            *value = json!(n.as_f64().unwrap() as i64);
        }
        serde_json::Value::Array(values) => values.iter_mut().for_each(browser_numbers),
        serde_json::Value::Object(values) => values.values_mut().for_each(browser_numbers),
        _ => {}
    }
}
#[test]
fn browser_numeric_equivalence_preserves_saved_component_and_resource_read_guards() {
    let mut e = float_builder().build(scene(), 29).unwrap();
    e = e
        .edited_candidate(|w| {
            w.insert(TARGET, FloatGuard { value: 1.0 })?;
            let mut b = AtomicCommandBatch::default();
            b.guard_resource(w, &w.observe_atomic_resource::<Dependency>()?)?;
            b.guard_component(w, &observed::<FloatGuard>(w, TARGET))?;
            b.compare_exchange_resource(
                w,
                &w.observe_atomic_resource::<Counter>()?,
                Counter { value: 1 },
            )?;
            w.defer_atomic_batch(&w.entity_lifetime(OWNER).unwrap(), b)?;
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    let mut wire = serde_json::to_value(&saved).unwrap();
    browser_numbers(&mut wire);
    let normalized: engine_core::Checkpoint = serde_json::from_value(wire).unwrap();
    assert_eq!(normalized.checksum, saved.checksum);
    assert_eq!(
        engine_core::canonical_hash(&normalized).unwrap(),
        engine_core::canonical_hash(&saved).unwrap()
    );
    let mut restored = float_builder()
        .restore_checkpoint(scene(), normalized)
        .unwrap();
    step(&mut e);
    step(&mut restored);
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(e.world().resource::<Counter>().unwrap().value, 1);
}
#[derive(Clone, Serialize, Deserialize)]
struct LargeGuard {
    data: String,
}
#[test]
fn read_guard_payloads_count_toward_shared_queue_bytes_without_consuming_rejected_ids() {
    let mut b = builder();
    b.register_resource(
        "test.atomic_large_guard@1",
        LargeGuard {
            data: "g".repeat(30_000),
        },
        |_| Ok(()),
    )
    .unwrap();
    b.enable_atomic_resource::<LargeGuard>().unwrap();
    let mut e = b.build(scene(), 29).unwrap();
    e = e
        .edited_candidate(|w| {
            let mut b = AtomicCommandBatch::default();
            b.guard_resource(w, &w.observe_atomic_resource::<LargeGuard>()?)?;
            let owner = w.entity_lifetime(OWNER).unwrap();
            let mut accepted = 0;
            loop {
                let before = w.resource_json(DEFERRED_COMMANDS)?;
                if w.defer_atomic_batch(&owner, b.clone()).is_err() {
                    assert_eq!(w.resource_json(DEFERRED_COMMANDS)?, before);
                    assert!(
                        accepted > 0
                            && accepted < engine_core::deferred_commands::MAX_DEFERRED_COMMANDS
                    );
                    assert!(
                        serde_json::to_vec(&before["pending"]).unwrap().len()
                            <= engine_core::deferred_commands::MAX_DEFERRED_BYTES
                    );
                    break;
                }
                accepted += 1;
            }
            let next = w.defer_atomic_batch(&owner, AtomicCommandBatch::default())?;
            assert_eq!(serde_json::to_value(next).unwrap(), json!(accepted + 1));
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    e = e.restored_candidate(saved).unwrap();
    step(&mut e);
    assert!(
        e.world()
            .deferred_receipts()
            .all(|r| r.outcome == DeferredOutcome::Applied)
    );
}
