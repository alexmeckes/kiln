//! Native allocation counts, not wall-clock claims on a busy machine.
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::allocation_counter;
    use engine_core::{EngineBuilder, EntityBatch, Transform, entity_pools::*};
    use engine_model::{EntityDef, Scene};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    const ROUNDS: usize = 32;
    fn fragment() -> BTreeMap<String, EntityDef> {
        (1..=8)
            .map(|i| {
                (
                    format!("e9000000-0000-4000-8000-{i:012x}"),
                    EntityDef {
                        label: "Allocation probe".into(),
                        parent: None,
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            json!(Transform::default()),
                        )]),
                    },
                )
            })
            .collect()
    }
    fn run(pooled: bool) -> Result<Value, String> {
        let mut b = EngineBuilder::new();
        b.add_plugin(EntityPoolsPlugin)?;
        let scene = Scene {
            schema_version: 1,
            id: "e9000000-0000-4000-8000-000000000000".into(),
            label: "Pool work".into(),
            entities: BTreeMap::new(),
        };
        let e = b.build(scene, 1)?;
        let mut counts = (0, 0);
        // Both paths use pre-expanded definitions and complete checked removal.
        // Candidate/checkpoint construction is deliberately outside measurement.
        let e = e.edited_candidate(|w| {
            let reset = fragment();
            let pool = w.create_entity_pool(vec![reset.clone()])?;
            let roots: BTreeSet<_> = reset.keys().cloned().collect();
            let mut cycle = || -> Result<(), String> {
                if pooled {
                    let lease = w.acquire_entity_pool(&pool)?.unwrap();
                    w.return_entity_pool(&lease)?;
                } else {
                    w.spawn_batch(reset.clone())?;
                    w.apply_entity_batch(EntityBatch {
                        despawn: roots.clone(),
                        ..Default::default()
                    })?;
                }
                Ok(())
            };
            cycle()?; // Warm ordinary ECS/component/hierarchy paths on both sides.
            let (result, allocations, bytes) =
                allocation_counter::measure(|| -> Result<(), String> {
                    for _ in 0..ROUNDS {
                        cycle()?;
                    }
                    Ok(())
                });
            result?;
            counts = (allocations, bytes);
            Ok(())
        })?;
        assert!(e.world().ids().is_empty());
        Ok(
            json!({"allocation_calls":counts.0,"requested_allocation_bytes":counts.1,
            "lifecycle":e.world().resource_json(engine_core::ENTITY_LIFECYCLE)?, "scene":e.world().scene()?}),
        )
    }
    pub fn main() {
        let ordinary = run(false).unwrap();
        let pooled = run(true).unwrap();
        assert_eq!(ordinary["lifecycle"], pooled["lifecycle"]);
        assert_eq!(ordinary["scene"], pooled["scene"]);
        for metric in ["allocation_calls", "requested_allocation_bytes"] {
            assert!(
                pooled[metric].as_u64().unwrap() < ordinary[metric].as_u64().unwrap(),
                "Pooled structural work regressed for {metric}"
            );
        }
        println!(
            "{}",
            json!({"passed":true,"rounds":ROUNDS,"members_per_slot":8,
            "structural_operations_per_cycle":2,"ordinary_prepared_spawn":ordinary,"pooled":pooled,
            "scope":"single_thread_structural_api_allocations_only; excludes_setup_checkpoints_physics_devices; no_timing_or_zero_allocation_claim"})
        );
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    native::main();
}
#[cfg(target_arch = "wasm32")]
fn main() {}
