use std::{collections::BTreeMap, sync::Arc};

/// Safe lower bound for device pitch/speed resampling (matches 0.25x..=4.0x contract).
pub(super) const MIN_PLAYBACK_RATE: f64 = 0.25;
/// Safe upper bound for device pitch/speed resampling (matches 0.25x..=4.0x contract).
pub(super) const MAX_PLAYBACK_RATE: f64 = 4.0;

#[inline]
pub(super) fn sanitize_playback_rate(rate: f64) -> f64 {
    if !rate.is_finite() {
        1.0
    } else {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    }
}

#[inline(always)]
fn cubic_hermite(y_m1: f32, y0: f32, y1: f32, y2: f32, t: f32) -> f32 {
    let c0 = y0;
    let c1 = 0.5 * (y1 - y_m1);
    let c2 = y_m1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
    let c3 = 0.5 * (y2 - y_m1) + 1.5 * (y0 - y1);
    ((c3 * t + c2) * t + c1) * t + c0
}

/// Decoded clip samples. `I16` holds sources that carry no more than 16 bits of
/// signal in half the memory; a sample's value is `samples[i] * step`.
pub(super) enum Pcm {
    I16 { samples: Vec<i16>, step: f32 },
    F32(Vec<f32>),
}

impl Pcm {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::I16 { samples, .. } => samples.len(),
            Self::F32(samples) => samples.len(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::I16 { samples, .. } => std::mem::size_of_val(samples.as_slice()),
            Self::F32(samples) => std::mem::size_of_val(samples.as_slice()),
        }
    }

    #[inline(always)]
    pub(super) fn get(&self, index: usize) -> Option<f32> {
        match self {
            Self::I16 { samples, step } => samples.get(index).map(|&s| f32::from(s) * step),
            Self::F32(samples) => samples.get(index).copied(),
        }
    }
}

pub(super) struct Clip {
    pub samples: Pcm,
    pub stream: Option<engine_assets::audio::AudioStream>,
    pub sample_rate: u32,
    pub channels: usize,
    pub frames: usize,
    pub reserved_bytes: usize,
}

pub(super) struct VoiceIntent {
    pub input_gain: f32,
    pub dsp: super::dsp::PreparedDsp,
    pub key: String,
    // Host-only initial group admission. Rolling voices never wait on lookahead.
    pub music_group: Option<String>,
    pub window_ready: bool,
    pub clip: Arc<Clip>,
    pub segments: Vec<SegmentPcm>,
    pub position: f64,
    pub end: f64,
    pub rate: f64,
    pub looped: bool,
    pub paused: bool,
    pub gain: [f32; 2],
    pub spatial: bool,
}

pub(super) struct SegmentPcm {
    pub id: String,
    pub start: usize,
    pub clip: Arc<Clip>,
}

impl VoiceIntent {
    pub(super) fn sample(&self, frame: usize, channel: usize) -> Option<f32> {
        if self.clip.stream.is_none() {
            return self.clip.samples.get(frame * self.clip.channels + channel);
        }
        let index = self
            .segments
            .partition_point(|segment| segment.start <= frame);
        let segment = self.segments.get(index.checked_sub(1)?)?;
        segment
            .clip
            .samples
            .get((frame - segment.start) * self.clip.channels + channel)
    }
}

/// A validated device projection. Creating one never changes current playback.
pub struct PreparedAudio {
    pub(super) voices: Vec<VoiceIntent>,
    pub(super) procedural_voices: Vec<super::procedural_sfx::ProceduralVoiceIntent>,
    pub(super) output_rate: u32,
}

impl PreparedAudio {
    #[cfg(test)]
    pub(super) fn from_voices(voices: Vec<VoiceIntent>) -> Self {
        Self {
            voices,
            procedural_voices: Vec::new(),
            output_rate: 48_000,
        }
    }
}

struct Voice {
    dsp: super::dsp::State,
    intent: VoiceIntent,
    position: f64,
    ended: bool,
    source_finished: bool,
    reverb_tail_remaining: usize,
    last_segment: Option<usize>,
}

#[derive(Default)]
pub(super) struct Mixer {
    voices: Vec<Voice>,
    procedural_voices: Vec<super::procedural_sfx::ProceduralVoice>,
    /// Reusable scratch for pending music-group admission checks in `Mixer::apply`.
    pending_groups_scratch: Vec<String>,
    pub underrun_frames: u64,
    pub segment_crossings: u64,
}

// Keep already-boxed reverbs boxed so retiring them moves an 8-byte pointer
// instead of copying the ~1 KiB struct while holding the real-time mutex.
struct RetiredReverb {
    _reverb: Box<super::reverb::StereoReverb>,
}

/// Retired voices/intents/reverbs returned by `Mixer::apply` so the caller drops
/// them (and frees their `String`/`Vec`/`Arc`s) after releasing the real-time mutex.
pub(super) struct RetiredAudio {
    _voices: Vec<Voice>,
    _intents: Vec<VoiceIntent>,
    _procedural_voices: Vec<super::procedural_sfx::ProceduralVoice>,
    _procedural_intents: Vec<super::procedural_sfx::ProceduralVoiceIntent>,
    _reverbs: Vec<RetiredReverb>,
}

/// Per-voice chunk-invariant parameters hoisted out of the inner sample loop.
#[derive(Clone, Copy)]
struct VoiceChunkParams {
    end_frames: usize,
    step: f64,
    hermite_eligible: bool,
}

impl VoiceChunkParams {
    #[inline(always)]
    fn new(intent: &VoiceIntent, inv_output_rate: f64) -> Self {
        let eff_rate = sanitize_playback_rate(intent.rate);
        let end_frames = (intent.end.ceil() as usize).max(1);
        let step = eff_rate * f64::from(intent.clip.sample_rate) * inv_output_rate;
        let hermite_eligible = eff_rate != 1. && end_frames >= 4;
        Self {
            end_frames,
            step,
            hermite_eligible,
        }
    }
}

/// Stack-allocated sub-block size for voice-outer rendering (zero heap allocation).
pub(super) const MIX_BLOCK_FRAMES: usize = 128;

/// Sample one non-streaming clip frame at `position`, returning `(stereo, underrun)`.
#[inline(always)]
fn sample_non_streaming_frame<S: Copy>(
    samples: &[S],
    value: impl Fn(S) -> f32,
    ch: usize,
    position: f64,
    looped: bool,
    params: VoiceChunkParams,
    underrun_frames: &mut u64,
) -> ([f32; 2], bool) {
    let end_frames = params.end_frames;
    let first = (position.floor() as usize).min(end_frames - 1);
    let next = if first + 1 < end_frames {
        first + 1
    } else if looped {
        0
    } else {
        first
    };
    let fraction = (position - first as f64) as f32;
    let use_hermite = fraction != 0. && params.hermite_eligible;
    // Clips have one or two channels. Whole stereo frames need one bounds check per tap.
    let stereo = samples.as_chunks::<2>().0;
    if fraction == 0. {
        if ch == 1 {
            match samples.get(first) {
                Some(&s) => ([value(s); 2], false),
                None => {
                    *underrun_frames = underrun_frames.saturating_add(1);
                    ([0.; 2], true)
                }
            }
        } else {
            match stereo.get(first) {
                Some(&[l, r]) => ([value(l), value(r)], false),
                None => {
                    *underrun_frames = underrun_frames.saturating_add(1);
                    ([0.; 2], true)
                }
            }
        }
    } else if use_hermite {
        let prev = if first > 0 {
            first - 1
        } else if looped {
            end_frames - 1
        } else {
            0
        };
        let next2 = if next + 1 < end_frames {
            next + 1
        } else if looped {
            0
        } else {
            next
        };
        if ch == 1 {
            match (
                samples.get(prev),
                samples.get(first),
                samples.get(next),
                samples.get(next2),
            ) {
                (Some(&ym1), Some(&y0), Some(&y1), Some(&y2)) => {
                    let s = cubic_hermite(value(ym1), value(y0), value(y1), value(y2), fraction);
                    ([s, s], false)
                }
                _ => {
                    *underrun_frames = underrun_frames.saturating_add(1);
                    ([0.; 2], true)
                }
            }
        } else {
            match (
                stereo.get(prev),
                stereo.get(first),
                stereo.get(next),
                stereo.get(next2),
            ) {
                (Some(&[l_m1, r_m1]), Some(&[l0, r0]), Some(&[l1, r1]), Some(&[l2, r2])) => (
                    [
                        cubic_hermite(value(l_m1), value(l0), value(l1), value(l2), fraction),
                        cubic_hermite(value(r_m1), value(r0), value(r1), value(r2), fraction),
                    ],
                    false,
                ),
                _ => {
                    *underrun_frames = underrun_frames.saturating_add(1);
                    ([0.; 2], true)
                }
            }
        }
    } else if ch == 1 {
        match (samples.get(first), samples.get(next)) {
            (Some(&a), Some(&b)) => {
                let (a, b) = (value(a), value(b));
                let s = a + (b - a) * fraction;
                ([s, s], false)
            }
            _ => {
                *underrun_frames = underrun_frames.saturating_add(1);
                ([0.; 2], true)
            }
        }
    } else {
        match (stereo.get(first), stereo.get(next)) {
            (Some(&[a0, a1]), Some(&[b0, b1])) => {
                let (a0, b0, a1, b1) = (value(a0), value(b0), value(a1), value(b1));
                (
                    [a0 + (b0 - a0) * fraction, a1 + (b1 - a1) * fraction],
                    false,
                )
            }
            _ => {
                *underrun_frames = underrun_frames.saturating_add(1);
                ([0.; 2], true)
            }
        }
    }
}

/// [`sample_non_streaming_frame`] over either storage, matched once per output frame.
#[inline(always)]
fn sample_clip_frame(
    pcm: &Pcm,
    ch: usize,
    position: f64,
    looped: bool,
    params: VoiceChunkParams,
    underrun_frames: &mut u64,
) -> ([f32; 2], bool) {
    match pcm {
        Pcm::F32(samples) => sample_non_streaming_frame(
            samples,
            |s| s,
            ch,
            position,
            looped,
            params,
            underrun_frames,
        ),
        Pcm::I16 { samples, step } => sample_non_streaming_frame(
            samples,
            |s| f32::from(s) * step,
            ch,
            position,
            looped,
            params,
            underrun_frames,
        ),
    }
}

/// Sample one streaming voice frame at `voice.position`, updating segment crossings.
#[inline(always)]
fn sample_streaming_frame(
    voice: &mut Voice,
    params: VoiceChunkParams,
    underrun_frames: &mut u64,
    segment_crossings: &mut u64,
) -> ([f32; 2], bool) {
    let intent = &voice.intent;
    let end_frames = params.end_frames;
    let first = (voice.position.floor() as usize).min(end_frames - 1);
    let next = if first + 1 < end_frames {
        first + 1
    } else if intent.looped {
        0
    } else {
        first
    };
    let fraction = (voice.position - first as f64) as f32;
    let use_hermite = fraction != 0. && params.hermite_eligible;
    let segment = intent
        .segments
        .partition_point(|segment| segment.start <= first);
    if let Some(segment) = segment
        .checked_sub(1)
        .and_then(|index| intent.segments.get(index))
        && first < segment.start + segment.clip.frames
    {
        if voice
            .last_segment
            .is_some_and(|previous| previous != segment.start)
        {
            *segment_crossings = segment_crossings.saturating_add(1);
        }
        voice.last_segment = Some(segment.start);
    }
    let sample = |channel: usize| {
        let channel = channel.min(intent.clip.channels - 1);
        let a = intent.sample(first, channel)?;
        if fraction == 0. {
            return Some(a);
        }
        let b = intent.sample(next, channel)?;
        if use_hermite {
            let prev = if first > 0 {
                first - 1
            } else if intent.looped {
                end_frames - 1
            } else {
                0
            };
            let next2 = if next + 1 < end_frames {
                next + 1
            } else if intent.looped {
                0
            } else {
                next
            };
            if let (Some(ym1), Some(y2)) =
                (intent.sample(prev, channel), intent.sample(next2, channel))
            {
                return Some(cubic_hermite(ym1, a, b, y2, fraction));
            }
        }
        Some(a + (b - a) * fraction)
    };
    match (sample(0), sample(1)) {
        (Some(left), Some(right)) => ([left, right], false),
        _ => {
            *underrun_frames = underrun_frames.saturating_add(1);
            ([0.; 2], true)
        }
    }
}

/// Accumulate processed voice samples into `mix_buf` with hoisted `spatial` and `gain`.
#[inline(always)]
pub(super) fn accumulate_voice_block(
    mix: &mut [[f32; 2]],
    voice_samples: &[[f32; 2]],
    gain: [f32; 2],
    spatial: bool,
    underrun_mask: Option<&[bool]>,
) {
    let g0 = gain[0];
    let g1 = gain[1];
    match (spatial, underrun_mask) {
        (false, None) => {
            for (dst, &src) in mix.iter_mut().zip(voice_samples.iter()) {
                dst[0] += src[0] * g0;
                dst[1] += src[1] * g1;
            }
        }
        (true, None) => {
            for (dst, &src) in mix.iter_mut().zip(voice_samples.iter()) {
                let mono = (src[0] + src[1]) * 0.5;
                dst[0] += mono * g0;
                dst[1] += mono * g1;
            }
        }
        (false, Some(mask)) => {
            for ((dst, &src), &underrun) in
                mix.iter_mut().zip(voice_samples.iter()).zip(mask.iter())
            {
                if !underrun {
                    dst[0] += src[0] * g0;
                    dst[1] += src[1] * g1;
                }
            }
        }
        (true, Some(mask)) => {
            for ((dst, &src), &underrun) in
                mix.iter_mut().zip(voice_samples.iter()).zip(mask.iter())
            {
                if !underrun {
                    let mono = (src[0] + src[1]) * 0.5;
                    dst[0] += mono * g0;
                    dst[1] += mono * g1;
                }
            }
        }
    }
}

/// Mix a contiguous clip with bypassed DSP into `mix` one output frame at a time, advancing
/// `position`. Returns true when the source ended. Kept out of line so that the loop for
/// each storage kind is compiled on its own.
#[inline(never)]
fn render_resampled<S: Copy>(
    samples: &[S],
    value: impl Fn(S) -> f32,
    intent: &VoiceIntent,
    params: VoiceChunkParams,
    position: &mut f64,
    mix: &mut [[f32; 2]],
    underrun_frames: &mut u64,
) -> bool {
    let ch = intent.clip.channels;
    let end = intent.end;
    let looped = intent.looped;
    let spatial = intent.spatial;
    let input_gain = intent.input_gain;
    let [g0, g1] = intent.gain;
    for dst in mix {
        if *position >= end {
            if looped {
                *position = position.rem_euclid(end);
            } else {
                return true;
            }
        }
        let (raw, underrun) = sample_non_streaming_frame(
            samples,
            &value,
            ch,
            *position,
            looped,
            params,
            underrun_frames,
        );
        *position += params.step;
        if !underrun {
            let l = raw[0] * input_gain;
            let r = raw[1] * input_gain;
            let l = if l.is_finite() { l } else { 0.0 };
            let r = if r.is_finite() { r } else { 0.0 };
            if spatial {
                let mono = (l + r) * 0.5;
                dst[0] += mono * g0;
                dst[1] += mono * g1;
            } else {
                dst[0] += l * g0;
                dst[1] += r * g1;
            }
        }
    }
    false
}

/// Render up to `mix.len()` frames for a single active voice using block-specialized
/// fast paths with zero heap allocation and bit-exact parity with `render_voice_sample`.
fn render_voice_block(
    voice: &mut Voice,
    params: VoiceChunkParams,
    mix: &mut [[f32; 2]],
    voice_buf: &mut [[f32; 2]; MIX_BLOCK_FRAMES],
    underrun_frames: &mut u64,
    segment_crossings: &mut u64,
) {
    let block_len = mix.len();
    let gain = voice.intent.gain;
    let input_gain = voice.intent.input_gain;
    let spatial = voice.intent.spatial;

    // 1. Source already finished — drain remaining reverb tail in one DSP block.
    if voice.source_finished {
        let drain = voice.reverb_tail_remaining.min(block_len);
        if drain == 0 {
            voice.ended = true;
            return;
        }
        voice_buf[..drain].fill([0.0; 2]);
        voice
            .dsp
            .process_block(&voice.intent.dsp, &mut voice_buf[..drain]);
        accumulate_voice_block(&mut mix[..drain], &voice_buf[..drain], gain, spatial, None);
        voice.reverb_tail_remaining -= drain;
        if voice.reverb_tail_remaining == 0 {
            voice.ended = true;
        }
        return;
    }

    let dsp_bypassed = voice.intent.dsp.is_bypassed();
    let is_contiguous = voice.intent.clip.stream.is_none();

    // 2. Bypassed-DSP contiguous clip path (unity-rate slice fast path + hoisted resampler).
    if dsp_bypassed && is_contiguous {
        let ch = voice.intent.clip.channels;
        let samples = &voice.intent.clip.samples;
        let end = voice.intent.end;
        let looped = voice.intent.looped;
        let g0 = gain[0];
        let g1 = gain[1];
        let mut written = 0usize;

        // 2a. Contiguous slice auto-vectorizable fast path for unity-rate integer phase.
        if params.step == 1.0 && voice.position >= 0.0 && voice.position.fract() == 0.0 {
            while written < block_len {
                if voice.position >= end {
                    if looped {
                        voice.position = voice.position.rem_euclid(end);
                        if voice.position.fract() != 0.0 {
                            break;
                        }
                    } else {
                        voice.ended = true;
                        return;
                    }
                }
                let start_frame = (voice.position as usize).min(params.end_frames - 1);
                let remaining = ((end - voice.position).ceil() as usize).max(1);
                let avail = remaining.min(block_len - written);
                let sample_start = start_frame * ch;
                let sample_end = (start_frame + avail) * ch;
                if sample_end > samples.len() || (ch != 1 && ch != 2) {
                    break;
                }
                let dst_slice = &mut mix[written..written + avail];
                // Path 2 leaves `voice_buf` free, and a run is at most one block of it.
                let src_slice: &[f32] = match samples {
                    Pcm::F32(samples) => &samples[sample_start..sample_end],
                    Pcm::I16 { samples, step } => {
                        let run = &mut voice_buf.as_flattened_mut()[..sample_end - sample_start];
                        for (dst, &s) in run.iter_mut().zip(&samples[sample_start..sample_end]) {
                            *dst = f32::from(s) * step;
                        }
                        run
                    }
                };
                if ch == 1 {
                    for (dst, &s) in dst_slice.iter_mut().zip(src_slice.iter()) {
                        let v = s * input_gain;
                        let v = if v.is_finite() { v } else { 0.0 };
                        dst[0] += v * g0;
                        dst[1] += v * g1;
                    }
                } else if !spatial {
                    for (dst, src) in dst_slice.iter_mut().zip(src_slice.as_chunks::<2>().0) {
                        let l = src[0] * input_gain;
                        let r = src[1] * input_gain;
                        let l = if l.is_finite() { l } else { 0.0 };
                        let r = if r.is_finite() { r } else { 0.0 };
                        dst[0] += l * g0;
                        dst[1] += r * g1;
                    }
                } else {
                    for (dst, src) in dst_slice.iter_mut().zip(src_slice.as_chunks::<2>().0) {
                        let l = src[0] * input_gain;
                        let r = src[1] * input_gain;
                        let l = if l.is_finite() { l } else { 0.0 };
                        let r = if r.is_finite() { r } else { 0.0 };
                        let mono = (l + r) * 0.5;
                        dst[0] += mono * g0;
                        dst[1] += mono * g1;
                    }
                }
                voice.position += avail as f64;
                written += avail;
            }
        }

        // 2b. Hoisted resampled (linear / cubic Hermite) or fallback tail for bypassed DSP.
        // The storage kind is matched once per block, so each kind gets its own loop.
        let intent = &voice.intent;
        let position = &mut voice.position;
        let rest = &mut mix[written..];
        let finished = match samples {
            Pcm::F32(samples) => render_resampled(
                samples,
                |s| s,
                intent,
                params,
                position,
                rest,
                underrun_frames,
            ),
            Pcm::I16 { samples, step } => {
                let step = *step;
                let value = |s| f32::from(s) * step;
                render_resampled(
                    samples,
                    value,
                    intent,
                    params,
                    position,
                    rest,
                    underrun_frames,
                )
            }
        };
        if finished {
            voice.ended = true;
        }
        return;
    }

    // 3. Bypassed-DSP streaming path.
    if dsp_bypassed {
        let g0 = gain[0];
        let g1 = gain[1];
        for dst in mix.iter_mut() {
            if voice.position >= voice.intent.end {
                if voice.intent.looped {
                    voice.position = voice.position.rem_euclid(voice.intent.end);
                } else {
                    voice.ended = true;
                    return;
                }
            }
            let (raw, underrun) =
                sample_streaming_frame(voice, params, underrun_frames, segment_crossings);
            voice.position += params.step;
            if !underrun {
                let l = raw[0] * input_gain;
                let r = raw[1] * input_gain;
                let l = if l.is_finite() { l } else { 0.0 };
                let r = if r.is_finite() { r } else { 0.0 };
                if spatial {
                    let mono = (l + r) * 0.5;
                    dst[0] += mono * g0;
                    dst[1] += mono * g1;
                } else {
                    dst[0] += l * g0;
                    dst[1] += r * g1;
                }
            }
        }
        return;
    }

    // 4. Active DSP and/or Freeverb reverb path: gather voice samples into stack `voice_buf`,
    //    run `dsp.process_block` once in cache, then accumulate into `mix`.
    let mut underrun_mask = [false; MIX_BLOCK_FRAMES];
    let mut any_underrun = false;
    let mut count = 0usize;
    let end = voice.intent.end;
    let looped = voice.intent.looped;

    while count < block_len {
        if voice.position >= end {
            if looped {
                voice.position = voice.position.rem_euclid(end);
            } else {
                let tail = voice.intent.dsp.reverb_tail_frames();
                if tail > 0 {
                    voice.source_finished = true;
                    let drain = tail.min(block_len - count);
                    voice.reverb_tail_remaining = tail - drain;
                    voice_buf[count..count + drain].fill([0.0; 2]);
                    count += drain;
                    if voice.reverb_tail_remaining == 0 {
                        voice.ended = true;
                    }
                } else {
                    voice.ended = true;
                }
                break;
            }
        }
        let (raw, underrun) = if is_contiguous {
            sample_clip_frame(
                &voice.intent.clip.samples,
                voice.intent.clip.channels,
                voice.position,
                looped,
                params,
                underrun_frames,
            )
        } else {
            sample_streaming_frame(voice, params, underrun_frames, segment_crossings)
        };
        voice_buf[count] = [raw[0] * input_gain, raw[1] * input_gain];
        if underrun {
            underrun_mask[count] = true;
            any_underrun = true;
        }
        voice.position += params.step;
        count += 1;
    }

    if count == 0 {
        return;
    }
    voice
        .dsp
        .process_block(&voice.intent.dsp, &mut voice_buf[..count]);
    accumulate_voice_block(
        &mut mix[..count],
        &voice_buf[..count],
        gain,
        spatial,
        any_underrun.then_some(&underrun_mask[..count]),
    );
}

/// Render a single stereo sample from `voice` using hoisted `params`, accumulating
/// into `mixed` and advancing `voice.position` identically to `Mixer::next_frame`.
#[inline(always)]
fn render_voice_sample(
    voice: &mut Voice,
    params: VoiceChunkParams,
    mixed: &mut [f32; 2],
    underrun_frames: &mut u64,
    segment_crossings: &mut u64,
) {
    let intent = &voice.intent;
    if voice.source_finished {
        if voice.reverb_tail_remaining == 0 {
            voice.ended = true;
            return;
        }
        voice.reverb_tail_remaining -= 1;
        let mut stereo = voice.dsp.process(&intent.dsp, [0.; 2]);
        if intent.spatial {
            let mono = (stereo[0] + stereo[1]) * 0.5;
            stereo.fill(mono);
        }
        mixed[0] += stereo[0] * intent.gain[0];
        mixed[1] += stereo[1] * intent.gain[1];
        if voice.reverb_tail_remaining == 0 {
            voice.ended = true;
        }
        return;
    }
    if voice.position >= intent.end {
        if intent.looped {
            voice.position = voice.position.rem_euclid(intent.end);
        } else {
            let tail = intent.dsp.reverb_tail_frames();
            if tail > 0 {
                voice.source_finished = true;
                voice.reverb_tail_remaining = tail - 1;
                let mut stereo = voice.dsp.process(&intent.dsp, [0.; 2]);
                if intent.spatial {
                    let mono = (stereo[0] + stereo[1]) * 0.5;
                    stereo.fill(mono);
                }
                mixed[0] += stereo[0] * intent.gain[0];
                mixed[1] += stereo[1] * intent.gain[1];
                if voice.reverb_tail_remaining == 0 {
                    voice.ended = true;
                }
            } else {
                voice.ended = true;
            }
            return;
        }
    }
    let end_frames = params.end_frames;
    let first = (voice.position.floor() as usize).min(end_frames - 1);
    let next = if first + 1 < end_frames {
        first + 1
    } else if intent.looped {
        0
    } else {
        first
    };
    let fraction = (voice.position - first as f64) as f32;
    let use_hermite = fraction != 0. && params.hermite_eligible;
    let mut underrun = false;
    let mut stereo = if intent.clip.stream.is_none() {
        let ch = intent.clip.channels;
        let samples = &intent.clip.samples;
        let i0 = first * ch;
        let i1 = next * ch;
        if fraction == 0. {
            // Zero-overhead direct read path for unity-rate integer phase.
            if ch == 1 {
                match samples.get(i0) {
                    Some(s) => [s, s],
                    None => {
                        underrun = true;
                        *underrun_frames = underrun_frames.saturating_add(1);
                        [0.; 2]
                    }
                }
            } else {
                match (samples.get(i0), samples.get(i0 + 1)) {
                    (Some(l), Some(r)) => [l, r],
                    _ => {
                        underrun = true;
                        *underrun_frames = underrun_frames.saturating_add(1);
                        [0.; 2]
                    }
                }
            }
        } else if use_hermite {
            let prev = if first > 0 {
                first - 1
            } else if intent.looped {
                end_frames - 1
            } else {
                0
            };
            let next2 = if next + 1 < end_frames {
                next + 1
            } else if intent.looped {
                0
            } else {
                next
            };
            let im1 = prev * ch;
            let i2 = next2 * ch;
            if ch == 1 {
                match (
                    samples.get(im1),
                    samples.get(i0),
                    samples.get(i1),
                    samples.get(i2),
                ) {
                    (Some(ym1), Some(y0), Some(y1), Some(y2)) => {
                        let s = cubic_hermite(ym1, y0, y1, y2, fraction);
                        [s, s]
                    }
                    _ => {
                        underrun = true;
                        *underrun_frames = underrun_frames.saturating_add(1);
                        [0.; 2]
                    }
                }
            } else {
                match (
                    samples.get(im1),
                    samples.get(i0),
                    samples.get(i1),
                    samples.get(i2),
                    samples.get(im1 + 1),
                    samples.get(i0 + 1),
                    samples.get(i1 + 1),
                    samples.get(i2 + 1),
                ) {
                    (
                        Some(l_m1),
                        Some(l0),
                        Some(l1),
                        Some(l2),
                        Some(r_m1),
                        Some(r0),
                        Some(r1),
                        Some(r2),
                    ) => [
                        cubic_hermite(l_m1, l0, l1, l2, fraction),
                        cubic_hermite(r_m1, r0, r1, r2, fraction),
                    ],
                    _ => {
                        underrun = true;
                        *underrun_frames = underrun_frames.saturating_add(1);
                        [0.; 2]
                    }
                }
            }
        } else if ch == 1 {
            match (samples.get(i0), samples.get(i1)) {
                (Some(a), Some(b)) => {
                    let s = a + (b - a) * fraction;
                    [s, s]
                }
                _ => {
                    underrun = true;
                    *underrun_frames = underrun_frames.saturating_add(1);
                    [0.; 2]
                }
            }
        } else {
            match (
                samples.get(i0),
                samples.get(i1),
                samples.get(i0 + 1),
                samples.get(i1 + 1),
            ) {
                (Some(a0), Some(b0), Some(a1), Some(b1)) => {
                    [a0 + (b0 - a0) * fraction, a1 + (b1 - a1) * fraction]
                }
                _ => {
                    underrun = true;
                    *underrun_frames = underrun_frames.saturating_add(1);
                    [0.; 2]
                }
            }
        }
    } else {
        let segment = intent
            .segments
            .partition_point(|segment| segment.start <= first);
        if let Some(segment) = segment
            .checked_sub(1)
            .and_then(|index| intent.segments.get(index))
            && first < segment.start + segment.clip.frames
        {
            if voice
                .last_segment
                .is_some_and(|previous| previous != segment.start)
            {
                *segment_crossings = segment_crossings.saturating_add(1);
            }
            voice.last_segment = Some(segment.start);
        }
        let sample = |channel: usize| {
            let channel = channel.min(intent.clip.channels - 1);
            let a = intent.sample(first, channel)?;
            if fraction == 0. {
                return Some(a);
            }
            let b = intent.sample(next, channel)?;
            if use_hermite {
                let prev = if first > 0 {
                    first - 1
                } else if intent.looped {
                    end_frames - 1
                } else {
                    0
                };
                let next2 = if next + 1 < end_frames {
                    next + 1
                } else if intent.looped {
                    0
                } else {
                    next
                };
                if let (Some(ym1), Some(y2)) =
                    (intent.sample(prev, channel), intent.sample(next2, channel))
                {
                    return Some(cubic_hermite(ym1, a, b, y2, fraction));
                }
            }
            Some(a + (b - a) * fraction)
        };
        match (sample(0), sample(1)) {
            (Some(left), Some(right)) => [left, right],
            _ => {
                underrun = true;
                *underrun_frames = underrun_frames.saturating_add(1);
                [0.; 2]
            }
        }
    };
    stereo = voice
        .dsp
        .process(&intent.dsp, stereo.map(|v| v * intent.input_gain));
    if intent.spatial {
        let mono = (stereo[0] + stereo[1]) * 0.5;
        stereo.fill(mono);
    }
    // Missing PCM is explicit silence, even while zero-input DSP
    // advances its device histories for continuity after recovery.
    if !underrun {
        mixed[0] += stereo[0] * intent.gain[0];
        mixed[1] += stereo[1] * intent.gain[1];
    }
    voice.position += params.step;
}

impl Mixer {
    pub fn positions(&self) -> impl Iterator<Item = (&VoiceIntent, f64)> {
        self.voices
            .iter()
            .map(|voice| (&voice.intent, voice.position))
    }

    pub fn stream_stats(&self) -> (usize, usize, usize) {
        let voices = self
            .voices
            .iter()
            .filter(|voice| voice.intent.clip.stream.is_some())
            .count();
        if voices == 0 {
            return (0, 0, 0);
        }
        let mut clips = BTreeMap::new();
        for voice in &self.voices {
            for segment in &voice.intent.segments {
                clips.insert(
                    Arc::as_ptr(&segment.clip) as usize,
                    segment.clip.samples.bytes(),
                );
            }
        }
        (voices, clips.len(), clips.values().sum())
    }

    pub fn clear(&mut self) -> RetiredAudio {
        RetiredAudio {
            _voices: std::mem::take(&mut self.voices),
            _intents: Vec::new(),
            _procedural_voices: std::mem::take(&mut self.procedural_voices),
            _procedural_intents: Vec::new(),
            _reverbs: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn voice_reverb_ptrs(&self, key: &str) -> Option<[usize; 24]> {
        self.voices
            .iter()
            .find(|v| v.intent.key == key)
            .and_then(|v| v.dsp.reverb_delay_line_ptrs())
    }

    pub fn is_empty(&self) -> bool {
        self.voices.is_empty() && self.procedural_voices.is_empty()
    }

    pub fn len(&self) -> usize {
        self.voices.len() + self.procedural_voices.len()
    }

    pub fn apply(&mut self, mut frame: PreparedAudio) -> RetiredAudio {
        if frame
            .voices
            .iter()
            .any(|intent| intent.music_group.is_some() && !intent.window_ready)
        {
            self.pending_groups_scratch.clear();
            for intent in &frame.voices {
                let Some(group) = intent.music_group.as_ref() else {
                    continue;
                };
                if self.pending_groups_scratch.iter().any(|g| g == group) {
                    continue;
                }
                let has_new_member = frame.voices.iter().any(|candidate| {
                    candidate.music_group.as_ref() == Some(group)
                        && !self.voices.iter().any(|v| v.intent.key == candidate.key)
                });
                let has_unready_member = frame.voices.iter().any(|candidate| {
                    candidate.music_group.as_ref() == Some(group) && !candidate.window_ready
                });
                if has_new_member && has_unready_member {
                    self.pending_groups_scratch.push(group.clone());
                }
            }
            if !self.pending_groups_scratch.is_empty() {
                // Withheld voices remain in the pre-publication projection used by the
                // resource owner. Admission retries at the latest logical source phase.
                let pending = &self.pending_groups_scratch;
                frame.voices.retain(|intent| {
                    self.voices.iter().any(|v| v.intent.key == intent.key)
                        || intent
                            .music_group
                            .as_ref()
                            .is_none_or(|group| !pending.iter().any(|p| p == group))
                });
            }
        }
        let mut retired_voices = Vec::new();
        let mut retired_intents = Vec::new();
        let mut retired_reverbs = Vec::new();
        let mut i = 0;
        while i < self.voices.len() {
            if frame
                .voices
                .iter()
                .any(|intent| intent.key == self.voices[i].intent.key)
            {
                i += 1;
            } else {
                retired_voices.push(self.voices.swap_remove(i));
            }
        }
        for intent in frame.voices {
            if let Some(voice) = self.voices.iter_mut().find(|v| v.intent.key == intent.key) {
                // A device may run ahead during rendering stalls. Normal tick
                // projections retain its continuous phase. A resume or large
                // drift seeks to the current logical source position. Save
                // restore explicitly clears the graph before applying a frame.
                let delta = (voice.position - intent.position).abs();
                let distance = if intent.looped {
                    delta.min((intent.end - delta).abs())
                } else {
                    delta
                };
                let seek_or_resume = (voice.intent.paused && !intent.paused)
                    || (!voice.ended
                        && !voice.source_finished
                        && distance > f64::from(intent.clip.sample_rate) * 0.1);
                let pause_changed = voice.intent.paused != intent.paused;
                let dsp_changed = voice.intent.dsp != intent.dsp;
                if seek_or_resume {
                    if let Some(old_rev) = voice.dsp.reconfigure(&intent.dsp, true) {
                        retired_reverbs.push(RetiredReverb { _reverb: old_rev });
                    }
                    voice.position = intent.position;
                    voice.ended = false;
                    voice.source_finished = false;
                    voice.reverb_tail_remaining = 0;
                } else if pause_changed || dsp_changed {
                    if let Some(old_rev) = voice.dsp.reconfigure(&intent.dsp, pause_changed) {
                        retired_reverbs.push(RetiredReverb { _reverb: old_rev });
                    }
                    if voice.source_finished {
                        voice.reverb_tail_remaining = 0;
                        voice.ended = true;
                    }
                }
                retired_intents.push(std::mem::replace(&mut voice.intent, intent));
            } else {
                let dsp = super::dsp::State::new(&intent.dsp);
                self.voices.push(Voice {
                    dsp,
                    position: intent.position,
                    ended: false,
                    source_finished: false,
                    reverb_tail_remaining: 0,
                    last_segment: None,
                    intent,
                });
            }
        }
        let mut retired_procedural_voices = Vec::new();
        let mut retired_procedural_intents = Vec::new();
        let mut pi = 0;
        while pi < self.procedural_voices.len() {
            if frame
                .procedural_voices
                .iter()
                .any(|intent| intent.key == self.procedural_voices[pi].intent.key)
            {
                pi += 1;
            } else {
                retired_procedural_voices.push(self.procedural_voices.swap_remove(pi));
            }
        }
        let default_rate = frame.output_rate.clamp(8_000, 192_000);
        for intent in frame.procedural_voices {
            if let Some(voice) = self
                .procedural_voices
                .iter_mut()
                .find(|v| v.intent.key == intent.key)
            {
                let pause_changed = voice.intent.paused != intent.paused;
                let dsp_changed = voice.intent.dsp != intent.dsp;
                if pause_changed || dsp_changed {
                    if let Some(old_rev) = voice.dsp.reconfigure(&intent.dsp, pause_changed) {
                        retired_reverbs.push(RetiredReverb { _reverb: old_rev });
                    }
                    if voice.source_finished {
                        voice.reverb_tail_remaining = 0;
                        voice.ended = true;
                    }
                }
                retired_procedural_intents.push(std::mem::replace(&mut voice.intent, intent));
            } else {
                self.procedural_voices
                    .push(super::procedural_sfx::ProceduralVoice::new(
                        intent,
                        default_rate,
                    ));
            }
        }
        RetiredAudio {
            _voices: retired_voices,
            _intents: retired_intents,
            _procedural_voices: retired_procedural_voices,
            _procedural_intents: retired_procedural_intents,
            _reverbs: retired_reverbs,
        }
    }

    /// Render an entire audio callback buffer directly into `data`, returning the
    /// number of non-zero output samples. Fast-exits with a single fill when silent.
    ///
    /// Processes buffers in stack-allocated 128-frame voice-outer sub-blocks so
    /// per-voice invariants, contiguous unity-rate slices, and block DSP/Freeverb
    /// run tightly in cache with zero heap allocation and bit-exact parity with
    /// frame-by-frame [`Self::next_frame`].
    pub fn render_chunk<T>(&mut self, data: &mut [T], channels: usize, output_rate: u32) -> u64
    where
        T: OutputSample,
    {
        let clips_silent = self
            .voices
            .iter()
            .all(|voice| voice.intent.paused || voice.ended);
        let procedural_silent = self
            .procedural_voices
            .iter()
            .all(|voice| voice.intent.paused || voice.ended);
        if clips_silent && procedural_silent {
            data.fill(T::from_f32(0.));
            return 0;
        }
        let mut nonzero = 0u64;
        let inv_output_rate = 1.0 / f64::from(output_rate);
        let mut mix_buf = [[0.0f32; 2]; MIX_BLOCK_FRAMES];
        let mut voice_buf = [[0.0f32; 2]; MIX_BLOCK_FRAMES];

        if channels == 2 {
            let frames = data.as_chunks_mut::<2>().0;
            for block in frames.chunks_mut(MIX_BLOCK_FRAMES) {
                let block_len = block.len();
                mix_buf[..block_len].fill([0.0; 2]);
                for voice in &mut self.voices {
                    if voice.intent.paused || voice.ended {
                        continue;
                    }
                    if !voice.intent.end.is_finite() || voice.intent.end <= 0. {
                        voice.ended = true;
                        continue;
                    }
                    let params = VoiceChunkParams::new(&voice.intent, inv_output_rate);
                    render_voice_block(
                        voice,
                        params,
                        &mut mix_buf[..block_len],
                        &mut voice_buf,
                        &mut self.underrun_frames,
                        &mut self.segment_crossings,
                    );
                }
                for voice in &mut self.procedural_voices {
                    if voice.intent.paused || voice.ended {
                        continue;
                    }
                    voice.render_block(output_rate, &mut mix_buf[..block_len], &mut voice_buf);
                }
                for (output, mixed) in block.iter_mut().zip(&mix_buf[..block_len]) {
                    let left = mixed[0].clamp(-1., 1.);
                    let right = mixed[1].clamp(-1., 1.);
                    nonzero += u64::from(left != 0.) + u64::from(right != 0.);
                    output[0] = T::from_f32(left);
                    output[1] = T::from_f32(right);
                }
            }
        } else if channels == 1 {
            for block in data.chunks_mut(MIX_BLOCK_FRAMES) {
                let block_len = block.len();
                mix_buf[..block_len].fill([0.0; 2]);
                for voice in &mut self.voices {
                    if voice.intent.paused || voice.ended {
                        continue;
                    }
                    if !voice.intent.end.is_finite() || voice.intent.end <= 0. {
                        voice.ended = true;
                        continue;
                    }
                    let params = VoiceChunkParams::new(&voice.intent, inv_output_rate);
                    render_voice_block(
                        voice,
                        params,
                        &mut mix_buf[..block_len],
                        &mut voice_buf,
                        &mut self.underrun_frames,
                        &mut self.segment_crossings,
                    );
                }
                for voice in &mut self.procedural_voices {
                    if voice.intent.paused || voice.ended {
                        continue;
                    }
                    voice.render_block(output_rate, &mut mix_buf[..block_len], &mut voice_buf);
                }
                for (output, mixed) in block.iter_mut().zip(&mix_buf[..block_len]) {
                    let left = mixed[0].clamp(-1., 1.);
                    let right = mixed[1].clamp(-1., 1.);
                    let value = (left + right) * 0.5;
                    nonzero += u64::from(value != 0.);
                    *output = T::from_f32(value);
                }
            }
        } else {
            for output in data.chunks_mut(channels) {
                let stereo = self.next_frame(output_rate);
                for (channel, sample) in output.iter_mut().enumerate() {
                    let value = stereo[channel];
                    nonzero += u64::from(value != 0.);
                    *sample = T::from_f32(value);
                }
            }
        }
        nonzero
    }

    /// No allocation, decoding, file access or simulation writes in the device
    /// callback. Completed voices remain latched until their logical ID retires.
    pub fn next_frame(&mut self, output_rate: u32) -> [f32; 2] {
        let mut mixed = [0.; 2];
        let inv_output_rate = 1.0 / f64::from(output_rate);
        for voice in &mut self.voices {
            if voice.intent.paused || voice.ended {
                continue;
            }
            if !voice.intent.end.is_finite() || voice.intent.end <= 0. {
                voice.ended = true;
                continue;
            }
            let params = VoiceChunkParams::new(&voice.intent, inv_output_rate);
            render_voice_sample(
                voice,
                params,
                &mut mixed,
                &mut self.underrun_frames,
                &mut self.segment_crossings,
            );
        }
        for voice in &mut self.procedural_voices {
            if voice.intent.paused || voice.ended {
                continue;
            }
            voice.render_sample(output_rate, &mut mixed);
        }
        [mixed[0].clamp(-1., 1.), mixed[1].clamp(-1., 1.)]
    }
}

pub trait OutputSample: Copy {
    fn from_f32(sample: f32) -> Self;
}

#[cfg(feature = "output")]
impl<T: cpal::SizedSample + cpal::FromSample<f32>> OutputSample for T {
    #[inline]
    fn from_f32(sample: f32) -> Self {
        T::from_sample(sample)
    }
}

#[cfg(not(feature = "output"))]
impl OutputSample for f32 {
    #[inline]
    fn from_f32(sample: f32) -> Self {
        sample
    }
}
