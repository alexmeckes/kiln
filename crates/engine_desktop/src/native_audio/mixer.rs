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

pub(super) struct Clip {
    pub samples: Vec<f32>,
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
            return self
                .clip
                .samples
                .get(frame * self.clip.channels + channel)
                .copied();
        }
        let index = self
            .segments
            .partition_point(|segment| segment.start <= frame);
        let segment = self.segments.get(index.checked_sub(1)?)?;
        segment
            .clip
            .samples
            .get((frame - segment.start) * self.clip.channels + channel)
            .copied()
    }
}

/// A validated device projection. Creating one never changes current playback.
pub struct PreparedAudio {
    pub(super) voices: Vec<VoiceIntent>,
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
    pub underrun_frames: u64,
    pub segment_crossings: u64,
}

/// Retired voices/intents returned by `Mixer::apply` so the caller drops them
/// (and frees their `String`/`Vec`/`Arc`s) after releasing the real-time mutex.
pub(super) struct RetiredAudio {
    _voices: Vec<Voice>,
    _intents: Vec<VoiceIntent>,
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
                    Some(&s) => [s, s],
                    None => {
                        underrun = true;
                        *underrun_frames = underrun_frames.saturating_add(1);
                        [0.; 2]
                    }
                }
            } else {
                match (samples.get(i0), samples.get(i0 + 1)) {
                    (Some(&l), Some(&r)) => [l, r],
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
                    (Some(&ym1), Some(&y0), Some(&y1), Some(&y2)) => {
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
                        Some(&l_m1),
                        Some(&l0),
                        Some(&l1),
                        Some(&l2),
                        Some(&r_m1),
                        Some(&r0),
                        Some(&r1),
                        Some(&r2),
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
                (Some(&a), Some(&b)) => {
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
                (Some(&a0), Some(&b0), Some(&a1), Some(&b1)) => {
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
                    segment.clip.samples.len() * std::mem::size_of::<f32>(),
                );
            }
        }
        (voices, clips.len(), clips.values().sum())
    }

    pub fn clear(&mut self) -> RetiredAudio {
        RetiredAudio {
            _voices: std::mem::take(&mut self.voices),
            _intents: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.voices.is_empty()
    }

    pub fn len(&self) -> usize {
        self.voices.len()
    }

    pub fn apply(&mut self, mut frame: PreparedAudio) -> RetiredAudio {
        if frame
            .voices
            .iter()
            .any(|intent| intent.music_group.is_some() && !intent.window_ready)
        {
            let pending_groups: std::collections::BTreeSet<_> = frame
                .voices
                .iter()
                .filter_map(|intent| intent.music_group.as_ref())
                .filter(|group| {
                    frame.voices.iter().any(|intent| {
                        intent.music_group.as_ref() == Some(*group)
                            && !self.voices.iter().any(|v| v.intent.key == intent.key)
                    }) && frame.voices.iter().any(|intent| {
                        intent.music_group.as_ref() == Some(*group) && !intent.window_ready
                    })
                })
                .cloned()
                .collect();
            if !pending_groups.is_empty() {
                // Withheld voices remain in the pre-publication projection used by the
                // resource owner. Admission retries at the latest logical source phase.
                frame.voices.retain(|intent| {
                    self.voices.iter().any(|v| v.intent.key == intent.key)
                        || intent
                            .music_group
                            .as_ref()
                            .is_none_or(|group| !pending_groups.contains(group))
                });
            }
        }
        let mut retired_voices = Vec::new();
        let mut retired_intents = Vec::new();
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
                let reset_dsp =
                    voice.intent.paused != intent.paused || voice.intent.dsp != intent.dsp;
                if reset_dsp {
                    voice.dsp = super::dsp::State::new(&intent.dsp);
                    if voice.source_finished {
                        voice.reverb_tail_remaining = 0;
                        voice.ended = true;
                    }
                }
                if (voice.intent.paused && !intent.paused)
                    || (!voice.ended
                        && !voice.source_finished
                        && distance > f64::from(intent.clip.sample_rate) * 0.1)
                {
                    voice.dsp = super::dsp::State::new(&intent.dsp);
                    voice.position = intent.position;
                    voice.ended = false;
                    voice.source_finished = false;
                    voice.reverb_tail_remaining = 0;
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
        RetiredAudio {
            _voices: retired_voices,
            _intents: retired_intents,
        }
    }

    /// Render an entire audio callback buffer directly into `data`, returning the
    /// number of non-zero output samples. Fast-exits with a single fill when silent.
    ///
    /// Processes stereo buffers in stack-allocated 64-frame blocks so per-voice
    /// invariants (`eff_rate`, `end_frames`, `step`, `hermite_eligible`) are hoisted
    /// out of the inner sample loop with zero heap allocation and bit-exact parity
    /// with frame-by-frame [`Self::next_frame`].
    pub fn render_chunk<T>(&mut self, data: &mut [T], channels: usize, output_rate: u32) -> u64
    where
        T: cpal::SizedSample + cpal::FromSample<f32>,
    {
        if self.voices.is_empty()
            || self
                .voices
                .iter()
                .all(|voice| voice.intent.paused || voice.ended)
        {
            data.fill(T::from_sample(0.));
            return 0;
        }
        let mut nonzero = 0u64;
        if channels == 2 {
            const BLOCK_FRAMES: usize = 64;
            let inv_output_rate = 1.0 / f64::from(output_rate);
            let mut mix_buf = [[0.0f32; 2]; BLOCK_FRAMES];
            let frames = data.as_chunks_mut::<2>().0;
            for block in frames.chunks_mut(BLOCK_FRAMES) {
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
                    for mixed in &mut mix_buf[..block_len] {
                        if voice.ended {
                            break;
                        }
                        render_voice_sample(
                            voice,
                            params,
                            mixed,
                            &mut self.underrun_frames,
                            &mut self.segment_crossings,
                        );
                    }
                }
                for (output, mixed) in block.iter_mut().zip(&mix_buf[..block_len]) {
                    let left = mixed[0].clamp(-1., 1.);
                    let right = mixed[1].clamp(-1., 1.);
                    nonzero += u64::from(left != 0.) + u64::from(right != 0.);
                    output[0] = T::from_sample(left);
                    output[1] = T::from_sample(right);
                }
            }
        } else {
            for output in data.chunks_mut(channels) {
                let stereo = self.next_frame(output_rate);
                for (channel, sample) in output.iter_mut().enumerate() {
                    let value = if channels == 1 {
                        (stereo[0] + stereo[1]) * 0.5
                    } else {
                        stereo[channel]
                    };
                    nonzero += u64::from(value != 0.);
                    *sample = T::from_sample(value);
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
        [mixed[0].clamp(-1., 1.), mixed[1].clamp(-1., 1.)]
    }
}
