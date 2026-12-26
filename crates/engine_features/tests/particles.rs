#[path = "../examples/support/particles.rs"]
mod demo;
use engine_core::{Engine, InputState};
use engine_features::*;
use serde_json::json;
fn engine(source: ParticleEmitter) -> Engine {
    demo::builder()
        .unwrap()
        .build(demo::scene(source), 7)
        .unwrap()
}
fn state(run: &Engine) -> &ParticleState {
    run.world().get::<ParticleState>(demo::EMITTER).unwrap()
}
#[test]
fn hdr_color_curves_preserve_alpha_bounds_and_saved_presentation() {
    let mut source = ParticleEmitter {
        autoplay: true,
        burst: 1,
        lifetime_ticks: [60, 60],
        ..Default::default()
    };
    source.color[0].value = [64., 8., 2., 0.5];
    source.color[1].value = [4., 2., 1., 0.];
    let mut run = engine(source.clone());
    run.step(InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    let before = extract_particles(run.world()).unwrap();
    assert!(before[0].color[0] > 1.);
    assert!(before[0].color[3] <= 0.5);
    run.advance(8, InputState::default()).unwrap();
    let expected = extract_particles(run.world()).unwrap();
    run.restore(saved).unwrap();
    run.advance(8, InputState::default()).unwrap();
    assert_eq!(extract_particles(run.world()).unwrap(), expected);
    for (channel, value) in [(0, 64.01), (1, -0.01), (3, 1.01)] {
        let mut invalid = source.clone();
        invalid.color[0].value[channel] = value;
        assert!(validate_particle_emitter(&invalid).is_err());
    }
}
fn checksum(checkpoint: &mut engine_core::Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}
#[test]
fn optional_bursts_reject_overload_without_changing_existing_state() {
    let run = engine(ParticleEmitter {
        autoplay: false,
        ..Default::default()
    });
    let mut candidate = run
        .edited_candidate(|world| {
            for _ in 0..MAX_PARTICLE_BURSTS {
                assert!(try_emit_particles(world, demo::EMITTER, 1, None)?);
            }
            let before = serde_json::to_value(world.get::<ParticleState>(demo::EMITTER)).unwrap();
            assert!(!try_emit_particles(world, demo::EMITTER, 1, None)?);
            assert_eq!(
                before,
                serde_json::to_value(world.get::<ParticleState>(demo::EMITTER)).unwrap()
            );
            assert!(emit_particles(world, demo::EMITTER, 1, None).is_err());
            assert!(try_emit_particles(world, demo::EMITTER, 0, None).is_err());
            assert!(try_emit_particles(world, demo::EMITTER, 1, Some([f32::NAN, 0., 0.])).is_err());
            Ok(())
        })
        .unwrap();
    let cp = candidate.checkpoint().unwrap();
    let mut restored = demo::builder()
        .unwrap()
        .restore_checkpoint(
            demo::scene(ParticleEmitter {
                autoplay: false,
                ..Default::default()
            }),
            cp,
        )
        .unwrap();
    candidate.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(candidate.snapshot().unwrap(), restored.snapshot().unwrap());
    assert_eq!(state(&candidate).emitted, MAX_PARTICLE_BURSTS as u64);
}
#[test]
fn rate_remainder_is_exact_and_capacity_drops_have_stable_serials() {
    let mut run = engine(ParticleEmitter {
        autoplay: true,
        capacity: 2,
        rate_per_second: 7,
        lifetime_ticks: [3600, 3600],
        ..Default::default()
    });
    run.advance(60, InputState::default()).unwrap();
    assert_eq!(
        (
            state(&run).emitted,
            state(&run).dropped,
            state(&run).rate_remainder
        ),
        (2, 5, 0)
    );
    assert_eq!(
        state(&run)
            .particles
            .iter()
            .map(|p| p.serial)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    let mut independent = demo::builder()
        .unwrap()
        .build(
            demo::scene(ParticleEmitter {
                autoplay: true,
                capacity: 32,
                rate_per_second: 7,
                lifetime_ticks: [3600, 3600],
                ..Default::default()
            }),
            99,
        )
        .unwrap();
    independent.advance(60, InputState::default()).unwrap();
    assert_eq!(
        state(&run).particles.to_vec(),
        state(&independent).particles.to_vec()[..2]
    );
}
#[test]
fn pause_freezes_clock_stop_drains_and_restart_repeats_private_sampling() {
    let mut run = engine(ParticleEmitter {
        autoplay: true,
        burst: 4,
        lifetime_ticks: [5, 5],
        ..Default::default()
    });
    run.step(InputState::default()).unwrap();
    let original = extract_particles(run.world()).unwrap();
    run.step(demo::input("pause")).unwrap();
    let paused = state(&run).clone();
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(*state(&run), paused);
    run.step(demo::input("stop")).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert!(state(&run).particles.is_empty());
    assert_eq!(state(&run).expired, 4);
    run.step(demo::input("restart")).unwrap();
    assert_eq!(extract_particles(run.world()).unwrap(), original);
    assert_eq!(state(&run).generation, 1);
}
#[test]
fn event_origins_and_local_following_use_the_captured_hierarchy_frame() {
    for space in [ParticleSpace::Local, ParticleSpace::World] {
        let mut run = engine(ParticleEmitter {
            space,
            velocity_min: [0.; 3],
            velocity_max: [0.; 3],
            acceleration: [0.; 3],
            ..Default::default()
        });
        run.step(demo::input("burst")).unwrap();
        assert_eq!(
            extract_particles(run.world()).unwrap()[0].position,
            [3., 4., 5.]
        );
        run.step(demo::input("move")).unwrap();
        assert_eq!(
            extract_particles(run.world()).unwrap()[0].position,
            if space == ParticleSpace::Local {
                [5., 4., 5.]
            } else {
                [3., 4., 5.]
            }
        );
    }
}
#[test]
fn flipbook_curves_and_observation_are_read_only() {
    let source = ParticleEmitter {
        autoplay: true,
        burst: 1,
        lifetime_ticks: [8, 8],
        velocity_min: [0.; 3],
        velocity_max: [0.; 3],
        acceleration: [0.; 3],
        texture: Some(ParticleTexture {
            asset: "a".repeat(64),
            columns: 2,
            rows: 2,
            frame_ticks: 2,
            looped: false,
        }),
        size: vec![
            ParticleSizeKey {
                time: 0.,
                value: 2.,
            },
            ParticleSizeKey {
                time: 1.,
                value: 0.,
            },
        ],
        ..Default::default()
    };
    let mut run = engine(source);
    run.advance(5, InputState::default()).unwrap();
    let before = run.checkpoint().unwrap();
    let particles = extract_particles(run.world()).unwrap();
    assert_eq!(particles[0].uv_rect, [0., 0.5, 0.5, 1.]);
    assert_eq!(particles[0].size, 1.);
    assert_eq!(particles[0].color[3], 0.5);
    assert_eq!(particle_texture_ids(run.world()), vec!["a".repeat(64)]);
    assert_eq!(run.checkpoint().unwrap(), before);
}
#[test]
fn complete_checkpoint_continues_exactly_and_rejects_coherent_checksum_tampering() {
    let mut run = engine(ParticleEmitter {
        autoplay: true,
        burst: 8,
        rate_per_second: 70,
        ..Default::default()
    });
    run.advance(12, InputState::default()).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    run.advance(50, InputState::default()).unwrap();
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint.clone()).unwrap();
    run.advance(50, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
    for (pointer, value) in [
        ("/source_hash", json!("b".repeat(64))),
        ("/emitted", json!(999)),
        ("/particles/0/lifetime_ticks", json!(3599)),
        ("/particles/0/age_ticks", json!(0)),
        ("/particles/0/born_tick", json!(9000)),
        ("/particles/0/birth_frame/3/3", json!(0)),
        ("/rate_remainder", json!(60)),
    ] {
        let mut corrupt = checkpoint.clone();
        *corrupt
            .scene
            .entities
            .get_mut(demo::EMITTER)
            .unwrap()
            .components
            .get_mut(PARTICLE_STATE)
            .unwrap()
            .pointer_mut(pointer)
            .unwrap() = value;
        checksum(&mut corrupt);
        assert!(run.restore(corrupt).is_err(), "accepted {pointer}");
        assert_eq!(run.snapshot().unwrap(), expected);
    }
}
#[test]
fn source_and_population_limits_reject_invalid_authored_effects() {
    let mut source = ParticleEmitter::default();
    source.size[1].time = 0.;
    assert!(validate_particle_emitter(&source).is_err());
    source = ParticleEmitter::default();
    source.texture = Some(ParticleTexture {
        asset: "a".repeat(64),
        columns: 0,
        rows: 1,
        frame_ticks: 1,
        looped: false,
    });
    assert!(validate_particle_emitter(&source).is_err());
    let mut scene = demo::scene(ParticleEmitter {
        capacity: 2048,
        ..Default::default()
    });
    for n in 3..7 {
        scene.entities.insert(
            format!("98000000-0000-4000-8000-{n:012}"),
            scene.entities[demo::EMITTER].clone(),
        );
    }
    assert!(demo::builder().unwrap().build(scene, 7).is_err());
}
#[test]
fn isolated_preview_discards_game_components_and_keeps_source_unchanged() {
    let mut scene = demo::scene(ParticleEmitter::default());
    scene.entities.get_mut(demo::EMITTER).unwrap().label = "A".repeat(96);
    scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .insert("game.unknown@1".into(), json!({"arbitrary":true}));
    let before = scene.clone();
    let preview = preview_particles(&scene, demo::EMITTER, Some(99), 12, Some(8)).unwrap();
    assert_eq!(preview.instances.len(), 8);
    assert_eq!(preview.peak_live, 8);
    assert!(
        !preview.scene.entities[demo::EMITTER]
            .components
            .contains_key("game.unknown@1")
    );
    assert_eq!(scene, before);
    assert!(preview_particles(&scene, demo::EMITTER, None, 601, None).is_err());
}

#[test]
fn queued_commands_survive_saves_and_late_emitter_lifecycle_is_supported() {
    use engine_core::{EngineWorld, SystemDescriptor, TickContext};
    const LATE: &str = "98000000-0000-4000-8000-000000000009";
    fn late(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
        if context.tick == 0 {
            let mut definition = demo::scene(ParticleEmitter::default())
                .entities
                .remove(demo::EMITTER)
                .unwrap();
            definition.parent = None;
            world.spawn(LATE, definition)?;
            emit_particles(world, LATE, 3, Some([1., 2., 3.]))?;
        }
        if context.tick == 2 {
            world.despawn(LATE)?;
        }
        Ok(())
    }
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("particle_fixture.late").after("features.particles"),
            late,
        )
        .unwrap();
    let mut run = builder
        .build(demo::scene(ParticleEmitter::default()), 7)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let pending = run.world().get::<ParticleState>(LATE).unwrap();
    assert!(pending.particles.is_empty());
    assert_eq!(pending.pending.len(), 1);
    let checkpoint = run.checkpoint().unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<ParticleState>(LATE)
            .unwrap()
            .particles
            .len(),
        3
    );
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
    run.step(InputState::default()).unwrap();
    assert!(!run.world().contains(LATE));
}

#[test]
fn burst_queue_limits_fail_without_adding_the_rejected_command() {
    use engine_core::{EngineWorld, SystemDescriptor, TickContext};
    fn bounds(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
        for _ in 0..32 {
            emit_particles(world, demo::EMITTER, 1, None)?;
        }
        let before = world.get::<ParticleState>(demo::EMITTER).unwrap().clone();
        assert!(emit_particles(world, demo::EMITTER, 1, None).is_err());
        assert_eq!(*world.get::<ParticleState>(demo::EMITTER).unwrap(), before);
        stop_particles(world, demo::EMITTER)?;
        emit_particles(world, demo::EMITTER, 8192, None)?;
        let before = world.get::<ParticleState>(demo::EMITTER).unwrap().clone();
        assert!(emit_particles(world, demo::EMITTER, 1, None).is_err());
        assert_eq!(*world.get::<ParticleState>(demo::EMITTER).unwrap(), before);
        Ok(())
    }
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("particle_fixture.bounds").before("features.particles"),
            bounds,
        )
        .unwrap();
    let mut run = builder
        .build(demo::scene(ParticleEmitter::default()), 7)
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).emitted, 256);
    assert_eq!(state(&run).dropped, 8192 - 256);
}

#[test]
fn source_change_requires_explicit_restart_and_signed_zero_keeps_identity() {
    use engine_core::{EngineWorld, SystemDescriptor, TickContext};
    fn change(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
        if context.tick == 1 {
            let mut source = world.get::<ParticleEmitter>(demo::EMITTER).unwrap().clone();
            source.seed = 82;
            world.insert(demo::EMITTER, source)?;
            if context.input.action("restart") > 0. {
                restart_particles(world, demo::EMITTER)?;
            }
        }
        Ok(())
    }
    fn changed_engine() -> Engine {
        let mut builder = demo::builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("particle_fixture.change")
                    .after("particle_fixture.controls")
                    .before("features.particles"),
                change,
            )
            .unwrap();
        builder
            .build(
                demo::scene(ParticleEmitter {
                    autoplay: true,
                    burst: 2,
                    ..Default::default()
                }),
                7,
            )
            .unwrap()
    }
    let mut invalid = changed_engine();
    invalid.step(InputState::default()).unwrap();
    assert!(invalid.step(InputState::default()).is_err());
    let mut valid = changed_engine();
    valid.step(InputState::default()).unwrap();
    valid.step(demo::input("restart")).unwrap();
    assert_eq!(state(&valid).emitted, 2);
    let source = ParticleEmitter::default();
    let mut signed = source.clone();
    signed.position_min = [-0.; 3];
    assert_eq!(
        particle_source_hash(&source).unwrap(),
        particle_source_hash(&signed).unwrap()
    );
}
