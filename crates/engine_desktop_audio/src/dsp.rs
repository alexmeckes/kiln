//! Device-only histories. Coefficients are prepared on the host, never in CPAL.
use engine_features::{AudioDsp, AudioRoomFrame};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Biquad([f64; 5]);
impl Biquad {
    fn prepare(hz: f32, rate: u32, high: bool) -> Self {
        // Web Audio's low/high-pass Q is in dB: its default 0 means Q=1.
        let w =
            std::f64::consts::TAU * f64::from(hz).min(f64::from(rate) * 0.499) / f64::from(rate);
        let (s, c) = w.sin_cos();
        let alpha = s * 0.5;
        let a = 1. + alpha;
        let b = if high { (1. + c) * 0.5 } else { (1. - c) * 0.5 };
        Self([
            b / a,
            if high { -2. * b / a } else { 2. * b / a },
            b / a,
            -2. * c / a,
            (1. - alpha) / a,
        ])
    }
    fn sample(self, x: f64, state: &mut [f64; 2]) -> f64 {
        let [b0, b1, b2, a1, a2] = self.0;
        let y = b0 * x + state[0];
        state[0] = b1 * x - a1 * y + state[1];
        state[1] = b2 * x - a2 * y;
        y
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PreparedDsp {
    high: Option<Biquad>,
    low: Option<Biquad>,
    compressor: Option<[f64; 5]>,
    reverb: Option<super::reverb::PreparedReverb>,
}
impl PreparedDsp {
    #[cfg(test)]
    pub fn new(dsp: &AudioDsp, rate: u32) -> Self {
        Self::new_with_room(dsp, None, rate)
    }

    pub fn new_with_room(dsp: &AudioDsp, room: Option<&AudioRoomFrame>, rate: u32) -> Self {
        let coefficient = |seconds: f32| {
            if seconds == 0. {
                0.
            } else {
                (-1. / (f64::from(seconds) * f64::from(rate))).exp()
            }
        };
        Self {
            high: dsp.high_pass_hz.map(|hz| Biquad::prepare(hz, rate, true)),
            low: dsp.low_pass_hz.map(|hz| Biquad::prepare(hz, rate, false)),
            compressor: dsp.compressor.as_ref().map(|c| {
                [
                    f64::from(c.threshold_db),
                    f64::from(c.knee_db),
                    1. / f64::from(c.ratio) - 1.,
                    coefficient(c.attack),
                    coefficient(c.release),
                ]
            }),
            reverb: dsp
                .reverb
                .as_ref()
                .map(|r| super::reverb::PreparedReverb::from_authored(r, room, rate)),
        }
    }

    pub fn reverb_tail_frames(&self) -> usize {
        self.reverb
            .as_ref()
            .map_or(0, super::reverb::PreparedReverb::tail_frames)
    }

    /// True when no biquad, compressor, or active reverb stage is configured.
    #[inline(always)]
    pub fn is_bypassed(&self) -> bool {
        self.high.is_none()
            && self.low.is_none()
            && self.compressor.is_none()
            && self.reverb.as_ref().is_none_or(|r| r.wet <= 0.0)
    }
}
#[derive(Default)]
pub(super) struct State {
    high: [[f64; 2]; 2],
    low: [[f64; 2]; 2],
    reduction_db: f64,
    reverb: Option<Box<super::reverb::StereoReverb>>,
}
impl State {
    pub fn new(config: &PreparedDsp) -> Self {
        Self {
            reverb: config
                .reverb
                .as_ref()
                .map(|r| Box::new(super::reverb::StereoReverb::new(r))),
            ..Self::default()
        }
    }

    /// Reconfigure filter/compressor and reverb state for `config`.
    ///
    /// Resets biquad/compressor histories (matching parameter-change / seek
    /// semantics) while updating an existing `StereoReverb` in-place whenever
    /// delay-line lengths are unchanged, returning any retired `StereoReverb`
    /// so the caller drops it outside the real-time mutex.
    pub fn reconfigure(
        &mut self,
        config: &PreparedDsp,
        clear_reverb_state: bool,
    ) -> Option<Box<super::reverb::StereoReverb>> {
        self.high = [[0.0; 2]; 2];
        self.low = [[0.0; 2]; 2];
        self.reduction_db = 0.0;
        match (&mut self.reverb, config.reverb.as_ref()) {
            (Some(existing), Some(rev_cfg)) => {
                if existing.reconfigure_in_place(rev_cfg, clear_reverb_state) {
                    None
                } else {
                    let replacement = Box::new(super::reverb::StereoReverb::new(rev_cfg));
                    self.reverb.replace(replacement)
                }
            }
            (Some(_), None) => self.reverb.take(),
            (None, Some(rev_cfg)) => {
                self.reverb = Some(Box::new(super::reverb::StereoReverb::new(rev_cfg)));
                None
            }
            (None, None) => None,
        }
    }

    #[cfg(test)]
    pub(super) fn reverb_delay_line_ptrs(&self) -> Option<[usize; 24]> {
        self.reverb
            .as_ref()
            .map(|r| super::reverb::StereoReverb::delay_line_ptrs(r))
    }

    pub fn process(&mut self, config: &PreparedDsp, input: [f32; 2]) -> [f32; 2] {
        let mut signal = input.map(f64::from);
        for (channel, value) in signal.iter_mut().enumerate() {
            if let Some(filter) = config.high {
                *value = filter.sample(*value, &mut self.high[channel]);
            }
            if let Some(filter) = config.low {
                *value = filter.sample(*value, &mut self.low[channel]);
            }
        }
        if let Some([threshold, knee, slope, attack, release]) = config.compressor {
            let peak = signal[0].abs().max(signal[1].abs()).max(1e-20);
            let over = 20. * peak.log10() - threshold;
            let target = if over <= -knee * 0.5 {
                0.
            } else if knee > 0. && over < knee * 0.5 {
                slope * (over + knee * 0.5).powi(2) / (2. * knee)
            } else {
                slope * over
            };
            let coefficient = if target < self.reduction_db {
                attack
            } else {
                release
            };
            self.reduction_db = coefficient * self.reduction_db + (1. - coefficient) * target;
            // Explicit unity makeup; no inferred loudness normalization.
            let gain = 10_f64.powf(self.reduction_db / 20.);
            signal = signal.map(|v| v * gain);
        }
        let mut out = signal.map(|v| if v.is_finite() { v as f32 } else { 0. });
        if let Some(reverb) = self.reverb.as_mut() {
            out = reverb.process(out);
        }
        out
    }

    /// Block-specialized DSP chain with hoisted filter/compressor dispatch and
    /// filter-outer Freeverb reverb, matching [`Self::process`] bit-for-bit.
    pub fn process_block(&mut self, config: &PreparedDsp, frames: &mut [[f32; 2]]) {
        if frames.is_empty() {
            return;
        }
        if config.high.is_some() || config.low.is_some() || config.compressor.is_some() {
            let high = config.high;
            let low = config.low;
            let compressor = config.compressor;
            for frame in frames.iter_mut() {
                let mut s0 = f64::from(frame[0]);
                let mut s1 = f64::from(frame[1]);
                if let Some(filter) = high {
                    s0 = filter.sample(s0, &mut self.high[0]);
                    s1 = filter.sample(s1, &mut self.high[1]);
                }
                if let Some(filter) = low {
                    s0 = filter.sample(s0, &mut self.low[0]);
                    s1 = filter.sample(s1, &mut self.low[1]);
                }
                if let Some([threshold, knee, slope, attack, release]) = compressor {
                    let peak = s0.abs().max(s1.abs()).max(1e-20);
                    let over = 20. * peak.log10() - threshold;
                    let target = if over <= -knee * 0.5 {
                        0.
                    } else if knee > 0. && over < knee * 0.5 {
                        slope * (over + knee * 0.5).powi(2) / (2. * knee)
                    } else {
                        slope * over
                    };
                    let coefficient = if target < self.reduction_db {
                        attack
                    } else {
                        release
                    };
                    self.reduction_db =
                        coefficient * self.reduction_db + (1. - coefficient) * target;
                    let gain = 10_f64.powf(self.reduction_db / 20.);
                    s0 *= gain;
                    s1 *= gain;
                }
                frame[0] = if s0.is_finite() { s0 as f32 } else { 0.0 };
                frame[1] = if s1.is_finite() { s1 as f32 } else { 0.0 };
            }
        } else {
            for frame in frames.iter_mut() {
                if !frame[0].is_finite() {
                    frame[0] = 0.0;
                }
                if !frame[1].is_finite() {
                    frame[1] = 0.0;
                }
            }
        }
        if let Some(reverb) = self.reverb.as_mut() {
            reverb.process_block(frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::AudioCompressor;
    fn rms(config: &PreparedDsp, hz: f64, rate: u32) -> f64 {
        let mut state = State::default();
        let mut sum = 0.;
        for i in 0..rate {
            let x =
                (std::f64::consts::TAU * hz * f64::from(i) / f64::from(rate)).sin() as f32 * 0.25;
            let y = state.process(config, [x, 0.]);
            assert_eq!(y[1], 0., "filter channels must be independent");
            if i > rate / 2 {
                sum += f64::from(y[0]).powi(2);
            }
        }
        (sum / f64::from(rate / 2)).sqrt()
    }
    #[test]
    fn frequency_response_and_nyquist() {
        for rate in [8000, 44100, 48000, 192000] {
            let low = PreparedDsp::new(
                &AudioDsp {
                    low_pass_hz: Some(500.),
                    ..Default::default()
                },
                rate,
            );
            assert!(rms(&low, 100., rate) > 0.16);
            assert!(rms(&low, 3000., rate) < 0.01);
            let high = PreparedDsp::new(
                &AudioDsp {
                    high_pass_hz: Some(1000.),
                    ..Default::default()
                },
                rate,
            );
            assert!(rms(&high, 100., rate) < 0.003);
            let edge = PreparedDsp::new(
                &AudioDsp {
                    low_pass_hz: Some(20000.),
                    high_pass_hz: Some(20000.),
                    ..Default::default()
                },
                rate,
            );
            assert!(rms(&edge, 1000., rate).is_finite());
        }
    }
    #[test]
    fn linked_compression_zero_attack_and_release() {
        let config = PreparedDsp::new(
            &AudioDsp {
                compressor: Some(AudioCompressor {
                    threshold_db: -20.,
                    ratio: 4.,
                    knee_db: 0.,
                    attack: 0.,
                    release: 0.,
                }),
                ..Default::default()
            },
            48000,
        );
        let mut state = State::default();
        let output = state.process(&config, [1., 0.1]);
        assert!((output[0] - 10_f32.powf(-15. / 20.)).abs() < 1e-6);
        assert!((output[1] / output[0] - 0.1).abs() < 1e-6);
        assert_eq!(state.process(&config, [0.01, 0.]), [0.01, 0.]);
    }
    #[test]
    fn knee_and_attack_release_are_bounded() {
        let config = PreparedDsp::new(
            &AudioDsp {
                compressor: Some(AudioCompressor {
                    threshold_db: -20.,
                    ratio: 10.,
                    knee_db: 10.,
                    attack: 0.01,
                    release: 0.02,
                }),
                ..Default::default()
            },
            48000,
        );
        let mut state = State::default();
        let first = state.process(&config, [1.; 2])[0];
        let mut last = first;
        for _ in 0..4800 {
            last = state.process(&config, [1.; 2])[0];
        }
        assert!(first > 0.99 && last < 0.14);
        let released = state.process(&config, [0.01; 2])[0];
        assert!(released < 0.002);
        for _ in 0..9600 {
            last = state.process(&config, [0.01; 2])[0];
        }
        assert!((last - 0.01).abs() < 1e-5);
    }
    #[test]
    fn output_probe() {
        let Some(path) = std::env::var_os("ENGINE_NATIVE_AUDIO_DSP_PROBE") else {
            return;
        };
        let config = PreparedDsp::new(
            &AudioDsp {
                low_pass_hz: Some(500.),
                compressor: Some(AudioCompressor::default()),
                ..Default::default()
            },
            48000,
        );
        let mut mixer = super::super::mixer::Mixer::default();
        let clip = std::sync::Arc::new(super::super::mixer::Clip {
            samples: super::super::mixer::Pcm::F32(
                (0..48000)
                    .flat_map(|i| {
                        let x = (i as f32 * 0.1).sin() * 0.01;
                        [x, x]
                    })
                    .collect(),
            ),
            stream: None,
            sample_rate: 48000,
            channels: 2,
            frames: 48000,
            reserved_bytes: 384000,
        });
        mixer.apply(super::super::PreparedAudio::from_voices(
            (0..64)
                .map(|i| super::super::mixer::VoiceIntent {
                    key: format!("probe:{i}"),
                    music_group: None,
                    window_ready: true,
                    clip: clip.clone(),
                    segments: vec![],
                    position: 0.,
                    end: 48000.,
                    rate: 1.,
                    looped: true,
                    paused: false,
                    gain: [1.; 2],
                    spatial: false,
                    input_gain: 1.,
                    dsp: config.clone(),
                })
                .collect(),
        ));
        let start = std::time::Instant::now();
        let mut checksum = 0_f64;
        for _ in 0..48000 {
            checksum += f64::from(mixer.next_frame(48000)[0]);
        }
        let elapsed = start.elapsed().as_secs_f64();
        let high = PreparedDsp::new(
            &AudioDsp {
                high_pass_hz: Some(1000.),
                ..Default::default()
            },
            48000,
        );
        let compression = PreparedDsp::new(
            &AudioDsp {
                compressor: Some(AudioCompressor {
                    threshold_db: -20.,
                    ratio: 4.,
                    knee_db: 0.,
                    attack: 0.,
                    release: 0.,
                }),
                ..Default::default()
            },
            48000,
        );
        let compressor_soft_output = State::default().process(&compression, [0.01; 2])[0];
        let compressed_peak = State::default().process(&compression, [1., 0.1])[0];
        let report = serde_json::json!({"rate":48000,"voices":64,"frames":48000,"seconds":elapsed,"checksum":checksum,"low_pass_100hz_rms":rms(&config,100.,48000),"low_pass_3000hz_rms":rms(&config,3000.,48000),"high_pass_100hz_rms":rms(&high,100.,48000),"high_pass_3000hz_rms":rms(&high,3000.,48000),"compressor_input_dynamic_ratio":100.,"compressor_output_dynamic_ratio":compressed_peak / compressor_soft_output,"compressor_soft_input":0.01,"compressor_soft_output":compressor_soft_output,"compressor_input_peak":1.,"compressor_output_peak":compressed_peak,"scope":"actual shipped 64-voice Mixer callback path; no speaker/sample parity claim"});
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
}
