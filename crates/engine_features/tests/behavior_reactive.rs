#[allow(dead_code)]
#[path = "../examples/support/behavior_reactive.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use fixture::*;
use serde_json::json;
fn pending(e: &engine_core::Engine) -> Vec<String> {
    e.world()
        .resource::<BehaviorSignals>()
        .unwrap()
        .pending
        .iter()
        .map(|v| v.name.clone())
        .collect()
}
#[test]
fn preemption_cancels_before_start_and_retains_selected_task_clock() {
    let mut e = builder().build(scene(reactive()), 17).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(pending(&e), ["low_start"]);
    e.step(input("high")).unwrap();
    assert_eq!(pending(&e), ["low_cancel", "high_start"]);
    e.step(InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["high"].elapsed_ticks,
        2
    );
    assert!(pending(&e).is_empty());
    e.step(input("low")).unwrap();
    assert_eq!(pending(&e), ["high_cancel", "low_start"]);
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["low"].elapsed_ticks,
        1
    );
}
#[test]
fn loss_of_eligibility_cancels_then_finishes_without_fallback() {
    let mut source = reactive();
    source["parameters"]["high"]["value"] = json!(true);
    source["nodes"]["root"]["branches"]
        .as_array_mut()
        .unwrap()
        .pop();
    source["nodes"].as_object_mut().unwrap().remove("low");
    let mut e = builder().build(scene(source), 17).unwrap();
    e.step(InputState::default()).unwrap();
    e.step(input("low")).unwrap();
    assert_eq!(pending(&e), ["high_cancel"]);
    let s = e.world().get::<BehaviorTreeState>(OWNER).unwrap();
    assert_eq!(s.memory["root"].status, BehaviorTreeStatus::Failure);
    assert_eq!(s.memory["high"].status, BehaviorTreeStatus::Idle);
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn parallel_any_cancels_remaining_work_and_all_latches_success() {
    for policy in ["all", "any"] {
        let mut e = builder().build(scene(parallel(policy)), 17).unwrap();
        e.step(InputState::default()).unwrap();
        assert_eq!(pending(&e), ["a_start", "b_start"]);
        e.step(input("a")).unwrap();
        if policy == "any" {
            assert_eq!(pending(&e), ["b_cancel"]);
            assert_eq!(
                e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["root"].status,
                BehaviorTreeStatus::Success
            );
        } else {
            assert!(pending(&e).is_empty());
            e.step(input("b")).unwrap();
            assert_eq!(
                e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["root"].status,
                BehaviorTreeStatus::Success
            );
        }
        e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    }
}
#[test]
fn saved_pause_timeout_and_dormant_runs_match() {
    run().unwrap();
}
#[test]
fn forged_parallel_and_reactive_frontiers_reject_atomically() {
    for source in [reactive(), parallel("all")] {
        let mut e = builder().build(scene(source), 17).unwrap();
        e.step(InputState::default()).unwrap();
        let before = e.checkpoint().unwrap();
        let mut bad = before.clone();
        bad.scene
            .entities
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut(BEHAVIOR_TREE_STATE)
            .unwrap()["memory"]["root"]["status"] = json!("success");
        bad.checksum = engine_core::canonical_hash(&(
            bad.format,
            &bad.engine,
            &bad.catalog_hash,
            &bad.scene_revision,
            bad.tick,
            bad.seed,
            &bad.scene,
            &bad.resources,
            &bad.events,
        ))
        .unwrap();
        assert!(e.restore(bad).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn nested_parallel_preemption_cleans_all_tasks_in_authored_order() {
    let mut source = reactive();
    source["nodes"]["low"] = json!({"kind":"parallel","children":["z","a"],"success":"all"});
    source["nodes"]["z"] = task("z", "done");
    source["nodes"]["a"] = task("a", "done");
    let mut e = builder().build(scene(source), 17).unwrap();
    e.step(InputState::default()).unwrap();
    e.step(input("high")).unwrap();
    assert_eq!(pending(&e), ["z_cancel", "a_cancel", "high_start"]);
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn parallel_failure_interrupts_other_tasks_once() {
    let mut source = parallel("all");
    source["nodes"]["b"]["failure"] = condition("b");
    let mut e = builder().build(scene(source), 17).unwrap();
    e.step(InputState::default()).unwrap();
    // Failure takes precedence over success; a must release its work.
    e.step(input("b")).unwrap();
    assert_eq!(pending(&e), ["a_cancel"]);
    e.step(InputState::default()).unwrap();
    assert!(pending(&e).is_empty());
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["root"].status,
        BehaviorTreeStatus::Failure
    );
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn guard_contract_rejects_commands_and_oversized_branch_lists() {
    let mut source = reactive();
    source["nodes"]["root"]["branches"][0]["conditions"] = json!([signal("invalid")]);
    assert!(builder().build(scene(source), 17).is_err());
    let mut source = reactive();
    let condition = condition("high");
    source["nodes"]["root"]["branches"][0]["conditions"] = json!(vec![condition; 17]);
    assert!(builder().build(scene(source), 17).is_err());
}
#[test]
fn reactive_sequence_rechecks_pure_prefix_before_running_child() {
    let mut source = reactive();
    source["parameters"]["high"]["value"] = json!(true);
    source["nodes"]["root"] =
        json!({"kind":"reactive_sequence","conditions":[condition("high")],"child":"high"});
    source["nodes"].as_object_mut().unwrap().remove("low");
    let mut e = builder().build(scene(source), 17).unwrap();
    e.step(InputState::default()).unwrap();
    e.step(input("low")).unwrap();
    assert_eq!(pending(&e), ["high_cancel"]);
    assert_eq!(
        e.world().get::<BehaviorTreeState>(OWNER).unwrap().memory["root"].status,
        BehaviorTreeStatus::Failure
    );
    e.restored_candidate(e.checkpoint().unwrap()).unwrap();
}
#[test]
fn failed_cleanup_quarantines_before_replacement_starts() {
    let mut b = engine_core::EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    registry
        .register_command(
            BehaviorCapabilityDescriptor {
                name: "fixture.fail".into(),
                version: 1,
                description: "Injected cleanup error".into(),
                arguments: Default::default(),
                required_component: None,
                reads: vec![],
                writes: vec![],
            },
            |_: &serde_json::Value| Ok(()),
            |_, _, _: &serde_json::Value| Ok(()),
            |_, _, _: &serde_json::Value, _| Err("cleanup failed".into()),
        )
        .unwrap();
    registry.install(&mut b).unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    let mut source = reactive();
    source["nodes"]["low"]["cancel"] = json!([{"capability":"fixture.fail"}]);
    let mut e = b.build(scene(source), 17).unwrap();
    e.step(InputState::default()).unwrap();
    let mut e = e
        .edited_candidate(|w| {
            set_behavior_tree_parameter(w, OWNER, "high", BehaviorValue::Bool(true))
        })
        .unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("cleanup failed")
    );
    assert!(pending(&e).iter().all(|v| v != "high_start"));
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}
