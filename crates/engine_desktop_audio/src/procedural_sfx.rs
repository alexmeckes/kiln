//! Zero-allocation real-time desktop procedural SFX & foley DSP bridge.
//!
//! Connects [`ProceduralSfxSynth`] (pure `libm` deterministic synthesis requiring
//! zero `.wav`/`.ogg` assets) directly into `engine_desktop_audio`'s real-time
//! 3D spatializer, occlusion biquad filter, and [`super::reverb::StereoReverb`]
//! mixer with zero heap allocations in the audio callback.

pub use engine_features::{
    FoleyEvent, FoleyPreset, FoleyQueue, ProceduralSfx, ProceduralSfxRecipe, ProceduralSfxSynth,
    synthesize_foley_pcm, synthesize_foley_stereo_pcm, synthesize_recipe_pcm,
};

use super::dsp::{PreparedDsp, State as DspState};
use super::mixer::{MIX_BLOCK_FRAMES, accumulate_voice_block};

/// Host-prepared intent for a live procedural foley voice.
#[derive(Clone, Debug)]
pub(crate) struct ProceduralVoiceIntent {
    pub key: String,
    pub sfx: ProceduralSfx,
    pub seed: u64,
    pub pitch: f32,
    pub pitch_variation: f32,
    pub intensity: f32,
    pub start_frame: usize,
    pub paused: bool,
    pub gain: [f32; 2],
    pub spatial: bool,
    pub input_gain: f32,
    pub dsp: PreparedDsp,
}

/// Active zero-allocation real-time procedural voice inside [`super::mixer::Mixer`].
pub(crate) struct ProceduralVoice {
    pub intent: ProceduralVoiceIntent,
    pub synth: ProceduralSfxSynth,
    pub dsp: DspState,
    pub ended: bool,
    pub source_finished: bool,
    pub reverb_tail_remaining: usize,
    pub output_rate: u32,
}

impl ProceduralVoice {
    pub fn new(intent: ProceduralVoiceIntent, output_rate: u32) -> Self {
        let mut synth = ProceduralSfxSynth::from_sfx(
            &intent.sfx,
            intent.seed,
            intent.pitch,
            intent.pitch_variation,
            intent.intensity,
            output_rate,
        );
        if intent.start_frame > 0 {
            synth.advance_frames(intent.start_frame);
        }
        let dsp = DspState::new(&intent.dsp);
        Self {
            intent,
            synth,
            dsp,
            ended: false,
            source_finished: false,
            reverb_tail_remaining: 0,
            output_rate,
        }
    }

    pub fn ensure_rate(&mut self, output_rate: u32) {
        if self.output_rate == output_rate {
            return;
        }
        let progress_ratio = if self.synth.total_frames() > 0 {
            self.synth.frames_rendered() as f64 / self.synth.total_frames() as f64
        } else {
            0.0
        };
        let mut synth = ProceduralSfxSynth::from_sfx(
            &self.intent.sfx,
            self.intent.seed,
            self.intent.pitch,
            self.intent.pitch_variation,
            self.intent.intensity,
            output_rate,
        );
        let skip = (progress_ratio * synth.total_frames() as f64).round() as usize;
        if skip > 0 {
            synth.advance_frames(skip);
        }
        self.synth = synth;
        self.output_rate = output_rate;
    }

    /// Render up to `mix.len()` frames directly into `mix` using stack `voice_buf`
    /// with ZERO heap allocations, routing through the voice's biquad/compressor/
    /// `StereoReverb` DSP chain and 3D spatial equal-power panner.
    pub fn render_block(
        &mut self,
        output_rate: u32,
        mix: &mut [[f32; 2]],
        voice_buf: &mut [[f32; 2]; MIX_BLOCK_FRAMES],
    ) {
        self.ensure_rate(output_rate);
        let block_len = mix.len();
        let gain = self.intent.gain;
        let input_gain = self.intent.input_gain;
        let spatial = self.intent.spatial;

        // 1. Source finished — drain remaining reverb tail in one DSP block.
        if self.source_finished {
            let drain = self.reverb_tail_remaining.min(block_len);
            if drain == 0 {
                self.ended = true;
                return;
            }
            voice_buf[..drain].fill([0.0; 2]);
            self.dsp
                .process_block(&self.intent.dsp, &mut voice_buf[..drain]);
            accumulate_voice_block(&mut mix[..drain], &voice_buf[..drain], gain, spatial, None);
            self.reverb_tail_remaining -= drain;
            if self.reverb_tail_remaining == 0 {
                self.ended = true;
            }
            return;
        }

        // 2. Synthesize active procedural samples into stack `voice_buf`.
        let mut count = self.synth.render_stereo_block(&mut voice_buf[..block_len]);
        for frame in &mut voice_buf[..count] {
            frame[0] *= input_gain;
            frame[1] *= input_gain;
        }

        // 3. Handle end-of-voice transition into reverb tail drain.
        if count < block_len && self.synth.is_finished() {
            let tail = self.intent.dsp.reverb_tail_frames();
            if tail > 0 {
                self.source_finished = true;
                let drain = tail.min(block_len - count);
                self.reverb_tail_remaining = tail - drain;
                voice_buf[count..count + drain].fill([0.0; 2]);
                count += drain;
                if self.reverb_tail_remaining == 0 {
                    self.ended = true;
                }
            } else {
                self.ended = true;
            }
        }

        if count == 0 {
            return;
        }

        // 4. Process through occlusion/filter/compressor/StereoReverb + 3D spatial gain.
        if !self.intent.dsp.is_bypassed() {
            self.dsp
                .process_block(&self.intent.dsp, &mut voice_buf[..count]);
        }
        accumulate_voice_block(&mut mix[..count], &voice_buf[..count], gain, spatial, None);
    }

    /// Render a single stereo frame, bit-exact with [`Self::render_block`].
    pub fn render_sample(&mut self, output_rate: u32, mixed: &mut [f32; 2]) {
        self.ensure_rate(output_rate);
        let gain = self.intent.gain;
        let spatial = self.intent.spatial;

        if self.source_finished {
            if self.reverb_tail_remaining == 0 {
                self.ended = true;
                return;
            }
            self.reverb_tail_remaining -= 1;
            let mut stereo = self.dsp.process(&self.intent.dsp, [0.0; 2]);
            if spatial {
                let mono = (stereo[0] + stereo[1]) * 0.5;
                stereo.fill(mono);
            }
            mixed[0] += stereo[0] * gain[0];
            mixed[1] += stereo[1] * gain[1];
            if self.reverb_tail_remaining == 0 {
                self.ended = true;
            }
            return;
        }

        if self.synth.is_finished() {
            let tail = self.intent.dsp.reverb_tail_frames();
            if tail > 0 {
                self.source_finished = true;
                self.reverb_tail_remaining = tail - 1;
                let mut stereo = self.dsp.process(&self.intent.dsp, [0.0; 2]);
                if spatial {
                    let mono = (stereo[0] + stereo[1]) * 0.5;
                    stereo.fill(mono);
                }
                mixed[0] += stereo[0] * gain[0];
                mixed[1] += stereo[1] * gain[1];
                if self.reverb_tail_remaining == 0 {
                    self.ended = true;
                }
            } else {
                self.ended = true;
            }
            return;
        }

        let raw = self.synth.next_frame_stereo();
        let scaled = [
            raw[0] * self.intent.input_gain,
            raw[1] * self.intent.input_gain,
        ];
        let mut stereo = if self.intent.dsp.is_bypassed() {
            scaled
        } else {
            self.dsp.process(&self.intent.dsp, scaled)
        };
        if spatial {
            let mono = (stereo[0] + stereo[1]) * 0.5;
            stereo.fill(mono);
        }
        mixed[0] += stereo[0] * gain[0];
        mixed[1] += stereo[1] * gain[1];
    }
}
