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
    if value.abs() >= DENORMAL_FLUSH && value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Host-prepared, value-comparable, zero-allocation stereo reverb parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PreparedReverb {
    pub wet: f32,
    pub decay_seconds: f32,
    pub pre_delay_seconds: f32,
    pub damping: f32,
    pub seed: u32,
    pub sample_rate: u32,
    /// Optional first-order early reflections `(delay_samples, gain)` from `AudioRoomFrame`.
    reflections: [(usize, f32); MAX_ROOM_REFLECTIONS],
    reflection_count: usize,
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
        let mut reflections = [(0usize, 0.0f32); MAX_ROOM_REFLECTIONS];
        let mut reflection_count = 0usize;
        if let Some(frame) = room {
            for r in frame.reflections.iter().take(MAX_ROOM_REFLECTIONS) {
                if !r.delay_seconds.is_finite() || !r.gain.is_finite() || r.gain <= 0.0 {
                    continue;
                }
                let delay = ((r.delay_seconds.clamp(0.0, MAX_REFLECTION_SECONDS) * rate as f32)
                    .round() as usize)
                    .min(max_reflection_samples);
                reflections[reflection_count] = (delay, r.gain.clamp(0.0, 0.25));
                reflection_count += 1;
            }
        }
        Self {
            wet,
            decay_seconds,
            pre_delay_seconds,
            damping,
            seed: reverb.seed,
            sample_rate: rate,
            reflections,
            reflection_count,
        }
    }

    #[inline(always)]
    pub fn reflections(&self) -> &[(usize, f32)] {
        &self.reflections[..self.reflection_count]
    }

    /// Bounded tail drain duration in output frames when a finite source ends.
    pub fn tail_frames(&self) -> usize {
        if self.wet <= 0.0 {
            return 0;
        }
        let max_reflection = self
            .reflections()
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

    #[inline]
    fn set_params(&mut self, feedback: f32, damping: f32) {
        let damp1 = (damping * 0.4).clamp(0.0, 0.95);
        self.feedback = feedback.clamp(0.0, MAX_COMB_FEEDBACK);
        self.damp1 = damp1;
        self.damp2 = 1.0 - damp1;
    }

    #[inline]
    fn clear_state(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
        self.filter_store = 0.0;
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

    /// Filter-outer block accumulation over contiguous non-wrapping slices of the
    /// delay ring buffer. Keeps all state in registers and matches scalar `process`
    /// bit-for-bit.
    #[inline]
    fn process_add_block(&mut self, inputs: &[f32], accum: &mut [f32]) {
        debug_assert_eq!(inputs.len(), accum.len());
        let len = self.buffer.len();
        let mut idx = self.index;
        let mut store = self.filter_store;
        let feedback = self.feedback;
        let damp1 = self.damp1;
        let damp2 = self.damp2;
        let mut offset = 0usize;
        let total = inputs.len();
        while offset < total {
            let step = (len - idx).min(total - offset);
            let buf_slice = &mut self.buffer[idx..idx + step];
            let in_slice = &inputs[offset..offset + step];
            let acc_slice = &mut accum[offset..offset + step];
            for ((slot, &input), acc) in buf_slice
                .iter_mut()
                .zip(in_slice.iter())
                .zip(acc_slice.iter_mut())
            {
                let output = *slot;
                store = flush_denormal(output * damp2 + store * damp1);
                *slot = flush_denormal(input + store * feedback);
                *acc += output;
            }
            idx += step;
            if idx >= len {
                idx = 0;
            }
            offset += step;
        }
        self.index = idx;
        self.filter_store = store;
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

    #[inline]
    fn clear_state(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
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

    /// Filter-outer in-place block transform over contiguous ring-buffer slices,
    /// bit-exact with scalar `process`.
    #[inline]
    fn process_block_in_place(&mut self, data: &mut [f32]) {
        let len = self.buffer.len();
        let mut idx = self.index;
        let mut offset = 0usize;
        let total = data.len();
        while offset < total {
            let step = (len - idx).min(total - offset);
            let buf_slice = &mut self.buffer[idx..idx + step];
            let data_slice = &mut data[offset..offset + step];
            for (slot, sample) in buf_slice.iter_mut().zip(data_slice.iter_mut()) {
                let input = *sample;
                let buf_out = *slot;
                *sample = -input + buf_out;
                *slot = flush_denormal(input + buf_out * ALLPASS_FEEDBACK);
            }
            idx += step;
            if idx >= len {
                idx = 0;
            }
            offset += step;
        }
        self.index = idx;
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
    sample_rate: u32,
    seed: u32,
    pre_delay_l: Vec<f32>,
    pre_delay_r: Vec<f32>,
    pre_delay_index: usize,
    early_buffer: Vec<f32>,
    early_index: usize,
    reflections: [(usize, f32); MAX_ROOM_REFLECTIONS],
    reflection_count: usize,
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
            .reflections()
            .iter()
            .map(|(delay, _)| *delay)
            .max()
            .unwrap_or(0);
        let early_buffer = if config.reflection_count == 0 {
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
            sample_rate: rate,
            seed: config.seed,
            pre_delay_l: vec![0.0; pre_delay_samples],
            pre_delay_r: vec![0.0; pre_delay_samples],
            pre_delay_index: 0,
            early_buffer,
            early_index: 0,
            reflections: config.reflections,
            reflection_count: config.reflection_count,
            combs_l: std::array::from_fn(|i| make_comb(0, i)),
            combs_r: std::array::from_fn(|i| make_comb(1, i)),
            allpasses_l: std::array::from_fn(|i| make_allpass(0, i)),
            allpasses_r: std::array::from_fn(|i| make_allpass(1, i)),
            wet,
            dry: 1.0 - wet,
        }
    }

    /// Update wet/decay/damping/reflections in-place when `sample_rate`, `seed`,
    /// pre-delay length, and early-reflection buffer capacity are compatible,
    /// avoiding freeing and reallocating all 24 comb/allpass delay lines.
    ///
    /// When `clear_state` is `true` (pause/seek reset), existing delay lines are
    /// zeroed in-place with zero heap traffic. Returns `false` if delay-line
    /// lengths changed and a fresh `StereoReverb::new` allocation is required.
    pub fn reconfigure_in_place(&mut self, config: &PreparedReverb, clear_state: bool) -> bool {
        let rate = config.sample_rate.clamp(8_000, 192_000);
        if self.sample_rate != rate || self.seed != config.seed {
            return false;
        }
        let pre_delay_samples = (config.pre_delay_seconds.clamp(0.0, MAX_PRE_DELAY_SECONDS)
            * rate as f32)
            .round() as usize;
        if self.pre_delay_l.len() != pre_delay_samples {
            return false;
        }
        if config.reflection_count > 0 {
            let max_early = config
                .reflections()
                .iter()
                .map(|(delay, _)| *delay)
                .max()
                .unwrap_or(0);
            if self.early_buffer.len() < max_early + 1 {
                return false;
            }
        }
        for comb in &mut self.combs_l {
            let feedback = comb_feedback(comb.buffer.len(), rate, config.decay_seconds);
            comb.set_params(feedback, config.damping);
        }
        for comb in &mut self.combs_r {
            let feedback = comb_feedback(comb.buffer.len(), rate, config.decay_seconds);
            comb.set_params(feedback, config.damping);
        }
        self.reflections = config.reflections;
        self.reflection_count = config.reflection_count;
        self.wet = config.wet.clamp(0.0, 1.0);
        self.dry = 1.0 - self.wet;
        if clear_state {
            self.pre_delay_l.fill(0.0);
            self.pre_delay_r.fill(0.0);
            self.pre_delay_index = 0;
            self.early_buffer.fill(0.0);
            self.early_index = 0;
            for comb in &mut self.combs_l {
                comb.clear_state();
            }
            for comb in &mut self.combs_r {
                comb.clear_state();
            }
            for ap in &mut self.allpasses_l {
                ap.clear_state();
            }
            for ap in &mut self.allpasses_r {
                ap.clear_state();
            }
        }
        true
    }

    #[cfg(test)]
    pub(super) fn delay_line_ptrs(&self) -> [usize; 24] {
        let mut ptrs = [0usize; 24];
        for i in 0..8 {
            ptrs[i] = self.combs_l[i].buffer.as_ptr() as usize;
            ptrs[8 + i] = self.combs_r[i].buffer.as_ptr() as usize;
        }
        for i in 0..4 {
            ptrs[16 + i] = self.allpasses_l[i].buffer.as_ptr() as usize;
            ptrs[20 + i] = self.allpasses_r[i].buffer.as_ptr() as usize;
        }
        ptrs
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
        if self.reflection_count > 0 && !self.early_buffer.is_empty() {
            let mono = flush_denormal((in_l + in_r) * 0.5);
            let len = self.early_buffer.len();
            self.early_buffer[self.early_index] = mono;
            for (wall_idx, &(delay, gain)) in
                self.reflections[..self.reflection_count].iter().enumerate()
            {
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

    /// Filter-outer, stack-buffered stereo block processor with zero heap allocations
    /// and bit-exact parity with scalar [`Self::process`].
    pub fn process_block(&mut self, frames: &mut [[f32; 2]]) {
        if self.wet <= 0.0 || frames.is_empty() {
            return;
        }
        const REVERB_BLOCK: usize = 128;
        let has_pre_delay = !self.pre_delay_l.is_empty();
        let has_early = self.reflection_count > 0 && !self.early_buffer.is_empty();
        let dry = self.dry;
        let wet = self.wet;

        let mut in_clean_l = [0.0f32; REVERB_BLOCK];
        let mut in_clean_r = [0.0f32; REVERB_BLOCK];
        let mut feed_l = [0.0f32; REVERB_BLOCK];
        let mut feed_r = [0.0f32; REVERB_BLOCK];
        let mut early_l = [0.0f32; REVERB_BLOCK];
        let mut early_r = [0.0f32; REVERB_BLOCK];
        let mut acc_l = [0.0f32; REVERB_BLOCK];
        let mut acc_r = [0.0f32; REVERB_BLOCK];

        for chunk in frames.chunks_mut(REVERB_BLOCK) {
            let n = chunk.len();
            // 1. Sanitize inputs and build pre-delay + comb feed buffers.
            if has_pre_delay {
                let pre_len = self.pre_delay_l.len();
                let mut pre_idx = self.pre_delay_index;
                for (i, frame) in chunk.iter().enumerate() {
                    let il = if frame[0].is_finite() { frame[0] } else { 0.0 };
                    let ir = if frame[1].is_finite() { frame[1] } else { 0.0 };
                    in_clean_l[i] = il;
                    in_clean_r[i] = ir;
                    let dl = self.pre_delay_l[pre_idx];
                    let dr = self.pre_delay_r[pre_idx];
                    self.pre_delay_l[pre_idx] = flush_denormal(il);
                    self.pre_delay_r[pre_idx] = flush_denormal(ir);
                    pre_idx += 1;
                    if pre_idx >= pre_len {
                        pre_idx = 0;
                    }
                    feed_l[i] = (dl * 0.7 + dr * 0.3) * FIXED_GAIN;
                    feed_r[i] = (dr * 0.7 + dl * 0.3) * FIXED_GAIN;
                }
                self.pre_delay_index = pre_idx;
            } else {
                for (i, frame) in chunk.iter().enumerate() {
                    let il = if frame[0].is_finite() { frame[0] } else { 0.0 };
                    let ir = if frame[1].is_finite() { frame[1] } else { 0.0 };
                    in_clean_l[i] = il;
                    in_clean_r[i] = ir;
                    feed_l[i] = (il * 0.7 + ir * 0.3) * FIXED_GAIN;
                    feed_r[i] = (ir * 0.7 + il * 0.3) * FIXED_GAIN;
                }
            }

            // 2. Optional room early reflections.
            if has_early {
                let len = self.early_buffer.len();
                let mut early_idx = self.early_index;
                let taps = &self.reflections[..self.reflection_count];
                for i in 0..n {
                    let mono = flush_denormal((in_clean_l[i] + in_clean_r[i]) * 0.5);
                    self.early_buffer[early_idx] = mono;
                    let (mut el, mut er) = (0.0f32, 0.0f32);
                    for (wall_idx, &(delay, gain)) in taps.iter().enumerate() {
                        let read_idx = if early_idx >= delay {
                            early_idx - delay
                        } else {
                            early_idx + len - delay
                        };
                        let tap = self.early_buffer[read_idx] * gain;
                        match wall_idx {
                            0 => {
                                el += tap * 1.15;
                                er += tap * 0.85;
                            }
                            1 => {
                                el += tap * 0.85;
                                er += tap * 1.15;
                            }
                            _ => {
                                el += tap;
                                er += tap;
                            }
                        }
                    }
                    early_l[i] = el;
                    early_r[i] = er;
                    early_idx += 1;
                    if early_idx >= len {
                        early_idx = 0;
                    }
                }
                self.early_index = early_idx;
            }

            // 3. Filter-outer parallel comb banks (exact 0..8 summation order).
            acc_l[..n].fill(0.0);
            acc_r[..n].fill(0.0);
            for comb in &mut self.combs_l {
                comb.process_add_block(&feed_l[..n], &mut acc_l[..n]);
            }
            for comb in &mut self.combs_r {
                comb.process_add_block(&feed_r[..n], &mut acc_r[..n]);
            }

            // 4. Filter-outer series allpass banks (exact 0..4 order).
            for ap in &mut self.allpasses_l {
                ap.process_block_in_place(&mut acc_l[..n]);
            }
            for ap in &mut self.allpasses_r {
                ap.process_block_in_place(&mut acc_r[..n]);
            }

            // 5. Dry/wet mix + denormal flush.
            if has_early {
                for (i, frame) in chunk.iter_mut().enumerate() {
                    let wl = (acc_l[i] * 4.0 + early_l[i]).clamp(-4.0, 4.0);
                    let wr = (acc_r[i] * 4.0 + early_r[i]).clamp(-4.0, 4.0);
                    frame[0] = flush_denormal(dry * in_clean_l[i] + wet * wl);
                    frame[1] = flush_denormal(dry * in_clean_r[i] + wet * wr);
                }
            } else {
                for (i, frame) in chunk.iter_mut().enumerate() {
                    let wl = (acc_l[i] * 4.0).clamp(-4.0, 4.0);
                    let wr = (acc_r[i] * 4.0).clamp(-4.0, 4.0);
                    frame[0] = flush_denormal(dry * in_clean_l[i] + wet * wl);
                    frame[1] = flush_denormal(dry * in_clean_r[i] + wet * wr);
                }
            }
        }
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

    #[test]
    fn process_block_matches_scalar_process_bit_for_bit_with_pre_delay_and_reflections() {
        let room = AudioRoomFrame {
            entity: "room-parity".into(),
            reflections: vec![
                AudioReflection {
                    delay_seconds: 0.004,
                    gain: 0.14,
                },
                AudioReflection {
                    delay_seconds: 0.009,
                    gain: 0.11,
                },
                AudioReflection {
                    delay_seconds: 0.015,
                    gain: 0.08,
                },
            ],
        };
        for with_room in [false, true] {
            for pre_delay in [0.0_f32, 0.008] {
                let cfg = PreparedReverb::from_authored(
                    &AudioReverb {
                        impulse: None,
                        wet: 0.65,
                        decay_seconds: 0.9,
                        pre_delay_seconds: pre_delay,
                        damping: 0.42,
                        seed: 7,
                    },
                    with_room.then_some(&room),
                    48_000,
                );
                assert_eq!(cfg.reflections().len(), if with_room { 3 } else { 0 });
                let mut scalar = StereoReverb::new(&cfg);
                let mut blocked = StereoReverb::new(&cfg);
                let total = 1_029usize;
                let mut inputs = Vec::with_capacity(total);
                for i in 0..total {
                    let s = if i == 37 {
                        [f32::NAN, f32::INFINITY]
                    } else if i < 200 {
                        let t = i as f32 * 0.19;
                        [t.sin() * 0.6, (t * 1.37).cos() * 0.45]
                    } else {
                        [0.0, 0.0]
                    };
                    inputs.push(s);
                }
                let expected: Vec<[f32; 2]> = inputs.iter().map(|&f| scalar.process(f)).collect();
                let mut actual = inputs;
                // Exercise uneven sub-block boundaries across 128-frame internal chunks.
                let mut cursor = 0usize;
                for step in [13usize, 128, 257, 63, 568] {
                    let end = (cursor + step).min(actual.len());
                    blocked.process_block(&mut actual[cursor..end]);
                    cursor = end;
                }
                for (i, (a, b)) in actual.iter().zip(expected.iter()).enumerate() {
                    assert_eq!(
                        [a[0].to_bits(), a[1].to_bits()],
                        [b[0].to_bits(), b[1].to_bits()],
                        "reverb block mismatch at frame {i} (room={with_room}, pre_delay={pre_delay})"
                    );
                }
            }
        }
    }

    #[test]
    fn reconfigure_in_place_updates_params_with_zero_delay_line_reallocations() {
        let room_a = AudioRoomFrame {
            entity: "room-a".into(),
            reflections: vec![AudioReflection {
                delay_seconds: 0.01,
                gain: 0.12,
            }],
        };
        let room_b = AudioRoomFrame {
            entity: "room-b".into(),
            reflections: vec![AudioReflection {
                delay_seconds: 0.005,
                gain: 0.2,
            }],
        };
        let cfg_a = PreparedReverb::from_authored(
            &AudioReverb {
                impulse: None,
                wet: 0.4,
                decay_seconds: 0.5,
                pre_delay_seconds: 0.01,
                damping: 0.3,
                seed: 11,
            },
            Some(&room_a),
            48_000,
        );
        let mut rev = StereoReverb::new(&cfg_a);
        let ptrs_before = rev.delay_line_ptrs();
        let mut burst = [[0.5f32, -0.4f32]; 64];
        rev.process_block(&mut burst);

        // Live parameter tweak (wet, decay, damping, shorter room reflection) reuses all 24 delay lines.
        let cfg_b = PreparedReverb::from_authored(
            &AudioReverb {
                impulse: None,
                wet: 0.85,
                decay_seconds: 1.5,
                pre_delay_seconds: 0.01,
                damping: 0.75,
                seed: 11,
            },
            Some(&room_b),
            48_000,
        );
        assert!(rev.reconfigure_in_place(&cfg_b, false));
        assert_eq!(rev.delay_line_ptrs(), ptrs_before);

        // Reset with clear_state = true also reuses all 24 delay lines and zeroes state.
        assert!(rev.reconfigure_in_place(&cfg_b, true));
        assert_eq!(rev.delay_line_ptrs(), ptrs_before);
        let mut silence = [[0.0f32; 2]; 128];
        rev.process_block(&mut silence);
        assert!(silence.iter().all(|&f| f == [0.0, 0.0]));

        // Changing seed or sample_rate requires reallocation -> returns false.
        let cfg_diff_seed = PreparedReverb::from_authored(
            &AudioReverb {
                impulse: None,
                wet: 0.5,
                decay_seconds: 0.8,
                pre_delay_seconds: 0.01,
                damping: 0.5,
                seed: 99,
            },
            None,
            48_000,
        );
        assert!(!rev.reconfigure_in_place(&cfg_diff_seed, false));
    }
}
