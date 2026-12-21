use super::*;

#[test]
fn parallel_waves_groups_disjoint_reads_and_writes_and_separates_conflicts() {
    let empty = StagePlan::new();
    assert!(empty.is_empty());
    assert!(empty.parallel_waves().is_empty());

    // r1, r2 read X; w1 writes X; r3 reads X; w2 writes Y (disjoint from X).
    let plan = StagePlan::from_checked(&[
        SystemDescriptor::new("r1").reads("comp.x@1"),
        SystemDescriptor::new("r2").reads("comp.x@1"),
        SystemDescriptor::new("w1").writes("comp.x@1"),
        SystemDescriptor::new("r3").reads("comp.x@1"),
        SystemDescriptor::new("w2").writes("comp.y@1"),
    ]);
    let waves = plan.parallel_waves();
    assert_eq!(
        waves,
        vec![
            ParallelWave {
                system_indices: vec![0, 1, 4],
                systems: vec!["r1".into(), "r2".into(), "w2".into()],
            },
            ParallelWave {
                system_indices: vec![2],
                systems: vec!["w1".into()],
            },
            ParallelWave {
                system_indices: vec![3],
                systems: vec!["r3".into()],
            },
        ]
    );
}

#[test]
fn parallel_waves_respects_trusted_barriers_explicit_edges_and_scope_writes() {
    let mut plan = StagePlan::new();
    plan.push_checked(SystemDescriptor::new("a").reads("comp.x@1"))
        .push_checked(SystemDescriptor::new("b").reads("comp.y@1").after("a"))
        .push_trusted(SystemDescriptor::new("legacy_barrier"))
        .push_checked(SystemDescriptor::new("scope_mut").writes(SCOPES))
        .push_checked(SystemDescriptor::new("cmd_user").reads(COMMANDS))
        .push_checked(SystemDescriptor::new("independent").reads("comp.z@1"));

    let waves = plan.parallel_waves();
    // Wave 0: [a] (b explicitly after a)
    // Wave 1: [b] (legacy_barrier blocks everything after it)
    // Wave 2: [legacy_barrier]
    // Wave 3: [scope_mut, independent] (cmd_user conflicts with $scopes write)
    // Wave 4: [cmd_user]
    assert_eq!(
        waves,
        vec![
            ParallelWave {
                system_indices: vec![0],
                systems: vec!["a".into()],
            },
            ParallelWave {
                system_indices: vec![1],
                systems: vec!["b".into()],
            },
            ParallelWave {
                system_indices: vec![2],
                systems: vec!["legacy_barrier".into()],
            },
            ParallelWave {
                system_indices: vec![3, 5],
                systems: vec!["scope_mut".into(), "independent".into()],
            },
            ParallelWave {
                system_indices: vec![4],
                systems: vec!["cmd_user".into()],
            },
        ]
    );
}

#[test]
fn engine_builder_tick_stage_plan_orders_and_validates_systems() {
    let mut builder = EngineBuilder::new();
    builder
        .add_checked_system(
            SystemDescriptor::new("second")
                .reads("engine.transform3d@1")
                .after("first"),
            |_, _| Ok(()),
        )
        .unwrap();
    builder
        .add_checked_system(
            SystemDescriptor::new("first").writes("engine.transform3d@1"),
            |_, _| Ok(()),
        )
        .unwrap();
    builder
        .add_checked_system(
            SystemDescriptor::new("parallel_shape").writes("engine.shape@1"),
            |_, _| Ok(()),
        )
        .unwrap();
    let stage = builder.tick_stage_plan().unwrap();
    let waves = stage.parallel_waves();
    assert_eq!(waves.len(), 2);
    assert!(waves[0].systems.contains(&"first".to_string()));
    assert!(waves[0].systems.contains(&"parallel_shape".to_string()));
    assert_eq!(waves[1].systems, vec!["second".to_string()]);
}

#[test]
fn parallel_wave_execution_matches_sequential_bit_exact_with_commands_events_and_checkpoints() {
    const SCENE_ID: &str = "d0000000-0000-4000-8000-000000000000";
    const OWNER_A: &str = "d0000000-0000-4000-8000-000000000001";
    const OWNER_B: &str = "d0000000-0000-4000-8000-000000000002";

    fn make_scene() -> Scene {
        let mut entities = BTreeMap::new();
        for (id, x) in [(OWNER_A, 1.0f32), (OWNER_B, 5.0f32)] {
            entities.insert(
                id.into(),
                EntityDef {
                    label: format!("Owner {id}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [x, 0.0, 0.0],
                                ..Transform::default()
                            }),
                        ),
                        (
                            engine_model::SHAPE.into(),
                            json!({"kind": "box", "color": [0.2, 0.4, 0.6]}),
                        ),
                    ]),
                },
            );
        }
        Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Parallel wave parity".into(),
            entities,
        }
    }

    fn build_engine(parallel_enabled: bool) -> Engine {
        let mut b = EngineBuilder::new();
        b.add_plugin(deferred_commands::DeferredCommandsPlugin)
            .unwrap();
        b.set_parallel_systems(parallel_enabled);
        // Wave 0: two parallel read-only observers emitting events + deferred spawn batches.
        b.add_parallel_system(
            SystemDescriptor::new("obs_a")
                .reads(ENTITIES)
                .reads(engine_model::TRANSFORM),
            |w, tick, buf| {
                let t = w.get::<Transform>(OWNER_A)?.unwrap();
                buf.emit("obs_a", OWNER_A, None, format!("x={}", t.translation[0]));
                if tick.tick < 2 {
                    let owner = w.entity_lifetime(OWNER_A)?.unwrap();
                    let spawned_id = format!("d1000000-0000-4000-8000-{:012}", tick.tick + 1);
                    let mut batch = EntityBatch::default();
                    batch.spawn.insert(
                        spawned_id,
                        EntityDef {
                            label: format!("SpawnA {}", tick.tick),
                            parent: None,
                            components: BTreeMap::from([(
                                engine_model::TRANSFORM.into(),
                                json!(Transform::default()),
                            )]),
                        },
                    );
                    buf.defer_entity_batch(owner, batch);
                }
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_system(
            SystemDescriptor::new("obs_b")
                .reads(ENTITIES)
                .reads(engine_model::TRANSFORM),
            |w, tick, buf| {
                let t = w.get::<Transform>(OWNER_B)?.unwrap();
                buf.emit("obs_b", OWNER_B, None, format!("x={}", t.translation[0]));
                if tick.tick < 2 {
                    let owner = w.entity_lifetime(OWNER_B)?.unwrap();
                    let spawned_id = format!("d2000000-0000-4000-8000-{:012}", tick.tick + 1);
                    let mut batch = EntityBatch::default();
                    batch.spawn.insert(
                        spawned_id,
                        EntityDef {
                            label: format!("SpawnB {}", tick.tick),
                            parent: None,
                            components: BTreeMap::from([(
                                engine_model::TRANSFORM.into(),
                                json!(Transform::default()),
                            )]),
                        },
                    );
                    buf.defer_entity_batch(owner, batch);
                }
                Ok(())
            },
        )
        .unwrap();
        // Wave 1: checked writer moving all entities with Transform.
        b.add_checked_system(
            SystemDescriptor::new("move_all")
                .writes(engine_model::TRANSFORM)
                .after("obs_a")
                .after("obs_b"),
            |w, _| {
                for id in w.query::<Transform>()? {
                    w.get_mut::<Transform>(&id)?.unwrap().translation[0] += 1.25;
                }
                Ok(())
            },
        )
        .unwrap();
        // Wave 2: two post-move parallel observers.
        b.add_parallel_system(
            SystemDescriptor::new("post_a")
                .reads(ENTITIES)
                .reads(engine_model::TRANSFORM)
                .after("move_all"),
            |w, _, buf| {
                let count = w.ids()?.len();
                let t = w.get::<Transform>(OWNER_A)?.unwrap();
                buf.emit(
                    "post_a",
                    OWNER_A,
                    None,
                    format!("n={count},x={}", t.translation[0]),
                );
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_system(
            SystemDescriptor::new("post_b")
                .reads(ENTITIES)
                .reads(engine_model::TRANSFORM)
                .after("move_all"),
            |w, _, buf| {
                let t = w.get::<Transform>(OWNER_B)?.unwrap();
                buf.emit("post_b", OWNER_B, None, format!("x={}", t.translation[0]));
                Ok(())
            },
        )
        .unwrap();
        b.build(make_scene(), 42).unwrap()
    }

    let mut par = build_engine(true);
    let mut seq = build_engine(false);

    // Host execution toggle must never alter catalog or catalog_hash.
    assert_eq!(par.catalog_hash(), seq.catalog_hash());
    assert_eq!(par.catalog(), seq.catalog());

    for _ in 0..6 {
        par.step(InputState::default()).unwrap();
        seq.step(InputState::default()).unwrap();

        assert_eq!(par.state_hash().unwrap(), seq.state_hash().unwrap());
        assert_eq!(par.checkpoint().unwrap(), seq.checkpoint().unwrap());
        assert_eq!(par.presentation_ref(), seq.presentation_ref());
        assert_eq!(par.world().events(), seq.world().events());

        let par_stats = par.parallel_wave_stats();
        let seq_stats = seq.parallel_wave_stats();
        assert_eq!(par_stats.waves_executed, 3);
        assert_eq!(seq_stats.waves_executed, 3);
        assert_eq!(seq_stats.parallel_waves_run, 0);
        assert_eq!(seq_stats.systems_run_in_parallel, 0);
        if parallel::worker_count() > 1 {
            assert_eq!(par_stats.parallel_waves_run, 2);
            assert_eq!(par_stats.systems_run_in_parallel, 4);
        }
    }
    // Deferred spawn batches from ticks 0 and 1 must have spawned 4 new entities.
    assert_eq!(par.world().ids().len(), 6);
}

#[test]
fn parallel_wave_error_priority_and_access_enforcement_match_sequential() {
    const SCENE_ID: &str = "d3000000-0000-4000-8000-000000000000";
    const ENT: &str = "d3000000-0000-4000-8000-000000000001";
    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Parallel error parity".into(),
        entities: BTreeMap::from([(
            ENT.into(),
            EntityDef {
                label: "Node".into(),
                parent: None,
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!(Transform::default()),
                )]),
            },
        )]),
    };

    // Direct writes must be rejected when registering a parallel system.
    let mut bad_builder = EngineBuilder::new();
    assert!(
        bad_builder
            .add_parallel_system(
                SystemDescriptor::new("bad").writes(engine_model::TRANSFORM),
                |_, _, _| Ok(()),
            )
            .is_err()
    );

    let build_err_engine = |parallel_enabled: bool| -> Engine {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.add_parallel_system(
            SystemDescriptor::new("p0").reads(engine_model::TRANSFORM),
            |w, _, buf| {
                assert!(w.get::<Transform>(ENT)?.is_some());
                buf.emit("p0_ok", ENT, None, "before_error");
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_system(
            SystemDescriptor::new("p1_slow_fail").reads(engine_model::TRANSFORM),
            |_, _, buf| {
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::sleep(std::time::Duration::from_millis(15));
                buf.emit("p1_should_drop", ENT, None, "dropped");
                Err("p1 deliberate failure".into())
            },
        )
        .unwrap();
        b.add_parallel_system(
            SystemDescriptor::new("p2_fast_fail").reads(engine_model::TRANSFORM),
            |_, _, buf| {
                buf.emit("p2_should_drop", ENT, None, "dropped");
                Err("p2 deliberate failure".into())
            },
        )
        .unwrap();
        b.build(scene.clone(), 7).unwrap()
    };

    let mut par = build_err_engine(true);
    let mut seq = build_err_engine(false);
    let (par_res, par_trace) = par.step_traced(InputState::default());
    let (seq_res, seq_trace) = seq.step_traced(InputState::default());
    assert_eq!(par_res, Err("p1_slow_fail: p1 deliberate failure".into()));
    assert_eq!(par_res, seq_res);
    assert_eq!(par.world().events(), seq.world().events());
    assert_eq!(par.world().events().len(), 1);
    assert_eq!(par.world().events()[0].kind, "p0_ok");
    assert_eq!(par_trace.len(), seq_trace.len());
    assert_eq!(par_trace.len(), 2);
    assert_eq!(par_trace[0].system, "p0");
    assert_eq!(par_trace[1].system, "p1_slow_fail");

    // Undeclared read inside a ParallelSystemFn must latch an access violation.
    let mut undeclared = EngineBuilder::new();
    undeclared
        .add_parallel_system(SystemDescriptor::new("sneaky"), |w, _, _| {
            let _ignored = w.get::<Transform>(ENT);
            Ok(())
        })
        .unwrap();
    let mut e = undeclared.build(scene, 7).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared read")
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_wave_actually_overlaps_workers_on_multicore_host() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    if parallel::worker_count() < 2 {
        return;
    }
    static ENTERED: AtomicUsize = AtomicUsize::new(0);
    ENTERED.store(0, Ordering::SeqCst);

    fn overlap_probe(
        _w: &ReadWorld<'_>,
        _tick: &TickContext,
        _buf: &mut ParallelCommandBuffer,
    ) -> Result<(), String> {
        ENTERED.fetch_add(1, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ENTERED.load(Ordering::SeqCst) < 2 {
            if std::time::Instant::now() >= deadline {
                return Err("parallel wave workers did not overlap".into());
            }
            std::thread::yield_now();
        }
        Ok(())
    }

    let mut b = EngineBuilder::new().with_parallel_systems(true);
    b.add_parallel_system(
        SystemDescriptor::new("probe_a").reads(engine_model::TRANSFORM),
        overlap_probe,
    )
    .unwrap();
    b.add_parallel_system(
        SystemDescriptor::new("probe_b").reads(engine_model::TRANSFORM),
        overlap_probe,
    )
    .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "d4000000-0000-4000-8000-000000000000".into(),
        label: "Overlap probe".into(),
        entities: BTreeMap::new(),
    };
    let mut engine = b.build(scene, 1).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(ENTERED.load(Ordering::SeqCst), 2);
    let stats = engine.parallel_wave_stats();
    assert_eq!(stats.parallel_waves_run, 1);
    assert_eq!(stats.systems_run_in_parallel, 2);
}

#[test]
fn disjoint_write_parallel_wave_matches_sequential_bit_exact_with_components_resources_and_dirty_tracking()
 {
    const SCENE_ID: &str = "e0000000-0000-4000-8000-000000000000";
    const ENT_1: &str = "e0000000-0000-4000-8000-000000000001";
    const ENT_2: &str = "e0000000-0000-4000-8000-000000000002";
    const COMP_X: &str = "test.comp_x@1";
    const COMP_Y: &str = "test.comp_y@1";
    const COMP_Z: &str = "test.comp_z@1";
    const RES_A: &str = "test.res_a@1";
    const RES_B: &str = "test.res_b@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompX {
        v: i32,
    }
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompY {
        v: i32,
    }
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompZ {
        sum: i32,
    }
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct ResA {
        total: i32,
    }
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct ResB {
        total: i32,
    }

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Disjoint write parallel parity".into(),
        entities: BTreeMap::from([
            (
                ENT_1.into(),
                EntityDef {
                    label: "Unit 1".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX { v: 1 })),
                        (COMP_Y.into(), json!(CompY { v: 10 })),
                        (COMP_Z.into(), json!(CompZ { sum: 0 })),
                    ]),
                },
            ),
            (
                ENT_2.into(),
                EntityDef {
                    label: "Unit 2".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX { v: 3 })),
                        (COMP_Y.into(), json!(CompY { v: 20 })),
                        (COMP_Z.into(), json!(CompZ { sum: 0 })),
                    ]),
                },
            ),
        ]),
    };

    let build = |parallel_enabled: bool| -> Engine {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.add_plugin(deferred_commands::DeferredCommandsPlugin)
            .unwrap();
        b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompZ>(COMP_Z, json!({}), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_A, ResA::default(), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_B, ResB::default(), |_| Ok(()))
            .unwrap();

        // Wave 0 (3 concurrent systems: CompX+ResA writer, CompY+ResB writer, CompZ reader+spawner).
        b.add_parallel_write_system(
            SystemDescriptor::new("a_write_x")
                .writes(COMP_X)
                .writes(RES_A),
            |w, tick, buf| {
                let mut sum = w.resource::<ResA>()?.unwrap().total;
                for (id, x) in w.iter::<CompX>()? {
                    let next = x.v + 2 + tick.tick as i32;
                    sum += next;
                    buf.set_component(id, CompX { v: next })?;
                }
                buf.set_resource(ResA { total: sum })?;
                buf.emit("write_x", ENT_1, None, format!("sum={sum}"));
                Ok(())
            },
        )
        .unwrap();

        b.add_parallel_write_system(
            SystemDescriptor::new("b_write_y")
                .writes(COMP_Y)
                .writes(RES_B),
            |w, tick, buf| {
                let mut sum = w.resource::<ResB>()?.unwrap().total;
                for (id, y) in w.iter::<CompY>()? {
                    if tick.tick == 2 && id == ENT_2 {
                        buf.remove_component::<CompY>(id)?;
                    } else {
                        let next = y.v + 5;
                        sum += next;
                        buf.set_component(id, CompY { v: next })?;
                    }
                }
                buf.set_resource(ResB { total: sum })?;
                buf.emit("write_y", ENT_2, None, format!("sum={sum}"));
                Ok(())
            },
        )
        .unwrap();

        b.add_parallel_system(
            SystemDescriptor::new("c_observe_z")
                .reads(ENTITIES)
                .reads(COMP_Z),
            |w, tick, buf| {
                let count = w.query::<CompZ>()?.len();
                buf.emit("obs_z", ENT_1, None, format!("count={count}"));
                if tick.tick == 0 {
                    let owner = w.entity_lifetime(ENT_1)?.unwrap();
                    let mut batch = EntityBatch::default();
                    batch.spawn.insert(
                        "e0000000-0000-4000-8000-000000000099".into(),
                        EntityDef {
                            label: "Spawned".into(),
                            parent: None,
                            components: BTreeMap::from([(
                                engine_model::TRANSFORM.into(),
                                json!(Transform::default()),
                            )]),
                        },
                    );
                    buf.defer_entity_batch(owner, batch);
                }
                Ok(())
            },
        )
        .unwrap();

        // Wave 1 (automatically separated by RAW conflicts on CompX, CompY, ResA, ResB, CompZ).
        b.add_parallel_write_system(
            SystemDescriptor::new("d_combine_z")
                .reads(COMP_X)
                .reads(COMP_Y)
                .reads(RES_A)
                .reads(RES_B)
                .writes(COMP_Z),
            |w, _, buf| {
                let ra = w.resource::<ResA>()?.unwrap().total;
                let rb = w.resource::<ResB>()?.unwrap().total;
                for (id, x) in w.iter::<CompX>()? {
                    let y = w.get::<CompY>(id)?.map_or(0, |c| c.v);
                    buf.set_component(
                        id,
                        CompZ {
                            sum: x.v + y + ra + rb,
                        },
                    )?;
                }
                Ok(())
            },
        )
        .unwrap();

        b.build(scene.clone(), 99).unwrap()
    };

    let mut par = build(true);
    let mut seq = build(false);

    let summary = par.tick_stage_summary();
    assert_eq!(summary.total_systems, 4);
    assert_eq!(summary.total_waves, 2);
    assert_eq!(summary.parallel_waves, 1);
    assert_eq!(summary.max_wave_width, 3);
    assert_eq!(
        summary.waves[0].systems,
        vec!["a_write_x", "b_write_y", "c_observe_z"]
    );
    assert_eq!(summary.waves[1].systems, vec!["d_combine_z"]);
    assert_eq!(summary.conflicts.len(), 3);
    assert!(serde_json::to_value(&summary).unwrap()["total_waves"] == json!(2));

    assert_eq!(par.catalog_hash(), seq.catalog_hash());
    assert_eq!(par.catalog(), seq.catalog());

    for tick in 0..6 {
        if tick == 4 {
            let (pr, pt) = par.step_traced(InputState::default());
            let (sr, st) = seq.step_traced(InputState::default());
            pr.unwrap();
            sr.unwrap();
            assert_eq!(
                serde_json::to_value(&pt).unwrap(),
                serde_json::to_value(&st).unwrap()
            );
        } else {
            par.step(InputState::default()).unwrap();
            seq.step(InputState::default()).unwrap();
        }
        assert_eq!(par.state_hash().unwrap(), seq.state_hash().unwrap());
        assert_eq!(par.checkpoint().unwrap(), seq.checkpoint().unwrap());
        assert_eq!(par.presentation_ref(), seq.presentation_ref());
        assert_eq!(par.world().events(), seq.world().events());
        assert_eq!(par.last_step_delta(), seq.last_step_delta());

        if parallel::worker_count() > 1 {
            let stats = par.parallel_wave_stats();
            assert_eq!(stats.parallel_waves_run, 1);
            assert_eq!(stats.systems_run_in_parallel, 3);
        }
    }
    assert!(par.world().get::<CompY>(ENT_2).is_none());
    assert!(par.world().get::<CompZ>(ENT_1).unwrap().sum > 0);
    assert_eq!(par.world().ids().len(), 3);
}
