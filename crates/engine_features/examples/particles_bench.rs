//! Bounded native release hotpath measurement; no renderer or browser SLO claim.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{FeaturesPlugin, PARTICLE_EMITTER, ParticleEmitter, extract_particles};
use engine_model::{EntityDef, Scene};
use std::{collections::BTreeMap, time::Instant};
fn percentile(values: &mut [f64], p: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * p) as usize]
}
fn main() -> Result<(), String> {
    let mut entities = BTreeMap::new();
    for n in 0..4 {
        entities.insert(
            format!("98000000-0000-4000-8000-{n:012}"),
            EntityDef {
                label: format!("Pool {n}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (
                        PARTICLE_EMITTER.into(),
                        serde_json::to_value(ParticleEmitter {
                            capacity: 2048,
                            autoplay: true,
                            burst: 2048,
                            lifetime_ticks: [3600, 3600],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "98000000-0000-4000-8000-000000000010".into(),
        label: "Particle CPU budget".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    let mut run = builder.build(scene, 0)?;
    run.advance(30, InputState::default())?;
    let mut updates = Vec::new();
    let mut projections = Vec::new();
    for _ in 0..120 {
        let before = Instant::now();
        run.step(InputState::default())?;
        updates.push(before.elapsed().as_secs_f64() * 1000.);
        let before = Instant::now();
        let particles = extract_particles(run.world())?;
        std::hint::black_box(particles);
        projections.push(before.elapsed().as_secs_f64() * 1000.);
    }
    println!(
        "{}",
        serde_json::json!({"scope":"native_release_8192_particles_120_ticks","update_median_ms":percentile(&mut updates,0.5),"update_p95_ms":percentile(&mut updates,0.95),"projection_median_ms":percentile(&mut projections,0.5),"projection_p95_ms":percentile(&mut projections,0.95),"final_state_hash":run.snapshot()?.state_hash})
    );
    Ok(())
}
