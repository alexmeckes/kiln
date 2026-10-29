use engine_core::{Engine, EngineBuilder, InputState, PlayerPause, SystemDescriptor};
use engine_features::{FeaturesPlugin, gpu_particles::*};
use engine_model::Scene;
use serde_json::json;
const ID: &str = "dd100000-0000-4000-8000-000000000001";
fn source() -> engine_model::gpu_particles::GpuParticleEmitter {
    engine_model::gpu_particles::GpuParticleEmitter {
        count: 128,
        lifetime_ticks: 60,
        seed: 42,
        position_extent: [1.; 3],
        velocity_min: [-1., 1., -1.],
        velocity_max: [1., 2., 1.],
        acceleration: [0., -1., 0.],
        size: 0.1,
        color: [1., 0.5, 0.1, 0.7],
        additive: true,
        playing: true,
        mode: GpuParticleMode::Loop,
    }
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.enable_player_controls("pause").unwrap();
    builder
}
fn scene() -> Scene {
    scene_of(source(), [0., 0., 0.])
}
fn scene_of(source: engine_model::gpu_particles::GpuParticleEmitter, at: [f32; 3]) -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"dd100000-0000-4000-8000-000000000000","label":"GPU particle clock","entities":{ID:{"label":"Emitter","parent":null,"components":{"engine.transform3d@1":{"translation":at,"rotation":[0,0,0,1],"scale":[1,1,1]},GPU_PARTICLE_EMITTER:source}}}})).unwrap()
}
fn phase(run: &Engine) -> u32 {
    run.world()
        .get::<GpuParticleState>(ID)
        .unwrap()
        .0
        .phase_tick
}
#[test]
fn bounded_phase_pause_activation_and_restore_are_exact() {
    let mut run = builder().build(scene(), 7).unwrap();
    assert_eq!(phase(&run), 0);
    run.advance(67, InputState::default()).unwrap();
    assert_eq!(phase(&run), 7);
    let checkpoint = run.checkpoint().unwrap();
    let before = run.snapshot().unwrap();
    run.set_player_paused(true).unwrap();
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(phase(&run), 7);
    assert!(run.world().resource::<PlayerPause>().unwrap().paused);
    run.set_player_paused(false).unwrap();
    let mut restored = run.restored_candidate(checkpoint.clone()).unwrap();
    run.restore(checkpoint).unwrap();
    assert_eq!(run.snapshot().unwrap(), before);
    run.advance(120, InputState::default()).unwrap();
    restored.advance(120, InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(phase(&run), 7);
    let mut stopped = run
        .edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0.playing = false;
            Ok(())
        })
        .unwrap();
    stopped.advance(10, InputState::default()).unwrap();
    assert_eq!(phase(&stopped), 7);
}
#[test]
fn changed_source_requires_explicit_restart_and_failed_edit_preserves_world() {
    let run = builder().build(scene(), 0).unwrap();
    let before = run.snapshot().unwrap();
    assert!(
        run.edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0.seed = 2;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(run.snapshot().unwrap(), before);
    let candidate = run
        .edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0.seed = 2;
            restart_gpu_particles(world, ID)
        })
        .unwrap();
    assert_eq!(phase(&candidate), 0);
    assert_ne!(
        run.world()
            .get::<GpuParticleState>(ID)
            .unwrap()
            .0
            .source_hash,
        candidate
            .world()
            .get::<GpuParticleState>(ID)
            .unwrap()
            .0
            .source_hash
    );
}
#[test]
fn invalid_inputs_and_complete_population_are_rejected() {
    let mut bad = source();
    bad.count = 8193;
    assert!(bad.validate().is_err());
    let mut bad = source();
    bad.lifetime_ticks = 0;
    assert!(bad.validate().is_err());
    let mut bad = source();
    bad.velocity_min[1] = f32::NAN;
    assert!(bad.validate().is_err());
    let mut population = scene();
    let prototype = population.entities[ID].clone();
    for n in 2..=33 {
        population.entities.insert(
            format!("dd100000-0000-4000-8000-{n:012}"),
            prototype.clone(),
        );
    }
    assert!(builder().build(population, 0).is_err());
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
fn valid_checksum_does_not_repair_forged_phase_or_source_and_orphans_reject() {
    let mut run = builder().build(scene(), 0).unwrap();
    let before = run.snapshot().unwrap();
    for (field, value) in [
        ("phase_tick", json!(120)),
        ("source_hash", json!("a".repeat(64))),
    ] {
        let mut forged = run.checkpoint().unwrap();
        forged
            .scene
            .entities
            .get_mut(ID)
            .unwrap()
            .components
            .get_mut(GPU_PARTICLE_STATE)
            .unwrap()[field] = value;
        checksum(&mut forged);
        assert!(run.restore(forged).is_err());
        assert_eq!(run.snapshot().unwrap(), before);
    }
    let mut orphan = scene();
    let entity = orphan.entities.get_mut(ID).unwrap();
    entity.components.remove(GPU_PARTICLE_EMITTER);
    entity.components.insert(
        GPU_PARTICLE_STATE.into(),
        json!({"source_hash":"a".repeat(64),"phase_tick":0}),
    );
    assert!(builder().build(orphan, 0).is_err());
}
#[test]
fn inherited_activation_and_zero_time_edits_freeze_phase() {
    let mut builder = builder();
    builder
        .add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    let mut run = builder.build(scene(), 0).unwrap();
    run.advance(5, InputState::default()).unwrap();
    let stopped = run
        .edited_candidate(|world| world.set_entity_active(ID, false))
        .unwrap();
    assert_eq!(phase(&stopped), 5);
    let mut stopped = stopped;
    stopped.advance(20, InputState::default()).unwrap();
    assert_eq!(phase(&stopped), 5);
    let mut resumed = stopped
        .edited_candidate(|world| world.set_entity_active(ID, true))
        .unwrap();
    assert_eq!(phase(&resumed), 5);
    resumed.advance(1, InputState::default()).unwrap();
    assert_eq!(phase(&resumed), 6);
}

fn burst_source(
    capacity: u32,
    lifetime_ticks: u32,
) -> engine_model::gpu_particles::GpuParticleEmitter {
    engine_model::gpu_particles::GpuParticleEmitter {
        count: capacity,
        lifetime_ticks,
        mode: GpuParticleMode::Burst,
        ..source()
    }
}
fn burst_run(capacity: u32, lifetime_ticks: u32) -> Engine {
    builder()
        .build(
            scene_of(burst_source(capacity, lifetime_ticks), [3., 4., 5.]),
            7,
        )
        .unwrap()
}
fn emit(run: &Engine, count: u32, origin: Option<[f32; 3]>) -> (Engine, u32) {
    let mut emitted = 0;
    let next = run
        .edited_candidate(|world| {
            emitted = emit_gpu_particle_burst(world, ID, GpuParticleBurst { count, origin })?;
            Ok(())
        })
        .unwrap();
    (next, emitted)
}
fn state(run: &Engine) -> engine_model::gpu_particles::GpuParticleState {
    run.world().get::<GpuParticleState>(ID).unwrap().0.clone()
}
fn ages(run: &Engine) -> Vec<(u32, u32)> {
    state(run)
        .bursts
        .iter()
        .map(|b| (b.serial, b.age))
        .collect()
}

#[test]
fn emission_clips_at_capacity_and_sixteen_bursts_and_rejects_invalid_input() {
    let run = burst_run(512, 60);
    let (mut run, emitted) = emit(&run, 256, None);
    assert_eq!(emitted, 256);
    // The default origin is the owner's world translation at the call.
    assert_eq!(state(&run).bursts[0].origin, [3., 4., 5.]);
    run.advance(20, InputState::default()).unwrap();
    let (run, emitted) = emit(&run, 256, Some([1., 0., 0.]));
    assert_eq!(emitted, 256);
    assert_eq!(ages(&run), [(0, 20), (1, 0)]);
    // A full emitter clips to nothing and does not consume a serial.
    let (full, emitted) = emit(&run, 100, None);
    assert_eq!(emitted, 0);
    assert_eq!(state(&full), state(&run));
    // A partly free emitter clips to the free capacity.
    let (partial, _) = emit(&burst_run(512, 60), 300, None);
    let (partial, emitted) = emit(&partial, 300, None);
    assert_eq!((emitted, state(&partial).live()), (212, 512));
    assert_eq!(state(&partial).bursts[1].count, 212);
    // Sixteen live bursts is the limit even with capacity free.
    let mut many = burst_run(512, 60);
    for n in 1..=16 {
        let (next, emitted) = emit(&many, 1, None);
        assert_eq!(emitted, 1, "burst {n}");
        many = next;
    }
    let (many, emitted) = emit(&many, 1, None);
    assert_eq!((emitted, state(&many).next_serial), (0, 16));
    // Invalid input is the only error.
    let fresh = burst_run(512, 60);
    for (count, origin) in [
        (0, None),
        (513, None),
        (8, Some([f32::NAN, 0., 0.])),
        (8, Some([0., f32::INFINITY, 0.])),
        (8, Some([0., 0., 100_001.])),
    ] {
        let result = fresh.edited_candidate(|world| {
            emit_gpu_particle_burst(world, ID, GpuParticleBurst { count, origin }).map(|_| ())
        });
        assert!(result.is_err(), "{count} {origin:?}");
    }
    for id in [ID, "missing"] {
        let looped = builder().build(scene(), 7).unwrap();
        let result = looped.edited_candidate(|world| {
            emit_gpu_particle_burst(
                world,
                id,
                GpuParticleBurst {
                    count: 8,
                    origin: None,
                },
            )
            .map(|_| ())
        });
        assert!(result.is_err());
    }
    // Serials never wrap: emission errors at the limit until a restart.
    let exhausted = fresh
        .edited_candidate(|world| {
            world.get_mut::<GpuParticleState>(ID).unwrap().0.next_serial = u32::MAX;
            Ok(())
        })
        .unwrap();
    let result = exhausted.edited_candidate(|world| {
        emit_gpu_particle_burst(
            world,
            ID,
            GpuParticleBurst {
                count: 8,
                origin: None,
            },
        )
        .map(|_| ())
    });
    assert!(result.is_err());
    let restarted = exhausted
        .edited_candidate(|world| {
            restart_gpu_particles(world, ID)?;
            let emitted = emit_gpu_particle_burst(
                world,
                ID,
                GpuParticleBurst {
                    count: 8,
                    origin: None,
                },
            )?;
            assert_eq!(emitted, 8);
            Ok(())
        })
        .unwrap();
    assert_eq!(state(&restarted).bursts[0].serial, 0);
}

#[test]
fn bursts_retire_exactly_at_lifetime_and_freeze_with_pause_or_stopped_emitter() {
    let (mut run, _) = emit(&burst_run(512, 5), 100, None);
    assert_eq!(phase(&run), 0);
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(ages(&run), [(0, 4)]);
    run.set_player_paused(true).unwrap();
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(ages(&run), [(0, 4)]);
    run.set_player_paused(false).unwrap();
    let mut stopped = run
        .edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0.playing = false;
            Ok(())
        })
        .unwrap();
    stopped.advance(10, InputState::default()).unwrap();
    assert_eq!(ages(&stopped), [(0, 4)]);
    // Zero-time reconciliation does not age a burst either.
    assert_eq!(ages(&run.edited_candidate(|_| Ok(())).unwrap()), [(0, 4)]);
    run.advance(1, InputState::default()).unwrap();
    let after = state(&run);
    assert_eq!((after.live(), after.next_serial, phase(&run)), (0, 1, 0));
}

#[test]
fn emission_order_decides_whether_the_birth_frame_is_age_zero_or_one() {
    for (after, expected_age) in [(true, 0), (false, 1)] {
        let mut builder = builder();
        let mut descriptor = SystemDescriptor::new("test.emit_once");
        descriptor = if after {
            descriptor.after("features.gpu_particles")
        } else {
            descriptor.before("features.gpu_particles")
        };
        builder
            .add_system(descriptor, |world, _| {
                if world.get::<GpuParticleState>(ID).unwrap().0.next_serial == 0 {
                    emit_gpu_particle_burst(
                        world,
                        ID,
                        GpuParticleBurst {
                            count: 8,
                            origin: None,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let mut run = builder
            .build(scene_of(burst_source(64, 30), [0.; 3]), 7)
            .unwrap();
        run.step(InputState::default()).unwrap();
        assert_eq!(ages(&run), [(0, expected_age)], "after: {after}");
    }
}

#[test]
fn emitting_before_the_state_exists_creates_it_instead_of_failing() {
    let mut emitted = 0;
    let run = burst_run(512, 60)
        .edited_candidate(|world| {
            world.remove_component::<GpuParticleState>(ID)?;
            emitted = emit_gpu_particle_burst(
                world,
                ID,
                GpuParticleBurst {
                    count: 100,
                    origin: None,
                },
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(emitted, 100);
    assert_eq!((state(&run).live(), state(&run).next_serial), (100, 1));
}

#[test]
fn restart_clears_bursts_and_a_mode_change_requires_it() {
    let (run, _) = emit(&burst_run(512, 60), 100, None);
    assert_eq!(state(&run).next_serial, 1);
    let restarted = run
        .edited_candidate(|world| restart_gpu_particles(world, ID))
        .unwrap();
    let cleared = state(&restarted);
    assert_eq!((cleared.bursts.len(), cleared.next_serial), (0, 0));
    let change = |restart: bool| {
        run.edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0.mode = GpuParticleMode::Loop;
            if restart {
                restart_gpu_particles(world, ID)?;
            }
            Ok(())
        })
    };
    assert!(change(false).is_err());
    assert!(state(&change(true).unwrap()).bursts.is_empty());
}

#[test]
fn forged_burst_lists_are_rejected_on_restore() {
    let (mut run, _) = emit(&burst_run(512, 60), 200, Some([1., 2., 3.]));
    run.advance(10, InputState::default()).unwrap();
    let (run, _) = emit(&run, 200, None);
    let before = run.snapshot().unwrap();
    let burst = |age: u32, count: u32, serial: u32, origin: [f32; 3]| json!({"age":age,"count":count,"serial":serial,"origin":origin});
    let o = [0., 0., 0.];
    let cases = [
        json!({"bursts":(0..17).map(|n| burst(1, 1, n, o)).collect::<Vec<_>>(),"next_serial":17}),
        json!({"bursts":[burst(60, 10, 0, o)],"next_serial":1}),
        json!({"bursts":[burst(1, 10, 0, o), burst(2, 10, 1, o)],"next_serial":2}),
        json!({"bursts":[burst(2, 10, 1, o), burst(1, 10, 1, o)],"next_serial":2}),
        json!({"bursts":[burst(2, 10, 1, o), burst(1, 10, 0, o)],"next_serial":2}),
        json!({"bursts":[burst(1, 10, 2, o)],"next_serial":2}),
        json!({"bursts":[burst(1, 300, 0, o), burst(1, 300, 1, o)],"next_serial":2}),
        json!({"bursts":[burst(1, 0, 0, o)],"next_serial":1}),
        json!({"bursts":[burst(1, 10, 0, [100_001., 0., 0.])],"next_serial":1}),
        json!({"bursts":[burst(1, 10, 0, o)],"next_serial":1,"phase_tick":3}),
    ];
    let forge = |run: &Engine, patch: &serde_json::Value| {
        let mut forged = run.checkpoint().unwrap();
        let state = forged
            .scene
            .entities
            .get_mut(ID)
            .unwrap()
            .components
            .get_mut(GPU_PARTICLE_STATE)
            .unwrap();
        for (field, value) in patch.as_object().unwrap() {
            state[field] = value.clone();
        }
        checksum(&mut forged);
        forged
    };
    let mut run = run;
    for patch in &cases {
        assert!(run.restore(forge(&run, patch)).is_err(), "{patch}");
        assert_eq!(run.snapshot().unwrap(), before);
    }
    // The same record shape is valid when it matches the emitter.
    let valid = json!({"bursts":[burst(30, 10, 0, o), burst(1, 10, 1, o)],"next_serial":2});
    assert!(run.restore(forge(&run, &valid)).is_ok());
    // Loop mode never carries bursts.
    let mut looped = builder().build(scene(), 7).unwrap();
    let forged = forge(
        &looped,
        &json!({"bursts":[burst(1, 10, 0, o)],"next_serial":1}),
    );
    assert!(looped.restore(forged).is_err());
}

#[test]
fn a_mid_burst_checkpoint_continues_identically_through_retirement() {
    let mut run = burst_run(512, 60);
    run.advance(3, InputState::default()).unwrap();
    let (mut run, _) = emit(&run, 256, Some([1., 0., 0.]));
    run.advance(20, InputState::default()).unwrap();
    let (mut run, _) = emit(&run, 256, None);
    run.advance(7, InputState::default()).unwrap();
    assert_eq!(ages(&run), [(0, 27), (1, 7)]);
    let checkpoint = run.checkpoint().unwrap();
    let mut restored = run.restored_candidate(checkpoint.clone()).unwrap();
    assert_eq!(restored.presentation(), run.presentation());
    for ticks in [32, 1, 20, 40] {
        run.advance(ticks, InputState::default()).unwrap();
        restored.advance(ticks, InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_eq!(restored.presentation(), run.presentation());
    }
    // First burst retired at 60 (33 ticks after the save), the second at 53 ticks.
    let end = state(&run);
    assert_eq!((end.live(), end.next_serial), (0, 2));
    run.restore(checkpoint).unwrap();
    assert_eq!(ages(&run), [(0, 27), (1, 7)]);
}
