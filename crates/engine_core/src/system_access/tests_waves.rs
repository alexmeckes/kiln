use super::*;

#[test]
fn disjoint_write_non_contiguous_waves_preserve_exact_event_and_error_order() {
    const SCENE_ID: &str = "e1000000-0000-4000-8000-000000000000";
    const ENT: &str = "e1000000-0000-4000-8000-000000000001";
    const COMP_X: &str = "test.nc_x@1";
    const COMP_Y: &str = "test.nc_y@1";
    const RES_A: &str = "test.nc_ra@1";
    const RES_B: &str = "test.nc_rb@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompX(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompY(i32);
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct ResA(i32);
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct ResB(i32);

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Non-contiguous wave parity".into(),
        entities: BTreeMap::from([(
            ENT.into(),
            EntityDef {
                label: "Node".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (COMP_X.into(), json!(CompX(1))),
                    (COMP_Y.into(), json!(CompY(10))),
                ]),
            },
        )]),
    };

    let build = |parallel_enabled: bool| -> Engine {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_A, ResA(0), |_| Ok(())).unwrap();
        b.register_resource(RES_B, ResB(0), |_| Ok(())).unwrap();

        // Ordered lexicographically: s0, s1, s2, s3.
        // Conflicts: s0->s1 (CompX), s2->s3 (CompY).
        // Parallel waves: Wave 0 = [s0 (0), s2 (2)], Wave 1 = [s1 (1), s3 (3)].
        b.add_parallel_write_system(
            SystemDescriptor::new("s0_write_x").writes(COMP_X),
            |w, _, buf| {
                let v = w.get::<CompX>(ENT)?.unwrap().0 + 1;
                buf.set_component(ENT, CompX(v))?;
                buf.emit("e0", ENT, None, format!("x={v}"));
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("s1_read_x")
                .reads(COMP_X)
                .writes(RES_A),
            |w, _, buf| {
                let v = w.get::<CompX>(ENT)?.unwrap().0 * 10;
                buf.set_resource(ResA(v))?;
                buf.emit("e1", ENT, None, format!("ra={v}"));
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("s2_write_y").writes(COMP_Y),
            |w, _, buf| {
                let v = w.get::<CompY>(ENT)?.unwrap().0 + 3;
                buf.set_component(ENT, CompY(v))?;
                buf.emit("e2", ENT, None, format!("y={v}"));
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("s3_read_y")
                .reads(COMP_Y)
                .writes(RES_B),
            |w, _, buf| {
                let v = w.get::<CompY>(ENT)?.unwrap().0 * 100;
                buf.set_resource(ResB(v))?;
                buf.emit("e3", ENT, None, format!("rb={v}"));
                Ok(())
            },
        )
        .unwrap();
        b.build(scene.clone(), 13).unwrap()
    };

    let mut par = build(true);
    let mut seq = build(false);

    let summary = par.tick_stage_summary();
    assert_eq!(summary.total_waves, 2);
    assert_eq!(summary.parallel_waves, 2);
    assert_eq!(summary.waves[0].system_indices, vec![0, 2]);
    assert_eq!(summary.waves[1].system_indices, vec![1, 3]);

    for _ in 0..4 {
        par.step(InputState::default()).unwrap();
        seq.step(InputState::default()).unwrap();
        assert_eq!(par.state_hash().unwrap(), seq.state_hash().unwrap());
        assert_eq!(par.checkpoint().unwrap(), seq.checkpoint().unwrap());
        assert_eq!(par.world().events(), seq.world().events());
        let kinds: Vec<&str> = par
            .world()
            .events()
            .iter()
            .rev()
            .take(4)
            .map(|e| e.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["e3", "e2", "e1", "e0"]);
        if parallel::worker_count() > 1 {
            let stats = par.parallel_wave_stats();
            assert_eq!(stats.parallel_waves_run, 2);
            assert_eq!(stats.systems_run_in_parallel, 4);
        }
    }
}

#[test]
fn parallel_write_access_enforcement_conflict_separation_and_error_priority() {
    const SCENE_ID: &str = "e2000000-0000-4000-8000-000000000000";
    const ENT: &str = "e2000000-0000-4000-8000-000000000001";
    const COMP_X: &str = "test.en_x@1";
    const COMP_Y: &str = "test.en_y@1";
    const RES_A: &str = "test.en_ra@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompX(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompY(i32);
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct ResA(i32);

    // Capability writes are rejected at registration time.
    for cap in [ENTITIES, COMMANDS, SCOPES] {
        let mut b = EngineBuilder::new();
        assert!(
            b.add_parallel_write_system(
                SystemDescriptor::new("bad_cap").writes(cap),
                |_, _, _| Ok(()),
            )
            .is_err()
        );
    }

    // RAW, WAR, and WAW conflicts strictly separate parallel write systems into distinct waves.
    let mut conflict_builder = EngineBuilder::new();
    conflict_builder
        .register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
        .unwrap();
    conflict_builder
        .add_parallel_write_system(
            SystemDescriptor::new("w0_reader").reads(COMP_X),
            |_, _, _| Ok(()),
        )
        .unwrap();
    conflict_builder
        .add_parallel_write_system(
            SystemDescriptor::new("w1_writer_a").writes(COMP_X),
            |_, _, _| Ok(()),
        )
        .unwrap();
    conflict_builder
        .add_parallel_write_system(
            SystemDescriptor::new("w2_writer_b").writes(COMP_X),
            |_, _, _| Ok(()),
        )
        .unwrap();
    conflict_builder
        .add_parallel_write_system(
            SystemDescriptor::new("w3_after_reader").reads(COMP_X),
            |_, _, _| Ok(()),
        )
        .unwrap();
    let summary = conflict_builder.tick_stage_plan().unwrap().summary();
    assert_eq!(summary.total_waves, 4);
    assert_eq!(summary.parallel_waves, 0);
    assert_eq!(summary.max_wave_width, 1);
    assert!(!summary.conflicts.is_empty());

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Enforcement & error priority".into(),
        entities: BTreeMap::from([(
            ENT.into(),
            EntityDef {
                label: "Node".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (COMP_X.into(), json!(CompX(1))),
                    (COMP_Y.into(), json!(CompY(2))),
                ]),
            },
        )]),
    };

    // Undeclared component write, removal, and resource write must all latch violations
    // even when the callback ignores the returned Err.
    for case in 0..3 {
        let mut b = EngineBuilder::new();
        b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_A, ResA(0), |_| Ok(())).unwrap();
        let run: ParallelWriteSystemFn = match case {
            0 => |_, _, buf| {
                let _ignored = buf.set_component(ENT, CompY(99));
                Ok(())
            },
            1 => |_, _, buf| {
                let _ignored = buf.remove_component::<CompY>(ENT);
                Ok(())
            },
            _ => |_, _, buf| {
                let _ignored = buf.set_resource(ResA(99));
                Ok(())
            },
        };
        b.add_parallel_write_system(SystemDescriptor::new("sneaky").writes(COMP_X), run)
            .unwrap();
        let mut engine = b.build(scene.clone(), 5).unwrap();
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("undeclared write"), "case {case}: {err}");
    }

    // First-error priority in a parallel write wave matches sequential bit-for-bit.
    let build_err = |parallel_enabled: bool| -> Engine {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_A, ResA(0), |_| Ok(())).unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("p0_ok").writes(COMP_X),
            |_, _, buf| {
                buf.set_component(ENT, CompX(42))?;
                buf.emit("p0_committed", ENT, None, "ok");
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("p1_slow_fail").writes(RES_A),
            |_, _, buf| {
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::sleep(std::time::Duration::from_millis(15));
                buf.set_resource(ResA(77))?;
                buf.emit("p1_dropped", ENT, None, "dropped");
                Err("p1 failure".into())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("p2_fast_fail").writes(COMP_Y),
            |_, _, buf| {
                buf.set_component(ENT, CompY(99))?;
                buf.emit("p2_dropped", ENT, None, "dropped");
                Err("p2 failure".into())
            },
        )
        .unwrap();
        b.build(scene.clone(), 5).unwrap()
    };

    let mut par = build_err(true);
    let mut seq = build_err(false);
    assert_eq!(
        par.step(InputState::default()),
        Err("p1_slow_fail: p1 failure".into())
    );
    assert_eq!(
        seq.step(InputState::default()),
        Err("p1_slow_fail: p1 failure".into())
    );
    assert_eq!(par.world().events(), seq.world().events());
    assert_eq!(par.world().events().len(), 1);
    assert_eq!(par.world().get::<CompX>(ENT), Some(&CompX(42)));
    assert_eq!(par.world().get::<CompY>(ENT), Some(&CompY(2)));
    assert_eq!(par.world().resource::<ResA>(), Some(&ResA(0)));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn disjoint_write_parallel_wave_actually_overlaps_workers_on_multicore_host() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    if parallel::worker_count() < 2 {
        return;
    }
    const SCENE_ID: &str = "e3000000-0000-4000-8000-000000000000";
    const ENT: &str = "e3000000-0000-4000-8000-000000000001";
    const COMP_X: &str = "test.ov_x@1";
    const COMP_Y: &str = "test.ov_y@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompX(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompY(i32);

    static ENTERED_WRITERS: AtomicUsize = AtomicUsize::new(0);
    ENTERED_WRITERS.store(0, Ordering::SeqCst);

    fn wait_for_overlap() -> Result<(), String> {
        ENTERED_WRITERS.fetch_add(1, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ENTERED_WRITERS.load(Ordering::SeqCst) < 2 {
            if std::time::Instant::now() >= deadline {
                return Err("disjoint write parallel workers did not overlap".into());
            }
            std::thread::yield_now();
        }
        Ok(())
    }

    let mut b = EngineBuilder::new().with_parallel_systems(true);
    b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
        .unwrap();
    b.add_parallel_write_system(
        SystemDescriptor::new("writer_x").writes(COMP_X),
        |_, _, buf| {
            wait_for_overlap()?;
            buf.set_component(ENT, CompX(111))
        },
    )
    .unwrap();
    b.add_parallel_write_system(
        SystemDescriptor::new("writer_y").writes(COMP_Y),
        |_, _, buf| {
            wait_for_overlap()?;
            buf.set_component(ENT, CompY(222))
        },
    )
    .unwrap();

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Overlap writers".into(),
        entities: BTreeMap::from([(
            ENT.into(),
            EntityDef {
                label: "Node".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (COMP_X.into(), json!(CompX(0))),
                    (COMP_Y.into(), json!(CompY(0))),
                ]),
            },
        )]),
    };
    let mut engine = b.build(scene, 1).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(ENTERED_WRITERS.load(Ordering::SeqCst), 2);
    assert_eq!(engine.world().get::<CompX>(ENT), Some(&CompX(111)));
    assert_eq!(engine.world().get::<CompY>(ENT), Some(&CompY(222)));
    let stats = engine.parallel_wave_stats();
    assert_eq!(stats.parallel_waves_run, 1);
    assert_eq!(stats.systems_run_in_parallel, 2);
}

#[test]
fn wave45_pooled_parallel_wave_buffers_reuse_parity_and_bounded_caps() {
    const SCENE_ID: &str = "e4000000-0000-4000-8000-000000000000";
    const ENT_A: &str = "e4000000-0000-4000-8000-000000000001";
    const ENT_B: &str = "e4000000-0000-4000-8000-000000000002";
    const COMP_X: &str = "test.w45_x@1";
    const COMP_Y: &str = "test.w45_y@1";
    const RES_SCORE: &str = "test.w45_score@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompX(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompY(i32);
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct ResScore(i64);

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Wave 45 Pooled Buffers".into(),
        entities: BTreeMap::from([
            (
                ENT_A.into(),
                EntityDef {
                    label: "Alpha".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX(1))),
                        (COMP_Y.into(), json!(CompY(10))),
                    ]),
                },
            ),
            (
                ENT_B.into(),
                EntityDef {
                    label: "Beta".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX(2))),
                        (COMP_Y.into(), json!(CompY(20))),
                    ]),
                },
            ),
        ]),
    };

    let build = |parallel_enabled: bool| -> Engine {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_SCORE, ResScore(0), |_| Ok(()))
            .unwrap();

        // 4-wide wave: 3 parallel writers (disjoint components/resource) + 1 parallel reader.
        b.add_parallel_write_system(
            SystemDescriptor::new("a_par_x")
                .reads(COMP_X)
                .writes(COMP_X),
            |world, tick, buf| {
                let a = world.get::<CompX>(ENT_A)?.unwrap().0;
                let b_val = world.get::<CompX>(ENT_B)?.unwrap().0;
                buf.set_component(ENT_A, CompX(a + 3))?;
                buf.set_component(ENT_B, CompX(b_val + 5))?;
                buf.emit("tick_x", ENT_A, None, format!("t={}", tick.tick));
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("b_par_y")
                .reads(COMP_Y)
                .writes(COMP_Y),
            |world, tick, buf| {
                let a = world.get::<CompY>(ENT_A)?.unwrap().0;
                let b_val = world.get::<CompY>(ENT_B)?.unwrap().0;
                buf.set_component(ENT_A, CompY(a + 7))?;
                buf.set_component(ENT_B, CompY(b_val + 11))?;
                buf.emit("tick_y", ENT_B, None, format!("t={}", tick.tick));
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("c_par_score")
                .reads(RES_SCORE)
                .writes(RES_SCORE),
            |world, tick, buf| {
                let cur = world.resource::<ResScore>()?.unwrap().0;
                buf.set_resource(ResScore(cur + tick.tick as i64 + 1))?;
                buf.emit("tick_score", ENT_A, Some(ENT_B.into()), "scored");
                Ok(())
            },
        )
        .unwrap();
        b.add_parallel_system(
            SystemDescriptor::new("d_par_obs").reads(ENTITIES),
            |world, tick, buf| {
                let count = world.ids()?.len();
                buf.emit("obs", ENT_A, None, format!("t={}:n={count}", tick.tick));
                Ok(())
            },
        )
        .unwrap();
        // Serial wave 1 reading all updated values.
        b.add_system(
            SystemDescriptor::new("e_serial_fold")
                .reads(COMP_X)
                .reads(COMP_Y)
                .writes(RES_SCORE),
            |world, _| {
                let total = i64::from(world.get::<CompX>(ENT_A).unwrap().0)
                    + i64::from(world.get::<CompY>(ENT_B).unwrap().0);
                world.resource_mut::<ResScore>().unwrap().0 += total;
                Ok(())
            },
        )
        .unwrap();

        b.build(scene.clone(), 45).unwrap()
    };

    let mut par = build(true);
    let mut seq = build(false);

    let mut mid_checkpoint = None;
    let mut caps_after_tick2 = None;

    for tick in 0..20 {
        if tick == 15 {
            let (pr, pt) = par.step_traced(InputState::default());
            let (sr, st) = seq.step_traced(InputState::default());
            pr.unwrap();
            sr.unwrap();
            assert_eq!(
                json!(pt),
                json!(st),
                "traced step parity mismatch at tick {tick}"
            );
        } else {
            par.step(InputState::default()).unwrap();
            seq.step(InputState::default()).unwrap();
        }
        assert_eq!(
            par.state_hash().unwrap(),
            seq.state_hash().unwrap(),
            "state_hash mismatch at tick {tick}"
        );
        assert_eq!(par.world().events(), seq.world().events());

        if tick == 1 {
            caps_after_tick2 = Some(par.parallel_wave_scratch_caps());
        }
        if tick == 9 {
            mid_checkpoint = Some(par.checkpoint().unwrap());
        }
    }

    // Steady-state buffer reuse: capacities warmed by tick 2 stay stable through tick 20.
    let caps_early = caps_after_tick2.unwrap();
    let caps_late = par.parallel_wave_scratch_caps();
    assert_eq!(
        caps_early, caps_late,
        "parallel wave scratch grew in steady state"
    );
    assert!(caps_late.1 >= 5, "outputs pool should cover all 5 systems");
    // Systems 0..3 are parallel writers/readers and retain warm buffer capacities.
    assert!(caps_late.2[0].0 >= 2 && caps_late.2[0].2 >= 1);
    assert!(caps_late.2[1].0 >= 2 && caps_late.2[1].2 >= 1);
    assert!(caps_late.2[2].0 >= 1 && caps_late.2[2].2 >= 1);
    assert!(caps_late.2[3].2 >= 1);
    if parallel::worker_count() > 1 {
        assert!(
            caps_late.0 >= 4,
            "wave_slots should retain 4-wide wave capacity"
        );
        assert_eq!(par.parallel_wave_stats().parallel_waves_run, 1);
        assert_eq!(par.parallel_wave_stats().systems_run_in_parallel, 4);
    }

    // Mid-run checkpoint restore parity across remaining 10 ticks.
    let mut restored = build(true);
    restored.restore(mid_checkpoint.unwrap()).unwrap();
    for _ in 10..20 {
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(restored.state_hash().unwrap(), seq.state_hash().unwrap());
    assert_eq!(restored.checkpoint().unwrap(), seq.checkpoint().unwrap());

    // Bounded capacity cap enforcement after an oversized transient spike.
    let mut output = ParallelOutput::default();
    output.reserve_test_writes(MAX_PARALLEL_WRITES_CAP + 128);
    output
        .commands
        .commands
        .reserve(MAX_PARALLEL_COMMANDS_CAP + 128);
    output
        .commands
        .events
        .reserve(MAX_PARALLEL_EVENTS_CAP + 128);
    assert!(output.capacities().0 > MAX_PARALLEL_WRITES_CAP);
    assert!(output.capacities().1 > MAX_PARALLEL_COMMANDS_CAP);
    assert!(output.capacities().2 > MAX_PARALLEL_EVENTS_CAP);
    output.clear_and_cap();
    let capped = output.capacities();
    assert!(capped.0 <= MAX_PARALLEL_WRITES_CAP);
    assert!(capped.1 <= MAX_PARALLEL_COMMANDS_CAP);
    assert!(capped.2 <= MAX_PARALLEL_EVENTS_CAP);
}

#[test]
fn dormant_parallel_systems_skip_pool_dispatch_and_summary_counts_parallel_systems() {
    const SCENE_ID: &str = "e9000000-0000-4000-8000-000000000000";
    const ENT: &str = "e9000000-0000-4000-8000-000000000001";
    const COMP_A: &str = "test.dorm_a@1";
    const COMP_B: &str = "test.dorm_b@1";
    const COMP_C: &str = "test.dorm_c@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompA(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompB(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct CompC(i32);

    let build = |with_b: bool, parallel_enabled: bool| -> Engine {
        let mut components = BTreeMap::from([
            (engine_model::TRANSFORM.into(), json!(Transform::default())),
            (COMP_A.into(), json!(CompA(1))),
        ]);
        if with_b {
            components.insert(COMP_B.into(), json!(CompB(10)));
        }
        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Dormancy skip test".into(),
            entities: BTreeMap::from([(
                ENT.into(),
                EntityDef {
                    label: "Node".into(),
                    parent: None,
                    components,
                },
            )]),
        };
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.register_component::<CompA>(COMP_A, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompB>(COMP_B, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompC>(COMP_C, json!({}), |_| Ok(()))
            .unwrap();
        b.add_parallel_write_system_when(
            SystemDescriptor::new("p_a").writes(COMP_A),
            |w, _| w.has_component_type::<CompA>(),
            |w, _, out| {
                let updates: Vec<(String, CompA)> = w
                    .iter::<CompA>()?
                    .map(|(id, a)| (id.to_owned(), CompA(a.0 + 1)))
                    .collect();
                out.set_components(updates)
            },
        )
        .unwrap();
        b.add_parallel_write_system_when(
            SystemDescriptor::new("p_b").writes(COMP_B),
            |w, _| w.has_component_type::<CompB>(),
            |w, _, out| {
                let updates: Vec<(String, CompB)> = w
                    .iter::<CompB>()?
                    .map(|(id, b)| (id.to_owned(), CompB(b.0 + 2)))
                    .collect();
                out.set_components(updates)
            },
        )
        .unwrap();
        b.add_parallel_write_system_when(
            SystemDescriptor::new("p_c").writes(COMP_C),
            |w, _| w.has_component_type::<CompC>(),
            |w, _, out| {
                let updates: Vec<(String, CompC)> = w
                    .iter::<CompC>()?
                    .map(|(id, c)| (id.to_owned(), CompC(c.0 + 3)))
                    .collect();
                out.set_components(updates)
            },
        )
        .unwrap();
        b.build(scene, 7).unwrap()
    };

    // Only CompA exists -> static wave has 3 systems (parallel_systems=3), but only 1 is active,
    // so untraced execution runs inline with ZERO thread-pool wakes (`parallel_waves_run == 0`).
    let mut one_active_par = build(false, true);
    let mut one_active_seq = build(false, false);
    let summary = one_active_par.tick_stage_summary();
    assert_eq!(summary.total_systems, 3);
    assert_eq!(summary.total_waves, 1);
    assert_eq!(summary.parallel_waves, 1);
    assert_eq!(summary.parallel_systems, 3);
    assert_eq!(summary.max_wave_width, 3);

    for _ in 0..4 {
        one_active_par.step(InputState::default()).unwrap();
        one_active_seq.step(InputState::default()).unwrap();
        assert_eq!(
            one_active_par.state_hash().unwrap(),
            one_active_seq.state_hash().unwrap()
        );
        let stats = one_active_par.parallel_wave_stats();
        assert_eq!(stats.parallel_waves_run, 0);
        assert_eq!(stats.systems_run_in_parallel, 0);
    }

    // Both CompA and CompB exist -> 2 active systems dispatch in parallel (CompC stays skipped).
    let mut two_active_par = build(true, true);
    let mut two_active_seq = build(true, false);
    for _ in 0..4 {
        two_active_par.step(InputState::default()).unwrap();
        two_active_seq.step(InputState::default()).unwrap();
        assert_eq!(
            two_active_par.state_hash().unwrap(),
            two_active_seq.state_hash().unwrap()
        );
        if parallel::worker_count() > 1 {
            let stats = two_active_par.parallel_wave_stats();
            assert_eq!(stats.parallel_waves_run, 1);
            assert_eq!(stats.systems_run_in_parallel, 2);
        }
    }
}

#[test]
fn parallel_write_set_by_handle_updates_in_place_bumps_epochs_and_matches_set_component() {
    const SCENE_ID: &str = "ea000000-0000-4000-8000-000000000000";
    const ENT_A: &str = "ea000000-0000-4000-8000-000000000001";
    const ENT_B: &str = "ea000000-0000-4000-8000-000000000002";
    const COMP_UI: &str = "engine.ui_test_handle@1";
    const COMP_AUDIO: &str = "engine.audio_test_handle@1";
    const COMP_PLAIN: &str = "test.handle_plain@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct UiStub(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct AudioStub(i32);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct PlainStub(f32);

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "set_by_handle parity & epochs".into(),
        entities: BTreeMap::from([
            (
                ENT_A.into(),
                EntityDef {
                    label: "Alpha".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_UI.into(), json!(UiStub(1))),
                        (COMP_AUDIO.into(), json!(AudioStub(10))),
                        (COMP_PLAIN.into(), json!(PlainStub(1.0))),
                    ]),
                },
            ),
            (
                ENT_B.into(),
                EntityDef {
                    label: "Beta".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        // COMP_UI intentionally absent on ENT_B to test insert_by_handle fallback.
                        (COMP_AUDIO.into(), json!(AudioStub(20))),
                    ]),
                },
            ),
        ]),
    };

    let build = |use_handle: bool, parallel_enabled: bool| -> Engine {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
        b.register_component::<UiStub>(COMP_UI, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<AudioStub>(COMP_AUDIO, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<PlainStub>(COMP_PLAIN, json!({}), |v| {
            if v.0.is_finite() {
                Ok(())
            } else {
                Err("PlainStub must be finite".into())
            }
        })
        .unwrap();

        if use_handle {
            b.add_parallel_write_system(
                SystemDescriptor::new("w0_ui")
                    .reads(ENTITIES)
                    .writes(COMP_UI),
                |w, _, out| {
                    let h_a = w.entity_handle(ENT_A)?.unwrap();
                    let h_b = w.entity_handle(ENT_B)?.unwrap();
                    let cur_a = w.get_by_handle::<UiStub>(h_a)?.unwrap().0;
                    let cur_b = w.get_by_handle::<UiStub>(h_b)?.map_or(0, |v| v.0);
                    out.set_by_handle(h_a, UiStub(cur_a + 1))?;
                    out.set_by_handle(h_b, UiStub(cur_b + 5))?;
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("w1_audio")
                    .reads(ENTITIES)
                    .writes(COMP_AUDIO),
                |w, _, out| {
                    let updates: Vec<(EntityHandle, AudioStub)> = w
                        .iter_handles::<AudioStub>()?
                        .map(|(h, a)| (h, AudioStub(a.0 + 3)))
                        .collect();
                    out.set_components_by_handle(updates)
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("w2_plain")
                    .reads(ENTITIES)
                    .writes(COMP_PLAIN),
                |w, _, out| {
                    let h_a = w.entity_handle(ENT_A)?.unwrap();
                    let cur = w.get_by_handle::<PlainStub>(h_a)?.unwrap().0;
                    out.set_by_handle(h_a, PlainStub(cur + 0.5))
                },
            )
            .unwrap();
        } else {
            b.add_parallel_write_system(
                SystemDescriptor::new("w0_ui")
                    .reads(ENTITIES)
                    .writes(COMP_UI),
                |w, _, out| {
                    let cur_a = w.get::<UiStub>(ENT_A)?.unwrap().0;
                    let cur_b = w.get::<UiStub>(ENT_B)?.map_or(0, |v| v.0);
                    out.set_component(ENT_A, UiStub(cur_a + 1))?;
                    out.set_component(ENT_B, UiStub(cur_b + 5))?;
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("w1_audio")
                    .reads(ENTITIES)
                    .writes(COMP_AUDIO),
                |w, _, out| {
                    let updates: Vec<(String, AudioStub)> = w
                        .iter::<AudioStub>()?
                        .map(|(id, a)| (id.to_owned(), AudioStub(a.0 + 3)))
                        .collect();
                    out.set_components(updates)
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("w2_plain")
                    .reads(ENTITIES)
                    .writes(COMP_PLAIN),
                |w, _, out| {
                    let cur = w.get::<PlainStub>(ENT_A)?.unwrap().0;
                    out.set_component(ENT_A, PlainStub(cur + 0.5))
                },
            )
            .unwrap();
        }
        b.build(scene.clone(), 17).unwrap()
    };

    let mut by_handle = build(true, true);
    let mut by_string = build(false, false);

    // Tick 0 inserts COMP_UI on ENT_B (fallback path) and updates existing components in place.
    let topo0 = by_handle.world().topology_epoch();
    let asset0 = by_handle.world().asset_ref_epoch();
    let ui0 = by_handle.world().ui_mutation_epoch();
    let audio0 = by_handle.world().audio_mutation_epoch();

    by_handle.step(InputState::default()).unwrap();
    by_string.step(InputState::default()).unwrap();

    assert!(
        by_handle.world().topology_epoch() > topo0,
        "absent component fallback must bump topology_epoch"
    );
    assert!(by_handle.world().asset_ref_epoch() > asset0);
    assert!(by_handle.world().ui_mutation_epoch() > ui0);
    assert!(by_handle.world().audio_mutation_epoch() > audio0);
    assert_eq!(
        by_handle.state_hash().unwrap(),
        by_string.state_hash().unwrap()
    );
    assert_eq!(
        by_handle.checkpoint().unwrap(),
        by_string.checkpoint().unwrap()
    );

    // Subsequent ticks update ONLY existing components in-place: topology_epoch stays constant,
    // while tick_dirty and fine-grained component epochs advance cleanly every tick.
    for tick in 1..6 {
        let topo_before = by_handle.world().topology_epoch();
        let asset_before = by_handle.world().asset_ref_epoch();
        let ui_before = by_handle.world().ui_mutation_epoch();
        let audio_before = by_handle.world().audio_mutation_epoch();

        by_handle.step(InputState::default()).unwrap();
        by_string.step(InputState::default()).unwrap();

        assert_eq!(
            by_handle.world().topology_epoch(),
            topo_before,
            "in-place set_by_handle must not bump topology_epoch at tick {tick}"
        );
        assert!(by_handle.world().asset_ref_epoch() > asset_before);
        assert!(by_handle.world().ui_mutation_epoch() > ui_before);
        assert!(by_handle.world().audio_mutation_epoch() > audio_before);
        assert!(
            by_handle.last_tick_dirty_stats().dirty_entities >= 2,
            "in-place set_by_handle must mark tick_dirty handles"
        );
        assert_eq!(
            by_handle.state_hash().unwrap(),
            by_string.state_hash().unwrap(),
            "canonical state_hash mismatch at tick {tick}"
        );
        assert_eq!(
            by_handle.checkpoint().unwrap(),
            by_string.checkpoint().unwrap()
        );
    }

    // Undeclared write via set_by_handle / set_components_by_handle latches violation even if ignored.
    for batch in [false, true] {
        let mut b = EngineBuilder::new();
        b.register_component::<UiStub>(COMP_UI, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<AudioStub>(COMP_AUDIO, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<PlainStub>(COMP_PLAIN, json!({}), |_| Ok(()))
            .unwrap();
        let run: ParallelWriteSystemFn = if batch {
            |w, _, out| {
                let h = w.entity_handle(ENT_A)?.unwrap();
                let _ignored = out.set_components_by_handle(vec![(h, AudioStub(99))]);
                Ok(())
            }
        } else {
            |w, _, out| {
                let h = w.entity_handle(ENT_A)?.unwrap();
                let _ignored = out.set_by_handle(h, AudioStub(99));
                Ok(())
            }
        };
        b.add_parallel_write_system(
            SystemDescriptor::new("sneaky_handle")
                .reads(ENTITIES)
                .writes(COMP_UI),
            run,
        )
        .unwrap();
        let mut engine = b.build(scene.clone(), 5).unwrap();
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("undeclared write"), "batch={batch}: {err}");
    }

    // Step-end validation catches non-finite values written in-place via set_by_handle.
    let mut b = EngineBuilder::new();
    b.register_component::<UiStub>(COMP_UI, json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<AudioStub>(COMP_AUDIO, json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<PlainStub>(COMP_PLAIN, json!({}), |v| {
        if v.0.is_finite() {
            Ok(())
        } else {
            Err("PlainStub must be finite".into())
        }
    })
    .unwrap();
    b.add_parallel_write_system(
        SystemDescriptor::new("write_nan")
            .reads(ENTITIES)
            .writes(COMP_PLAIN),
        |w, _, out| {
            let h = w.entity_handle(ENT_A)?.unwrap();
            out.set_by_handle(h, PlainStub(f32::NAN))
        },
    )
    .unwrap();
    let mut engine = b.build(scene, 5).unwrap();
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(
        err.contains("finite") || err.contains(COMP_PLAIN),
        "expected step-end validation failure on NaN, got: {err}"
    );
}

#[test]
fn retained_typed_write_slabs_preserve_order_capacity_and_disjoint_wave_parity() {
    const SCENE_ID: &str = "ec000000-0000-4000-8000-000000000000";
    const ENT_A: &str = "ec000000-0000-4000-8000-000000000001";
    const ENT_B: &str = "ec000000-0000-4000-8000-000000000002";
    const COMP_X: &str = "test.slab_x@1";
    const COMP_Y: &str = "test.slab_y@1";
    const COMP_OPT: &str = "test.slab_opt@1";
    const RES_ACC: &str = "test.slab_res@1";

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct SlabX(i64);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct SlabY(i64);
    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct SlabOpt(i64);
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct SlabRes(i64);

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Retained typed slab wave test".into(),
        entities: BTreeMap::from([
            (
                ENT_A.into(),
                EntityDef {
                    label: "A".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(SlabX(1))),
                        (COMP_Y.into(), json!(SlabY(10))),
                        (COMP_OPT.into(), json!(SlabOpt(5))),
                    ]),
                },
            ),
            (
                ENT_B.into(),
                EntityDef {
                    label: "B".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(SlabX(2))),
                        (COMP_Y.into(), json!(SlabY(20))),
                    ]),
                },
            ),
        ]),
    };

    let build = |parallel: bool| {
        let mut b = EngineBuilder::new().with_parallel_systems(parallel);
        b.register_component::<SlabX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<SlabY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<SlabOpt>(COMP_OPT, json!({}), |_| Ok(()))
            .unwrap();
        b.register_resource(RES_ACC, SlabRes::default(), |_| Ok(()))
            .unwrap();
        // Wave system 0: dense handle writes into ComponentHandleSlab<SlabX>.
        b.add_parallel_write_system(
            SystemDescriptor::new("slab.x")
                .reads(ENTITIES)
                .writes(COMP_X),
            |w, ctx, out| {
                for (h, x) in w.iter_handles::<SlabX>()? {
                    out.set_by_handle(h, SlabX(x.0 + ctx.tick as i64 + 1))?;
                }
                Ok(())
            },
        )
        .unwrap();
        // Wave system 1: disjoint handle writes into ComponentHandleSlab<SlabY> + ResourceWriteSlab<SlabRes>.
        b.add_parallel_write_system(
            SystemDescriptor::new("slab.y_and_res")
                .reads(ENTITIES)
                .writes(COMP_Y)
                .writes(RES_ACC),
            |w, ctx, out| {
                let mut sum = w.resource::<SlabRes>()?.unwrap().0;
                for (h, y) in w.iter_handles::<SlabY>()? {
                    let next = y.0 + 3;
                    sum += next;
                    out.set_by_handle(h, SlabY(next))?;
                }
                out.set_resource(SlabRes(sum + ctx.tick as i64))?;
                Ok(())
            },
        )
        .unwrap();
        // Wave system 2: interleaved set + remove + re-set on the same component verifies strict op ordering.
        b.add_parallel_write_system(
            SystemDescriptor::new("slab.interleaved")
                .reads(ENTITIES)
                .writes(COMP_OPT),
            |w, ctx, out| {
                if ctx.tick % 2 == 0 {
                    out.set_component(ENT_A, SlabOpt(100))?;
                    out.remove_component::<SlabOpt>(ENT_A)?;
                    out.set_component(ENT_A, SlabOpt(ctx.tick as i64 + 7))?;
                } else {
                    out.set_component(ENT_A, SlabOpt(999))?;
                    out.remove_component::<SlabOpt>(ENT_A)?;
                }
                let _ = w.entity_handle(ENT_A)?;
                Ok(())
            },
        )
        .unwrap();
        b.build(scene.clone(), 13).unwrap()
    };

    let mut seq = build(false);
    let mut par = build(true);
    let mut caps_tick2 = None;
    for tick in 0..16 {
        seq.step(InputState::default()).unwrap();
        par.step(InputState::default()).unwrap();
        assert_eq!(
            seq.state_hash().unwrap(),
            par.state_hash().unwrap(),
            "slab wave parity diverged at tick {tick}"
        );
        if tick % 2 == 0 {
            assert_eq!(
                par.world().get::<SlabOpt>(ENT_A),
                Some(&SlabOpt(tick as i64 + 7))
            );
        } else {
            assert_eq!(par.world().get::<SlabOpt>(ENT_A), None);
        }
        if tick == 2 {
            caps_tick2 = Some(par.parallel_wave_scratch_caps());
        }
    }
    // Retained slab capacities warmed by tick 2 remain stable through tick 15.
    let early = caps_tick2.unwrap();
    let late = par.parallel_wave_scratch_caps();
    assert_eq!(early, late);
    // Topologically sorted order is alphabetical for independent systems:
    // ["slab.interleaved" (2 slabs), "slab.x" (1 slab), "slab.y_and_res" (2 slabs)].
    let mut slab_counts = par.parallel_wave_slab_counts();
    slab_counts.sort_unstable();
    assert_eq!(slab_counts, vec![1, 2, 2]);
}
