//! Release benchmark for steady-state `FastSnapshotRing` capture/restore,
//! 2,000-entity incremental `DirtyRows` vs `PerTick` `presentation_ref()`,
//! and incremental `state_hash()` / `fast_state_hash()`.

#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{
    EngineBuilder, FastSnapshotRing, InputState, PresentationMode, SystemDescriptor, Transform,
    ValidationPolicy,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::{collections::BTreeMap, hint::black_box, time::Instant};

const TOTAL_ENTITIES: usize = 2_000;
const MOVING_ENTITIES: usize = 20; // 1% moving per tick

fn uuid(i: usize) -> String {
    format!("d4000000-0000-4000-8000-{:012}", i + 1)
}

fn build_arena_scene() -> Scene {
    let mesh_hash = "a".repeat(64);
    let mut entities = BTreeMap::new();
    for i in 0..TOTAL_ENTITIES {
        entities.insert(
            uuid(i),
            EntityDef {
                label: format!("Arena_{i:04}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.to_owned(),
                        json!(Transform {
                            translation: [(i % 50) as f32 * 2.0, 0.0, (i / 50) as f32 * 2.0],
                            ..Default::default()
                        }),
                    ),
                    ("engine.mesh@1".to_owned(), json!({"asset": mesh_hash})),
                    (
                        "engine.material@1".to_owned(),
                        json!({
                            "color": [0.4, 0.5, 0.6],
                            "roughness": 0.45,
                            "metallic": 0.15
                        }),
                    ),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "d4000000-0000-4000-8000-000000000000".into(),
        label: "Arena 2000 1pct Moving".into(),
        entities,
    }
}

fn move_20_entities(
    world: &mut engine_core::EngineWorld,
    ctx: &engine_core::TickContext,
) -> Result<(), String> {
    let phase = (ctx.tick as f32) * 0.0625;
    for idx in 0..MOVING_ENTITIES {
        let handle = world.handles()[idx];
        if let Some(t) = world.get_mut_by_handle::<Transform>(handle) {
            t.translation[0] += 0.25;
            t.translation[1] = phase + idx as f32 * 0.01;
        }
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let scene = build_arena_scene();
    let mut builder = EngineBuilder::new();
    builder.add_system(SystemDescriptor::new("move_20"), move_20_entities)?;

    // 1. Steady-state FastSnapshotRing capture & restore (2,000 entities, 20 moving, DirtyRows).
    let mut engine = builder.clone().build(scene.clone(), 42)?;
    engine.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;
    let mut ring = FastSnapshotRing::new(16);
    for _ in 0..24 {
        engine.step(InputState::default())?;
        ring.capture(&engine)?;
    }

    let iters = 100usize;
    let mut cap_ns = 0u128;
    let mut cap_allocs = 0usize;
    let mut cap_bytes = 0usize;
    for _ in 0..iters {
        engine.step(InputState::default())?;
        let t0 = Instant::now();
        let (res, calls, bytes) = allocation_counter::measure(|| ring.capture(&engine));
        cap_ns += t0.elapsed().as_nanos();
        res?;
        cap_allocs += calls;
        cap_bytes += bytes;
    }
    let capture_us = cap_ns as f64 / 1_000.0 / iters as f64;

    // Measure steady-state 4-tick rollback restore with DirtyRows presentation enabled
    // (both with per-tick capture AND after 4 uncaptured steps).
    let target_tick = ring.latest().unwrap().tick() - 4;
    let expected_hash = {
        let mut verify = builder.clone().build(scene.clone(), 42)?;
        verify.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;
        while verify.tick() < target_tick {
            verify.step(InputState::default())?;
        }
        verify.state_hash()?
    };

    let rb_iters = 40usize;
    let mut rb_dirty_ns = 0u128;
    let mut rb_dirty_allocs = 0usize;
    let mut rb_dirty_bytes = 0usize;
    for _ in 0..rb_iters {
        ring.rewind_to(&mut engine, target_tick)?;
        for _ in 0..4 {
            engine.step(InputState::default())?;
            ring.capture(&engine)?;
        }
        let t0 = Instant::now();
        let (res, calls, bytes) =
            allocation_counter::measure(|| ring.restore_tick(&mut engine, target_tick));
        rb_dirty_ns += t0.elapsed().as_nanos();
        res?;
        rb_dirty_allocs += calls;
        rb_dirty_bytes += bytes;
    }
    assert_eq!(engine.state_hash()?, expected_hash);
    assert_eq!(
        engine.presentation_ref(),
        engine.world().presentation()?.as_slice()
    );
    let restore_dirty_us = rb_dirty_ns as f64 / 1_000.0 / rb_iters as f64;

    let mut rb_uncaptured_ns = 0u128;
    let mut rb_uncaptured_allocs = 0usize;
    let mut rb_uncaptured_bytes = 0usize;
    for _ in 0..rb_iters {
        ring.restore_tick(&mut engine, target_tick)?;
        for _ in 0..4 {
            engine.step(InputState::default())?;
        }
        let t0 = Instant::now();
        let (res, calls, bytes) =
            allocation_counter::measure(|| ring.restore_tick(&mut engine, target_tick));
        rb_uncaptured_ns += t0.elapsed().as_nanos();
        res?;
        rb_uncaptured_allocs += calls;
        rb_uncaptured_bytes += bytes;
    }
    assert_eq!(engine.state_hash()?, expected_hash);
    assert_eq!(
        engine.presentation_ref(),
        engine.world().presentation()?.as_slice()
    );
    let restore_uncaptured_us = rb_uncaptured_ns as f64 / 1_000.0 / rb_iters as f64;

    // Measure headless rollback restore (PresentationMode::Disabled).
    let mut headless = builder.clone().build(scene.clone(), 42)?;
    headless.set_presentation_mode(PresentationMode::Disabled);
    headless.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;
    let mut headless_ring = FastSnapshotRing::new(16);
    for _ in 0..24 {
        headless.step(InputState::default())?;
        headless_ring.capture(&headless)?;
    }
    let h_target = headless_ring.latest().unwrap().tick() - 4;
    let mut rb_headless_ns = 0u128;
    let mut rb_headless_allocs = 0usize;
    let mut rb_headless_bytes = 0usize;
    for _ in 0..rb_iters {
        headless_ring.rewind_to(&mut headless, h_target)?;
        for _ in 0..4 {
            headless.step(InputState::default())?;
            headless_ring.capture(&headless)?;
        }
        let t0 = Instant::now();
        let (res, calls, bytes) =
            allocation_counter::measure(|| headless_ring.restore_tick(&mut headless, h_target));
        rb_headless_ns += t0.elapsed().as_nanos();
        res?;
        rb_headless_allocs += calls;
        rb_headless_bytes += bytes;
    }
    let restore_headless_us = rb_headless_ns as f64 / 1_000.0 / rb_iters as f64;

    // 2. 2,000-entity incremental DirtyRows vs PerTick presentation_ref().
    let mut dirty_engine = builder.clone().build(scene.clone(), 7)?;
    dirty_engine.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;
    let mut per_tick_engine = builder.build(scene, 7)?;
    per_tick_engine.set_presentation_mode(PresentationMode::PerTick);
    per_tick_engine.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;
    for _ in 0..8 {
        dirty_engine.step(InputState::default())?;
        per_tick_engine.step(InputState::default())?;
    }

    let pres_iters = 80usize;
    let t0 = Instant::now();
    let (res, dirty_allocs, dirty_bytes) = allocation_counter::measure(|| -> Result<(), String> {
        for _ in 0..pres_iters {
            dirty_engine.step(InputState::default())?;
            black_box(dirty_engine.presentation_ref().len());
        }
        Ok(())
    });
    res?;
    let dirty_us = t0.elapsed().as_secs_f64() * 1e6 / pres_iters as f64;

    let t0 = Instant::now();
    for _ in 0..pres_iters {
        per_tick_engine.step(InputState::default())?;
        black_box(per_tick_engine.presentation_ref().len());
    }
    let per_tick_us = t0.elapsed().as_secs_f64() * 1e6 / pres_iters as f64;
    assert_eq!(
        dirty_engine.presentation_ref(),
        per_tick_engine.presentation_ref()
    );

    // 3. 2,000-entity incremental state_hash() & fast_state_hash().
    let _ = dirty_engine.state_hash()?;
    let _ = dirty_engine.fast_state_hash()?;
    let hash_iters = 50usize;
    let mut fast_hash_ns = 0u128;
    let mut fast_hash_allocs = 0usize;
    let mut state_hash_ns = 0u128;
    let mut state_hash_allocs = 0usize;
    for _ in 0..hash_iters {
        dirty_engine.step(InputState::default())?;
        let t0 = Instant::now();
        let (fh, fa, _) = allocation_counter::measure(|| dirty_engine.fast_state_hash());
        fast_hash_ns += t0.elapsed().as_nanos();
        black_box(fh?);
        fast_hash_allocs += fa;

        let t1 = Instant::now();
        let (sh, sa, _) = allocation_counter::measure(|| dirty_engine.state_hash());
        state_hash_ns += t1.elapsed().as_nanos();
        black_box(sh?);
        state_hash_allocs += sa;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "entities": TOTAL_ENTITIES,
            "moving_per_tick": MOVING_ENTITIES,
            "fast_snapshot_ring_capture": {
                "us_per_op": capture_us,
                "alloc_calls_per_op": cap_allocs / iters,
                "alloc_bytes_per_op": cap_bytes / iters,
            },
            "fast_restore_dirty_rows": {
                "us_per_op": restore_dirty_us,
                "alloc_calls_per_op": rb_dirty_allocs / rb_iters,
                "alloc_bytes_per_op": rb_dirty_bytes / rb_iters,
            },
            "fast_restore_dirty_rows_uncaptured_4tick_gap": {
                "us_per_op": restore_uncaptured_us,
                "alloc_calls_per_op": rb_uncaptured_allocs / rb_iters,
                "alloc_bytes_per_op": rb_uncaptured_bytes / rb_iters,
            },
            "fast_restore_headless": {
                "us_per_op": restore_headless_us,
                "alloc_calls_per_op": rb_headless_allocs / rb_iters,
                "alloc_bytes_per_op": rb_headless_bytes / rb_iters,
            },
            "presentation_2000_1pct_moving": {
                "dirty_rows_us_per_frame": dirty_us,
                "dirty_rows_alloc_calls_per_frame": dirty_allocs / pres_iters,
                "dirty_rows_alloc_bytes_per_frame": dirty_bytes / pres_iters,
                "per_tick_us_per_frame": per_tick_us,
                "speedup_vs_per_tick": per_tick_us / dirty_us,
            },
            "incremental_hashing_2000_1pct_moving": {
                "fast_state_hash_us_per_tick": fast_hash_ns as f64 / 1_000.0 / hash_iters as f64,
                "fast_state_hash_alloc_calls_per_tick": fast_hash_allocs / hash_iters,
                "state_hash_us_per_tick": state_hash_ns as f64 / 1_000.0 / hash_iters as f64,
                "state_hash_alloc_calls_per_tick": state_hash_allocs / hash_iters,
            }
        }))
        .unwrap()
    );
    Ok(())
}
