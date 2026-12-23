use super::*;
use engine_core::{EngineWorld, MAX_TICK};
use engine_model::{Diagnostic, ValidationContext};
use std::collections::BTreeSet;

const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;
const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0;

#[inline]
pub(super) fn f32_wire_safe(value: f32) -> bool {
    value.abs() < SAFE_WIRE_F32_LIMIT
}

#[inline]
fn fade_wire_safe(fade: &AudioFade) -> bool {
    f32_wire_safe(fade.from) && f32_wire_safe(fade.target)
}

pub(super) fn audio_mixer_wire_eligible(source: &AudioMixer) -> bool {
    let AudioMixer {
        seed: _,
        voice_limit: _,
        buses,
        cues,
        ducks,
        music,
    } = source;
    cues.len() <= 128
        && buses.values().all(|b| f32_wire_safe(b.gain))
        && cues.iter().all(|(cue_name, cue)| {
            cue_name.len() <= 96
                && cue.variants.len() <= 16
                && cue.speed.is_none_or(f32_wire_safe)
                && cue
                    .variants
                    .iter()
                    .all(|v| crate::asset_id(&v.asset) && f32_wire_safe(v.gain))
                && cue.gain.iter().copied().all(f32_wire_safe)
                && cue.pitch.iter().copied().all(f32_wire_safe)
                && cue.dsp.low_pass_hz.is_none_or(f32_wire_safe)
                && cue.dsp.high_pass_hz.is_none_or(f32_wire_safe)
                && cue.dsp.compressor.as_ref().is_none_or(|c| {
                    f32_wire_safe(c.threshold_db)
                        && f32_wire_safe(c.knee_db)
                        && f32_wire_safe(c.ratio)
                        && f32_wire_safe(c.attack)
                        && f32_wire_safe(c.release)
                })
                && cue.dsp.reverb.as_ref().is_none_or(|r| {
                    r.impulse.as_deref().is_none_or(crate::asset_id)
                        && f32_wire_safe(r.wet)
                        && f32_wire_safe(r.decay_seconds)
                        && f32_wire_safe(r.pre_delay_seconds)
                        && f32_wire_safe(r.damping)
                })
                && cue.spatial.as_ref().is_none_or(|s| {
                    f32_wire_safe(s.min_distance)
                        && f32_wire_safe(s.max_distance)
                        && s.physics
                            .as_ref()
                            .is_none_or(|p| f32_wire_safe(p.gain) && f32_wire_safe(p.low_pass_hz))
                })
        })
        && ducks.iter().all(|d| f32_wire_safe(d.gain))
        && music.as_ref().is_none_or(|m| {
            m.states
                .values()
                .all(|layer_map| layer_map.values().copied().all(f32_wire_safe))
        })
}

pub(super) fn validate_live_audio_mixer(mixer: &AudioMixer, path: &str) -> Option<Vec<Diagnostic>> {
    if !audio_mixer_wire_eligible(mixer) {
        return None;
    }
    Some(
        validate_audio_mixer(mixer)
            .err()
            .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
            .unwrap_or_default(),
    )
}

pub(super) fn validate_live_audio_mixer_assets(
    mixer: &AudioMixer,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), Diagnostic> {
    const MAX_VISITS: usize = 65_536;
    const MAX_REFS: usize = 4_096;
    let bump_visit = |visits: &mut usize| -> Result<(), Diagnostic> {
        *visits += 1;
        if *visits > MAX_VISITS {
            return Err(Diagnostic::new(
                "asset_reference_limit",
                "",
                "Asset resolution exceeds 65536 visited values per entity.",
            ));
        }
        Ok(())
    };
    let bump_ref = |references: &mut usize| -> Result<(), Diagnostic> {
        *references += 1;
        if *references > MAX_REFS {
            return Err(Diagnostic::new(
                "asset_reference_limit",
                "",
                "Asset resolution exceeds 4096 references per entity.",
            ));
        }
        Ok(())
    };
    // Declaration 1: /cues/*/variants/*/asset
    bump_visit(visits)?;
    bump_visit(visits)?;
    for cue in mixer.cues.values() {
        bump_visit(visits)?;
        bump_visit(visits)?;
        for variant in &cue.variants {
            bump_visit(visits)?;
            bump_visit(visits)?;
            if !crate::asset_id(&variant.asset) {
                return Err(Diagnostic::new(
                    "invalid_asset_id",
                    "",
                    "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
                ));
            }
            bump_ref(references)?;
        }
    }
    // Declaration 2: /cues/*/dsp?/reverb?/impulse?
    bump_visit(visits)?;
    bump_visit(visits)?;
    for cue in mixer.cues.values() {
        bump_visit(visits)?;
        bump_visit(visits)?;
        if let Some(reverb) = &cue.dsp.reverb {
            bump_visit(visits)?;
            if let Some(impulse) = &reverb.impulse {
                bump_visit(visits)?;
                if !crate::asset_id(impulse) {
                    return Err(Diagnostic::new(
                        "invalid_asset_id",
                        "",
                        "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
                    ));
                }
                bump_ref(references)?;
            }
        }
    }
    Ok(())
}

pub(super) fn audio_mixer_state_wire_eligible(state: &AudioMixerState) -> bool {
    let AudioMixerState {
        source_hash: _,
        clock,
        paused: _,
        next_voice_id,
        request_counter,
        buses,
        ducks,
        voices,
        cooldowns,
        decisions,
        music,
    } = state;
    *clock <= SAFE_WIRE_U64
        && *next_voice_id <= SAFE_WIRE_U64
        && *request_counter <= SAFE_WIRE_U64
        && buses.values().all(|b| fade_wire_safe(&b.gain))
        && ducks.iter().all(fade_wire_safe)
        && voices.iter().all(|v| {
            v.id <= SAFE_WIRE_U64
                && v.request <= SAFE_WIRE_U64
                && v.started_clock <= SAFE_WIRE_U64
                && f32_wire_safe(v.play_gain)
                && f32_wire_safe(v.random_gain)
                && v.position
                    .is_none_or(|p| p.iter().copied().all(f32_wire_safe))
        })
        && cooldowns.values().all(|&t| t <= SAFE_WIRE_U64)
        && decisions.iter().all(|d| {
            d.request <= SAFE_WIRE_U64
                && d.clock <= SAFE_WIRE_U64
                && d.voice.is_none_or(|v| v <= SAFE_WIRE_U64)
                && d.stolen_voice.is_none_or(|v| v <= SAFE_WIRE_U64)
        })
        && music.as_ref().is_none_or(|m| {
            m.pending
                .as_ref()
                .is_none_or(|p| p.at_clock <= SAFE_WIRE_U64)
                && m.layers.values().all(fade_wire_safe)
        })
}

pub fn audio_mixer_source_hash(source: &AudioMixer) -> Result<String, String> {
    engine_core::canonical_hash(&("engine-audio-mixer-v1", source))
}
pub(super) fn name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}
pub(super) fn gain(value: f32) -> bool {
    value.is_finite() && (0.0..=4.0).contains(&value)
}
pub(super) fn position(value: &Option<[f32; 3]>) -> bool {
    value.is_none_or(|p| p.iter().all(|v| v.is_finite() && v.abs() <= 1e6))
}
pub fn validate_audio_mixer(source: &AudioMixer) -> Result<(), String> {
    if !(1..=64).contains(&source.voice_limit)
        || source.buses.is_empty()
        || source.buses.len() > 16
        || source.cues.len() > 128
        || source.ducks.len() > 16
        || !source.buses.contains_key("master")
    {
        return Err("Audio mixer requires master, 1..16 buses, <=128 cues, <=16 duck rules and 1..64 voices".into());
    }
    for (id, bus) in &source.buses {
        if !name(id) || !gain(bus.gain) || (id == "master") != bus.parent.is_none() {
            return Err(format!(
                "Invalid audio bus {id}: master is the sole root, gain 0..4"
            ));
        }
        let mut visited: [&str; 16] = [""; 16];
        let mut visited_len = 0usize;
        let mut cursor = Some(id.as_str());
        while let Some(key) = cursor {
            if visited[..visited_len].contains(&key) {
                return Err("Audio bus graph contains a cycle".into());
            }
            if visited_len < visited.len() {
                visited[visited_len] = key;
                visited_len += 1;
            }
            cursor = source
                .buses
                .get(key)
                .ok_or("Audio bus parent is missing")?
                .parent
                .as_deref();
        }
    }
    if source.cues.values().any(|cue| {
        cue.dsp.reverb.is_some() && cue.spatial.as_ref().is_some_and(|s| s.room_mask != 0)
    }) {
        return Err("Room acoustics and explicit cue reverb are exclusive".into());
    }
    let reverb_capacity: u32 = source
        .cues
        .values()
        .filter(|cue| {
            cue.dsp.reverb.is_some() || cue.spatial.as_ref().is_some_and(|s| s.room_mask != 0)
        })
        .map(|cue| cue.concurrency)
        .sum();
    if reverb_capacity > 8 {
        return Err("Total declared reverb cue concurrency must not exceed8".into());
    }
    for (id, cue) in &source.cues {
        if cue
            .speed
            .is_some_and(|speed| !speed.is_finite() || !(0.5..=2.).contains(&speed))
            || (cue.speed.is_some() && cue.variants.iter().any(|v| v.duration_ticks > 300))
        {
            return Err("Independent speed requires0.5..2 and effect clips up to300ticks".into());
        }

        if !name(id)
            || !source.buses.contains_key(&cue.bus)
            || cue.variants.is_empty()
            || cue.variants.len() > 16
            || !(1..=64).contains(&cue.concurrency)
            || cue.cooldown_ticks > MAX_AUDIO_DURATION
            || !cue.gain.iter().all(|v| gain(*v))
            || cue.gain[0] > cue.gain[1]
        {
            return Err(format!(
                "Invalid cue {id}: bounded variants, existing bus, concurrency 1..64 and ordered gain range 0..4 required"
            ));
        }
        if !cue
            .pitch
            .iter()
            .all(|p| p.is_finite() && (0.5..=2.).contains(p))
            || cue.pitch[0] > cue.pitch[1]
        {
            return Err("Cue pitch requires an ordered range0.5..2".into());
        }
        cue.dsp.validate()?;
        for variant in &cue.variants {
            if !crate::asset_id(&variant.asset)
                || !(1..=MAX_AUDIO_DURATION).contains(&variant.duration_ticks)
                || !(1..=1000).contains(&variant.weight)
                || !gain(variant.gain)
            {
                return Err(format!("Cue {id} has invalid asset/duration/weight/gain"));
            }
        }
        if let Some(config) = cue.spatial.as_ref().and_then(|s| s.physics.as_ref())
            && (!config.gain.is_finite()
                || !(0. ..=1.).contains(&config.gain)
                || !config.low_pass_hz.is_finite()
                || !(20. ..=20000.).contains(&config.low_pass_hz))
        {
            return Err("Physics audio gain/cutoff exceed bounds".into());
        }
        if let Some(s) = &cue.spatial
            && (!s.min_distance.is_finite()
                || !s.max_distance.is_finite()
                || s.min_distance < 0.001
                || s.max_distance <= s.min_distance
                || s.max_distance > 1e6)
        {
            return Err(format!(
                "Cue {id} spatial distances require 0.001 <= min < max <= 1000000"
            ));
        }
    }
    let mut ducks = BTreeSet::new();
    for duck in &source.ducks {
        if !source.buses.contains_key(&duck.source_bus)
            || !source.buses.contains_key(&duck.target_bus)
            || duck.source_bus == duck.target_bus
            || !duck.gain.is_finite()
            || !(0.0..=1.0).contains(&duck.gain)
            || duck.attack_ticks > MAX_AUDIO_DURATION
            || duck.release_ticks > MAX_AUDIO_DURATION
            || !ducks.insert((&duck.source_bus, &duck.target_bus))
        {
            return Err("Invalid or duplicate duck rule".into());
        }
    }
    if let Some(music) = &source.music {
        if music.layers.is_empty()
            || music.layers.len() > 16
            || music.layers.len() > source.voice_limit as usize
            || music.states.is_empty()
            || music.states.len() > 32
            || !music.states.contains_key(&music.initial_state)
        {
            return Err("Music requires 1..16 layers within voice limit, 1..32 states and existing initial state".into());
        }
        let mut duration = None;
        for (id, layer) in &music.layers {
            let cue = source
                .cues
                .get(&layer.cue)
                .ok_or("Music layer cue is missing")?;
            if !name(id)
                || !cue.looped
                || cue.variants.len() != 1
                || cue.spatial.is_some()
                || cue.gain != [1.; 2]
                || cue.pitch != [1.; 2]
                || cue.speed.is_some()
            {
                return Err(
                    "Music layer cues require one nonspatial looping variant, fixed gain [1,1] and pitch [1,1]"
                        .into(),
                );
            }
            let current = cue.variants[0].duration_ticks;
            if duration.is_some_and(|d| d != current) {
                return Err(
                    "Music layers must have equal duration for synchronized transport".into(),
                );
            }
            duration = Some(current);
        }
        for (id, layers) in &music.states {
            if !name(id)
                || layers.len() > music.layers.len()
                || layers
                    .iter()
                    .any(|(key, v)| !music.layers.contains_key(key) || !gain(*v))
            {
                return Err("Music state has invalid name, layer or gain".into());
            }
        }
    }
    Ok(())
}
fn fade(value: &AudioFade) -> bool {
    gain(value.from)
        && gain(value.target)
        && value.duration <= MAX_AUDIO_DURATION
        && value.elapsed <= value.duration
}
pub fn validate_audio_mixer_state(state: &AudioMixerState) -> Result<(), String> {
    if !crate::asset_id(&state.source_hash)
        || state.clock > MAX_TICK
        || state.next_voice_id == 0
        || state.next_voice_id > MAX_TICK
        || state.request_counter > MAX_TICK
        || state.buses.is_empty()
        || state.buses.len() > 16
        || state.ducks.len() > 16
        || state.voices.len() > 64
        || state.cooldowns.len() > 128
        || state.decisions.len() > MAX_AUDIO_DECISIONS
    {
        return Err("Audio mixer state exceeds bounds or has invalid identity".into());
    }
    if state
        .buses
        .iter()
        .any(|(key, b)| !name(key) || !fade(&b.gain))
        || state
            .ducks
            .iter()
            .any(|f| !fade(f) || f.from > 1. || f.target > 1.)
        || state
            .cooldowns
            .iter()
            .any(|(key, t)| !name(key) || *t > state.clock)
    {
        return Err("Invalid audio bus/duck ramp or cooldown clock".into());
    }
    // Zero-allocation duplicate and strictly-increasing voice ID check:
    // valid states always have strictly increasing IDs, so the fast path is O(V).
    let mut prev_id = 0u64;
    let mut out_of_order = false;
    for (idx, voice) in state.voices.iter().enumerate() {
        let duplicate = if voice.id > prev_id {
            prev_id = voice.id;
            false
        } else {
            out_of_order = true;
            state.voices[..idx].iter().any(|prev| prev.id == voice.id)
        };
        if voice.id == 0
            || voice.id >= state.next_voice_id
            || duplicate
            || !name(&voice.cue)
            || voice.request > state.request_counter
            || !gain(voice.play_gain)
            || !gain(voice.random_gain)
            || !(128..=512).contains(&voice.pitch_q8)
            || voice.position_ticks >= MAX_AUDIO_DURATION
            || voice.started_clock > state.clock
            || !position(&voice.position)
            || voice.music_layer.as_ref().is_some_and(|key| !name(key))
        {
            return Err("Invalid audio voice identity/clock/gain".into());
        }
    }
    if out_of_order {
        return Err("Audio voices must retain increasing stable IDs".into());
    }
    for d in &state.decisions {
        if d.request == 0
            || d.request > state.request_counter
            || d.clock > state.clock
            || !name(&d.cue)
            || d.voice.is_some_and(|v| v == 0 || v >= state.next_voice_id)
            || d.stolen_voice
                .is_some_and(|v| v == 0 || v >= state.next_voice_id)
        {
            return Err("Invalid audio decision receipt".into());
        }
    }
    if !state
        .decisions
        .windows(2)
        .all(|v| v[0].request < v[1].request && v[0].clock <= v[1].clock)
    {
        return Err("Audio decision receipts must be ordered".into());
    }
    if let Some(m) = &state.music
        && (!name(&m.current)
            || m.layers.is_empty()
            || m.layers.len() > 16
            || m.layers.iter().any(|(key, f)| !name(key) || !fade(f))
            || m.pending.as_ref().is_some_and(|p| {
                !name(&p.state)
                    || p.at_clock < state.clock
                    || p.at_clock > MAX_TICK
                    || p.fade_ticks > MAX_AUDIO_DURATION
            }))
    {
        return Err("Invalid music state/transition/ramp".into());
    }
    Ok(())
}
thread_local! {
    static VALIDATED_MIXER_HASH: std::cell::RefCell<Option<(AudioMixer, String)>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn validate_pair(source: &AudioMixer, state: &AudioMixerState) -> Result<(), String> {
    let cached_hit = VALIDATED_MIXER_HASH
        .try_with(|cell| {
            cell.try_borrow().ok().and_then(|slot| {
                slot.as_ref()
                    .filter(|(cached, _)| cached == source)
                    .map(|(_, hash)| validate_admitted_pair(source, hash, state))
            })
        })
        .ok()
        .flatten();
    if let Some(result) = cached_hit {
        return result;
    }
    validate_audio_mixer(source)?;
    let hash = audio_mixer_source_hash(source)?;
    let result = validate_admitted_pair(source, &hash, state);
    let _ = VALIDATED_MIXER_HASH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = Some((source.clone(), hash));
        }
    });
    result
}
/// Only the private immutable source admission may supply a retained hash.
/// Public/raw scene validation still validates and hashes the complete source.
pub(super) fn validate_admitted_pair(
    source: &AudioMixer,
    source_hash: &str,
    state: &AudioMixerState,
) -> Result<(), String> {
    validate_audio_mixer_state(state)?;
    if state.source_hash != source_hash
        || source.buses.keys().ne(state.buses.keys())
        || source.ducks.len() != state.ducks.len()
        || state.voices.len() > source.voice_limit as usize
        || state.cooldowns.keys().any(|k| !source.cues.contains_key(k))
    {
        return Err("Audio mixer state does not match its source".into());
    }
    for (rule, envelope) in source.ducks.iter().zip(&state.ducks) {
        if envelope.from < rule.gain || ![rule.gain, 1.].contains(&envelope.target) {
            return Err("Audio duck envelope is outside its rule".into());
        }
    }
    // Bounded stack tracking eliminates per-tick BTreeSet/BTreeMap heap allocations:
    // music layers <= 16, active voices <= 64.
    let mut layers: [&str; 16] = [""; 16];
    let mut layer_count = 0usize;
    let mut requests = [0u64; 64];
    let mut request_count = 0usize;
    let mut max_request = 0u64;
    let mut counts: [(&str, u32, u32); 64] = [("", 0, 0); 64];
    let mut count_len = 0usize;
    for voice in &state.voices {
        let cue = source
            .cues
            .get(&voice.cue)
            .ok_or("Audio voice references missing cue")?;
        let variant = cue
            .variants
            .get(voice.variant as usize)
            .ok_or("Audio voice references missing variant")?;
        if voice.position_ticks >= variant.duration_ticks {
            return Err("Audio voice position exceeds duration".into());
        }
        if let Some(layer) = &voice.music_layer {
            let music = source.music.as_ref().ok_or("Music voice without score")?;
            let layer_str = layer.as_str();
            let duplicate_layer = layers[..layer_count].contains(&layer_str);
            if duplicate_layer
                || layer_count >= layers.len()
                || music.layers.get(layer).is_none_or(|l| l.cue != voice.cue)
                || voice.request != 0
                || voice.variant != 0
                || voice.play_gain != 1.
                || voice.random_gain != 1.
                || voice.pitch_q8 != 256
                || voice.position_fraction != 0
                || voice.position.is_some()
                || voice.position_ticks != (state.clock % variant.duration_ticks as u64) as u32
            {
                return Err("Music voice differs from synchronized score".into());
            }
            layers[layer_count] = layer_str;
            layer_count += 1;
        } else {
            let duplicate_request = if voice.request > max_request {
                max_request = voice.request;
                false
            } else {
                requests[..request_count].contains(&voice.request)
            };
            if voice.request == 0
                || duplicate_request
                || voice.position.is_some() != cue.spatial.is_some()
            {
                return Err("Cue voice request/spatial contract invalid".into());
            }
            requests[request_count] = voice.request;
            request_count += 1;
            if cue.spatial.as_ref().is_some_and(|s| s.physics.is_some())
                && voice
                    .position
                    .is_some_and(|p| p.iter().any(|v| v.abs() > 100000.))
            {
                return Err("Physics audio position exceeds100000m".into());
            }
            let (index, random_gain) = runtime::variation(source.seed, voice.request, cue);
            if voice.variant != index
                || voice.random_gain != random_gain
                || voice.pitch_q8 != runtime::pitch(source.seed, voice.request, cue)
            {
                return Err("Cue voice variation differs from private request sampler".into());
            }
            let age = state.clock - voice.started_clock;
            let (ticks, fraction, finished) = runtime::phase(
                age,
                runtime::transport_rate(cue, voice.pitch_q8),
                variant.duration_ticks,
            );
            if (!cue.looped && finished)
                || voice.position_ticks != ticks
                || voice.position_fraction != fraction
            {
                return Err("Cue voice birth clock and transport disagree".into());
            }
            let cue_str = voice.cue.as_str();
            if let Some(slot) = counts[..count_len]
                .iter_mut()
                .find(|(k, _, _)| *k == cue_str)
            {
                slot.1 += 1;
            } else {
                counts[count_len] = (cue_str, 1, cue.concurrency);
                count_len += 1;
            }
        }
    }
    for &(_, count, concurrency) in &counts[..count_len] {
        if count > concurrency {
            return Err("Cue voices exceed authored concurrency".into());
        }
    }
    match (&source.music, &state.music) {
        (None, None) => {}
        (Some(score), Some(m)) => {
            if !score.states.contains_key(&m.current)
                || score.layers.keys().ne(m.layers.keys())
                || m.pending
                    .as_ref()
                    .is_some_and(|p| !score.states.contains_key(&p.state))
                || (m.playing && layer_count != score.layers.len())
                || (!m.playing && (layer_count != 0 || m.pending.is_some()))
            {
                return Err("Music state does not match its score".into());
            }
            for (key, f) in &m.layers {
                if f.target != score.states[&m.current].get(key).copied().unwrap_or(0.) {
                    return Err("Music layer target does not match selected state".into());
                }
            }
        }
        _ => return Err("Music source/state presence differs".into()),
    }
    for d in &state.decisions {
        if !source.cues.contains_key(&d.cue)
            || matches!(
                d.reason,
                AudioDecisionReason::Accepted | AudioDecisionReason::Stolen
            ) != d.voice.is_some()
            || (d.reason == AudioDecisionReason::Stolen) != d.stolen_voice.is_some()
        {
            return Err("Audio decision reason and receipt disagree".into());
        }
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    environment::validate_world(world)?;
    let has_mixer = world.has_component_type::<AudioMixer>();
    let has_state = world.has_component_type::<AudioMixerState>();
    if !has_mixer && !has_state {
        return Ok(());
    }
    let mut count = 0_usize;
    if has_mixer {
        for (handle, _) in world.iter_handles::<AudioMixer>() {
            count += 1;
            if count > 1 {
                return Err("A scene supports one audio mixer".into());
            }
            let state = world
                .get_by_handle::<AudioMixerState>(handle)
                .ok_or("Audio mixer state missing")?;
            runtime::validate_runtime_pair_handle(world, handle, state)?;
        }
    }
    if has_state {
        for (handle, _) in world.iter_handles::<AudioMixerState>() {
            if world.get_by_handle::<AudioMixer>(handle).is_none() {
                return Err("Orphan audio mixer state".into());
            }
        }
    }
    Ok(())
}
pub(crate) fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let mut errors = vec![];
    let mut count = 0;
    for (id, entity) in &context.scene().entities {
        if entity.components.contains_key(AUDIO_MIXER) {
            // Malformed mixers still count toward the scene limit. The component
            // validators own decode diagnostics for both source and state.
            count += 1;
            let live_source = context.runtime_component::<AudioMixer>(id, AUDIO_MIXER);
            let live_state = context.runtime_component::<AudioMixerState>(id, AUDIO_MIXER_STATE);
            if let (Some(source), Some(state)) = (live_source, live_state) {
                if let Err(message) = validate_pair(source, state) {
                    errors.push(Diagnostic::new(
                        "audio_mixer_state",
                        format!("/entities/{id}/components/{AUDIO_MIXER_STATE}"),
                        message,
                    ));
                }
            } else {
                let decoded_source = match live_source {
                    Some(_) => None,
                    None => context.decode::<AudioMixer>(id, AUDIO_MIXER).ok().flatten(),
                };
                let decoded_state = match live_state {
                    Some(_) => None,
                    None => context
                        .decode::<AudioMixerState>(id, AUDIO_MIXER_STATE)
                        .ok()
                        .flatten(),
                };
                let source = live_source.or(decoded_source.as_deref());
                let state = live_state.or(decoded_state.as_deref());
                if let (Some(source), Some(state)) = (source, state)
                    && let Err(message) = validate_pair(source, state)
                {
                    errors.push(Diagnostic::new(
                        "audio_mixer_state",
                        format!("/entities/{id}/components/{AUDIO_MIXER_STATE}"),
                        message,
                    ));
                }
            }
        }
    }
    if count > 1 {
        errors.push(Diagnostic::new(
            "audio_mixer_capacity",
            "/entities",
            "A scene supports one audio mixer",
        ));
    }
    errors
}
