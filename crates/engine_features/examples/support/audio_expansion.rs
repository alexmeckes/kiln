#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const MIXER: &str = "78000000-0000-4000-8000-000000000001";
pub const LISTENER: &str = "78000000-0000-4000-8000-000000000002";
pub const BOX: &str = "78000000-0000-4000-8000-000000000003";
pub fn source() -> AudioMixer {
    serde_json::from_value(json!({"seed":51,"buses":{"master":{}},"cues":{
 "varied":{"bus":"master","variants":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","duration_ticks":17}],"pitch":[0.8,1.3],"looped":true,"spatial":{"min_distance":1,"max_distance":100,"occlusion_mask":1},"dsp":{"high_pass_hz":80,"low_pass_hz":10000,"compressor":{"threshold_db":-18}}},
 "slow":{"bus":"master","variants":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","duration_ticks":4}],"pitch":[0.5,0.5]},
 "fast":{"bus":"master","variants":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","duration_ticks":4}],"pitch":[2,2]}
}})).unwrap()
}
fn entity(components: BTreeMap<String, Value>) -> EntityDef {
    EntityDef {
        label: "Audio fixture".into(),
        parent: None,
        components,
    }
}
pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "78000000-0000-4000-8000-000000000000".into(),
        label: "Audio effects fixture".into(),
        entities: BTreeMap::from([
            (
                MIXER.into(),
                entity(BTreeMap::from([(AUDIO_MIXER.into(), json!(source()))])),
            ),
            (
                LISTENER.into(),
                entity(BTreeMap::from([
                    (AUDIO_LISTENER.into(), json!({})),
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [-4., 0., 0.],
                            ..Default::default()
                        }),
                    ),
                ])),
            ),
            (
                BOX.into(),
                entity(BTreeMap::from([
                    (
                        AUDIO_OCCLUDER.into(),
                        json!({"size":[1,4,4],"gain":0.25,"low_pass_hz":800}),
                    ),
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                ])),
            ),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.add_startup_system(
        SystemDescriptor::new("audio.fixture.initialize").after("features.initialize"),
        |w, _| {
            for cue in ["varied", "slow", "fast"] {
                play_cue(
                    w,
                    MIXER,
                    cue,
                    AudioPlayOptions {
                        position: if cue == "varied" {
                            Some([4., 0., 0.])
                        } else {
                            None
                        },
                        ..Default::default()
                    },
                )?;
            }
            Ok(())
        },
    )?;
    for action in ["pause", "resume", "move", "mask"] {
        b.register_action(action, "Audio fixture control", 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("audio.fixture.control").before("features.audio_mixer"),
        |w, c| {
            if c.input.action("pause") > 0. {
                set_audio_mixer_paused(w, MIXER, true)?;
            }
            if c.input.action("resume") > 0. {
                set_audio_mixer_paused(w, MIXER, false)?;
            }
            if c.input.action("move") > 0. {
                w.get_mut::<Transform>(BOX).unwrap().translation[1] = 10.;
            }
            if c.input.action("mask") > 0. {
                w.get_mut::<Transform>(BOX).unwrap().translation[1] = 0.;
                w.get_mut::<AudioOccluder>(BOX).unwrap().mask = 2;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn input(action: &str) -> InputState {
    let mut i = InputState::default();
    if !action.is_empty() {
        i.actions.insert(action.into(), 1.);
    }
    i
}
pub fn run() -> Result<Value, String> {
    let mut e = builder()?.build(scene(), 11)?;
    let before = e.snapshot()?;
    let initial = extract_audio_mix(e.world())?.unwrap();
    if e.snapshot()? != before {
        return Err("Audio projection mutated state".into());
    }
    let v = initial.voices.iter().find(|v| v.cue == "varied").unwrap();
    if v.occluders != [BOX] || v.occlusion_gain != 0.25 || v.dsp.low_pass_hz != Some(800.) {
        return Err("Occlusion intent incorrect".into());
    }
    e.advance(3, Default::default())?;
    let saved = e.checkpoint()?;
    let mut r = e.restored_candidate(saved.clone())?;
    let mut samples = vec![];
    for action in [
        "pause", "", "resume", "move", "", "mask", "", "", "", "", "", "", "", "", "", "", "", "",
        "", "", "", "", "", "", "", "", "", "",
    ] {
        e.step(input(action))?;
        r.step(input(action))?;
        let mix = extract_audio_mix(e.world())?;
        if e.snapshot()? != r.snapshot()?
            || e.checkpoint()? != r.checkpoint()?
            || mix != extract_audio_mix(r.world())?
        {
            return Err("Audio saved continuation diverged".into());
        }
        samples.push(json!({"mix":mix,"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}));
    }
    let mut device_frames = BTreeMap::new();
    for (name, pitch, dsp) in [
        ("plain", 1., json!({})),
        ("fast", 2., json!({})),
        ("slow", 0.5, json!({})),
        ("lowpass", 1., json!({"low_pass_hz":200})),
        ("highpass", 1., json!({"high_pass_hz":6000})),
        (
            "compressed",
            1.,
            json!({"compressor":{"threshold_db":-24,"knee_db":0,"ratio":20,"attack":0,"release":0.1}}),
        ),
    ] {
        let mut source = source();
        source.cues.retain(|key, _| key == "fast");
        let cue = source.cues.get_mut("fast").unwrap();
        cue.pitch = [pitch; 2];
        cue.variants[0].duration_ticks = 60;
        cue.dsp = serde_json::from_value(dsp).map_err(|e| e.to_string())?;
        device_frames.insert(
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
    Ok(json!({"initial":initial,"saved":saved,"samples":samples,"device_frames":device_frames}))
}
