#[path = "../examples/support/behavior_regions.rs"]
mod fixture;
use engine_features::*;
use fixture::*;
use serde_json::json;
#[test]
fn complete_independent_region_fixture() {
    assert_eq!(run().unwrap()["passed"], true);
}
#[test]
fn invalid_sources_are_rejected_without_callbacks() {
    for kind in [
        "duplicate",
        "capacity",
        "transition",
        "hierarchy",
        "exclusive",
        "binding",
        "signal",
        "input",
    ] {
        let mut s = scene();
        let components = &mut s.entities.get_mut(OWNER).unwrap().components;
        let graph = components.get_mut(BEHAVIOR_REGIONS).unwrap();
        match kind {
            "duplicate" => graph["regions"][1]["name"] = json!("movement"),
            "capacity" => {
                let v = graph["regions"][0].clone();
                graph["regions"] = json!([v.clone(), v.clone(), v.clone(), v.clone(), v]);
            }
            "transition" => {
                graph["regions"][0]["behavior"]["states"][0]["transitions"][0]["to"] =
                    json!("attacking")
            }
            "hierarchy" => {
                graph["regions"][0]["behavior"]["states"][0]["parent"] = json!("grounded")
            }
            "binding" => {
                graph["regions"][0]["behavior"]["bindings"] =
                    json!([{"name":"missing","entity_id":"b7000000-0000-4000-8000-000000000099"}])
            }
            "signal" => {
                graph["regions"][2]["behavior"]["states"][1]["enter"][1]["arguments"]["region"]["value"]
                    ["value"] = json!("missing")
            }
            "input" => {
                graph["regions"][0]["behavior"]["states"][0]["transitions"][0]["trigger"]["action"] =
                    json!("missing")
            }
            _ => {
                components.insert(
                    BEHAVIOR.into(),
                    json!({"initial":"idle","states":[{"name":"idle"}]}),
                );
            }
        }
        assert!(builder().build(s, 17).is_err(), "{kind}");
    }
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
fn corrupt_clocks_paths_sources_and_signal_lanes_reject() {
    let mut e = builder().build(scene(), 17).unwrap();
    e.step(input(&["jump", "attack", "stun"])).unwrap();
    let original = e.checkpoint().unwrap();
    for (path, value) in [
        ("/regions/0/name", json!("action")),
        ("/regions/0/state/elapsed_ticks", json!(999)),
        ("/regions/1/state/source_hash", json!("0".repeat(64))),
        ("/regions/1/state/state", json!("grounded")),
        ("/regions/1/state/entry_pending", json!(true)),
    ] {
        let mut cp = original.clone();
        *cp.scene
            .entities
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut(BEHAVIOR_REGIONS_STATE)
            .unwrap()
            .pointer_mut(path)
            .unwrap() = value;
        rehash(&mut cp);
        assert!(e.restored_candidate(cp).is_err(), "{path}");
        assert_eq!(e.checkpoint().unwrap(), original);
    }
    let mut cp = original.clone();
    cp.resources.get_mut(BEHAVIOR_SIGNALS).unwrap()["pending"][0]["target"] = json!(null);
    rehash(&mut cp);
    assert!(e.restored_candidate(cp).is_err());
}
#[test]
fn group_pause_input_barrier_and_parameters_are_independent() {
    let mut e = builder().build(scene(), 17).unwrap();
    e = e
        .edited_candidate(|w| pause_behavior_regions(w, OWNER, true))
        .unwrap();
    e.step(input(&["attack"])).unwrap();
    assert!(e.world().resource::<Trace>().unwrap().0.is_empty());
    e = e
        .edited_candidate(|w| {
            pause_behavior_regions(w, OWNER, false)?;
            set_behavior_region_parameter(w, OWNER, "action", "count", BehaviorValue::Integer(4))
        })
        .unwrap();
    e.step(input(&["attack"])).unwrap();
    assert_eq!(state(&e, "action").state, "idle");
    e.step(Default::default()).unwrap();
    e.step(input(&["attack"])).unwrap();
    assert_eq!(state(&e, "action").state, "attacking");
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| set_behavior_region_parameter(
            w,
            OWNER,
            "movement",
            "count",
            BehaviorValue::Integer(9)
        ))
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
}

#[test]
fn authored_controls_preserve_other_regions_and_same_region_updates() {
    let mut source = scene();
    let graph = &mut source
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(BEHAVIOR_REGIONS)
        .unwrap()["regions"];
    graph[0]["behavior"]["states"][0]["enter"]
        .as_array_mut()
        .unwrap()
        .push(json!({"capability":"behavior.region_pause","arguments":{
        "region":{"kind":"literal","value":{"type":"text","value":"action"}},
        "paused":{"kind":"literal","value":{"type":"bool","value":true}}}}));
    graph[1]["behavior"]["states"][0]["enter"]
        .as_array_mut()
        .unwrap()
        .push(
            json!({"capability":"behavior.region_set_integer","arguments":{
        "region":{"kind":"literal","value":{"type":"text","value":"action"}},
        "name":{"kind":"literal","value":{"type":"text","value":"count"}},
        "value":{"kind":"literal","value":{"type":"integer","value":7}}}}),
        );
    let mut e = builder().build(source, 17).unwrap();
    e.step(input(&["attack", "jump"])).unwrap();
    assert!(state(&e, "action").entry_pending);
    assert!(state(&e, "action").paused);
    assert_eq!(state(&e, "movement").state, "airborne");
    assert_eq!(state(&e, "status").elapsed_ticks, 1);
    e = e
        .edited_candidate(|w| pause_behavior_region(w, OWNER, "action", false))
        .unwrap();
    e.step(input(&["attack"])).unwrap();
    assert_eq!(state(&e, "action").state, "idle");
    assert_eq!(
        state(&e, "action").parameters["count"],
        BehaviorValue::Integer(7)
    );
    assert!(!state(&e, "action").entry_pending);
}

#[test]
fn region_signal_routing_is_next_tick_in_both_authored_orders() {
    for reverse in [false, true] {
        let mut source = scene();
        if reverse {
            source
                .entities
                .get_mut(OWNER)
                .unwrap()
                .components
                .get_mut(BEHAVIOR_REGIONS)
                .unwrap()["regions"]
                .as_array_mut()
                .unwrap()
                .reverse();
        }
        let mut e = builder().build(source, 17).unwrap();
        e.step(input(&["attack", "stun"])).unwrap();
        assert_eq!(state(&e, "action").state, "attacking");
        e.step(Default::default()).unwrap();
        assert_eq!(state(&e, "action").state, "interrupted");
        let before = e.checkpoint().unwrap();
        assert!(
            e.edited_candidate(|w| emit_behavior_region_signal(
                w, OWNER, OWNER, "missing", "event"
            )
            .map(|_| ()))
                .is_err()
        );
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}

#[test]
fn hierarchical_regions_restore_parent_clocks_and_reject_changed_order() {
    let mut source = scene();
    let g = &mut source
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(BEHAVIOR_REGIONS)
        .unwrap()["regions"][0]["behavior"];
    *g = json!({"initial":"alive","states":[{"name":"alive","initial":"grounded"},
        {"name":"grounded","parent":"alive","transitions":[{"to":"airborne","trigger":{"kind":"input","action":"jump"}}]},
        {"name":"airborne","parent":"alive"}]});
    let mut e = builder().build(source, 17).unwrap();
    e.step(input(&["jump"])).unwrap();
    e.step(Default::default()).unwrap();
    assert_eq!(state(&e, "movement").hierarchy[0].elapsed_ticks, 2);
    assert_eq!(state(&e, "movement").hierarchy[1].elapsed_ticks, 1);
    let dormant = e.dormant_candidate(e.tick() + 40).unwrap();
    assert_eq!(state(&dormant, "movement").hierarchy[0].elapsed_ticks, 2);
    assert_eq!(
        dormant
            .restored_candidate(dormant.checkpoint().unwrap())
            .unwrap()
            .checkpoint()
            .unwrap(),
        dormant.checkpoint().unwrap()
    );
    let mut bad = e.checkpoint().unwrap();
    bad.scene
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(BEHAVIOR_REGIONS_STATE)
        .unwrap()["regions"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    rehash(&mut bad);
    assert!(e.restored_candidate(bad).is_err());
}

#[test]
fn callback_errors_identify_the_region_and_quarantine() {
    let mut e = builder().build(scene(), 17).unwrap();
    e = e
        .edited_candidate(|w| {
            w.resource_mut::<Trace>().unwrap().0 = vec!["filled".into(); 128];
            Ok(())
        })
        .unwrap();
    let error = e.step(Default::default()).unwrap_err();
    assert!(error.contains("region movement"), "{error}");
    assert!(e.checkpoint().is_err());
}
