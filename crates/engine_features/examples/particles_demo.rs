#[path = "support/particles.rs"]
mod demo;
#[path = "support/particle_trails.rs"]
mod particle_trails;
use engine_core::InputState;
use engine_features::*;
use serde_json::{Value, json};
fn run() -> Result<Value, String> {
    let source = ParticleEmitter {
        autoplay: true,
        capacity: 48,
        rate_per_second: 137,
        burst: 16,
        color: vec![
            ParticleColorKey {
                time: 0.,
                value: [8., 4., 1., 1.],
            },
            ParticleColorKey {
                time: 1.,
                value: [2., 0.5, 0., 0.],
            },
        ],
        space: ParticleSpace::Local,
        texture: Some(ParticleTexture {
            asset: "a".repeat(64),
            columns: 4,
            rows: 2,
            frame_ticks: 3,
            looped: true,
        }),
        ..Default::default()
    };
    let scene = demo::scene(source);
    let mut run = demo::builder()?.build(scene.clone(), 7)?;
    let mut frames = Vec::new();
    for action in ["", "burst", "move", "pause", "", "play", ""] {
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            demo::input(action)
        })?;
        frames
            .push(json!({"snapshot":run.snapshot()?,"particles":extract_particles(run.world())?}));
    }
    run.advance(23, InputState::default())?;
    let checkpoint = run.checkpoint()?;
    let before = run.snapshot()?;
    for _ in 0..5 {
        extract_particles(run.world())?;
        particle_texture_ids(run.world());
    }
    if run.snapshot()? != before {
        return Err("Particle observation changed simulation".into());
    }
    run.advance(60, InputState::default())?;
    let expected = run.snapshot()?;
    let expected_particles = extract_particles(run.world())?;
    run.restore(checkpoint.clone())?;
    run.advance(60, InputState::default())?;
    if run.snapshot()? != expected || extract_particles(run.world())? != expected_particles {
        return Err("Particle checkpoint continuation changed".into());
    }
    let paused_checkpoint = {
        run.step(demo::input("pause"))?;
        run.checkpoint()?
    };
    run.advance(5, InputState::default())?;
    let paused = run.snapshot()?;
    run.restore(paused_checkpoint.clone())?;
    run.advance(5, InputState::default())?;
    if run.snapshot()? != paused {
        return Err("Paused particle checkpoint continuation changed".into());
    }
    // Admission overload is an ordinary cosmetic refusal, not a runtime fault.
    run = run.edited_candidate(|world| {
        for _ in 0..MAX_PARTICLE_BURSTS {
            if !try_emit_particles(world, demo::EMITTER, 1, None)? {
                return Err("Burst queue rejected below its documented capacity".into());
            }
        }
        let before = world.get::<ParticleState>(demo::EMITTER).unwrap().clone();
        if try_emit_particles(world, demo::EMITTER, 1, None)?
            || world.get::<ParticleState>(demo::EMITTER) != Some(&before)
        {
            return Err("Optional burst rejection changed state".into());
        }
        Ok(())
    })?;
    let queued = run.checkpoint()?;
    run.advance(4, InputState::default())?;
    let admitted = run.snapshot()?;
    run.restore(queued.clone())?;
    run.advance(4, InputState::default())?;
    if run.snapshot()? != admitted {
        return Err("Queued burst continuation changed".into());
    }
    let preview = preview_particles(&scene, demo::EMITTER, Some(19), 45, Some(100))?;
    let shaped_schedules = shaped_schedules()?;
    Ok(
        json!({"catalog":run.catalog(),"frames":frames,"checkpoint":checkpoint,"after":expected,"particles":expected_particles,"paused_checkpoint":paused_checkpoint,"paused":paused,"preview":preview,"shaped_schedules":shaped_schedules,"attached_trails":particle_trails::run()?,"collision_trails":particle_trails::collision_trial()?,"queued":queued,"admitted":admitted,"observation_read_only":true,"checkpoint_roundtrip":true}),
    )
}

fn shaped_schedules() -> Result<Vec<Value>, String> {
    let mut results = Vec::new();
    for (shape, half_angle_radians, space) in [
        (
            ParticleShape::Disk {
                inner_radius: 0.2,
                outer_radius: 1.,
            },
            0.,
            ParticleSpace::Local,
        ),
        (
            ParticleShape::Sphere {
                inner_radius: 0.2,
                outer_radius: 1.,
            },
            0.7,
            ParticleSpace::World,
        ),
        (
            ParticleShape::Sphere {
                inner_radius: 1.,
                outer_radius: 1.,
            },
            std::f32::consts::PI,
            ParticleSpace::Local,
        ),
        (
            ParticleShape::Disk {
                inner_radius: 0.,
                outer_radius: 0.,
            },
            1.1,
            ParticleSpace::World,
        ),
    ] {
        let source = ParticleEmitter {
            billboard: Some(ParticleBillboard {
                aspect_ratio: 0.25,
                velocity_aligned: true,
                stretch_seconds: 0.2,
                max_length: 2.,
            }),
            autoplay: true,
            capacity: 16,
            burst: 2,
            rate_per_second: 31,
            lifetime_ticks: [3, 9],
            shape,
            space,
            velocity_shape: ParticleVelocityShape::Cone {
                axis: [0.3, -0.4, 0.5],
                half_angle_radians,
                speed: [1., 4.],
            },
            timed_bursts: vec![
                ParticleTimedBurst { tick: 0, count: 4 },
                ParticleTimedBurst { tick: 2, count: 2 },
            ],
            burst_period_ticks: Some(4),
            ..Default::default()
        };
        let scene = demo::scene(source);
        let mut run = demo::builder()?.build(scene.clone(), 7)?;
        let mut frames = Vec::new();
        for action in ["", "burst", "pause", "", "play", "move", "stop", "", "play"] {
            run.step(if action.is_empty() {
                InputState::default()
            } else {
                demo::input(action)
            })?;
            frames.push(
                json!({"snapshot":run.snapshot()?,"particles":extract_particles(run.world())?}),
            );
        }
        let checkpoint = run.checkpoint()?;
        run.advance(17, InputState::default())?;
        let expected = run.checkpoint()?;
        let particles = extract_particles(run.world())?;
        run.restore(checkpoint.clone())?;
        run.advance(17, InputState::default())?;
        if run.checkpoint()? != expected || extract_particles(run.world())? != particles {
            return Err("Shaped scheduled particle continuation changed".into());
        }
        results.push(json!({
            "frames":frames,"checkpoint":checkpoint,"after":expected,"particles":particles,
            "preview":preview_particles(&scene,demo::EMITTER,Some(29),17,Some(0))?
        }));
    }
    Ok(results)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_particles_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_particles_demo());
}
