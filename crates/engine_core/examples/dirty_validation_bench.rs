//! Release benchmark for O(dirty) steady-state `ValidationPolicy::Full` validation
//! and direct typed live validation of `Material` and `Mesh`.
//!
//! Covers two 2,000-entity 1%-moving worlds under `ValidationPolicy::Full`:
//! 1. `mixed_2000_transform_material_mesh_1pct_moving`:
//!    2,000 entities (`Transform` + `Material` + `Mesh`, 1% moving/tick) — exercises
//!    Mode 1 direct-live O(dirty) validation (zero `Scene` projection, zero allocs/tick).
//! 2. `mixed_2000_transform_material_mesh_sprite_1pct_moving`:
//!    2,000 entities (1,000 `Transform` + `Material` + `Mesh` and 1,000 `Transform` + `Sprite`,
//!    1% moving/tick) — exercises Mode 2 cached `Scene` shell under active
//!    `engine.presentation2d@1` scene validator with exact parity.

#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{
    EngineBuilder, InputState, Material, ProfileOptions, SystemDescriptor, Transform,
    ValidationPolicy,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

const TOTAL_ENTITIES: usize = 2_000;
const MOVING_ENTITIES: usize = 20; // 1% moving per tick
const WARMUP_TICKS: usize = 10;
const MEASURED_TICKS: usize = 80;

fn uuid(i: usize) -> String {
    format!("a6000000-0000-4000-8000-{:012}", i + 1)
}

fn build_mixed_scene(include_sprites: bool) -> Scene {
    let mesh_hash = "a".repeat(64);
    let tex_hash = "b".repeat(64);
    let mut entities = BTreeMap::new();
    for i in 0..TOTAL_ENTITIES {
        let mut components = BTreeMap::from([(
            engine_model::TRANSFORM.to_owned(),
            json!(Transform {
                translation: [(i % 50) as f32 * 2.0, 0.0, (i / 50) as f32 * 2.0],
                ..Default::default()
            }),
        )]);
        if include_sprites && i >= TOTAL_ENTITIES / 2 {
            components.insert(
                "engine.sprite@1".to_owned(),
                json!({
                    "texture": tex_hash,
                    "size": [1.0, 1.0],
                    "layer": (i % 16) as i32
                }),
            );
        } else {
            components.insert(
                "engine.mesh@1".to_owned(),
                json!({
                    "asset": mesh_hash
                }),
            );
            components.insert(
                "engine.material@1".to_owned(),
                json!({
                    "color": [0.4, 0.5, 0.6],
                    "roughness": 0.45,
                    "metallic": 0.15,
                    "emissive": [0.0, 0.0, 0.0]
                }),
            );
        }
        entities.insert(
            uuid(i),
            EntityDef {
                label: format!("Mixed_{i:04}"),
                parent: None,
                components,
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "a6000000-0000-4000-8000-000000000000".into(),
        label: if include_sprites {
            "Mixed 2000 Transform+Material+Mesh+Sprite".into()
        } else {
            "Mixed 2000 Transform+Material+Mesh".into()
        },
        entities,
    }
}

fn move_1pct_mesh_material(
    world: &mut engine_core::EngineWorld,
    ctx: &engine_core::TickContext,
) -> Result<(), String> {
    let phase = (ctx.tick as f32) * 0.0625;
    let count = MOVING_ENTITIES.min(world.entity_count());
    for idx in 0..count {
        let handle = world.handles()[idx];
        if let Some(t) = world.get_mut_by_handle::<Transform>(handle) {
            t.translation[1] = phase + idx as f32 * 0.01;
        }
        if idx < 4
            && let Some(m) = world.get_mut_by_handle::<Material>(handle)
        {
            m.emissive = [0.1, (phase * 0.1).fract().abs(), 0.2];
        }
    }
    Ok(())
}

fn move_1pct_mixed_with_sprites(
    world: &mut engine_core::EngineWorld,
    ctx: &engine_core::TickContext,
) -> Result<(), String> {
    let phase = (ctx.tick as f32) * 0.0625;
    let half = world.entity_count() / 2;
    for idx in 0..10 {
        let h_mesh = world.handles()[idx];
        if let Some(t) = world.get_mut_by_handle::<Transform>(h_mesh) {
            t.translation[1] = phase + idx as f32 * 0.01;
        }
        if idx < 4
            && let Some(m) = world.get_mut_by_handle::<Material>(h_mesh)
        {
            m.emissive = [0.1, (phase * 0.1).fract().abs(), 0.2];
        }
        let h_sprite = world.handles()[half + idx];
        if let Some(t) = world.get_mut_by_handle::<Transform>(h_sprite) {
            t.translation[1] = phase + (idx + 10) as f32 * 0.01;
        }
    }
    Ok(())
}

fn bench_case(name: &str, include_sprites: bool) -> Result<serde_json::Value, String> {
    let scene = build_mixed_scene(include_sprites);
    let mut builder = EngineBuilder::new();
    let system_fn = if include_sprites {
        move_1pct_mixed_with_sprites
    } else {
        move_1pct_mesh_material
    };
    builder.add_system(SystemDescriptor::new("move_1pct"), system_fn)?;
    let mut engine = builder.build(scene, 60)?;
    engine.set_validation_policy(ValidationPolicy::Full)?;

    for _ in 0..WARMUP_TICKS {
        engine.step(InputState::default())?;
    }

    let mut times = Vec::with_capacity(MEASURED_TICKS);
    for _ in 0..MEASURED_TICKS {
        let start = Instant::now();
        engine.step(InputState::default())?;
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }

    let (alloc_res, alloc_calls, alloc_bytes) =
        allocation_counter::measure(|| -> Result<(), String> {
            for _ in 0..10 {
                engine.step(InputState::default())?;
            }
            Ok(())
        });
    alloc_res?;

    let epoch = Instant::now();
    let mut now_ms = || epoch.elapsed().as_secs_f64() * 1000.0;
    let (prof_res, profile) = engine.step_profiled_with_options(
        InputState::default(),
        &mut now_ms,
        ProfileOptions {
            world_validation_stages: true,
            ..Default::default()
        },
    );
    prof_res?;

    let val_ms = profile
        .phases
        .iter()
        .find(|p| p.name == "world_validation")
        .map_or(0.0, |p| p.duration_ms);
    let pres_ms = profile
        .phases
        .iter()
        .find(|p| p.name == "presentation")
        .map_or(0.0, |p| p.duration_ms);

    let state_hash = engine.state_hash()?;
    let snapshot_hash = engine.snapshot()?.state_hash;
    if state_hash != snapshot_hash {
        return Err(format!("{name}: state_hash != snapshot.state_hash"));
    }

    times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": name,
        "entities": TOTAL_ENTITIES,
        "moving_per_tick": MOVING_ENTITIES,
        "median_ms": times[times.len() / 2],
        "p95_ms": times[times.len() * 95 / 100],
        "world_validation_ms": val_ms,
        "presentation_ms": pres_ms,
        "alloc_calls_per_tick": alloc_calls / 10,
        "alloc_bytes_per_tick": alloc_bytes / 10,
        "state_hash": state_hash,
    }))
}

fn main() -> Result<(), String> {
    let cases = vec![
        bench_case("mixed_2000_transform_material_mesh_1pct_moving", false)?,
        bench_case(
            "mixed_2000_transform_material_mesh_sprite_1pct_moving",
            true,
        )?,
    ];
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "scope": "2,000-entity 1%-moving mixed Transform+Material+Mesh(+Sprite) worlds under ValidationPolicy::Full",
            "cases": cases,
        }))
        .unwrap()
    );
    Ok(())
}
