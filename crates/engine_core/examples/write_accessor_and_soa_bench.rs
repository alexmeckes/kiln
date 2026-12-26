//! Release benchmark comparing:
//! 1. `ComponentWriteAccessor<T>` vs `EngineWorld::get_mut_by_handle<T>` vs `EngineWorld::get_mut<T>`
//!    across 2,000 moving entities (with bit-exact `state_hash()` verification).
//! 2. Hot/Cold SoA `OnDemandPresentation` (hot-only multi-tick stepping vs lazy `presentation_ref()`
//!    materialization vs `PerTick` full rebuild) with exact hot/cold parity verification.

#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{
    EngineBuilder, EngineWorld, InputState, PresentationMode, SystemDescriptor, TickContext,
    Transform, ValidationPolicy,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::{collections::BTreeMap, hint::black_box, time::Instant};

const TOTAL_ENTITIES: usize = 2_000;
const WARMUP_TICKS: usize = 16;
const MEASURED_TICKS: usize = 200;

fn uuid(i: usize) -> String {
    format!("e6000000-0000-4000-8000-{:012}", i + 1)
}

fn build_scene() -> Scene {
    let mesh_hash = "b".repeat(64);
    let mut entities = BTreeMap::new();
    for i in 0..TOTAL_ENTITIES {
        entities.insert(
            uuid(i),
            EntityDef {
                label: format!("Unit_{i:04}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.to_owned(),
                        json!(Transform {
                            translation: [(i % 50) as f32 * 1.5, 0.0, (i / 50) as f32 * 1.5],
                            ..Default::default()
                        }),
                    ),
                    ("engine.mesh@1".to_owned(), json!({"asset": mesh_hash})),
                    (
                        "engine.material@1".to_owned(),
                        json!({
                            "color": [0.3, 0.6, 0.8],
                            "roughness": 0.5,
                            "metallic": 0.1
                        }),
                    ),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "e6000000-0000-4000-8000-000000000000".into(),
        label: "WriteAccessor & SoA Presentation Benchmark".into(),
        entities,
    }
}

fn move_via_accessor(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let step = ctx.tick as f32 * 0.015625;
    let handles: Vec<_> = world.handles().to_vec();
    let mut writer = world.component_write_accessor::<Transform>();
    for (idx, handle) in handles.into_iter().enumerate() {
        if let Some(t) = writer.get_mut(handle) {
            t.translation[0] += 0.125;
            t.translation[1] = step + (idx as f32) * 0.001;
        }
    }
    Ok(())
}

fn move_via_handle(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let step = ctx.tick as f32 * 0.015625;
    for idx in 0..world.entity_count() {
        let handle = world.handles()[idx];
        if let Some(t) = world.get_mut_by_handle::<Transform>(handle) {
            t.translation[0] += 0.125;
            t.translation[1] = step + (idx as f32) * 0.001;
        }
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let scene = build_scene();

    // 1. Pure write-loop microbenchmark: get_mut(id) vs get_mut_by_handle vs ComponentWriteAccessor.
    let ids: Vec<String> = (0..TOTAL_ENTITIES).map(uuid).collect();
    let mut engine_a = EngineBuilder::new().build(scene.clone(), 42)?;
    let mut engine_b = EngineBuilder::new().build(scene.clone(), 42)?;
    let mut engine_c = EngineBuilder::new().build(scene.clone(), 42)?;

    let handles_a: Vec<_> = engine_a.world().handles().to_vec();
    let handles_b: Vec<_> = engine_b.world().handles().to_vec();

    // Warmup & measure via edited_candidate (pure ECS write cost, zero presentation/validation).
    let mut uuid_us = 0.0;
    let mut handle_us = 0.0;
    let mut accessor_us = 0.0;
    let mut accessor_allocs = 0usize;

    engine_c = engine_c.edited_candidate(|world| {
        for pass in 0..(WARMUP_TICKS + MEASURED_TICKS) {
            let phase = pass as f32 * 0.015625;
            let t0 = Instant::now();
            for (idx, id) in ids.iter().enumerate() {
                if let Some(t) = world.get_mut::<Transform>(id) {
                    t.translation[0] += 0.125;
                    t.translation[1] = phase + (idx as f32) * 0.001;
                }
            }
            if pass >= WARMUP_TICKS {
                uuid_us += t0.elapsed().as_secs_f64() * 1e6;
            }
        }
        Ok(())
    })?;

    engine_b = engine_b.edited_candidate(|world| {
        for pass in 0..(WARMUP_TICKS + MEASURED_TICKS) {
            let phase = pass as f32 * 0.015625;
            let t0 = Instant::now();
            for (idx, &handle) in handles_b.iter().enumerate() {
                if let Some(t) = world.get_mut_by_handle::<Transform>(handle) {
                    t.translation[0] += 0.125;
                    t.translation[1] = phase + (idx as f32) * 0.001;
                }
            }
            if pass >= WARMUP_TICKS {
                handle_us += t0.elapsed().as_secs_f64() * 1e6;
            }
        }
        Ok(())
    })?;

    engine_a = engine_a.edited_candidate(|world| {
        for pass in 0..(WARMUP_TICKS + MEASURED_TICKS) {
            let phase = pass as f32 * 0.015625;
            let t0 = Instant::now();
            let (_, allocs, _) = allocation_counter::measure(|| {
                let mut writer = world.component_write_accessor::<Transform>();
                for (idx, &handle) in handles_a.iter().enumerate() {
                    if let Some(t) = writer.get_mut(handle) {
                        t.translation[0] += 0.125;
                        t.translation[1] = phase + (idx as f32) * 0.001;
                    }
                }
            });
            if pass >= WARMUP_TICKS {
                accessor_us += t0.elapsed().as_secs_f64() * 1e6;
                accessor_allocs += allocs;
            }
        }
        Ok(())
    })?;

    assert_eq!(engine_a.state_hash()?, engine_b.state_hash()?);
    assert_eq!(engine_a.state_hash()?, engine_c.state_hash()?);

    // 2. End-to-end Hot/Cold SoA OnDemandPresentation benchmark (2,000 moving entities).
    let mut b_soa = EngineBuilder::new();
    b_soa.add_system(SystemDescriptor::new("move"), move_via_accessor)?;
    let mut b_ref = EngineBuilder::new();
    b_ref.add_system(SystemDescriptor::new("move"), move_via_handle)?;

    let mut hot_only = b_soa.clone().build(scene.clone(), 7)?;
    hot_only.set_presentation_mode(PresentationMode::DirtyRows);
    hot_only.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;

    let mut lazy_mat = b_soa.build(scene.clone(), 7)?;
    lazy_mat.set_presentation_mode(PresentationMode::DirtyRows);
    lazy_mat.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;

    let mut per_tick = b_ref.build(scene, 7)?;
    per_tick.set_presentation_mode(PresentationMode::PerTick);
    per_tick.set_validation_policy(ValidationPolicy::Periodic { every: 600 })?;

    for _ in 0..WARMUP_TICKS {
        hot_only.step(InputState::default())?;
        lazy_mat.step(InputState::default())?;
        black_box(lazy_mat.presentation_ref().len());
        per_tick.step(InputState::default())?;
        black_box(per_tick.presentation_ref().len());
    }

    let t0 = Instant::now();
    for _ in 0..MEASURED_TICKS {
        hot_only.step(InputState::default())?;
        black_box(hot_only.presentation_hot_world_matrices().len());
    }
    let hot_only_us = t0.elapsed().as_secs_f64() * 1e6 / MEASURED_TICKS as f64;

    let t0 = Instant::now();
    for _ in 0..MEASURED_TICKS {
        lazy_mat.step(InputState::default())?;
        black_box(lazy_mat.presentation_ref().len());
    }
    let lazy_mat_us = t0.elapsed().as_secs_f64() * 1e6 / MEASURED_TICKS as f64;

    let t0 = Instant::now();
    for _ in 0..MEASURED_TICKS {
        per_tick.step(InputState::default())?;
        black_box(per_tick.presentation_ref().len());
    }
    let per_tick_us = t0.elapsed().as_secs_f64() * 1e6 / MEASURED_TICKS as f64;

    assert_eq!(hot_only.state_hash()?, per_tick.state_hash()?);
    assert_eq!(hot_only.presentation_ref(), per_tick.presentation_ref());
    assert_eq!(lazy_mat.presentation_ref(), per_tick.presentation_ref());

    let uuid_per_tick = uuid_us / MEASURED_TICKS as f64;
    let handle_per_tick = handle_us / MEASURED_TICKS as f64;
    let accessor_per_tick = accessor_us / MEASURED_TICKS as f64;

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "entities": TOTAL_ENTITIES,
            "write_2000_transforms_us": {
                "get_mut_uuid": uuid_per_tick,
                "get_mut_by_handle": handle_per_tick,
                "component_write_accessor": accessor_per_tick,
                "accessor_steady_allocs": accessor_allocs,
                "speedup_vs_handle": handle_per_tick / accessor_per_tick,
                "speedup_vs_uuid": uuid_per_tick / accessor_per_tick,
            },
            "presentation_2000_all_moving_us": {
                "soa_hot_only_per_tick": hot_only_us,
                "soa_lazy_presentation_ref_per_tick": lazy_mat_us,
                "per_tick_rebuild": per_tick_us,
                "hot_only_speedup_vs_per_tick": per_tick_us / hot_only_us,
                "lazy_ref_speedup_vs_per_tick": per_tick_us / lazy_mat_us,
            }
        }))
        .unwrap()
    );
    Ok(())
}
