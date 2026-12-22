use engine_core::{
    EngineBuilder, EngineWorld, EntityHandle, InputState, PresentationMode, Shape,
    SystemDescriptor, TickContext, Transform, ValidationPolicy,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

fn uuid(n: u64) -> String {
    format!("10000000-0000-4000-8000-{n:012x}")
}

fn entity_def(label: &str, parent: Option<String>, x: f32) -> EntityDef {
    EntityDef {
        label: label.to_owned(),
        parent,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!({
                    "translation": [x, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0]
                }),
            ),
            (
                engine_model::SHAPE.into(),
                json!({"kind": "box", "color": [0.25, 0.5, 0.75]}),
            ),
            (
                engine_model::BODY.into(),
                json!({"kind": "dynamic", "solid": true}),
            ),
        ]),
    }
}

fn build_flat_scene(count: usize) -> Scene {
    let mut entities = BTreeMap::new();
    for i in 1..=count {
        entities.insert(uuid(i as u64), entity_def(&format!("E{i}"), None, i as f32));
    }
    Scene {
        schema_version: 1,
        id: uuid(999_999),
        label: "Flat".into(),
        entities,
    }
}

fn build_forest_scene(subtrees: usize, depth: usize) -> Scene {
    let mut entities = BTreeMap::new();
    let mut next_id = 1u64;
    for tree in 0..subtrees {
        let mut parent: Option<String> = None;
        for level in 0..depth {
            let id = uuid(next_id);
            next_id += 1;
            entities.insert(
                id.clone(),
                entity_def(&format!("T{tree}_L{level}"), parent, (tree + level) as f32),
            );
            parent = Some(id);
        }
    }
    Scene {
        schema_version: 1,
        id: uuid(888_888),
        label: "Forest".into(),
        entities,
    }
}

#[test]
fn entity_handles_provide_dense_ordered_access_and_survive_unrelated_edits() {
    let scene = build_forest_scene(4, 3);
    let mut engine = EngineBuilder::new().build(scene, 7).unwrap();
    let world = engine.world();

    let handles = world.handles();
    assert_eq!(handles.len(), 12);

    // Canonical UUID order matches ids() and iter::<Transform>().
    let ids_from_handles: Vec<&str> = handles
        .iter()
        .map(|&h| world.entity_id(h).unwrap())
        .collect();
    let ids = world.ids();
    assert_eq!(
        ids_from_handles,
        ids.iter().map(String::as_str).collect::<Vec<_>>()
    );

    let iter_str: Vec<(&str, [f32; 3])> = world
        .iter::<Transform>()
        .map(|(id, t)| (id, t.translation))
        .collect();
    let iter_handles: Vec<(&str, [f32; 3])> = world
        .iter_handles::<Transform>()
        .map(|(h, t)| (world.entity_id(h).unwrap(), t.translation))
        .collect();
    assert_eq!(iter_str, iter_handles);

    let iter_pair_str: Vec<(&str, [f32; 3], &str)> = world
        .iter_pair::<Transform, Shape>()
        .map(|(id, t, s)| (id, t.translation, s.kind.as_str()))
        .collect();
    let iter_pair_handles: Vec<(&str, [f32; 3], &str)> = world
        .iter_pair_handles::<Transform, Shape>()
        .map(|(h, t, s)| (world.entity_id(h).unwrap(), t.translation, s.kind.as_str()))
        .collect();
    assert_eq!(iter_pair_str, iter_pair_handles);

    // Parent handle and entity view resolution.
    let child_id = uuid(2);
    let root_id = uuid(1);
    let child_h = world.entity_handle(&child_id).unwrap();
    let root_h = world.entity_handle(&root_id).unwrap();
    assert_eq!(world.parent_handle(child_h), Some(root_h));
    assert_eq!(world.parent_handle(root_h), None);
    assert_eq!(world.label_by_handle(child_h), Some("T0_L1"));
    assert_eq!(
        world.entity_view_by_handle(child_h).unwrap().handle(),
        child_h
    );
    assert_eq!(world.entity_view(&child_id).unwrap().handle(), child_h);

    // Mutate via handle inside edited_candidate and verify handle stability on unrelated spawn/despawn.
    engine = engine
        .edited_candidate(|w: &mut EngineWorld| {
            let h_keep = w.entity_handle(&uuid(1)).unwrap();
            let h_keep_child = w.entity_handle(&uuid(2)).unwrap();
            w.get_mut_by_handle::<Transform>(h_keep)
                .unwrap()
                .translation[0] = 42.0;
            w.spawn(&uuid(500), entity_def("Extra", None, 99.0))?;
            w.despawn(&uuid(10))?;
            assert!(w.contains_handle(h_keep));
            assert!(w.contains_handle(h_keep_child));
            assert_eq!(
                w.get_by_handle::<Transform>(h_keep).unwrap().translation[0],
                42.0
            );
            assert_eq!(w.entity_id(h_keep), Some(uuid(1).as_str()));
            Ok(())
        })
        .unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(&uuid(1))
            .unwrap()
            .translation[0],
        42.0
    );
}

#[test]
fn flat_topological_hierarchy_dirty_propagation_matches_per_tick_oracle() {
    fn move_selected_subtrees(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        // Subtree 0: move root on every tick; also move its child on even ticks to test dedup.
        let r0 = uuid(1);
        world.get_mut::<Transform>(&r0).unwrap().translation[0] += 1.5;
        if ctx.tick.is_multiple_of(2) {
            let c0 = uuid(2);
            world.get_mut::<Transform>(&c0).unwrap().translation[1] += 0.25;
        }
        // Subtree 2: move mid-node only on tick 3 (root stays clean).
        if ctx.tick == 3 {
            let mid = uuid(10);
            world.get_mut::<Transform>(&mid).unwrap().translation[2] -= 2.0;
        }
        // Subtree 5: structural reparent on tick 4.
        if ctx.tick == 4 {
            world.set_parent(&uuid(22), Some(&uuid(1)))?;
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .add_system(
            SystemDescriptor::new("move_subtrees"),
            move_selected_subtrees,
        )
        .unwrap();

    let scene = build_forest_scene(8, 4);
    let mut dirty = builder.clone().build(scene.clone(), 13).unwrap();
    let mut oracle = builder.build(scene, 13).unwrap();
    oracle.set_presentation_mode(PresentationMode::PerTick);

    for tick in 0..6 {
        dirty.step(InputState::default()).unwrap();
        oracle.step(InputState::default()).unwrap();
        assert_eq!(
            dirty.presentation_ref(),
            oracle.presentation_ref(),
            "presentation mismatch at tick {tick}"
        );
        assert_eq!(
            dirty.state_hash().unwrap(),
            oracle.state_hash().unwrap(),
            "state_hash mismatch at tick {tick}"
        );
        if tick == 1 {
            // Only subtree 0 (4 entities) moved; remaining 28 entities stayed clean.
            let receipt = dirty.presentation_receipt();
            assert_eq!(receipt.dirty_rows_last_step, 4);
            assert_eq!(receipt.transform_patched_last_step, 4);
            assert_eq!(receipt.full_rebuilt_last_step, 0);
        }
        if tick == 3 {
            // Subtree 0 (4 entities) + mid-node & 2 descendants of subtree 2 (3 entities) = 7.
            let receipt = dirty.presentation_receipt();
            assert_eq!(receipt.dirty_rows_last_step, 7);
            assert_eq!(receipt.transform_patched_last_step, 7);
            assert_eq!(receipt.full_rebuilt_last_step, 0);
        }
    }
}

#[test]
fn fast_snapshot_and_restore_produce_bit_identical_state_hash_and_checkpoint() {
    fn step_sim(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        let handles: Vec<EntityHandle> = world.handles().to_vec();
        for (i, h) in handles.into_iter().enumerate() {
            let t = world.get_mut_by_handle::<Transform>(h).unwrap();
            t.translation[0] += (i as f32 + 1.0) * 0.125;
            t.translation[1] += (ctx.tick as f32) * 0.0625;
        }
        if ctx.tick == 2 {
            world.emit("milestone", &uuid(1), None, "tick-2");
        }
        if ctx.tick == 5 {
            world.spawn(&uuid(900), entity_def("DynamicSpawn", Some(uuid(1)), 5.0))?;
            world.despawn(&uuid(3))?;
        }
        Ok(())
    }

    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("sim"), step_sim)
        .unwrap();

    let scene = build_flat_scene(32);
    let mut engine = builder.build(scene, 42).unwrap();

    // Capture tick 0 snapshot & canonical checkpoint.
    let snap0 = engine.fast_snapshot().unwrap();
    let cp0 = engine.checkpoint().unwrap();
    let hash0 = engine.state_hash().unwrap();
    let pres0 = engine.presentation();

    // Advance 3 ticks (same topology: exercises fast in-place restore path).
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let snap3 = engine.fast_snapshot().unwrap();
    let cp3 = engine.checkpoint().unwrap();
    let hash3 = engine.state_hash().unwrap();
    let pres3 = engine.presentation();
    assert_ne!(hash0, hash3);

    // Same-topology rollback to tick 0.
    engine.fast_restore(&snap0).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash0);
    assert_eq!(engine.checkpoint().unwrap(), cp0);
    assert_eq!(engine.presentation_ref(), pres0.as_slice());

    // Advance 6 ticks (crosses tick 5 spawn+despawn -> topology changed).
    for _ in 0..6 {
        engine.step(InputState::default()).unwrap();
    }
    let snap6 = engine.fast_snapshot().unwrap();
    let cp6 = engine.checkpoint().unwrap();
    let hash6 = engine.state_hash().unwrap();
    assert_ne!(hash6, hash3);

    // Structural rollback to tick 3 (different topology).
    engine.fast_restore(&snap3).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash3);
    assert_eq!(engine.checkpoint().unwrap(), cp3);
    assert_eq!(engine.presentation_ref(), pres3.as_slice());

    // Step forward from tick 3 to tick 6 again and confirm determinism matches snap6.
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    assert_eq!(engine.state_hash().unwrap(), hash6);
    assert_eq!(engine.checkpoint().unwrap(), cp6);

    // Scrub directly back to tick 0 (structural) then forward to tick 6 (structural) then
    // mutate in-place and restore tick 6 (in-place fast path).
    engine.fast_restore(&snap0).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash0);
    assert_eq!(engine.checkpoint().unwrap(), cp0);

    engine.fast_restore(&snap6).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash6);
    assert_eq!(engine.checkpoint().unwrap(), cp6);

    // Cross-registry / cross-scene snapshot must be rejected cleanly.
    let other = EngineBuilder::new().build(build_flat_scene(4), 1).unwrap();
    let other_snap = other.fast_snapshot().unwrap();
    assert!(engine.fast_restore(&other_snap).is_err());
}

#[test]
#[ignore = "paired release benchmark run explicitly via -- --ignored --nocapture"]
fn bench_core_handles_hierarchy_and_snapshots() {
    use std::hint::black_box;
    use std::time::Instant;

    const N: usize = 4_000;
    let scene = build_flat_scene(N);
    let engine = EngineBuilder::new().build(scene, 7).unwrap();
    let world = engine.world();

    let ids: Vec<String> = world.ids();
    let handles: Vec<EntityHandle> = world.handles().to_vec();

    // Baseline BTreeMap<String, Transform> for paired comparison.
    let mut btree: BTreeMap<String, Transform> = BTreeMap::new();
    for (id, t) in world.iter::<Transform>() {
        btree.insert(id.to_owned(), t.clone());
    }

    // 1a. Lookup benchmark (4,000 entities x 500 passes = 2,000,000 lookups).
    let lookup_passes = 500;
    let t0 = Instant::now();
    let mut acc_btree = 0.0f32;
    for _ in 0..lookup_passes {
        for id in &ids {
            acc_btree += btree.get(id).unwrap().translation[0];
        }
    }
    let btree_lookup_us = t0.elapsed().as_secs_f64() * 1e6 / lookup_passes as f64;

    let t0 = Instant::now();
    let mut acc_str = 0.0f32;
    for _ in 0..lookup_passes {
        for id in &ids {
            acc_str += world.get::<Transform>(id).unwrap().translation[0];
        }
    }
    let str_lookup_us = t0.elapsed().as_secs_f64() * 1e6 / lookup_passes as f64;

    let t0 = Instant::now();
    let mut acc_handle = 0.0f32;
    for _ in 0..lookup_passes {
        for &h in &handles {
            acc_handle += world.get_by_handle::<Transform>(h).unwrap().translation[0];
        }
    }
    let handle_lookup_us = t0.elapsed().as_secs_f64() * 1e6 / lookup_passes as f64;
    assert_eq!(acc_btree, acc_str);
    assert_eq!(acc_str, acc_handle);
    black_box(acc_handle);

    // 1b. Iteration benchmark (4,000 entities x 1,000 passes):
    // Compare old-style BTreeMap<String, Entity> + point-lookup pattern vs dense EntityTable
    // iteration (`world.iter`, `world.iter_handles`) and `TypedQuery` (`u128` sort).
    let iter_passes = 1_000;
    let t0 = Instant::now();
    let mut iter_acc_btree = 0.0f32;
    for _ in 0..iter_passes {
        for id in btree.keys() {
            iter_acc_btree += world.get::<Transform>(id).unwrap().translation[0];
        }
    }
    let btree_iter_us = t0.elapsed().as_secs_f64() * 1e6 / iter_passes as f64;

    let t0 = Instant::now();
    let mut iter_acc_str = 0.0f32;
    for _ in 0..iter_passes {
        for (_, t) in world.iter::<Transform>() {
            iter_acc_str += t.translation[0];
        }
    }
    let world_iter_us = t0.elapsed().as_secs_f64() * 1e6 / iter_passes as f64;

    let t0 = Instant::now();
    let mut iter_acc_handle = 0.0f32;
    for _ in 0..iter_passes {
        for (_, t) in world.iter_handles::<Transform>() {
            iter_acc_handle += t.translation[0];
        }
    }
    let handle_iter_us = t0.elapsed().as_secs_f64() * 1e6 / iter_passes as f64;
    assert_eq!(iter_acc_btree, iter_acc_str);
    assert_eq!(iter_acc_str, iter_acc_handle);
    black_box(iter_acc_handle);

    println!(
        "[BENCH 1: Entity Lookup ({N} entities)] BTreeMap<String>: {btree_lookup_us:.2} us | World::get(&str u128): {str_lookup_us:.2} us ({:.2}x) | World::get_by_handle: {handle_lookup_us:.2} us ({:.2}x)",
        btree_lookup_us / str_lookup_us,
        btree_lookup_us / handle_lookup_us
    );
    println!(
        "[BENCH 2: Entity Iteration ({N} entities)] BTreeMap-keyed scan: {btree_iter_us:.2} us | World::iter (dense): {world_iter_us:.2} us ({:.2}x) | World::iter_handles (dense): {handle_iter_us:.2} us ({:.2}x)",
        btree_iter_us / world_iter_us,
        btree_iter_us / handle_iter_us
    );

    // 2. Hierarchy presentation benchmark: 1,000 subtrees x depth 4 = 4,000 entities, 10 subtrees moving (1%).
    fn move_one_percent(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
        for tree in 0..10u64 {
            let root_id = uuid(tree * 4 + 1);
            world.get_mut::<Transform>(&root_id).unwrap().translation[0] += 0.5;
        }
        Ok(())
    }
    let mut h_builder = EngineBuilder::new();
    h_builder
        .add_system(SystemDescriptor::new("move_1pct"), move_one_percent)
        .unwrap();
    let forest = build_forest_scene(1_000, 4);
    let mut dirty_engine = h_builder.clone().build(forest.clone(), 5).unwrap();
    dirty_engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
        .unwrap();
    let mut per_tick_engine = h_builder.build(forest, 5).unwrap();
    per_tick_engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
        .unwrap();
    per_tick_engine.set_presentation_mode(PresentationMode::PerTick);

    // Warm up 2 ticks.
    for _ in 0..2 {
        dirty_engine.step(InputState::default()).unwrap();
        per_tick_engine.step(InputState::default()).unwrap();
    }
    assert_eq!(
        dirty_engine.presentation_ref(),
        per_tick_engine.presentation_ref()
    );

    let h_ticks = 100;
    let t0 = Instant::now();
    for _ in 0..h_ticks {
        dirty_engine.step(InputState::default()).unwrap();
    }
    let dirty_step_us = t0.elapsed().as_secs_f64() * 1e6 / h_ticks as f64;

    let t0 = Instant::now();
    for _ in 0..h_ticks {
        per_tick_engine.step(InputState::default()).unwrap();
    }
    let per_tick_step_us = t0.elapsed().as_secs_f64() * 1e6 / h_ticks as f64;
    assert_eq!(
        dirty_engine.presentation_ref(),
        per_tick_engine.presentation_ref()
    );
    assert_eq!(
        dirty_engine.state_hash().unwrap(),
        per_tick_engine.state_hash().unwrap()
    );
    println!(
        "[BENCH 3: Hierarchy 4,000 entities (1% moving)] PerTick: {per_tick_step_us:.2} us/tick | DirtyRows flat topo: {dirty_step_us:.2} us/tick ({:.2}x)",
        per_tick_step_us / dirty_step_us
    );

    // 3. FastSnapshot vs JSON Checkpoint/Restore (1,000 entities, headless rollback).
    let snap_scene = build_flat_scene(1_000);
    let mut snap_engine = EngineBuilder::new().build(snap_scene, 9).unwrap();
    snap_engine.set_presentation_mode(PresentationMode::Disabled);
    let expected_hash = snap_engine.state_hash().unwrap();
    let expected_cp = snap_engine.checkpoint().unwrap();

    // Warm up topology metadata cache.
    let warm_snap = snap_engine.fast_snapshot().unwrap();
    snap_engine.fast_restore(&warm_snap).unwrap();

    let snap_iters = 500;
    let t0 = Instant::now();
    let mut last_snap = None;
    for _ in 0..snap_iters {
        last_snap = Some(snap_engine.fast_snapshot().unwrap());
    }
    let fast_snap_us = t0.elapsed().as_secs_f64() * 1e6 / snap_iters as f64;
    let saved_snap = last_snap.unwrap();

    let t0 = Instant::now();
    for _ in 0..snap_iters {
        snap_engine.fast_restore(&saved_snap).unwrap();
    }
    let fast_restore_us = t0.elapsed().as_secs_f64() * 1e6 / snap_iters as f64;
    assert_eq!(snap_engine.state_hash().unwrap(), expected_hash);
    assert_eq!(snap_engine.checkpoint().unwrap(), expected_cp);

    let json_iters = 20;
    let t0 = Instant::now();
    let mut last_cp = None;
    for _ in 0..json_iters {
        last_cp = Some(snap_engine.checkpoint().unwrap());
    }
    let json_cp_us = t0.elapsed().as_secs_f64() * 1e6 / json_iters as f64;
    let saved_cp = last_cp.unwrap();

    let t0 = Instant::now();
    for _ in 0..json_iters {
        snap_engine.restore(saved_cp.clone()).unwrap();
    }
    let json_restore_us = t0.elapsed().as_secs_f64() * 1e6 / json_iters as f64;
    assert_eq!(snap_engine.state_hash().unwrap(), expected_hash);

    println!(
        "[BENCH 4: Snapshot 1,000 entities] JSON checkpoint: {json_cp_us:.2} us | FastSnapshot: {fast_snap_us:.2} us ({:.2}x)",
        json_cp_us / fast_snap_us
    );
    println!(
        "[BENCH 5: Restore 1,000 entities] JSON restore: {json_restore_us:.2} us | FastRestore: {fast_restore_us:.2} us ({:.2}x)",
        json_restore_us / fast_restore_us
    );

    // Also measure compact Transform-only 1,000-entity world (pure physics/rollback workload).
    let mut pure_entities = BTreeMap::new();
    for i in 1..=1_000u64 {
        pure_entities.insert(
            uuid(i),
            EntityDef {
                label: format!("P{i}"),
                parent: None,
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!({
                        "translation": [i as f32, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }),
                )]),
            },
        );
    }
    let mut pure_engine = EngineBuilder::new()
        .build(
            Scene {
                schema_version: 1,
                id: uuid(777_777),
                label: "Pure".into(),
                entities: pure_entities,
            },
            3,
        )
        .unwrap();
    pure_engine.set_presentation_mode(PresentationMode::Disabled);
    let pure_snap = pure_engine.fast_snapshot().unwrap();
    let t0 = Instant::now();
    for _ in 0..snap_iters {
        black_box(pure_engine.fast_snapshot().unwrap());
    }
    let pure_snap_us = t0.elapsed().as_secs_f64() * 1e6 / snap_iters as f64;
    let t0 = Instant::now();
    for _ in 0..snap_iters {
        pure_engine.fast_restore(&pure_snap).unwrap();
    }
    let pure_restore_us = t0.elapsed().as_secs_f64() * 1e6 / snap_iters as f64;
    println!(
        "[BENCH 6: Pure Transform 1,000 entities] FastSnapshot: {pure_snap_us:.2} us | FastRestore: {pure_restore_us:.2} us"
    );
}
