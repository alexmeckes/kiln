//! Checked systems can call engine helpers, but only with every declaration the helper needs.
#[path = "../examples/support/audio_mixer.rs"]
mod audio;
#[path = "../examples/support/particles.rs"]
mod particles;
use engine_core::system_access::{CheckedSystemFn, ENTITIES, EVENTS};
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor};
use engine_features::*;
use engine_model::{Scene, TRANSFORM};

fn stepped(
    mut builder: EngineBuilder,
    scene: Scene,
    reads: &[&str],
    writes: &[&str],
    run: CheckedSystemFn,
) -> Result<Engine, String> {
    let mut system = SystemDescriptor::new("game.checked");
    for name in reads {
        system = system.reads(*name);
    }
    for name in writes {
        system = system.writes(*name);
    }
    builder.add_checked_system(system, run)?;
    let mut engine = builder.build(scene, 7)?;
    engine.step(InputState::default())?;
    Ok(engine)
}

/// Runs with every declaration, then checks that removing any one is refused by name.
fn needs_every_declaration(
    setup: impl Fn() -> (EngineBuilder, Scene),
    reads: &[&str],
    writes: &[&str],
    run: CheckedSystemFn,
) -> Engine {
    let without = |names: &[&'static str], removed: usize| -> Vec<&'static str> {
        let mut names = names.to_vec();
        names.remove(removed);
        names
    };
    let reads: Vec<&'static str> = reads.iter().map(|n| &*n.to_string().leak()).collect();
    let writes: Vec<&'static str> = writes.iter().map(|n| &*n.to_string().leak()).collect();
    let refused = |reads: &[&str], writes: &[&str], name: &str| {
        let (builder, scene) = setup();
        let error = stepped(builder, scene, reads, writes, run).err().unwrap();
        assert!(error.contains(&format!("of {name}")), "{name}: {error}");
    };
    for (index, name) in reads.iter().enumerate() {
        refused(&without(&reads, index), &writes, name);
    }
    for (index, name) in writes.iter().enumerate() {
        refused(&reads, &without(&writes, index), name);
    }
    let (builder, scene) = setup();
    stepped(builder, scene, &reads, &writes, run).unwrap()
}

#[test]
fn particle_bursts() {
    let source = || ParticleEmitter {
        autoplay: false,
        ..Default::default()
    };
    let engine = needs_every_declaration(
        || (particles::builder().unwrap(), particles::scene(source())),
        &[PARTICLE_EMITTER, TRANSFORM, ENTITIES],
        &[PARTICLE_STATE],
        |world, _| emit_particles(world, particles::EMITTER, 3, None),
    );
    let state = engine.world().get::<ParticleState>(particles::EMITTER);
    assert!(state.unwrap().playing);
}

#[test]
fn cues_and_music() {
    let engine = needs_every_declaration(
        || (audio::builder().unwrap(), audio::scene()),
        &[AUDIO_MIXER, ENTITIES],
        &[AUDIO_MIXER_STATE, AUDIO_SOURCE_CACHE, EVENTS],
        |world, _| {
            set_music_state(world, audio::MIXER, "combat", 1, 0)?;
            assert!(
                play_cue(world, audio::MIXER, "ping", Default::default())?
                    .voice
                    .is_some()
            );
            Ok(())
        },
    );
    let state = engine.world().get::<AudioMixerState>(audio::MIXER);
    assert_eq!(state.unwrap().decisions.last().unwrap().cue, "ping");
}

#[test]
fn a_refused_helper_changes_nothing_and_cannot_be_ignored() {
    let mut builder = audio::builder().unwrap();
    builder
        .add_checked_system(
            SystemDescriptor::new("game.checked")
                .reads(AUDIO_MIXER)
                .reads(ENTITIES),
            |world, _| {
                let _ignored = play_cue(world, audio::MIXER, "ping", Default::default());
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(audio::scene(), 7).unwrap();
    let error = engine.step(InputState::default()).unwrap_err();
    assert!(
        error.contains("undeclared write of engine.audio_mixer_state@1"),
        "{error}"
    );
    let state = engine.world().get::<AudioMixerState>(audio::MIXER);
    assert!(
        state
            .unwrap()
            .decisions
            .iter()
            .all(|decision| decision.cue != "ping")
    );
}

#[test]
fn scene_transitions() {
    const EDGE: &str = "10000000-0000-4000-8000-00000000000e";
    let outcome = |reads: &[&str], writes: &[&str]| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesTypesPlugin).unwrap();
        stepped(builder, audio::scene(), reads, writes, |world, _| {
            request_scene_transition(world, EDGE)
        })
        .err()
        .unwrap()
    };
    let refused = outcome(&[], &[SESSION_TRANSITION]);
    assert!(refused.contains("undeclared read of engine.session_context@1"));
    let refused = outcome(&[SESSION_CONTEXT], &[]);
    assert!(refused.contains("undeclared write of engine.session_transition@1"));
    // Admitted, so the helper gives its ordinary answer outside a campaign.
    let ordinary = outcome(&[SESSION_CONTEXT], &[SESSION_TRANSITION]);
    assert!(
        ordinary.contains("require an active campaign session"),
        "{ordinary}"
    );
}
