use super::*;
use engine_core::{EngineWorld, MAX_TICK, TickContext};
use std::collections::BTreeSet;

fn counter(value: u64) -> Result<u64, String> {
    value
        .checked_add(1)
        .filter(|v| *v <= MAX_TICK)
        .ok_or("Audio counter reached safe integer limit".into())
}
fn hash(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e3779b97f4a7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}
/// Counter-hashed selection is private to audio. Rejected requests also consume
/// one index, making decisions reproducible without touching gameplay RNG.
pub(super) fn variation(seed: u32, request: u64, cue: &SoundCue) -> (u32, f32) {
    let sample = hash((seed as u64) ^ request.wrapping_mul(0x517cc1b727220a95));
    let total: u32 = cue.variants.iter().map(|v| v.weight).sum();
    let mut selected = (sample % total as u64) as u32;
    let mut index = 0;
    for (i, v) in cue.variants.iter().enumerate() {
        if selected < v.weight {
            index = i as u32;
            break;
        }
        selected -= v.weight;
    }
    let unit = (hash(sample) >> 40) as f32 / 16777215.;
    (index, cue.gain[0] + (cue.gain[1] - cue.gain[0]) * unit)
}
fn allocate_music(source: &AudioMixer, state: &mut AudioMixerState) -> Result<(), String> {
    let score = source.music.as_ref().ok_or("Mixer has no music score")?;
    // Music owns reserved slots even when silent. This allows synchronous layer
    // fades without late admissions stealing unrelated effects unpredictably.
    if state.voices.len() + score.layers.len() > source.voice_limit as usize {
        return Err("Starting music requires enough free voice slots".into());
    }
    for (layer, value) in &score.layers {
        let duration = source.cues[&value.cue].variants[0].duration_ticks;
        let id = state.next_voice_id;
        state.next_voice_id = counter(id)?;
        state.voices.push(AudioVoice {
            id,
            cue: value.cue.clone(),
            variant: 0,
            request: 0,
            play_gain: 1.,
            random_gain: 1.,
            position_ticks: (state.clock % duration as u64) as u32,
            started_clock: state.clock,
            position: None,
            music_layer: Some(layer.clone()),
        });
    }
    state.music.as_mut().unwrap().playing = true;
    Ok(())
}
fn fresh(source: &AudioMixer) -> Result<AudioMixerState, String> {
    let mut state = AudioMixerState {
        source_hash: audio_mixer_source_hash(source)?,
        clock: 0,
        paused: false,
        next_voice_id: 1,
        request_counter: 0,
        buses: source
            .buses
            .iter()
            .map(|(key, b)| {
                (
                    key.clone(),
                    AudioBusState {
                        gain: AudioFade::constant(b.gain),
                        mute: b.mute,
                        solo: b.solo,
                    },
                )
            })
            .collect(),
        ducks: source
            .ducks
            .iter()
            .map(|_| AudioFade::constant(1.))
            .collect(),
        voices: vec![],
        cooldowns: BTreeMap::new(),
        decisions: vec![],
        music: source.music.as_ref().map(|m| MusicState {
            current: m.initial_state.clone(),
            playing: false,
            pending: None,
            layers: m
                .layers
                .keys()
                .map(|key| {
                    (
                        key.clone(),
                        AudioFade::constant(
                            m.states[&m.initial_state].get(key).copied().unwrap_or(0.),
                        ),
                    )
                })
                .collect(),
        }),
    };
    if source.music.as_ref().is_some_and(|m| m.autoplay) {
        allocate_music(source, &mut state)?;
    }
    Ok(state)
}
fn load(world: &EngineWorld, id: &str) -> Result<(AudioMixer, AudioMixerState), String> {
    let source = world
        .get::<AudioMixer>(id)
        .ok_or("Entity has no audio mixer")?
        .clone();
    validate_audio_mixer(&source)?;
    let state = match world.get::<AudioMixerState>(id) {
        Some(s) => s.clone(),
        None => fresh(&source)?,
    };
    validation::validate_pair(&source, &state)?;
    Ok((source, state))
}
fn save(
    world: &mut EngineWorld,
    id: &str,
    source: &AudioMixer,
    state: AudioMixerState,
) -> Result<(), String> {
    validation::validate_pair(source, &state)?;
    world.insert(id, state)
}
pub fn play_cue(
    world: &mut EngineWorld,
    id: &str,
    cue_name: &str,
    options: AudioPlayOptions,
) -> Result<AudioDecision, String> {
    let (source, mut state) = load(world, id)?;
    let cue = source.cues.get(cue_name).ok_or("Unknown sound cue")?;
    if !validation::gain(options.gain)
        || !validation::position(&options.position)
        || options.position.is_some() != cue.spatial.is_some()
    {
        return Err(
            "Cue playback requires gain 0..4 and a finite world position exactly when spatial"
                .into(),
        );
    }
    state.request_counter = counter(state.request_counter)?;
    let mut decision = AudioDecision {
        request: state.request_counter,
        clock: state.clock,
        cue: cue_name.into(),
        reason: AudioDecisionReason::Accepted,
        voice: None,
        stolen_voice: None,
    };
    if state
        .cooldowns
        .get(cue_name)
        .is_some_and(|last| state.clock - *last < cue.cooldown_ticks as u64)
    {
        decision.reason = AudioDecisionReason::Cooldown;
    } else if state
        .voices
        .iter()
        .filter(|v| v.music_layer.is_none() && v.cue == cue_name)
        .count()
        >= cue.concurrency as usize
    {
        decision.reason = AudioDecisionReason::Concurrency;
    } else if state.voices.len() >= source.voice_limit as usize {
        // Strictly higher priority can steal the oldest lowest-priority effect.
        // Equal priority rejects, and synchronized music slots are protected.
        let victim = state
            .voices
            .iter()
            .filter(|v| v.music_layer.is_none() && source.cues[&v.cue].priority < cue.priority)
            .min_by_key(|v| (source.cues[&v.cue].priority, v.id))
            .map(|v| v.id);
        if let Some(victim) = victim {
            state.voices.retain(|v| v.id != victim);
            decision.reason = AudioDecisionReason::Stolen;
            decision.stolen_voice = Some(victim);
        } else {
            decision.reason = AudioDecisionReason::VoiceLimit;
        }
    }
    if matches!(
        decision.reason,
        AudioDecisionReason::Accepted | AudioDecisionReason::Stolen
    ) {
        let (variant, random_gain) = variation(source.seed, state.request_counter, cue);
        let voice_id = state.next_voice_id;
        state.next_voice_id = counter(voice_id)?;
        state.voices.push(AudioVoice {
            id: voice_id,
            cue: cue_name.into(),
            variant,
            request: state.request_counter,
            play_gain: options.gain,
            random_gain,
            position_ticks: 0,
            started_clock: state.clock,
            position: options.position,
            music_layer: None,
        });
        state.cooldowns.insert(cue_name.into(), state.clock);
        decision.voice = Some(voice_id);
    }
    state.decisions.push(decision.clone());
    if state.decisions.len() > MAX_AUDIO_DECISIONS {
        state.decisions.remove(0);
    }
    save(world, id, &source, state)?;
    world.emit(
        "audio.cue",
        id,
        None,
        &serde_json::to_string(&decision).map_err(|e| e.to_string())?,
    );
    Ok(decision)
}
pub fn stop_audio_voice(world: &mut EngineWorld, id: &str, voice: u64) -> Result<(), String> {
    let (source, mut state) = load(world, id)?;
    if state
        .voices
        .iter()
        .any(|v| v.id == voice && v.music_layer.is_some())
    {
        return Err("Individual synchronized music layers cannot be stopped; use music states or mixer pause".into());
    }
    state.voices.retain(|v| v.id != voice);
    save(world, id, &source, state)
}
pub fn set_audio_mixer_paused(
    world: &mut EngineWorld,
    id: &str,
    paused: bool,
) -> Result<(), String> {
    let (source, mut state) = load(world, id)?;
    state.paused = paused;
    save(world, id, &source, state)
}
pub fn set_audio_bus(
    world: &mut EngineWorld,
    id: &str,
    bus: &str,
    gain: f32,
    fade_ticks: u32,
) -> Result<(), String> {
    if !validation::gain(gain) || fade_ticks > MAX_AUDIO_DURATION {
        return Err("Bus gain requires 0..4 and fade <=216000 ticks".into());
    }
    let (source, mut state) = load(world, id)?;
    let target = state.buses.get_mut(bus).ok_or("Unknown audio bus")?;
    if target.gain.target != gain {
        target.gain.retarget(gain, fade_ticks);
    }
    save(world, id, &source, state)
}
pub fn set_audio_bus_flags(
    world: &mut EngineWorld,
    id: &str,
    bus: &str,
    mute: bool,
    solo: bool,
) -> Result<(), String> {
    let (source, mut state) = load(world, id)?;
    let target = state.buses.get_mut(bus).ok_or("Unknown audio bus")?;
    target.mute = mute;
    target.solo = solo;
    save(world, id, &source, state)
}
fn transition(source: &AudioMixer, state: &mut AudioMixerState, target: &str, fade_ticks: u32) {
    let score = source.music.as_ref().unwrap();
    let music = state.music.as_mut().unwrap();
    music.current = target.into();
    music.pending = None;
    for (key, layer) in &mut music.layers {
        layer.retarget(
            score.states[target].get(key).copied().unwrap_or(0.),
            fade_ticks,
        );
    }
}
pub fn set_music_state(
    world: &mut EngineWorld,
    id: &str,
    target: &str,
    quantize_ticks: u32,
    fade_ticks: u32,
) -> Result<(), String> {
    if !(1..=MAX_AUDIO_DURATION).contains(&quantize_ticks) || fade_ticks > MAX_AUDIO_DURATION {
        return Err("Music quantization requires 1..216000 ticks and fade <=216000".into());
    }
    let (source, mut state) = load(world, id)?;
    let score = source.music.as_ref().ok_or("Mixer has no music score")?;
    if !score.states.contains_key(target) {
        return Err("Unknown music state".into());
    }
    if !state.music.as_ref().unwrap().playing {
        allocate_music(&source, &mut state)?;
    }
    let music = state.music.as_ref().unwrap();
    // A game can choose its desired state every tick without restarting ramps.
    if music.pending.as_ref().is_some_and(|p| p.state == target)
        || (music.pending.is_none() && music.current == target)
    {
        return save(world, id, &source, state);
    }
    if music.current == target {
        state.music.as_mut().unwrap().pending = None;
        return save(world, id, &source, state);
    }
    let remainder = state.clock % quantize_ticks as u64;
    if remainder == 0 {
        transition(&source, &mut state, target, fade_ticks);
    } else {
        let at_clock = state
            .clock
            .checked_add(quantize_ticks as u64 - remainder)
            .filter(|v| *v <= MAX_TICK)
            .ok_or("Music transition exceeds tick limit")?;
        state.music.as_mut().unwrap().pending = Some(MusicTransition {
            state: target.into(),
            at_clock,
            fade_ticks,
        });
    }
    save(world, id, &source, state)
}
fn descends(source: &AudioMixer, bus: &str, ancestor: &str) -> bool {
    let mut cursor = Some(bus);
    while let Some(key) = cursor {
        if key == ancestor {
            return true;
        }
        cursor = source.buses[key].parent.as_deref();
    }
    false
}
fn layer_gain(state: &AudioMixerState, voice: &AudioVoice) -> f32 {
    voice
        .music_layer
        .as_ref()
        .map_or(1., |key| state.music.as_ref().unwrap().layers[key].value())
}
fn update_state(source: &AudioMixer, state: &mut AudioMixerState) -> Result<Vec<u64>, String> {
    if state.paused {
        return Ok(vec![]);
    }
    state.clock = counter(state.clock)?;
    for bus in state.buses.values_mut() {
        bus.gain.step();
    }
    if let Some(music) = state.music.as_mut() {
        for layer in music.layers.values_mut() {
            layer.step();
        }
    }
    // A boundary starts the destination ramp at its exact zero sample. Subsequent
    // ticks advance it. Existing layer clocks never restart at a transition.
    if let Some(pending) = state.music.as_ref().and_then(|m| m.pending.clone())
        && pending.at_clock <= state.clock
    {
        transition(source, state, &pending.state, pending.fade_ticks);
    }
    let mut finished = vec![];
    for voice in &mut state.voices {
        let cue = &source.cues[&voice.cue];
        let duration = cue.variants[voice.variant as usize].duration_ticks;
        let age = state.clock - voice.started_clock;
        if voice.music_layer.is_some() {
            voice.position_ticks = (state.clock % duration as u64) as u32;
        } else if !cue.looped && age >= duration as u64 {
            finished.push(voice.id);
        } else {
            voice.position_ticks = (age % duration as u64) as u32;
        }
    }
    state.voices.retain(|v| !finished.contains(&v.id));
    for (index, rule) in source.ducks.iter().enumerate() {
        // Sidechains inspect logical voice activity before mute/solo/duck gains.
        // This deliberately avoids feedback loops and device-dependent RMS state.
        let active = state.voices.iter().any(|v| {
            let cue = &source.cues[&v.cue];
            descends(source, &cue.bus, &rule.source_bus)
                && v.play_gain
                    * v.random_gain
                    * cue.variants[v.variant as usize].gain
                    * layer_gain(state, v)
                    > 0.
        });
        let target = if active { rule.gain } else { 1. };
        let ramp = &mut state.ducks[index];
        if ramp.target != target {
            ramp.retarget(
                target,
                if active {
                    rule.attack_ticks
                } else {
                    rule.release_ticks
                },
            );
        }
        ramp.step();
    }
    Ok(finished)
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<AudioMixer>() {
        let (source, state) = load(world, &id)?;
        save(world, &id, &source, state)?;
    }
    validate_world(world)
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<AudioMixer>() {
        let (source, mut state) = load(world, &id)?;
        let finished = update_state(&source, &mut state)?;
        save(world, &id, &source, state)?;
        for voice in finished {
            world.emit(
                "audio.voice_finished",
                &id,
                None,
                &format!("Voice {voice} finished"),
            );
        }
    }
    Ok(())
}
fn mix(source: &AudioMixer, state: &AudioMixerState, id: &str) -> AudioMixFrame {
    let solos: BTreeSet<_> = state
        .buses
        .iter()
        .filter(|(_, b)| b.solo)
        .map(|(key, _)| key.as_str())
        .collect();
    let mut buses = BTreeMap::new();
    for key in source.buses.keys() {
        let audible = solos.is_empty() || solos.iter().any(|solo| descends(source, key, solo));
        let mut value = if audible { 1. } else { 0. };
        let mut cursor = Some(key.as_str());
        while let Some(bus) = cursor {
            let b = &state.buses[bus];
            value *= if b.mute { 0. } else { b.gain.value() };
            for (index, rule) in source.ducks.iter().enumerate() {
                if rule.target_bus == bus {
                    value *= state.ducks[index].value();
                }
            }
            cursor = source.buses[bus].parent.as_deref();
        }
        buses.insert(key.clone(), value);
    }
    let voices = state
        .voices
        .iter()
        .map(|v| {
            let cue = &source.cues[&v.cue];
            let variant = &cue.variants[v.variant as usize];
            AudioMixVoice {
                id: v.id,
                cue: v.cue.clone(),
                asset: variant.asset.clone(),
                bus: cue.bus.clone(),
                position_ticks: v.position_ticks,
                duration_ticks: variant.duration_ticks,
                looped: cue.looped,
                gain: (variant.gain
                    * v.random_gain
                    * v.play_gain
                    * layer_gain(state, v)
                    * buses[&cue.bus])
                    .clamp(0., 4.),
                position: v.position,
                spatial: cue.spatial.clone(),
                music_layer: v.music_layer.clone(),
            }
        })
        .collect();
    AudioMixFrame {
        mixer: id.into(),
        clock: state.clock,
        paused: state.paused,
        voices,
        buses,
    }
}
pub fn extract_audio_mix(world: &EngineWorld) -> Result<Option<AudioMixFrame>, String> {
    validate_world(world)?;
    let ids = world.query::<AudioMixer>();
    Ok(ids.first().map(|id| {
        mix(
            world.get::<AudioMixer>(id).unwrap(),
            world.get::<AudioMixerState>(id).unwrap(),
            id,
        )
    }))
}
/// Spatial attenuation is explicit and bounded. Device hosts apply this same
/// distance contract; attenuation is zero at/after max, unity at/before min.
pub fn audio_spatial_gain(spatial: &AudioSpatial, source: [f32; 3], listener: [f32; 3]) -> f32 {
    let distance = (glam::Vec3::from_array(source) - glam::Vec3::from_array(listener)).length();
    if distance >= spatial.max_distance {
        0.
    } else if distance <= spatial.min_distance {
        1.
    } else {
        match spatial.rolloff {
            AudioRolloff::Linear => {
                1. - (distance - spatial.min_distance)
                    / (spatial.max_distance - spatial.min_distance)
            }
            AudioRolloff::Inverse => spatial.min_distance / distance,
        }
    }
}
