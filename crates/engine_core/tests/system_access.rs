use engine_core::{
    EngineBuilder, InputState, SystemDescriptor, Transform, system_access::ENTITIES,
};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;

const ENTITY: &str = "10000000-0000-4000-8000-000000000001";
#[derive(Clone, Serialize, Deserialize)]
struct Count(u32);

fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_resource("test.count@1", Count(0), |_| Ok(()))
        .unwrap();
    b
}

fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"20000000-0000-4000-8000-000000000001","label":"Access fixture","entities":{
        ENTITY:{"label":"Point","parent":null,"components":{"engine.transform3d@1":{"translation":[0.,0.,0.],"rotation":[0.,0.,0.,1.],"scale":[1.,1.,1.]}}}
    }})).unwrap()
}

#[test]
fn declared_reads_writes_and_saved_continuation() {
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("move")
            .writes("engine.transform3d@1")
            .writes("test.count@1"),
        |w, _| {
            for id in w.query::<Transform>()? {
                w.get_mut::<Transform>(&id)?.unwrap().translation[0] += 1.;
            }
            w.resource_mut::<Count>()?.unwrap().0 += 1;
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 2).unwrap();
    e.advance(3, InputState::default()).unwrap();
    let cp = serde_json::from_value(json!(e.checkpoint().unwrap())).unwrap();
    let mut restored = e.restored_candidate(cp).unwrap();
    e.advance(3, InputState::default()).unwrap();
    restored.advance(3, InputState::default()).unwrap();
    assert_eq!(
        json!(e.checkpoint().unwrap()),
        json!(restored.checkpoint().unwrap())
    );
    assert_eq!(e.world().resource::<Count>().unwrap().0, 6);
    assert_eq!(
        e.world().get::<Transform>(ENTITY).unwrap().translation[0],
        6.
    );
    assert_eq!(
        e.catalog()["system_access"]["tick"]["systems"][0]["mode"],
        "checked"
    );
}

#[test]
fn ignored_undeclared_write_latches_fault_without_exposing_mutable_data() {
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("bad").reads("engine.transform3d@1"),
        |w, _| {
            assert!(w.get::<Transform>(ENTITY)?.is_some());
            let _ignored = w.get_mut::<Transform>(ENTITY);
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 2).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared write")
    );
    assert_eq!(
        e.world().get::<Transform>(ENTITY).unwrap().translation[0],
        0.
    );
    assert!(e.checkpoint().is_err());
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}

#[test]
fn undeclared_reads_are_denied_even_for_absent_entity() {
    let mut b = builder();
    b.add_checked_system(SystemDescriptor::new("bad"), |w, _| {
        let _ignored = w.get::<Transform>("missing");
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 2).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared read")
    );
}

#[test]
fn topology_reads_are_separate_and_transform_reads_include_ancestors() {
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("inspect")
            .reads(ENTITIES)
            .reads("engine.transform3d@1"),
        |w, _| {
            assert_eq!(w.ids()?, vec![ENTITY]);
            assert_eq!(w.parent(ENTITY)?, None);
            assert_eq!(w.entity_generation(ENTITY)?, Some(0));
            assert_eq!(w.world_transform(ENTITY)?.translation, [0.; 3]);
            Ok(())
        },
    )
    .unwrap();
    b.build(scene(), 2)
        .unwrap()
        .step(InputState::default())
        .unwrap();
}

#[test]
fn invalid_declarations_fail_before_startup() {
    for name in ["typo.component@1", "*"] {
        let mut b = builder();
        b.add_checked_startup_system(SystemDescriptor::new("bad").reads(name), |_, _| {
            panic!("must not run")
        })
        .unwrap();
        assert!(b.build(scene(), 2).is_err());
    }
    let mut b = builder();
    b.add_checked_system(SystemDescriptor::new("bad").writes(ENTITIES), |_, _| Ok(()))
        .unwrap();
    assert!(b.build(scene(), 2).is_err());
}

#[test]
fn startup_and_reconcile_use_same_enforcement() {
    let mut b = builder();
    b.add_checked_startup_system(SystemDescriptor::new("bad"), |w, _| {
        let _ = w.resource::<Count>();
        Ok(())
    })
    .unwrap();
    assert!(
        b.build(scene(), 2)
            .err()
            .unwrap()
            .contains("access violation")
    );
    let mut b = builder();
    b.add_checked_reconcile_system(SystemDescriptor::new("bad"), |w, _| {
        let _ = w.resource_mut::<Count>();
        Ok(())
    })
    .unwrap();
    let e = b.build(scene(), 2).unwrap();
    assert!(e.edited_candidate(|_| Ok(())).is_err());
    assert_eq!(e.world().resource::<Count>().unwrap().0, 0);
    assert!(e.checkpoint().is_ok());
}

#[test]
fn reports_read_write_conflicts_and_opaque_legacy_callbacks() {
    let mut b = builder();
    for name in ["read_a", "read_b"] {
        b.add_checked_system(SystemDescriptor::new(name).reads("test.count@1"), |_, _| {
            Ok(())
        })
        .unwrap();
    }
    b.add_checked_system(
        SystemDescriptor::new("write").writes("test.count@1"),
        |_, _| Ok(()),
    )
    .unwrap();
    b.add_system(SystemDescriptor::new("legacy"), |_, _| Ok(()))
        .unwrap();
    let plan = b.system_access_plan().unwrap();
    let conflicts = plan["tick"]["declared_conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 5);
    assert!(conflicts.iter().any(|c| c["targets"] == json!(["*"])));
    assert!(
        !conflicts
            .iter()
            .any(|c| c["first"] == "read_a" && c["second"] == "read_b")
    );
    assert_eq!(plan["execution"], "serial");
}

#[test]
fn checked_mode_participates_in_checkpoint_identity() {
    let mut checked = builder();
    checked
        .add_checked_system(SystemDescriptor::new("noop"), |_, _| Ok(()))
        .unwrap();
    let e = checked.build(scene(), 1).unwrap();
    let mut legacy = builder();
    legacy
        .add_system(SystemDescriptor::new("noop"), |_, _| Ok(()))
        .unwrap();
    let legacy = legacy.build(scene(), 1).unwrap();
    assert!(legacy.restored_candidate(e.checkpoint().unwrap()).is_err());
    assert!(legacy.catalog().get("system_access").is_none());
}
