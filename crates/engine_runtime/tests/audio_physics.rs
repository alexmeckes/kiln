#[allow(dead_code)]
#[path = "../../engine_features/examples/support/audio_physics.rs"]
mod fixture;
use engine_features::*;
use engine_runtime::Simulation;
#[test]
fn empty_physical_world_still_installs_declared_audio_query_backend() {
    for xy in [false, true] {
        let mut source = fixture::scene(xy);
        source.entities.remove(fixture::WALL);
        let run = Simulation::new(source, 19).unwrap();
        let w = run.engine().world();
        assert!(if xy {
            w.extension::<AudioPhysics2dQuery>().is_some()
        } else {
            w.extension::<AudioPhysics3dQuery>().is_some()
        });
    }
}

#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;

#[test]
fn persistent_audio_requeries_destination_and_continues_saved_phase() {
    use engine_runtime::session::WorldSession;
    let mut source = layers::bundle();
    let base = source.scenes.get_mut(layers::BASE).unwrap();
    for (id, mut entity) in fixture::scene(false).entities {
        if id == fixture::MIXER || id == fixture::LISTENER {
            entity
                .components
                .insert(PERSISTENT_ENTITY.into(), serde_json::json!({}));
        }
        base.entities.insert(id, entity);
    }
    let builder = || {
        let mut b = layers::builder().unwrap();
        fixture::configure(&mut b, false).unwrap();
        b
    };
    let mut session = WorldSession::from_builder(source.clone(), 19, builder()).unwrap();
    for _ in 0..3 {
        session.step(Default::default()).unwrap();
    }
    let before = extract_audio_mix(session.active().engine().world())
        .unwrap()
        .unwrap();
    assert_eq!(before.voices[0].occlusion_gain, 0.2);
    session
        .prepare_transition(layers::OUT, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    let after = extract_audio_mix(session.active().engine().world())
        .unwrap()
        .unwrap();
    assert_eq!(after.voices.len(), 1);
    assert_eq!(after.voices[0].pitch_q8, before.voices[0].pitch_q8);
    assert_eq!(
        after.voices[0].position_ticks,
        before.voices[0].position_ticks
    );
    assert_eq!(
        after.voices[0].position_fraction,
        before.voices[0].position_fraction
    );
    assert_eq!(after.voices[0].occlusion_gain, 1.);
    assert!(after.voices[0].physics_hit.is_none());
    let save = session.save_game("audio-travel").unwrap();
    let mut restored = WorldSession::from_builder_save(source, save, builder()).unwrap();
    for _ in 0..20 {
        session.step(Default::default()).unwrap();
        restored.step(Default::default()).unwrap();
        assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(
            session.active().try_checkpoint().unwrap(),
            restored.active().try_checkpoint().unwrap()
        );
        assert_eq!(
            extract_audio_mix(session.active().engine().world()).unwrap(),
            extract_audio_mix(restored.active().engine().world()).unwrap()
        );
    }
}
