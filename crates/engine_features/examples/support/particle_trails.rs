//! Small complete-save trial, shared by native and Wasm particle conformance.
use super::demo as controls;
use engine_core::{Engine, InputState, Transform};
use engine_features::*;
use serde_json::{Value, json};

pub fn source() -> ParticleEmitter {
    ParticleEmitter {
        capacity: 2,
        autoplay: true,
        burst: 1,
        lifetime_ticks: [6, 6],
        velocity_min: [3., 1., 0.],
        velocity_max: [3., 1., 0.],
        acceleration: [0., -12., 0.],
        trail: Some(ParticleTrail {
            soft_distance: 0.8,
            capacity: 4,
            points_per_trail: 8,
            lifetime_ticks: 12,
            ..Default::default()
        }),
        ..Default::default()
    }
}
pub fn engine(source: ParticleEmitter) -> Result<Engine, String> {
    let mut scene = controls::scene(source);
    scene
        .entities
        .get_mut(controls::ANCHOR)
        .unwrap()
        .components
        .insert("engine.transform3d@1".into(), json!(Transform::default()));
    controls::builder()?.build(scene, 7)
}
pub const OWNER: &str = controls::EMITTER;
pub fn input(action: &str) -> InputState {
    if action.is_empty() {
        InputState::default()
    } else {
        controls::input(action)
    }
}
pub fn state(run: &Engine) -> &ParticleState {
    run.world().get::<ParticleState>(OWNER).unwrap()
}
pub fn run() -> Result<Value, String> {
    let mut reports = Vec::new();
    for space in [ParticleSpace::Local, ParticleSpace::World] {
        for retain_after_death in [false, true] {
            let mut source = source();
            source.space = space;
            source.trail.as_mut().unwrap().retain_after_death = retain_after_death;
            source.trail.as_mut().unwrap().capacity = 2;
            let mut run = engine(source)?;
            run.advance(4, InputState::default())?;
            let initial = run.checkpoint()?;
            let trails = extract_trails(run.world())?;
            if trails.is_empty() {
                return Err("Missing moving particle trail".into());
            }
            run.step(input("pause"))?;
            let frozen = state(&run).clone();
            run.advance(3, InputState::default())?;
            if state(&run) != &frozen {
                return Err("Paused particle tail advanced".into());
            }
            run.step(input("play"))?;
            run.step(input("move"))?;
            let checkpoint = run.checkpoint()?;
            let mut restored = run.restored_candidate(checkpoint.clone())?;
            let mut frames = Vec::new();
            for action in [
                "burst", "stop", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "",
            ] {
                let input = input(action);
                run.step(input.clone())?;
                restored.step(input)?;
                if run.checkpoint()? != restored.checkpoint()?
                    || extract_trails(run.world())? != extract_trails(restored.world())?
                {
                    return Err("Particle trail continuation differs after restore".into());
                }
                frames.push(
                    json!({"checkpoint":run.checkpoint()?,"trails":extract_trails(run.world())?}),
                );
            }
            if !state(&run).trails.as_ref().unwrap().histories.is_empty() {
                return Err("Stopped particle tails failed to drain".into());
            }
            run.step(input("restart"))?;
            if state(&run).generation != 1
                || state(&run).trails.as_ref().unwrap().histories[0].particle_serial != 0
            {
                return Err("Restart retained previous particle tails".into());
            }
            reports.push(json!({"space":space,"retain_after_death":retain_after_death,"initial":initial,"initial_trails":trails,"checkpoint":checkpoint,"frames":frames,"restarted":run.checkpoint()?}));
        }
    }
    Ok(json!(reports))
}

pub fn collision_trial() -> Result<Value, String> {
    let mut reports = Vec::new();
    for response in [
        ParticleCollisionResponse::Bounce,
        ParticleCollisionResponse::Kill,
    ] {
        let mut source = source();
        source.lifetime_ticks = [20, 20];
        source.acceleration = [0.; 3];
        source.position_min = [0., 0.2, 0.];
        source.position_max = source.position_min;
        source.velocity_min = [2., -6., 0.];
        source.velocity_max = source.velocity_min;
        source.collision = Some(ParticleCollision {
            dimension: PerceptionDimension::Xyz,
            response,
            restitution: 1.,
            friction: 0.,
            max_hits: 4,
            memberships: u32::MAX,
            filter: u32::MAX,
        });
        let mut builder = controls::builder()?;
        builder.register_extension(
            "fixture.trail_plane@1",
            json!({"plane_y":0}),
            ParticleQuery3d {
                cast: |_, q| {
                    if q.direction[1] >= 0. {
                        return Ok(None);
                    }
                    let distance = -q.origin[1] / q.direction[1];
                    Ok(
                        (distance >= 0. && distance <= q.distance).then_some(
                            ParticleCollisionHit {
                                distance,
                                normal: [0., 1., 0.],
                            },
                        ),
                    )
                },
            },
        )?;
        let mut scene = controls::scene(source);
        scene
            .entities
            .get_mut(controls::ANCHOR)
            .unwrap()
            .components
            .insert("engine.transform3d@1".into(), json!(Transform::default()));
        let mut run = builder.build(scene, 7)?;
        run.advance(5, InputState::default())?;
        let history = &state(&run).trails.as_ref().unwrap().histories[0];
        if response == ParticleCollisionResponse::Kill {
            if !state(&run).particles.is_empty() || history.died_elapsed_ticks.is_none() {
                return Err("Collision kill did not detach trail".into());
            }
        } else {
            let motion = state(&run).particles[0].motion.as_ref().unwrap();
            if motion.velocity[1] <= 0.
                || history.points.last().unwrap().position != motion.position
            {
                return Err("Trail did not sample completed bounce motion".into());
            }
        }
        let saved = run.checkpoint()?;
        let initial_trails = extract_trails(run.world())?;
        let mut restored = run.restored_candidate(saved.clone())?;
        let mut frames = Vec::new();
        for _ in 0..35 {
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            if run.checkpoint()? != restored.checkpoint()?
                || extract_trails(run.world())? != extract_trails(restored.world())?
            {
                return Err("Collision tail save continuation changed".into());
            }
            frames.push(
                json!({"checkpoint":run.checkpoint()?,"trails":extract_trails(run.world())?}),
            );
        }
        if !state(&run).trails.as_ref().unwrap().histories.is_empty() {
            return Err("Collision tails failed to expire".into());
        }
        reports.push(json!({"response":response,"saved":saved,"initial_trails":initial_trails,"frames":frames}));
    }
    Ok(json!(reports))
}
