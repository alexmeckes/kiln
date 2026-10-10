#[path = "../../engine_features/examples/support/sequence.rs"]
mod fixture;
use engine_core::{EngineBuilder, SystemDescriptor};
use engine_features::sequence::{SEQUENCE_STATE, SequenceState};
use engine_runtime::Simulation;
use serde_json::json;

fn hostile_factory() -> Result<EngineBuilder, String> {
    let mut builder = fixture::builder()?;
    builder.add_startup_system(SystemDescriptor::new("game.forbidden_startup"), |_, _| {
        Err("Game startup must not execute in a sequence preview".into())
    })?;
    builder.add_system(SystemDescriptor::new("game.forbidden_tick"), |_, _| {
        Err("Game tick must not execute in a sequence preview".into())
    })?;
    builder.add_reconcile_system(SystemDescriptor::new("game.forbidden_reconcile"), |_, _| {
        Err("Game reconciliation must not execute in a sequence preview".into())
    })?;
    builder.add_restore_validator(|_| {
        Err("Game restore must not execute in a sequence preview".into())
    });
    Ok(builder)
}

#[test]
fn selected_application_preview_executes_only_narrow_feature_schedule() {
    // Application installation is thread-local; this test cannot replace another
    // test's factory or make its registration order affect the outcome.
    std::thread::spawn(|| {
        engine_runtime::install_application(hostile_factory).unwrap();
        let scene = fixture::scene();
        assert!(Simulation::new(scene.clone(), 43).is_err());
        let authored = serde_json::to_value(&scene).unwrap();
        let mut preview =
            Simulation::sequence_preview(scene.clone(), fixture::OWNER, 7, 43).unwrap();
        assert_eq!(
            preview
                .engine()
                .world()
                .get::<SequenceState>(fixture::OWNER)
                .unwrap()
                .position_ticks,
            7
        );
        assert!(
            !scene.entities[fixture::OWNER]
                .components
                .contains_key(SEQUENCE_STATE)
        );
        assert_eq!(serde_json::to_value(scene).unwrap(), authored);
        let checkpoint = preview.try_checkpoint().unwrap();
        preview.engine_mut().advance(5, fixture::input()).unwrap();
        let expected = preview.try_snapshot().unwrap();
        preview.restore(checkpoint).unwrap();
        preview.engine_mut().advance(5, fixture::input()).unwrap();
        assert_eq!(preview.try_snapshot().unwrap(), expected);
        assert!(Simulation::sequence_preview(fixture::scene(), fixture::OWNER, 601, 43).is_err());
    })
    .join()
    .unwrap();
}

#[test]
fn camera_observes_initial_sequence_pose_and_unrelated_effects_remain_paused() {
    std::thread::spawn(|| {
        engine_runtime::install_application(fixture::builder).unwrap();
        let mut scene = fixture::scene();
        scene
            .entities
            .get_mut(fixture::CAMERA)
            .unwrap()
            .components
            .remove("engine.camera2d@1");
        scene
            .entities
            .get_mut(fixture::CAMERA)
            .unwrap()
            .components
            .insert(
                "engine.follow_camera@1".into(),
                json!({"target":fixture::OBJECT,"offset":[0,1,0]}),
            );
        let mut sequence: engine_features::Sequence = serde_json::from_value(
            scene.entities[fixture::OWNER].components["engine.sequence@1"].clone(),
        )
        .unwrap();
        sequence
            .tracks
            .retain(|track| track.target.property != "camera2d.height");
        sequence.cues.clear();
        scene
            .entities
            .get_mut(fixture::OWNER)
            .unwrap()
            .components
            .insert(
                "engine.sequence@1".into(),
                serde_json::to_value(sequence).unwrap(),
            );
        let mut normal = Simulation::new(scene.clone(), 43).unwrap();
        let mut preview = Simulation::sequence_preview(scene, fixture::OWNER, 0, 43).unwrap();
        assert_eq!(
            engine_features::follow_camera_view(normal.engine().world()).unwrap(),
            engine_features::follow_camera_view(preview.engine().world()).unwrap()
        );
        normal.engine_mut().step(fixture::input()).unwrap();
        preview.engine_mut().step(fixture::input()).unwrap();
        assert_eq!(
            engine_features::follow_camera_view(normal.engine().world()).unwrap(),
            engine_features::follow_camera_view(preview.engine().world()).unwrap()
        );
        let particles = preview
            .engine()
            .world()
            .get::<engine_features::ParticleState>(fixture::EFFECT)
            .unwrap();
        assert!(!particles.playing);
        assert_eq!(particles.elapsed_ticks, 0);
        let mixer = preview
            .engine()
            .world()
            .get::<engine_features::AudioMixerState>(fixture::MIXER)
            .unwrap();
        assert!(mixer.paused);
    })
    .join()
    .unwrap();
}
