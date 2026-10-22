use engine_core::{
    Component, ENTITY_LIFECYCLE, EngineBuilder, EntityBatch, InputState, SystemDescriptor,
    Transform,
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
const ROOT: &str = "ed000000-0000-4000-8000-000000000001";
const CHILD: &str = "ed000000-0000-4000-8000-000000000002";
const WATCH: &str = "ed000000-0000-4000-8000-000000000003";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Links {
    targets: BTreeMap<String, Option<String>>,
    history: String,
}
fn definition(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Lifecycle entity".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    let mut watcher = definition(None);
    watcher.components.insert(
        "test.links@1".into(),
        json!({"targets":{"a":CHILD},"history":CHILD}),
    );
    Scene {
        schema_version: 1,
        id: "ed000000-0000-4000-8000-000000000000".into(),
        label: "Lifecycle".into(),
        entities: BTreeMap::from([
            (ROOT.into(), definition(None)),
            (CHILD.into(), definition(Some(ROOT))),
            (WATCH.into(), watcher),
        ]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_component::<Links>(
        "test.links@1",
        json!({"entity_references":["/targets/*"]}),
        |_| Ok(()),
    )
    .unwrap();
    b
}
fn retain_builder(policy: serde_json::Value) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_component::<Links>(
        "test.links@1",
        json!({
            "entity_references":["/targets/*"],"retain_entity_references_on_delete":policy,
        }),
        |_| Ok(()),
    )
    .unwrap();
    b
}

#[test]
fn checked_deletion_can_retain_explicit_history_without_touching_bindings() {
    let source = retain_builder(json!(true)).build(scene(), 4).unwrap();
    let old_generation = source.world().entity_generation(CHILD).unwrap();
    let edited = source
        .edited_candidate(|world| {
            world.apply_entity_batch(EntityBatch {
                despawn: [ROOT.into()].into(),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    assert_eq!(edited.world().ids(), vec![WATCH]);
    let links = edited.world().get::<Links>(WATCH).unwrap();
    assert_eq!(links.targets["a"].as_deref(), Some(CHILD));
    assert_eq!(links.history, CHILD);
    let restored = retain_builder(json!(true))
        .restore_checkpoint(scene(), edited.checkpoint().unwrap())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), edited.checkpoint().unwrap());
    let replacement = restored
        .edited_candidate(|world| world.spawn(CHILD, definition(None)))
        .unwrap();
    assert!(replacement.world().entity_generation(CHILD).unwrap() > old_generation);
    assert_eq!(
        replacement.world().get::<Links>(WATCH).unwrap().targets["a"].as_deref(),
        Some(CHILD)
    );
}

#[test]
fn malformed_retention_policy_fails_closed_and_failed_deletion_is_atomic() {
    for policy in [
        json!(false),
        json!("true"),
        json!(1),
        json!(null),
        json!({"enabled":true}),
    ] {
        let source = retain_builder(policy).build(scene(), 4).unwrap();
        let before = source.checkpoint().unwrap();
        let error = source
            .edited_candidate(|world| {
                world.apply_entity_batch(EntityBatch {
                    despawn: [ROOT.into()].into(),
                    ..Default::default()
                })?;
                Ok(())
            })
            .err()
            .unwrap();
        assert!(error.contains("Surviving reference"), "{error}");
        assert_eq!(source.checkpoint().unwrap(), before);
    }
}

#[test]
fn retained_reference_policy_does_not_bypass_candidate_domain_validation() {
    let mut b = retain_builder(json!(true));
    b.model_registry_mut()
        .register_scene_validator("test.live_binding@1", |scene| {
            if !scene.entities.contains_key(CHILD) {
                vec![engine_model::Diagnostic::new(
                    "missing_live_binding",
                    "/entities",
                    "Domain still requires the live child",
                )]
            } else {
                vec![]
            }
        })
        .unwrap();
    let source = b.build(scene(), 4).unwrap();
    let before = source.checkpoint().unwrap();
    let error = source
        .edited_candidate(|world| {
            world.apply_entity_batch(EntityBatch {
                despawn: [ROOT.into()].into(),
                ..Default::default()
            })?;
            Ok(())
        })
        .err()
        .unwrap();
    assert!(error.contains("missing_live_binding"), "{error}");
    assert_eq!(source.checkpoint().unwrap(), before);
}

#[test]
fn retained_reference_targets_still_pin_new_deferred_work_incarnations() {
    use engine_core::deferred_commands::{
        DeferredCancellation, DeferredCommandsPlugin, DeferredOutcome,
    };
    const NEW: &str = "ed000000-0000-4000-8000-000000000004";
    let mut b = retain_builder(json!(true));
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    let mut run = b.build(scene(), 4).unwrap();
    let mut ticket = None;
    run = run
        .edited_candidate(|world| {
            let mut spawned = definition(None);
            spawned.components.insert(
                "test.links@1".into(),
                json!({"targets":{"live":CHILD},"history":"provenance"}),
            );
            ticket = Some(world.defer_entity_batch(
                &world.entity_lifetime(WATCH).unwrap(),
                EntityBatch {
                    spawn: [(NEW.into(), spawned)].into(),
                    ..Default::default()
                },
            )?);
            world.apply_entity_batch(EntityBatch {
                despawn: [CHILD.into()].into(),
                ..Default::default()
            })?;
            world.spawn(CHILD, definition(Some(ROOT)))
        })
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert!(!run.world().contains(NEW));
    assert_eq!(
        run.world()
            .deferred_receipt(ticket.unwrap())
            .unwrap()
            .outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::TargetExpired
        }
    );
}
#[test]
fn atomic_cleanup_rejects_dangling_edges_and_preserves_history() {
    let e = builder().build(scene(), 4).unwrap();
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| w
            .apply_entity_batch(EntityBatch {
                despawn: BTreeSet::from([ROOT.into()]),
                ..Default::default()
            })
            .map(|_| ()))
            .err()
            .unwrap()
            .contains("Surviving reference")
    );
    assert_eq!(e.checkpoint().unwrap(), before);
    let edited = e
        .edited_candidate(|w| {
            let mut watcher = w.scene()?.entities[WATCH].clone();
            watcher.components.get_mut("test.links@1").unwrap()["targets"]["a"] = json!(null);
            let removed = w.apply_entity_batch(EntityBatch {
                despawn: BTreeSet::from([ROOT.into(), CHILD.into()]),
                replace: BTreeMap::from([(WATCH.into(), watcher)]),
                ..Default::default()
            })?;
            assert_eq!(removed, vec![ROOT.to_string(), CHILD.to_string()]);
            Ok(())
        })
        .unwrap();
    assert_eq!(edited.world().ids(), vec![WATCH]);
    assert_eq!(edited.world().get::<Links>(WATCH).unwrap().history, CHILD);
    let restored = builder()
        .restore_checkpoint(scene(), edited.checkpoint().unwrap())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), edited.checkpoint().unwrap());
}
#[test]
fn generation_survives_restore_and_rejected_batches_do_not_consume_identity() {
    let mut b = builder();
    b.register_action("recycle", "Recycle", 0., 1.).unwrap();
    b.add_system(SystemDescriptor::new("test.recycle"), |w, c| {
        if c.input.action("recycle") > 0. {
            let old = w.scene()?.entities[CHILD].clone();
            let previous = w.entity_generation(CHILD).unwrap();
            w.despawn(CHILD)?;
            w.spawn(CHILD, old)?;
            assert!(w.entity_generation(CHILD).unwrap() > previous);
        }
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 4).unwrap();
    let input = InputState {
        actions: BTreeMap::from([("recycle".into(), 1.)]),
        ..Default::default()
    };
    e.step(input.clone()).unwrap();
    let cp = e.checkpoint().unwrap();
    e.restore(cp.clone()).unwrap();
    assert_eq!(e.world().entity_generation(CHILD), Some(1));
    e.step(input).unwrap();
    assert_eq!(e.world().entity_generation(CHILD), Some(2));
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| {
            let epoch = w.presentation_epoch();
            let r = w.apply_entity_batch(EntityBatch {
                spawn: BTreeMap::from([(WATCH.into(), definition(None))]),
                ..Default::default()
            });
            assert!(r.is_err());
            assert_eq!(epoch, w.presentation_epoch());
            Ok(())
        })
        .is_ok()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
    let mut invalid = cp.resources[ENTITY_LIFECYCLE].clone();
    invalid["generations"]["missing"] = json!(1);
    assert!(
        e.replace_resources(BTreeMap::from([(ENTITY_LIFECYCLE.into(), invalid)]))
            .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
}

#[test]
fn subtree_paths_keep_sorted_descendants_and_distinct_reference_policies() {
    let source = builder().build(scene(), 4).unwrap();
    let before = source.checkpoint().unwrap();
    // Low-level removal deliberately permits missing targets; the checked batch
    // rejects surviving live references. Sharing traversal must not merge policy.
    let direct = source
        .edited_candidate(|world| world.despawn(ROOT).map(|_| ()))
        .unwrap();
    assert_eq!(
        direct.world().get::<Links>(WATCH).unwrap().targets["a"].as_deref(),
        Some(CHILD)
    );
    let error = source
        .edited_candidate(|world| {
            world
                .apply_entity_batch(EntityBatch {
                    despawn: BTreeSet::from([ROOT.into()]),
                    ..Default::default()
                })
                .map(|_| ())
        })
        .err()
        .unwrap();
    assert!(error.contains("Surviving reference"));
    assert_eq!(source.checkpoint().unwrap(), before);
    let candidate = source
        .edited_candidate(|world| {
            world
                .get_mut::<Links>(WATCH)
                .unwrap()
                .targets
                .insert("a".into(), None);
            assert_eq!(
                world.despawn(ROOT)?,
                vec![ROOT.to_owned(), CHILD.to_owned()]
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(candidate.world().ids(), vec![WATCH]);
    assert_eq!(
        candidate.world().get::<Links>(WATCH).unwrap().history,
        CHILD
    );
    assert_eq!(
        source
            .restored_candidate(candidate.checkpoint().unwrap())
            .unwrap()
            .checkpoint()
            .unwrap(),
        candidate.checkpoint().unwrap()
    );
}

#[test]
fn reverse_uuid_deep_subtree_removes_every_descendant_without_orphans() {
    let ids: Vec<_> = (0..128)
        .map(|index| format!("ee000000-0000-4000-8000-{index:012}"))
        .collect();
    let mut authored = scene();
    authored.entities = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            (
                id.clone(),
                definition(ids.get(index + 1).map(String::as_str)),
            )
        })
        .collect();
    authored.entities.insert(WATCH.into(), definition(None));
    let source = builder().build(authored.clone(), 4).unwrap();
    let candidate = source
        .edited_candidate(|world| {
            assert_eq!(world.despawn(ids.last().unwrap())?, ids);
            Ok(())
        })
        .unwrap();
    assert_eq!(candidate.world().ids(), vec![WATCH]);
    assert_eq!(candidate.world().parent(WATCH), None);
    let mut orphaned = authored.clone();
    orphaned.entities.remove(ids.last().unwrap());
    assert!(builder().build(orphaned, 4).is_err());
    authored
        .entities
        .get_mut(ids.last().unwrap())
        .unwrap()
        .parent = Some(ids[0].clone());
    assert!(builder().build(authored, 4).is_err());
}

#[test]
fn canonical_replacement_noop_preserves_presentation_versions() {
    #[derive(Component, Clone, Serialize, Deserialize)]
    #[serde(default)]
    struct Defaults {
        value: f32,
    }
    impl Default for Defaults {
        fn default() -> Self {
            Self { value: 1. }
        }
    }
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Defaults>(
            "test.defaults@1",
            json!({"fields":{"value":{"type":"number","default":1}}}),
            |_| Ok(()),
        )
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("canonical_noop"), |world, _| {
            let epoch = world.presentation_epoch();
            let version = world.presentation_entity_version(ROOT);
            let before = world.scene()?;
            let mut replacement = before.entities[ROOT].clone();
            replacement
                .components
                .insert("test.defaults@1".into(), json!({}));
            replacement.components.insert(
                "engine.transform3d@1".into(),
                json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
            );
            world.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(ROOT.into(), replacement)]),
                ..Default::default()
            })?;
            assert_eq!(world.scene()?, before);
            assert_eq!(world.presentation_epoch(), epoch);
            assert_eq!(world.presentation_entity_version(ROOT), version);
            Ok(())
        })
        .unwrap();
    let mut root = definition(None);
    root.components
        .insert("test.defaults@1".into(), json!({"value":1.0}));
    let initial = Scene {
        schema_version: 1,
        id: "ed000000-0000-4000-8000-000000000099".into(),
        label: "Canonical no-op".into(),
        entities: BTreeMap::from([(ROOT.into(), root)]),
    };
    let mut engine = builder.build(initial, 1).unwrap();
    engine.step(InputState::default()).unwrap();
}
