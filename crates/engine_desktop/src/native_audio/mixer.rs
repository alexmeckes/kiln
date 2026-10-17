use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Clip {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: usize,
    pub frames: usize,
    pub reserved_bytes: usize,
}

pub(super) struct VoiceIntent {
    pub key: String,
    pub clip: Arc<Clip>,
    pub position: f64,
    pub end: f64,
    pub rate: f64,
    pub looped: bool,
    pub paused: bool,
    pub gain: [f32; 2],
    pub spatial: bool,
}

/// A validated device projection. Creating one never changes current playback.
pub struct PreparedAudio {
    pub(super) voices: Vec<VoiceIntent>,
}

struct Voice {
    intent: VoiceIntent,
    position: f64,
    ended: bool,
}

#[derive(Default)]
pub(super) struct Mixer {
    voices: BTreeMap<String, Voice>,
}

impl Mixer {
    pub fn clear(&mut self) {
        self.voices.clear();
    }

    pub fn len(&self) -> usize {
        self.voices.len()
    }

    pub fn apply(&mut self, frame: PreparedAudio) {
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
                if (voice.intent.paused && !intent.paused)
                    || (!voice.ended && distance > f64::from(intent.clip.sample_rate) * 0.1)
                {
                    voice.position = intent.position;
                    voice.ended = false;
                }
                voice.intent = intent;
            } else {
                self.voices.insert(
                    intent.key.clone(),
                    Voice {
                        position: intent.position,
                        ended: false,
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
                let a = intent.clip.samples[first * intent.clip.channels + channel];
                let b = intent.clip.samples[next * intent.clip.channels + channel];
                a + (b - a) * fraction
            };
            let mut stereo = [sample(0), sample(1)];
            if intent.spatial {
                let mono = (stereo[0] + stereo[1]) * 0.5;
                stereo.fill(mono);
            }
            for channel in 0..2 {
                mixed[channel] += stereo[channel] * intent.gain[channel];
            }
            voice.position +=
                intent.rate * f64::from(intent.clip.sample_rate) / f64::from(output_rate);
        }
        mixed.map(|value| value.clamp(-1., 1.))
    }
}
