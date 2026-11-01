#[path = "support/audio_bundles.rs"]
mod bundles;
#[path = "support/audio_mixer.rs"]
mod demo;
use engine_core::InputState;
use engine_features::*;
use serde_json::{Value, json};
fn run() -> Result<Value, String> {
    let mut run = demo::builder()?.build(demo::scene(), 41)?;
    let mut frames =
        vec![json!({"snapshot":run.snapshot()?,"mix":extract_audio_mix(run.world())?})];
    for action in [
        "ping", "ping", "combat", "low", "low", "ping", "high", "fade", "pause", "", "resume",
        "spatial", "combat", "", "", "",
    ] {
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            demo::input(action)
        })?;
        frames.push(
            json!({"snapshot":run.snapshot()?,"mix":extract_audio_mix(run.world())?,
            "admission":inspect_audio_cue(run.world(),demo::MIXER,"ping",&Default::default())?}),
        );
    }
    let checkpoint = run.checkpoint()?;
    let before = run.snapshot()?;
    for _ in 0..3 {
        extract_audio_mix(run.world())?;
        inspect_audio_cue(run.world(), demo::MIXER, "ping", &Default::default())?;
    }
    if run.snapshot()? != before {
        return Err("Mix projection changed simulation".into());
    }
    run.advance(29, InputState::default())?;
    let expected = run.snapshot()?;
    let expected_mix = extract_audio_mix(run.world())?;
    run.restore(checkpoint.clone())?;
    run.advance(29, InputState::default())?;
    if run.snapshot()? != expected || extract_audio_mix(run.world())? != expected_mix {
        return Err("Mixer restore diverged".into());
    }
    run.step(demo::input("pause"))?;
    let paused_checkpoint = run.checkpoint()?;
    run.advance(4, InputState::default())?;
    let paused = run.snapshot()?;
    run.restore(paused_checkpoint.clone())?;
    run.advance(4, InputState::default())?;
    if run.snapshot()? != paused {
        return Err("Paused mixer restore diverged".into());
    }
    let preview = preview_audio_mixer(
        &demo::source(),
        &[
            AudioPreviewCommand::Play {
                at: 0,
                cue: "ping".into(),
                options: Default::default(),
            },
            AudioPreviewCommand::Music {
                at: 2,
                state: "combat".into(),
                quantize_ticks: 6,
                fade_ticks: 4,
            },
            AudioPreviewCommand::Bus {
                at: 4,
                bus: "master".into(),
                gain: 0.2,
                fade_ticks: 4,
            },
            AudioPreviewCommand::Pause {
                at: 7,
                paused: true,
            },
            AudioPreviewCommand::Pause {
                at: 9,
                paused: false,
            },
        ],
        10,
    )?;
    Ok(
        json!({"catalog":run.catalog(),"frames":frames,"checkpoint":checkpoint,"after":expected,"mix_after":expected_mix,"paused_checkpoint":paused_checkpoint,"paused":paused,"preview":preview,"observation_read_only":true,"checkpoint_roundtrip":true}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_mixer_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!(
        "{}",
        if std::env::args().any(|a| a == "--bundles") {
            run_audio_bundles()
        } else {
            run_audio_mixer_demo()
        }
    );
}
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_bundles() -> String {
    match bundles::run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
