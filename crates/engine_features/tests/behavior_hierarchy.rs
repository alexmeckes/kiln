#[allow(dead_code)]
#[path = "../examples/support/behavior_hierarchy.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use fixture::*;
use serde_json::json;
#[test]
fn parents_retain_timers_through_siblings_and_transition_to_defaults() {
    let mut e = builder().build(scene(), 19).unwrap();
    assert_eq!(
        e.world().get::<BehaviorState>(OWNER).unwrap().state,
        "patrol"
    );
    e.step(input("chase")).unwrap();
    let s = e.world().get::<BehaviorState>(OWNER).unwrap();
    assert_eq!(s.state, "chase");
    assert_eq!(s.hierarchy[0].elapsed_ticks, 1);
    assert_eq!(s.elapsed_ticks, 0);
    e.step(input("patrol")).unwrap();
    assert_eq!(
        e.world().get::<BehaviorState>(OWNER).unwrap().hierarchy[0].elapsed_ticks,
        2
    );
    e.advance(3, InputState::default()).unwrap();
    assert_eq!(e.world().get::<BehaviorState>(OWNER).unwrap().state, "rest");
    e.step(input("restart")).unwrap();
    let s = e.world().get::<BehaviorState>(OWNER).unwrap();
    assert_eq!(s.state, "patrol");
    assert!(s.hierarchy.iter().all(|f| f.elapsed_ticks == 0));
}
#[test]
fn inherited_priority_pause_save_and_dormant_clocks() {
    let mut e = builder().build(scene(), 19).unwrap();
    e.step(input("chase")).unwrap();
    let cp = e.checkpoint().unwrap();
    let mut restored = e
        .restored_candidate(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    let i = InputState {
        actions: [("die".into(), 1.), ("patrol".into(), 1.)].into(),
        ..Default::default()
    };
    e.step(i.clone()).unwrap();
    restored.step(i).unwrap();
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let s = e.world().get::<BehaviorState>(OWNER).unwrap();
    assert_eq!(s.state, "dead");
    assert_eq!(s.last_transition_owner.as_deref(), Some("alive"));
    let e = builder().build(scene(), 19).unwrap();
    let mut e = e
        .edited_candidate(|w| pause_behavior(w, OWNER, true))
        .unwrap();
    e.advance(5, input("die")).unwrap();
    let mut e = e.dormant_candidate(50).unwrap();
    e.restore(e.checkpoint().unwrap()).unwrap();
    assert_eq!(
        e.world().get::<BehaviorState>(OWNER).unwrap().elapsed_ticks,
        0
    );
}
#[test]
fn cycles_missing_defaults_and_forged_paths_are_rejected() {
    for edit in [json!("chase"), json!("absent")] {
        let mut s = scene();
        s.entities
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut(BEHAVIOR)
            .unwrap()["states"][0]["parent"] = edit;
        assert!(builder().build(s, 19).is_err());
    }
    let mut e = builder().build(scene(), 19).unwrap();
    e.step(input("chase")).unwrap();
    let before = e.checkpoint().unwrap();
    let mut cp = before.clone();
    cp.scene
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(BEHAVIOR_STATE)
        .unwrap()["hierarchy"][0]["state"] = json!("dead");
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
    assert!(e.restore(cp).is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
}
#[test]
fn entry_exit_commands_follow_external_transition_domain() {
    let mut s = scene();
    let value = s
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(BEHAVIOR)
        .unwrap();
    for node in value["states"].as_array_mut().unwrap() {
        let name = node["name"].as_str().unwrap().to_string();
        for phase in ["enter", "exit"] {
            node[phase] = json!([{"capability":"signal.broadcast","arguments":{"name":{"kind":"literal","value":{"type":"text","value":format!("{phase}.{name}")}}}}]);
        }
    }
    let mut e = builder().build(s, 19).unwrap();
    e.step(input("chase")).unwrap();
    let names: Vec<_> = e
        .world()
        .resource::<BehaviorSignals>()
        .unwrap()
        .pending
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["enter.alive", "enter.patrol", "exit.patrol", "enter.chase"]
    );
    e.step(input("die")).unwrap();
    let names: Vec<_> = e
        .world()
        .resource::<BehaviorSignals>()
        .unwrap()
        .pending
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, vec!["exit.chase", "exit.alive", "enter.dead"]);
}
