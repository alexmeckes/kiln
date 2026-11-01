//! The existing mixer fixture under full/focused assembly, with a legacy source.
use super::demo;
use engine_core::{Engine, InputState};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};

const SOURCE: &str = "a0d20000-0000-4000-8000-000000000002";
fn scene() -> Scene {
    let mut s = demo::scene();
    s.entities.insert(
        SOURCE.into(),
        EntityDef {
            label: "Source transport".into(),
            parent: None,
            components: [(
                AUDIO_SOURCE.into(),
                json!({"asset":"a".repeat(64),"duration_ticks":8,"looped":true,"autoplay":true}),
            )]
            .into(),
        },
    );
    s
}
fn observation(e: &Engine) -> Result<Value, String> {
    let checkpoint = e.checkpoint()?;
    let mix = extract_audio_mix(e.world())?;
    if e.checkpoint()? != checkpoint {
        return Err("Audio projection changed state".into());
    }
    Ok(json!({"checkpoint":checkpoint,"snapshot":e.snapshot()?,"mix":mix}))
}
fn boundary(
    e: &mut Engine,
    frames: &mut Vec<Value>,
    label: &str,
    op: impl Fn(&mut Engine) -> Result<(), String>,
) -> Result<(), String> {
    let saved =
        serde_json::from_str(&serde_json::to_string(&e.checkpoint()?).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let mut restored = e.restored_candidate(saved)?;
    op(e)?;
    op(&mut restored)?;
    if e.checkpoint()? != restored.checkpoint()?
        || extract_audio_mix(e.world())? != extract_audio_mix(restored.world())?
    {
        return Err(format!("Audio save continuation differs at {label}"));
    }
    let mut sample = observation(e)?;
    sample["label"] = json!(label);
    frames.push(sample);
    Ok(())
}
fn variant(focused: bool) -> Result<Value, String> {
    let mut b = demo::builder_with_audio(focused)?;
    b.enable_player_controls("player_pause")?;
    let catalog = b.catalog();
    let mut e = b.build(scene(), 41)?;
    let initial_bytes = serde_json::to_vec(&e.checkpoint()?)
        .map_err(|e| e.to_string())?
        .len();
    let mut callbacks = Vec::new();
    for _ in 0..4 {
        let mut ordinary = e.restored_candidate(e.checkpoint()?)?;
        let (result, trace) = e.step_traced(InputState::default());
        result?;
        ordinary.step(InputState::default())?;
        if e.checkpoint()? != ordinary.checkpoint()? {
            return Err("Audio trace changed state".into());
        }
        callbacks.push(trace.into_iter().map(|r| r.system).collect::<Vec<_>>());
    }
    let mut frames = vec![observation(&e)?];
    for action in [
        "ping", "ping", "combat", "low", "high", "fade", "pause", "", "resume", "spatial", "solo",
        "explore",
    ] {
        boundary(&mut e, &mut frames, action, |e| {
            e.step(if action.is_empty() {
                InputState::default()
            } else {
                demo::input(action)
            })
        })?;
    }
    let state = e
        .world()
        .get::<AudioMixerState>(demo::MIXER)
        .unwrap()
        .clone();
    let source_state = e.world().get::<AudioState>(SOURCE).unwrap().clone();
    boundary(&mut e, &mut frames, "player pause", |e| {
        e.set_player_paused(true)?;
        e.advance(3, InputState::default())
    })?;
    if e.world().get::<AudioMixerState>(demo::MIXER) != Some(&state)
        || e.world().get::<AudioState>(SOURCE) != Some(&source_state)
    {
        return Err("Player pause advanced audio".into());
    }
    boundary(&mut e, &mut frames, "resume and stop", |e| {
        e.set_player_paused(false)?;
        *e = e.edited_candidate(|w| {
            stop_audio(w, SOURCE)?;
            let effects = w
                .get::<AudioMixerState>(demo::MIXER)
                .unwrap()
                .voices
                .iter()
                .filter(|v| v.music_layer.is_none())
                .map(|v| v.id)
                .collect::<Vec<_>>();
            for voice in effects {
                stop_audio_voice(w, demo::MIXER, voice)?;
            }
            Ok(())
        })?;
        Ok(())
    })?;
    if e.world().get::<AudioState>(SOURCE).unwrap().playing
        || extract_audio_mix(e.world())?
            .ok_or("Missing mixer projection")?
            .voices
            .iter()
            .any(|v| v.music_layer.is_none())
    {
        return Err("Stop retained a playing effect".into());
    }
    boundary(&mut e, &mut frames, "source restart", |e| {
        *e = e.edited_candidate(|w| play_audio(w, SOURCE))?;
        e.step(InputState::default())
    })?;
    boundary(&mut e, &mut frames, "destroy", |e| {
        *e = e.edited_candidate(|w| {
            w.despawn(SOURCE)?;
            w.despawn(demo::MIXER)?;
            Ok(())
        })?;
        Ok(())
    })?;
    if extract_audio_mix(e.world())?.is_some() {
        return Err("Destroyed mixer retained output".into());
    }
    boundary(&mut e, &mut frames, "recreate", |e| {
        *e = e.edited_candidate(|w| {
            for (id, def) in scene().entities {
                w.spawn(&id, def)?;
            }
            Ok(())
        })?;
        Ok(())
    })?;
    if e.world().get::<AudioMixerState>(demo::MIXER).unwrap().clock != 0
        || e.world().get::<AudioState>(SOURCE).unwrap().position_ticks != 0
    {
        return Err("Recreated audio retained the old transport".into());
    }
    boundary(&mut e, &mut frames, "finish fades", |e| {
        e.advance(16, InputState::default())
    })?;
    Ok(json!({"catalog":catalog,"frames":frames,"metrics":{
        "components":catalog["components"].as_object().unwrap().len(),"resources":catalog["resources"].as_object().unwrap().len(),
        "systems":catalog["systems"].as_array().unwrap().len(),"initial_checkpoint_bytes":initial_bytes,"idle_callbacks":callbacks,
    }}))
}
pub(super) fn run() -> Result<Value, String> {
    let full = variant(false)?;
    let focused = variant(true)?;
    for (a, b) in full["frames"]
        .as_array()
        .unwrap()
        .iter()
        .zip(focused["frames"].as_array().unwrap())
    {
        for key in ["scene", "events", "tick", "seed", "fault"] {
            if a["snapshot"][key] != b["snapshot"][key] {
                return Err(format!("Audio {key} differs between compositions"));
            }
        }
        if a["mix"] != b["mix"] {
            return Err("Resolved audio mix differs".into());
        }
        for (name, value) in b["snapshot"]["resources"].as_object().unwrap() {
            if &a["snapshot"]["resources"][name] != value {
                return Err(format!("Resource {name} differs"));
            }
        }
    }
    Ok(json!({"passed":true,"full":full,"focused":focused}))
}
