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
