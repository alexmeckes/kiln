//! Zero-allocation steady-state regression tests for `Engine::step_reusing_input`,
//! `validate_changed`, `OnDemandPresentation` in-place row/modifier reuse, and
//! `FastSnapshot` static-column sharing.
use super::*;
use crate::entity_lifecycle::staging_bench::count_thread_allocs;
use crate::time::{PausePolicy, TimeDomain, TimePlugin};

const E_LIGHT: &str = "00000000-0000-4000-8000-000000000101";
const E_MAT: &str = "00000000-0000-4000-8000-000000000102";
const E_SPRITE: &str = "00000000-0000-4000-8000-000000000103";
const E_JOINT: &str = "00000000-0000-4000-8000-000000000104";
const E_SKINNED: &str = "00000000-0000-4000-8000-000000000105";
const CUSTOM_MOTION: &str = "test.custom_motion@1";
const STEP_COUNTER: &str = "test.step_counter@1";
const HOST_CHAN: &str = "engine.test_zero_alloc@1";
const TEX_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Custom component intentionally NOT opted into `enable_runtime_component_validation`,
/// verifying that `validate_changed` validates it via zero-DOM streaming wire checks.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomMotion {
    velocity: [f32; 3],
    phase: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepCounter {
    ticks: u64,
}

fn validate_custom_motion(m: &CustomMotion) -> Result<(), String> {
    if !m.velocity.iter().all(|v| v.is_finite() && v.abs() <= 1000.) {
        return Err("velocity out of bounds".into());
    }
    Ok(())
}

fn validate_step_counter(c: &StepCounter) -> Result<(), String> {
    if c.ticks > MAX_TICK {
        return Err("ticks exceeded".into());
    }
    Ok(())
}

fn host_handler(
    _world: &mut EngineWorld,
    _boundary: &host_channels::HostBoundary,
    _messages: &[InputMessage],
) -> Result<(), String> {
    Ok(())
}

fn sprite_tint_modifier(_world: &EngineWorld, rows: &mut [RenderEntity]) -> Result<(), String> {
    for row in rows {
        if let Some(sprite) = row.sprite.as_deref_mut() {
            sprite.tint[0] = (sprite.tint[0] * 0.5 + 0.25).clamp(0.0, 1.0);
        }
    }
    Ok(())
}

fn tick_driver(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let phase = (ctx.tick % 60) as f32 / 60.0;
    if let Some(light) = world.get_mut::<Light>(E_LIGHT) {
        light.0.intensity = 1.0 + phase;
    }
    if let Some(mat) = world.get_mut::<Material>(E_MAT) {
        mat.emissive = [phase, 0.2, 0.1];
    }
    if let Some(sprite) = world.get_mut::<Sprite>(E_SPRITE) {
        sprite.tint[1] = phase;
    }
    if let Some(t) = world.get_mut::<Transform>(E_JOINT) {
        t.translation[0] = phase;
    }
    if let Some(m) = world.get_mut::<CustomMotion>(E_MAT) {
        m.velocity[0] = phase;
        m.phase = (ctx.tick & 0xff) as u32;
    }
    if let Some(counter) = world.resource_mut::<StepCounter>() {
        counter.ticks += 1;
    }
    Ok(())
}

fn build_test_engine(with_modifier: bool) -> Engine {
    let mut b = EngineBuilder::new();
    b.register_action("move", "Move", -1.0, 1.0).unwrap();
    b.enable_player_controls("pause").unwrap();
    b.register_host_channel(HOST_CHAN, host_handler).unwrap();
    TimePlugin {
        domains: vec![
            TimeDomain {
                name: "gameplay".into(),
                pause_policy: PausePolicy::FollowPlayer,
                scale: 1024,
            },
            TimeDomain {
                name: "ui".into(),
                pause_policy: PausePolicy::Independent,
                scale: 1024,
            },
        ],
    }
    .build(&mut b)
    .unwrap();
    b.register_component::<CustomMotion>(CUSTOM_MOTION, json!({}), validate_custom_motion)
        .unwrap();
    b.register_resource(STEP_COUNTER, StepCounter::default(), validate_step_counter)
        .unwrap();
    if with_modifier {
        b.add_scoped_presentation_modifier_when_present(
            "test.sprite_tint@1",
            PresentationModifierScope::RowLocal,
            "engine.sprite@1",
            sprite_tint_modifier,
        )
        .unwrap();
    }
    b.add_system(SystemDescriptor::new("test.driver"), tick_driver)
        .unwrap();

    let scene = Scene {
        schema_version: 1,
        id: "00000000-0000-4000-8000-000000000001".into(),
        label: "zero-alloc-test".into(),
        entities: BTreeMap::from([
            (
                E_LIGHT.into(),
                EntityDef {
                    label: "lamp".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!({"translation":[0,2,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                        ),
                        (
                            "engine.light@1".into(),
                            json!({"kind":"point","color":[1,0.9,0.8],"intensity":1.0,"range":8.0}),
                        ),
                    ]),
                },
            ),
            (
                E_MAT.into(),
                EntityDef {
                    label: "orb".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!({"translation":[1,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                        ),
                        (
                            "engine.shape@1".into(),
                            json!({"kind":"sphere","color":[1,1,1]}),
                        ),
                        (
                            "engine.material@1".into(),
                            json!({"color":[1,1,1],"roughness":0.4,"metallic":0.2,"emissive":[0.1,0.2,0.1],"clearcoat":0.5}),
                        ),
                        (CUSTOM_MOTION.into(), json!({"velocity":[0,0,0],"phase":0})),
                    ]),
                },
            ),
            (
                E_SPRITE.into(),
                EntityDef {
                    label: "hero".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!({"translation":[2,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                        ),
                        (
                            "engine.sprite@1".into(),
                            json!({"texture":TEX_HASH,"size":[1,1],"anchor":[0.5,0.5],"uv_rect":[0,0,1,1],"tint":[1,1,1,1],"layer":0,"filter":"nearest"}),
                        ),
                    ]),
                },
            ),
            (
                E_JOINT.into(),
                EntityDef {
                    label: "joint0".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                    )]),
                },
            ),
            (
                E_SKINNED.into(),
                EntityDef {
                    label: "character".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!({"translation":[3,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                        ),
                        (
                            "engine.mesh@1".into(),
                            json!({"asset":TEX_HASH,"node_index":0}),
                        ),
                        (
                            "engine.skin@1".into(),
                            json!({"skin_index":0,"joints":[E_JOINT]}),
                        ),
                    ]),
                },
            ),
        ]),
    };

    let mut engine = b.build(scene, 7).unwrap();
    engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    engine
}

#[test]
fn steady_state_periodic_step_disabled_presentation_is_zero_alloc() {
    let mut engine = build_test_engine(false);
    engine.set_presentation_mode(PresentationMode::Disabled);
    let mut input = InputState {
        actions: BTreeMap::from([("move".to_owned(), 1.0)]),
        messages: Vec::new(),
    };
    // Warm up tick 0 + steady-state scratch buffers (domain_before, resource_name_pool, tick_dirty).
    for _ in 0..4 {
        engine.step_reusing_input(&mut input).unwrap();
    }
    let (res, allocs, bytes) = count_thread_allocs(|| {
        for _ in 0..16 {
            engine.step_reusing_input(&mut input)?;
        }
        Ok::<(), String>(())
    });
    res.unwrap();
    assert_eq!(
        allocs, 0,
        "steady-state step_reusing_input must perform 0 heap allocations (saw {allocs} allocs, {bytes} bytes)"
    );
    assert_eq!(bytes, 0);
    // Verify ComponentCheck still reports touched resources accurately using pooled Strings.
    let check = engine.last_component_check();
    assert!(check.resources.iter().any(|r| r == STEP_COUNTER));
    assert!(check.resources.iter().any(|r| r == time::TIME_DOMAINS));
}

#[test]
fn steady_state_timed_step_reusing_input_and_ring_summary_are_zero_alloc_and_observation_only() {
    let mut plain = build_test_engine(false);
    plain.set_presentation_mode(PresentationMode::Disabled);
    let mut timed = build_test_engine(false);
    timed.set_presentation_mode(PresentationMode::Disabled);

    let mut plain_input = InputState {
        actions: BTreeMap::from([("move".to_owned(), 1.0)]),
        messages: Vec::new(),
    };
    let mut timed_input = plain_input.clone();
    let mut now_ms = 10.0_f64;
    let mut clock = || {
        now_ms += 0.125;
        now_ms
    };

    // Warm up tick 0 + steady-state scratch buffers on both engines.
    // Tick 0 starts with `world_swapped = true` so all 5 entities are counted dirty once.
    for _ in 0..4 {
        plain.step_reusing_input(&mut plain_input).unwrap();
        timed
            .step_timed_reusing_input(&mut timed_input, &mut clock)
            .unwrap();
    }
    assert_eq!(timed.tick_timing_ring().len(), 4);
    assert_eq!(timed.tick_timing_ring().summary().max_dirty_entities, 5);
    timed.tick_timing_ring_mut().clear();

    // Prove step_timed_reusing_input + TickTimingRing::summary perform 0 heap allocations.
    let (summary_res, allocs, bytes) = count_thread_allocs(|| {
        for _ in 0..16 {
            timed.step_timed_reusing_input(&mut timed_input, &mut clock)?;
        }
        Ok::<TickTimingSummary, String>(timed.tick_timing_ring().summary())
    });
    let summary = summary_res.unwrap();
    assert_eq!(
        allocs, 0,
        "steady-state step_timed_reusing_input + TickTimingRing::summary must perform 0 heap allocations (saw {allocs} allocs, {bytes} bytes)"
    );
    assert_eq!(bytes, 0);

    // Advance plain engine the same 16 ticks and verify strict observation-only parity.
    for _ in 0..16 {
        plain.step_reusing_input(&mut plain_input).unwrap();
    }
    assert_eq!(timed.tick(), plain.tick());
    assert_eq!(timed.state_hash().unwrap(), plain.state_hash().unwrap());
    assert_eq!(
        timed.fast_state_hash().unwrap(),
        plain.fast_state_hash().unwrap()
    );
    assert_eq!(timed.snapshot().unwrap(), plain.snapshot().unwrap());
    assert_eq!(timed.checkpoint().unwrap(), plain.checkpoint().unwrap());

    // Verify O(1) dirty stats & rolling summary accuracy across steady-state ticks.
    let dirty = timed.last_tick_dirty_stats();
    assert_eq!(dirty.dirty_entities, 4);
    assert_eq!(dirty.dirty_components, 5);
    assert_eq!(dirty.dirty_resources, 2);
    assert_eq!(dirty.structural_changes, 0);
    assert_eq!(dirty.entity_count, 5);

    assert_eq!(timed.tick_timing_ring().len(), 16);
    assert_eq!(summary.sample_count, 16);
    assert!(summary.p50_total_us > 0);
    assert!(summary.p95_total_us >= summary.p50_total_us);
    assert!(summary.p99_total_us >= summary.p95_total_us);
    assert!(summary.max_total_us >= summary.p99_total_us);
    assert!((summary.mean_dirty_entities - 4.0).abs() < 1e-9);
    assert_eq!(summary.p95_dirty_entities, 4);
    assert_eq!(summary.max_dirty_entities, 4);
    assert!((summary.mean_dirty_components - 5.0).abs() < 1e-9);
    assert_eq!(summary.max_dirty_components, 5);
    assert!((summary.dirty_ratio_p95 - 0.8).abs() < 1e-6);

    let latest = timed.tick_timing_ring().latest().unwrap();
    assert_eq!(latest.tick, timed.tick());
    assert!(latest.systems_us > 0);
    assert!(latest.validation_us > 0);
    assert!(latest.presentation_us > 0);
    assert!(latest.total_us >= latest.systems_us);
}

#[test]
fn presentation_in_place_updates_and_clones_are_zero_alloc() {
    let mut engine = build_test_engine(true);
    let mut input = InputState {
        actions: BTreeMap::from([("move".to_owned(), 1.0)]),
        messages: Vec::new(),
    };
    for _ in 0..4 {
        engine.step_reusing_input(&mut input).unwrap();
    }

    // Prepare reusable row slots for every heterogeneous entity (Light, MaterialFeatures,
    // Sprite, Joint, Skinned Mesh) and warm them up once.
    let mut slots: Vec<RenderEntity> = engine.presentation_ref().to_vec();
    let mut clones: Vec<RenderEntity> = slots.clone();
    for (slot, (id, meta)) in slots.iter_mut().zip(&engine.world.entities) {
        engine
            .world
            .update_presentation_row_in_place(id, meta, slot)
            .unwrap();
    }
    for (dst, src) in clones.iter_mut().zip(&slots) {
        crate::world_presentation::clone_render_entity_in_place(dst, src);
    }

    // Mutate live components and assert in-place refresh + in-place clone allocate 0 bytes.
    tick_driver(
        &mut engine.world,
        &TickContext {
            tick: 10,
            dt: 1.0 / 60.0,
            input: InputState::default(),
        },
    )
    .unwrap();
    let (res, allocs, bytes) = count_thread_allocs(|| {
        for (slot, (id, meta)) in slots.iter_mut().zip(&engine.world.entities) {
            engine
                .world
                .update_presentation_row_in_place(id, meta, slot)?;
        }
        for (dst, src) in clones.iter_mut().zip(&slots) {
            crate::world_presentation::clone_render_entity_in_place(dst, src);
        }
        Ok::<(), String>(())
    });
    res.unwrap();
    assert_eq!(
        allocs, 0,
        "in-place presentation row refresh & clone must perform 0 heap allocations (saw {allocs} allocs, {bytes} bytes)"
    );
    assert_eq!(bytes, 0);
    // Bit-identical parity against fresh `presentation_row` build.
    let expected = engine.world.base_presentation_rows().unwrap();
    assert_eq!(slots, expected);
    assert_eq!(clones, expected);
}

#[test]
fn fast_snapshot_caches_unchanged_columns_and_restores_same_tick_mutations() {
    let mut engine = build_test_engine(true);
    let mut input = InputState {
        actions: BTreeMap::from([("move".to_owned(), 1.0)]),
        messages: Vec::new(),
    };
    for _ in 0..5 {
        engine.step_reusing_input(&mut input).unwrap();
    }
    let snap_a = engine.fast_snapshot().unwrap();
    let hash_a = engine.state_hash().unwrap();
    let fast_hash_a = engine.fast_state_hash().unwrap();

    // Advance 5 ticks (mutating Light, Material, Sprite, Transform, CustomMotion; Mesh & Skin stay static).
    for _ in 0..5 {
        engine.step_reusing_input(&mut input).unwrap();
    }
    let hash_b = engine.state_hash().unwrap();
    assert_ne!(hash_a, hash_b);

    // Restore back to snap_a and verify exact hash parity.
    engine.fast_restore(&snap_a).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash_a);
    assert_eq!(engine.fast_state_hash().unwrap(), fast_hash_a);

    // Mutate a component directly on the SAME change_tick right after fast_restore,
    // then restore snap_a again to prove same-tick mutations are never skipped!
    engine.world.get_mut::<Material>(E_MAT).unwrap().emissive = [0.99, 0.88, 0.77];
    assert_ne!(engine.state_hash().unwrap(), hash_a);
    engine.fast_restore(&snap_a).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash_a);
    assert_eq!(engine.fast_state_hash().unwrap(), fast_hash_a);

    // Capture a fresh snapshot on the unchanged restored state: static columns must be
    // reused from cache (far fewer allocations than a cold snapshot on a fresh engine).
    let (snap_repeat, allocs_warm, _) = count_thread_allocs(|| engine.fast_snapshot().unwrap());
    engine.fast_restore(&snap_repeat).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash_a);
    assert_eq!(engine.fast_state_hash().unwrap(), fast_hash_a);
    // Warm snapshot with zero mutations only allocates small header containers (columns are Arc-shared).
    assert!(
        allocs_warm <= 24,
        "warm unchanged fast_snapshot should reuse Arc columns (saw {allocs_warm} allocs)"
    );
}

#[test]
fn entity_affine_presentation_pool_keeps_heterogeneous_direct_compute_zero_alloc() {
    let mut engine = build_test_engine(true);
    let mut input = InputState {
        actions: BTreeMap::from([("move".to_owned(), 1.0)]),
        messages: Vec::new(),
    };
    // Warm up several ticks so every heterogeneous entity (Light, MaterialFeatures,
    // Sprite, Joint, Skinned Mesh) has pooled base + published slots in `reuse_pool`.
    for _ in 0..6 {
        engine.step_reusing_input(&mut input).unwrap();
    }
    let expected = engine.world.presentation().unwrap();
    assert_eq!(engine.presentation_ref(), expected.as_slice());
    assert_eq!(engine.presentation_receipt().modifiers_run_last_step, 1);

    // Mutate all heterogeneous entities and verify the direct presentation compute path
    // itself performs 0 heap allocations (including gated RowLocal modifier staging).
    tick_driver(
        &mut engine.world,
        &TickContext {
            tick: 20,
            dt: 1.0 / 60.0,
            input: InputState::default(),
        },
    )
    .unwrap();
    engine.world.compute_dirty_values();
    let (res, allocs, bytes) = count_thread_allocs(|| {
        engine
            .presentation
            .direct_compute_for_test(&engine.world)
            .unwrap()
    });
    assert!(res, "heterogeneous dirty step must hit direct fast path");
    assert_eq!(
        allocs, 0,
        "entity-affine direct presentation compute must perform 0 allocs (saw {allocs} allocs, {bytes} bytes)"
    );
    assert_eq!(bytes, 0);
}

#[test]
fn fast_snapshot_ring_steady_state_capture_is_zero_alloc_and_delta_restore_is_bit_exact() {
    let mut builder = EngineBuilder::new();
    builder
        .add_system(
            SystemDescriptor::new("move_subset"),
            |world: &mut EngineWorld, ctx: &TickContext| {
                let phase = (ctx.tick as f32) * 0.125;
                for idx in 0..8 {
                    let h = world.handles()[idx];
                    if let Some(t) = world.get_mut_by_handle::<Transform>(h) {
                        t.translation[0] += 0.25 + idx as f32 * 0.01;
                        t.translation[1] = phase;
                    }
                }
                Ok(())
            },
        )
        .unwrap();

    let mesh_hash = "a".repeat(64);
    let mut entities = BTreeMap::new();
    for i in 0..128usize {
        entities.insert(
            format!("b1000000-0000-4000-8000-{:012}", i + 1),
            EntityDef {
                label: format!("Arena_{i:03}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.to_owned(),
                        json!(Transform {
                            translation: [(i % 16) as f32, 0.0, (i / 16) as f32],
                            ..Default::default()
                        }),
                    ),
                    ("engine.mesh@1".to_owned(), json!({"asset": mesh_hash})),
                    (
                        "engine.material@1".to_owned(),
                        json!({"color": [0.3, 0.5, 0.7], "roughness": 0.4, "metallic": 0.2}),
                    ),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "b1000000-0000-4000-8000-000000000000".into(),
        label: "FastSnapshotRingZeroAlloc".into(),
        entities,
    };
    let mut engine = builder.build(scene, 99).unwrap();
    engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 600 })
        .unwrap();

    let mut ring = FastSnapshotRing::new(8);
    let mut expected_hashes = BTreeMap::new();
    let mut expected_pres = BTreeMap::new();

    // Fill ring and warm up past initial keyframe eviction so all ring slots hold recycled Deltas.
    for _ in 0..18 {
        let tick = ring.capture(&engine).unwrap();
        expected_hashes.insert(tick, engine.state_hash().unwrap());
        expected_pres.insert(tick, engine.presentation_ref().to_vec());
        engine.step(InputState::default()).unwrap();
    }

    // Steady-state capture in a full ring must perform 0 heap allocations.
    let (res, allocs, bytes) = count_thread_allocs(|| ring.capture(&engine));
    res.unwrap();
    assert_eq!(
        allocs, 0,
        "steady-state FastSnapshotRing::capture must perform 0 allocs (saw {allocs} allocs, {bytes} bytes)"
    );
    assert_eq!(bytes, 0);

    // Measure across 8 consecutive step + capture cycles (counting only capture).
    let mut total_capture_allocs = 0u64;
    let mut total_capture_bytes = 0u64;
    for _ in 0..8 {
        engine.step(InputState::default()).unwrap();
        let (tick_res, c_allocs, c_bytes) = count_thread_allocs(|| ring.capture(&engine));
        let tick = tick_res.unwrap();
        total_capture_allocs += c_allocs;
        total_capture_bytes += c_bytes;
        expected_hashes.insert(tick, engine.state_hash().unwrap());
        expected_pres.insert(tick, engine.presentation_ref().to_vec());
    }
    assert_eq!(
        total_capture_allocs, 0,
        "8 consecutive steady-state FastSnapshotRing::capture calls must perform 0 allocs (saw {total_capture_allocs} allocs, {total_capture_bytes} bytes)"
    );
    assert_eq!(total_capture_bytes, 0);

    // Scrub backwards and forwards across delta snapshots with DirtyRows presentation active.
    let oldest = ring.oldest().unwrap().tick();
    let latest = ring.latest().unwrap().tick();
    for tick in [oldest, latest - 2, oldest + 1, latest] {
        ring.restore_tick(&mut engine, tick).unwrap();
        assert_eq!(engine.tick(), tick);
        assert_eq!(engine.state_hash().unwrap(), expected_hashes[&tick]);
        assert_eq!(
            engine.state_hash_uncached().unwrap(),
            expected_hashes[&tick]
        );
        assert_eq!(engine.presentation_ref(), expected_pres[&tick].as_slice());
        assert_eq!(
            engine.presentation_ref(),
            engine.world().presentation().unwrap().as_slice()
        );
    }

    // Rewind and resimulate forward to verify determinism and post-restore fast log tracking.
    let rewind_target = oldest + 2;
    ring.rewind_to(&mut engine, rewind_target).unwrap();
    for expected_tick in (rewind_target + 1)..=latest {
        engine.step(InputState::default()).unwrap();
        let captured = ring.capture(&engine).unwrap();
        assert_eq!(captured, expected_tick);
        assert_eq!(
            engine.state_hash().unwrap(),
            expected_hashes[&expected_tick]
        );
        assert_eq!(
            engine.presentation_ref(),
            expected_pres[&expected_tick].as_slice()
        );
    }
}

#[test]
fn steady_state_soa_presentation_and_write_accessor_are_zero_alloc() {
    let mut b = EngineBuilder::new();
    b.add_system(SystemDescriptor::new("soa.move"), |world, ctx| {
        let phase = (ctx.tick % 60) as f32 * 0.0625;
        let h0 = world.handles()[0];
        let h1 = world.handles()[1];
        world.with_component_writer::<Transform, _>(|w| {
            if let Some(t) = w.get_mut(h0) {
                t.translation[0] = phase;
            }
            if let Some(t) = w.get_mut(h1) {
                t.translation[1] = -phase;
            }
        });
        Ok(())
    })
    .unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "00000000-0000-4000-8000-000000000099".into(),
        label: "soa-zero-alloc".into(),
        entities: BTreeMap::from([
            (
                E_LIGHT.into(),
                EntityDef {
                    label: "a".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            ),
            (
                E_MAT.into(),
                EntityDef {
                    label: "b".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            ),
        ]),
    };
    let mut engine = b.build(scene, 3).unwrap();
    engine.set_presentation_mode(PresentationMode::Disabled);
    engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
        .unwrap();
    let mut input = InputState::default();
    for _ in 0..4 {
        engine.step_reusing_input(&mut input).unwrap();
    }
    // 1. Steady-state ComponentWriteAccessor<T> stepping performs 0 heap allocations.
    let (res, allocs, bytes) = count_thread_allocs(|| {
        for _ in 0..16 {
            engine.step_reusing_input(&mut input)?;
        }
        Ok::<(), String>(())
    });
    res.unwrap();
    assert_eq!(
        allocs, 0,
        "steady-state ComponentWriteAccessor step must perform 0 allocs (saw {allocs} allocs, {bytes} bytes)"
    );

    // 2. Steady-state Hot/Cold SoA getters + lazy presentation_ref() materialization perform 0 allocs.
    engine.set_presentation_mode(PresentationMode::DirtyRows);
    for _ in 0..4 {
        engine.step_reusing_input(&mut input).unwrap();
        let _ = engine.presentation_ref();
    }
    for _ in 0..8 {
        engine.step_reusing_input(&mut input).unwrap();
    }
    assert!(!engine.presentation.is_materialized());
    let (_, mat_allocs, mat_bytes) = count_thread_allocs(|| {
        let _ = engine.presentation_hot_world_matrices();
        let _ = engine.presentation_hot_trs();
        let _ = engine.presentation_hot_active();
        let _ = engine.presentation_ref();
    });
    assert_eq!(
        mat_allocs, 0,
        "lazy Hot/Cold SoA presentation_ref() materialization must perform 0 allocs (saw {mat_allocs} allocs, {mat_bytes} bytes)"
    );
    assert!(engine.presentation.is_materialized());
}
