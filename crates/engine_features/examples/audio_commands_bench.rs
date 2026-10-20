//! Mixer command and idle-tick CPU timing; uses the existing audio fixture.
#[path = "support/audio_mixer.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::InputState;
use engine_features::{AUDIO_MIXER, AudioMixerState, AudioPlayOptions, play_cue};
use std::time::Instant;

fn main() -> Result<(), String> {
    let mut source = fixture::source();
    source.music = None;
    source.ducks.clear();
    source.voice_limit = 64;
    let cue = source.cues["ping"].clone();
    for i in 0..32 {
        source.cues.insert(format!("effect{i:02}"), cue.clone());
    }
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::MIXER)
        .unwrap()
        .components
        .insert(AUDIO_MIXER.into(), serde_json::json!(source));
    let mut run = fixture::builder()?.build(scene, 17)?;
    let initial = run
        .world()
        .get::<AudioMixerState>(fixture::MIXER)
        .unwrap()
        .clone();
    let mut commands = Vec::new();
    let candidate = run.edited_candidate(|world| {
        for _ in 0..64 {
            *world.get_mut::<AudioMixerState>(fixture::MIXER).unwrap() = initial.clone();
            let start = Instant::now();
            for cue in [
                "effect00", "effect01", "effect00", "effect02", "effect01", "effect03",
            ] {
                play_cue(world, fixture::MIXER, cue, AudioPlayOptions::default())?;
            }
            commands.push(start.elapsed().as_secs_f64() * 1000.);
        }
        Ok(())
    })?;
    let mut idle = Vec::new();
    for _ in 0..64 {
        let start = Instant::now();
        run.step(InputState::default())?;
        idle.push(start.elapsed().as_secs_f64() * 1000.);
    }
    commands.sort_by(f64::total_cmp);
    idle.sort_by(f64::total_cmp);
    println!(
        "{}",
        serde_json::json!({
            "cues":38, "samples":64, "commands_per_sample":6,
            "commands_median_ms":commands[32], "commands_p95_ms":commands[60],
            "idle_tick_median_ms":idle[32], "idle_tick_p95_ms":idle[60],
            "mixer_hash":engine_core::canonical_hash(candidate.world().get::<AudioMixerState>(fixture::MIXER).unwrap())?,
            "scope":"Command-only and complete idle fixed-tick CPU; no devices, GPU or startup timing"
        })
    );
    Ok(())
}
