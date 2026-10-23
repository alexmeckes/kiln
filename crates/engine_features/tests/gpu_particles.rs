use engine_core::{Engine, EngineBuilder, InputState, PlayerPause};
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
    }
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.enable_player_controls("pause").unwrap();
    builder
}
fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"dd100000-0000-4000-8000-000000000000","label":"GPU particle clock","entities":{ID:{"label":"Emitter","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},GPU_PARTICLE_EMITTER:source()}}}})).unwrap()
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
