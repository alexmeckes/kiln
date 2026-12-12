#[path = "../examples/support/audio_mixer.rs"]
mod demo;
use engine_core::{Engine, InputState};
use engine_features::*;
use serde_json::json;
fn engine() -> Engine {
    demo::builder().unwrap().build(demo::scene(), 41).unwrap()
}
fn state(run: &Engine) -> &AudioMixerState {
    run.world().get::<AudioMixerState>(demo::MIXER).unwrap()
}
#[test]
fn admission_probe_is_read_only_and_matches_the_next_command() {
    let run = engine();
    let before = run.checkpoint().unwrap();
    for _ in 0..32 {
        assert!(
            inspect_audio_cue(run.world(), demo::MIXER, "ping", &Default::default())
                .unwrap()
                .accepted()
        );
    }
    assert!(inspect_audio_cue(run.world(), demo::MIXER, "absent", &Default::default()).is_err());
    assert_eq!(run.checkpoint().unwrap(), before);
    let candidate = run
        .edited_candidate(|world| {
            for cue in ["ping", "ping", "low", "low", "high", "spatial"] {
                let options = AudioPlayOptions {
                    position: (cue == "spatial").then_some([3., 0., 0.]),
                    ..Default::default()
                };
                let before = world.get::<AudioMixerState>(demo::MIXER).unwrap().clone();
                let observed = inspect_audio_cue(world, demo::MIXER, cue, &options)?;
                assert_eq!(world.get::<AudioMixerState>(demo::MIXER).unwrap(), &before);
                let played = play_cue(world, demo::MIXER, cue, options)?;
                assert_eq!(observed.reason, played.reason);
                assert_eq!(observed.stolen_voice, played.stolen_voice);
            }
            Ok(())
        })
        .unwrap();
    let saved = candidate.checkpoint().unwrap();
    let mut restored = engine();
    restored.restore(saved.clone()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    assert_eq!(
        inspect_audio_cue(candidate.world(), demo::MIXER, "low", &Default::default()).unwrap(),
        inspect_audio_cue(restored.world(), demo::MIXER, "low", &Default::default()).unwrap()
    );
}

#[test]
fn admitted_source_cache_cannot_hide_live_source_or_state_edits() {
    let run = engine();
    run.edited_candidate(|world| {
        play_cue(world, demo::MIXER, "ping", Default::default())?;
        let source = world.get::<AudioMixer>(demo::MIXER).unwrap().clone();
        let before = world.get::<AudioMixerState>(demo::MIXER).unwrap().clone();
        world
            .get_mut::<AudioMixer>(demo::MIXER)
            .unwrap()
            .cues
            .get_mut("ping")
            .unwrap()
            .cooldown_ticks += 1;
        assert!(inspect_audio_cue(world, demo::MIXER, "ping", &Default::default()).is_err());
        assert!(play_cue(world, demo::MIXER, "ping", Default::default()).is_err());
        assert_eq!(world.get::<AudioMixerState>(demo::MIXER).unwrap(), &before);
        *world.get_mut::<AudioMixer>(demo::MIXER).unwrap() = source;
        world
            .get_mut::<AudioMixerState>(demo::MIXER)
            .unwrap()
            .source_hash = "0".repeat(64);
        assert!(inspect_audio_cue(world, demo::MIXER, "ping", &Default::default()).is_err());
        *world.get_mut::<AudioMixerState>(demo::MIXER).unwrap() = before;
        assert_eq!(
            inspect_audio_cue(world, demo::MIXER, "ping", &Default::default())?.reason,
            AudioDecisionReason::Cooldown
        );
        Ok(())
    })
    .unwrap();
}
fn checksum(cp: &mut engine_core::Checkpoint) {
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
}
#[test]
fn admission_has_observable_cooldown_concurrency_priority_and_protected_music() {
    let mut run = engine();
    assert_eq!(state(&run).voices.len(), 2);
    run.step(demo::input("ping")).unwrap();
    run.step(demo::input("ping")).unwrap();
    assert_eq!(
        state(&run).decisions.last().unwrap().reason,
        AudioDecisionReason::Cooldown
    );
    run.step(demo::input("low")).unwrap();
    assert_eq!(state(&run).voices.len(), 4);
    run.step(demo::input("low")).unwrap();
    assert_eq!(
        state(&run).decisions.last().unwrap().reason,
        AudioDecisionReason::Concurrency
    );
    run.step(demo::input("ping")).unwrap();
    assert_eq!(
        state(&run).decisions.last().unwrap().reason,
        AudioDecisionReason::VoiceLimit
    );
    let oldest = state(&run)
        .voices
        .iter()
        .find(|v| v.music_layer.is_none())
        .unwrap()
        .id;
    run.step(demo::input("high")).unwrap();
    let receipt = state(&run).decisions.last().unwrap();
    assert_eq!(receipt.reason, AudioDecisionReason::Stolen);
    assert_eq!(receipt.stolen_voice, Some(oldest));
    assert_eq!(
        state(&run)
            .voices
            .iter()
            .filter(|v| v.music_layer.is_some())
            .count(),
        2
    );
    assert!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .any(|e| e.kind == "audio.cue")
    );
}
#[test]
fn music_boundaries_crossfades_and_repeated_requests_retain_phase() {
    let mut run = engine();
    run.advance(2, InputState::default()).unwrap();
    run.step(demo::input("combat")).unwrap();
    assert_eq!(
        state(&run)
            .music
            .as_ref()
            .unwrap()
            .pending
            .as_ref()
            .unwrap()
            .at_clock,
        6
    );
    for _ in 0..3 {
        run.step(demo::input("combat")).unwrap();
    }
    let music = state(&run).music.as_ref().unwrap();
    assert_eq!(music.current, "combat");
    assert!(music.pending.is_none());
    assert_eq!(music.layers["drums"].value(), 0.);
    for index in 1..=4 {
        run.step(demo::input("combat")).unwrap();
        assert_eq!(
            state(&run).music.as_ref().unwrap().layers["drums"].value(),
            index as f32 / 4.
        );
    }
    assert!(state(&run).voices.iter().all(|v| v.position_ticks == 10));
    run.advance(4, InputState::default()).unwrap();
    assert!(state(&run).voices.iter().all(|v| v.position_ticks == 2));
}
#[test]
fn bus_fades_duck_envelopes_and_child_solo_route_through_ancestors() {
    let mut run = engine();
    run.step(demo::input("low")).unwrap();
    assert_eq!(state(&run).ducks[0].value(), 0.625);
    run.step(demo::input("fade")).unwrap();
    assert_eq!(state(&run).ducks[0].value(), 0.25);
    assert_eq!(state(&run).buses["master"].gain.value(), 0.8125);
    run.step(demo::input("solo")).unwrap();
    let mix = extract_audio_mix(run.world()).unwrap().unwrap();
    assert_eq!(
        mix.voices.iter().find(|v| v.cue == "low").unwrap().gain,
        0.46875
    );
    assert!(
        mix.voices
            .iter()
            .filter(|v| v.music_layer.is_some())
            .all(|v| v.gain == 0.)
    );
    run.advance(7, InputState::default()).unwrap();
    assert_eq!(state(&run).ducks[0].value(), 1.);
    assert_eq!(state(&run).buses["master"].gain.value(), 0.25);
}
#[test]
fn pause_freezes_every_audio_clock_and_preview_can_resume_independently() {
    let mut run = engine();
    run.step(demo::input("ping")).unwrap();
    run.step(demo::input("combat")).unwrap();
    run.step(demo::input("pause")).unwrap();
    let before = state(&run).clone();
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(state(&run), &before);
    assert!(extract_audio_mix(run.world()).unwrap().unwrap().paused);
    run.step(demo::input("resume")).unwrap();
    assert_eq!(state(&run).clock, before.clock + 1);
    let commands = vec![
        AudioPreviewCommand::Play {
            at: 0,
            cue: "low".into(),
            options: Default::default(),
        },
        AudioPreviewCommand::Pause {
            at: 2,
            paused: true,
        },
        AudioPreviewCommand::Pause {
            at: 7,
            paused: false,
        },
    ];
    let preview = preview_audio_mixer(&demo::source(), &commands, 9).unwrap();
    assert_eq!(preview.state.clock, 4);
    assert_eq!(
        preview
            .state
            .voices
            .iter()
            .find(|v| v.cue == "low")
            .unwrap()
            .position_ticks,
        4
    );
}
#[test]
fn restore_continues_pending_transition_duck_fade_variation_and_pause_exactly() {
    let mut run = engine();
    run.step(demo::input("ping")).unwrap();
    run.step(demo::input("combat")).unwrap();
    run.step(demo::input("fade")).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    for action in ["ping", "high", "pause", "", "resume", "spatial", "", "", ""] {
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            demo::input(action)
        })
        .unwrap();
    }
    let expected = run.snapshot().unwrap();
    let mix = extract_audio_mix(run.world()).unwrap();
    run.restore(checkpoint).unwrap();
    for action in ["ping", "high", "pause", "", "resume", "spatial", "", "", ""] {
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            demo::input(action)
        })
        .unwrap();
    }
    assert_eq!(run.snapshot().unwrap(), expected);
    assert_eq!(extract_audio_mix(run.world()).unwrap(), mix);
    let before = run.checkpoint().unwrap();
    for _ in 0..3 {
        extract_audio_mix(run.world()).unwrap();
    }
    assert_eq!(run.checkpoint().unwrap(), before);
}
#[test]
fn forged_checkpoint_source_voice_randomness_clock_music_and_ramps_fail_atomically() {
    let mut run = engine();
    run.step(demo::input("ping")).unwrap();
    run.step(demo::input("combat")).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    for (path, value) in [
        ("/source_hash", json!("f".repeat(64))),
        ("/voices/2/random_gain", json!(3.0)),
        ("/voices/2/position_ticks", json!(7)),
        ("/voices/0/position_ticks", json!(5)),
        ("/music/layers/drums/target", json!(3.0)),
        ("/ducks/0/target", json!(0.7)),
        ("/buses/master/gain/elapsed", json!(5)),
        ("/next_voice_id", json!(1)),
        ("/request_counter", json!(0)),
    ] {
        let mut bad = checkpoint.clone();
        let source = bad
            .scene
            .entities
            .get_mut(demo::MIXER)
            .unwrap()
            .components
            .get_mut(AUDIO_MIXER_STATE)
            .unwrap();
        *source.pointer_mut(path).unwrap() = value;
        checksum(&mut bad);
        let before = run.snapshot().unwrap();
        assert!(run.restore(bad).is_err(), "accepted forged {path}");
        assert_eq!(run.snapshot().unwrap(), before);
    }
}
#[test]
fn validation_rejects_bus_cycles_score_drift_capacity_and_bad_spatial_requests() {
    let mut source = demo::source();
    source.buses.get_mut("sfx").unwrap().parent = Some("ui".into());
    assert!(validate_audio_mixer(&source).is_err());
    let mut source = demo::source();
    source.cues.get_mut("drums").unwrap().variants[0].duration_ticks = 13;
    assert!(validate_audio_mixer(&source).is_err());
    let mut source = demo::source();
    source.voice_limit = 1;
    assert!(validate_audio_mixer(&source).is_err());
    assert!(
        preview_audio_mixer(
            &demo::source(),
            &[AudioPreviewCommand::Play {
                at: 0,
                cue: "spatial".into(),
                options: Default::default()
            }],
            1
        )
        .is_err()
    );
    let mut scene = demo::scene();
    scene.entities.insert(
        "a0d20000-0000-4000-8000-000000000002".into(),
        scene.entities[demo::MIXER].clone(),
    );
    assert!(demo::builder().unwrap().build(scene, 0).is_err());
}
#[test]
fn spatial_attenuation_and_private_variation_are_bounded_reproducible() {
    let linear = AudioSpatial {
        room_mask: 0,
        occlusion_mask: 0,
        physics: None,
        min_distance: 1.,
        max_distance: 9.,
        rolloff: AudioRolloff::Linear,
    };
    assert_eq!(audio_spatial_gain(&linear, [0., 0., 0.], [0., 0., 0.]), 1.);
    assert_eq!(audio_spatial_gain(&linear, [5., 0., 0.], [0., 0., 0.]), 0.5);
    assert_eq!(audio_spatial_gain(&linear, [9., 0., 0.], [0., 0., 0.]), 0.);
    let inverse = AudioSpatial {
        rolloff: AudioRolloff::Inverse,
        ..linear
    };
    assert_eq!(
        audio_spatial_gain(&inverse, [4., 0., 0.], [0., 0., 0.]),
        0.25
    );
    let command = AudioPreviewCommand::Play {
        at: 0,
        cue: "ping".into(),
        options: Default::default(),
    };
    let a = preview_audio_mixer(&demo::source(), std::slice::from_ref(&command), 1).unwrap();
    let b = preview_audio_mixer(&demo::source(), &[command], 1).unwrap();
    assert_eq!(a, b);
}

#[test]
fn scene_decode_reuse_preserves_malformed_capacity_and_fresh_source_checks() {
    let builder = demo::builder().unwrap();
    let registry = builder.model_registry();
    let mut scene = demo::scene();
    let other = "a0d20000-0000-4000-8000-000000000002";
    let mut malformed = scene.entities[demo::MIXER].clone();
    malformed.components.insert(AUDIO_MIXER.into(), json!(null));
    scene.entities.insert(other.into(), malformed);
    let diagnostics = scene.validate_with_registry(registry);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "invalid_component" && d.path.contains(other))
    );
    assert!(diagnostics.iter().any(|d| d.code == "audio_mixer_capacity"));
    scene.entities.remove(other);
    assert!(scene.validate_with_registry(registry).is_empty());
    let mixer = scene
        .entities
        .get_mut(demo::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap();
    mixer["cues"]["spatial"]["spatial"]["occlusion_mask"] = json!(1);
    assert!(
        scene
            .validate_with_registry(registry)
            .iter()
            .any(|d| d.code == "audio_environment")
    );
}
