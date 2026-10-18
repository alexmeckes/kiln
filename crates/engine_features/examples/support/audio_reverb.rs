#[path = "audio_expansion.rs"]
mod base;
use engine_features::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub fn source() -> AudioMixer {
    let mut source = base::source();
    source.cues.get_mut("varied").unwrap().dsp.reverb = Some(AudioReverb::default());
    source
}
pub fn run() -> Result<Value, String> {
    let mut scene = base::scene();
    scene
        .entities
        .get_mut(base::MIXER)
        .unwrap()
        .components
        .insert(AUDIO_MIXER.into(), json!(source()));
    let mut engine = base::builder()?.build(scene, 11)?;
    engine.advance(7, Default::default())?;
    let saved = engine.checkpoint()?;
    let mut restored = engine.restored_candidate(saved.clone())?;
    let mut samples = vec![];
    for action in ["pause", "", "resume", "move", "", "mask", "", "", ""] {
        engine.step(base::input(action))?;
        restored.step(base::input(action))?;
        let mix = extract_audio_mix(engine.world())?;
        if engine.checkpoint()? != restored.checkpoint()?
            || mix != extract_audio_mix(restored.world())?
        {
            return Err("Reverb intent save continuation diverged".into());
        }
        samples.push(json!({"checkpoint":engine.checkpoint()?,"mix":mix}));
    }
    let mut frames = BTreeMap::new();
    for (name, reverb) in [
        ("dry", None),
        (
            "wet",
            Some(AudioReverb {
                wet: 1.,
                decay_seconds: 0.8,
                pre_delay_seconds: 0.04,
                damping: 0.,
                seed: 71,
                impulse: None,
            }),
        ),
        (
            "short",
            Some(AudioReverb {
                wet: 1.,
                decay_seconds: 0.15,
                pre_delay_seconds: 0.,
                damping: 0.,
                seed: 71,
                impulse: None,
            }),
        ),
        (
            "damped",
            Some(AudioReverb {
                wet: 1.,
                decay_seconds: 0.8,
                pre_delay_seconds: 0.04,
                damping: 1.,
                seed: 71,
                impulse: None,
            }),
        ),
        (
            "bypass",
            Some(AudioReverb {
                wet: 0.,
                ..Default::default()
            }),
        ),
    ] {
        let mut source = source();
        source.cues.retain(|key, _| key == "fast");
        let cue = source.cues.get_mut("fast").unwrap();
        cue.pitch = [1.; 2];
        cue.variants[0].duration_ticks = 1;
        cue.dsp.reverb = reverb;
        frames.insert(
            name,
            preview_audio_mixer(
                &source,
                &[AudioPreviewCommand::Play {
                    at: 0,
                    cue: "fast".into(),
                    options: Default::default(),
                }],
                0,
            )?
            .mix,
        );
    }
    Ok(json!({"saved":saved,"samples":samples,"frames":frames}))
}
