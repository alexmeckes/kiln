//! Commands and fixed-tick state transitions; device projection lives separately.
use super::{
    AUDIO_MIXER, AUDIO_MIXER_STATE, AUDIO_SOURCE_CACHE, AudioBusState, AudioCueAdmission,
    AudioDecision, AudioDecisionReason, AudioFade, AudioMixer, AudioMixerState, AudioPlayOptions,
    AudioVoice, MAX_AUDIO_DECISIONS, MAX_AUDIO_DURATION, MusicState, MusicTransition, SoundCue,
    audio_mixer_source_hash, validate_audio_mixer, validate_world, validation,
};
use engine_core::system_access::{ENTITIES, EVENTS};
use engine_core::{EngineWorld, EntityHandle, HelperWorldMut, MAX_TICK, TickContext};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::ops::Deref;
use std::sync::Arc;

const MIXER_READS: &[&str] = &[AUDIO_MIXER, ENTITIES];
const MIXER_WRITES: &[&str] = &[AUDIO_MIXER_STATE, AUDIO_SOURCE_CACHE];
/// Playing a cue also emits `audio.cue`.
const CUE_WRITES: &[&str] = &[AUDIO_MIXER_STATE, AUDIO_SOURCE_CACHE, EVENTS];

const MAX_AUDIO_MIXER_HANDLES_CAP: usize = 64;
const MAX_FINISHED_VOICES_CAP: usize = 256;
const MAX_AUDIO_EVENT_MSG_CAP: usize = 64;
const MAX_AUDIO_ENTITY_ID_CAP: usize = 64;

#[derive(Default)]
struct AudioMixerRuntimeScratch {
    mixer_handles: Vec<EntityHandle>,
    finished_voices: Vec<u64>,
    event_msg: String,
    entity_id: String,
}

impl AudioMixerRuntimeScratch {
    fn reset_and_cap(&mut self) {
        self.mixer_handles.clear();
        if self.mixer_handles.capacity() > MAX_AUDIO_MIXER_HANDLES_CAP {
            self.mixer_handles.shrink_to_fit();
        }
        self.finished_voices.clear();
        if self.finished_voices.capacity() > MAX_FINISHED_VOICES_CAP {
            self.finished_voices.shrink_to_fit();
        }
        self.event_msg.clear();
        if self.event_msg.capacity() > MAX_AUDIO_EVENT_MSG_CAP {
            self.event_msg.shrink_to_fit();
        }
        self.entity_id.clear();
        if self.entity_id.capacity() > MAX_AUDIO_ENTITY_ID_CAP {
            self.entity_id.shrink_to_fit();
        }
    }
}

thread_local! {
    static AUDIO_MIXER_RUNTIME_SCRATCH: std::cell::RefCell<AudioMixerRuntimeScratch> =
        std::cell::RefCell::new(AudioMixerRuntimeScratch::default());
}

fn with_audio_mixer_scratch<R>(f: impl FnOnce(&mut AudioMixerRuntimeScratch) -> R) -> R {
    let mut scratch = AUDIO_MIXER_RUNTIME_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = AUDIO_MIXER_RUNTIME_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
fn audio_mixer_scratch_caps() -> (usize, usize, usize) {
    AUDIO_MIXER_RUNTIME_SCRATCH.with(|cell| {
        let scratch = cell.borrow();
        (
            scratch.mixer_handles.capacity(),
            scratch.finished_voices.capacity(),
            scratch.event_msg.capacity(),
        )
    })
}

/// One immutable source admission, never checkpoint authority. Exact typed
/// source equality guards reuse; a restored world starts with an empty cache.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct AudioSourceCache {
    #[serde(skip)]
    source: Option<Arc<AdmittedMixer>>,
}
struct AdmittedMixer {
    source: AudioMixer,
    hash: String,
    /// When `source.buses.len() <= 64`, maps each cue name to the bitmask of
    /// its bus and all ancestor buses so duck sidechains run in O(V + D).
    cue_bus_masks: Option<HashMap<String, u64>>,
    /// For each duck rule, the single bit of `rule.source_bus` (parallel to `source.ducks`).
    duck_source_bits: Vec<u64>,
}
impl Deref for AdmittedMixer {
    type Target = AudioMixer;
    fn deref(&self) -> &Self::Target {
        &self.source
    }
}
impl AdmittedMixer {
    fn new(source: AudioMixer, hash: String) -> Self {
        let (cue_bus_masks, duck_source_bits) = if source.buses.len() <= 64 {
            let bus_index: HashMap<&str, usize> = source
                .buses
                .keys()
                .enumerate()
                .map(|(i, k)| (k.as_str(), i))
                .collect();
            let mut bus_ancestors: HashMap<&str, u64> = HashMap::with_capacity(source.buses.len());
            for (name, &idx) in &bus_index {
                let mut mask = 1u64 << idx;
                let mut current = source.buses[*name].parent.as_deref();
                while let Some(parent) = current {
                    if let Some(&p_idx) = bus_index.get(parent) {
                        mask |= 1u64 << p_idx;
                    }
                    current = source.buses.get(parent).and_then(|b| b.parent.as_deref());
                }
                bus_ancestors.insert(*name, mask);
            }
            let cue_masks: HashMap<String, u64> = source
                .cues
                .iter()
                .map(|(cue_name, cue)| {
                    (
                        cue_name.clone(),
                        bus_ancestors.get(cue.bus.as_str()).copied().unwrap_or(0),
                    )
                })
                .collect();
            let duck_bits: Vec<u64> = source
                .ducks
                .iter()
                .map(|rule| {
                    bus_index
                        .get(rule.source_bus.as_str())
                        .map_or(0, |&idx| 1u64 << idx)
                })
                .collect();
            (Some(cue_masks), duck_bits)
        } else {
            (None, Vec::new())
        };
        Self {
            source,
            hash,
            cue_bus_masks,
            duck_source_bits,
        }
    }

    fn validate(&self, state: &AudioMixerState) -> Result<(), String> {
        validation::validate_admitted_pair(&self.source, &self.hash, state)
    }
}
fn admitted_source_with_hit_handle(
    world: &EngineWorld,
    handle: EntityHandle,
) -> Result<(Arc<AdmittedMixer>, bool), String> {
    let source = world
        .get_by_handle::<AudioMixer>(handle)
        .ok_or("Entity has no audio mixer")?;
    if let Some(cached) = world
        .resource::<AudioSourceCache>()
        .and_then(|c| c.source.as_ref())
        && cached.source == *source
    {
        return Ok((Arc::clone(cached), true));
    }
    validate_audio_mixer(source)?;
    let hash = audio_mixer_source_hash(source)?;
    Ok((Arc::new(AdmittedMixer::new(source.clone(), hash)), false))
}
fn admitted_source_handle(
    world: &EngineWorld,
    handle: EntityHandle,
) -> Result<Arc<AdmittedMixer>, String> {
    admitted_source_with_hit_handle(world, handle).map(|(source, _)| source)
}
pub(super) fn validate_runtime_pair_handle(
    world: &EngineWorld,
    handle: EntityHandle,
    state: &AudioMixerState,
) -> Result<(), String> {
    admitted_source_handle(world, handle)?.validate(state)
}

fn next_safe_counter(value: u64) -> Result<u64, String> {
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
/// Independent lane; pitch never perturbs variant or gain selection.
pub(super) fn pitch(seed: u32, request: u64, cue: &SoundCue) -> u16 {
    let sample =
        hash((seed as u64) ^ request.wrapping_mul(0x517cc1b727220a95) ^ 0x70697463685f7631);
    let unit = (sample >> 40) as f32 / 16777215.;
    ((cue.pitch[0] + (cue.pitch[1] - cue.pitch[0]) * unit) * 256.).round() as u16
}
pub(super) fn transport_rate(cue: &SoundCue, pitch: u16) -> u16 {
    cue.speed
        .map_or(pitch, |speed| (speed * 256.).round() as u16)
}
/// MAX_TICK*512 fits u64; integer source phase is exact across native/Wasm.
pub(super) fn phase(age: u64, pitch: u16, duration: u32) -> (u32, u8, bool) {
    let source = age * u64::from(pitch);
    let period = u64::from(duration) * 256;
    let phase = source % period;
    ((phase / 256) as u32, (phase % 256) as u8, source >= period)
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
        state.next_voice_id = next_safe_counter(id)?;
        state.voices.push(AudioVoice {
            id,
            cue: value.cue.clone(),
            variant: 0,
            request: 0,
            play_gain: 1.,
            random_gain: 1.,
            pitch_q8: 256,
            position_fraction: 0,
            position_ticks: (state.clock % duration as u64) as u32,
            started_clock: state.clock,
            position: None,
            music_layer: Some(layer.clone()),
        });
    }
    state.music.as_mut().unwrap().playing = true;
    Ok(())
}
fn initial_state(admitted: &AdmittedMixer) -> Result<AudioMixerState, String> {
    let source = &admitted.source;
    let mut state = AudioMixerState {
        source_hash: admitted.hash.clone(),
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
fn load_validated_mixer_handle(
    world: &mut EngineWorld,
    handle: EntityHandle,
) -> Result<(Arc<AdmittedMixer>, AudioMixerState), String> {
    // Commands mutate this detached candidate. Validation and publication happen
    // together below, so an error cannot leak a partially updated mixer state.
    let (source, hit) = admitted_source_with_hit_handle(world, handle)?;
    let state = match world.get_by_handle::<AudioMixerState>(handle) {
        Some(s) => s.clone(),
        None => initial_state(&source)?,
    };
    source.validate(&state)?;
    if !hit {
        world
            .resource_mut::<AudioSourceCache>()
            .ok_or("Missing audio source admission cache")?
            .source = Some(Arc::clone(&source));
    }
    Ok((source, state))
}
fn publish_validated_state_handle(
    world: &mut EngineWorld,
    handle: EntityHandle,
    id: &str,
    source: &AdmittedMixer,
    state: AudioMixerState,
) -> Result<(), String> {
    source.validate(&state)?;
    // The same complete typed validator just ran. Avoid a second JSON encoding
    // on an existing runtime component; initial insertion still uses the registry.
    if let Some(current) = world.get_mut_by_handle::<AudioMixerState>(handle) {
        *current = state;
        Ok(())
    } else {
        world.insert(id, state)
    }
}
/// Observe the exact current admission policy without consuming a request,
/// variation counter, voice or diagnostic event. This is not a reservation.
pub fn inspect_audio_cue(
    world: &EngineWorld,
    id: &str,
    cue_name: &str,
    options: &AudioPlayOptions,
) -> Result<AudioCueAdmission, String> {
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let source = admitted_source_handle(world, handle)?;
    let state = match world.get_by_handle::<AudioMixerState>(handle) {
        Some(state) => std::borrow::Cow::Borrowed(state),
        None => std::borrow::Cow::Owned(initial_state(&source)?),
    };
    source.validate(&state)?;
    admission(&source, &state, cue_name, options)
}

fn admission(
    source: &AudioMixer,
    state: &AudioMixerState,
    cue_name: &str,
    options: &AudioPlayOptions,
) -> Result<AudioCueAdmission, String> {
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
    next_safe_counter(state.request_counter)?;
    let mut decision = AudioCueAdmission {
        reason: AudioDecisionReason::Accepted,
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
            decision.reason = AudioDecisionReason::Stolen;
            decision.stolen_voice = Some(victim);
        } else {
            decision.reason = AudioDecisionReason::VoiceLimit;
        }
    }
    if decision.accepted() {
        next_safe_counter(state.next_voice_id)?;
    }
    Ok(decision)
}

pub(crate) fn play_cue_on_state(
    source: &AudioMixer,
    existing: Option<&AudioMixerState>,
    cue_name: &str,
    options: AudioPlayOptions,
) -> Result<(AudioMixerState, AudioDecision), String> {
    validate_audio_mixer(source)?;
    let hash = audio_mixer_source_hash(source)?;
    let admitted = AdmittedMixer::new(source.clone(), hash);
    let mut state = match existing {
        Some(s) => s.clone(),
        None => initial_state(&admitted)?,
    };
    admitted.validate(&state)?;
    let allowed = admission(&admitted, &state, cue_name, &options)?;
    let accepted = allowed.accepted();
    state.request_counter = next_safe_counter(state.request_counter)?;
    let mut decision = AudioDecision {
        request: state.request_counter,
        clock: state.clock,
        cue: cue_name.into(),
        reason: allowed.reason,
        voice: None,
        stolen_voice: allowed.stolen_voice,
    };
    if let Some(victim) = decision.stolen_voice {
        state.voices.retain(|v| v.id != victim);
    }
    if accepted {
        let cue = &admitted.cues[cue_name];
        let (variant, random_gain) = variation(admitted.seed, state.request_counter, cue);
        let voice_id = state.next_voice_id;
        state.next_voice_id = next_safe_counter(voice_id)?;
        state.voices.push(AudioVoice {
            id: voice_id,
            cue: cue_name.into(),
            variant,
            request: state.request_counter,
            play_gain: options.gain,
            random_gain,
            pitch_q8: pitch(admitted.seed, state.request_counter, cue),
            position_fraction: 0,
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
    admitted.validate(&state)?;
    Ok((state, decision))
}

/// Ask the mixer to play a cue. The decision says whether it was admitted.
///
/// A checked system declares reads of `engine.audio_mixer@1` and `$entities`, and
/// writes of `engine.audio_mixer_state@1`, `engine.audio_source_cache@1` and `$events`.
pub fn play_cue(
    world: &mut impl HelperWorldMut,
    id: &str,
    cue_name: &str,
    options: AudioPlayOptions,
) -> Result<AudioDecision, String> {
    world.helper_write(MIXER_READS, CUE_WRITES, |world| {
        start_cue(world, id, cue_name, options)
    })
}

fn start_cue(
    world: &mut EngineWorld,
    id: &str,
    cue_name: &str,
    options: AudioPlayOptions,
) -> Result<AudioDecision, String> {
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let (source, mut state) = load_validated_mixer_handle(world, handle)?;
    let allowed = admission(&source, &state, cue_name, &options)?;
    let accepted = allowed.accepted();
    state.request_counter = next_safe_counter(state.request_counter)?;
    let mut decision = AudioDecision {
        request: state.request_counter,
        clock: state.clock,
        cue: cue_name.into(),
        reason: allowed.reason,
        voice: None,
        stolen_voice: allowed.stolen_voice,
    };
    if let Some(victim) = decision.stolen_voice {
        state.voices.retain(|v| v.id != victim);
    }
    if accepted {
        let cue = &source.cues[cue_name];
        let (variant, random_gain) = variation(source.seed, state.request_counter, cue);
        let voice_id = state.next_voice_id;
        state.next_voice_id = next_safe_counter(voice_id)?;
        state.voices.push(AudioVoice {
            id: voice_id,
            cue: cue_name.into(),
            variant,
            request: state.request_counter,
            play_gain: options.gain,
            random_gain,
            pitch_q8: pitch(source.seed, state.request_counter, cue),
            position_fraction: 0,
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
    publish_validated_state_handle(world, handle, id, &source, state)?;
    world.emit(
        "audio.cue",
        id,
        None,
        &serde_json::to_string(&decision).map_err(|e| e.to_string())?,
    );
    Ok(decision)
}
pub fn stop_audio_voice(world: &mut EngineWorld, id: &str, voice: u64) -> Result<(), String> {
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let (source, mut state) = load_validated_mixer_handle(world, handle)?;
    if state
        .voices
        .iter()
        .any(|v| v.id == voice && v.music_layer.is_some())
    {
        return Err("Individual synchronized music layers cannot be stopped; use music states or mixer pause".into());
    }
    state.voices.retain(|v| v.id != voice);
    publish_validated_state_handle(world, handle, id, &source, state)
}
pub fn set_audio_mixer_paused(
    world: &mut EngineWorld,
    id: &str,
    paused: bool,
) -> Result<(), String> {
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let (source, mut state) = load_validated_mixer_handle(world, handle)?;
    state.paused = paused;
    publish_validated_state_handle(world, handle, id, &source, state)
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
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let (source, mut state) = load_validated_mixer_handle(world, handle)?;
    let target = state.buses.get_mut(bus).ok_or("Unknown audio bus")?;
    if target.gain.target != gain {
        target.gain.retarget(gain, fade_ticks);
    }
    publish_validated_state_handle(world, handle, id, &source, state)
}
pub fn set_audio_bus_flags(
    world: &mut EngineWorld,
    id: &str,
    bus: &str,
    mute: bool,
    solo: bool,
) -> Result<(), String> {
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let (source, mut state) = load_validated_mixer_handle(world, handle)?;
    let target = state.buses.get_mut(bus).ok_or("Unknown audio bus")?;
    target.mute = mute;
    target.solo = solo;
    publish_validated_state_handle(world, handle, id, &source, state)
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
/// Fade the music to another state at the next multiple of `quantize_ticks`.
/// Checked systems make the same declarations as for [`play_cue`], except `$events`.
pub fn set_music_state(
    world: &mut impl HelperWorldMut,
    id: &str,
    target: &str,
    quantize_ticks: u32,
    fade_ticks: u32,
) -> Result<(), String> {
    world.helper_write(MIXER_READS, MIXER_WRITES, |world| {
        request_music_state(world, id, target, quantize_ticks, fade_ticks)
    })
}

fn request_music_state(
    world: &mut EngineWorld,
    id: &str,
    target: &str,
    quantize_ticks: u32,
    fade_ticks: u32,
) -> Result<(), String> {
    if !(1..=MAX_AUDIO_DURATION).contains(&quantize_ticks) || fade_ticks > MAX_AUDIO_DURATION {
        return Err("Music quantization requires 1..216000 ticks and fade <=216000".into());
    }
    let handle = world.entity_handle(id).ok_or("Entity has no audio mixer")?;
    let (source, mut state) = load_validated_mixer_handle(world, handle)?;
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
        return publish_validated_state_handle(world, handle, id, &source, state);
    }
    if music.current == target {
        state.music.as_mut().unwrap().pending = None;
        return publish_validated_state_handle(world, handle, id, &source, state);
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
    publish_validated_state_handle(world, handle, id, &source, state)
}
fn update_state(
    source: &AdmittedMixer,
    state: &mut AudioMixerState,
    finished: &mut Vec<u64>,
) -> Result<(), String> {
    finished.clear();
    if state.paused {
        return Ok(());
    }
    state.clock = next_safe_counter(state.clock)?;
    advance_fades_and_music_transition(&source.source, state);
    advance_voice_transport(&source.source, state, finished);
    // Retire finished voices before checking duck activity. Newly selected music
    // gains already reflect this clock's transition boundary and zero sample.
    advance_duck_envelopes(source, state);
    Ok(())
}

fn advance_fades_and_music_transition(source: &AudioMixer, state: &mut AudioMixerState) {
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
    let clock = state.clock;
    if state
        .music
        .as_ref()
        .and_then(|m| m.pending.as_ref())
        .is_some_and(|pending| pending.at_clock <= clock)
        && let Some(pending) = state.music.as_mut().and_then(|m| m.pending.take())
    {
        transition(source, state, &pending.state, pending.fade_ticks);
    }
}

fn advance_voice_transport(
    source: &AudioMixer,
    state: &mut AudioMixerState,
    finished: &mut Vec<u64>,
) {
    let clock = state.clock;
    state.voices.retain_mut(|voice| {
        let cue = &source.cues[&voice.cue];
        let duration = cue.variants[voice.variant as usize].duration_ticks;
        let age = clock - voice.started_clock;
        if voice.music_layer.is_some() {
            voice.position_ticks = (clock % duration as u64) as u32;
            true
        } else {
            let (ticks, fraction, finished_now) =
                phase(age, transport_rate(cue, voice.pitch_q8), duration);
            if !cue.looped && finished_now {
                finished.push(voice.id);
                false
            } else {
                voice.position_ticks = ticks;
                voice.position_fraction = fraction;
                true
            }
        }
    });
}

fn advance_duck_envelopes(admitted: &AdmittedMixer, state: &mut AudioMixerState) {
    let source = &admitted.source;
    if source.ducks.is_empty() {
        return;
    }
    if let Some(cue_bus_masks) = &admitted.cue_bus_masks {
        let mut active_bus_mask = 0u64;
        for v in &state.voices {
            let cue = &source.cues[&v.cue];
            if v.play_gain
                * v.random_gain
                * cue.variants[v.variant as usize].gain
                * state.voice_layer_gain(v)
                > 0.
            {
                active_bus_mask |= cue_bus_masks.get(&v.cue).copied().unwrap_or(0);
            }
        }
        for (index, rule) in source.ducks.iter().enumerate() {
            let active = (active_bus_mask & admitted.duck_source_bits[index]) != 0;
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
        return;
    }
    for (index, rule) in source.ducks.iter().enumerate() {
        // Sidechains inspect logical voice activity before mute/solo/duck gains.
        // This deliberately avoids feedback loops and device-dependent RMS state.
        let active = state.voices.iter().any(|v| {
            let cue = &source.cues[&v.cue];
            source.bus_descends_from(&cue.bus, &rule.source_bus)
                && v.play_gain
                    * v.random_gain
                    * cue.variants[v.variant as usize].gain
                    * state.voice_layer_gain(v)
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
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AudioMixer>() {
        return validate_world(world);
    }
    with_audio_mixer_scratch(|scratch| {
        scratch.mixer_handles.clear();
        for (handle, _) in world.iter_handles::<AudioMixer>() {
            scratch.mixer_handles.push(handle);
        }
        for idx in 0..scratch.mixer_handles.len() {
            let handle = scratch.mixer_handles[idx];
            let (source, state) = load_validated_mixer_handle(world, handle)?;
            if let Some(id) = world.entity_id(handle) {
                scratch.entity_id.clear();
                scratch.entity_id.push_str(id);
                publish_validated_state_handle(world, handle, &scratch.entity_id, &source, state)?;
            }
        }
        Ok::<(), String>(())
    })?;
    validate_world(world)
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AudioMixer>() {
        return Ok(());
    }
    with_audio_mixer_scratch(|scratch| {
        scratch.mixer_handles.clear();
        let has_overrides = world.has_activation_overrides();
        for (handle, _) in world.iter_handles::<AudioMixer>() {
            let active = if !has_overrides {
                true
            } else {
                world
                    .entity_view_by_handle(handle)
                    .is_some_and(|view| view.is_active())
            };
            if active {
                scratch.mixer_handles.push(handle);
            }
        }
        if scratch.mixer_handles.is_empty() {
            return Ok(());
        }
        for idx in 0..scratch.mixer_handles.len() {
            let handle = scratch.mixer_handles[idx];
            let (source, hit) = admitted_source_with_hit_handle(world, handle)?;
            if !hit {
                world
                    .resource_mut::<AudioSourceCache>()
                    .ok_or("Missing audio source admission cache")?
                    .source = Some(Arc::clone(&source));
            }
            scratch.finished_voices.clear();
            if let Some(current) = world.get_by_handle::<AudioMixerState>(handle) {
                source.validate(current)?;
                if current.paused {
                    continue;
                }
                let state = world.get_mut_by_handle::<AudioMixerState>(handle).unwrap();
                update_state(&source, state, &mut scratch.finished_voices)?;
            } else {
                let mut state = initial_state(&source)?;
                source.validate(&state)?;
                update_state(&source, &mut state, &mut scratch.finished_voices)?;
                if let Some(id) = world.entity_id(handle) {
                    scratch.entity_id.clear();
                    scratch.entity_id.push_str(id);
                    publish_validated_state_handle(
                        world,
                        handle,
                        &scratch.entity_id,
                        &source,
                        state,
                    )?;
                }
            }
            if !scratch.finished_voices.is_empty()
                && let Some(id) = world.entity_id(handle)
            {
                scratch.entity_id.clear();
                scratch.entity_id.push_str(id);
                for voice in scratch.finished_voices.drain(..) {
                    scratch.event_msg.clear();
                    let _ = write!(&mut scratch.event_msg, "Voice {voice} finished");
                    world.emit(
                        "audio.voice_finished",
                        &scratch.entity_id,
                        None,
                        &scratch.event_msg,
                    );
                }
            }
        }
        Ok(())
    })
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<AudioMixer>() {
        return Ok(());
    }
    with_audio_mixer_scratch(|scratch| {
        scratch.mixer_handles.clear();
        for (handle, _) in world.iter_handles::<AudioMixer>()? {
            if let Some(id) = world.entity_id(handle)?
                && world.is_entity_active(id)?
            {
                scratch.mixer_handles.push(handle);
            }
        }
        if scratch.mixer_handles.is_empty() {
            return Ok(());
        }
        let cached_source = world
            .resource::<AudioSourceCache>()?
            .and_then(|c| c.source.as_ref());
        for idx in 0..scratch.mixer_handles.len() {
            let handle = scratch.mixer_handles[idx];
            let source_def = world
                .get_by_handle::<AudioMixer>(handle)?
                .ok_or("Entity has no audio mixer")?;
            let (source, hit) = if let Some(cached) = cached_source
                && cached.source == *source_def
            {
                (Arc::clone(cached), true)
            } else {
                validate_audio_mixer(source_def)?;
                let hash = audio_mixer_source_hash(source_def)?;
                (
                    Arc::new(AdmittedMixer::new(source_def.clone(), hash)),
                    false,
                )
            };
            if !hit {
                out.set_resource(AudioSourceCache {
                    source: Some(Arc::clone(&source)),
                })?;
            }
            scratch.finished_voices.clear();
            let id = world
                .entity_id(handle)?
                .ok_or("Audio mixer handle missing")?;
            if let Some(current) = world.get_by_handle::<AudioMixerState>(handle)? {
                source.validate(current)?;
                if current.paused {
                    continue;
                }
                let mut state = current.clone();
                update_state(&source, &mut state, &mut scratch.finished_voices)?;
                out.set_component(id, state)?;
            } else {
                let mut state = initial_state(&source)?;
                source.validate(&state)?;
                update_state(&source, &mut state, &mut scratch.finished_voices)?;
                source.validate(&state)?;
                out.set_component(id, state)?;
            }
            for voice in scratch.finished_voices.drain(..) {
                scratch.event_msg.clear();
                let _ = write!(&mut scratch.event_msg, "Voice {voice} finished");
                out.emit("audio.voice_finished", id, None, scratch.event_msg.as_str());
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod runtime_scratch_tests {
    use super::*;
    use crate::audio_mixer::{
        AUDIO_MIXER, AUDIO_MIXER_STATE, AudioBus, AudioDuck, AudioMixer, SoundCue, SoundVariant,
    };
    use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    #[test]
    fn wave47_audio_mixer_runtime_scratch_parity_reuse_and_bounded_caps() {
        const SCENE_ID: &str = "a0470000-0000-4000-8000-000000000000";
        const MIXER_ID: &str = "a0470000-0000-4000-8000-000000000001";
        let asset = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

        let mixer = AudioMixer {
            seed: 47,
            voice_limit: 16,
            buses: BTreeMap::from([
                (
                    "master".into(),
                    AudioBus {
                        parent: None,
                        gain: 1.0,
                        mute: false,
                        solo: false,
                    },
                ),
                (
                    "sfx".into(),
                    AudioBus {
                        parent: Some("master".into()),
                        gain: 0.9,
                        mute: false,
                        solo: false,
                    },
                ),
                (
                    "music".into(),
                    AudioBus {
                        parent: Some("master".into()),
                        gain: 0.8,
                        mute: false,
                        solo: false,
                    },
                ),
            ]),
            cues: BTreeMap::from([(
                "laser".into(),
                SoundCue {
                    speed: None,
                    variants: vec![SoundVariant {
                        asset: asset.into(),
                        duration_ticks: 4,
                        weight: 1,
                        gain: 1.0,
                    }],
                    bus: "sfx".into(),
                    priority: 1,
                    concurrency: 8,
                    cooldown_ticks: 0,
                    looped: false,
                    gain: [1.0, 1.0],
                    pitch: [1.0, 1.0],
                    dsp: Default::default(),
                    spatial: None,
                },
            )]),
            ducks: vec![AudioDuck {
                source_bus: "sfx".into(),
                target_bus: "music".into(),
                gain: 0.4,
                attack_ticks: 2,
                release_ticks: 4,
            }],
            music: None,
        };

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Wave 47 Audio Scratch".into(),
            entities: BTreeMap::from([(
                MIXER_ID.into(),
                EntityDef {
                    label: "Mixer".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (AUDIO_MIXER.into(), serde_json::to_value(&mixer).unwrap()),
                    ]),
                },
            )]),
        };

        let build = || {
            let mut b = EngineBuilder::new();
            crate::audio_mixer::register(&mut b).unwrap();
            b.add_startup_system(
                SystemDescriptor::new("features.initialize"),
                crate::audio_mixer::initialize,
            )
            .unwrap();
            b.add_system(
                SystemDescriptor::new("features.audio_mixer")
                    .reads(AUDIO_MIXER)
                    .writes(AUDIO_MIXER_STATE),
                crate::audio_mixer::update,
            )
            .unwrap();
            b.add_restore_validator(crate::audio_mixer::validate_world);
            b.build(scene.clone(), 47).unwrap()
        };

        let mut run_a = build();
        let mut run_b = build();
        let mut mid_cp = None;
        let mut caps_early = None;
        let mut finished_events = 0usize;

        for tick in 0..24 {
            if tick % 3 == 0 {
                run_a = run_a
                    .edited_candidate(|w| {
                        play_cue(w, MIXER_ID, "laser", AudioPlayOptions::default())?;
                        Ok(())
                    })
                    .unwrap();
                run_b = run_b
                    .edited_candidate(|w| {
                        play_cue(w, MIXER_ID, "laser", AudioPlayOptions::default())?;
                        Ok(())
                    })
                    .unwrap();
            }
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
            assert_eq!(
                run_a.state_hash().unwrap(),
                run_b.state_hash().unwrap(),
                "audio scratch determinism mismatch at tick {tick}"
            );
            finished_events += run_a
                .world()
                .events()
                .iter()
                .filter(|e| e.kind == "audio.voice_finished")
                .count();
            if tick == 6 {
                caps_early = Some(audio_mixer_scratch_caps());
            }
            if tick == 11 {
                mid_cp = Some(run_a.checkpoint().unwrap());
            }
        }
        assert!(finished_events > 0, "expected voice completion events");

        // Mid-run checkpoint save/restore parity across remaining ticks (with no edits).
        let mut from_cp = build();
        from_cp.restore(mid_cp.unwrap()).unwrap();
        let mut plain = from_cp
            .restored_candidate(from_cp.checkpoint().unwrap())
            .unwrap();
        for _ in 0..8 {
            from_cp.step(InputState::default()).unwrap();
            plain.step(InputState::default()).unwrap();
        }
        assert_eq!(from_cp.state_hash().unwrap(), plain.state_hash().unwrap());

        // Steady-state scratch reuse: capacities warm up and stay stable across ticks.
        let early = caps_early.unwrap();
        let late = audio_mixer_scratch_caps();
        assert!(early.0 >= 1);
        assert!(early.1 >= 1);
        assert!(early.2 >= 16);
        assert_eq!(early, late, "audio mixer scratch grew in steady state");

        // Bounded capacity cap enforcement after an oversized transient spike.
        let mut spike = AudioMixerRuntimeScratch::default();
        spike
            .mixer_handles
            .reserve(MAX_AUDIO_MIXER_HANDLES_CAP + 32);
        spike.finished_voices.reserve(MAX_FINISHED_VOICES_CAP + 64);
        spike.event_msg.reserve(MAX_AUDIO_EVENT_MSG_CAP + 128);
        spike.entity_id.reserve(MAX_AUDIO_ENTITY_ID_CAP + 128);
        spike.reset_and_cap();
        assert!(spike.mixer_handles.capacity() <= MAX_AUDIO_MIXER_HANDLES_CAP);
        assert!(spike.finished_voices.capacity() <= MAX_FINISHED_VOICES_CAP);
        assert!(spike.event_msg.capacity() <= MAX_AUDIO_EVENT_MSG_CAP);
        assert!(spike.entity_id.capacity() <= MAX_AUDIO_ENTITY_ID_CAP);
    }
}
