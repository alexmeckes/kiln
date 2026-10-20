//! Command-only timing on the existing particle fixture; no game or GPU.
#[path = "support/particles.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::InputState;
use engine_features::{ParticleEmitter, ParticleState, emit_particles};
use std::time::Instant;

fn main() -> Result<(), String> {
    let mut engine = fixture::builder()?.build(
        fixture::scene(ParticleEmitter {
            autoplay: true,
            burst: 1024,
            capacity: 2048,
            rate_per_second: 0,
            lifetime_ticks: [3600, 3600],
            ..Default::default()
        }),
        17,
    )?;
    engine.step(InputState::default())?;
    let mut times = Vec::new();
    let candidate = engine.edited_candidate(|world| {
        assert_eq!(
            world
                .get::<ParticleState>(fixture::EMITTER)
                .unwrap()
                .particles
                .len(),
            1024
        );
        for _ in 0..32 {
            world
                .get_mut::<ParticleState>(fixture::EMITTER)
                .unwrap()
                .pending
                .clear();
            let start = Instant::now();
            for _ in 0..12 {
                emit_particles(world, fixture::EMITTER, 1, Some([3., 4., 5.]))?;
            }
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        Ok(())
    })?;
    times.sort_by(f64::total_cmp);
    println!(
        "{}",
        serde_json::json!({
            "live_particles":1024,"commands_per_sample":12,"samples":times.len(),
            "median_ms":times[times.len()/2],"p95_ms":times[times.len()*95/100],
            "checkpoint":candidate.checkpoint()?.checksum,
            "scope":"Command-only CPU timing; excludes tick validation, rendering and candidate restore"
        })
    );
    Ok(())
}
