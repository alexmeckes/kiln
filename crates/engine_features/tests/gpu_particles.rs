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
        texture: None,
        size_curve: Vec::new(),
        color_curve: Vec::new(),
        rotation_curve: Vec::new(),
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

#[test]
fn omitted_options_preserve_source_bytes_and_curves_are_guarded() {
    let source = source();
    let legacy = r#"{"count":128,"lifetime_ticks":60,"seed":42,"position_extent":[1.0,1.0,1.0],"velocity_min":[-1.0,1.0,-1.0],"velocity_max":[1.0,2.0,1.0],"acceleration":[0.0,-1.0,0.0],"size":0.1,"color":[1.0,0.5,0.1,0.7],"additive":true,"playing":true}"#;
    assert_eq!(serde_json::to_string(&source).unwrap(), legacy);
    let mut valid = source.clone();
    valid.size_curve = vec![
        GpuParticleScalarKey {
            time: 0.,
            value: 0.,
        },
        GpuParticleScalarKey {
            time: 1.,
            value: 1.,
        },
    ];
    valid.color_curve = vec![
        GpuParticleColorKey {
            time: 0.,
            value: [1.; 4],
        },
        GpuParticleColorKey {
            time: 1.,
            value: [0.; 4],
        },
    ];
    valid.rotation_curve = vec![
        GpuParticleScalarKey {
            time: 0.,
            value: -10.,
        },
        GpuParticleScalarKey {
            time: 1.,
            value: 10.,
        },
    ];
    valid.texture = Some(GpuParticleTexture {
        asset: "a".repeat(64),
        columns: 4,
        rows: 2,
        frame_ticks: 7,
        looped: true,
    });
    valid.validate().unwrap();
    assert_ne!(
        gpu_particle_source_hash(&source).unwrap(),
        gpu_particle_source_hash(&valid).unwrap()
    );
    for value in [
        json!([{ "time":0, "value":1}]),
        json!([{"time":0,"value":0},{"time":0,"value":1}]),
        json!([{"time":0,"value":101},{"time":1,"value":1}]),
        json!([{"time":0,"value":1},{"time":0.9,"value":1}]),
    ] {
        let mut malformed = serde_json::to_value(&valid).unwrap();
        malformed["size_curve"] = value;
        assert!(
            serde_json::from_value::<engine_model::gpu_particles::GpuParticleEmitter>(malformed)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    let mut too_many = valid.clone();
    too_many.size_curve = (0..9)
        .map(|i| GpuParticleScalarKey {
            time: i as f32 / 8.,
            value: 1.,
        })
        .collect();
    assert!(too_many.validate().is_err());
    let mut invalid = valid.clone();
    invalid.rotation_curve[0].value = f32::INFINITY;
    assert!(invalid.validate().is_err());
    let mut invalid = valid.clone();
    invalid.color_curve[0].value[3] = -0.1;
    assert!(invalid.validate().is_err());
    for (field, value) in [
        ("asset", json!("A".repeat(64))),
        ("rows", json!(0)),
        ("columns", json!(65)),
        ("frame_ticks", json!(0)),
    ] {
        let mut malformed = serde_json::to_value(&valid).unwrap();
        malformed["texture"][field] = value;
        assert!(
            serde_json::from_value::<engine_model::gpu_particles::GpuParticleEmitter>(malformed)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    let run = builder().build(scene(), 0).unwrap();
    assert!(
        run.edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0 = valid.clone();
            Ok(())
        })
        .is_err()
    );
    let mut changed = run
        .edited_candidate(|world| {
            world.get_mut::<GpuParticleEmitter>(ID).unwrap().0 = valid.clone();
            restart_gpu_particles(world, ID)
        })
        .unwrap();
    changed.advance(17, InputState::default()).unwrap();
    let mut restored = changed
        .restored_candidate(changed.checkpoint().unwrap())
        .unwrap();
    changed.advance(77, InputState::default()).unwrap();
    restored.advance(77, InputState::default()).unwrap();
    assert_eq!(
        changed.checkpoint().unwrap(),
        restored.checkpoint().unwrap()
    );
}
