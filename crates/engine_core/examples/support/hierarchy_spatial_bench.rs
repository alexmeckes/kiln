//! Paired consumer-boundary measurements, excluding engine stepping and validation.
use super::fixture;
use engine_core::{
    InputState,
    spatial::{RetainedSpatialIndex, SpatialDimensions, SpatialIndex},
};
use serde_json::{Value, json};
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

pub fn run() -> Result<Value, String> {
    let mut trials = vec![];
    for depth in [1, 16] {
        for trial in 0..5 {
            let mut engine = fixture::builder(true)?.build(fixture::scene(512, depth), 7)?;
            let ids = engine.world().ids();
            let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
            cache.sample(engine.world())?;
            let mut legacy = Duration::ZERO;
            let mut cached = Duration::ZERO;
            let mut full = Duration::ZERO;
            let mut retained = Duration::ZERO;
            let mut matrix_work = 0;
            let mut activation_work = 0;
            let mut spatial_points = 0;
            let mut spatial_nodes = 0;
            for frame in 0..40 {
                let before = engine.world().hierarchy_stats();
                // Every second frame is stationary. Movement touches one of 32 trees.
                if frame % 2 == 1 {
                    engine.step(InputState::default())?;
                }
                let world = engine.world();
                for pass in 0..2 {
                    let reference = (pass + trial + frame) % 2 == 0;
                    let start = Instant::now();
                    for id in &ids {
                        if reference {
                            black_box(fixture::reference_matrix(world, id)?);
                            black_box(fixture::reference_active(world, id));
                        } else {
                            black_box(world.world_matrix(id)?);
                            black_box(world.is_entity_active(id));
                        }
                    }
                    if reference {
                        legacy += start.elapsed();
                    } else {
                        cached += start.elapsed();
                    }
                }
                for pass in 0..2 {
                    let reference = (pass + trial + frame) % 2 == 0;
                    let start = Instant::now();
                    let index = if reference {
                        SpatialIndex::sample(world, SpatialDimensions::Xyz)?
                    } else {
                        cache.sample(world)?
                    };
                    black_box(&index);
                    let elapsed = start.elapsed();
                    if reference {
                        full += elapsed;
                    } else {
                        retained += elapsed;
                    }
                    if !reference {
                        let stats = index.refresh_stats();
                        assert_eq!(
                            stats.points_recomputed,
                            if frame % 2 == 1 { depth } else { 0 }
                        );
                        assert!(!stats.tree_rebuilt);
                        assert!(stats.full_rebuild.is_none());
                        spatial_points += stats.points_recomputed;
                        spatial_nodes += stats.nodes_refit;
                    }
                    // Compare actual query results outside the measured boundary.
                    let observed = fixture::query(&index)?;
                    assert_eq!(
                        observed,
                        fixture::query(&SpatialIndex::sample(world, SpatialDimensions::Xyz)?)?
                    );
                }
                let after = world.hierarchy_stats();
                let matrices = after.matrices_recomputed - before.matrices_recomputed;
                let activations = after.activations_recomputed - before.activations_recomputed;
                assert_eq!(matrices, if frame % 2 == 1 { depth as u64 } else { 0 });
                assert_eq!(activations, 0);
                matrix_work += matrices;
                activation_work += activations;
            }
            trials.push(json!({
                "trial":trial,"frames":40,"entities":512,"depth":depth,
                "traversal_oracle_ms":legacy.as_secs_f64()*1000.,
                "cached_hierarchy_ms":cached.as_secs_f64()*1000.,
                "full_spatial_sample_ms":full.as_secs_f64()*1000.,
                "retained_spatial_sample_ms":retained.as_secs_f64()*1000.,
                "matrices_recomputed":matrix_work,"activations_recomputed":activation_work,
                "retained_points_recomputed":spatial_points,"retained_nodes_refit":spatial_nodes
            }));
        }
    }
    Ok(
        json!({"passed":true,"scope":"Five alternating paired trials per depth (1 and 16) in one executable. Each trial reads 512 entities for 40 frames, alternating unchanged frames and one moving tree. Hierarchy timing compares a public-API ancestor traversal oracle with warm shared lookups. The oracle includes additional typed/ID lookups compared with the former private implementation; this is a reference comparison, not an exact old-binary speedup. Spatial timing compares full sample with retained refresh, both using the current shared hierarchy cache. Timings exclude stepping, validation, queries, rendering and initial cache creation. No whole-frame or GPU speedup claim.","trials":trials}),
    )
}
