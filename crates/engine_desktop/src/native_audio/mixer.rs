use std::{collections::BTreeMap, sync::Arc};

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
    last_segment: Option<usize>,
}

#[derive(Default)]
pub(super) struct Mixer {
    voices: BTreeMap<String, Voice>,
    pub underrun_frames: u64,
    pub segment_crossings: u64,
}

impl Mixer {
    pub fn positions(&self) -> impl Iterator<Item = (&VoiceIntent, f64)> {
        self.voices
            .values()
            .map(|voice| (&voice.intent, voice.position))
    }

    pub fn stream_stats(&self) -> (usize, usize, usize) {
        let mut clips = BTreeMap::new();
        let voices = self
            .voices
            .values()
            .filter(|voice| voice.intent.clip.stream.is_some())
            .count();
        for voice in self.voices.values() {
            for segment in &voice.intent.segments {
                clips.insert(
                    Arc::as_ptr(&segment.clip) as usize,
                    segment.clip.samples.len() * std::mem::size_of::<f32>(),
                );
            }
        }
        (voices, clips.len(), clips.values().sum())
    }

    pub fn clear(&mut self) {
        self.voices.clear();
    }

    pub fn len(&self) -> usize {
        self.voices.len()
    }

    pub fn apply(&mut self, mut frame: PreparedAudio) {
        let pending_groups: std::collections::BTreeSet<_> = frame
            .voices
            .iter()
            .filter_map(|intent| intent.music_group.as_ref())
            .filter(|group| {
                frame.voices.iter().any(|intent| {
                    intent.music_group.as_ref() == Some(*group)
                        && !self.voices.contains_key(&intent.key)
                }) && frame.voices.iter().any(|intent| {
                    intent.music_group.as_ref() == Some(*group) && !intent.window_ready
                })
            })
            .cloned()
            .collect();
        // Withheld voices remain in the pre-publication projection used by the
        // resource owner. Admission retries at the latest logical source phase.
        frame.voices.retain(|intent| {
            self.voices.contains_key(&intent.key)
                || intent
                    .music_group
                    .as_ref()
                    .is_none_or(|group| !pending_groups.contains(group))
        });
        self.voices
            .retain(|key, _| frame.voices.iter().any(|intent| intent.key == *key));
        for intent in frame.voices {
            if let Some(voice) = self.voices.get_mut(&intent.key) {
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
                    voice.dsp = super::dsp::State::default();
                }
                if (voice.intent.paused && !intent.paused)
                    || (!voice.ended && distance > f64::from(intent.clip.sample_rate) * 0.1)
                {
                    voice.dsp = super::dsp::State::default();
                    voice.position = intent.position;
                    voice.ended = false;
                }
                voice.intent = intent;
            } else {
                self.voices.insert(
                    intent.key.clone(),
                    Voice {
                        dsp: super::dsp::State::default(),
                        position: intent.position,
                        ended: false,
                        last_segment: None,
                        intent,
                    },
                );
            }
        }
    }

    /// No allocation, decoding, file access or simulation writes in the device
    /// callback. Completed voices remain latched until their logical ID retires.
    pub fn next_frame(&mut self, output_rate: u32) -> [f32; 2] {
        let mut mixed = [0.; 2];
        for voice in self.voices.values_mut() {
            let intent = &voice.intent;
            if intent.paused || voice.ended {
                continue;
            }
            if voice.position >= intent.end {
                if intent.looped {
                    voice.position %= intent.end;
                } else {
                    voice.ended = true;
                    continue;
                }
            }
            let first = voice.position.floor() as usize;
            if intent.clip.stream.is_some() {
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
                        self.segment_crossings = self.segment_crossings.saturating_add(1);
                    }
                    voice.last_segment = Some(segment.start);
                }
            }
            let next = if first + 1 < intent.end.ceil() as usize {
                first + 1
            } else if intent.looped {
                0
            } else {
                first
            };
            let fraction = (voice.position - first as f64) as f32;
            let sample = |channel: usize| {
                let channel = channel.min(intent.clip.channels - 1);
                let a = intent.sample(first, channel)?;
                let b = intent.sample(next, channel)?;
                Some(a + (b - a) * fraction)
            };
            let mut underrun = false;
            let mut stereo = match (sample(0), sample(1)) {
                (Some(left), Some(right)) => [left, right],
                _ => {
                    underrun = true;
                    self.underrun_frames = self.underrun_frames.saturating_add(1);
                    [0.; 2]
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
                for channel in 0..2 {
                    mixed[channel] += stereo[channel] * intent.gain[channel];
                }
            }
            voice.position +=
                intent.rate * f64::from(intent.clip.sample_rate) / f64::from(output_rate);
        }
        mixed.map(|value| value.clamp(-1., 1.))
    }
}
