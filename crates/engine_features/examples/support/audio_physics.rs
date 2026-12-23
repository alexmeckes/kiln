//! Shared scene and assertions; dimensional examples supply only their plugin.
#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const MIXER: &str = "78100000-0000-4000-8000-000000000001";
pub const LISTENER: &str = "78100000-0000-4000-8000-000000000002";
pub const WALL: &str = "78100000-0000-4000-8000-000000000003";
pub fn scene(xy: bool) -> Scene {
    let mixer = json!({"buses":{"master":{}},"cues":{"tone":{"bus":"master","variants":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","duration_ticks":60}],"looped":true,"pitch":[1.5,1.5],"spatial":{"min_distance":1,"max_distance":100,"physics":{"dimension":if xy{"xy"}else{"xyz"},"gain":0.2,"low_pass_hz":500}}}}});
    let mut components = BTreeMap::from([(
        engine_model::TRANSFORM.into(),
        json!(Transform {
            scale: [0.4, 1., 1.],
            ..Default::default()
        }),
    )]);
    if xy {
        components.insert(
            "engine.rigid_body2d@1".into(),
            json!({"kind":"dynamic","velocity":[0,3],"gravity_scale":0}),
        );
        components.insert("engine.collider2d@1".into(), json!({"shape":"box"}));
    } else {
        components.insert("engine.rigid_body@1".into(),json!({"kind":"dynamic","mass":1,"restitution":0,"friction":0,"velocity":[0,3,0],"gravity_scale":0}));
        components.insert(
            "engine.collider@1".into(),
            json!({"shape":"box","sensor":false}),
        );
    }
    let entity = |components| EntityDef {
        label: "Physical acoustic fixture".into(),
        parent: None,
        components,
    };
    Scene {
        schema_version: 1,
        id: "78100000-0000-4000-8000-000000000000".into(),
        label: "Physical audio query fixture".into(),
        entities: BTreeMap::from([
            (
                MIXER.into(),
                entity(BTreeMap::from([(AUDIO_MIXER.into(), mixer)])),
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
            (WALL.into(), entity(components)),
        ]),
    }
}
pub fn configure(builder: &mut EngineBuilder, xy: bool) -> Result<(), String> {
    builder.add_startup_system(
        SystemDescriptor::new("audio.physics.fixture")
            .after("features.initialize")
            .after(if xy {
                "physics2d.initialize"
            } else {
                "physics.initialize"
            }),
        |world, _| {
            // Fresh destination startup must not replay a retained persistent voice.
            if world
                .get::<AudioMixerState>(MIXER)
                .is_some_and(|state| !state.voices.is_empty())
            {
                return Ok(());
            }
            play_cue(
                world,
                MIXER,
                "tone",
                AudioPlayOptions {
                    position: Some([4., 0., 0.]),
                    ..Default::default()
                },
            )?;
            Ok(())
        },
    )?;
    Ok(())
}
pub fn run(builder: EngineBuilder, xy: bool) -> Result<Value, String> {
    let source = scene(xy);
    let mut e = builder.build(source, 19)?;
    let before = e.snapshot()?;
    let initial = extract_audio_mix(e.world())?.unwrap();
    if before != e.snapshot()? {
        return Err("Physics audio query mutated solver state".into());
    }
    if initial.voices[0]
        .physics_hit
        .as_ref()
        .map(|h| h.entity.as_str())
        != Some(WALL)
        || initial.voices[0].occlusion_gain != 0.2
    {
        return Err("Physical wall did not occlude audio".into());
    }
    e.advance(3, InputState::default())?;
    let saved = e.checkpoint()?;
    let mut r = e.restored_candidate(saved.clone())?;
    let mut samples = vec![];
    for _ in 0..20 {
        e.step(Default::default())?;
        r.step(Default::default())?;
        let mix = extract_audio_mix(e.world())?;
        if e.snapshot()? != r.snapshot()?
            || e.checkpoint()? != r.checkpoint()?
            || mix != extract_audio_mix(r.world())?
        {
            return Err("Physical audio continuation diverged".into());
        }
        samples.push(json!({"mix":mix,"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}));
    }
    let final_mix = extract_audio_mix(e.world())?.unwrap();
    if final_mix.voices[0].physics_hit.is_some() || final_mix.voices[0].occlusion_gain != 1. {
        return Err("Moving physical wall did not release occlusion".into());
    }
    Ok(json!({"initial":initial,"saved":saved,"samples":samples,"final":final_mix}))
}
#[cfg(test)]
pub fn check_filters(builder: fn() -> Result<EngineBuilder, String>, xy: bool) {
    for sensor in [false, true] {
        let mut source = scene(xy);
        if sensor {
            source
                .entities
                .get_mut(WALL)
                .unwrap()
                .components
                .get_mut(if xy {
                    "engine.collider2d@1"
                } else {
                    "engine.collider@1"
                })
                .unwrap()["sensor"] = json!(true);
        } else {
            source
                .entities
                .get_mut(MIXER)
                .unwrap()
                .components
                .get_mut(AUDIO_MIXER)
                .unwrap()["cues"]["tone"]["spatial"]["physics"]["filter"] = json!(0);
        }
        let e = builder().unwrap().build(source, 19).unwrap();
        let mix = extract_audio_mix(e.world()).unwrap().unwrap();
        assert!(mix.voices[0].physics_hit.is_none());
        assert_eq!(mix.voices[0].occlusion_gain, 1.);
    }
    let source = scene(xy);
    let source: AudioMixer =
        serde_json::from_value(source.entities[MIXER].components[AUDIO_MIXER].clone()).unwrap();
    let preview = preview_audio_mixer(
        &source,
        &[AudioPreviewCommand::Play {
            at: 0,
            cue: "tone".into(),
            options: AudioPlayOptions {
                position: Some([4., 0., 0.]),
                ..Default::default()
            },
        }],
        3,
    )
    .unwrap();
    assert_eq!(
        preview.mix.voices[0].physics_scope.as_deref(),
        Some("isolated_empty")
    );
}
