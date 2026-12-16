//! Deterministic bounded-CPU stereo Freeverb / Schroeder software reverb.
//!
//! All ring buffers are pre-allocated on the host thread via `StereoReverb::new`
//! so the real-time CPAL audio callback performs zero heap allocations.
use engine_features::{AudioReverb, AudioRoomFrame};

/// Maximum supported pre-delay in seconds (matches `AudioReverb` validation).
pub const MAX_PRE_DELAY_SECONDS: f32 = 0.1;
/// Denormal flush floor to avoid subnormal CPU stalls in recursive filters.
const DENORMAL_FLUSH: f32 = 1e-20;
/// Standard Freeverb input scaling so 8 parallel combs stay near unity RMS.
const FIXED_GAIN: f32 = 0.015;
/// Maximum comb feedback gain to guarantee BIBO stability across all sample rates.
const MAX_COMB_FEEDBACK: f32 = 0.985;
/// Schroeder allpass feedback gain (unconditionally all-pass & stable).
const ALLPASS_FEEDBACK: f32 = 0.5;
/// Classic Freeverb 44.1 kHz comb delay lengths (mutually prime-ish).
const COMB_TUNINGS_44K: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
/// Classic Freeverb 44.1 kHz allpass delay lengths.
const ALLPASS_TUNINGS_44K: [usize; 4] = [556, 441, 341, 225];
/// Stereo spread offset at 44.1 kHz added to the right channel delay lines.
const STEREO_SPREAD_44K: usize = 23;
/// Maximum early reflection taps from `AudioRoomFrame`.
const MAX_ROOM_REFLECTIONS: usize = 6;
/// Maximum early reflection delay in seconds (matches `AudioRoom` reflection bound).
const MAX_REFLECTION_SECONDS: f32 = 1.0;

#[inline(always)]
fn flush_denormal(value: f32) -> f32 {
    if !value.is_finite() || value.abs() < DENORMAL_FLUSH {
        0.0
    } else {
        value
    }
}

/// Host-prepared, value-comparable stereo reverb parameters.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PreparedReverb {
    pub wet: f32,
    pub decay_seconds: f32,
    pub pre_delay_seconds: f32,
    pub damping: f32,
    pub seed: u32,
    pub sample_rate: u32,
    /// Optional first-order early reflections `(delay_samples, gain)` from `AudioRoomFrame`.
    pub reflections: Vec<(usize, f32)>,
}

impl PreparedReverb {
    pub fn from_authored(
        reverb: &AudioReverb,
        room: Option<&AudioRoomFrame>,
        sample_rate: u32,
    ) -> Self {
        let rate = sample_rate.clamp(8_000, 192_000);
        let wet = if reverb.wet.is_finite() {
            reverb.wet.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let decay_seconds = if reverb.decay_seconds.is_finite() {
            reverb.decay_seconds.clamp(0.05, 2.0)
        } else {
            0.8
        };
        let pre_delay_seconds = if reverb.pre_delay_seconds.is_finite() {
            reverb.pre_delay_seconds.clamp(0.0, MAX_PRE_DELAY_SECONDS)
        } else {
            0.0
        };
        let damping = if reverb.damping.is_finite() {
            reverb.damping.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let max_reflection_samples = (MAX_REFLECTION_SECONDS * rate as f32).round() as usize;
        let reflections = room
            .map(|frame| {
                frame
                    .reflections
                    .iter()
                    .take(MAX_ROOM_REFLECTIONS)
                    .filter_map(|r| {
                        if !r.delay_seconds.is_finite() || !r.gain.is_finite() || r.gain <= 0.0 {
                            return None;
                        }
                        let delay = ((r.delay_seconds.clamp(0.0, MAX_REFLECTION_SECONDS)
                            * rate as f32)
                            .round() as usize)
                            .min(max_reflection_samples);
                        Some((delay, r.gain.clamp(0.0, 0.25)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            wet,
            decay_seconds,
            pre_delay_seconds,
            damping,
            seed: reverb.seed,
            sample_rate: rate,
            reflections,
        }
    }

    /// Bounded tail drain duration in output frames when a finite source ends.
    pub fn tail_frames(&self) -> usize {
        if self.wet <= 0.0 {
            return 0;
        }
        let max_reflection = self
            .reflections
            .iter()
            .map(|(delay, _)| *delay)
            .max()
            .unwrap_or(0);
        let reverb_frames = ((self.pre_delay_seconds + self.decay_seconds)
            * self.sample_rate as f32)
            .ceil() as usize;
        reverb_frames
            .max(max_reflection)
            .min(self.sample_rate as usize * 3)
    }
}

struct CombFilter {
    buffer: Vec<f32>,
    index: usize,
    filter_store: f32,
    feedback: f32,
    damp1: f32,
    damp2: f32,
}

impl CombFilter {
    fn new(delay_samples: usize, feedback: f32, damping: f32) -> Self {
        let len = delay_samples.max(1);
        let damp1 = (damping * 0.4).clamp(0.0, 0.95);
        Self {
            buffer: vec![0.0; len],
            index: 0,
            filter_store: 0.0,
            feedback: feedback.clamp(0.0, MAX_COMB_FEEDBACK),
            damp1,
            damp2: 1.0 - damp1,
        }
    }

    #[inline(always)]
    fn process(&mut self, input: f32) -> f32 {
        let output = self.buffer[self.index];
        self.filter_store = flush_denormal(output * self.damp2 + self.filter_store * self.damp1);
        self.buffer[self.index] = flush_denormal(input + self.filter_store * self.feedback);
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

struct AllpassFilter {
    buffer: Vec<f32>,
    index: usize,
}

impl AllpassFilter {
    fn new(delay_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; delay_samples.max(1)],
            index: 0,
        }
    }

    #[inline(always)]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buffer[self.index];
        let output = -input + buf_out;
        self.buffer[self.index] = flush_denormal(input + buf_out * ALLPASS_FEEDBACK);
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

fn scaled_delay(base_44k: usize, sample_rate: u32, extra_44k: usize) -> usize {
    let total = (base_44k + extra_44k) as f64;
    ((total * f64::from(sample_rate) / 44_100.0).round() as usize).max(1)
}

fn seed_offset(seed: u32, channel: usize, tap: usize) -> usize {
    if seed == 0 {
        return 0;
    }
    let mut x = seed
        ^ ((channel as u32).wrapping_add(1).wrapping_mul(0x9E37_79B9))
        ^ ((tap as u32).wrapping_add(1).wrapping_mul(0x85EB_CA6B));
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    (x % 17) as usize
}

/// Exact RT60 per-comb feedback gain: `10^(-3 * (delay / sample_rate) / decay_seconds)`.
fn comb_feedback(delay_samples: usize, sample_rate: u32, decay_seconds: f32) -> f32 {
    let delay_secs = delay_samples as f64 / f64::from(sample_rate);
    let exponent = -3.0 * delay_secs / f64::from(decay_seconds.max(0.05));
    (10.0_f64.powf(exponent) as f32).clamp(0.0, MAX_COMB_FEEDBACK)
}

/// Stateful stereo reverb processor; allocated once per voice config on the host thread.
pub(super) struct StereoReverb {
    pre_delay_l: Vec<f32>,
    pre_delay_r: Vec<f32>,
    pre_delay_index: usize,
    early_buffer: Vec<f32>,
    early_index: usize,
    reflections: Vec<(usize, f32)>,
    combs_l: [CombFilter; 8],
    combs_r: [CombFilter; 8],
    allpasses_l: [AllpassFilter; 4],
    allpasses_r: [AllpassFilter; 4],
    wet: f32,
    dry: f32,
}

impl StereoReverb {
    pub fn new(config: &PreparedReverb) -> Self {
        let rate = config.sample_rate.clamp(8_000, 192_000);
        let pre_delay_samples = (config.pre_delay_seconds.clamp(0.0, MAX_PRE_DELAY_SECONDS)
            * rate as f32)
            .round() as usize;
        let max_early = config
            .reflections
            .iter()
            .map(|(delay, _)| *delay)
            .max()
            .unwrap_or(0);
        let early_buffer = if config.reflections.is_empty() {
            Vec::new()
        } else {
            vec![0.0; max_early + 1]
        };

        let make_comb = |channel: usize, idx: usize| {
            let spread = if channel == 1 { STEREO_SPREAD_44K } else { 0 };
            let jitter = seed_offset(config.seed, channel, idx);
            let delay = scaled_delay(COMB_TUNINGS_44K[idx], rate, spread + jitter);
            let feedback = comb_feedback(delay, rate, config.decay_seconds);
            CombFilter::new(delay, feedback, config.damping)
        };
        let make_allpass = |channel: usize, idx: usize| {
            let spread = if channel == 1 { STEREO_SPREAD_44K } else { 0 };
            let jitter = seed_offset(config.seed, channel, idx + 8);
            let delay = scaled_delay(ALLPASS_TUNINGS_44K[idx], rate, spread + jitter);
            AllpassFilter::new(delay)
        };

        let wet = config.wet.clamp(0.0, 1.0);
        Self {
            pre_delay_l: vec![0.0; pre_delay_samples],
            pre_delay_r: vec![0.0; pre_delay_samples],
            pre_delay_index: 0,
            early_buffer,
            early_index: 0,
            reflections: config.reflections.clone(),
            combs_l: std::array::from_fn(|i| make_comb(0, i)),
            combs_r: std::array::from_fn(|i| make_comb(1, i)),
            allpasses_l: std::array::from_fn(|i| make_allpass(0, i)),
            allpasses_r: std::array::from_fn(|i| make_allpass(1, i)),
            wet,
            dry: 1.0 - wet,
        }
    }

    /// Process one stereo frame with zero allocations and guaranteed finite output.
    #[inline]
    pub fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        // Explicit wet == 0.0 bypass guarantees bit-exact dry parity.
        if self.wet <= 0.0 {
            return input;
        }
        let in_l = if input[0].is_finite() { input[0] } else { 0.0 };
        let in_r = if input[1].is_finite() { input[1] } else { 0.0 };

        // Optional pre-delay ring buffer.
        let (delayed_l, delayed_r) = if self.pre_delay_l.is_empty() {
            (in_l, in_r)
        } else {
            let dl = self.pre_delay_l[self.pre_delay_index];
            let dr = self.pre_delay_r[self.pre_delay_index];
            self.pre_delay_l[self.pre_delay_index] = flush_denormal(in_l);
            self.pre_delay_r[self.pre_delay_index] = flush_denormal(in_r);
            self.pre_delay_index += 1;
            if self.pre_delay_index >= self.pre_delay_l.len() {
                self.pre_delay_index = 0;
            }
            (dl, dr)
        };

        // Optional room early reflections (up to 6 first-order image sources).
        let (mut early_l, mut early_r) = (0.0_f32, 0.0_f32);
        if !self.early_buffer.is_empty() {
            let mono = flush_denormal((in_l + in_r) * 0.5);
            let len = self.early_buffer.len();
            self.early_buffer[self.early_index] = mono;
            for (wall_idx, &(delay, gain)) in self.reflections.iter().enumerate() {
                let read_idx = if self.early_index >= delay {
                    self.early_index - delay
                } else {
                    self.early_index + len - delay
                };
                let tap = self.early_buffer[read_idx] * gain;
                // Subtle L/R emphasis for opposing -X/+X walls while keeping Y/Z balanced.
                match wall_idx {
                    0 => {
                        early_l += tap * 1.15;
                        early_r += tap * 0.85;
                    }
                    1 => {
                        early_l += tap * 0.85;
                        early_r += tap * 1.15;
                    }
                    _ => {
                        early_l += tap;
                        early_r += tap;
                    }
                }
            }
            self.early_index += 1;
            if self.early_index >= len {
                self.early_index = 0;
            }
        }

        // Feed stereo-coupled comb banks (preserving stereo input separation while
        // injecting a cross-feed component so mono sources bloom across both ears).
        let feed_l = (delayed_l * 0.7 + delayed_r * 0.3) * FIXED_GAIN;
        let feed_r = (delayed_r * 0.7 + delayed_l * 0.3) * FIXED_GAIN;

        let mut acc_l = 0.0_f32;
        let mut acc_r = 0.0_f32;
        for comb in &mut self.combs_l {
            acc_l += comb.process(feed_l);
        }
        for comb in &mut self.combs_r {
            acc_r += comb.process(feed_r);
        }
        for ap in &mut self.allpasses_l {
            acc_l = ap.process(acc_l);
        }
        for ap in &mut self.allpasses_r {
            acc_r = ap.process(acc_r);
        }

        // Scale comb+allpass wet output back to nominal level alongside early taps.
        let wet_l = (acc_l * 4.0 + early_l).clamp(-4.0, 4.0);
        let wet_r = (acc_r * 4.0 + early_r).clamp(-4.0, 4.0);
        let out_l = self.dry * in_l + self.wet * wet_l;
        let out_r = self.dry * in_r + self.wet * wet_r;
        [flush_denormal(out_l), flush_denormal(out_r)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::AudioReflection;

    fn make_reverb(wet: f32, decay: f32, pre_delay: f32, damping: f32, rate: u32) -> StereoReverb {
        let config = PreparedReverb::from_authored(
            &AudioReverb {
                impulse: None,
                wet,
                decay_seconds: decay,
                pre_delay_seconds: pre_delay,
                damping,
                seed: 0,
            },
            None,
            rate,
        );
        StereoReverb::new(&config)
    }

    #[test]
    fn silence_in_produces_exact_silence_out() {
        let mut reverb = make_reverb(0.5, 1.0, 0.02, 0.5, 48_000);
        for _ in 0..48_000 {
            assert_eq!(reverb.process([0.0, 0.0]), [0.0, 0.0]);
        }
    }

    #[test]
    fn wet_zero_matches_dry_bit_for_bit() {
        let mut reverb = make_reverb(0.0, 1.2, 0.05, 0.4, 48_000);
        for i in 0..1_024 {
            let l = ((i as f32) * 0.13).sin() * 0.75;
            let r = ((i as f32) * 0.29).cos() * 0.5;
            let out = reverb.process([l, r]);
            assert_eq!(out[0].to_bits(), l.to_bits());
            assert_eq!(out[1].to_bits(), r.to_bits());
        }
    }

    #[test]
    fn impulse_decays_smoothly_without_nan_inf_or_denormals_across_rates() {
        for rate in [8_000_u32, 44_100, 48_000, 96_000] {
            let mut reverb = make_reverb(1.0, 0.6, 0.01, 0.4, rate);
            let mut peak = 0.0_f32;
            let mut early_energy = 0.0_f64;
            let mut late_energy = 0.0_f64;
            let total = (rate as usize).max(48_000);
            let split_early = (rate as usize / 4).min(total / 2);
            let split_late = total - (rate as usize / 4).min(total / 2);
            for i in 0..total {
                let input = if i == 0 { [1.0, 1.0] } else { [0.0, 0.0] };
                let out = reverb.process(input);
                for sample in out {
                    assert!(sample.is_finite(), "non-finite sample at rate={rate} i={i}");
                    assert!(
                        sample == 0.0 || sample.abs() >= DENORMAL_FLUSH,
                        "subnormal sample {sample:e} at rate={rate} i={i}"
                    );
                    peak = peak.max(sample.abs());
                }
                let e =
                    f64::from(out[0]) * f64::from(out[0]) + f64::from(out[1]) * f64::from(out[1]);
                if i < split_early {
                    early_energy += e;
                } else if i >= split_late {
                    late_energy += e;
                }
            }
            assert!(
                peak > 0.01 && peak <= 4.0,
                "unexpected peak {peak} at rate={rate}"
            );
            assert!(
                early_energy > 0.0,
                "impulse produced no early energy at rate={rate}"
            );
            assert!(
                late_energy < early_energy * 0.25,
                "reverb tail failed to decay at rate={rate}: early={early_energy}, late={late_energy}"
            );
        }
    }

    #[test]
    fn higher_decay_yields_longer_tail_energy() {
        let measure_tail = |decay: f32| {
            let mut reverb = make_reverb(1.0, decay, 0.0, 0.3, 48_000);
            let mut tail_energy = 0.0_f64;
            for i in 0..48_000 {
                let input = if i < 64 { [0.5, 0.5] } else { [0.0, 0.0] };
                let out = reverb.process(input);
                if i >= 12_000 {
                    tail_energy += f64::from(out[0]).powi(2) + f64::from(out[1]).powi(2);
                }
            }
            tail_energy
        };
        let short_tail = measure_tail(0.2);
        let long_tail = measure_tail(1.6);
        assert!(
            long_tail > short_tail * 5.0,
            "expected longer decay to sustain significantly more tail energy: short={short_tail}, long={long_tail}"
        );
    }

    #[test]
    fn stereo_spread_produces_decorrelated_lr_channels() {
        let mut reverb = make_reverb(1.0, 0.9, 0.0, 0.3, 48_000);
        let mut diff_energy = 0.0_f64;
        let mut sum_energy = 0.0_f64;
        for i in 0..16_000 {
            let input = if i == 0 { [1.0, 1.0] } else { [0.0, 0.0] };
            let out = reverb.process(input);
            let diff = f64::from(out[0] - out[1]);
            let sum = f64::from(out[0] + out[1]);
            diff_energy += diff * diff;
            sum_energy += sum * sum;
        }
        assert!(sum_energy > 0.0);
        assert!(
            diff_energy > sum_energy * 0.05,
            "expected decorrelated stereo channels: diff={diff_energy}, sum={sum_energy}"
        );
    }

    #[test]
    fn pre_delay_and_room_early_reflections_respect_timing_and_bounds() {
        // Pre-delay of 50 ms at 48 kHz = 2,400 samples before comb network receives impulse.
        let mut pre = make_reverb(1.0, 0.6, 0.05, 0.3, 48_000);
        let first_nonzero = (0..10_000)
            .find(|&i| {
                let out = pre.process(if i == 0 { [1.0, 1.0] } else { [0.0, 0.0] });
                out[0].abs() > 0.0 || out[1].abs() > 0.0
            })
            .expect("reverb should emit after pre-delay");
        assert!(
            first_nonzero >= 2_400,
            "pre-delay should silence onset for >= 2400 samples, got {first_nonzero}"
        );

        // Room early reflection at 10 ms (480 samples) arrives before the comb tail.
        let room = AudioRoomFrame {
            entity: "room-1".into(),
            reflections: vec![AudioReflection {
                delay_seconds: 0.01,
                gain: 0.15,
            }],
        };
        let config = PreparedReverb::from_authored(
            &AudioReverb {
                impulse: None,
                wet: 1.0,
                decay_seconds: 0.6,
                pre_delay_seconds: 0.05,
                damping: 0.3,
                seed: 0,
            },
            Some(&room),
            48_000,
        );
        let mut room_reverb = StereoReverb::new(&config);
        let mut tap_peak = 0.0_f32;
        for i in 0..600 {
            let out = room_reverb.process(if i == 0 { [1.0, 1.0] } else { [0.0, 0.0] });
            if i == 480 {
                tap_peak = out[0].abs().max(out[1].abs());
            }
        }
        assert!(
            tap_peak > 0.1,
            "expected early reflection tap at sample 480, got {tap_peak}"
        );

        // Non-finite input samples sanitize safely.
        let mut guard = make_reverb(0.5, 0.8, 0.01, 0.5, 48_000);
        for input in [
            [f32::NAN, f32::INFINITY],
            [f32::NEG_INFINITY, f32::NAN],
            [0.25, -0.25],
        ] {
            let out = guard.process(input);
            assert!(out[0].is_finite() && out[1].is_finite());
        }
    }
}
