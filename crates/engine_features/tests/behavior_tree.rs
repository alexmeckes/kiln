#[allow(dead_code)]
#[path = "../examples/support/behavior_tree.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use fixture::*;
use serde_json::json;
#[test]
fn running_task_enters_once_and_completed_tree_requires_restart() {
    let mut e = builder().build(scene(tree()), 17).unwrap();
    e.step(input("go")).unwrap();
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["task"].status,
        BehaviorTreeStatus::Running
    );
    e.advance(4, InputState::default()).unwrap();
    assert_eq!(
        e.world()
            .resource::<BehaviorSignals>()
            .unwrap()
            .next_sequence,
        1
    );
    e.step(input("done")).unwrap();
    e.advance(10, InputState::default()).unwrap();
    let s = e.world().get::<BehaviorTreeState>(OWNER).unwrap();
    assert_eq!(s.memory["root"].status, BehaviorTreeStatus::Success);
    assert_eq!(s.memory["repeat"].cursor, 3);
    e.advance(5, InputState::default()).unwrap();
    assert_eq!(
        e.world()
            .resource::<BehaviorSignals>()
            .unwrap()
            .next_sequence,
        1
    );
    e.step(input("restart")).unwrap();
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["wait"].status,
        BehaviorTreeStatus::Running
    );
}
#[test]
fn cancellation_cleans_up_once_and_timeout_is_failure() {
    let mut e = builder().build(scene(tree()), 17).unwrap();
    e.step(input("go")).unwrap();
    e.step(input("cancel")).unwrap();
    e.step(input("cancel")).unwrap();
    assert!(e.world().get::<BehaviorTreeState>(OWNER).unwrap().cancelled);
    assert_eq!(
        e.world()
            .resource::<BehaviorSignals>()
            .unwrap()
            .next_sequence,
        2
    );
    assert_eq!(
        e.world().get::<BehaviorState>(FSM).unwrap().state,
        "cancelled"
    );
    let mut e = builder().build(scene(tree()), 17).unwrap();
    e.step(input("go")).unwrap();
    e.advance(21, InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["root"].status,
        BehaviorTreeStatus::Failure
    );
    assert_eq!(
        e.world()
            .resource::<BehaviorSignals>()
            .unwrap()
            .next_sequence,
        2
    );
}
#[test]
fn pause_inputs_save_and_dormant_continuation() {
    let mut e = builder().build(scene(tree()), 17).unwrap();
    e.step(input("go")).unwrap();
    e.step(input("pause")).unwrap();
    e.advance(5, InputState::default()).unwrap();
    let mut e = e.dormant_candidate(57).unwrap();
    let cp = e.checkpoint().unwrap();
    let mut restored = e
        .restored_candidate(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    for action in ["resume", "done", "", "", "", "", "", "", "", "", "", ""] {
        let i = if action.is_empty() {
            InputState::default()
        } else {
            input(action)
        };
        e.step(i.clone()).unwrap();
        restored.step(i).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}
#[test]
fn selector_inverter_and_one_shot_task_return_status() {
    let candidate = json!({"root":"select","nodes":{"select":{"kind":"selector","children":["false","invert"]},"false":{"kind":"condition","call":{"capability":"bool.true","arguments":{"value":{"kind":"literal","value":{"type":"bool","value":false}}}}},"invert":{"kind":"invert","child":"one"},"one":{"kind":"task","timeout_ticks":1}}});
    let mut e = builder().build(scene(candidate), 17).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["select"].status,
        BehaviorTreeStatus::Failure
    );
}
#[test]
fn malformed_tree_and_forged_source_or_cursor_reject() {
    let mut bad = tree();
    bad["nodes"]["root"]["children"] = json!(["root"]);
    assert!(builder().build(scene(bad), 17).is_err());
    let mut e = builder().build(scene(tree()), 17).unwrap();
    e.step(input("go")).unwrap();
    for cursor in [0, 20] {
        // Both an in-range cursor that contradicts the completed wait and an
        // out-of-range cursor must reject, even with a recomputed checksum.
        let mut cp = e.checkpoint().unwrap();
        cp.scene
            .entities
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut(BEHAVIOR_TREE_STATE)
            .unwrap()["memory"]["root"]["cursor"] = json!(cursor);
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
    }
}

#[test]
fn removing_last_tree_source_cannot_leave_an_orphan_state() {
    let e = builder().build(scene(tree()), 17).unwrap();
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| {
            w.remove_component::<BehaviorTree>(OWNER)?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
}
